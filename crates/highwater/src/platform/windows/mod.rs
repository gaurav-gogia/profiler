//! Windows backend: a job object for the tree, process handles for precise CPU time and peaks.
mod clock;
mod handle;
pub(crate) mod job;
mod processes;
mod source;
mod target;
mod timer;
mod tree;

pub use clock::{cycles_are_time, monotonic_ns, process_cpu_ns, thread_cpu_ns};
pub use target::launch;
pub use timer::Timer;

use std::io;
use windows_sys::Wdk::System::SystemServices::KUSER_SHARED_DATA;
use windows_sys::Win32::Foundation::{FILETIME, LocalFree};
use windows_sys::Win32::System::Console::{
    CONSOLE_SCREEN_BUFFER_INFO, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetConsoleScreenBufferInfo,
    GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
};
use windows_sys::Win32::System::Power::{PowerGetActiveScheme, PowerReadFriendlyName};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetCurrentProcess, GetSystemTimes,
};

/// Turns the result of a Windows call into an error if it failed.
fn check(result: windows_sys::core::BOOL) -> io::Result<()> {
    if result == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Peak resident memory of this process in bytes.
pub fn process_rss_peak() -> u64 {
    // SAFETY: the pseudo handle of this process is always valid.
    tree::memory(unsafe { GetCurrentProcess() }).map_or(0, |m| m.PeakWorkingSetSize as u64)
}

pub fn online_cpus() -> usize {
    // SAFETY: no preconditions.
    unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1) as usize
}

/// Columns of the terminal on standard error, or `DEFAULT_WIDTH` if it is not one.
pub fn terminal_width() -> usize {
    // SAFETY: `info` is a valid out-pointer, and an invalid handle only makes the call fail.
    let window = unsafe {
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        let ok = GetConsoleScreenBufferInfo(GetStdHandle(STD_ERROR_HANDLE), &mut info) != 0;
        ok.then_some(info.srWindow)
    };
    match window {
        Some(w) if w.Right > w.Left => (w.Right - w.Left + 1) as usize,
        _ => super::DEFAULT_WIDTH,
    }
}

/// Makes the console understand escape codes. Does nothing for streams that are not a console.
pub fn enable_escape_codes() {
    for stream in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: `mode` is a valid out-pointer, and an invalid handle only makes the calls fail.
        unsafe {
            let console = GetStdHandle(stream);
            let mut mode = 0;
            if GetConsoleMode(console, &mut mode) != 0 {
                SetConsoleMode(console, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

/// A text value below `HKEY_LOCAL_MACHINE`.
pub fn registry_text(key: &str, value: &str) -> Option<String> {
    let mut text = [0u16; 512];
    let mut bytes = size_of_val(&text) as u32;
    let (key, value) = (wide(key), wide(value));
    // SAFETY: both names end with a zero, and `bytes` is the size of `text`.
    let result = unsafe {
        let (kind, out) = (std::ptr::null_mut(), text.as_mut_ptr().cast());
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, kind, out, &mut bytes)
    };
    let end = text.iter().position(|c| *c == 0)?;
    let text = String::from_utf16_lossy(&text[..end]).trim().to_string();
    (result == 0 && !text.is_empty()).then_some(text)
}

/// Whether "Shut down" only hibernates the kernel, so that caches can survive it.
pub fn fast_startup() -> bool {
    let key = wide(r"SYSTEM\CurrentControlSet\Control\Session Manager\Power");
    let name = wide("HiberbootEnabled");
    let mut enabled = 0u32;
    let mut bytes = size_of_val(&enabled) as u32;
    // SAFETY: both names end with a zero, and `bytes` is the size of `enabled`.
    let result = unsafe {
        let (kind, out) = (std::ptr::null_mut(), (&raw mut enabled).cast());
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, kind, out, &mut bytes)
    };
    result == 0 && enabled != 0
}

/// Where Windows maps the data it shares with every process, on all architectures.
const SHARED_DATA: *const KUSER_SHARED_DATA = 0x7FFE_0000 as *const KUSER_SHARED_DATA;

/// Grows with every start of the Windows loader. 0 before Windows 10.
pub fn boot_count() -> u32 {
    // SAFETY: this page is mapped readable in every process, and `BootId` lies inside it.
    unsafe { (&raw const (*SHARED_DATA).BootId).read_volatile() }
}

/// Time since the boot, including sleep.
pub fn uptime_ns() -> u64 {
    // SAFETY: no preconditions.
    unsafe { GetTickCount64() * 1_000_000 }
}

/// Name of the active power plan, in the language of the system.
pub fn power_plan() -> Option<String> {
    let mut plan = std::ptr::null_mut();
    let mut name = [0u16; 256];
    let mut bytes = size_of_val(&name) as u32;
    // SAFETY: `plan` is set by the first call and freed once. `bytes` is the size of `name`.
    let ok = unsafe {
        let (root, none) = (std::ptr::null_mut(), std::ptr::null());
        if PowerGetActiveScheme(root, &mut plan) != 0 {
            return None;
        }
        let ok = PowerReadFriendlyName(root, plan, none, none, name.as_mut_ptr().cast(), &mut bytes) == 0;
        LocalFree(plan.cast());
        ok
    };
    let end = name.iter().position(|c| *c == 0)?;
    (ok && end > 0).then(|| String::from_utf16_lossy(&name[..end]))
}

/// CPU time of the whole machine so far: busy and total, in units of 100 ns.
pub fn machine_times() -> Option<(u64, u64)> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut idle, mut kernel, mut user) = (zero, zero, zero);
    // SAFETY: all out-pointers are valid.
    check(unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) }).ok()?;
    let value = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    // Kernel time includes idle time.
    let total = value(kernel) + value(user);
    Some((total - value(idle), total))
}
