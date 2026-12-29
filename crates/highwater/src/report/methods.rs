//! Describes how the numbers were made, in sentences that can go into a paper. Only facts from
//! the stored runs are used.
use super::{Dataset, Set};
use crate::experiment::{Order, Place, Reboot};
use crate::record::RunRecord;
use crate::stats::across::RESAMPLES;
use crate::stats::compare::{Correction, SIGNIFICANCE, tests};
use crate::ui::units;
use std::collections::{BTreeMap, BTreeSet};

/// `one` or `one and two` or `one, two and three`.
fn list(items: impl IntoIterator<Item = String>) -> String {
    let items: Vec<String> = items.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
    match &items[..] {
        [] => "unknown".into(),
        [one] => one.clone(),
        [start @ .., last] => format!("{} and {last}", start.join(", ")),
    }
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

fn machine(run: &RunRecord) -> String {
    let h = &run.host;
    if h.os.is_empty() {
        return "an unknown machine".into();
    }
    let kind = if h.virtual_machine { ", a virtual machine" } else { "" };
    let power = h.governor.as_ref().map(|g| format!(", power setting {g}")).unwrap_or_default();
    format!("{} (kernel {}, {}, {} CPUs{power}{kind})", h.os, h.kernel, h.cpu_model, h.cpus)
}

fn measurement(dataset: &Dataset, sets: &[Set]) -> String {
    let runs = || sets.iter().flat_map(|s| s.runs.iter());
    let counts: Vec<usize> = sets.iter().map(|s| s.runs.len()).collect();
    let (fewest, most) = (counts.iter().min().copied().unwrap_or(0), counts.iter().max().copied().unwrap_or(0));
    let each = if fewest == most { plural(most, "run") } else { format!("{fewest} to {most} runs") };
    let mut text = format!(
        "{} of a program and all processes it started {} measured with highwater {}, using the backend {} and a \
         sampling interval of {}, on {}. The runs form {} with {each} each.",
        plural(runs().count(), "run"),
        if runs().count() == 1 { "was" } else { "were" },
        list(runs().map(|r| r.tool_version.clone())),
        list(runs().map(|r| r.backend.clone())),
        list(runs().map(|r| units::duration(r.interval_ns as f64))),
        list(runs().map(|r| machine(r))),
        plural(sets.len(), "group"),
    );
    if !dataset.excluded.is_empty() {
        let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
        dataset.excluded.iter().for_each(|e| *reasons.entry(&e.reason).or_default() += 1);
        let reasons = reasons.into_iter().map(|(reason, n)| format!("{n} {reason}")).collect::<Vec<_>>().join(", ");
        text += &format!(" {} left out of the statistics: {reasons}.", plural(dataset.excluded.len(), "further run"));
    }
    text
}

/// How the experiments were planned. `boots` says what happened to the reboots.
fn experiments(sets: &[Set]) -> Option<String> {
    let places = sets.iter().flat_map(|s| &s.runs).filter_map(|r| r.place.as_ref());
    let by_id: BTreeMap<i64, &Place> = places.map(|p| (p.experiment, p)).collect();
    let describe = |p: &Place| {
        let order = match (p.order, p.seed) {
            (Order::Interleaved, _) => {
                "every configuration ran once per round, and each round started with the next configuration".into()
            }
            (Order::Random, seed) => {
                let seed = seed.map(|s| format!(", shuffled with the seed {s}")).unwrap_or_default();
                format!("every configuration ran once per round, in a random order{seed}")
            }
            (Order::Sequential, _) => "all runs of one configuration were measured before those of the next, so a \
                                       change of the machine over time can look like a difference between them"
                .into(),
        };
        let reboot = match p.reboot {
            Reboot::Experiment => "One reboot was planned before the first run.",
            Reboot::Run => "A reboot was planned before every run.",
            Reboot::Off => "No reboot was planned.",
        };
        format!("In experiment {}, {order}. {reboot}", p.name)
    };
    // Repeated experiments share one sentence.
    let mut texts: Vec<String> = Vec::new();
    for text in by_id.into_values().map(describe) {
        if !texts.contains(&text) {
            texts.push(text);
        }
    }
    (!texts.is_empty()).then(|| texts.join(" "))
}

fn boots(sets: &[Set]) -> String {
    let runs = || sets.iter().flat_map(|s| s.runs.iter());
    let ids: BTreeSet<_> = runs().filter_map(|r| r.boot.as_ref()?.id.as_ref()).collect();
    if ids.is_empty() {
        return "It was not recorded whether the machine was rebooted between the runs, so files in memory may have \
                made some runs faster."
            .into();
    }
    let count = |repeat| runs().filter(|r| r.repeats_in_boot() == Some(repeat)).count();
    let unknown = runs().count() - count(true) - count(false);
    let unknown = if unknown > 0 { format!(", and for {unknown} it is not known") } else { String::new() };
    format!(
        "The runs come from {} of the machine. {} the first of their command, or on their declared input, since the \
         machine was booted, {} not{unknown}. Later runs can be faster, because files stay in memory. A reboot \
         empties that memory, but does not reset the state of the drive or the temperature of the machine.",
        plural(ids.len(), "boot"),
        match count(false) {
            1 => "1 run was".into(),
            n => format!("{n} runs were"),
        },
        match count(true) {
            1 => "1 was".into(),
            n => format!("{n} were"),
        },
    )
}

fn summaries() -> String {
    format!(
        "Values are medians with a 95 % percentile bootstrap interval ({} resamples with a fixed seed, fewer for more \
         than 1000 runs). With 5 to 20 runs such an interval holds the true median in 92 to 94 % of cases. Values \
         more than 1.5 interquartile ranges outside the quartiles are reported as unusual, and no value was removed.",
        units::count(RESAMPLES as f64)
    )
}

fn comparisons(dataset: &Dataset) -> Option<String> {
    let baseline = &dataset.groups[dataset.baseline?];
    let evidence: Vec<_> = dataset.comparisons.iter().map(|c| c.result.evidence.clone()).collect();
    let count = tests(&evidence);
    let correction = match dataset.correction {
        Correction::Holm => {
            format!("The p-values were corrected for {} with the method of Holm", plural(count, "test"))
        }
        Correction::None => format!("The p-values of the {} were not corrected", plural(count, "test")),
    };
    let (paired, all) = (evidence.iter().filter(|e| e.paired).count(), evidence.len());
    let name = baseline.name();
    let apart = "by the ratio of medians, with a 95 % bootstrap interval for each comparison on its own, and by \
                 two-sided Mann-Whitney U tests";
    let by_round = "round by round: the change is the median of the ratios within each round, with a 95 % bootstrap \
                    interval over the rounds for each comparison on its own, and the tests are two-sided Wilcoxon \
                    signed-rank tests of the logarithms of these ratios, or of the differences if a value is not \
                    positive";
    let how = if paired == 0 {
        format!("Groups were compared with {name} {apart}.")
    } else if paired == all {
        format!("Groups were compared with {name} {by_round}.")
    } else {
        format!(
            "Groups were compared with {name}. {paired} of {all} comparisons were made {by_round}. The others were \
             made {apart}."
        )
    };
    Some(format!(
        "{how} {correction}. Cliff's delta gives the size of a difference between -1 and 1. A difference counts if p \
         is below {SIGNIFICANCE}, the interval excludes no change, and the change is at least {} %. Otherwise the \
         result is inconclusive, which does not mean that the groups are equal. The detectable change is about 2.8 \
         standard errors of the logarithm of the ratio: a true change of that size would be found in about 4 of 5 \
         attempts, before the correction for several tests.",
        dataset.min_effect
    ))
}

pub fn paragraphs(dataset: &Dataset, sets: &[Set]) -> Vec<String> {
    let mut out = vec![measurement(dataset, sets)];
    out.extend(experiments(sets));
    out.extend([boots(sets), summaries()]);
    out.extend(comparisons(dataset));
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{dataset, runs};
    use super::*;
    use crate::boot::Boot;

    #[test]
    fn says_what_was_done() {
        let mut runs = runs();
        let text = dataset(&runs).methods.join("\n");
        for part in [
            "16 runs of a program",
            "highwater 0.2.0",
            "sampling interval of 10.00 ms",
            "2 groups with 8 runs each",
            "1 further run left out of the statistics: 1 faulty",
            "not recorded whether the machine was rebooted",
            "compared with slow",
            "corrected for 2 tests with the method of Holm",
            "at least 1 %",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        runs[3].boot = Some(Boot { id: Some("7".into()), source: String::new(), uptime_ns: None });
        assert!(dataset(&runs).methods[1].contains("1 boot of the machine"));
    }

    #[test]
    fn says_how_an_experiment_was_planned_and_compared() {
        let mut runs = runs();
        for (i, r) in runs.iter_mut().enumerate() {
            r.place = Some(Place {
                experiment: 3,
                name: "levels".into(),
                order: Order::Random,
                seed: Some(42),
                reboot: Reboot::Run,
                position: i as i64 + 1,
                block: Some(i as i64 % 8 + 1),
                repeated_later: false,
            });
        }
        let d = dataset(&runs);
        let text = d.methods.join("\n");
        assert!(text.contains("In experiment levels, every configuration ran once per round"), "{text}");
        assert!(text.contains("the seed 42. A reboot was planned before every run."), "{text}");
        assert!(text.contains("signed-rank") && !text.contains("Mann-Whitney"), "{text}");
        assert!(d.comparisons.iter().all(|c| c.result.evidence.paired) && d.checks.iter().all(|c| c.group.is_some()));

        // Without the run of one round, the groups are compared as a whole.
        let d = dataset(&runs[1..]);
        assert!(d.methods.join("\n").contains("Mann-Whitney"));
        let why = "compared without the rounds of the experiment: 1 round has a run of only one of the groups";
        assert!(d.checks.iter().any(|c| c.text == why), "{:?}", d.checks);
    }

    #[test]
    fn lists_read_well() {
        let list = |items: &[&str]| super::list(items.iter().map(|s| s.to_string()));
        assert_eq!(list(&["b", "a", "b"]), "a and b");
        assert_eq!(list(&["a", "b", "c"]), "a, b and c");
        assert_eq!(list(&[]), "unknown");
    }
}
