//! Time series of one run, ready to draw.
use crate::engine::summary::RATE_WINDOW_NS;
use crate::metrics::Unit;
use crate::platform::Sample;
use crate::stats::series::window_rates;

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub name: &'static str,
    pub unit: Unit,
    /// Time since the start of the run in ns, and the value.
    pub points: Vec<(u64, f64)>,
}

pub const CPU: &str = "CPU";
pub const RSS: &str = "RSS, tree";
pub const MEMORY: &str = "Memory, charged";
pub const THREADS: &str = "Threads";
pub const PROCESSES: &str = "Processes";
pub const READ: &str = "Read";
pub const WRITTEN: &str = "Written";

/// Rates of a cumulative counter, each at the start of its window.
fn rates(points: Vec<(u64, f64)>) -> Vec<(u64, f64)> {
    let mut t = points.first().map_or(0, |p| p.0);
    let window = |(rate, duration): (f64, f64)| {
        let start = t;
        t += duration as u64;
        (start, rate)
    };
    window_rates(&points, RATE_WINDOW_NS).into_iter().map(window).collect()
}

/// Every series that was measured. One that a system cannot measure is left out, not zero.
pub fn all(samples: &[Sample]) -> Vec<Series> {
    let slow = || samples.iter().filter(|s| s.has_slow);
    // Backends without this counter leave it at zero, and no process tree uses no memory at all.
    let has_memory = samples.iter().any(|s| s.mem > 0);
    let memory = samples.iter().filter(|_| has_memory).map(|s| (s.t_ns, s.mem as f64)).collect();
    [
        (CPU, Unit::Cores, rates(samples.iter().map(|s| (s.t_ns, s.cpu_us as f64 / 1e6)).collect())),
        (RSS, Unit::Bytes, slow().map(|s| (s.t_ns, s.rss as f64)).collect()),
        (MEMORY, Unit::Bytes, memory),
        (THREADS, Unit::Count, samples.iter().map(|s| (s.t_ns, f64::from(s.tasks))).collect()),
        (PROCESSES, Unit::Count, slow().map(|s| (s.t_ns, f64::from(s.procs))).collect()),
        (READ, Unit::BytesPerSecond, rates(slow().filter_map(|s| Some((s.t_ns, s.rchar? as f64))).collect())),
        (WRITTEN, Unit::BytesPerSecond, rates(slow().filter_map(|s| Some((s.t_ns, s.wchar? as f64))).collect())),
    ]
    .into_iter()
    .filter(|(_, _, points)| !points.is_empty())
    .map(|(name, unit, points)| Series { name, unit, points })
    .collect()
}

/// At most `limit` points (at least 4). Keeps the first and the last point, and the smallest
/// and the largest value of each stretch between them, so no peak disappears.
pub fn downsample(points: &[(u64, f64)], limit: usize) -> Vec<(u64, f64)> {
    let limit = limit.max(4);
    let [first, inner @ .., last] = points else { return points.to_vec() };
    if points.len() <= limit {
        return points.to_vec();
    }
    let stretches = (limit - 2) / 2;
    let mut out = Vec::with_capacity(limit);
    out.push(*first);
    for i in 0..stretches {
        let part = &inner[i * inner.len() / stretches..(i + 1) * inner.len() / stretches];
        let by_value = |a: &&(u64, f64), b: &&(u64, f64)| a.1.total_cmp(&b.1);
        let (Some(low), Some(high)) = (part.iter().min_by(by_value), part.iter().max_by(by_value)) else { continue };
        let (earlier, later) = if low.0 <= high.0 { (low, high) } else { (high, low) };
        out.push(*earlier);
        if later != earlier {
            out.push(*later);
        }
    }
    out.push(*last);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn unmeasured_series_are_left_out() {
        let sample = |i: u64| Sample {
            t_ns: i * 50_000_000,
            cpu_us: i * 50_000,
            tasks: 2,
            has_slow: i.is_multiple_of(2),
            procs: 1,
            rss: 100 + i,
            ..Default::default()
        };
        let samples: Vec<_> = (0..11).map(sample).collect();
        let found = all(&samples);
        assert_eq!(found.iter().map(|s| s.name).collect::<Vec<_>>(), [CPU, RSS, THREADS, PROCESSES]);
        assert_eq!(found[0].points.iter().map(|p| p.0).collect::<Vec<_>>(), [0, 1, 2, 3, 4].map(|i| i * 100_000_000));
        assert!(found[0].points.iter().all(|p| (p.1 - 1.0).abs() < 1e-9), "one core was busy all the time");
        assert_eq!(found[1].points.len(), 6);
        let with_memory: Vec<_> = samples.iter().map(|s| Sample { mem: s.t_ns, ..*s }).collect();
        assert_eq!(all(&with_memory)[2].points.len(), 11);
        assert!(all(&[]).is_empty());
    }

    proptest! {
        #[test]
        fn peaks_survive(values in proptest::collection::vec(0u32..1000, 0..300), limit in 4usize..80) {
            let points: Vec<_> = values.iter().enumerate().map(|(i, v)| (i as u64 * 10, f64::from(*v))).collect();
            let kept = downsample(&points, limit);
            prop_assert!(kept.len() <= limit.max(points.len().min(limit)));
            prop_assert!(kept.windows(2).all(|w| w[0].0 < w[1].0));
            prop_assert!(kept.iter().all(|p| points.contains(p)));
            let largest = |p: &[(u64, f64)]| p.iter().map(|p| p.1).fold(f64::MIN, f64::max);
            let smallest = |p: &[(u64, f64)]| p.iter().map(|p| p.1).fold(f64::MAX, f64::min);
            prop_assert_eq!((largest(&kept), smallest(&kept)), (largest(&points), smallest(&points)));
            prop_assert_eq!((kept.first(), kept.last()), (points.first(), points.last()));
        }
    }
}
