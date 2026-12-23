//! Tables about several runs.
use super::report::{Layout, exit_text, fit, paint};
use super::theme::{self, Glyphs};
use super::units;
use crate::metrics::{self as m, Def};
use crate::record::RunRecord;
use crate::stats::across::summarize;
use crate::stats::compare::{Verdict, compare};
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
pub fn repetitions(
    w: &mut impl Write,
    runs: &[RunRecord],
    width: usize,
    glyphs: Glyphs,
    verbose: bool,
) -> io::Result<()> {
    let name = paint(theme::TITLE, "highwater");
    let command = runs.first().map(RunRecord::command).unwrap_or_default();
    writeln!(w, "\n {name}  {} runs of {}\n", runs.len(), fit(&command, width.saturating_sub(24).max(20)))?;
    let defs: Vec<&Def> = m::ALL.iter().chain(m::LEGACY).copied().filter(|d| verbose || d.headline).collect();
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
    let caution = paint(theme::CAUTION, glyphs.warn);
    if !outliers.is_empty() {
        writeln!(w, " {caution} unusual wall time, kept in the statistics: {}", outliers.join(", "))?;
    }
    if runs.len() < 5 {
        writeln!(w, " {caution} fewer than 5 runs: the intervals are not reliable")?;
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
    layout: Layout,
) -> io::Result<()> {
    let Layout { width, glyphs: g, .. } = layout;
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

    let mut notes = Vec::new();
    if a.len().min(b.len()) < 5 {
        notes.push("fewer than 5 runs on one side: most verdicts will be inconclusive".to_string());
    }
    let differs = |f: fn(&RunRecord) -> String| {
        let all: std::collections::BTreeSet<_> = a.iter().chain(b).map(f).collect();
        all.len() > 1
    };
    for (what, f) in [
        ("backends", (|r| r.backend.clone()) as fn(&RunRecord) -> String),
        ("sampling intervals", |r| r.interval_ns.to_string()),
        ("machines or kernels", |r| format!("{:?}", r.host)),
    ] {
        if differs(f) {
            notes.push(format!("the runs used different {what}, which can explain a difference"));
        }
    }
    let failed = a.iter().chain(b).filter(|r| r.partial || r.timed_out).count();
    if failed > 0 {
        notes.push(format!("{failed} of the runs were interrupted or timed out"));
    }
    for note in notes {
        writeln!(w, " {} {}", paint(theme::CAUTION, g.warn), fit(&note, width.saturating_sub(4)))?;
    }
    let rule =
        format!("a verdict needs a change of at least {min_effect} % that both the interval and a rank test support");
    writeln!(w, " {}\n", paint(theme::DIM, fit(&rule, width.saturating_sub(2))))
}
