//! The `report` command: HTML and SVG files, read back.
#[allow(dead_code)]
mod common;
use common::{Lab, error, two_configurations};
use highwater::metrics;
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

const COMPARED: [&str; 4] = ["--by", "label", "--baseline", "short"];

fn parse(html: &str) -> Document<'_> {
    let options = ParsingOptions { allow_dtd: true, ..Default::default() };
    Document::parse_with_options(html, options).unwrap_or_else(|e| panic!("{e}\n{html}"))
}

fn text(node: Node) -> String {
    node.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect()
}

/// The rows of a table as cells by column. Exact values are used where a cell has one.
fn table(document: &Document, caption: &str) -> Vec<BTreeMap<String, String>> {
    let tables = || document.descendants().filter(|n| n.tag_name().name() == "table");
    let of = |table: Node| text(table.children().find(|n| n.tag_name().name() == "caption").unwrap());
    let found = tables().find(|t| of(*t) == caption);
    let found = found.unwrap_or_else(|| panic!("no table '{caption}' in {:?}", tables().map(of).collect::<Vec<_>>()));
    let rows: Vec<Node> = found.descendants().filter(|n| n.tag_name().name() == "tr").collect();
    let cells = |row: Node| -> Vec<String> {
        let exact = |cell: Node| cell.descendants().find_map(|n| n.attribute("value").map(String::from));
        row.children().map(|cell| exact(cell).unwrap_or_else(|| text(cell))).collect()
    };
    let header = cells(rows[0]);
    rows[1..].iter().map(|row| header.iter().cloned().zip(cells(*row)).collect()).collect()
}

#[test]
fn the_report_has_the_numbers_of_the_other_formats() {
    let lab = two_configurations();
    lab.call(&[&["report", "-o", "report.html"][..], &COMPARED].concat());
    let html = std::fs::read_to_string(lab.path("report.html")).unwrap();
    let document = parse(&html);
    let json = lab.json(&COMPARED);
    let statistics = &json["statistics"];
    let groups = statistics["groups"].as_array().unwrap();
    let comparisons = statistics["comparisons"].as_array().unwrap();

    let rows = table(&document, "Every metric by group");
    assert_eq!(rows.len(), groups.iter().map(|g| g["metrics"].as_object().unwrap().len()).sum::<usize>());
    let mut compared = 0;
    for row in &rows {
        let def = metrics::known().find(|d| d.label == row["Metric"]).unwrap();
        let position = groups.iter().position(|g| g["names"][0] == row["Group"].as_str()).unwrap();
        let expected = &groups[position]["metrics"][def.id];
        for (column, key) in [("Median", "median"), ("Min", "min"), ("Max", "max")] {
            assert_eq!(row[column].parse().ok(), expected[key].as_f64(), "{} {column}", def.id);
        }
        if let Some(c) = comparisons.iter().find(|c| c["metric"] == def.id && c["candidate"] == position) {
            compared += 1;
            assert_eq!(c["verdict"], row["Verdict"].as_str(), "{}", def.id);
            assert_eq!(row["Change"].parse().ok(), c["change_pct"].as_f64(), "{}", def.id);
            assert_eq!(row["p (Holm)"].parse().ok(), c["p_corrected"].as_f64(), "{}", def.id);
        }
    }
    assert_eq!(compared, comparisons.len());

    let runs = table(&document, "Every selected run");
    let stored = json["runs"].as_array().unwrap();
    assert_eq!((runs.len(), stored.len()), (13, 13), "warmups and faulty runs are listed");
    for (row, run) in runs.iter().zip(stored) {
        assert_eq!(row["Run"], run["id"].to_string());
        assert_eq!(row["Wall time"].parse().ok(), run["metrics"]["time.wall"]["value"].as_f64());
    }
    let sizes = table(&document, "Length of the files, before and after each run");
    assert_eq!((sizes.len(), sizes[0]["Before"].as_str()), (7, "5000"));
    for part in ["left out of the statistics: faulty", "marked faulty: busy", "Mann-Whitney"] {
        assert!(html.contains(part), "{part}");
    }
    let methods = statistics["methods"].as_array().unwrap();
    let paragraphs: Vec<_> = document.descendants().filter(|n| n.tag_name().name() == "p").map(text).collect();
    assert!(methods.iter().all(|m| paragraphs.iter().any(|p| m == p.as_str())), "{methods:?}");
}

#[test]
fn one_file_per_chart_and_the_same_bytes_every_time() {
    let lab = two_configurations();
    let files = |folder: &str| -> BTreeMap<String, String> {
        lab.call(&[&["report", "-f", "svg", "-o", folder][..], &COMPARED].concat());
        let read = |path: &Path| std::fs::read_to_string(path).unwrap();
        let entries = std::fs::read_dir(lab.path(folder)).unwrap().map(|e| e.unwrap());
        entries.map(|e| (e.file_name().into_string().unwrap(), read(&e.path()))).collect()
    };
    let first = files("a/charts");
    for name in ["time-wall-spread.svg", "time-wall-order.svg", "rss-tree-over-time.svg", "trade-off.svg"] {
        assert!(first.contains_key(name), "{name} in {:?}", first.keys());
    }
    for (name, svg) in &first {
        assert_eq!(Document::parse(svg).unwrap().root_element().tag_name().name(), "svg", "{name}");
    }
    assert!(first == files("b"));
    let html = || lab.call(&[&["report"], &COMPARED[..]].concat());
    assert!(html() == html());
}

#[test]
fn hostile_text_is_not_markup() {
    let lab = Lab::new();
    let evil = "</title></style><script>alert(1)</script><img src=x onerror=\"alert(1)\">";
    lab.run(&["-n", "3", "-l", evil, "--note", &format!("a={evil}"), "--tag", evil], &["exit", "0"]);
    lab.run(&["-n", "3", "-l", "plain"], &["exit", "0"]);
    let html = lab.call(&["report", "--by", "label", "--baseline", "plain", "--title", evil]);
    let document = parse(&html);
    let names: Vec<_> = document.descendants().map(|n| n.tag_name().name()).collect();
    assert!(!names.contains(&"script") && !names.contains(&"img"), "{names:?}");
    assert!(document.descendants().flat_map(|n| n.attributes()).all(|a| !a.name().starts_with("on")));
    assert!(document.descendants().any(|n| n.tag_name().name() == "h1" && text(n) == evil));
    let policies = document.descendants().filter(|n| n.attribute("http-equiv") == Some("Content-Security-Policy"));
    let policies: Vec<_> = policies.filter_map(|n| n.attribute("content")).collect();
    assert!(policies.len() == 1 && policies[0].starts_with("default-src 'none'; "), "{policies:?}");
}

#[test]
fn unclear_requests_are_refused() {
    let lab = Lab::new();
    lab.run(&["-l", "one"], &["exit", "0"]);
    for (args, message) in [
        (&["report", "-f", "svg"][..], "SVG charts need a folder"),
        (&["report", "--baseline", "none", "--by", "label", "-o", "x"], "no group is the baseline 'none'"),
        (&["report", "-f", "pdf", "-o", "x"], "invalid value 'pdf'"),
        (&["report", "--label", "two", "-o", "x"], "no"),
    ] {
        let out = lab.try_call(args);
        assert!(!out.status.success() && error(&out).contains(message), "{args:?}: {}", error(&out));
        assert!(!lab.path("x").exists(), "{args:?}");
    }
}

#[test]
fn old_and_imported_runs_have_a_report() {
    let lab = Lab::new();
    std::fs::write(lab.path("highwater.db"), include_bytes!("data/store-v1.db")).unwrap();
    std::fs::write(lab.path("legacy.xlsx"), include_bytes!("data/legacy.xlsx")).unwrap();
    lab.call(&["import", "legacy.xlsx"]);
    let html = lab.call(&["report"]);
    let runs = table(&parse(&html), "Every selected run");
    let json: Value = lab.json(&[]);
    assert_eq!(runs.len(), json["runs"].as_array().unwrap().len());
    assert!(runs.iter().all(|r| r["Since boot"] == "not recorded"), "{runs:?}");
    assert!(runs.iter().any(|r| r["Result"] == "imported"));
}
