//! Compares reported values with workloads of known usage.
#![cfg(target_os = "linux")]
#[allow(dead_code)]
mod common;
use common::run;

const MS: f64 = 1e6;
const MIB: f64 = 1024.0 * 1024.0;

fn both(check: impl Fn(&str)) {
    ["cgroup", "proc"].into_iter().for_each(check);
}

#[test]
fn cpu_time_within_one_percent() {
    both(|b| {
        for (threads, ms) in [("1", "1000"), ("4", "300")] {
            // The workload reports what it used, which is more than asked for on a busy machine.
            let file = tempfile::NamedTempFile::new().unwrap();
            let r = run(&["--backend", b, "--stdout", file.path().to_str().unwrap()], &["cpu", threads, ms]);
            let truth: f64 = std::fs::read_to_string(file.path()).unwrap().trim().parse().unwrap();
            // Starting and ending the process also costs a little.
            r.assert_near("cpu.total", truth, truth * 0.01 + 3.0 * MS);
            assert_eq!(r.quality("cpu.total"), "exact", "{b}");
        }
    });
}

#[test]
fn one_busy_thread_never_looks_like_more() {
    let r = run(&["--backend", "cgroup", "--interval", "5ms"], &["cpu", "1", "1000"]);
    let peak = r.value("cpu.peak_cores");
    // A window can start just before a scheduler tick (up to 10 ms) and end just after one.
    assert!((0.5..=1.1).contains(&peak), "peak {peak}");
}

#[test]
fn io_totals_are_exact_to_the_byte() {
    both(|b| {
        let base = run(&["--backend", b], &["io", "0", "0"]);
        let r = run(&["--backend", b], &["io", "1234567", "7654321"]);
        assert_eq!(r.value("io.wchar"), 1_234_567.0, "{b}");
        assert_eq!(base.value("io.wchar"), 0.0, "{b}");
        // The loader reads the same number of bytes every time.
        assert_eq!(r.value("io.rchar") - base.value("io.rchar"), 7_654_321.0, "{b}");
        assert_eq!(r.value("io.syscw"), 1.0, "{b}");
        assert_eq!(r.quality("io.wchar"), "exact");
    });
}

#[test]
fn whole_tree_is_counted() {
    both(|b| {
        // 1 + 3 + 6 processes.
        let r = run(&["--backend", b], &["tree", "3", "2"]);
        assert_eq!(r.value("io.wchar"), 1_000_000.0, "{b}");
        // 200 ms is the least the ten processes can use. Forking and exiting add to it.
        r.assert_near("cpu.total", 225.0 * MS, 25.0 * MS);
    });
    let r = run(&["--backend", "cgroup"], &["tree", "3", "2"]);
    assert_eq!(r.value("tasks.peak"), 10.0);
    assert_eq!(r.quality("tasks.peak"), "exact");
}

#[test]
fn processes_shorter_than_the_interval_are_counted() {
    both(|b| {
        let r = run(&["--backend", b, "--interval", "100ms"], &["short-lived", "50"]);
        assert_eq!(r.value("io.wchar"), 5_000_000.0, "{b}");
    });
}

#[test]
fn awaited_orphans_are_counted() {
    both(|b| {
        let r = run(&["--backend", b, "--orphans", "wait"], &["orphans", "2"]);
        assert_eq!(r.value("io.wchar"), 200_000.0, "{b}");
        r.assert_near("cpu.total", 100.0 * MS, 10.0 * MS);
    });
}

#[test]
fn ignored_sigchld_is_detected() {
    let r = run(&["--backend", "cgroup"], &["sigign", "2"]);
    r.assert_near("cpu.total", 100.0 * MS, 10.0 * MS);
    assert_eq!(r.quality("cpu.total"), "exact");
    assert_eq!(r.quality("io.wchar"), "estimated");
    assert!(r.json["warnings"].to_string().contains("SIGCHLD"), "{}", r.json["warnings"]);
}

#[test]
fn memory_peak_catches_a_spike_shorter_than_the_interval() {
    let r = run(&["--backend", "cgroup", "--interval", "1s"], &["spike", "100", "20"]);
    r.assert_near("mem.cgroup_peak", 101.0 * MIB, 3.0 * MIB);
    r.assert_near("rss.process_peak", 101.0 * MIB, 4.0 * MIB);
    assert_eq!(r.quality("mem.cgroup_peak"), "exact");
}

#[test]
fn sampled_rss_and_threads() {
    both(|b| {
        let r = run(&["--backend", b], &["spike", "100", "200"]);
        r.assert_near("rss.tree_peak", 102.0 * MIB, 4.0 * MIB);
        // 100 MiB held for roughly 200 of 500 ms.
        let avg = r.value("rss.tree_avg") / MIB;
        assert!((30.0..60.0).contains(&avg), "{b}: average {avg} MiB");
        let r = run(&["--backend", b], &["threads", "7", "300"]);
        assert_eq!(r.value("tasks.peak"), 8.0, "{b}");
        assert_eq!(r.value("procs.peak"), 1.0, "{b}");
    });
}

#[test]
fn wall_time_does_not_depend_on_the_interval() {
    let r = run(&["--interval", "2s"], &["sleep", "250"]);
    r.assert_near("time.wall", 253.0 * MS, 20.0 * MS);
}

#[test]
fn a_process_that_ends_before_the_first_sample_still_gets_totals() {
    both(|b| {
        let r = run(&["--backend", b, "--interval", "1s"], &["exit", "0"]);
        assert_eq!(r.code, 0);
        assert_eq!(r.quality("rss.tree_peak"), "unavailable", "{b}");
        assert!(r.metric("rss.tree_peak")["value"].is_null());
        assert!(r.value("cpu.total") > 0.0);
        assert!(r.value("time.wall") > 0.0);
    });
}
