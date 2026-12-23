//! A job object: Windows adds every process that the target starts to it.
use super::check;
use super::handle::Handle;
use std::io;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::IO::CreateIoCompletionPort;
use windows_sys::Win32::System::JobObjects::*;

pub struct Job {
    pub handle: Handle,
    /// Receives a message when a process joins or leaves the job.
    pub port: Handle,
}

impl Job {
    pub fn new() -> io::Result<Job> {
        // SAFETY: null attributes and names are allowed.
        let handle = Handle::new(unsafe { CreateJobObjectW(null(), null()) })?;
        // SAFETY: these arguments create a port that belongs to no file.
        let port = Handle::new(unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1) })?;
        let link = JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey: null_mut(), CompletionPort: port.raw() };
        // SAFETY: the pointer and the size describe `link`.
        check(unsafe {
            SetInformationJobObject(
                handle.raw(),
                JobObjectAssociateCompletionPortInformation,
                (&raw const link).cast(),
                size_of_val(&link) as u32,
            )
        })?;
        Ok(Job { handle, port })
    }

    pub fn add(&self, process: HANDLE) -> io::Result<()> {
        // SAFETY: the caller passes an open process handle.
        check(unsafe { AssignProcessToJobObject(self.handle.raw(), process) })
    }

    /// Whether `process` belongs to this job, and not to a stranger that reused its id.
    pub fn contains(&self, process: HANDLE) -> bool {
        let mut inside = 0;
        // SAFETY: `inside` is a valid out-pointer.
        unsafe { IsProcessInJob(process, self.handle.raw(), &mut inside) != 0 && inside != 0 }
    }

    pub fn kill(&self) -> io::Result<()> {
        // SAFETY: the job handle is open.
        check(unsafe { TerminateJobObject(self.handle.raw(), 1) })
    }

    pub fn accounting(&self) -> io::Result<JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION> {
        // SAFETY: the class fills exactly this structure.
        unsafe { self.query(JobObjectBasicAndIoAccountingInformation) }
    }

    /// Largest amount of memory the job had committed at one time.
    pub fn peak_commit(&self) -> io::Result<u64> {
        // SAFETY: the class fills exactly this structure.
        let limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { self.query(JobObjectExtendedLimitInformation) }?;
        Ok(limits.PeakJobMemoryUsed as u64)
    }

    /// # Safety
    /// `T` must be the plain structure that `class` fills.
    unsafe fn query<T: Default>(&self, class: JOBOBJECTINFOCLASS) -> io::Result<T> {
        let mut v = T::default();
        // SAFETY: the pointer and the size describe `v`.
        check(unsafe {
            QueryInformationJobObject(self.handle.raw(), class, (&raw mut v).cast(), size_of::<T>() as u32, null_mut())
        })?;
        Ok(v)
    }
}
