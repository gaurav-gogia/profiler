use super::{Check, State, check};
use crate::host::Host;
use crate::platform::linux::cgroup;
use crate::platform::online_cpus;
use std::path::Path;

pub fn accounting() -> Vec<Check> {
    [Some(tree()), files(), Some(tree_walk())].into_iter().flatten().collect()
}

pub fn frequency(host: &Host) -> Check {
    match host.governor.as_deref() {
        Some("performance") => check("CPU frequency", State::Good, "governor performance", None),
        Some(g) => check(
            "CPU frequency",
            State::Limited,
            format!("governor {g}: the clock changes with load, so running times vary more"),
            Some("sudo cpupower frequency-set -g performance"),
        ),
        None => check("CPU frequency", State::Limited, "the governor is not visible, so it cannot be checked", None),
    }
}

fn tree() -> Check {
    match cgroup::supervisor() {
        Ok(_) => check("Tree accounting", State::Good, "cgroup v2 with a delegated cgroup", None),
        Err(why) => {
            let wsl = std::fs::read_to_string("/proc/sys/kernel/osrelease").is_ok_and(|r| r.contains("microsoft"));
            let systemd = Path::new("/run/systemd/system").exists();
            let remedy = if why.contains("no cgroup v2") || why.contains("does not use cgroup v2") {
                "boot with the kernel parameter systemd.unified_cgroup_hierarchy=1"
            } else if !systemd && wsl {
                "add 'systemd=true' under '[boot]' in /etc/wsl.conf, then run: wsl.exe --shutdown"
            } else if !systemd {
                "run highwater alone in a writable cgroup, for example as the main process of a container"
            } else {
                "log in as this user directly rather than with su or sudo, or run: loginctl enable-linger"
            };
            let finding = format!("{why}. Falling back to /proc, so memory and thread peaks are only sampled");
            check("Tree accounting", State::Missing, finding, Some(remedy))
        }
    }
}

fn files() -> Option<Check> {
    let run = cgroup::supervisor().ok()?.new_run().ok()?;
    let wanted = [
        ("cpu.stat", "CPU time"),
        ("memory.peak", "exact memory peak"),
        ("memory.swap.peak", "swap peak"),
        ("pids.peak", "exact thread peak"),
        ("cgroup.kill", "reliable kill"),
    ];
    let absent: Vec<_> = wanted.iter().filter(|(f, _)| !run.dir.join(f).exists()).map(|(_, what)| *what).collect();
    Some(if absent.is_empty() {
        check("Kernel counters", State::Good, "CPU time, memory, swap and thread peaks are exact", None)
    } else {
        let text = format!("this kernel does not provide: {}", absent.join(", "));
        check("Kernel counters", State::Limited, text, Some("use a newer kernel"))
    })
}

fn tree_walk() -> Check {
    if Path::new("/proc/self/task").join(std::process::id().to_string()).join("children").exists() {
        check("Process tree", State::Good, "/proc lists child processes", None)
    } else {
        let text = "the kernel was built without CONFIG_PROC_CHILDREN; the /proc fallback cannot follow the tree";
        check("Process tree", State::Missing, text, None)
    }
}

pub fn reboot_is_incomplete() -> Option<(&'static str, &'static str)> {
    None
}

pub fn load() -> Check {
    let text = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let load: f64 = text.split(' ').next().and_then(|l| l.parse().ok()).unwrap_or(0.0);
    let finding = format!("load average {load} on {} CPUs", online_cpus());
    if load < online_cpus() as f64 * 0.1 + 0.5 {
        check("Other programs", State::Good, finding, None)
    } else {
        check("Other programs", State::Limited, finding, Some("stop other programs before measuring"))
    }
}
