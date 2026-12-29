//! macOS backend: `wait4` for totals, libproc for the process tree and everything sampled.
//!
//! macOS has neither cgroups nor child subreapers. Processes that outlive their parent move
//! to launchd, so their usage never reaches us at exit and has to come from samples.
mod kqueue;
mod processes;
mod target;
mod timer;
mod tree;

pub use target::launch;
pub use timer::Timer;

use std::ffi::CStr;
use std::os::fd::AsRawFd;

fn clock_ns(id: libc::clockid_t) -> u64 {
    // SAFETY: `t` is a valid out-pointer, and every clock used here exists since macOS 10.12.
    let t = unsafe {
        let mut t: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(id, &mut t);
        t
    };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

/// Like the Linux clock, this one stops while the machine sleeps.
pub fn monotonic_ns() -> u64 {
    clock_ns(libc::CLOCK_UPTIME_RAW)
}

/// Time since the boot. This clock also counts while the machine sleeps.
pub fn uptime_ns() -> u64 {
    clock_ns(libc::CLOCK_MONOTONIC_RAW)
}

pub fn process_cpu_ns() -> u64 {
    clock_ns(libc::CLOCK_PROCESS_CPUTIME_ID)
}

pub fn thread_cpu_ns() -> u64 {
    clock_ns(libc::CLOCK_THREAD_CPUTIME_ID)
}

/// Peak resident memory of this process in bytes.
pub fn process_rss_peak() -> u64 {
    // SAFETY: `ru` is a valid out-pointer.
    let ru = unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut ru);
        ru
    };
    ru.ru_maxrss as u64 * super::unix::MAXRSS_UNIT
}

pub fn online_cpus() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Columns of the terminal on standard error, or `DEFAULT_WIDTH` if it is not one.
pub fn terminal_width() -> usize {
    // SAFETY: `size` is a valid out-pointer, and the call fails on anything but a terminal.
    let columns = unsafe {
        let mut size: libc::winsize = std::mem::zeroed();
        let ok = libc::ioctl(std::io::stderr().as_raw_fd(), libc::TIOCGWINSZ, &mut size) == 0;
        if ok { size.ws_col } else { 0 }
    };
    if columns > 0 { usize::from(columns) } else { super::DEFAULT_WIDTH }
}

/// Average number of threads that wanted to run during the last minute.
pub fn load_average() -> Option<f64> {
    let mut average = [0.0];
    // SAFETY: the buffer has room for the one value that is requested.
    (unsafe { libc::getloadavg(average.as_mut_ptr(), 1) } == 1).then_some(average[0])
}

fn system_value(name: &CStr, out: &mut [u8]) -> Option<usize> {
    let mut len = out.len();
    // SAFETY: `len` is the size of `out`, and nothing is written to the system.
    let result =
        unsafe { libc::sysctlbyname(name.as_ptr(), out.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    (result == 0).then_some(len)
}

/// A text value from `sysctl`.
pub fn system_text(name: &CStr) -> Option<String> {
    let mut out = [0u8; 256];
    let len = system_value(name, &mut out)?;
    let text = String::from_utf8_lossy(&out[..len]);
    let text = text.trim_end_matches('\0').trim();
    (!text.is_empty()).then(|| text.into())
}

/// A 32-bit number from `sysctl`.
pub fn system_number(name: &CStr) -> Option<i32> {
    let mut out = [0u8; 4];
    (system_value(name, &mut out)? == out.len()).then(|| i32::from_ne_bytes(out))
}
