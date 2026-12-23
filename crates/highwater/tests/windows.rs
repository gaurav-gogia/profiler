//! The Windows backend against workloads of known usage, and its handling of the target.
#![cfg(windows)]
#[allow(dead_code)]
mod common;
use common::{binary, finish, highwater, run};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

const MS: f64 = 1e6;
const MIB: f64 = 1024.0 * 1024.0;

#[test]
fn cpu_time_within_one_percent() {
    for (threads, ms) in [("1", "1000"), ("4", "300")] {
        // The workload reports the CPU time it got, which is less than asked for on a busy machine.
        let file = tempfile::NamedTempFile::new().unwrap();
        let r = run(&["--stdout", file.path().to_str().unwrap()], &["cpu", threads, ms]);
        let truth: f64 = std::fs::read_to_string(file.path()).unwrap().trim().parse().unwrap();
        // Loading and ending the process costs a few ms more.
        let (got, extra) = (r.value("cpu.total"), 15.0 * MS);
        assert!(got > truth * 0.99 && got < truth * 1.01 + extra, "got {got}, used {truth}");
        assert_eq!(r.quality("cpu.total"), "exact");
    }
}

#[test]
fn one_busy_thread_never_looks_like_more() {
    let r = run(&["--interval", "5ms"], &["cpu", "1", "1000"]);
    let peak = r.value("cpu.peak_cores");
    assert!((0.3..=1.03).contains(&peak), "peak {peak}");
}

#[test]
fn io_totals_are_exact_to_the_byte() {
    let base = run(&[], &["io", "0", "0"]);
    let r = run(&[], &["io", "1234567", "7654321"]);
    assert_eq!(r.value("io.wchar"), 1_234_567.0);
    assert_eq!(r.value("io.rchar") - base.value("io.rchar"), 7_654_321.0);
    assert_eq!(r.quality("io.wchar"), "exact");
    assert_eq!(r.quality("io.write_bytes"), "unavailable");
}

#[test]
fn whole_tree_is_counted() {
    // 1 + 3 + 6 processes.
    let r = run(&[], &["tree", "3", "2"]);
    assert_eq!(r.value("io.wchar"), 1_000_000.0);
    assert_eq!(r.quality("cpu.total"), "exact", "{}", r.json["warnings"]);
    let r = run(&["--interval", "100ms"], &["short-lived", "50"]);
    assert_eq!(r.value("io.wchar"), 5_000_000.0);
    assert_eq!(r.quality("cpu.total"), "exact", "every process must be tracked: {}", r.json["warnings"]);
}

#[test]
fn memory_and_threads() {
    let r = run(&["--interval", "1s"], &["spike", "100", "20"]);
    r.assert_near("rss.process_peak", 103.0 * MIB, 5.0 * MIB);
    r.assert_near("mem.cgroup_peak", 101.0 * MIB, 3.0 * MIB);
    assert_eq!(r.quality("rss.process_peak"), "exact");
    let r = run(&[], &["spike", "100", "200"]);
    r.assert_near("rss.tree_peak", 103.0 * MIB, 5.0 * MIB);
    let r = run(&[], &["threads", "7", "400"]);
    // Windows adds loader threads of its own for a moment.
    let tasks = r.value("tasks.peak");
    assert!((8.0..=13.0).contains(&tasks), "{tasks} threads");
    assert_eq!(r.value("procs.peak"), 1.0);
}

#[test]
fn a_process_that_ends_before_the_first_sample_still_gets_totals() {
    let r = run(&["--interval", "1s"], &["exit", "0"]);
    assert_eq!((r.code, r.quality("rss.tree_peak")), (0, "unavailable"));
    assert!(r.value("cpu.total") > 0.0 && r.value("time.wall") > 0.0);
    assert!(r.value("rss.process_peak") > 0.5 * MIB);
    // Too few steps of the coarse clock to divide the time.
    assert_eq!(r.quality("cpu.user"), "unavailable");
}

#[test]
fn exit_codes_pass_through() {
    for code in [0, 42, 256, 0xC000_0005u32] {
        assert_eq!(run(&[], &["exit", &code.to_string()]).code as u32, code);
    }
    let code = |args: &[&str]| {
        let out = Command::new(binary("highwater")).args(args).output().unwrap();
        (out.status.code().unwrap(), String::from_utf8(out.stderr).unwrap())
    };
    let (c, err) = code(&["run", "--no-store", "--", "no-such-program-here"]);
    assert!(c == 127 && err.contains("cannot find program"), "{c} {err}");
    let text = binary("hw-workloads").with_extension("d");
    std::fs::write(&text, "not a program").unwrap();
    assert_eq!(code(&["run", "--no-store", "--", text.to_str().unwrap()]).0, 126);
    assert_eq!(code(&["run"]).0, 2);
}

#[test]
fn timeout_kills_the_tree() {
    let start = Instant::now();
    let r = run(&["--timeout", "300ms"], &["hang"]);
    assert_eq!((r.code, &r.json["timed_out"]), (124, &true.into()));
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn orphan_policies() {
    let start = Instant::now();
    run(&[], &["daemons", "3", "5000"]);
    assert!(start.elapsed() < Duration::from_secs(3), "kill must not wait");
    let r = run(&["--orphans", "leave"], &["daemons", "1", "3000"]);
    assert_eq!(r.quality("io.wchar"), "estimated");
    assert!(r.json["warnings"].to_string().contains("still running"));
    let r = run(&["--orphans", "wait"], &["orphans", "2"]);
    assert_eq!(r.value("io.wchar"), 200_000.0);
}

#[test]
fn ctrl_break_gives_a_partial_result_and_a_second_one_kills() {
    // Ctrl-Break, because a test cannot send Ctrl-C to a single group of processes.
    for (workload, presses) in [(&["sleep", "20000"][..], 1), (&["hang"][..], 2)] {
        let child = highwater(&["--stdout", "null", "--json", "-"], workload)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .unwrap();
        for _ in 0..presses {
            std::thread::sleep(Duration::from_millis(800));
            // SAFETY: the group belongs to a process this test started and has not waited for.
            assert_ne!(unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) }, 0);
        }
        let r = finish(child.wait_with_output().unwrap());
        assert_eq!(r.json["partial"], true, "{workload:?}");
        assert_ne!(r.code, 0);
    }
}

#[test]
fn arguments_and_directory_reach_the_target() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(binary("highwater"))
        .args(["run", "--no-store", "-q", "--cwd", dir.path().to_str().unwrap(), "--env", "A=b=c", "--"])
        .args(["cmd", "/D", "/C", "cd & echo %A%"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let name = dir.path().file_name().unwrap().to_str().unwrap();
    assert!(text.contains(name) && text.contains("b=c"), "{text}");
}
