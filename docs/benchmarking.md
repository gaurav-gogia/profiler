# Experiments with a benchmark file

An experiment measures several variants of a command and compares them. A benchmark file describes it once, and `highwater bench` runs it:

- It tries every combination of the values you list, for example each compression level.
- It alternates between the variants, so that a machine that slowly gets warmer does not favor one of them.
- It cleans up before every run, with the command you give it.
- It continues where it stopped after a failure, Ctrl-C or a reboot.
- It stores the values, the order and the text of the file with the runs.

> [!WARNING]
> A benchmark file runs commands with your rights. Read a file from somebody else before you use it, as you would read a script.

## A first experiment

How do three levels of `zstd` differ in time and size? This is `zstd.toml`:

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

Look at the plan first. This runs nothing:

```console
$ highwater bench zstd.toml --dry-run
experiment zstd-levels
3 configurations, each with 1 warmup and 8 runs: 27 runs in total
order interleaved, reboot once before the experiment, baseline level=19
in /home/me/zstd

 1  warmup 1  level=19  zstd -q -19 sqlite3.c -o sqlite3.c.zst
 2  warmup 1  level=9   zstd -q -9 sqlite3.c -o sqlite3.c.zst
 3  warmup 1  level=3   zstd -q -3 sqlite3.c -o sqlite3.c.zst
 4  run 1     level=9   zstd -q -9 sqlite3.c -o sqlite3.c.zst
 5  run 1     level=3   zstd -q -3 sqlite3.c -o sqlite3.c.zst
 6  run 1     level=19  zstd -q -19 sqlite3.c -o sqlite3.c.zst
...
before every run: rm -f sqlite3.c.zst
nothing was run
```

Then reboot, and run it:

```console
$ highwater bench zstd.toml
...
 27/27  run 8/8  level=9  306.86 ms  exit 0

 highwater  level=19 (8 runs) is the baseline for level=3 (8 runs), level=9 (8 runs)

 Wall time     Median   Change     95 % interval  Delta  p (Holm)   Verdict
 level=19     5.672 s        -                 -      -         -  baseline
 level=3     83.83 ms  -98.5 %  -98.6 to -98.3 %  -1.00     0.031     lower
 level=9    306.55 ms  -94.6 %  -94.8 to -94.1 %  -1.00     0.031     lower

 Output growth    Median   Change     95 % interval  Delta  p (Holm)   Verdict
 level=19       1.74 MiB        -                 -      -         -  baseline
 level=3        2.41 MiB  +38.7 %  +38.7 to +38.7 %  +1.00     0.031    higher
 level=9        2.05 MiB  +18.0 %  +18.0 to +18.0 %  +1.00     0.031    higher

 ⚠ level=19: unusual wall time, kept in the statistics: #15
 4 tests, corrected together (Holm); the intervals are per test and not corrected
 compared round by round; the change is the median of all rounds, not of the medians
 a verdict needs a change of at least 1 % that both the interval and a rank test support

 note: for a workbook: highwater export --experiment 1 --by factor:level --baseline=19 --metric time.wall --metric size.output_growth -f xlsx -o results.xlsx
 note: for a report: highwater report --experiment 1 --by factor:level --baseline=19 --metric time.wall --metric size.output_growth -o report.html
```

The last lines are commands that write a workbook and a report. Add `--samples` to the first one for charts over time. The report always has them.

## The file

The format is [TOML](https://toml.io). Unknown keys are errors, and every mistake is reported with its line before anything runs.

**All programs run in the folder of the file**, and relative paths start there. The results still go to `highwater.db` in the current directory, or to the file given with `--store`.

| Key | Meaning | Default |
|---|---|---|
| `version` | Version of the format, always 1 | Required |

### `[experiment]`

| Key | Meaning | Default |
|---|---|---|
| `name` | Name in the store. It must not be only a number | Required |
| `runs` | Measured runs of every configuration | Required |
| `warmup` | Runs before them that are stored, but not counted | 0 |
| `order` | `interleaved`, `random` or `sequential`, see [Order](#order) | `interleaved` |
| `seed` | Repeats a `random` order. Without it, a seed is chosen and stored | Chosen |
| `reboot` | `experiment`, `run` or `off`, see [Reboots](#reboots) | `experiment` |
| `baseline` | The configuration that the others are compared with. It names a value for every key of `[matrix]` | No comparison |
| `primary` | The metrics to compare, for example `["time.wall"]`. Fewer metrics need less evidence | The main metrics |
| `interval` | Time between two samples, for example `"100ms"` | `"10ms"` |

### `[inputs]` and `[outputs]`

Files or folders that the program reads or writes, as `name = "path"`. Their sizes are measured before and after each run, as with [`run --input` and `--output`](metrics.md#sizes-of-inputs-and-outputs). All inputs must exist before the experiment starts. A path can contain names from `[matrix]`, for example `db = "work/{level}"`.

### `[matrix]`

The values to try, as `name = [value, value]`. Values are strings, numbers or booleans. With several keys, every combination is one configuration: three levels and two thread counts make six.

Without `[matrix]` there is one configuration. That is useful to repeat one command.

### `[command]`

| Key | Meaning | Default |
|---|---|---|
| `run` | The measured program and its arguments, as a list | Required |
| `prepare` | A command that runs before every run and is not measured, or a list of such commands | None |
| `timeout` | Stops a run after this time, for example `"30m"`. The run then counts as failed | None |
| `stdin` | `"inherit"`, `"null"` or a file | `"null"` |
| `stdout`, `stderr` | The same. A file gets the output of all runs, one after the other | `"inherit"` |

`{name}` stands for the value of a matrix key, or for the path of an input or output. Write `{{name}}` if the program needs the braces. Braces around any other text stay as they are.

**No shell is involved,** so `*`, `|`, `>` and `$HOME` have no special meaning. If you need one, start it yourself: `["sh", "-c", "..."]`, or `["cmd", "/C", "..."]` on Windows. `highwater` never deletes an output by itself. If `prepare` does not remove it, the next run starts with what the last one left.

The file cannot set environment variables. Its text is stored with the experiment, and such values are often secret.

## Order

| Order | What happens | When to use it |
|---|---|---|
| `interleaved` | Each round runs every configuration once. Every round starts with the next configuration | Almost always |
| `random` | Each round runs every configuration once, in a random order | If one configuration could influence the one after it |
| `sequential` | All runs of one configuration, then all of the next | Only if switching is expensive. A machine that changes over time looks like a difference |

With rounds, `highwater` compares the two runs of the same round. If the whole machine was slower for a while, both sides were slower, and the difference remains visible. [Methodology](methodology.md#comparing-round-by-round) shows how much this helps.

This needs enough rounds: 6 for a single test, 7 for up to 3 tests, 8 for up to 6 and 9 for up to 12. The number of tests is the number of metrics times the number of configurations without the baseline. With fewer rounds, or if a round is incomplete, the groups are compared as a whole, and a warning says so.

**The same runs can therefore give two slightly different results.** `compare`, `report` and `export` test all main metrics unless you name some with `--metric`, and may have too few rounds for that. The commands that `bench` prints at the end already name your `primary` metrics.

## Reboots

Files that were read once stay in memory, and the next run is faster. `highwater` cannot reboot the machine, but it notices whether you did.

| Value | What to do | What it measures |
|---|---|---|
| `experiment` | Reboot, then run the whole experiment. Use `warmup = 1`, so that the first run of each configuration does not count | The program with its files already in memory |
| `run` | Reboot before every single run. `bench` measures one run, then stops with exit code 3. Continue with `--resume` after the reboot | The program with files that come from the disk |
| `off` | Nothing. `bench` does not check for a reboot | Programs that hardly read files |

If a reboot is missing, `bench` warns and stores the warning with the run. With `--require-fresh-boot` it refuses to start instead. It knows only the runs in its own store. [Methodology](methodology.md#telling-boots-apart) lists what a reboot does not reset.

## Stopping and continuing

Every run is stored as soon as it ends. If the experiment stops early:

```sh
highwater bench zstd.toml --resume    # measure only what is missing
highwater bench zstd.toml --new       # start again; the old runs stay in the store
```

- A run that failed or was interrupted is repeated at the same position. The first attempt stays in the store, but does not count.
- A failed run stops the experiment. With `--ignore-failure` it goes on, and failed runs count as finished.
- `--resume` refuses if the file was changed or moved, because the runs would no longer belong together.
- `--resume` also measures runs again that were removed with `highwater delete`. Runs that are only marked as faulty stay, and are not repeated.
- A finished experiment starts again without an option. The new one gets its own number.

| Exit code | Meaning |
|---|---|
| 0 | Complete |
| 1 | A run failed |
| 2 | Wrong options, or a mistake in the file |
| 3 | Stopped for a reboot, with runs left |
| 125 | `highwater` or a `prepare` command failed, or a required reboot is missing |
| 126, 127 | The program cannot be executed, or was not found |
| 130 | Interrupted |

## Using the results

Experiments work with all other commands. Select one by its name or number, and use the keys of `[matrix]` as `factor:NAME`:

```sh
highwater list --by factor:level --experiment zstd-levels
highwater show --experiment zstd-levels --factor level=9
highwater compare --experiment zstd-levels --by factor:level --baseline 19
highwater report --experiment zstd-levels --by factor:level --baseline 19 -o zstd.html
highwater export --experiment zstd-levels --by factor:level --baseline 19 --samples -f xlsx -o zstd.xlsx
```

A name selects all experiments with this name, also earlier ones. A number selects one of them.

JSON has the order and the values of each run under `experiment` and `factors`. The CSV tables `runs` and `metrics` and the sheet `Runs` have columns such as `experiment`, `block` and `factor.level`. A block is a round, and warmups are the first rounds. The text in the sheet `Methods` names the order, the seed and the planned reboots.

The stored text of a benchmark file is never exported. It is in the store itself, so do not put passwords into the file, and think of it before you share `highwater.db`.

## Example: compression in a database

This compares three compression presets of [dues](https://github.com/aoiflux/indicer), a store for digital evidence that removes duplicates. The database is removed before every run, because the next run would otherwise find all its data already stored.

```toml
version = 1

[experiment]
name = "dues-compression"
runs = 10
warmup = 1
baseline = { level = "best" }
primary = ["time.wall", "cpu.total", "size.output_growth"]

[inputs]
evidence = "data/evidence.bin"

[outputs]
db = "work/db"

[matrix]
level = ["best", "default", "fast"]

[command]
prepare = ["rm", "-rf", "{db}"]
run = ["dues", "store", "{evidence}", "--dbpath", "{db}", "--compress-level", "{level}"]
timeout = "30m"
stdout = "null"
stderr = "null"
```

```sh
highwater bench dues.toml --dry-run    # check the commands
# reboot
highwater bench dues.toml
highwater report --experiment dues-compression --by factor:level --baseline best -o dues.html
highwater export --experiment dues-compression --by factor:level --baseline best --samples -f xlsx -o dues.xlsx
```

On Windows there is no `rm`. Use this instead:

```toml
prepare = ["cmd", "/C", "if exist work\\db rmdir /S /Q work\\db"]
```

Both files answer how the presets differ in time, CPU, memory and database size, and whether each difference is real. The report is for reading and sharing, the workbook for further calculations. Its sheet `Sizes` has the size of the evidence and of the database for every run.
