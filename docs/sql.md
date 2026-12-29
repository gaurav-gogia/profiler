# Reading the store with SQL

`highwater.db` is an SQLite file. Python, R and the `sqlite3` program can read it directly.

Use the views below, not the tables. The tables can change with every version. The views whose names start with `v1_` keep their columns. A later version may add columns at the end, or add `v2_` views next to them, so name the columns you need instead of using `SELECT *`.

Open the file read-only, so that a mistake cannot damage your results:

```python
import sqlite3

db = sqlite3.connect("file:highwater.db?mode=ro", uri=True)
rows = db.execute("""
    SELECT r.label, m.value / 1e9 AS seconds
    FROM v1_runs r JOIN v1_metrics m USING (run_id)
    WHERE m.metric_id = 'time.wall' AND r.warmup = 0 AND r.faulty = 0 AND r.stale = 0
    ORDER BY r.run_id
""").fetchall()
```

## Views

| View | One row per | Columns |
|---|---|---|
| `v1_runs` | Run | See below |
| `v1_metrics` | Run and metric | `run_id`, `metric_id`, `value`, `unit`, `quality`, `source` |
| `v1_samples` | Run and sample | `run_id`, `seq`, `t_ns`, `late_ns`, `cpu_us`, `mem_bytes`, `tasks`, `procs`, `rss_bytes`, `rchar`, `wchar` |
| `v1_processes` | Run and process | `run_id`, `seq`, `parent_seq`, `pid`, `name`, `first_ns`, `last_ns`, `cpu_ns`, `rss_peak_bytes`, `read_bytes`, `written_bytes`, `quality` |
| `v1_configurations` | Set of identical runs | `program`, `args`, `cwd`, `input_key`, `runs`, `used`, `warmups`, `faulty`, `stale`, `boots`, `first_since_boot`, `first_run_id`, `last_run_id` |
| `v1_notes` | Run and note | `run_id`, `key`, `value` |
| `v1_tags` | Run and tag | `run_id`, `tag` |
| `v1_warnings` | Run and warning | `run_id`, `seq`, `text` |
| `v1_hosts` | Machine | `host_id`, `os`, `kernel`, `cpu_model`, `cpus`, `governor`, `virtual_machine` |
| `v1_sizes` | Run, declared path and moment | `run_id`, `name`, `role`, `path`, `moment`, `state`, `kind`, `logical_bytes`, `allocated_bytes`, `files`, `directories`, `links`, `others`, `shared_links`, `newest_mtime_ns`, `errors`, `changed`, `scan_ns`, `detail` |
| `v1_experiments` | Experiment | `experiment_id`, `name`, `directory`, `ordering`, `seed`, `reboot`, `started_at`, `planned_runs`, `runs` |
| `v1_experiment_runs` | Run of an experiment | `run_id`, `experiment_id`, `position`, `block`, `repeated_later` |
| `v1_factors` | Run and matrix key | `run_id`, `name`, `value`, `number` |

What to know about the values:

- **`value` is `NULL` if a metric could not be measured.** `quality` is then `unavailable`, and `source` holds the reason. Never read it as zero.
- Values are in the unit that the `unit` column names. [Metrics](metrics.md) explains each metric.
- The counters in `v1_samples` are cumulative. `procs`, `rss_bytes`, `rchar` and `wchar` are `NULL` in samples that did not read them.
- In `v1_processes`, `seq` 0 is the main process, and `parent_seq` is the `seq` of the parent. Times count from the start of the run. The usage of a process does not include its children. A value is `NULL` if it is not known. If `quality` is `sampled`, processes can be missing and values can be too low, see [Metrics](metrics.md#single-processes).
- `used` in `v1_configurations` counts runs that are neither warmups nor marked.
- `moment` in `v1_sizes` is `before` or `after`. `state` is `measured`, `missing`, `partial` or `unreadable`. The sizes are `NULL` if the path was unreadable, and too small if it was `partial`.
- `block` in `v1_experiment_runs` is the round of the run, warmups included. It is `NULL` if the order was `sequential`.
- `repeated_later` is 1 if the run failed or was interrupted, and was measured again at the same `position`. Leave such runs out.
- `value` in `v1_factors` is the text that the program got. `number` is `NULL` if the benchmark file has no number there.
- `runs` in `v1_experiments` counts every stored run, also those that were repeated later. It can be larger than `planned_runs`.

## Columns of `v1_runs`

| Column | Meaning |
|---|---|
| `run_id`, `group_id` | The run, and the number shared by all repetitions that one command started |
| `warmup` | 1 for a warmup run |
| `label`, `started_at` | Imported runs keep their local time. All other times are UTC |
| `program`, `args`, `cwd` | `args` is a JSON array |
| `backend`, `interval_ns`, `tool_version`, `host_id` | How and where it was measured |
| `exit_code`, `exit_signal` | One of them is set. Both are `NULL` for imported runs |
| `timed_out`, `partial` | 1 if the run was stopped by its time limit or by Ctrl-C |
| `faulty`, `stale` | 1 if the run has this mark |
| `boot_id`, `boot_source`, `uptime_ns` | Which boot of the machine it was. All `NULL` for imported runs and for runs of version 0.1.0. If only `boot_id` is `NULL`, `boot_source` says why |
| `input_key` | Identity of the declared inputs: path, size, number of files and time of the last change. `NULL` without inputs, or if one of them could not be read completely |
| `config_repeat` | Counts identical runs, starting at 1. Runs are identical if program, arguments, directory and `input_key` are equal |
| `boot_run` | Counts all runs since the boot |
| `boot_repeat` | Counts the runs with the same `input_key` since the boot, whatever their command was. Without an `input_key` it counts identical runs. 1 does not prove that the caches were empty: something else may have read the same files |

The last three do not change when `highwater delete` removes earlier runs, so a repeated run never turns into a first one, and they can start above 1. New runs go on counting from the last run that is left. If none is left, they start at 1.

Values given with `--env` are never stored. Two runs that differ only in such a value count as identical.

## Examples

Running time of the first run after a boot against later ones:

```sql
SELECT r.program, r.args,
       avg(CASE WHEN r.boot_repeat = 1 THEN m.value END) / 1e9 AS first_s,
       avg(CASE WHEN r.boot_repeat > 1 THEN m.value END) / 1e9 AS repeat_s
FROM v1_runs r JOIN v1_metrics m USING (run_id)
WHERE m.metric_id = 'time.wall' AND r.boot_id IS NOT NULL
GROUP BY r.program, r.args, r.cwd;
```

Running time of every counted run of an experiment, with the matrix key `level`:

```sql
SELECT f.value AS level, e.block, m.value / 1e9 AS seconds
FROM v1_experiment_runs e
JOIN v1_runs r USING (run_id)
JOIN v1_factors f ON f.run_id = e.run_id AND f.name = 'level'
JOIN v1_metrics m ON m.run_id = e.run_id AND m.metric_id = 'time.wall'
WHERE e.experiment_id = 1 AND e.repeated_later = 0 AND r.warmup = 0 AND r.faulty = 0 AND r.stale = 0
ORDER BY f.number, e.block;
```

CPU time by program name for one run:

```sql
SELECT name, count(*) AS processes, sum(cpu_ns) / 1e9 AS cpu_s
FROM v1_processes WHERE run_id = 1
GROUP BY name ORDER BY cpu_s DESC;
```

Metrics that could not be measured, with the reason:

```sql
SELECT metric_id, source, count(*) AS runs
FROM v1_metrics WHERE quality = 'unavailable'
GROUP BY metric_id, source ORDER BY runs DESC;
```
