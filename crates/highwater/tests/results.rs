//! Storing, repeating, listing, exporting and importing runs.
#[allow(dead_code)]
mod common;
use calamine::{Data, Reader, Xlsx, open_workbook};
use common::binary;
use highwater::import::xlsx_legacy;
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

struct Lab {
    dir: tempfile::TempDir,
}

impl Lab {
    fn new() -> Lab {
        Lab { dir: tempfile::tempdir().unwrap() }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn try_call(&self, args: &[&str]) -> Output {
        Command::new(binary("highwater")).current_dir(self.dir.path()).args(args).stdin(Stdio::null()).output().unwrap()
    }

    #[track_caller]
    fn call(&self, args: &[&str]) -> String {
        let out = self.try_call(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn run(&self, options: &[&str], workload: &[&str]) -> Output {
        let program = binary("hw-workloads");
        self.try_call(&[&["run"], options, &["--", program.to_str().unwrap()], workload].concat())
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.call(&[&["export", "-f", "json"], args].concat())).unwrap()
    }
}

/// The legacy workbook was written by the `save_to_excel` function of profiler.py.
/// Tests may run on another system than the one that built them, hence `include_bytes`.
fn legacy_workbook(lab: &Lab) -> PathBuf {
    let path = lab.path("legacy.xlsx");
    std::fs::write(&path, include_bytes!("data/legacy.xlsx")).unwrap();
    path
}

fn cells(path: &PathBuf, sheet: &str) -> Vec<Vec<Data>> {
    let mut book: Xlsx<_> = open_workbook(path).unwrap();
    book.worksheet_range(sheet).unwrap().rows().map(<[Data]>::to_vec).collect()
}

#[test]
fn repetitions_share_a_group_and_warmups_are_excluded() {
    let lab = Lab::new();
    let out = lab.run(&["--runs", "5", "--warmup", "2", "-l", "base", "--tag", "t", "--note", "k=v"], &["sleep", "20"]);
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(text.contains("5 runs of") && text.contains("warmup 2/2") && text.contains("run 5/5"), "{text}");
    let all = lab.json(&[]);
    assert_eq!(all["runs"].as_array().unwrap().len(), 7);
    let kept = lab.json(&["base"]);
    let kept = kept["runs"].as_array().unwrap();
    assert_eq!(kept.len(), 5);
    assert!(kept.iter().all(|r| r["group"] == 1 && r["warmup"] == false && r["annotations"]["k"] == "v"));
    assert!(lab.call(&["show", "group:1"]).contains("95 % interval"));
    assert!(lab.call(&["show"]).contains("run #7"));
    assert_eq!(lab.call(&["list"]).lines().count(), 8);
}

#[test]
fn the_first_failure_stops_the_series() {
    let lab = Lab::new();
    let out = lab.run(&["--runs", "3"], &["exit", "7"]);
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(lab.json(&[])["runs"].as_array().unwrap().len(), 1);
    let out = lab.run(&["--runs", "3", "--ignore-failure"], &["exit", "7"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(lab.json(&[])["runs"].as_array().unwrap().len(), 4);
}

#[test]
fn prepare_runs_before_every_run_and_is_not_measured() {
    let lab = Lab::new();
    let slow = if cfg!(windows) { "echo x>>log& ping -n 2 127.0.0.1 >NUL" } else { "echo x >> log; sleep 0.3" };
    lab.run(&["--runs", "2", "--warmup", "1", "--prepare", slow], &["exit", "0"]);
    assert_eq!(std::fs::read_to_string(lab.path("log")).unwrap().lines().collect::<Vec<_>>(), ["x", "x", "x"]);
    let wall = lab.json(&["last"])["runs"][0]["metrics"]["time.wall"]["value"].as_f64().unwrap();
    assert!(wall < 2e8, "{wall}");
    assert_eq!(lab.run(&["--prepare", "exit 3"], &["exit", "0"]).status.code(), Some(125));
}

#[test]
fn environment_values_are_never_stored() {
    let lab = Lab::new();
    lab.run(&["--env", "TOKEN=hunter2-secret"], &["exit", "0"]);
    assert_eq!(lab.json(&[])["runs"][0]["env_names"][0], "TOKEN");
    let raw = std::fs::read(lab.path("highwater.db")).unwrap();
    assert!(!raw.windows(14).any(|w| w == b"hunter2-secret"));
}

#[test]
fn storing_is_optional_and_checked_before_the_run() {
    let lab = Lab::new();
    lab.run(&["--no-store"], &["exit", "0"]);
    assert!(!lab.path("highwater.db").exists());
    std::fs::write(lab.path("highwater.db"), "this is not a database, but it is long enough to look at").unwrap();
    let out = lab.run(&["--stdout", "touched"], &["exit", "0"]);
    assert_eq!(out.status.code(), Some(125));
    assert!(!lab.path("touched").exists(), "the program must not have started");
    let missing = lab.try_call(&["--store", "none.db", "list"]);
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no result store"));
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "needs bytes per system call")]
fn exported_values_match_the_store() {
    let lab = Lab::new();
    lab.run(&["-l", "a"], &["io", "1234567", "0"]);
    lab.run(&["-l", "007"], &["cpu", "1", "150"]);
    lab.call(&["annotate", "1", "Size in DB=42", "Original File Size=1.5 GB"]);
    let runs = lab.json(&["--samples"]);
    assert!(runs["runs"][1]["samples"].as_array().unwrap().len() > 5);

    lab.call(&["export", "-f", "xlsx", "-o", "out.xlsx"]);
    let sheet = cells(&lab.path("out.xlsx"), "Runs");
    let column =
        |name: &str| sheet[0].iter().position(|c| *c == Data::String(name.into())).unwrap_or_else(|| panic!("{name}"));
    assert_eq!(sheet.len(), 3);
    assert_eq!(sheet[1][column("Written, syscalls (bytes)")], Data::Float(1_234_567.0));
    assert_eq!(sheet[1][column("Size in DB")], Data::Float(42.0));
    assert_eq!(sheet[1][column("Original File Size")], Data::String("1.5 GB".into()));
    assert_eq!(sheet[2][column("label")], Data::String("007".into()));
    let cpu = runs["runs"][1]["metrics"]["cpu.total"]["value"].as_f64().unwrap();
    assert_eq!(sheet[2][column("CPU time (nanoseconds)")], Data::Float(cpu));

    let csv = lab.call(&["export", "-f", "csv", "a"]);
    assert_eq!(csv.lines().count(), 2);
    assert!(csv.contains(",1234567,exact,"), "{csv}");
    assert!(lab.call(&["export", "-f", "md"]).contains("| 1.18 MiB |"));
}

#[test]
fn legacy_workbook_survives_import_and_export() {
    let lab = Lab::new();
    let source = legacy_workbook(&lab);
    lab.call(&["import", "legacy.xlsx"]);
    let again = lab.try_call(&["import", "legacy.xlsx"]);
    assert!(String::from_utf8_lossy(&again.stderr).contains("imported 0 runs, skipped 3"));
    lab.call(&["export", "-f", "xlsx", "-o", "out.xlsx"]);

    let before = cells(&source, "Profiler Results");
    let after = cells(&lab.path("out.xlsx"), "Legacy (Python)");
    assert_eq!(before.len(), 4);
    // Integers and floats are the same number type in a workbook. Empty text equals an empty cell.
    let kind = |c: &Data| match c {
        Data::Empty => "text",
        Data::String(_) => "text",
        _ => "number",
    };
    let plain = |rows: &[Vec<Data>]| -> Vec<Vec<String>> {
        rows.iter().map(|r| r.iter().map(|c| format!("{} {c}", kind(c))).collect()).collect()
    };
    assert_eq!(plain(&before), plain(&after));
    assert_eq!(xlsx_legacy::HEADERS.len(), after[0].len());

    // Old definitions stay apart from new ones.
    let run = &lab.json(&["#1"])["runs"][0];
    assert_eq!(run["backend"], "python-psutil-legacy");
    assert!(run["metrics"].get("cpu.total").is_none());
    assert_eq!(run["metrics"]["legacy.execution_time"]["value"], 12_345_600_000u64);
    assert_eq!(run["annotations"]["Size in DB"], "117.7 MB");
}

#[test]
fn other_workbooks_are_refused() {
    let lab = Lab::new();
    lab.run(&[], &["exit", "0"]);
    lab.call(&["export", "-f", "xlsx", "-o", "own.xlsx"]);
    let out = lab.try_call(&["import", "own.xlsx"]);
    assert_eq!(out.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&out.stderr).contains("profiler.py writes"));
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "needs bytes per system call")]
fn compare_finds_a_real_difference_and_no_false_one() {
    let lab = Lab::new();
    for (label, bytes) in [("small", "1000000"), ("big", "3000000"), ("same", "1000000")] {
        lab.run(&["-q", "-n", "6", "-l", label], &["io", bytes, "0"]);
    }
    let row = |b: &str| {
        let text = lab.call(&["compare", "small", b, "--metric", "io.wchar"]);
        text.lines().find(|l| l.contains("Written")).unwrap().trim().to_string()
    };
    assert!(row("big").contains("+200.0 %") && row("big").ends_with("higher"), "{}", row("big"));
    assert!(row("same").ends_with("equal"), "{}", row("same"));
    let typo = lab.try_call(&["compare", "small", "big", "--metric", "wall"]);
    assert!(String::from_utf8_lossy(&typo.stderr).contains("did you mean time.wall?"));
}

#[test]
fn calibration_is_used_by_auto() {
    let lab = Lab::new();
    let program = binary("hw-workloads");
    let program = program.to_str().unwrap();
    let out = lab.call(&["calibrate", "-n", "3", "--max-slowdown", "1000", "--", program, "cpu", "1", "150"]);
    assert!(out.contains("recommended") && out.contains("is saved"), "{out}");
    lab.run(&["--interval", "auto"], &["exit", "0"]);
    let used = lab.json(&["last"])["runs"][0]["interval_ns"].as_u64().unwrap();
    assert!(out.contains(&format!(" {}ms is saved", used / 1_000_000)), "{used} {out}");
    let failing = lab.try_call(&["calibrate", "-n", "3", "--", program, "exit", "1"]);
    assert_eq!(failing.status.code(), Some(125));
}

#[test]
fn doctor_completions_and_manual_work() {
    let lab = Lab::new();
    let text = lab.call(&["doctor"]);
    assert!(text.contains("Tree accounting") && text.contains("Timer"), "{text}");
    assert!(lab.call(&["completions", "bash"]).contains("_highwater"));
    assert!(lab.call(&["man"]).contains(".TH"));
}

#[test]
fn environment_variables_change_nothing() {
    let lab = Lab::new();
    lab.run(&["--stdout", "null"], &["sleep", "20"]);
    let call = |args: &[&str], variables: &[(&str, &str)]| {
        let mut c = Command::new(binary("highwater"));
        c.current_dir(lab.dir.path()).args(args).envs(variables.iter().copied()).stdin(Stdio::null()).output().unwrap()
    };
    for args in [&["show", "last"][..], &["list"], &["--help"], &["no-such-command"]] {
        let plain = call(args, &[]);
        for variable in [
            ("HIGHWATER_STORE", "elsewhere.db"),
            ("COLUMNS", "50"),
            ("LINES", "10"),
            ("CLICOLOR_FORCE", "1"),
            ("LC_ALL", "C"),
            ("LC_ALL", "C.UTF-8"),
            ("TERM", "dumb"),
        ] {
            assert_eq!(call(args, &[variable]), plain, "{args:?} with {variable:?}");
        }
    }
    let colored = call(&["--color", "always", "show", "last"], &[]);
    assert!(colored.stdout.contains(&0x1b));
    for variable in [("NO_COLOR", "1"), ("CLICOLOR", "0"), ("TERM", "dumb")] {
        assert_eq!(call(&["--color", "always", "show", "last"], &[variable]), colored, "{variable:?}");
    }
}

#[test]
fn ascii_output_on_request() {
    let lab = Lab::new();
    lab.run(&["--stdout", "null"], &["sleep", "20"]);
    assert!(!lab.call(&["show", "last"]).is_ascii());
    let text = lab.call(&["--ascii", "show", "last"]);
    assert!(text.is_ascii(), "{text}");
}
