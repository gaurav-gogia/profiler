//! Tables about several runs.
use super::report::{Layout, exit_text, fit, paint, wrap};
use super::theme;
use super::units;
use crate::group::{self, Key};
use crate::metrics::{self as m, Def};
use crate::record::{MarkKind, RunRecord};
use crate::stats::across::summarize;
use crate::stats::compare::{Verdict, compare};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

/// Pads each column to its widest cell. The first `left` columns are left-aligned.
pub fn aligned(w: &mut impl Write, header: &[&str], rows: &[Vec<String>], left: usize, width: usize) -> io::Result<()> {
    let columns = header.len();
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        let mut out = String::new();
        for (i, cell) in cells.iter().enumerate() {
            let pad = " ".repeat(widths[i] - cell.chars().count());
            let gap = if i + 1 < columns { "  " } else { "" };
            out += &if i < left { format!("{cell}{pad}{gap}") } else { format!("{pad}{cell}{gap}") };
        }
        fit(out.trim_end(), width.saturating_sub(1))
    };
    writeln!(w, " {}", paint(theme::DIM, line(header.to_vec())))?;
    for row in rows {
        writeln!(w, " {}", line(row.iter().map(String::as_str).collect()))?;
    }
    Ok(())
}

/// Statistics over repeated runs of one command. Warmups must already be excluded.
pub fn repetitions(w: &mut impl Write, runs: &[RunRecord], extra: &[String], layout: Layout) -> io::Result<()> {
    let Layout { width, verbose, .. } = layout;
    let name = paint(theme::TITLE, "highwater");
    let command = runs.first().map(RunRecord::command).unwrap_or_default();
    writeln!(w, "\n {name}  {} runs of {}\n", runs.len(), fit(&command, width.saturating_sub(24).max(20)))?;
    let defs: Vec<&Def> = m::known().filter(|d| verbose || d.headline).collect();
    let (mut rows, mut outliers) = (Vec::new(), Vec::new());
    for d in defs {
        let (ids, values): (Vec<_>, Vec<_>) = runs.iter().filter_map(|r| Some((r.id, r.value(d)?))).unzip();
        let Some(s) = summarize(&values) else { continue };
        let show = |v| units::value(v, d.unit);
        let ci = s.ci.map_or("-".into(), |(a, b)| format!("{} to {}", show(a), show(b)));
        let spread = if s.mean != 0.0 { format!("{:.1} %", s.sd / s.mean.abs() * 100.0) } else { "-".into() };
        let missing = runs.len() - s.n;
        let label = if missing > 0 { format!("{} ({missing} n/a)", d.label) } else { d.label.into() };
        rows.push(vec![label, show(s.median), ci, spread, show(s.min), show(s.max)]);
        // Outliers in wall time point at disturbed runs. Listing them for every metric is noise.
        if d == m::TIME_WALL {
            outliers = s.outliers.iter().map(|&i| ids[i].map_or(format!("{}", i + 1), |n| format!("#{n}"))).collect();
        }
    }
    aligned(w, &["Metric", "Median", "95 % interval", "SD", "Min", "Max"], &rows, 1, width)?;
    writeln!(w)?;
    let mut cautions = Vec::new();
    if !outliers.is_empty() {
        cautions.push(format!("unusual wall time, kept in the statistics: {}", outliers.join(", ")));
    }
    if runs.len() < 5 {
        cautions.push("fewer than 5 runs: the intervals are not reliable".into());
    }
    cautions.extend(doubts(runs.iter()));
    cautions.extend_from_slice(extra);
    notes(w, &cautions, layout)
}

/// Properties of a set of runs that make its statistics harder to trust.
fn doubts<'a>(runs: impl Iterator<Item = &'a RunRecord> + Clone) -> Vec<String> {
    let count = |f: &dyn Fn(&RunRecord) -> bool| runs.clone().filter(|r| f(r)).count();
    let mut out = Vec::new();
    let (first, repeat) =
        (count(&|r| r.repeats_in_boot() == Some(false)), count(&|r| r.repeats_in_boot() == Some(true)));
    if first > 0 && repeat > 0 {
        out.push(format!(
            "first runs since a boot ({first}) are mixed with repeats ({repeat}); file caches may differ, see --boot"
        ));
    }
    for (n, what) in [
        (count(&|r| r.has_mark(MarkKind::Faulty)), "runs used here although marked faulty"),
        (count(&|r| r.has_mark(MarkKind::Stale)), "runs used here although marked stale"),
        (count(&|r| r.warmup), "warmup runs used here"),
        (count(&|r| r.partial || r.timed_out), "runs that were interrupted or timed out"),
    ] {
        if n > 0 {
            out.push(format!("{what}: {n}"));
        }
    }
    out
}

pub fn notes(w: &mut impl Write, notes: &[String], layout: Layout) -> io::Result<()> {
    for note in notes {
        for (i, line) in wrap(note, layout.width.saturating_sub(4)).iter().enumerate() {
            let lead = if i == 0 { paint(theme::CAUTION, layout.glyphs.warn) } else { " ".into() };
            writeln!(w, " {lead} {line}")?;
        }
    }
    Ok(())
}

/// One line per group of runs that share the values of `keys`.
pub fn groups(w: &mut impl Write, runs: &[RunRecord], keys: &[Key], width: usize) -> io::Result<()> {
    let groups = group::group(runs, keys);
    let rows: Vec<Vec<String>> = groups
        .iter()
        .zip(group::names(&groups))
        .map(|(g, names)| {
            let count = |f: &dyn Fn(&RunRecord) -> bool| g.runs.iter().filter(|r| f(r)).count();
            let used: Vec<_> = g.runs.iter().filter(|r| !r.warmup && r.marks.is_empty()).collect();
            let boots: BTreeSet<_> = g.runs.iter().filter_map(|r| r.boot.as_ref()?.id.as_ref()).collect();
            // Two different definitions of running time must not end up in one median.
            let wall = [m::TIME_WALL, m::LEGACY_TIME]
                .into_iter()
                .find_map(|d| summarize(&used.iter().filter_map(|r| r.value(d)).collect::<Vec<_>>()));
            let interval = wall.as_ref().and_then(|s| s.ci);
            let mut row = vec![
                g.runs.len().to_string(),
                used.len().to_string(),
                count(&|r| r.has_mark(MarkKind::Faulty)).to_string(),
                count(&|r| r.has_mark(MarkKind::Stale)).to_string(),
                if boots.is_empty() { "n/a".into() } else { boots.len().to_string() },
                if boots.is_empty() {
                    "n/a".into()
                } else {
                    count(&|r| r.repeats_in_boot() == Some(false)).to_string()
                },
                wall.map_or("n/a".into(), |s| units::duration(s.median)),
                interval.map_or("-".into(), |(a, b)| format!("{} to {}", units::duration(a), units::duration(b))),
            ];
            row.extend(names);
            row
        })
        .collect();
    let mut header = vec!["Runs", "Used", "Faulty", "Stale", "Boots", "First", "Wall, median", "95 % interval"];
    header.extend(keys.iter().map(Key::heading));
    // Every column left-aligned, as in `list`.
    aligned(w, &header, &rows, header.len(), width)?;
    let explanation =
        "First: runs that were the first of their command, or on their declared input, since the machine was booted";
    writeln!(w, "\n {}", paint(theme::DIM, fit(explanation, width.saturating_sub(2))))?;
    if keys.contains(&Key::Host) {
        let hosts: BTreeMap<_, _> = runs.iter().filter_map(|r| Some((r.host_id?, &r.host))).collect();
        for (id, h) in hosts {
            let about: Vec<_> =
                [&h.os, &h.kernel, &h.cpu_model].into_iter().filter(|t| !t.is_empty()).map(String::as_str).collect();
            let about = if about.is_empty() { "unknown machine".into() } else { about.join(", ") };
            writeln!(w, " {}", paint(theme::DIM, fit(&format!("Host {id}: {about}"), width.saturating_sub(2))))?;
        }
    }
    Ok(())
}

pub fn list(w: &mut impl Write, runs: &[RunRecord], width: usize) -> io::Result<()> {
    let rows: Vec<Vec<String>> = runs
        .iter()
        .map(|r| {
            let show = |defs: [&Def; 2]| {
                defs.iter().find_map(|d| Some(units::value(r.value(d)?, d.unit))).unwrap_or_else(|| "n/a".into())
            };
            let time: String = r.started_at.chars().take(16).collect();
            let mut state = r.exit.map_or("imported".into(), exit_text);
            for (on, word) in [(r.warmup, "warmup"), (r.timed_out, "timeout"), (r.partial, "partial")] {
                if on {
                    state = format!("{state}, {word}");
                }
            }
            for mark in &r.marks {
                state = format!("{state}, {}", mark.mark.as_str());
            }
            vec![
                format!("#{}", r.id.unwrap_or(0)),
                r.group.unwrap_or(0).to_string(),
                time.replace('T', " "),
                fit(r.label.as_deref().unwrap_or("-"), 20),
                show([m::TIME_WALL, m::LEGACY_TIME]),
                show([m::CPU_TOTAL, m::CPU_TOTAL]),
                show([m::MEM_CGROUP_PEAK, m::RSS_TREE_PEAK]),
                state,
                r.command(),
            ]
        })
        .collect();
    // Every column left-aligned: the last ones are text, and mixing looks ragged.
    aligned(
        w,
        &["Run", "Group", "Started (UTC)", "Label", "Wall", "CPU", "Memory", "Result", "Command"],
        &rows,
        9,
        width,
    )
}

/// Compares two sets of runs metric by metric.
pub fn comparison(
    w: &mut impl Write,
    (name_a, a): (&str, &[RunRecord]),
    (name_b, b): (&str, &[RunRecord]),
    defs: &[&'static Def],
    min_effect: f64,
    extra: &[String],
    layout: Layout,
) -> io::Result<()> {
    let width = layout.width;
    let title = paint(theme::TITLE, "highwater");
    writeln!(w, "\n {title}  {name_a} ({} runs) compared with {name_b} ({} runs)\n", a.len(), b.len())?;
    let mut rows = Vec::new();
    let mut styles = Vec::new();
    for d in defs {
        let values = |runs: &[RunRecord]| runs.iter().filter_map(|r| r.value(d)).collect::<Vec<_>>();
        let Some(c) = compare(&values(a), &values(b), min_effect) else { continue };
        let percent = |v: f64| format!("{v:+.1} %");
        rows.push(vec![
            d.label.to_string(),
            units::value(c.median_a, d.unit),
            units::value(c.median_b, d.unit),
            c.change.map_or("-".into(), percent),
            c.ci.map_or("-".into(), |(lo, hi)| format!("{} to {}", percent(lo), percent(hi))),
            c.verdict.as_str().to_string(),
        ]);
        // Neither direction is good in itself, so both use the same style.
        styles.push(if matches!(c.verdict, Verdict::Lower | Verdict::Higher) { theme::TITLE } else { theme::DIM });
    }
    if rows.is_empty() {
        return writeln!(w, " the two sets have no metric in common\n");
    }
    let mut table = Vec::new();
    aligned(&mut table, &["Metric", name_a, name_b, "Change", "95 % interval", "Verdict"], &rows, 1, width)?;
    for (i, line) in String::from_utf8_lossy(&table).lines().enumerate() {
        match i.checked_sub(1).map(|i| styles[i]) {
            Some(style) => writeln!(w, "{}", paint(style, line))?,
            None => writeln!(w, "{line}")?,
        }
    }
    writeln!(w)?;

    let mut cautions = Vec::new();
    if a.len().min(b.len()) < 5 {
        cautions.push("fewer than 5 runs on one side: most verdicts will be inconclusive".to_string());
    }
    let differs = |f: fn(&RunRecord) -> String| {
        let all: BTreeSet<_> = a.iter().chain(b).map(f).collect();
        all.len() > 1
    };
    for (what, f) in [
        ("backends", (|r| r.backend.clone()) as fn(&RunRecord) -> String),
        ("sampling intervals", |r| r.interval_ns.to_string()),
        ("machines or kernels", |r| format!("{:?}", r.host)),
        ("versions of highwater", |r| r.tool_version.clone()),
    ] {
        if differs(f) {
            cautions.push(format!("the runs used different {what}, which can explain a difference"));
        }
    }
    cautions.extend(doubts(a.iter().chain(b)));
    cautions.extend_from_slice(extra);
    notes(w, &cautions, layout)?;
    let rule =
        format!("a verdict needs a change of at least {min_effect} % that both the interval and a rank test support");
    writeln!(w, " {}\n", paint(theme::DIM, fit(&rule, width.saturating_sub(2))))
}
