//! Excel workbook. Always a new file; existing workbooks are never edited.
use super::table::{CONTEXT, INFO, annotation_keys, context, info, used_metrics};
use crate::import::xlsx_legacy::{HEADERS, NOTES, NUMBER_COLUMNS};
use crate::metrics as m;
use crate::record::RunRecord;
use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError};

/// Excel refuses longer cell text.
const MAX_TEXT: usize = 32_767;

fn text(ws: &mut Worksheet, row: u32, col: u16, s: &str) -> Result<(), XlsxError> {
    if s.is_empty() {
        return Ok(());
    }
    let cut: String = s.chars().take(MAX_TEXT).collect();
    ws.write_string(row, col, cut).map(drop)
}

/// Writes numbers as numbers and everything else as text.
fn auto(ws: &mut Worksheet, row: u32, col: u16, s: &str) -> Result<(), XlsxError> {
    match s.parse::<f64>() {
        // Only if nothing is lost, so "007" and "1e999" stay text.
        Ok(n) if n.to_string() == s => ws.write_number(row, col, n).map(drop),
        _ => text(ws, row, col, s),
    }
}

fn header(ws: &mut Worksheet, names: &[String]) -> Result<(), XlsxError> {
    let bold = Format::new().set_bold();
    for (i, name) in names.iter().enumerate() {
        ws.write_string_with_format(0, i as u16, name, &bold)?;
    }
    ws.set_freeze_panes(1, 0).map(drop)
}

pub fn workbook(runs: &[RunRecord]) -> Result<Vec<u8>, XlsxError> {
    let (legacy, own): (Vec<_>, Vec<_>) = runs.iter().cloned().partition(RunRecord::is_legacy);
    let mut book = Workbook::new();
    runs_sheet(book.add_worksheet(), &own)?;
    if !legacy.is_empty() {
        legacy_sheet(book.add_worksheet(), &legacy)?;
    }
    quality_sheet(book.add_worksheet(), &own)?;
    definitions_sheet(book.add_worksheet())?;
    book.save_to_buffer()
}

fn runs_sheet(ws: &mut Worksheet, runs: &[RunRecord]) -> Result<(), XlsxError> {
    ws.set_name("Runs")?;
    let (defs, keys) = (used_metrics(runs), annotation_keys(runs));
    let mut names: Vec<String> = INFO.iter().map(|s| s.to_string()).collect();
    names.extend(defs.iter().map(|d| format!("{} ({})", d.label, d.unit.as_str().replace('_', " "))));
    names.extend(keys.iter().map(|k| k.to_string()));
    names.extend(CONTEXT.map(String::from));
    header(ws, &names)?;
    for (row, r) in (1..).zip(runs) {
        for (col, v) in (0..).zip(info(r)) {
            // Labels and commands stay text even if they look like numbers.
            if matches!(INFO[usize::from(col)], "id" | "group" | "interval_ns" | "exit") {
                auto(ws, row, col, &v)?;
            } else {
                text(ws, row, col, &v)?;
            }
        }
        let first = INFO.len() as u16;
        for (col, d) in (first..).zip(&defs) {
            if let Some(v) = r.value(d) {
                ws.write_number(row, col, v)?;
            }
        }
        for (col, k) in (first + defs.len() as u16..).zip(&keys) {
            auto(ws, row, col, r.annotations.get(*k).map_or("", String::as_str))?;
        }
        for (col, v) in (first + (defs.len() + keys.len()) as u16..).zip(context(r)) {
            auto(ws, row, col, &v)?;
        }
    }
    ws.autofit();
    Ok(())
}

/// The original columns of profiler.py with their original values.
fn legacy_sheet(ws: &mut Worksheet, runs: &[RunRecord]) -> Result<(), XlsxError> {
    ws.set_name("Legacy (Python)")?;
    header(ws, &HEADERS.map(String::from))?;
    for (row, r) in (1..).zip(runs) {
        text(ws, row, 0, &r.started_at)?;
        auto(ws, row, 1, r.label.as_deref().unwrap_or(""))?;
        ws.write_number(row, 2, r.interval_ns as f64 / 1e9)?;
        text(ws, row, 3, &r.program)?;
        text(ws, row, 4, &r.args.join(" "))?;
        for (col, def, scale) in NUMBER_COLUMNS {
            if let Some(v) = r.value(def) {
                ws.write_number(row, col as u16, v / scale)?;
            }
        }
        for (col, key) in NOTES {
            auto(ws, row, col as u16, r.annotations.get(key).map_or("", String::as_str))?;
        }
    }
    ws.autofit();
    Ok(())
}

fn quality_sheet(ws: &mut Worksheet, runs: &[RunRecord]) -> Result<(), XlsxError> {
    ws.set_name("Quality")?;
    header(ws, &["run", "metric", "value", "unit", "quality", "source or reason"].map(String::from))?;
    let rows = runs.iter().flat_map(|r| r.metrics.iter().map(move |x| (r.id, x)));
    for (row, (id, x)) in (1..).zip(rows) {
        if let Some(id) = id {
            ws.write_number(row, 0, id as f64)?;
        }
        text(ws, row, 1, x.def.id)?;
        if let Some(v) = x.value() {
            ws.write_number(row, 2, v)?;
        }
        text(ws, row, 3, x.def.unit.as_str())?;
        text(ws, row, 4, x.quality.as_str())?;
        text(ws, row, 5, &x.source)?;
    }
    ws.autofit();
    Ok(())
}

fn definitions_sheet(ws: &mut Worksheet) -> Result<(), XlsxError> {
    ws.set_name("Definitions")?;
    header(ws, &["metric", "name", "unit", "meaning"].map(String::from))?;
    for (row, d) in (1..).zip(m::known()) {
        for (col, cell) in (0..).zip([d.id, d.label, d.unit.as_str(), d.help]) {
            text(ws, row, col, cell)?;
        }
    }
    ws.autofit();
    Ok(())
}
