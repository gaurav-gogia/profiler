//! One run with everything known about it, as stored and exported.
use crate::host::Host;
use crate::metrics::{Def, Metric};
use crate::platform::{Exit, Sample};
use std::collections::BTreeMap;

/// Backend name of runs imported from profiler.py.
pub const LEGACY_BACKEND: &str = "python-psutil-legacy";

#[derive(Clone, Debug, Default)]
pub struct RunRecord {
    /// Assigned by the store.
    pub id: Option<i64>,
    /// Shared by all repetitions started by one command.
    pub group: Option<i64>,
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
    pub metrics: Vec<Metric>,
    pub warnings: Vec<String>,
    /// Times are relative to the start of the run.
    pub samples: Vec<Sample>,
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

    pub fn is_legacy(&self) -> bool {
        self.backend == LEGACY_BACKEND
    }
}
