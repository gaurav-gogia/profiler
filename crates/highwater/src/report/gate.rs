//! The regression check: which candidates got worse by more than the user allows.
use super::Dataset;
use crate::metrics::{self, Def};
use crate::stats::gate::{Outcome, decide};
use std::str::FromStr;

/// How much worse a metric may get.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limit {
    pub def: &'static Def,
    /// Of the baseline.
    pub percent: f64,
}

impl FromStr for Limit {
    type Err = String;
    fn from_str(s: &str) -> Result<Limit, String> {
        let (id, percent) = s.split_once(':').ok_or("expected METRIC:PERCENT, for example time.wall:5")?;
        let def = metrics::lookup(id)?;
        match percent.parse::<f64>() {
            Ok(percent) if percent.is_finite() && percent >= 0.0 => Ok(Limit { def, percent }),
            _ => Err(format!("'{percent}' is not a percentage; expected a number that is not negative")),
        }
    }
}

/// One limit applied to one candidate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Checked {
    pub limit: Limit,
    /// Position of the group.
    pub candidate: usize,
    pub outcome: Outcome,
}

pub fn check(data: &Dataset, limits: &[Limit]) -> Vec<Checked> {
    let candidates = || (0..data.groups.len()).filter(|i| Some(*i) != data.baseline);
    let one = |limit: Limit, candidate: usize| {
        // Without values on both sides there is nothing to clear the candidate with.
        let outcome = data
            .compared(limit.def, candidate)
            .map_or(Outcome::Unclear, |c| decide(c, limit.percent, limit.def.more_is_better()));
        Checked { limit, candidate, outcome }
    };
    limits.iter().flat_map(|limit| candidates().map(move |candidate| one(*limit, candidate))).collect()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{dataset, runs};
    use super::*;
    use crate::metrics as m;

    #[test]
    fn limits_are_parsed() {
        assert_eq!("time.wall:2.5".parse(), Ok(Limit { def: m::TIME_WALL, percent: 2.5 }));
        for (wrong, message) in [
            ("time.wall", "expected METRIC:PERCENT"),
            ("time.wal:5", "did you mean time.wall?"),
            ("time.wall:-1", "not a percentage"),
            ("time.wall:NaN", "not a percentage"),
            ("time.wall:5%", "not a percentage"),
        ] {
            let error = wrong.parse::<Limit>().unwrap_err();
            assert!(error.contains(message), "{wrong}: {error}");
        }
    }

    #[test]
    fn a_metric_without_values_is_unclear() {
        let runs = runs();
        let limits = [m::TIME_WALL, m::MEM_SWAP_PEAK].map(|def| Limit { def, percent: 5.0 });
        let outcomes: Vec<_> = check(&dataset(&runs), &limits).iter().map(|c| (c.candidate, c.outcome)).collect();
        assert_eq!(outcomes, [(1, Outcome::NotWorse), (1, Outcome::Unclear)]);
    }
}
