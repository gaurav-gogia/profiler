//! Size of a difference without a unit.
use super::across::{middle_95, resampled};

/// Cliff's delta: how much more often a value of `b` is above a value of `a` than below it.
/// 1 if every value of `b` is higher, -1 if every one is lower, 0 if neither side tends to be.
///
/// Cliff, Dominance statistics: ordinal analyses to answer ordinal questions, 1993.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Delta {
    pub value: f64,
    /// Bootstrap 95 % confidence interval. `None` if a side has a single run.
    pub ci: Option<(f64, f64)>,
}

/// How often each distinct value occurs on one side, lowest value first.
type Counts = Vec<u32>;

fn delta(a: &Counts, b: &Counts, pairs: f64) -> f64 {
    let total: u32 = a.iter().sum();
    let (mut below, mut sum) = (0u32, 0i64);
    for (in_a, in_b) in a.iter().zip(b) {
        let above = total - below - in_a;
        sum += i64::from(*in_b) * (i64::from(below) - i64::from(above));
        below += in_a;
    }
    sum as f64 / pairs
}

/// `None` if a side is empty. `paired` means that `a[i]` and `b[i]` belong together, so they are
/// also drawn together for the interval.
pub fn cliffs_delta(a: &[f64], b: &[f64], paired: bool) -> Option<Delta> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let mut distinct = [a, b].concat();
    distinct.sort_by(f64::total_cmp);
    distinct.dedup();
    // Only the order of the values matters, so positions replace them.
    let positions = |v: &[f64]| v.iter().map(|x| distinct.partition_point(|d| d < x)).collect::<Vec<_>>();
    let (a, b) = (positions(a), positions(b));
    let pairs = (a.len() * b.len()) as f64;
    let count = |counts: &mut Counts, positions: &mut dyn Iterator<Item = usize>| {
        counts.clear();
        counts.resize(distinct.len(), 0);
        positions.for_each(|i| counts[i] += 1);
    };
    let (mut in_a, mut in_b) = (Counts::new(), Counts::new());
    count(&mut in_a, &mut a.iter().copied());
    count(&mut in_b, &mut b.iter().copied());
    let value = delta(&in_a, &in_b, pairs);
    let mut drawn = vec![0; a.len()];
    let ci = (a.len() > 1 && b.len() > 1).then(|| {
        middle_95(&resampled(a.len().max(b.len()), |rng| {
            if paired {
                drawn.iter_mut().for_each(|i| *i = rng.below(a.len()));
                count(&mut in_a, &mut drawn.iter().map(|&i| a[i]));
                count(&mut in_b, &mut drawn.iter().map(|&i| b[i]));
                return delta(&in_a, &in_b, pairs);
            }
            count(&mut in_a, &mut (0..a.len()).map(|_| a[rng.below(a.len())]));
            count(&mut in_b, &mut (0..b.len()).map(|_| b[rng.below(b.len())]));
            delta(&in_a, &in_b, pairs)
        }))
    });
    Some(Delta { value, ci })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn complete_separation_is_one() {
        let d = cliffs_delta(&[1.0, 2.0, 3.0], &[4.0, 5.0], false).unwrap();
        assert_eq!((d.value, d.ci), (1.0, Some((1.0, 1.0))));
        assert_eq!(cliffs_delta(&[4.0], &[1.0, 2.0], false).unwrap(), Delta { value: -1.0, ci: None });
        assert_eq!(cliffs_delta(&[7.0; 5], &[7.0; 5], true).unwrap().value, 0.0);
        assert_eq!(cliffs_delta(&[], &[1.0], false), None);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]
        #[test]
        fn matches_counting_every_pair(
            a in proptest::collection::vec(0u32..12, 1..15),
            b in proptest::collection::vec(0u32..12, 1..15),
        ) {
            let f = |v: &[u32]| v.iter().map(|x| f64::from(*x)).collect::<Vec<_>>();
            let pairs = || a.iter().flat_map(|x| b.iter().map(move |y| (x, y)));
            let (above, below) = (pairs().filter(|(x, y)| y > x).count(), pairs().filter(|(x, y)| y < x).count());
            let expected = (above as f64 - below as f64) / (a.len() * b.len()) as f64;
            let found = cliffs_delta(&f(&a), &f(&b), a.len() == b.len()).unwrap();
            prop_assert!((found.value - expected).abs() < 1e-12);
            if let Some((lo, hi)) = found.ci {
                prop_assert!(-1.0 <= lo && lo <= hi && hi <= 1.0);
            }
        }
    }
}
