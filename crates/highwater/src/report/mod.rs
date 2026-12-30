//! What a set of runs says, calculated once. Every output format draws the same `Dataset`, so
//! they cannot disagree.
mod blocks;
pub mod checks;
pub mod gate;
pub mod methods;
pub mod over_time;
pub mod processes;
pub mod redact;
pub mod series;
pub mod tables;

use crate::metrics::{self as m, Def, Quality};
use crate::record::RunRecord;
use crate::stats::across::{Summary, summarize};
use crate::stats::compare::{Comparison, Correction, Evidence, judge, out_of_reach};
use blocks::{Pairing, pairing};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Runs that belong together, usually those of one configuration.
#[derive(Clone, Debug)]
pub struct Set<'a> {
    /// One for each heading of the request.
    pub names: Vec<String>,
    /// In the order they were measured. Only runs that count for the statistics.
    pub runs: Vec<&'a RunRecord>,
}

impl Set<'_> {
    pub fn name(&self) -> String {
        self.names.join(", ")
    }
}

/// A run that was selected, but does not count for the statistics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Excluded {
    pub run: Option<i64>,
    pub reason: String,
}

/// Which metrics to compare. The more there are, the stronger the evidence for each must be.
#[derive(Clone, Debug, PartialEq)]
pub enum Tested {
    Headline,
    All,
    /// Chosen before looking at the data.
    Named(Vec<&'static Def>),
}

pub struct Request<'a> {
    /// How the runs were selected, in the words of the command line.
    pub selection: String,
    /// What the names of the sets are.
    pub headings: Vec<String>,
    pub sets: Vec<Set<'a>>,
    /// Position of the set that the others are compared with.
    pub baseline: Option<usize>,
    pub tested: Tested,
    /// Smallest change in percent that counts.
    pub min_effect: f64,
    pub correction: Correction,
    pub excluded: Vec<Excluded>,
}

/// One metric over the runs of a group.
#[derive(Clone, Debug)]
pub struct GroupMetric {
    pub def: &'static Def,
    /// Runs without a value.
    pub missing: usize,
    /// The worst quality among the values.
    pub quality: Quality,
    /// `None` if no run has a value.
    pub summary: Option<Summary>,
    /// Runs with unusual values. They stay in the statistics.
    pub outliers: Vec<Option<i64>>,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub names: Vec<String>,
    /// Ids of the runs.
    pub runs: Vec<Option<i64>>,
    /// The metrics of the data set, in the same order.
    pub metrics: Vec<GroupMetric>,
}

impl Group {
    pub fn name(&self) -> String {
        self.names.join(", ")
    }

    pub fn metric(&self, def: &Def) -> Option<&GroupMetric> {
        self.metrics.iter().find(|x| x.def == def)
    }
}

/// One metric of a candidate against the baseline.
#[derive(Clone, Debug)]
pub struct Compared {
    pub def: &'static Def,
    /// Position of the group.
    pub candidate: usize,
    pub result: Comparison,
}

/// A reason to be careful with the results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// Position of the group it is about. `None` if it is about all of them.
    pub group: Option<usize>,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Dataset {
    pub selection: String,
    pub headings: Vec<String>,
    pub groups: Vec<Group>,
    pub baseline: Option<usize>,
    pub min_effect: f64,
    pub correction: Correction,
    /// Metrics that deserve a chart.
    pub primary: Vec<&'static Def>,
    /// By metric, then by candidate. Empty without a baseline.
    pub comparisons: Vec<Compared>,
    pub checks: Vec<Check>,
    pub excluded: Vec<Excluded>,
    /// Paragraphs that describe how the numbers were made.
    pub methods: Vec<String>,
}

impl Dataset {
    pub fn compared(&self, def: &Def, candidate: usize) -> Option<&Comparison> {
        // Numbers first: comparing definitions means comparing text.
        Some(&self.comparisons.iter().find(|c| c.candidate == candidate && c.def == def)?.result)
    }

    /// Names for the axis of a chart: only the words in which the groups differ.
    pub fn short_names(&self) -> Vec<String> {
        let names: Vec<String> = self.groups.iter().map(Group::name).collect();
        let words: Vec<Vec<&str>> = names.iter().map(|n| n.split(' ').collect()).collect();
        let shortest = words.iter().map(Vec::len).min().unwrap_or(0);
        if words.len() < 2 {
            return names;
        }
        let same = |at: &dyn Fn(&[&str]) -> String| words.iter().all(|w| at(w) == at(&words[0]));
        // The first word that differs may be the only one that is left.
        let start = (0..shortest - 1).take_while(|i| same(&|w| w[*i].to_string())).count();
        let end = (0..shortest - 1 - start).take_while(|i| same(&|w| w[w.len() - 1 - i].to_string())).count();
        words.iter().map(|w| w[start..w.len() - end].join(" ")).collect()
    }
}

/// Metrics that at least one run has, in report order.
pub fn used_metrics<'a>(runs: impl Iterator<Item = &'a RunRecord> + Clone) -> Vec<&'static Def> {
    m::known().filter(|d| runs.clone().any(|r| r.metric(d).is_some())).collect()
}

fn values(runs: &[&RunRecord], def: &Def) -> Vec<f64> {
    runs.iter().filter_map(|r| r.value(def)).collect()
}

fn group_metric(runs: &[&RunRecord], def: &'static Def) -> GroupMetric {
    let measured: Vec<_> =
        runs.iter().filter_map(|r| r.metric(def).and_then(|x| Some((r.id, x.value()?, x.quality)))).collect();
    let summary = summarize(&measured.iter().map(|v| v.1).collect::<Vec<_>>());
    let outliers = summary.iter().flat_map(|s| &s.outliers).map(|&i| measured[i].0).collect();
    GroupMetric {
        def,
        missing: runs.len() - measured.len(),
        quality: measured.iter().map(|v| v.2).max().unwrap_or(Quality::Unavailable),
        summary,
        outliers,
    }
}

/// `items.map(f)` on all processors, in the same order. Resampling thousands of groups on one
/// would take minutes.
fn on_all_processors<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    /// Less work is done before a thread has started.
    const WORTH_A_THREAD: usize = 16;
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = processors.min(items.len() / WORTH_A_THREAD).max(1);
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(i) else { return done };
            done.push((i, f(item)));
        }
    };
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
        let mut done = work();
        for thread in others {
            done.extend(thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        }
        done
    });
    done.sort_unstable_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, result)| result).collect()
}

/// Says where runs of an experiment were compared like runs that have nothing to do with each
/// other, which finds less.
fn not_paired(pairings: &[Pairing], baseline: usize, comparisons: &[Compared]) -> Vec<Check> {
    let mut reasons: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, pairing) in pairings.iter().enumerate().filter(|(i, _)| *i != baseline) {
        let why = match pairing {
            Pairing::Independent => continue,
            Pairing::Broken(why) => why.clone(),
            Pairing::Rounds(_) => {
                let apart = comparisons.iter().filter(|c| c.candidate == i && !c.result.evidence.paired);
                let labels: Vec<String> = apart.map(|c| c.def.label_in_text()).collect();
                if labels.is_empty() {
                    continue;
                }
                format!("some runs have no value for {}", labels.join(", "))
            }
        };
        reasons.entry(why).or_default().push(i);
    }
    let text = |why: &str| format!("compared without the rounds of the experiment: {why}");
    let mut out = Vec::new();
    for (why, candidates) in reasons {
        if candidates.len() + 1 == pairings.len() {
            out.push(Check { group: None, text: text(&why) });
        } else {
            out.extend(candidates.into_iter().map(|i| Check { group: Some(i), text: text(&why) }));
        }
    }
    out
}

/// Metrics for charts if the user named none.
const USUAL_CHARTS: [&Def; 4] = [m::TIME_WALL, m::CPU_TOTAL, m::MEM_CGROUP_PEAK, m::SIZE_OUTPUT_GROWTH];

pub fn build(request: Request) -> Dataset {
    let Request { selection, headings, sets, baseline, tested, min_effect, correction, excluded } = request;
    let used = used_metrics(sets.iter().flat_map(|s| s.runs.iter().copied()));
    let cells: Vec<(&Set, &'static Def)> = sets.iter().flat_map(|s| used.iter().map(move |d| (s, *d))).collect();
    let mut metrics = on_all_processors(&cells, |(s, def)| group_metric(&s.runs, def)).into_iter();
    let groups: Vec<Group> = sets
        .iter()
        .map(|s| Group {
            names: s.names.clone(),
            runs: s.runs.iter().map(|r| r.id).collect(),
            metrics: metrics.by_ref().take(used.len()).collect(),
        })
        .collect();

    let measured = |def: &&Def| groups.iter().any(|g| g.metric(def).is_some_and(|x| x.summary.is_some()));
    let usual_charts = || USUAL_CHARTS.into_iter().filter(measured).collect::<Vec<_>>();
    // Looking for oddities in every metric would find some by chance alone.
    let (tested, watched, primary) = match tested {
        Tested::Named(defs) => (defs.clone(), defs.clone(), defs),
        Tested::All => (used.clone(), vec![m::TIME_WALL], usual_charts()),
        Tested::Headline => (used.iter().copied().filter(|d| d.headline).collect(), vec![m::TIME_WALL], usual_charts()),
    };
    let primary = primary.into_iter().filter(|d| used.contains(d)).collect();
    let mut pairs: Vec<(&'static Def, usize, usize)> = Vec::new();
    if let Some(base) = baseline {
        let candidates = || (0..sets.len()).filter(|i| *i != base);
        pairs.extend(tested.iter().flat_map(|def| candidates().map(move |candidate| (*def, base, candidate))));
    }
    let tests = if correction == Correction::Holm { pairs.len() } else { 1 };
    // One for each set. The baseline paired with itself is never used.
    let pairings: Vec<Pairing> = match baseline {
        Some(base) => sets.iter().map(|candidate| pairing(&sets[base], candidate, tests)).collect(),
        None => Vec::new(),
    };
    let found = on_all_processors(&pairs, |(def, base, candidate)| {
        let (a, b) = (&sets[*base].runs, &sets[*candidate].runs);
        if let Pairing::Rounds(rounds) = &pairings[*candidate] {
            let values =
                |side: &dyn Fn(&(usize, usize)) -> Option<f64>| rounds.iter().map(side).collect::<Option<Vec<_>>>();
            if let (Some(a), Some(b)) = (values(&|r| a[r.0].value(def)), values(&|r| b[r.1].value(def))) {
                return Evidence::paired(&a, &b);
            }
        }
        Evidence::new(&values(a, def), &values(b, def))
    });
    let (pairs, evidence): (Vec<_>, Vec<_>) = pairs.into_iter().zip(found).filter_map(|(p, e)| Some((p, e?))).unzip();
    let hopeless = out_of_reach(&evidence, correction);
    let comparisons: Vec<Compared> = pairs
        .into_iter()
        .zip(judge(evidence, min_effect, correction))
        .map(|((def, _, candidate), result)| Compared { def, candidate, result })
        .collect();

    let mut checks = checks::of_dataset(&sets, &watched, comparisons.len(), hopeless);
    if let Some(base) = baseline {
        checks.extend(not_paired(&pairings, base, &comparisons));
    }
    let mut dataset = Dataset {
        selection,
        headings,
        groups,
        baseline,
        min_effect,
        correction,
        primary,
        comparisons,
        checks,
        excluded,
        methods: Vec::new(),
    };
    dataset.methods = methods::paragraphs(&dataset, &sets);
    dataset
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::metrics::Metric;
    use crate::platform::Exit;
    use crate::stats::compare::Verdict;

    pub fn run(id: i64, label: &str, wall_s: f64) -> RunRecord {
        RunRecord {
            id: Some(id),
            label: Some(label.into()),
            program: "/opt/tools/dues".into(),
            args: vec!["store".into(), label.into()],
            cwd: Some("/work".into()),
            started_at: format!("2026-12-29T10:00:{id:02}Z"),
            backend: "job".into(),
            interval_ns: 10_000_000,
            tool_version: "0.2.0".into(),
            exit: Some(Exit::Code(0)),
            metrics: vec![
                Metric::new(m::TIME_WALL, wall_s * 1e9, Quality::Exact, "monotonic clock"),
                Metric::new(m::RSS_TREE_PEAK, 1e6 + id as f64, Quality::Sampled, "statm"),
                Metric::missing(m::MEM_SWAP_PEAK, "no counter"),
            ],
            ..Default::default()
        }
    }

    /// Eight runs each of a slow and a fast configuration.
    pub fn runs() -> Vec<RunRecord> {
        (1..=8)
            .map(|i| run(i, "slow", 10.0 + (i * 3 % 8) as f64 * 0.01))
            .chain((9..=16).map(|i| run(i, "fast", 8.0 + (i * 3 % 8) as f64 * 0.01)))
            .collect()
    }

    pub fn dataset(runs: &[RunRecord]) -> Dataset {
        let set = |label: &str| Set {
            names: vec![label.into()],
            runs: runs.iter().filter(|r| r.label.as_deref() == Some(label)).collect(),
        };
        build(Request {
            selection: "all runs".into(),
            headings: vec!["Label".into()],
            sets: vec![set("slow"), set("fast")],
            baseline: Some(0),
            tested: Tested::Headline,
            min_effect: 1.0,
            correction: Correction::Holm,
            excluded: vec![Excluded { run: Some(99), reason: "faulty".into() }],
        })
    }

    #[test]
    fn compares_headline_metrics_and_describes_all() {
        let runs = runs();
        let d = dataset(&runs);
        let ids: Vec<_> = d.groups[1].metrics.iter().map(|x| x.def.id).collect();
        assert_eq!(ids, ["time.wall", "mem.swap_peak", "rss.tree_peak"]);
        let swap = d.groups[0].metric(m::MEM_SWAP_PEAK).unwrap();
        assert_eq!((swap.missing, swap.quality, swap.summary.is_none()), (8, Quality::Unavailable, true));
        assert_eq!(d.comparisons.len(), 2, "swap is no headline metric and has no values");
        let wall = d.compared(m::TIME_WALL, 1).unwrap();
        assert_eq!(wall.verdict, Verdict::Lower);
        assert!((wall.evidence.change.unwrap() + 20.0).abs() < 0.5, "{wall:?}");
        assert!(wall.p_corrected > wall.evidence.p);
        assert_eq!(d.primary, [m::TIME_WALL]);
    }

    #[test]
    fn short_names_keep_what_differs() {
        let short = |names: &[&str]| {
            let mut d = dataset(&runs());
            let group = d.groups[0].clone();
            d.groups = names.iter().map(|n| Group { names: vec![n.to_string()], ..group.clone() }).collect();
            d.short_names()
        };
        assert_eq!(short(&["dues store a --level best -q", "dues store a --level fast -q"]), ["best", "fast"]);
        assert_eq!(short(&["zstd -1 f", "zstd f"]), ["-1 f", "f"]);
        assert_eq!(short(&["a", "a b"]), ["a", "a b"]);
        assert_eq!(short(&["same", "same"]), ["same", "same"]);
        assert_eq!(short(&["zstd -1 f"]), ["zstd -1 f"]);
    }

    #[test]
    fn the_same_runs_give_the_same_dataset() {
        let runs = runs();
        assert_eq!(format!("{:?}", dataset(&runs)), format!("{:?}", dataset(&runs)));
    }

    #[test]
    fn threads_keep_the_order() {
        for n in [0, 1, 15, 1000] {
            let items: Vec<usize> = (0..n).collect();
            assert_eq!(on_all_processors(&items, |i| i * 2), (0..n).map(|i| i * 2).collect::<Vec<_>>());
        }
    }

    #[test]
    fn nothing_is_compared_without_a_baseline() {
        let runs = runs();
        let sets = vec![Set { names: vec!["all".into()], runs: runs.iter().collect() }];
        let d = build(Request {
            selection: String::new(),
            headings: vec!["Set".into()],
            sets,
            baseline: None,
            tested: Tested::Headline,
            min_effect: 1.0,
            correction: Correction::Holm,
            excluded: vec![],
        });
        assert!(d.comparisons.is_empty());
        assert_eq!(d.groups[0].metric(m::TIME_WALL).unwrap().summary.as_ref().unwrap().n, 16);
    }
}
