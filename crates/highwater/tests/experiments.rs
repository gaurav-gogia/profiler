//! Experiments from a benchmark file: planning, measuring, continuing and rebooting.
#[allow(dead_code)]
mod common;
use common::{Lab, binary, error};
use serde_json::Value;
use std::process::Output;

/// A program that prints a file, and fails if there is none.
const PRINT: &str = if cfg!(windows) { "'cmd', '/D', '/C', 'type'" } else { "'cat'" };

/// Writes `bench.toml`. `command` is the content of the list `run`.
fn write(lab: &Lab, experiment: &str, matrix: &str, command: &str) {
    let text = format!(
        "version = 1\n[experiment]\nname = \"x\"\n{experiment}\n{matrix}\n[command]\nrun = [{command}]\n\
         stdout = \"null\"\n"
    );
    std::fs::write(lab.path("bench.toml"), text).unwrap();
}

fn workload(arguments: &str) -> String {
    format!("'{}', {arguments}", binary("hw-workloads").display())
}

fn bench(lab: &Lab, options: &[&str]) -> Output {
    lab.try_call(&[&["bench", "bench.toml"], options].concat())
}

#[track_caller]
fn expect(out: &Output, code: i32, message: &str) {
    assert_eq!(out.status.code(), Some(code), "{}", error(out));
    assert!(error(out).contains(message), "{}", error(out));
}

fn runs(lab: &Lab) -> Vec<Value> {
    lab.json(&[])["runs"].as_array().unwrap().clone()
}

fn factors(runs: &[Value], name: &str) -> Vec<String> {
    runs.iter().map(|r| r["factors"][name].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_whole_experiment() {
    let lab = Lab::new();
    let settings = "runs = 6\nwarmup = 1\nbaseline = { ms = 5 }\nprimary = ['time.wall']";
    write(&lab, settings, "[matrix]\nms = [5, 400]", &workload("'sleep', '{ms}'"));

    let plan = lab.call(&["bench", "bench.toml", "--dry-run"]);
    assert!(plan.contains("14 runs in total") && plan.contains("nothing was run"), "{plan}");
    assert!(!lab.path("highwater.db").exists());

    let out = bench(&lab, &[]);
    expect(&out, 0, "14/14  run 6/6  ms=400");
    let text = error(&out);
    for part in ["ms=5 (6 runs) compared with ms=400 (6 runs)", "compared round by round", "higher"] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    let runs = runs(&lab);
    assert_eq!(factors(&runs[..6], "ms"), ["5", "400", "400", "5", "5", "400"]);
    assert_eq!(runs.iter().filter(|r| r["warmup"] == true).count(), 2);
    let place = &runs[5]["experiment"];
    assert_eq!((&place["name"], &place["position"], &place["block"]), (&"x".into(), &6.into(), &3.into()));
    assert_eq!(runs[0]["group"], runs[3]["group"]);
    assert_ne!(runs[0]["group"], runs[1]["group"]);

    // The commands from the last lines work as they are.
    for (what, file) in [("workbook", "results.xlsx"), ("report", "report.html")] {
        let command = text.lines().find_map(|l| l.split_once(&format!("for a {what}: highwater "))).unwrap().1;
        lab.call(&command.split(' ').collect::<Vec<_>>());
        assert!(lab.path(file).exists());
    }

    let shown = lab.call(&["show", "last"]);
    assert!(shown.contains("experiment x (#1), position 14, round 7") && shown.contains("ms=400"), "{shown}");
    assert!(lab.call(&["list"]).contains("ms=400"));
    expect(&bench(&lab, &["--resume"]), 2, "is complete");
}

#[test]
fn a_failed_experiment_continues_where_it_stopped() {
    let lab = Lab::new();
    std::fs::write(lab.path("a.txt"), "a").unwrap();
    write(&lab, "runs = 2\nreboot = 'off'", "[matrix]\nfile = ['a', 'b']", &format!("{PRINT}, '{{file}}.txt'"));
    expect(&bench(&lab, &["--resume"]), 2, "no experiment 'x' to resume");
    expect(&bench(&lab, &[]), 1, "3 of 4 runs are left");
    assert_eq!(factors(&runs(&lab), "file"), ["a", "b"]);

    expect(&bench(&lab, &[]), 2, "experiment #1 'x' is unfinished (1 of 4 runs)");
    let file = std::fs::read_to_string(lab.path("bench.toml")).unwrap();
    std::fs::write(lab.path("bench.toml"), file.replace("runs = 2", "runs = 3")).unwrap();
    expect(&bench(&lab, &["--resume"]), 2, "the file was changed or moved");
    std::fs::write(lab.path("bench.toml"), file).unwrap();

    std::fs::write(lab.path("b.txt"), "b").unwrap();
    expect(&bench(&lab, &["--resume"]), 0, "4/4");
    let all = runs(&lab);
    assert_eq!(factors(&all, "file"), ["a", "b", "b", "b", "a"]);
    let positions: Vec<_> = all.iter().map(|r| r["experiment"]["position"].as_i64().unwrap()).collect();
    assert_eq!(positions, [1, 2, 2, 3, 4]);
    let repeated: Vec<_> = all.iter().map(|r| r["experiment"]["repeated_later"].as_bool().unwrap()).collect();
    assert_eq!(repeated, [false, true, false, false, false]);
    assert!(all.iter().all(|r| r["experiment"]["id"] == 1));
    assert_eq!((&all[1]["group"], &all[2]["group"]), (&all[3]["group"], &all[3]["group"]));

    let shown = lab.call(&["show", "--experiment", "x", "--factor", "file=b"]);
    assert!(shown.contains("2 runs of") && shown.contains("1 run left out: 1 repeated later"), "{shown}");
    let statistics = lab.json(&["--by", "factor:file"]);
    assert_eq!(statistics["statistics"]["excluded"][0]["reason"], "repeated later");
    assert_eq!(lab.json(&["--factor", "file=a"])["runs"].as_array().unwrap().len(), 2);
}

#[test]
fn an_unfinished_experiment_can_be_started_again() {
    let lab = Lab::new();
    write(&lab, "runs = 2\nreboot = 'off'", "", &workload("'exit', '7'"));
    expect(&bench(&lab, &[]), 1, "stopped because a run failed");
    expect(&bench(&lab, &["--new", "--ignore-failure"]), 0, "2/2");
    let ids: Vec<_> = runs(&lab).iter().map(|r| r["experiment"]["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, [1, 2, 2]);
    assert_eq!(lab.json(&["--experiment", "2"])["runs"].as_array().unwrap().len(), 2);
}

/// Pretends that all runs so far were measured before the last boot.
fn reboot(lab: &Lab) {
    let db = rusqlite::Connection::open(lab.path("highwater.db")).unwrap();
    db.execute("UPDATE run_context SET boot_id = 'earlier ' || run_id", []).unwrap();
}

#[test]
fn a_reboot_before_every_run() {
    let lab = Lab::new();
    write(&lab, "runs = 3\nreboot = 'run'", "", &workload("'exit', '0'"));
    let out = bench(&lab, &[]);
    expect(&out, 3, "2 of 3 runs are left. Reboot the machine");
    assert!(!error(&out).contains("not rebooted"));

    expect(&bench(&lab, &["--resume", "--require-fresh-boot"]), 125, "not rebooted since run #1 of this experiment");
    assert_eq!(runs(&lab).len(), 1);
    expect(&bench(&lab, &["--resume"]), 3, "not rebooted since run #1 of this experiment");
    assert!(runs(&lab)[1]["warnings"].to_string().contains("not rebooted"));
    reboot(&lab);
    let out = bench(&lab, &["--resume", "--require-fresh-boot"]);
    expect(&out, 0, "3/3");
    assert!(!error(&out).contains("not rebooted"));
}

#[test]
fn a_reboot_before_the_experiment() {
    let lab = Lab::new();
    std::fs::write(lab.path("in.bin"), "data").unwrap();
    lab.run(&["--input", "in.bin"], &["exit", "0"]);
    let prepare = if cfg!(windows) { "'cmd', '/D', '/C', 'mkdir'" } else { "'mkdir'" };
    let command = format!("{}]\nprepare = [{prepare}, 'made{{n}}'", workload("'exit', '{n}'"));
    write(&lab, "runs = 1", "[inputs]\ndata = 'in.bin'\n[matrix]\nn = [0, 1]", &command);
    expect(&bench(&lab, &["--require-fresh-boot"]), 125, "not rebooted since run #1 on the same input");
    assert!(!lab.path("made0").exists(), "a refusal must change nothing");
    expect(&bench(&lab, &[]), 1, "file caches may be warm");
    let warned: Vec<_> = runs(&lab).iter().map(|r| r["warnings"].to_string().contains("not rebooted")).collect();
    assert_eq!(warned, [false, true, false], "once, because later runs are repeats on purpose");

    reboot(&lab);
    std::fs::remove_dir(lab.path("made1")).unwrap();
    let out = bench(&lab, &["--resume", "--ignore-failure"]);
    expect(&out, 2, "is complete");
    std::fs::remove_dir(lab.path("made0")).unwrap();
    expect(&bench(&lab, &["--resume"]), 1, "the machine was rebooted since run #3");
}

#[test]
fn prepare_commands_need_no_shell_and_stop_on_failure() {
    let lab = Lab::new();
    let program = binary("hw-workloads");
    let prepare = |code: u8| format!("prepare = [['{}', 'exit', '{code}']]", program.display());
    let command = |code| format!("{}]\n{}\nstdin = 'null'\nstderr = 'null'\n#", workload("'exit', '0'"), prepare(code));
    write(&lab, "runs = 1\nreboot = 'off'", "", &command(4));
    expect(&bench(&lab, &[]), 125, "the prepare command");
    assert!(runs(&lab).is_empty());
    let nothing = lab.try_call(&["list", "--experiment", "x"]);
    assert!(nothing.status.success());

    write(&lab, "runs = 1\nreboot = 'off'", "", &command(0));
    expect(&bench(&lab, &[]), 0, "1/1");
    write(&lab, "runs = 1\nreboot = 'off'", "", "'no-such-program-here'");
    expect(&bench(&lab, &[]), 127, "cannot find program");
}

#[test]
#[cfg(target_os = "linux")]
fn an_interrupted_run_is_repeated() {
    let lab = Lab::new();
    write(&lab, "runs = 1\nreboot = 'off'", "[matrix]\nms = [1, 1500]", &workload("'sleep', '{ms}'"));
    let child = std::process::Command::new(binary("highwater"))
        .current_dir(lab.dir.path())
        .args(["bench", "bench.toml"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    // SAFETY: signals a process this test started and has not reaped.
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    expect(&child.wait_with_output().unwrap(), 130, "1 of 2 runs are left");
    // An interrupted run is never finished, whatever is ignored.
    expect(&bench(&lab, &["--resume", "--ignore-failure"]), 0, "2/2");
    let partial: Vec<_> = runs(&lab).iter().map(|r| r["partial"].as_bool().unwrap()).collect();
    assert_eq!(partial, [false, true, false]);
}

#[test]
fn mistakes_are_found_before_anything_runs() {
    let lab = Lab::new();
    write(&lab, "run = 1", "", "'x'");
    expect(&bench(&lab, &[]), 2, "bench.toml:4:1: unknown key 'run' in [experiment]; did you mean 'runs'?");
    write(&lab, "runs = 1\nreboot = 'off'", "", "'x'");
    expect(&bench(&lab, &["--require-fresh-boot"]), 2, "the file asks for no reboot");
    write(&lab, "runs = 1", "[inputs]\ndata = 'nothing.bin'", "'x', '{data}', '{dat}'");
    expect(&bench(&lab, &[]), 2, "inputs.data 'nothing.bin' does not exist");
    expect(&bench(&lab, &["--resume", "--new"]), 2, "cannot be used with");
    expect(&lab.try_call(&["bench", "none.toml"]), 2, "cannot read 'none.toml'");
    assert!(!lab.path("highwater.db").exists());
}
