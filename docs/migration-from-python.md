# Moving from profiler.py

```sh
# before
python profiler.py 0.1 ./program --arg value
# after
highwater run --interval 100ms -- ./program --arg value
```

Results go to `highwater.db` instead of `profiler_results.xlsx`. To get a workbook, run `highwater export -f xlsx -o results.xlsx`.

## Keep your old results

```sh
highwater import profiler_results.xlsx
```

- The workbook is only read, never changed.
- Old values keep their own names (`legacy.*`), because they were measured differently. They are never mixed with new ones.
- `Original File Size` and `Size in DB` become notes. For new runs, declare the paths with `--input` and `--output`, and `highwater` measures the sizes itself. They are then the metrics `size.input` and `size.output`.
- The exported workbook has a sheet `Legacy (Python)` with all 18 original columns. It is not the first sheet, so scripts must ask for it by name.

## What the numbers mean now

| profiler.py | highwater | Why the values differ |
|---|---|---|
| Execution Time | `time.wall` | The script started its clock after creating the process and setting up `psutil`, so it reported too little |
| Peak CPU (%) | `cpu.peak_cores` | Now in cores, for the whole tree, over windows of at least 100 ms |
| Avg CPU (%) | `cpu.avg_machine_pct`, `cpu.avg_cores` | Now total CPU time divided by wall time. It was an average of samples |
| Peak RAM | `rss.process_peak`, `rss.tree_peak`, `mem.cgroup_peak` | The script saw only the main process and only at each sample |
| Avg RAM | `rss.tree_avg` | Now weighted by time, for the whole tree |
| Peak and Avg Threads | `tasks.peak`, `tasks.avg` | Now for the whole tree |
| Peak IO Read / Write | `io.rchar`, `io.wchar` on Windows; `io.read_bytes`, `io.write_bytes` on Linux | The script lost everything after its last sample, and all IO of child processes |
| Avg IO Read / Write | `io.read_rate_avg`, `io.write_rate_avg` | The old value was the average of a growing counter and has no useful meaning |

## Other changes

- The exit code of the program is passed on. The script always ended with its own.
- Programs that end before the first sample are reported. The script crashed.
- Several runs are built in (`--runs`, `--warmup`), and `highwater compare` tells you whether a difference is more than noise.
