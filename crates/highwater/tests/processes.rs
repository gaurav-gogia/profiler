//! What the single processes of a run used: against known trees, and in every output.
#[allow(dead_code)]
mod common;
use calamine::Data;
use common::{Lab, binary, cells, error, run};
use serde_json::Value;

/// The options that choose each way of accounting on this system.
const BACKENDS: &[&[&str]] =
    if cfg!(target_os = "linux") { &[&["--backend", "cgroup"], &["--backend", "proc"]] } else { &[&[]] };

fn list(run: &Value) -> &Vec<Value> {
    run["processes"]["list"].as_array().unwrap_or_else(|| panic!("no list of processes: {run}"))
}

fn sum(run: &Value, key: &str) -> f64 {
    list(run).iter().filter_map(|p| p[key].as_f64()).sum()
}

/// What must hold for every list, however little was seen.
#[track_caller]
fn assert_consistent(run: &Value) {
    let processes = list(run);
    let main = &processes[0];
    assert!(main["parent"].is_null() && main["name"].as_str().unwrap().starts_with("hw-workloads"), "{main}");
    let wall = run["metrics"]["time.wall"]["value"].as_f64().unwrap();
    for (i, p) in processes.iter().enumerate() {
        assert!(p["parent"].as_u64().is_none_or(|parent| (parent as usize) < i), "{p}");
        let (first, last) = (p["first_ns"].as_f64().unwrap(), p["last_ns"].as_f64().unwrap());
        assert!(first <= last && last <= wall * 1.1 + 50e6, "{p} in a run of {wall} ns");
    }
    let total = run["metrics"]["cpu.total"]["value"].as_f64().unwrap();
    let (attributed, rest) = (sum(run, "cpu_ns"), run["processes"]["not_attributed_cpu_ns"].as_f64().unwrap());
    assert!(attributed <= total * 1.01, "{attributed} of {total} ns");
    assert!((attributed + rest - total).abs() <= total * 0.01, "{attributed} + {rest} is not {total}");
}

#[test]
fn a_known_tree() {
    for backend in BACKENDS {
        // 1 + 3 + 6 processes.
        let r = run(backend, &["tree", "3", "2"]);
        assert_consistent(&r.json);
        let found = list(&r.json);
        assert!(found.len() <= 10, "{backend:?}: {found:?}");
        if cfg!(windows) {
            let with_parent = |parent: Option<u64>| found.iter().filter(|p| p["parent"].as_u64() == parent).count();
            assert_eq!((found.len(), with_parent(None), with_parent(Some(0))), (10, 1, 3), "{found:?}");
            assert_eq!(sum(&r.json, "written_bytes"), 1_000_000.0);
            assert_eq!(
                (&r.json["processes"]["quality"], &r.json["processes"]["unlisted"]),
                (&"exact".into(), &0.into())
            );
            let rest = r.json["processes"]["not_attributed_cpu_ns"].as_f64().unwrap();
            assert!(rest < 0.05 * r.value("cpu.total"), "{rest}");
        }
    }
}

#[test]
fn the_main_process_is_attributed_even_if_no_sample_saw_it() {
    for backend in BACKENDS {
        let r = run(&[backend, &["--interval", "2s"][..]].concat(), &["cpu", "1", "400"]);
        assert_consistent(&r.json);
        assert_eq!(list(&r.json).len(), 1);
        let rest = r.json["processes"]["not_attributed_cpu_ns"].as_f64().unwrap();
        // Linux counts in steps of 10 ms. macOS has only samples.
        if !cfg!(target_os = "macos") {
            assert!(rest < 0.1 * r.value("cpu.total"), "{backend:?}: {rest}");
        }
    }
}

/// Children that live long enough to be sampled.
#[test]
#[cfg(unix)]
fn sampled_children_belong_to_their_parent() {
    for backend in BACKENDS {
        let program = binary("hw-workloads");
        let program = program.to_str().unwrap();
        let script = format!("for i in 1 2 3; do '{program}' cpu 1 400; done; true");
        let out = std::process::Command::new(binary("highwater"))
            .args(
                [&["run", "--no-store", "--stdout", "null", "--json", "-"], *backend, &["--", "sh", "-c", &script]]
                    .concat(),
            )
            .output()
            .unwrap();
        let r = common::finish(out);
        let found = list(&r.json);
        let children: Vec<_> = found.iter().filter(|p| p["name"] == "hw-workloads").collect();
        // On macOS `sh` starts another shell in its place.
        assert!(["sh", "bash"].contains(&found[0]["name"].as_str().unwrap()), "{backend:?}: {found:?}");
        assert_eq!(children.len(), 3, "{backend:?}: {found:?}");
        assert!(children.iter().all(|p| p["parent"] == 0), "{found:?}");
        let (attributed, total) = (sum(&r.json, "cpu_ns"), r.value("cpu.total"));
        assert!((0.7 * total..=1.01 * total).contains(&attributed), "{backend:?}: {attributed} of {total}");
        // The shell has waited for its children, so the kernel has mixed their IO into its own.
        assert!(found[0]["read_bytes"].is_null(), "{}", found[0]);
    }
}

#[test]
fn short_processes_are_listed_or_counted_as_a_gap() {
    for backend in BACKENDS {
        let r = run(backend, &["short-lived", "30"]);
        assert_consistent(&r.json);
        if cfg!(windows) {
            assert_eq!(list(&r.json).len(), 31);
        }
    }
}

#[test]
fn every_format_has_the_same_processes() {
    let lab = Lab::new();
    lab.run(&["-l", "tree"], &["tree", "2", "1"]);
    lab.run(&["--no-processes"], &["exit", "0"]);
    let json = lab.json(&["--processes"]);
    let run = &json["runs"][0];
    assert_consistent(run);
    assert!(json["runs"][1].get("processes").is_none(), "not recorded is not the same as none");
    assert!(lab.json(&[])["runs"][0].get("processes").is_none(), "only on request");

    let rows = lab.call(&["export", "-f", "csv", "--table", "processes"]);
    let mut reader = csv::Reader::from_reader(rows.as_bytes());
    let header: Vec<String> = reader.headers().unwrap().iter().map(String::from).collect();
    let rows: Vec<Vec<String>> = reader.records().map(|r| r.unwrap().iter().map(String::from).collect()).collect();
    lab.call(&["export", "-f", "xlsx", "--processes", "-o", "out.xlsx"]);
    let sheet = cells(&lab.path("out.xlsx"), "Processes");
    let at = |name: &str| header.iter().position(|c| c == name).unwrap_or_else(|| panic!("{name} in {header:?}"));
    assert_eq!((rows.len(), sheet.len()), (list(run).len(), list(run).len() + 1));
    for (i, p) in list(run).iter().enumerate() {
        assert_eq!((&rows[i][at("run")], &rows[i][at("seq")]), (&"1".to_string(), &i.to_string()));
        assert_eq!(p["name"], rows[i][at("name")]);
        assert_eq!(sheet[i + 1][at("name")], Data::String(rows[i][at("name")].clone()));
        for (column, key) in [
            ("parent_seq", "parent"),
            ("pid", "pid"),
            ("first_ns", "first_ns"),
            ("last_ns", "last_ns"),
            ("cpu_ns", "cpu_ns"),
            ("rss_peak_bytes", "rss_peak_bytes"),
            ("read_bytes", "read_bytes"),
            ("written_bytes", "written_bytes"),
        ] {
            assert_eq!(p[key].as_f64(), rows[i][at(column)].parse().ok(), "{column}");
            let cell = match &sheet[i + 1][at(column)] {
                Data::Empty => None,
                cell => Some(cell.to_string().parse::<f64>().unwrap()),
            };
            assert_eq!(p[key].as_f64(), cell, "{column}");
        }
    }

    let text = lab.call(&["show", "1", "--processes"]);
    assert!(text.contains("Processes") && text.contains("hw-workloads"), "{text}");
    let several = lab.try_call(&["show", "1..2", "--processes"]);
    assert_eq!(several.status.code(), Some(2), "{}", error(&several));
    assert!(lab.call(&["report", "1"]).contains("hw-workloads"));
    assert!(lab.call(&["report", "2"]).contains("were not recorded"));
}

#[test]
fn hostile_process_names_stay_text() {
    let lab = Lab::new();
    let name = format!("=1+2&x{}", std::env::consts::EXE_SUFFIX);
    let program = lab.path(&name);
    std::fs::copy(binary("hw-workloads"), &program).unwrap();
    let out = lab.try_call(&["run", "--", program.to_str().unwrap(), "exit", "0"]);
    assert!(out.status.success(), "{}", error(&out));
    assert_eq!(lab.json(&["--processes"])["runs"][0]["processes"]["list"][0]["name"], name);
    let csv = lab.call(&["export", "-f", "csv", "--table", "processes"]);
    assert!(csv.contains(&format!(",'{name},")), "{csv}");
    lab.call(&["export", "-f", "xlsx", "--processes", "-o", "out.xlsx"]);
    assert_eq!(cells(&lab.path("out.xlsx"), "Processes")[1][4], Data::String(name.clone()));
    let html = lab.call(&["report", "1"]);
    assert!(html.contains("=1+2&amp;x") && !html.contains("=1+2&x"), "{html}");
}
