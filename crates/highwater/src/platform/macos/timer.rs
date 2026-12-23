//! Drift-free periodic timer: every deadline is computed from the first one.
use super::kqueue::{Kqueue, event};
use super::monotonic_ns;
use crate::platform::Tick;
use std::io;

const DEADLINE: usize = 1;
const WAKE: usize = 2;

pub struct Timer {
    queue: Kqueue,
    first_ns: u64,
    interval_ns: u64,
}

impl Timer {
    /// Starts ticking one interval from now.
    pub fn new(interval_ns: u64) -> io::Result<Timer> {
        let queue = Kqueue::new()?;
        // Without EV_CLEAR the event stays set once `wake` was called.
        queue.apply(event(WAKE, libc::EVFILT_USER, libc::EV_ADD, 0, 0))?;
        Ok(Timer { queue, first_ns: monotonic_ns() + interval_ns, interval_ns })
    }

    /// Blocks until the next deadline. `elapsed` counts deadlines seen so far and starts at 0.
    pub fn wait(&self, elapsed: &mut u64) -> io::Result<Tick> {
        let next = self.first_ns + *elapsed * self.interval_ns;
        loop {
            let left = next.saturating_sub(monotonic_ns());
            if left == 0 {
                break;
            }
            // Without NOTE_CRITICAL, macOS delays timers to save power.
            let precise = libc::NOTE_NSECONDS | libc::NOTE_CRITICAL;
            let once = libc::EV_ADD | libc::EV_ONESHOT;
            self.queue.apply(event(DEADLINE, libc::EVFILT_TIMER, once, precise, left as isize))?;
            match self.queue.wait(&mut [event(0, 0, 0, 0, 0)], None) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
                Ok(_) => break,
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
        self.queue.apply(event(WAKE, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER, 0))
    }
}
