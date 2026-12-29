//! Experiments: every configuration of a benchmark file, repeated in a planned order.
pub mod file;
pub mod plan;

use serde::Serialize;

/// In which order the configurations run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Order {
    /// Rounds in which every configuration runs once. Each round starts one further.
    Interleaved,
    /// The same rounds, each in random order.
    Random,
    /// All runs of one configuration, then those of the next.
    Sequential,
}

impl Order {
    pub const ALL: [Order; 3] = [Order::Interleaved, Order::Random, Order::Sequential];

    pub fn as_str(self) -> &'static str {
        match self {
            Order::Interleaved => "interleaved",
            Order::Random => "random",
            Order::Sequential => "sequential",
        }
    }

    pub fn parse(s: &str) -> Option<Order> {
        Order::ALL.into_iter().find(|o| o.as_str() == s)
    }
}

/// When the machine should be rebooted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Reboot {
    /// Once before the first run.
    Experiment,
    /// Before every run.
    Run,
    Off,
}

impl Reboot {
    pub const ALL: [Reboot; 3] = [Reboot::Experiment, Reboot::Run, Reboot::Off];

    pub fn as_str(self) -> &'static str {
        match self {
            Reboot::Experiment => "experiment",
            Reboot::Run => "run",
            Reboot::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Option<Reboot> {
        Reboot::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

/// One value of a factor.
#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    /// What the program gets.
    pub text: String,
    /// Set if the value is a number.
    pub number: Option<f64>,
}

/// What a run has in place of `{name}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Factor {
    pub name: String,
    pub level: Level,
}

/// Where a run stands in its experiment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub experiment: i64,
    pub name: String,
    pub order: Order,
    pub seed: Option<u64>,
    pub reboot: Reboot,
    /// In the planned order, starting at 1.
    pub position: i64,
    /// The round. Runs of one block were measured close together. `None` for a sequential order.
    pub block: Option<i64>,
    /// The run failed or was interrupted, and a later one took its position.
    pub repeated_later: bool,
}
