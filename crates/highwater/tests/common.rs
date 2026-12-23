//! Shared by the integration tests. Binaries are found next to the test executable, so
//! tests also work when they were cross-compiled on another system.
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

pub fn binary(name: &str) -> PathBuf {
    let test = std::env::current_exe().unwrap();
    let path = test.parent().unwrap().parent().unwrap().join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    assert!(path.exists(), "{} is missing; run cargo build --workspace first", path.display());
    path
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
