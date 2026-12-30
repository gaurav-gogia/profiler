//! Native charts that can be edited in Excel. The numbers of every chart stand next to it, so it
//! can be read without colors.
use super::{XlsxError, text};
use crate::chart::COLORS;
use crate::metrics::{self as m, Def};
use crate::record::RunRecord;
use crate::report::Dataset;
use crate::report::series::{CPU, RSS};
use crate::report::tables::ScaledSamples;
use crate::ui::report::fit;
use rust_xlsxwriter::{
    Chart, ChartErrorBars, ChartErrorBarsType, ChartFont, ChartFormat, ChartLegendPosition, ChartLine,
    ChartLineDashType, ChartMarker, ChartMarkerType, ChartRange, ChartSolidFill, ChartType, Format, Worksheet,
};
use std::collections::HashMap;

const NAME: &str = "Charts";
pub const SAMPLES: &str = "Samples";

/// The colors of the report. Each has its own marker and dash.
const STYLES: [(&str, ChartMarkerType, ChartLineDashType); 6] = [
    (COLORS[0], ChartMarkerType::Circle, ChartLineDashType::Solid),
    (COLORS[1], ChartMarkerType::Square, ChartLineDashType::Dash),
    (COLORS[2], ChartMarkerType::Triangle, ChartLineDashType::RoundDot),
    (COLORS[3], ChartMarkerType::Diamond, ChartLineDashType::LongDash),
    (COLORS[4], ChartMarkerType::Star, ChartLineDashType::DashDot),
    (COLORS[5], ChartMarkerType::X, ChartLineDashType::LongDashDot),
];
const GRID: &str = "#D9D9D9";
const INK: &str = "#404040";
/// More columns cannot be labelled.
const MOST_COLUMNS: usize = 40;

const CHART_COLUMN: u16 = 9;
const CHART_WIDTH: u32 = 720;
const CHART_HEIGHT: u32 = 380;
/// Rows that a chart covers, with a gap below it.
const CHART_ROWS: u32 = 21;

/// Writes blocks of numbers with their charts from top to bottom.
struct Page<'a> {
    ws: &'a mut Worksheet,
    row: u32,
}

impl Page<'_> {
    fn heading(&mut self, title: &str, columns: &[&str]) -> Result<u32, XlsxError> {
        let (large, bold) = (Format::new().set_bold().set_font_size(13), Format::new().set_bold());
        self.ws.write_string_with_format(self.row, 0, title, &large)?;
        for (col, name) in (0..).zip(columns) {
            self.ws.write_string_with_format(self.row + 1, col, *name, &bold)?;
        }
        Ok(self.row + 2)
    }

    fn insert(&mut self, mut chart: Chart, title: &str, rows: usize) -> Result<(), XlsxError> {
        chart.set_width(CHART_WIDTH).set_height(CHART_HEIGHT).set_alt_text(title);
        chart.title().set_name(title).set_font(ChartFont::new().set_size(12).set_color(INK));
        self.ws.insert_chart(self.row, CHART_COLUMN, &chart)?;
        self.row += CHART_ROWS.max(rows as u32 + 4);
        Ok(())
    }

    fn note(&mut self, text_: &str) -> Result<(), XlsxError> {
        text(self.ws, self.row, 0, text_)?;
        self.row += 2;
        Ok(())
    }
}

fn axes(chart: &mut Chart, x: &str, y: &str) {
    // Otherwise the axes use the format of the cells and show 800.000 for 800.
    const PLAIN: &str = "General";
    chart.x_axis().set_name(x).set_num_format(PLAIN);
    chart
        .y_axis()
        .set_name(y)
        .set_num_format(PLAIN)
        .set_major_gridlines_line(ChartLine::new().set_color(GRID).set_width(0.75));
}

fn column(first: u32, rows: usize, col: u16) -> ChartRange {
    ChartRange::new_from_range(NAME, first, col, first + rows as u32 - 1, col)
}

/// The medians of one metric with their intervals.
fn medians(page: &mut Page, data: &Dataset, def: &Def, names: &[String]) -> Result<(), XlsxError> {
    let scale = data.scale(def);
    let title = format!("{} ({}), median and 95 % interval", def.label, scale.name);
    let columns = ["group", "runs", "median", "low", "high", "median - low", "high - median"];
    let first = page.heading(&title, &columns)?;
    let digits = Format::new().set_num_format("#,##0.000");
    let mut rows = 0;
    let mut from_zero = true;
    for (group, name) in data.groups.iter().zip(names) {
        let Some(s) = group.metric(def).and_then(|x| x.summary.as_ref()) else { continue };
        let row = first + rows as u32;
        text(page.ws, row, 0, &format!("{name} (n = {})", s.n))?;
        page.ws.write_number(row, 1, s.n as f64)?;
        let interval = s.ci.map(|(low, high)| [low, high, s.median - low, high - s.median]);
        for (col, v) in (2..).zip([s.median].into_iter().chain(interval.into_iter().flatten())) {
            page.ws.write_number_with_format(row, col, v / scale.divisor, &digits)?;
        }
        from_zero &= s.min >= 0.0;
        rows += 1;
    }
    if rows == 0 {
        page.row = first;
        return page.note("no run has a value");
    }
    if rows > MOST_COLUMNS {
        page.row = first + rows as u32 + 1;
        return page.note(&format!("no chart, because it could not show {rows} groups"));
    }
    let mut chart = Chart::new(ChartType::Column);
    let mut bars = ChartErrorBars::new();
    bars.set_type(ChartErrorBarsType::Custom(column(first, rows, 6), column(first, rows, 5)))
        .set_format(ChartLine::new().set_color(INK).set_width(1.25));
    chart
        .add_series()
        .set_name(def.label)
        .set_categories(&column(first, rows, 0))
        .set_values(&column(first, rows, 2))
        .set_gap(120)
        .set_format(ChartSolidFill::new().set_color(STYLES[0].0))
        .set_y_error_bars(&bars);
    axes(&mut chart, "", scale.name);
    if from_zero {
        chart.y_axis().set_min(0);
    }
    chart.legend().set_hidden();
    page.insert(chart, &title, rows)
}

/// Whether being better in one metric costs something in another.
fn trade_off(page: &mut Page, data: &Dataset, x: &Def, y: &Def, names: &[String]) -> Result<(), XlsxError> {
    let (scale_x, scale_y) = (data.scale(x), data.scale(y));
    let title = format!("{} against {}, medians", y.label, x.label_in_text());
    let labels = [format!("{} ({})", x.label, scale_x.name), format!("{} ({})", y.label, scale_y.name)];
    let first = page.heading(&title, &["group", &labels[0], &labels[1]])?;
    let digits = Format::new().set_num_format("#,##0.000");
    let mut chart = Chart::new(ChartType::Scatter);
    let mut rows = 0;
    for ((group, name), (color, shape, _)) in data.groups.iter().zip(names).zip(STYLES) {
        let median = |def| group.metric(def).and_then(|g| Some(g.summary.as_ref()?.median));
        let (Some(at_x), Some(at_y)) = (median(x), median(y)) else { continue };
        let row = first + rows as u32;
        text(page.ws, row, 0, name)?;
        page.ws.write_number_with_format(row, 1, at_x / scale_x.divisor, &digits)?;
        page.ws.write_number_with_format(row, 2, at_y / scale_y.divisor, &digits)?;
        let mut marker = ChartMarker::new();
        marker.set_type(shape).set_size(11).set_format(
            ChartFormat::new()
                .set_solid_fill(ChartSolidFill::new().set_color(color))
                .set_line(ChartLine::new().set_color(color)),
        );
        chart
            .add_series()
            .set_name((NAME, row, 0))
            .set_categories((NAME, row, 1, row, 1))
            .set_values((NAME, row, 2, row, 2))
            .set_marker(&marker);
        rows += 1;
    }
    if rows == 0 {
        page.row = first;
        return page.note("no group has a value for both metrics");
    }
    axes(&mut chart, &labels[0], &labels[1]);
    chart.legend().set_position(ChartLegendPosition::Bottom);
    page.insert(chart, &title, rows)
}

/// The run of each group whose wall time is closest to the median of the group.
fn typical_runs(data: &Dataset, runs: &[RunRecord]) -> Vec<Option<i64>> {
    let wall: HashMap<_, _> = runs.iter().filter_map(|r| Some((r.id, r.value(m::TIME_WALL)?))).collect();
    let typical = |g: &crate::report::Group| {
        let median = g.metric(m::TIME_WALL)?.summary.as_ref()?.median;
        let distance = |id: &&Option<i64>| (wall.get(*id).copied().unwrap_or(f64::INFINITY) - median).abs();
        *g.runs.iter().min_by(|a, b| distance(a).total_cmp(&distance(b)))?
    };
    data.groups.iter().map(typical).collect()
}

/// One series over time, one line per group.
fn over_time(
    page: &mut Page,
    samples: &ScaledSamples,
    series: &str,
    typical: &[Option<i64>],
    names: &[String],
) -> Result<(), XlsxError> {
    let blocks: Vec<_> = typical
        .iter()
        .zip(names)
        .zip(STYLES)
        .filter_map(|((run, name), style)| {
            Some((samples.blocks.iter().find(|b| run.is_some() && b.run == *run && b.series == series)?, name, style))
        })
        .collect();
    let Some((any, ..)) = blocks.first() else { return Ok(()) };
    let title = format!("{series} ({}) over time", any.unit);
    let first = page.heading(&title, &["group", "run"])?;
    let mut chart = Chart::new(ChartType::ScatterStraight);
    for (row, (block, name, (color, _, dash))) in (first..).zip(&blocks) {
        text(page.ws, row, 0, name)?;
        page.ws.write_number(row, 1, block.run.unwrap_or(0) as f64)?;
        // Rows of the sheet start below its header.
        let (start, end) = (block.first as u32 + 1, (block.first + block.rows) as u32);
        chart
            .add_series()
            .set_name((NAME, row, 0))
            .set_categories((SAMPLES, start, ScaledSamples::TIME, end, ScaledSamples::TIME))
            .set_values((SAMPLES, start, ScaledSamples::VALUE, end, ScaledSamples::VALUE))
            .set_format(ChartLine::new().set_color(*color).set_width(1.75).set_dash_type(*dash));
    }
    axes(&mut chart, "seconds since the start of the run", any.unit);
    chart.x_axis().set_min(0);
    chart.y_axis().set_min(0);
    chart.legend().set_position(ChartLegendPosition::Bottom);
    page.insert(chart, &title, blocks.len())
}

pub fn sheet(ws: &mut Worksheet, data: &Dataset, runs: &[RunRecord], samples: &ScaledSamples) -> Result<(), XlsxError> {
    const LABEL: usize = 60;
    ws.set_name(NAME)?;
    ws.set_column_width(0, 44)?;
    ws.set_column_range_width(1, CHART_COLUMN - 1, 13)?;
    let names: Vec<String> = data.short_names().iter().map(|n| fit(n, LABEL)).collect();
    let mut page = Page { ws, row: 0 };
    if data.primary.is_empty() {
        return page.note("no run has a value for the metrics that are drawn here");
    }
    for def in &data.primary {
        medians(&mut page, data, def, &names)?;
    }
    let few = (2..=STYLES.len()).contains(&data.groups.len());
    if let ([x, others @ ..], true) = (&data.primary[..], few)
        && let Some(y) = others.last()
    {
        trade_off(&mut page, data, x, y, &names)?;
    }
    if !samples.blocks.is_empty() {
        let typical = typical_runs(data, runs);
        for series in [CPU, RSS] {
            over_time(&mut page, samples, series, &typical, &names)?;
        }
        page.note("Over time: the run of each group whose wall time is closest to the median of the group")?;
        if data.groups.len() > STYLES.len() {
            page.note(&format!("Only the first {} groups are drawn over time", STYLES.len()))?;
        }
    }
    Ok(())
}
