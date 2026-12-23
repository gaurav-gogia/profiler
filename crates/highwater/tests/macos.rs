//! Accuracy and behavior of the macOS backend.
#![cfg(target_os = "macos")]
#[allow(dead_code)]
mod common;
use common::{binary, finish, highwater, run};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MS: f64 = 1e6;
const MIB: f64 = 1024.0 * 1024.0;
/// Milliseconds that the parent of an orphan lives, so that a busy machine sees it too.
const LINGER: &str = "100";

fn alive(workload: &str) -> bool {
    Command::new("pgrep").args(["-f", workload]).output().unwrap().status.success()
}

#[test]
fn cpu_time_is_close_to_the_truth() {
    for (threads, ms) in [("1", "1000"), ("3", "300")] {
        let file = tempfile::NamedTempFile::new().unwrap();
        let r = run(&["--stdout", file.path().to_str().unwrap()], &["cpu", threads, ms]);
        let truth: f64 = std::fs::read_to_string(file.path()).unwrap().trim().parse().unwrap();
        // Starting and ending the process also costs a little.
        r.assert_near("cpu.total", truth, truth * 0.02 + 10.0 * MS);
        assert_eq!((&r.json["backend"], r.quality("cpu.total")), (&"libproc".into(), "exact"));
    }
}

#[test]
fn sampled_cpu_time_has_the_right_unit() {
    // The kernel reports ticks. Taking them for nanoseconds is wrong by a factor of 42 on Apple silicon.
    let r = run(&[], &["cpu", "1", "1000"]);
    let peak = r.value("cpu.peak_cores");
    assert!((0.7..=1.15).contains(&peak), "peak {peak}");
}

#[test]
fn reaped_descendants_are_counted_exactly() {
    // 200 ms is the least the ten processes can use. Forking and exiting add to it.
    let r = run(&[], &["tree", "3", "2"]);
    r.assert_near("cpu.total", 240.0 * MS, 41.0 * MS);
    assert_eq!(r.quality("cpu.total"), "exact");
    let processes = r.value("procs.peak");
    assert!((2.0..=10.0).contains(&processes), "{processes} processes");
}

#[test]
fn orphans_are_sampled_and_say_so() {
    let r = run(&["--orphans", "wait"], &["orphans", "2", LINGER]);
    r.assert_near("cpu.total", 105.0 * MS, 30.0 * MS);
    assert_eq!(r.quality("cpu.total"), "estimated");
    assert!(r.json["warnings"].to_string().contains("never reaped"), "{}", r.json["warnings"]);
}

#[test]
fn ignored_sigchld_counts_children_once() {
    // `wait4` leaves these children out, and the samples count them twice.
    let r = run(&[], &["sigign", "2"]);
    r.assert_near("cpu.total", 105.0 * MS, 30.0 * MS);
    assert_eq!(r.quality("cpu.total"), "estimated");
    assert!(r.json["warnings"].to_string().contains("ignores SIGCHLD"), "{}", r.json["warnings"]);
}

#[test]
fn children_that_are_never_reaped_still_count() {
    // The kernel reaps them on behalf of the exiting parent, before it saves the usage of the parent.
    let r = run(&[], &["zombies", "2"]);
    r.assert_near("cpu.total", 105.0 * MS, 30.0 * MS);
    assert_eq!(r.quality("cpu.total"), "exact");
}

#[test]
fn memory_and_threads() {
    let r = run(&[], &["spike", "100", "200"]);
    r.assert_near("rss.tree_peak", 102.0 * MIB, 6.0 * MIB);
    let r = run(&["--interval", "1s"], &["spike", "100", "20"]);
    r.assert_near("rss.process_peak", 102.0 * MIB, 6.0 * MIB);
    assert_eq!(r.quality("rss.process_peak"), "exact");
    let small = run(&[], &["sleep", "100"]).value("rss.process_peak");
    assert!(small < 10.0 * MIB, "a small program must not inherit the size of the profiler: {small}");
    let r = run(&[], &["threads", "7", "300"]);
    assert_eq!((r.value("tasks.peak"), r.value("procs.peak")), (8.0, 1.0));
}

#[test]
fn storage_io_is_estimated_and_syscall_io_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let r = run(&[], &["disk", "20", dir.path().join("file").to_str().unwrap()]);
    let written = r.value("io.write_bytes");
    assert!((20.0 * MIB..30.0 * MIB).contains(&written), "{written}");
    assert_eq!(r.quality("io.write_bytes"), "estimated");
    assert_eq!(r.quality("io.wchar"), "unavailable");
    assert!(r.metric("io.wchar")["value"].is_null());
}

#[test]
fn a_process_that_ends_before_the_first_sample_still_gets_totals() {
    let r = run(&["--interval", "1s"], &["exit", "0"]);
    assert_eq!((r.code, r.quality("rss.tree_peak")), (0, "unavailable"));
    assert!(r.value("cpu.total") > 0.0 && r.value("time.wall") > 0.0);
}

#[test]
fn an_exit_is_noticed_at_once_whatever_the_interval() {
    // macOS may delay the timers of low-priority programs by up to 100 ms to save power
    // (`timer_call.c`), so the program measures how long it really slept.
    // The best of several runs shows a delay of ours, but not one caused by other programs.
    let extra = (0..5).map(|_| {
        let file = tempfile::NamedTempFile::new().unwrap();
        let r = run(&["--interval", "2s", "--stdout", file.path().to_str().unwrap()], &["nap", "250"]);
        let slept: f64 = std::fs::read_to_string(file.path()).unwrap().trim().parse().unwrap();
        r.value("time.wall") - slept
    });
    let extra: Vec<f64> = extra.collect();
    let least = extra.iter().copied().fold(f64::INFINITY, f64::min);
    assert!((0.0..40.0 * MS).contains(&least), "wall time beyond the sleep: {extra:?} ns");
}

#[test]
fn exit_codes_and_launch_failures() {
    assert_eq!(run(&[], &["exit", "0"]).code, 0);
    assert_eq!(run(&[], &["exit", "42"]).code, 42);
    let r = run(&[], &["signal", "9"]);
    assert_eq!((r.code, &r.json["exit"]["signal"]), (137, &9.into()));
    let code = |program: &str| {
        Command::new(binary("highwater")).args(["run", "--no-store", "--", program]).output().unwrap().status.code()
    };
    assert_eq!(code("no-such-program-here"), Some(127));
    assert_eq!(code("/etc/passwd"), Some(126));
}

#[test]
fn timeout_escalates_to_kill() {
    let start = Instant::now();
    let r = run(&["--timeout", "200ms"], &["sleep", "20000"]);
    assert_eq!((r.code, &r.json["timed_out"], &r.json["exit"]["signal"]), (124, &true.into(), &15.into()));
    let r = run(&["--timeout", "200ms", "--kill-after", "200ms"], &["hang"]);
    assert_eq!((r.code, &r.json["exit"]["signal"]), (124, &9.into()));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn ctrl_c_gives_a_partial_result() {
    for (workload, signals, code) in [(&["sleep", "20001"][..], 1, 130), (&["hang"], 2, 137)] {
        let child = highwater(&["--stdout", "null", "--json", "-"], workload)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        for _ in 0..signals {
            std::thread::sleep(Duration::from_millis(600));
            // SAFETY: signals a process this test started and has not reaped.
            unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
        }
        let r = finish(child.wait_with_output().unwrap());
        assert_eq!((r.code, &r.json["partial"]), (code, &true.into()), "{workload:?}");
    }
}

#[test]
fn orphan_policies() {
    let start = Instant::now();
    run(&[], &["daemons", "3", "3001", LINGER]);
    assert!(start.elapsed() < Duration::from_secs(2), "kill must not wait");
    assert!(!alive("daemons 3 3001"), "orphans must be dead");
    // The orphans must not hold the pipe that this test reads to the end.
    let r = run(&["--orphans", "leave", "--stderr", "null"], &["daemons", "3", "3002", LINGER]);
    assert!(alive("daemons 3 3002"), "orphans must be left alone");
    assert!(r.json["warnings"].to_string().contains("still running"));
    let start = Instant::now();
    run(&["--orphans", "wait"], &["daemons", "1", "700", LINGER]);
    assert!(start.elapsed() >= Duration::from_millis(700));
}

#[test]
fn a_quick_daemon_is_stopped_or_reported() {
    // Its parent lives for a fraction of a millisecond, so finding it is a matter of luck.
    let r = run(&["--stdout", "null", "--stderr", "null"], &["daemons", "1", "3003"]);
    let warnings = r.json["warnings"].to_string();
    assert!(!alive("daemons 1 3003") || warnings.contains("lost their parent"), "{warnings}");
}

#[test]
fn the_target_sees_an_untouched_environment() {
    let plain = Command::new(binary("hw-workloads")).arg("fds").stdin(Stdio::null()).output().unwrap();
    let ours = highwater(&[], &["fds"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&ours.stdout), String::from_utf8_lossy(&plain.stdout));
}
