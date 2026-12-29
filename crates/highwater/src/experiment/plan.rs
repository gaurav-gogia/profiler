//! The order of the runs of an experiment.
use super::Order;
use crate::stats::across::Rng;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// Position in the list of configurations.
    pub configuration: usize,
    /// The round, starting at 1. `None` for a sequential order, which has no rounds.
    pub block: Option<u32>,
    pub warmup: bool,
}

/// Stored with the experiment, so that a later version continues in the same order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Factors and their values as text.
    pub configurations: Vec<Vec<(String, String)>>,
    pub steps: Vec<Step>,
}

/// `seed` only matters for a random order.
pub fn steps(configurations: usize, warmup: u32, runs: u32, order: Order, seed: u64) -> Vec<Step> {
    let rounds = 0..warmup + runs;
    if order == Order::Sequential {
        let all = |configuration| {
            rounds.clone().map(move |round| Step { configuration, block: None, warmup: round < warmup })
        };
        return (0..configurations).flat_map(all).collect();
    }
    let mut rng = Rng::new(seed);
    let mut out = Vec::new();
    for round in rounds {
        let mut this: Vec<usize> = (0..configurations).collect();
        match order {
            Order::Random => {
                // Fisher and Yates.
                for last in (1..this.len()).rev() {
                    this.swap(last, rng.below(last + 1));
                }
            }
            _ => this.rotate_left(round as usize % configurations.max(1)),
        }
        let step = |configuration| Step { configuration, block: Some(round + 1), warmup: round < warmup };
        out.extend(this.into_iter().map(step));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn order(steps: &[Step]) -> Vec<usize> {
        steps.iter().map(|s| s.configuration).collect()
    }

    #[test]
    fn known_orders() {
        let plan = |order| steps(3, 1, 2, order, 7);
        assert_eq!(order(&plan(Order::Interleaved)), [0, 1, 2, 1, 2, 0, 2, 0, 1]);
        let sequential = plan(Order::Sequential);
        assert_eq!(order(&sequential), [0, 0, 0, 1, 1, 1, 2, 2, 2]);
        assert_eq!(sequential.iter().map(|s| s.warmup).filter(|w| *w).count(), 3);
        assert!(sequential[3].warmup && sequential.iter().all(|s| s.block.is_none()));
        assert_ne!(steps(9, 0, 9, Order::Random, 1), steps(9, 0, 9, Order::Random, 2));
    }

    /// Resuming on another version relies on the stored plan, but a published seed must still
    /// give the published order.
    #[test]
    fn a_seed_keeps_its_order() {
        assert_eq!(order(&steps(4, 0, 2, Order::Random, 42)), [1, 3, 0, 2, 2, 3, 0, 1]);
    }

    proptest! {
        #[test]
        fn every_block_has_every_configuration_once(
            configurations in 1usize..8, warmup in 0u32..3, runs in 1u32..12, seed: u64, random: bool,
        ) {
            let kind = if random { Order::Random } else { Order::Interleaved };
            let plan = steps(configurations, warmup, runs, kind, seed);
            prop_assert_eq!(&plan, &steps(configurations, warmup, runs, kind, seed));
            prop_assert_eq!(plan.len(), configurations * (warmup + runs) as usize);
            for (i, round) in plan.chunks(configurations).enumerate() {
                prop_assert!(round.iter().all(|s| s.block == Some(i as u32 + 1) && s.warmup == (i < warmup as usize)));
                let mut found = order(round);
                found.sort();
                prop_assert_eq!(found, (0..configurations).collect::<Vec<_>>());
            }
        }

        #[test]
        fn a_sequential_order_has_the_same_runs(configurations in 1usize..8, warmup in 0u32..3, runs in 1u32..12) {
            let count = |order| {
                let plan = steps(configurations, warmup, runs, order, 0);
                (0..configurations).map(|c| plan.iter().filter(|s| s.configuration == c && !s.warmup).count()).collect::<Vec<_>>()
            };
            prop_assert_eq!(count(Order::Sequential), count(Order::Interleaved));
        }
    }
}
