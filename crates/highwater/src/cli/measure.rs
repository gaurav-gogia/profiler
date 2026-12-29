//! One measured run of a program, from its options to a complete record.
use super::{Failure, INTERNAL, TIMEOUT};
use crate::boot;
use crate::engine::{self, RunConfig, RunOutcome};
use crate::platform::{BackendChoice, Exit, LaunchSpec, OrphanPolicy};
use crate::record::RunRecord;
use crate::sizes::{self, Declared, PathSizes, Role, Size};
use crate::ui::live::View;
use crate::ui::theme::Glyphs;
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// What to run and how to measure it. Repetitions use the same job.
pub struct Job {
    pub program: OsString,
    /// As the program gets them, without placeholders.
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub env_clear: bool,
    /// `inherit`, `null` or a file.
    pub stdin: PathBuf,
    pub stdout: PathBuf,
    pub stderr: PathBuf,
    pub backend: BackendChoice,
    pub config: RunConfig,
    pub paths: Vec<Declared>,
    pub keep_samples: bool,
    /// Set to show the live view.
    pub live: Option<Glyphs>,
}

pub fn lossy(s: &OsStr) -> String {
    s.to_string_lossy().into_owned()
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

fn exit_code(outcome: &RunOutcome) -> i32 {
    match outcome.exit {
        _ if outcome.timed_out => TIMEOUT.into(),
        Exit::Code(c) => c,
        Exit::Signal(s) => 128 + s,
    }
}

impl Job {
    /// The directory the program runs in. Absolute, because it is part of what makes runs identical.
    pub fn directory(&self) -> Option<String> {
        let dir = match &self.cwd {
            Some(d) => std::path::absolute(d),
            None => std::env::current_dir(),
        };
        dir.ok().map(|d| d.display().to_string())
    }

    /// Identity of the inputs as they are now. See `sizes::input_key`.
    pub fn input_key(&self) -> Option<String> {
        let inputs = self.paths.iter().filter(|d| d.role == Role::Input);
        let scans: Vec<(String, Size)> = inputs.map(|d| (d.path.display().to_string(), sizes::scan(&d.path))).collect();
        sizes::input_key(scans.iter().map(|(path, size)| (path.as_str(), size)))
    }

    fn check_inputs(&self) -> Result<(), Failure> {
        match self.paths.iter().find(|d| d.role == Role::Input && matches!(d.path.try_exists(), Ok(false))) {
            Some(d) => Err(Failure {
                message: format!("input '{}' does not exist: {}", d.name, d.path.display()),
                hint: Some("check the path; it is relative to --cwd if given".into()),
                code: INTERNAL,
            }),
            None => Ok(()),
        }
    }

    /// Runs the program once and returns the result with the exit code it stands for.
    pub fn run(&self, first: bool) -> Result<(RunRecord, i32), Failure> {
        self.check_inputs()?;
        let spec = LaunchSpec {
            program: self.program.clone(),
            args: self.args.clone(),
            cwd: self.cwd.clone(),
            env: self.env.clone(),
            env_clear: self.env_clear,
            stdin: stdio(&self.stdin, true, first)?,
            stdout: stdio(&self.stdout, false, first)?,
            stderr: stdio(&self.stderr, false, first)?,
            backend: self.backend,
        };
        // After the redirections are open: emptying an old file is not the work of the program.
        let before: Vec<Size> = self.paths.iter().map(|d| sizes::scan(&d.path)).collect();
        let boot = boot::detect();
        let live = self.live.map(|glyphs| {
            let words = std::iter::once(&self.program).chain(&self.args);
            View::start(words.map(|w| lossy(w)).collect::<Vec<_>>().join(" "), glyphs)
        });
        let result = engine::run(spec, &self.config, live.as_ref().map(View::source));
        drop(live); // removes the view before anything else is printed
        let mut outcome = result?;
        let sizes: Vec<PathSizes> = self
            .paths
            .iter()
            .zip(before)
            .map(|(d, before)| PathSizes {
                name: d.name.clone(),
                role: d.role,
                path: d.path.display().to_string(),
                before,
                after: sizes::scan(&d.path),
            })
            .collect();
        let still_writing = self.config.orphans == OrphanPolicy::Leave;
        outcome.metrics.extend(sizes::metrics(&sizes, &outcome.metrics, still_writing));
        outcome.warnings.extend(sizes::warnings(&sizes));
        let code = exit_code(&outcome);
        let record = RunRecord {
            started_at: outcome.started_at.to_string(),
            program: lossy(&self.program),
            args: self.args.iter().map(|a| lossy(a)).collect(),
            cwd: self.directory(),
            env_names: self.env.iter().map(|(k, _)| lossy(k)).collect(),
            backend: outcome.backend.into(),
            interval_ns: self.config.interval_ns,
            exit: Some(outcome.exit),
            timed_out: outcome.timed_out,
            partial: outcome.partial,
            tool_version: env!("CARGO_PKG_VERSION").into(),
            boot: Some(boot),
            sizes,
            metrics: outcome.metrics,
            warnings: outcome.warnings,
            samples: if self.keep_samples { outcome.samples } else { Vec::new() },
            ..Default::default()
        };
        Ok((record, code))
    }
}
