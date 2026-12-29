//! Linux backend: cgroup v2 for the tree, a shim for exact exit accounting, `/proc` as fallback.
pub mod cgroup;
pub mod parse;
mod processes;
pub mod procfs;
pub mod shim;
mod target;
mod timer;

pub use target::launch;
pub use timer::Timer;

use rustix::time::{ClockId, clock_gettime};

fn clock_ns(id: ClockId) -> u64 {
    let t = clock_gettime(id);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

pub fn monotonic_ns() -> u64 {
    clock_ns(ClockId::Monotonic)
}

/// Like `monotonic_ns`, but also counts the time in which the machine slept.
fn boot_time_ns() -> u64 {
    clock_ns(ClockId::Boottime)
}

pub fn process_cpu_ns() -> u64 {
    clock_ns(ClockId::ProcessCPUTime)
}

pub fn thread_cpu_ns() -> u64 {
    clock_ns(ClockId::ThreadCPUTime)
}

/// Peak resident memory of this process in bytes.
pub fn process_rss_peak() -> u64 {
    std::fs::read("/proc/self/status").ok().and_then(|b| parse::keyed(&b, b"VmHWM")).unwrap_or(0) * 1024
}

/// CPUs online in the machine, regardless of affinity or quotas.
pub fn online_cpus() -> usize {
    let text = std::fs::read_to_string("/sys/devices/system/cpu/online").unwrap_or_default();
    let count = text
        .trim()
        .split(',')
        .filter_map(|r| {
            let (a, b) = r.split_once('-').unwrap_or((r, r));
            Some(b.parse::<usize>().ok()?.checked_sub(a.parse().ok()?)? + 1)
        })
        .sum();
    if count > 0 { count } else { std::thread::available_parallelism().map_or(1, |n| n.get()) }
}

/// Columns of the terminal on standard error, or `DEFAULT_WIDTH` if it is not one.
pub fn terminal_width() -> usize {
    match rustix::termios::tcgetwinsize(std::io::stderr()) {
        Ok(size) if size.ws_col > 0 => usize::from(size.ws_col),
        _ => super::DEFAULT_WIDTH,
    }
}
