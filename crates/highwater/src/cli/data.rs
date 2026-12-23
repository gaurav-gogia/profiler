//! Commands that work on stored runs.
use super::{Failure, INTERNAL, Output, USAGE};
use crate::export::{self, json, table, xlsx};
use crate::import::xlsx_legacy;
use crate::metrics::{self, Def};
use crate::platform::terminal_width;
use crate::store::{Filter, Selector, Store};
use crate::ui::overview;
use crate::ui::report::{Layout, Report};
use crate::ui::term;
use clap::ValueEnum;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const SELECTORS: &str = "\
Selecting runs:
  42 or #42   the run with this id
  last        the most recent run
  NAME        runs with this label (label:NAME if it looks like something else)
  tag:NAME    runs with this tag
  group:N     all repetitions started by one command
Warmup runs are left out unless selected by id.";

/// Show stored runs
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct ShowArgs {
    #[arg(value_name = "RUNS", default_value = "last")]
    runs: Selector,
}

/// Compare two sets of stored runs
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct CompareArgs {
    #[arg(value_name = "BASELINE")]
    baseline: Selector,
    #[arg(value_name = "CANDIDATE")]
    candidate: Selector,
    /// Compare this metric, for example time.wall (repeatable)
    #[arg(long, value_name = "ID", value_parser = metric)]
    metric: Vec<&'static Def>,
    /// Smallest change in percent that counts
    #[arg(long, value_name = "PERCENT", default_value_t = 1.0)]
    min_effect: f64,
}

fn metric(s: &str) -> Result<&'static Def, String> {
    metrics::find(s).ok_or_else(|| {
        let near: Vec<_> = metrics::ALL.iter().map(|d| d.id).filter(|id| id.contains(s.trim())).collect();
        if near.is_empty() { "unknown metric".into() } else { format!("did you mean {}?", near.join(", ")) }
    })
}

/// List stored runs
#[derive(clap::Args)]
pub struct ListArgs {
    /// Only runs with this label
    #[arg(long)]
    label: Option<String>,
    /// Only runs with this tag
    #[arg(long)]
    tag: Option<String>,
    /// Only runs started at or after this UTC time, for example 2026-12-23
    #[arg(long, value_name = "DATE")]
    since: Option<String>,
    /// Only programs whose name contains this text
    #[arg(long)]
    program: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Json,
    Csv,
    Md,
    Xlsx,
}

/// Export stored runs as JSON, CSV, Markdown or an Excel workbook
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct ExportArgs {
    /// Runs to export; all if omitted
    #[arg(value_name = "RUNS")]
    runs: Option<Selector>,
    #[arg(short, long, value_enum)]
    format: Format,
    /// File to write, '-' for standard output. An existing file is replaced
    #[arg(short, long, value_name = "FILE", default_value = "-")]
    output: PathBuf,
    /// Include the time series (JSON only)
    #[arg(long)]
    samples: bool,
}

/// Import a workbook written by profiler.py
#[derive(clap::Args)]
pub struct ImportArgs {
    #[arg(value_name = "WORKBOOK")]
    file: PathBuf,
}

/// Add notes to a stored run
#[derive(clap::Args)]
pub struct AnnotateArgs {
    #[arg(value_name = "RUN")]
    run: Selector,
    #[arg(value_name = "KEY=VALUE", required = true, value_parser = note)]
    notes: Vec<(String, String)>,
}

pub fn note(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.into(), v.into())),
        _ => Err("expected KEY=VALUE".into()),
    }
}

/// Draws to the terminal. A closed pipe is not worth an error.
pub fn print(to_stderr: bool, draw: impl FnOnce(&mut Vec<u8>, Layout) -> io::Result<()>, output: &Output) {
    let layout = Layout { width: terminal_width(), glyphs: output.glyphs, verbose: output.verbose };
    let mut text = Vec::new();
    if draw(&mut text, layout).is_ok() {
        let _ = if to_stderr { term::stderr().write_all(&text) } else { term::stdout().write_all(&text) };
    }
}

pub fn show(args: ShowArgs, output: &Output) -> Result<u8, Failure> {
    let runs = Store::open(&output.store)?.select(&args.runs, true)?;
    print(
        false,
        |w, layout| match &runs[..] {
            [one] => Report(one).write_with_charts(w, layout),
            many => overview::repetitions(w, many, layout.width, layout.glyphs, layout.verbose),
        },
        output,
    );
    Ok(0)
}

pub fn compare(args: CompareArgs, output: &Output) -> Result<u8, Failure> {
    let store = Store::open(&output.store)?;
    let (a, b) = (store.select(&args.baseline, false)?, store.select(&args.candidate, false)?);
    let names = (args.baseline.to_string(), args.candidate.to_string());
    let defs = if args.metric.is_empty() {
        let all = metrics::ALL.iter().chain(metrics::LEGACY).copied();
        all.filter(|d| output.verbose || d.headline).collect()
    } else {
        args.metric
    };
    print(
        false,
        |w, layout| overview::comparison(w, (&names.0, &a), (&names.1, &b), &defs, args.min_effect, layout),
        output,
    );
    Ok(0)
}

pub fn list(args: ListArgs, output: &Output) -> Result<u8, Failure> {
    let ListArgs { label, tag, since, program } = args;
    let runs = Store::open(&output.store)?.list(&Filter { label, tag, since, program })?;
    if runs.is_empty() {
        term::status(format_args!("no runs match"));
    } else {
        print(false, |w, layout| overview::list(w, &runs, layout.width), output);
    }
    Ok(0)
}

pub fn export(args: ExportArgs, output: &Output) -> Result<u8, Failure> {
    use std::io::IsTerminal;
    if matches!(args.format, Format::Xlsx) && args.output == Path::new("-") && io::stdout().is_terminal() {
        return Err(Failure {
            message: "a workbook cannot be shown in a terminal".into(),
            hint: Some("add --output results.xlsx".into()),
            code: USAGE,
        });
    }
    let store = Store::open(&output.store)?;
    let runs = match &args.runs {
        Some(s) => store.select(s, args.samples)?,
        None if args.samples => {
            let all = store.list(&Filter::default())?;
            let ids = all.iter().filter_map(|r| r.id);
            ids.map(|id| Ok(store.select(&Selector::Run(id), true)?.remove(0))).collect::<Result<_, Failure>>()?
        }
        None => store.list(&Filter::default())?,
    };
    let failed = |e: String| Failure { message: format!("cannot export: {e}"), hint: None, code: INTERNAL };
    let content = match args.format {
        Format::Json => json::many(&runs, args.samples).map_err(|e| failed(e.to_string()))?,
        Format::Csv => table::csv(&runs).map_err(|e| failed(e.to_string()))?,
        Format::Md => table::markdown(&runs).into_bytes(),
        Format::Xlsx => xlsx::workbook(&runs).map_err(|e| failed(e.to_string()))?,
    };
    export::write(&args.output, &content).map_err(|e| failed(format!("'{}': {e}", args.output.display())))?;
    if args.output != Path::new("-") && !output.quiet {
        term::status(format_args!("exported {} runs to {}", runs.len(), args.output.display()));
    }
    Ok(0)
}

pub fn import(args: ImportArgs, output: &Output) -> Result<u8, Failure> {
    let runs = xlsx_legacy::read(&args.file).map_err(|message| Failure {
        message,
        hint: Some("only workbooks written by profiler.py can be imported".into()),
        code: INTERNAL,
    })?;
    let mut store = Store::create_or_open(&output.store)?;
    let (mut added, mut present) = (0, 0);
    for mut run in runs {
        if store.has_legacy(&run)? {
            present += 1;
        } else {
            store.insert(&mut run)?;
            added += 1;
        }
    }
    if !output.quiet {
        let runs = if added == 1 { "run" } else { "runs" };
        term::status(format_args!("imported {added} {runs}, skipped {present} already stored"));
    }
    Ok(0)
}

pub fn annotate(args: AnnotateArgs, output: &Output) -> Result<u8, Failure> {
    let mut store = Store::open(&output.store)?;
    let runs = store.select(&args.run, false)?;
    for id in runs.iter().filter_map(|r| r.id) {
        store.annotate(id, &args.notes)?;
    }
    if !output.quiet {
        term::status(format_args!("annotated {} runs", runs.len()));
    }
    Ok(0)
}
