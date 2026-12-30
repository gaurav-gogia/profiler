//! What every single process of the tree used, as far as samples have seen it.
use crate::metrics::Quality;
use crate::platform::processes::MAX_PROCESSES;
use crate::platform::{ProcessList, ProcessUsage};
use std::collections::HashMap;

/// File name of the program. Empty for zombies.
fn name(pid: i32) -> String {
    let mut name = [0u8; 256];
    // SAFETY: the size of the buffer is passed along.
    let len = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    String::from_utf8_lossy(&name[..usize::try_from(len).unwrap_or(0).min(name.len())]).into_owned()
}

#[derive(Default)]
pub struct Recorder {
    list: Vec<ProcessUsage>,
    /// Position in the list by unique number.
    by_unique: HashMap<u64, usize>,
    unlisted: u64,
}

impl Recorder {
    /// Returns the position in the list, if there is room.
    pub fn begin(&mut self, pid: i32, unique: Option<(u64, u64)>, started_ns: u64) -> Option<usize> {
        if self.list.len() == MAX_PROCESSES {
            self.unlisted += 1;
            return None;
        }
        let at = self.list.len();
        let parent = unique.and_then(|(_, parent)| self.by_unique.get(&parent).copied());
        if let Some((own, _)) = unique {
            self.by_unique.insert(own, at);
        }
        self.list.push(ProcessUsage {
            pid: pid as u32,
            parent,
            name: name(pid),
            first_ns: started_ns,
            last_ns: started_ns,
            cpu_ns: Some(0),
            rss_peak: None,
            // The system counts only what reaches the storage.
            read_bytes: None,
            written_bytes: None,
        });
        Some(at)
    }

    /// A process that ended before it could be read, or that belongs to another user.
    pub fn missed(&mut self) {
        self.unlisted += 1;
    }

    /// `alive_ns` is the time of the reading, or `None` for a zombie.
    pub fn update(&mut self, at: usize, cpu_ns: u64, rss: u64, alive_ns: Option<u64>) {
        let p = &mut self.list[at];
        p.cpu_ns = p.cpu_ns.max(Some(cpu_ns));
        if rss > 0 {
            p.rss_peak = p.rss_peak.max(Some(rss));
        }
        if let Some(now) = alive_ns {
            p.last_ns = now;
            // Changes when a new process starts its program.
            let name = name(p.pid as i32);
            if !name.is_empty() {
                p.name = name;
            }
        }
    }

    pub fn finish(self, main: Option<u32>, exit_ns: u64, program: &str) -> ProcessList {
        let mut list = self.list;
        if let Some(p) = list.iter_mut().find(|p| Some(p.pid) == main) {
            p.last_ns = exit_ns;
            // The system has no name for a program that ended before the first look at it.
            if p.name.is_empty() {
                p.name = program.rsplit('/').next().unwrap_or(program).to_string();
            }
        }
        ProcessList::new(Quality::Sampled, list, self.unlisted, main)
    }
}
