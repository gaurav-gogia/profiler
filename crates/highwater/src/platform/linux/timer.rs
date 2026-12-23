//! Drift-free periodic timer based on absolute `timerfd` deadlines.
use super::monotonic_ns;
use crate::platform::Tick;
use rustix::fd::OwnedFd;
use rustix::time::{
    Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create, timerfd_settime,
};
use std::io;

pub struct Timer {
    fd: OwnedFd,
    first_ns: u64,
    interval_ns: u64,
}

fn spec(ns: u64) -> Timespec {
    Timespec { tv_sec: (ns / 1_000_000_000) as i64, tv_nsec: (ns % 1_000_000_000) as _ }
}

impl Timer {
    /// Starts ticking one interval from now.
    pub fn new(interval_ns: u64) -> io::Result<Timer> {
        let fd = timerfd_create(TimerfdClockId::Monotonic, TimerfdFlags::CLOEXEC)?;
        let first_ns = monotonic_ns() + interval_ns;
        let value = Itimerspec { it_interval: spec(interval_ns), it_value: spec(first_ns) };
        timerfd_settime(&fd, TimerfdTimerFlags::ABSTIME, &value)?;
        Ok(Timer { fd, first_ns, interval_ns })
    }

    /// Blocks until the next deadline. `elapsed` counts deadlines seen so far and starts at 0.
    pub fn wait(&self, elapsed: &mut u64) -> io::Result<Tick> {
        let mut buf = [0u8; 8];
        loop {
            match rustix::io::read(&self.fd, &mut buf) {
                Ok(_) => break,
                Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let at_ns = monotonic_ns();
        let fired = u64::from_ne_bytes(buf).max(1);
        *elapsed += fired;
        let deadline = self.first_ns + (*elapsed - 1) * self.interval_ns;
        Ok(Tick { at_ns, missed: fired - 1, late_ns: at_ns.saturating_sub(deadline) })
    }

    /// Makes a blocked `wait` return immediately. The timer is unusable afterwards.
    pub fn wake(&self) -> io::Result<()> {
        let value = Itimerspec { it_interval: spec(0), it_value: spec(1) };
        timerfd_settime(&self.fd, TimerfdTimerFlags::empty(), &value)?;
        Ok(())
    }
}
