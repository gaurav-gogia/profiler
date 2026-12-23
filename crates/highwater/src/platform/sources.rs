//! Where each backend gets its numbers. The names are shown next to every metric.

#[derive(Clone, Copy, Debug)]
pub struct Sources {
    /// `None` if CPU time comes from `usage`.
    pub cpu: Option<&'static str>,
    pub cpu_rate: &'static str,
    pub mem_peak: &'static str,
    pub swap_peak: &'static str,
    pub oom: &'static str,
    /// Why the counters of the whole tree are missing, if they are.
    pub no_tree_counter: &'static str,
    pub rss: &'static str,
    pub process_peak: &'static str,
    pub tasks_peak: &'static str,
    pub tasks: &'static str,
    pub procs: &'static str,
    pub io: &'static str,
    /// Bytes that reached or left storage.
    pub storage: &'static str,
    pub usage: &'static str,
    /// Peak memory of the profiler itself.
    pub own_peak: &'static str,
    /// Why events are missing that only some systems count.
    pub no_event_counter: &'static str,
}

impl Sources {
    pub const CGROUP: Sources = Sources {
        cpu: Some("cpu.stat"),
        cpu_rate: "cpu.stat, 100 ms windows",
        mem_peak: "memory.peak",
        swap_peak: "memory.swap.peak",
        oom: "memory.events",
        no_tree_counter: "this kernel does not provide it",
        rss: "/proc statm",
        process_peak: "ru_maxrss",
        tasks_peak: "pids.peak",
        tasks: "pids.current",
        procs: "cgroup.procs",
        io: "/proc io",
        storage: "/proc io",
        usage: "wait4 rusage",
        own_peak: "VmHWM",
        no_event_counter: "this kernel does not provide it",
    };

    pub const PROC: Sources = Sources {
        cpu: None,
        cpu_rate: "/proc stat, 100 ms windows",
        no_tree_counter: "needs cgroup accounting",
        rss: "/proc stat",
        tasks: "/proc stat",
        procs: "/proc children",
        ..Sources::CGROUP
    };

    pub const JOB: Sources = Sources {
        cpu: Some("process cycle counters"),
        cpu_rate: "cycle counters, 100 ms windows",
        mem_peak: "job peak commit",
        swap_peak: "",
        oom: "",
        no_tree_counter: "Windows does not provide it",
        rss: "process working sets",
        process_peak: "peak working set",
        tasks_peak: "",
        tasks: "thread enumeration",
        procs: "job process list",
        io: "job IO counters",
        storage: "",
        usage: "job accounting",
        own_peak: "peak working set",
        no_event_counter: "Windows does not provide it",
    };

    pub const LIBPROC: Sources = Sources {
        cpu: None,
        cpu_rate: "proc_pid_rusage, 100 ms windows",
        mem_peak: "",
        swap_peak: "",
        oom: "",
        no_tree_counter: "macOS does not provide it",
        rss: "proc_pid_rusage",
        process_peak: "ru_maxrss",
        tasks_peak: "",
        tasks: "proc_pidinfo",
        procs: "proc_listchildpids",
        io: "",
        storage: "proc_pid_rusage",
        usage: "wait4 rusage",
        own_peak: "ru_maxrss",
        no_event_counter: "macOS does not provide it",
    };
}
