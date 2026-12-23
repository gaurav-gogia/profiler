//! Shared by the Unix backends.
use super::Usage;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::OnceLock;

/// Signals that arrived at the profiler, one readable byte each.
pub struct Signals {
    pub interrupt: UnixStream,
    pub terminate: UnixStream,
}

pub fn signals() -> io::Result<&'static Signals> {
    static ONCE: OnceLock<Signals> = OnceLock::new();
    if let Some(s) = ONCE.get() {
        return Ok(s);
    }
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let (interrupt, int_w) = UnixStream::pair()?;
    let (terminate, term_w) = UnixStream::pair()?;
    signal_hook::low_level::pipe::register(SIGINT, int_w)?;
    signal_hook::low_level::pipe::register(SIGHUP, term_w.try_clone()?)?;
    signal_hook::low_level::pipe::register(SIGTERM, term_w)?;
    interrupt.set_nonblocking(true)?;
    terminate.set_nonblocking(true)?;
    Ok(ONCE.get_or_init(|| Signals { interrupt, terminate }))
}

pub fn take_byte(mut s: &UnixStream) -> bool {
    io::Read::read(&mut s, &mut [0u8; 1]).is_ok_and(|n| n > 0)
}

/// Whether Ctrl-C in the terminal reaches our process group, and so the target too.
pub fn in_foreground() -> bool {
    let Ok(tty) = std::fs::File::open("/dev/tty") else { return false };
    // SAFETY: the descriptor is open, and neither call has other preconditions.
    unsafe { libc::tcgetpgrp(tty.as_raw_fd()) == libc::getpgrp() }
}

/// `ru_maxrss` counts bytes on macOS and KiB elsewhere.
pub const MAXRSS_UNIT: u64 = if cfg!(target_os = "macos") { 1 } else { 1024 };

/// Reaps one child and adds its usage, which includes the children it reaped itself.
/// Returns its pid and wait status. The pid is 0 if none is dead yet.
pub fn reap(pid: i32, flags: i32, total: &mut Usage) -> io::Result<(i32, i32)> {
    loop {
        // SAFETY: both out-pointers are valid for the duration of the call.
        let (got, status, ru) = unsafe {
            let mut ru: libc::rusage = std::mem::zeroed();
            let mut status = 0;
            (libc::wait4(pid, &mut status, flags, &mut ru), status, ru)
        };
        if got < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if got > 0 {
            let us = |t: libc::timeval| t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64;
            total.user_us += us(ru.ru_utime);
            total.sys_us += us(ru.ru_stime);
            total.maxrss = total.maxrss.max(ru.ru_maxrss as u64 * MAXRSS_UNIT);
            total.minflt += ru.ru_minflt as u64;
            *total.majflt.get_or_insert(0) += ru.ru_majflt as u64;
            *total.nvcsw.get_or_insert(0) += ru.ru_nvcsw as u64;
            *total.nivcsw.get_or_insert(0) += ru.ru_nivcsw as u64;
        }
        return Ok((got, status));
    }
}
