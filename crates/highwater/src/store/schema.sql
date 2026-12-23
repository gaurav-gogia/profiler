CREATE TABLE hosts (
    id   INTEGER PRIMARY KEY,
    info TEXT NOT NULL UNIQUE -- JSON
) STRICT;

CREATE TABLE runs (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    group_id     INTEGER NOT NULL,
    warmup       INTEGER NOT NULL,
    label        TEXT,
    started_at   TEXT NOT NULL,
    program      TEXT NOT NULL,
    args         TEXT NOT NULL, -- JSON array
    cwd          TEXT,
    env_names    TEXT NOT NULL, -- JSON array; values are never stored
    backend      TEXT NOT NULL,
    interval_ns  INTEGER NOT NULL,
    exit         TEXT,          -- JSON, NULL for imported runs
    timed_out    INTEGER NOT NULL,
    partial      INTEGER NOT NULL,
    tool_version TEXT NOT NULL,
    host_id      INTEGER NOT NULL REFERENCES hosts (id)
) STRICT;
CREATE INDEX runs_by_group ON runs (group_id);
CREATE INDEX runs_by_label ON runs (label);

-- One row per metric, so new metrics need no migration.
CREATE TABLE metrics (
    run_id    INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    metric_id TEXT NOT NULL,
    value     REAL,          -- NULL exactly when quality is 'unavailable'
    unit      TEXT NOT NULL,
    quality   TEXT NOT NULL,
    source    TEXT NOT NULL, -- or the reason why there is no value
    PRIMARY KEY (run_id, metric_id),
    CHECK ((value IS NULL) = (quality = 'unavailable'))
) STRICT, WITHOUT ROWID;

-- Counters are cumulative. The last four columns are NULL on ticks without the slow tier.
CREATE TABLE samples (
    run_id  INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    seq     INTEGER NOT NULL,
    t_ns    INTEGER NOT NULL,
    late_ns INTEGER NOT NULL,
    cost_ns INTEGER NOT NULL,
    cpu_us  INTEGER NOT NULL,
    mem     INTEGER NOT NULL,
    tasks   INTEGER NOT NULL,
    procs   INTEGER,
    rss     INTEGER,
    rchar   INTEGER,
    wchar   INTEGER,
    PRIMARY KEY (run_id, seq)
) STRICT, WITHOUT ROWID;

CREATE TABLE annotations (
    run_id INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    key    TEXT NOT NULL,
    value  TEXT NOT NULL,
    PRIMARY KEY (run_id, key)
) STRICT, WITHOUT ROWID;

CREATE TABLE tags (
    run_id INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    tag    TEXT NOT NULL,
    PRIMARY KEY (run_id, tag)
) STRICT, WITHOUT ROWID;

CREATE TABLE warnings (
    run_id INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    seq    INTEGER NOT NULL,
    text   TEXT NOT NULL,
    PRIMARY KEY (run_id, seq)
) STRICT, WITHOUT ROWID;

CREATE TABLE calibrations (
    program     TEXT PRIMARY KEY,
    interval_ns INTEGER NOT NULL,
    created_at  TEXT NOT NULL,
    details     TEXT NOT NULL -- JSON
) STRICT, WITHOUT ROWID;
