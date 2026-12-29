//! The data set as plain tables. CSV files and the workbook are both made from these.
use super::Dataset;
use super::series::{self, Series};
use crate::metrics::{Def, Quality, Unit};
use crate::platform::Exit;
use crate::record::RunRecord;
use crate::sizes::Size;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    /// Not measured or not applicable. Never written as zero.
    Empty,
    Number(f64),
    Text(String),
}

impl From<&str> for Cell {
    fn from(s: &str) -> Cell {
        if s.is_empty() { Cell::Empty } else { Cell::Text(s.into()) }
    }
}
impl From<String> for Cell {
    fn from(s: String) -> Cell {
        if s.is_empty() { Cell::Empty } else { Cell::Text(s) }
    }
}
impl From<f64> for Cell {
    fn from(v: f64) -> Cell {
        Cell::Number(v)
    }
}
impl From<usize> for Cell {
    fn from(v: usize) -> Cell {
        Cell::Number(v as f64)
    }
}
impl From<u64> for Cell {
    fn from(v: u64) -> Cell {
        Cell::Number(v as f64)
    }
}
impl From<i64> for Cell {
    fn from(v: i64) -> Cell {
        Cell::Number(v as f64)
    }
}
impl From<bool> for Cell {
    fn from(v: bool) -> Cell {
        Cell::Text(v.to_string())
    }
}
impl<T: Into<Cell>> From<Option<T>> for Cell {
    fn from(v: Option<T>) -> Cell {
        v.map_or(Cell::Empty, Into::into)
    }
}

#[derive(Clone, Debug)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
}

impl Table {
    pub fn new(columns: impl IntoIterator<Item = impl Into<String>>) -> Table {
        Table { columns: columns.into_iter().map(Into::into).collect(), rows: Vec::new() }
    }

    pub fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c == name)
    }
}

/// A unit for people, and what a value in base units is divided by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub name: &'static str,
    pub divisor: f64,
}

/// The unit in which `largest` is easy to read. All values of a metric share it.
pub fn scale(unit: Unit, largest: f64) -> Scale {
    let pick = |steps: &[(&'static str, f64)]| {
        let fits = steps.iter().rev().find(|(_, divisor)| largest.abs() >= *divisor);
        let (name, divisor) = *fits.unwrap_or(&steps[0]);
        Scale { name, divisor }
    };
    const KIB: f64 = 1024.0;
    match unit {
        Unit::Nanoseconds => pick(&[("ns", 1.0), ("us", 1e3), ("ms", 1e6), ("s", 1e9)]),
        Unit::Bytes => pick(&[("bytes", 1.0), ("KiB", KIB), ("MiB", KIB * KIB), ("GiB", KIB * KIB * KIB)]),
        Unit::BytesPerSecond => {
            pick(&[("bytes/s", 1.0), ("KiB/s", KIB), ("MiB/s", KIB * KIB), ("GiB/s", KIB * KIB * KIB)])
        }
        Unit::Count => Scale { name: "count", divisor: 1.0 },
        Unit::Cores => Scale { name: "cores", divisor: 1.0 },
        Unit::Percent => Scale { name: "%", divisor: 1.0 },
        Unit::Ratio => Scale { name: "ratio", divisor: 1.0 },
        // One nanosecond per byte is 1.07 seconds per GiB.
        Unit::NanosecondsPerByte => Scale { name: "s/GiB", divisor: 1e9 / (KIB * KIB * KIB) },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Units {
    /// Nanoseconds and bytes, as stored.
    Base,
    /// One suitable unit per metric.
    Readable,
}

impl Dataset {
    /// The readable unit of a metric in this data set.
    pub fn scale(&self, def: &Def) -> Scale {
        let summaries = self.groups.iter().filter_map(|g| g.metric(def)?.summary.as_ref());
        scale(def.unit, summaries.map(|s| s.median.abs()).fold(0.0, f64::max))
    }

    fn unit(&self, def: &Def, units: Units) -> Scale {
        match units {
            Units::Base => Scale { name: def.unit.as_str(), divisor: 1.0 },
            Units::Readable => self.scale(def),
        }
    }
}

/// Makes every name different from the others, ignoring case, as a workbook needs it.
pub fn distinct(names: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    let mut taken = std::collections::HashSet::new();
    for name in names {
        let base = if name.trim().is_empty() { "unnamed".to_string() } else { name };
        let candidates = std::iter::once(base.clone()).chain((2..).map(|n| format!("{base} ({n})")));
        let free = candidates.into_iter().find(|c| !taken.contains(&c.to_lowercase())).expect("endless");
        taken.insert(free.to_lowercase());
        out.push(free);
    }
    out
}

const SUMMARY: [&str; 13] = [
    "metric",
    "unit",
    "runs",
    "missing",
    "median",
    "interval_low",
    "interval_high",
    "mean",
    "sd",
    "sd_pct",
    "min",
    "max",
    "quality",
];
const CHANGE: [&str; 12] = [
    "baseline",
    "change_pct",
    "change_low_pct",
    "change_high_pct",
    "cliffs_delta",
    "delta_low",
    "delta_high",
    "p",
    "p_corrected",
    "detectable_pct",
    "verdict",
    "paired",
];

/// The columns of `CHANGE` for one group and metric.
fn change(d: &Dataset, def: &Def, group: usize) -> Vec<Cell> {
    let Some(baseline) = d.baseline else { return vec![Cell::Empty; CHANGE.len()] };
    let name = d.groups[baseline].name();
    let only_verdict =
        |text: &str| CHANGE.iter().map(|c| if *c == "verdict" { text.into() } else { Cell::Empty }).collect();
    if group == baseline {
        return only_verdict("baseline");
    }
    let Some(c) = d.compared(def, group) else { return only_verdict("not compared") };
    let e = &c.evidence;
    vec![
        name.into(),
        e.change.into(),
        e.ci.map(|c| c.0).into(),
        e.ci.map(|c| c.1).into(),
        e.delta.value.into(),
        e.delta.ci.map(|c| c.0).into(),
        e.delta.ci.map(|c| c.1).into(),
        e.p.into(),
        c.p_corrected.into(),
        e.detectable.into(),
        c.verdict.as_str().into(),
        e.paired.into(),
    ]
}

fn headings(d: &Dataset, more: impl IntoIterator<Item = &'static str>) -> Vec<String> {
    distinct(d.headings.iter().map(|h| h.to_lowercase()).chain(more.into_iter().map(String::from)).collect())
}

/// One row per metric and group, with the comparison if there is a baseline.
pub fn summary(d: &Dataset, units: Units) -> Table {
    let with_change = d.baseline.is_some();
    let more = SUMMARY.into_iter().chain(CHANGE.into_iter().filter(|_| with_change));
    let mut table = Table::new(headings(d, more));
    let defs: Vec<&'static Def> =
        d.groups.first().map(|g| g.metrics.iter().map(|x| x.def).collect()).unwrap_or_default();
    for (i, def) in defs.into_iter().enumerate() {
        let unit = d.unit(def, units);
        for (position, group) in d.groups.iter().enumerate() {
            let x = &group.metrics[i];
            let s = x.summary.as_ref();
            let scaled = |v: Option<f64>| Cell::from(v.map(|v| v / unit.divisor));
            let mut row: Vec<Cell> = group.names.iter().map(|n| n.as_str().into()).collect();
            row.extend([
                def.id.into(),
                unit.name.into(),
                s.map_or(0, |s| s.n).into(),
                x.missing.into(),
                scaled(s.map(|s| s.median)),
                scaled(s.and_then(|s| s.ci).map(|c| c.0)),
                scaled(s.and_then(|s| s.ci).map(|c| c.1)),
                scaled(s.map(|s| s.mean)),
                scaled(s.filter(|s| s.n > 1).map(|s| s.sd)),
                s.filter(|s| s.n > 1 && s.mean != 0.0).map(|s| s.sd / s.mean.abs() * 100.0).into(),
                scaled(s.map(|s| s.min)),
                scaled(s.map(|s| s.max)),
                x.quality.as_str().into(),
            ]);
            if with_change {
                row.extend(change(d, def, position));
            }
            table.rows.push(row);
        }
    }
    table
}

/// One row per metric and candidate, in base units.
pub fn comparisons(d: &Dataset) -> Table {
    let columns = ["metric", "unit", "median_baseline", "median"].into_iter().chain(CHANGE);
    let mut table = Table::new(headings(d, columns));
    for c in &d.comparisons {
        let mut row: Vec<Cell> = d.groups[c.candidate].names.iter().map(|n| n.as_str().into()).collect();
        let e = &c.result.evidence;
        row.extend([c.def.id.into(), c.def.unit.as_str().into(), e.median_a.into(), e.median_b.into()]);
        row.extend(change(d, c.def, c.candidate));
        table.rows.push(row);
    }
    table
}

/// Warnings about the data set, then those of the runs, then the runs that were left out.
pub fn checks(d: &Dataset, runs: &[RunRecord]) -> Table {
    let mut table = Table::new(["about", "run", "text"]);
    for c in &d.checks {
        let about = c.group.map_or("all groups".into(), |g| format!("group {}", d.groups[g].name()));
        table.rows.push(vec![about.into(), Cell::Empty, c.text.as_str().into()]);
    }
    for r in runs {
        for w in &r.warnings {
            table.rows.push(vec!["run".into(), r.id.into(), w.as_str().into()]);
        }
        for mark in &r.marks {
            let reason = mark.reason.as_ref().map(|r| format!(": {r}")).unwrap_or_default();
            table.rows.push(vec!["run".into(), r.id.into(), format!("marked {}{reason}", mark.mark.as_str()).into()]);
        }
        if let Some(text) = super::processes::gaps(r) {
            table.rows.push(vec!["processes".into(), r.id.into(), text.into()]);
        }
    }
    for e in &d.excluded {
        let text = format!("left out of the statistics: {}", e.reason);
        table.rows.push(vec!["run".into(), e.run.into(), text.into()]);
    }
    table
}

fn marks(r: &RunRecord) -> String {
    r.marks.iter().map(|m| m.mark.as_str()).collect::<Vec<_>>().join(" ")
}

/// One observation per row, in base units.
pub fn metrics(runs: &[RunRecord]) -> Table {
    let placement = Placement::of(runs.iter());
    let columns =
        ["run", "group", "warmup", "label", "marks", "metric", "value", "unit", "quality", "source", "reason"];
    let mut table = Table::new(columns.map(String::from).into_iter().chain(placement.columns()));
    for r in runs {
        let place = placement.cells(r);
        for x in &r.metrics {
            let missing = x.quality == Quality::Unavailable;
            let mut row: Vec<Cell> = vec![
                r.id.into(),
                r.group.into(),
                r.warmup.into(),
                r.label.as_deref().into(),
                marks(r).into(),
                x.def.id.into(),
                x.value().into(),
                x.def.unit.as_str().into(),
                x.quality.as_str().into(),
                (!missing).then_some(&*x.source).into(),
                missing.then_some(&*x.source).into(),
            ];
            row.extend_from_slice(&place);
            table.rows.push(row);
        }
    }
    table
}

/// Every stored sample. Counters grow from the start of the run.
pub fn samples(runs: &[RunRecord]) -> Table {
    let mut table = Table::new(["run", "t_ns", "cpu_us", "mem_bytes", "tasks", "procs", "rss_bytes", "rchar", "wchar"]);
    for r in runs {
        for s in &r.samples {
            let slow = s.has_slow.then_some(s);
            table.rows.push(vec![
                r.id.into(),
                s.t_ns.into(),
                s.cpu_us.into(),
                s.mem.into(),
                u64::from(s.tasks).into(),
                slow.map(|s| u64::from(s.procs)).into(),
                slow.map(|s| s.rss).into(),
                slow.and_then(|s| s.rchar).into(),
                slow.and_then(|s| s.wchar).into(),
            ]);
        }
    }
    table
}

/// One row per process, parents before their children.
pub fn processes(runs: &[RunRecord]) -> Table {
    let mut table = Table::new([
        "run",
        "seq",
        "parent_seq",
        "pid",
        "name",
        "first_ns",
        "last_ns",
        "cpu_ns",
        "rss_peak_bytes",
        "read_bytes",
        "written_bytes",
        "quality",
    ]);
    for (r, list) in runs.iter().filter_map(|r| Some((r, r.processes.as_ref()?))) {
        for (seq, p) in list.processes.iter().enumerate() {
            table.rows.push(vec![
                r.id.into(),
                seq.into(),
                p.parent.into(),
                u64::from(p.pid).into(),
                p.name.as_str().into(),
                p.first_ns.into(),
                p.last_ns.into(),
                p.cpu_ns.into(),
                p.rss_peak.into(),
                p.read_bytes.into(),
                p.written_bytes.into(),
                list.quality.as_str().into(),
            ]);
        }
    }
    table
}

/// Two rows per run and declared path.
pub fn sizes(runs: &[RunRecord]) -> Table {
    let mut table = Table::new([
        "run",
        "name",
        "role",
        "path",
        "moment",
        "state",
        "kind",
        "logical_bytes",
        "allocated_bytes",
        "files",
        "directories",
        "links",
        "others",
        "shared_links",
        "newest_mtime_ns",
        "errors",
        "changed",
        "scan_ns",
        "detail",
    ]);
    for r in runs {
        for p in &r.sizes {
            for (moment, s) in [("before", &p.before), ("after", &p.after)] {
                // Counts of something unreadable would look like an empty folder.
                let known = |f: fn(&Size) -> u64| Cell::from(s.logical_bytes.map(|_| f(s)));
                table.rows.push(vec![
                    r.id.into(),
                    p.name.as_str().into(),
                    p.role.as_str().into(),
                    p.path.as_str().into(),
                    moment.into(),
                    s.state.as_str().into(),
                    s.kind.map(|k| k.as_str()).into(),
                    s.logical_bytes.into(),
                    s.allocated_bytes.into(),
                    known(|s| s.files),
                    known(|s| s.directories),
                    known(|s| s.links),
                    known(|s| s.others),
                    known(|s| s.shared_links),
                    s.newest_mtime_ns.map(|t| t.to_string()).into(),
                    s.errors.into(),
                    s.changed.into(),
                    s.scan_ns.into(),
                    s.detail.as_deref().into(),
                ]);
            }
        }
    }
    table
}

/// Columns that describe a run, before its metrics.
pub const INFO: [&str; 13] = [
    "id",
    "group",
    "warmup",
    "label",
    "tags",
    "started_at",
    "command",
    "backend",
    "interval_ns",
    "exit",
    "timed_out",
    "partial",
    "warnings",
];

pub fn info(r: &RunRecord) -> [Cell; 13] {
    [
        r.id.into(),
        r.group.into(),
        r.warmup.into(),
        r.label.as_deref().into(),
        r.tags.join(" ").into(),
        r.started_at.as_str().into(),
        r.command().into(),
        r.backend.as_str().into(),
        r.interval_ns.into(),
        match r.exit {
            Some(Exit::Code(c)) => i64::from(c).into(),
            Some(Exit::Signal(s)) => format!("signal {s}").into(),
            None => Cell::Empty,
        },
        r.timed_out.into(),
        r.partial.into(),
        r.warnings.join("; ").into(),
    ]
}

/// Columns added after version 0.1. They come last, so that older readers keep working.
pub const CONTEXT: [&str; 4] = ["marks", "config_repeat", "boot_run", "boot_repeat"];

pub fn context(r: &RunRecord) -> [Cell; 4] {
    [
        marks(r).into(),
        r.position.map(|p| p.config_repeat).into(),
        r.position.and_then(|p| p.boot_run).into(),
        r.position.and_then(|p| p.boot_repeat).into(),
    ]
}

/// The very last columns: where runs stand in their experiments, and what was varied. There are
/// none if no run belongs to an experiment.
pub struct Placement<'a> {
    factors: Option<Vec<&'a str>>,
}

impl<'a> Placement<'a> {
    pub fn of(runs: impl Iterator<Item = &'a RunRecord> + Clone) -> Placement<'a> {
        let names = || runs.clone().flat_map(|r| r.factors.iter().map(|f| f.name.as_str()));
        let has_place = runs.clone().any(|r| r.place.is_some());
        Placement { factors: has_place.then(|| names().collect::<BTreeSet<_>>().into_iter().collect()) }
    }

    pub fn columns(&self) -> Vec<String> {
        let Some(factors) = &self.factors else { return Vec::new() };
        let fixed = ["experiment", "experiment_name", "position", "block"].map(String::from);
        fixed.into_iter().chain(factors.iter().map(|name| format!("factor.{name}"))).collect()
    }

    pub fn cells(&self, r: &RunRecord) -> Vec<Cell> {
        let Some(factors) = &self.factors else { return Vec::new() };
        let place = r.place.as_ref();
        let mut row: Vec<Cell> = vec![
            place.map(|p| p.experiment).into(),
            place.map(|p| p.name.as_str()).into(),
            place.map(|p| p.position).into(),
            place.and_then(|p| p.block).into(),
        ];
        row.extend(factors.iter().map(|name| note(r.factors.iter().find(|f| f.name == *name).map(|f| &f.level.text))));
        row
    }
}

/// Keys of all annotations, sorted.
pub fn annotation_keys<'a>(runs: impl Iterator<Item = &'a RunRecord>) -> Vec<&'a str> {
    let mut keys: Vec<_> = runs.flat_map(|r| r.annotations.keys().map(String::as_str)).collect();
    keys.sort();
    keys.dedup();
    keys
}

/// Values of notes that are numbers become numbers, but only if nothing is lost, so `007` and
/// `1e999` stay text.
pub fn note(text: Option<&String>) -> Cell {
    let Some(text) = text else { return Cell::Empty };
    match text.parse::<f64>() {
        Ok(n) if n.to_string() == *text && n.is_finite() => Cell::Number(n),
        _ => text.as_str().into(),
    }
}

/// Time series of one run with at most `limit` points each.
pub struct Drawn {
    pub run: Option<i64>,
    pub series: Series,
    /// Number of points before some were left out.
    pub measured: usize,
}

pub fn drawn(runs: &[RunRecord], limit: usize) -> Vec<Drawn> {
    let mut out = Vec::new();
    for r in runs {
        for mut s in series::all(&r.samples) {
            let measured = s.points.len();
            s.points = series::downsample(&s.points, limit);
            out.push(Drawn { run: r.id, series: s, measured });
        }
    }
    out
}

/// What must be known about time series that lost points. `None` if none did.
pub fn shortened(drawn: &[Drawn]) -> Option<String> {
    let short = drawn.iter().filter(|d| d.series.points.len() < d.measured).count();
    let most = drawn.iter().map(|d| d.series.points.len()).max()?;
    (short > 0).then(|| {
        format!(
            "{short} of {} time series were shortened to at most {most} points. The smallest and the largest value of \
             each stretch were kept",
            drawn.len()
        )
    })
}

/// Where one series stands in a table of samples.
pub struct Block {
    pub run: Option<i64>,
    pub series: &'static str,
    pub unit: &'static str,
    /// Position of its first row.
    pub first: usize,
    pub rows: usize,
}

/// Time series in readable units, one observation per row.
pub struct ScaledSamples {
    pub table: Table,
    pub blocks: Vec<Block>,
}

impl ScaledSamples {
    /// Columns of the table.
    pub const TIME: u16 = 3;
    pub const VALUE: u16 = 4;
}

pub fn samples_in_units(drawn: &[Drawn]) -> ScaledSamples {
    let mut out = ScaledSamples { table: Table::new(["run", "series", "unit", "time_s", "value"]), blocks: Vec::new() };
    // The same unit for a series in all runs, so that runs can be drawn together.
    let mut largest: BTreeMap<&str, f64> = BTreeMap::new();
    for d in drawn {
        let so_far = largest.entry(d.series.name).or_default();
        *so_far = d.series.points.iter().map(|p| p.1).fold(*so_far, f64::max);
    }
    for d in drawn {
        let unit = scale(d.series.unit, largest[d.series.name]);
        let (first, rows) = (out.table.rows.len(), d.series.points.len());
        out.blocks.push(Block { run: d.run, series: d.series.name, unit: unit.name, first, rows });
        out.table.rows.extend(d.series.points.iter().map(|(t, v)| {
            vec![
                d.run.into(),
                d.series.name.into(),
                unit.name.into(),
                (*t as f64 / 1e9).into(),
                (v / unit.divisor).into(),
            ]
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{dataset, runs};
    use super::*;

    #[test]
    fn units_fit_the_values() {
        assert_eq!(scale(Unit::Nanoseconds, 41e9).name, "s");
        assert_eq!(scale(Unit::Nanoseconds, 0.0).name, "ns");
        assert_eq!(scale(Unit::Bytes, -3e6).name, "MiB");
        let cost = scale(Unit::NanosecondsPerByte, 1.0);
        assert!((1.0 / cost.divisor - 1.0737).abs() < 1e-3);
    }

    #[test]
    fn summary_and_comparisons_agree() {
        let runs = runs();
        let d = dataset(&runs);
        let (base, readable, changes) = (summary(&d, Units::Base), summary(&d, Units::Readable), comparisons(&d));
        let cell = |t: &Table, row: usize, name: &str| t.rows[row][t.column(name).unwrap()].clone();
        for t in [&base, &readable, &changes] {
            assert!(t.rows.iter().all(|r| r.len() == t.columns.len()));
        }
        assert_eq!(cell(&base, 1, "label"), "fast".into());
        assert_eq!(cell(&base, 0, "verdict"), "baseline".into());
        for name in ["change_pct", "p_corrected", "verdict", "cliffs_delta"] {
            assert_eq!(cell(&base, 1, name), cell(&changes, 0, name), "{name}");
        }
        assert_eq!(cell(&readable, 1, "unit"), "s".into());
        let (Cell::Number(ns), Cell::Number(s)) = (cell(&base, 1, "median"), cell(&readable, 1, "median")) else {
            panic!("not a number")
        };
        assert_eq!(ns / 1e9, s);
        // No run has a value for swap, so there is nothing to show, not zero.
        assert_eq!((cell(&base, 2, "median"), cell(&base, 2, "missing")), (Cell::Empty, 8usize.into()));
        assert_eq!(cell(&base, 3, "verdict"), "not compared".into());
    }

    #[test]
    fn names_become_distinct() {
        let names = ["Metric", "metric", "", "metric (2)", " "].map(String::from).to_vec();
        assert_eq!(distinct(names), ["Metric", "metric (2)", "unnamed", "metric (2) (2)", "unnamed (2)"]);
    }

    #[test]
    fn numbers_in_notes_keep_their_form() {
        let note = |s: &str| super::note(Some(&s.to_string()));
        assert_eq!((note("42"), note("007"), note("1e999")), (42.0.into(), "007".into(), "1e999".into()));
        assert_eq!((note("NaN"), note("inf"), super::note(None)), ("NaN".into(), "inf".into(), Cell::Empty));
    }

    #[test]
    fn a_reason_is_not_a_source() {
        let t = metrics(&runs()[..1]);
        let swap = &t.rows[2];
        assert_eq!(swap[t.column("value").unwrap()], Cell::Empty);
        assert_eq!(
            (&swap[t.column("source").unwrap()], &swap[t.column("reason").unwrap()]),
            (&Cell::Empty, &"no counter".into())
        );
    }
}
