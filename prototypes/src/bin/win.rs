//! Phase 5 experiments W1-W5 (throwaway).
#[cfg(windows)]
mod w {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use windows_sys::Wdk::System::SystemInformation::*;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::IO::*;
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Performance::*;
    use windows_sys::Win32::System::ProcessStatus::*;
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::System::WindowsProgramming::{QueryProcessCycleTime, SYSTEM_PROCESS_INFORMATION};

    fn now() -> u64 {
        unsafe {
            let (mut c, mut f) = (0, 0);
            QueryPerformanceCounter(&mut c);
            QueryPerformanceFrequency(&mut f);
            (c as u128 * 1_000_000_000 / f as u128) as u64
        }
    }
    fn ft(f: FILETIME) -> u64 {
        ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) * 100
    }
    fn ptimes(h: HANDLE) -> u64 {
        unsafe {
            let (mut a, mut b, mut k, mut u) = zeroed();
            assert!(GetProcessTimes(h, &mut a, &mut b, &mut k, &mut u) != 0);
            ft(k) + ft(u)
        }
    }
    fn cycles(h: HANDLE) -> u64 {
        let mut c = 0;
        unsafe { QueryProcessCycleTime(h, &mut c) };
        c
    }
    fn query<T>(job: HANDLE, class: i32) -> Option<T> {
        unsafe {
            let mut v: T = zeroed();
            (QueryInformationJobObject(job, class, (&raw mut v).cast(), size_of::<T>() as u32, null_mut()) != 0)
                .then_some(v)
        }
    }
    fn job_cpu(job: HANDLE) -> u64 {
        let i: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = query(job, JobObjectBasicAccountingInformation).unwrap();
        (i.TotalKernelTime + i.TotalUserTime) as u64 * 100
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MemUsage {
        job: u64,
        peak: u64,
    }

    /// Starts this program with `args` inside a new job.
    fn launch(args: &str, port: HANDLE) -> (HANDLE, PROCESS_INFORMATION) {
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if !port.is_null() {
                let a = JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey: null_mut(), CompletionPort: port };
                let n = size_of_val(&a) as u32;
                assert!(SetInformationJobObject(job, JobObjectAssociateCompletionPortInformation, (&raw const a).cast(), n) != 0);
            }
            let mut size = 0;
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
            let mut buf = vec![0u64; size / 8 + 1];
            let list: LPPROC_THREAD_ATTRIBUTE_LIST = buf.as_mut_ptr().cast();
            assert!(InitializeProcThreadAttributeList(list, 1, 0, &mut size) != 0);
            let jobs = [job];
            let r = UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_JOB_LIST as usize, jobs.as_ptr().cast(), 8, null_mut(), null());
            assert!(r != 0);
            let mut si: STARTUPINFOEXW = zeroed();
            si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            si.lpAttributeList = list;
            let exe = std::env::current_exe().unwrap();
            let mut cmd: Vec<u16> = format!("\"{}\" {args}\0", exe.display()).encode_utf16().collect();
            let mut pi = zeroed();
            let ok = CreateProcessW(null(), cmd.as_mut_ptr(), null(), null(), 0, EXTENDED_STARTUPINFO_PRESENT, null(), null(), (&raw const si).cast(), &mut pi);
            assert!(ok != 0, "{}", std::io::Error::last_os_error());
            DeleteProcThreadAttributeList(list);
            (job, pi)
        }
    }

    fn quant(mut v: Vec<u64>, unit: f64) -> String {
        v.sort();
        let q = |p: f64| v[((v.len() - 1) as f64 * p) as usize] as f64 / unit;
        format!("n {} min {:.1} p50 {:.1} p99 {:.1} max {:.1}", v.len(), q(0.0), q(0.5), q(0.99), q(1.0))
    }
    fn time<R>(name: &str, n: usize, mut f: impl FnMut() -> R) {
        let v = (0..n).map(|_| { let t = now(); std::hint::black_box(f()); now() - t }).collect();
        println!("  {name:<44} us: {}", quant(v, 1e3));
    }
    fn own_thread_ns() -> u64 {
        unsafe {
            let (mut a, mut b, mut k, mut u) = zeroed();
            GetThreadTimes(GetCurrentThread(), &mut a, &mut b, &mut k, &mut u);
            ft(k) + ft(u)
        }
    }
    fn burn(ms: u64) {
        let end = own_thread_ns() + ms * 1_000_000;
        while own_thread_ns() < end { for i in 0..20_000u64 { std::hint::black_box(i); } }
    }

    fn w1() {
        println!("W1 CPU time granularity");
        let (job, pi) = launch("burn 1500", null_mut());
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (mut steps_j, mut steps_c, mut gaps) = (vec![], vec![], vec![]);
        let (mut lj, mut lc, mut lt) = (job_cpu(job), cycles(pi.hProcess), now());
        let end = now() + 1_000_000_000;
        while now() < end {
            let (j, c) = (job_cpu(job), cycles(pi.hProcess));
            if j != lj { let t = now(); steps_j.push(j - lj); gaps.push(t - lt); lj = j; lt = t; }
            if c != lc { steps_c.push(c - lc); lc = c; }
        }
        println!("  job time step, us: {}", quant(steps_j, 1e3));
        println!("  wall between steps, us: {}", quant(gaps, 1e3));
        println!("  process cycle steps, kcycles: {}", quant(steps_c, 1e3));
        unsafe { WaitForSingleObject(pi.hProcess, INFINITE) };
        println!("  end: job {:.3} ms, process {:.3} ms", job_cpu(job) as f64 / 1e6, ptimes(pi.hProcess) as f64 / 1e6);
    }

    fn w2() {
        println!("W2 counters after exit; expected 64 MiB touched, 3000000 B written, one child writing 1000000 B");
        let (job, pi) = launch("payload", null_mut());
        unsafe {
            WaitForSingleObject(pi.hProcess, INFINITE);
            let mut m: PROCESS_MEMORY_COUNTERS = zeroed();
            let ok = GetProcessMemoryInfo(pi.hProcess, &mut m, size_of_val(&m) as u32);
            let mut io = zeroed::<IO_COUNTERS>();
            let ok2 = GetProcessIoCounters(pi.hProcess, &mut io);
            println!("  process: mem ok {ok} peak ws {:.1} MiB peak commit {:.1} MiB; io ok {ok2} write {}", m.PeakWorkingSetSize as f64 / 1048576.0, m.PeakPagefileUsage as f64 / 1048576.0, io.WriteTransferCount);
            println!("  process: cpu {:.3} ms cycles {}", ptimes(pi.hProcess) as f64 / 1e6, cycles(pi.hProcess));
        }
        let b: JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION = query(job, JobObjectBasicAndIoAccountingInformation).unwrap();
        let e: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = query(job, JobObjectExtendedLimitInformation).unwrap();
        println!("  job: write {} ops {}, processes {}, faults {}, peak job commit {:.1} MiB", b.IoInfo.WriteTransferCount, b.IoInfo.WriteOperationCount, b.BasicInfo.TotalProcesses, b.BasicInfo.TotalPageFaultCount, e.PeakJobMemoryUsed as f64 / 1048576.0);
        println!("  job class 28: {:?}", query::<MemUsage>(job, 28).map(|m| (m.job, m.peak)));
    }

    fn w3() {
        println!("W3 cost of reads, {} own children in the job", 20);
        let (job, _pi) = launch("fan 20 sleep 6000", null_mut());
        std::thread::sleep(std::time::Duration::from_millis(800));
        time("job basic accounting", 2000, || job_cpu(job));
        time("job basic + io accounting", 2000, || query::<JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION>(job, JobObjectBasicAndIoAccountingInformation).is_some());
        time("job memory usage (class 28)", 2000, || query::<MemUsage>(job, 28).is_some());
        #[repr(C)]
        struct Ids { assigned: u32, listed: u32, ids: [usize; 1024] }
        time("job process id list", 1000, || query::<Ids>(job, JobObjectBasicProcessIdList).map(|i| i.listed));
        let ids: Ids = query(job, JobObjectBasicProcessIdList).unwrap();
        println!("  processes listed: {}", ids.listed);
        let _ = ids.assigned;
        let hs: Vec<HANDLE> = ids.ids[..ids.listed as usize].iter().map(|p| unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, *p as u32) }).collect();
        assert!(hs.iter().all(|h| !h.is_null()));
        time("OpenProcess + close, one", 500, || unsafe { CloseHandle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, ids.ids[0] as u32)) });
        time("memory info, all processes", 1000, || hs.iter().map(|h| unsafe { let mut m: PROCESS_MEMORY_COUNTERS = zeroed(); GetProcessMemoryInfo(*h, &mut m, size_of_val(&m) as u32); m.WorkingSetSize }).sum::<usize>());
        time("cycle time, all processes", 1000, || hs.iter().map(|h| cycles(*h)).sum::<u64>());
        time("toolhelp process snapshot, whole machine", 20, || unsafe {
            let s = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            let mut e: PROCESSENTRY32W = zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let (mut n, mut ok) = (0, Process32FirstW(s, &mut e));
            while ok != 0 { n += e.cntThreads; ok = Process32NextW(s, &mut e); }
            CloseHandle(s);
            n
        });
        let mut buf = vec![0u64; 1 << 19];
        let mut total = (0, 0);
        time("NtQuerySystemInformation, whole machine", 50, || unsafe {
            let mut len = 0;
            let r = NtQuerySystemInformation(SystemProcessInformation, buf.as_mut_ptr().cast::<c_void>(), (buf.len() * 8) as u32, &mut len);
            assert!(r >= 0, "{r:x}");
            let mut p = buf.as_ptr().cast::<u8>();
            total = (0, 0);
            loop {
                let i = &*p.cast::<SYSTEM_PROCESS_INFORMATION>();
                total = (total.0 + 1, total.1 + i.NumberOfThreads);
                if i.NextEntryOffset == 0 { break; }
                p = p.add(i.NextEntryOffset as usize);
            }
        });
        println!("  machine: {} processes, {} threads", total.0, total.1);
        unsafe { TerminateJobObject(job, 1) };
    }

    fn w4() {
        println!("W4 high-resolution timer, lateness in us, 2 s each");
        for ms in [1u64, 5, 10] {
            unsafe {
                let t = CreateWaitableTimerExW(null(), null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS);
                assert!(!t.is_null(), "{}", std::io::Error::last_os_error());
                let step = ms * 1_000_000;
                let first = now() + step;
                let (mut i, mut late, mut missed) = (0u64, vec![], 0);
                let cpu = own_thread_ns();
                let n = 2000 / ms;
                while i < n {
                    let deadline = first + i * step;
                    let left = deadline.saturating_sub(now());
                    if left > 0 {
                        let due = -((left / 100).max(1) as i64);
                        SetWaitableTimer(t, &due, 0, None, null(), 0);
                        WaitForSingleObject(t, INFINITE);
                    }
                    let at = now();
                    late.push(at.saturating_sub(deadline));
                    let next = (at.saturating_sub(first)) / step + 1;
                    missed += next.saturating_sub(i + 1);
                    i = next.max(i + 1);
                }
                println!("  {ms:>2} ms: {} missed {missed} thread cpu {:.1} ms", quant(late, 1e3), (own_thread_ns() - cpu) as f64 / 1e6);
                CloseHandle(t);
            }
        }
    }

    fn w5() {
        println!("W5 opening processes from job notifications; 200 children that exit at once, 1 MiB each");
        unsafe {
            let port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1);
            let (job, pi) = launch("fan 200 touch 1", port);
            let (mut new, mut opened, mut exits, mut errors, mut peak) = (0, vec![], 0, vec![], 0);
            loop {
                let (mut msg, mut key, mut ov) = (0u32, 0usize, null_mut());
                if GetQueuedCompletionStatus(port, &mut msg, &mut key, &mut ov, 5000) == 0 { println!("  port timeout"); break; }
                match msg {
                    6 => {
                        new += 1;
                        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, ov as usize as u32);
                        if h.is_null() { errors.push(GetLastError()) } else { opened.push(h) }
                    }
                    7 | 8 => exits += 1,
                    4 => break,
                    m => println!("  message {m}"),
                }
            }
            let cpu: u64 = opened.iter().map(|h| ptimes(*h)).sum();
            for h in &opened { let mut m: PROCESS_MEMORY_COUNTERS = zeroed(); GetProcessMemoryInfo(*h, &mut m, size_of_val(&m) as u32); peak = peak.max(m.PeakWorkingSetSize); }
            errors.dedup();
            println!("  new {new} opened {} exits {exits} errors {errors:?}; largest peak {:.1} MiB", opened.len(), peak as f64 / 1048576.0);
            println!("  sum of process CPU {:.3} ms, job CPU {:.3} ms", cpu as f64 / 1e6, job_cpu(job) as f64 / 1e6);
            CloseHandle(pi.hProcess);
        }
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtGetNextThread(p: HANDLE, t: HANDLE, access: u32, attr: u32, flags: u32, new: *mut HANDLE) -> i32;
    }

    /// Time stamp counter rate in Hz against the performance counter.
    fn tsc_hz(ms: u64) -> f64 {
        let rd = || unsafe { std::arch::x86_64::_rdtsc() };
        let (t0, c0) = (now(), rd());
        std::thread::sleep(std::time::Duration::from_millis(ms));
        let (t1, c1) = (now(), rd());
        (c1 - c0) as f64 * 1e9 / (t1 - t0) as f64
    }

    fn w6() {
        println!("W6 cycles as CPU time");
        for ms in [5, 20, 100, 200] { println!("  tsc rate over {ms:>3} ms: {:.6} GHz", tsc_hz(ms) / 1e9); }
        let hz = tsc_hz(200);
        // One thread that never blocks: its CPU time cannot exceed wall time and nearly
        // equals it when nothing preempts it, so the best of several tries is the truth.
        for _ in 0..5 {
            let (mut c0, mut c1) = (0, 0);
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
            let me = unsafe { GetCurrentProcess() };
            let k0 = ptimes(me);
            unsafe { QueryProcessCycleTime(me, &mut c0) };
            let t0 = now();
            while now() - t0 < 300_000_000 {}
            let wall = now() - t0;
            unsafe { QueryProcessCycleTime(me, &mut c1) };
            println!("  wall {:.3} ms, cycles {:.3} ms ({:+.3} %), tick accounting {:.3} ms", wall as f64 / 1e6, (c1 - c0) as f64 * 1e3 / hz, ((c1 - c0) as f64 * 1e9 / hz / wall as f64 - 1.0) * 100.0, (ptimes(me) - k0) as f64 / 1e6);
        }
        let (job, pi) = launch("threads 30 3000", null_mut());
        std::thread::sleep(std::time::Duration::from_millis(500));
        let h = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, 0, pi.dwProcessId) };
        let count = |h: HANDLE| unsafe {
            let (mut t, mut n) = (null_mut(), 0);
            loop {
                let mut next = null_mut();
                let r = NtGetNextThread(h, t, THREAD_QUERY_LIMITED_INFORMATION, 0, 0, &mut next);
                if !t.is_null() { CloseHandle(t); }
                if r != 0 { break; }
                n += 1;
                t = next;
            }
            n
        };
        println!("  NtGetNextThread counts {} threads (30 + main + loader pool)", count(h));
        time("NtGetNextThread, 31+ threads", 500, || count(h));
        unsafe { TerminateJobObject(job, 1) };
    }

    pub fn main() {
        let a: Vec<String> = std::env::args().skip(1).collect();
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        let me = || std::process::Command::new(std::env::current_exe().unwrap());
        let write = |n: usize| { use std::io::Write; std::fs::File::create("NUL").unwrap().write_all(&vec![0u8; n]).unwrap() };
        match a[..] {
            ["burn", ms] => burn(ms.parse().unwrap()),
            ["threads", n, ms] => {
                let ms: u64 = ms.parse().unwrap();
                let t: Vec<_> = (0..n.parse().unwrap()).map(|_| std::thread::spawn(move || std::thread::sleep(std::time::Duration::from_millis(ms)))).collect();
                t.into_iter().for_each(|t| t.join().unwrap());
            }
            ["6"] => w6(),
            ["sleep", ms] => std::thread::sleep(std::time::Duration::from_millis(ms.parse().unwrap())),
            ["write", n] => write(n.parse().unwrap()),
            ["touch", mib] => { let mut v = vec![0u8; mib.parse::<usize>().unwrap() << 20]; v.iter_mut().step_by(4096).for_each(|b| *b = 1); std::hint::black_box(v); }
            ["payload"] => {
                let mut v = vec![0u8; 64 << 20];
                v.iter_mut().step_by(4096).for_each(|b| *b = 1);
                std::hint::black_box(&v);
                write(3_000_000);
                me().args(["write", "1000000"]).status().unwrap();
            }
            ["fan", n, ref rest @ ..] => {
                let c: Vec<_> = (0..n.parse().unwrap()).map(|_| me().args(rest).spawn().unwrap()).collect();
                c.into_iter().for_each(|mut c| { c.wait().unwrap(); });
            }
            _ => { w1(); w2(); w3(); w4(); w5(); }
        }
    }
}

fn main() {
    #[cfg(windows)]
    w::main();
}
