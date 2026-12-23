# highwater

`highwater` runs a program and measures the CPU time, memory, threads and IO of its **whole process tree**, on Linux and Windows.

```console
$ highwater run --stdout null -- ./hw-workloads tree 3 4

 highwater  ./hw-workloads tree 3 4
 ✔ exit 0 · backend job · interval 10.00 ms (achieved 16.05 ms)

 Metric                          Value  Quality        Source
 Wall time                   188.88 ms  ● exact        monotonic clock
 CPU time                    456.15 ms  ● exact        process cycle counters
 CPU average                2.41 cores  ● exact        CPU time / wall time
 CPU peak                   3.36 cores  ◐ sampled      cycle counters, 100 ms windows
 Memory peak, charged         9.68 MiB  ● exact        job peak commit
 RSS peak, tree              54.11 MiB  ◐ sampled      process working sets
 Threads peak                       33  ◐ sampled      thread enumeration
 ...
```

- **Totals and most peaks come from the kernel**, not from samples. A memory spike between two samples still counts in the memory peak, and IO in the last moment before exit is not lost.
- **Every number says how good it is:** `exact`, `sampled`, `estimated` or `unavailable`, with its source. A value that cannot be measured is never shown as zero.
- **The program runs undisturbed.** Its input, output and exit code pass through unchanged.

## Install

You need Rust 1.89 or later and a C compiler (for the bundled SQLite).

```sh
cargo install --path crates/highwater
highwater doctor    # what can this machine measure?
```

## Use

```sh
# Measure one run. Everything after -- goes to the program unchanged.
highwater run -- ./program --arg value

# Ten measured runs after two warm-up runs, stored under a name.
highwater run -n 10 --warmup 2 --label before --stdout null -- ./program

# Did the change help? Needs at least 5 runs on each side to be meaningful.
highwater compare before after

highwater show last                          # report and charts of a stored run
highwater list --program program             # stored runs
highwater export -f xlsx -o results.xlsx     # also json, csv and md
highwater annotate last "Size in DB=12 MB"   # add a note, which becomes a column in the workbook
highwater calibrate -- ./program             # find an interval for --interval auto
```

| Good to know | |
|---|---|
| Results | Stored in `highwater.db` in the current directory. Change it with `--store` |
| Settings | Command line options only. Environment variables such as `NO_COLOR` have no effect: use `--color never`, and `--ascii` for terminals without Unicode |
| Live view | Appears when the program does not write to the terminal, for example with `--stdout null --stderr null` |
| Scripts | `--json FILE` writes the result as JSON. The report goes to standard error, so standard output belongs to the program |
| Exit code | That of the program. 124 timeout, 125 `highwater` failed, 126 not executable, 127 not found |
| Left-over processes | Killed when the program exits. Use `--orphans wait` or `--orphans leave` to change that |
| Privacy | Names of variables set with `--env` are stored, their values never. Program arguments are stored |

`highwater run --help` lists every option.

## Platforms

| | Linux | Windows |
|---|---|---|
| Method | cgroup v2, or `/proc` if no cgroup is available | Job object and process counters |
| Tested on | Ubuntu 24.04 in WSL2, kernel 6.18 | Windows 11, build 26300 |
| Exact memory peak of the tree | Yes, with cgroups | Yes, committed memory |
| Exact thread peak | Yes, with cgroups | No, sampled |
| Storage IO, context switches | Yes | Not provided by Windows |

It has not been validated on a native Linux machine yet.

## Documentation

- [Metrics](docs/metrics.md): what each number means on each system.
- [Methodology](docs/methodology.md): how accuracy was tested, and what is still open.
- [Moving from profiler.py](docs/migration-from-python.md): what changed, and how to import old workbooks.

The original script, `profiler.py`, is still in this repository. It needs Python with `psutil` and `openpyxl`:

```sh
python profiler.py <sample_rate_seconds> <program> [program_args...]
```

## Develop

```sh
cargo build --workspace     # the integration tests need the workloads built first
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

The accuracy tests compare results with programs of known usage (`crates/hw-workloads`), so run them on an idle machine.
