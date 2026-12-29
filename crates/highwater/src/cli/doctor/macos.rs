use super::{Check, State, check};
use crate::host::Host;
use crate::platform::macos::load_average;
use crate::platform::online_cpus;

pub fn accounting() -> Vec<Check> {
    let tree = "CPU time is exact for processes that their parent waits for, and sampled for those left behind";
    let absent = "macOS does not count bytes per system call, or peak memory and threads of a process tree";
    vec![check("Tree accounting", State::Limited, tree, None), check("Not available", State::Limited, absent, None)]
}

pub fn frequency(_: &Host) -> Check {
    let finding = "macOS moves programs between fast and efficient cores and changes the clock with load and heat";
    check("CPU frequency", State::Limited, finding, Some("connect the charger and turn off Low Power Mode"))
}

pub fn reboot_is_incomplete() -> Option<(&'static str, &'static str)> {
    None
}

pub fn load() -> Check {
    let Some(load) = load_average() else {
        return check("Other programs", State::Limited, "the load of the machine cannot be read", None);
    };
    let finding = format!("load average {load:.2} on {} CPUs", online_cpus());
    if load < online_cpus() as f64 * 0.1 + 0.5 {
        check("Other programs", State::Good, finding, None)
    } else {
        check("Other programs", State::Limited, finding, Some("stop other programs before measuring"))
    }
}
