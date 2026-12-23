//! Drift-free periodic timer: every deadline is computed from the first one.
use super::handle::Handle;
use super::{check, monotonic_ns};
use crate::platform::Tick;
use std::io;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::WAIT_FAILED;
use windows_sys::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, INFINITE, SetEvent, SetWaitableTimer,
    TIMER_ALL_ACCESS, WaitForMultipleObjects,
};

pub struct Timer {
    timer: Handle,
    /// Stays set once `wake` was called.
    woken: Handle,
    first_ns: u64,
    interval_ns: u64,
}

impl Timer {
    /// Starts ticking one interval from now.
    pub fn new(interval_ns: u64) -> io::Result<Timer> {
        // SAFETY: null attributes and names are allowed.
        let create = |flags| Handle::new(unsafe { CreateWaitableTimerExW(null(), null(), flags, TIMER_ALL_ACCESS) });
        // Windows before 10 version 1803 knows only the timer with the coarse clock.
        let timer = create(CREATE_WAITABLE_TIMER_HIGH_RESOLUTION).or_else(|_| create(0))?;
        // SAFETY: as above. The event resets only by hand.
        let woken = Handle::new(unsafe { CreateEventW(null(), 1, 0, null()) })?;
        Ok(Timer { timer, woken, first_ns: monotonic_ns() + interval_ns, interval_ns })
    }

    /// Blocks until the next deadline. `elapsed` counts deadlines seen so far and starts at 0.
    pub fn wait(&self, elapsed: &mut u64) -> io::Result<Tick> {
        let next = self.first_ns + *elapsed * self.interval_ns;
        let left = next.saturating_sub(monotonic_ns());
        if left > 0 {
            // Negative means relative, in units of 100 ns.
            let due = -(left.div_ceil(100) as i64);
            let handles = [self.woken.raw(), self.timer.raw()];
            // SAFETY: both handles are open and `due` outlives the call.
            unsafe {
                check(SetWaitableTimer(self.timer.raw(), &due, 0, None, null_mut(), 0))?;
                if WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) == WAIT_FAILED {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        let at_ns = monotonic_ns();
        let fired = (at_ns.saturating_sub(next) / self.interval_ns) + 1;
        *elapsed += fired;
        let deadline = next + (fired - 1) * self.interval_ns;
        Ok(Tick { at_ns, missed: fired - 1, late_ns: at_ns.saturating_sub(deadline) })
    }

    /// Makes a blocked `wait` return immediately. The timer is unusable afterwards.
    pub fn wake(&self) -> io::Result<()> {
        // SAFETY: the event is open.
        check(unsafe { SetEvent(self.woken.raw()) })
    }
}
