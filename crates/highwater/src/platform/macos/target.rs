//! Launching the target as a direct child, and controlling the running tree.
use super::kqueue::{Kqueue, event};
use super::monotonic_ns;
use super::tree::{Tree, TreeSource, lock};
use crate::platform::unix::{Signals, in_foreground, reap, signals, take_byte};
use crate::platform::{
    Context, Error, Event, Exit, FinalCounters, IoTotals, LaunchSpec, OrphanPolicy, ProcessList, SampleSource, Sources,
    Started, Target, TreeSignal, Usage,
};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex};

/// How many process ids a warning names.
const MAX_LISTED: usize = 5;

struct MacTarget {
    command: Command,
    program: String,
    queue: Arc<Kqueue>,
    signals: &'static Signals,
    tree: Arc<Mutex<Tree>>,
    /// Main process. Valid until it is reaped.
    pid: Option<i32>,
    /// It exited before it could be watched.
    exited_early: bool,
    usage: Usage,
    warnings: Vec<String>,
    finished: bool,
}

pub fn launch(spec: LaunchSpec) -> Result<Box<dyn Target>, Error> {
    if let Some(dir) = &spec.cwd
        && !dir.is_dir()
    {
        return Err(Error::Os {
            context: format!("working directory '{}'", dir.display()),
            source: io::ErrorKind::NotADirectory.into(),
        });
    }
    let signals = signals().context("install signal handlers")?;
    let queue = Arc::new(Kqueue::new().context("create an event queue")?);
    for stream in [&signals.interrupt, &signals.terminate] {
        let fd = stream.as_raw_fd() as usize;
        queue.apply(event(fd, libc::EVFILT_READ, libc::EV_ADD, 0, 0)).context("watch for signals")?;
    }

    let program = spec.program.to_string_lossy().into_owned();
    let mut command = Command::new(&spec.program);
    command.args(&spec.args).stdin(spec.stdin).stdout(spec.stdout).stderr(spec.stderr);
    if let Some(dir) = &spec.cwd {
        command.current_dir(dir);
    }
    if spec.env_clear {
        command.env_clear();
    }
    command.envs(spec.env);
    Ok(Box::new(MacTarget {
        command,
        program,
        tree: Arc::new(Mutex::new(Tree::new(queue.clone(), spec.processes))),
        queue,
        signals,
        pid: None,
        exited_early: false,
        usage: Usage::default(),
        warnings: Vec::new(),
        finished: false,
    }))
}

impl MacTarget {
    /// Waits for the exit of the main process (`None`), a signal, or the deadline.
    fn poll(&self, deadline_ns: Option<u64>) -> Result<Option<Event>, Error> {
        loop {
            let left = deadline_ns.map(|d| d.saturating_sub(monotonic_ns()));
            let mut events = [event(0, 0, 0, 0, 0); 16];
            let count = match self.queue.wait(&mut events, left) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e).context("wait for the target"),
            };
            if count == 0 {
                return Ok(Some(Event::Deadline));
            }
            let mut exited = false;
            for e in events[..count].iter().filter(|e| e.filter == libc::EVFILT_PROC) {
                exited |= e.fflags & libc::NOTE_EXIT != 0; // only watched for the main process
                if e.fflags & libc::NOTE_FORK != 0 {
                    lock(&self.tree).forked(e.ident as i32);
                }
            }
            // An exit wins over a signal that arrived at the same time.
            if exited {
                return Ok(None);
            }
            if take_byte(&self.signals.interrupt) {
                return Ok(Some(Event::Interrupt));
            }
            if take_byte(&self.signals.terminate) {
                return Ok(Some(Event::Terminate));
            }
            // Otherwise a target that forks all the time could put off its timeout.
            if left == Some(0) {
                return Ok(Some(Event::Deadline));
            }
        }
    }

    fn collect_exit(&mut self, pid: i32) -> io::Result<Exit> {
        // The exit event can arrive a moment before the process becomes a zombie.
        loop {
            // SAFETY: `info` is a valid out-pointer. WNOWAIT leaves the zombie in place.
            let result = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT)
            };
            if result == 0 {
                break;
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
        // The lock keeps the sampler away from a pid that is about to become invalid.
        let mut tree = lock(&self.tree);
        tree.end_root();
        let (_, status) = reap(pid, 0, &mut self.usage)?;
        self.pid = None;
        let status = ExitStatus::from_raw(status);
        Ok(match (status.code(), status.signal()) {
            (Some(code), _) => Exit::Code(code),
            (None, signal) => Exit::Signal(signal.unwrap_or(0)),
        })
    }
}

impl Target for MacTarget {
    fn backend(&self) -> &'static str {
        "libproc"
    }

    fn sources(&self) -> Sources {
        Sources::LIBPROC
    }

    fn warnings(&self) -> Vec<String> {
        self.warnings.clone()
    }

    fn sample_source(&mut self) -> Result<Box<dyn SampleSource>, Error> {
        Ok(Box::new(TreeSource(self.tree.clone())))
    }

    fn start(&mut self) -> Result<Started, Error> {
        // Held until the process is known, so no sample shows an empty tree after the start.
        let mut tree = lock(&self.tree);
        tree.survey();
        let before_spawn_ns = monotonic_ns();
        let child = match self.command.spawn() {
            Ok(child) => child,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Error::NotFound(self.program.clone())),
            Err(source) => return Err(Error::NotExecutable { program: self.program.clone(), source }),
        };
        let after_spawn_ns = monotonic_ns();
        let pid = child.id() as i32;
        self.pid = Some(pid);
        tree.begin(pid);
        drop(tree);
        // Replaces the event that only reports forks.
        let (flags, notes) = (libc::EV_ADD | libc::EV_CLEAR, libc::NOTE_EXIT | libc::NOTE_FORK);
        match self.queue.apply(event(pid as usize, libc::EVFILT_PROC, flags, notes, 0)) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(libc::ESRCH) => self.exited_early = true,
            Err(e) => return Err(e).context("watch the target"),
        }
        Ok(Started { before_spawn_ns, after_spawn_ns })
    }

    fn wait(&mut self, deadline_ns: Option<u64>) -> Result<Event, Error> {
        if !self.exited_early
            && let Some(event) = self.poll(deadline_ns)?
        {
            return Ok(event);
        }
        let at_ns = monotonic_ns();
        let pid = self.pid.ok_or_else(|| Error::Internal("waited for a target that is not running".into()))?;
        let exit = self.collect_exit(pid).context("read the exit code")?;
        Ok(Event::Exited { at_ns, exit })
    }

    fn signal(&mut self, signal: TreeSignal) -> Result<(), Error> {
        let sig = match signal {
            TreeSignal::Kill => {
                lock(&self.tree).kill();
                return Ok(());
            }
            TreeSignal::Interrupt if in_foreground() => return Ok(()),
            TreeSignal::Interrupt => libc::SIGINT,
            TreeSignal::Terminate => libc::SIGTERM,
        };
        if let Some(pid) = self.pid {
            // SAFETY: our child, not reaped yet. A zombie accepts signals, so failure is harmless.
            unsafe { libc::kill(pid, sig) };
        }
        Ok(())
    }

    fn finish(&mut self, orphans: OrphanPolicy, deadline_ns: Option<u64>) -> Result<FinalCounters, Error> {
        let mut killing = orphans == OrphanPolicy::Kill;
        let mut alive = lock(&self.tree).refresh().processes;
        let left_over = alive;
        while orphans != OrphanPolicy::Leave && alive > 0 {
            if killing {
                // Again each time, because new children can appear in the meantime.
                lock(&self.tree).kill();
            }
            let tick = monotonic_ns() + if killing { 1_000_000 } else { 5_000_000 };
            killing |= match self.poll(Some(tick))? {
                Some(Event::Deadline) => deadline_ns.is_some_and(|d| monotonic_ns() >= d),
                _ => true,
            };
            alive = lock(&self.tree).refresh().processes;
        }
        let end_ns = monotonic_ns();
        self.finished = true;

        let tree = lock(&self.tree);
        if tree.denied() > 0 {
            self.warnings.push(format!(
                "{} processes belong to another user and could not be sampled; memory, thread and process counts miss them",
                tree.denied()
            ));
        }
        if !tree.untraced().is_empty() {
            let pids: Vec<_> = tree.untraced().iter().take(MAX_LISTED).map(i32::to_string).collect();
            let more = if tree.untraced().len() > MAX_LISTED { ", ..." } else { "" };
            self.warnings.push(format!(
                "{} background processes lost their parent before they could be traced (pid {}{more}); \
                 if the program started them, they are neither measured nor stopped",
                tree.untraced().len(),
                pids.join(", ")
            ));
        }
        let reaped_us = self.usage.user_us + self.usage.sys_us;
        // The two clocks differ slightly, so a small excess means nothing.
        let limit_us = reaped_us + reaped_us / 100 + 3_000;
        // If a parent ignores SIGCHLD, the kernel leaves its children out of what `wait4` returns,
        // but adds them to `ri_child_user_time` twice.
        let doubled = tree.root_us() > limit_us;
        // Otherwise an excess belongs to orphans that exited before they were recognized.
        let unrecognized = !doubled && tree.seen_us() > limit_us;
        let partial = tree.orphans() > 0 || doubled || unrecognized;
        let mut cpu_us = reaped_us + tree.orphan_us();
        if doubled {
            cpu_us += (tree.root_us() - reaped_us) / 2;
            self.warnings.push(
                "a process ignores SIGCHLD, and macOS then counts its children twice in the samples; \
                 the CPU total is corrected for that, but CPU peaks and percentiles may be too high"
                    .into(),
            );
        } else if unrecognized {
            cpu_us = cpu_us.max(tree.seen_us());
        }
        let user_us = (u128::from(cpu_us) * u128::from(self.usage.user_us) / u128::from(reaped_us.max(1))) as u64;
        let (read, written) = tree.storage();
        Ok(FinalCounters {
            cpu_us: partial.then_some(cpu_us),
            cpu_approximate: partial,
            cpu_split_us: (reaped_us > 0).then_some((user_us, cpu_us - user_us)),
            usage: self.usage,
            usage_partial: partial,
            io: IoTotals { syscalls: None, read_bytes: Some(read), write_bytes: Some(written) },
            storage_sampled: true,
            maxrss_partial: partial,
            orphans: left_over,
            end_ns,
            left_running: alive > 0,
            ..FinalCounters::default()
        })
    }

    fn processes(&mut self, _sampled: Option<ProcessList>, exit_ns: u64) -> Option<ProcessList> {
        lock(&self.tree).recorded(exit_ns, &self.program)
    }
}

impl Drop for MacTarget {
    fn drop(&mut self) {
        // Only after an error: do not leave the target running unobserved.
        if !self.finished {
            lock(&self.tree).kill();
            if let Some(pid) = self.pid {
                let _ = reap(pid, 0, &mut self.usage);
            }
        }
    }
}
