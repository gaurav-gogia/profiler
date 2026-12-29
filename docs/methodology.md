# Methodology

This document records how `highwater` measures and which experiments support each design choice.
Numbers below come from one machine: WSL2, kernel 6.18.58, 6 virtual CPUs, 2026-12-23, unless a section says otherwise. They are not results for native Linux.
The Linux experiments live in `prototypes/` as subcommands `e1` to `e5`.

## Phase 1 findings

### E1: cgroup accounting is accurate

| Workload | Ground truth | `cpu.stat` | Summed `wait4` rusage |
|---|---|---|---|
| 1 thread, 2.0 s | 2,000,000 µs | +0.081 % | +0.066 % |
| 4 threads, 0.5 s each | 2,000,000 µs | +0.261 % | +0.229 % |

- Part of each difference is real: process start-up and exit also use CPU, and the ground truth excludes them.
- `memory.peak` was 205,532 KiB after touching 204,800 KiB.
- Re-executing through `systemd-run --user --scope -p Delegate=yes` works from a shell that sits in a root-owned cgroup.
- `cpu.stat` is available without enabling the `cpu` controller.

### E2: exit accounting is exact, with one exception

| Case | Written bytes counted | Error |
|---|---|---|
| IO immediately before exit | 1,234,567 | 0 |
| 3 children and 6 grandchildren | 900,000 | 0 |
| 2 orphans that outlive the main process | 200,000 | 0 |
| Target ignores `SIGCHLD` | 0 of 200,000 | **all child IO lost** |

- When a process ignores `SIGCHLD`, the kernel reaps its children without adding their usage to the parent. IO, page faults, context switches and rusage CPU of those children are lost.
- `cpu.stat` is not affected: it reported 102,225 µs while rusage reported 1,609 µs.
- **Consequence:** `highwater` compares `cpu.stat` with rusage after every run. If rusage is clearly lower, rusage-based and IO totals are reported as lower bounds (`estimated`) with a warning, not as `exact`.
- The dynamic loader reads about 6 KiB before `main`. That is real target IO and is included in `io.rchar`.
- `ru_maxrss` has a floor of about 2 MiB, set by the shim. Smaller targets are reported at the floor.

### E3: timer behaviour

Lateness against absolute `timerfd` deadlines, with 1 ns timer slack:

| Interval | Idle p50 / p99 | Idle missed | All CPUs busy p99 | Busy missed |
|---|---|---|---|---|
| 1 ms | 41 / 67 µs | 0 of 3000 | 918 µs | 845 of 3000 |
| 5 ms | 78 / 154 µs | 0 of 600 | 4,856 µs | 106 of 600 |
| 10 ms | 167 / 285 µs | 0 of 300 | 9,657 µs | 4 of 300 |

- 1 ms works on an idle machine. It is not reliable when the target uses every CPU.
- The default stays at 10 ms. Late and missed ticks are always reported, and rates use real elapsed time.
- Timer slack made no consistent difference.

### E4: cost of one sample

| Tier | 1 process | 10 processes | 100 processes |
|---|---|---|---|
| Fast: three cgroup files | 4.1 µs | 3.3 µs | 3.6 µs |
| Slow: reopen `/proc` files | 34 µs | 147 µs | 2,603 µs |
| Slow: cached file descriptors | 2.8 µs | 36 µs | 396 µs |

These are medians in a tight loop with warm caches.

- **Consequence:** the slow tier caches file descriptors and adapts its cadence to its measured cost.

### E5: effect on the target is not resolved

40 interleaved repetitions of a fixed workload of roughly 100 to 300 ms:

| Workload | Full profiling vs unprofiled, median ratio | 95 % confidence interval |
|---|---|---|
| CPU only | 1.025 | 0.992 to 1.061 |
| Page faults only | 0.992 | 0.877 to 1.030 |

- No effect was detected, but the intervals are far wider than 1 %. Unprofiled runs alone had a standard deviation of about 40 % of their median.
- **The goal of less than 1 % runtime inflation is therefore neither confirmed nor refuted.** It needs a quiet native Linux machine.
- Sampler CPU at 10 ms was 0.76 to 0.81 % of one core with the fast tier only, and 1.09 to 1.19 % when the slow tier reopened files every fifth tick. The second figure misses the 1 % goal, which is why descriptors are cached.
- A tick costs about 76 µs in real use against 4 µs in a tight loop. Waking up with cold caches dominates, not the reads.

## Phase 2 findings

- **CPU rates use windows of at least 100 ms.** `cpu.stat` advances for a running thread only on scheduler ticks. One fully busy thread read as 0.74 to 1.17 cores over 10 ms windows, and 0.97 to 1.02 over 100 ms windows. Shorter windows would report peaks that never happened.
- **The profiler moves itself into a systemd scope** with a D-Bus call through `busctl` instead of re-executing itself through `systemd-run`. A failure then falls back to `/proc` mode with a warning.
- **The integration tests check these against known workloads in both backends:** CPU time, IO bytes, process trees, orphans, short-lived processes, memory spikes, exit codes, signals and timeouts.
- **The target sees the same** descriptors, descriptor limit, environment, ignored signals and output as without profiling.

Cross-check against GNU `time`, which reports CPU time in 10 ms steps, from separate runs:

| Workload | CPU, highwater | CPU, GNU time | Largest RSS, highwater | Largest RSS, GNU time |
|---|---|---|---|---|
| 2 threads, 500 ms each | 1.004 s | 0.990 s | 1.9 MiB | 1.9 MiB |
| Touch 150 MiB | 0.105 s | 0.090 s | 151.7 MiB | 151.7 MiB |
| 13 processes | 0.265 s | 0.250 s | 1.9 MiB | 2.0 MiB |
| 100 short-lived processes | 0.026 s | 0.010 s | 1.9 MiB | 2.0 MiB |

## Phase 4 findings

- **The budget of the slow tier counts CPU time, not elapsed time.** With elapsed time, waiting for a busy CPU looked like cost, so a saturated machine got one RSS sample per second. One run of a tree of about 180 processes then reported a peak of 46 MiB, while others reported about 130 MiB. After the change, three runs reported 109 to 141 MiB.
- Fewer than 5 RSS samples in a run longer than 0.5 s now cause a warning.

**The live view has no measurable effect on the program.** 30 pairs of runs in random order on WSL2, each a fixed amount of single-threaded work, with the median of the paired ratios (on / off) and its 95 % bootstrap interval:

| Measure | Live view on | Off | Ratio | Interval |
|---|---|---|---|---|
| Wall time | 1,291.9 ms | 1,289.2 ms | 0.997 | 0.976 to 1.005 |
| CPU time of the program | 1,320.3 ms | 1,315.5 ms | 0.999 | 0.976 to 1.006 |
| CPU time of the profiler | 5.9 ms | 5.0 ms | 1.160 | 1.080 to 1.201 |

This compares two profiled runs. It says nothing about the cost of profiling itself, which is still open.

## Phase 5 findings: Windows

Measured on Windows 11 build 26300 with 16 logical CPUs, while other programs were running. The experiments are in `prototypes/src/bin/win.rs`.

| Question | Result |
|---|---|
| How fine is the CPU time of a job object? | Steps of exactly 15.625 ms. Too coarse for short runs and for rates |
| Can cycle counters be used as CPU time? | Yes, if the time stamp counter runs at a constant rate. A thread that was busy for 300 ms read 0.46 to 0.56 % below wall time; the coarse clock read -1.0 to +4.2 % |
| Do counters survive the exit of a process? | Yes, through an open handle: CPU time, peak working set and IO |
| Are job IO totals exact? | Yes: 4,000,000 of 4,000,000 bytes, a child included |
| Can every process be opened in time? | 201 of 201 processes that exited at once were opened from job messages |
| What does counting threads cost? | 5.9 ms for the whole machine, but about 3 µs per thread for the processes of the job |
| How good is the high-resolution timer? | Late by 0.29 ms (median) and 0.57 to 0.71 ms (p99) at 1 to 10 ms |

Consequences:

- **CPU time comes from the cycle counters of every process.** Job accounting is the fallback, labelled `estimated`, if a process could not be opened or the counter rate is not constant.
- **The target starts suspended and joins the job before it runs any code.** The plan proposed to create it inside the job instead. That would have meant replacing the program lookup and argument quoting of the Rust standard library.
- **One sample costs about 50 µs for a single process,** against 25.8 ms with `psutil`.
- An empty process costs 8.7 ms of CPU time on this machine. It is part of every total.

Comparison with `profiler.py` at 50 ms, for metrics with the same definition, from separate runs:

| Workload | Metric | profiler.py | highwater |
|---|---|---|---|
| Hold 100 MiB for 1.5 s | Execution time | 1.837 s | 1.830 s |
| Hold 100 MiB for 1.5 s | Peak RSS of the main process | 103.81 MiB | 103.82 MiB |
| 19 ms program that writes 12,345,678 bytes | Written bytes | Crashed | 12,345,678 |

## macOS: designed from the kernel source, tested only in CI

The backend was written without a Mac. Its only tests run on the virtual Macs of GitHub Actions, and there are no measurements of its overhead. The design rests on [Apple's published kernel source](https://github.com/apple-oss-distributions/xnu), read on 2026-12-23:

| Question | Finding in the source |
|---|---|
| Does `wait4` include descendants? | Yes, those that were reaped by their parent. When a parent exits, the kernel first reaps the zombies it left behind, so these count too (`kern_exit.c`, `ruadd`) |
| Who gets the usage of orphans? | launchd. There is no equivalent of a child subreaper, so it has to be sampled |
| Can an orphan still be recognized? | Yes. `p_puniqueid` and `p_orig_ppidversion` name its original parent after launchd has adopted it (`kern_proc.c`, `kern_fork.c`). `highwater` must have seen that parent, so it looks for new processes at every fork and not only at every sample |
| What if a parent ignores `SIGCHLD`? | `wait4` leaves its children out, `proc_pid_rusage` counts them twice (`kern_exit.c`, `update_rusage_info_child`). The total is therefore `wait4` plus half of the difference, and `estimated`. Runs on GitHub Actions show the same: about 2 ms and 204 ms for children that used 100 ms |
| Can a zombie still be read? | Yes, `proc_pid_rusage` returns the saved usage (`proc_info.c`) |
| Can other users' processes be read? | No, only by root (`proc_security_policy`) |
| Are bytes per system call counted? | No such counter was found in `rusage_info`, only storage IO |

`proc_pid_rusage` reports CPU time in ticks of the Mach clock, and `highwater` converts them. `crates/highwater/tests/macos.rs` checks the design against known workloads. CI runs it on Apple silicon and on Intel.

## Telling boots apart

Checked on 2026-12-29. `highwater` compares an identity of the boot, not the boot time, because the reported boot time can move when the clock is set.

| System | Identity | Status |
|---|---|---|
| Linux | `/proc/sys/kernel/random/boot_id`, a random id that the kernel creates once per boot | Changed after `wsl --shutdown` on WSL2, as expected |
| Windows | `BootId` in the data that Windows shares with every process. [Microsoft](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntddk/ns-ntddk-kuser_shared_data) describes it as "incremented for each boot attempt by the OS loader" | Equal for all runs in one boot. Not yet compared across "Restart", "Shut down" with Fast Startup, and hibernation |
| macOS | `kern.bootsessionuuid` | Tested only in CI |

What a new boot does not guarantee:

- In a virtual machine, the caches of the host survive a reboot of the guest.
- The state of an SSD, the layout of the file system and the temperature stay as they were.
- The system itself reads files after a boot, and may load files of programs that are used often.

`highwater` also knows only the runs in its own store. If the inputs are declared with `--input`, it recognizes them by path, size and time of the last change, whatever command reads them. Without that it compares whole commands, and does not notice if another command read the same file.

The reports therefore say "first on this input since boot" or "first of this command since boot", and never "cold".

## Do declared paths change the result?

Checked on 2026-12-29 with 30 pairs of runs in random order. Each pair ran the same workload of 150 ms once with a declared folder of 1000 files and once without. The table shows the median ratio with its 95 % bootstrap interval.

| Metric | Windows 11 | WSL2 |
|---|---|---|
| Wall time | +0.01 % (−0.13 to +0.12) | +0.06 % (−0.10 to +0.10) |
| CPU time | +0.03 % (−0.09 to +0.19) | +0.01 % (−0.03 to +0.07) |
| RSS peak, tree | 0.00 % (0.00 to 0.00) | +0.09 % (−0.19 to +0.47) |

No effect was found. The workload did not read the declared files, so this does not show what the scan does to a program that starts with cold caches.

## Do process records change the result?

Checked on 2026-12-29 with 40 pairs of runs in random order, one with and one without `--no-processes`. The table shows the median change caused by the records, with its 95 % bootstrap interval.

| Workload | Metric | Windows 11 | WSL2 |
|---|---|---|---|
| 100 processes, one after the other | Wall time | +0.3 % (−0.9 to +0.9) | +5.4 % (−6.2 to +13.1) |
| | CPU time | +0.3 % (−0.1 to +0.8) | −1.1 % (−3.3 to +1.6) |
| | CPU time of `highwater` | +50 % (+49 to +51) | +12 % (+6 to +22) |
| 31 processes in a tree | Wall time | +1.0 % (−2.0 to +3.4) | −0.8 % (−4.5 to +4.5) |
| | CPU time | +0.1 % (−1.2 to +1.7) | 0.0 % (−0.1 to 0.0) |
| | CPU time of `highwater` | +86 % (+82 to +94) | +13 % (+4 to +21) |
| 1 process, 150 ms | Wall time | 0.0 % (−0.2 to +0.2) | −0.5 % (−3.4 to +3.6) |
| | CPU time | −0.8 % (−1.7 to −0.1) | 0.0 % (0.0 to +0.1) |
| | CPU time of `highwater` | +7 % (+4 to +8) | +12 % (+2 to +21) |

- **No effect on the measured program was found.** On WSL2 the wall time was too noisy to rule out a few percent.
- Two intervals did not contain zero, although nothing was expected: the CPU time of the single process on Windows in the table, and the peak RSS of the tree on Windows (−3.5 %, −5.7 to −0.6). Neither came back with more pairs: −0.3 % (−0.9 to +0.8) in 60 pairs, and 0.0 % (−1.6 to +2.2) in 120 pairs. Among this many intervals, some miss by chance.
- **`highwater` itself works more on Windows,** about 0.15 ms per process, because it asks for the name, the parent and the counters of each. This time is not part of the program's CPU time. Use `--no-processes` for programs that start thousands of processes.

## Statistics

| Method | Used for | Source |
|---|---|---|
| Median with a percentile bootstrap interval, 10,000 resamples, fixed seed | Every group of runs | Efron and Tibshirani, An Introduction to the Bootstrap, 1993 |
| Ratio of medians, with an interval made the same way | Change in percent | Same |
| Mann-Whitney U test, two-sided. Exact for small groups without ties, otherwise approximated | The p-value of a comparison | Mann and Whitney, 1947 |
| Median of the ratios within each round, with a percentile bootstrap interval over the rounds | Change in percent, for runs of one experiment | Box, Hunter and Hunter, Statistics for Experimenters, 2005, for the use of blocks |
| Wilcoxon signed-rank test, two-sided. Exact for up to 200 rounds, also with ties | The p-value of such a comparison | Wilcoxon, Individual comparisons by ranking methods, 1945 |
| Cliff's delta: from -1 (every run is below every run of the baseline) to 1 | Size of a difference without a unit | Cliff, Psychological Bulletin, 1993 |
| Holm's correction over all tests of one command | Many comparisons at once | Holm, Scandinavian Journal of Statistics, 1979 |
| 2.8 standard errors of the logarithm of the ratio | "These runs could show changes from about ..." | Bloom, Evaluation Review, 1995 |
| Mann-Kendall test, from 8 runs, at p below 0.01 | Warning if values rise or fall from run to run | Mann, 1945; Kendall, Rank Correlation Methods, 1975 |
| Values more than 1.5 interquartile ranges outside the quartiles | Warning about unusual runs. They stay in the statistics | Tukey, Exploratory Data Analysis, 1977 |

A difference gets the verdict `lower` or `higher` if three things hold: the corrected p-value is below 0.05, the interval does not contain "no change", and the median changed by at least `--min-effect` (1 % by default). `equal` means that every single value is the same. Everything else is `inconclusive`, which does not mean that there is no difference.

**Why a correction?** Each test has a chance of up to 5 % to find a difference that does not exist. With 20 tests, one false finding is likely. Holm's method keeps the chance of any false finding in the whole command at 5 %. The price is that every additional metric or configuration needs stronger evidence. Name the metrics that matter with `--metric` before you look at the results. `--correction none` judges every test on its own.

**How many runs?** The smallest p-value depends only on the number of runs. With 5 runs on each side it is 0.008, which is enough for 6 tests. With 8 runs it is 0.00016, which is enough for more than 300. If the runs are too few for any verdict, `compare` says so.

### Comparing round by round

`highwater bench` runs every configuration once per round, unless the order is `sequential`. Two configurations are then compared within each round: the change is the median of these ratios, and the test is the Wilcoxon signed-rank test of their logarithms. If a value is zero or negative, the test uses the differences instead. What slows down the whole machine for a while hits both sides of a round, and cancels out.

Groups are compared this way only if all of this holds. Otherwise they are compared as a whole, as described above, and a warning names the reason:

- All runs belong to experiments with rounds.
- Every round has exactly one counted run of each of the two configurations. A run that is marked, or that was repeated later, does not count.
- There are enough rounds to find anything. With 6 rounds, the smallest possible p-value is 0.031. Each further round halves it.

The decision never looks at the measured values. Choosing the method that finds more would produce false findings. Each comparison says which method it used, in the column `paired` of the exports.

Simulated on 2026-12-29 with the code of `highwater` itself, 1000 experiments per question:

| Question | Round by round | As a whole |
|---|---|---|
| How often is a real difference of 8 % found, if the speed of the machine varies by up to 30 %? | 95.3 % | 23.0 % |
| How often does any of 4 identical candidates get a verdict? The goal is at most 5 % | 2.8 % | Not simulated here |
| How often does the 95 % interval contain the true change? | 94.7 % | Not simulated here |

`tests/stats.rs` repeats this simulation and compares the p-values with SciPy 1.16.1. The simulated machine changes from round to round and not within one. A disturbance that hits only one run of a round does not cancel out.

### The regression check

`compare --fail-on METRIC:PERCENT` asks a different question than a verdict: not whether there is a change, but whether the metric got worse by more than a limit.

| Outcome | Condition | Exit code |
|---|---|---|
| Worse | The corrected p-value is below 0.05, and the whole 95 % interval of the change lies beyond the limit | 1 |
| Not worse | The whole interval lies within the limit, and there are enough runs for a p-value below 0.05 | 0 |
| Unclear | Everything else, also if a value is missing | 3 |

With several checks, one that is worse decides, then one that is unclear. More is worse, except for `rate.input` and `size.saved_pct`. If the baseline is zero there is no percentage, and any significant increase is worse. With fewer than 4 runs on each side the outcome is always unclear, even if all values are equal.

Simulated on 2026-12-29 with the code of `highwater` itself: 10 runs on each side with skewed noise, 1000 experiments per question. `tests/stats.rs` repeats it.

| Question | Result |
|---|---|
| How often is any of 4 identical candidates called worse, with a limit of 0 %? | 2.3 % |
| How often is a candidate called worse that is exactly at the limit of 5 %? | 2.0 % |
| How often is a candidate called not worse that is just beyond the limit? | 1.4 % |
| How often is a candidate found that is 15 % slower, with a limit of 5 %? | 98.4 % |
| How often is an identical candidate cleared, with a limit of 10 %? | 98.9 % |

Real noise is often larger than in this simulation. The outcome is then more often unclear, not more often wrong, as long as the runs are independent.

### How well it works

This section is about groups that are compared as a whole. Simulated on 2026-12-29 with a separate implementation of the same methods in Python: 5 to 20 runs, with bell-shaped, skewed and two-peaked values. Each case had 4000 experiments with 1000 resamples, and 2000 for the last question.

| Question | Result |
|---|---|
| How often does the 95 % interval of the median contain the true median? | 93.0 to 93.6 % with 5 runs, about 92 % with 8, 93.4 to 94.0 % with 10 |
| The same for the change between two groups | 95.6 to 97.0 % |
| How often do identical configurations get a verdict? | At most 4.1 % of the experiments with Holm's correction. About 10 % with 5 configurations and no correction |
| How often is a change of the "could show" size found? | Mostly 70 to 81 % of the experiments, 61 % in the worst case and 98 % in the best, for a single test |

- The intervals are therefore slightly too narrow, and the "could show" size is only a rough guide. Both statements assume that the runs are independent, which a machine that slowly gets warmer violates.
- The intervals are not corrected for many comparisons.
- `tests/stats.rs` compares the methods with SciPy 1.16.1 on fixed data, and repeats a small version of the simulation.

### Limits

- Compare runs from one machine, one version of `highwater`, one backend and one interval. `compare` warns if they differ.
- Runs of the baseline followed by runs of the candidate cannot tell a slower program from a machine that became slower. Alternate between them, for example with [`highwater bench`](benchmarking.md).

## Charts

`highwater report` draws these charts. The numbers come from the same calculation as the exports, and every chart states its run counts, its units and the meaning of its marks.

| Chart | Shows | Rules |
|---|---|---|
| By group | Every run as a dot, below it the median with its 95 % interval | Dots are moved up and down a little, so that equal runs do not hide each other. At most 40 groups |
| Trade-off | The medians of the first two main metrics against each other | From 2 to 6 groups |
| Over time | CPU, resident memory, bytes read and written of the repeated runs, with their median | At most 6 groups and 30 runs of each, spread evenly over the group |
| Order | Every run by its position in time, with a ring around the first run since boot | From 3 runs and up to 6 groups |
| Processes | Start and end of every process | Only in a report about one run. The 40 processes with the most CPU time |

- **Axes start at zero** if the smallest value is at most half of the largest. Otherwise they start higher, and the chart says so. An axis covers at least 2 % of its values, because the noise between nearly equal runs would otherwise fill the whole chart.
- **Values over time** are rates over windows of at least 100 ms, except for memory. A line has at most 300 points, and keeps the smallest and the largest value of each stretch.
- **The median over time** divides the length of the longest run into 150 parts. In each part it is the median of the means of the runs that were still going. It ends when fewer than half of the runs were left, because it would then describe only the slow ones. It is a guide for the eye, not a statistical test.
- **Colors** are those of Okabe and Ito, which people with a color vision deficiency can tell apart. Every color also has its own shape.

## Large stores

Measured on 2026-12-30 with version 0.2.0 on Windows 11 with 16 logical CPUs and a store of 10,000 runs. Each value is the median of 3 runs:

| Command | Time | Memory |
|---|---|---|
| `list` | 1.8 s | 88 MiB |
| `export -f csv` | 2.6 s | 159 MiB |
| `export -f json --by label`, 5 groups | 4.2 s | 219 MiB |
| `export -f xlsx --by label`, 5 groups | 10.8 s | 939 MiB |
| `report --by label`, 5 groups | 4.2 s | 94 MiB |
| `report --by command`, 500 groups | 9.9 s | 103 MiB |

Both reports have about 2.4 MB. Their tables show at most 1000 rows and say so.

Groups of more than 1000 runs are resampled less often, but at least 1000 times. A run never stores more than 131,072 samples: if a run is longer, the sampler keeps every second sample and halves its rate. A workbook contains at most 2000 points per time series unless `--samples-per-run` says otherwise. The smallest and the largest value of each stretch are kept, and the sheet `Checks` says that points were left out.

## Status of the accuracy goals

| Goal | Status, on WSL2 and Windows 11 only |
|---|---|
| CPU time error within 1 % for workloads of at least 1 s | Met |
| Zero-byte error for `rchar` and `wchar` | Met. If the target ignores `SIGCHLD`, the loss is detected and reported |
| Profiler CPU below 1 % of one core at 10 ms | Met for one process on WSL2: 0.4 % over 1.3 s, 0.96 % over 3 s in an earlier test. Exceeded on short runs and trees, for example 2.06 % for 29 processes over 0.13 s, and 2.1 % for 16 processes over 0.19 s on Windows |
| Runtime inflation below 1 % | Unresolved, needs a quiet native Linux machine |

All 85 Linux tests of version 0.1.0 also passed on 2026-12-24 in two Hyper-V virtual machines outside WSL2: Ubuntu 24.04 with kernel 7.0 and Fedora 40 with kernel 6.14. Physical Linux machines are still untested.

## Choosing an interval

- **The interval matters only for `sampled` values.** Totals, `exact` peaks and the wall time do not depend on it.
- **Shorter is not always better.** It finds shorter peaks, but the profiler then disturbs the program more.
- The default of 10 ms suits most programs. Use 100 ms or more for runs of many minutes.
- `highwater calibrate -- <program>` automates the protocol that `sampling_rate.md` describes: it runs the program at intervals from 250 ms to 2 ms in rotating order, rejects those that clearly slow it down, and recommends the longest one whose peaks agree with the finest.
