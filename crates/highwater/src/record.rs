//! One run with everything known about it, as stored and exported.
use crate::boot::Boot;
use crate::experiment::{Factor, Place};
use crate::host::Host;
use crate::metrics::{Def, Metric};
use crate::platform::{Exit, ProcessList, Sample};
use crate::sizes::{self, PathSizes, Role};
use serde::Serialize;
use std::collections::BTreeMap;

/// Backend name of runs imported from profiler.py.
pub const LEGACY_BACKEND: &str = "python-psutil-legacy";

/// A judgement of the user about a run. highwater never sets one by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum MarkKind {
    /// The measurement is wrong, for example because the machine was busy.
    Faulty,
    /// The run is outdated, for example because the program has changed.
    Stale,
}

impl MarkKind {
    pub const ALL: [MarkKind; 2] = [MarkKind::Faulty, MarkKind::Stale];

    pub fn as_str(self) -> &'static str {
        match self {
            MarkKind::Faulty => "faulty",
            MarkKind::Stale => "stale",
        }
    }

    pub fn parse(s: &str) -> Option<MarkKind> {
        MarkKind::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Mark {
    pub mark: MarkKind,
    pub reason: Option<String>,
    pub marked_at: String,
}

/// Where a run stands among the other runs of its store. Counting starts at 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    /// Among runs with the same program, arguments, directory and declared inputs.
    pub config_repeat: i64,
    /// Among all runs since the machine was booted. `None` if the boot is not known.
    pub boot_run: Option<i64>,
    /// Among the runs on the same input since the machine was booted. Without a declared
    /// input, among identical runs.
    pub boot_repeat: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct RunRecord {
    /// Assigned by the store.
    pub id: Option<i64>,
    /// Shared by all repetitions started by one command.
    pub group: Option<i64>,
    /// Runs of the group that are no longer in the store.
    pub deleted_in_group: u64,
    pub warmup: bool,
    pub label: Option<String>,
    pub tags: Vec<String>,
    pub annotations: BTreeMap<String, String>,
    /// RFC 3339 in UTC. Imported runs keep their original local time text.
    pub started_at: String,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    /// Names only: values may be secret.
    pub env_names: Vec<String>,
    pub backend: String,
    pub interval_ns: u64,
    /// `None` for imported runs.
    pub exit: Option<Exit>,
    pub timed_out: bool,
    pub partial: bool,
    pub tool_version: String,
    pub host: Host,
    /// Assigned by the store.
    pub host_id: Option<i64>,
    /// `None` for imported runs and runs stored by highwater 0.1.
    pub boot: Option<Boot>,
    /// Set by the store.
    pub position: Option<Position>,
    pub marks: Vec<Mark>,
    /// Set for runs of an experiment.
    pub place: Option<Place>,
    /// What an experiment varies. By name when read from the store.
    pub factors: Vec<Factor>,
    /// Declared inputs, then outputs, each by name.
    pub sizes: Vec<PathSizes>,
    pub metrics: Vec<Metric>,
    pub warnings: Vec<String>,
    /// Times are relative to the start of the run.
    pub samples: Vec<Sample>,
    /// `None` if they were not recorded.
    pub processes: Option<ProcessList>,
}

impl RunRecord {
    pub fn metric(&self, def: &Def) -> Option<&Metric> {
        self.metrics.iter().find(|m| m.def == def)
    }

    pub fn value(&self, def: &Def) -> Option<f64> {
        self.metric(def)?.value()
    }

    pub fn command(&self) -> String {
        std::iter::once(&self.program).chain(&self.args).map(String::as_str).collect::<Vec<_>>().join(" ")
    }

    pub fn has_mark(&self, kind: MarkKind) -> bool {
        self.marks.iter().any(|m| m.mark == kind)
    }

    /// Whether a later run took the position of this one in its experiment.
    pub fn repeated_later(&self) -> bool {
        self.place.as_ref().is_some_and(|p| p.repeated_later)
    }

    /// Whether statistics use the run unless asked otherwise.
    pub fn counts(&self) -> bool {
        !self.warmup && self.marks.is_empty() && !self.repeated_later()
    }

    /// The factors as `level=best n=2`.
    pub fn factor_text(&self) -> String {
        self.factors.iter().map(|f| format!("{}={}", f.name, f.level.text)).collect::<Vec<_>>().join(" ")
    }

    /// Whether `boot_repeat` counts an earlier run since the machine was booted.
    pub fn repeats_in_boot(&self) -> Option<bool> {
        Some(self.position?.boot_repeat? > 1)
    }

    /// Identity of the declared inputs. See `sizes::input_key`.
    pub fn input_key(&self) -> Option<String> {
        let inputs = self.sizes.iter().filter(|p| p.role == Role::Input);
        sizes::input_key(inputs.map(|p| (p.path.as_str(), &p.before)))
    }

    pub fn is_legacy(&self) -> bool {
        self.backend == LEGACY_BACKEND
    }
}
