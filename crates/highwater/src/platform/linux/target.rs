//! Launching the target through the shim, and controlling the running tree.
use super::cgroup::{self, RunCgroup};
use super::monotonic_ns;
use super::processes::{self, Recorder};
use super::procfs::{self, CgroupSource, ProcSource};
use super::shim::{self, ShimSpec, ToMain, ToShim};
use crate::platform::unix::{Signals, in_foreground, signals, take_byte};
use crate::platform::{
    BackendChoice, Context, Error, Event, FinalCounters, LaunchSpec, OrphanPolicy, ProcessList, ProcessUsage,
    SampleSource, Sources, Started, Target, TreeSignal,
};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fd::{AsFd, AsRawFd, OwnedFd};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use rustix::process::{Pid, Resource, Signal, getrlimit, kill_process, setrlimit};
use rustix::time::Timespec;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};

struct LinuxTarget {
    shim: Child,
    socket: OwnedFd,
    signals: &'static Signals,
    cgroup: Option<RunCgroup>,
    warnings: Vec<String>,
    program: String,
    /// Main process. Valid until `finish`, because the shim keeps it as a zombie.
    pid: Option<Pid>,
    record_processes: bool,
    started_ns: u64,
    /// The main process after its end. Set by `finish`.
    ended: Option<ProcessUsage>,
}

pub fn launch(spec: LaunchSpec) -> Result<Box<dyn Target>, Error> {
    let mut warnings = Vec::new();
    if let Some(dir) = &spec.cwd
        && !dir.is_dir()
    {
        return Err(Error::Os {
            context: format!("working directory '{}'", dir.display()),
            source: io::ErrorKind::NotADirectory.into(),
        });
    }
    let cgroup = match spec.backend {
        BackendChoice::Proc => None,
        choice => match cgroup::supervisor() {
            Ok(s) => Some(s.new_run().context("create a cgroup for the run")?),
            Err(why) if choice == BackendChoice::Cgroup => return Err(Error::NoCgroup(why)),
            Err(why) => {
                warnings.push(format!("no cgroup accounting, using /proc instead: {why}"));
                None
            }
        },
    };
    let signals = signals().context("install signal handlers")?;
    let (socket, theirs) = socketpair(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None)
        .context("create the control socket")?;

    let raw = theirs.as_raw_fd();
    let mut cmd = Command::new(std::env::current_exe().context("find the highwater executable")?);
    cmd.arg(shim::ARG).arg(raw.to_string()).stdin(spec.stdin).stdout(spec.stdout).stderr(spec.stderr);
    // SAFETY: the closure runs between fork and exec and only calls fcntl(2), which is
    // async-signal-safe. `theirs` stays open until after spawn.
    unsafe {
        cmd.pre_exec(move || {
            // SAFETY: `raw` is an open descriptor in the forked child.
            match libc::fcntl(raw, libc::F_SETFD, 0) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        });
    }
    let shim = cmd.spawn().context("start the helper process")?;
    drop(theirs);
    raise_descriptor_limit(); // after spawn, so the target keeps the original limit

    let program = spec.program.to_string_lossy().into_owned();
    let record_processes = spec.processes;
    let msg = ToShim::Spec(ShimSpec {
        program: spec.program,
        args: spec.args,
        cwd: spec.cwd,
        env: spec.env,
        env_clear: spec.env_clear,
        cgroup_procs: cgroup.as_ref().map(|c| c.dir.join("cgroup.procs")),
    });
    let target = LinuxTarget {
        shim,
        socket,
        signals,
        cgroup,
        warnings,
        program,
        pid: None,
        record_processes,
        started_ns: 0,
        ended: None,
    };
    shim::send(&target.socket, &msg).context("configure the helper process")?;
    match target.recv()? {
        ToMain::Ready => Ok(Box::new(target)),
        _ => Err(Error::Internal("unexpected message from the helper process".into())),
    }
}

/// The slow tier caches up to three descriptors per process.
fn raise_descriptor_limit() {
    let mut limit = getrlimit(Resource::Nofile);
    limit.current = limit.maximum;
    let _ = setrlimit(Resource::Nofile, limit); // on failure large trees lose some RSS and IO samples
}

impl LinuxTarget {
    fn recv(&self) -> Result<ToMain, Error> {
        match shim::recv(&self.socket).context("the helper process stopped unexpectedly")? {
            ToMain::Failed { what } => Err(Error::Internal(format!("helper process: {what}"))),
            msg => Ok(msg),
        }
    }

    /// Waits for a message, a signal, or the deadline.
    fn poll(&self, deadline_ns: Option<u64>) -> Result<Option<Event>, Error> {
        loop {
            let timeout = deadline_ns.map(|d| {
                let left = d.saturating_sub(monotonic_ns());
                Timespec { tv_sec: (left / 1_000_000_000) as i64, tv_nsec: (left % 1_000_000_000) as _ }
            });
            let mut fds = [
                PollFd::from_borrowed_fd(self.socket.as_fd(), PollFlags::IN),
                PollFd::from_borrowed_fd(self.signals.interrupt.as_fd(), PollFlags::IN),
                PollFd::from_borrowed_fd(self.signals.terminate.as_fd(), PollFlags::IN),
            ];
            match poll(&mut fds, timeout.as_ref()) {
                Ok(0) => return Ok(Some(Event::Deadline)),
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e).context("wait for the target"),
                Ok(_) => {}
            }
            // An exit wins over a signal that arrived at the same time.
            if !fds[0].revents().is_empty() {
                return Ok(None);
            }
            if take_byte(&self.signals.interrupt) {
                return Ok(Some(Event::Interrupt));
            }
            if take_byte(&self.signals.terminate) {
                return Ok(Some(Event::Terminate));
            }
        }
    }

    fn kill_tree(&self) -> Result<(), Error> {
        match &self.cgroup {
            Some(c) => c.kill().context("kill the process tree"),
            None => {
                procfs::kill_all(&procfs::descendants(self.shim.id() as i32));
                Ok(())
            }
        }
    }
}

impl Target for LinuxTarget {
    fn backend(&self) -> &'static str {
        if self.cgroup.is_some() { "cgroup" } else { "proc" }
    }

    fn sources(&self) -> Sources {
        if self.cgroup.is_some() { Sources::CGROUP } else { Sources::PROC }
    }

    fn warnings(&self) -> Vec<String> {
        self.warnings.clone()
    }

    fn sample_source(&mut self) -> Result<Box<dyn SampleSource>, Error> {
        let shim = self.shim.id() as i32;
        let what = "open the metric files";
        let recorder = self.record_processes.then(|| Recorder::new(shim));
        Ok(match &self.cgroup {
            Some(c) => Box::new(CgroupSource::new(&c.dir, shim, recorder).context(what)?),
            None => Box::new(ProcSource::new(shim, recorder).context(what)?),
        })
    }

    fn start(&mut self) -> Result<Started, Error> {
        shim::send(&self.socket, &ToShim::Go).context("start the target")?;
        match self.recv()? {
            ToMain::Started { pid, before_ns, after_ns } => {
                self.pid = Pid::from_raw(pid);
                self.started_ns = before_ns;
                Ok(Started { before_spawn_ns: before_ns, after_spawn_ns: after_ns })
            }
            ToMain::SpawnFailed { errno } => {
                let _ = self.shim.wait();
                let program = self.program.clone();
                Err(match errno {
                    libc::ENOENT => Error::NotFound(program),
                    shim::JOIN_FAILED => Error::Internal("the target could not join its cgroup".into()),
                    _ => Error::NotExecutable { program, source: io::Error::from_raw_os_error(errno) },
                })
            }
            _ => Err(Error::Internal("unexpected message from the helper process".into())),
        }
    }

    fn wait(&mut self, deadline_ns: Option<u64>) -> Result<Event, Error> {
        if let Some(event) = self.poll(deadline_ns)? {
            return Ok(event);
        }
        match self.recv()? {
            ToMain::Exited { at_ns, exit } => Ok(Event::Exited { at_ns, exit }),
            _ => Err(Error::Internal("unexpected message from the helper process".into())),
        }
    }

    fn signal(&mut self, signal: TreeSignal) -> Result<(), Error> {
        let sig = match signal {
            TreeSignal::Kill => return self.kill_tree(),
            TreeSignal::Interrupt if in_foreground() => return Ok(()),
            TreeSignal::Interrupt => Signal::INT,
            TreeSignal::Terminate => Signal::TERM,
        };
        if let Some(pid) = self.pid {
            let _ = kill_process(pid, sig); // a zombie accepts signals, so failure is harmless
        }
        Ok(())
    }

    fn finish(&mut self, orphans: OrphanPolicy, deadline_ns: Option<u64>) -> Result<FinalCounters, Error> {
        if self.record_processes {
            self.ended = self.pid.and_then(|pid| processes::ended(pid.as_raw_nonzero().get() as u32));
        }
        let mut killing = orphans == OrphanPolicy::Kill;
        if killing {
            self.kill_tree()?;
        }
        let wait = orphans != OrphanPolicy::Leave;
        shim::send(&self.socket, &ToShim::Reap { wait }).context("collect final counters")?;
        loop {
            // Without a cgroup, new children can appear while the tree is being killed.
            let deadline = if killing { Some(monotonic_ns() + 5_000_000) } else { deadline_ns };
            if self.poll(deadline)?.is_none() {
                break;
            }
            killing = true;
            self.kill_tree()?;
        }
        let ToMain::Final { usage, io, orphans, rss_floor, end_ns, left_running } = self.recv()? else {
            return Err(Error::Internal("unexpected message from the helper process".into()));
        };
        self.pid = None;
        let _ = self.shim.wait();
        let cg = self.cgroup.as_ref();
        let value = |f: &str| cg.and_then(|c| c.value(f));
        let keyed = |f: &str, k: &str| cg.and_then(|c| c.keyed(f, k));
        Ok(FinalCounters {
            cpu_us: keyed("cpu.stat", "usage_usec"),
            cpu_approximate: false,
            cpu_split_us: match cg {
                Some(_) => keyed("cpu.stat", "user_usec").zip(keyed("cpu.stat", "system_usec")),
                None => Some((usage.user_us, usage.sys_us)),
            },
            mem_peak: value("memory.peak"),
            swap_peak: value("memory.swap.peak"),
            tasks_peak: value("pids.peak"),
            oom_kills: keyed("memory.events", "oom_kill"),
            usage,
            usage_partial: false,
            io,
            storage_sampled: false,
            rss_floor,
            maxrss_partial: false,
            orphans,
            end_ns,
            left_running,
        })
    }

    fn processes(&mut self, sampled: Option<ProcessList>, exit_ns: u64) -> Option<ProcessList> {
        let main = ProcessUsage { first_ns: self.started_ns, last_ns: exit_ns, ..self.ended.take()? };
        Some(processes::with_main(sampled, main))
    }
}

impl Drop for LinuxTarget {
    fn drop(&mut self) {
        // Reached with a live shim only after an error: do not leave the target running unobserved.
        if matches!(self.shim.try_wait(), Ok(None)) {
            let _ = self.kill_tree();
            let _ = self.shim.kill();
            let _ = self.shim.wait();
        }
    }
}
