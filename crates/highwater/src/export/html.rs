//! A report as one HTML file. It has no scripts, loads nothing, and is also well-formed XML. Every
//! number stands in a table with its exact value, so the charts are never the only source.
use crate::chart::{Chart, Charts};
use crate::markup::{Attribute, Markup};
use crate::metrics::{self as m, Def, Quality};
use crate::record::RunRecord;
use crate::report::{Dataset, processes, tables};
use crate::stats::compare::Correction;
use crate::ui::overview::{change_cells, explanations};
use crate::ui::report::{exit_text, growth_text, size_text};
use crate::ui::units;
use std::collections::{BTreeMap, BTreeSet, HashMap};

const STYLE: &str = include_str!("report.css");
/// Forbids everything except the style sheet in the file, also if something was not escaped.
const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";
/// Browsers become slow with longer tables. The other formats have every row.
const MOST_ROWS: usize = 1000;

const NOT_MEASURED: &str = "n/a";
/// For runs of older versions, which did not know the metric.
const NOT_RECORDED: &str = "not recorded";

enum Cell {
    Text(String),
    /// A text for people, and the exact value in base units for programs.
    Value(f64, String),
}

impl<T: Into<String>> From<T> for Cell {
    fn from(text: T) -> Cell {
        Cell::Text(text.into())
    }
}

fn value(v: f64, def: &Def) -> Cell {
    Cell::Value(v, units::value(v, def.unit))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Number,
    Short,
    Long,
}

impl Kind {
    fn class(self) -> Attribute {
        ("class", ["number", "short", "long"][self as usize])
    }
}

struct Table {
    /// What the table shows, for readers who cannot see its surroundings.
    caption: String,
    columns: Vec<(String, Kind)>,
    /// The first cell names the row.
    rows: Vec<Vec<Cell>>,
}

impl Table {
    fn new(caption: impl Into<String>, columns: &[(&str, Kind)]) -> Table {
        let columns = columns.iter().map(|(name, kind)| (name.to_string(), *kind)).collect();
        Table { caption: caption.into(), columns, rows: Vec::new() }
    }

    /// Columns for long text are wide, which would push the others out of view when all texts are short.
    fn kinds(&self) -> Vec<Kind> {
        const LONG: usize = 24;
        let is_long = |row: &Vec<Cell>, i: usize| matches!(&row[i], Cell::Text(text) if text.chars().count() > LONG);
        let kind = |(i, column): (usize, &(String, Kind))| match column.1 {
            Kind::Long if !self.rows.iter().any(|row| is_long(row, i)) => Kind::Short,
            kind => kind,
        };
        self.columns.iter().enumerate().map(kind).collect()
    }

    fn write(&self, m: &mut Markup) {
        let kinds = self.kinds();
        wide(m, &self.caption, |m| {
            m.tag("table").holding(|m| {
                m.tag("caption").text(&self.caption);
                m.tag("thead").holding(|m| {
                    m.tag("tr").holding(|m| {
                        for ((name, _), kind) in self.columns.iter().zip(&kinds) {
                            m.tag("th").set("scope", "col").with(&[kind.class()]).text(name);
                        }
                    });
                });
                m.tag("tbody").holding(|m| self.rows.iter().take(MOST_ROWS).for_each(|row| Self::row(m, row, &kinds)));
            });
        });
        if self.rows.len() > MOST_ROWS {
            let text = format!(
                "The table shows the first {} of {} rows. highwater export writes all of them.",
                units::count(MOST_ROWS as f64),
                units::count(self.rows.len() as f64)
            );
            m.tag("p").text(text);
        }
    }

    fn row(m: &mut Markup, row: &[Cell], kinds: &[Kind]) {
        m.tag("tr").holding(|m| {
            for (i, (cell, kind)) in row.iter().zip(kinds).enumerate() {
                let tag = if i == 0 { m.tag("th").set("scope", "row") } else { m.tag("td") };
                tag.with(&[kind.class()]).holding(|m| match cell {
                    Cell::Text(text) => m.text(text),
                    Cell::Value(exact, text) => m.tag("data").set("value", exact).text(text),
                });
            }
        });
    }
}

/// Something that may need to scroll sideways, also with the keyboard.
fn wide(m: &mut Markup, name: &str, content: impl FnOnce(&mut Markup)) {
    let tag = m.tag("div").set("class", "wide").set("tabindex", 0).set("role", "region");
    tag.set("aria-label", name).holding(content);
}

fn figure(m: &mut Markup, chart: &Chart) {
    m.tag("figure").holding(|m| wide(m, &chart.title, |m| m.append(&chart.svg)));
}

fn folded(m: &mut Markup, summary: &str, content: impl FnOnce(&mut Markup)) {
    m.tag("details").holding(|m| {
        m.tag("summary").text(summary);
        m.tag("div").holding(content);
    });
}

fn plural(n: usize, what: &str) -> String {
    format!("{} {what}{}", units::count(n as f64), if n == 1 { "" } else { "s" })
}

pub struct Page<'a> {
    pub title: &'a str,
    pub data: &'a Dataset,
    /// All selected runs, also those that do not count.
    pub runs: &'a [RunRecord],
    pub charts: &'a Charts,
}

struct Section<'a> {
    id: &'static str,
    title: &'static str,
    content: Box<dyn FnOnce(&mut Markup) + 'a>,
}

impl Page<'_> {
    pub fn html(&self) -> String {
        let sections = self.sections();
        let mut page = Markup::default();
        page.constant("<!DOCTYPE html>\n");
        page.tag("html").set("lang", "en").set("xmlns", "http://www.w3.org/1999/xhtml").holding(|m| {
            m.tag("head").holding(|m| {
                m.tag("meta").set("charset", "utf-8").empty();
                m.tag("meta").set("http-equiv", "Content-Security-Policy").set("content", POLICY).empty();
                m.tag("meta").set("name", "viewport").set("content", "width=device-width, initial-scale=1").empty();
                m.tag("meta").set("name", "generator").set("content", GENERATOR).empty();
                m.tag("title").text(self.title);
                m.tag("style").holding(|m| m.constant(STYLE));
            });
            m.constant("\n");
            m.tag("body").holding(|m| {
                m.tag("header").holding(|m| {
                    m.tag("h1").text(self.title);
                    m.tag("nav").set("aria-label", "Sections").holding(|m| {
                        m.tag("ul").holding(|m| {
                            for s in &sections {
                                m.tag("li").holding(|m| m.tag("a").set("href", format!("#{}", s.id)).text(s.title));
                            }
                        });
                    });
                });
                m.tag("main").holding(|m| {
                    for s in sections {
                        m.constant("\n");
                        m.tag("section").set("id", s.id).holding(|m| {
                            m.tag("h2").text(s.title);
                            (s.content)(m);
                        });
                    }
                });
                m.tag("footer").holding(|m| {
                    m.tag("p").text(format!("Written by {GENERATOR}. This file loads nothing from the network."));
                });
            });
        });
        page.constant("\n");
        page.as_str().into()
    }

    fn sections(&self) -> Vec<Section<'_>> {
        let mut out: Vec<Section> = Vec::new();
        let mut add = |id, title, content: Box<dyn FnOnce(&mut Markup)>| out.push(Section { id, title, content });
        add("overview", "Overview", Box::new(|m| self.overview(m)));
        if !self.data.primary.is_empty() {
            let title = if self.data.baseline.is_some() { "Comparison with the baseline" } else { "Results" };
            add("results", title, Box::new(|m| self.results(m)));
        }
        if let Some(chart) = &self.charts.trade_off {
            add("trade-off", "Trade-off", Box::new(|m| figure(m, chart)));
        }
        if self.runs.iter().any(|r| !r.sizes.is_empty()) {
            add("sizes", "Sizes", Box::new(|m| self.sizes(m)));
        }
        if !self.charts.over_time.is_empty() {
            add("over-time", "Over time", Box::new(|m| self.over_time(m)));
        }
        if let [run] = self.runs {
            add("processes", "Processes", Box::new(|m| self.processes(m, run)));
        }
        if !self.charts.order.is_empty() {
            let draw = |m: &mut Markup| self.charts.order.iter().for_each(|c| figure(m, c));
            add("order", "Order of the runs", Box::new(draw));
        }
        add("checks", "Warnings and checks", Box::new(|m| self.checks(m)));
        add("methods", "Methods", Box::new(|m| self.data.methods.iter().for_each(|p| m.tag("p").text(p))));
        add("details", "All values", Box::new(|m| self.details(m)));
        out
    }

    fn counted(&self) -> usize {
        self.data.groups.iter().map(|g| g.runs.len()).sum()
    }

    fn overview(&self, m: &mut Markup) {
        let d = self.data;
        let started = || self.runs.iter().map(|r| r.started_at.as_str()).filter(|t| !t.is_empty());
        let day = |t: &str| t.chars().take("2026-12-29".len()).collect::<String>();
        let days = match (started().min().map(day), started().max().map(day)) {
            (Some(a), Some(b)) if a == b => a,
            (Some(a), Some(b)) => format!("{a} to {b}"),
            _ => "unknown".into(),
        };
        let machines = self.runs.iter().map(|r| r.host_id).collect::<BTreeSet<_>>().len();
        let mut facts = vec![
            ("Runs", format!("{} in {}", plural(self.counted(), "run"), plural(d.groups.len(), "group"))),
            ("Selected with", d.selection.clone()),
            ("Grouped by", d.headings.join(", ")),
        ];
        if let Some(b) = d.baseline {
            facts.push(("Baseline", d.groups[b].name()));
        }
        facts.extend([("Measured", days), ("Machines", units::count(machines as f64))]);
        m.tag("dl").set("class", "facts").holding(|m| {
            for (name, text) in facts {
                m.tag("dt").text(name);
                m.tag("dd").text(text);
            }
        });
        let warnings = d.checks.len() + self.runs.iter().map(|r| r.warnings.len()).sum::<usize>();
        if warnings + d.excluded.len() > 0 {
            m.tag("div").set("class", "notice").set("role", "note").holding(|m| {
                m.tag("p").holding(|m| {
                    let mut parts = Vec::new();
                    if warnings > 0 {
                        parts.push(plural(warnings, "warning"));
                    }
                    if !d.excluded.is_empty() {
                        parts.push(format!("{} left out of the statistics", plural(d.excluded.len(), "run")));
                    }
                    m.text(format!("{}. ", parts.join(", ")));
                    m.tag("a").set("href", "#checks").text("See warnings and checks");
                });
            });
        }
        if d.primary.is_empty() {
            let text = "No run has a value for the main metrics. The section All values has everything that was \
                        measured, and --metric chooses other metrics for the charts.";
            return m.tag("p").text(text);
        }
        m.tag("h3").text("Medians");
        let mut table = Table::new("Median of each main metric by group", &[("Group", Kind::Long)]);
        table.columns.push(("Runs".into(), Kind::Number));
        for def in &d.primary {
            table.columns.push((def.label.into(), Kind::Number));
            if d.baseline.is_some() {
                table.columns.push(("Change".into(), Kind::Number));
                table.columns.push(("Verdict".into(), Kind::Short));
            }
        }
        for (i, group) in d.groups.iter().enumerate() {
            let mut row: Vec<Cell> = vec![group.name().into(), units::count(group.runs.len() as f64).into()];
            for def in &d.primary {
                let summary = group.metric(def).and_then(|x| x.summary.as_ref());
                row.push(summary.map_or(NOT_MEASURED.into(), |s| value(s.median, def)));
                if d.baseline.is_some() {
                    let [change, .., verdict] = self.change(def, i);
                    row.extend([change, verdict]);
                }
            }
            table.rows.push(row);
        }
        table.write(m);
    }

    /// Change, interval, effect size, p-value and verdict.
    fn change(&self, def: &Def, group: usize) -> [Cell; 5] {
        if self.data.baseline == Some(group) {
            return ["-", "-", "-", "-", "baseline"].map(Cell::from);
        }
        let Some(c) = self.data.compared(def, group) else {
            return ["-", "-", "-", "-", "not compared"].map(Cell::from);
        };
        let [change, interval, delta, p, verdict] = change_cells(c);
        let change = c.evidence.change.map_or(Cell::from("-"), |exact| Cell::Value(exact, change));
        let delta = Cell::Value(c.evidence.delta.value, delta);
        [change, interval.into(), delta, Cell::Value(c.p_corrected, p), verdict.into()]
    }

    fn statistics_columns(&self, first: &[(&str, Kind)]) -> Vec<(String, Kind)> {
        let mut columns = first.to_vec();
        columns.extend([
            ("Runs", Kind::Number),
            ("Median", Kind::Number),
            ("95 % interval", Kind::Number),
            ("SD", Kind::Number),
            ("Min", Kind::Number),
            ("Max", Kind::Number),
            ("Quality", Kind::Short),
        ]);
        if self.data.baseline.is_some() {
            let p = if self.data.correction == Correction::Holm { "p (Holm)" } else { "p" };
            columns.extend([
                ("Change", Kind::Number),
                ("95 % interval of the change", Kind::Number),
                ("Cliff's delta", Kind::Number),
                (p, Kind::Number),
                ("Verdict", Kind::Short),
            ]);
        }
        columns.into_iter().map(|(name, kind)| (name.to_string(), kind)).collect()
    }

    /// The cells for `statistics_columns`.
    fn statistics(&self, def: &Def, group: usize) -> Vec<Cell> {
        let Some(x) = self.data.groups[group].metric(def) else { return Vec::new() };
        let n = x.summary.as_ref().map_or(0, |s| s.n);
        let mut row: Vec<Cell> = vec![if x.missing > 0 {
            format!("{n} of {}", n + x.missing).into()
        } else {
            units::count(n as f64).into()
        }];
        match &x.summary {
            None => row.extend([NOT_MEASURED; 5].map(Cell::from)),
            Some(s) => {
                let show = |v| units::value(v, def.unit);
                let spread =
                    if s.n > 1 && s.mean != 0.0 { format!("{:.1} %", s.sd / s.mean.abs() * 100.0) } else { "-".into() };
                row.extend([
                    value(s.median, def),
                    s.ci.map_or("-".into(), |(a, b)| format!("{} to {}", show(a), show(b))).into(),
                    spread.into(),
                    value(s.min, def),
                    value(s.max, def),
                ]);
            }
        }
        row.push(x.quality.as_str().into());
        if self.data.baseline.is_some() {
            row.extend(self.change(def, group));
        }
        row
    }

    fn results(&self, m: &mut Markup) {
        for def in &self.data.primary {
            m.tag("h3").text(def.label);
            m.tag("p").set("class", "dim").text(format!("{}.", def.help));
            if let Some((_, chart)) = self.charts.spread.iter().find(|(d, _)| d == def) {
                figure(m, chart);
            }
            let mut table = Table::new(format!("{} by group", def.label), &[]);
            table.columns = self.statistics_columns(&[("Group", Kind::Long)]);
            for (i, group) in self.data.groups.iter().enumerate() {
                table.rows.push(std::iter::once(group.name().into()).chain(self.statistics(def, i)).collect());
            }
            table.write(m);
        }
        self.charts.notes.iter().for_each(|note| m.tag("p").set("class", "dim").text(note));
        if self.data.baseline.is_some() {
            m.tag("h3").text("How to read the comparison");
            m.tag("ul").holding(|m| explanations(self.data).iter().for_each(|text| m.tag("li").text(text)));
        }
    }

    fn sizes(&self, m: &mut Markup) {
        let used = [m::SIZE_INPUT, m::SIZE_OUTPUT, m::SIZE_OUTPUT_GROWTH, m::SIZE_GROWTH_PER_INPUT, m::SIZE_SAVED_PCT];
        let defs: Vec<&Def> =
            used.into_iter().filter(|d| self.data.groups.iter().any(|g| g.metric(d).is_some())).collect();
        if !defs.is_empty() {
            let mut table = Table::new("Median sizes of the declared inputs and outputs", &[("Group", Kind::Long)]);
            table.columns.extend(defs.iter().map(|d| (d.label.to_string(), Kind::Number)));
            for group in &self.data.groups {
                let median = |def: &&Def| match group.metric(def).and_then(|x| x.summary.as_ref()) {
                    Some(s) => value(s.median, def),
                    None => NOT_MEASURED.into(),
                };
                table.rows.push(std::iter::once(group.name().into()).chain(defs.iter().map(median)).collect());
            }
            table.write(m);
        }
        folded(m, "Every declared path of every run", |m| {
            let columns = [
                ("Run", Kind::Number),
                ("Role", Kind::Short),
                ("Name", Kind::Short),
                ("Path", Kind::Long),
                ("Before", Kind::Number),
                ("After", Kind::Number),
                ("Change", Kind::Number),
                ("Files after", Kind::Number),
            ];
            let mut table = Table::new("Length of the files, before and after each run", &columns);
            for (run, p) in self.runs.iter().flat_map(|r| r.sizes.iter().map(move |p| (r, p))) {
                let size = |s: &crate::sizes::Size| match s.logical_bytes {
                    Some(b) => Cell::Value(b as f64, size_text(s)),
                    None => size_text(s).into(),
                };
                let files = p.after.logical_bytes.map(|_| units::count(p.after.files as f64));
                table.rows.push(vec![
                    number(run),
                    p.role.as_str().into(),
                    p.name.as_str().into(),
                    p.path.as_str().into(),
                    size(&p.before),
                    size(&p.after),
                    growth_text(p).into(),
                    files.unwrap_or(NOT_MEASURED.into()).into(),
                ]);
            }
            table.write(m);
        });
    }

    fn over_time(&self, m: &mut Markup) {
        self.charts.over_time.iter().for_each(|c| figure(m, c));
        let text = "The lines keep the smallest and the largest value of each stretch. For every sample, use \
                    highwater export -f csv --table samples.";
        m.tag("p").set("class", "dim").text(text);
    }

    fn processes(&self, m: &mut Markup, run: &RunRecord) {
        let Some(list) = &run.processes else {
            return m.tag("p").text("The processes of this run were not recorded.");
        };
        if let Some(chart) = &self.charts.processes {
            figure(m, chart);
        }
        let time =
            |ns: Option<u64>| ns.map_or(NOT_MEASURED.into(), |ns| Cell::Value(ns as f64, units::duration(ns as f64)));
        let bytes = |b: Option<u64>| b.map_or(NOT_MEASURED.into(), |b| Cell::Value(b as f64, units::bytes(b as f64)));
        let share = |ns: Option<f64>| match ns.and_then(|ns| processes::share(run, ns)) {
            Some(share) => Cell::Value(share, format!("{share:.1} %")),
            None => "-".into(),
        };
        let columns = [
            ("Name", Kind::Long),
            ("Processes", Kind::Number),
            ("CPU time", Kind::Number),
            ("Share", Kind::Number),
            ("RSS peak of the largest", Kind::Number),
            ("Read", Kind::Number),
            ("Written", Kind::Number),
        ];
        let mut table = Table::new("Processes with the same name together", &columns);
        for n in processes::by_name(list) {
            table.rows.push(vec![
                processes::shown_name(&n.name).into(),
                units::count(n.count as f64).into(),
                time(n.cpu_ns),
                share(n.cpu_ns.map(|ns| ns as f64)),
                bytes(n.rss_peak),
                bytes(n.read_bytes),
                bytes(n.written_bytes),
            ]);
        }
        let rest = processes::not_attributed(run);
        let mut row: Vec<Cell> = vec!["(not attributed)".into(), "-".into()];
        row.push(rest.map_or(NOT_MEASURED.into(), |ns| Cell::Value(ns, units::duration(ns))));
        row.extend([share(rest), "-".into(), "-".into(), "-".into()]);
        table.rows.push(row);
        table.write(m);
        let quality = processes::caveat(list)
            .map_or_else(|| format!("These values are {}.", list.quality.as_str()), String::from);
        let text = format!(
            "The CPU time of a process does not include its children. {quality} Not attributed is the part of the \
             CPU time of the run that no process in the list accounts for."
        );
        m.tag("p").set("class", "dim").text(text);

        folded(m, "Every process", |m| {
            let columns = [
                ("Number", Kind::Number),
                ("Name", Kind::Long),
                ("Parent", Kind::Number),
                ("Process ID", Kind::Number),
                ("Start", Kind::Number),
                ("End", Kind::Number),
                ("CPU time", Kind::Number),
                ("RSS peak", Kind::Number),
                ("Read", Kind::Number),
                ("Written", Kind::Number),
            ];
            let mut table = Table::new("Every process, parents before their children", &columns);
            for (i, p) in list.processes.iter().enumerate() {
                table.rows.push(vec![
                    i.to_string().into(),
                    processes::shown_name(&p.name).into(),
                    p.parent.map_or("-".into(), |parent| parent.to_string()).into(),
                    p.pid.to_string().into(),
                    time(Some(p.first_ns)),
                    time(Some(p.last_ns)),
                    time(p.cpu_ns),
                    bytes(p.rss_peak),
                    bytes(p.read_bytes),
                    bytes(p.written_bytes),
                ]);
            }
            table.write(m);
        });
    }

    fn checks(&self, m: &mut Markup) {
        let found = tables::checks(self.data, self.runs);
        if found.rows.is_empty() {
            return m.tag("p").text("Nothing stood out, and no run was left out.");
        }
        let columns = [("About", Kind::Short), ("Run", Kind::Number), ("Finding", Kind::Long)];
        let mut table = Table::new("Warnings, marks and runs that were left out", &columns);
        let text = |cell: tables::Cell| match cell {
            tables::Cell::Empty => Cell::from("-"),
            tables::Cell::Number(n) => units::count(n).into(),
            tables::Cell::Text(text) => text.into(),
        };
        table.rows = found.rows.into_iter().map(|row| row.into_iter().map(text).collect()).collect();
        table.write(m);
    }

    fn details(&self, m: &mut Markup) {
        folded(m, "Every metric of every group", |m| self.all_metrics(m));
        folded(m, "Every run", |m| self.every_run(m));
        folded(m, "Commands", |m| self.commands(m));
        folded(m, "Machines", |m| self.machines(m));
        folded(m, "What the metrics mean, and where they come from", |m| self.definitions(m));
    }

    fn all_metrics(&self, m: &mut Markup) {
        let mut table = Table::new("Every metric by group", &[]);
        table.columns = self.statistics_columns(&[("Metric", Kind::Short), ("Group", Kind::Long)]);
        let defs = self.data.groups.first().map(|g| g.metrics.iter().map(|x| x.def)).into_iter().flatten();
        for def in defs {
            for (i, group) in self.data.groups.iter().enumerate() {
                let row = [def.label.into(), group.name().into()].into_iter().chain(self.statistics(def, i));
                table.rows.push(row.collect());
            }
        }
        table.write(m);
    }

    fn every_run(&self, m: &mut Markup) {
        let mut group_of = HashMap::new();
        for group in &self.data.groups {
            group_of.extend(group.runs.iter().flatten().map(|id| (*id, group.name())));
        }
        let left_out: HashMap<_, _> = self.data.excluded.iter().map(|e| (e.run, &e.reason)).collect();
        let columns = [
            ("Run", Kind::Number),
            ("Group", Kind::Long),
            ("Started", Kind::Short),
            ("Label", Kind::Long),
            ("Result", Kind::Short),
            ("Since boot", Kind::Short),
        ];
        let mut table = Table::new("Every selected run", &columns);
        table.columns.extend(self.data.primary.iter().map(|d| (d.label.to_string(), Kind::Number)));
        for r in self.runs {
            let group = match (r.id.and_then(|id| group_of.get(&id)), left_out.get(&r.id)) {
                (Some(name), _) => name.clone(),
                (None, Some(reason)) => format!("left out: {reason}"),
                (None, None) => "-".into(),
            };
            let mut result = r.exit.map_or("imported".into(), exit_text);
            for (on, word) in [(r.timed_out, "timeout"), (r.partial, "partial")] {
                if on {
                    result = format!("{result}, {word}");
                }
            }
            let since_boot = match r.repeats_in_boot() {
                Some(true) => "repeated",
                Some(false) => "first",
                None => NOT_RECORDED,
            };
            let mut row: Vec<Cell> = vec![
                number(r),
                group.into(),
                r.started_at.as_str().into(),
                r.label.as_deref().unwrap_or("-").into(),
                result.into(),
                since_boot.into(),
            ];
            row.extend(self.data.primary.iter().map(|def| match r.metric(def) {
                None => NOT_RECORDED.into(),
                Some(x) => x.value().map_or(NOT_MEASURED.into(), |v| value(v, def)),
            }));
            table.rows.push(row);
        }
        table.write(m);
    }

    fn commands(&self, m: &mut Markup) {
        type Setup<'a> = (String, Option<&'a str>, &'a str, u64);
        let mut commands: BTreeMap<Setup, usize> = BTreeMap::new();
        for r in self.runs {
            *commands.entry((r.command(), r.cwd.as_deref(), &r.backend, r.interval_ns)).or_default() += 1;
        }
        let columns = [
            ("Command", Kind::Long),
            ("Folder", Kind::Long),
            ("Runs", Kind::Number),
            ("Measured with", Kind::Short),
            ("Sampling interval", Kind::Number),
        ];
        let mut table = Table::new("Every command that was measured", &columns);
        table.rows.extend(commands.into_iter().map(|((command, folder, backend, interval), n)| {
            let interval = units::duration(interval as f64);
            let folder = folder.unwrap_or(NOT_RECORDED);
            vec![command.into(), folder.into(), units::count(n as f64).into(), backend.into(), interval.into()]
        }));
        table.write(m);
    }

    fn machines(&self, m: &mut Markup) {
        let mut hosts: BTreeMap<Option<i64>, (&crate::host::Host, usize)> = BTreeMap::new();
        self.runs.iter().for_each(|r| hosts.entry(r.host_id).or_insert((&r.host, 0)).1 += 1);
        let columns = [
            ("Machine", Kind::Number),
            ("System", Kind::Long),
            ("Kernel", Kind::Short),
            ("Processor", Kind::Long),
            ("CPUs", Kind::Number),
            ("Power setting", Kind::Short),
            ("Virtual", Kind::Short),
            ("Runs", Kind::Number),
        ];
        let mut table = Table::new("The machines that the runs were measured on", &columns);
        for (id, (h, n)) in hosts {
            let known = !h.os.is_empty();
            let text = |t: &str| Cell::from(if t.is_empty() { NOT_RECORDED } else { t });
            table.rows.push(vec![
                id.map_or("-".into(), |id| id.to_string()).into(),
                text(&h.os),
                text(&h.kernel),
                text(&h.cpu_model),
                if known { units::count(h.cpus as f64).into() } else { NOT_RECORDED.into() },
                h.governor.as_deref().unwrap_or("-").into(),
                if !known {
                    NOT_RECORDED
                } else if h.virtual_machine {
                    "yes"
                } else {
                    "no"
                }
                .into(),
                units::count(n as f64).into(),
            ]);
        }
        table.write(m);
    }

    fn definitions(&self, m: &mut Markup) {
        let columns = [
            ("Metric", Kind::Short),
            ("Name in files", Kind::Short),
            ("Meaning", Kind::Long),
            ("Source, or why it is missing", Kind::Long),
        ];
        let mut table = Table::new("Metrics with their sources", &columns);
        let mut sources: HashMap<&str, BTreeSet<(Quality, &str)>> = HashMap::new();
        for x in self.runs.iter().flat_map(|r| &r.metrics) {
            sources.entry(x.def.id).or_default().insert((x.quality, &x.source));
        }
        for def in m::known() {
            let Some(found) = sources.get(def.id) else { continue };
            let list: Vec<_> =
                found.iter().map(|(quality, source)| format!("{}: {source}", quality.as_str())).collect();
            table.rows.push(vec![def.label.into(), def.id.into(), def.help.into(), list.join("; ").into()]);
        }
        table.write(m);
    }
}

const GENERATOR: &str = concat!("highwater ", env!("CARGO_PKG_VERSION"));

/// Run numbers are names, not amounts.
fn number(run: &RunRecord) -> Cell {
    run.id.map_or("-".into(), |id| id.to_string()).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart;
    use crate::report::tests::{dataset, runs};
    use crate::sizes::{PathSizes, Role, scan};

    fn page(runs: &[RunRecord], data: &Dataset, title: &str) -> String {
        Page { title, data, runs, charts: &chart::draw(data, runs, &[]) }.html()
    }

    fn parse(html: &str) -> roxmltree::Document<'_> {
        let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
        roxmltree::Document::parse_with_options(html, options).unwrap_or_else(|e| panic!("{e}\n{html}"))
    }

    #[test]
    fn has_every_section_and_its_numbers() {
        let mut runs = runs();
        runs[2].warnings.push("input changed".into());
        let html = page(&runs, &dataset(&runs), "Two versions");
        let document = parse(&html);
        let links: Vec<_> = document.descendants().filter_map(|n| n.attribute("href")).collect();
        assert_eq!(links, ["#overview", "#results", "#order", "#checks", "#methods", "#details", "#checks"]);
        for part in [
            "16 runs in 2 groups",
            "1 run left out of the statistics",
            "Comparison with the baseline",
            ">lower<",
            "input changed",
            "left out of the statistics: faulty",
            "corrected for 2 tests with the method of Holm",
            "unavailable: no counter",
            "not recorded",
        ] {
            assert!(html.contains(part), "{part}\n{html}");
        }
        assert_eq!(html, page(&runs, &dataset(&runs), "Two versions"));
    }

    #[test]
    fn nothing_from_the_data_is_executed_or_loaded() {
        const EVIL: &str = "\"'></style></title><script src=//x.example/a.js></script><img src=x onerror=alert(1)>";
        let mut runs = runs();
        for r in &mut runs {
            r.label = Some(EVIL.into());
            r.program = EVIL.into();
            r.args = vec![EVIL.into(), "javascript:alert(1)".into()];
            r.cwd = Some(EVIL.into());
            r.warnings.push(EVIL.into());
            r.started_at = EVIL.into();
            r.backend = EVIL.into();
            r.tool_version = EVIL.into();
            (r.host.os, r.host.kernel, r.host.cpu_model) = (EVIL.into(), EVIL.into(), EVIL.into());
            let size = crate::sizes::Size { detail: Some(EVIL.into()), ..scan(std::path::Path::new("no such path")) };
            let (before, after) = (size.clone(), size);
            r.sizes = vec![PathSizes { name: EVIL.into(), role: Role::Input, path: EVIL.into(), before, after }];
        }
        let sets = vec![crate::report::Set { names: vec![EVIL.into()], runs: runs.iter().collect() }];
        let data = crate::report::build(crate::report::Request {
            selection: EVIL.into(),
            headings: vec![EVIL.into()],
            sets,
            baseline: None,
            tested: crate::report::Tested::Headline,
            min_effect: 1.0,
            correction: Correction::Holm,
            excluded: vec![crate::report::Excluded { run: Some(5), reason: EVIL.into() }],
        });
        let html = page(&runs, &data, EVIL);
        let document = parse(&html);
        const ALLOWED: [&str; 38] = [
            "html", "head", "meta", "title", "style", "body", "header", "h1", "h2", "h3", "nav", "ul", "li", "a",
            "main", "section", "footer", "p", "dl", "dt", "dd", "div", "table", "caption", "thead", "tbody", "tr",
            "th", "td", "data", "figure", "details", "summary", "svg", "desc", "rect", "g", "path",
        ];
        for node in document.descendants().filter(|n| n.is_element()) {
            let name = node.tag_name().name();
            assert!(ALLOWED.contains(&name) || name == "text", "{name}");
            for a in node.attributes() {
                assert!(!a.name().starts_with("on") && !["src", "style", "srcset", "action"].contains(&a.name()));
                assert!(a.name() != "href" || a.value().starts_with('#'), "{}", a.value());
            }
        }
        assert_eq!(
            document.descendants().filter(|n| n.has_tag_name(("http://www.w3.org/1999/xhtml", "style"))).count(),
            1
        );
        assert!(document.descendants().any(|n| n.text() == Some(EVIL)));
    }

    #[test]
    fn a_report_about_one_run_shows_its_processes() {
        let mut run = processes::tests::build();
        run.processes.as_mut().unwrap().processes[1].name = "<script>alert(1)</script>".into();
        let runs = [run];
        let html = page(&runs, &dataset(&runs), "Build");
        let document = parse(&html);
        assert!(document.descendants().all(|n| n.tag_name().name() != "script"));
        for part in ["#processes", "Processes over time", "(not attributed)", "15.0 % of the CPU time", "are sampled:"]
        {
            assert!(html.contains(part), "{part}\n{html}");
        }
        let runs = [RunRecord { processes: None, ..processes::tests::build() }];
        assert!(page(&runs, &dataset(&runs), "Old").contains("The processes of this run were not recorded."));
    }

    #[test]
    fn the_style_sheet_loads_nothing_and_needs_no_escaping() {
        for part in ["<", "&", "url(", "@import", "http"] {
            assert!(!STYLE.contains(part), "{part}");
        }
        for (i, color) in chart::COLORS.iter().enumerate() {
            assert!(STYLE.contains(&format!("--series-{}: {};", i + 1, color.to_lowercase())), "{color}");
        }
    }

    #[test]
    fn long_tables_say_that_they_are_cut() {
        let many: Vec<RunRecord> = (1..=1200).map(|i| crate::report::tests::run(i, "slow", 1.0)).collect();
        let mut data = dataset(&runs());
        data.groups = vec![data.groups[0].clone()];
        data.baseline = None;
        data.comparisons.clear();
        data.groups[0].runs = many.iter().map(|r| r.id).collect();
        assert!(page(&many, &data, "Many").contains("the first 1,000 of 1,200 rows"));
    }

    #[test]
    fn only_long_texts_make_a_wide_column() {
        let mut table = Table::new("Names", &[("Group", Kind::Long), ("Runs", Kind::Number)]);
        table.rows.push(vec!["19".into(), "8".into()]);
        assert!(table.kinds() == [Kind::Short, Kind::Number]);
        table.rows.push(vec!["dues store evidence.bin --dbpath db".into(), "8".into()]);
        assert!(table.kinds() == [Kind::Long, Kind::Number]);
    }
}
