use std::io;
use std::time::Duration;

const USAGE: &str = "\
usage: hw-workloads <workload>
  cpu <threads> <ms>          burn <ms> of CPU time on each thread, print the ns used
  mem <mib>                   allocate and touch memory
  spike <mib> <ms>            like mem, but hold it for <ms> in the middle of a 300 ms run
  io <write> <read>           write and read bytes in the last instant before exit
  disk <mib> <file>           write a file and force it to storage
  tree <children> <grandchildren>  every process writes 100000 bytes and burns 20 ms
  orphans <n> [linger]        n double-forked processes outlive the main one by about 100 ms
  daemons <n> <ms> [linger]   n orphans run for <ms>, the main process exits at once
                              the process in between lives for <linger> ms before it forks
  sigign <n>                  ignore SIGCHLD, so the kernel reaps the children
  zombies <n>                 exit without reaping n children that burned 50 ms each
  threads <n> <ms>            hold n extra threads for <ms>
  short-lived <n>             n children, one after the other, 100000 bytes written each
  sleep <ms>                  sleep
  nap <ms>                    sleep, then print the ns it really took
  hang                        ignore SIGTERM and SIGINT and never exit
  exit <code>                 exit at once
  signal <n>                  die from signal n
  fds                         print the inherited descriptors and the descriptor limit";

pub fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let number = |s: &str| s.parse::<u64>().unwrap_or_else(|_| usage());
    match args[..] {
        ["cpu", threads, ms] => {
            let ms = number(ms);
            let threads: Vec<_> = (0..number(threads))
                .map(|_| {
                    std::thread::spawn(move || {
                        burn(ms);
                        thread_cpu_ns()
                    })
                })
                .collect();
            let used: u64 = threads.into_iter().map(|t| t.join().expect("burn does not panic")).sum();
            println!("{used}");
        }
        ["mem", mib] => drop(touch(number(mib))),
        ["spike", mib, ms] => {
            sleep(150);
            let held = touch(number(mib));
            sleep(number(ms));
            drop(held);
            sleep(150);
        }
        ["io", write, read] => {
            read_zero(number(read) as usize);
            write_null(number(write) as usize);
            exit_now(0);
        }
        ["disk", mib, path] => {
            let mut file = std::fs::File::create(path).expect("the file can be created");
            io::Write::write_all(&mut file, &touch(number(mib))).expect("the file can be written");
            file.sync_all().expect("the file can be synced");
        }
        ["tree", children, grandchildren] => {
            let grandchildren = number(grandchildren);
            let unit = || {
                write_null(100_000);
                burn(20);
            };
            let children: Vec<_> = (0..number(children))
                .map(|_| {
                    fork(|| {
                        let own: Vec<_> = (0..grandchildren).map(|_| fork(unit)).collect();
                        own.into_iter().for_each(reap);
                        unit();
                    })
                })
                .collect();
            children.into_iter().for_each(reap);
            unit();
        }
        ["orphans", n, ref linger @ ..] => orphans(number(n), linger.first().map_or(0, |ms| number(ms)), || {
            sleep(100);
            write_null(100_000);
            burn(50);
        }),
        ["daemons", n, ms, ref linger @ ..] => {
            let ms = number(ms);
            orphans(number(n), linger.first().map_or(0, |ms| number(ms)), || sleep(ms));
        }
        ["sigign", n] => {
            // SAFETY: SIG_IGN is a valid disposition.
            unsafe { libc::signal(libc::SIGCHLD, libc::SIG_IGN) };
            for _ in 0..number(n) {
                fork(|| {
                    write_null(100_000);
                    burn(50);
                });
            }
            // Blocks until every child is gone, then fails with ECHILD.
            // SAFETY: a null status pointer is allowed.
            unsafe { libc::waitpid(-1, std::ptr::null_mut(), 0) };
        }
        ["zombies", n] => {
            for _ in 0..number(n) {
                fork(|| burn(50));
            }
            sleep(400);
        }
        ["threads", n, ms] => {
            let ms = number(ms);
            let threads: Vec<_> = (0..number(n)).map(|_| std::thread::spawn(move || sleep(ms))).collect();
            threads.into_iter().for_each(|t| t.join().expect("sleep does not panic"));
        }
        ["short-lived", n] => (0..number(n)).for_each(|_| reap(fork(|| write_null(100_000)))),
        ["sleep", ms] => sleep(number(ms)),
        ["nap", ms] => {
            let start = std::time::Instant::now();
            sleep(number(ms));
            println!("{}", start.elapsed().as_nanos());
        }
        ["hang"] => {
            // SAFETY: SIG_IGN is a valid disposition.
            unsafe {
                libc::signal(libc::SIGTERM, libc::SIG_IGN);
                libc::signal(libc::SIGINT, libc::SIG_IGN);
            }
            loop {
                sleep(1000);
            }
        }
        ["exit", code] => exit_now(number(code) as i32),
        ["signal", n] => {
            // SAFETY: raise has no preconditions.
            unsafe { libc::raise(number(n) as i32) };
        }
        ["fds"] => {
            let mut fds: Vec<i32> = std::fs::read_dir("/dev/fd")
                .expect("/dev/fd exists on Linux and macOS")
                .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
                .collect();
            fds.sort();
            fds.pop(); // the directory handle itself
            // SAFETY: `limit` is a valid out-pointer.
            let limit = unsafe {
                let mut limit: libc::rlimit = std::mem::zeroed();
                libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit);
                limit.rlim_cur
            };
            println!("{fds:?} {limit}");
        }
        _ => usage(),
    }
}

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn exit_now(code: i32) -> ! {
    // SAFETY: ends the process without running destructors, as intended.
    unsafe { libc::_exit(code) }
}

fn thread_cpu_ns() -> u64 {
    // SAFETY: `t` is a valid out-pointer.
    let t = unsafe {
        let mut t: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t);
        t
    };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

fn burn(ms: u64) {
    let start = thread_cpu_ns();
    while thread_cpu_ns() - start < ms * 1_000_000 {
        (0..2000u64).for_each(|i| {
            std::hint::black_box(i);
        });
    }
}

fn touch(mib: u64) -> Vec<u8> {
    let mut v = vec![0u8; (mib as usize) << 20];
    v.iter_mut().step_by(4096).for_each(|b| *b = 1);
    std::hint::black_box(v)
}

fn open(path: &std::ffi::CStr, flags: i32) -> i32 {
    // SAFETY: `path` is a valid C string.
    let fd = unsafe { libc::open(path.as_ptr(), flags | libc::O_CLOEXEC) };
    assert!(fd >= 0, "{path:?}: {}", io::Error::last_os_error());
    fd
}

fn write_null(bytes: usize) {
    let fd = open(c"/dev/null", libc::O_WRONLY);
    let buf = vec![1u8; bytes];
    // SAFETY: `buf` holds `bytes` bytes and `fd` is ours.
    unsafe {
        assert_eq!(libc::write(fd, buf.as_ptr().cast(), bytes), bytes as isize);
        libc::close(fd);
    }
}

fn read_zero(bytes: usize) {
    let fd = open(c"/dev/zero", libc::O_RDONLY);
    let mut buf = vec![0u8; bytes];
    let mut left = bytes;
    while left > 0 {
        // SAFETY: `buf` holds at least `left` bytes.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), left) };
        assert!(n > 0, "{}", io::Error::last_os_error());
        left -= n as usize;
    }
}

/// Runs `f` in a child process. Only called while this process has a single thread.
fn fork(f: impl FnOnce()) -> i32 {
    // SAFETY: with a single thread, the child may use the heap and locks freely.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork: {}", io::Error::last_os_error());
    if pid == 0 {
        f();
        exit_now(0);
    }
    pid
}

fn reap(pid: i32) {
    // SAFETY: a null status pointer is allowed.
    unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) };
}

/// Double-forks, so the processes are reparented as soon as they start.
fn orphans(n: u64, linger: u64, f: impl Fn()) {
    for _ in 0..n {
        reap(fork(|| {
            if linger > 0 {
                sleep(linger);
            }
            fork(&f);
        }));
    }
}
