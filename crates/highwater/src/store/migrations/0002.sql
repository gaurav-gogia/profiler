-- Released with highwater 0.2.0. Never edit a released migration: add the next one.

CREATE TABLE run_marks (
    run_id    INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    mark      TEXT NOT NULL CHECK (mark IN ('faulty', 'stale')),
    reason    TEXT,
    marked_at TEXT NOT NULL,
    PRIMARY KEY (run_id, mark)
) STRICT, WITHOUT ROWID;

-- Facts about the moment of a run. hosts.info is unique per machine and cannot hold them.
CREATE TABLE run_context (
    run_id      INTEGER PRIMARY KEY REFERENCES runs (id) ON DELETE CASCADE,
    boot_id     TEXT,          -- NULL if the system gives none
    boot_source TEXT NOT NULL, -- or the reason why there is no id
    uptime_ns   INTEGER,
    input_key   TEXT           -- identity of the declared inputs, NULL without inputs
) STRICT;
CREATE INDEX run_context_by_boot ON run_context (boot_id);

CREATE TABLE paths (
    run_id INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    name   TEXT NOT NULL,
    role   TEXT NOT NULL CHECK (role IN ('input', 'output')),
    path   TEXT NOT NULL, -- absolute
    PRIMARY KEY (run_id, name)
) STRICT, WITHOUT ROWID;

CREATE TABLE path_sizes (
    run_id          INTEGER NOT NULL,
    name            TEXT NOT NULL,
    moment          TEXT NOT NULL CHECK (moment IN ('before', 'after')),
    state           TEXT NOT NULL CHECK (state IN ('measured', 'missing', 'partial', 'unreadable')),
    kind            TEXT CHECK (kind IN ('file', 'directory')),
    logical_bytes   INTEGER, -- NULL exactly when state is 'unreadable'
    allocated_bytes INTEGER,
    files           INTEGER,
    directories     INTEGER,
    links           INTEGER,
    others          INTEGER,
    shared_links    INTEGER,
    newest_mtime_ns INTEGER,
    errors          INTEGER NOT NULL,
    changed         INTEGER NOT NULL,
    scan_ns         INTEGER NOT NULL,
    detail          TEXT,    -- first error, or why the state is not 'measured'
    PRIMARY KEY (run_id, name, moment),
    FOREIGN KEY (run_id, name) REFERENCES paths (run_id, name) ON DELETE CASCADE,
    CHECK ((logical_bytes IS NULL) = (state = 'unreadable'))
) STRICT, WITHOUT ROWID;

-- The views below are the documented interface for other programs, see docs/sql.md.
-- Later versions keep v1_* as it is and add v2_*.

-- Two runs are identical if program, arguments, directory and declared inputs are equal.
-- boot_repeat counts by input alone where one is declared, because reading a file once
-- warms the cache for every later command.
CREATE VIEW v1_runs AS
SELECT r.id AS run_id, r.group_id, r.warmup, r.label, r.started_at, r.program, r.args, r.cwd,
       r.backend, r.interval_ns,
       json_extract(r.exit, '$.code') AS exit_code,
       json_extract(r.exit, '$.signal') AS exit_signal,
       r.timed_out, r.partial, r.tool_version, r.host_id,
       EXISTS (SELECT 1 FROM run_marks m WHERE m.run_id = r.id AND m.mark = 'faulty') AS faulty,
       EXISTS (SELECT 1 FROM run_marks m WHERE m.run_id = r.id AND m.mark = 'stale') AS stale,
       c.boot_id, c.boot_source, c.uptime_ns, c.input_key,
       row_number() OVER (PARTITION BY r.program, r.args, r.cwd, c.input_key ORDER BY r.id) AS config_repeat,
       CASE WHEN c.boot_id IS NOT NULL
            THEN row_number() OVER (PARTITION BY c.boot_id ORDER BY r.id) END AS boot_run,
       CASE WHEN c.boot_id IS NOT NULL
            THEN row_number() OVER (
                PARTITION BY c.boot_id, c.input_key,
                             CASE WHEN c.input_key IS NULL THEN json_array(r.program, r.args, r.cwd) END
                ORDER BY r.id) END AS boot_repeat
FROM runs r LEFT JOIN run_context c ON c.run_id = r.id;

CREATE VIEW v1_metrics AS SELECT run_id, metric_id, value, unit, quality, source FROM metrics;

CREATE VIEW v1_samples AS
SELECT run_id, seq, t_ns, late_ns, cpu_us, mem AS mem_bytes, tasks, procs, rss AS rss_bytes, rchar, wchar
FROM samples;

CREATE VIEW v1_notes AS SELECT run_id, key, value FROM annotations;
CREATE VIEW v1_tags AS SELECT run_id, tag FROM tags;
CREATE VIEW v1_warnings AS SELECT run_id, seq, text FROM warnings;

CREATE VIEW v1_sizes AS
SELECT p.run_id, p.name, p.role, p.path, s.moment, s.state, s.kind, s.logical_bytes, s.allocated_bytes,
       s.files, s.directories, s.links, s.others, s.shared_links, s.newest_mtime_ns, s.errors, s.changed,
       s.scan_ns, s.detail
FROM paths p JOIN path_sizes s ON s.run_id = p.run_id AND s.name = p.name;

CREATE VIEW v1_configurations AS
SELECT program, args, cwd, input_key,
       count(*) AS runs,
       sum(warmup = 0 AND faulty = 0 AND stale = 0) AS used,
       sum(warmup) AS warmups, sum(faulty) AS faulty, sum(stale) AS stale,
       count(DISTINCT boot_id) AS boots,
       coalesce(sum(boot_repeat = 1), 0) AS first_since_boot,
       min(run_id) AS first_run_id, max(run_id) AS last_run_id
FROM v1_runs GROUP BY program, args, cwd, input_key;

CREATE VIEW v1_hosts AS
SELECT id AS host_id,
       json_extract(info, '$.os') AS os, json_extract(info, '$.kernel') AS kernel,
       json_extract(info, '$.cpu_model') AS cpu_model, json_extract(info, '$.cpus') AS cpus,
       json_extract(info, '$.governor') AS governor,
       json_extract(info, '$.virtual_machine') AS virtual_machine
FROM hosts;
