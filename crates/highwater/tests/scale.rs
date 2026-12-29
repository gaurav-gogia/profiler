//! Large stores. The limits are far above what was measured, so that a slow machine passes, but
//! an algorithm that takes quadratic time does not.
#[allow(dead_code)]
mod common;
use common::Lab;
use highwater::metrics::{self as m, Metric, Quality};
use highwater::platform::{Exit, Sample};
use highwater::record::RunRecord;
use highwater::store::Store;
use std::time::{Duration, Instant};

const RUNS: u64 = 10_000;
/// Runs stored one by one. The others are copies, because storing each on its own takes minutes.
const ORIGINALS: u64 = 100;
const LABELS: u64 = 5;
/// The most that the sampler keeps.
const SAMPLES: u64 = 131_072;

fn run(i: u64) -> RunRecord {
    let noise = (i * 7919 % 1000) as f64 / 1000.0;
    let value = |k: usize| (1.0 + (i % LABELS) as f64 / 10.0 + noise / 20.0) * 1e6 * (k + 1) as f64;
    RunRecord {
        label: Some(format!("label {}", i % LABELS)),
        program: "/bin/tool".into(),
        args: vec!["--level".into(), (i % LABELS).to_string()],
        started_at: format!("2026-12-29T10:{:02}:{:02}Z", i / 60, i % 60),
        backend: "job".into(),
        interval_ns: 10_000_000,
        tool_version: "0.2.0".into(),
        exit: Some(Exit::Code(0)),
        metrics: m::ALL.iter().enumerate().map(|(k, d)| Metric::new(d, value(k), Quality::Exact, "test")).collect(),
        ..Default::default()
    }
}

#[track_caller]
fn timed(lab: &Lab, args: &[&str], limit: Duration) -> String {
    let start = Instant::now();
    let text = lab.call(args);
    let took = start.elapsed();
    println!("{:>6} ms, {:>9} bytes  {}", took.as_millis(), text.len(), args.join(" "));
    assert!(took < limit, "{args:?} took {took:?}");
    text
}

/// 5 labels with 2000 runs each, and 500 commands with 20 runs each.
fn fill(lab: &Lab) {
    let path = lab.path("highwater.db");
    let mut store = Store::create_or_open(&path).unwrap();
    for i in 0..ORIGINALS {
        store.insert(&mut run(i)).unwrap();
    }
    drop(store);
    let copies = RUNS / ORIGINALS - 1;
    let numbers = format!("WITH RECURSIVE copy (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM copy WHERE n < {copies})");
    let same = "group_id, warmup, label, started_at, program, cwd, env_names, backend, interval_ns, exit, timed_out,
                partial, tool_version, host_id";
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(&format!(
            "BEGIN;
             CREATE TEMP TABLE old AS SELECT * FROM runs;
             CREATE TEMP TABLE measured AS SELECT * FROM metrics;
             {numbers} INSERT INTO runs (id, args, {same})
                 SELECT id + n * {ORIGINALS}, json_array('--level', (n * {LABELS} + id % {LABELS}) || ''), {same} FROM old, copy;
             {numbers} INSERT INTO metrics (run_id, metric_id, value, unit, quality, source)
                 SELECT run_id + n * {ORIGINALS}, metric_id, value * (1 + n % 7 / 100.0), unit, quality, source
                 FROM measured, copy;
             COMMIT;"
        ))
        .unwrap();
}

#[test]
fn ten_thousand_runs_stay_usable() {
    let lab = Lab::new();
    fill(&lab);
    // Up to 35 s on 16 processors. The statistics use all of them.
    let limit = Duration::from_secs(240);
    assert_eq!(timed(&lab, &["list"], limit).lines().count() as u64, RUNS + 1);
    assert!(timed(&lab, &["list", "--by", "label"], limit).contains("2000"));
    let few = ["--by", "label", "--baseline", "label 0"];
    let text = timed(&lab, &[&["compare", "--metric", "time.wall"], &few[..]].concat(), limit);
    assert!(text.contains("(2000 runs)"), "{text}");
    let many = ["--by", "command", "--baseline", "tool --level 7"];
    for (format, file, by) in [("csv", "out.csv", &few), ("json", "out.json", &few), ("xlsx", "out.xlsx", &many)] {
        timed(&lab, &[&["export", "-f", format, "-o", file], &by[..]].concat(), limit);
        println!("{:>18} bytes in {file}", std::fs::metadata(lab.path(file)).unwrap().len());
    }
    for (file, by) in [("few.html", &few), ("many.html", &many)] {
        timed(&lab, &[&["report", "-o", file], &by[..]].concat(), limit);
        let size = std::fs::metadata(lab.path(file)).unwrap().len();
        println!("{size:>18} bytes in {file}");
        assert!(size < 10_000_000, "a browser must be able to show {file} with {size} bytes");
    }
    assert_eq!(common::cells(&lab.path("out.xlsx"), "Runs").len() as u64, RUNS + 1);
    let groups: std::collections::BTreeSet<_> =
        common::cells(&lab.path("out.xlsx"), "Summary").iter().map(|row| row[0].to_string()).collect();
    assert_eq!(groups.len(), 501, "500 commands and the header");
}

#[test]
fn the_longest_time_series_can_be_exported() {
    let lab = Lab::new();
    let mut store = Store::create_or_open(&lab.path("highwater.db")).unwrap();
    let peak = SAMPLES / 3;
    let sample = |i: u64| Sample {
        t_ns: i * 10_000_000,
        cpu_us: i * 9_000,
        mem: 1_000_000,
        tasks: 4,
        has_slow: true,
        procs: 2,
        rss: if i == peak { 9_000_000 } else { 2_000_000 },
        rchar: Some(i * 1000),
        wchar: Some(i * 500),
        ..Default::default()
    };
    store.insert(&mut RunRecord { samples: (0..SAMPLES).map(sample).collect(), ..run(0) }).unwrap();
    drop(store);

    let limit = Duration::from_secs(60);
    timed(&lab, &["show", "1"], limit);
    let csv = timed(&lab, &["export", "-f", "csv", "--table", "samples"], limit);
    assert_eq!(csv.lines().count() as u64, SAMPLES + 1);
    timed(&lab, &["export", "-f", "xlsx", "--samples", "-o", "out.xlsx"], limit);
    let rows = common::cells(&lab.path("out.xlsx"), "Samples");
    assert!(rows.len() <= 7 * 2000 + 1, "{}", rows.len());
    let largest = rows[1..].iter().filter(|r| r[1] == *"RSS, tree").map(|r| r[4].to_string()).max();
    assert!(largest.unwrap().starts_with("8.58"), "the peak of one sample must survive");
    let checks = common::cells(&lab.path("out.xlsx"), "Checks").concat();
    assert!(checks.iter().any(|c| c.to_string().contains("time series were shortened")));

    let html = timed(&lab, &["report"], limit);
    assert!(html.contains("RSS, tree over time") && html.len() < 1_000_000, "{} bytes", html.len());
}
