//! A safe wrapper around the few kqueue calls that this backend needs.
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

pub struct Kqueue(OwnedFd);

pub fn event(ident: usize, filter: i16, flags: u16, fflags: u32, data: isize) -> libc::kevent {
    libc::kevent { ident, filter, flags, fflags, data, udata: std::ptr::null_mut() }
}

impl Kqueue {
    pub fn new() -> io::Result<Kqueue> {
        // SAFETY: no preconditions. The descriptor is new, so nothing else owns it.
        unsafe {
            let fd = libc::kqueue();
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let queue = Kqueue(OwnedFd::from_raw_fd(fd));
            if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(queue)
        }
    }

    /// Adds, changes or triggers one event.
    pub fn apply(&self, change: libc::kevent) -> io::Result<()> {
        // SAFETY: `change` is one valid event, and no events are requested.
        let result = unsafe { libc::kevent(self.0.as_raw_fd(), &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
        if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    /// Waits for events and returns how many were stored in `out`. Zero means that the time is up.
    pub fn wait(&self, out: &mut [libc::kevent], timeout_ns: Option<u64>) -> io::Result<usize> {
        let timeout = timeout_ns
            .map(|ns| libc::timespec { tv_sec: (ns / 1_000_000_000) as i64, tv_nsec: (ns % 1_000_000_000) as i64 });
        let timeout = timeout.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: `out` has room for the given number of events, and `timeout` is null or valid.
        let result = unsafe {
            libc::kevent(self.0.as_raw_fd(), std::ptr::null(), 0, out.as_mut_ptr(), out.len() as i32, timeout)
        };
        if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result as usize) }
    }
}
