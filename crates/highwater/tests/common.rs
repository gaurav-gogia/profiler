//! Shared by the integration tests. Binaries are found relative to the test executable, so
//! tests also work when they were cross-compiled on another system.
use calamine::{Data, Reader, Xlsx, open_workbook};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A folder with its own store.
pub struct Lab {
    pub dir: tempfile::TempDir,
}

impl Lab {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Lab {
        Lab { dir: tempfile::tempdir().unwrap() }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn try_call(&self, args: &[&str]) -> Output {
        Command::new(binary("highwater")).current_dir(self.dir.path()).args(args).stdin(Stdio::null()).output().unwrap()
    }

    #[track_caller]
    pub fn call(&self, args: &[&str]) -> String {
        let out = self.try_call(args);
        assert!(out.status.success(), "{args:?}: {}", error(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn run(&self, options: &[&str], workload: &[&str]) -> Output {
        let program = binary("hw-workloads");
        self.try_call(&[&["run"], options, &["--", program.to_str().unwrap()], workload].concat())
    }

    /// Replaces the measured wall times of the runs that the SQL query `runs` selects by times close
    /// to `ms`. On a busy machine real times vary too much to test what the statistics say.
    pub fn set_wall_times(&self, runs: &str, ms: f64) {
        let db = rusqlite::Connection::open(self.path("highwater.db")).unwrap();
        let sql = format!(
            "UPDATE metrics SET value = ?1 * (1 + run_id * run_id % 17 * 0.003)
             WHERE metric_id = 'time.wall' AND run_id IN ({runs})"
        );
        assert!(db.execute(&sql, [ms * 1e6]).unwrap() > 0, "{runs}");
    }

    pub fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.call(&[&["export", "-f", "json"], args].concat())).unwrap()
    }
}

/// Two configurations with six runs each, one of them faulty, and a warmup.
pub fn two_configurations() -> Lab {
    let lab = Lab::new();
    std::fs::write(lab.path("in.bin"), vec![7u8; 5000]).unwrap();
    lab.run(&["-q", "-n", "6", "--warmup", "1", "-l", "short", "--input", "in.bin"], &["sleep", "20"]);
    lab.run(&["-q", "-n", "6", "-l", "long"], &["sleep", "120"]);
    lab.set_wall_times("SELECT id FROM runs WHERE label = 'short'", 20.0);
    lab.set_wall_times("SELECT id FROM runs WHERE label = 'long'", 120.0);
    lab.call(&["mark", "faulty", "3", "--reason", "busy"]);
    lab
}

pub fn error(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

pub fn cells(path: &Path, sheet: &str) -> Vec<Vec<Data>> {
    let mut book: Xlsx<_> = open_workbook(path).unwrap();
    book.worksheet_range(sheet).unwrap().rows().map(<[Data]>::to_vec).collect()
}

pub fn binary(name: &str) -> PathBuf {
    let test = std::env::current_exe().unwrap();
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    // Cargo versions differ in how deep below the binaries they put test executables.
    let found = test.ancestors().skip(1).map(|dir| dir.join(&file)).find(|path| path.is_file());
    found.unwrap_or_else(|| panic!("no {file} above {}; run cargo build --workspace first", test.display()))
}

pub struct Run {
    pub code: i32,
    pub json: Value,
    pub stderr: String,
}

impl Run {
    pub fn metric(&self, id: &str) -> &Value {
        &self.json["metrics"][id]
    }

    #[track_caller]
    pub fn value(&self, id: &str) -> f64 {
        let m = self.metric(id);
        m["value"].as_f64().unwrap_or_else(|| panic!("{id} has no value: {m}"))
    }

    pub fn quality(&self, id: &str) -> &str {
        self.metric(id)["quality"].as_str().unwrap()
    }

    #[track_caller]
    pub fn assert_near(&self, id: &str, want: f64, tolerance: f64) {
        let got = self.value(id);
        assert!((got - want).abs() <= tolerance, "{id}: got {got}, want {want} +/- {tolerance}");
    }
}

pub fn highwater(options: &[&str], workload: &[&str]) -> Command {
    let mut c = Command::new(binary("highwater"));
    c.args(["run", "--no-store"])
        .args(options)
        .arg("--")
        .arg(binary("hw-workloads"))
        .args(workload)
        .stdin(Stdio::null());
    c
}

/// Runs a workload and parses the JSON result.
pub fn run(options: &[&str], workload: &[&str]) -> Run {
    let output: &[&str] = if options.contains(&"--stdout") { &[] } else { &["--stdout", "null"] };
    let options = [&["--json", "-"], output, options].concat();
    finish(highwater(&options, workload).output().unwrap())
}

pub fn finish(out: Output) -> Run {
    let stderr = String::from_utf8(out.stderr).unwrap();
    let json = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("bad JSON ({e}); stderr:\n{stderr}"));
    Run { code: out.status.code().unwrap(), json, stderr }
}
