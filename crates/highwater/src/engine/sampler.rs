//! The sampling thread. It only reads metrics into a preallocated buffer.
use super::live::Live;
use super::summary::SamplerStats;
use crate::platform::{ProcessList, Sample, SampleSource, Timer, monotonic_ns, thread_cpu_ns};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// About 22 minutes at 10 ms before the history is thinned. Pages are only used once written.
const CAPACITY: usize = 1 << 17;
/// The slow tier runs at most this often on backends with a fast tier.
const SLOW_MIN_NS: u64 = 50_000_000;

pub struct Recording {
    pub samples: Vec<Sample>,
    pub stats: SamplerStats,
    pub processes: Option<ProcessList>,
}

pub struct Sampler {
    stop: Arc<AtomicBool>,
    timer: Arc<Timer>,
    thread: JoinHandle<Recording>,
}

impl Sampler {
    pub fn start(source: Box<dyn SampleSource>, interval_ns: u64, live: Option<Arc<Live>>) -> std::io::Result<Sampler> {
        let timer = Arc::new(Timer::new(interval_ns)?);
        let stop = Arc::new(AtomicBool::new(false));
        let (t, s) = (timer.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("sampler".into())
            .spawn(move || record(source, &t, &s, interval_ns, Vec::with_capacity(CAPACITY), live.as_deref()))?;
        Ok(Sampler { stop, timer, thread })
    }

    /// Returns `None` if the sampling thread panicked.
    pub fn stop(self) -> Option<Recording> {
        self.stop.store(true, Ordering::Release);
        let _ = self.timer.wake(); // on failure the thread stops at its next tick
        self.thread.join().ok()
    }
}

fn record(
    mut source: Box<dyn SampleSource>,
    timer: &Timer,
    stop: &AtomicBool,
    interval_ns: u64,
    mut samples: Vec<Sample>,
    live: Option<&Live>,
) -> Recording {
    let fast = source.has_fast_tier();
    let least = if fast { SLOW_MIN_NS.div_ceil(interval_ns).max(1) } else { 1 };
    // Share of one core the slow tier may use before it is spread out further.
    let budget = if fast { 0.005 } else { 0.01 };
    let mut every = least;
    let mut slow_cost = 0.0f64;
    let mut since_slow = u64::MAX;
    let mut elapsed = 0;
    let mut stored = 0u64;
    let mut stats = SamplerStats { interval_ns, stride: 1, ..SamplerStats::default() };
    let cpu_start = thread_cpu_ns();

    while let Ok(tick) = timer.wait(&mut elapsed) {
        if stop.load(Ordering::Acquire) {
            break;
        }
        stats.missed += tick.missed;
        stats.late_max_ns = stats.late_max_ns.max(tick.late_ns);
        since_slow = since_slow.saturating_add(1 + tick.missed);
        let slow = since_slow >= every;
        if !fast && !slow {
            continue;
        }
        let mut sample = Sample { late_ns: u32::try_from(tick.late_ns).unwrap_or(u32::MAX), ..Sample::default() };
        let cpu_before = if slow { thread_cpu_ns() } else { 0 };
        let result = source.sample(&mut sample, slow);
        let cost = monotonic_ns() - tick.at_ns;
        if slow {
            since_slow = 0;
            // The budget is CPU time. Elapsed time would also count the waits for a busy
            // CPU and spread the slow tier out exactly when the tree is most active.
            let used = (thread_cpu_ns() - cpu_before) as f64;
            slow_cost = if slow_cost == 0.0 { used } else { slow_cost * 0.8 + used * 0.2 };
            let wanted = (slow_cost / (budget * interval_ns as f64)).ceil() as u64;
            every = wanted.clamp(least, least.max(1_000_000_000 / interval_ns));
        }
        if result.is_err() {
            stats.errors += 1;
            continue;
        }
        sample.cost_ns = u32::try_from(cost).unwrap_or(u32::MAX);
        stats.ticks += 1;
        if let Some(live) = live {
            live.publish(&sample, stats.missed);
        }
        stats.rss_peak = stats.rss_peak.max(sample.rss);
        stats.rss_max_peak = stats.rss_max_peak.max(sample.rss_max);
        stats.tasks_peak = stats.tasks_peak.max(sample.tasks);
        stats.procs_peak = stats.procs_peak.max(sample.procs);
        if stored.is_multiple_of(stats.stride) {
            if samples.len() == samples.capacity() {
                // Full: keep every second sample and store half as often. Counters are
                // cumulative, so totals and averages survive.
                let mut i = 0;
                samples.retain(|_| {
                    i += 1;
                    i % 2 == 1
                });
                stats.stride *= 2;
            }
            samples.push(sample);
        }
        stored += 1;
    }
    stats.cpu_ns = thread_cpu_ns() - cpu_start;
    Recording { samples, stats, processes: source.processes() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Waits during the slow tier without using CPU, like a sampler that lost its CPU.
    struct Preempted;

    impl SampleSource for Preempted {
        fn has_fast_tier(&self) -> bool {
            true
        }

        fn sample(&mut self, out: &mut Sample, slow: bool) -> std::io::Result<()> {
            out.has_slow = slow;
            if slow {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        }
    }

    #[test]
    fn waiting_for_a_cpu_does_not_spread_out_the_slow_tier() {
        let sampler = Sampler::start(Box::new(Preempted), 5_000_000, None).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        let recording = sampler.stop().unwrap();
        let slow = recording.samples.iter().filter(|s| s.has_slow).count();
        assert!(slow >= 4, "only {slow} samples of the slow tier in 600 ms");
    }
}
