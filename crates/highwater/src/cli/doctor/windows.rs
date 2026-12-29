use super::{Check, State, check};
use crate::host::Host;
use crate::platform::online_cpus;
use crate::platform::windows::{cycles_are_time, fast_startup, job::Job, machine_times};
use std::time::Duration;

pub fn accounting() -> Vec<Check> {
    let tree = match Job::new() {
        Ok(_) => check("Tree accounting", State::Good, "job objects count every process the program starts", None),
        Err(e) => check("Tree accounting", State::Missing, format!("cannot create a job object: {e}"), None),
    };
    let cpu = if cycles_are_time() {
        check("CPU time", State::Good, "precise, from the cycle counters of each process", None)
    } else {
        let text = "only in steps of 15.6 ms, because the cycle counter does not run at a constant rate";
        check("CPU time", State::Limited, text, Some("measure programs that run for at least 2 s"))
    };
    let absent = "Windows does not count storage IO, context switches or major page faults per program";
    vec![tree, cpu, check("Not available", State::Limited, absent, None)]
}

pub fn frequency(host: &Host) -> Check {
    let finding = match &host.governor {
        Some(plan) => format!("power plan '{plan}': the clock changes with load and power source"),
        None => "the power plan cannot be read".into(),
    };
    check("CPU frequency", State::Limited, finding, Some("connect the charger and choose a high performance plan"))
}

/// Why a shutdown can leave caches behind, and what to do about it.
pub fn reboot_is_incomplete() -> Option<(&'static str, &'static str)> {
    fast_startup().then_some((
        "Fast Startup is on, so 'Shut down' does not really restart Windows",
        "choose 'Restart' between experiments, not 'Shut down'",
    ))
}

pub fn load() -> Check {
    let before = machine_times();
    std::thread::sleep(Duration::from_millis(500));
    let busy = before.zip(machine_times()).and_then(|(a, b)| {
        let total = b.1.checked_sub(a.1).filter(|t| *t > 0)?;
        Some((b.0.saturating_sub(a.0)) as f64 / total as f64)
    });
    let Some(busy) = busy else {
        return check("Other programs", State::Limited, "the load of the machine cannot be read", None);
    };
    let cores = busy * online_cpus() as f64;
    let finding = format!("{cores:.1} of {} CPUs are busy", online_cpus());
    if cores < online_cpus() as f64 * 0.1 + 0.5 {
        check("Other programs", State::Good, finding, None)
    } else {
        check("Other programs", State::Limited, finding, Some("stop other programs before measuring"))
    }
}
