//! Charts as SVG. They draw what the data set says and calculate nothing but positions.
mod geometry;
mod svg;

pub use svg::COLORS;

use crate::markup::Markup;
use crate::metrics::{Def, Quality};
use crate::platform::ProcessList;
use crate::record::RunRecord;
use crate::report::Dataset;
use crate::report::over_time::{MOST_GROUPS, Overlay};
use crate::report::processes::shown_name;
use crate::report::tables::scale;
use crate::stats::across::Summary;
use crate::ui::units;
use geometry::{Axis, shorten, text_width};
use std::collections::HashMap;
use svg::{
    Anchor, DIM, Dot, FONT_SIZE, INK, LINE_HEIGHT, Look, MARGIN, SHAPES, Shape, WIDTH, axis_below, axis_left, frame,
    labels_width, legend, reference, short_text, text,
};

/// More rows would make a chart that nobody can take in.
const MOST_ROWS: usize = 40;
/// Room for half of the last label of an axis.
const RIGHT: f64 = WIDTH - 36.0;

pub struct Chart {
    /// Unique among the charts of a report, and safe as a file name.
    pub id: String,
    pub title: String,
    pub svg: Markup,
}

/// What all charts need to know.
pub struct Drawing<'a> {
    data: &'a Dataset,
    runs: HashMap<i64, &'a RunRecord>,
    names: Vec<String>,
}

/// Every chart of a report.
#[derive(Default)]
pub struct Charts {
    /// Every run of every group, one chart per metric.
    pub spread: Vec<(&'static Def, Chart)>,
    pub trade_off: Option<Chart>,
    pub over_time: Vec<Chart>,
    pub order: Vec<Chart>,
    /// Only if there is a single run.
    pub processes: Option<Chart>,
    /// Why a chart is missing.
    pub notes: Vec<String>,
}

impl Charts {
    pub fn all(&self) -> impl Iterator<Item = &Chart> {
        let of_groups = self.spread.iter().map(|c| &c.1).chain(&self.trade_off);
        of_groups.chain(&self.over_time).chain(&self.order).chain(&self.processes)
    }
}

pub fn draw(data: &Dataset, runs: &[RunRecord], overlays: &[Overlay]) -> Charts {
    let by_id = runs.iter().filter_map(|r| Some((r.id?, r))).collect();
    let d = Drawing { data, runs: by_id, names: data.short_names() };
    let groups = data.groups.len();
    let counted: usize = data.groups.iter().map(|g| g.runs.len()).sum();
    let mut out = Charts::default();
    if counted > 1 && groups > MOST_ROWS {
        out.notes.push(format!("There are no charts of single runs, because they could not show {groups} groups."));
    } else if counted > 1 {
        out.spread = data.primary.iter().filter_map(|def| Some((*def, d.spread(def)?))).collect();
    }
    let few = groups <= SHAPES.len();
    if let ([x, .., y], true) = (&data.primary[..], few && groups > 1) {
        out.trade_off = d.trade_off(x, y);
    }
    if counted > 2 && few {
        out.order = data.primary.iter().filter_map(|def| d.order(def)).collect();
    }
    if !few && !data.primary.is_empty() {
        let most = SHAPES.len();
        out.notes.push(format!("Charts of trade-offs and of the order of the runs can show at most {most} groups."));
    }
    out.over_time = overlays.iter().map(|o| d.over_time(o)).collect();
    if !overlays.is_empty() && groups > MOST_GROUPS {
        out.notes.push(format!("Only the first {MOST_GROUPS} groups are drawn over time."));
    }
    if let [run] = runs {
        out.processes = run.processes.as_ref().filter(|list| list.processes.len() > 1).map(timeline);
    }
    out
}

/// When the processes of a run lived.
fn timeline(list: &ProcessList) -> Chart {
    const ROW: f64 = 18.0;
    const BAR: f64 = 10.0;
    const LONGEST_NAME: f64 = 170.0;
    const CPU_WIDTH: f64 = 80.0;
    let all = &list.processes;
    let mut shown: Vec<usize> = (0..all.len()).collect();
    shown.sort_by_key(|&i| std::cmp::Reverse(all[i].cpu_ns));
    shown.truncate(MOST_ROWS);
    shown.sort_unstable(); // parents before their children

    let end = all.iter().map(|p| p.last_ns).max().unwrap_or(0) as f64;
    let time = scale(crate::metrics::Unit::Nanoseconds, end);
    let names: Vec<String> = shown.iter().map(|&i| shown_name(&all[i].name)).collect();
    let widest = names.iter().map(|n| text_width(n, FONT_SIZE)).fold(0.0, f64::max).clamp(50.0, LONGEST_NAME);
    let cpu_end = MARGIN + widest + CPU_WIDTH;
    let axis = Axis::new([0.0, end / time.divisor], 8, (cpu_end + 20.0, RIGHT));

    let mut explanation = "Each bar is one process, from its start to its end.".to_string();
    if list.quality != Quality::Exact {
        explanation += " The processes were sampled, so ends can be too early and short processes can be missing.";
    }
    if shown.len() < all.len() {
        let (n, of) = (shown.len(), units::count(all.len() as f64));
        explanation += &format!(" These are the {n} of {of} processes with the most CPU time.");
    }
    let (id, title) = ("processes".to_string(), "Processes over time".to_string());
    let svg = frame(&id, &title, &explanation, |m, top| {
        text(m, (MARGIN, top + 6.0), Anchor::Start, DIM, "Process");
        text(m, (cpu_end, top + 6.0), Anchor::End, DIM, "CPU time");
        let top = top + 14.0;
        let bottom = top + shown.len() as f64 * ROW;
        axis_below(m, &axis, (top, bottom), &format!("time since the start of the run ({})", time.name));
        for (row, (&i, name)) in shown.iter().zip(&names).enumerate() {
            let p = &all[i];
            let middle = top + (row as f64 + 0.5) * ROW;
            let show = |ns: u64| units::duration(ns as f64);
            let cpu = p.cpu_ns.map_or("n/a".into(), show);
            short_text(m, (MARGIN, middle + 4.0), widest, INK, name);
            text(m, (cpu_end, middle + 4.0), Anchor::End, DIM, &cpu);
            let place = |ns: u64| axis.place(ns as f64 / time.divisor);
            let about = format!("{name} ({}): {} to {}, CPU {cpu}", p.pid, show(p.first_ns), show(p.last_ns));
            Look(0).bar(m, (place(p.first_ns), place(p.last_ns)), middle, BAR, &about);
        }
        bottom + 2.5 * LINE_HEIGHT
    });
    Chart { id, title, svg }
}

fn id(def: &Def, what: &str) -> String {
    format!("{}-{what}", def.id.replace(['.', '_'], "-"))
}

const CUT_AXIS: &str = " The axis does not start at zero.";

impl Drawing<'_> {
    /// Runs of a group with a value, in the order they were measured.
    fn values(&self, group: usize, def: &Def) -> Vec<(i64, f64)> {
        let ids = self.data.groups[group].runs.iter().flatten();
        ids.filter_map(|id| Some((*id, self.runs.get(id)?.value(def)?))).collect()
    }

    fn summary(&self, group: usize, def: &Def) -> Option<&Summary> {
        self.data.groups[group].metric(def)?.summary.as_ref()
    }

    /// Every run as a dot, with the median and its interval below.
    fn spread(&self, def: &'static Def) -> Option<Chart> {
        const ROW: f64 = 50.0;
        const RADIUS: f64 = 4.0;
        const LONGEST_NAME: f64 = 210.0;
        /// For the line below the name, such as "n = 10, baseline".
        const SHORTEST_NAME: f64 = 90.0;
        let unit = self.data.scale(def);
        let rows: Vec<(usize, &Summary)> =
            (0..self.names.len()).filter_map(|g| Some((g, self.summary(g, def)?))).collect();
        if rows.is_empty() {
            return None;
        }
        let names = rows.iter().map(|(g, _)| text_width(&self.names[*g], FONT_SIZE)).fold(SHORTEST_NAME, f64::max);
        let left = MARGIN + names.min(LONGEST_NAME) + 20.0;
        let covered = rows.iter().flat_map(|(_, s)| {
            let (low, high) = s.ci.unwrap_or((s.median, s.median));
            [s.min, s.max, low, high]
        });
        let axis = Axis::new(covered.map(|v| v / unit.divisor), 6, (left, RIGHT));
        let place = |v: f64| axis.place(v / unit.divisor);

        let baseline = self.data.baseline.and_then(|b| Some((b, self.summary(b, def)?.median)));
        let mut explanation = "Each dot is one run. The diamond is the median.".to_string();
        if rows.iter().any(|(_, s)| s.ci.is_some()) {
            explanation = "Each dot is one run. The diamond is the median, and the line through it its 95 % bootstrap \
                           interval."
                .into();
        }
        if baseline.is_some() && rows.len() > 1 {
            explanation += " The dashed line is the median of the baseline.";
        }
        if !axis.has_zero() {
            explanation += CUT_AXIS;
        }

        let title = format!("{} by group", def.label);
        let id = id(def, "spread");
        let svg = frame(&id, &title, &explanation, |m, top| {
            let bottom = top + rows.len() as f64 * ROW;
            axis_below(m, &axis, (top, bottom), &format!("{} ({})", def.label, unit.name));
            if let Some((_, median)) = baseline.filter(|_| rows.len() > 1) {
                reference(m, (place(median), top), (place(median), bottom));
            }
            for (i, (group, s)) in rows.iter().enumerate() {
                let middle = top + (i as f64 + 0.5) * ROW;
                short_text(m, (MARGIN, middle - 2.0), LONGEST_NAME, INK, &self.names[*group]);
                let is_baseline = baseline.is_some_and(|(b, _)| b == *group);
                let about = format!("n = {}{}", s.n, if is_baseline { ", baseline" } else { "" });
                text(m, (MARGIN, middle + 13.0), Anchor::Start, DIM, &about);

                let unusual = &self.data.groups[*group].metric(def).expect("has a summary").outliers;
                let dot = |(k, (run, v)): (usize, (i64, f64))| {
                    // Runs with nearly the same value would hide each other on one line.
                    let shift = [0.0, -4.0, 4.0, -8.0][k % 4];
                    let odd = if unusual.contains(&Some(run)) { ", unusual" } else { "" };
                    let title = format!("run #{run}: {}{odd}", units::value(v, def.unit));
                    Dot { at: (place(v), middle - 8.0 + shift), title }
                };
                let dots: Vec<Dot> = self.values(*group, def).into_iter().enumerate().map(dot).collect();
                Look(0).dots(m, &dots, RADIUS, Shape::Circle);

                let line = middle + 12.0;
                let end = match s.ci {
                    Some((low, high)) => {
                        Look(0).stroke(m, &[(place(low), line), (place(high), line)], 2.0, 1.0);
                        place(high)
                    }
                    None => place(s.median),
                };
                Look(0).mark(m, (place(s.median), line), RADIUS, Shape::Diamond);
                let value = units::value(s.median, def.unit);
                let beside = end.max(place(s.median)) + 10.0;
                if beside + text_width(&value, FONT_SIZE) < WIDTH {
                    text(m, (beside, line + 4.0), Anchor::Start, INK, &value);
                } else {
                    let start = place(s.ci.map_or(s.median, |c| c.0)).min(place(s.median));
                    text(m, (start - 10.0, line + 4.0), Anchor::End, INK, &value);
                }
            }
            bottom + 2.5 * LINE_HEIGHT
        });
        Some(Chart { id, title, svg })
    }

    /// Whether being better in one metric costs something in another.
    fn trade_off(&self, x: &'static Def, y: &'static Def) -> Option<Chart> {
        const HEIGHT: f64 = 300.0;
        let points: Vec<(usize, &Summary, &Summary)> =
            (0..self.names.len()).filter_map(|g| Some((g, self.summary(g, x)?, self.summary(g, y)?))).collect();
        if points.len() < 2 {
            return None;
        }
        let (unit_x, unit_y) = (self.data.scale(x), self.data.scale(y));
        let covered = |s: &Summary, divisor: f64| {
            let (low, high) = s.ci.unwrap_or((s.median, s.median));
            [low / divisor, s.median / divisor, high / divisor]
        };
        let scale_y = |line| Axis::new(points.iter().flat_map(|p| covered(p.2, unit_y.divisor)), 5, line);
        let left = MARGIN + labels_width(&scale_y((0.0, 1.0)));
        let axis_x = Axis::new(points.iter().flat_map(|p| covered(p.1, unit_x.divisor)), 6, (left, RIGHT));

        let title = format!("{} against {}", y.label, x.label_in_text());
        let mut explanation =
            "Each mark is the median of one group. The lines through it are the 95 % bootstrap intervals.".to_string();
        match (axis_x.has_zero(), scale_y((0.0, 1.0)).has_zero()) {
            (true, true) => {}
            (false, false) => explanation += " The axes do not start at zero.",
            (true, false) => explanation += " The vertical axis does not start at zero.",
            (false, true) => explanation += " The horizontal axis does not start at zero.",
        }
        let id = "trade-off".to_string();
        let svg = frame(&id, &title, &explanation, |m, top| {
            let names = |(g, ..): &(usize, &Summary, &Summary)| {
                (Some(Look(*g)), format!("{} (n = {})", self.names[*g], self.data.groups[*g].runs.len()))
            };
            let top = top + 6.0;
            let top = top + legend(m, top, &points.iter().map(names).collect::<Vec<_>>());
            text(m, (MARGIN, top + 6.0), Anchor::Start, DIM, &format!("{} ({})", y.label, unit_y.name));
            let top = top + 20.0;
            let bottom = top + HEIGHT;
            let axis_y = scale_y((bottom, top));
            axis_below(m, &axis_x, (top, bottom), &format!("{} ({})", x.label, unit_x.name));
            axis_left(m, &axis_y, (left, RIGHT));
            for (g, s_x, s_y) in &points {
                let place = |a: f64, b: f64| (axis_x.place(a / unit_x.divisor), axis_y.place(b / unit_y.divisor));
                if let Some((low, high)) = s_x.ci {
                    Look(*g).stroke(m, &[place(low, s_y.median), place(high, s_y.median)], 1.5, 1.0);
                }
                if let Some((low, high)) = s_y.ci {
                    Look(*g).stroke(m, &[place(s_x.median, low), place(s_x.median, high)], 1.5, 1.0);
                }
            }
            for (g, s_x, s_y) in &points {
                let at = (axis_x.place(s_x.median / unit_x.divisor), axis_y.place(s_y.median / unit_y.divisor));
                Look(*g).mark(m, at, 6.0, SHAPES[*g]);
            }
            bottom + 2.5 * LINE_HEIGHT
        });
        Some(Chart { id, title, svg })
    }

    /// Whether values changed while the runs were made.
    fn order(&self, def: &'static Def) -> Option<Chart> {
        const HEIGHT: f64 = 200.0;
        const RADIUS: f64 = 4.0;
        let mut runs: Vec<(&str, i64, usize, f64)> = Vec::new();
        for group in 0..self.names.len() {
            let values = self.values(group, def).into_iter();
            runs.extend(values.map(|(id, v)| (self.runs[&id].started_at.as_str(), id, group, v)));
        }
        if runs.len() < 3 {
            return None;
        }
        runs.sort_by_key(|(started, id, ..)| (*started, *id));
        let unit = self.data.scale(def);
        let scale_y = |line| Axis::new(runs.iter().map(|r| r.3 / unit.divisor), 4, line);
        let left = MARGIN + labels_width(&scale_y((0.0, 1.0)));
        let axis_x = Axis::counting(runs.len(), 10, (left, RIGHT));
        let first = |id: i64| self.runs[&id].repeats_in_boot() == Some(false);
        let any_first = runs.iter().any(|r| first(r.1));

        let title = format!("{} in the order of the runs", def.label);
        let mut explanation = format!(
            "Each mark is one of {} runs, from the first to the last. Values that rise or fall over time are a sign \
             that the machine changed.",
            runs.len()
        );
        if !scale_y((0.0, 1.0)).has_zero() {
            explanation += CUT_AXIS;
        }
        let id = id(def, "order");
        let svg = frame(&id, &title, &explanation, |m, top| {
            let groups: Vec<usize> = (0..self.names.len()).filter(|g| runs.iter().any(|r| r.2 == *g)).collect();
            let mut entries: Vec<_> = groups.iter().map(|g| (Some(Look(*g)), self.names[*g].clone())).collect();
            if any_first {
                entries.push((None, "first of its command or input since boot".into()));
            }
            let mut top = top;
            if entries.len() > 1 {
                top += 6.0 + legend(m, top + 6.0, &entries);
            }
            text(m, (MARGIN, top + 6.0), Anchor::Start, DIM, &format!("{} ({})", def.label, unit.name));
            let top = top + 20.0;
            let bottom = top + HEIGHT;
            let axis_y = scale_y((bottom, top));
            axis_below(m, &axis_x, (top, bottom), "position among these runs");
            axis_left(m, &axis_y, (left, RIGHT));
            for group in groups {
                let of_group = runs.iter().enumerate().filter(|(_, r)| r.2 == group);
                let dot = |(i, (_, run, _, v)): (usize, &(&str, i64, usize, f64))| Dot {
                    at: (axis_x.place(i as f64 + 1.0), axis_y.place(v / unit.divisor)),
                    title: format!("run #{run}, {}: {}", self.names[group], units::value(*v, def.unit)),
                };
                Look(group).dots(m, &of_group.map(dot).collect::<Vec<_>>(), RADIUS, SHAPES[group]);
            }
            for (i, (.., v)) in runs.iter().enumerate().filter(|(_, r)| first(r.1)) {
                svg::halo(m, (axis_x.place(i as f64 + 1.0), axis_y.place(v / unit.divisor)), RADIUS + 3.5);
            }
            bottom + 2.5 * LINE_HEIGHT
        });
        Some(Chart { id, title, svg })
    }

    /// The repetitions of every group over each other, one panel per group with the same axes.
    fn over_time(&self, overlay: &Overlay) -> Chart {
        const PANEL: f64 = 90.0;
        const GAP: f64 = 36.0;
        let values = || overlay.panels.iter().flat_map(|p| &p.lines).flat_map(|l| l.points.iter().map(|p| p.1));
        let unit = scale(overlay.unit, values().fold(0.0, f64::max));
        // From zero, because the height of the lines is compared between panels.
        let scale_y = |line| Axis::new(values().map(|v| v / unit.divisor).chain([0.0]), 3, line);
        let left = MARGIN + labels_width(&scale_y((0.0, 1.0)));
        let time = scale(crate::metrics::Unit::Nanoseconds, overlay.end_ns as f64);
        let axis_x = Axis::new([0.0, overlay.end_ns as f64 / time.divisor], 8, (left, RIGHT));

        let title = format!("{} over time", overlay.name);
        let mut explanation = if overlay.panels.iter().any(|p| p.lines.len() > 1) {
            "Thin lines are single runs. The thick line is the median of the runs that were still going, and ends when \
             fewer than half of them were."
        } else {
            "Each line is one run."
        }
        .to_string();
        let missing: Vec<String> = (0..self.names.len().min(MOST_GROUPS))
            .filter(|g| overlay.panels.iter().all(|p| p.group != *g))
            .map(|g| shorten(&self.names[g], 200.0, FONT_SIZE))
            .collect();
        if !missing.is_empty() {
            explanation += " Not drawn, because the runs were too short or have no such samples: ";
            explanation += &missing.join(", ");
            explanation += ".";
        }
        let id = format!("{}-over-time", overlay.name.to_lowercase().replace(", ", "-").replace(' ', "-"));
        let svg = frame(&id, &title, &explanation, |m, top| {
            let mut top = top;
            for (i, panel) in overlay.panels.iter().enumerate() {
                let (shown, all) = (panel.lines.len(), self.data.groups[panel.group].runs.len());
                let count = if shown == all { format!("n = {all}") } else { format!("{shown} of {all} runs") };
                let name = shorten(&self.names[panel.group], 440.0, FONT_SIZE);
                text(m, (MARGIN, top + 14.0), Anchor::Start, INK, &name);
                text(m, (RIGHT, top + 14.0), Anchor::End, DIM, &format!("{}, {count}", unit.name));
                let (start, end) = (top + 26.0, top + 26.0 + PANEL);
                let axis_y = scale_y((end, start));
                axis_left(m, &axis_y, (left, RIGHT));
                let place =
                    |(t, v): &(u64, f64)| (axis_x.place(*t as f64 / time.divisor), axis_y.place(v / unit.divisor));
                let alone = panel.median.is_empty();
                for line in &panel.lines {
                    let points: Vec<_> = line.points.iter().map(place).collect();
                    let (width, opacity) = if alone { (2.0, 1.0) } else { (1.0, 0.35) };
                    Look(0).stroke(m, &points, width, opacity);
                }
                if panel.median.len() > 1 {
                    Look(0).stroke(m, &panel.median.iter().map(place).collect::<Vec<_>>(), 2.5, 1.0);
                }
                if i + 1 == overlay.panels.len() {
                    axis_below(m, &axis_x, (end, end), &format!("time since the start of the run ({})", time.name));
                }
                top = end + GAP - 26.0;
            }
            top + 2.2 * LINE_HEIGHT
        });
        Chart { id, title, svg }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics as m;
    use crate::report::over_time::{Line, Panel};
    use crate::report::processes::tests::{build, process};
    use crate::report::tests::{dataset, runs};

    fn overlay() -> Overlay {
        let line = |run: i64| Line { run: Some(run), points: (0..50).map(|i| (i * 10_000_000, i as f64)).collect() };
        let panel = |group| Panel { group, lines: vec![line(1), line(2)], median: line(0).points };
        Overlay { name: "RSS, tree", unit: m::Unit::Bytes, end_ns: 500_000_000, panels: vec![panel(0), panel(1)] }
    }

    fn everything() -> Vec<Chart> {
        let mut runs = runs();
        runs[0].position = Some(crate::record::Position { config_repeat: 1, boot_run: Some(1), boot_repeat: Some(1) });
        let mut data = dataset(&runs);
        data.primary = vec![m::TIME_WALL, m::RSS_TREE_PEAK];
        let c = draw(&data, &runs, &[overlay()]);
        assert!(c.notes.is_empty(), "{:?}", c.notes);
        let of_groups = c.spread.into_iter().map(|c| c.1).chain(c.trade_off).chain(c.over_time).chain(c.order);
        of_groups.chain(draw(&data, &[build()], &[]).processes).collect()
    }

    #[test]
    fn only_the_busiest_processes_are_drawn() {
        let mut run = build();
        let list = run.processes.as_mut().unwrap();
        list.processes.extend((0..60).map(|i| process(&format!("child{i}"), Some(0), 1000 + i)));
        let svg = timeline(list).svg;
        assert!(svg.as_str().contains("the 40 of 64 processes with the most CPU time"), "{}", svg.as_str());
        assert!(svg.as_str().contains(">child59<") && !svg.as_str().contains(">child19<"));
        list.processes.truncate(1);
        assert!(draw(&dataset(&runs()), &[run], &[]).processes.is_none());
    }

    #[test]
    fn every_chart_explains_itself() {
        let charts = everything();
        let ids: Vec<_> = charts.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "time-wall-spread",
                "rss-tree-peak-spread",
                "trade-off",
                "rss-tree-over-time",
                "time-wall-order",
                "rss-tree-peak-order",
                "processes"
            ]
        );
        let texts = |c: &Chart| {
            let document = roxmltree::Document::parse(c.svg.as_str()).unwrap();
            let root = document.root_element();
            assert_eq!(root.attribute("role"), Some("img"));
            for id in root.attribute("aria-labelledby").unwrap().split(' ') {
                assert!(root.children().any(|n| n.attribute("id") == Some(id)), "{id}");
            }
            let words = document.descendants().filter(|n| n.is_text()).filter_map(|n| n.text());
            words.collect::<Vec<_>>().join("\n")
        };
        for (chart, parts) in charts.iter().zip([
            &["Wall time (s)", "n = 8, baseline", "95 % bootstrap interval", "The dashed line", "run #1: 10.030 s"][..],
            &["RSS peak, tree (KiB)", "The axis does not start at zero"],
            &["Wall time (s)", "RSS peak, tree (KiB)", "slow (n = 8)", "95 % bootstrap", "axes do not start at zero"],
            &["time since the start of the run (ms)", "bytes, 2 of 8 runs", "The thick line is the median"],
            &["Wall time (s)", "one of 16 runs", "since boot", "run #9, fast: 8.030 s"],
            &["RSS peak, tree (KiB)", "position among these runs"],
            &["time since the start of the run (ms)", "can be missing", "cc (600): 1.00 ms to 900.00 ms, CPU 500 ns"],
        ]) {
            let text = texts(chart);
            for part in parts {
                assert!(text.contains(part), "{}: {part}\n{text}", chart.id);
            }
        }
    }

    #[test]
    fn a_missing_group_is_named() {
        let runs = runs();
        let mut overlay = overlay();
        overlay.panels.remove(0);
        let charts = draw(&dataset(&runs), &runs, &[overlay]);
        assert!(charts.over_time[0].svg.as_str().contains("have no such samples: slow."));
    }

    /// Text can only be checked where it starts, but every mark must be inside.
    #[test]
    fn everything_is_inside_of_the_picture() {
        for chart in everything() {
            let document = roxmltree::Document::parse(chart.svg.as_str()).unwrap();
            let height: f64 = document.root_element().attribute("height").unwrap().parse().unwrap();
            for node in document.descendants() {
                let number = |name| node.attribute(name).map(|v: &str| v.parse::<f64>().unwrap());
                if node.has_tag_name(("http://www.w3.org/2000/svg", "text")) {
                    let (x, y) = (number("x").unwrap(), number("y").unwrap());
                    assert!((0.0..=WIDTH).contains(&x) && (0.0..=height).contains(&y), "{}: {node:?}", chart.id);
                }
                let path = node.attribute("d").unwrap_or_default();
                let start = path.trim_start_matches('M').split(['L', 'a', 'z']).next().unwrap_or_default();
                if let Some((x, y)) = start.split_once(' ') {
                    let (x, y): (f64, f64) = (x.parse().unwrap(), y.parse().unwrap());
                    assert!((0.0..=WIDTH).contains(&x) && (0.0..=height).contains(&y), "{}: {path}", chart.id);
                }
            }
        }
    }

    #[test]
    fn hostile_names_stay_text() {
        let runs = runs();
        let mut data = dataset(&runs);
        let evil = "</text><script>alert(1)</script>\u{1}";
        data.groups[0].names = vec![evil.into()];
        for chart in draw(&data, &runs, &[overlay()]).all() {
            let document = roxmltree::Document::parse(chart.svg.as_str()).unwrap();
            assert!(document.descendants().all(|n| n.tag_name().name() != "script"), "{}", chart.id);
        }
    }

    #[test]
    fn many_groups_and_many_runs() {
        let one = runs();
        let mut data = dataset(&one);
        let group = data.groups[0].clone();
        data.groups = vec![group.clone(); MOST_ROWS + 1];
        let charts = draw(&data, &one, &[]);
        assert_eq!((charts.all().count(), charts.notes.len()), (0, 2));

        let many: Vec<RunRecord> = (1..=5000).map(|i| crate::report::tests::run(i, "slow", 1.0 + i as f64)).collect();
        data.groups = vec![crate::report::Group { runs: many.iter().map(|r| r.id).collect(), ..group }];
        let charts = draw(&data, &many, &[]);
        let size = charts.spread[0].1.svg.as_str().len();
        assert!(size < 400_000, "{size} bytes");
    }
}
