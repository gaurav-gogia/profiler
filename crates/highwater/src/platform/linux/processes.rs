//! Remembers what samples say about single processes. Allocates only when it is created.
use super::parse::{self, Io, Name, Stat};
use super::{boot_time_ns, monotonic_ns};
use crate::metrics::Quality;
use crate::platform::processes::MAX_PROCESSES;
use crate::platform::{ProcessList, ProcessUsage};
use std::fs;

const NO_PARENT: u32 = u32::MAX;

fn ns_per_tick() -> u64 {
    1_000_000_000 / rustix::param::clock_ticks_per_second().max(1)
}

fn name_text(name: &Name) -> String {
    let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    String::from_utf8_lossy(&name[..end]).into_owned()
}

/// IO of the process alone, if the kernel has not mixed it with that of its children. `stat` must
/// have been read after `io`.
fn own_io(io: Option<Io>, stat: &Stat) -> Option<(u64, u64)> {
    io.filter(|_| !stat.has_reaped).map(|io| (io.rchar, io.wchar))
}

/// Final counters of a process that has exited, but was not reaped yet. Its times are not set.
pub fn ended(pid: u32) -> Option<ProcessUsage> {
    let io = fs::read(format!("/proc/{pid}/io")).ok().and_then(|b| parse::io(&b));
    let stat = parse::stat(&fs::read(format!("/proc/{pid}/stat")).ok()?)?;
    let io = own_io(io, &stat);
    Some(ProcessUsage {
        pid,
        parent: None,
        name: name_text(&stat.name),
        first_ns: 0,
        last_ns: 0,
        cpu_ns: Some(stat.own_ticks * ns_per_tick()),
        rss_peak: None,
        read_bytes: io.map(|io| io.0),
        written_bytes: io.map(|io| io.1),
    })
}

/// Completes the samples with the final counters of the main process.
pub fn with_main(sampled: Option<ProcessList>, main: ProcessUsage) -> ProcessList {
    let sampled = sampled.unwrap_or(ProcessList { quality: Quality::Sampled, processes: Vec::new(), unlisted: 0 });
    let mut processes = sampled.processes;
    let pid = main.pid;
    match processes.iter_mut().find(|p| p.pid == pid) {
        Some(p) => *p = ProcessUsage { rss_peak: p.rss_peak, ..main },
        None => processes.push(main),
    }
    ProcessList::new(sampled.quality, processes, sampled.unlisted, Some(pid))
}

struct Record {
    pid: u32,
    parent: u32,
    name: Name,
    first_ns: u64,
    last_ns: u64,
    own_ticks: u64,
    rss_peak: u64,
    io: Option<(u64, u64)>,
}

/// Where a running process is recorded.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Slot {
    /// Nothing could be read yet.
    #[default]
    New,
    At(u32),
    /// There was no room.
    Unlisted,
}

pub struct Recorder {
    /// Parent of the main process and of all orphans. Not part of the tree.
    shim: u64,
    records: Vec<Record>,
    unlisted: u64,
    ns_per_tick: u64,
    /// The start of a process is given on a clock that also runs while the machine sleeps.
    sleep_ns: u64,
}

/// One look at a process.
pub struct Seen<'a> {
    pub pid: u32,
    pub at_ns: u64,
    pub stat: &'a Stat,
    pub io: Option<Io>,
    pub rss: u64,
}

impl Recorder {
    pub fn new(shim: i32) -> Recorder {
        Recorder {
            shim: shim as u64,
            records: Vec::with_capacity(MAX_PROCESSES),
            unlisted: 0,
            ns_per_tick: ns_per_tick(),
            sleep_ns: boot_time_ns().saturating_sub(monotonic_ns()),
        }
    }

    /// `parent` finds the slot of a running process. It is called until the parent is known.
    pub fn update(&mut self, slot: Slot, seen: &Seen, parent: impl FnOnce(u64) -> Option<Slot>) -> Slot {
        let at = match slot {
            Slot::Unlisted => return slot,
            Slot::At(at) => at,
            Slot::New if self.records.len() == self.records.capacity() => {
                self.unlisted += 1;
                return Slot::Unlisted;
            }
            Slot::New => {
                let started = (seen.stat.started_ticks * self.ns_per_tick).saturating_sub(self.sleep_ns);
                self.records.push(Record {
                    pid: seen.pid,
                    parent: NO_PARENT,
                    name: Name::default(),
                    first_ns: started.min(seen.at_ns),
                    last_ns: 0,
                    own_ticks: 0,
                    rss_peak: 0,
                    io: None,
                });
                self.records.len() as u32 - 1
            }
        };
        let r = &mut self.records[at as usize];
        if r.parent == NO_PARENT
            && seen.stat.parent != self.shim
            && let Some(Slot::At(at)) = parent(seen.stat.parent)
        {
            r.parent = at;
        }
        r.name = seen.stat.name; // changes when a new process starts its program
        if !seen.stat.zombie || r.last_ns == 0 {
            r.last_ns = seen.at_ns;
        }
        r.own_ticks = r.own_ticks.max(seen.stat.own_ticks);
        r.rss_peak = r.rss_peak.max(seen.rss);
        r.io = if seen.stat.has_reaped { None } else { own_io(seen.io, seen.stat).or(r.io) };
        Slot::At(at)
    }

    pub fn finish(&mut self) -> ProcessList {
        let usage = |r: &Record| ProcessUsage {
            pid: r.pid,
            parent: (r.parent != NO_PARENT).then_some(r.parent as usize),
            name: name_text(&r.name),
            first_ns: r.first_ns,
            last_ns: r.last_ns,
            cpu_ns: Some(r.own_ticks * self.ns_per_tick),
            rss_peak: (r.rss_peak > 0).then_some(r.rss_peak),
            read_bytes: r.io.map(|io| io.0),
            written_bytes: r.io.map(|io| io.1),
        };
        // `with_main` sorts the list.
        ProcessList {
            quality: Quality::Sampled,
            processes: self.records.iter().map(usage).collect(),
            unlisted: self.unlisted,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat(name: &[u8; 16], own_ticks: u64, has_reaped: bool) -> Stat {
        Stat { name: *name, own_ticks, has_reaped, parent: 1, ..Default::default() }
    }

    #[test]
    fn io_is_unknown_as_soon_as_a_child_was_reaped() {
        let mut recorder = Recorder::new(1);
        let io = |rchar| Some(Io { rchar, wchar: 1, ..Default::default() });
        let mut look = |slot, at_ns, stat: &Stat, io| {
            recorder.update(slot, &Seen { pid: 5, at_ns, stat, io, rss: at_ns }, |_| None)
        };
        let slot = look(Slot::New, 10, &stat(b"sh\0\0\0\0\0\0\0\0\0\0\0\0\0\0", 1, false), io(100));
        assert!(slot == Slot::At(0));
        look(slot, 20, &stat(b"make\0\0\0\0\0\0\0\0\0\0\0\0", 3, false), None);
        let known = recorder.finish().processes.remove(0);
        assert_eq!((known.name.as_str(), known.read_bytes, known.written_bytes), ("make", Some(100), Some(1)));
        assert_eq!((known.last_ns, known.rss_peak, known.parent), (20, Some(20), None));
        assert_eq!(known.cpu_ns, Some(3 * ns_per_tick()));

        let mixed = stat(b"make\0\0\0\0\0\0\0\0\0\0\0\0", 3, true);
        recorder.update(slot, &Seen { pid: 5, at_ns: 30, stat: &mixed, io: io(900), rss: 0 }, |_| None);
        assert_eq!(recorder.finish().processes[0].read_bytes, None);
    }

    #[test]
    fn a_parent_can_be_seen_after_its_child() {
        let mut recorder = Recorder::new(1);
        let child = Stat { parent: 5, ..Default::default() };
        let seen = Seen { pid: 6, at_ns: 1, stat: &child, io: None, rss: 0 };
        let slot = recorder.update(Slot::New, &seen, |_| None);
        let parent = Seen { pid: 5, stat: &Stat { parent: 1, ..Default::default() }, ..seen };
        let parent = recorder.update(Slot::New, &parent, |_| panic!("the shim is not in the tree"));
        recorder.update(slot, &seen, |pid| (pid == 5).then_some(parent));

        let main = ProcessUsage { rss_peak: None, last_ns: 9, ..recorder.finish().processes.remove(1) };
        let list = with_main(Some(recorder.finish()), main);
        let found: Vec<_> = list.processes.iter().map(|p| (p.pid, p.parent, p.last_ns)).collect();
        assert_eq!(found, [(5, None, 9), (6, Some(0), 1)]);
    }

    #[test]
    fn processes_without_room_are_counted_once() {
        let mut recorder = Recorder { records: Vec::with_capacity(1), ..Recorder::new(1) };
        let room = recorder.records.capacity() as u32;
        let stat = Stat::default();
        let slots: Vec<Slot> = (0..room + 2)
            .map(|pid| recorder.update(Slot::New, &Seen { pid, at_ns: 1, stat: &stat, io: None, rss: 0 }, |_| None))
            .collect();
        assert!(slots[room as usize] == Slot::Unlisted);
        recorder.update(Slot::Unlisted, &Seen { pid: room, at_ns: 2, stat: &stat, io: None, rss: 0 }, |_| None);
        let list = recorder.finish();
        assert_eq!((list.processes.len() as u32, list.unlisted), (room, 2));
    }
}
