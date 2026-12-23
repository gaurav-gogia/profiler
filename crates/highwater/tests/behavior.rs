//! Exit codes, signals, timeouts, orphans and what the target can observe.
#![cfg(target_os = "linux")]
#[allow(dead_code)]
mod common;
use common::{binary, finish, highwater, run};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn both(check: impl Fn(&str)) {
    ["cgroup", "proc"].into_iter().for_each(check);
}

fn alive(workload: &str) -> bool {
    std::fs::read_dir("/proc").unwrap().flatten().any(|e| {
        std::fs::read(e.path().join("cmdline"))
            .is_ok_and(|c| String::from_utf8_lossy(&c).replace('\0', " ").contains(workload))
    })
}

#[test]
fn exit_codes_pass_through() {
    both(|b| {
        assert_eq!(run(&["--backend", b], &["exit", "0"]).code, 0);
        assert_eq!(run(&["--backend", b], &["exit", "42"]).code, 42);
        let r = run(&["--backend", b], &["signal", "9"]);
        assert_eq!((r.code, &r.json["exit"]["signal"]), (137, &9.into()));
    });
}

#[test]
fn launch_failures() {
    let code = |program: &str| {
        let out = Command::new(binary("highwater")).args(["run", "--no-store", "--", program]).output().unwrap();
        (out.status.code().unwrap(), String::from_utf8(out.stderr).unwrap())
    };
    let (c, err) = code("no-such-program-here");
    assert_eq!(c, 127);
    assert!(err.contains("cannot find program 'no-such-program-here'") && err.contains("hint:"), "{err}");
    assert_eq!(code("/etc/passwd").0, 126);
    assert_eq!(code("/tmp").0, 126);
}

#[test]
fn usage_errors() {
    let code = |args: &[&str]| Command::new(binary("highwater")).args(args).output().unwrap().status.code();
    assert_eq!(code(&["run"]), Some(2));
    assert_eq!(code(&["run", "--interval", "10", "--", "true"]), Some(2));
    assert_eq!(code(&["run", "--interval", "100us", "--", "true"]), Some(2));
    assert_eq!(code(&["run", "--json", "-", "--", "true"]), Some(2));
}

#[test]
fn timeout_escalates_to_kill() {
    both(|b| {
        let start = Instant::now();
        let r = run(&["--backend", b, "--timeout", "200ms"], &["sleep", "20000"]);
        assert_eq!((r.code, &r.json["timed_out"]), (124, &true.into()), "{b}");
        assert_eq!(r.json["exit"]["signal"], 15);
        let r = run(&["--backend", b, "--timeout", "200ms", "--kill-after", "200ms"], &["hang"]);
        assert_eq!((r.code, &r.json["exit"]["signal"]), (124, &9.into()), "{b}");
        assert!(start.elapsed() < Duration::from_secs(5));
    });
}

#[test]
fn ctrl_c_gives_a_partial_result() {
    both(|b| {
        let child = highwater(&["--backend", b, "--stdout", "null", "--json", "-"], &["sleep", "20001"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(600));
        // SAFETY: signals a process this test started and has not reaped.
        unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
        let r = finish(child.wait_with_output().unwrap());
        assert_eq!((r.code, &r.json["partial"]), (130, &true.into()), "{b}");
        assert!(r.value("sampling.count") > 10.0);
        assert!(r.stderr.contains("partial"), "{}", r.stderr);
    });
}

#[test]
fn a_second_ctrl_c_kills_a_stubborn_program() {
    both(|b| {
        let child = highwater(&["--backend", b, "--stdout", "null", "--json", "-"], &["hang"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        for _ in 0..2 {
            std::thread::sleep(Duration::from_millis(500));
            // SAFETY: as above.
            unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
        }
        let r = finish(child.wait_with_output().unwrap());
        assert_eq!((r.code, &r.json["partial"]), (137, &true.into()), "{b}");
    });
}

#[test]
fn orphan_policies() {
    for (b, ms) in [("cgroup", "3001"), ("proc", "3002")] {
        let workload = format!("daemons 3 {ms}");
        let start = Instant::now();
        run(&["--backend", b], &["daemons", "3", ms]);
        assert!(start.elapsed() < Duration::from_secs(2), "{b}: kill must not wait");
        assert!(!alive(&workload), "{b}: orphans must be dead");

        // The orphans must not hold the pipe that this test reads to the end.
        let r = run(&["--backend", b, "--orphans", "leave", "--stderr", "null"], &["daemons", "3", ms]);
        assert!(alive(&workload), "{b}: orphans must be left alone");
        assert_eq!(r.quality("io.wchar"), "estimated");
        assert!(r.json["warnings"].to_string().contains("still running"));
    }
    let start = Instant::now();
    run(&["--orphans", "wait"], &["daemons", "1", "700"]);
    assert!(start.elapsed() >= Duration::from_millis(700));
}

#[test]
fn the_target_sees_an_untouched_environment() {
    // Descriptors, limits, output and environment match an unprofiled run.
    let plain = Command::new(binary("hw-workloads")).arg("fds").stdin(Stdio::null()).output().unwrap();
    let env = |c: &mut Command| {
        let out = c.stdin(Stdio::null()).output().unwrap();
        let mut lines: Vec<_> = String::from_utf8(out.stdout).unwrap().lines().map(String::from).collect();
        lines.sort();
        lines
    };
    both(|b| {
        let ours = highwater(&["--backend", b], &["fds"]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ours.stdout), String::from_utf8_lossy(&plain.stdout), "{b}");
        let profiled = env(Command::new(binary("highwater")).args(["run", "--no-store", "--backend", b, "--", "env"]));
        assert_eq!(profiled, env(&mut Command::new("env")), "{b}");
        let ignored = "grep -E '^Sig(Ign|Blk|Cgt)' /proc/self/status";
        let ours = env(Command::new(binary("highwater")).args([
            "run",
            "--no-store",
            "--backend",
            b,
            "--",
            "sh",
            "-c",
            ignored,
        ]));
        assert_eq!(ours, env(Command::new("sh").args(["-c", ignored])), "{b}");
    });
}

#[test]
fn environment_and_directory_options() {
    let out = Command::new(binary("highwater"))
        .args([
            "run",
            "--no-store",
            "--cwd",
            "/usr",
            "--env-clear",
            "--env",
            "A=b=c",
            "--",
            "/bin/sh",
            "-c",
            "pwd; echo $A$HOME",
        ])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "/usr\nb=c\n");
}

#[test]
fn piped_output_has_no_escape_codes() {
    let out = highwater(&[], &["sleep", "150"]).output().unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.stdout.is_empty());
    assert!(err.contains("CPU time") && !err.contains('\x1b'), "{err}");
    let quiet = highwater(&["-q"], &["exit", "0"]).output().unwrap();
    assert!(quiet.stderr.is_empty(), "{}", String::from_utf8_lossy(&quiet.stderr));
}

#[test]
fn no_cgroup_is_left_behind() {
    let r = run(&["--backend", "cgroup"], &["tree", "2", "2"]);
    assert_eq!(r.json["backend"], "cgroup");
    // systemd removes the scope once the profiler has exited.
    let find = || {
        let out = Command::new("sh")
            .args(["-c", "find /sys/fs/cgroup -type d -name 'run-[0-9]*' -path '*highwater-*' 2>/dev/null | wc -l"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().parse::<u32>().unwrap()
    };
    // Other tests run at the same time, so wait for a moment without any run.
    let deadline = Instant::now() + Duration::from_secs(20);
    while find() > 0 {
        assert!(Instant::now() < deadline, "run cgroups remain");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Runs a shell command on a pseudo-terminal and returns everything written to it.
fn on_terminal(command: &str) -> String {
    let out = Command::new("script").args(["-qec", command, "/dev/null"]).stdin(Stdio::null()).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn live_view_appears_only_when_it_cannot_mix_with_output() {
    const UP: &str = "A\r\x1b[J"; // only the live view moves the cursor up
    let line = |options: &str| {
        let (h, w) = (binary("highwater"), binary("hw-workloads"));
        format!("{} run --no-store {options} -- {} sleep 900", h.display(), w.display())
    };
    assert!(!on_terminal(&line("")).contains(UP), "target shares the terminal");
    assert!(!on_terminal(&line("--stdout null")).contains(UP), "stderr is still shared");
    let shown = on_terminal(&line("--stdout null --stderr null"));
    assert!(shown.contains(UP) && shown.contains("threads"), "{shown:?}");
    // It removes itself before the report, and never hides the cursor or changes screens.
    let last = shown.rfind(UP).unwrap();
    assert!(shown[last..].contains("Wall time") && !shown.contains("\x1b[?"), "{shown:?}");
    assert!(!on_terminal(&line("--stdout null --stderr null --live off")).contains(UP));
}
