//! What the single processes of a run add up to.
use crate::metrics::{self as m, Quality};
use crate::platform::{ProcessList, ProcessUsage};
use crate::record::RunRecord;
use crate::ui::units;
use std::collections::BTreeMap;

/// All processes with one name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    pub count: usize,
    /// Sums, which are not known unless they are for every process.
    pub cpu_ns: Option<u64>,
    pub read_bytes: Option<u64>,
    pub written_bytes: Option<u64>,
    /// Of the largest process.
    pub rss_peak: Option<u64>,
}

/// A name as it can be shown. Programs can choose names that would confuse a terminal.
pub fn shown_name(name: &str) -> String {
    if name.trim().is_empty() {
        return "(no name)".into();
    }
    name.chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

fn sum(values: impl Iterator<Item = Option<u64>>) -> Option<u64> {
    values.sum()
}

/// The names with the most CPU time first.
pub fn by_name(list: &ProcessList) -> Vec<Named> {
    let mut names: BTreeMap<&str, Vec<&ProcessUsage>> = BTreeMap::new();
    for p in &list.processes {
        names.entry(&p.name).or_default().push(p);
    }
    let named = |(name, all): (&str, Vec<&ProcessUsage>)| Named {
        name: name.into(),
        count: all.len(),
        cpu_ns: sum(all.iter().map(|p| p.cpu_ns)),
        read_bytes: sum(all.iter().map(|p| p.read_bytes)),
        written_bytes: sum(all.iter().map(|p| p.written_bytes)),
        rss_peak: all.iter().filter_map(|p| p.rss_peak).max(),
    };
    let mut out: Vec<Named> = names.into_iter().map(named).collect();
    out.sort_by_key(|n| std::cmp::Reverse(n.cpu_ns)); // keeps the order of names with equal times
    out
}

/// CPU time of the run in nanoseconds that belongs to no process in the list. `None` if either is
/// not known.
pub fn not_attributed(run: &RunRecord) -> Option<f64> {
    let known: u64 = run.processes.as_ref()?.processes.iter().filter_map(|p| p.cpu_ns).sum();
    // The two are read a moment apart, so a tiny excess means nothing.
    Some((run.value(m::CPU_TOTAL)? - known as f64).max(0.0))
}

/// Part of the CPU time of the run in percent. `None` if the run used none.
pub fn share(run: &RunRecord, cpu_ns: f64) -> Option<f64> {
    let total = run.value(m::CPU_TOTAL).filter(|total| *total > 0.0)?;
    Some(cpu_ns / total * 100.0)
}

/// How to read the values, if they are not final. A sampled zero must not look like a measured one.
pub fn caveat(list: &ProcessList) -> Option<&'static str> {
    (list.quality == Quality::Sampled).then_some(
        "These values are sampled: whatever a process did after the last look at it is missing, so 0 can also mean \
         too little to see.",
    )
}

/// What the list cannot say. `None` if it is as good as complete.
pub fn gaps(run: &RunRecord) -> Option<String> {
    const SMALL_PCT: f64 = 1.0;
    let list = run.processes.as_ref()?;
    let missing = not_attributed(run).and_then(|ns| share(run, ns)).filter(|share| *share >= SMALL_PCT);
    let missing = missing.map(|share| {
        format!(
            "{share:.1} % of the CPU time could not be attributed to a process, for example because it was too short"
        )
    });
    let unlisted = (list.unlisted > 0).then(|| {
        let n = list.unlisted;
        let (what, are) = if n == 1 { ("process", "is") } else { ("processes", "are") };
        format!("{} {what} {are} missing from the list", units::count(n as f64))
    });
    let found: Vec<String> = missing.into_iter().chain(unlisted).collect();
    (!found.is_empty()).then(|| found.join("; "))
}

/// Number of ancestors of every process. Parents come before their children.
pub fn depths(list: &ProcessList) -> Vec<usize> {
    let mut depths: Vec<usize> = Vec::with_capacity(list.processes.len());
    for p in &list.processes {
        let depth = p.parent.and_then(|parent| depths.get(parent)).map_or(0, |d| d + 1);
        depths.push(depth);
    }
    depths
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::metrics::Metric;

    pub fn process(name: &str, parent: Option<usize>, cpu_ns: u64) -> ProcessUsage {
        ProcessUsage {
            pid: 100 + cpu_ns as u32,
            parent,
            name: name.into(),
            first_ns: 1_000_000,
            last_ns: 900_000_000,
            cpu_ns: Some(cpu_ns),
            rss_peak: Some(cpu_ns << 10),
            read_bytes: Some(7),
            written_bytes: parent.map(|_| 1),
        }
    }

    /// A small build that used 1000 ns in total.
    pub fn build() -> RunRecord {
        let processes = vec![
            process("make", None, 10),
            process("cc", Some(0), 300),
            process("as", Some(1), 40),
            process("cc", Some(0), 500),
        ];
        RunRecord {
            id: Some(1),
            program: "make".into(),
            metrics: vec![Metric::new(m::CPU_TOTAL, 1000.0, Quality::Exact, "test")],
            processes: Some(ProcessList { quality: Quality::Sampled, processes, unlisted: 0 }),
            ..Default::default()
        }
    }

    #[test]
    fn attributed_and_not_attributed_add_up() {
        let mut run = build();
        let names = by_name(run.processes.as_ref().unwrap());
        let found: Vec<_> = names.iter().map(|n| (n.name.as_str(), n.count, n.cpu_ns, n.rss_peak)).collect();
        assert_eq!(
            found,
            [
                ("cc", 2, Some(800), Some(500 << 10)),
                ("as", 1, Some(40), Some(40 << 10)),
                ("make", 1, Some(10), Some(10 << 10))
            ]
        );
        let attributed: u64 = names.iter().filter_map(|n| n.cpu_ns).sum();
        assert_eq!(not_attributed(&run).unwrap() + attributed as f64, 1000.0);
        assert_eq!(
            gaps(&run).unwrap().split(',').next(),
            Some("15.0 % of the CPU time could not be attributed to a process")
        );

        let list = run.processes.as_mut().unwrap();
        list.unlisted = 2;
        list.processes[0].cpu_ns = Some(5000);
        assert_eq!(
            (not_attributed(&run), gaps(&run).as_deref()),
            (Some(0.0), Some("2 processes are missing from the list"))
        );
    }

    #[test]
    fn an_unknown_part_makes_the_sum_unknown() {
        let mut run = build();
        let list = run.processes.as_mut().unwrap();
        list.processes[1].read_bytes = None;
        let names = by_name(list);
        assert_eq!((names[0].read_bytes, names[0].written_bytes), (None, Some(2)));
        assert_eq!((names[2].read_bytes, names[2].written_bytes), (Some(7), None));
        assert_eq!(not_attributed(&RunRecord { processes: None, ..build() }), None);
    }

    #[test]
    fn depth_and_names() {
        assert_eq!(depths(build().processes.as_ref().unwrap()), [0, 1, 2, 1]);
        assert_eq!((shown_name("a\u{1b}[31m"), shown_name(" ")), ("a?[31m".into(), "(no name)".into()));
    }
}
