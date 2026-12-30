//! The processes of a run, followed from parent to child with libproc.
use super::kqueue::{Kqueue, event};
use super::monotonic_ns;
use super::processes::Recorder;
use crate::platform::{ProcessList, Sample, SampleSource};
use std::collections::HashSet;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// Adopts every process whose parent has exited.
const LAUNCHD: u32 = 1;
/// From `sys/proc_info.h`. The libc crate does not have it.
const PROC_PPID_ONLY: u32 = 6;
/// From `sys/proc_info_private.h`, like `Identity`.
const PROC_PIDUNIQIDENTIFIERINFO: i32 = 17;

/// Cumulative usage of one process.
#[derive(Clone, Copy)]
struct Usage {
    /// Together with the pid this identifies a process, because pids are reused.
    started: u64,
    /// CPU time including the children it has reaped, in units of the Mach clock.
    cpu_ticks: u64,
    /// CPU time of this process alone.
    own_ticks: u64,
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
    let own_ticks = info.ri_user_time + info.ri_system_time;
    Ok(Usage {
        started: info.ri_proc_start_abstime,
        cpu_ticks: own_ticks + info.ri_child_user_time + info.ri_child_system_time,
        own_ticks,
        rss: info.ri_resident_size,
        footprint: info.ri_phys_footprint,
        read: info.ri_diskio_bytesread,
        written: info.ri_diskio_byteswritten,
    })
}

/// `struct proc_uniqidentifierinfo`. The kernel never reuses these numbers, and `parent_version`
/// still names the original parent after launchd has adopted the process.
#[repr(C)]
struct Identity {
    executable: [u8; 16],
    unique: u64,
    parent_unique: u64,
    version: i32,
    parent_version: i32,
    reserved: [u64; 2],
}

/// Works for zombies and for processes of other users too.
fn identity(pid: i32) -> Option<Identity> {
    const FIND_ZOMBIES: u64 = 1;
    let size = size_of::<Identity>() as i32;
    // SAFETY: the flavor matches the type of `id`, and `size` is its size.
    unsafe {
        let mut id: Identity = std::mem::zeroed();
        let got = libc::proc_pidinfo(pid, PROC_PIDUNIQIDENTIFIERINFO, FIND_ZOMBIES, (&raw mut id).cast(), size);
        (got == size).then_some(id)
    }
}

/// Number of threads. `None` for zombies.
fn threads(pid: i32) -> Option<u32> {
    let size = size_of::<libc::proc_taskallinfo>() as i32;
    // SAFETY: the flavor matches the type of `info`, and `size` is its size.
    unsafe {
        let mut info: libc::proc_taskallinfo = std::mem::zeroed();
        let got = libc::proc_pidinfo(pid, libc::PROC_PIDTASKALLINFO, 0, (&raw mut info).cast(), size);
        (got == size).then_some(info.ptinfo.pti_threadnum as u32)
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
fn ticks_to_ns(ticks: u64) -> u64 {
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
    (u128::from(ticks) * u128::from(numer) / u128::from(denom)) as u64
}

fn ticks_to_us(ticks: u64) -> u64 {
    ticks_to_ns(ticks) / 1000
}

struct Process {
    pid: i32,
    usage: Usage,
    /// Position in the list of the recorder.
    record: Option<usize>,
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

pub struct Tree {
    /// Reports every fork in the tree, see `forked`.
    queue: Arc<Kqueue>,
    root: i32,
    root_version: i32,
    /// Parents come before their children. Reading in this order can miss the usage of a child
    /// that is reaped in between, for one sample. The other order could count it twice.
    processes: Vec<Process>,
    /// Usage of processes that are gone and that no living process has inherited.
    gone_ticks: u64,
    gone_orphan_ticks: u64,
    /// Last reading of the main process, including all children it has reaped.
    root_ticks: u64,
    gone_read: u64,
    gone_written: u64,
    /// Highest sum so far, because time never runs back.
    seen_ticks: u64,
    orphans: u32,
    denied: HashSet<i32>,
    /// `unique` and `version` of every process of the tree, also of those that are gone.
    known: HashSet<u64>,
    known_versions: HashSet<i32>,
    /// Children of launchd that are not part of the tree as far as we can tell.
    foreign: HashSet<i32>,
    /// Those of them that may be part of it after all.
    untraced: Vec<i32>,
    list: Vec<i32>,
    /// Only set to record single processes.
    recorder: Option<Recorder>,
}

pub fn lock(tree: &Mutex<Tree>) -> MutexGuard<'_, Tree> {
    tree.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Tree {
    pub fn new(queue: Arc<Kqueue>, processes: bool) -> Tree {
        Tree {
            queue,
            root: 0,
            root_version: 0,
            processes: Vec::new(),
            gone_ticks: 0,
            gone_orphan_ticks: 0,
            root_ticks: 0,
            gone_read: 0,
            gone_written: 0,
            seen_ticks: 0,
            orphans: 0,
            denied: HashSet::new(),
            known: HashSet::new(),
            known_versions: HashSet::new(),
            foreign: HashSet::new(),
            untraced: Vec::new(),
            list: Vec::new(),
            recorder: processes.then(Recorder::default),
        }
    }

    /// Remembers which children launchd has already. Call before the target starts.
    pub fn survey(&mut self) {
        children(LAUNCHD as i32, &mut self.list);
        self.foreign.extend(&self.list);
    }

    /// Starts following a process that was just created.
    pub fn begin(&mut self, root: i32) {
        self.root = root;
        self.root_version = identity(root).map_or(0, |id| id.version);
        self.add(root, false);
        self.forked(root); // it may have been faster than us
    }

    /// Looks for new children at once. A daemon loses its parent within a fraction of a
    /// millisecond, and is recognized later only if that parent was seen.
    pub fn forked(&mut self, parent: i32) {
        let mut at = self.processes.len();
        self.add_children(parent);
        while let Some(new) = self.processes.get(at) {
            let pid = new.pid;
            self.add_children(pid);
            at += 1;
        }
    }

    fn add_children(&mut self, parent: i32) {
        let mut list = std::mem::take(&mut self.list);
        children(parent, &mut list);
        for child in &list {
            if !self.processes.iter().any(|p| p.pid == *child) {
                self.add(*child, false);
            }
        }
        self.list = list;
    }

    /// Finds processes that launchd took over before they were seen. Returns whether there were any.
    fn adopt(&mut self) -> bool {
        let before = self.processes.len();
        let mut list = std::mem::take(&mut self.list);
        children(LAUNCHD as i32, &mut list);
        list.sort_unstable();
        self.foreign.retain(|pid| list.binary_search(pid).is_ok());
        // Includes those that have exited since, until launchd reaps them.
        for p in self.processes.iter_mut().filter(|p| !p.orphan && list.binary_search(&p.pid).is_ok()) {
            p.orphan = true;
            self.orphans += 1;
        }
        for &pid in &list {
            if self.foreign.contains(&pid) || self.processes.iter().any(|p| p.pid == pid) {
                continue;
            }
            let Some(id) = identity(pid) else { continue };
            if self.known.contains(&id.parent_unique) || self.known_versions.contains(&id.parent_version) {
                self.add(pid, true);
            } else {
                self.foreign.insert(pid);
                // Its parent was created after the target and is gone. That does not prove that
                // it came from the target, so it must be neither measured nor killed.
                if id.parent_version > self.root_version && usage(pid).is_ok() {
                    self.untraced.push(pid);
                }
            }
        }
        self.list = list;
        self.processes.len() > before
    }

    fn add(&mut self, pid: i32, orphan: bool) {
        // Even if the process is gone a moment later, its children can be recognized by this.
        let id = identity(pid);
        let mut new = false;
        if let Some(id) = &id {
            new = self.known.insert(id.unique);
            self.known_versions.insert(id.version);
        }
        let usage = usage(pid);
        let record = match (&mut self.recorder, &usage) {
            (Some(recorder), Ok(usage)) => {
                let unique = id.map(|id| (id.unique, id.parent_unique));
                recorder.begin(pid, unique, ticks_to_ns(usage.started))
            }
            (Some(recorder), Err(_)) if new => {
                recorder.missed();
                None
            }
            _ => None,
        };
        match usage {
            Ok(usage) => {
                self.processes.push(Process { pid, usage, record, orphan });
                self.orphans += u32::from(orphan);
                // Fails if the process has exited, and then it cannot fork either.
                let _ = self.queue.apply(event(
                    pid as usize,
                    libc::EVFILT_PROC,
                    libc::EV_ADD | libc::EV_CLEAR,
                    libc::NOTE_FORK,
                    0,
                ));
            }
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
        loop {
            self.read_from(&mut at, &mut now);
            if !self.adopt() {
                break;
            }
        }
        let living: u64 = self.processes.iter().map(|p| p.usage.cpu_ticks).sum();
        self.seen_ticks = self.seen_ticks.max(self.gone_ticks + living);
        now
    }

    /// Reads all processes from position `at` on, including children found on the way.
    fn read_from(&mut self, at: &mut usize, now: &mut Now) {
        while let Some(p) = self.processes.get_mut(*at) {
            match usage(p.pid) {
                Ok(new) if new.started == p.usage.started => p.usage = new,
                _ => {
                    self.retire(*at);
                    continue;
                }
            }
            let threads = threads(p.pid);
            if let Some((recorder, record)) = self.recorder.as_mut().zip(p.record) {
                let alive_ns = threads.map(|_| monotonic_ns());
                recorder.update(record, ticks_to_ns(p.usage.own_ticks), p.usage.rss, alive_ns);
            }
            if let Some(threads) = threads {
                now.processes += 1;
                now.threads += threads;
                now.rss += p.usage.rss;
                now.rss_max = now.rss_max.max(p.usage.rss);
                now.footprint += p.usage.footprint;
                let pid = p.pid;
                self.add_children(pid);
            }
            *at += 1;
        }
    }

    /// Takes the last reading of the main process. Call while it is a zombie.
    pub fn end_root(&mut self) {
        self.refresh();
        if let Some(at) = self.processes.iter().position(|p| p.pid == self.root) {
            self.root_ticks = self.processes[at].usage.cpu_ticks;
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

    /// Stops recording. `exit_ns` is the end of the main process, which runs `program`.
    pub fn recorded(&mut self, exit_ns: u64, program: &str) -> Option<ProcessList> {
        let main = u32::try_from(self.root).ok();
        self.recorder.take().map(|r| r.finish(main, exit_ns, program))
    }

    /// CPU time of the whole tree as far as samples have seen it.
    pub fn seen_us(&self) -> u64 {
        ticks_to_us(self.seen_ticks)
    }

    /// CPU time of the main process and the children it has reaped.
    pub fn root_us(&self) -> u64 {
        ticks_to_us(self.root_ticks)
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

    /// Processes that lost their parent during the run and may belong to the tree.
    pub fn untraced(&self) -> &[i32] {
        &self.untraced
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
