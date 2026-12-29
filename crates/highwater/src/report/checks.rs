//! Properties of a set of runs that make its statistics harder to trust.
use super::{Check, Set};
use crate::metrics::Def;
use crate::platform::Exit;
use crate::record::{MarkKind, RunRecord};
use crate::stats::across::summarize;
use crate::stats::compare::SIGNIFICANCE;
use crate::stats::trend::mann_kendall;
use std::collections::{BTreeMap, BTreeSet};

/// Fewer runs give intervals that miss the true median too often.
const ENOUGH_RUNS: usize = 5;
/// The trend test finds little in fewer runs.
const RUNS_FOR_A_TREND: usize = 8;
/// Stricter than for verdicts, because this test runs unasked for every group.
const TREND_SIGNIFICANCE: f64 = 0.01;

fn count(runs: &[&RunRecord], f: impl Fn(&RunRecord) -> bool) -> usize {
    runs.iter().filter(|r| f(r)).count()
}

fn numbers(ids: impl Iterator<Item = Option<i64>>) -> String {
    ids.map(|id| id.map_or("?".into(), |n| format!("#{n}"))).collect::<Vec<_>>().join(", ")
}

/// Runs that were the first on their input since a boot, and runs that were not.
fn boots(runs: &[&RunRecord]) -> (usize, usize) {
    (count(runs, |r| r.repeats_in_boot() == Some(false)), count(runs, |r| r.repeats_in_boot() == Some(true)))
}

/// About the repetitions of one configuration. `watched` are the metrics to look at closely.
pub fn of_group(runs: &[&RunRecord], watched: &[&Def]) -> Vec<String> {
    let mut out = Vec::new();
    for def in watched {
        let measured: Vec<_> = runs.iter().filter_map(|r| Some((r.id, r.value(def)?))).collect();
        let values: Vec<f64> = measured.iter().map(|v| v.1).collect();
        let name = def.label_in_text();
        if let Some(s) = summarize(&values).filter(|s| !s.outliers.is_empty()) {
            let unusual = numbers(s.outliers.iter().map(|&i| measured[i].0));
            out.push(format!("unusual {name}, kept in the statistics: {unusual}"));
        }
        let trend = mann_kendall(&values);
        if values.len() >= RUNS_FOR_A_TREND && trend.p < TREND_SIGNIFICANCE {
            let direction = if trend.rising { "rose" } else { "fell" };
            let p = if trend.p < 0.0001 { "p < 0.0001".into() } else { format!("p = {:.4}", trend.p) };
            out.push(format!(
                "{name} {direction} from run to run ({p}), so the machine or the program changed over time"
            ));
        }
    }
    if runs.len() < ENOUGH_RUNS {
        out.push(format!("fewer than {ENOUGH_RUNS} runs: the intervals are not reliable"));
    }
    let (first, repeat) = boots(runs);
    if first > 0 && repeat > 0 {
        out.push(format!(
            "first runs since a boot ({first}) are mixed with repeats ({repeat}); file caches may differ, see --boot"
        ));
    }
    for (n, what) in [
        (count(runs, |r| r.has_mark(MarkKind::Faulty)), "runs used here although marked faulty"),
        (count(runs, |r| r.has_mark(MarkKind::Stale)), "runs used here although marked stale"),
        (count(runs, |r| r.warmup), "warmup runs used here"),
        (count(runs, |r| r.partial || r.timed_out), "runs that were interrupted or timed out"),
        (
            count(runs, |r| !r.partial && !r.timed_out && !matches!(r.exit, None | Some(Exit::Code(0)))),
            "runs used here although the program failed",
        ),
    ] {
        if n > 0 {
            out.push(format!("{what}: {n}"));
        }
    }
    // A choice among the results of a series can turn any of them into a finding.
    let deleted: BTreeMap<_, _> = runs.iter().map(|r| (r.group, r.deleted_in_group)).collect();
    let deleted: u64 = deleted.values().sum();
    if deleted > 0 {
        out.push(format!("runs of the same series that were deleted from the store: {deleted}"));
    }
    out
}

/// Differences between runs that can explain a difference between their results.
fn differences(runs: &[&RunRecord]) -> Vec<String> {
    type Fact = fn(&RunRecord) -> String;
    let facts: [(&str, Fact); 4] = [
        ("backends", |r| r.backend.clone()),
        ("sampling intervals", |r| r.interval_ns.to_string()),
        ("machines or kernels", |r| format!("{:?}", r.host)),
        ("versions of highwater", |r| r.tool_version.clone()),
    ];
    facts
        .into_iter()
        .filter(|(_, fact)| runs.iter().map(|r| fact(r)).collect::<BTreeSet<_>>().len() > 1)
        .map(|(what, _)| format!("the runs used different {what}, which can explain a difference"))
        .collect()
}

/// About several groups and the comparison between them.
pub fn of_dataset(sets: &[Set], watched: &[&Def], comparisons: usize, hopeless: bool) -> Vec<Check> {
    let mut out: Vec<Check> = Vec::new();
    for (i, set) in sets.iter().enumerate() {
        out.extend(of_group(&set.runs, watched).into_iter().map(|text| Check { group: Some(i), text }));
    }
    let all: Vec<&RunRecord> = sets.iter().flat_map(|s| s.runs.iter().copied()).collect();
    let mut general = differences(&all);
    let kinds: Vec<_> = sets.iter().map(|s| boots(&s.runs)).collect();
    let mixed = |(first, repeat): &(usize, usize)| *first > 0 && *repeat > 0;
    if !kinds.iter().any(mixed) && mixed(&boots(&all)) {
        general.push(
            "some groups have only first runs since a boot and others only repeats; \
             file caches can explain a difference"
                .into(),
        );
    }
    if hopeless {
        general.push(format!(
            "these runs are too few for {comparisons} comparisons: even the clearest difference would stay above \
             p = {SIGNIFICANCE}. Add runs, or name fewer metrics with --metric"
        ));
    }
    let mut seen = BTreeSet::new();
    let twice: BTreeSet<i64> = all.iter().filter_map(|r| r.id).filter(|id| !seen.insert(*id)).collect();
    if !twice.is_empty() {
        general.push(format!(
            "runs that are in more than one group: {}; they hide differences",
            numbers(twice.into_iter().map(Some))
        ));
    }
    if all.iter().any(|r| !r.env_names.is_empty()) {
        general.push(
            "some runs set environment variables. Their values are not stored, so runs that look identical can differ \
             in them"
                .into(),
        );
    }
    out.extend(general.into_iter().map(|text| Check { group: None, text }));
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{run, runs};
    use super::*;
    use crate::metrics as m;
    use crate::record::Position;

    fn text(runs: &[RunRecord]) -> String {
        of_group(&runs.iter().collect::<Vec<_>>(), &[m::TIME_WALL]).join("\n")
    }

    #[test]
    fn quiet_runs_raise_nothing() {
        assert_eq!(text(&runs()[..8]), "");
    }

    #[test]
    fn drift_outliers_and_failures_are_reported() {
        let rising: Vec<_> = (1..=9).map(|i| run(i, "a", 10.0 + i as f64)).collect();
        assert!(text(&rising).contains("wall time rose from run to run"), "{}", text(&rising));
        let mut odd = runs()[..8].to_vec();
        odd[3] = run(4, "slow", 30.0);
        odd[5].exit = Some(Exit::Code(3));
        odd[6].timed_out = true;
        let found = text(&odd);
        assert!(found.contains("unusual wall time, kept in the statistics: #4"), "{found}");
        assert!(found.contains("the program failed: 1") && found.contains("interrupted or timed out: 1"), "{found}");
        assert!(text(&odd[..3]).contains("fewer than 5 runs"));
        let mut thinned = runs()[..8].to_vec();
        for (i, r) in thinned.iter_mut().enumerate() {
            (r.group, r.deleted_in_group) = if i < 5 { (Some(1), 2) } else { (Some(2), 1) };
        }
        assert_eq!(text(&thinned), "runs of the same series that were deleted from the store: 3");
    }

    #[test]
    fn groups_are_checked_against_each_other() {
        let mut runs = runs();
        let at = |n| Some(Position { config_repeat: n, boot_run: Some(n), boot_repeat: Some(n) });
        runs[..8].iter_mut().for_each(|r| r.position = at(1));
        runs[8..].iter_mut().for_each(|r| r.position = at(2));
        runs[9].tool_version = "0.1.0".into();
        runs[10].env_names = vec!["TOKEN".into()];
        let sets = [
            Set { names: vec!["a".into()], runs: runs[..9].iter().skip(1).take(7).collect() },
            Set { names: vec!["b".into()], runs: runs[8..].iter().collect() },
            Set { names: vec!["c".into()], runs: runs[8..].iter().collect() },
        ];
        let found = of_dataset(&sets, &[m::TIME_WALL], 40, true);
        let has = |part: &str| found.iter().any(|c| c.group.is_none() && c.text.contains(part));
        for part in [
            "different versions of highwater",
            "only first runs since a boot",
            "too few for 40 comparisons",
            "more than one group: #9, #10",
            "environment variables",
        ] {
            assert!(has(part), "{part}: {found:?}");
        }
        assert!(!has("machines") && !has("TOKEN"));
    }
}
