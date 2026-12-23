//! Running a target under measurement and turning readings into metrics.
mod lifecycle;
pub mod live;
mod sampler;
pub mod summary;

pub use lifecycle::{RunConfig, RunOutcome, run};
