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

/// Everything in `old` is still in `new` with the same value. `new` may have more keys.
#[track_caller]
fn assert_contains(new: &Value, old: &Value, at: &str) {
    match (new, old) {
        (Value::Object(new), Value::Object(old)) => {
            for (key, value) in old {
                let found = new.get(key).unwrap_or_else(|| panic!("{at}.{key} is gone"));
                assert_contains(found, value, &format!("{at}.{key}"));
            }
        }
        (Value::Array(new), Value::Array(old)) => {
            assert_eq!(new.len(), old.len(), "{at}");
            new.iter().zip(old).enumerate().for_each(|(i, (n, o))| assert_contains(n, o, &format!("{at}[{i}]")));
        }
        _ => assert_eq!(new, old, "{at}"),
    }
}

/// Both files were written by the released highwater 0.1.0.
#[test]
fn a_v1_store_exports_the_same_values_after_its_upgrade() {
    let lab = Lab::new();
    std::fs::write(lab.path("highwater.db"), include_bytes!("data/store-v1.db")).unwrap();
    let first = lab.try_call(&["list"]);
    let note = String::from_utf8(first.stderr).unwrap();
    assert!(note.contains("upgraded from schema 1") && note.contains("highwater.db.v1.bak"), "{note}");
    assert!(lab.try_call(&["list"]).stderr.is_empty());
    let old: Value = serde_json::from_str(include_str!("data/store-v1.json")).unwrap();
    assert_contains(&lab.json(&["--samples"]), &old, "export");
}

fn error(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn ids(runs: &Value) -> Vec<i64> {
    runs["runs"].as_array().unwrap().iter().map(|r| r["id"].as_i64().unwrap()).collect()
}

#[test]
fn a_forgotten_reboot_is_reported_once_per_series() {
    let lab = Lab::new();
    assert!(!error(&lab.run(&[], &["exit", "0"])).contains("not rebooted"));
    assert!(!error(&lab.run(&[], &["sleep", "1"])).contains("not rebooted"));
    assert!(error(&lab.run(&["-n", "2"], &["exit", "0"])).contains("not rebooted since run #1"));
    let runs = lab.json(&[]);
    let warnings = |i: usize| runs["runs"][i]["warnings"].to_string().matches("not rebooted").count();
    assert_eq!([warnings(0), warnings(1), warnings(2), warnings(3)], [0, 0, 1, 0]);
    let repeat = |i: usize| runs["runs"][i]["boot"]["repeat"].as_i64().unwrap();
    assert_eq!([repeat(0), repeat(1), repeat(2), repeat(3)], [1, 1, 2, 3]);
    assert_eq!(runs["runs"][3]["config_repeat"], 3);
    assert_eq!(ids(&lab.json(&["--boot", "first"])), [1, 2]);

    let out = lab.run(&["--require-fresh-boot", "--stdout", "touched"], &["exit", "0"]);
    assert_eq!(out.status.code(), Some(125));
    assert!(error(&out).contains("not rebooted since run #4"), "{}", error(&out));
    assert!(!lab.path("touched").exists(), "the program must not have started");
    assert_eq!(lab.run(&["--require-fresh-boot"], &["sleep", "2"]).status.code(), Some(0));
}

/// Arguments that copy the declared input to the declared output.
const COPY: &[&str] = if cfg!(windows) {
    &["cmd", "/D", "/C", "copy", "/Y", "{input}", "{output}"]
} else {
    &["cp", "{input}", "{output}"]
};

#[test]
fn sizes_of_declared_paths_are_stored_with_the_run() {
    let lab = Lab::new();
    std::fs::write(lab.path("in.bin"), vec![7u8; 3000]).unwrap();
    let options = ["run", "-n", "2", "--stdout", "null", "--input", "in.bin", "--output", "out.bin", "--"];
    let out = lab.try_call(&[&options[..], COPY].concat());
    assert!(out.status.success(), "{}", error(&out));

    let runs = lab.json(&[]);
    let (first, second) = (&runs["runs"][0], &runs["runs"][1]);
    let args = first["args"].to_string();
    assert!(args.contains("\"in.bin\"") && args.contains("\"out.bin\"") && !args.contains('{'), "{args}");
    let output = &first["sizes"][1];
    assert_eq!((&output["name"], &output["role"]), (&"output".into(), &"output".into()));
    assert!(output["path"].as_str().unwrap().ends_with("out.bin"));
    assert_eq!((&output["before"]["state"], &output["before"]["logical_bytes"]), (&"missing".into(), &0.into()));
    assert_eq!((&output["after"]["state"], &output["after"]["logical_bytes"]), (&"measured".into(), &3000.into()));
    let value = |run: &Value, id: &str| run["metrics"][id]["value"].as_f64();
    assert_eq!(value(first, "size.input"), Some(3000.0));
    assert_eq!(value(first, "size.growth_per_input"), Some(1.0));
    // The second run found the output of the first one.
    assert_eq!((value(second, "size.output"), value(second, "size.output_growth")), (Some(3000.0), Some(0.0)));
    assert!(value(first, "rate.input").unwrap() > 0.0);

    let text = lab.call(&["show", "1"]);
    assert!(text.contains("missing") && text.contains("+2.93 KiB") && text.contains("Output growth"), "{text}");
    assert!(text.contains("first on this input since boot"), "{text}");
    let csv = lab.call(&["export", "-f", "csv"]);
    assert!(csv.lines().next().unwrap().contains(",size.output_growth,size.output_growth.quality,"), "{csv}");

    lab.run(&[], &["exit", "0"]);
    let plain = &lab.json(&["last"])["runs"][0];
    assert!(plain.get("sizes").is_none() && plain["metrics"].get("size.input").is_none());
}

#[test]
fn another_command_on_the_same_input_needs_a_reboot_too() {
    let lab = Lab::new();
    std::fs::write(lab.path("in.bin"), "data").unwrap();
    lab.run(&["--input", "in.bin"], &["exit", "0"]);
    assert!(error(&lab.run(&["--input", "in.bin"], &["sleep", "1"])).contains("since run #1 on the same input"));
    let prepare = ["--require-fresh-boot", "--prepare", "echo x> prepared", "--input", "in.bin"];
    assert_eq!(lab.run(&prepare, &["sleep", "2"]).status.code(), Some(125));
    assert!(!lab.path("prepared").exists(), "a refusal must change nothing");
    std::fs::write(lab.path("in.bin"), "other data").unwrap();
    assert!(!error(&lab.run(&["--input", "in.bin"], &["sleep", "1"])).contains("not rebooted"));
}

#[test]
fn wrong_declarations_stop_before_the_program_starts() {
    let lab = Lab::new();
    std::fs::write(lab.path("in.bin"), "data").unwrap();
    for (options, code, message) in [
        (&["--input", "nothing.bin"][..], 125, "input 'input' does not exist"),
        (&["--input", "in.bin", "--input", "other"], 2, "--input NAME=PATH"),
        (&["--input", "in.bin", "--output", "./in.bin"], 2, "is the same path as"),
        (&["--output", "db="], 2, "the path is empty"),
    ] {
        let out = lab.run(&[options, &["--stdout", "touched"]].concat(), &["exit", "0"]);
        assert_eq!(out.status.code(), Some(code), "{}", error(&out));
        assert!(error(&out).contains(message), "{}", error(&out));
        assert!(!lab.path("touched").exists(), "{options:?}");
    }
}

#[test]
fn marked_runs_leave_the_statistics_but_not_the_store() {
    let lab = Lab::new();
    lab.run(&["-n", "4", "-l", "a"], &["exit", "0"]);
    lab.run(&["-l", "b"], &["exit", "0"]);
    let dry = lab.try_call(&["mark", "faulty", "2..3", "--dry-run"]);
    assert!(error(&dry).contains("2 runs would change"), "{}", error(&dry));
    assert_eq!(lab.json(&["2"])["runs"][0]["marks"], serde_json::json!([]));

    let out = lab.try_call(&["mark", "faulty", "2..3", "--reason", "busy <b>"]);
    assert!(error(&out).contains("marked 2 runs as faulty"), "{}", error(&out));
    lab.call(&["mark", "stale", "--label", "b"]);
    assert_eq!(lab.json(&["2"])["runs"][0]["marks"][0]["reason"], "busy <b>");
    let text = lab.call(&["show", "a"]);
    assert!(text.contains("2 runs of") && text.contains("2 runs left out: 2 faulty"), "{text}");
    let text = lab.call(&["show", "a", "--include", "faulty,stale"]);
    assert!(text.contains("4 runs of") && text.contains("marked faulty"), "{text}");
    assert!(lab.call(&["show", "2"]).contains("marked faulty: busy <b>"));
    assert!(lab.call(&["compare", "a", "5"]).contains("a (2 runs) compared with #5 (1 runs)"));
    assert!(error(&lab.try_call(&["compare", "a", "b"])).contains("--include"));
    assert!(lab.call(&["list"]).contains("exit 0, faulty"));
    let csv = lab.call(&["export", "-f", "csv", "a"]);
    assert!(csv.lines().next().unwrap().ends_with("marks,config_repeat,boot_run,boot_repeat"), "{csv}");
    assert!(csv.lines().nth(2).unwrap().contains(",faulty,2,2,2"), "{csv}");
    assert!(lab.call(&["export", "-f", "md", "2"]).contains("| a (faulty) |"));

    let groups = lab.call(&["list", "--by", "label"]);
    let row = |name: &str| {
        let line = groups.lines().find(|l| l.ends_with(&format!(" {name}"))).unwrap();
        line.split_whitespace().take(6).map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(row("a"), ["4", "2", "2", "0", "1", "1"]);
    assert_eq!(row("b"), ["1", "0", "0", "1", "1", "0"]);

    lab.call(&["mark", "clear", "faulty", "1..5"]);
    assert!(lab.call(&["show", "a"]).contains("4 runs of"));
    assert_eq!(lab.json(&["5"])["runs"][0]["marks"][0]["mark"], "stale");
    lab.call(&["mark", "clear", "5"]);
    assert_eq!(lab.json(&["5"])["runs"][0]["marks"], serde_json::json!([]));
}

#[test]
fn changes_need_a_selection_and_work_in_bulk() {
    let lab = Lab::new();
    lab.run(&["-n", "2", "--tag", "old"], &["exit", "0"]);
    lab.run(&["--ignore-failure"], &["exit", "3"]);
    for command in [&["mark", "stale"][..], &["mark", "clear", "stale"], &["tag", "--add", "x"], &["annotate", "k=v"]] {
        let out = lab.try_call(command);
        assert_eq!(out.status.code(), Some(2), "{command:?}: {}", error(&out));
    }
    lab.call(&["tag", "--exit", "ok", "--add", "good", "--remove", "old"]);
    assert_eq!(ids(&lab.json(&["tag:good"])), [1, 2]);
    assert_eq!(lab.try_call(&["show", "tag:old"]).status.code(), Some(125));
    lab.call(&["annotate", "--exit", "failed", "why=disk full", "seen=yes"]);
    assert_eq!(ids(&lab.json(&["--note", "why=disk full", "--note", "seen"])), [3]);
    lab.call(&["annotate", "1", "2", "why=x"]);
    assert_eq!(ids(&lab.json(&["--note", "why"])), [1, 2, 3]);
    assert_eq!(lab.try_call(&["mark", "faulty", "1", "77"]).status.code(), Some(125));
    assert_eq!(lab.json(&["1"])["runs"][0]["marks"], serde_json::json!([]));
}

#[test]
fn filters_select_the_runs_to_export() {
    let lab = Lab::new();
    lab.run(&["-l", "a", "--warmup", "1"], &["exit", "0"]);
    lab.run(&["-l", "b"], &["sleep", "1"]);
    std::fs::write(lab.path("legacy.xlsx"), include_bytes!("data/legacy.xlsx")).unwrap();
    lab.call(&["import", "legacy.xlsx"]);
    assert_eq!(ids(&lab.json(&["--program", "hw-workloads"])), [1, 2, 3]);
    assert_eq!(ids(&lab.json(&["--program", "hw-workloads", "--warmup", "exclude"])), [2, 3]);
    assert_eq!(ids(&lab.json(&["1..6", "--program", "hw-workloads"])), [2, 3]);
    assert_eq!(ids(&lab.json(&["--warmup", "only"])), [1]);
    assert_eq!(ids(&lab.json(&["--host", "1"])), [1, 2, 3]);
    // Imported runs separate date and time with a space.
    assert_eq!(ids(&lab.json(&["--since", "2026-01-30T12:05", "--until", "2026-02-01"])), [5, 6]);
    assert_eq!(ids(&lab.json(&["--program", "no such program"])), [0; 0]);
    assert!(lab.call(&["show", "--program", "hw-workloads"]).contains("2 runs of"));
    assert_eq!(lab.try_call(&["show", "--program", "no such program"]).status.code(), Some(125));
    assert_eq!(lab.try_call(&["list", "--since", "yesterday"]).status.code(), Some(2));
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
