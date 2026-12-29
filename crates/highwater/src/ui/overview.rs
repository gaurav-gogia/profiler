//! Tables about several runs.
use super::report::{Layout, exit_text, fit, paint, wrap};
use super::theme;
use super::units;
use crate::group::{self, Key};
use crate::metrics::{self as m, Def};
use crate::record::{MarkKind, RunRecord};
use crate::report::gate::Checked;
use crate::report::{Check, Compared, Dataset, checks};
use crate::stats::across::summarize;
use crate::stats::compare::{Comparison, Correction, Verdict, tests};
use crate::stats::gate::Outcome;
use anstyle::Style;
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
    let mut rows = Vec::new();
    for d in defs {
        let values: Vec<_> = runs.iter().filter_map(|r| r.value(d)).collect();
        let Some(s) = summarize(&values) else { continue };
        let show = |v| units::value(v, d.unit);
        let ci = s.ci.map_or("-".into(), |(a, b)| format!("{} to {}", show(a), show(b)));
        let spread = if s.mean != 0.0 { format!("{:.1} %", s.sd / s.mean.abs() * 100.0) } else { "-".into() };
        let missing = runs.len() - s.n;
        let label = if missing > 0 { format!("{} ({missing} n/a)", d.label) } else { d.label.into() };
        rows.push(vec![label, show(s.median), ci, spread, show(s.min), show(s.max)]);
    }
    aligned(w, &["Metric", "Median", "95 % interval", "SD", "Min", "Max"], &rows, 1, width)?;
    writeln!(w)?;
    // Oddities in wall time point at disturbed runs. Listing them for every metric is noise.
    let mut cautions = checks::of_group(&runs.iter().collect::<Vec<_>>(), &[m::TIME_WALL]);
    cautions.extend_from_slice(extra);
    notes(w, &cautions, layout)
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
            let used: Vec<_> = g.runs.iter().filter(|r| r.counts()).collect();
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
            if r.repeated_later() {
                state += ", repeated later";
            }
            // Runs of an experiment have no label, and their factors tell them apart.
            let label = r.label.clone().unwrap_or_else(|| r.factor_text());
            vec![
                format!("#{}", r.id.unwrap_or(0)),
                r.group.unwrap_or(0).to_string(),
                time.replace('T', " "),
                fit(if label.is_empty() { "-" } else { &label }, 20),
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

/// The cells after the medians: change, interval, effect size, p-value and verdict.
pub fn change_cells(c: &Comparison) -> [String; 5] {
    let e = &c.evidence;
    [
        e.change.map_or("-".into(), |v| format!("{v:+.1} %")),
        e.ci.map_or("-".into(), |(lo, hi)| format!("{lo:+.1} to {hi:+.1} %")),
        format!("{:+.2}", e.delta.value),
        if c.p_corrected < 0.001 { "< 0.001".into() } else { format!("{:.3}", c.p_corrected) },
        c.verdict.as_str().into(),
    ]
}

/// Draws rows with a style each. Leaves out the columns `spare`, one after the other, until the
/// table fits.
fn styled(
    w: &mut impl Write,
    mut header: Vec<&str>,
    mut rows: Vec<Vec<String>>,
    styles: &[Style],
    spare: &[&str],
    width: usize,
) -> io::Result<()> {
    let natural = |header: &[&str], rows: &[Vec<String>]| -> usize {
        let cells = |i: usize| rows.iter().map(move |r| r[i].chars().count());
        let column = |(i, h): (usize, &&str)| cells(i).fold(h.chars().count(), usize::max) + 2;
        // No gap after the last column, but a space before the first.
        header.iter().enumerate().map(column).sum::<usize>() - 1
    };
    for name in spare {
        if natural(&header, &rows) <= width {
            break;
        }
        if let Some(i) = header.iter().position(|h| h == name) {
            header.remove(i);
            rows.iter_mut().for_each(|r| drop(r.remove(i)));
        }
    }
    let mut table = Vec::new();
    aligned(&mut table, &header, &rows, 1, width)?;
    for (i, line) in String::from_utf8_lossy(&table).lines().enumerate() {
        match i.checked_sub(1).map(|i| styles[i]) {
            Some(style) => writeln!(w, "{}", paint(style, line))?,
            None => writeln!(w, "{line}")?,
        }
    }
    writeln!(w)
}

/// Neither direction is good in itself, so both use the same style.
fn verdict_style(verdict: Verdict) -> Style {
    if matches!(verdict, Verdict::Lower | Verdict::Higher) { theme::TITLE } else { theme::DIM }
}

/// The candidates against the baseline, metric by metric.
pub fn comparison(w: &mut impl Write, d: &Dataset, extra: &[String], layout: Layout) -> io::Result<()> {
    const NAME: usize = 24;
    /// Longer names do not fit above a column of medians.
    const HEADING: usize = 10;
    const DELTA: &str = "Delta";
    const INTERVAL: &str = "95 % interval";
    let width = layout.width;
    let Some(baseline) = d.baseline else { return Ok(()) };
    let p = if d.correction == Correction::Holm { "p (Holm)" } else { "p" };
    // The verdict takes the interval into account, so it is the last thing to go.
    let spare = [DELTA, p, INTERVAL];
    let names: Vec<String> = d.short_names().iter().map(|n| fit(n, NAME)).collect();
    let title = |i: usize| format!("{} ({} runs)", names[i], d.groups[i].runs.len());
    let candidates: Vec<usize> = (0..d.groups.len()).filter(|i| *i != baseline).collect();
    let head = match candidates[..] {
        [one] => format!("{} compared with {}", title(baseline), title(one)),
        _ => {
            let list = candidates.iter().map(|&i| title(i)).collect::<Vec<_>>().join(", ");
            format!("{} is the baseline for {list}", title(baseline))
        }
    };
    let lead = "highwater  ".len();
    for (i, line) in wrap(&head, width.saturating_sub(lead + 2)).iter().enumerate() {
        let name = if i == 0 { paint(theme::TITLE, "highwater") + "  " } else { " ".repeat(lead) };
        writeln!(w, "{} {name}{line}", if i == 0 { "\n" } else { "" })?;
    }
    writeln!(w)?;
    if d.comparisons.is_empty() {
        return writeln!(w, " the groups have no metric in common\n");
    }

    if let [candidate] = candidates[..] {
        let row = |c: &Compared| {
            let (e, unit) = (&c.result.evidence, c.def.unit);
            let mut row = vec![c.def.label.to_string(), units::value(e.median_a, unit), units::value(e.median_b, unit)];
            row.extend(change_cells(&c.result));
            row
        };
        let (mut a, mut b) = (names[baseline].as_str(), names[candidate].as_str());
        if a.chars().count().max(b.chars().count()) > HEADING {
            (a, b) = ("Baseline", "Candidate");
        }
        let header = vec!["Metric", a, b, "Change", INTERVAL, DELTA, p, "Verdict"];
        let styles: Vec<_> = d.comparisons.iter().map(|c| verdict_style(c.result.verdict)).collect();
        styled(w, header, d.comparisons.iter().map(row).collect(), &styles, &spare, width)?;
    } else {
        for same_metric in d.comparisons.chunk_by(|a, b| a.def == b.def) {
            let def = same_metric[0].def;
            let mut first =
                vec![names[baseline].clone(), units::value(same_metric[0].result.evidence.median_a, def.unit)];
            first.extend(["-", "-", "-", "-", "baseline"].map(String::from));
            let mut rows = vec![first];
            let mut styles = vec![theme::DIM];
            for c in same_metric {
                let mut row = vec![names[c.candidate].clone(), units::value(c.result.evidence.median_b, def.unit)];
                row.extend(change_cells(&c.result));
                rows.push(row);
                styles.push(verdict_style(c.result.verdict));
            }
            let header = vec![def.label, "Median", "Change", INTERVAL, DELTA, p, "Verdict"];
            styled(w, header, rows, &styles, &spare, width)?;
        }
    }

    let about = |c: &Check| c.group.map_or(c.text.clone(), |g| format!("{}: {}", names[g], c.text));
    let mut cautions: Vec<String> = d.checks.iter().map(about).collect();
    cautions.extend_from_slice(extra);
    notes(w, &cautions, layout)?;
    for text in explanations(d) {
        for line in wrap(&text, width.saturating_sub(2)) {
            writeln!(w, " {}", paint(theme::DIM, line))?;
        }
    }
    writeln!(w)
}

/// The result of the regression check, one line per limit and candidate.
pub fn gate(w: &mut impl Write, d: &Dataset, checked: &[Checked], layout: Layout) -> io::Result<()> {
    let names = d.short_names();
    let mut undecided = false;
    writeln!(w, " {}", paint(theme::TITLE, "Regression check"))?;
    for c in checked {
        let (style, glyph, word) = match c.outcome {
            Outcome::Worse => (theme::BAD, layout.glyphs.fail, "worse"),
            Outcome::NotWorse => (theme::GOOD, layout.glyphs.ok, "not worse"),
            Outcome::Unclear => (theme::CAUTION, layout.glyphs.warn, "unclear"),
        };
        undecided |= c.outcome == Outcome::Unclear;
        let interval = d.compared(c.limit.def, c.candidate).map(|x| change_cells(x)[1].clone());
        let interval = interval.filter(|i| i != "-").map_or(String::new(), |i| format!(", change {i}"));
        let direction = if c.limit.def.more_is_better() { "less" } else { "more" };
        let text = format!(
            "{word}: {} of {}{interval}; the limit is {} % {direction}",
            c.limit.def.label_in_text(),
            names[c.candidate],
            c.limit.percent
        );
        for (i, line) in wrap(&text, layout.width.saturating_sub(5)).iter().enumerate() {
            let lead = if i == 0 { paint(style, glyph) } else { " ".into() };
            writeln!(w, " {lead} {line}")?;
        }
    }
    if undecided {
        let text = "unclear: these runs show neither a change beyond the limit nor that there is none; more runs or a \
                    larger limit help";
        for line in wrap(text, layout.width.saturating_sub(2)) {
            writeln!(w, " {}", paint(theme::DIM, line))?;
        }
    }
    writeln!(w)
}

/// How to read a comparison.
pub fn explanations(d: &Dataset) -> Vec<String> {
    let mut out = Vec::new();
    // One value per metric is enough: the largest, so that nothing is promised too much.
    let mut detectable: Vec<(&Def, f64)> = Vec::new();
    for c in d.comparisons.iter().filter(|c| c.result.verdict == Verdict::Inconclusive) {
        let Some(change) = c.result.evidence.detectable else { continue };
        match detectable.last_mut().filter(|(def, _)| *def == c.def) {
            Some(last) => last.1 = last.1.max(change),
            None => detectable.push((c.def, change)),
        }
    }
    if !detectable.is_empty() {
        let list = detectable.iter().map(|(def, change)| format!("{} {change:.1} %", def.label_in_text()));
        out.push(format!(
            "inconclusive does not mean equal; these runs could show changes from about: {}",
            list.collect::<Vec<_>>().join(", ")
        ));
    }
    let evidence: Vec<_> = d.comparisons.iter().map(|c| c.result.evidence.clone()).collect();
    let tests = tests(&evidence);
    if tests > 1 {
        out.push(match d.correction {
            Correction::Holm => {
                format!("{tests} tests, corrected together (Holm); the intervals are per test and not corrected")
            }
            Correction::None => {
                format!("{tests} tests without a correction: about 1 in 20 finds a difference where none is")
            }
        });
    }
    if evidence.iter().any(|e| e.paired) {
        let which = if evidence.iter().all(|e| e.paired) { "" } else { "some runs were " };
        out.push(format!("{which}compared round by round; the change is the median of all rounds, not of the medians"));
    }
    out.push(format!(
        "a verdict needs a change of at least {} % that both the interval and a rank test support",
        d.min_effect
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::tests::{dataset, run, runs};
    use crate::report::{Request, Set, Tested, build};
    use crate::ui::theme::UNICODE;

    fn draw(d: &Dataset, width: usize) -> String {
        let mut out = Vec::new();
        comparison(&mut out, d, &["a note".into()], Layout { width, glyphs: UNICODE, verbose: false }).unwrap();
        String::from_utf8(anstream::adapter::strip_bytes(&out).flatten().copied().collect()).unwrap()
    }

    fn three() -> Vec<RunRecord> {
        let more = (17..=24).map(|i| run(i, "same", 10.0 + (i * 5 % 8) as f64 * 0.01));
        runs().into_iter().chain(more).collect()
    }

    fn compare_three(runs: &[RunRecord]) -> Dataset {
        let set = |label: &str| Set {
            names: vec![label.into()],
            runs: runs.iter().filter(|r| r.label.as_deref() == Some(label)).collect(),
        };
        build(Request {
            selection: String::new(),
            headings: vec!["Label".into()],
            sets: ["slow", "fast", "same"].map(set).into(),
            baseline: Some(0),
            tested: Tested::Named(vec![m::TIME_WALL]),
            min_effect: 1.0,
            correction: Correction::Holm,
            excluded: vec![],
        })
    }

    #[test]
    fn verdicts_survive_every_width() {
        let (two, three) = (runs(), three());
        let mut long = dataset(&two);
        long.groups[0].names = vec!["a rather long name of the old version".into()];
        long.groups[1].names = vec!["another long name for the new version".into()];
        for d in [dataset(&two), long, compare_three(&three)] {
            for width in [70, 80, 100, 160] {
                let text = draw(&d, width);
                assert!(text.lines().all(|l| l.chars().count() <= width), "{width}\n{text}");
                let verdicts = text.lines().filter(|l| l.ends_with(" lower") || l.ends_with(" inconclusive")).count();
                assert_eq!(verdicts, 2, "{width}\n{text}");
                assert!(text.contains("95 % interval") || width < 80, "{width}\n{text}");
                assert!(text.contains("Delta") || width <= 80, "{width}\n{text}");
            }
        }
    }

    #[test]
    fn the_regression_check_fits_and_explains_doubt() {
        let runs = runs();
        let mut d = dataset(&runs);
        d.groups[1].names = vec!["a candidate with a long name that needs more than one line".into()];
        let limits = ["time.wall:5", "rate.input:0.5"].map(|l| l.parse().unwrap());
        let checked = crate::report::gate::check(&d, &limits);
        for width in [50, 160] {
            let mut out = Vec::new();
            gate(&mut out, &d, &checked, Layout { width, glyphs: UNICODE, verbose: false }).unwrap();
            let text = String::from_utf8(anstream::adapter::strip_bytes(&out).flatten().copied().collect()).unwrap();
            assert!(text.lines().all(|l| l.chars().count() <= width), "{width}\n{text}");
            assert!(text.contains("not worse: wall time of") && text.contains("unclear: input"), "{text}");
            assert!(width < 160 || text.contains("the limit is 0.5 % less"), "{text}");
        }
    }

    #[test]
    fn several_candidates_share_one_baseline() {
        let text = draw(&compare_three(&three()), 160);
        assert!(text.contains("slow (8 runs) is the baseline for fast (8 runs), same (8 runs)"), "{text}");
        let line = |name: &str| text.lines().find(|l| l.trim_start().starts_with(name)).unwrap().to_string();
        assert!(line("slow  ").ends_with("baseline"), "{text}");
        assert!(line("fast  ").contains("-19.9 %") && line("fast  ").ends_with("lower"), "{text}");
        assert!(line("same  ").ends_with("inconclusive"), "{text}");
        assert!(text.contains("could show changes from about: wall time 1.0 %"), "{text}");
        assert!(text.contains("2 tests, corrected together (Holm)") && text.contains("a note"), "{text}");
    }
}
