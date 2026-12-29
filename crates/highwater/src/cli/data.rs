//! Commands that work on stored runs.
use super::query::{Filters, Include, SELECTORS};
use super::{Failure, INTERNAL, Output, USAGE};
use crate::export::{self, json, table, xlsx};
use crate::group::Key;
use crate::import::xlsx_legacy;
use crate::metrics::{self, Def};
use crate::platform::terminal_width;
use crate::record::RunRecord;
use crate::store::{Selector, Warmup};
use crate::ui::overview;
use crate::ui::report::{Layout, Report};
use crate::ui::term;
use clap::ValueEnum;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Show stored runs
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct ShowArgs {
    /// Runs to show; the last one if neither runs nor filters are given
    #[arg(value_name = "RUNS")]
    runs: Vec<Selector>,
    #[command(flatten)]
    include: Include,
    #[command(flatten)]
    filters: Filters,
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
    #[command(flatten)]
    include: Include,
    #[command(flatten)]
    filters: Filters,
}

fn metric(s: &str) -> Result<&'static Def, String> {
    metrics::find(s).ok_or_else(|| {
        let near: Vec<_> = metrics::known().map(|d| d.id).filter(|id| id.contains(s.trim())).collect();
        if near.is_empty() { "unknown metric".into() } else { format!("did you mean {}?", near.join(", ")) }
    })
}

/// List stored runs, or count them in groups
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct ListArgs {
    /// Runs to list; all if omitted
    #[arg(value_name = "RUNS")]
    runs: Vec<Selector>,
    /// Count and summarize runs that share these: label, program, command, host, boot or note:KEY
    #[arg(long, value_name = "KEY", value_delimiter = ',')]
    by: Vec<Key>,
    #[command(flatten)]
    filters: Filters,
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
    runs: Vec<Selector>,
    #[arg(short, long, value_enum)]
    format: Format,
    /// File to write, '-' for standard output. An existing file is replaced
    #[arg(short, long, value_name = "FILE", default_value = "-")]
    output: PathBuf,
    /// Include the time series (JSON only)
    #[arg(long)]
    samples: bool,
    #[command(flatten)]
    filters: Filters,
}

/// Import a workbook written by profiler.py
#[derive(clap::Args)]
pub struct ImportArgs {
    #[arg(value_name = "WORKBOOK")]
    file: PathBuf,
}

/// Draws to the terminal. A closed pipe is not worth an error.
pub fn print(to_stderr: bool, draw: impl FnOnce(&mut Vec<u8>, Layout) -> io::Result<()>, output: &Output) {
    let layout = Layout { width: terminal_width(), glyphs: output.glyphs, verbose: output.verbose };
    let mut text = Vec::new();
    if draw(&mut text, layout).is_ok() {
        let _ = if to_stderr { term::stderr().write_all(&text) } else { term::stdout().write_all(&text) };
    }
}

/// Statistics about nothing would be an empty report.
pub fn not_empty(runs: Vec<RunRecord>) -> Result<Vec<RunRecord>, Failure> {
    if runs.is_empty() {
        let hint = Some("highwater list shows the stored runs".into());
        return Err(Failure { message: "no run matches these filters".into(), hint, code: INTERNAL });
    }
    Ok(runs)
}

pub fn show(args: ShowArgs, output: &Output) -> Result<u8, Failure> {
    let store = output.open_store()?;
    let selectors = if args.runs.is_empty() && args.filters.is_empty() { vec![Selector::Last] } else { args.runs };
    let runs = not_empty(store.select(&args.filters.query(selectors.clone(), Warmup::Exclude))?)?;
    let (mut runs, left_out) = args.include.apply(runs, &selectors)?;
    if let [one] = &mut runs[..] {
        store.load_samples(one)?;
    }
    let notes: Vec<String> = left_out.text().into_iter().collect();
    print(
        false,
        |w, layout| match &runs[..] {
            [one] => {
                Report(one).write_with_charts(w, layout)?;
                overview::notes(w, &notes, layout)
            }
            many => overview::repetitions(w, many, &notes, layout),
        },
        output,
    );
    Ok(0)
}

pub fn compare(args: CompareArgs, output: &Output) -> Result<u8, Failure> {
    let store = output.open_store()?;
    let side = |selector: &Selector| {
        let selectors = std::slice::from_ref(selector);
        let runs = store.select(&args.filters.query(selectors.to_vec(), Warmup::Exclude))?;
        args.include.apply(runs, selectors)
    };
    let ((a, out_a), (b, out_b)) = (side(&args.baseline)?, side(&args.candidate)?);
    let names = (args.baseline.to_string(), args.candidate.to_string());
    let defs = if args.metric.is_empty() {
        metrics::known().filter(|d| output.verbose || d.headline).collect()
    } else {
        args.metric
    };
    let notes: Vec<String> = (out_a + out_b).text().into_iter().collect();
    print(
        false,
        |w, layout| overview::comparison(w, (&names.0, &a), (&names.1, &b), &defs, args.min_effect, &notes, layout),
        output,
    );
    Ok(0)
}

pub fn list(args: ListArgs, output: &Output) -> Result<u8, Failure> {
    let runs = output.open_store()?.select(&args.filters.query(args.runs, Warmup::Include))?;
    if runs.is_empty() {
        term::status(format_args!("no runs match"));
    } else if args.by.is_empty() {
        print(false, |w, layout| overview::list(w, &runs, layout.width), output);
    } else {
        print(false, |w, layout| overview::groups(w, &runs, &args.by, layout.width), output);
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
    let store = output.open_store()?;
    let mut runs = store.select(&args.filters.query(args.runs, Warmup::Include))?;
    if args.samples {
        runs.iter_mut().try_for_each(|r| store.load_samples(r))?;
    }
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
    let mut store = output.create_or_open_store()?;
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
