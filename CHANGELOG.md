# Changelog

## Unreleased

### Before you upgrade

- The result store gets a new schema. The first command that opens an older store upgrades it and keeps the original next to it, for example as `highwater.db.v1.bak`. Version 0.1.0 cannot open the upgraded file, but it can open the backup.

### Added

- `run --input` and `run --output` measure the size of files and folders before and after each run. Reports, `compare` and exports get output growth, ratio to the input, input per second, CPU time per input and more. See [docs/metrics.md](docs/metrics.md#sizes-of-inputs-and-outputs).
- `{NAME}` in the arguments of the program stands for a declared path. Without `--input` or `--output`, arguments never change.
- If inputs are declared, the reboot warning also covers other commands that read the same data.
- `mark` marks runs as `faulty` or `stale`. Marked runs stay in the store, but `show` and `compare` leave them out unless `--include` is given, and say how many.
- `tag` adds and removes tags.
- `mark`, `tag` and `annotate` change many runs at once. `--dry-run` lists the runs first.
- `list`, `show`, `compare` and `export` share the same filters: `--program`, `--label`, `--tag`, `--since`, `--until`, `--host`, `--exit`, `--note`, `--boot` and `--warmup`.
- Several runs can be selected at once, also as a range such as `40..57`.
- `list --by` counts and summarizes runs by label, program, command, host, boot or note.
- Every run records which boot of the machine it belongs to. `run` warns if the same command already ran since the last reboot, and `--require-fresh-boot` refuses to start.
- `doctor` shows the last boot and explains when a shutdown or reboot does not empty the caches.
- Views for direct use with SQL, see [docs/sql.md](docs/sql.md).
- The workbook explains every metric in its sheet `Definitions`.

### Changed

- `--since` accepts only dates. Any other text was compared as text before and selected the wrong runs.
- A label that looks like a range, for example `40..57`, now needs `label:` in front.
- `compare` also warns if the runs were measured by different versions of `highwater`.
- The directory given with `--cwd` is stored as an absolute path.
- CSV files and workbooks have the new columns `marks`, `config_repeat`, `boot_run` and `boot_repeat` at the end. JSON has the new keys `marks`, `config_repeat` and `boot`.

## 0.1.0

First release.
