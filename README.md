<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
  <img src="assets/logo-light.svg" alt="highwater" height="96">
</picture>

**Measure what a program really uses, including everything it starts.**

A command line profiler for CPU time, memory, threads and IO on Linux and
Windows. macOS support is [experimental](#platforms).

[Install](#install) · [Quick start](#quick-start) ·
[Compare two versions](#compare-two-versions) ·
[Input and output sizes](#measure-input-and-output-sizes) ·
[Keep results clean](#keep-results-clean) · [Accuracy](#accuracy) ·
[Documentation](#documentation)

</div>

---

```console
$ highwater run -- gcc -O1 -c sqlite3.c

 highwater  gcc -O1 -c sqlite3.c
 run #1 · first of this command since boot
 ✔ exit 0 · backend cgroup · interval 10.00 ms (achieved 10.01 ms)

 Metric                          Value  Quality        Source
 Wall time                    20.665 s  ● exact        monotonic clock
 CPU time                     20.680 s  ● exact        cpu.stat
 CPU user                     19.957 s  ○ estimated    cpu.stat
 CPU system                  723.26 ms  ○ estimated    cpu.stat
 CPU average                1.00 cores  ● exact        CPU time / wall time
 CPU peak                   1.12 cores  ◐ sampled      cpu.stat, 100 ms windows
 Memory peak, charged       327.26 MiB  ● exact        memory.peak
 RSS peak, tree             344.73 MiB  ◐ sampled      /proc statm
 RSS average, tree          229.61 MiB  ◐ sampled      /proc statm
 RSS peak, largest process  341.73 MiB  ● exact        ru_maxrss
 Threads peak                        2  ● exact        pids.peak
 Processes peak                      2  ◐ sampled      cgroup.procs
 Read, syscalls              14.58 MiB  ● exact        /proc io
 Written, syscalls            5.31 MiB  ● exact        /proc io
 Read, storage                1.22 MiB  ● exact        /proc io
 Written, storage             5.31 MiB  ● exact        /proc io

 CPU ▇██████████████████████████████   RSS ▂▂▃▃▄▄▄▅▅▅▅▅▅▅▆▆▆▆▆▆▇▇▇▇███████▄

 profiler used 0.86 % of one core · 3 missed ticks · -v shows all metrics
```

## Why highwater

`gcc` is a small program that starts a large one. A profiler that watches only
the process you launched misses almost all of the work above. One that only
takes samples misses whatever happens between them.

- **The whole process tree.** Children, grandchildren and orphaned processes all
  count.
- **Kernel accounting first.** Totals and most peaks come from counters that the
  kernel keeps for the whole run. Sampling is used only for charts and for
  values that have no such counter.
- **Every number states its quality.** Each one is labelled `exact`, `sampled`,
  `estimated` or `unavailable`, with its source. A value that cannot be measured
  is never shown as zero.
- **Comparisons you can defend.** Repeated runs, confidence intervals and a rank
  test separate a real change from noise. If the data does not decide, the
  verdict is `inconclusive`.
- **Your program behaves as usual.** Its input, output and exit code pass
  through unchanged.

## Install

You need Rust 1.89 or later and a C compiler, which builds the bundled SQLite.

```sh
git clone https://github.com/gaurav-gogia/profiler
cd profiler
cargo install --locked --path crates/highwater
```

Then check what your machine can measure. `doctor` also tells you how to fix
what is missing.

```sh
highwater doctor
```

For tab completion, `highwater completions <SHELL>` prints a script for bash,
zsh, fish, PowerShell or Elvish.

## Quick start

```sh
# Measure one run. Everything after -- goes to the program unchanged.
highwater run -- ./program --arg value

# Look at it again, now with charts over time.
highwater show last

# Write the result as JSON for a script.
highwater run --json result.json -- ./program
```

| Command       | Purpose                                                   |
| ------------- | --------------------------------------------------------- |
| `run`         | Run a program and measure its whole process tree          |
| `show`        | Show stored runs with charts                              |
| `compare`     | Compare two sets of stored runs                           |
| `list`        | List stored runs, or count them in groups                 |
| `export`      | Write runs as JSON, CSV, Markdown or an Excel workbook    |
| `import`      | Read a workbook written by the older `profiler.py`        |
| `annotate`    | Add notes to stored runs                                  |
| `mark`        | Mark runs as faulty or stale                              |
| `tag`         | Add tags to stored runs or remove them                    |
| `calibrate`   | Find a sampling interval for a program on this machine    |
| `doctor`      | Check what this machine can measure                       |
| `completions` | Print a completion script for a shell                     |

`highwater <COMMAND> --help` lists every option.

## Compare two versions

Give each variant a label and repeat it. A meaningful comparison needs at least
5 runs on each side.

```sh
highwater run -n 8 --warmup 1 --label one-thread   --stdout null -- xz -c -T1 --block-size=1MiB sqlite3.c
highwater run -n 8 --warmup 1 --label four-threads --stdout null -- xz -c -T4 --block-size=1MiB sqlite3.c
```

```console
$ highwater compare one-thread four-threads --metric time.wall --metric cpu.total \
    --metric mem.cgroup_peak --metric tasks.peak

 highwater  one-thread (8 runs) compared with four-threads (8 runs)

 Metric                one-thread  four-threads    Change         95 % interval       Verdict
 Wall time                3.328 s       1.105 s   -66.8 %    -70.9 % to -62.5 %         lower
 CPU time                 3.401 s       3.622 s    +6.5 %     -4.9 % to +18.6 %  inconclusive
 Memory peak, charged   26.24 MiB    108.88 MiB  +314.9 %  +314.4 % to +318.8 %        higher
 Threads peak                   1             5  +400.0 %  +400.0 % to +400.0 %        higher

 a verdict needs a change of at least 1 % that both the interval and a rank test support
```

Four threads finish in a third of the time and need four times the memory.
Whether they also cost more CPU time cannot be said from these runs.

## Measure input and output sizes

Name the files or folders that a program reads and writes, and their sizes are
stored with the run:

```sh
highwater run --input sqlite3.c --output sqlite3.c.zst -- zstd -f {input} -o {output}

# Give a path a name if there are several, or to keep the command readable.
highwater run --input evidence.dd --output db=./db --prepare "rm -rf ./db" \
    -- dues store {input} --dbpath {db} --compress-level best
```

The report then has a line for every path, and metrics such as output growth per
input, input per second and CPU time per GiB of input. `compare` and `export`
know them too:

```console
 Sizes           Path             Before      After      Change  Files
 input evidence  evidence.txt  33.30 KiB  33.30 KiB           -      1
 output db       db                  0 B  33.30 KiB  +33.30 KiB      1
```

`{NAME}` in the arguments stands for the declared path, so you type it only once.
Nothing is ever deleted for you: use `--prepare` to start from an empty output.
[Metrics](docs/metrics.md#sizes-of-inputs-and-outputs) explains how sparse files,
links and unreadable folders are counted.

## Keep results clean

**Reboot between experiments.** The first run of a program reads its files from
the disk. Later runs often find them in memory and are faster. `highwater`
records which boot each run belongs to, and warns if the same command already ran
since the last reboot:

```console
$ highwater run -- ./program data.bin
 note: not rebooted since run #41 of the same command; file caches may be warm
```

With `--require-fresh-boot` it refuses to start instead. Declare the inputs with
`--input`, and it also warns if a different command read the same data, for
example the same program with another option. A reboot does not reset everything,
for example the state of an SSD. On Windows choose "Restart": with Fast Startup,
"Shut down" does not really restart the system.

**Mark what you should not trust.** Marked runs stay in the store, but `show` and
`compare` leave them out and say how many:

```sh
highwater mark faulty 41 --reason "backup was running"
highwater mark stale --program dues --until 2026-12-01 --dry-run    # look first
highwater mark clear 41
```

**See what you have.** This counts identical runs, which have the same program,
arguments and directory:

```console
$ highwater list --by command
 Runs  Used  Faulty  Stale  Boots  First  Wall, median  95 % interval         Command
 6     4     1       0      1      1      36.55 ms      36.32 ms to 37.11 ms  program --size 30
 1     1     0       0      1      1      46.72 ms      -                     program --size 40

 First: runs that were the first of their command, or on their declared input, since the machine was booted
```

The same filters work for `list`, `show`, `compare`, `export`, `mark`, `tag` and
`annotate`, for example `--program`, `--since`, `--exit failed` or `--boot first`.

## Reading the report

| Label           | Meaning                                                    |
| --------------- | ---------------------------------------------------------- |
| ● `exact`       | Accounting that covers the whole run                       |
| ◐ `sampled`     | Taken from periodic samples, so short events can be missed |
| ○ `estimated`   | Approximate by nature, or known to be incomplete           |
| - `unavailable` | Not measured. The report gives the reason                  |

Two memory figures appear because they answer different questions. **Memory
peak, charged** is what the system set aside for the whole tree. On Linux it
includes the page cache. **RSS** is the memory resident in RAM, and summing it
over a tree counts shared pages once per process. [Metrics](docs/metrics.md)
defines every value.

## Good to know

| Topic               | Behaviour                                                                                                                                                    |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Results             | Stored in `highwater.db` in the current directory. Use `--store` for another file, or `--no-store` for none                                                  |
| Settings            | Command line options only, never environment variables. `NO_COLOR` therefore has no effect: use `--color never`. Use `--ascii` for terminals without Unicode |
| Output              | The report goes to standard error. Standard output belongs to your program                                                                                   |
| Live view           | Shown when the program does not write to the terminal, for example with `--stdout null --stderr null`                                                        |
| Exit code           | That of your program, or 128+N if signal N killed it. 124 timeout, 125 `highwater` failed, 126 not executable, 127 not found                                 |
| Processes left over | Killed when the program exits. Change this with `--orphans wait` or `--orphans leave`                                                                        |
| Upgrades            | The first command of a new version upgrades an older store and keeps the original, for example as `highwater.db.v1.bak`                                      |
| Permissions         | Never asks for administrator rights and never clears caches. Use `--prepare` to run your own command before each run                                         |
| Privacy             | Nothing is sent anywhere. Program arguments are stored. For `--env`, the names are stored but not the values                                                 |

## Platforms

|                         | Linux                                                      | Windows                             | macOS (experimental)                                   |
| ----------------------- | ---------------------------------------------------------- | ----------------------------------- | ------------------------------------------------------ |
| Method                  | cgroup v2, with `/proc` as fallback                        | Job object and per-process counters | `wait4` and `libproc`                                  |
| CPU time of the tree    | Exact                                                      | Exact                               | Exact, but estimated if processes outlive their parent |
| Memory peak of the tree | Exact with cgroups, otherwise sampled resident memory only | Exact, as committed memory          | Sampled resident memory only                           |
| Thread peak             | Exact with cgroups, otherwise sampled                      | Sampled                             | Sampled                                                |
| Read and write calls    | Exact                                                      | Exact                               | Not available                                          |
| Storage IO              | Exact                                                      | Not available                       | Estimated                                              |
| Context switches        | Exact                                                      | Not available                       | Exact                                                  |
| Tested on               | Ubuntu 24.04 and Fedora 40, in virtual machines            | Windows 11, build 26300             | GitHub Actions only                                    |

Values with the same name can differ in detail between systems, so compare runs
from one system only.

> [!WARNING]
> The macOS version has only been tested on the virtual Macs of GitHub Actions.
> Do not rely on its numbers yet.

## Accuracy

The test suite runs programs whose usage is known in advance and compares the
results. Status on Linux and Windows:

| Goal                                                        | Status                                                                         |
| ----------------------------------------------------------- | ------------------------------------------------------------------------------ |
| CPU time within 1 % for runs of at least 1 s                | Met                                                                            |
| Bytes read and written, without any error                   | Met. If a Linux program ignores `SIGCHLD`, the loss is detected and reported   |
| Profiler uses less than 1 % of one core at a 10 ms interval | Met for a single process in WSL2. About 2 % for short runs with many processes |
| Program slowed down by less than 1 %                        | Not settled. The test machine was too noisy to tell                            |

> [!IMPORTANT]
> On Linux, `highwater` has only been validated in virtual machines, not on
> physical hardware yet.

[Methodology](docs/methodology.md) has the experiments, the raw numbers and the
open questions.

## Documentation

- [Metrics](docs/metrics.md): what each value means on each system, and known
  gaps
- [Methodology](docs/methodology.md): how accuracy was tested, and how to choose
  an interval
- [SQL](docs/sql.md): how to read the store from Python, R or `sqlite3`
- [Changelog](CHANGELOG.md): what changed in each version
- [Moving from profiler.py](docs/migration-from-python.md): what changed since
  the Python script that `highwater` replaced, and how to import old workbooks

## Development

```sh
cargo build --workspace     # the integration tests start these programs
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Run the tests on an idle machine, because other load distorts the accuracy
checks.

| Path                                       | Content                                              |
| ------------------------------------------ | ---------------------------------------------------- |
| [crates/highwater](crates/highwater)       | The profiler                                         |
| [crates/hw-workloads](crates/hw-workloads) | Programs with known usage for the accuracy tests     |
| [prototypes](prototypes)                   | Experiments behind the design. Not part of the build |
| [scripts](scripts)                         | Build the release programs                           |
| [docs](docs)                               | Documentation                                        |

### Release programs

These scripts build the programs for Linux, Windows and macOS on one machine and
write them to `dist/v<version>`, together with a `SHA256SUMS` file. The names have
the form `highwater_<version>_<os>_<arch>[.exe]`:

```sh
pwsh scripts/build.ps1     # on Windows, needs PowerShell 7.4
bash scripts/build.sh      # on Linux or macOS
```

Building the Linux program, or for any system other than your own, needs
[zig](https://ziglang.org/download/) and
`cargo install --locked cargo-zigbuild`. Only the program for the system you
build on can be started as a check. The summary at the end marks the others as
not run.
