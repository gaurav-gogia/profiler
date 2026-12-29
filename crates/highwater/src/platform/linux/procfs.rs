//! Sample sources: cgroup files plus per-process `/proc` files, and a pure `/proc` tree walk.
use super::processes::{Recorder, Seen, Slot};
use super::{monotonic_ns, parse};
use crate::platform::{ProcessList, Sample, SampleSource};
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process};
use std::collections::HashMap;
use std::ffi::CStr;
use std::fs::{self, File};
use std::io;
use std::path::Path;

fn page_size() -> u64 {
    rustix::param::page_size() as u64
}

pub fn kill_all(pids: &[i32]) {
    for pid in pids.iter().filter_map(|p| Pid::from_raw(*p)) {
        let _ = kill_process(pid, Signal::KILL); // it may have exited already
    }
}

/// All live descendants of `root`, without `root` itself.
pub fn descendants(root: i32) -> Vec<i32> {
    let mut found = Vec::new();
    let mut queue = vec![root];
    while let Some(pid) = queue.pop() {
        let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else { continue };
        for task in tasks.flatten() {
            let Ok(text) = fs::read_to_string(task.path().join("children")) else { continue };
            for child in text.split_ascii_whitespace().filter_map(|c| c.parse().ok()) {
                found.push(child);
                queue.push(child);
            }
        }
    }
    found
}

fn open(path: &CStr) -> Result<OwnedFd, Errno> {
    rustix::fs::open(path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())
}

/// Formats `/proc/<pid>/<file>` without allocating.
fn proc_path<'a>(buf: &'a mut [u8; 40], pid: u32, file: &str) -> &'a CStr {
    use std::io::Write;
    let mut w = &mut buf[..];
    // 40 bytes hold "/proc/4294967295/" plus any file name used here.
    let _ = write!(w, "/proc/{pid}/{file}\0");
    CStr::from_bytes_until_nul(buf).unwrap_or(c"/dev/null")
}

/// Keeps a cumulative total from going backwards when a process is between
/// exiting (its counters are gone) and being reaped (its parent has them).
#[derive(Default)]
struct Monotonic(u64);
impl Monotonic {
    fn update(&mut self, v: u64) -> u64 {
        self.0 = self.0.max(v);
        self.0
    }
}

struct Process {
    pid: u32,
    generation: u64,
    /// `None` if the kernel denied access or we ran out of descriptors.
    statm: Option<OwnedFd>,
    io: Option<OwnedFd>,
    /// Only opened to record single processes.
    stat: Option<OwnedFd>,
    slot: Slot,
}

pub struct CgroupSource {
    cpu: File,
    memory: Option<File>,
    pids: Option<File>,
    procs: File,
    shim_io: File,
    shim_io_start: parse::Io,
    processes: Vec<Process>,
    recorder: Option<Recorder>,
    generation: u64,
    list: Box<[u8]>,
    page: u64,
    rchar: Monotonic,
    wchar: Monotonic,
}

impl CgroupSource {
    pub fn new(dir: &Path, shim: i32, recorder: Option<Recorder>) -> io::Result<CgroupSource> {
        let shim_io = File::open(format!("/proc/{shim}/io"))?;
        let mut buf = [0u8; 512];
        let n = rustix::io::pread(&shim_io, &mut buf, 0)?;
        Ok(CgroupSource {
            cpu: File::open(dir.join("cpu.stat"))?,
            memory: File::open(dir.join("memory.current")).ok(),
            pids: File::open(dir.join("pids.current")).ok(),
            procs: File::open(dir.join("cgroup.procs"))?,
            shim_io,
            shim_io_start: parse::io(&buf[..n]).unwrap_or_default(),
            processes: Vec::with_capacity(4096),
            recorder,
            generation: 0,
            list: vec![0; 64 << 10].into_boxed_slice(),
            page: page_size(),
            rchar: Monotonic::default(),
            wchar: Monotonic::default(),
        })
    }

    fn slow_tier(&mut self, out: &mut Sample) -> io::Result<()> {
        self.generation += 1;
        let n = rustix::io::pread(&self.procs, &mut self.list[..], 0)?;
        let mut path = [0u8; 40];
        let mut buf = [0u8; 512];
        let (mut count, mut rss, mut rss_max) = (0u32, 0u64, 0u64);
        let (mut rchar, mut wchar) = (0u64, 0u64);

        for (hint, line) in self.list[..n].split(|c| *c == b'\n').enumerate() {
            let Some(pid) = parse::number(line).and_then(|p| u32::try_from(p).ok()) else { continue };
            count += 1;
            // The kernel usually returns the same order, so try the same position first.
            let at = match self.processes.get(hint) {
                Some(p) if p.pid == pid => Some(hint),
                _ => self.processes.iter().position(|p| p.pid == pid),
            };
            let at = at.unwrap_or_else(|| {
                self.processes.push(Process {
                    pid,
                    generation: 0,
                    statm: open(proc_path(&mut path, pid, "statm")).ok(),
                    io: open(proc_path(&mut path, pid, "io")).ok(),
                    stat: self.recorder.as_ref().and_then(|_| open(proc_path(&mut path, pid, "stat")).ok()),
                    slot: Slot::New,
                });
                self.processes.len() - 1
            });
            let p = &mut self.processes[at];
            p.generation = self.generation;
            // Reads fail once the process has exited. A descriptor never refers to a reused pid.
            let mut own_rss = 0;
            if let Some(n) = p.statm.as_ref().and_then(|f| rustix::io::pread(f, &mut buf, 0).ok()) {
                own_rss = parse::statm_resident(&buf[..n]).unwrap_or(0) * self.page;
                rss += own_rss;
                rss_max = rss_max.max(own_rss);
            }
            let read = p.io.as_ref().and_then(|f| rustix::io::pread(f, &mut buf, 0).ok());
            let io = read.and_then(|n| parse::io(&buf[..n]));
            if let Some(io) = io {
                rchar += io.rchar;
                wchar += io.wchar;
            }
            if let Some(recorder) = &mut self.recorder
                && let Some(n) = p.stat.as_ref().and_then(|f| rustix::io::pread(f, &mut buf, 0).ok())
                && let Some(stat) = parse::stat(&buf[..n])
            {
                let slot = p.slot;
                let slot_of = |pid| Some(self.processes.iter().find(|p| u64::from(p.pid) == pid)?.slot);
                let seen = Seen { pid, at_ns: out.t_ns, stat: &stat, io, rss: own_rss };
                self.processes[at].slot = recorder.update(slot, &seen, slot_of);
            }
        }
        let generation = self.generation;
        self.processes.retain(|p| p.generation == generation);

        // A process's counters include its reaped children, so live processes plus
        // the shim (which reaps orphans) cover everything that is not a zombie.
        let n = rustix::io::pread(&self.shim_io, &mut buf, 0)?;
        if let Some(io) = parse::io(&buf[..n]) {
            rchar += io.rchar.saturating_sub(self.shim_io_start.rchar);
            wchar += io.wchar.saturating_sub(self.shim_io_start.wchar);
        }
        out.has_slow = true;
        out.procs = count;
        out.rss = rss;
        out.rss_max = rss_max;
        out.rchar = Some(self.rchar.update(rchar));
        out.wchar = Some(self.wchar.update(wchar));
        Ok(())
    }
}

impl SampleSource for CgroupSource {
    fn has_fast_tier(&self) -> bool {
        true
    }

    fn sample(&mut self, out: &mut Sample, slow: bool) -> io::Result<()> {
        let mut buf = [0u8; 1024];
        let n = rustix::io::pread(&self.cpu, &mut buf, 0)?;
        out.t_ns = monotonic_ns();
        out.cpu_us = parse::keyed(&buf[..n], b"usage_usec").ok_or(io::ErrorKind::InvalidData)?;
        if let Some(f) = &self.memory {
            let n = rustix::io::pread(f, &mut buf, 0)?;
            out.mem = parse::number(&buf[..n]).unwrap_or(0);
        }
        if let Some(f) = &self.pids {
            let n = rustix::io::pread(f, &mut buf, 0)?;
            out.tasks = parse::number(&buf[..n]).unwrap_or(0) as u32;
        }
        if slow {
            self.slow_tier(out)?;
        }
        Ok(())
    }

    fn processes(&mut self) -> Option<ProcessList> {
        Some(self.recorder.as_mut()?.finish())
    }
}

/// Fallback without a cgroup. Walks the tree each time, so it costs more and allocates.
pub struct ProcSource {
    shim: i32,
    start: (u64, parse::Io),
    page: u64,
    us_per_tick: u64,
    cpu: Monotonic,
    rchar: Monotonic,
    wchar: Monotonic,
    recorder: Option<Recorder>,
    /// Start time and slot by pid. A different start time means that the pid was reused.
    slots: HashMap<u64, (u64, Slot)>,
}

impl ProcSource {
    pub fn new(shim: i32, recorder: Option<Recorder>) -> io::Result<ProcSource> {
        let stat = parse::stat(&fs::read(format!("/proc/{shim}/stat"))?).unwrap_or_default();
        let io = parse::io(&fs::read(format!("/proc/{shim}/io"))?).unwrap_or_default();
        Ok(ProcSource {
            shim,
            start: (stat.cpu_ticks, io),
            page: page_size(),
            us_per_tick: 1_000_000 / rustix::param::clock_ticks_per_second().max(1),
            cpu: Monotonic::default(),
            rchar: Monotonic::default(),
            wchar: Monotonic::default(),
            recorder,
            slots: HashMap::new(),
        })
    }
}

impl SampleSource for ProcSource {
    fn has_fast_tier(&self) -> bool {
        false
    }

    fn sample(&mut self, out: &mut Sample, _slow: bool) -> io::Result<()> {
        let read_stat = |pid: i32| parse::stat(&fs::read(format!("/proc/{pid}/stat")).ok()?);
        let read_io = |pid: i32| parse::io(&fs::read(format!("/proc/{pid}/io")).ok()?);
        let shim = read_stat(self.shim).ok_or(io::ErrorKind::NotFound)?;
        let mut ticks = shim.cpu_ticks.saturating_sub(self.start.0);
        let shim_io = read_io(self.shim).unwrap_or_default();
        let mut rchar = shim_io.rchar.saturating_sub(self.start.1.rchar);
        let mut wchar = shim_io.wchar.saturating_sub(self.start.1.wchar);
        *out = Sample { late_ns: out.late_ns, has_slow: true, ..Sample::default() };
        let at_ns = monotonic_ns();
        for pid in descendants(self.shim) {
            let io = read_io(pid);
            let Some(s) = read_stat(pid) else { continue };
            ticks += s.cpu_ticks;
            if let Some(recorder) = &mut self.recorder {
                let slot = match self.slots.get(&(pid as u64)) {
                    Some((started, slot)) if *started == s.started_ticks => *slot,
                    _ => Slot::New,
                };
                let seen = Seen { pid: pid as u32, at_ns, stat: &s, io, rss: s.rss_pages * self.page };
                let slot = recorder.update(slot, &seen, |parent| Some(self.slots.get(&parent)?.1));
                self.slots.insert(pid as u64, (s.started_ticks, slot));
            }
            if s.zombie {
                continue;
            }
            out.procs += 1;
            out.tasks += s.threads as u32;
            out.rss += s.rss_pages * self.page;
            out.rss_max = out.rss_max.max(s.rss_pages * self.page);
            if let Some(io) = io {
                rchar += io.rchar;
                wchar += io.wchar;
            }
        }
        out.t_ns = monotonic_ns();
        out.cpu_us = self.cpu.update(ticks * self.us_per_tick);
        out.rchar = Some(self.rchar.update(rchar));
        out.wchar = Some(self.wchar.update(wchar));
        Ok(())
    }

    fn processes(&mut self) -> Option<ProcessList> {
        Some(self.recorder.as_mut()?.finish())
    }
}
