//! Metric identifiers and measured values with their quality and source.
use serde::Serialize;
use serde::ser::{SerializeStruct, Serializer};
use std::borrow::Cow;

/// How far a value can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    /// Taken from kernel accounting that covers the whole run.
    Exact,
    /// Derived from periodic samples. Events between samples can be missed.
    Sampled,
    /// Approximate by nature, or known to be incomplete.
    Estimated,
    /// Not measured. The reason is stored with the metric.
    Unavailable,
}

impl Quality {
    pub fn as_str(self) -> &'static str {
        match self {
            Quality::Exact => "exact",
            Quality::Sampled => "sampled",
            Quality::Estimated => "estimated",
            Quality::Unavailable => "unavailable",
        }
    }

    pub fn parse(s: &str) -> Option<Quality> {
        [Quality::Exact, Quality::Sampled, Quality::Estimated, Quality::Unavailable]
            .into_iter()
            .find(|q| q.as_str() == s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Nanoseconds,
    Bytes,
    BytesPerSecond,
    Count,
    Cores,
    Percent,
}

impl Unit {
    pub fn as_str(self) -> &'static str {
        match self {
            Unit::Nanoseconds => "nanoseconds",
            Unit::Bytes => "bytes",
            Unit::BytesPerSecond => "bytes_per_second",
            Unit::Count => "count",
            Unit::Cores => "cores",
            Unit::Percent => "percent",
        }
    }

    /// Units whose values are whole numbers in the source data.
    pub fn is_integral(self) -> bool {
        matches!(self, Unit::Nanoseconds | Unit::Bytes | Unit::Count)
    }
}

/// Static description of a metric.
#[derive(Debug, PartialEq, Eq)]
pub struct Def {
    pub id: &'static str,
    pub label: &'static str,
    pub unit: Unit,
    /// Shown in the default report. The rest needs `-v` or JSON.
    pub headline: bool,
}

macro_rules! metrics {
    ($all:ident: $($name:ident = $id:literal, $label:literal, $unit:ident, $headline:literal;)*) => {
        $(pub const $name: &Def = &Def { id: $id, label: $label, unit: Unit::$unit, headline: $headline };)*
        pub const $all: &[&Def] = &[$($name),*];
    };
}

// Every metric highwater measures, in report order.
metrics! { ALL:
    TIME_WALL = "time.wall", "Wall time", Nanoseconds, true;
    TIME_SPAWN = "time.spawn", "Spawn time", Nanoseconds, false;
    CPU_TOTAL = "cpu.total", "CPU time", Nanoseconds, true;
    CPU_USER = "cpu.user", "CPU user", Nanoseconds, true;
    CPU_SYSTEM = "cpu.system", "CPU system", Nanoseconds, true;
    CPU_AVG_CORES = "cpu.avg_cores", "CPU average", Cores, true;
    CPU_AVG_MACHINE = "cpu.avg_machine_pct", "CPU average, whole machine", Percent, false;
    CPU_PEAK_CORES = "cpu.peak_cores", "CPU peak", Cores, true;
    CPU_P50 = "cpu.p50_cores", "CPU p50", Cores, false;
    CPU_P95 = "cpu.p95_cores", "CPU p95", Cores, false;
    CPU_P99 = "cpu.p99_cores", "CPU p99", Cores, false;
    MEM_CGROUP_PEAK = "mem.cgroup_peak", "Memory peak, charged", Bytes, true;
    MEM_SWAP_PEAK = "mem.swap_peak", "Swap peak", Bytes, false;
    RSS_TREE_PEAK = "rss.tree_peak", "RSS peak, tree", Bytes, true;
    RSS_TREE_AVG = "rss.tree_avg", "RSS average, tree", Bytes, true;
    RSS_TREE_P95 = "rss.tree_p95", "RSS p95, tree", Bytes, false;
    RSS_PROCESS_PEAK = "rss.process_peak", "RSS peak, largest process", Bytes, true;
    TASKS_PEAK = "tasks.peak", "Threads peak", Count, true;
    TASKS_AVG = "tasks.avg", "Threads average", Count, false;
    PROCS_PEAK = "procs.peak", "Processes peak", Count, true;
    PROCS_AVG = "procs.avg", "Processes average", Count, false;
    IO_RCHAR = "io.rchar", "Read, syscalls", Bytes, true;
    IO_WCHAR = "io.wchar", "Written, syscalls", Bytes, true;
    IO_SYSCR = "io.syscr", "Read calls", Count, false;
    IO_SYSCW = "io.syscw", "Write calls", Count, false;
    IO_READ_BYTES = "io.read_bytes", "Read, storage", Bytes, true;
    IO_WRITE_BYTES = "io.write_bytes", "Written, storage", Bytes, true;
    IO_READ_AVG = "io.read_rate_avg", "Read rate average", BytesPerSecond, false;
    IO_WRITE_AVG = "io.write_rate_avg", "Write rate average", BytesPerSecond, false;
    IO_READ_PEAK = "io.read_rate_peak", "Read rate peak", BytesPerSecond, false;
    IO_WRITE_PEAK = "io.write_rate_peak", "Write rate peak", BytesPerSecond, false;
    FAULTS_TOTAL = "faults.total", "Page faults", Count, false;
    FAULTS_MINOR = "faults.minor", "Page faults, minor", Count, false;
    FAULTS_MAJOR = "faults.major", "Page faults, major", Count, false;
    CTXSW_VOL = "ctxsw.voluntary", "Context switches, voluntary", Count, false;
    CTXSW_INVOL = "ctxsw.involuntary", "Context switches, involuntary", Count, false;
    OOM_KILLS = "oom.kills", "OOM kills", Count, false;
    SAMPLING_COUNT = "sampling.count", "Samples", Count, false;
    SAMPLING_REQUESTED = "sampling.interval_requested", "Interval requested", Nanoseconds, false;
    SAMPLING_ACHIEVED = "sampling.interval_achieved", "Interval achieved", Nanoseconds, false;
    SAMPLING_LATE_P99 = "sampling.late_p99", "Tick lateness p99", Nanoseconds, false;
    SAMPLING_LATE_MAX = "sampling.late_max", "Tick lateness max", Nanoseconds, false;
    SAMPLING_MISSED = "sampling.missed", "Ticks missed", Count, false;
    PROFILER_CPU = "profiler.cpu", "Profiler CPU time", Nanoseconds, false;
    PROFILER_CPU_PCT = "profiler.cpu_core_pct", "Profiler CPU, one core", Percent, false;
    PROFILER_COST_P50 = "profiler.sample_cost_p50", "Sample cost p50", Nanoseconds, false;
    PROFILER_COST_P99 = "profiler.sample_cost_p99", "Sample cost p99", Nanoseconds, false;
    PROFILER_RSS = "profiler.rss_peak", "Profiler RSS peak", Bytes, false;
}

// Values imported from profiler.py. Their definitions differ, so they never share an id
// with the metrics above. CPU is a percentage of the whole machine, and the IO averages
// are means of a cumulative counter.
metrics! { LEGACY:
    LEGACY_TIME = "legacy.execution_time", "Execution time (Python)", Nanoseconds, true;
    LEGACY_CPU_PEAK = "legacy.cpu_peak", "Peak CPU (Python)", Percent, true;
    LEGACY_CPU_AVG = "legacy.cpu_avg", "Average CPU (Python)", Percent, true;
    LEGACY_RAM_PEAK = "legacy.ram_peak", "Peak RAM (Python)", Bytes, true;
    LEGACY_RAM_AVG = "legacy.ram_avg", "Average RAM (Python)", Bytes, true;
    LEGACY_THREADS_PEAK = "legacy.threads_peak", "Peak threads (Python)", Count, true;
    LEGACY_THREADS_AVG = "legacy.threads_avg", "Average threads (Python)", Count, true;
    LEGACY_READ_PEAK = "legacy.io_read_peak", "Peak IO read (Python)", Bytes, true;
    LEGACY_READ_AVG = "legacy.io_read_avg", "Average IO read (Python)", Bytes, true;
    LEGACY_WRITE_PEAK = "legacy.io_write_peak", "Peak IO write (Python)", Bytes, true;
    LEGACY_WRITE_AVG = "legacy.io_write_avg", "Average IO write (Python)", Bytes, true;
}

pub fn find(id: &str) -> Option<&'static Def> {
    ALL.iter().chain(LEGACY).copied().find(|d| d.id == id)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Metric {
    pub def: &'static Def,
    /// `None` exactly when `quality` is `Unavailable`.
    value: Option<f64>,
    pub quality: Quality,
    /// Where the value comes from, or why it is missing.
    pub source: Cow<'static, str>,
}

impl Metric {
    pub fn new(def: &'static Def, value: f64, quality: Quality, source: impl Into<Cow<'static, str>>) -> Metric {
        if !value.is_finite() {
            return Metric::missing(def, "not a finite number");
        }
        Metric { def, value: Some(value), quality, source: source.into() }
    }

    pub fn missing(def: &'static Def, reason: impl Into<Cow<'static, str>>) -> Metric {
        Metric { def, value: None, quality: Quality::Unavailable, source: reason.into() }
    }

    /// Builds a metric from an optional reading, recording `reason` if there is none.
    pub fn from_option(
        def: &'static Def,
        value: Option<f64>,
        quality: Quality,
        source: impl Into<Cow<'static, str>>,
        reason: impl Into<Cow<'static, str>>,
    ) -> Metric {
        match value {
            Some(v) => Metric::new(def, v, quality, source),
            None => Metric::missing(def, reason),
        }
    }

    pub fn value(&self) -> Option<f64> {
        self.value
    }
}

impl Serialize for Metric {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut o = s.serialize_struct("Metric", 4)?;
        match self.value {
            // f64 holds integers exactly up to 2^53, far beyond any realistic reading.
            Some(v) if self.def.unit.is_integral() && v.fract() == 0.0 => o.serialize_field("value", &(v as i64))?,
            v => o.serialize_field("value", &v)?,
        }
        o.serialize_field("unit", &self.def.unit)?;
        o.serialize_field("quality", &self.quality)?;
        o.serialize_field(if self.value.is_some() { "source" } else { "reason" }, &self.source)?;
        o.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_is_null_with_a_reason() {
        let j = serde_json::to_value(Metric::missing(TASKS_PEAK, "no samples")).unwrap();
        assert!(j["value"].is_null());
        assert_eq!(j["quality"], "unavailable");
        assert_eq!(j["reason"], "no samples");
    }

    #[test]
    fn non_finite_values_become_unavailable() {
        assert_eq!(Metric::new(CPU_AVG_CORES, f64::NAN, Quality::Exact, "x").quality, Quality::Unavailable);
    }

    #[test]
    fn whole_units_serialize_as_integers() {
        let j = serde_json::to_string(&Metric::new(IO_WCHAR, 1_234_567.0, Quality::Exact, "x")).unwrap();
        assert!(j.contains("\"value\":1234567,"), "{j}");
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<_> = ALL.iter().chain(LEGACY).map(|d| d.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), ALL.len() + LEGACY.len());
    }
}
