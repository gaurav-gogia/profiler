//! The report printed after a run.
use super::theme::{self, Glyphs};
use super::{charts, units};
use crate::metrics::{self as m, Metric, Quality, Unit};
use crate::platform::Exit;
use crate::record::RunRecord;
use crate::stats::series::window_rates;
use anstyle::Style;
use std::io::{self, Write};

/// Draws one run.
pub struct Report<'a>(pub &'a RunRecord);

#[derive(Clone, Copy)]
pub struct Layout {
    pub width: usize,
    pub glyphs: Glyphs,
    /// Show every metric, not only the headline ones.
    pub verbose: bool,
}

pub fn paint(style: Style, text: impl std::fmt::Display) -> String {
    format!("{style}{text}{style:#}")
}

/// Shortens to `max` characters, marking the cut.
pub fn fit(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.into();
    }
    let kept: String = text.chars().take(max.saturating_sub(3)).collect();
    format!("{kept}...")
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().expect("never empty");
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            lines.push(word.into());
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    lines
}

/// Labels both ends of a chart that is `width` characters wide, or gives the range if they would touch.
fn time_axis(end: &str, width: usize) -> String {
    let room = width.saturating_sub(1);
    if end.chars().count() < room { format!("0{end:>room$}") } else { format!("0 to {end}") }
}

pub fn exit_text(exit: Exit) -> String {
    match exit {
        // Windows reports crashes as codes such as 0xC0000005, which are known in this form.
        Exit::Code(c) if !(-0xffff..=0xffff).contains(&c) => format!("exit {:#010X}", c as u32).replace('X', "x"),
        Exit::Code(c) => format!("exit {c}"),
        Exit::Signal(s) => format!("killed by signal {s}"),
    }
}

impl Report<'_> {
    /// The report followed by one chart per time series.
    pub fn write_with_charts(&self, w: &mut impl Write, layout: Layout) -> io::Result<()> {
        self.write(w, layout)?;
        let samples = &self.0.samples;
        let slow = || samples.iter().filter(|s| s.has_slow);
        let rate = |points: Vec<(u64, f64)>, scale: f64| -> Vec<(u64, f64)> {
            let mut t = points.first().map_or(0, |p| p.0);
            let mut out = Vec::new();
            for (rate, dt) in window_rates(&points, crate::engine::summary::RATE_WINDOW_NS) {
                out.push((t, rate * scale));
                t += dt as u64;
            }
            out
        };
        let series = [
            ("CPU", Unit::Cores, rate(samples.iter().map(|s| (s.t_ns, s.cpu_us as f64)).collect(), 1e-6)),
            ("RSS, tree", Unit::Bytes, slow().map(|s| (s.t_ns, s.rss as f64)).collect()),
            ("Threads", Unit::Count, samples.iter().map(|s| (s.t_ns, f64::from(s.tasks))).collect()),
            ("Read", Unit::BytesPerSecond, rate(slow().filter_map(|s| Some((s.t_ns, s.rchar? as f64))).collect(), 1.0)),
            (
                "Written",
                Unit::BytesPerSecond,
                rate(slow().filter_map(|s| Some((s.t_ns, s.wchar? as f64))).collect(), 1.0),
            ),
        ];
        for (name, unit, points) in series {
            let max = points.iter().map(|p| p.1).fold(0.0, f64::max);
            if points.len() < 2 || max <= 0.0 {
                continue; // nothing to see, and the table has the totals
            }
            let width = layout.width.saturating_sub(16).clamp(10, 100);
            writeln!(w, " {}", paint(theme::TITLE, name))?;
            let rows = charts::area(&points, width, 5, &layout.glyphs.bars);
            for (i, row) in rows.iter().enumerate() {
                let axis = match i {
                    0 => units::value(max, unit),
                    _ if i + 1 == rows.len() => "0".into(),
                    _ => String::new(),
                };
                writeln!(w, " {axis:>13} {}", paint(theme::NOTE, row))?;
            }
            let end = units::duration(points[points.len() - 1].0 as f64);
            let drawn = rows.first().map_or(0, |r| r.chars().count());
            writeln!(w, " {:>13} {}\n", "", paint(theme::DIM, time_axis(&end, drawn)))?;
        }
        Ok(())
    }

    pub fn write(&self, w: &mut impl Write, layout: Layout) -> io::Result<()> {
        let Layout { width, glyphs: g, verbose } = layout;
        writeln!(w)?;
        let run = self.0;
        let name = paint(theme::TITLE, "highwater");
        writeln!(w, " {name}  {}", fit(&run.command(), width.saturating_sub(12).max(20)))?;
        let mut about = Vec::new();
        about.extend(run.id.map(|id| format!("run #{id}")));
        about.extend(run.label.as_ref().map(|l| format!("label {l}")));
        about.extend(run.warmup.then(|| "warmup".to_string()));
        about.extend((!run.tags.is_empty()).then(|| format!("tags {}", run.tags.join(" "))));
        about.extend(run.annotations.iter().map(|(k, v)| format!("{k}: {v}")));
        let sep = format!(" {} ", g.dot);
        if !about.is_empty() {
            for line in wrap(&about.join(&sep), width.saturating_sub(2)) {
                writeln!(w, " {}", paint(theme::DIM, line))?;
            }
        }

        let ok = matches!(run.exit, Some(Exit::Code(0)) | None) && !run.timed_out && !run.partial;
        let (mark, style) = if ok { (g.ok, theme::GOOD) } else { (g.fail, theme::BAD) };
        let mut parts = vec![run.exit.map_or("imported, exit code unknown".into(), exit_text)];
        if run.timed_out {
            parts.push("timed out".into());
        }
        if run.partial {
            parts.push("interrupted, partial result".into());
        }
        parts.push(format!("backend {}", run.backend));
        let requested = units::duration(run.interval_ns as f64);
        parts.push(match run.value(m::SAMPLING_ACHIEVED) {
            Some(a) => format!("interval {requested} (achieved {})", units::duration(a)),
            None => format!("interval {requested}"),
        });
        for (i, line) in wrap(&parts.join(&sep), width.saturating_sub(4)).iter().enumerate() {
            let lead = if i == 0 { paint(style, mark) } else { " ".repeat(mark.chars().count()) };
            writeln!(w, " {lead} {line}")?;
        }
        writeln!(w)?;
        self.table(w, layout)?;

        if width >= 70 && self.0.samples.len() >= 8 {
            self.sparklines(w, layout)?;
        }
        for warning in &run.warnings {
            for (i, line) in wrap(warning, width.saturating_sub(4)).iter().enumerate() {
                let lead = if i == 0 { paint(theme::CAUTION, g.warn) } else { " ".into() };
                writeln!(w, " {lead} {line}")?;
            }
        }
        if verbose && !run.host.os.is_empty() {
            let h = &run.host;
            let vm = if h.virtual_machine { ", virtual machine" } else { "" };
            let text = format!("{}{sep}kernel {}{sep}{}, {} CPUs{vm}", h.os, h.kernel, h.cpu_model, h.cpus);
            for line in wrap(&text, width.saturating_sub(2)) {
                writeln!(w, " {}", paint(theme::DIM, line))?;
            }
        }
        if let (false, Some(own), Some(missed)) =
            (verbose, run.value(m::PROFILER_CPU_PCT), run.value(m::SAMPLING_MISSED))
        {
            let text =
                format!("profiler used {own:.2} % of one core{sep}{missed:.0} missed ticks{sep}-v shows all metrics");
            for line in wrap(&text, width.saturating_sub(2)) {
                writeln!(w, " {}", paint(theme::DIM, line))?;
            }
        }
        writeln!(w)
    }

    fn table(&self, w: &mut impl Write, layout: Layout) -> io::Result<()> {
        let Layout { width, glyphs: g, verbose } = layout;
        // Unavailable headline metrics stay visible, so a gap is never mistaken for zero.
        let rows: Vec<(&Metric, String)> = self
            .0
            .metrics
            .iter()
            .filter(|x| verbose || x.def.headline)
            .map(|x| (x, x.value().map_or("n/a".into(), |v| units::value(v, x.def.unit))))
            .collect();
        let labels = rows.iter().map(|r| r.0.def.label.len()).max().unwrap_or(0).max(6);
        let values = rows.iter().map(|r| r.1.chars().count()).max().unwrap_or(0).max(5);
        // Symbol, space, "unavailable". Narrow terminals get the symbol only.
        let compact = 1 + labels + 2 + values + 2 + 13 > width;
        let quality = if compact { 1 } else { 13 };
        let labels = labels.min(width.saturating_sub(1 + 2 + values + 2 + quality).max(6));
        let room = width.saturating_sub(1 + labels + 2 + values + 2 + quality + 2);
        let with_source = !compact && room >= 12;
        let head = format!("{:labels$}  {:>values$}", "Metric", "Value");
        let head = if compact { head } else { format!("{head}  {:quality$}", "Quality") };
        let head = if with_source { format!("{head}  Source") } else { head };
        writeln!(w, " {}", paint(theme::DIM, head.trim_end()))?;
        for (x, value) in &rows {
            let symbol = g.quality(x.quality);
            let mark = if compact { symbol.into() } else { format!("{symbol} {}", x.quality.as_str()) };
            let mark = paint(theme::quality(x.quality), format!("{mark:quality$}"));
            let label = fit(x.def.label, labels);
            write!(w, " {label:labels$}  {}  {mark}", paint(theme::TITLE, format!("{value:>values$}")))?;
            if with_source {
                write!(w, "  {}", paint(theme::DIM, fit(&x.source, room)))?;
            }
            writeln!(w)?;
        }
        if compact {
            let q = |q: Quality| format!("{} {}", g.quality(q), q.as_str());
            let key = [q(Quality::Exact), q(Quality::Sampled), q(Quality::Estimated)].join("  ");
            writeln!(w, "\n {}", paint(theme::DIM, fit(&key, width.saturating_sub(1))))?;
        }
        writeln!(w)
    }

    fn sparklines(&self, w: &mut impl Write, layout: Layout) -> io::Result<()> {
        let room = (layout.width - 16) / 2;
        let cpu: Vec<_> = self.0.samples.iter().map(|s| (s.t_ns, s.cpu_us as f64)).collect();
        // One point per slot, but never finer than the counter's resolution.
        let span = cpu[cpu.len() - 1].0 - cpu[0].0;
        let slot = (span / room as u64).max(20_000_000);
        let mut t = 0;
        let cpu: Vec<_> = window_rates(&cpu, slot)
            .into_iter()
            .map(|(rate, dt)| {
                t += dt as u64;
                (t, rate)
            })
            .collect();
        let rss: Vec<_> = self.0.samples.iter().filter(|s| s.has_slow).map(|s| (s.t_ns, s.rss as f64)).collect();
        let draw = |p: &[(u64, f64)]| charts::sparkline(p, room, &layout.glyphs.bars);
        let (cpu, rss) = (draw(&cpu), draw(&rss));
        if cpu.is_empty() && rss.is_empty() {
            return Ok(());
        }
        writeln!(w, " CPU {}   RSS {}", paint(theme::NOTE, cpu), paint(theme::NOTE, rss))?;
        writeln!(w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Sample;
    use crate::ui::theme::{ASCII, UNICODE};

    fn run() -> RunRecord {
        let samples = (0..200u64).map(|i| Sample {
            t_ns: i * 10_000_000,
            cpu_us: i * 9_000,
            tasks: 3,
            has_slow: i % 5 == 0,
            rss: (i + 1) << 20,
            rchar: Some(i * 5000),
            ..Default::default()
        });
        RunRecord {
            id: Some(42),
            label: Some("a rather long label for a run that should wrap on narrow terminals".into()),
            program: "./program".into(),
            args: vec!["--some-very-long-option=with-a-value".into(); 4],
            backend: "cgroup".into(),
            interval_ns: 10_000_000,
            exit: Some(Exit::Code(0)),
            metrics: m::ALL
                .iter()
                .enumerate()
                .map(|(i, d)| match i % 4 {
                    0 => Metric::missing(d, "the run ended before the first sample"),
                    1 => Metric::new(d, 1_234_567_890.0, Quality::Exact, "cpu.stat"),
                    2 => Metric::new(d, 12.0, Quality::Sampled, "/proc statm"),
                    _ => Metric::new(d, 0.0, Quality::Estimated, "/proc io, lower bound"),
                })
                .collect(),
            warnings: vec![
                "a warning that is long enough to need more than one line on every sensible terminal width".into(),
            ],
            samples: samples.collect(),
            ..Default::default()
        }
    }

    fn draw(layout: Layout) -> String {
        let mut out = Vec::new();
        Report(&run()).write_with_charts(&mut out, layout).unwrap();
        anstream::adapter::strip_bytes(&out).to_string()
    }

    trait Text {
        fn to_string(self) -> String;
    }
    impl Text for anstream::adapter::StrippedBytes<'_> {
        fn to_string(self) -> String {
            String::from_utf8(self.flatten().copied().collect()).unwrap()
        }
    }

    #[test]
    fn fits_every_width() {
        for width in [50, 80, 120, 200] {
            for verbose in [false, true] {
                let text = draw(Layout { width, glyphs: UNICODE, verbose });
                for line in text.lines() {
                    assert!(line.chars().count() <= width, "{width}: {} {line:?}", line.chars().count());
                }
            }
        }
    }

    #[test]
    fn time_axis_labels_stay_apart() {
        for samples in 2..=30 {
            let mut run = run();
            run.samples.truncate(samples);
            let mut out = Vec::new();
            Report(&run).write_with_charts(&mut out, Layout { width: 50, glyphs: UNICODE, verbose: false }).unwrap();
            let text = anstream::adapter::strip_bytes(&out).to_string();
            let end = units::duration(run.samples[samples - 1].t_ns as f64);
            let axes: Vec<_> =
                text.lines().map(str::trim).filter(|l| l.starts_with('0') && l.ends_with(&end)).collect();
            assert!(!axes.is_empty(), "{samples} samples\n{text}");
            for axis in axes {
                assert!(axis.starts_with("0 "), "{samples} samples: {axis:?}");
            }
            assert!(text.lines().all(|l| l.chars().count() <= 50), "{samples} samples\n{text}");
        }
    }

    #[test]
    fn quality_is_readable_without_color() {
        let text = draw(Layout { width: 80, glyphs: UNICODE, verbose: false });
        for word in ["exact", "sampled", "estimated", "unavailable", "n/a", "run #42", "exit 0"] {
            assert!(text.contains(word), "{word}\n{text}");
        }
    }

    #[test]
    fn ascii_mode_is_ascii() {
        let text = draw(Layout { width: 100, glyphs: ASCII, verbose: true });
        let odd: String = text.chars().filter(|c| !c.is_ascii()).collect();
        assert!(odd.is_empty(), "{odd}");
    }
}
