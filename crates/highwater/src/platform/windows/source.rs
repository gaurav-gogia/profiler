use super::clock::{cycles_to_ns, thread_cpu_ns};
use super::job::Job;
use super::tree::{Tree, lock, memory};
use super::{cycles_are_time, monotonic_ns};
use crate::platform::{Sample, SampleSource};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Counting threads is the dearest part, so it has a slower rhythm of its own.
const THREADS_MIN_NS: u64 = 50_000_000;
/// At most 0.5 % of one core.
const THREADS_BUDGET: u64 = 200;

pub struct JobSource {
    pub job: Arc<Job>,
    pub tree: Arc<Mutex<Tree>>,
    /// Set when the target begins to run.
    pub running: Arc<AtomicBool>,
    precise: bool,
    cpu_us: u64,
    tasks: u32,
    /// Processes seen when the threads were last counted.
    counted_at: u32,
    next_count_ns: u64,
}

impl JobSource {
    pub fn new(job: Arc<Job>, tree: Arc<Mutex<Tree>>, running: Arc<AtomicBool>) -> JobSource {
        let precise = cycles_are_time();
        JobSource { job, tree, running, precise, cpu_us: 0, tasks: 0, counted_at: 0, next_count_ns: 0 }
    }
}

impl SampleSource for JobSource {
    fn has_fast_tier(&self) -> bool {
        false
    }

    fn sample(&mut self, out: &mut Sample, _slow: bool) -> io::Result<()> {
        out.t_ns = monotonic_ns();
        out.has_slow = true;
        let account = self.job.accounting()?;
        out.rchar = Some(account.IoInfo.ReadTransferCount);
        out.wchar = Some(account.IoInfo.WriteTransferCount);

        let tree = lock(&self.tree);
        for m in tree.live.values().filter_map(|p| memory(p.raw())) {
            out.rss += m.WorkingSetSize as u64;
            out.rss_max = out.rss_max.max(m.WorkingSetSize as u64);
            out.mem += m.PagefileUsage as u64;
        }
        out.procs = tree.live.len() as u32;
        let ticks_us = (account.BasicInfo.TotalUserTime + account.BasicInfo.TotalKernelTime) as u64 / 10;
        let cpu_us = if self.precise { cycles_to_ns(tree.cycles()).map_or(ticks_us, |ns| ns / 1000) } else { ticks_us };
        // A process that is still being opened is missing for a moment. Time never runs back.
        self.cpu_us = self.cpu_us.max(cpu_us);
        out.cpu_us = self.cpu_us;

        let due = out.t_ns >= self.next_count_ns || self.counted_at != tree.seen;
        if due && self.running.load(Ordering::Acquire) {
            let before = thread_cpu_ns();
            self.tasks = tree.threads();
            self.counted_at = tree.seen;
            let cost = thread_cpu_ns() - before;
            self.next_count_ns = out.t_ns + (cost * THREADS_BUDGET).max(THREADS_MIN_NS);
        }
        out.tasks = self.tasks;
        Ok(())
    }
}
