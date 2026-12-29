//! CSV and Markdown.
use crate::metrics as m;
use crate::record::RunRecord;
use crate::report::tables::{CONTEXT, Cell, INFO, Placement, Table, annotation_keys, context, info};
use crate::report::used_metrics;
use crate::ui::units;

/// Spreadsheet programs run text that starts like this as a formula.
const FORMULA_STARTS: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// Text that a spreadsheet would run gets a leading apostrophe. Numbers stay as they are.
fn harmless(text: String) -> String {
    let is_number = || text.parse::<f64>().is_ok_and(f64::is_finite);
    if text.starts_with(FORMULA_STARTS) && !is_number() { format!("'{text}") } else { text }
}

pub fn csv(table: &Table) -> csv::Result<Vec<u8>> {
    let mut out = csv::Writer::from_writer(Vec::new());
    out.write_record(table.columns.iter().map(|c| harmless(c.clone())))?;
    for row in &table.rows {
        out.write_record(row.iter().map(|cell| match cell {
            Cell::Empty => String::new(),
            Cell::Number(v) => v.to_string(),
            Cell::Text(t) => harmless(t.clone()),
        }))?;
    }
    out.into_inner().map_err(|e| e.into_error().into())
}

/// One row per run. Values in base units. Each metric has a second column with its quality.
pub fn runs(runs: &[RunRecord]) -> Table {
    let (defs, keys) = (used_metrics(runs.iter()), annotation_keys(runs.iter()));
    let mut columns: Vec<String> = INFO.iter().map(|s| s.to_string()).collect();
    columns.extend(defs.iter().flat_map(|d| [d.id.to_string(), format!("{}.quality", d.id)]));
    columns.extend(keys.iter().map(|k| format!("note.{k}")));
    columns.extend(CONTEXT.map(String::from));
    let placement = Placement::of(runs.iter());
    columns.extend(placement.columns());
    let mut table = Table::new(columns);
    for r in runs {
        let mut row = info(r).to_vec();
        for d in &defs {
            let metric = r.metric(d);
            row.push(metric.and_then(|x| x.value()).into());
            row.push(metric.map(|x| x.quality.as_str()).into());
        }
        row.extend(keys.iter().map(|k| r.annotations.get(*k).cloned().into()));
        row.extend(context(r));
        row.extend(placement.cells(r));
        table.rows.push(row);
    }
    table
}

/// Text that a Markdown reader shows as it is, inside a table.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\r' => out.push(' '),
            '\\' | '|' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~' | '#' => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out
}

/// Code inside a table. The fence is longer than any run of backticks in the text.
fn code(text: &str) -> String {
    let text = text.replace(['\n', '\r'], " ").replace('|', "\\|");
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if longest > 0 { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// Headline metrics in readable units.
pub fn markdown(runs: &[RunRecord]) -> String {
    let defs: Vec<_> = used_metrics(runs.iter()).into_iter().filter(|d| d.headline).collect();
    let mut out = String::from("| Run | Label | Command |");
    defs.iter().for_each(|d| out += &format!(" {} |", d.label));
    out += "\n|---:|---|---|";
    out += &"---:|".repeat(defs.len());
    out.push('\n');
    for r in runs {
        let id = r.id.map(|i| i.to_string()).unwrap_or_default();
        let marks: Vec<_> = r.marks.iter().map(|m| m.mark.as_str()).collect();
        let label = r.label.as_deref().unwrap_or("");
        let label = if marks.is_empty() { label.into() } else { format!("{label} ({})", marks.join(" ")) };
        out += &format!("| {id} | {} | {} |", plain(label.trim()), code(&r.command()));
        for d in &defs {
            // The same marks as in the terminal report: ~ sampled, ? estimated.
            out += &match r.metric(d).and_then(|x| Some((x.value()?, x.quality))) {
                Some((v, m::Quality::Exact)) => format!(" {} |", units::value(v, d.unit)),
                Some((v, m::Quality::Sampled)) => format!(" ~{} |", units::value(v, d.unit)),
                Some((v, _)) => format!(" {} ? |", units::value(v, d.unit)),
                None => " n/a |".into(),
            };
        }
        out.push('\n');
    }
    out + "\n`~` sampled, `?` estimated, everything else exact.\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{Metric, Quality};

    fn text(table: &Table) -> String {
        String::from_utf8(csv(table).unwrap()).unwrap()
    }

    #[test]
    fn missing_values_are_empty_not_zero() {
        let run = RunRecord {
            program: "a,b".into(),
            metrics: vec![
                Metric::new(m::TIME_WALL, 2e9, Quality::Exact, "x"),
                Metric::missing(m::RSS_TREE_PEAK, "none"),
            ],
            ..Default::default()
        };
        let text = text(&runs(std::slice::from_ref(&run)));
        assert!(text.contains("\"a,b\""), "{text}");
        assert!(text.trim_end().ends_with("2000000000,exact,,unavailable,,,,"), "{text}");
        let md = markdown(&[run]);
        assert!(md.contains("| 2.000 s | n/a |"), "{md}");
    }

    #[test]
    fn text_never_becomes_a_formula() {
        for (cell, expected) in [
            ("=1+1", "'=1+1"),
            ("+cmd|' /C calc'!A0", "'+cmd|' /C calc'!A0"),
            ("-n", "'-n"),
            ("@SUM(A1)", "'@SUM(A1)"),
            ("\t=1", "'\t=1"),
            ("-1.5", "-1.5"),
            ("-inf", "'-inf"),
            ("a=1", "a=1"),
            ("", ""),
        ] {
            assert_eq!(harmless(cell.into()), expected);
        }
        let mut table = Table::new(["=evil"]);
        table.rows.push(vec![Cell::Number(-3.0)]);
        assert_eq!(text(&table), "'=evil\n-3\n");
    }

    #[test]
    fn markdown_shows_hostile_text_as_text() {
        assert_eq!(plain("<img src=x>|a\nb"), "\\<img src=x\\>\\|a b");
        assert_eq!(plain("[a](b) `c`"), "\\[a\\](b) \\`c\\`");
        assert_eq!(code("a|b"), "`a\\|b`");
        assert_eq!(code("a ``b`"), "``` a ``b` ```");
    }
}
