//! Deciding whether a metric got worse by more than a limit. Doubt is an answer of its own, so that
//! nobody takes "not shown" for "not there".
use super::compare::{Comparison, SIGNIFICANCE, Verdict};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Worse by more than the limit.
    Worse,
    /// Not worse by more than the limit.
    NotWorse,
    /// The runs do not show which of the two it is.
    Unclear,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Worse => "worse",
            Outcome::NotWorse => "not_worse",
            Outcome::Unclear => "unclear",
        }
    }
}

/// `limit` is in percent of the baseline. `more_is_better` turns the bad direction around.
pub fn decide(c: &Comparison, limit: f64, more_is_better: bool) -> Outcome {
    let e = &c.evidence;
    // Few runs can be equal, or have a narrow interval, by chance.
    let enough_runs = e.smallest_p < SIGNIFICANCE;
    if e.constant {
        return if enough_runs { Outcome::NotWorse } else { Outcome::Unclear };
    }
    // Nothing has no percentages, but more than nothing is above every limit.
    if e.median_a == 0.0 {
        let (bad, good) =
            if more_is_better { (Verdict::Lower, Verdict::Higher) } else { (Verdict::Higher, Verdict::Lower) };
        return match c.verdict {
            v if v == bad => Outcome::Worse,
            v if v == good => Outcome::NotWorse,
            _ => Outcome::Unclear,
        };
    }
    let Some((low, high)) = e.ci else { return Outcome::Unclear };
    let (best, worst) = if more_is_better { (-high, -low) } else { (low, high) };
    if c.p_corrected < SIGNIFICANCE && best > limit {
        Outcome::Worse
    } else if worst <= limit && enough_runs {
        Outcome::NotWorse
    } else {
        Outcome::Unclear
    }
}

#[cfg(test)]
mod tests {
    use super::super::compare::{Correction, Evidence, judge};
    use super::*;

    fn outcome(a: &[f64], b: &[f64], limit: f64, more_is_better: bool) -> Outcome {
        let c = judge(vec![Evidence::new(a, b).unwrap()], 1.0, Correction::Holm).remove(0);
        decide(&c, limit, more_is_better)
    }

    fn around(center: f64, n: usize) -> Vec<f64> {
        (0..n).map(|i| center * (1.0 + (i * 7 % n) as f64 * 0.001)).collect()
    }

    #[test]
    fn three_outcomes() {
        let base = around(100.0, 10);
        let less_is_better = |b: &[f64], limit| outcome(&base, b, limit, false);
        assert_eq!(less_is_better(&around(110.0, 10), 5.0), Outcome::Worse);
        assert_eq!(less_is_better(&around(110.0, 10), 20.0), Outcome::NotWorse, "worse, but within the limit");
        assert_eq!(less_is_better(&around(90.0, 10), 5.0), Outcome::NotWorse);
        assert_eq!(less_is_better(&around(105.0, 10), 5.0), Outcome::Unclear, "the limit is inside of the interval");
        assert_eq!(less_is_better(&base, 5.0), Outcome::NotWorse);
        assert_eq!(outcome(&base, &around(90.0, 10), 5.0, true), Outcome::Worse);
        assert_eq!(outcome(&base, &around(110.0, 10), 5.0, true), Outcome::NotWorse);
    }

    #[test]
    fn too_few_runs_are_never_an_all_clear() {
        for n in [1, 2, 3] {
            for center in [90.0, 100.0, 200.0] {
                assert_eq!(
                    outcome(&around(100.0, n), &around(center, n), 5.0, false),
                    Outcome::Unclear,
                    "{n} {center}"
                );
            }
        }
    }

    #[test]
    fn nothing_has_no_percentage() {
        let (nothing, some) = ([0.0; 8], around(5.0, 8));
        assert_eq!(outcome(&nothing, &some, 1000.0, false), Outcome::Worse);
        assert_eq!(outcome(&nothing, &some, 5.0, true), Outcome::NotWorse);
        assert_eq!(outcome(&nothing, &nothing, 5.0, false), Outcome::NotWorse);
        assert_eq!(outcome(&nothing[..2], &some[..2], 5.0, false), Outcome::Unclear);
        let shrunk = around(-5.0, 8);
        assert_eq!(outcome(&shrunk, &some, 5.0, false), Outcome::Unclear, "a negative baseline has no percentages");
    }
}
