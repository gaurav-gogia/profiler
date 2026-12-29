# Metrics

The ids below are used in JSON, in CSV and with `highwater compare --metric`. `highwater run -v` shows all of them.

## Quality

| Label | Meaning |
|---|---|
| `exact` | Kernel accounting that covers the whole run |
| `sampled` | Derived from periodic samples. Events between samples can be missed |
| `estimated` | Approximate by nature, or known to be incomplete |
| `unavailable` | Not measured. The reason is stored instead of a value |

## Sources

| Metric | Meaning | Linux, cgroup | Linux, `/proc` | Windows | macOS |
|---|---|---|---|---|---|
| `time.wall` | Start to exit of the main process | Monotonic clock, includes fork and exec | Same | Performance counter, from the moment the created process may run | Monotonic clock, includes the start of the process |
| `cpu.total` | CPU time of the tree | `cpu.stat` | `wait4` | Cycle counter of every process | `wait4`, plus samples for orphans |
| `cpu.user`, `cpu.system` | Division of that time, always `estimated` | `cpu.stat` | `wait4` | Job accounting. Unavailable below 156 ms of CPU time | `wait4` |
| `cpu.avg_cores` | `cpu.total` / wall time | Derived | Derived | Derived | Derived |
| `cpu.avg_machine_pct` | The same as a share of all CPUs | Derived | Derived | Derived | Derived |
| `cpu.peak_cores`, `cpu.p50_cores`, `p95`, `p99` | CPU use over windows of at least 100 ms | Sampled | Sampled | Sampled | Sampled |
| `mem.cgroup_peak` | Peak memory charged to the tree | `memory.peak` | – | Peak **commit** of the job | – |
| `mem.swap_peak` | Peak swap | `memory.swap.peak` | – | – | – |
| `rss.tree_peak`, `rss.tree_avg`, `rss.tree_p95` | Resident memory summed over all processes | Sampled | Sampled | Sampled working sets | Sampled |
| `rss.process_peak` | Peak of the largest single process | `ru_maxrss` | `ru_maxrss` | Peak working set | `ru_maxrss` |
| `tasks.peak` | Most threads at one time | `pids.peak` | Sampled | Sampled | Sampled |
| `tasks.avg`, `procs.peak`, `procs.avg` | Threads and processes over time | Sampled | Sampled | Sampled | Sampled |
| `io.rchar`, `io.wchar`, `io.syscr`, `io.syscw` | Bytes and calls of read and write system calls | `/proc` io | `/proc` io | Job accounting | – |
| `io.read_bytes`, `io.write_bytes` | Bytes that reached or left storage | `/proc` io | `/proc` io | – | `proc_pid_rusage`, always `estimated` |
| `io.*_rate_avg`, `io.*_rate_peak` | Total / wall time, and the peak over 100 ms windows (`estimated`) | Derived | Derived | Derived | – |
| `faults.total` | All page faults | `wait4` | `wait4` | Job accounting | `wait4` |
| `faults.minor`, `faults.major`, `ctxsw.*` | Page faults by kind, context switches | `wait4` | `wait4` | – | `wait4` |
| `oom.kills` | Processes killed because memory ran out | `memory.events` | – | – | – |
| `sampling.*` | Samples, achieved interval, lateness, missed ticks | Sampler | Sampler | Sampler | Sampler |
| `profiler.*` | What `highwater` itself used | Own clocks | Own clocks | Own clocks | Own clocks |

A dash means `unavailable`.

## Sizes of inputs and outputs

A run has these metrics only if you declare paths with `--input` or `--output`. `highwater` never guesses them from the arguments of the program.

| Metric | Meaning | Quality |
|---|---|---|
| `size.input` | Length of all input files before the run | `exact` |
| `size.output` | Length of all output files after the run, including what was there before | `exact` |
| `size.output_growth` | The same minus the length before the run | `exact` |
| `size.output_allocated`, `size.output_growth_allocated` | Space on the disk instead of length | Always `estimated` |
| `size.growth_per_input` | Output growth / input size | As its parts |
| `size.saved_pct` | 1 − that ratio, in percent | As its parts |
| `rate.input` | Input size / wall time | As its parts |
| `cpu.per_input_byte` | CPU time / input size. Shown per GiB, stored per byte | As its parts |
| `io.write_amplification` | `io.write_bytes` / output growth. Unavailable on Windows | As its parts |

Several inputs or outputs are added up. The report and JSON also show each path on its own.

When and how the sizes are measured:

- The first scan runs after `--prepare` and directly before the program starts. The second one runs after its last process has ended. Neither is part of any other metric.
- An output that does not exist yet counts as 0 bytes. An input that does not exist is an error.
- A size is `estimated` if some entries could not be read or disappeared during the scan, or with `--orphans leave`, because a process may still be writing. If a path cannot be read at all, the size is `unavailable`.

| Case | Length | Space on the disk |
|---|---|---|
| Sparse or compressed by the file system | Full length | What the file system reports |
| Clone or reflink of another file | Full length for each copy | Full for each copy, so the sum is too high |
| Several hard links to one file | Once per declared path | Once per declared path |
| Symbolic link or junction | Not followed, 0 bytes. Only the declared path itself may be a link | The same |
| Directory | Its files count, its own entry does not | The same |
| Alternate data streams on Windows | Not counted | Not counted |

## Single processes

Every run stores what each of its processes used, unless it was started with `--no-processes`. `show --processes`, `report` and `export --processes` show it. Only the name of a process is stored, never its arguments, because they can contain secrets.

| Value | Linux | Windows | macOS |
|---|---|---|---|
| Quality | `sampled` | `exact`, or `estimated` if the processor has no constant cycle counter | `sampled` |
| Processes that are listed | Those that a sample saw, and the main process | All | Those that were noticed |
| Name | At most 15 characters. A program can choose it | File name of the program | File name of the program |
| CPU time | Last sampled value, in steps of 10 ms. Final for the main process | Final, from the cycle counter | Last sampled value |
| Largest RSS | Largest sampled value | Peak working set | Largest sampled value |
| Bytes read and written | Last sampled value, and only for processes that have not waited for a child yet | Final | – |

- **The usage of a process never includes its children.**
- **Not attributed** is the CPU time of the run minus that of all listed processes. On Linux and macOS it holds the processes that no sample saw, and what the others used after their last sample. Processes are read about every 50 ms, so programs that start many short processes have a large part here. If it is 1 % or more, the report says so.
- **A sampled 0 can mean "too little to see".** An assembler that writes its whole output just before it exits can show 0 bytes written.
- **On Linux, a process that waited for a child has no bytes of its own.** The kernel then adds those of the child to it, and they cannot be told apart. Shells and `make` therefore show `n/a`.
- At most 16,384 processes of a run are listed. The others are counted, and their usage is part of all totals.
- Runs of versions before 0.4.0 have no list. Reports say "not recorded".

## What to watch out for

- **Space on the disk can still change after the run.** Some file systems decide late where to store data, and `highwater` does not force them, because that would disturb the next run.
- **Scanning a large folder takes time.** With 50,000 to 100,000 small files a scan took about 50 µs per file on Windows and 2.4 µs in WSL2. It also brings names and sizes, but not contents, of the files into memory.

- **Memory charged is not RSS.** On Linux it includes page cache and kernel memory. On Windows it is committed memory, which includes pages the program never touched.
- **Summed RSS counts shared pages once per process.** For many processes of the same program it is clearly higher than the memory really used.
- **`rss.process_peak` on Linux has a floor of about 2 MiB,** the size of the helper process that starts the program. For smaller programs the sampled value is shown.
- **`io.rchar` and `io.wchar` include everything read and written,** such as pipes, terminals and cached files. On Windows they cover all kinds of handles. Do not compare them between systems.
- **Buffered writes count for `io.write_bytes` when memory pages become dirty,** not when the disk is written.
- **CPU time on Windows excludes interrupts.** In a test with one busy thread it was 0.5 % below wall time.

## Known gaps

| Case | Effect |
|---|---|
| Linux: a program ignores `SIGCHLD` | IO, page faults and context switches of its children are lost. `highwater` detects this, warns, and labels them `estimated` |
| Linux without a cgroup | Memory and thread peaks are only sampled. `highwater doctor` explains how to get a cgroup |
| Windows: a process cannot be opened | CPU time falls back to job accounting, in steps of 15.6 ms, and a warning says so |
| Windows: a program starts a process outside its job | The attempt fails unless the program handles it, because the job does not allow it |
| Windows: `--timeout` | Kills at once. There is no way to ask a console program to exit without also asking others on the same console |
| macOS: a process outlives its parent | macOS gives its usage to no one, so its CPU time comes from the last sample. CPU time, page faults and context switches are then `estimated`, with a warning |
| macOS: a process loses its parent within about a millisecond, as daemons do | It is usually recognized by the id of its original parent. If that parent was gone too fast, the process is neither measured nor stopped, and a warning names its pid |
| macOS: a process outlives its parent and ends between two samples | It can be missed without a warning |
| macOS: a process ignores `SIGCHLD` | `wait4` leaves its children out, and the samples count them twice. `highwater` corrects `cpu.total` for that and labels it `estimated`. CPU peaks and percentiles may be too high, page faults and context switches are lower bounds. A warning says so |
| macOS: a process belongs to another user, for example through `sudo` | It cannot be sampled, and a warning says so |
| macOS: storage IO of child processes | IO after the last sample of a child is lost, so the totals are always `estimated` |
| Work done by services on behalf of the program | Not measured on any system, for example a database server or Docker |
