//! Decides whether two groups can be compared round by round.
use super::Set;
use crate::record::RunRecord;
use crate::stats::compare::SIGNIFICANCE;
use crate::stats::paired::smallest_p;
use std::collections::BTreeMap;

/// How the runs of two groups belong together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pairing {
    /// Runs that were started on their own.
    Independent,
    /// The runs of one round: positions in the baseline and in the candidate.
    Rounds(Vec<(usize, usize)>),
    /// Runs of experiments that cannot be compared by round, and why.
    Broken(String),
}

/// The run of every round. `None` if a round has several.
fn by_round(set: &Set) -> Option<BTreeMap<(i64, i64), usize>> {
    let mut rounds = BTreeMap::new();
    for (i, run) in set.runs.iter().enumerate() {
        let round = run.place.as_ref().and_then(|p| Some((p.experiment, p.block?)))?;
        if rounds.insert(round, i).is_some() {
            return None;
        }
    }
    Some(rounds)
}

/// `tests` is how many tests can share one correction at most. The decision never looks at the results, or
/// it would favor the method that happens to find something.
pub fn pairing(baseline: &Set, candidate: &Set, tests: usize) -> Pairing {
    let runs = || baseline.runs.iter().chain(&candidate.runs);
    let has_place = |r: &&&RunRecord| r.place.is_some();
    if !runs().any(|r| has_place(&r)) {
        return Pairing::Independent;
    }
    let broken = |why: String| Pairing::Broken(why);
    if !runs().all(|r| has_place(&r)) {
        return broken("some of the runs do not belong to an experiment".into());
    }
    if runs().any(|r| r.place.as_ref().is_some_and(|p| p.block.is_none())) {
        return broken("a sequential order has no rounds".into());
    }
    let (Some(a), Some(b)) = (by_round(baseline), by_round(candidate)) else {
        return broken("a group has several runs in one round".into());
    };
    let pairs: Vec<(usize, usize)> = a.iter().filter_map(|(round, i)| Some((*i, *b.get(round)?))).collect();
    let incomplete = a.len() + b.len() - 2 * pairs.len();
    if incomplete > 0 {
        let rounds = if incomplete == 1 { "1 round has".into() } else { format!("{incomplete} rounds have") };
        return broken(format!("{rounds} a run of only one of the groups"));
    }
    if smallest_p(pairs.len()) * tests as f64 >= SIGNIFICANCE {
        let tests = if tests == 1 { "1 test".into() } else { format!("up to {tests} tests") };
        return broken(format!("{} rounds are too few for that with {tests}", pairs.len()));
    }
    Pairing::Rounds(pairs)
}

#[cfg(test)]
mod tests {
    use super::super::tests::run;
    use super::*;
    use crate::experiment::{Order, Place, Reboot};

    fn placed(experiment: i64, block: Option<i64>) -> RunRecord {
        let place = Place {
            experiment,
            name: "x".into(),
            order: Order::Interleaved,
            seed: None,
            reboot: Reboot::Off,
            position: 1,
            block,
            repeated_later: false,
        };
        RunRecord { place: Some(place), ..run(1, "a", 1.0) }
    }

    fn found(a: &[RunRecord], b: &[RunRecord], tests: usize) -> Pairing {
        let set = |runs: &'static str, r| Set { names: vec![runs.into()], runs: r };
        pairing(&set("a", a.iter().collect()), &set("b", b.iter().collect()), tests)
    }

    #[test]
    fn rounds_are_matched_by_number_and_not_by_order() {
        let a: Vec<_> = (1..=6).map(|i| placed(1, Some(i))).collect();
        let b: Vec<_> = (1..=6).rev().map(|i| placed(1, Some(i))).collect();
        let Pairing::Rounds(pairs) = found(&a, &b, 1) else { panic!() };
        assert_eq!(pairs, [(0, 5), (1, 4), (2, 3), (3, 2), (4, 1), (5, 0)]);
        // The rounds of another experiment are other rounds.
        let more = |runs: &[RunRecord]| -> Vec<_> {
            runs.iter().cloned().chain((1..=6).map(|i| placed(2, Some(i)))).collect()
        };
        assert!(matches!(found(&more(&a), &more(&b), 1), Pairing::Rounds(pairs) if pairs.len() == 12));
    }

    #[test]
    fn everything_else_says_why() {
        let rounds = |numbers: &[i64]| numbers.iter().map(|i| placed(1, Some(*i))).collect::<Vec<_>>();
        let (six, plain) = (rounds(&[1, 2, 3, 4, 5, 6]), vec![run(1, "a", 1.0)]);
        assert_eq!(found(&plain, &plain, 1), Pairing::Independent);
        for (other, tests, why) in [
            (plain, 1, "do not belong to an experiment"),
            (vec![placed(1, None)], 1, "a sequential order has no rounds"),
            (rounds(&[1, 2, 3, 4, 5, 5]), 1, "several runs in one round"),
            (rounds(&[1, 2, 3, 4, 5]), 1, "1 round has a run of only one"),
            (rounds(&[2, 3, 4, 5, 6, 7]), 1, "2 rounds have a run of only one"),
            (rounds(&[1, 2, 3, 4, 5, 6]), 2, "6 rounds are too few for that with up to 2 tests"),
        ] {
            let Pairing::Broken(text) = found(&six, &other, tests) else { panic!("{why}") };
            assert!(text.contains(why), "{text}");
        }
    }
}
