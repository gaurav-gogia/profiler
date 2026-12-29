//! Metric identifiers and measured values with their quality and source.
use serde::Serialize;
use serde::ser::{SerializeStruct, Serializer};
use std::borrow::Cow;

/// How far a value can be trusted, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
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
    Ratio,
    NanosecondsPerByte,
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
            Unit::Ratio => "ratio",
            Unit::NanosecondsPerByte => "nanoseconds_per_byte",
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
    /// One sentence for readers who do not know the metric.
    pub help: &'static str,
}

impl Def {
    /// For the regression check. For all other metrics less is better.
    pub fn more_is_better(&self) -> bool {
        [RATE_INPUT, SIZE_SAVED_PCT].contains(&self)
    }

    /// The label inside of a sentence: `wall time`, but `RSS peak`.
    pub fn label_in_text(&self) -> String {
        let mut letters = self.label.chars();
        match (letters.next(), letters.next()) {
            (Some(first), Some(second)) if !second.is_uppercase() => {
                first.to_lowercase().chain(self.label.chars().skip(1)).collect()
            }
            _ => self.label.into(),
        }
    }
}

macro_rules! metrics {
    ($all:ident: $($name:ident = $id:literal, $label:literal, $unit:ident, $headline:literal, $help:literal;)*) => {
        $(pub const $name: &Def =
            &Def { id: $id, label: $label, unit: Unit::$unit, headline: $headline, help: $help };)*
        pub const $all: &[&Def] = &[$($name),*];
    };
}

// Every metric of the measured processes, in report order.
metrics! { ALL:
    TIME_WALL = "time.wall", "Wall time", Nanoseconds, true,
        "Time from the start to the exit of the main process";
    TIME_SPAWN = "time.spawn", "Spawn time", Nanoseconds, false,
        "Time the system needed to start the program";
    CPU_TOTAL = "cpu.total", "CPU time", Nanoseconds, true,
        "CPU time of all processes together";
    CPU_USER = "cpu.user", "CPU user", Nanoseconds, true,
        "Part of the CPU time spent in the programs";
    CPU_SYSTEM = "cpu.system", "CPU system", Nanoseconds, true,
        "Part of the CPU time spent in the kernel";
    CPU_AVG_CORES = "cpu.avg_cores", "CPU average", Cores, true,
        "CPU time divided by wall time";
    CPU_AVG_MACHINE = "cpu.avg_machine_pct", "CPU average, whole machine", Percent, false,
        "Average CPU use as a share of all CPUs of the machine";
    CPU_PEAK_CORES = "cpu.peak_cores", "CPU peak", Cores, true,
        "Highest CPU use in any window of at least 100 ms";
    CPU_P50 = "cpu.p50_cores", "CPU p50", Cores, false,
        "CPU use that half of the time was not exceeded, over windows of at least 100 ms";
    CPU_P95 = "cpu.p95_cores", "CPU p95", Cores, false,
        "CPU use that 95 % of the time was not exceeded, over windows of at least 100 ms";
    CPU_P99 = "cpu.p99_cores", "CPU p99", Cores, false,
        "CPU use that 99 % of the time was not exceeded, over windows of at least 100 ms";
    MEM_CGROUP_PEAK = "mem.cgroup_peak", "Memory peak, charged", Bytes, true,
        "Peak memory set aside for all processes. On Linux it includes page cache and kernel memory, on Windows it is committed memory";
    MEM_SWAP_PEAK = "mem.swap_peak", "Swap peak", Bytes, false,
        "Most swap space in use at one time";
    RSS_TREE_PEAK = "rss.tree_peak", "RSS peak, tree", Bytes, true,
        "Highest sum of the resident memory of all processes. Shared pages count once per process";
    RSS_TREE_AVG = "rss.tree_avg", "RSS average, tree", Bytes, true,
        "Average over time of the summed resident memory";
    RSS_TREE_P95 = "rss.tree_p95", "RSS p95, tree", Bytes, false,
        "Summed resident memory that 95 % of the time was not exceeded";
    RSS_PROCESS_PEAK = "rss.process_peak", "RSS peak, largest process", Bytes, true,
        "Peak resident memory of the largest single process";
    TASKS_PEAK = "tasks.peak", "Threads peak", Count, true,
        "Most threads at one time in all processes";
    TASKS_AVG = "tasks.avg", "Threads average", Count, false,
        "Average number of threads over time";
    PROCS_PEAK = "procs.peak", "Processes peak", Count, true,
        "Most processes at one time";
    PROCS_AVG = "procs.avg", "Processes average", Count, false,
        "Average number of processes over time";
    IO_RCHAR = "io.rchar", "Read, syscalls", Bytes, true,
        "Bytes returned by read calls, including pipes, terminals and cached files";
    IO_WCHAR = "io.wchar", "Written, syscalls", Bytes, true,
        "Bytes passed to write calls, including pipes, terminals and cached files";
    IO_SYSCR = "io.syscr", "Read calls", Count, false,
        "Number of read calls";
    IO_SYSCW = "io.syscw", "Write calls", Count, false,
        "Number of write calls";
    IO_READ_BYTES = "io.read_bytes", "Read, storage", Bytes, true,
        "Bytes fetched from storage";
    IO_WRITE_BYTES = "io.write_bytes", "Written, storage", Bytes, true,
        "Bytes sent to storage. Buffered writes count when memory pages become dirty";
    IO_READ_AVG = "io.read_rate_avg", "Read rate average", BytesPerSecond, false,
        "Bytes returned by read calls divided by wall time";
    IO_WRITE_AVG = "io.write_rate_avg", "Write rate average", BytesPerSecond, false,
        "Bytes passed to write calls divided by wall time";
    IO_READ_PEAK = "io.read_rate_peak", "Read rate peak", BytesPerSecond, false,
        "Highest read rate in any window of at least 100 ms";
    IO_WRITE_PEAK = "io.write_rate_peak", "Write rate peak", BytesPerSecond, false,
        "Highest write rate in any window of at least 100 ms";
    FAULTS_TOTAL = "faults.total", "Page faults", Count, false,
        "All page faults";
    FAULTS_MINOR = "faults.minor", "Page faults, minor", Count, false,
        "Page faults served without reading from storage";
    FAULTS_MAJOR = "faults.major", "Page faults, major", Count, false,
        "Page faults that had to read from storage";
    CTXSW_VOL = "ctxsw.voluntary", "Context switches, voluntary", Count, false,
        "Times a thread gave up its CPU, usually to wait";
    CTXSW_INVOL = "ctxsw.involuntary", "Context switches, involuntary", Count, false,
        "Times the system took the CPU away from a thread";
    OOM_KILLS = "oom.kills", "OOM kills", Count, false,
        "Processes killed because memory ran out";
    SAMPLING_COUNT = "sampling.count", "Samples", Count, false,
        "Number of samples taken";
    SAMPLING_REQUESTED = "sampling.interval_requested", "Interval requested", Nanoseconds, false,
        "Sampling interval that was asked for";
    SAMPLING_ACHIEVED = "sampling.interval_achieved", "Interval achieved", Nanoseconds, false,
        "Sampling interval that was reached";
    SAMPLING_LATE_P99 = "sampling.late_p99", "Tick lateness p99", Nanoseconds, false,
        "Delay after the planned time that 99 % of the samples did not exceed";
    SAMPLING_LATE_MAX = "sampling.late_max", "Tick lateness max", Nanoseconds, false,
        "Longest delay of a sample after its planned time";
    SAMPLING_MISSED = "sampling.missed", "Ticks missed", Count, false,
        "Planned samples that were skipped because the previous one came too late";
    PROFILER_CPU = "profiler.cpu", "Profiler CPU time", Nanoseconds, false,
        "CPU time highwater itself used during the run";
    PROFILER_CPU_PCT = "profiler.cpu_core_pct", "Profiler CPU, one core", Percent, false,
        "The same as a share of one core";
    PROFILER_COST_P50 = "profiler.sample_cost_p50", "Sample cost p50", Nanoseconds, false,
        "Time highwater needed to take one sample, not exceeded by half of them";
    PROFILER_COST_P99 = "profiler.sample_cost_p99", "Sample cost p99", Nanoseconds, false,
        "Time highwater needed to take one sample, not exceeded by 99 % of them";
    PROFILER_RSS = "profiler.rss_peak", "Profiler RSS peak", Bytes, false,
        "Peak resident memory of highwater itself";
}

// Totals of the declared paths. Runs without declared paths do not have them.
metrics! { SIZES:
    SIZE_INPUT = "size.input", "Input size", Bytes, false,
        "Length of all input files before the run";
    SIZE_OUTPUT = "size.output", "Output size", Bytes, false,
        "Length of all output files after the run, including what was there before";
    SIZE_OUTPUT_GROWTH = "size.output_growth", "Output growth", Bytes, true,
        "Length of all output files after the run minus their length before it";
    SIZE_OUTPUT_ALLOCATED = "size.output_allocated", "Output size on disk", Bytes, false,
        "Space the output files used on the disk directly after the run. The file system can still change it";
    SIZE_OUTPUT_GROWTH_ALLOCATED = "size.output_growth_allocated", "Output growth on disk", Bytes, false,
        "Space the output files used on the disk directly after the run minus the space before it";
    SIZE_GROWTH_PER_INPUT = "size.growth_per_input", "Output growth / input", Ratio, true,
        "Output growth divided by input size. Below 1 the output is smaller than the input";
    SIZE_SAVED_PCT = "size.saved_pct", "Space saved", Percent, false,
        "Share of the input size that the output did not need";
    RATE_INPUT = "rate.input", "Input per second", BytesPerSecond, true,
        "Input size divided by wall time";
    CPU_PER_INPUT_BYTE = "cpu.per_input_byte", "CPU time per input", NanosecondsPerByte, true,
        "CPU time divided by input size";
    IO_WRITE_AMPLIFICATION = "io.write_amplification", "Write amplification", Ratio, false,
        "Bytes sent to storage divided by output growth";
}

// Values imported from profiler.py. Their definitions differ, so they never share an id
// with the metrics above. CPU is a percentage of the whole machine, and the IO averages
// are means of a cumulative counter.
metrics! { LEGACY:
    LEGACY_TIME = "legacy.execution_time", "Execution time (Python)", Nanoseconds, true,
        "Running time measured by profiler.py";
    LEGACY_CPU_PEAK = "legacy.cpu_peak", "Peak CPU (Python)", Percent, true,
        "Highest sampled CPU use as a share of the whole machine";
    LEGACY_CPU_AVG = "legacy.cpu_avg", "Average CPU (Python)", Percent, true,
        "Mean of the sampled CPU use as a share of the whole machine";
    LEGACY_RAM_PEAK = "legacy.ram_peak", "Peak RAM (Python)", Bytes, true,
        "Highest sampled resident memory";
    LEGACY_RAM_AVG = "legacy.ram_avg", "Average RAM (Python)", Bytes, true,
        "Mean of the sampled resident memory";
    LEGACY_THREADS_PEAK = "legacy.threads_peak", "Peak threads (Python)", Count, true,
        "Most threads in any sample";
    LEGACY_THREADS_AVG = "legacy.threads_avg", "Average threads (Python)", Count, true,
        "Mean number of threads of all samples";
    LEGACY_READ_PEAK = "legacy.io_read_peak", "Peak IO read (Python)", Bytes, true,
        "Largest sampled value of the read counter";
    LEGACY_READ_AVG = "legacy.io_read_avg", "Average IO read (Python)", Bytes, true,
        "Mean of a counter that only grows, so not a rate";
    LEGACY_WRITE_PEAK = "legacy.io_write_peak", "Peak IO write (Python)", Bytes, true,
        "Largest sampled value of the write counter";
    LEGACY_WRITE_AVG = "legacy.io_write_avg", "Average IO write (Python)", Bytes, true,
        "Mean of a counter that only grows, so not a rate";
}

/// Every metric a store can hold, in report order.
pub fn known() -> impl Iterator<Item = &'static Def> {
    ALL.iter().chain(SIZES).chain(LEGACY).copied()
}

pub fn find(id: &str) -> Option<&'static Def> {
    known().find(|d| d.id == id)
}

/// Like `find`, but explains what is wrong.
pub fn lookup(id: &str) -> Result<&'static Def, String> {
    find(id).ok_or_else(|| {
        let near: Vec<_> = known().map(|d| d.id).filter(|known| known.contains(id.trim())).collect();
        if near.is_empty() { "unknown metric".into() } else { format!("did you mean {}?", near.join(", ")) }
    })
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
    fn labels_in_sentences_keep_abbreviations() {
        assert_eq!((TIME_WALL.label_in_text().as_str(), CPU_TOTAL.label_in_text().as_str()), ("wall time", "CPU time"));
    }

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
        let mut ids: Vec<_> = known().map(|d| d.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), ALL.len() + SIZES.len() + LEGACY.len());
    }
}
