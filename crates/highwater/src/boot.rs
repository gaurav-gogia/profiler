//! Which boot of the machine a run belongs to. Files that an earlier run left in memory make
//! the next run faster, and only a reboot reliably removes them.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Boot {
    /// Equal for two runs if the machine was not rebooted between them.
    pub id: Option<String>,
    /// Where the id comes from, or why there is none.
    pub source: String,
    /// Time since the boot, including sleep.
    pub uptime_ns: Option<u64>,
}

pub fn detect() -> Boot {
    let (id, source) = match id() {
        Some(id) => (Some(id), SOURCE.into()),
        None => (None, format!("{SOURCE} cannot be read")),
    };
    Boot { id, source, uptime_ns: uptime_ns() }
}

#[cfg(target_os = "linux")]
const SOURCE: &str = "/proc/sys/kernel/random/boot_id";

#[cfg(target_os = "linux")]
fn id() -> Option<String> {
    let text = std::fs::read_to_string(SOURCE).ok()?;
    Some(text.trim().to_string()).filter(|t| !t.is_empty())
}

#[cfg(target_os = "linux")]
fn uptime_ns() -> Option<u64> {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    Some(t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64)
}

#[cfg(target_os = "macos")]
const SOURCE: &str = "kern.bootsessionuuid";

#[cfg(target_os = "macos")]
fn id() -> Option<String> {
    crate::platform::macos::system_text(c"kern.bootsessionuuid")
}

#[cfg(target_os = "macos")]
fn uptime_ns() -> Option<u64> {
    Some(crate::platform::macos::uptime_ns())
}

/// The boot time is no identity on Windows, because it moves when the clock is set.
#[cfg(windows)]
const SOURCE: &str = "boot counter of the Windows loader";

#[cfg(windows)]
fn id() -> Option<String> {
    Some(crate::platform::windows::boot_count()).filter(|n| *n > 0).map(|n| n.to_string())
}

#[cfg(windows)]
fn uptime_ns() -> Option<u64> {
    Some(crate::platform::windows::uptime_ns())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_boot_has_the_same_identity() {
        let (a, b) = (detect(), detect());
        assert!(a.id.is_some(), "{a:?}");
        assert_eq!((&a.id, &a.source), (&b.id, &b.source));
        assert!(a.uptime_ns > Some(0) && a.uptime_ns <= b.uptime_ns, "{a:?} {b:?}");
    }
}
