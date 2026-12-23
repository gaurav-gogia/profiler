//! Deciding whether two sets of runs differ.
use super::across::{median, ratio_interval};

const SIGNIFICANCE: f64 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Lower,
    Higher,
    /// Every value on both sides is the same.
    Equal,
    Inconclusive,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Lower => "lower",
            Verdict::Higher => "higher",
            Verdict::Equal => "equal",
            Verdict::Inconclusive => "inconclusive",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Comparison {
    pub median_a: f64,
    pub median_b: f64,
    /// Change of the median in percent. `None` if the baseline is zero.
    pub change: Option<f64>,
    /// 95 % confidence interval of the change in percent.
    pub ci: Option<(f64, f64)>,
    /// Two-sided Mann-Whitney U test.
    pub p: f64,
    pub verdict: Verdict,
}

/// Compares `b` with the baseline `a`. `min_effect` is in percent.
pub fn compare(a: &[f64], b: &[f64], min_effect: f64) -> Option<Comparison> {
    let (median_a, median_b) = (median(a)?, median(b)?);
    let percent = |ratio: f64| (ratio - 1.0) * 100.0;
    let change = (median_a != 0.0).then(|| percent(median_b / median_a));
    let ci = (a.len() > 1 && b.len() > 1 && a.iter().all(|v| *v != 0.0)).then(|| {
        let (lo, hi) = ratio_interval(a, b);
        (percent(lo), percent(hi))
    });
    let p = mann_whitney(a, b);
    let clear = p < SIGNIFICANCE && ci.is_none_or(|(lo, hi)| lo > 0.0 || hi < 0.0);
    let verdict = if a.iter().chain(b).all(|v| *v == a[0]) {
        Verdict::Equal
    } else if !clear || change.is_some_and(|c| c.abs() < min_effect) || median_a == median_b {
        Verdict::Inconclusive
    } else if median_b < median_a {
        Verdict::Lower
    } else {
        Verdict::Higher
    };
    Some(Comparison { median_a, median_b, change, ci, p, verdict })
}

/// Two-sided p-value. Exact for small sets without ties, otherwise a normal
/// approximation with corrections for ties and continuity.
pub fn mann_whitney(a: &[f64], b: &[f64]) -> f64 {
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return 1.0;
    }
    let mut all: Vec<(f64, bool)> = a.iter().map(|v| (*v, true)).chain(b.iter().map(|v| (*v, false))).collect();
    all.sort_by(|x, y| x.0.total_cmp(&y.0));
    let (mut rank_sum, mut ties, mut start) = (0.0, 0.0, 0);
    while start < all.len() {
        let mut end = start;
        while end < all.len() && all[end].0 == all[start].0 {
            end += 1;
        }
        let t = (end - start) as f64;
        // Tied values share the average of ranks start+1 to end.
        let rank = (start + end + 1) as f64 / 2.0;
        rank_sum += rank * all[start..end].iter().filter(|v| v.1).count() as f64;
        ties += t * t * t - t;
        start = end;
    }
    let (nf, mf) = (n as f64, m as f64);
    let u = rank_sum - nf * (nf + 1.0) / 2.0;
    let u = u.min(nf * mf - u);
    if ties == 0.0 && n * m <= 400 {
        return exact(n, m, u.round() as usize);
    }
    let total = nf + mf;
    let variance = nf * mf / 12.0 * (total + 1.0 - ties / (total * (total - 1.0)));
    if variance <= 0.0 {
        return 1.0;
    }
    let z = (nf * mf / 2.0 - u - 0.5).max(0.0) / variance.sqrt();
    (2.0 * upper_tail(z)).min(1.0)
}

/// P(U <= u) * 2 under the null hypothesis, by counting arrangements.
fn exact(n: usize, m: usize, u: usize) -> f64 {
    // ways[j][k]: arrangements of the values of a so far and j values of b with U = k.
    let size = n * m + 1;
    let mut ways = vec![vec![0.0f64; size]; m + 1];
    ways.iter_mut().for_each(|w| w[0] = 1.0);
    for _ in 1..=n {
        // The largest value belongs to a (it beats all j values of b) or to b.
        for j in 1..=m {
            // Downwards, so ways[j][k - j] still holds the count for one value of a less.
            for k in (0..size).rev() {
                let from_a = if k >= j { ways[j][k - j] } else { 0.0 };
                ways[j][k] = from_a + ways[j - 1][k];
            }
        }
    }
    let total: f64 = ways[m].iter().sum();
    (2.0 * ways[m][..=u].iter().sum::<f64>() / total).min(1.0)
}

/// P(Z > z) for a standard normal variable (Abramowitz and Stegun 26.2.17, error below 7.5e-8).
fn upper_tail(z: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.231_641_9 * z);
    let poly =
        t * (0.319_381_530 + t * (-0.356_563_782 + t * (1.781_477_937 + t * (-1.821_255_978 + t * 1.330_274_429))));
    (-z * z / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt() * poly
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn exact_p_values_match_tables() {
        // Complete separation: 2 / C(n+m, n).
        assert!((mann_whitney(&[1.0, 2.0, 3.0], &[4.0, 5.0, 6.0]) - 0.1).abs() < 1e-12);
        assert!((mann_whitney(&[1.0, 2.0, 3.0, 4.0, 5.0], &[6.0, 7.0, 8.0, 9.0, 10.0]) - 2.0 / 252.0).abs() < 1e-12);
        // U = 1 for n = m = 3: 2 * 2 / 20.
        assert!((mann_whitney(&[1.0, 2.0, 4.0], &[3.0, 5.0, 6.0]) - 0.2).abs() < 1e-12);
    }

    #[test]
    fn approximation_is_close_to_exact() {
        let a: Vec<f64> = (0..15).map(|i| f64::from(i) * 2.0).collect();
        let b: Vec<f64> = (0..15).map(|i| f64::from(i) * 2.0 + 9.0).collect();
        let exact = mann_whitney(&a, &b);
        // One tie switches to the approximation.
        let mut tied = b.clone();
        tied[14] = tied[13];
        assert!((mann_whitney(&a, &tied) - exact).abs() < 0.01, "{exact}");
    }

    #[test]
    fn verdicts() {
        let base: Vec<f64> = (0..10).map(|i| 100.0 + f64::from(i) * 0.1).collect();
        let times = |f: f64| base.iter().map(|v| v * f).collect::<Vec<_>>();
        let verdict = |b: &[f64], min| compare(&base, b, min).unwrap().verdict;
        assert_eq!(verdict(&times(0.9), 1.0), Verdict::Lower);
        assert_eq!(verdict(&times(1.1), 1.0), Verdict::Higher);
        assert_eq!(verdict(&base, 1.0), Verdict::Inconclusive);
        assert_eq!(verdict(&times(1.1), 20.0), Verdict::Inconclusive, "below the smallest effect");
        assert_eq!(compare(&[5.0; 6], &[5.0; 6], 1.0).unwrap().verdict, Verdict::Equal);
        // Three runs a side can never reach significance.
        assert_eq!(compare(&base[..3], &times(2.0)[..3], 1.0).unwrap().verdict, Verdict::Inconclusive);
        // From nothing to something has no ratio, but is still a change.
        let c = compare(&[0.0; 8], &base[..8], 1.0).unwrap();
        assert_eq!((c.change, c.verdict), (None, Verdict::Higher));
    }

    #[test]
    fn same_distribution_is_rarely_called_different() {
        // A fixed pseudo-random stream split into 200 pairs of 10 runs.
        let mut x = 1u64;
        let mut next = || {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            100.0 + (x >> 40) as f64 / (1u64 << 24) as f64 * 10.0
        };
        let wrong = (0..200)
            .filter(|_| {
                let a: Vec<f64> = (0..10).map(|_| next()).collect();
                let b: Vec<f64> = (0..10).map(|_| next()).collect();
                compare(&a, &b, 0.0).unwrap().verdict != Verdict::Inconclusive
            })
            .count();
        assert!(wrong <= 20, "{wrong} of 200");
    }

    proptest! {
        #[test]
        fn p_is_a_symmetric_probability(
            a in proptest::collection::vec(0u32..30, 1..12),
            b in proptest::collection::vec(0u32..30, 1..12),
        ) {
            let f = |v: &[u32]| v.iter().map(|x| f64::from(*x)).collect::<Vec<_>>();
            let p = mann_whitney(&f(&a), &f(&b));
            prop_assert!((0.0..=1.0).contains(&p));
            prop_assert!((p - mann_whitney(&f(&b), &f(&a))).abs() < 1e-9);
        }
    }
}
