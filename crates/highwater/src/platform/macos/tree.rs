//! The processes of a run, followed from parent to child with libproc.
use super::monotonic_ns;
use crate::platform::{Sample, SampleSource};
use std::collections::HashSet;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// Adopts every process whose parent has exited.
const LAUNCHD: u32 = 1;
/// From `sys/proc_info.h`. The libc crate does not have it.
const PROC_PPID_ONLY: u32 = 6;

/// Cumulative usage of one process.
#[derive(Clone, Copy)]
struct Usage {
    /// Together with the pid this identifies a process, because pids are reused.
    started: u64,
    /// CPU time including the children it has reaped, in units of the Mach clock.
    cpu_ticks: u64,
    rss: u64,
    footprint: u64,
    /// Storage IO of this process alone.
    read: u64,
    written: u64,
}

/// Works for zombies too, until they are reaped.
fn usage(pid: i32) -> io::Result<Usage> {
    // SAFETY: the flavor matches the type of `info`, and the kernel fills in no more than that.
    let info = unsafe {
        let mut info: libc::rusage_info_v4 = std::mem::zeroed();
        if libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut info).cast()) != 0 {
            return Err(io::Error::last_os_error());
        }
        info
    };
    Ok(Usage {
        started: info.ri_proc_start_abstime,
        cpu_ticks: info.ri_user_time + info.ri_system_time + info.ri_child_user_time + info.ri_child_system_time,
        rss: info.ri_resident_size,
        footprint: info.ri_phys_footprint,
        read: info.ri_diskio_bytesread,
        written: info.ri_diskio_byteswritten,
    })
}

/// Parent and number of threads. `None` for zombies.
fn parent_and_threads(pid: i32) -> Option<(u32, u32)> {
    let size = size_of::<libc::proc_taskallinfo>() as i32;
    // SAFETY: the flavor matches the type of `info`, and `size` is its size.
    unsafe {
        let mut info: libc::proc_taskallinfo = std::mem::zeroed();
        let got = libc::proc_pidinfo(pid, libc::PROC_PIDTASKALLINFO, 0, (&raw mut info).cast(), size);
        (got == size).then_some((info.pbsd.pbi_ppid, info.ptinfo.pti_threadnum as u32))
    }
}

/// Fills `list` with the pids of the children of `pid`.
fn children(pid: i32, list: &mut Vec<i32>) {
    let mut room = list.capacity().max(256);
    loop {
        list.resize(room, 0);
        let bytes = size_of_val(&list[..]);
        // SAFETY: `bytes` is the size of the buffer.
        let got = unsafe { libc::proc_listpids(PROC_PPID_ONLY, pid as u32, list.as_mut_ptr().cast(), bytes as i32) };
        let got = usize::try_from(got).unwrap_or(0);
        if got < bytes {
            list.truncate(got / size_of::<i32>());
            return;
        }
        room *= 2; // a full buffer may have been too small
    }
}

/// The Mach clock ticks once per nanosecond on Intel, but not on Apple silicon.
fn ticks_to_us(ticks: u64) -> u64 {
    static RATIO: OnceLock<(u32, u32)> = OnceLock::new();
    let (numer, denom) = *RATIO.get_or_init(|| {
        #[allow(deprecated)] // the suggested crate only wraps the same call
        // SAFETY: `info` is a valid out-pointer.
        unsafe {
            let mut info: libc::mach_timebase_info = std::mem::zeroed();
            libc::mach_timebase_info(&mut info);
            (info.numer.max(1), info.denom.max(1))
        }
    });
    (u128::from(ticks) * u128::from(numer) / u128::from(denom) / 1000) as u64
}

struct Process {
    pid: i32,
    usage: Usage,
    /// Its parent has exited, so its usage will never be added to that of the main process.
    orphan: bool,
}

/// The state right now. Zombies do not count.
#[derive(Clone, Copy, Default)]
pub struct Now {
    pub processes: u32,
    pub threads: u32,
    pub rss: u64,
    pub rss_max: u64,
    pub footprint: u64,
}

#[derive(Default)]
pub struct Tree {
    root: i32,
    /// Parents come before their children. Reading in this order can miss the usage of a child
    /// that is reaped in between, for one sample. The other order could count it twice.
    processes: Vec<Process>,
    /// Usage of processes that are gone and that no living process has inherited.
    gone_ticks: u64,
    gone_orphan_ticks: u64,
    gone_read: u64,
    gone_written: u64,
    /// Highest sum so far, because time never runs back.
    seen_ticks: u64,
    orphans: u32,
    denied: HashSet<i32>,
    list: Vec<i32>,
}

pub fn lock(tree: &Mutex<Tree>) -> MutexGuard<'_, Tree> {
    tree.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Tree {
    /// Starts following a process that was just created.
    pub fn begin(&mut self, root: i32) {
        self.root = root;
        self.add(root);
    }

    fn add(&mut self, pid: i32) {
        match usage(pid) {
            Ok(usage) => self.processes.push(Process { pid, usage, orphan: false }),
            Err(e) if e.raw_os_error() == Some(libc::EPERM) => {
                self.denied.insert(pid);
            }
            Err(_) => {} // it has exited already
        }
    }

    fn retire(&mut self, at: usize) {
        let gone = self.processes.remove(at);
        self.gone_read += gone.usage.read;
        self.gone_written += gone.usage.written;
        if gone.orphan {
            self.gone_orphan_ticks += gone.usage.cpu_ticks;
        }
        if gone.orphan || gone.pid == self.root {
            self.gone_ticks += gone.usage.cpu_ticks;
        }
    }

    /// Finds new processes and reads the usage of all of them.
    pub fn refresh(&mut self) -> Now {
        let mut now = Now::default();
        let mut at = 0;
        while let Some(p) = self.processes.get_mut(at) {
            match usage(p.pid) {
                Ok(new) if new.started == p.usage.started => p.usage = new,
                _ => {
                    self.retire(at);
                    continue;
                }
            }
            if let Some((parent, threads)) = parent_and_threads(p.pid) {
                if parent == LAUNCHD && !p.orphan {
                    p.orphan = true;
                    self.orphans += 1;
                }
                now.processes += 1;
                now.threads += threads;
                now.rss += p.usage.rss;
                now.rss_max = now.rss_max.max(p.usage.rss);
                now.footprint += p.usage.footprint;
                let mut list = std::mem::take(&mut self.list);
                children(p.pid, &mut list);
                for child in &list {
                    if !self.processes.iter().any(|p| p.pid == *child) {
                        self.add(*child); // read later in this same loop
                    }
                }
                self.list = list;
            }
            at += 1;
        }
        let living: u64 = self.processes.iter().map(|p| p.usage.cpu_ticks).sum();
        self.seen_ticks = self.seen_ticks.max(self.gone_ticks + living);
        now
    }

    /// Takes the last reading of the main process. Call while it is a zombie.
    pub fn end_root(&mut self) {
        self.refresh();
        if let Some(at) = self.processes.iter().position(|p| p.pid == self.root) {
            self.retire(at);
        }
    }

    /// Kills every process that can still be found.
    pub fn kill(&mut self) {
        self.refresh(); // checks the start times, so a reused pid is not hit
        for p in &self.processes {
            // SAFETY: no preconditions. The process may have exited already, which is harmless.
            unsafe { libc::kill(p.pid, libc::SIGKILL) };
        }
    }

    /// CPU time of the whole tree as far as samples have seen it.
    pub fn seen_us(&self) -> u64 {
        ticks_to_us(self.seen_ticks)
    }

    /// CPU time that no `wait4` will report.
    pub fn orphan_us(&self) -> u64 {
        let living: u64 = self.processes.iter().filter(|p| p.orphan).map(|p| p.usage.cpu_ticks).sum();
        ticks_to_us(self.gone_orphan_ticks + living)
    }

    /// Bytes read from and written to storage.
    pub fn storage(&self) -> (u64, u64) {
        let sum = |f: fn(&Usage) -> u64| self.processes.iter().map(|p| f(&p.usage)).sum::<u64>();
        (self.gone_read + sum(|u| u.read), self.gone_written + sum(|u| u.written))
    }

    /// Processes that lost their parent so far.
    pub fn orphans(&self) -> u32 {
        self.orphans
    }

    /// Processes that could not be read because they belong to another user.
    pub fn denied(&self) -> usize {
        self.denied.len()
    }
}

pub struct TreeSource(pub Arc<Mutex<Tree>>);

impl SampleSource for TreeSource {
    fn has_fast_tier(&self) -> bool {
        false
    }

    fn sample(&mut self, out: &mut Sample, _slow: bool) -> io::Result<()> {
        let mut tree = lock(&self.0);
        let now = tree.refresh();
        out.t_ns = monotonic_ns();
        out.has_slow = true;
        out.cpu_us = tree.seen_us();
        out.mem = now.footprint;
        out.tasks = now.threads;
        out.procs = now.processes;
        out.rss = now.rss;
        out.rss_max = now.rss_max;
        Ok(())
    }
}
