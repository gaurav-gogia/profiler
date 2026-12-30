//! Statistics and exports of stored runs, read back from the files.
#[allow(dead_code)]
mod common;
use calamine::{Data, Reader, Xlsx, open_workbook};
use common::{Lab, cells, error, two_configurations};
use serde_json::{Value, json};
use std::time::Duration;

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

/// The published schema allows unknown keys, because later versions may add some. For this
/// version every key must be described.
fn strict_schema(lab: &Lab) -> Value {
    fn close(node: &mut Value) {
        match node {
            Value::Object(map) => {
                for (key, value) in map.iter_mut() {
                    if !["if", "then", "else"].contains(&key.as_str()) {
                        close(value);
                    }
                }
                // Keys named "properties" inside of "properties" would be a list of keys, not of rules.
                if map.contains_key("properties") && map.contains_key("type") {
                    map.insert("additionalProperties".into(), false.into());
                }
            }
            Value::Array(items) => items.iter_mut().for_each(close),
            _ => {}
        }
    }
    let mut schema = parsed(&lab.call(&["export", "--print-schema"]));
    close(&mut schema);
    schema
}

#[track_caller]
fn assert_valid(validator: &jsonschema::Validator, document: &Value) {
    // The three kinds of documents are alternatives, so errors are only useful one level deeper.
    assert!(validator.is_valid(document), "{:#?}", validator.iter_errors(document).take(3).collect::<Vec<_>>());
}

#[test]
fn every_json_document_follows_the_schema() {
    let lab = two_configurations();
    lab.run(&["-l", "failed"], &["exit", "3"]);
    std::fs::write(lab.path("legacy.xlsx"), include_bytes!("data/legacy.xlsx")).unwrap();
    lab.call(&["import", "legacy.xlsx"]);
    let schema = strict_schema(&lab);
    let validator = jsonschema::validator_for(&schema).unwrap();

    let all = lab.json(&["--samples", "--by", "label", "--baseline", "short"]);
    assert_valid(&validator, &all);
    assert_valid(&validator, &lab.json(&["--redact", "--by", "command", "--processes"]));
    assert_valid(&validator, &lab.json(&[]));
    assert_valid(&validator, &parsed(&lab.call(&["compare", "short", "long", "--json", "-"])));
    let program = common::binary("hw-workloads");
    let single = lab.call(&["run", "--json", "-", "--stdout", "null", "--", program.to_str().unwrap(), "exit", "0"]);
    assert_valid(&validator, &parsed(&single));
    assert_valid(&validator, &parsed(include_str!("data/store-v1.json")));

    let mut wrong = all.clone();
    wrong["runs"][0]["metrics"]["time.wall"]["value"] = Value::Null;
    assert!(!validator.is_valid(&wrong), "a missing value needs a reason");
    let mut wrong = all;
    wrong["runs"][0]["surprise"] = json!(1);
    assert!(!validator.is_valid(&wrong), "the strict schema must notice new keys");
}

#[test]
fn several_candidates_are_compared_in_one_command() {
    let lab = two_configurations();
    lab.run(&["-q", "-n", "6", "-l", "same"], &["exit", "0"]);
    lab.set_wall_times("SELECT id FROM runs WHERE label = 'same'", 20.0);
    let options = ["--metric", "time.wall", "--min-effect", "90"];
    let text = lab.call(&[&["compare", "short", "long", "same"][..], &options].concat());
    assert!(text.contains("short (5 runs) is the baseline for long (6 runs), same (6 runs)"), "{text}");
    let row = |name: &str| text.lines().find(|l| l.trim_start().starts_with(&format!("{name}  "))).unwrap();
    assert!(row("long").ends_with("higher"), "{text}");
    assert!(row("same").ends_with("inconclusive"), "{text}");
    assert!(text.contains("2 tests, corrected together (Holm)"), "{text}");
    assert!(text.contains("1 run left out: 1 faulty"), "{text}");

    let grouped = ["compare", "--by", "label", "--baseline", "short", "--json", "-"];
    let grouped = parsed(&lab.call(&[&grouped[..], &options].concat()));
    let s = &grouped["statistics"];
    assert_eq!((&s["grouped_by"], &s["correction"]), (&json!(["Label"]), &json!("holm")));
    let names: Vec<_> = s["groups"].as_array().unwrap().iter().map(|g| g["names"][0].as_str().unwrap()).collect();
    assert_eq!(names, ["long", "same", "short"]);
    assert_eq!(s["baseline"], 2);
    let long = &s["comparisons"][0];
    assert_eq!((&long["candidate"], &long["verdict"]), (&json!(0), &json!("higher")));
    assert!(long["p_corrected"].as_f64() > long["p"].as_f64(), "{long}");

    let plain = ["compare", "short", "long", "same", "--correction", "none", "--json", "-"];
    let plain = parsed(&lab.call(&[&plain[..], &options].concat()));
    let long = &plain["statistics"]["comparisons"][0];
    assert_eq!(long["p_corrected"], long["p"]);
}

#[test]
fn a_ci_job_can_tell_worse_from_unclear() {
    let lab = two_configurations();
    lab.run(&["-q", "-n", "2", "-l", "few"], &["exit", "0"]);
    lab.set_wall_times("SELECT id FROM runs WHERE label = 'few'", 20.0);
    let validator = jsonschema::validator_for(&strict_schema(&lab)).unwrap();
    let check = |args: &[&str]| {
        let out = lab.try_call(&[&["compare"], args].concat());
        let errors = error(&out);
        (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap(), errors)
    };
    // 'long' takes about six times as long as 'short'.
    for (args, code, word) in [
        (&["short", "long", "--fail-on", "time.wall:50"][..], 1, "worse: "),
        (&["long", "short", "--fail-on", "time.wall:50"], 0, "not worse: "),
        (&["short", "long", "--fail-on", "time.wall:100000"], 0, "not worse: "),
        (&["short", "few", "--fail-on", "time.wall:50"], 3, "unclear: "),
        // The worst outcome decides.
        (&["short", "few", "long", "--fail-on", "time.wall:50"], 1, "unclear: "),
        (&["short", "long"], 0, ""),
    ] {
        let (found, text, errors) = check(args);
        assert_eq!(found, code, "{args:?}: {text}{errors}");
        assert_eq!(text.contains("Regression check"), !word.is_empty(), "{text}");
        assert!(text.contains(word), "{args:?}: {text}");
    }

    let (code, text, _) = check(&["short", "long", "--fail-on", "time.wall:50", "--json", "-"]);
    let document = parsed(&text);
    assert_valid(&validator, &document);
    let gate = &document["statistics"]["gate"][0];
    assert_eq!((code, &gate["metric"], &gate["outcome"]), (1, &json!("time.wall"), &json!("worse")));
    assert_eq!((&gate["candidate"], &gate["limit_pct"]), (&json!(1), &json!(50.0)));
    let (code, _, errors) = check(&["short", "long", "--fail-on", "time.wal:5"]);
    assert!(code == 2 && errors.contains("did you mean time.wall?"), "{errors}");
}

#[test]
fn unclear_comparisons_are_refused() {
    let lab = two_configurations();
    for (args, message) in [
        (&["compare", "short"][..], "at least one candidate"),
        (&["compare", "--by", "label"], "--baseline"),
        (&["compare", "--by", "label", "--baseline", "o"], "several groups match the baseline 'o'"),
        (&["compare", "--by", "label", "--baseline", "none"], "no group is the baseline 'none'"),
        (&["compare", "--by", "program", "--baseline", "hw"], "nothing to compare"),
        (&["export", "-f", "json", "--table", "summary"], "--table is only for CSV"),
        (&["export", "-f", "csv", "--table", "comparisons"], "need a baseline"),
        (&["export"], "--format"),
    ] {
        let out = lab.try_call(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", error(&out));
        assert!(error(&out).contains(message), "{args:?}: {}", error(&out));
    }
}

/// The column of a sheet or CSV file by its name.
fn at(header: &[String], name: &str) -> usize {
    header.iter().position(|c| c == name).unwrap_or_else(|| panic!("no column {name} in {header:?}"))
}

fn texts(row: &[Data]) -> Vec<String> {
    row.iter().map(|c| c.to_string()).collect()
}

fn csv_rows(lab: &Lab, args: &[&str]) -> (Vec<String>, Vec<Vec<String>>) {
    let text = lab.call(&[&["export", "-f", "csv"], args].concat());
    let mut reader = csv::Reader::from_reader(text.as_bytes());
    let header = reader.headers().unwrap().iter().map(String::from).collect();
    (header, reader.records().map(|r| r.unwrap().iter().map(String::from).collect()).collect())
}

#[test]
fn workbook_csv_and_json_say_the_same() {
    let lab = two_configurations();
    let groups = ["--by", "label", "--baseline", "short"];
    let json = lab.json(&[&groups[..], &["--samples"]].concat());
    let book = lab.path("out.xlsx");
    lab.call(&[&["export", "-f", "xlsx", "-o", "out.xlsx", "--samples"][..], &groups].concat());
    let names = open_workbook::<Xlsx<_>, _>(&book).unwrap().sheet_names();
    let sheets = ["Summary", "Charts", "Runs", "Sizes", "Samples", "Checks", "Quality", "Definitions", "Methods"]
        .map(String::from);
    assert_eq!(names, sheets);

    let summary = cells(&book, "Summary");
    let header = texts(&summary[0]);
    let (csv_header, csv_summary) = csv_rows(&lab, &[&groups[..], &["--table", "summary"]].concat());
    assert_eq!((&csv_header, csv_summary.len()), (&header, summary.len() - 1));
    let statistics = &json["statistics"];
    let mut compared = 0;
    for (sheet, csv) in summary[1..].iter().zip(&csv_summary) {
        let [label, metric, verdict] = ["label", "metric", "verdict"].map(|c| sheet[at(&header, c)].to_string());
        assert_eq!((&csv[at(&header, "label")], &csv[at(&header, "metric")]), (&label, &metric));
        let position = statistics["groups"].as_array().unwrap().iter().position(|g| g["names"][0] == label).unwrap();
        let expected = &statistics["groups"][position]["metrics"][&metric];
        // The sheet has readable units, the other two have base units.
        let (Some(median), csv_median) = (expected["median"].as_f64(), &csv[at(&header, "median")]) else {
            assert_eq!((&sheet[at(&header, "median")], csv[at(&header, "median")].as_str()), (&Data::Empty, ""));
            continue;
        };
        assert_eq!(csv_median.parse::<f64>().unwrap(), median, "{metric}");
        let factor = match sheet[at(&header, "unit")].to_string().as_str() {
            "ms" => 1e6,
            "us" => 1e3,
            "s" => 1e9,
            "KiB" | "KiB/s" => 1024.0,
            "MiB" | "MiB/s" => 1024.0 * 1024.0,
            "s/GiB" => 1e9 / (1024.0 * 1024.0 * 1024.0),
            _ => 1.0,
        };
        let shown = sheet[at(&header, "median")].as_f64_lossless();
        assert!((shown * factor - median).abs() <= median.abs() * 1e-12, "{metric}: {shown} {median}");
        assert_eq!(sheet[at(&header, "runs")].as_f64_lossless(), expected["runs"].as_f64().unwrap());

        let comparisons = statistics["comparisons"].as_array().unwrap();
        if let Some(c) = comparisons.iter().find(|c| c["metric"] == metric && c["candidate"] == position) {
            compared += 1;
            assert_eq!(c["verdict"], verdict);
            for (column, key) in [("change_pct", "change_pct"), ("p_corrected", "p_corrected"), ("p", "p")] {
                let found = sheet[at(&header, column)].clone();
                assert_eq!(
                    c[key].as_f64(),
                    (found != Data::Empty).then(|| found.as_f64_lossless()),
                    "{metric} {column}"
                );
                assert_eq!(c[key].as_f64(), csv[at(&header, column)].parse().ok(), "{metric} {column}");
            }
        }
    }
    assert_eq!(compared, statistics["comparisons"].as_array().unwrap().len());

    let runs = cells(&book, "Runs");
    assert_eq!(runs.len(), 14, "warmups and faulty runs are listed");
    let label = |group: &str| {
        let of_group = statistics["groups"].as_array().unwrap().iter().find(|g| g["names"][0] == group).unwrap();
        of_group["runs"].as_array().unwrap().len()
    };
    assert_eq!((label("short"), label("long")), (5, 6), "but do not count");
    let checks = cells(&book, "Checks").concat().iter().map(|c| c.to_string()).collect::<Vec<_>>().join("\n");
    for part in ["left out of the statistics: faulty", "left out of the statistics: warmup", "marked faulty: busy"] {
        assert!(checks.contains(part), "{part}\n{checks}");
    }
    let sizes = cells(&book, "Sizes");
    assert_eq!(sizes.len(), 1 + 7 * 2);
    assert_eq!(sizes[1][at(&texts(&sizes[0]), "logical_bytes")], Data::Float(5000.0));
    assert!(cells(&book, "Methods").concat().iter().any(|c| c.to_string().contains("Mann-Whitney")));
}

#[test]
fn experiments_say_the_same_in_every_format() {
    let lab = Lab::new();
    let file = format!(
        "version = 1\n[experiment]\nname = 'waits'\nruns = 6\norder = 'random'\nseed = 9007199254740993\n\
         [matrix]\nms = [5, 60]\nfile = ['/home/hunter2/a']\n[command]\nrun = ['{}', 'sleep', '{{ms}}']\n",
        common::binary("hw-workloads").display()
    );
    std::fs::write(lab.path("waits.toml"), file).unwrap();
    lab.call(&["bench", "waits.toml", "-q"]);
    for (value, ms) in [("5", 5.0), ("60", 60.0)] {
        lab.set_wall_times(&format!("SELECT run_id FROM factors WHERE name = 'ms' AND value = '{value}'"), ms);
    }
    lab.run(&["-l", "alone"], &["exit", "0"]);
    let options = ["--experiment", "waits", "--by", "factor:ms", "--baseline", "5", "--metric", "time.wall"];
    let json = lab.json(&options);
    let validator = jsonschema::validator_for(&strict_schema(&lab)).unwrap();
    assert_valid(&validator, &json);
    let comparison = &json["statistics"]["comparisons"][0];
    assert_eq!((&comparison["paired"], &comparison["verdict"]), (&json!(true), &json!("higher")));
    assert_eq!(comparison["p"], 2.0 / 64.0);
    assert_eq!(json["runs"][0]["experiment"]["seed"], "9007199254740993");
    let methods = json["statistics"]["methods"].to_string();
    assert!(methods.contains("signed-rank") && methods.contains("the seed 9007199254740993"), "{methods}");

    lab.call(&[&["export", "-f", "xlsx", "-o", "out.xlsx"][..], &options].concat());
    let sheet = cells(&lab.path("out.xlsx"), "Runs");
    let header = texts(&sheet[0]);
    let (csv_header, csv) = csv_rows(&lab, &["--experiment", "waits"]);
    let (long_header, long) = csv_rows(&lab, &["--experiment", "waits", "--table", "metrics"]);
    for (i, run) in json["runs"].as_array().unwrap().iter().enumerate() {
        let (place, id) = (&run["experiment"], run["id"].to_string());
        for (column, expected) in [
            ("experiment", place["id"].to_string()),
            ("position", place["position"].to_string()),
            ("block", place["block"].to_string()),
            ("experiment_name", "waits".to_string()),
            ("factor.ms", run["factors"]["ms"].as_str().unwrap().to_string()),
            ("factor.file", "/home/hunter2/a".to_string()),
        ] {
            assert_eq!(sheet[i + 1][at(&header, column)].to_string(), expected, "{column}");
            assert_eq!(csv[i][at(&csv_header, column)], expected, "{column}");
            let of_run = long.iter().find(|r| r[at(&long_header, "run")] == id).unwrap();
            assert_eq!(of_run[at(&long_header, column)], expected, "{column}");
        }
    }
    let summary = cells(&lab.path("out.xlsx"), "Summary");
    let column = at(&texts(&summary[0]), "paired");
    assert!(summary.iter().any(|r| r[column] == Data::String("true".into())));

    let redacted = lab.call(&["export", "-f", "json", "--redact", "--by", "factor:file"]);
    assert!(!redacted.contains("hunter2") && redacted.contains("\"file\": \"a\""), "{redacted}");
    // A run on its own belongs to no experiment.
    let alone = &lab.json(&["alone"])["runs"][0];
    assert!(alone.get("experiment").is_none() && alone.get("factors").is_none());
    assert!(!csv_rows(&lab, &["alone"]).0.contains(&"experiment".to_string()));
}

/// Integers and floats are the same number type in a workbook.
trait Number {
    fn as_f64_lossless(&self) -> f64;
}
impl Number for Data {
    #[track_caller]
    fn as_f64_lossless(&self) -> f64 {
        match self {
            Data::Float(v) => *v,
            Data::Int(v) => *v as f64,
            other => panic!("{other:?} is not a number"),
        }
    }
}

#[test]
fn csv_tables_hold_every_observation() {
    let lab = two_configurations();
    let json = lab.json(&["--samples"]);
    let runs = json["runs"].as_array().unwrap();

    let (header, rows) = csv_rows(&lab, &["--table", "metrics"]);
    assert_eq!(rows.len(), runs.iter().map(|r| r["metrics"].as_object().unwrap().len()).sum::<usize>());
    for row in &rows {
        let id: i64 = row[at(&header, "run")].parse().unwrap();
        let run = runs.iter().find(|r| r["id"] == id).unwrap();
        let metric = &run["metrics"][&row[at(&header, "metric")]];
        assert_eq!(metric["value"].as_f64(), row[at(&header, "value")].parse().ok());
        assert_eq!(metric["quality"], row[at(&header, "quality")]);
        assert_eq!(metric["reason"].as_str().unwrap_or(""), row[at(&header, "reason")]);
    }

    let (header, rows) = csv_rows(&lab, &["--table", "samples"]);
    assert_eq!(rows.len(), runs.iter().map(|r| r["samples"].as_array().unwrap().len()).sum::<usize>());
    let last = runs.last().unwrap()["samples"].as_array().unwrap().last().unwrap();
    assert_eq!(rows.last().unwrap()[at(&header, "t_ns")], last["t_ns"].to_string());
    assert_eq!(rows.last().unwrap()[at(&header, "cpu_us")], last["cpu_us"].to_string());

    let (header, rows) = csv_rows(&lab, &["--table", "sizes"]);
    assert_eq!(rows.len(), 14);
    assert_eq!(rows[0][at(&header, "logical_bytes")], "5000");
    // Alone, because the correction depends on how many metrics a system can measure.
    let compared = ["--table", "comparisons", "--by", "label", "--baseline", "short", "--metric", "time.wall"];
    let (header, rows) = csv_rows(&lab, &compared);
    assert!(rows.iter().any(|r| r[at(&header, "metric")] == "time.wall" && r[at(&header, "verdict")] == "higher"));
}

#[test]
fn the_same_store_gives_the_same_bytes() {
    let lab = two_configurations();
    let export = |name: &str, format: &str| {
        let options = ["--samples", "--by", "label", "--baseline", "short"];
        lab.call(&[&["export", "-f", format, "-o", name][..], &options].concat());
        std::fs::read(lab.path(name)).unwrap()
    };
    let first = (export("a.xlsx", "xlsx"), export("a.json", "json"));
    // File times in a workbook have a resolution of two seconds.
    std::thread::sleep(Duration::from_millis(2100));
    assert!(first == (export("b.xlsx", "xlsx"), export("b.json", "json")));
}

#[test]
fn hostile_text_stays_text() {
    let lab = Lab::new();
    let evil = "=HYPERLINK(\"http://x\",\"y\")";
    lab.run(&["-l", evil, "--note", "@SUM(A1)=+1+1", "--tag", "<b>"], &["exit", "0"]);
    lab.run(&["-l", "|<script>`", "--input", "=1=in"], &["exit", "0"]);
    lab.call(&["export", "-f", "xlsx", "--by", "label", "-o", "out.xlsx"]);
    let mut book: Xlsx<_> = open_workbook(lab.path("out.xlsx")).unwrap();
    for sheet in book.sheet_names() {
        let formulas = book.worksheet_formula(&sheet).unwrap();
        assert!(formulas.used_cells().next().is_none(), "{sheet} has a formula");
    }
    let runs = cells(&lab.path("out.xlsx"), "Runs");
    assert_eq!(runs[1][at(&texts(&runs[0]), "label")], Data::String(evil.into()));
    for table in ["runs", "metrics", "summary"] {
        let (header, rows) = csv_rows(&lab, &["--table", table, "--by", "label"]);
        for cell in rows.iter().flatten().chain(&header) {
            assert!(cell.parse::<f64>().is_ok() || !cell.starts_with(['=', '+', '-', '@']) || cell == "-", "{cell}");
        }
    }
    assert!(lab.call(&["export", "-f", "md"]).contains("=HYPERLINK"));
}

#[test]
fn redaction_reaches_every_format() {
    const SECRET: &str = "hunter2";
    let lab = Lab::new();
    let folder = lab.path(&format!("home-{SECRET}"));
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("in.bin"), "data").unwrap();
    let input = folder.join("in.bin");
    let input = input.to_str().unwrap();
    let env = format!("{SECRET}_TOKEN=x");
    let options =
        ["-l", "kept", "--cwd", folder.to_str().unwrap(), "--input", input, "--env", &env, "--ignore-failure"];
    // The second run gets a warning about the missing reboot.
    for _ in 0..2 {
        lab.run(&options, &["exit", "0", SECRET]);
    }
    let everything = lab.call(&["export", "-f", "json", "--by", "command"]);
    assert!(everything.matches(SECRET).count() > 5, "{everything}");

    for by in ["command", "program", "label"] {
        let text = lab.call(&["export", "-f", "json", "--redact", "--by", by, "--program", SECRET]);
        assert!(!text.contains(SECRET), "{text}");
        let text = lab.call(&["export", "-f", "json", "--redact", "--by", by]);
        assert!(!text.contains(SECRET) && text.contains("kept"), "{text}");
        lab.call(&["export", "-f", "xlsx", "--redact", "--by", by, "-o", "out.xlsx"]);
        let mut book: Xlsx<_> = open_workbook(lab.path("out.xlsx")).unwrap();
        for (sheet, range) in book.worksheets() {
            let found = range.used_cells().find(|(_, _, c)| c.to_string().contains(SECRET));
            assert!(found.is_none(), "{sheet}: {found:?}");
        }
        // The filters of a report are shown in it, and can hold secrets as well.
        let html = lab.call(&["report", "--redact", "--by", by, "--program", "workloads"]);
        assert!(!html.contains(SECRET) && !html.contains("--program") && html.contains("kept"), "{html}");
        lab.call(&["report", "--redact", "--by", by, "-f", "svg", "-o", by]);
        for file in std::fs::read_dir(lab.path(by)).unwrap() {
            assert!(!std::fs::read_to_string(file.unwrap().path()).unwrap().contains(SECRET), "{by}");
        }
    }
    for table in ["runs", "metrics", "samples", "sizes", "summary"] {
        assert!(!lab.call(&["export", "-f", "csv", "--redact", "--table", table]).contains(SECRET), "{table}");
    }
    assert!(!lab.call(&["export", "-f", "md", "--redact"]).contains(SECRET));
}
