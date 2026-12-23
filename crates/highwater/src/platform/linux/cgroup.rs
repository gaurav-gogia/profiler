//! cgroup v2: finding a delegated cgroup, and one child cgroup per run.
//!
//! Files are detected by presence, never by kernel version.
use super::{parse, procfs};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const ROOT: &str = "/sys/fs/cgroup";

/// The cgroup that holds the profiler in one child and each run in another.
#[derive(Debug)]
pub struct Supervisor {
    base: PathBuf,
}

pub fn own_path() -> Result<PathBuf, String> {
    let text = fs::read_to_string("/proc/self/cgroup").map_err(|e| format!("/proc/self/cgroup: {e}"))?;
    let path = text.lines().find_map(|l| l.strip_prefix("0::")).ok_or("this system does not use cgroup v2")?;
    Ok(Path::new(ROOT).join(path.trim_start_matches('/')))
}

/// Sets up cgroup accounting once per process. The error says why it is not possible.
pub fn supervisor() -> Result<&'static Supervisor, String> {
    static ONCE: OnceLock<Result<Supervisor, String>> = OnceLock::new();
    ONCE.get_or_init(acquire).as_ref().map_err(Clone::clone)
}

fn acquire() -> Result<Supervisor, String> {
    if !Path::new(ROOT).join("cgroup.controllers").exists() {
        return Err(format!("no cgroup v2 hierarchy at {ROOT}"));
    }
    // A cgroup we share with other processes (usually a shell) cannot be split, and
    // is not ours to change. Use the current one only if we are alone in it.
    let own = own_path()?;
    let alone = fs::read_to_string(own.join("cgroup.procs")).is_ok_and(|p| p.trim() == std::process::id().to_string());
    if alone && let Ok(s) = Supervisor::set_up(own) {
        return Ok(s);
    }
    Supervisor::set_up(join_new_scope()?)
}

/// Asks the systemd user manager to move this process into a new delegated scope.
fn join_new_scope() -> Result<PathBuf, String> {
    let pid = std::process::id().to_string();
    let scope = format!("highwater-{pid}.scope");
    // `busctl --user` would find the bus through environment variables.
    let bus = format!("--address=unix:path=/run/user/{}/bus", rustix::process::geteuid().as_raw());
    let out = Command::new("busctl")
        .args([bus.as_str(), "--quiet", "call", "org.freedesktop.systemd1", "/org/freedesktop/systemd1"])
        .args(["org.freedesktop.systemd1.Manager", "StartTransientUnit", "ssa(sv)a(sa(sv))"])
        .args([scope.as_str(), "fail", "3"])
        .args(["PIDs", "au", "1", pid.as_str()])
        .args(["Delegate", "b", "true"])
        .args(["CollectMode", "s", "inactive-or-failed"])
        .arg("0")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run busctl to reach systemd: {e}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        return Err(format!("the systemd user manager refused a new scope: {}", msg.trim()));
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let own = own_path()?;
        if own.file_name().is_some_and(|n| n == scope.as_str()) {
            return Ok(own);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Err("systemd did not move this process into the new scope within 2 s".into())
}

impl Supervisor {
    fn set_up(base: PathBuf) -> Result<Supervisor, String> {
        let at = |what: &str, e: io::Error| format!("{}: cannot {what}: {e}", base.display());
        let own = base.join("supervisor");
        fs::create_dir(&own).map_err(|e| at("create a child cgroup", e))?;
        // cgroup v2 allows controllers only on cgroups without processes of their own.
        // The cpu controller stays off: cpu.stat works without it.
        let result =
            fs::write(own.join("cgroup.procs"), "0").map_err(|e| at("move into a child cgroup", e)).and_then(|()| {
                fs::write(base.join("cgroup.subtree_control"), "+memory +pids")
                    .map_err(|e| at("enable the memory and pids controllers", e))
            });
        if let Err(e) = result {
            let _ = fs::write(base.join("cgroup.procs"), "0");
            let _ = fs::remove_dir(&own);
            return Err(e);
        }
        Ok(Supervisor { base })
    }

    pub fn new_run(&self) -> io::Result<RunCgroup> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = self.base.join(format!("run-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&dir)?;
        Ok(RunCgroup { dir })
    }
}

/// The cgroup of one run. Removed on drop.
pub struct RunCgroup {
    pub dir: PathBuf,
}

impl RunCgroup {
    /// Reads a number from a single-value file. `None` if absent or not a number (`max`).
    pub fn value(&self, file: &str) -> Option<u64> {
        parse::number(&fs::read(self.dir.join(file)).ok()?)
    }

    pub fn keyed(&self, file: &str, key: &str) -> Option<u64> {
        parse::keyed(&fs::read(self.dir.join(file)).ok()?, key.as_bytes())
    }

    /// Kills every process in the cgroup, including ones being forked right now.
    pub fn kill(&self) -> io::Result<()> {
        if fs::write(self.dir.join("cgroup.kill"), "1").is_ok() {
            return Ok(());
        }
        // Older kernels: repeat until no process is left to kill.
        for _ in 0..1000 {
            let procs = fs::read_to_string(self.dir.join("cgroup.procs"))?;
            let pids: Vec<i32> = procs.lines().filter_map(|l| l.parse().ok()).collect();
            if pids.is_empty() {
                break;
            }
            procfs::kill_all(&pids);
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

impl Drop for RunCgroup {
    fn drop(&mut self) {
        // Exiting processes leave the cgroup slightly after they are reaped.
        for _ in 0..50 {
            match fs::remove_dir(&self.dir) {
                Err(e) if e.kind() == io::ErrorKind::ResourceBusy => std::thread::sleep(Duration::from_millis(2)),
                _ => return,
            }
        }
    }
}
