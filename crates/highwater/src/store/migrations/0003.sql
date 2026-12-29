-- Released with highwater 0.3.0. Never edit a released migration: add the next one.

CREATE TABLE experiments (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL,
    directory  TEXT NOT NULL, -- of the benchmark file
    file_text  TEXT NOT NULL, -- the benchmark file as it was
    ordering   TEXT NOT NULL CHECK (ordering IN ('interleaved', 'random', 'sequential')),
    seed       INTEGER CHECK ((seed IS NOT NULL) = (ordering = 'random')),
    reboot     TEXT NOT NULL CHECK (reboot IN ('experiment', 'run', 'off')),
    plan       TEXT NOT NULL, -- JSON: all configurations, and every position with its configuration
    started_at TEXT NOT NULL
) STRICT;

CREATE TABLE experiment_runs (
    run_id        INTEGER PRIMARY KEY REFERENCES runs (id) ON DELETE CASCADE,
    experiment_id INTEGER NOT NULL REFERENCES experiments (id),
    position      INTEGER NOT NULL CHECK (position > 0),
    block         INTEGER CHECK (block > 0) -- NULL for a sequential order
) STRICT;
CREATE INDEX experiment_runs_by_position ON experiment_runs (experiment_id, position);

CREATE TABLE factors (
    run_id INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    name   TEXT NOT NULL,
    value  TEXT NOT NULL, -- as the program got it
    number REAL,          -- set if the value is a number, for sorting and for the axes of charts
    PRIMARY KEY (run_id, name)
) STRICT, WITHOUT ROWID;

-- Documented in docs/sql.md, like the views of the previous migration.

CREATE VIEW v1_factors AS SELECT run_id, name, value, number FROM factors;

CREATE VIEW v1_experiments AS
SELECT e.id AS experiment_id, e.name, e.directory, e.ordering, e.seed, e.reboot, e.started_at,
       json_array_length(e.plan, '$.steps') AS planned_runs,
       (SELECT count(*) FROM experiment_runs r WHERE r.experiment_id = e.id) AS runs
FROM experiments e;

-- A run that failed or was interrupted can be repeated at the same position. Only the last one counts.
CREATE VIEW v1_experiment_runs AS
SELECT r.run_id, r.experiment_id, r.position, r.block,
       EXISTS (SELECT 1 FROM experiment_runs l
               WHERE l.experiment_id = r.experiment_id AND l.position = r.position AND l.run_id > r.run_id)
       AS repeated_later
FROM experiment_runs r;
