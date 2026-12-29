# Changelog

## Unreleased

### Before you upgrade

- `compare` now corrects its p-values for the number of comparisons (Holm's method). A verdict that was `lower` or `higher` can become `inconclusive`. Name the metrics that matter with `--metric`, or use `--correction none` for the old behavior. The reasons are in [docs/methodology.md](docs/methodology.md#statistics).
- The first sheet of a workbook is now `Summary`. Programs that read the first sheet need the name `Runs`, for example `pandas.read_excel(file, sheet_name="Runs")`.
- In CSV files, text that a spreadsheet would run as a formula starts with an apostrophe. This affects text that begins with `=`, `+`, `-`, `@`, a tab or a carriage return, unless it is a number.
- The result store gets a new schema. The first command that opens an older store upgrades it and keeps the original next to it, for example as `highwater.db.v1.bak`. Version 0.1.0 cannot open the upgraded file, but it can open the backup.

### Added

- Every run stores what each of its processes used: name, parent, start, end, CPU time, largest RSS and bytes. The report sums them by name, `show --processes` lists them as a tree, and an HTML report about one run draws them over time. CPU time that belongs to no listed process is shown as "not attributed". Arguments of these processes are never stored, and `run --no-processes` stores no processes at all. See [docs/metrics.md](docs/metrics.md#single-processes).
- `export --processes` adds the processes to JSON and workbooks, and `export -f csv --table processes` writes them as a table.
- `compare --fail-on METRIC:PERCENT` checks for a regression, for example in a CI job. It exits with 1 if a metric got worse by more than the limit, with 3 if the runs do not show whether it did, and with 0 otherwise. See [docs/methodology.md](docs/methodology.md#the-regression-check).
- `delete` removes runs, or with `--samples-only` only their time series. It needs a selection, and asks for the number of runs unless `--yes` is given. The numbers of deleted runs are not used again, and comparisons say if runs of the same series are missing. A backup from an earlier upgrade, such as `highwater.db.v1.bak`, still contains the runs.
- `bench` runs an experiment from a benchmark file: every combination of the listed values, in alternating or random order, with a cleanup command before each run. It continues after a failure, Ctrl-C or a reboot, and `--dry-run` shows the plan. See [docs/benchmarking.md](docs/benchmarking.md).
- `report` writes one HTML file with charts, comparisons, warnings, methods, machines and commands. It works offline, has no scripts, and has a dark and a print version. With `-f svg` it writes every chart to its own file. `--by`, `--baseline`, `--metric`, `--redact` and the filters work as in `export`. The charts are explained in [docs/methodology.md](docs/methodology.md#charts).
- Runs of an experiment are compared round by round, which finds smaller differences on a machine whose speed varies. A warning says so if that is not possible. See [docs/methodology.md](docs/methodology.md#comparing-round-by-round).
- `--experiment` and `--factor` select runs of experiments, and `--by factor:NAME` groups them. They work with every command that has filters.
- `run --input` and `run --output` measure the size of files and folders before and after each run. Reports, `compare` and exports get output growth, ratio to the input, input per second, CPU time per input and more. See [docs/metrics.md](docs/metrics.md#sizes-of-inputs-and-outputs).
- `{NAME}` in the arguments of the program stands for a declared path. Without `--input` or `--output`, arguments never change.
- If inputs are declared, the reboot warning also covers other commands that read the same data.
- `mark` marks runs as `faulty` or `stale`. Marked runs stay in the store, but `show` and `compare` leave them out unless `--include` is given, and say how many.
- `tag` adds and removes tags.
- `mark`, `tag` and `annotate` change many runs at once. `--dry-run` lists the runs first.
- `list`, `show`, `compare`, `report` and `export` share the same filters: `--program`, `--label`, `--tag`, `--since`, `--until`, `--host`, `--exit`, `--note`, `--boot` and `--warmup`.
- Several runs can be selected at once, also as a range such as `40..57`.
- `list --by` counts and summarizes runs by label, program, command, host, boot or note.
- Every run records which boot of the machine it belongs to. `run` warns if the same command already ran since the last reboot, and `--require-fresh-boot` refuses to start.
- `doctor` shows the last boot and explains when a shutdown or reboot does not empty the caches.
- Views for direct use with SQL, see [docs/sql.md](docs/sql.md).
- `compare` accepts several candidates for one baseline, or splits runs into groups with `--by` and `--baseline`. It shows Cliff's delta, the p-value, and which changes the runs could have shown at all. `--json` writes the result to a file.
- `compare` and `show` warn about values that rise or fall from run to run, failed runs, runs in more than one group, and too few runs for the number of comparisons.
- Workbooks have the new sheets `Summary`, `Charts`, `Checks`, `Methods`, and `Sizes` if paths were declared. The charts can be edited in Excel. With `--samples` there is a sheet with time series, and charts of a typical run of each group. `--by` and `--baseline` choose the groups.
- `export -f csv --table` writes other tables: `metrics`, `samples`, `sizes`, `summary` and `comparisons`.
- `export -f json --by` adds statistics and comparisons under the key `statistics`. The format is described by a [JSON Schema](docs/schema/highwater-1.schema.json), which `export --print-schema` prints.
- `export --redact` hides arguments, folders, declared paths and names of environment variables. Labels, tags, notes and the name of the program stay.
- The workbook explains every metric in its sheet `Definitions`.

### Changed

- `--since` accepts only dates. Any other text was compared as text before and selected the wrong runs.
- A label that looks like a range, for example `40..57`, now needs `label:` in front.
- The same runs give the same workbook, byte for byte. Its creation date is the time of the newest run.
- Markdown tables show labels and commands as they are, even if they contain Markdown or HTML.
- `compare` also warns if the runs were measured by different versions of `highwater`.
- The directory given with `--cwd` is stored as an absolute path.
- CSV files and workbooks have the new columns `marks`, `config_repeat`, `boot_run` and `boot_repeat` at the end. JSON has the new keys `marks`, `config_repeat` and `boot`.
- If the selected runs belong to an experiment, CSV files and workbooks also have `experiment`, `experiment_name`, `position`, `block` and one column per matrix key. JSON has `experiment` and `factors`.

## 0.1.0

First release.
