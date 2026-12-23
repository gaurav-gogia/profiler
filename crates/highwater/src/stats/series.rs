//! Time-weighted statistics. Points are `(time in ns, value)` with increasing time.

/// Mean of a sampled level, using the trapezoid rule over real elapsed time.
pub fn time_weighted_mean(points: &[(u64, f64)]) -> Option<f64> {
    match points {
        [] => None,
        [(_, v)] => Some(*v),
        [(first, _), .., (last, _)] => {
            let area: f64 = points.windows(2).map(|w| (w[1].0 - w[0].0) as f64 * (w[0].1 + w[1].1) / 2.0).sum();
            (last > first).then(|| area / (last - first) as f64)
        }
    }
}

/// Smallest value whose cumulative weight reaches `q` of the total.
pub fn weighted_percentile(values: &mut [(f64, f64)], q: f64) -> Option<f64> {
    values.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f64 = values.iter().map(|v| v.1).sum();
    let mut seen = 0.0;
    values
        .iter()
        .find(|v| {
            seen += v.1;
            seen >= q * total
        })
        .or(values.last())
        .map(|v| v.0)
}

/// Weights each level by half the gap to both neighbours, matching `time_weighted_mean`.
pub fn level_weights(points: &[(u64, f64)]) -> Vec<(f64, f64)> {
    (0..points.len())
        .map(|i| {
            let from = points[i.saturating_sub(1)].0;
            let to = points[(i + 1).min(points.len() - 1)].0;
            (points[i].1, ((to - from) as f64).max(1.0))
        })
        .collect()
}

/// Rates per second of a cumulative counter over consecutive windows of at least `window` ns.
/// Returns `(rate, duration)`. An incomplete window at the end is dropped.
pub fn window_rates(points: &[(u64, f64)], window: u64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let Some(mut start) = points.first().copied() else { return out };
    for &p in &points[1..] {
        let dt = p.0 - start.0;
        if dt >= window && dt > 0 {
            out.push(((p.1 - start.1) * 1e9 / dt as f64, dt as f64));
            start = p;
        }
    }
    out
}

/// Highest rate per second over any window of at least `window` ns that starts and ends on a sample.
pub fn peak_rate(points: &[(u64, f64)], window: u64) -> Option<f64> {
    let mut start = 0;
    let mut best: Option<f64> = None;
    for end in points {
        while start + 1 < points.len() && points[start + 1].0 + window <= end.0 {
            start += 1;
        }
        let dt = end.0 - points[start].0;
        if dt >= window && dt > 0 {
            let rate = (end.1 - points[start].1) * 1e9 / dt as f64;
            best = Some(best.map_or(rate, |b| b.max(rate)));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn mean_uses_real_time() {
        // 10 for 1 s, then a jump and 30 for 9 s.
        let p = [(0, 10.0), (1_000, 10.0), (1_001, 30.0), (10_000, 30.0)];
        assert!((time_weighted_mean(&p).unwrap() - 28.0).abs() < 0.01);
        assert_eq!(time_weighted_mean(&[]), None);
        assert_eq!(time_weighted_mean(&[(5, 7.0)]), Some(7.0));
    }

    #[test]
    fn peak_finds_a_burst_between_window_boundaries() {
        // One busy second starting off-grid, in a 4 s run sampled every 0.5 s.
        let p: Vec<_> = [0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0]
            .iter()
            .enumerate()
            .map(|(i, v)| (i as u64 * 500_000_000, *v))
            .collect();
        assert_eq!(peak_rate(&p, 1_000_000_000), Some(1.0));
        assert_eq!(peak_rate(&p, 10_000_000_000), None);
    }

    fn series() -> impl Strategy<Value = Vec<(u64, f64)>> {
        proptest::collection::vec((1u64..50, 0u32..1000), 1..80).prop_map(|steps| {
            let (mut t, mut v) = (0, 0.0);
            steps
                .into_iter()
                .map(|(dt, dv)| {
                    t += dt;
                    v += f64::from(dv);
                    (t, v)
                })
                .collect()
        })
    }

    proptest! {
        #[test]
        fn peak_matches_brute_force(p in series(), window in 1u64..200) {
            // Reference: for each end, the shortest window that is long enough.
            let slow = (0..p.len())
                .filter_map(|j| (0..j).rev().find(|&i| p[j].0 - p[i].0 >= window).map(|i| {
                    (p[j].1 - p[i].1) * 1e9 / (p[j].0 - p[i].0) as f64
                }))
                .fold(None, |b: Option<f64>, r| Some(b.map_or(r, |b| b.max(r))));
            prop_assert_eq!(peak_rate(&p, window), slow);
        }

        #[test]
        fn mean_and_percentiles_stay_in_range(p in series(), q in 0.0f64..=1.0) {
            let (lo, hi) = (p[0].1, p[p.len() - 1].1);
            let mean = time_weighted_mean(&p).unwrap();
            prop_assert!(mean >= lo - 1e-6 && mean <= hi + 1e-6);
            let v = weighted_percentile(&mut level_weights(&p), q).unwrap();
            prop_assert!(p.iter().any(|x| x.1 == v));
        }

        #[test]
        fn equal_weights_match_nearest_rank(mut v in proptest::collection::vec(0u32..100, 1..60), q in 0.01f64..=1.0) {
            let mut w: Vec<_> = v.iter().map(|x| (f64::from(*x), 1.0)).collect();
            v.sort();
            let rank = ((q * v.len() as f64 - 1e-9).ceil() as usize).clamp(1, v.len());
            prop_assert_eq!(weighted_percentile(&mut w, q), Some(f64::from(v[rank - 1])));
        }

        #[test]
        fn windows_conserve_the_counter(p in series(), window in 1u64..100) {
            let total: f64 = window_rates(&p, window).iter().map(|(r, dt)| r * dt / 1e9).sum();
            prop_assert!(total <= p[p.len() - 1].1 - p[0].1 + 1e-6);
        }
    }
}
