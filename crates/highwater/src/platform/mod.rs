//! What the engine needs from an operating system, and the per-OS backends.
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod processes;
mod sources;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
pub mod windows;
#[cfg(target_os = "linux")]
pub use linux::{
    Timer, launch, monotonic_ns, online_cpus, process_cpu_ns, process_rss_peak, terminal_width, thread_cpu_ns,
};
#[cfg(target_os = "macos")]
pub use macos::{
    Timer, launch, monotonic_ns, online_cpus, process_cpu_ns, process_rss_peak, terminal_width, thread_cpu_ns,
};
pub use processes::{ProcessList, ProcessUsage};
pub use sources::Sources;
#[cfg(windows)]
pub use windows::{
    Timer, launch, monotonic_ns, online_cpus, process_cpu_ns, process_rss_peak, terminal_width, thread_cpu_ns,
};

/// Columns to use when standard error is not a terminal.
const DEFAULT_WIDTH: usize = 100;

/// One wake-up of the sampling timer.
pub struct Tick {
    pub at_ns: u64,
    /// Deadlines that passed without a wake-up of their own.
    pub missed: u64,
    pub late_ns: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum BackendChoice {
    /// Use the most accurate one that works here.
    Auto,
    /// Require cgroup v2 accounting.
    #[cfg(target_os = "linux")]
    Cgroup,
    /// Walk /proc without a cgroup.
    #[cfg(target_os = "linux")]
    Proc,
    /// Follow the process tree with libproc.
    #[cfg(target_os = "macos")]
    Libproc,
    /// Use a job object.
    #[cfg(windows)]
    Job,
}

/// What to do with descendants that outlive the main process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum OrphanPolicy {
    /// Kill them.
    Kill,
    /// Keep measuring until they exit.
    Wait,
    /// Let them run and stop measuring.
    Leave,
}

pub struct LaunchSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub env_clear: bool,
    pub stdin: Stdio,
    pub stdout: Stdio,
    pub stderr: Stdio,
    pub backend: BackendChoice,
    /// Whether to record what every single process used.
    pub processes: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot find program '{0}'")]
    NotFound(String),
    #[error("cannot execute '{program}': {source}")]
    NotExecutable { program: String, source: std::io::Error },
    #[error("cgroup accounting is not available: {0}")]
    NoCgroup(String),
    #[error("{context}: {source}")]
    Os { context: String, source: std::io::Error },
    #[error("internal error: {0}")]
    Internal(String),
}

/// Adds a description of the failed action to an OS error.
pub trait Context<T> {
    fn context(self, what: impl Into<String>) -> Result<T, Error>;
}
impl<T, E: Into<std::io::Error>> Context<T> for Result<T, E> {
    fn context(self, what: impl Into<String>) -> Result<T, Error> {
        self.map_err(|e| Error::Os { context: what.into(), source: e.into() })
    }
}

/// Timestamps are monotonic nanoseconds, comparable across processes.
#[derive(Clone, Copy, Debug)]
pub struct Started {
    pub before_spawn_ns: u64,
    pub after_spawn_ns: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Exit {
    Code(i32),
    Signal(i32),
}

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Exited {
        at_ns: u64,
        exit: Exit,
    },
    /// The user pressed Ctrl-C.
    Interrupt,
    /// Someone asked the profiler to stop.
    Terminate,
    Deadline,
}

#[derive(Clone, Copy, Debug)]
pub enum TreeSignal {
    /// Ask the main process to interrupt, unless the terminal already did.
    Interrupt,
    /// Ask the main process to exit.
    Terminate,
    /// Kill every process in the tree.
    Kill,
}

/// One tick. Counters are cumulative since the start of the run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub t_ns: u64,
    pub late_ns: u32,
    pub cost_ns: u32,
    pub cpu_us: u64,
    pub mem: u64,
    pub tasks: u32,
    /// Fields below are valid only when this is set.
    pub has_slow: bool,
    pub procs: u32,
    pub rss: u64,
    /// Largest single process.
    pub rss_max: u64,
    /// `None` if the system does not count bytes per system call.
    pub rchar: Option<u64>,
    pub wchar: Option<u64>,
}

pub trait SampleSource: Send {
    /// Whether ticks without the slow tier still carry data.
    fn has_fast_tier(&self) -> bool;
    /// Fills `out`. Must not allocate on backends with a fast tier.
    fn sample(&mut self, out: &mut Sample, slow: bool) -> std::io::Result<()>;
    /// What this source has recorded about single processes. Called once, after the last sample.
    fn processes(&mut self) -> Option<ProcessList> {
        None
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub user_us: u64,
    pub sys_us: u64,
    pub maxrss: u64,
    /// All page faults if `majflt` is `None`.
    pub minflt: u64,
    pub majflt: Option<u64>,
    pub nvcsw: Option<u64>,
    pub nivcsw: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SyscallIo {
    pub rchar: u64,
    pub wchar: u64,
    pub syscr: u64,
    pub syscw: u64,
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct IoTotals {
    pub syscalls: Option<SyscallIo>,
    /// Bytes that reached or left storage.
    pub read_bytes: Option<u64>,
    pub write_bytes: Option<u64>,
}

/// Counters that cover the whole run. `None` means the source does not exist.
#[derive(Clone, Copy, Debug, Default)]
pub struct FinalCounters {
    /// Whole tree. `None` means that `usage` has to do.
    pub cpu_us: Option<u64>,
    /// `cpu_us` comes from a coarse clock.
    pub cpu_approximate: bool,
    /// User and system part.
    pub cpu_split_us: Option<(u64, u64)>,
    pub mem_peak: Option<u64>,
    pub swap_peak: Option<u64>,
    pub tasks_peak: Option<u64>,
    pub oom_kills: Option<u64>,
    pub usage: Usage,
    /// `usage` is known to miss processes.
    pub usage_partial: bool,
    pub io: IoTotals,
    /// Storage bytes of descendants come from samples.
    pub storage_sampled: bool,
    /// Lowest value `usage.maxrss` can report.
    pub rss_floor: u64,
    /// `usage.maxrss` does not cover every process.
    pub maxrss_partial: bool,
    /// Processes that outlived the main process and were killed or awaited.
    pub orphans: u32,
    /// When the last measured process was reaped.
    pub end_ns: u64,
    /// Descendants were still running when measurement stopped.
    pub left_running: bool,
}

/// A launched but still gated process tree.
pub trait Target {
    fn backend(&self) -> &'static str;
    /// Where the numbers come from. Final after `finish`.
    fn sources(&self) -> Sources;
    /// Problems that affect accuracy. Complete after `finish`.
    fn warnings(&self) -> Vec<String>;
    fn sample_source(&mut self) -> Result<Box<dyn SampleSource>, Error>;
    /// Lets the program run.
    fn start(&mut self) -> Result<Started, Error>;
    fn wait(&mut self, deadline_ns: Option<u64>) -> Result<Event, Error>;
    fn signal(&mut self, signal: TreeSignal) -> Result<(), Error>;
    /// Applies the orphan policy and collects final counters. Call after `Event::Exited`.
    /// With `OrphanPolicy::Wait`, Ctrl-C or the deadline kills what is left.
    fn finish(&mut self, orphans: OrphanPolicy, deadline_ns: Option<u64>) -> Result<FinalCounters, Error>;
    /// The processes of the tree, unless the launch spec did not ask for them. `sampled` is what
    /// the sample source has recorded, and `exit_ns` the end of the main process. Call after
    /// `finish`.
    fn processes(&mut self, sampled: Option<ProcessList>, exit_ns: u64) -> Option<ProcessList>;
}
