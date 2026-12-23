//! Latest sample, shared with the live view without ever blocking the sampler.
use crate::platform::Sample;
use std::sync::atomic::{AtomicU64, Ordering, fence};

const FIELDS: usize = 8;
/// Stands for `None`, which an atomic number cannot hold.
const ABSENT: u64 = u64::MAX;

/// A sequence lock with one writer. The version is odd while a write is in progress.
#[derive(Default)]
pub struct Live {
    version: AtomicU64,
    fields: [AtomicU64; FIELDS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub t_ns: u64,
    pub cpu_us: u64,
    pub tasks: u64,
    pub procs: u64,
    pub rss: u64,
    pub rchar: Option<u64>,
    pub wchar: Option<u64>,
    pub missed: u64,
}

impl Live {
    pub fn publish(&self, s: &Sample, missed: u64) {
        let version = self.version.load(Ordering::Relaxed);
        self.version.store(version + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        let store = |i: usize, v: u64| self.fields[i].store(v, Ordering::Relaxed);
        store(0, s.t_ns);
        store(1, s.cpu_us);
        store(2, s.tasks.into());
        store(7, missed);
        if s.has_slow {
            store(3, s.procs.into());
            store(4, s.rss);
            store(5, s.rchar.unwrap_or(ABSENT));
            store(6, s.wchar.unwrap_or(ABSENT));
        }
        self.version.store(version + 2, Ordering::Release);
    }

    /// `None` before the first sample, or if the writer keeps interfering.
    pub fn read(&self) -> Option<Snapshot> {
        for _ in 0..100 {
            let before = self.version.load(Ordering::Acquire);
            if before == 0 {
                return None;
            }
            let f: [u64; FIELDS] = std::array::from_fn(|i| self.fields[i].load(Ordering::Relaxed));
            fence(Ordering::Acquire);
            if before.is_multiple_of(2) && self.version.load(Ordering::Relaxed) == before {
                let [t_ns, cpu_us, tasks, procs, rss, rchar, wchar, missed] = f;
                let [rchar, wchar] = [rchar, wchar].map(|v| (v != ABSENT).then_some(v));
                return Some(Snapshot { t_ns, cpu_us, tasks, procs, rss, rchar, wchar, missed });
            }
            std::hint::spin_loop();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_never_see_half_a_sample() {
        let live = Live::default();
        assert_eq!(live.read(), None);
        std::thread::scope(|s| {
            let writer = s.spawn(|| {
                for i in 1..200_000u64 {
                    live.publish(
                        &Sample { t_ns: i, cpu_us: i, has_slow: true, rss: i, wchar: Some(i), ..Default::default() },
                        i,
                    );
                }
            });
            while !writer.is_finished() {
                if let Some(x) = live.read() {
                    assert!(
                        x.t_ns == x.cpu_us && x.cpu_us == x.rss && Some(x.rss) == x.wchar && x.rss == x.missed,
                        "{x:?}"
                    );
                }
            }
        });
    }
}
