//! Clocks. CPU time comes from cycle counters where possible, because the CPU times that
//! Windows reports advance only in steps of about 15.6 ms.
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes};
use windows_sys::Win32::System::WindowsProgramming::{QueryProcessCycleTime, QueryThreadCycleTime};

pub fn monotonic_ns() -> u64 {
    static FREQUENCY: OnceLock<u64> = OnceLock::new();
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut f = 0;
        // SAFETY: `f` is a valid out-pointer.
        unsafe { QueryPerformanceFrequency(&mut f) };
        f.max(1) as u64
    });
    let mut count = 0;
    // SAFETY: `count` is a valid out-pointer.
    unsafe { QueryPerformanceCounter(&mut count) };
    (count as u128 * 1_000_000_000 / u128::from(frequency)) as u64
}

/// Nanoseconds per cycle of the counter behind the cycle times, or `None` if that counter
/// does not run at a constant rate. The first call takes 20 ms.
fn ns_per_cycle() -> Option<f64> {
    static RATE: OnceLock<Option<f64>> = OnceLock::new();
    *RATE.get_or_init(measure_rate)
}

#[cfg(target_arch = "x86_64")]
fn measure_rate() -> Option<f64> {
    use std::arch::x86_64::{__cpuid, _rdtsc};
    #[allow(unused_unsafe)] // only older compilers require the block
    // SAFETY: every x86-64 processor has this instruction.
    let cpuid = |leaf| unsafe { __cpuid(leaf) };
    let constant = cpuid(0x8000_0000).eax >= 0x8000_0007 && cpuid(0x8000_0007).edx & (1 << 8) != 0;
    if !constant {
        return None;
    }
    // The tightest of several readings is the one that nothing interrupted.
    let read = || {
        let one = || {
            let before = monotonic_ns();
            // SAFETY: every x86-64 processor has this instruction.
            let cycles = unsafe { _rdtsc() };
            let after = monotonic_ns();
            (after - before, before, cycles)
        };
        let (gap, before, cycles) = (0..10).map(|_| one()).min().unwrap_or_else(one);
        (before + gap / 2, cycles)
    };
    let (t0, c0) = read();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let (t1, c1) = read();
    (c1 > c0).then(|| (t1 - t0) as f64 / (c1 - c0) as f64)
}

#[cfg(not(target_arch = "x86_64"))]
fn measure_rate() -> Option<f64> {
    None
}

/// Whether cycle counts can be converted to CPU time on this machine.
pub fn cycles_are_time() -> bool {
    ns_per_cycle().is_some()
}

pub fn cycles_to_ns(cycles: u64) -> Option<u64> {
    ns_per_cycle().map(|r| (cycles as f64 * r) as u64)
}

pub fn process_cycles(process: HANDLE) -> u64 {
    let mut cycles = 0;
    // SAFETY: `cycles` is a valid out-pointer. A bad handle only makes the call fail.
    unsafe { QueryProcessCycleTime(process, &mut cycles) };
    cycles
}

fn ns(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) * 100
}

type Times = unsafe extern "system" fn(HANDLE, *mut FILETIME, *mut FILETIME, *mut FILETIME, *mut FILETIME) -> i32;

/// User and system time from the coarse clock.
fn ticks(call: Times, of: HANDLE) -> Option<u64> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: all four out-pointers are valid.
    let ok = unsafe { call(of, &mut created, &mut ended, &mut kernel, &mut user) };
    (ok != 0).then(|| ns(kernel) + ns(user))
}

pub fn coarse_cpu_ns(process: HANDLE) -> Option<u64> {
    ticks(GetProcessTimes, process)
}

pub fn process_cpu_ns() -> u64 {
    // SAFETY: returns a pseudo handle, always valid.
    let me = unsafe { GetCurrentProcess() };
    cycles_to_ns(process_cycles(me)).or_else(|| coarse_cpu_ns(me)).unwrap_or(0)
}

pub fn thread_cpu_ns() -> u64 {
    // SAFETY: returns a pseudo handle, always valid.
    let me = unsafe { GetCurrentThread() };
    let mut cycles = 0;
    // SAFETY: `cycles` is a valid out-pointer.
    unsafe { QueryThreadCycleTime(me, &mut cycles) };
    cycles_to_ns(cycles).or_else(|| ticks(GetThreadTimes, me)).unwrap_or(0)
}
