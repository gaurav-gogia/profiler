//! Programs with known resource usage, used to check what `highwater` reports.
#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod workloads;

fn main() {
    workloads::main();
}
