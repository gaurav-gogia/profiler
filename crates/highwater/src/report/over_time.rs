//! Time series of repeated runs, laid over each other, with their median.
use super::Dataset;
use super::series::{self, CPU, READ, RSS, WRITTEN};
use crate::metrics::{self as m, Unit};
use crate::record::RunRecord;
use crate::stats::across::median;
use std::collections::{BTreeMap, HashMap};

pub const SERIES: [&str; 4] = [CPU, RSS, READ, WRITTEN];
/// More groups would make a chart that is too tall to compare anything.
pub const MOST_GROUPS: usize = 6;
/// More lines would only be a gray area.
pub const MOST_RUNS: usize = 30;
/// Points of one line. A chart is not wide enough to show more.
const POINTS: usize = 300;
/// Parts of the time axis for which a median is calculated.
const STRETCHES: usize = 150;

type Points = Vec<(u64, f64)>;

pub struct Line {
    pub run: Option<i64>,
    pub points: Points,
}

/// One series of one group.
pub struct Panel {
    /// Position of the group.
    pub group: usize,
    pub lines: Vec<Line>,
    /// Median of the runs that were still going. It ends when fewer than half of them were.
    /// Empty for a single run.
    pub median: Points,
}

pub struct Overlay {
    pub name: &'static str,
    pub unit: Unit,
    /// End of the longest run, the same for all series.
    pub end_ns: u64,
    pub panels: Vec<Panel>,
}

/// The mean of the points in each part of the time from zero to `end`. Parts without points
/// between others are interpolated. Parts before the first and after the last point stay empty.
fn stretches(points: &[(u64, f64)], end: u64) -> Vec<Option<f64>> {
    let middle = |i: usize| (i as f64 + 0.5) * end as f64 / STRETCHES as f64;
    let mut sums = vec![(0.0, 0usize); STRETCHES];
    for (t, v) in points {
        let i = (u128::from(*t) * STRETCHES as u128 / u128::from(end.max(1))) as usize;
        let (sum, count) = &mut sums[i.min(STRETCHES - 1)];
        (*sum, *count) = (*sum + v, *count + 1);
    }
    let between = |t: f64| {
        let after = points.partition_point(|p| (p.0 as f64) < t);
        let (a, b) = (points.get(after.checked_sub(1)?)?, points.get(after)?);
        let part = (t - a.0 as f64) / (b.0 - a.0).max(1) as f64;
        Some(a.1 + part * (b.1 - a.1))
    };
    let value = |(i, (sum, count)): (usize, &(f64, usize))| {
        if *count > 0 { Some(sum / *count as f64) } else { between(middle(i)) }
    };
    sums.iter().enumerate().map(value).collect()
}

fn median_line(runs: &[Vec<Option<f64>>], end: u64) -> Points {
    if runs.len() < 2 {
        return Vec::new();
    }
    let at = |i: usize| {
        let values: Vec<f64> = runs.iter().filter_map(|r| r[i]).collect();
        let time = (2 * i as u64 + 1) * end / (2 * STRETCHES as u64);
        median(&values).filter(|_| values.len() * 2 >= runs.len()).map(|v| (time, v))
    };
    (0..STRETCHES).map_while(at).collect()
}

/// What was collected for one panel.
struct Found {
    unit: Unit,
    lines: Vec<Line>,
    /// The `stretches` of every line.
    means: Vec<Vec<Option<f64>>>,
}

/// Takes one run after the other, so that the samples of only one run are in memory.
pub struct Collector {
    end_ns: u64,
    group_of: HashMap<i64, usize>,
    /// By position in `SERIES` and group.
    found: BTreeMap<(usize, usize), Found>,
}

impl Collector {
    pub fn new(data: &Dataset, runs: &[RunRecord]) -> Collector {
        let mut group_of = HashMap::new();
        for (i, group) in data.groups.iter().enumerate().take(MOST_GROUPS) {
            let n = group.runs.len();
            // Spread over the whole group, because early runs can differ from later ones.
            let chosen = (0..n.min(MOST_RUNS)).map(|k| group.runs[k * n / n.min(MOST_RUNS)]);
            group_of.extend(chosen.flatten().map(|id| (id, i)));
        }
        let chosen = runs.iter().filter(|r| r.id.is_some_and(|id| group_of.contains_key(&id)));
        let end_ns = chosen.filter_map(|r| r.value(m::TIME_WALL)).fold(0.0, f64::max) as u64;
        Collector { end_ns, group_of, found: BTreeMap::new() }
    }

    pub fn wants(&self, run: &RunRecord) -> bool {
        self.end_ns > 0 && run.id.is_some_and(|id| self.group_of.contains_key(&id))
    }

    /// `run` must have its samples.
    pub fn add(&mut self, run: &RunRecord) {
        let Some(&group) = run.id.and_then(|id| self.group_of.get(&id)) else { return };
        for s in series::all(&run.samples) {
            // One point is no line. Very short runs have no more.
            let Some(position) = SERIES.iter().position(|name| *name == s.name).filter(|_| s.points.len() > 1) else {
                continue;
            };
            let empty = || Found { unit: s.unit, lines: Vec::new(), means: Vec::new() };
            let found = self.found.entry((position, group)).or_insert_with(empty);
            found.lines.push(Line { run: run.id, points: series::downsample(&s.points, POINTS) });
            found.means.push(stretches(&s.points, self.end_ns));
        }
    }

    pub fn finish(self) -> Vec<Overlay> {
        let mut out: Vec<Overlay> = Vec::new();
        for ((position, group), Found { unit, lines, means }) in self.found {
            let panel = Panel { group, lines, median: median_line(&means, self.end_ns) };
            match out.last_mut().filter(|o| o.name == SERIES[position]) {
                Some(overlay) => overlay.panels.push(panel),
                None => {
                    out.push(Overlay { name: SERIES[position], unit, end_ns: self.end_ns, panels: vec![panel] });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{dataset, runs};
    use super::*;
    use crate::platform::Sample;

    #[test]
    fn stretches_are_means_or_interpolated() {
        let s = stretches(&[(0, 1.0), (1, 3.0), (200, 6.0), (1500, 6.0)], 1500);
        assert_eq!((s[0], s[149]), (Some(2.0), Some(6.0)));
        let near = |found: Option<f64>, wanted: f64| (found.unwrap() - wanted).abs() < 0.05;
        assert!(near(s[10], 3.0 + 3.0 * 104.0 / 199.0), "{:?}", s[10]);
        // Nothing is made up after the end of a run.
        assert_eq!(stretches(&[(0, 1.0), (700, 1.0)], 1500).iter().flatten().count(), 71);
        assert_eq!(stretches(&[], 1500), vec![None; STRETCHES]);
    }

    #[test]
    fn the_median_ends_with_half_of_the_runs() {
        let until = |n: usize, v: f64| (0..STRETCHES).map(|i| (i < n).then_some(v)).collect::<Vec<_>>();
        let line = median_line(&[until(150, 1.0), until(100, 2.0), until(50, 3.0)], 1500);
        assert_eq!(line.len(), 100);
        assert_eq!((line[0], line[60].1), ((5, 2.0), 1.5));
        assert!(median_line(&[until(150, 1.0)], 1500).is_empty(), "one run has no median");
    }

    #[test]
    fn series_are_collected_by_group() {
        let sample = |i: u64| Sample {
            t_ns: i * 100_000_000,
            cpu_us: i * 100_000,
            has_slow: true,
            rss: 1000 + i,
            ..Default::default()
        };
        let mut runs = runs();
        runs.iter_mut().for_each(|r| r.samples = (0..80).map(sample).collect());
        runs[0].samples.truncate(1);
        let data = dataset(&runs);
        let mut c = Collector::new(&data, &runs);
        assert!(runs.iter().all(|r| c.wants(r)));
        runs.iter().for_each(|r| c.add(r));
        let found = c.finish();
        assert_eq!(found.iter().map(|o| o.name).collect::<Vec<_>>(), [CPU, RSS]);
        let sizes: Vec<_> = found[1].panels.iter().map(|p| (p.group, p.lines.len(), p.median.len())).collect();
        // The runs have samples for 7.9 of 10.07 seconds.
        assert_eq!(sizes, [(0, 7, 118), (1, 8, 118)]);
        assert_eq!(found[0].end_ns, 10_070_000_000);
    }
}
