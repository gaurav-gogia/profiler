//! JSON documents. Changes that break readers must raise `SCHEMA_VERSION`.
use crate::host::Host;
use crate::metrics::Metric;
use crate::platform::{Exit, Sample};
use crate::record::{Mark, RunRecord};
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
    /// Absent if no path was declared.
    #[serde(skip_serializing_if = "Option::is_none")]
    sizes: Option<&'a [PathSizes]>,
    #[serde(serialize_with = "by_id")]
    metrics: &'a [Metric],
    warnings: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    samples: Option<Vec<JsonSample>>,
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
struct Collection<'a> {
    schema_version: u32,
    runs: Vec<Run<'a>>,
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
        sizes: (!r.sizes.is_empty()).then_some(&r.sizes),
        metrics: &r.metrics,
        warnings: &r.warnings,
        samples: with_samples.then(|| r.samples.iter().map(sample).collect()),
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

/// Several runs under `runs`.
pub fn many(runs: &[RunRecord], with_samples: bool) -> serde_json::Result<Vec<u8>> {
    let runs = runs.iter().map(|r| view(r, with_samples)).collect();
    pretty(&Collection { schema_version: SCHEMA_VERSION, runs })
}
