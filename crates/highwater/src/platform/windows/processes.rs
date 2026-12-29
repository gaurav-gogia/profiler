//! What every single process of the job used.
use super::clock::{coarse_cpu_ns, cycles_are_time, cycles_to_ns, process_cycles};
use super::tree::memory;
use crate::metrics::Quality;
use crate::platform::processes::MAX_PROCESSES;
use crate::platform::{ProcessList, ProcessUsage};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::{
    GetProcessIoCounters, IO_COUNTERS, PROCESS_NAME_WIN32, QueryFullProcessImageNameW,
};

/// `ProcessBasicInformation`.
const BASIC_INFORMATION: i32 = 0;
/// Longest path that Windows supports.
const MAX_PATH_UNITS: usize = 1 << 15;

/// `PROCESS_BASIC_INFORMATION`.
#[repr(C)]
struct BasicInformation {
    exit_status: i32,
    peb: *mut c_void,
    affinity: usize,
    priority: i32,
    pid: usize,
    parent: usize,
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// The documented way to find a parent lists every process of the machine.
    fn NtQueryInformationProcess(
        process: HANDLE,
        class: i32,
        information: *mut c_void,
        length: u32,
        written: *mut u32,
    ) -> i32;
}

fn parent(process: HANDLE) -> Option<u32> {
    // SAFETY: every field of the structure may be zero.
    let mut info: BasicInformation = unsafe { std::mem::zeroed() };
    let size = size_of::<BasicInformation>() as u32;
    // SAFETY: the class matches the type of `info`, and `size` is its size.
    let status =
        unsafe { NtQueryInformationProcess(process, BASIC_INFORMATION, (&raw mut info).cast(), size, null_mut()) };
    (status >= 0).then_some(info.parent as u32)
}

/// File name of the program, or an empty text.
fn name(process: HANDLE) -> String {
    let mut path = vec![0u16; MAX_PATH_UNITS];
    let mut len = path.len() as u32;
    // SAFETY: `len` is the size of `path`.
    let ok = unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len) };
    let path = if ok != 0 { &path[..len as usize] } else { &[] };
    let file = path.rsplit(|c| *c == u16::from(b'\\')).next().unwrap_or(path);
    String::from_utf16_lossy(file)
}

/// Bytes read and written by the process itself.
fn io(process: HANDLE) -> Option<(u64, u64)> {
    let mut io = IO_COUNTERS::default();
    // SAFETY: `io` is a valid out-pointer.
    let ok = unsafe { GetProcessIoCounters(process, &mut io) };
    (ok != 0).then_some((io.ReadTransferCount, io.WriteTransferCount))
}

/// What is known about a process when it starts.
pub struct Origin {
    name: String,
    parent: Option<u32>,
}

impl Origin {
    pub fn of(process: HANDLE) -> Origin {
        Origin { name: name(process), parent: parent(process) }
    }
}

#[derive(Default)]
pub struct Recorder {
    list: Vec<ProcessUsage>,
    /// Position in the list by pid.
    running: HashMap<u32, usize>,
}

impl Recorder {
    pub fn begin(&mut self, pid: u32, origin: Origin, at_ns: u64) {
        if self.list.len() == MAX_PROCESSES {
            return;
        }
        // A parent has started before its child and cannot have ended before it.
        let parent = origin.parent.and_then(|p| self.running.get(&p).copied());
        self.running.insert(pid, self.list.len());
        self.list.push(ProcessUsage {
            pid,
            parent,
            name: origin.name,
            first_ns: at_ns,
            last_ns: at_ns,
            cpu_ns: None,
            rss_peak: None,
            read_bytes: None,
            written_bytes: None,
        });
    }

    /// Reads the counters for the last time. The process may still be running.
    pub fn end(&mut self, pid: u32, process: HANDLE, at_ns: u64) {
        let Some(at) = self.running.remove(&pid) else { return };
        let io = io(process);
        let p = &mut self.list[at];
        p.last_ns = at_ns;
        p.cpu_ns = cycles_to_ns(process_cycles(process)).or_else(|| coarse_cpu_ns(process));
        p.rss_peak = memory(process).map(|m| m.PeakWorkingSetSize as u64);
        p.read_bytes = io.map(|io| io.0);
        p.written_bytes = io.map(|io| io.1);
    }

    /// `total` is the number of processes that the job has counted.
    pub fn finish(self, total: u32, main: u32, exit_ns: u64) -> ProcessList {
        let quality = if cycles_are_time() { Quality::Exact } else { Quality::Estimated };
        let unlisted = u64::from(total).saturating_sub(self.list.len() as u64);
        let mut list = self.list;
        if let Some(p) = list.iter_mut().find(|p| p.pid == main) {
            p.last_ns = exit_ns;
        }
        ProcessList::new(quality, list, unlisted, Some(main))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    #[test]
    fn this_process_can_be_described() {
        // SAFETY: returns a pseudo handle, always valid.
        let me = unsafe { GetCurrentProcess() };
        let origin = Origin::of(me);
        let program = std::env::current_exe().unwrap();
        assert_eq!(origin.name, program.file_name().unwrap().to_string_lossy());
        assert!(origin.parent.is_some_and(|p| p != 0 && p != std::process::id()));

        let mut recorder = Recorder::default();
        recorder.begin(1, Origin { name: "parent".into(), parent: Some(99) }, 5);
        recorder.begin(std::process::id(), Origin { parent: Some(1), ..origin }, 7);
        recorder.end(std::process::id(), me, 8);
        let list = recorder.finish(5, 1, 9);
        assert_eq!((list.processes.len(), list.unlisted), (2, 3));
        assert_eq!((list.processes[0].parent, list.processes[0].cpu_ns), (None, None));
        let child = &list.processes[1];
        assert_eq!((child.parent, child.first_ns, child.last_ns), (Some(0), 7, 8));
        assert!(child.rss_peak.is_some_and(|b| b > 100_000) && child.read_bytes.is_some());
    }
}
