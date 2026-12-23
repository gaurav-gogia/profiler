//! Throwaway Phase 1 experiments (E1-E5). Not production code: it panics freely.
use std::ffi::CString;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Marks the arguments of a process that `systemd-run` started again.
const REEXEC: &str = "--reexec";

fn reexecuted() -> bool {
    std::env::args().any(|a| a == REEXEC)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r: Vec<&str> = a[1..].iter().map(|s| s.as_str()).filter(|s| *s != REEXEC).collect();
    match r.as_slice() {
        ["work", rest @ ..] => work(rest),
        ["shim", procs, rest @ ..] => shim(procs, rest),
        ["e1"] => e1(),
        ["e2"] => e2(),
        ["e3", secs] => e3(secs.parse().unwrap()),
        ["e4"] => e4(),
        ["e5", reps] => e5(reps.parse().unwrap(), None),
        ["e5", reps, w, r] => e5(reps.parse().unwrap(), Some((w.parse().unwrap(), r.parse().unwrap()))),
        ["e5helper"] => e5helper(),
        _ => panic!("unknown args {r:?}"),
    }
}

// ---------- small helpers ----------

fn clock(id: i32) -> u64 {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::clock_gettime(id, &mut t) }, 0);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}
fn now() -> u64 {
    clock(libc::CLOCK_MONOTONIC)
}
fn pct(sorted: &[u64], p: f64) -> u64 {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}
fn field(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|l| {
            let mut it = l.split_whitespace();
            (it.next()?.trim_end_matches(':') == key).then(|| it.next().unwrap().parse().unwrap())
        })
        .unwrap_or_else(|| panic!("no {key}"))
}
fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.as_ref().display()))
}
/// One read() call, so the number of bytes we add to our own rchar is known.
fn read_once(path: &str, buf: &mut [u8]) -> usize {
    let c = CString::new(path).unwrap();
    unsafe {
        let fd = libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
        assert!(fd >= 0);
        let n = libc::read(fd, buf.as_mut_ptr().cast(), buf.len());
        libc::close(fd);
        n as usize
    }
}

// ---------- ground-truth workloads ----------

fn burn(ns: u64) {
    let t = clock(libc::CLOCK_THREAD_CPUTIME_ID);
    while clock(libc::CLOCK_THREAD_CPUTIME_ID) - t < ns {
        for i in 0..2000u64 {
            std::hint::black_box(i);
        }
    }
}
fn write_null(bytes: usize) {
    let fd = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
    let buf = vec![1u8; bytes];
    assert_eq!(unsafe { libc::write(fd, buf.as_ptr().cast(), bytes) }, bytes as isize);
}
fn read_zero(bytes: usize) {
    let fd = unsafe { libc::open(c"/dev/zero".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    let mut buf = vec![0u8; bytes];
    let mut left = bytes;
    while left > 0 {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), left) };
        assert!(n > 0);
        left -= n as usize;
    }
}
fn fork(f: impl FnOnce()) -> i32 {
    let p = unsafe { libc::fork() };
    assert!(p >= 0);
    if p == 0 {
        f();
        unsafe { libc::_exit(0) }
    }
    p
}
fn reap(p: i32) {
    unsafe { libc::waitpid(p, std::ptr::null_mut(), 0) };
}

fn work(a: &[&str]) {
    match a {
        ["nop"] => {}
        ["cpu", secs, threads] => {
            let ns = (secs.parse::<f64>().unwrap() * 1e9) as u64;
            let h: Vec<_> = (0..threads.parse::<u32>().unwrap())
                .map(|_| std::thread::spawn(move || burn(ns)))
                .collect();
            h.into_iter().for_each(|h| h.join().unwrap());
        }
        ["mem", mb] => {
            let mut v = vec![0u8; mb.parse::<usize>().unwrap() << 20];
            v.iter_mut().step_by(4096).for_each(|b| *b = 1);
            std::hint::black_box(&v);
        }
        // IO as the very last thing before exit.
        ["io", w, r] => {
            read_zero(r.parse().unwrap());
            write_null(w.parse().unwrap());
            unsafe { libc::_exit(0) }
        }
        // 3 children x 2 grandchildren, each 100 kB written and 20 ms CPU, all reaped: 900 kB, 180 ms.
        ["tree"] => {
            let k: Vec<_> = (0..3)
                .map(|_| {
                    fork(|| {
                        let g: Vec<_> = (0..2)
                            .map(|_| {
                                fork(|| {
                                    write_null(100_000);
                                    burn(20_000_000)
                                })
                            })
                            .collect();
                        g.into_iter().for_each(reap);
                        write_null(100_000);
                        burn(20_000_000);
                    })
                })
                .collect();
            k.into_iter().for_each(reap);
        }
        // Double fork: 2 orphans outlive us, then write 100 kB and burn 50 ms each.
        ["orphans"] => {
            for _ in 0..2 {
                reap(fork(|| {
                    fork(|| {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        write_null(100_000);
                        burn(50_000_000);
                    });
                }));
            }
        }
        // SIGCHLD ignored: the kernel auto-reaps, so does usage still fold into the parent?
        ["sigign"] => {
            unsafe { libc::signal(libc::SIGCHLD, libc::SIG_IGN) };
            for _ in 0..2 {
                fork(|| {
                    write_null(100_000);
                    burn(50_000_000);
                });
            }
            // waitpid blocks until all children are gone, then fails with ECHILD.
            unsafe { libc::waitpid(-1, std::ptr::null_mut(), 0) };
        }
        ["fixed", kind] => println!("{}", fixed(kind)),
        _ => panic!("work {a:?}"),
    }
}

// ---------- cgroup ----------

struct Cg {
    base: PathBuf,
}
impl Cg {
    fn own() -> PathBuf {
        let s = read("/proc/self/cgroup");
        let p = s.lines().find_map(|l| l.strip_prefix("0::")).unwrap();
        PathBuf::from(format!("/sys/fs/cgroup{p}"))
    }
    /// `extra` arguments are added if this process has to be started again.
    fn acquire(extra: &[String]) -> Cg {
        let base = Self::own();
        if fs::create_dir(base.join("supervisor")).is_err() {
            assert!(!reexecuted(), "scope is not writable: {}", base.display());
            let e = Command::new("systemd-run")
                .args(["--user", "--scope", "-p", "Delegate=yes", "--collect", "--quiet"])
                .arg(std::env::current_exe().unwrap())
                .args(std::env::args().skip(1))
                .args(extra)
                .arg(REEXEC)
                .exec();
            panic!("systemd-run: {e}");
        }
        fs::write(base.join("supervisor/cgroup.procs"), "0").unwrap();
        fs::write(base.join("cgroup.subtree_control"), "+memory +pids").unwrap();
        Cg { base }
    }
    fn run(&self, n: &str) -> PathBuf {
        let p = self.base.join(format!("run-{n}"));
        fs::create_dir(&p).unwrap();
        p
    }
}

// ---------- shim ----------

struct ShimOut {
    line: String,
}
impl ShimOut {
    fn get(&self, k: &str) -> i64 {
        self.line
            .split_whitespace()
            .find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))
            .unwrap_or_else(|| panic!("no {k} in {}", self.line))
            .parse()
            .unwrap()
    }
}

/// Runs `shim` with the go gate on its stdin; its report arrives on stderr.
fn via_shim(cg: &Path, args: &[&str], before_go: impl FnOnce()) -> ShimOut {
    let exe = std::env::current_exe().unwrap();
    let mut c = Command::new(&exe)
        .arg("shim")
        .arg(cg.join("cgroup.procs"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    before_go();
    c.stdin.take().unwrap().write_all(b"g").unwrap();
    let mut s = String::new();
    c.stderr.take().unwrap().read_to_string(&mut s).unwrap();
    assert!(c.wait().unwrap().success(), "shim failed: {s}");
    ShimOut { line: s }
}

fn shim(procs: &str, args: &[&str]) {
    unsafe { assert_eq!(libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1), 0) };
    let cg = fs::OpenOptions::new().write(true).open(procs).unwrap();
    let cgfd = cg.as_raw_fd();
    let mut cmd = Command::new(args[0]);
    cmd.args(&args[1..]).stdin(Stdio::null()).stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(move || {
            if libc::write(cgfd, b"0".as_ptr().cast(), 1) == 1 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
        });
    }
    let mut buf = [0u8; 512];
    let n0 = read_once("/proc/self/io", &mut buf);
    let io0 = String::from_utf8_lossy(&buf[..n0]).into_owned();
    let mut go = [0u8; 1];
    assert_eq!(unsafe { libc::read(0, go.as_mut_ptr().cast(), 1) }, 1);

    let t0 = now();
    let child = cmd.spawn().unwrap();
    let t1 = now();
    let pid = child.id();
    let mut si: libc::siginfo_t = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::waitid(libc::P_PID, pid, &mut si, libc::WEXITED | libc::WNOWAIT) }, 0);
    let t2 = now();

    let (mut cpu_us, mut maxrss, mut reaped) = (0i64, 0i64, 0);
    loop {
        let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
        let mut st = 0;
        if unsafe { libc::wait4(-1, &mut st, 0, &mut ru) } < 0 {
            break; // ECHILD: main process and all orphans are gone
        }
        reaped += 1;
        cpu_us += (ru.ru_utime.tv_sec + ru.ru_stime.tv_sec) * 1_000_000 + ru.ru_utime.tv_usec + ru.ru_stime.tv_usec;
        maxrss = maxrss.max(ru.ru_maxrss);
    }
    let n1 = read_once("/proc/self/io", &mut buf);
    let io1 = String::from_utf8_lossy(&buf[..n1]).into_owned();
    // Our own bytes: the baseline read itself, the go byte, and the "0" the child wrote before exec.
    let r = field(&io1, "rchar") as i64 - field(&io0, "rchar") as i64 - n0 as i64 - 1;
    let w = field(&io1, "wchar") as i64 - field(&io0, "wchar") as i64 - 1;
    let own = field(&read("/proc/self/status"), "VmHWM");
    eprintln!(
        "rchar={r} wchar={w} cpu_us={cpu_us} maxrss_kb={maxrss} shim_hwm_kb={own} reaped={reaped} spawn_us={} wall_us={}",
        (t1 - t0) / 1000,
        (t2 - t0) / 1000
    );
}

// ---------- experiments ----------

fn e1() {
    let start = Cg::own();
    let cg = Cg::acquire(&[]);
    println!("E1 reexec={} cgroup={}", reexecuted(), start.display());
    println!("E1 controllers={:?}", read(cg.base.join("cgroup.subtree_control")).trim());
    let exe = std::env::current_exe().unwrap();
    let exe = exe.to_str().unwrap();
    for (name, args, truth_us) in [("cpu1", ["cpu", "2.0", "1"], 2_000_000), ("cpu4", ["cpu", "0.5", "4"], 2_000_000)] {
        let d = cg.run(name);
        let o = via_shim(&d, &[&[exe, "work"], &args[..]].concat(), || {});
        let c = field(&read(d.join("cpu.stat")), "usage_usec") as i64;
        println!(
            "E1 {name}: truth_us={truth_us} cpu.stat={c} ({:+.3}%) rusage={} ({:+.3}%) pids.peak={}",
            (c - truth_us) as f64 / truth_us as f64 * 100.0,
            o.get("cpu_us"),
            (o.get("cpu_us") - truth_us) as f64 / truth_us as f64 * 100.0,
            read(d.join("pids.peak")).trim()
        );
        fs::remove_dir(&d).unwrap();
    }
    let d = cg.run("mem");
    let o = via_shim(&d, &[exe, "work", "mem", "200"], || {});
    let peak: u64 = read(d.join("memory.peak")).trim().parse().unwrap();
    println!("E1 mem: touched_kb={} memory.peak_kb={} ru_maxrss_kb={}", 200 << 10, peak >> 10, o.get("maxrss_kb"));
    fs::remove_dir(&d).unwrap();
}

fn e2() {
    let cg = Cg::acquire(&[]);
    let exe = std::env::current_exe().unwrap();
    let exe = exe.to_str().unwrap();
    let run = |name: &str, args: &[&str]| {
        let d = cg.run(name);
        let o = via_shim(&d, &[&[exe, "work"], args].concat(), || {});
        let c = field(&read(d.join("cpu.stat")), "usage_usec") as i64;
        fs::remove_dir(&d).unwrap();
        (o, c)
    };
    let (nop, _) = run("nop", &["nop"]);
    let base_r = nop.get("rchar");
    println!("E2 loader baseline: rchar={base_r} wchar={} (wchar should be 0)", nop.get("wchar"));
    println!("E2 maxrss floor: nop={} kB, shim VmHWM={} kB", nop.get("maxrss_kb"), nop.get("shim_hwm_kb"));
    for (name, args, w, r) in [
        ("io-at-exit", vec!["io", "1234567", "7654321"], 1_234_567, 7_654_321),
        ("tree", vec!["tree"], 900_000, 0),
        ("orphans", vec!["orphans"], 200_000, 0),
        ("sigign", vec!["sigign"], 200_000, 0),
    ] {
        let (o, c) = run(name, &args);
        println!(
            "E2 {name}: wchar={} (err {}) rchar-baseline={} (err {}) rusage_us={} cpu.stat_us={c} reaped={}",
            o.get("wchar"),
            o.get("wchar") - w,
            o.get("rchar") - base_r,
            o.get("rchar") - base_r - r,
            o.get("cpu_us"),
            o.get("reaped")
        );
    }
}

struct Timer(i32, u64, u64);
impl Timer {
    fn new(iv: u64) -> Timer {
        unsafe {
            let fd = libc::timerfd_create(libc::CLOCK_MONOTONIC, libc::TFD_CLOEXEC);
            let first = now() + iv;
            let ts = |n: u64| libc::timespec { tv_sec: (n / 1_000_000_000) as i64, tv_nsec: (n % 1_000_000_000) as i64 };
            let spec = libc::itimerspec { it_interval: ts(iv), it_value: ts(first) };
            assert_eq!(libc::timerfd_settime(fd, libc::TFD_TIMER_ABSTIME, &spec, std::ptr::null_mut()), 0);
            Timer(fd, first, iv)
        }
    }
    /// Returns (expirations, lateness against the latest deadline in ns).
    fn tick(&mut self) -> (u64, u64) {
        let mut n = 0u64;
        assert_eq!(unsafe { libc::read(self.0, (&raw mut n).cast(), 8) }, 8);
        let t = now();
        self.1 += n * self.2;
        (n, t.saturating_sub(self.1 - self.2))
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}

fn e3(secs: f64) {
    let cores = std::thread::available_parallelism().unwrap().get();
    for loaded in [false, true] {
        let stop = Arc::new(AtomicBool::new(false));
        let hogs: Vec<_> = (0..if loaded { cores } else { 0 })
            .map(|_| {
                let s = stop.clone();
                std::thread::spawn(move || while !s.load(Ordering::Relaxed) { burn(1_000_000) })
            })
            .collect();
        for slack in [50_000u64, 1] {
            for ms in [1u64, 5, 10] {
                unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, slack) };
                let mut t = Timer::new(ms * 1_000_000);
                let n = (secs * 1000.0) as u64 / ms;
                let (mut late, mut missed) = (Vec::with_capacity(n as usize), 0);
                let mut seen = 0;
                while seen < n {
                    let (k, l) = t.tick();
                    seen += k;
                    missed += k - 1;
                    late.push(l);
                }
                late.sort();
                println!(
                    "E3 loaded={loaded} slack_ns={slack} {ms}ms: late_us p50={} p99={} max={} missed={missed}/{n}",
                    pct(&late, 0.5) / 1000,
                    pct(&late, 0.99) / 1000,
                    late.last().unwrap() / 1000
                );
            }
        }
        stop.store(true, Ordering::Relaxed);
        hogs.into_iter().for_each(|h| h.join().unwrap());
    }
}

/// Pre-opened cgroup files, read with pread into one stack buffer.
struct Fast(Vec<fs::File>);
impl Fast {
    fn open(d: &Path) -> Fast {
        Fast(["cpu.stat", "memory.current", "pids.current"].iter().map(|f| fs::File::open(d.join(f)).unwrap()).collect())
    }
    fn sample(&self, buf: &mut [u8]) {
        for f in &self.0 {
            assert!(unsafe { libc::pread(f.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) } > 0);
        }
    }
}
fn slow_open(d: &Path, buf: &mut [u8]) {
    for pid in read(d.join("cgroup.procs")).lines() {
        for f in ["statm", "io"] {
            let c = CString::new(format!("/proc/{pid}/{f}")).unwrap();
            unsafe {
                let fd = libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
                if fd >= 0 {
                    libc::read(fd, buf.as_mut_ptr().cast(), buf.len());
                    libc::close(fd);
                }
            }
        }
    }
}

fn bench(name: &str, n: usize, mut f: impl FnMut()) {
    let c = clock(libc::CLOCK_THREAD_CPUTIME_ID);
    let mut v: Vec<u64> = (0..n)
        .map(|_| {
            let t = now();
            f();
            now() - t
        })
        .collect();
    let cpu = (clock(libc::CLOCK_THREAD_CPUTIME_ID) - c) / n as u64;
    v.sort();
    println!("E4 {name}: us p50={:.1} p99={:.1} cpu_mean={:.1}", pct(&v, 0.5) as f64 / 1e3, pct(&v, 0.99) as f64 / 1e3, cpu as f64 / 1e3);
}

fn e4() {
    let cg = Cg::acquire(&[]);
    let mut buf = [0u8; 4096];
    for n in [1usize, 10, 100] {
        let d = cg.run(&n.to_string());
        let mut kids: Vec<_> = (0..n).map(|_| Command::new("sleep").arg("60").spawn().unwrap()).collect();
        for k in &kids {
            fs::write(d.join("cgroup.procs"), k.id().to_string()).unwrap();
        }
        let fast = Fast::open(&d);
        bench(&format!("fast procs={n}"), 5000, || fast.sample(&mut buf));
        bench(&format!("slow procs={n} (open each time)"), 300, || slow_open(&d, &mut buf));
        let open: Vec<fs::File> = kids
            .iter()
            .flat_map(|k| ["statm", "io"].map(|f| fs::File::open(format!("/proc/{}/{f}", k.id())).unwrap()))
            .collect();
        bench(&format!("slow procs={n} (cached fds)"), 300, || {
            for f in &open {
                unsafe { libc::pread(f.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
            }
        });
        for k in &mut kids {
            k.kill().unwrap();
            k.wait().unwrap();
        }
        fs::remove_dir(&d).unwrap();
    }
}

/// Fixed amount of work (about 100 ms). Returns its own wall time in ns.
fn fixed(kind: &str) -> u64 {
    let t = now();
    if kind == "cpu" {
        let mut x = 1u64;
        for i in 0..80_000_000u64 {
            x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(i));
        }
    } else {
        const LEN: usize = 8 << 20;
        for _ in 0..40 {
            unsafe {
                let p = libc::mmap(std::ptr::null_mut(), LEN, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
                libc::madvise(p, LEN, libc::MADV_NOHUGEPAGE);
                for o in (0..LEN).step_by(4096) {
                    p.cast::<u8>().add(o).write_volatile(1);
                }
                libc::munmap(p, LEN);
            }
        }
    }
    now() - t
}

/// Stays in the original cgroup (started before the systemd-run re-exec) and runs unprofiled workloads.
fn e5helper() {
    let exe = std::env::current_exe().unwrap();
    for l in std::io::stdin().lines() {
        let o = Command::new(&exe).args(["work", "fixed", &l.unwrap()]).stdin(Stdio::null()).output().unwrap();
        std::io::stdout().write_all(&o.stdout).unwrap();
    }
}

struct Sampler(Arc<AtomicBool>, std::thread::JoinHandle<(u64, u64)>);
impl Sampler {
    fn start(d: &Path, slow: bool) -> Sampler {
        let (d, stop) = (d.to_path_buf(), Arc::new(AtomicBool::new(false)));
        let s = stop.clone();
        let h = std::thread::spawn(move || {
            unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, 1) };
            let fast = Fast::open(&d);
            let mut buf = [0u8; 4096];
            let mut t = Timer::new(10_000_000);
            let (mut k, c0) = (0u64, clock(libc::CLOCK_THREAD_CPUTIME_ID));
            while !s.load(Ordering::Relaxed) {
                t.tick();
                fast.sample(&mut buf);
                if slow && k % 5 == 0 {
                    slow_open(&d, &mut buf);
                }
                k += 1;
            }
            (clock(libc::CLOCK_THREAD_CPUTIME_ID) - c0, k)
        });
        Sampler(stop, h)
    }
    fn stop(self) -> (u64, u64) {
        self.0.store(true, Ordering::Relaxed);
        self.1.join().unwrap()
    }
}

/// Interleaved arms, one TSV row per run: kind, rep, arm, wall_ns, sampler_cpu_ns, ticks.
fn e5(reps: usize, helper: Option<(i32, i32)>) {
    let (w, r) = helper.unwrap_or_else(|| {
        let mut f = [[0i32; 2]; 2];
        for p in &mut f {
            assert_eq!(unsafe { libc::pipe(p.as_mut_ptr()) }, 0);
        }
        use std::os::fd::FromRawFd;
        let (i, o) = unsafe { (fs::File::from_raw_fd(f[0][0]), fs::File::from_raw_fd(f[1][1])) };
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.arg("e5helper").stdin(i).stdout(o);
        // The helper must not hold the write end of its own stdin, or it never sees EOF.
        let (w, r) = (f[0][1], f[1][0]);
        unsafe { c.pre_exec(move || { libc::close(w); libc::close(r); Ok(()) }) };
        c.spawn().unwrap();
        (w, r)
    });
    let cg = Cg::acquire(&[w.to_string(), r.to_string()]);
    use std::os::fd::FromRawFd;
    let (mut hw, hr) = unsafe { (fs::File::from_raw_fd(w), fs::File::from_raw_fd(r)) };
    let mut hr = std::io::BufReader::new(hr);
    let exe = std::env::current_exe().unwrap();
    let exe = exe.to_str().unwrap();
    let out = cg.base.join("run-x");
    for rep in 0..reps {
        for kind in ["cpu", "fault"] {
            for j in 0..4 {
                let arm = ["outside", "cgroup", "fast", "full"][(j + rep) % 4];
                let (mut wall, mut cpu, mut ticks) = (String::new(), 0, 0);
                if arm == "outside" {
                    use std::io::BufRead;
                    writeln!(hw, "{kind}").unwrap();
                    hr.read_line(&mut wall).unwrap();
                } else {
                    fs::create_dir(&out).unwrap();
                    let s = (arm != "cgroup").then(|| Sampler::start(&out, arm == "full"));
                    let mut c = Command::new(exe)
                        .args(["shim", out.join("cgroup.procs").to_str().unwrap(), exe, "work", "fixed", kind])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null())
                        .spawn()
                        .unwrap();
                    c.stdin.take().unwrap().write_all(b"g").unwrap();
                    c.stdout.take().unwrap().read_to_string(&mut wall).unwrap();
                    assert!(c.wait().unwrap().success());
                    if let Some(s) = s {
                        (cpu, ticks) = s.stop();
                    }
                    fs::remove_dir(&out).unwrap();
                }
                println!("{kind}\t{rep}\t{arm}\t{}\t{cpu}\t{ticks}", wall.trim());
            }
        }
    }
}
