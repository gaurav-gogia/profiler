-- Released with highwater 0.2.0. Never edit a released migration: add the next one.

-- One row per run whose processes were recorded, even if none was found.
CREATE TABLE process_lists (
    run_id   INTEGER PRIMARY KEY REFERENCES runs (id) ON DELETE CASCADE,
    quality  TEXT NOT NULL CHECK (quality IN ('exact', 'sampled', 'estimated')),
    unlisted INTEGER NOT NULL CHECK (unlisted >= 0) -- noticed, but not in the list
) STRICT;

CREATE TABLE processes (
    run_id        INTEGER NOT NULL REFERENCES process_lists (run_id) ON DELETE CASCADE,
    seq           INTEGER NOT NULL CHECK (seq >= 0), -- 0 is the main process
    -- Not a foreign key, because SQLite would search the whole run for every deleted row.
    parent_seq    INTEGER CHECK (parent_seq >= 0 AND parent_seq < seq),
    pid           INTEGER NOT NULL,
    name          TEXT NOT NULL,
    first_ns      INTEGER NOT NULL,
    last_ns       INTEGER NOT NULL CHECK (last_ns >= first_ns),
    cpu_ns        INTEGER, -- without children, like all that follows
    rss_peak      INTEGER,
    read_bytes    INTEGER,
    written_bytes INTEGER,
    PRIMARY KEY (run_id, seq)
) STRICT, WITHOUT ROWID;

-- Numbers of deleted runs are never given out again, and reports can say that runs are missing.
CREATE TABLE deleted_runs (
    run_id        INTEGER PRIMARY KEY,
    group_id      INTEGER NOT NULL,
    experiment_id INTEGER,
    deleted_at    TEXT NOT NULL
) STRICT;
CREATE INDEX deleted_runs_by_group ON deleted_runs (group_id);

-- How many earlier runs with the same command, in the same boot, or on the same input in this boot
-- were deleted. Without this, a repeated run would look like the first since a boot as soon as the
-- runs before it are gone. Only runs directly after a gap have a row.
CREATE TABLE gaps (
    run_id      INTEGER PRIMARY KEY REFERENCES runs (id) ON DELETE CASCADE,
    config      INTEGER NOT NULL CHECK (config >= 0),
    boot_run    INTEGER NOT NULL CHECK (boot_run >= 0),
    boot_repeat INTEGER NOT NULL CHECK (boot_repeat >= 0)
) STRICT;

-- Documented in docs/sql.md, like the views of the previous migrations.

-- The same columns with the same meaning as before. Only the three counters also count deleted runs.
DROP VIEW v1_runs;
CREATE VIEW v1_runs AS
SELECT r.id AS run_id, r.group_id, r.warmup, r.label, r.started_at, r.program, r.args, r.cwd,
       r.backend, r.interval_ns,
       json_extract(r.exit, '$.code') AS exit_code,
       json_extract(r.exit, '$.signal') AS exit_signal,
       r.timed_out, r.partial, r.tool_version, r.host_id,
       EXISTS (SELECT 1 FROM run_marks m WHERE m.run_id = r.id AND m.mark = 'faulty') AS faulty,
       EXISTS (SELECT 1 FROM run_marks m WHERE m.run_id = r.id AND m.mark = 'stale') AS stale,
       c.boot_id, c.boot_source, c.uptime_ns, c.input_key,
       row_number() OVER config + coalesce(max(g.config) OVER config, 0) AS config_repeat,
       CASE WHEN c.boot_id IS NOT NULL
            THEN row_number() OVER boot + coalesce(max(g.boot_run) OVER boot, 0) END AS boot_run,
       CASE WHEN c.boot_id IS NOT NULL
            THEN row_number() OVER input + coalesce(max(g.boot_repeat) OVER input, 0) END AS boot_repeat
FROM runs r LEFT JOIN run_context c ON c.run_id = r.id LEFT JOIN gaps g ON g.run_id = r.id
WINDOW config AS (PARTITION BY r.program, r.args, r.cwd, c.input_key ORDER BY r.id),
       boot AS (PARTITION BY c.boot_id ORDER BY r.id),
       input AS (PARTITION BY c.boot_id, c.input_key,
                              CASE WHEN c.input_key IS NULL THEN json_array(r.program, r.args, r.cwd) END
                 ORDER BY r.id);

CREATE VIEW v1_processes AS
SELECT p.run_id, p.seq, p.parent_seq, p.pid, p.name, p.first_ns, p.last_ns, p.cpu_ns,
       p.rss_peak AS rss_peak_bytes, p.read_bytes, p.written_bytes, l.quality
FROM processes p JOIN process_lists l ON l.run_id = p.run_id;
