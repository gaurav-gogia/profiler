//! JSON documents. Changes that break readers must raise `SCHEMA_VERSION`. New keys do not, but
//! belong into docs/schema.
use crate::experiment::{Order, Reboot};
use crate::host::Host;
use crate::metrics::{Metric, Quality, Unit};
use crate::platform::{Exit, ProcessUsage, Sample};
use crate::record::{Mark, RunRecord};
use crate::report::gate::Checked;
use crate::report::processes::not_attributed;
use crate::report::{Compared, Dataset, Group, GroupMetric};
use crate::sizes::PathSizes;
use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Serialize)]
struct Run<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    schema_version: Option<u32>,
    id: Option<i64>,
    group: Option<i64>,
    warmup: bool,
    label: Option<&'a str>,
    tags: &'a [String],
    annotations: &'a BTreeMap<String, String>,
    started_at: &'a str,
    program: &'a str,
    args: &'a [String],
    cwd: Option<&'a str>,
    env_names: &'a [String],
    backend: &'a str,
    interval_ns: u64,
    exit: Option<Exit>,
    timed_out: bool,
    partial: bool,
    tool_version: &'a str,
    host: &'a Host,
    marks: &'a [Mark],
    /// Which of the identical runs in the store this one is, starting at 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    config_repeat: Option<i64>,
    /// Absent if it was not recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    boot: Option<JsonBoot<'a>>,
    /// Absent if the run belongs to no experiment.
    #[serde(skip_serializing_if = "Option::is_none")]
    experiment: Option<JsonPlace<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    factors: Option<BTreeMap<&'a str, &'a str>>,
    /// Absent if no path was declared.
    #[serde(skip_serializing_if = "Option::is_none")]
    sizes: Option<&'a [PathSizes]>,
    #[serde(serialize_with = "by_id")]
    metrics: &'a [Metric],
    warnings: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    samples: Option<Vec<JsonSample>>,
    /// Absent if they were not recorded or not asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    processes: Option<JsonProcesses<'a>>,
}

#[derive(Serialize)]
struct JsonProcesses<'a> {
    quality: Quality,
    /// Processes that are missing from the list.
    unlisted: u64,
    /// CPU time of the run that belongs to no process in the list.
    not_attributed_cpu_ns: Option<f64>,
    list: Vec<JsonProcess<'a>>,
}

#[derive(Serialize)]
struct JsonProcess<'a> {
    pid: u32,
    /// Position in the list, always before the process itself.
    parent: Option<usize>,
    name: &'a str,
    first_ns: u64,
    last_ns: u64,
    cpu_ns: Option<u64>,
    rss_peak_bytes: Option<u64>,
    read_bytes: Option<u64>,
    written_bytes: Option<u64>,
}

fn process(p: &ProcessUsage) -> JsonProcess<'_> {
    JsonProcess {
        pid: p.pid,
        parent: p.parent,
        name: &p.name,
        first_ns: p.first_ns,
        last_ns: p.last_ns,
        cpu_ns: p.cpu_ns,
        rss_peak_bytes: p.rss_peak,
        read_bytes: p.read_bytes,
        written_bytes: p.written_bytes,
    }
}

#[derive(Serialize)]
struct JsonBoot<'a> {
    id: Option<&'a str>,
    /// Where the id comes from, or why it is null.
    source: &'a str,
    uptime_ns: Option<u64>,
    /// `Position::boot_run` and `Position::boot_repeat`.
    run: Option<i64>,
    repeat: Option<i64>,
}

#[derive(Serialize)]
struct JsonPlace<'a> {
    id: i64,
    name: &'a str,
    order: Order,
    /// As text: many readers round integers of this size.
    seed: Option<String>,
    reboot: Reboot,
    position: i64,
    block: Option<i64>,
    repeated_later: bool,
}

#[derive(Serialize)]
struct Collection<'a> {
    schema_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    statistics: Option<Statistics<'a>>,
    runs: Vec<Run<'a>>,
}

#[derive(Serialize)]
struct Compact<'a> {
    schema_version: u32,
    statistics: Statistics<'a>,
}

fn by_id<S: Serializer>(metrics: &&[Metric], s: S) -> Result<S::Ok, S::Error> {
    let mut map = s.serialize_map(Some(metrics.len()))?;
    for m in *metrics {
        map.serialize_entry(m.def.id, m)?;
    }
    map.end()
}

/// Counters are cumulative. Slow-tier fields are absent on ticks that did not read them.
#[derive(Serialize)]
struct JsonSample {
    t_ns: u64,
    late_ns: u32,
    cpu_us: u64,
    mem_bytes: u64,
    tasks: u32,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    slow: Option<JsonSlow>,
}

#[derive(Serialize)]
struct JsonSlow {
    procs: u32,
    rss_bytes: u64,
    /// Null if the system does not count bytes per system call.
    rchar: Option<u64>,
    wchar: Option<u64>,
}

fn sample(s: &Sample) -> JsonSample {
    JsonSample {
        t_ns: s.t_ns,
        late_ns: s.late_ns,
        cpu_us: s.cpu_us,
        mem_bytes: s.mem,
        tasks: s.tasks,
        slow: s.has_slow.then_some(JsonSlow { procs: s.procs, rss_bytes: s.rss, rchar: s.rchar, wchar: s.wchar }),
    }
}

fn view(r: &RunRecord, with_samples: bool) -> Run<'_> {
    Run {
        schema_version: None,
        id: r.id,
        group: r.group,
        warmup: r.warmup,
        label: r.label.as_deref(),
        tags: &r.tags,
        annotations: &r.annotations,
        started_at: &r.started_at,
        program: &r.program,
        args: &r.args,
        cwd: r.cwd.as_deref(),
        env_names: &r.env_names,
        backend: &r.backend,
        interval_ns: r.interval_ns,
        exit: r.exit,
        timed_out: r.timed_out,
        partial: r.partial,
        tool_version: &r.tool_version,
        host: &r.host,
        marks: &r.marks,
        config_repeat: r.position.map(|p| p.config_repeat),
        boot: r.boot.as_ref().map(|b| JsonBoot {
            id: b.id.as_deref(),
            source: &b.source,
            uptime_ns: b.uptime_ns,
            run: r.position.and_then(|p| p.boot_run),
            repeat: r.position.and_then(|p| p.boot_repeat),
        }),
        experiment: r.place.as_ref().map(|p| JsonPlace {
            id: p.experiment,
            name: &p.name,
            order: p.order,
            seed: p.seed.map(|s| s.to_string()),
            reboot: p.reboot,
            position: p.position,
            block: p.block,
            repeated_later: p.repeated_later,
        }),
        factors: r.place.as_ref().map(|_| r.factors.iter().map(|f| (f.name.as_str(), f.level.text.as_str())).collect()),
        sizes: (!r.sizes.is_empty()).then_some(&r.sizes),
        metrics: &r.metrics,
        warnings: &r.warnings,
        samples: with_samples.then(|| r.samples.iter().map(sample).collect()),
        processes: r.processes.as_ref().map(|p| JsonProcesses {
            quality: p.quality,
            unlisted: p.unlisted,
            not_attributed_cpu_ns: not_attributed(r),
            list: p.processes.iter().map(process).collect(),
        }),
    }
}

/// Groups of runs and the comparison between them. Metrics are in base units.
#[derive(Serialize)]
struct Statistics<'a> {
    selection: &'a str,
    grouped_by: &'a [String],
    groups: Vec<JsonGroup<'a>>,
    /// Position in `groups`.
    baseline: Option<usize>,
    min_effect_pct: f64,
    correction: &'static str,
    comparisons: Vec<JsonComparison>,
    checks: Vec<JsonCheck<'a>>,
    excluded: Vec<JsonExcluded<'a>>,
    methods: &'a [String],
    /// Absent if no limit was given.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    gate: Vec<JsonGate>,
}

#[derive(Serialize)]
struct JsonGate {
    metric: &'static str,
    /// Position in `groups`.
    candidate: usize,
    limit_pct: f64,
    /// The bad direction.
    worse_if: &'static str,
    outcome: &'static str,
}

#[derive(Serialize)]
struct JsonGroup<'a> {
    names: &'a [String],
    runs: &'a [Option<i64>],
    metrics: BTreeMap<&'static str, JsonSummary<'a>>,
}

#[derive(Serialize)]
struct JsonSummary<'a> {
    unit: Unit,
    runs: usize,
    missing: usize,
    quality: Quality,
    median: Option<f64>,
    interval: Option<(f64, f64)>,
    mean: Option<f64>,
    /// Null for a single run.
    sd: Option<f64>,
    min: Option<f64>,
    max: Option<f64>,
    outliers: &'a [Option<i64>],
}

#[derive(Serialize)]
struct JsonComparison {
    metric: &'static str,
    /// Position in `groups`.
    candidate: usize,
    median_baseline: f64,
    median: f64,
    change_pct: Option<f64>,
    change_interval_pct: Option<(f64, f64)>,
    cliffs_delta: f64,
    cliffs_delta_interval: Option<(f64, f64)>,
    p: f64,
    p_corrected: f64,
    detectable_pct: Option<f64>,
    verdict: &'static str,
    paired: bool,
}

#[derive(Serialize)]
struct JsonCheck<'a> {
    /// Position in `groups`, or null if it is about all of them.
    group: Option<usize>,
    text: &'a str,
}

#[derive(Serialize)]
struct JsonExcluded<'a> {
    run: Option<i64>,
    reason: &'a str,
}

fn summary(x: &GroupMetric) -> JsonSummary<'_> {
    let s = x.summary.as_ref();
    JsonSummary {
        unit: x.def.unit,
        runs: s.map_or(0, |s| s.n),
        missing: x.missing,
        quality: x.quality,
        median: s.map(|s| s.median),
        interval: s.and_then(|s| s.ci),
        mean: s.map(|s| s.mean),
        sd: s.filter(|s| s.n > 1).map(|s| s.sd),
        min: s.map(|s| s.min),
        max: s.map(|s| s.max),
        outliers: &x.outliers,
    }
}

fn comparison(c: &Compared) -> JsonComparison {
    let e = &c.result.evidence;
    JsonComparison {
        metric: c.def.id,
        candidate: c.candidate,
        median_baseline: e.median_a,
        median: e.median_b,
        change_pct: e.change,
        change_interval_pct: e.ci,
        cliffs_delta: e.delta.value,
        cliffs_delta_interval: e.delta.ci,
        p: e.p,
        p_corrected: c.result.p_corrected,
        detectable_pct: e.detectable,
        verdict: c.result.verdict.as_str(),
        paired: e.paired,
    }
}

fn statistics(d: &Dataset) -> Statistics<'_> {
    fn group(g: &Group) -> JsonGroup<'_> {
        let metrics = g.metrics.iter().map(|x| (x.def.id, summary(x))).collect();
        JsonGroup { names: &g.names, runs: &g.runs, metrics }
    }
    Statistics {
        selection: &d.selection,
        grouped_by: &d.headings,
        groups: d.groups.iter().map(group).collect(),
        baseline: d.baseline,
        min_effect_pct: d.min_effect,
        correction: d.correction.as_str(),
        comparisons: d.comparisons.iter().map(comparison).collect(),
        checks: d.checks.iter().map(|c| JsonCheck { group: c.group, text: &c.text }).collect(),
        excluded: d.excluded.iter().map(|e| JsonExcluded { run: e.run, reason: &e.reason }).collect(),
        methods: &d.methods,
        gate: Vec::new(),
    }
}

fn pretty(value: &impl Serialize) -> serde_json::Result<Vec<u8>> {
    let mut text = serde_json::to_vec_pretty(value)?;
    text.push(b'\n');
    Ok(text)
}

/// A single run as the top-level object.
pub fn one(run: &RunRecord, with_samples: bool) -> serde_json::Result<Vec<u8>> {
    pretty(&Run { schema_version: Some(SCHEMA_VERSION), ..view(run, with_samples) })
}

/// Several runs under `runs`, and what they say together under `statistics` if asked for.
pub fn many(runs: &[RunRecord], data: Option<&Dataset>, with_samples: bool) -> serde_json::Result<Vec<u8>> {
    let runs = runs.iter().map(|r| view(r, with_samples)).collect();
    pretty(&Collection { schema_version: SCHEMA_VERSION, statistics: data.map(statistics), runs })
}

/// A comparison without the runs it is made of.
pub fn compared(data: &Dataset, checked: &[Checked]) -> serde_json::Result<Vec<u8>> {
    let gate = |c: &Checked| JsonGate {
        metric: c.limit.def.id,
        candidate: c.candidate,
        limit_pct: c.limit.percent,
        worse_if: if c.limit.def.more_is_better() { "lower" } else { "higher" },
        outcome: c.outcome.as_str(),
    };
    let statistics = Statistics { gate: checked.iter().map(gate).collect(), ..statistics(data) };
    pretty(&Compact { schema_version: SCHEMA_VERSION, statistics })
}

/// The JSON Schema of every document above.
pub const SCHEMA: &str = include_str!("../../../../docs/schema/highwater-1.schema.json");
