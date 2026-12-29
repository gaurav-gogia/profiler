//! Running a target under measurement and turning readings into metrics.
mod lifecycle;
pub mod live;
mod sampler;
pub mod summary;

pub use lifecycle::{RunConfig, RunOutcome, run};

pub const DEFAULT_INTERVAL_NS: u64 = 10_000_000;

/// The time between samples, if it is one that the sampler supports.
pub fn check_interval(ns: u64) -> Result<u64, String> {
    match ns {
        n if n < 1_000_000 => Err("the shortest supported interval is 1ms".into()),
        n if n > 60_000_000_000 => Err("the longest supported interval is 60s".into()),
        n => Ok(n),
    }
}
