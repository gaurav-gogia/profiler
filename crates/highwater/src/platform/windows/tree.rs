//! Every process of the job, with an open handle as long as it runs.
//!
//! The job itself reports CPU time in steps of 15.6 ms and no working sets. Handles give
//! both precisely, and they stay readable after the process has exited.
use super::clock::process_cycles;
use super::handle::Handle;
use super::job::Job;
use super::monotonic_ns;
use super::processes::{Origin, Recorder};
use std::collections::HashMap;
use std::io;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::IO::{GetQueuedCompletionStatus, PostQueuedCompletionStatus};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemServices::{
    JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS, JOB_OBJECT_MSG_EXIT_PROCESS, JOB_OBJECT_MSG_NEW_PROCESS,
};
use windows_sys::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    THREAD_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};

/// Completion key of our own message. The job uses 0.
const STOP: usize = 1;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// Exported since Windows Vista, but not documented.
    fn NtGetNextThread(
        process: HANDLE,
        last: HANDLE,
        access: u32,
        attributes: u32,
        flags: u32,
        next: *mut HANDLE,
    ) -> i32;
}

#[derive(Default)]
pub struct Tree {
    pub live: HashMap<u32, Handle>,
    /// Processes that were tracked, including those that have ended.
    pub seen: u32,
    pub ended_cycles: u64,
    /// Largest peak working set of a process that has ended.
    pub ended_peak: u64,
    /// Only set to record single processes.
    pub recorder: Option<Recorder>,
}

impl Tree {
    fn end(&mut self, pid: u32, process: &Handle) {
        if let Some(recorder) = &mut self.recorder {
            recorder.end(pid, process.raw(), monotonic_ns());
        }
        self.ended_cycles += process_cycles(process.raw());
        let peak = memory(process.raw()).map_or(0, |m| m.PeakWorkingSetSize as u64);
        self.ended_peak = self.ended_peak.max(peak);
    }

    /// Records what processes that are still running have used so far, and stops recording.
    pub fn take_recorder(&mut self) -> Option<Recorder> {
        let mut recorder = self.recorder.take()?;
        for (pid, process) in &self.live {
            recorder.end(*pid, process.raw(), monotonic_ns());
        }
        Some(recorder)
    }

    pub fn cycles(&self) -> u64 {
        self.ended_cycles + self.live.values().map(|p| process_cycles(p.raw())).sum::<u64>()
    }

    pub fn peak_working_set(&self) -> u64 {
        let live = self.live.values().filter_map(|p| memory(p.raw())).map(|m| m.PeakWorkingSetSize as u64);
        live.max().unwrap_or(0).max(self.ended_peak)
    }

    pub fn threads(&self) -> u32 {
        self.live.values().map(|p| threads(p.raw())).sum()
    }
}

pub fn memory(process: HANDLE) -> Option<PROCESS_MEMORY_COUNTERS> {
    let mut m = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: the pointer and the size describe `m`.
    let ok = unsafe { GetProcessMemoryInfo(process, &mut m, size_of::<PROCESS_MEMORY_COUNTERS>() as u32) };
    (ok != 0).then_some(m)
}

/// Costs about 3 us per thread. The documented ways list every thread of the machine.
fn threads(process: HANDLE) -> u32 {
    let (mut last, mut count) = (null_mut(), 0);
    loop {
        let mut next = null_mut();
        // SAFETY: `last` is null or a thread handle from the previous round, closed only afterwards.
        let status = unsafe {
            let status = NtGetNextThread(process, last, THREAD_QUERY_LIMITED_INFORMATION, 0, 0, &mut next);
            if !last.is_null() {
                CloseHandle(last);
            }
            status
        };
        if status != 0 {
            return count;
        }
        count += 1;
        last = next;
    }
}

/// Follows the job on a thread of its own.
pub struct Watcher {
    tree: Arc<Mutex<Tree>>,
    thread: Option<JoinHandle<()>>,
}

pub fn lock(tree: &Mutex<Tree>) -> MutexGuard<'_, Tree> {
    // The tree is consistent between any two statements, even after a panic elsewhere.
    tree.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Watcher {
    pub fn start(job: Arc<Job>, processes: bool) -> io::Result<Watcher> {
        let recorder = processes.then(Recorder::default);
        let tree = Arc::new(Mutex::new(Tree { recorder, ..Tree::default() }));
        let shared = tree.clone();
        let thread = std::thread::Builder::new().name("job-watcher".into()).spawn(move || watch(&job, &shared))?;
        Ok(Watcher { tree, thread: Some(thread) })
    }

    pub fn tree(&self) -> Arc<Mutex<Tree>> {
        self.tree.clone()
    }

    /// Processes every message that has arrived so far, then ends the thread.
    pub fn stop(&mut self, job: &Job) {
        if let Some(thread) = self.thread.take() {
            // SAFETY: the port is open, and a null pointer is never dereferenced.
            let posted = unsafe { PostQueuedCompletionStatus(job.port.raw(), 0, STOP, std::ptr::null()) };
            if posted != 0 {
                let _ = thread.join(); // a panic leaves processes untracked, which `finish` detects
            }
        }
    }
}

fn watch(job: &Job, tree: &Mutex<Tree>) {
    let recording = lock(tree).recorder.is_some();
    loop {
        let (mut message, mut key, mut detail) = (0, 0, null_mut());
        // SAFETY: all out-pointers are valid. The job passes a process id instead of a pointer.
        let ok = unsafe { GetQueuedCompletionStatus(job.port.raw(), &mut message, &mut key, &mut detail, INFINITE) };
        if ok == 0 || key == STOP {
            return;
        }
        let pid = detail as usize as u32;
        match message {
            JOB_OBJECT_MSG_NEW_PROCESS => {
                let at_ns = monotonic_ns();
                if let Some(process) = open(pid).filter(|p| job.contains(p.raw())) {
                    let origin = recording.then(|| Origin::of(process.raw()));
                    let mut tree = lock(tree);
                    if let Some((recorder, origin)) = tree.recorder.as_mut().zip(origin) {
                        recorder.begin(pid, origin, at_ns);
                    }
                    tree.seen += 1;
                    tree.live.insert(pid, process);
                }
            }
            JOB_OBJECT_MSG_EXIT_PROCESS | JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS => {
                let raw = lock(tree).live.get(&pid).map(Handle::raw);
                if let Some(raw) = raw {
                    // The message can arrive while the last thread is still ending. Only this
                    // thread closes the handle, so it stays valid without the lock.
                    // SAFETY: see above.
                    unsafe { WaitForSingleObject(raw, 1000) };
                    let mut tree = lock(tree);
                    if let Some(process) = tree.live.remove(&pid) {
                        tree.end(pid, &process);
                    }
                }
            }
            _ => {}
        }
    }
}

fn open(pid: u32) -> Option<Handle> {
    // SAFETY: no preconditions. The caller checks that the process belongs to the job.
    let open = |access| Handle::new(unsafe { OpenProcess(access | PROCESS_SYNCHRONIZE, 0, pid) }).ok();
    // Threads can be counted only with the first, which protected processes refuse.
    open(PROCESS_QUERY_INFORMATION).or_else(|| open(PROCESS_QUERY_LIMITED_INFORMATION))
}
