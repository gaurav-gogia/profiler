//! One row per run, as CSV or Markdown.
use crate::metrics::{self as m, Def};
use crate::platform::Exit;
use crate::record::RunRecord;
use crate::ui::units;

/// Columns that describe a run, before its metrics.
pub const INFO: [&str; 13] = [
    "id",
    "group",
    "warmup",
    "label",
    "tags",
    "started_at",
    "command",
    "backend",
    "interval_ns",
    "exit",
    "timed_out",
    "partial",
    "warnings",
];

pub fn info(r: &RunRecord) -> [String; 13] {
    let id = |v: Option<i64>| v.map(|v| v.to_string()).unwrap_or_default();
    [
        id(r.id),
        id(r.group),
        r.warmup.to_string(),
        r.label.clone().unwrap_or_default(),
        r.tags.join(" "),
        r.started_at.clone(),
        r.command(),
        r.backend.clone(),
        r.interval_ns.to_string(),
        match r.exit {
            Some(Exit::Code(c)) => c.to_string(),
            Some(Exit::Signal(s)) => format!("signal {s}"),
            None => String::new(),
        },
        r.timed_out.to_string(),
        r.partial.to_string(),
        r.warnings.join("; "),
    ]
}

/// Columns added after version 0.1. They come last, so that older readers keep working.
pub const CONTEXT: [&str; 4] = ["marks", "config_repeat", "boot_run", "boot_repeat"];

pub fn context(r: &RunRecord) -> [String; 4] {
    let number = |v: Option<i64>| v.map(|v| v.to_string()).unwrap_or_default();
    [
        marks(r),
        number(r.position.map(|p| p.config_repeat)),
        number(r.position.and_then(|p| p.boot_run)),
        number(r.position.and_then(|p| p.boot_repeat)),
    ]
}

fn marks(r: &RunRecord) -> String {
    r.marks.iter().map(|m| m.mark.as_str()).collect::<Vec<_>>().join(" ")
}

/// Metrics present in at least one run, in report order.
pub fn used_metrics(runs: &[RunRecord]) -> Vec<&'static Def> {
    m::known().filter(|d| runs.iter().any(|r| r.metric(d).is_some())).collect()
}

/// Keys of all annotations, sorted.
pub fn annotation_keys(runs: &[RunRecord]) -> Vec<&str> {
    let mut keys: Vec<_> = runs.iter().flat_map(|r| r.annotations.keys().map(String::as_str)).collect();
    keys.sort();
    keys.dedup();
    keys
}

/// Values in base units. Each metric has a second column with its quality.
pub fn csv(runs: &[RunRecord]) -> csv::Result<Vec<u8>> {
    let (defs, keys) = (used_metrics(runs), annotation_keys(runs));
    let mut out = csv::Writer::from_writer(Vec::new());
    let mut header: Vec<String> = INFO.iter().map(|s| s.to_string()).collect();
    header.extend(defs.iter().flat_map(|d| [d.id.to_string(), format!("{}.quality", d.id)]));
    header.extend(keys.iter().map(|k| format!("note.{k}")));
    header.extend(CONTEXT.map(String::from));
    out.write_record(&header)?;
    for r in runs {
        let mut row = info(r).to_vec();
        for d in &defs {
            let metric = r.metric(d);
            row.push(metric.and_then(|x| x.value()).map(|v| v.to_string()).unwrap_or_default());
            row.push(metric.map(|x| x.quality.as_str()).unwrap_or_default().into());
        }
        row.extend(keys.iter().map(|k| r.annotations.get(*k).cloned().unwrap_or_default()));
        row.extend(context(r));
        out.write_record(&row)?;
    }
    out.into_inner().map_err(|e| e.into_error().into())
}

/// Headline metrics in readable units.
pub fn markdown(runs: &[RunRecord]) -> String {
    let defs: Vec<_> = used_metrics(runs).into_iter().filter(|d| d.headline).collect();
    let cell = |s: &str| s.replace('|', "\\|").replace('\n', " ");
    let mut out = String::from("| Run | Label | Command |");
    defs.iter().for_each(|d| out += &format!(" {} |", d.label));
    out += "\n|---:|---|---|";
    out += &"---:|".repeat(defs.len());
    out.push('\n');
    for r in runs {
        let id = r.id.map(|i| i.to_string()).unwrap_or_default();
        let label = r.label.as_deref().unwrap_or("");
        let label = if r.marks.is_empty() { label.into() } else { format!("{label} ({})", marks(r)) };
        out += &format!("| {id} | {} | `{}` |", cell(label.trim()), cell(&r.command()));
        for d in &defs {
            // The same marks as in the terminal report: ~ sampled, ? estimated.
            out += &match r.metric(d).and_then(|x| Some((x.value()?, x.quality))) {
                Some((v, m::Quality::Exact)) => format!(" {} |", units::value(v, d.unit)),
                Some((v, m::Quality::Sampled)) => format!(" ~{} |", units::value(v, d.unit)),
                Some((v, _)) => format!(" {} ? |", units::value(v, d.unit)),
                None => " n/a |".into(),
            };
        }
        out.push('\n');
    }
    out + "\n`~` sampled, `?` estimated, everything else exact.\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{Metric, Quality};

    #[test]
    fn missing_values_are_empty_not_zero() {
        let run = RunRecord {
            program: "a,b".into(),
            metrics: vec![
                Metric::new(m::TIME_WALL, 2e9, Quality::Exact, "x"),
                Metric::missing(m::RSS_TREE_PEAK, "none"),
            ],
            ..Default::default()
        };
        let text = String::from_utf8(csv(std::slice::from_ref(&run)).unwrap()).unwrap();
        assert!(text.contains("\"a,b\""), "{text}");
        assert!(text.trim_end().ends_with("2000000000,exact,,unavailable,,,,"), "{text}");
        let md = markdown(&[run]);
        assert!(md.contains("| 2.000 s | n/a |"), "{md}");
    }
}
