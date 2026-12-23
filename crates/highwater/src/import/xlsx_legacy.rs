//! Workbooks written by profiler.py.
use crate::metrics::{self as m, Def, Metric, Quality};
use crate::record::{LEGACY_BACKEND, RunRecord};
use calamine::{Data, Reader, open_workbook_auto};
use std::path::Path;

pub const HEADERS: [&str; 18] = [
    "Timestamp",
    "Run Label",
    "Sample Rate (s)",
    "Program",
    "Program Args",
    "Execution Time (s)",
    "Peak CPU (%)",
    "Avg CPU (%)",
    "Peak RAM (bytes)",
    "Avg RAM (bytes)",
    "Peak Threads",
    "Avg Threads",
    "Peak IO Read (bytes)",
    "Avg IO Read (bytes)",
    "Peak IO Write (bytes)",
    "Avg IO Write (bytes)",
    "Original File Size",
    "Size in DB",
];

/// Column, metric, and factor from the column's unit to the metric's unit.
pub const NUMBER_COLUMNS: [(usize, &Def, f64); 11] = [
    (5, m::LEGACY_TIME, 1e9),
    (6, m::LEGACY_CPU_PEAK, 1.0),
    (7, m::LEGACY_CPU_AVG, 1.0),
    (8, m::LEGACY_RAM_PEAK, 1.0),
    (9, m::LEGACY_RAM_AVG, 1.0),
    (10, m::LEGACY_THREADS_PEAK, 1.0),
    (11, m::LEGACY_THREADS_AVG, 1.0),
    (12, m::LEGACY_READ_PEAK, 1.0),
    (13, m::LEGACY_READ_AVG, 1.0),
    (14, m::LEGACY_WRITE_PEAK, 1.0),
    (15, m::LEGACY_WRITE_AVG, 1.0),
];

/// Columns filled in by hand. They become annotations.
pub const NOTES: [(usize, &str); 2] = [(16, "Original File Size"), (17, "Size in DB")];

fn as_text(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        // profiler.py wrote text, but Excel converts dates that someone edited.
        Data::DateTime(d) => {
            let (year, month, day, h, m, s, _) = d.to_ymd_hms_milli();
            format!("{year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02}")
        }
        other => other.to_string(),
    }
}

fn as_number(cell: &Data) -> Option<f64> {
    match cell {
        Data::Int(n) => Some(*n as f64),
        Data::Float(n) => Some(*n),
        Data::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Reads every row of the first sheet with the expected header.
pub fn read(path: &Path) -> Result<Vec<RunRecord>, String> {
    let mut book = open_workbook_auto(path).map_err(|e| format!("cannot open '{}': {e}", path.display()))?;
    for (_, range) in book.worksheets() {
        let mut rows = range.rows();
        let Some(header) = rows.next() else { continue };
        if header.len() < HEADERS.len() || !header.iter().zip(HEADERS).all(|(c, h)| as_text(c).trim() == h) {
            continue;
        }
        return Ok(rows.filter(|r| r.iter().any(|c| !as_text(c).is_empty())).map(record).collect());
    }
    Err(format!("'{}' has no sheet with the columns that profiler.py writes", path.display()))
}

fn record(row: &[Data]) -> RunRecord {
    let cell = |i: usize| row.get(i).unwrap_or(&Data::Empty);
    let optional = |i: usize| Some(as_text(cell(i))).filter(|s| !s.is_empty());
    let metrics = NUMBER_COLUMNS
        .iter()
        .map(|&(col, def, scale)| {
            // Python rounded to four decimals, so rounding to whole units restores the value.
            let round = |v: f64| if def.unit.is_integral() { v.round() } else { v };
            let value = as_number(cell(col)).map(|v| round(v * scale));
            Metric::from_option(def, value, Quality::Sampled, "profiler.py", "empty in the workbook")
        })
        .collect();
    RunRecord {
        label: optional(1),
        annotations: NOTES.iter().filter_map(|&(col, key)| Some((key.to_string(), optional(col)?))).collect(),
        started_at: as_text(cell(0)),
        program: as_text(cell(3)),
        args: optional(4).into_iter().collect(),
        backend: LEGACY_BACKEND.into(),
        interval_ns: (as_number(cell(2)).unwrap_or(0.0) * 1e9).round() as u64,
        tool_version: "profiler.py".into(),
        metrics,
        ..Default::default()
    }
}
