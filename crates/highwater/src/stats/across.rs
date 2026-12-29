//! Statistics across repeated runs. No normal distribution is assumed.

pub const RESAMPLES: usize = 10_000;
/// Large groups are resampled less often, so that ten thousand runs do not take minutes. Their
/// intervals are narrow, so the missing resamples hardly matter.
const MOST_DRAWS: usize = 10_000_000;
const FEWEST_RESAMPLES: usize = 1_000;

/// SplitMix64. Resampling needs speed and a fixed seed, not unpredictability.
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        ((u128::from(z) * n as u128) >> 64) as usize
    }
}

fn sorted(v: &[f64]) -> Vec<f64> {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    v
}

/// Quantile of sorted values with linear interpolation.
fn quantile(sorted: &[f64], q: f64) -> f64 {
    let at = q * (sorted.len() - 1) as f64;
    let (lo, hi) = (sorted[at.floor() as usize], sorted[at.ceil() as usize]);
    lo + (hi - lo) * at.fract()
}

pub fn median(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| quantile(&sorted(v), 0.5))
}

fn resampled_median(v: &[f64], rng: &mut Rng, buffer: &mut Vec<f64>) -> f64 {
    buffer.clear();
    buffer.extend((0..v.len()).map(|_| v[rng.below(v.len())]));
    let mid = buffer.len() / 2;
    let odd = buffer.len() % 2 == 1;
    let (below, m, _) = buffer.select_nth_unstable_by(mid, f64::total_cmp);
    if odd { *m } else { (*m + below.iter().copied().fold(f64::MIN, f64::max)) / 2.0 }
}

/// Sorted values of a statistic over resamples of groups with up to `n` runs.
pub fn resampled(n: usize, mut statistic: impl FnMut(&mut Rng) -> f64) -> Vec<f64> {
    let mut rng = Rng(0x6869_6768_7761_7465);
    let times = (MOST_DRAWS / n.max(1)).clamp(FEWEST_RESAMPLES, RESAMPLES);
    sorted(&(0..times).map(|_| statistic(&mut rng)).collect::<Vec<_>>())
}

/// The range that holds the middle 95 % of sorted values.
pub fn middle_95(sorted: &[f64]) -> (f64, f64) {
    (quantile(sorted, 0.025), quantile(sorted, 0.975))
}

/// Resampled medians of `v`, sorted.
pub fn resampled_medians(v: &[f64]) -> Vec<f64> {
    let mut buffer = Vec::new();
    resampled(v.len(), |rng| resampled_median(v, rng, &mut buffer))
}

/// Resampled values of `median(b) / median(a)`, sorted.
pub fn resampled_ratios(a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut buffer = Vec::new();
    resampled(a.len().max(b.len()), |rng| {
        let base = resampled_median(a, rng, &mut buffer);
        resampled_median(b, rng, &mut buffer) / base
    })
}

/// Bootstrap 95 % confidence interval of `median(b) / median(a)`.
pub fn ratio_interval(a: &[f64], b: &[f64]) -> (f64, f64) {
    middle_95(&resampled_ratios(a, b))
}

/// Sample standard deviation. Zero for a single value.
pub fn deviation(v: &[f64]) -> f64 {
    if v.len() < 2 {
        return 0.0;
    }
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (v.len() - 1) as f64).sqrt()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub n: usize,
    pub median: f64,
    /// Bootstrap 95 % confidence interval of the median. `None` for a single run.
    pub ci: Option<(f64, f64)>,
    pub mean: f64,
    /// Sample standard deviation. Zero for a single run.
    pub sd: f64,
    pub min: f64,
    pub max: f64,
    /// Positions of values beyond 1.5 interquartile ranges. They are flagged, never removed.
    pub outliers: Vec<usize>,
}

pub fn summarize(v: &[f64]) -> Option<Summary> {
    let s = sorted(v);
    let (min, max) = (*s.first()?, *s.last()?);
    let n = v.len();
    let mean = v.iter().sum::<f64>() / n as f64;
    let (q1, q3) = (quantile(&s, 0.25), quantile(&s, 0.75));
    let reach = 1.5 * (q3 - q1);
    let outliers = if n < 4 {
        Vec::new() // quartiles of fewer values say nothing
    } else {
        (0..n).filter(|&i| v[i] < q1 - reach || v[i] > q3 + reach).collect()
    };
    let ci = (n > 1).then(|| middle_95(&resampled_medians(v)));
    Some(Summary { n, median: quantile(&s, 0.5), ci, mean, sd: deviation(v), min, max, outliers })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn known_values() {
        let s = summarize(&[1.0, 2.0, 3.0, 4.0, 100.0]).unwrap();
        assert_eq!((s.median, s.mean, s.min, s.max), (3.0, 22.0, 1.0, 100.0));
        assert_eq!(s.outliers, [4]);
        assert!((s.sd - 43.6177).abs() < 1e-3);
        let one = summarize(&[5.0]).unwrap();
        assert_eq!((one.median, one.ci, one.sd), (5.0, None, 0.0));
        assert_eq!(summarize(&[]), None);
    }

    #[test]
    fn same_input_same_interval() {
        let v = [3.0, 1.0, 4.0, 1.0, 5.0, 9.0];
        assert_eq!(summarize(&v), summarize(&v));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]
        #[test]
        fn interval_contains_the_median(v in proptest::collection::vec(0.0f64..1e6, 2..30)) {
            let s = summarize(&v).unwrap();
            let (lo, hi) = s.ci.unwrap();
            prop_assert!(s.min <= lo && lo <= s.median + 1e-9 && s.median - 1e-9 <= hi && hi <= s.max);
        }

        #[test]
        fn fast_median_matches_sorting(v in proptest::collection::vec(0.0f64..100.0, 1..40)) {
            let mut buffer = Vec::new();
            resampled_median(&v, &mut Rng(1), &mut buffer);
            let expected = quantile(&sorted(&buffer), 0.5);
            prop_assert!((resampled_median(&v, &mut Rng(1), &mut buffer) - expected).abs() < 1e-9);
        }
    }
}
