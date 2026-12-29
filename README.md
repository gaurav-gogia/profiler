<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
  <img src="assets/logo-light.svg" alt="highwater" height="96">
</picture>

**Measure what a program really uses, including everything it starts.**

A command line profiler for CPU time, memory, threads and IO on Linux and
Windows. macOS support is [experimental](#platforms).

[Install](#install) · [Quick start](#quick-start) ·
[Compare variants](#compare-variants) ·
[Experiments](#run-an-experiment) ·
[Input and output sizes](#measure-input-and-output-sizes) ·
[Processes](#see-what-each-process-did) ·
[Share the results](#share-the-results) ·
[Keep results clean](#keep-results-clean) · [Accuracy](#accuracy) ·
[Documentation](#documentation)

</div>

---

<p align="center">
  <img src="assets/demo.gif" width="812" alt="A terminal session. highwater measures gcc and shows its CPU time and memory live, then as a table in which every value has a quality, with a line for each process. A benchmark file then compares three levels of zstd in time and size, and a report shows the result as charts.">
</p>

<p align="center"><sub>A real session in WSL2. Waiting times are shortened.</sub></p>

## Why highwater

`gcc` is a small program that starts a large one. A profiler that watches only
the process you launched misses almost all of its work. One that only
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

**Download a program** from the
[latest release](https://github.com/gaurav-gogia/profiler/releases/latest). It is
a single file that needs no installation:

| System              | File                                |
| ------------------- | ----------------------------------- |
| Linux x64           | `highwater_<version>_linux_x64`     |
| Windows x64         | `highwater_<version>_windows_x64.exe` |
| macOS Apple silicon | `highwater_<version>_macos_arm64`   |
| macOS Intel         | `highwater_<version>_macos_x64`     |

`SHA256SUMS` in the same place has the checksums. Rename the file to `highwater`,
or `highwater.exe` on Windows, and put it in a folder of your `PATH`. On Linux and
macOS, make it executable with `chmod +x highwater`. The programs are not signed,
so Windows and macOS may warn about them or block them.

**Or build it yourself.** You need Rust 1.89 or later and a C compiler, which
builds the bundled SQLite.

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
| `bench`       | Run an experiment that a file describes                   |
| `compare`     | Compare sets of stored runs with a baseline               |
| `list`        | List stored runs, or count them in groups                 |
| `report`      | Write a report with charts as an HTML page or SVG files   |
| `export`      | Write runs as JSON, CSV, Markdown or an Excel workbook    |
| `import`      | Read a workbook written by the older `profiler.py`        |
| `annotate`    | Add notes to stored runs                                  |
| `mark`        | Mark runs as faulty or stale                              |
| `tag`         | Add tags to stored runs or remove them                    |
| `delete`      | Delete stored runs, or only their time series             |
| `calibrate`   | Find a sampling interval for a program on this machine    |
| `doctor`      | Check what this machine can measure                       |
| `completions` | Print a completion script for a shell                     |

`highwater <COMMAND> --help` lists every option.

## Compare variants

Give each variant a label and repeat it. A meaningful comparison needs at least
5 runs of each.

```sh
for level in 6 3 1; do
    highwater run -n 8 --warmup 1 --label "level-$level" \
        --input sqlite3.c --output sqlite3.c.xz --prepare "rm -f sqlite3.c.xz" \
        -- xz -k -f "-$level" sqlite3.c
done
```

The first label is the baseline for all others:

```console
$ highwater compare level-6 level-3 level-1 --metric time.wall --metric size.output_growth

 highwater  level-6 (8 runs) is the baseline for level-3 (8 runs), level-1 (8 runs)

 Wall time     Median   Change     95 % interval  Delta  p (Holm)   Verdict
 level-6      6.198 s        -                 -      -         -  baseline
 level-3      3.315 s  -46.5 %  -50.8 to -41.6 %  -1.00   < 0.001     lower
 level-1    798.06 ms  -87.1 %  -88.1 to -86.4 %  -1.00   < 0.001     lower

 Output growth    Median   Change     95 % interval  Delta  p (Holm)   Verdict
 level-6        1.71 MiB        -                 -      -         -  baseline
 level-3        2.04 MiB  +19.7 %  +19.7 to +19.7 %  +1.00   < 0.001    higher
 level-1        2.22 MiB  +29.9 %  +29.9 to +29.9 %  +1.00   < 0.001    higher

 ⚠ level-6: unusual wall time, kept in the statistics: #2
 4 tests, corrected together (Holm); the intervals are per test and not corrected
 a verdict needs a change of at least 1 % that both the interval and a rank test support
```

Level 1 needs an eighth of the time and writes a file that is 30 % larger.

- **Delta** is an effect size without a unit (Cliff's delta). At -1 every run is
  below every run of the baseline, and at 0 neither side tends to be higher.
- **p** is corrected for the number of comparisons, because many comparisons find
  a difference by chance. Name the metrics that matter with `--metric`: fewer
  tests need less evidence.
- **Verdict** is `inconclusive` if the runs do not decide. That does not mean
  that the variants are equal.

`compare --by label --baseline level-6` does the same for all stored labels.
[Methodology](docs/methodology.md#statistics) has the methods and their limits.

**In a CI job,** `--fail-on` turns the comparison into a check. This one fails if
the wall time got worse by more than 5 %:

```console
$ highwater compare old new --fail-on time.wall:5
...
 Regression check
 ✘ worse: wall time of new, change +29.4 to +82.2 %; the limit is 5 % more
```

| Exit code | Meaning                                                             |
| --------- | ------------------------------------------------------------------- |
| 0         | Not worse by more than the limit                                    |
| 1         | Worse by more than the limit                                        |
| 3         | Unclear: the runs show neither. More runs or a larger limit help    |

Measure both versions on the same machine and in the same job. A result from
last week or from another machine is not a fair baseline.

## Run an experiment

The loop above measures one level after the other. If the machine gets slower
meanwhile, that looks like a difference between the levels. A benchmark file
avoids this, and you can repeat it later:

```toml
version = 1

[experiment]
name = "zstd-levels"
runs = 8
warmup = 1
baseline = { level = 19 }
primary = ["time.wall", "size.output_growth"]

[inputs]
source = "sqlite3.c"

[outputs]
packed = "sqlite3.c.zst"

[matrix]
level = [19, 9, 3]

[command]
prepare = ["rm", "-f", "{packed}"]
run = ["zstd", "-q", "-{level}", "{source}", "-o", "{packed}"]
```

```sh
highwater bench zstd.toml --dry-run    # print every command, run nothing
highwater bench zstd.toml              # measure, then compare with the baseline
highwater bench zstd.toml --resume     # continue after a failure, Ctrl-C or a reboot
```

`bench` alternates between the levels and compares the runs of the same round
with each other. With several keys under `[matrix]` it tries every combination.
A benchmark file runs commands, so read one from somebody else before you use
it. [Experiments](docs/benchmarking.md) explains every key.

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
Nothing is ever deleted for you. If the output of an earlier run is still there,
only the difference counts as growth, so use `--prepare` to remove it first.
[Metrics](docs/metrics.md#sizes-of-inputs-and-outputs) explains how sparse files,
links and unreadable folders are counted.

## See what each process did

If a program starts others, the report has a line for each program name. This is
a script that compiles SQLite twice with `gcc`:

```console
 Processes         Count        CPU   Share  Largest RSS        Read    Written
 cc1                   5   19.090 s  94.9 %   342.06 MiB   20.76 MiB  10.00 MiB
 as                    2  720.00 ms   3.6 %    32.59 MiB   10.02 MiB        0 B
 collect2              1   20.00 ms   0.1 %     2.22 MiB    6.98 KiB        0 B
 ...
 (not attributed)      -  291.99 ms   1.5 %            -           -          -
```

`highwater show last --processes` lists every process as a tree with its start
and end, and `highwater report last` draws them over time. The part of the total
that no process accounts for is always shown as **not attributed**.

On Windows these numbers are complete. On Linux and macOS they come from
samples, so short processes can be missing and values can be too low, such as the
`0 B` above. The totals of the run are not affected.
[Metrics](docs/metrics.md#single-processes) has the details.

Only the names of processes are stored, never the arguments of the programs that
yours starts. `--no-processes` stores no names either.

## Share the results

To show the results to other people, write a report:

```sh
highwater report --program xz --by label --baseline level-6 -o xz.html
```

It is one HTML file that every browser opens without a network, and that prints
well. It has charts of every run, the comparison with the baseline, CPU and
memory over time, all warnings, the machine, the commands and a description of
the methods. It contains no scripts. For a paper or slides, `-f svg -o charts`
writes each chart to its own file.

To work with the numbers, write a workbook with everything known about a program:

```sh
highwater export --program xz --by label --baseline level-6 --samples -f xlsx -o xz.xlsx
```

| Sheet                 | Content                                                                             |
| --------------------- | ----------------------------------------------------------------------------------- |
| `Summary`             | Every group and metric: median, interval, spread, change and verdict                |
| `Charts`              | Medians with intervals, time against size, and with `--samples` CPU and memory over time |
| `Runs`, `Quality`     | Every run, and the source of every value                                            |
| `Sizes`, `Samples`    | Declared paths and time series, if there are any                                    |
| `Processes`           | Every process of every run, with `--processes`                                      |
| `Checks`              | Warnings, and the runs that were left out with the reason                           |
| `Definitions`         | What each metric means                                                              |
| `Methods`             | How the numbers were made, as text for a paper                                      |

The charts are normal Excel charts that you can edit. For R, pandas and scripts:

```sh
highwater export -f csv --table metrics -o metrics.csv        # one value per row; also samples, processes, sizes, summary
highwater export -f json --by label --baseline level-6 -o xz.json
highwater export --print-schema                               # describes the JSON format
```

All formats show the same numbers, and the same runs always give the same file.

Commands and paths can contain names and passwords. `--redact` hides arguments,
folders, declared paths and names of environment variables, in reports and in
exports. Labels, tags, notes and the title stay, so read them before you share a
file.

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

`tag` and `annotate` work the same way, for example
`highwater tag --program xz --add paper`.

**See what you have.** This counts identical runs, which have the same program,
arguments and directory:

```console
$ highwater list --by command
 Runs  Used  Faulty  Stale  Boots  First  Wall, median  95 % interval         Command
 6     4     1       0      1      1      36.55 ms      36.32 ms to 37.11 ms  program --size 30
 1     1     0       0      1      1      46.72 ms      -                     program --size 40

 First: runs that were the first of their command, or on their declared input, since the machine was booted
```

The same filters work for `list`, `show`, `compare`, `report`, `export`, `mark`,
`tag`, `annotate` and `delete`, for example `--program`, `--since`, `--exit failed` or `--boot first`.

**Delete only what nobody needs.** Deleted runs cannot be restored, so `delete`
shows them and asks for their number first. In a script, `--yes` replaces the
question:

```sh
highwater delete --label test --dry-run         # look first
highwater delete --label test
highwater delete --until 2026-01-01 --samples-only    # keep the metrics, drop the time series
```

Comparisons say if runs of the same series were deleted. To leave runs out of the
statistics, use `mark` instead.

## Reading the report

```console
$ highwater run -- gcc -O1 -c sqlite3.c

 highwater  gcc -O1 -c sqlite3.c
 run #1 · first of this command since boot
 ✔ exit 0 · backend cgroup · interval 10.00 ms (achieved 10.00 ms)

 Metric                          Value  Quality        Source
 Wall time                    11.841 s  ● exact        monotonic clock
 CPU time                     11.986 s  ● exact        cpu.stat
 CPU user                     11.490 s  ○ estimated    cpu.stat
 CPU system                  495.85 ms  ○ estimated    cpu.stat
 CPU average                1.01 cores  ● exact        CPU time / wall time
 CPU peak                   1.07 cores  ◐ sampled      cpu.stat, 100 ms windows
 Memory peak, charged       325.26 MiB  ● exact        memory.peak
 RSS peak, tree             344.79 MiB  ◐ sampled      /proc statm
 RSS average, tree          250.35 MiB  ◐ sampled      /proc statm
 RSS peak, largest process  341.91 MiB  ● exact        ru_maxrss
 Threads peak                        2  ● exact        pids.peak
 Processes peak                      2  ◐ sampled      cgroup.procs
 Read, syscalls              14.58 MiB  ● exact        /proc io
 Written, syscalls            5.31 MiB  ● exact        /proc io
 Read, storage               88.00 KiB  ● exact        /proc io
 Written, storage             5.31 MiB  ● exact        /proc io

 Processes         Count        CPU   Share  Largest RSS       Read   Written
 cc1                   1   11.690 s  97.5 %   341.94 MiB  10.38 MiB  3.93 MiB
 as                    1  200.00 ms   1.7 %    28.15 MiB   4.14 MiB       0 B
 gcc                   1       0 ns   0.0 %     2.85 MiB        n/a       n/a
 (not attributed)      -   95.96 ms   0.8 %            -          -         -
 These values are sampled: whatever a process did after the last look at it is missing, so 0 can
 also mean too little to see.

 CPU ▇█████████████████████████████████▇█████   RSS ▂▂▃▄▄▄▅▅▅▅▅▅▅▆▆▆▆▆▆▆▆▆▇▇▇▇▇▇▇▇███████████▂

 profiler used 0.82 % of one core · 0 missed ticks · -v shows all metrics
```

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
| Settings            | Command line options and benchmark files only, never environment variables. `NO_COLOR` therefore has no effect: use `--color never`. Use `--ascii` for terminals without Unicode |
| Output              | The report goes to standard error. Standard output belongs to your program                                                                                   |
| Live view           | Shown when the program does not write to the terminal, for example with `--stdout null --stderr null`                                                        |
| Exit code           | That of your program, or 128+N if signal N killed it. 124 timeout, 125 `highwater` failed, 126 not executable, 127 not found                                 |
| Processes left over | Killed when the program exits. Change this with `--orphans wait` or `--orphans leave`                                                                        |
| Upgrades            | The first command of a new version upgrades an older store and keeps the original, for example as `highwater.db.v1.bak`                                      |
| Permissions         | Never asks for administrator rights and never clears caches. Use `--prepare` to run your own command before each run                                         |
| Privacy             | Nothing is sent anywhere. Program arguments, names of processes and the text of benchmark files are stored. For `--env`, the names are stored but not the values                             |

## Platforms

|                         | Linux                                                      | Windows                             | macOS (experimental)                                   |
| ----------------------- | ---------------------------------------------------------- | ----------------------------------- | ------------------------------------------------------ |
| Method                  | cgroup v2, with `/proc` as fallback                        | Job object and per-process counters | `wait4` and `libproc`                                  |
| CPU time of the tree    | Exact                                                      | Exact                               | Exact, but estimated if processes outlive their parent |
| Memory peak of the tree | Exact with cgroups, otherwise sampled resident memory only | Exact, as committed memory          | Sampled resident memory only                           |
| Thread peak             | Exact with cgroups, otherwise sampled                      | Sampled                             | Sampled                                                |
| Read and write calls    | Exact                                                      | Exact                               | Not available                                          |
| Storage IO              | Exact                                                      | Not available                       | Estimated                                              |
| Single processes        | Sampled                                                    | Exact                               | Sampled                                                |
| Context switches        | Exact                                                      | Not available                       | Exact                                                  |
| Tested on               | Ubuntu 24.04 in WSL2, version 0.1.0 also in other virtual machines | Windows 11, build 26300             | GitHub Actions only                                    |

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

- [Experiments](docs/benchmarking.md): the benchmark file, order, reboots and
  resuming
- [Metrics](docs/metrics.md): what each value means on each system, and known
  gaps
- [Methodology](docs/methodology.md): how accuracy was tested, and how to choose
  an interval
- [SQL](docs/sql.md): how to read the store from Python, R or `sqlite3`
- [Changelog](CHANGELOG.md): what changed in each version
- [Release notes for 0.2.0](docs/releases/v0.2.0.md): the short version, and what
  to know before you upgrade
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
