//! Windows has no fork, so children are this program again, started with a hidden workload.
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::Threading::GetCurrentThread;
use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;

const USAGE: &str = "\
usage: hw-workloads <workload>
  cpu <threads> <ms>          keep each thread busy for <ms> of wall time
  spike <mib> <ms>            touch memory and hold it for <ms> in the middle of a 300 ms run
  io <write> <read>           write and read bytes in the last instant before exit
  tree <children> <grandchildren>  every process writes 100000 bytes and is busy for 20 ms
  orphans <n>                 n processes outlive the main one by about 300 ms
  daemons <n> <ms>            n orphans run for <ms>, the main process exits at once
  threads <n> <ms>            hold n extra threads for <ms>
  short-lived <n>             n children, one after the other, 100000 bytes written each
  sleep <ms>                  sleep
  hang                        ignore Ctrl-C and never exit
  exit <code>                 exit at once";

pub fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let number = |s: &str| s.parse::<u64>().unwrap_or_else(|_| usage());
    match args[..] {
        ["cpu", threads, ms] => {
            let ms = number(ms);
            let threads: Vec<_> = (0..number(threads)).map(|_| std::thread::spawn(move || spin(ms))).collect();
            let used: f64 = threads.into_iter().map(|t| t.join().expect("spin does not panic")).sum();
            println!("{}", used as u64);
        }
        ["spike", mib, ms] => {
            sleep(150);
            let mut held = vec![0u8; (number(mib) as usize) << 20];
            held.iter_mut().step_by(4096).for_each(|b| *b = 1);
            sleep(number(ms));
            drop(std::hint::black_box(held));
            sleep(150);
        }
        ["io", write, read] => {
            read_self(number(read) as usize);
            write_null(number(write) as usize);
        }
        ["tree", children, grandchildren] => {
            let own: Vec<_> = (0..number(children)).map(|_| again(&["node", grandchildren])).collect();
            own.into_iter().for_each(end);
            unit();
        }
        ["node", children] => {
            let own: Vec<_> = (0..number(children)).map(|_| again(&["node", "0"])).collect();
            own.into_iter().for_each(end);
            unit();
        }
        ["orphans", n] => (0..number(n)).for_each(|_| drop(again(&["late"]))),
        ["late"] => {
            sleep(300);
            unit();
        }
        ["daemons", n, ms] => (0..number(n)).for_each(|_| drop(again(&["sleep", ms]))),
        ["threads", n, ms] => {
            let ms = number(ms);
            let threads: Vec<_> = (0..number(n)).map(|_| std::thread::spawn(move || sleep(ms))).collect();
            threads.into_iter().for_each(|t| t.join().expect("sleep does not panic"));
        }
        ["short-lived", n] => (0..number(n)).for_each(|_| end(again(&["write", "100000"]))),
        ["write", n] => write_null(number(n) as usize),
        ["sleep", ms] => sleep(number(ms)),
        ["hang"] => {
            // SAFETY: the handler has the required signature and lives forever.
            unsafe { SetConsoleCtrlHandler(Some(ignore), 1) };
            loop {
                sleep(1000);
            }
        }
        ["exit", code] => std::process::exit(number(code) as u32 as i32),
        _ => usage(),
    }
}

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

unsafe extern "system" fn ignore(_: u32) -> windows_sys::core::BOOL {
    1
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn thread_cycles() -> u64 {
    let mut cycles = 0;
    // SAFETY: the pseudo handle is always valid and `cycles` is a valid out-pointer.
    unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
    cycles
}

/// Keeps the thread busy and returns the CPU time used, in ns. The share of the cycles that
/// this thread got of all cycles that passed does not depend on any clock conversion.
fn spin(ms: u64) -> f64 {
    // SAFETY: every x86-64 processor has this instruction.
    let clock = || unsafe { std::arch::x86_64::_rdtsc() };
    let (start, all, own) = (std::time::Instant::now(), clock(), thread_cycles());
    while start.elapsed() < Duration::from_millis(ms) {
        (0..2000u64).for_each(|i| {
            std::hint::black_box(i);
        });
    }
    let share = (thread_cycles() - own) as f64 / (clock() - all) as f64;
    share * start.elapsed().as_nanos() as f64
}

fn unit() {
    write_null(100_000);
    spin(20);
}

fn write_null(bytes: usize) {
    let mut null = std::fs::OpenOptions::new().write(true).open("NUL").expect("NUL exists");
    assert_eq!(null.write(&vec![1u8; bytes]).expect("NUL accepts everything"), bytes);
}

/// Reads this program file, from the start again if needed.
fn read_self(mut bytes: usize) {
    let path = std::env::current_exe().expect("the path is known");
    let mut buf = vec![0u8; 100_000];
    while bytes > 0 {
        let mut file = std::fs::File::open(&path).expect("the program can be read");
        while bytes > 0 {
            let want = bytes.min(buf.len());
            match file.read(&mut buf[..want]).expect("the program can be read") {
                0 => break,
                n => bytes -= n,
            }
        }
    }
}

fn again(args: &[&str]) -> Child {
    let mut c = Command::new(std::env::current_exe().expect("the path is known"));
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("it can be started")
}

fn end(mut child: Child) {
    child.wait().expect("the child was started");
}
