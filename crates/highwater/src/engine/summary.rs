//! Turns final counters and samples into metrics with an honest quality label.
use crate::metrics::{self as m, Def, Metric, Quality};
use crate::platform::{FinalCounters, OrphanPolicy, Sample, Sources, Started};
use crate::stats::series::{level_weights, peak_rate, time_weighted_mean, weighted_percentile, window_rates};
use std::borrow::Cow;

/// Rates are taken over windows of at least this length. The kernel updates the CPU
/// time of a running thread only on scheduler ticks (1 to 10 ms), so shorter windows
/// would report peaks that never happened.
pub const RATE_WINDOW_NS: u64 = 100_000_000;

#[derive(Clone, Copy, Debug, Default)]
pub struct SamplerStats {
    pub interval_ns: u64,
    pub ticks: u64,
    pub missed: u64,
    pub errors: u64,
    pub late_max_ns: u64,
    /// Every n-th sample was stored.
    pub stride: u64,
    pub cpu_ns: u64,
    pub rss_peak: u64,
    /// Largest single process seen in a sample.
    pub rss_max_peak: u64,
    pub tasks_peak: u32,
    pub procs_peak: u32,
}

pub struct Inputs<'a> {
    pub sources: Sources,
    pub started: Started,
    pub exit_ns: u64,
    pub policy: OrphanPolicy,
    pub counters: &'a FinalCounters,
    pub samples: &'a [Sample],
    pub sampler: &'a SamplerStats,
    pub online_cpus: usize,
    pub profiler_cpu_ns: u64,
    pub profiler_rss: u64,
}

/// Runs longer than this normally have at least `SLOW_ENOUGH` samples of the slow tier.
const SLOW_EXPECTED_NS: u64 = 500_000_000;
const SLOW_ENOUGH: usize = 5;

const NO_SAMPLES: &str = "the run ended before the first sample";
const NO_WINDOW: &str = "the run was shorter than one 100 ms window";

pub fn summarize(input: &Inputs, warnings: &mut Vec<String>) -> Vec<Metric> {
    use Quality::*;
    let c = input.counters;
    let from = &input.sources;
    let start = input.started.before_spawn_ns;
    let wall_ns = input.exit_ns.saturating_sub(start).max(1);
    // Averages must cover the same span as the counters they divide.
    let end = if input.policy == OrphanPolicy::Wait { c.end_ns.max(input.exit_ns) } else { input.exit_ns };
    let span_ns = end.saturating_sub(start).max(1);
    let samples: Vec<&Sample> = input.samples.iter().filter(|s| s.t_ns >= start && s.t_ns <= end).collect();
    let slow: Vec<&Sample> = samples.iter().copied().filter(|s| s.has_slow).collect();

    // ---- completeness of the exit accounting ----
    let reaped_us = c.usage.user_us + c.usage.sys_us;
    let cpu_us = c.cpu_us.unwrap_or(reaped_us);
    let seen_io = slow.last().map_or(0, |s| s.rchar.unwrap_or(0) + s.wchar.unwrap_or(0));
    let lost_cpu = cpu_us as f64 > reaped_us as f64 * 1.01 + 3_000.0;
    // Sampled totals include a few bytes of the helper process.
    let lost_io = c.io.syscalls.is_some_and(|io| seen_io > io.rchar + io.wchar + 4_096);
    let incomplete = c.left_running || c.usage_partial || lost_cpu || lost_io;
    if c.left_running {
        warnings.push("some processes were still running at the end; totals do not include all of their usage".into());
    } else if incomplete {
        warnings.push(
            "some processes were never reaped by their parent (for example because it ignores SIGCHLD); \
             IO, page fault and context switch totals are lower bounds"
                .into(),
        );
    }
    let reaped_quality = if incomplete { Estimated } else { Exact };
    let reaped_source = |name: &'static str| -> Cow<'static, str> {
        if incomplete { format!("{name}, lower bound").into() } else { name.into() }
    };
    let (io_source, usage_source) = (reaped_source(from.io), reaped_source(from.usage));
    let coarse = c.left_running || c.cpu_approximate || (c.cpu_us.is_none() && incomplete);
    let cpu_quality = if coarse { Estimated } else { Exact };
    let cpu_source = from.cpu.map_or(usage_source.clone(), Cow::from);

    let mut out = Vec::with_capacity(m::ALL.len());
    let cpu_cores = cpu_us as f64 * 1e3 / span_ns as f64;
    out.push(Metric::new(m::TIME_WALL, wall_ns as f64, Exact, "monotonic clock"));
    let spawn = input.started.after_spawn_ns.saturating_sub(start);
    out.push(Metric::new(m::TIME_SPAWN, spawn as f64, Exact, "monotonic clock"));
    out.push(Metric::new(m::CPU_TOTAL, cpu_us as f64 * 1e3, cpu_quality, cpu_source.clone()));
    const NO_SPLIT: &str = "too little CPU time to tell user and system time apart";
    let mut split = |def, us: Option<u64>| {
        let ns = us.map(|v| v as f64 * 1e3);
        out.push(Metric::from_option(def, ns, Estimated, cpu_source.clone(), NO_SPLIT));
    };
    split(m::CPU_USER, c.cpu_split_us.map(|s| s.0));
    split(m::CPU_SYSTEM, c.cpu_split_us.map(|s| s.1));
    out.push(Metric::new(m::CPU_AVG_CORES, cpu_cores, cpu_quality, "CPU time / wall time"));
    let machine = cpu_cores * 100.0 / input.online_cpus.max(1) as f64;
    out.push(Metric::new(m::CPU_AVG_MACHINE, machine, cpu_quality, "CPU time / wall time / CPUs"));

    // ---- CPU rates ----
    let mut cpu = Vec::with_capacity(samples.len() + 2);
    cpu.push((start, 0.0));
    cpu.extend(samples.iter().map(|s| (s.t_ns, s.cpu_us as f64 / 1e6)));
    if cpu.last().is_some_and(|l| l.0 < end) {
        let last = cpu[cpu.len() - 1].1;
        cpu.push((end, (cpu_us as f64 / 1e6).max(last)));
    }
    let rate_source = from.cpu_rate;
    let limit = input.online_cpus.max(1) as f64;
    let peak = peak_rate(&cpu, RATE_WINDOW_NS).map(|p| p.min(limit));
    out.push(Metric::from_option(m::CPU_PEAK_CORES, peak, Sampled, rate_source, NO_WINDOW));
    let mut windows = window_rates(&cpu, RATE_WINDOW_NS);
    for (def, q) in [(m::CPU_P50, 0.50), (m::CPU_P95, 0.95), (m::CPU_P99, 0.99)] {
        let v = weighted_percentile(&mut windows, q).map(|p| p.min(limit));
        out.push(Metric::from_option(def, v, Sampled, rate_source, NO_WINDOW));
    }

    // ---- memory ----
    let final_value = |def: &'static Def, v: Option<u64>, source: &'static str| {
        Metric::from_option(def, v.map(|v| v as f64), Exact, source, from.no_tree_counter)
    };
    out.push(final_value(m::MEM_CGROUP_PEAK, c.mem_peak, from.mem_peak));
    out.push(final_value(m::MEM_SWAP_PEAK, c.swap_peak, from.swap_peak));
    let have_slow = !slow.is_empty();
    let rss_source = from.rss;
    let rss: Vec<_> = slow.iter().map(|s| (s.t_ns, s.rss as f64)).collect();
    let sampled = |def, v: Option<f64>, source: &'static str| Metric::from_option(def, v, Sampled, source, NO_SAMPLES);
    out.push(sampled(m::RSS_TREE_PEAK, have_slow.then_some(input.sampler.rss_peak as f64), rss_source));
    out.push(sampled(m::RSS_TREE_AVG, time_weighted_mean(&rss), rss_source));
    out.push(sampled(m::RSS_TREE_P95, weighted_percentile(&mut level_weights(&rss), 0.95), rss_source));
    out.push(if c.usage.maxrss > c.rss_floor {
        let quality = if c.maxrss_partial { Estimated } else { reaped_quality };
        Metric::new(m::RSS_PROCESS_PEAK, c.usage.maxrss as f64, quality, from.process_peak)
    } else if input.sampler.rss_max_peak > 0 {
        // ru_maxrss starts at the size of the process that launched the target, so it
        // says nothing about smaller programs.
        Metric::new(m::RSS_PROCESS_PEAK, input.sampler.rss_max_peak as f64, Sampled, rss_source)
    } else {
        Metric::new(m::RSS_PROCESS_PEAK, c.rss_floor as f64, Estimated, format!("{}, upper bound", from.process_peak))
    });

    // ---- tasks ----
    let task_source = from.tasks;
    out.push(match c.tasks_peak {
        Some(v) => Metric::new(m::TASKS_PEAK, v as f64, Exact, from.tasks_peak),
        None => sampled(m::TASKS_PEAK, have_slow.then_some(f64::from(input.sampler.tasks_peak)), task_source),
    });
    let level = |s: &[&Sample], f: fn(&Sample) -> u32| {
        time_weighted_mean(&s.iter().map(|x| (x.t_ns, f64::from(f(x)))).collect::<Vec<_>>())
    };
    out.push(sampled(m::TASKS_AVG, level(&samples, |s| s.tasks), task_source));
    let proc_source = from.procs;
    out.push(sampled(m::PROCS_PEAK, have_slow.then_some(f64::from(input.sampler.procs_peak)), proc_source));
    out.push(sampled(m::PROCS_AVG, level(&slow, |s| s.procs), proc_source));

    // ---- IO ----
    let syscalls = c.io.syscalls;
    let mut total = |def, v: Option<f64>, quality, source: Cow<'static, str>| {
        out.push(Metric::from_option(def, v, quality, source, from.no_event_counter));
    };
    total(m::IO_RCHAR, syscalls.map(|io| io.rchar as f64), reaped_quality, io_source.clone());
    total(m::IO_WCHAR, syscalls.map(|io| io.wchar as f64), reaped_quality, io_source.clone());
    total(m::IO_SYSCR, syscalls.map(|io| io.syscr as f64), reaped_quality, io_source.clone());
    total(m::IO_SYSCW, syscalls.map(|io| io.syscw as f64), reaped_quality, io_source);
    let (storage_quality, storage_source) = if c.storage_sampled {
        (Estimated, format!("{}, lower bound", from.storage).into())
    } else {
        (reaped_quality, reaped_source(from.storage))
    };
    total(m::IO_READ_BYTES, c.io.read_bytes.map(|v| v as f64), storage_quality, storage_source.clone());
    total(m::IO_WRITE_BYTES, c.io.write_bytes.map(|v| v as f64), storage_quality, storage_source);
    let per_second = |v: u64| v as f64 * 1e9 / span_ns as f64;
    let average = "syscall bytes / wall time";
    total(m::IO_READ_AVG, syscalls.map(|io| per_second(io.rchar)), reaped_quality, average.into());
    total(m::IO_WRITE_AVG, syscalls.map(|io| per_second(io.wchar)), reaped_quality, average.into());
    for (def, get, last) in [
        (m::IO_READ_PEAK, (|s| s.rchar) as fn(&Sample) -> Option<u64>, syscalls.map(|io| io.rchar)),
        (m::IO_WRITE_PEAK, |s| s.wchar, syscalls.map(|io| io.wchar)),
    ] {
        let Some(last) = last else {
            out.push(Metric::missing(def, from.no_event_counter));
            continue;
        };
        let mut p = vec![(start, 0.0)];
        p.extend(slow.iter().filter_map(|s| Some((s.t_ns, get(s)? as f64))));
        let sofar = p[p.len() - 1];
        if sofar.0 < end {
            p.push((end, (last as f64).max(sofar.1)));
        }
        let v = peak_rate(&p, RATE_WINDOW_NS);
        out.push(Metric::from_option(def, v, Estimated, format!("{}, 100 ms windows", from.io), NO_WINDOW));
    }

    // ---- events ----
    let mut total = |def, v: Option<u64>| {
        let v = v.map(|v| v as f64);
        out.push(Metric::from_option(def, v, reaped_quality, usage_source.clone(), from.no_event_counter));
    };
    let all_faults = c.usage.majflt.is_none().then_some(c.usage.minflt);
    total(m::FAULTS_TOTAL, all_faults.or(c.usage.majflt.map(|major| major + c.usage.minflt)));
    total(m::FAULTS_MINOR, c.usage.majflt.map(|_| c.usage.minflt));
    total(m::FAULTS_MAJOR, c.usage.majflt);
    total(m::CTXSW_VOL, c.usage.nvcsw);
    total(m::CTXSW_INVOL, c.usage.nivcsw);
    out.push(final_value(m::OOM_KILLS, c.oom_kills, from.oom));
    if c.oom_kills.is_some_and(|n| n > 0) {
        warnings.push("the kernel killed processes of this run because memory ran out".into());
    }

    // ---- measurement quality ----
    let s = input.sampler;
    out.push(Metric::new(m::SAMPLING_COUNT, s.ticks as f64, Exact, "sampler"));
    out.push(Metric::new(m::SAMPLING_REQUESTED, s.interval_ns as f64, Exact, "settings"));
    let achieved = match (samples.first(), samples.last()) {
        (Some(a), Some(b)) if samples.len() > 1 => {
            Some((b.t_ns - a.t_ns) as f64 / (samples.len() - 1) as f64 / s.stride.max(1) as f64)
        }
        _ => None,
    };
    out.push(Metric::from_option(m::SAMPLING_ACHIEVED, achieved, Exact, "sampler", "fewer than two samples"));
    let mut quantile = |def, f: fn(&Sample) -> u32, q| {
        let mut v: Vec<_> = samples.iter().map(|s| (f64::from(f(s)), 1.0)).collect();
        out.push(Metric::from_option(def, weighted_percentile(&mut v, q), Exact, "sampler", NO_SAMPLES));
    };
    quantile(m::SAMPLING_LATE_P99, |s| s.late_ns, 0.99);
    quantile(m::PROFILER_COST_P50, |s| s.cost_ns, 0.50);
    quantile(m::PROFILER_COST_P99, |s| s.cost_ns, 0.99);
    out.push(Metric::new(m::SAMPLING_LATE_MAX, s.late_max_ns as f64, Exact, "sampler"));
    out.push(Metric::new(m::SAMPLING_MISSED, s.missed as f64, Exact, "sampler"));
    out.push(Metric::new(m::PROFILER_CPU, input.profiler_cpu_ns as f64, Exact, "process CPU clock"));
    let own = input.profiler_cpu_ns as f64 * 100.0 / span_ns as f64;
    out.push(Metric::new(m::PROFILER_CPU_PCT, own, Exact, "process CPU clock"));
    out.push(Metric::new(m::PROFILER_RSS, input.profiler_rss as f64, Exact, from.own_peak));

    let expected = s.ticks + s.missed;
    if s.missed >= 5 && s.missed * 20 > expected {
        warnings.push(format!(
            "{} of {expected} ticks were missed because the machine was busy; peaks and percentiles are less reliable",
            s.missed
        ));
    }
    if slow.len() < SLOW_ENOUGH && span_ns > SLOW_EXPECTED_NS {
        warnings.push(format!(
            "RSS and process counts come from only {} sample(s); their peaks and averages are rough",
            slow.len()
        ));
    }
    if s.errors > 0 {
        warnings.push(format!("{} samples could not be read and were skipped", s.errors));
    }
    if s.stride > 1 {
        warnings.push(format!("long run: only one in {} samples was stored; totals are not affected", s.stride));
    }
    out.sort_by_key(|x| m::ALL.iter().position(|d| *d == x.def));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{IoTotals, SyscallIo, Usage};

    fn summary(c: &FinalCounters, samples: &[Sample], exit_ns: u64) -> (Vec<Metric>, Vec<String>) {
        let mut warnings = Vec::new();
        let sampler = SamplerStats {
            interval_ns: 10_000_000,
            ticks: samples.len() as u64,
            stride: 1,
            rss_peak: samples.iter().map(|s| s.rss).max().unwrap_or(0),
            ..Default::default()
        };
        let input = Inputs {
            sources: Sources::CGROUP,
            started: Started { before_spawn_ns: 0, after_spawn_ns: 500_000 },
            exit_ns,
            policy: OrphanPolicy::Kill,
            counters: c,
            samples,
            sampler: &sampler,
            online_cpus: 4,
            profiler_cpu_ns: 0,
            profiler_rss: 0,
        };
        (summarize(&input, &mut warnings), warnings)
    }

    fn get<'a>(metrics: &'a [Metric], def: &Def) -> &'a Metric {
        metrics.iter().find(|x| x.def == def).unwrap()
    }

    fn counters(cpu_us: u64, reaped_us: u64) -> FinalCounters {
        FinalCounters {
            cpu_us: Some(cpu_us),
            usage: Usage { user_us: reaped_us, ..Default::default() },
            io: IoTotals {
                syscalls: Some(SyscallIo { wchar: 100, ..Default::default() }),
                read_bytes: Some(200),
                write_bytes: Some(300),
            },
            ..Default::default()
        }
    }

    #[test]
    fn every_metric_is_reported_once_even_without_samples() {
        let (metrics, _) = summary(&counters(1_000, 1_000), &[], 2_000_000);
        let ids: Vec<_> = metrics.iter().map(|x| x.def.id).collect();
        assert_eq!(ids, m::ALL.iter().map(|d| d.id).collect::<Vec<_>>());
        assert_eq!(get(&metrics, m::RSS_TREE_PEAK).value(), None);
        assert_eq!(get(&metrics, m::CPU_PEAK_CORES).source, NO_WINDOW);
        assert_eq!(get(&metrics, m::CPU_TOTAL).quality, Quality::Exact);
    }

    #[test]
    fn average_cpu_is_total_over_wall() {
        let (metrics, _) = summary(&counters(3_000_000, 3_000_000), &[], 2_000_000_000);
        assert_eq!(get(&metrics, m::CPU_AVG_CORES).value(), Some(1.5));
        assert_eq!(get(&metrics, m::CPU_AVG_MACHINE).value(), Some(37.5));
    }

    #[test]
    fn missing_syscall_counters_are_not_zero() {
        let mut c = counters(1_000, 1_000);
        c.io.syscalls = None;
        c.storage_sampled = true;
        let (metrics, _) = summary(&c, &[], 200_000_000);
        for def in [m::IO_RCHAR, m::IO_SYSCW, m::IO_READ_AVG, m::IO_WRITE_PEAK] {
            assert_eq!(get(&metrics, def).value(), None, "{}", def.id);
        }
        assert_eq!(get(&metrics, m::IO_WRITE_BYTES).quality, Quality::Estimated);
        assert_eq!(get(&metrics, m::CPU_TOTAL).quality, Quality::Exact);
    }

    #[test]
    fn known_gaps_in_the_usage_make_it_a_lower_bound() {
        let mut c = counters(1_000, 1_000);
        c.usage_partial = true;
        let (metrics, warnings) = summary(&c, &[], 200_000_000);
        assert_eq!(get(&metrics, m::FAULTS_TOTAL).quality, Quality::Estimated);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn unreaped_children_downgrade_io_but_not_cpu() {
        let (metrics, warnings) = summary(&counters(102_225, 1_609), &[], 200_000_000);
        assert_eq!(get(&metrics, m::IO_WCHAR).quality, Quality::Estimated);
        assert_eq!(get(&metrics, m::CPU_TOTAL).quality, Quality::Exact);
        assert!(warnings.iter().any(|w| w.contains("SIGCHLD")));
    }
}
