//! Commands that work on stored runs.
use super::query::{Filters, Include, LeftOut, Reason, SELECTORS, named};
use super::{Failure, INTERNAL, Output, USAGE};
use crate::export::xlsx::{self, WorkbookError};
use crate::export::{self, json, table};
use crate::group::{self, Key};
use crate::import::xlsx_legacy;
use crate::metrics::{self, Def};
use crate::platform::terminal_width;
use crate::record::RunRecord;
use crate::report::gate::{self, Limit};
use crate::report::redact::{HIDDEN, redact};
use crate::report::tables::{self, Units};
use crate::report::{self, Dataset, Excluded, Request, Set, Tested};
use crate::stats::compare::Correction;
use crate::stats::gate::Outcome;
use crate::store::{Selector, Warmup};
use crate::ui::overview;
use crate::ui::report::{Layout, Report};
use crate::ui::term;
use clap::ValueEnum;
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Smaller changes, in percent, rarely matter to anyone.
pub const DEFAULT_MIN_EFFECT: f64 = 1.0;

// Exit codes of the regression check. A CI job must be able to tell doubt from a bad result.
const WORSE: u8 = 1;
const UNCLEAR: u8 = 3;

/// Show stored runs
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct ShowArgs {
    /// Runs to show; the last one if neither runs nor filters are given
    #[arg(value_name = "RUNS")]
    runs: Vec<Selector>,
    /// Also list every process of the run
    #[arg(long)]
    processes: bool,
    #[command(flatten)]
    include: Include,
    #[command(flatten)]
    filters: Filters,
}

/// Compare sets of stored runs with a baseline
#[derive(clap::Args)]
#[command(
    after_help = SELECTORS,
    override_usage = "highwater compare [OPTIONS] <BASELINE> <CANDIDATE>...\n       \
                      highwater compare [OPTIONS] --by <KEY> --baseline <GROUP> [RUNS]..."
)]
pub struct CompareArgs {
    /// The baseline and one or more candidates; with --by the runs to split into groups
    #[arg(value_name = "RUNS")]
    runs: Vec<Selector>,
    /// Compare groups of runs that share these: label, program, command, host, boot, experiment,
    /// factor:NAME or note:KEY
    #[arg(long, value_name = "KEY", value_delimiter = ',', requires = "baseline")]
    by: Vec<Key>,
    /// Group that the others are compared with, or a part of its name that no other group has
    #[arg(long, value_name = "GROUP", requires = "by")]
    baseline: Option<String>,
    /// Write the result as JSON, '-' for standard output instead of the table
    #[arg(long, value_name = "FILE")]
    json: Option<PathBuf>,
    /// Check that no candidate is worse than the baseline by more than this, for example
    /// time.wall:5 (repeatable). Exits with 1 if one is, and with 3 if that is unclear. Without
    /// --metric, only these metrics are compared. More is worse, except for rate.input and
    /// size.saved_pct
    #[arg(long, value_name = "METRIC:PERCENT")]
    fail_on: Vec<Limit>,
    #[command(flatten)]
    judging: Judging,
    #[command(flatten)]
    include: Include,
    #[command(flatten)]
    filters: Filters,
}

/// How groups are compared.
#[derive(clap::Args)]
pub struct Judging {
    /// Compare this metric, for example time.wall (repeatable). Fewer metrics need less evidence
    #[arg(long, value_name = "ID", value_parser = metrics::lookup)]
    metric: Vec<&'static Def>,
    /// Smallest change in percent that counts
    #[arg(long, value_name = "PERCENT", default_value_t = DEFAULT_MIN_EFFECT, value_parser = percent)]
    min_effect: f64,
    /// Correction for comparing many things at once
    #[arg(long, value_name = "METHOD", value_enum, default_value = "holm")]
    correction: Correction,
}

impl Judging {
    fn tested(&self, limits: &[Limit], verbose: bool) -> Tested {
        let mut named: Vec<&'static Def> = Vec::new();
        for def in self.metric.iter().chain(limits.iter().map(|l| &l.def)) {
            if !named.contains(def) {
                named.push(def);
            }
        }
        match (named.is_empty(), verbose) {
            (false, _) => Tested::Named(named),
            (true, true) => Tested::All,
            (true, false) => Tested::Headline,
        }
    }
}

fn percent(s: &str) -> Result<f64, String> {
    match s.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(v),
        _ => Err("expected a number that is not negative".into()),
    }
}

/// List stored runs, or count them in groups
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct ListArgs {
    /// Runs to list; all if omitted
    #[arg(value_name = "RUNS")]
    runs: Vec<Selector>,
    /// Count and summarize runs that share these: label, program, command, host, boot, experiment,
    /// factor:NAME or note:KEY
    #[arg(long, value_name = "KEY", value_delimiter = ',')]
    by: Vec<Key>,
    #[command(flatten)]
    filters: Filters,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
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
    #[arg(short, long, value_enum, required_unless_present = "print_schema")]
    format: Option<Format>,
    /// File to write, '-' for standard output. An existing file is replaced
    #[arg(short, long, value_name = "FILE", default_value = "-")]
    output: PathBuf,
    /// Include the time series (JSON and XLSX; for CSV use --table samples)
    #[arg(long)]
    samples: bool,
    /// Most points per time series in a workbook. The smallest and largest values are kept
    #[arg(long, value_name = "N", default_value_t = 2000, value_parser = clap::value_parser!(u32).range(4..))]
    samples_per_run: u32,
    /// Include every process of the runs (JSON and XLSX; for CSV use --table processes)
    #[arg(long)]
    processes: bool,
    /// What a CSV file contains
    #[arg(long, value_name = "TABLE", value_enum, default_value = "runs")]
    table: CsvTable,
    /// Groups for the statistics: label, program, command, host, boot, experiment, factor:NAME or
    /// note:KEY.
    /// Workbooks use command if omitted, JSON then has no statistics
    #[arg(long, value_name = "KEY", value_delimiter = ',')]
    by: Vec<Key>,
    /// Group that the others are compared with, or a part of its name that no other group has
    #[arg(long, value_name = "GROUP")]
    baseline: Option<String>,
    /// Hide arguments, folders, declared paths and names of environment variables. Labels,
    /// tags and notes stay
    #[arg(long)]
    redact: bool,
    /// Print the JSON Schema of the JSON format and exit
    #[arg(long)]
    print_schema: bool,
    #[command(flatten)]
    judging: Judging,
    #[command(flatten)]
    include: Include,
    #[command(flatten)]
    filters: Filters,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CsvTable {
    /// One row per run
    Runs,
    /// One row per run and metric
    Metrics,
    /// One row per sample
    Samples,
    /// One row per run and process
    Processes,
    /// Two rows per run and declared path
    Sizes,
    /// One row per group and metric
    Summary,
    /// One row per comparison with the baseline
    Comparisons,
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
        store.load_processes(one)?;
    } else if args.processes {
        return Err(usage("--processes shows one run".into(), "name a single run, for example: last"));
    }
    let notes: Vec<String> = left_out.text().into_iter().collect();
    print(
        false,
        |w, layout| match &runs[..] {
            [one] => {
                Report(one).write_with_charts(w, layout)?;
                if args.processes {
                    Report(one).write_processes(w, layout)?;
                }
                overview::notes(w, &notes, layout)
            }
            many => overview::repetitions(w, many, &notes, layout),
        },
        output,
    );
    Ok(0)
}

pub fn usage(message: String, hint: &str) -> Failure {
    Failure { message, hint: Some(hint.into()), code: USAGE }
}

/// The group that `wanted` names: exactly, or as the only one that contains it.
fn baseline(names: &[Vec<String>], wanted: &str) -> Result<usize, Failure> {
    let names: Vec<String> = names.iter().map(|n| n.join(", ")).collect();
    if let Some(i) = names.iter().position(|n| n == wanted) {
        return Ok(i);
    }
    let matching: Vec<usize> = (0..names.len()).filter(|&i| names[i].contains(wanted)).collect();
    match matching[..] {
        [one] => Ok(one),
        _ => {
            const SHOWN: usize = 10;
            let found = if matching.is_empty() { "no group is" } else { "several groups match" };
            let candidates: Vec<usize> = if matching.is_empty() { (0..names.len()).collect() } else { matching };
            let mut list: Vec<_> = candidates.iter().take(SHOWN).map(|&i| format!("'{}'", names[i])).collect();
            if candidates.len() > SHOWN {
                list.push(format!("{} more", candidates.len() - SHOWN));
            }
            Err(usage(format!("{found} the baseline '{wanted}'"), &format!("the groups are {}", list.join(", "))))
        }
    }
}

pub fn compare(args: CompareArgs, output: &Output) -> Result<u8, Failure> {
    if args.by.is_empty() && args.runs.len() < 2 {
        let hint = "for example: highwater compare old new, or: highwater compare --by label --baseline old";
        return Err(usage("a comparison needs a baseline and at least one candidate".into(), hint));
    }
    let store = output.open_store()?;
    let select = |selectors: &[Selector]| {
        let runs = store.select(&args.filters.query(selectors.to_vec(), Warmup::Exclude))?;
        args.include.apply(runs, selectors)
    };
    let mut left_out = LeftOut::default();
    let mut selected = Vec::new();
    if args.by.is_empty() {
        for selector in &args.runs {
            let (runs, out) = select(std::slice::from_ref(selector))?;
            left_out = left_out + out;
            selected.push(runs);
        }
    } else {
        let (runs, out) = select(&args.runs)?;
        left_out = out;
        selected.push(not_empty(runs)?);
    }
    let (headings, sets, baseline) = match &args.baseline {
        Some(wanted) => {
            let groups = group::group(&selected[0], &args.by);
            let names = group::names(&groups);
            let position = baseline(&names, wanted)?;
            if groups.len() < 2 {
                return Err(usage(
                    "all runs are in one group, so there is nothing to compare".into(),
                    "try another --by",
                ));
            }
            let sets = groups.into_iter().zip(names).map(|(g, names)| Set { names, runs: g.runs }).collect();
            (args.by.iter().map(|k| k.heading().to_string()).collect(), sets, position)
        }
        None => {
            let sets: Vec<Set> = args
                .runs
                .iter()
                .zip(&selected)
                .map(|(s, runs)| Set { names: vec![s.to_string()], runs: runs.iter().collect() })
                .collect();
            (vec!["Runs".to_string()], sets, 0)
        }
    };
    let data = report::build(Request {
        selection: args.filters.describe(&args.runs),
        headings,
        sets,
        baseline: Some(baseline),
        tested: args.judging.tested(&args.fail_on, output.verbose),
        min_effect: args.judging.min_effect,
        correction: args.judging.correction,
        excluded: Vec::new(),
    });
    let checked = gate::check(&data, &args.fail_on);
    if let Some(path) = &args.json {
        let write = || export::write(path, &json::compared(&data, &checked)?);
        write().map_err(|e: io::Error| Failure {
            message: format!("cannot write '{}': {e}", path.display()),
            hint: None,
            code: INTERNAL,
        })?;
    }
    if args.json.as_deref() != Some(Path::new("-")) {
        let notes: Vec<String> = left_out.text().into_iter().collect();
        let draw = |w: &mut Vec<u8>, layout| {
            overview::comparison(w, &data, &notes, layout)?;
            if checked.is_empty() { Ok(()) } else { overview::gate(w, &data, &checked, layout) }
        };
        print(false, draw, output);
    }
    let any = |outcome| checked.iter().any(|c| c.outcome == outcome);
    Ok(if any(Outcome::Worse) {
        WORSE
    } else if any(Outcome::Unclear) {
        UNCLEAR
    } else {
        0
    })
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

/// What a file with statistics was asked for.
pub struct Analysis<'a> {
    pub runs: &'a [Selector],
    pub filters: &'a Filters,
    pub include: &'a Include,
    pub by: &'a [Key],
    pub baseline: Option<&'a str>,
    pub judging: &'a Judging,
    pub redact: bool,
}

/// The statistics of an export or report. All selected runs are in it, but not all of them count.
pub fn dataset(args: &Analysis, runs: &mut [RunRecord], verbose: bool) -> Result<Dataset, Failure> {
    let named = named(runs, args.runs);
    let mut excluded = Vec::new();
    let mut counted = Vec::new();
    for r in runs.iter() {
        let named = r.id.is_some_and(|id| named.contains(&id));
        let warmup = (r.warmup && !args.filters.wants_warmups()).then_some("warmup");
        match warmup.or(args.include.excludes(r).map(Reason::as_str)).filter(|_| !named) {
            Some(reason) => excluded.push(Excluded { run: r.id, reason: reason.into() }),
            None => counted.push(r),
        }
    }
    let keys = if args.by.is_empty() { &[Key::Command][..] } else { args.by };
    let groups = group::group(counted, keys);
    let full_names = group::names(&groups);
    let baseline = args.baseline.map(|wanted| baseline(&full_names, wanted)).transpose()?;
    let names = if args.redact { group::redacted_names(&groups, keys) } else { full_names };
    let members: Vec<Vec<Option<i64>>> = groups.iter().map(|g| g.runs.iter().map(|r| r.id).collect()).collect();

    if args.redact {
        runs.iter_mut().for_each(redact);
    }
    let by_id: HashMap<Option<i64>, &RunRecord> = runs.iter().map(|r| (r.id, r)).collect();
    let sets = names
        .into_iter()
        .zip(members)
        .map(|(names, ids)| Set { names, runs: ids.iter().map(|id| by_id[id]).collect() })
        .collect();
    Ok(report::build(Request {
        selection: if args.redact { HIDDEN.into() } else { args.filters.describe(args.runs) },
        headings: keys.iter().map(|k| k.heading().to_string()).collect(),
        sets,
        baseline,
        tested: args.judging.tested(&[], verbose),
        min_effect: args.judging.min_effect,
        correction: args.judging.correction,
        excluded,
    }))
}

pub fn export(args: ExportArgs, output: &Output) -> Result<u8, Failure> {
    use std::io::IsTerminal;
    let Some(format) = args.format.filter(|_| !args.print_schema) else {
        let _ = term::stdout().write_all(json::SCHEMA.as_bytes()); // closed pipe
        return Ok(0);
    };
    if format == Format::Xlsx && args.output == Path::new("-") && io::stdout().is_terminal() {
        return Err(usage("a workbook cannot be shown in a terminal".into(), "add --output results.xlsx"));
    }
    if args.table != CsvTable::Runs && format != Format::Csv {
        return Err(usage("--table is only for CSV".into(), "a workbook has all tables, and JSON has all values"));
    }
    if args.table == CsvTable::Comparisons && args.baseline.is_none() {
        return Err(usage("comparisons need a baseline".into(), "add --baseline, and --by to choose the groups"));
    }
    if args.samples && (format == Format::Md || (format == Format::Csv && args.table != CsvTable::Samples)) {
        output.note("--samples has no effect here; use JSON, a workbook, or CSV with --table samples");
    }
    if args.processes && (format == Format::Md || (format == Format::Csv && args.table != CsvTable::Processes)) {
        output.note("--processes has no effect here; use JSON, a workbook, or CSV with --table processes");
    }
    let store = output.open_store()?;
    let mut runs = store.select(&args.filters.query(args.runs.clone(), Warmup::Include))?;
    let has_details = matches!(format, Format::Json | Format::Xlsx);
    if has_details && args.samples || args.table == CsvTable::Samples {
        runs.iter_mut().try_for_each(|r| store.load_samples(r))?;
    }
    if has_details && args.processes || args.table == CsvTable::Processes {
        runs.iter_mut().try_for_each(|r| store.load_processes(r))?;
    }
    let with_statistics = match format {
        Format::Json => !args.by.is_empty() || args.baseline.is_some(),
        Format::Csv => matches!(args.table, CsvTable::Summary | CsvTable::Comparisons),
        Format::Md => false,
        Format::Xlsx => true,
    };
    let data = if with_statistics {
        let analysis = Analysis {
            runs: &args.runs,
            filters: &args.filters,
            include: &args.include,
            by: &args.by,
            baseline: args.baseline.as_deref(),
            judging: &args.judging,
            redact: args.redact,
        };
        Some(dataset(&analysis, &mut runs, output.verbose)?)
    } else {
        if args.redact {
            runs.iter_mut().for_each(redact);
        }
        None
    };
    let failed = |e: String| Failure { message: format!("cannot export: {e}"), hint: None, code: INTERNAL };
    let statistics = || data.as_ref().expect("built for this format");
    let content = match format {
        Format::Json => json::many(&runs, data.as_ref(), args.samples).map_err(|e| failed(e.to_string()))?,
        Format::Csv => {
            let content = match args.table {
                CsvTable::Runs => table::runs(&runs),
                CsvTable::Metrics => tables::metrics(&runs),
                CsvTable::Samples => tables::samples(&runs),
                CsvTable::Processes => tables::processes(&runs),
                CsvTable::Sizes => tables::sizes(&runs),
                CsvTable::Summary => tables::summary(statistics(), Units::Base),
                CsvTable::Comparisons => tables::comparisons(statistics()),
            };
            table::csv(&content).map_err(|e| failed(e.to_string()))?
        }
        Format::Md => table::markdown(&runs).into_bytes(),
        Format::Xlsx => {
            let points = args.samples.then_some(args.samples_per_run as usize);
            xlsx::workbook(&runs, statistics(), points).map_err(|e| Failure {
                hint: match e {
                    WorkbookError::TooManySeries(_) => Some("select fewer runs, or leave out --samples".into()),
                    WorkbookError::TooManyProcesses(_) => Some("select fewer runs, or leave out --processes".into()),
                    _ => None,
                },
                ..failed(e.to_string())
            })?
        }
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
