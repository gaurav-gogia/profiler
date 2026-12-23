use super::{Failure, INTERNAL, NOT_FOUND, Output, TIMEOUT, USAGE};
use crate::engine::{self, RunConfig, RunOutcome};
use crate::export::{self, json};
use crate::host;
use crate::platform::{BackendChoice, Exit, LaunchSpec, OrphanPolicy};
use crate::record::RunRecord;
use crate::store::Store;
use crate::ui::live::View;
use crate::ui::report::Report;
use crate::ui::units::parse_duration;
use crate::ui::{overview, theme};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Run a program and measure its whole process tree
#[derive(clap::Args)]
#[command(after_help = "\
Examples:
  highwater run -- ./program --arg value
  highwater run --interval 5ms --label baseline -- make -j8
  highwater run --runs 10 --warmup 2 --stdout null -- ./program
  highwater run --stdout null --json result.json -- ./program

Exit codes:
  The exit code of the program, or 128+N if signal N killed it.
  With --runs, the first failure stops the series and sets the exit code.
  124 timeout, 125 highwater failed, 126 not executable, 127 not found, 2 usage error.")]
pub struct RunArgs {
    /// Time between samples, or 'auto' for the result of highwater calibrate
    #[arg(short, long, value_name = "DURATION", default_value = "10ms", value_parser = interval)]
    interval: Interval,
    /// Measure this many runs
    #[arg(short = 'n', long, value_name = "N", default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    runs: u32,
    /// Runs before those, stored but left out of the statistics
    #[arg(long, value_name = "N", default_value_t = 0)]
    warmup: u32,
    /// Shell command to run before every run, not measured
    #[arg(long, value_name = "COMMAND")]
    prepare: Option<String>,
    /// Keep going when a run fails, and exit with 0
    #[arg(long)]
    ignore_failure: bool,
    /// Name for this run
    #[arg(short, long)]
    label: Option<String>,
    /// Tag for this run (repeatable)
    #[arg(long, value_name = "TAG")]
    tag: Vec<String>,
    /// Note stored with this run (repeatable)
    #[arg(long, value_name = "KEY=VALUE", value_parser = super::data::note)]
    note: Vec<(String, String)>,
    /// Working directory of the program
    #[arg(long, value_name = "DIR")]
    cwd: Option<PathBuf>,
    /// Set an environment variable (repeatable)
    #[arg(long, value_name = "KEY=VALUE", value_parser = key_value)]
    env: Vec<(OsString, OsString)>,
    /// Start with an empty environment
    #[arg(long)]
    env_clear: bool,
    /// Stop the program after this time
    #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
    timeout: Option<u64>,
    /// Time between SIGTERM and SIGKILL after a timeout. Windows always kills at once
    #[arg(long, value_name = "DURATION", default_value = "5s", value_parser = parse_duration)]
    kill_after: u64,
    /// Standard input of the program: inherit, null or a file
    #[arg(long, value_name = "WHERE", default_value = "inherit")]
    stdin: PathBuf,
    /// Standard output of the program: inherit, null or a file
    #[arg(long, value_name = "WHERE", default_value = "inherit")]
    stdout: PathBuf,
    /// Standard error of the program: inherit, null or a file
    #[arg(long, value_name = "WHERE", default_value = "inherit")]
    stderr: PathBuf,
    /// Live view. 'auto' shows it only if the program does not write to the terminal
    #[arg(long, value_enum, default_value = "auto")]
    live: LiveMode,
    /// Processes still running when the program exits
    #[arg(long, value_enum, default_value = "kill")]
    orphans: OrphanPolicy,
    /// How to measure
    #[arg(long, value_enum, default_value = "auto")]
    backend: BackendChoice,
    /// Write the result as JSON to a file, or to standard output with '-'
    #[arg(long, value_name = "FILE")]
    json: Option<PathBuf>,
    /// Leave the time series out of the store and the JSON
    #[arg(long)]
    no_samples: bool,
    /// Do not store the result
    #[arg(long)]
    no_store: bool,
    /// The program and its arguments, after '--'
    #[arg(last = true, required = true, value_name = "PROGRAM")]
    command: Vec<OsString>,
}

const DEFAULT_INTERVAL: u64 = 10_000_000;

#[derive(Clone, Copy)]
enum Interval {
    Auto,
    Fixed(u64),
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum LiveMode {
    Auto,
    On,
    Off,
}

fn interval(s: &str) -> Result<Interval, String> {
    if s == "auto" {
        return Ok(Interval::Auto);
    }
    match parse_duration(s)? {
        n if n < 1_000_000 => Err("the shortest supported interval is 1ms".into()),
        n if n > 60_000_000_000 => Err("the longest supported interval is 60s".into()),
        n => Ok(Interval::Fixed(n)),
    }
}

fn key_value(s: &str) -> Result<(OsString, OsString), String> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.into(), v.into())),
        _ => Err("expected KEY=VALUE".into()),
    }
}

fn stdio(path: &Path, input: bool, first: bool) -> Result<Stdio, Failure> {
    if path == Path::new("inherit") {
        return Ok(Stdio::inherit());
    }
    if path == Path::new("null") {
        return Ok(Stdio::null());
    }
    let file = match (input, first) {
        (true, _) => File::open(path),
        (false, true) => File::create(path),
        // Repetitions add to the output of the first run.
        (false, false) => OpenOptions::new().append(true).open(path),
    };
    file.map(Into::into).map_err(|e| Failure {
        message: format!("cannot open '{}': {e}", path.display()),
        hint: Some("use inherit, null or a file path".into()),
        code: INTERNAL,
    })
}

fn lossy(s: &OsString) -> String {
    s.to_string_lossy().into_owned()
}

#[cfg(unix)]
fn shell(command: &str) -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", command]);
    c
}

#[cfg(windows)]
fn shell(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new("cmd");
    // With /S, cmd removes exactly the outer quotes and keeps the rest as it is.
    c.raw_arg(format!("/D /S /C \"{command}\""));
    c
}

fn prepare(command: &str) -> Result<(), Failure> {
    let failure = |message| Failure { message, hint: None, code: INTERNAL };
    // Standard output is kept for the target and for JSON.
    let status = shell(command)
        .stdin(Stdio::null())
        .stdout(std::io::stderr())
        .status()
        .map_err(|e| failure(format!("cannot start the prepare command: {e}")))?;
    if status.success() { Ok(()) } else { Err(failure(format!("the prepare command failed: {status}"))) }
}

pub fn run(args: RunArgs, output: &Output) -> Result<i32, Failure> {
    let json_to_stdout = args.json.as_deref() == Some(Path::new("-"));
    if json_to_stdout && args.stdout == Path::new("inherit") {
        return Err(Failure {
            message: "JSON and the program would both write to standard output".into(),
            hint: Some("add --stdout null or --stdout FILE, or write the JSON to a file".into()),
            code: USAGE,
        });
    }
    // Before the first run, so a bad store does not waste a measurement.
    let mut store = if args.no_store { None } else { Some(Store::create_or_open(&output.store)?) };
    let interval_ns = match (args.interval, &store) {
        (Interval::Fixed(ns), _) => ns,
        (Interval::Auto, store) => {
            let program = args.command.first().map(lossy).unwrap_or_default();
            let known = store.as_ref().map(|s| s.calibrated_interval(&program)).transpose()?.flatten();
            if known.is_none() && !output.quiet {
                crate::ui::term::status(format_args!(
                    "{} note:{:#} no calibration for {program}, using 10ms; see highwater calibrate",
                    theme::NOTE,
                    theme::NOTE
                ));
            }
            known.unwrap_or(DEFAULT_INTERVAL)
        }
    };
    let host = host::detect();
    let total = args.warmup + args.runs;
    let mut records: Vec<RunRecord> = Vec::new();
    let mut code = 0;
    for i in 0..total {
        let warmup = i < args.warmup;
        if let Some(command) = &args.prepare {
            prepare(command)?;
        }
        let (mut record, result) = once(&args, interval_ns, i == 0, output)?;
        record.warmup = warmup;
        record.host = host.clone();
        record.group = records.first().and_then(|r| r.group);
        if let Some(store) = &mut store {
            store.insert(&mut record)?;
        }
        if total > 1 && !output.quiet {
            let what = if warmup {
                format!("warmup {}/{}", i + 1, args.warmup)
            } else {
                format!("run {}/{}", i + 1 - args.warmup, args.runs)
            };
            let wall = record.value(crate::metrics::TIME_WALL).map(crate::ui::units::duration).unwrap_or_default();
            let exit = record.exit.map(crate::ui::report::exit_text).unwrap_or_default();
            crate::ui::term::status(format_args!(" {}{what}{:#}  {wall}  {exit}", theme::DIM, theme::DIM));
        }
        let stopped = record.partial;
        records.push(record);
        if result != 0 && (stopped || !args.ignore_failure) {
            code = result;
            if i + 1 < total && !output.quiet {
                crate::ui::term::status(format_args!(
                    "{} note:{:#} stopped after {} of {total} runs",
                    theme::NOTE,
                    theme::NOTE,
                    i + 1
                ));
            }
            break;
        }
    }

    if let Some(path) = &args.json {
        let text = match &records[..] {
            [one] => json::one(one, !args.no_samples),
            many => json::many(many, !args.no_samples),
        };
        text.map_err(std::io::Error::from).and_then(|t| export::write(path, &t)).map_err(|e| Failure {
            message: format!("cannot write the JSON result to '{}': {e}", path.display()),
            hint: None,
            code: INTERNAL,
        })?;
    }
    if !output.quiet {
        let measured: Vec<_> = records.iter().filter(|r| !r.warmup).cloned().collect();
        super::data::print(
            true,
            |w, layout| match &measured[..] {
                [] => Ok(()),
                [one] => Report(one).write(w, layout),
                many => overview::repetitions(w, many, layout.width, layout.glyphs, layout.verbose),
            },
            output,
        );
    }
    Ok(code)
}

/// The live view must not mix with what the program prints.
fn wants_live(args: &RunArgs, output: &Output) -> bool {
    let tty = std::io::stderr().is_terminal();
    let inherits = |path: &Path| path == Path::new("inherit");
    let shares = (inherits(&args.stdout) && std::io::stdout().is_terminal()) || (inherits(&args.stderr) && tty);
    match args.live {
        LiveMode::On => tty,
        LiveMode::Off => false,
        LiveMode::Auto => tty && !shares && !output.quiet,
    }
}

/// Runs the program once and returns the result with the exit code it stands for.
fn once(args: &RunArgs, interval_ns: u64, first: bool, output: &Output) -> Result<(RunRecord, i32), Failure> {
    let (program, rest) = args.command.split_first().ok_or_else(|| Failure {
        message: "no program given".into(),
        hint: None,
        code: NOT_FOUND,
    })?;
    let spec = LaunchSpec {
        program: program.clone(),
        args: rest.to_vec(),
        cwd: args.cwd.clone(),
        env: args.env.clone(),
        env_clear: args.env_clear,
        stdin: stdio(&args.stdin, true, first)?,
        stdout: stdio(&args.stdout, false, first)?,
        stderr: stdio(&args.stderr, false, first)?,
        backend: args.backend,
    };
    let config =
        RunConfig { interval_ns, timeout_ns: args.timeout, kill_after_ns: args.kill_after, orphans: args.orphans };
    let live = wants_live(args, output).then(|| {
        let command: Vec<_> = args.command.iter().map(lossy).collect();
        View::start(command.join(" "), output.glyphs)
    });
    let result = engine::run(spec, &config, live.as_ref().map(View::source));
    drop(live); // removes the view before anything else is printed
    let outcome = result?;
    let code = exit_code(&outcome);
    let cwd = args.cwd.clone().or_else(|| std::env::current_dir().ok());
    let record = RunRecord {
        label: args.label.clone(),
        tags: args.tag.clone(),
        annotations: args.note.iter().cloned().collect(),
        started_at: outcome.started_at.to_string(),
        program: lossy(program),
        args: rest.iter().map(lossy).collect(),
        cwd: cwd.map(|d| d.display().to_string()),
        env_names: args.env.iter().map(|(k, _)| lossy(k)).collect(),
        backend: outcome.backend.into(),
        interval_ns,
        exit: Some(outcome.exit),
        timed_out: outcome.timed_out,
        partial: outcome.partial,
        tool_version: env!("CARGO_PKG_VERSION").into(),
        metrics: outcome.metrics,
        warnings: outcome.warnings,
        samples: if args.no_samples { Vec::new() } else { outcome.samples },
        ..Default::default()
    };
    Ok((record, code))
}

fn exit_code(outcome: &RunOutcome) -> i32 {
    match outcome.exit {
        _ if outcome.timed_out => TIMEOUT.into(),
        Exit::Code(c) => c,
        Exit::Signal(s) => 128 + s,
    }
}
