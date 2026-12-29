//! Launching the target suspended inside a job, and controlling the running tree.
use super::clock::cycles_to_ns;
use super::handle::Handle;
use super::job::Job;
use super::processes::Recorder;
use super::source::JobSource;
use super::tree::{Watcher, lock};
use super::{check, monotonic_ns};
use crate::platform::{
    Context, Error, Event, Exit, FinalCounters, IoTotals, LaunchSpec, OrphanPolicy, ProcessList, SampleSource, Sources,
    Started, SyscallIo, Target, TreeSignal, Usage,
};
use std::io;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use windows_sys::Win32::Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects,
};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// Resumes every thread of a process. Not documented, but debuggers have relied on it
    /// for decades. `ResumeThread` needs a handle that the standard library does not expose.
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// Events set by the console handler. Each wakes one wait and resets itself.
struct Signals {
    interrupt: Handle,
    terminate: Handle,
}

static SIGNALS: OnceLock<Signals> = OnceLock::new();

fn signals() -> io::Result<&'static Signals> {
    if let Some(s) = SIGNALS.get() {
        return Ok(s);
    }
    // SAFETY: null attributes and names are allowed.
    let event = || Handle::new(unsafe { CreateEventW(null(), 0, 0, null()) });
    let created = Signals { interrupt: event()?, terminate: event()? };
    let signals = SIGNALS.get_or_init(|| created);
    // SAFETY: `on_console_event` has the required signature and lives forever.
    check(unsafe { SetConsoleCtrlHandler(Some(on_console_event), 1) })?;
    Ok(signals)
}

/// Runs on a thread that Windows creates.
unsafe extern "system" fn on_console_event(kind: u32) -> windows_sys::core::BOOL {
    let Some(signals) = SIGNALS.get() else { return 0 };
    if kind == CTRL_C_EVENT || kind == CTRL_BREAK_EVENT {
        // SAFETY: the event is open for the life of the process.
        unsafe { SetEvent(signals.interrupt.raw()) };
    } else {
        // SAFETY: as above.
        unsafe { SetEvent(signals.terminate.raw()) };
        // Windows ends this process when the handler returns, so give the run time to be saved.
        std::thread::sleep(Duration::from_secs(4));
    }
    1
}

struct JobTarget {
    child: Child,
    job: Arc<Job>,
    watcher: Watcher,
    signals: &'static Signals,
    running: Arc<AtomicBool>,
    warnings: Vec<String>,
    sources: Sources,
    finished: bool,
    /// What `finish` has recorded, and how many processes there were.
    recorded: Option<(Recorder, u32)>,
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
    let signals = signals().context("install the console handler")?;
    let job = Arc::new(Job::new().context("create a job object")?);
    let watcher = Watcher::start(job.clone(), spec.processes).context("start the job watcher")?;

    let program = spec.program.to_string_lossy().into_owned();
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args).stdin(spec.stdin).stdout(spec.stdout).stderr(spec.stderr);
    if let Some(dir) = &spec.cwd {
        cmd.current_dir(dir);
    }
    if spec.env_clear {
        cmd.env_clear();
    }
    cmd.envs(spec.env);
    // No code of the target runs before it is in the job, so nothing goes unmeasured.
    cmd.creation_flags(CREATE_SUSPENDED);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Error::NotFound(program)),
        Err(source) => return Err(Error::NotExecutable { program, source }),
    };
    if let Err(e) = job.add(child.as_raw_handle()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e).context("put the target into the job object");
    }
    Ok(Box::new(JobTarget {
        child,
        job,
        watcher,
        signals,
        running: Arc::default(),
        warnings: Vec::new(),
        sources: Sources::JOB,
        finished: false,
        recorded: None,
    }))
}

/// Ten steps of the coarse clock.
const SPLIT_MIN_US: u64 = 156_250;

enum Wake {
    /// The first handle passed to `poll`.
    Object,
    Event(Event),
}

impl JobTarget {
    /// Waits for `object` if there is one, a console event, or the deadline.
    fn poll(&self, object: Option<HANDLE>, deadline_ns: Option<u64>) -> Result<Wake, Error> {
        let mut handles = vec![self.signals.interrupt.raw(), self.signals.terminate.raw()];
        handles.splice(0..0, object);
        let first = if object.is_some() { 0 } else { 1 };
        loop {
            let timeout = deadline_ns.map_or(INFINITE, |d| {
                let ms = d.saturating_sub(monotonic_ns()).div_ceil(1_000_000);
                ms.min(u64::from(INFINITE - 1)) as u32
            });
            // SAFETY: all handles are open. The lowest index wins, so an exit beats an event.
            let woken = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, timeout) };
            return match woken {
                WAIT_FAILED => Err(io::Error::last_os_error()).context("wait for the target"),
                WAIT_TIMEOUT if deadline_ns.is_some_and(|d| d > monotonic_ns()) => continue,
                WAIT_TIMEOUT => Ok(Wake::Event(Event::Deadline)),
                n => Ok(match n - WAIT_OBJECT_0 + first {
                    0 => Wake::Object,
                    1 => Wake::Event(Event::Interrupt),
                    _ => Wake::Event(Event::Terminate),
                }),
            };
        }
    }

    fn active(&self) -> Result<u32, Error> {
        Ok(self.job.accounting().context("read the job accounting")?.BasicInfo.ActiveProcesses)
    }
}

impl Target for JobTarget {
    fn backend(&self) -> &'static str {
        "job"
    }

    fn sources(&self) -> Sources {
        self.sources
    }

    fn warnings(&self) -> Vec<String> {
        self.warnings.clone()
    }

    fn sample_source(&mut self) -> Result<Box<dyn SampleSource>, Error> {
        Ok(Box::new(JobSource::new(self.job.clone(), self.watcher.tree(), self.running.clone())))
    }

    fn start(&mut self) -> Result<Started, Error> {
        let before_spawn_ns = monotonic_ns();
        self.running.store(true, Ordering::Release);
        // SAFETY: the child is suspended and its handle is open.
        let status = unsafe { NtResumeProcess(self.child.as_raw_handle()) };
        if status < 0 {
            return Err(Error::Internal(format!("cannot resume the target: status {status:#x}")));
        }
        Ok(Started { before_spawn_ns, after_spawn_ns: monotonic_ns() })
    }

    fn wait(&mut self, deadline_ns: Option<u64>) -> Result<Event, Error> {
        match self.poll(Some(self.child.as_raw_handle()), deadline_ns)? {
            Wake::Event(event) => Ok(event),
            Wake::Object => {
                let at_ns = monotonic_ns();
                let status = self.child.wait().context("read the exit code")?;
                Ok(Event::Exited { at_ns, exit: Exit::Code(status.code().unwrap_or(-1)) })
            }
        }
    }

    fn signal(&mut self, signal: TreeSignal) -> Result<(), Error> {
        match signal {
            // The console has already sent the event to the target.
            TreeSignal::Interrupt => Ok(()),
            // Windows has no way to ask a console program to exit without also asking every
            // other program on the same console.
            TreeSignal::Terminate | TreeSignal::Kill => self.job.kill().context("kill the process tree"),
        }
    }

    fn finish(&mut self, orphans: OrphanPolicy, deadline_ns: Option<u64>) -> Result<FinalCounters, Error> {
        let main = self.child.id();
        let left_over = lock(&self.watcher.tree()).live.keys().filter(|p| **p != main).count() as u32;
        let mut killing = orphans == OrphanPolicy::Kill;
        if killing {
            self.job.kill().context("kill the process tree")?;
        }
        while orphans != OrphanPolicy::Leave && self.active()? > 0 {
            // Job messages are not guaranteed to arrive, so the count itself is polled.
            let tick = monotonic_ns() + if killing { 1_000_000 } else { 5_000_000 };
            let event = self.poll(None, Some(tick))?;
            let stop = match event {
                Wake::Event(Event::Deadline) => deadline_ns.is_some_and(|d| monotonic_ns() >= d),
                _ => true,
            };
            if stop && !killing {
                killing = true;
                self.job.kill().context("kill the process tree")?;
            }
        }
        let end_ns = monotonic_ns();
        self.watcher.stop(&self.job);
        self.finished = true;

        let account = self.job.accounting().context("read the job accounting")?;
        let (basic, io) = (account.BasicInfo, account.IoInfo);
        let tree = self.watcher.tree();
        let mut tree = lock(&tree);
        // Before the total is read, which must not be smaller.
        self.recorded = tree.take_recorder().map(|r| (r, basic.TotalProcesses));
        let complete = tree.seen >= basic.TotalProcesses;
        let (user, system) = (basic.TotalUserTime as u64 / 10, basic.TotalKernelTime as u64 / 10);
        let precise = cycles_to_ns(tree.cycles()).filter(|_| complete).map(|ns| ns / 1000);
        if precise.is_none() {
            self.sources.cpu = Some("job CPU time, 15.6 ms steps");
        }
        if !complete {
            self.warnings.push(format!(
                "{} of {} processes could not be opened; CPU time is less precise and the largest process may be missing",
                basic.TotalProcesses - tree.seen,
                basic.TotalProcesses
            ));
        }
        let cpu_us = precise.unwrap_or(user + system);
        // The coarse clock only says how the time was divided, and only after enough steps.
        let split = (user + system >= SPLIT_MIN_US).then(|| {
            let user = (cpu_us as f64 * user as f64 / (user + system) as f64) as u64;
            (user, cpu_us - user)
        });
        Ok(FinalCounters {
            cpu_us: Some(cpu_us),
            cpu_approximate: precise.is_none(),
            cpu_split_us: split,
            mem_peak: self.job.peak_commit().ok(),
            swap_peak: None,
            tasks_peak: None,
            oom_kills: None,
            usage: Usage {
                user_us: cpu_us,
                maxrss: tree.peak_working_set(),
                minflt: u64::from(basic.TotalPageFaultCount),
                ..Usage::default()
            },
            usage_partial: false,
            io: IoTotals {
                syscalls: Some(SyscallIo {
                    rchar: io.ReadTransferCount,
                    wchar: io.WriteTransferCount,
                    syscr: io.ReadOperationCount,
                    syscw: io.WriteOperationCount,
                }),
                read_bytes: None,
                write_bytes: None,
            },
            storage_sampled: false,
            rss_floor: 0,
            maxrss_partial: !complete,
            orphans: left_over,
            end_ns,
            left_running: basic.ActiveProcesses > 0,
        })
    }

    fn processes(&mut self, _sampled: Option<ProcessList>, exit_ns: u64) -> Option<ProcessList> {
        let (recorder, total) = self.recorded.take()?;
        Some(recorder.finish(total, self.child.id(), exit_ns))
    }
}

impl Drop for JobTarget {
    fn drop(&mut self) {
        if !self.finished {
            // Only after an error: do not leave the target running unobserved, or suspended.
            let _ = self.job.kill();
            let _ = self.child.wait();
        }
        self.watcher.stop(&self.job);
    }
}
