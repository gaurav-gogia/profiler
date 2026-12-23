//! A tiny single-threaded process between the profiler and the target.
//!
//! It is the target's parent and a child subreaper, so the kernel folds the usage of
//! every reaped descendant into it. That gives exact totals at exit, independent of
//! sampling. Its small memory footprint also keeps the `ru_maxrss` floor low, because
//! that value carries over from the forking process.
use super::{monotonic_ns, parse};
use crate::platform::{Exit, IoTotals, Usage};
use rustix::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use rustix::net::{RecvFlags, SendFlags};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::ffi::OsString;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

pub const ARG: &str = "__shim";
/// Reported when the child cannot join its cgroup. `exec` never returns this value.
pub const JOIN_FAILED: i32 = libc::EL2NSYNC;

#[derive(Serialize, Deserialize)]
pub struct ShimSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub env_clear: bool,
    pub cgroup_procs: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
pub enum ToShim {
    Spec(ShimSpec),
    Go,
    /// Reap the main process and its orphans. Without `wait`, only those already dead.
    Reap {
        wait: bool,
    },
}

#[derive(Serialize, Deserialize)]
pub enum ToMain {
    Ready,
    Started { pid: i32, before_ns: u64, after_ns: u64 },
    SpawnFailed { errno: i32 },
    Exited { at_ns: u64, exit: Exit },
    Final { usage: Usage, io: IoTotals, orphans: u32, rss_floor: u64, end_ns: u64, left_running: bool },
    Failed { what: String },
}

/// Length-prefixed JSON over a socket. `send` and `recv` do not count towards
/// `rchar` and `wchar`, so the protocol stays out of the shim's IO accounting.
pub fn send(fd: impl AsFd, msg: &impl Serialize) -> io::Result<()> {
    let body = serde_json::to_vec(msg)?;
    let mut frame = (body.len() as u32).to_ne_bytes().to_vec();
    frame.extend_from_slice(&body);
    let mut rest = &frame[..];
    while !rest.is_empty() {
        match rustix::net::send(&fd, rest, SendFlags::NOSIGNAL) {
            Ok(n) => rest = &rest[n..],
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub fn recv<T: DeserializeOwned>(fd: impl AsFd) -> io::Result<T> {
    let mut len = [0u8; 4];
    recv_exact(&fd, &mut len)?;
    let mut body = vec![0u8; u32::from_ne_bytes(len) as usize];
    recv_exact(&fd, &mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

fn recv_exact(fd: impl AsFd, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        match rustix::net::recv(&fd, &mut *buf, RecvFlags::empty()) {
            Ok((0, _)) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok((n, _)) => buf = &mut buf[n..],
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Runs the shim if this process was started as one.
pub fn main_if_shim() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != ARG {
        return None;
    }
    let fd: RawFd = args.next()?.to_str()?.parse().ok()?;
    if fd <= 2 {
        return None;
    }
    // SAFETY: the profiler passes a socket it opened for this process alone; nothing else uses it.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    // The target must not inherit the socket.
    if rustix::io::fcntl_setfd(&socket, rustix::io::FdFlags::CLOEXEC).is_err() {
        return Some(ExitCode::FAILURE);
    }
    if let Err(e) = run(&socket) {
        let _ = send(&socket, &ToMain::Failed { what: e.to_string() });
        return Some(ExitCode::FAILURE);
    }
    Some(ExitCode::SUCCESS)
}

fn run(socket: &OwnedFd) -> io::Result<()> {
    let ToShim::Spec(spec) = recv(socket)? else { return Err(io::ErrorKind::InvalidInput.into()) };
    survive_signals();
    rustix::process::set_child_subreaper(Some(rustix::process::getpid()))?;

    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args);
    if spec.env_clear {
        cmd.env_clear();
    }
    cmd.envs(spec.env.iter().map(|(k, v)| (k, v)));
    if let Some(dir) = &spec.cwd {
        cmd.current_dir(dir);
    }
    let cgroup = spec.cgroup_procs.as_ref().map(|p| std::fs::OpenOptions::new().write(true).open(p)).transpose()?;
    if let Some(procs) = &cgroup {
        let fd = procs.as_raw_fd();
        // SAFETY: the closure runs between fork and exec and only calls write(2), which is
        // async-signal-safe. `procs` stays open until after spawn.
        unsafe {
            cmd.pre_exec(move || {
                // SAFETY: valid pointer and length for a one-byte static buffer.
                match libc::write(fd, b"0".as_ptr().cast(), 1) {
                    1 => Ok(()),
                    _ => Err(io::Error::from_raw_os_error(JOIN_FAILED)),
                }
            });
        }
    }
    let io_file = std::fs::File::open("/proc/self/io")?;
    send(socket, &ToMain::Ready)?;
    let ToShim::Go = recv(socket)? else { return Err(io::ErrorKind::InvalidInput.into()) };

    let mut buf = [0u8; 512];
    let baseline_len = rustix::io::pread(&io_file, &mut buf, 0)?;
    let baseline = parse::io(&buf[..baseline_len]).ok_or(io::ErrorKind::InvalidData)?;

    let before_ns = monotonic_ns();
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return send(socket, &ToMain::SpawnFailed { errno: e.raw_os_error().unwrap_or(0) }),
    };
    let after_ns = monotonic_ns();
    let pid = child.id() as i32;
    send(socket, &ToMain::Started { pid, before_ns, after_ns })?;

    let mut usage = Usage::default();
    // Orphans are reaped as they die. The main process stays a zombie until the
    // profiler says so, which keeps its pid valid for signals.
    let exit = loop {
        let (dead, exit) = peek_exited()?;
        if dead == pid {
            break exit;
        }
        reap(dead, 0, &mut usage)?;
    };
    send(socket, &ToMain::Exited { at_ns: monotonic_ns(), exit })?;

    let ToShim::Reap { wait } = recv(socket)? else { return Err(io::ErrorKind::InvalidInput.into()) };
    reap(pid, 0, &mut usage)?;
    let mut orphans = 0;
    let left_running = loop {
        match reap(-1, if wait { 0 } else { libc::WNOHANG }, &mut usage) {
            Ok(0) => break true,
            Ok(_) => orphans += 1,
            Err(e) if e.raw_os_error() == Some(libc::ECHILD) => break false,
            Err(e) => return Err(e),
        }
    };
    let end_ns = monotonic_ns();

    let n = rustix::io::pread(&io_file, &mut buf, 0)?;
    let last = parse::io(&buf[..n]).ok_or(io::ErrorKind::InvalidData)?;
    // Remove what the shim itself did in between: the baseline read, the read on the pipe
    // that reports exec errors (0 bytes), and the "0" written to join the cgroup.
    let joined = u64::from(cgroup.is_some());
    let io = IoTotals {
        rchar: last.rchar.saturating_sub(baseline.rchar + baseline_len as u64),
        wchar: last.wchar.saturating_sub(baseline.wchar + joined),
        syscr: last.syscr.saturating_sub(baseline.syscr + 2),
        syscw: last.syscw.saturating_sub(baseline.syscw + joined),
        read_bytes: Some(last.read_bytes.saturating_sub(baseline.read_bytes)),
        write_bytes: Some(last.write_bytes.saturating_sub(baseline.write_bytes)),
    };
    send(socket, &ToMain::Final { usage, io, orphans, rss_floor: super::process_rss_peak(), end_ns, left_running })
}

extern "C" fn ignore(_: libc::c_int) {}

/// Terminal signals reach the whole process group, but the shim must outlive the target.
/// Handlers (unlike `SIG_IGN`) are reset by `exec`, so the target keeps its defaults.
fn survive_signals() {
    for sig in [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP, libc::SIGTSTP] {
        // SAFETY: `ignore` is async-signal-safe, and both sigaction structs are fully initialised.
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(sig, std::ptr::null(), &mut old);
            if old.sa_sigaction == libc::SIG_IGN || sig == libc::SIGTSTP {
                continue; // inherited "ignore" must reach the target; job control must work
            }
            let mut new: libc::sigaction = std::mem::zeroed();
            new.sa_sigaction = ignore as extern "C" fn(libc::c_int) as usize;
            new.sa_flags = libc::SA_RESTART;
            libc::sigaction(sig, &new, std::ptr::null_mut());
        }
    }
}

/// Waits for any child to exit without reaping it.
fn peek_exited() -> io::Result<(i32, Exit)> {
    loop {
        // SAFETY: `info` is a valid out-pointer. Its pid and status fields are set for child events.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(libc::P_ALL, 0, &mut info, libc::WEXITED | libc::WNOWAIT) == 0 {
                let status = info.si_status();
                let exit = if info.si_code == libc::CLD_EXITED { Exit::Code(status) } else { Exit::Signal(status) };
                return Ok((info.si_pid(), exit));
            }
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// Reaps one child and adds its usage. Returns its pid, or 0 if none is dead yet.
fn reap(pid: i32, flags: i32, total: &mut Usage) -> io::Result<i32> {
    loop {
        // SAFETY: both out-pointers are valid for the duration of the call.
        let (got, ru) = unsafe {
            let mut ru: libc::rusage = std::mem::zeroed();
            let mut status = 0;
            (libc::wait4(pid, &mut status, flags, &mut ru), ru)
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
            total.maxrss = total.maxrss.max(ru.ru_maxrss as u64 * 1024);
            total.minflt += ru.ru_minflt as u64;
            *total.majflt.get_or_insert(0) += ru.ru_majflt as u64;
            *total.nvcsw.get_or_insert(0) += ru.ru_nvcsw as u64;
            *total.nivcsw.get_or_insert(0) += ru.ru_nivcsw as u64;
        }
        return Ok(got);
    }
}
