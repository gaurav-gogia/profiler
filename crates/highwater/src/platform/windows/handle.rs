use std::io;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};

/// Owns a kernel handle and closes it on drop.
#[derive(Debug)]
pub struct Handle(HANDLE);

// SAFETY: a kernel handle belongs to the process, not to a thread.
unsafe impl Send for Handle {}
// SAFETY: the kernel synchronizes every call that takes a handle.
unsafe impl Sync for Handle {}

impl Handle {
    /// Takes ownership of `raw`, which must be the result of a call that just returned.
    pub fn new(raw: HANDLE) -> io::Result<Handle> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE { Err(io::Error::last_os_error()) } else { Ok(Handle(raw)) }
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is valid and nothing uses it after this.
        unsafe { CloseHandle(self.0) };
    }
}
