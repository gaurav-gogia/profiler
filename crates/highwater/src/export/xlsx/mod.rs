//! Excel workbook. Always a new file; existing workbooks are never edited. The same runs give the
//! same bytes.
mod charts;

use crate::import::xlsx_legacy::{HEADERS, NOTES, NUMBER_COLUMNS};
use crate::metrics as m;
use crate::record::RunRecord;
use crate::report::tables::{
    self, CONTEXT, Cell, INFO, Placement, Table, Units, annotation_keys, context, distinct, info, note,
};
use crate::report::{Dataset, used_metrics};
use rust_xlsxwriter::{DocProperties, ExcelDateTime, Format, FormatAlign, Workbook, Worksheet, XlsxError};

/// Excel refuses longer cell text.
const MAX_TEXT: usize = 32_767;
const MAX_HEADER: usize = 255;
/// Rows below the header of a sheet.
const MAX_ROWS: usize = 1_048_575;
/// Coarser time series would no longer look like the run.
const FEWEST_POINTS: usize = 100;
/// Long commands must not push the numbers off the screen.
const MAX_WIDTH_PIXELS: u32 = 420;

#[derive(Debug, thiserror::Error)]
pub enum WorkbookError {
    #[error("{0} time series do not fit on one sheet")]
    TooManySeries(usize),
    #[error("{0} processes do not fit on one sheet")]
    TooManyProcesses(usize),
    #[error(transparent)]
    Library(#[from] XlsxError),
}

fn text(ws: &mut Worksheet, row: u32, col: u16, s: &str) -> Result<(), XlsxError> {
    if s.is_empty() {
        return Ok(());
    }
    let cut: String = s.chars().take(MAX_TEXT).collect();
    ws.write_string(row, col, cut).map(drop)
}

fn put(ws: &mut Worksheet, row: u32, col: u16, cell: &Cell) -> Result<(), XlsxError> {
    match cell {
        Cell::Empty => Ok(()),
        Cell::Number(v) => ws.write_number(row, col, *v).map(drop),
        Cell::Text(t) => text(ws, row, col, t),
    }
}

fn header(ws: &mut Worksheet, names: &[String]) -> Result<(), XlsxError> {
    let bold = Format::new().set_bold();
    for (i, name) in names.iter().enumerate() {
        ws.write_string_with_format(0, i as u16, name, &bold)?;
    }
    ws.set_freeze_panes(1, 0).map(drop)
}

fn fit_columns(ws: &mut Worksheet) {
    ws.set_autofit_max_width(MAX_WIDTH_PIXELS).autofit();
}

/// How a number is shown. The cell keeps every digit.
fn number_format(column: &str) -> Option<&'static str> {
    Some(match column {
        "median" | "interval_low" | "interval_high" | "mean" | "sd" | "min" | "max" | "value" | "time_s" => "#,##0.000",
        "sd_pct" | "change_pct" | "change_low_pct" | "change_high_pct" | "detectable_pct" => "0.0",
        "cliffs_delta" | "delta_low" | "delta_high" => "0.00",
        "p" | "p_corrected" => "0.0000",
        "logical_bytes" | "allocated_bytes" | "files" => "#,##0",
        "first_ns" | "last_ns" | "cpu_ns" | "rss_peak_bytes" | "read_bytes" | "written_bytes" => "#,##0",
        _ => return None,
    })
}

/// Fills a sheet with an Excel table that can be sorted and filtered.
fn table_sheet(ws: &mut Worksheet, name: &str, table: &Table) -> Result<(), XlsxError> {
    ws.set_name(name)?;
    let cut = |c: &String| c.chars().take(MAX_HEADER).collect::<String>();
    let columns = distinct(table.columns.iter().map(cut).collect());
    if table.rows.is_empty() {
        header(ws, &columns)?;
        fit_columns(ws);
        return Ok(());
    }
    for (col, column) in (0..).zip(&table.columns) {
        if let Some(format) = number_format(column) {
            ws.set_column_format(col, &Format::new().set_num_format(format))?;
        }
    }
    let formats: Vec<Option<Format>> =
        table.columns.iter().map(|c| number_format(c).map(|f| Format::new().set_num_format(f))).collect();
    for (row, cells) in (1..).zip(&table.rows) {
        for ((col, cell), format) in (0..).zip(cells).zip(&formats) {
            match (cell, format) {
                (Cell::Number(v), Some(format)) => ws.write_number_with_format(row, col, *v, format).map(drop)?,
                _ => put(ws, row, col, cell)?,
            }
        }
    }
    let captions: Vec<_> = columns.iter().map(|c| rust_xlsxwriter::TableColumn::new().set_header(c)).collect();
    // Excel refuses two tables with one name, and names with other characters.
    let id: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
    let style = rust_xlsxwriter::Table::new().set_name(format!("{id}Table")).set_columns(&captions);
    ws.add_table(0, 0, table.rows.len() as u32, columns.len() as u16 - 1, &style)?;
    ws.set_freeze_panes(1, 0)?;
    fit_columns(ws);
    Ok(())
}

/// Time of the newest run, so that the file does not depend on when it was written.
fn created(runs: &[RunRecord]) -> ExcelDateTime {
    let newest = runs.iter().map(|r| r.started_at.as_str()).max().unwrap_or_default();
    let seconds: String = newest.chars().take("2026-12-29T10:00:00".len()).collect();
    ExcelDateTime::parse_from_str(&seconds).unwrap_or_default()
}

/// `points` is the largest number of points per time series, or `None` to leave them out.
pub fn workbook(runs: &[RunRecord], data: &Dataset, points: Option<usize>) -> Result<Vec<u8>, WorkbookError> {
    let (legacy, own): (Vec<_>, Vec<_>) = runs.iter().partition(|r| r.is_legacy());
    let mut book = Workbook::new();
    book.set_properties(&DocProperties::new().set_creation_datetime(&created(runs)));

    let drawn = match points {
        None => Vec::new(),
        Some(wanted) => {
            let count = runs.iter().map(|r| crate::report::series::all(&r.samples).len()).sum::<usize>();
            let limit = wanted.min(MAX_ROWS / count.max(1));
            if limit < wanted.min(FEWEST_POINTS) {
                return Err(WorkbookError::TooManySeries(count));
            }
            tables::drawn(runs, limit)
        }
    };
    let samples = tables::samples_in_units(&drawn);

    table_sheet(book.add_worksheet(), "Summary", &tables::summary(data, Units::Readable))?;
    charts::sheet(book.add_worksheet(), data, runs, &samples)?;
    runs_sheet(book.add_worksheet(), &own)?;
    if own.iter().any(|r| !r.sizes.is_empty()) {
        table_sheet(book.add_worksheet(), "Sizes", &tables::sizes(runs))?;
    }
    if runs.iter().any(|r| r.processes.is_some()) {
        let processes = tables::processes(runs);
        if processes.rows.len() > MAX_ROWS {
            return Err(WorkbookError::TooManyProcesses(processes.rows.len()));
        }
        table_sheet(book.add_worksheet(), "Processes", &processes)?;
    }
    if points.is_some() {
        table_sheet(book.add_worksheet(), charts::SAMPLES, &samples.table)?;
    }
    let mut checks = tables::checks(data, runs);
    checks.rows.extend(tables::shortened(&drawn).map(|text| vec!["time series".into(), Cell::Empty, text.into()]));
    table_sheet(book.add_worksheet(), "Checks", &checks)?;
    quality_sheet(book.add_worksheet(), &own)?;
    definitions_sheet(book.add_worksheet())?;
    methods_sheet(book.add_worksheet(), data)?;
    if !legacy.is_empty() {
        legacy_sheet(book.add_worksheet(), &legacy)?;
    }
    Ok(book.save_to_buffer()?)
}

fn runs_sheet(ws: &mut Worksheet, runs: &[&RunRecord]) -> Result<(), XlsxError> {
    ws.set_name("Runs")?;
    let all = || runs.iter().copied();
    let (defs, keys) = (used_metrics(all()), annotation_keys(all()));
    let mut names: Vec<String> = INFO.iter().map(|s| s.to_string()).collect();
    names.extend(defs.iter().map(|d| format!("{} ({})", d.label, d.unit.as_str().replace('_', " "))));
    names.extend(keys.iter().map(|k| k.to_string()));
    names.extend(CONTEXT.map(String::from));
    let placement = Placement::of(all());
    names.extend(placement.columns());
    header(ws, &names)?;
    for (row, r) in (1..).zip(runs) {
        let cells = info(r)
            .into_iter()
            .chain(defs.iter().map(|d| r.value(d).into()))
            .chain(keys.iter().map(|k| note(r.annotations.get(*k))))
            .chain(context(r))
            .chain(placement.cells(r));
        for (col, cell) in (0..).zip(cells) {
            put(ws, row, col, &cell)?;
        }
    }
    if !runs.is_empty() {
        ws.autofilter(0, 0, runs.len() as u32, names.len() as u16 - 1)?;
    }
    fit_columns(ws);
    Ok(())
}

/// The original columns of profiler.py with their original values.
fn legacy_sheet(ws: &mut Worksheet, runs: &[&RunRecord]) -> Result<(), XlsxError> {
    ws.set_name("Legacy (Python)")?;
    header(ws, &HEADERS.map(String::from))?;
    for (row, r) in (1..).zip(runs) {
        text(ws, row, 0, &r.started_at)?;
        put(ws, row, 1, &note(r.label.as_ref()))?;
        ws.write_number(row, 2, r.interval_ns as f64 / 1e9)?;
        text(ws, row, 3, &r.program)?;
        text(ws, row, 4, &r.args.join(" "))?;
        for (col, def, scale) in NUMBER_COLUMNS {
            if let Some(v) = r.value(def) {
                ws.write_number(row, col as u16, v / scale)?;
            }
        }
        for (col, key) in NOTES {
            put(ws, row, col as u16, &note(r.annotations.get(key)))?;
        }
    }
    fit_columns(ws);
    Ok(())
}

fn quality_sheet(ws: &mut Worksheet, runs: &[&RunRecord]) -> Result<(), XlsxError> {
    ws.set_name("Quality")?;
    header(ws, &["run", "metric", "value", "unit", "quality", "source or reason"].map(String::from))?;
    let rows = runs.iter().flat_map(|r| r.metrics.iter().map(move |x| (r.id, x)));
    for (row, (id, x)) in (1..).zip(rows) {
        let cells: [Cell; 6] = [
            id.into(),
            x.def.id.into(),
            x.value().into(),
            x.def.unit.as_str().into(),
            x.quality.as_str().into(),
            (&*x.source).into(),
        ];
        for (col, cell) in (0..).zip(&cells) {
            put(ws, row, col, cell)?;
        }
    }
    fit_columns(ws);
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
    fit_columns(ws);
    Ok(())
}

fn methods_sheet(ws: &mut Worksheet, data: &Dataset) -> Result<(), XlsxError> {
    const TEXT_WIDTH: f64 = 110.0;
    ws.set_name("Methods")?;
    let facts = [("Runs", data.selection.clone()), ("Grouped by", data.headings.join(", "))];
    let methods = data.methods.iter().map(|p| ("Methods", p.clone()));
    let wrap = Format::new().set_text_wrap().set_align(FormatAlign::Top);
    let bold = Format::new().set_bold().set_align(FormatAlign::Top);
    for (row, (name, value)) in (0..).zip(facts.into_iter().chain(methods)) {
        ws.write_string_with_format(row, 0, name, &bold)?;
        let cut: String = value.chars().take(MAX_TEXT).collect();
        ws.write_string_with_format(row, 1, cut, &wrap)?;
    }
    ws.set_column_width(0, 14)?;
    ws.set_column_width(1, TEXT_WIDTH)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::Metric;
    use crate::report::tests::{dataset, runs};

    /// Only some systems measure this metric. The others store why it is missing.
    #[test]
    fn a_metric_without_any_value_is_no_error() {
        let mut runs = runs();
        for r in &mut runs {
            r.metrics.push(Metric::missing(m::MEM_CGROUP_PEAK, "not measured on this system"));
        }
        let mut data = dataset(&runs);
        assert_eq!(data.primary, [m::TIME_WALL], "nothing to draw");
        workbook(&runs, &data, Some(100)).unwrap();
        data.primary = vec![m::TIME_WALL, m::MEM_CGROUP_PEAK]; // named by the user
        workbook(&runs, &data, Some(100)).unwrap();
    }
}
