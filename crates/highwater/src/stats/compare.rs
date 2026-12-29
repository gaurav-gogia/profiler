//! Deciding whether sets of runs differ.
use super::across::{deviation, median, middle_95, resampled_medians, resampled_ratios};
use super::effect::{Delta, cliffs_delta};
use super::multi::holm;
use super::paired;

pub const SIGNIFICANCE: f64 = 0.05;
/// Distance between no change and a change that is found 80 % of the time at the 5 % level, in
/// standard errors. Bloom, Minimum detectable effects, 1995.
const DETECTABLE_ERRORS: f64 = 2.8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Correction {
    /// Keep the chance of any false verdict among all tests below 5 %
    Holm,
    /// Judge every test on its own
    None,
}

impl Correction {
    pub fn as_str(self) -> &'static str {
        match self {
            Correction::Holm => "holm",
            Correction::None => "none",
        }
    }
}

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

/// What two sets of values say about a difference, before anything is decided.
#[derive(Clone, Debug, PartialEq)]
pub struct Evidence {
    pub median_a: f64,
    pub median_b: f64,
    /// Whether the two sides were compared round by round.
    pub paired: bool,
    /// Change of the median in percent, or the median change of all rounds. `None` unless the
    /// baseline is positive.
    pub change: Option<f64>,
    /// Bootstrap 95 % confidence interval of the change in percent, for this test alone.
    pub ci: Option<(f64, f64)>,
    pub delta: Delta,
    /// Two-sided Mann-Whitney U test, or signed-rank test of the rounds, for this test alone.
    pub p: f64,
    /// About the smallest change in percent that these runs would show in 4 of 5 attempts. `None`
    /// if they are too few to show any, or if there is no ratio.
    pub detectable: Option<f64>,
    /// Every value on both sides is the same, so there is nothing to test.
    pub constant: bool,
    /// The smallest p-value that this many runs can give.
    pub(super) smallest_p: f64,
    /// Below zero if the values got smaller.
    shift: f64,
}

fn percent(ratio: f64) -> f64 {
    (ratio - 1.0) * 100.0
}

/// The interval of the change and the detectable change, both in percent.
fn from_ratios(ratios: &[f64], smallest_p: f64) -> (Option<(f64, f64)>, Option<f64>) {
    let ci = (!ratios.is_empty()).then(|| {
        let (lo, hi) = middle_95(ratios);
        (percent(lo), percent(hi))
    });
    let has_logarithm = ratios.first().is_some_and(|smallest| *smallest > 0.0);
    let detectable = (has_logarithm && smallest_p < SIGNIFICANCE).then(|| {
        let logarithms: Vec<f64> = ratios.iter().map(|r| r.ln()).collect();
        percent((DETECTABLE_ERRORS * deviation(&logarithms)).exp())
    });
    (ci, detectable)
}

impl Evidence {
    /// Compares `b` with the baseline `a`. `None` if a side is empty.
    pub fn new(a: &[f64], b: &[f64]) -> Option<Evidence> {
        let (median_a, median_b) = (median(a)?, median(b)?);
        // A ratio to a negative or missing size would point in the wrong direction.
        let change = (median_a > 0.0).then(|| percent(median_b / median_a));
        let ratios =
            if a.len() > 1 && b.len() > 1 && a.iter().all(|v| *v > 0.0) { resampled_ratios(a, b) } else { Vec::new() };
        let smallest_p = smallest_p(a.len(), b.len());
        let (ci, detectable) = from_ratios(&ratios, smallest_p);
        Some(Evidence {
            median_a,
            median_b,
            paired: false,
            change,
            ci,
            delta: cliffs_delta(a, b, false)?,
            p: mann_whitney(a, b),
            detectable,
            constant: a.iter().chain(b).all(|v| *v == a[0]),
            smallest_p,
            shift: median_b - median_a,
        })
    }

    /// Compares `b[i]` with `a[i]`, which were measured in the same round. `None` if there is no
    /// round, or if a side misses one.
    pub fn paired(a: &[f64], b: &[f64]) -> Option<Evidence> {
        if a.len() != b.len() {
            return None;
        }
        let (median_a, median_b) = (median(a)?, median(b)?);
        let rounds = || a.iter().zip(b);
        let ratios: Vec<f64> =
            if a.iter().all(|v| *v > 0.0) { rounds().map(|(a, b)| b / a).collect() } else { Vec::new() };
        // Logarithms weigh half as long like twice as long.
        let has_logarithms = !ratios.is_empty() && ratios.iter().all(|r| *r > 0.0);
        let differences: Vec<f64> = if has_logarithms {
            ratios.iter().map(|r| r.ln()).collect()
        } else {
            rounds().map(|(a, b)| b - a).collect()
        };
        let smallest_p = paired::smallest_p(a.len());
        let resampled = if ratios.len() > 1 { resampled_medians(&ratios) } else { Vec::new() };
        let (ci, detectable) = from_ratios(&resampled, smallest_p);
        Some(Evidence {
            median_a,
            median_b,
            paired: true,
            change: median(&ratios).map(percent),
            ci,
            delta: cliffs_delta(a, b, true)?,
            p: paired::signed_rank(&differences),
            detectable,
            constant: a.iter().chain(b).all(|v| *v == a[0]),
            smallest_p,
            shift: median(&differences)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Comparison {
    pub evidence: Evidence,
    /// Corrected for all tests that were judged together.
    pub p_corrected: f64,
    pub verdict: Verdict,
}

/// Number of tests among `evidence`. Comparing equal constants cannot give a false finding, so
/// it does not count.
pub fn tests(evidence: &[Evidence]) -> usize {
    evidence.iter().filter(|e| !e.constant).count()
}

/// Judges all tests together. `min_effect` is in percent.
pub fn judge(evidence: Vec<Evidence>, min_effect: f64, correction: Correction) -> Vec<Comparison> {
    let p: Vec<f64> = evidence.iter().filter(|e| !e.constant).map(|e| e.p).collect();
    let mut corrected = match correction {
        Correction::Holm => holm(&p),
        Correction::None => p,
    }
    .into_iter();
    let judged = evidence.into_iter().map(|mut e| {
        let p_corrected = if e.constant { e.p } else { corrected.next().expect("one per test") };
        // Smaller changes are found, but do not count.
        e.detectable = e.detectable.map(|d| d.max(min_effect));
        let clear = p_corrected < SIGNIFICANCE && e.ci.is_none_or(|(lo, hi)| lo > 0.0 || hi < 0.0);
        let verdict = if e.constant {
            Verdict::Equal
        } else if !clear || e.change.is_some_and(|c| c.abs() < min_effect) || e.shift == 0.0 {
            Verdict::Inconclusive
        } else if e.shift < 0.0 {
            Verdict::Lower
        } else {
            Verdict::Higher
        };
        Comparison { evidence: e, p_corrected, verdict }
    });
    judged.collect()
}

/// Whether even the clearest possible difference could not get a verdict, because there are too
/// few runs for this many tests.
pub fn out_of_reach(evidence: &[Evidence], correction: Correction) -> bool {
    let tests = match correction {
        Correction::Holm => tests(evidence),
        Correction::None => 1,
    };
    let mut open = evidence.iter().filter(|e| !e.constant).peekable();
    open.peek().is_some() && open.all(|e| e.smallest_p * tests as f64 >= SIGNIFICANCE)
}

/// The p-value of two completely separate sets: 2 / C(n + m, n).
fn smallest_p(n: usize, m: usize) -> f64 {
    let arrangements: f64 = (1..=n.min(m)).map(|i| (n.max(m) + i) as f64 / i as f64).product();
    (2.0 / arrangements).min(1.0)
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
pub(super) fn upper_tail(z: f64) -> f64 {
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

    fn compare(a: &[f64], b: &[f64], min_effect: f64) -> Comparison {
        judge(vec![Evidence::new(a, b).unwrap()], min_effect, Correction::Holm).remove(0)
    }

    fn base() -> Vec<f64> {
        (0..10).map(|i| 100.0 + f64::from(i) * 0.1).collect()
    }

    fn times(v: &[f64], factor: f64) -> Vec<f64> {
        v.iter().map(|v| v * factor).collect()
    }

    #[test]
    fn verdicts() {
        let base = base();
        let verdict = |b: &[f64], min| compare(&base, b, min).verdict;
        assert_eq!(verdict(&times(&base, 0.9), 1.0), Verdict::Lower);
        assert_eq!(verdict(&times(&base, 1.1), 1.0), Verdict::Higher);
        assert_eq!(verdict(&base, 1.0), Verdict::Inconclusive);
        assert_eq!(verdict(&times(&base, 1.1), 20.0), Verdict::Inconclusive, "below the smallest effect");
        assert_eq!(compare(&[5.0; 6], &[5.0; 6], 1.0).verdict, Verdict::Equal);
        // Three runs a side can never reach significance.
        assert_eq!(compare(&base[..3], &times(&base[..3], 2.0), 1.0).verdict, Verdict::Inconclusive);
        // From nothing to something has no ratio, but is still a change.
        let c = compare(&[0.0; 8], &base[..8], 1.0);
        assert_eq!((c.evidence.change, c.verdict), (None, Verdict::Higher));
        assert_eq!(Evidence::new(&[], &base), None);
    }

    #[test]
    fn negative_baselines_have_no_ratio() {
        // An output that shrank by 800 bytes, and then by 400.
        let (a, b): (Vec<_>, Vec<_>) = (0..8).map(|i| (-800.0 - f64::from(i), -400.0 - f64::from(i))).unzip();
        let c = compare(&a, &b, 1.0);
        assert_eq!((c.evidence.change, c.evidence.ci, c.verdict), (None, None, Verdict::Higher));
    }

    #[test]
    fn rounds_hide_what_changes_for_both_sides() {
        // The machine gets a lot slower over time, and one side is always 2 % faster.
        let a: Vec<f64> = (0..10).map(|i| 100.0 + f64::from(i) * 10.0).collect();
        let b: Vec<f64> = a.iter().enumerate().map(|(i, v)| v * (0.98 + 0.0001 * i as f64)).collect();
        let one = |e| judge(vec![e], 1.0, Correction::Holm).remove(0);
        let (apart, together) = (one(Evidence::new(&a, &b).unwrap()), one(Evidence::paired(&a, &b).unwrap()));
        assert_eq!((apart.verdict, together.verdict), (Verdict::Inconclusive, Verdict::Lower));
        let e = together.evidence;
        assert!((e.change.unwrap() + 1.95).abs() < 0.01 && e.p == 2.0 / 1024.0, "{e:?}");
        assert!(e.detectable.unwrap() < apart.evidence.detectable.unwrap() / 5.0);

        assert_eq!(Evidence::paired(&a, &b[1..]), None);
        assert_eq!(Evidence::paired(&[], &[]), None);
        assert_eq!(one(Evidence::paired(&[5.0; 6], &[5.0; 6]).unwrap()).verdict, Verdict::Equal);
        assert_eq!(one(Evidence::paired(&a, &a).unwrap()).verdict, Verdict::Inconclusive);
        // From nothing to something has no ratio, but is still a change.
        let grown = one(Evidence::paired(&[0.0; 8], &b[..8]).unwrap());
        assert_eq!((grown.evidence.change, grown.evidence.ci, grown.verdict), (None, None, Verdict::Higher));
        // Down to nothing has a ratio, but no logarithm.
        let gone = one(Evidence::paired(&a, &[0.0; 10]).unwrap());
        assert_eq!(
            (gone.evidence.change, gone.evidence.detectable, gone.verdict),
            (Some(-100.0), None, Verdict::Lower)
        );
    }

    #[test]
    fn detectable_change_depends_on_the_noise_and_the_number_of_runs() {
        let noisy: Vec<f64> = (0..10).map(|i| 100.0 + f64::from(i * 7 % 10)).collect();
        let quiet = compare(&base(), &base(), 0.0).evidence.detectable.unwrap();
        let loud = compare(&noisy, &noisy, 0.0).evidence.detectable.unwrap();
        assert!(quiet > 0.0 && quiet < 1.5 && loud > 5.0 * quiet, "{quiet} {loud}");
        assert_eq!(compare(&base(), &base(), 5.0).evidence.detectable, Some(5.0), "smaller changes do not count");
        assert_eq!(compare(&noisy[..3], &noisy[..3], 0.0).evidence.detectable, None, "three runs show nothing");
    }

    #[test]
    fn many_tests_need_stronger_evidence() {
        let (base, slower) = (base(), times(&base(), 1.1));
        // Five clearly separate runs a side: p = 2 / 252, which only survives a few tests.
        let clear = Evidence::new(&base[..5], &slower[..5]).unwrap();
        let constant = Evidence::new(&[1.0; 5], &[1.0; 5]).unwrap();
        for (tests, expected) in [(6, Verdict::Higher), (7, Verdict::Inconclusive)] {
            let mut all = vec![clear.clone(); tests];
            all.insert(1, constant.clone());
            assert_eq!(out_of_reach(&all, Correction::Holm), expected == Verdict::Inconclusive);
            assert!(!out_of_reach(&all, Correction::None));
            let judged = judge(all.clone(), 1.0, Correction::Holm);
            assert_eq!((judged[0].verdict, judged[1].verdict), (expected, Verdict::Equal));
            assert_eq!(judge(all, 1.0, Correction::None)[0].verdict, Verdict::Higher);
        }
        assert!(!out_of_reach(&[constant], Correction::Holm));
        assert!(out_of_reach(&[Evidence::new(&base[..3], &slower[..3]).unwrap()], Correction::None));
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
