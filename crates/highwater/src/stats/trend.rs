//! Finding drift: values that rise or fall in the order in which they were measured.
use super::compare::upper_tail;

/// Up to this many values without ties, the p-value is counted instead of approximated.
const EXACT_UP_TO: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trend {
    pub rising: bool,
    /// Two-sided.
    pub p: f64,
}

/// Mann-Kendall trend test for values in time order. Exact for few values without ties,
/// otherwise a normal approximation with corrections for ties and continuity.
///
/// Mann, Nonparametric tests against trend, 1945. Kendall, Rank Correlation Methods, 1975.
pub fn mann_kendall(values: &[f64]) -> Trend {
    let n = values.len();
    let mut s = 0i64;
    for (i, earlier) in values.iter().enumerate() {
        for later in &values[i + 1..] {
            s += i64::from(later > earlier) - i64::from(later < earlier);
        }
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let ties: f64 =
        sorted.chunk_by(|a, b| a == b).map(|same| same.len() as f64).map(|t| t * (t - 1.0) * (2.0 * t + 5.0)).sum();
    let nf = n as f64;
    let variance = (nf * (nf - 1.0) * (2.0 * nf + 5.0) - ties) / 18.0;
    let p = if ties == 0.0 && n <= EXACT_UP_TO {
        exact(n, s.unsigned_abs() as usize)
    } else if variance <= 0.0 {
        1.0
    } else {
        let z = (s.abs() as f64 - 1.0).max(0.0) / variance.sqrt();
        (2.0 * upper_tail(z)).min(1.0)
    };
    Trend { rising: s > 0, p }
}

/// P(|S| >= s) for a random order of `n` different values, by counting the orders with each
/// number of descents between pairs.
fn exact(n: usize, s: usize) -> f64 {
    let pairs = n * n.saturating_sub(1) / 2;
    let mut ways = vec![0.0f64; pairs + 1];
    ways[0] = 1.0;
    for k in 2..=n {
        // Placing the k-th value adds between 0 and k - 1 pairs in falling order.
        let before = ways.clone();
        for (falling, w) in ways.iter_mut().enumerate() {
            *w = before[falling.saturating_sub(k - 1)..=falling].iter().sum::<f64>() / k as f64;
        }
    }
    let falling = (pairs - s) / 2;
    (2.0 * ways[..=falling].iter().sum::<f64>()).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_steady_rise_is_a_trend() {
        let rising: Vec<f64> = (0..8).map(f64::from).collect();
        let trend = mann_kendall(&rising);
        assert!(trend.rising && (trend.p - 2.0 / 40_320.0).abs() < 1e-12, "{trend:?}");
        for flat in [&[1.0; 8][..], &[], &[1.0]] {
            assert_eq!(mann_kendall(flat), Trend { rising: false, p: 1.0 });
        }
    }

    proptest! {
        #[test]
        fn direction_does_not_matter(v in proptest::collection::vec(0u32..40, 0..30)) {
            let v: Vec<f64> = v.into_iter().map(f64::from).collect();
            let p = mann_kendall(&v).p;
            let back: Vec<f64> = v.iter().rev().copied().collect();
            prop_assert!((0.0..=1.0).contains(&p));
            prop_assert!((p - mann_kendall(&back).p).abs() < 1e-9);
        }
    }
}
