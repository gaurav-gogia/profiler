//! Differences between two sides that were measured in the same rounds. What changes from round
//! to round hits both sides, so it cancels out.
use super::compare::upper_tail;

/// The exact distribution is counted up to here. Beyond it, the approximation is as good.
const EXACT_PAIRS: usize = 200;

/// Two-sided p-value of the signed-rank test for differences around zero. Pairs without a
/// difference are dropped, and equal differences share their rank.
///
/// Wilcoxon, Individual comparisons by ranking methods, 1945.
pub fn signed_rank(differences: &[f64]) -> f64 {
    let mut sorted: Vec<f64> = differences.iter().copied().filter(|d| *d != 0.0).collect();
    sorted.sort_by(|a, b| a.abs().total_cmp(&b.abs()));
    if sorted.is_empty() {
        return 1.0;
    }
    // Twice the rank, because a shared rank can end in one half.
    let mut ranks: Vec<usize> = Vec::with_capacity(sorted.len());
    for same in sorted.chunk_by(|a, b| a.abs() == b.abs()) {
        let first = ranks.len() + 1;
        ranks.extend(vec![2 * first + same.len() - 1; same.len()]);
    }
    let total: usize = ranks.iter().sum();
    let positive: usize = sorted.iter().zip(&ranks).filter(|(d, _)| **d > 0.0).map(|(_, r)| r).sum();
    let smaller = positive.min(total - positive);
    let p = if ranks.len() <= EXACT_PAIRS { exact } else { approximate };
    p(&ranks, total, smaller)
}

fn approximate(ranks: &[usize], total: usize, smaller: usize) -> f64 {
    let variance = ranks.iter().map(|r| (*r as f64 / 2.0).powi(2)).sum::<f64>() / 4.0;
    let distance = (total as f64 / 2.0 - smaller as f64) / 2.0 - 0.5;
    (2.0 * upper_tail(distance.max(0.0) / variance.sqrt())).min(1.0)
}

/// Twice the share of all sign patterns whose positive ranks add up to `smaller` or less.
fn exact(ranks: &[usize], total: usize, smaller: usize) -> f64 {
    let mut ways = vec![0.0f64; total + 1];
    ways[0] = 1.0;
    let mut reached = 0;
    for rank in ranks {
        reached += rank;
        // Downwards, so that every rank is used once.
        for sum in (*rank..=reached).rev() {
            ways[sum] += ways[sum - rank];
        }
    }
    let patterns = 2f64.powi(ranks.len() as i32);
    (2.0 * ways[..=smaller].iter().sum::<f64>() / patterns).min(1.0)
}

/// The p-value if every round agrees on the direction. No result can be clearer.
pub fn smallest_p(rounds: usize) -> f64 {
    2f64.powi(1 - rounds.min(1000) as i32).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Tries every combination of signs.
    fn counted(differences: &[f64]) -> f64 {
        let sizes: Vec<f64> = differences.iter().filter(|d| **d != 0.0).map(|d| d.abs()).collect();
        let rank = |x: f64| {
            let (below, same) = (sizes.iter().filter(|s| **s < x).count(), sizes.iter().filter(|s| **s == x).count());
            below as f64 + (same as f64 + 1.0) / 2.0
        };
        let ranks: Vec<f64> = sizes.iter().map(|s| rank(*s)).collect();
        let total: f64 = ranks.iter().sum();
        let signs = differences.iter().filter(|d| **d != 0.0).map(|d| *d > 0.0);
        let positive: f64 = signs.zip(&ranks).filter(|(up, _)| *up).map(|(_, r)| r).sum();
        let smaller = positive.min(total - positive);
        let patterns = 1u32 << ranks.len();
        let sum = |p: u32| ranks.iter().enumerate().filter(|(i, _)| p >> i & 1 == 1).map(|(_, r)| r).sum::<f64>();
        let extreme = (0..patterns).filter(|p| sum(*p) <= smaller).count();
        (2.0 * extreme as f64 / f64::from(patterns)).min(1.0)
    }

    #[test]
    fn known_values() {
        assert_eq!(signed_rank(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]), 2.0 / 64.0);
        assert_eq!(signed_rank(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0]), 2.0 / 64.0, "a zero says nothing");
        assert_eq!((signed_rank(&[]), signed_rank(&[0.0; 9]), signed_rank(&[3.0])), (1.0, 1.0, 1.0));
        assert_eq!((smallest_p(6), smallest_p(1), smallest_p(0)), (2.0 / 64.0, 1.0, 1.0));
        assert!(smallest_p(usize::MAX) < 1e-100);
    }

    #[test]
    fn the_approximation_continues_the_exact_values() {
        let ranks: Vec<usize> = (1..=EXACT_PAIRS).map(|rank| 2 * rank).collect();
        let total: usize = ranks.iter().sum();
        for share in [0.36, 0.42, 0.46, 0.5] {
            // Without ties, every sum of doubled ranks is even.
            let smaller = (total as f64 * share / 2.0) as usize * 2;
            let (exact, near) = (exact(&ranks, total, smaller), approximate(&ranks, total, smaller));
            assert!((exact - near).abs() < 0.001, "{share}: {exact} {near}");
        }
    }

    proptest! {
        #[test]
        fn matches_trying_every_sign(differences in proptest::collection::vec(-6i32..=6, 0..11)) {
            let differences: Vec<f64> = differences.into_iter().map(f64::from).collect();
            prop_assert!((signed_rank(&differences) - counted(&differences)).abs() < 1e-12);
            let turned: Vec<f64> = differences.iter().map(|d| -d).collect();
            prop_assert_eq!(signed_rank(&differences), signed_rank(&turned));
        }
    }
}
