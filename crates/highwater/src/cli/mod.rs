//! Command line interface.
mod bench;
mod calibrate;
mod data;
mod delete;
mod doctor;
mod marks;
mod measure;
mod query;
mod report;
mod run;

use crate::platform::Error;
use crate::store::{Store, StoreError};
use crate::ui::term;
use crate::ui::theme::{self, Glyphs};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

/// In the current directory.
const DEFAULT_STORE: &str = "highwater.db";

/// Measures the CPU, memory, threads and IO of a program and everything it starts.
#[derive(Parser)]
#[command(name = "highwater", version, max_term_width = 100)]
struct Cli {
    /// When to use color
    #[arg(long, global = true, value_name = "WHEN", default_value = "auto")]
    color: Color,
    /// Draw with plain ASCII characters
    #[arg(long, global = true)]
    ascii: bool,
    /// Show every metric
    #[arg(short, long, global = true)]
    verbose: bool,
    /// Print nothing but errors
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    quiet: bool,
    /// Result store
    #[arg(long, global = true, value_name = "FILE", default_value = DEFAULT_STORE)]
    store: PathBuf,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Copy, ValueEnum)]
enum Color {
    Auto,
    Always,
    Never,
}

#[derive(Subcommand)]
enum Commands {
    Run(Box<run::RunArgs>),
    Bench(bench::BenchArgs),
    Show(data::ShowArgs),
    Compare(data::CompareArgs),
    List(data::ListArgs),
    Export(data::ExportArgs),
    Report(report::ReportArgs),
    Import(data::ImportArgs),
    Annotate(marks::AnnotateArgs),
    Mark(marks::MarkArgs),
    Tag(marks::TagArgs),
    Delete(delete::DeleteArgs),
    Calibrate(Box<calibrate::CalibrateArgs>),
    /// Check what this machine can measure, and how to fix what it cannot
    Doctor,
    /// Print a completion script for a shell
    Completions {
        shell: clap_complete::Shell,
    },
    /// Print the manual page
    #[command(hide = true)]
    Man,
}

pub struct Output {
    pub glyphs: Glyphs,
    pub verbose: bool,
    pub quiet: bool,
    pub store: PathBuf,
}

impl Output {
    pub fn open_store(&self) -> Result<Store, Failure> {
        Ok(self.announce_upgrade(Store::open(&self.store)?))
    }

    pub fn create_or_open_store(&self) -> Result<Store, Failure> {
        Ok(self.announce_upgrade(Store::create_or_open(&self.store)?))
    }

    pub fn note(&self, text: impl std::fmt::Display) {
        if !self.quiet {
            term::status(format_args!("{} note:{:#} {text}", theme::NOTE, theme::NOTE));
        }
    }

    fn announce_upgrade(&self, store: Store) -> Store {
        if let Some(u) = &store.upgraded {
            self.note(format_args!(
                "{} was upgraded from schema {} to {}. The original is kept as {}. \
                 Older versions of highwater cannot open the upgraded file.",
                self.store.display(),
                u.from,
                u.to,
                u.backup.display()
            ));
        }
        store
    }
}

/// A failure with the exit code it maps to and a suggested next step.
#[derive(Debug)]
pub struct Failure {
    pub message: String,
    pub hint: Option<String>,
    pub code: u8,
}

/// Unix keeps the lowest 8 bits of an exit code, Windows keeps all 32.
fn exit(code: i32) -> ExitCode {
    if cfg!(windows) { std::process::exit(code) } else { ExitCode::from(code as u8) }
}

pub const TIMEOUT: u8 = 124;
pub const INTERNAL: u8 = 125;
pub const NOT_EXECUTABLE: u8 = 126;
pub const NOT_FOUND: u8 = 127;
pub const INTERRUPTED: u8 = 130;
pub const USAGE: u8 = 2;

impl From<Error> for Failure {
    fn from(e: Error) -> Failure {
        let (code, hint) = match &e {
            Error::NotFound(p) if p.contains(['/', std::path::MAIN_SEPARATOR]) => {
                (NOT_FOUND, Some("check the path; it is relative to --cwd if given"))
            }
            Error::NotFound(_) if cfg!(windows) => {
                (NOT_FOUND, Some("check the spelling; a script needs its extension, for example npm.cmd"))
            }
            Error::NotFound(_) => (NOT_FOUND, Some("check the spelling, or give a path such as ./program")),
            Error::NotExecutable { .. } if cfg!(windows) => {
                (NOT_EXECUTABLE, Some("give a program file, or start a script through its interpreter"))
            }
            Error::NotExecutable { source, .. } if source.raw_os_error() == Some(8) => {
                (NOT_EXECUTABLE, Some("a script needs a first line such as #!/bin/sh"))
            }
            Error::NotExecutable { .. } => (NOT_EXECUTABLE, Some("check its permissions, for example with ls -l")),
            Error::NoCgroup(_) => (INTERNAL, Some("use --backend auto to fall back to /proc")),
            _ => (INTERNAL, None),
        };
        Failure { message: e.to_string(), hint: hint.map(Into::into), code }
    }
}

impl From<StoreError> for Failure {
    fn from(e: StoreError) -> Failure {
        let hint = match &e {
            StoreError::Missing(_) => Some("highwater run creates one; use --store to choose another file"),
            StoreError::Foreign(_) => Some("choose another file with --store"),
            StoreError::TooNew { .. } => Some("update highwater, or choose another file with --store"),
            StoreError::BackupExists(_) => Some("move or rename that file, then try again; the store is unchanged"),
            StoreError::Backup { .. } => {
                Some("the upgrade needs a writable folder and space for one copy; the store is unchanged")
            }
            StoreError::NoMatch(_) => Some("highwater list shows the stored runs"),
            _ => None,
        };
        Failure { message: e.to_string(), hint: hint.map(Into::into), code: INTERNAL }
    }
}

/// Prints help, the version or a usage error, like clap does but without its color detection.
fn not_parsed(e: &clap::Error) -> ExitCode {
    let text = e.render().ansi().to_string();
    // A closed pipe is not worth an error.
    let _ = if e.use_stderr() {
        term::stderr().write_all(text.as_bytes())
    } else {
        term::stdout().write_all(text.as_bytes())
    };
    exit(e.exit_code())
}

pub fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => return not_parsed(&e),
    };
    match cli.color {
        Color::Auto => anstream::ColorChoice::Auto,
        Color::Always => anstream::ColorChoice::Always,
        Color::Never => anstream::ColorChoice::Never,
    }
    .write_global();
    let output = Output { glyphs: Glyphs::new(cli.ascii), verbose: cli.verbose, quiet: cli.quiet, store: cli.store };
    let result: Result<i32, Failure> = match cli.command {
        Commands::Run(args) => run::run(*args, &output),
        Commands::Bench(args) => bench::bench(args, &output),
        Commands::Show(args) => data::show(args, &output).map(i32::from),
        Commands::Compare(args) => data::compare(args, &output).map(i32::from),
        Commands::List(args) => data::list(args, &output).map(i32::from),
        Commands::Export(args) => data::export(args, &output).map(i32::from),
        Commands::Report(args) => report::report(args, &output).map(i32::from),
        Commands::Import(args) => data::import(args, &output).map(i32::from),
        Commands::Annotate(args) => marks::annotate(args, &output).map(i32::from),
        Commands::Mark(args) => marks::mark(args, &output).map(i32::from),
        Commands::Tag(args) => marks::tag(args, &output).map(i32::from),
        Commands::Delete(args) => delete::delete(args, &output).map(i32::from),
        Commands::Calibrate(args) => calibrate::calibrate(*args, &output).map(i32::from),
        Commands::Doctor => doctor::doctor(&output).map(i32::from),
        Commands::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "highwater", &mut std::io::stdout());
            Ok(0)
        }
        Commands::Man => {
            let _ = clap_mangen::Man::new(Cli::command()).render(&mut std::io::stdout()); // closed pipe
            Ok(0)
        }
    };
    match result {
        Ok(code) => exit(code),
        Err(f) => {
            term::status(format_args!("{}error:{:#} {}", theme::BAD, theme::BAD, f.message));
            if let Some(hint) = f.hint {
                term::status(format_args!("{} hint:{:#} {hint}", theme::NOTE, theme::NOTE));
            }
            ExitCode::from(f.code)
        }
    }
}
