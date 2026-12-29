//! The only command that removes measurements.
#[allow(dead_code)]
mod common;
use common::{Lab, binary, error};
use serde_json::Value;

fn ids(lab: &Lab) -> Vec<i64> {
    lab.json(&[])["runs"].as_array().unwrap().iter().map(|r| r["id"].as_i64().unwrap()).collect()
}

#[test]
fn nothing_is_deleted_without_a_selection_and_a_confirmation() {
    let lab = Lab::new();
    lab.run(&["-n", "3", "-l", "a"], &["exit", "0"]);
    for (args, message) in [
        (&["delete"][..], ""),
        (&["delete", "--yes"], ""),
        (&["delete", "a"], "needs a confirmation"),
        (&["delete", "a", "--samples-only"], "needs a confirmation"),
        (&["delete", "a", "--dry-run", "--yes"], "cannot be used with"),
    ] {
        let out = lab.try_call(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", error(&out));
        assert!(error(&out).contains(message), "{args:?}: {}", error(&out));
    }
    let dry = lab.try_call(&["delete", "1..2", "--dry-run"]);
    assert!(dry.status.success() && error(&dry).contains("this would delete 2 runs"), "{}", error(&dry));
    assert_eq!(String::from_utf8(dry.stdout).unwrap().lines().count(), 3, "a header and two runs");
    let none = lab.try_call(&["delete", "--program", "no such program", "--yes"]);
    assert!(none.status.success() && error(&none).contains("nothing was deleted"), "{}", error(&none));
    // One wrong number stops everything.
    assert_eq!(lab.try_call(&["delete", "1", "77", "--yes"]).status.code(), Some(125));
    assert_eq!(ids(&lab), [1, 2, 3]);
}

#[test]
fn deleted_runs_leave_no_trace_of_their_content() {
    let lab = Lab::new();
    lab.run(&["-l", "secret-hunter2", "--ignore-failure"], &["exit", "0"]);
    lab.run(&["-n", "6", "-l", "a"], &["sleep", "5"]);
    lab.run(&["-n", "6", "-l", "b"], &["sleep", "6"]);
    let out = lab.try_call(&["delete", "secret-hunter2", "4..5", "--yes"]);
    assert!(out.status.success() && error(&out).contains("deleted 3 runs"), "{}", error(&out));
    assert!(error(&out).contains("since the last boot"), "{}", error(&out));
    assert_eq!(ids(&lab), [2, 3, 6, 7, 8, 9, 10, 11, 12, 13]);
    let raw = std::fs::read(lab.path("highwater.db")).unwrap();
    assert!(!raw.windows(14).any(|w| w == b"secret-hunter2"));

    let compared = lab.call(&["compare", "a", "b"]);
    assert!(compared.contains("deleted from the store: 2"), "{compared}");
    // Repeats stay repeats.
    let run = &lab.json(&["6"])["runs"][0];
    assert_eq!((&run["config_repeat"], &run["boot"]["repeat"]), (&5.into(), &5.into()));

    lab.call(&["delete", "13", "--yes"]);
    lab.run(&[], &["exit", "0"]);
    assert_eq!(ids(&lab).last(), Some(&14), "a number is never used again");
}

#[test]
fn time_series_can_go_while_the_metrics_stay() {
    let lab = Lab::new();
    lab.run(&["-n", "2"], &["sleep", "60"]);
    let samples = |run: &Value| run["samples"].as_array().map_or(0, Vec::len);
    let before = lab.json(&["--samples"]);
    assert!(samples(&before["runs"][0]) > 0);
    lab.call(&["delete", "1", "--samples-only", "--yes"]);
    let after = lab.json(&["--samples"]);
    assert_eq!(samples(&after["runs"][0]), 0);
    assert_eq!(samples(&after["runs"][1]), samples(&before["runs"][1]));
    assert_eq!(after["runs"][0]["metrics"], before["runs"][0]["metrics"]);
    lab.call(&["show", "1"]);
    lab.call(&["report", "1"]);
}

#[test]
fn an_experiment_measures_its_deleted_runs_again() {
    let lab = Lab::new();
    let file = format!(
        "version = 1\n[experiment]\nname = 'x'\nruns = 2\nreboot = 'off'\n[matrix]\nms = [1, 2]\n\
         [command]\nrun = ['{}', 'sleep', '{{ms}}']\n",
        binary("hw-workloads").display()
    );
    std::fs::write(lab.path("bench.toml"), file).unwrap();
    lab.call(&["bench", "bench.toml", "-q"]);
    lab.call(&["delete", "2", "--yes"]);
    let out = lab.try_call(&["bench", "bench.toml", "--resume"]);
    assert!(out.status.success(), "{}", error(&out));
    assert_eq!(ids(&lab), [1, 3, 4, 5]);
    assert_eq!(lab.json(&["5"])["runs"][0]["experiment"]["position"], 2);

    // Without any run left, the experiment is gone as well.
    let out = lab.try_call(&["delete", "--experiment", "x", "--yes"]);
    assert!(error(&out).contains("and 1 experiment"), "{}", error(&out));
    assert_eq!(lab.try_call(&["bench", "bench.toml", "--resume"]).status.code(), Some(2));
    lab.call(&["bench", "bench.toml", "-q"]);
    assert_eq!(lab.json(&["last"])["runs"][0]["experiment"]["id"], 2, "a number is never used again");
}
