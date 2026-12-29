//! SQLite storage. Every run is written in one transaction.
mod delete;
mod experiments;
mod migrate;
mod processes;
mod query;

use crate::boot::Boot;
use crate::metrics::{self, Metric, Quality};
use crate::platform::Sample;
use crate::record::{Mark, MarkKind, Position, RunRecord};
use crate::sizes::{Kind, PathSizes, Role, Size, State};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior, params, params_from_iter,
};
use std::path::Path;
use std::time::Duration;

pub use experiments::{Attempt, Experiment};
pub use migrate::Upgrade;
use migrate::VERSION;
use query::Conditions;
pub use query::{BootFilter, ExitFilter, ExperimentFilter, Filter, Query, Selector, Warmup};

/// What the conditions of a query refer to.
const RUNS: &str = "runs JOIN v1_runs v ON v.run_id = runs.id";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("there is no result store at '{0}'")]
    Missing(String),
    #[error("'{0}' is an SQLite database, but not a highwater store")]
    Foreign(String),
    #[error("'{path}' was written by a newer version of highwater (schema {found}, this version knows {VERSION})")]
    TooNew { path: String, found: i32 },
    #[error("the store needs an upgrade, but its backup '{0}' already exists")]
    BackupExists(String),
    #[error("the store needs an upgrade, but its backup '{path}' cannot be written: {source}")]
    Backup { path: String, source: std::io::Error },
    #[error("no run matches '{0}'")]
    NoMatch(String),
    #[error("result store: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("result store: {0}")]
    Json(#[from] serde_json::Error),
}
type Result<T> = std::result::Result<T, StoreError>;

pub struct Store {
    db: Connection,
    /// Set if opening the store upgraded it.
    pub upgraded: Option<Upgrade>,
}

impl Store {
    pub fn create_or_open(path: &Path) -> Result<Store> {
        Store::prepare(Connection::open(path)?, path)
    }

    pub fn open(path: &Path) -> Result<Store> {
        if !path.exists() {
            return Err(StoreError::Missing(path.display().to_string()));
        }
        Store::prepare(Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?, path)
    }

    fn prepare(mut db: Connection, path: &Path) -> Result<Store> {
        db.busy_timeout(Duration::from_secs(10))?;
        db.pragma_update(None, "foreign_keys", true)?;
        let upgraded = migrate::migrate(&mut db, path)?;
        Ok(Store { db, upgraded })
    }

    /// Stores a run and sets its id, and its group if it has none yet.
    pub fn insert(&mut self, run: &mut RunRecord) -> Result<i64> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let host = serde_json::to_string(&run.host)?;
        tx.execute("INSERT OR IGNORE INTO hosts (info) VALUES (?1)", [&host])?;
        let host_id: i64 = tx.query_row("SELECT id FROM hosts WHERE info = ?1", [&host], |r| r.get(0))?;
        let group = match run.group {
            Some(g) => g,
            // Two maxima, because each of them needs only one look at an index.
            None => tx.query_row(
                "SELECT max(coalesce((SELECT max(group_id) FROM runs), 0),
                            coalesce((SELECT max(group_id) FROM deleted_runs), 0)) + 1",
                [],
                |r| r.get(0),
            )?,
        };
        tx.execute(
            "INSERT INTO runs (group_id, warmup, label, started_at, program, args, cwd, env_names, backend,
                               interval_ns, exit, timed_out, partial, tool_version, host_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                group,
                run.warmup,
                run.label,
                run.started_at,
                run.program,
                serde_json::to_string(&run.args)?,
                run.cwd,
                serde_json::to_string(&run.env_names)?,
                run.backend,
                run.interval_ns as i64,
                run.exit.map(|e| serde_json::to_string(&e)).transpose()?,
                run.timed_out,
                run.partial,
                run.tool_version,
                host_id
            ],
        )?;
        let id = tx.last_insert_rowid();
        {
            let mut add = tx.prepare("INSERT INTO metrics VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
            for m in &run.metrics {
                add.execute(params![id, m.def.id, m.value(), m.def.unit.as_str(), m.quality.as_str(), m.source])?;
            }
            let mut add =
                tx.prepare("INSERT INTO samples VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)")?;
            for (i, s) in run.samples.iter().enumerate() {
                let slow = |v: u64| s.has_slow.then_some(v as i64);
                add.execute(params![
                    id,
                    i as i64,
                    s.t_ns as i64,
                    s.late_ns,
                    s.cost_ns,
                    s.cpu_us as i64,
                    s.mem as i64,
                    s.tasks,
                    slow(s.procs.into()),
                    slow(s.rss),
                    s.rchar.map(|v| v as i64),
                    s.wchar.map(|v| v as i64)
                ])?;
            }
            for (key, value) in &run.annotations {
                tx.execute("INSERT INTO annotations VALUES (?1, ?2, ?3)", params![id, key, value])?;
            }
            for tag in &run.tags {
                tx.execute("INSERT OR IGNORE INTO tags VALUES (?1, ?2)", params![id, tag])?;
            }
            for (i, text) in run.warnings.iter().enumerate() {
                tx.execute("INSERT INTO warnings VALUES (?1, ?2, ?3)", params![id, i as i64, text])?;
            }
            for m in &run.marks {
                let row = params![id, m.mark.as_str(), m.reason, m.marked_at];
                tx.execute("INSERT INTO run_marks VALUES (?1, ?2, ?3, ?4)", row)?;
            }
            if let Some(b) = &run.boot {
                tx.execute(
                    "INSERT INTO run_context VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, b.id, b.source, b.uptime_ns.map(|v| v as i64), run.input_key()],
                )?;
            }
            for p in &run.sizes {
                tx.execute("INSERT INTO paths VALUES (?1, ?2, ?3, ?4)", params![id, p.name, p.role.as_str(), p.path])?;
                for (moment, size) in [("before", &p.before), ("after", &p.after)] {
                    insert_size(&tx, id, &p.name, moment, size)?;
                }
            }
            experiments::insert_place(&tx, id, run.place.as_ref(), &run.factors)?;
            if let Some(list) = &run.processes {
                processes::insert_processes(&tx, id, list)?;
            }
        }
        tx.commit()?;
        run.id = Some(id);
        run.group = Some(group);
        run.host_id = Some(host_id);
        run.position = Some(self.position(id)?);
        Ok(id)
    }

    /// Matching runs without their samples and processes, oldest first. Every selector must match
    /// a run.
    pub fn select(&self, query: &Query) -> Result<Vec<RunRecord>> {
        let mut selectors = query.selectors.clone();
        for s in selectors.iter_mut().filter(|s| **s == Selector::Last) {
            let warmup = i64::from(query.warmup == Warmup::Only);
            let conditions = Conditions::filter(&query.filter);
            let sql = format!("SELECT max(runs.id) FROM {RUNS} WHERE runs.warmup = {warmup} AND {}", conditions.sql());
            let last: Option<i64> = self.db.query_row(&sql, params_from_iter(&conditions.values), |r| r.get(0))?;
            *s = Selector::Run(last.ok_or_else(|| StoreError::NoMatch("last".into()))?);
        }
        let runs = self.load(&Conditions::filter(&query.filter).select(&selectors, query.warmup))?;
        match selectors.iter().find(|s| !runs.iter().any(|r| s.matches(r))) {
            Some(unmatched) => Err(StoreError::NoMatch(unmatched.to_string())),
            None => Ok(runs),
        }
    }

    pub fn load_samples(&self, run: &mut RunRecord) -> Result<()> {
        run.samples = run.id.map_or(Ok(Vec::new()), |id| self.read_samples(id))?;
        Ok(())
    }

    /// The latest run in this boot that used the same input, which therefore may still be in
    /// memory. Without a declared input, the latest identical run.
    pub fn previous_in_boot(
        &self,
        boot_id: &str,
        input_key: Option<&str>,
        program: &str,
        args: &[String],
        cwd: Option<&str>,
    ) -> Result<Option<i64>> {
        let sql = "SELECT max(run_id) FROM v1_runs
                   WHERE boot_id = ?1 AND input_key IS ?2
                     AND (input_key IS NOT NULL OR (program = ?3 AND args = ?4 AND cwd IS ?5))";
        let args = serde_json::to_string(args)?;
        Ok(self.db.query_row(sql, params![boot_id, input_key, program, args, cwd], |r| r.get(0))?)
    }

    pub fn calibrated_interval(&self, program: &str) -> Result<Option<u64>> {
        let sql = "SELECT interval_ns FROM calibrations WHERE program = ?1";
        Ok(self.db.query_row(sql, [program], |r| r.get::<_, i64>(0)).optional()?.map(|v| v as u64))
    }

    pub fn save_calibration(&mut self, program: &str, interval_ns: u64, at: &str, details: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO calibrations VALUES (?1, ?2, ?3, ?4)",
            params![program, interval_ns as i64, at, details],
        )?;
        Ok(())
    }

    /// Whether this imported run is already present.
    pub fn has_legacy(&self, run: &RunRecord) -> Result<bool> {
        let found = self
            .db
            .query_row(
                "SELECT 1 FROM runs WHERE backend = ?1 AND started_at = ?2 AND label IS ?3 AND program = ?4 AND args = ?5",
                params![run.backend, run.started_at, run.label, run.program, serde_json::to_string(&run.args)?],
                |_| Ok(()),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Sets annotations, replacing values with the same key.
    pub fn annotate(&mut self, runs: &[i64], notes: &[(String, String)]) -> Result<()> {
        self.for_each(runs, |tx, run| {
            for (key, value) in notes {
                tx.execute("INSERT OR REPLACE INTO annotations VALUES (?1, ?2, ?3)", params![run, key, value])?;
            }
            Ok(())
        })
    }

    pub fn tag(&mut self, runs: &[i64], add: &[String], remove: &[String]) -> Result<()> {
        self.for_each(runs, |tx, run| {
            for tag in remove {
                tx.execute("DELETE FROM tags WHERE run_id = ?1 AND tag = ?2", params![run, tag])?;
            }
            for tag in add {
                tx.execute("INSERT OR IGNORE INTO tags VALUES (?1, ?2)", params![run, tag])?;
            }
            Ok(())
        })
    }

    /// Sets a mark, replacing its reason if there is one already.
    pub fn mark(&mut self, runs: &[i64], mark: &Mark) -> Result<()> {
        self.for_each(runs, |tx, run| {
            tx.execute(
                "INSERT OR REPLACE INTO run_marks VALUES (?1, ?2, ?3, ?4)",
                params![run, mark.mark.as_str(), mark.reason, mark.marked_at],
            )?;
            Ok(())
        })
    }

    pub fn clear_marks(&mut self, runs: &[i64], kinds: &[MarkKind]) -> Result<()> {
        self.for_each(runs, |tx, run| {
            for kind in kinds {
                tx.execute("DELETE FROM run_marks WHERE run_id = ?1 AND mark = ?2", params![run, kind.as_str()])?;
            }
            Ok(())
        })
    }

    /// Changes all of these runs or none.
    fn for_each(&mut self, runs: &[i64], mut change: impl FnMut(&Transaction, i64) -> Result<()>) -> Result<()> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for &run in runs {
            let known: Option<()> = tx.query_row("SELECT 1 FROM runs WHERE id = ?1", [run], |_| Ok(())).optional()?;
            known.ok_or_else(|| StoreError::NoMatch(format!("#{run}")))?;
            change(&tx, run)?;
        }
        Ok(tx.commit()?)
    }

    fn position(&self, run: i64) -> Result<Position> {
        let sql = "SELECT config_repeat, boot_run, boot_repeat FROM v1_runs WHERE run_id = ?1";
        let read = |r: &Row| Ok(Position { config_repeat: r.get(0)?, boot_run: r.get(1)?, boot_repeat: r.get(2)? });
        Ok(self.db.query_row(sql, [run], read)?)
    }

    fn load(&self, conditions: &Conditions) -> Result<Vec<RunRecord>> {
        let mut query = self.db.prepare(&format!(
            "SELECT runs.id, runs.group_id, runs.warmup, runs.label, runs.started_at, runs.program, runs.args,
                    runs.cwd, runs.env_names, runs.backend, runs.interval_ns, runs.exit, runs.timed_out,
                    runs.partial, runs.tool_version, (SELECT info FROM hosts WHERE hosts.id = runs.host_id),
                    runs.host_id, v.boot_id, v.boot_source, v.uptime_ns, v.config_repeat, v.boot_run, v.boot_repeat,
                    (SELECT count(*) FROM deleted_runs d WHERE d.group_id = runs.group_id)
             FROM {RUNS} WHERE {} ORDER BY runs.id",
            conditions.sql()
        ))?;
        let mut rows = query.query(params_from_iter(&conditions.values))?;
        let mut runs = Vec::new();
        while let Some(r) = rows.next()? {
            runs.push(self.read_run(r)?);
        }
        Ok(runs)
    }

    fn read_run(&self, r: &Row) -> Result<RunRecord> {
        let id: i64 = r.get(0)?;
        let text = |i: usize| r.get::<_, String>(i);
        let pairs = |sql: &str| -> Result<Vec<(String, String)>> {
            let mut q = self.db.prepare_cached(sql)?;
            let rows = q.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let firsts = |sql: &str| -> Result<Vec<String>> { Ok(pairs(sql)?.into_iter().map(|p| p.0).collect()) };

        let mut metrics = Vec::new();
        let mut q =
            self.db.prepare_cached("SELECT metric_id, value, quality, source FROM metrics WHERE run_id = ?1")?;
        let mut rows = q.query([id])?;
        while let Some(m) = rows.next()? {
            // Metrics this version does not know are skipped, not misread.
            let Some(def) = metrics::find(&m.get::<_, String>(0)?) else { continue };
            let source: String = m.get(3)?;
            metrics.push(match (m.get::<_, Option<f64>>(1)?, Quality::parse(&m.get::<_, String>(2)?)) {
                (Some(v), Some(q)) => Metric::new(def, v, q, source),
                _ => Metric::missing(def, source),
            });
        }
        metrics.sort_by_key(|m| metrics::known().position(|d| d == m.def));

        let boot = r.get::<_, Option<String>>(18)?.map(|source| -> Result<Boot> {
            Ok(Boot { id: r.get(17)?, source, uptime_ns: r.get::<_, Option<i64>>(19)?.map(|v| v as u64) })
        });
        Ok(RunRecord {
            id: Some(id),
            group: Some(r.get(1)?),
            deleted_in_group: r.get::<_, i64>(23)? as u64,
            warmup: r.get(2)?,
            label: r.get(3)?,
            tags: firsts("SELECT tag, '' FROM tags WHERE run_id = ?1 ORDER BY tag")?,
            annotations: pairs("SELECT key, value FROM annotations WHERE run_id = ?1")?.into_iter().collect(),
            started_at: text(4)?,
            program: text(5)?,
            args: serde_json::from_str(&text(6)?)?,
            cwd: r.get(7)?,
            env_names: serde_json::from_str(&text(8)?)?,
            backend: text(9)?,
            interval_ns: r.get::<_, i64>(10)? as u64,
            exit: r.get::<_, Option<String>>(11)?.map(|e| serde_json::from_str(&e)).transpose()?,
            timed_out: r.get(12)?,
            partial: r.get(13)?,
            tool_version: text(14)?,
            host: serde_json::from_str(&text(15)?)?,
            host_id: Some(r.get(16)?),
            boot: boot.transpose()?,
            position: Some(Position { config_repeat: r.get(20)?, boot_run: r.get(21)?, boot_repeat: r.get(22)? }),
            marks: self.read_marks(id)?,
            place: self.read_place(id)?,
            factors: self.read_factors(id)?,
            sizes: self.read_sizes(id)?,
            metrics,
            warnings: firsts("SELECT text, '' FROM warnings WHERE run_id = ?1 ORDER BY seq")?,
            samples: Vec::new(),
            processes: None,
        })
    }

    fn read_marks(&self, id: i64) -> Result<Vec<Mark>> {
        let mut q =
            self.db.prepare_cached("SELECT mark, reason, marked_at FROM run_marks WHERE run_id = ?1 ORDER BY mark")?;
        let rows = q.query_map([id], |r| {
            // The table allows no other text.
            let mark = MarkKind::parse(&r.get::<_, String>(0)?).ok_or(rusqlite::Error::InvalidQuery)?;
            Ok(Mark { mark, reason: r.get(1)?, marked_at: r.get(2)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn read_sizes(&self, id: i64) -> Result<Vec<PathSizes>> {
        let mut q =
            self.db.prepare_cached("SELECT name, role, path FROM paths WHERE run_id = ?1 ORDER BY role, name")?;
        let mut rows = q.query([id])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let name: String = r.get(0)?;
            // The table allows no other text.
            let role = Role::parse(&r.get::<_, String>(1)?).ok_or(rusqlite::Error::InvalidQuery)?;
            let (before, after) = (self.read_size(id, &name, "before")?, self.read_size(id, &name, "after")?);
            out.push(PathSizes { name, role, path: r.get(2)?, before, after });
        }
        Ok(out)
    }

    fn read_size(&self, id: i64, name: &str, moment: &str) -> Result<Size> {
        let mut q = self.db.prepare_cached(
            "SELECT state, kind, logical_bytes, allocated_bytes, files, directories, links, others, shared_links,
                    newest_mtime_ns, errors, changed, scan_ns, detail
             FROM path_sizes WHERE run_id = ?1 AND name = ?2 AND moment = ?3",
        )?;
        let size = q.query_row(params![id, name, moment], |r| {
            let count = |i: usize| r.get::<_, i64>(i).map(|v| v as u64);
            let optional = |i: usize| r.get::<_, Option<i64>>(i).map(|v| v.map(|v| v as u64));
            Ok(Size {
                state: State::parse(&r.get::<_, String>(0)?).ok_or(rusqlite::Error::InvalidQuery)?,
                kind: r.get::<_, Option<String>>(1)?.as_deref().and_then(Kind::parse),
                logical_bytes: optional(2)?,
                allocated_bytes: optional(3)?,
                files: count(4)?,
                directories: count(5)?,
                links: count(6)?,
                others: count(7)?,
                shared_links: count(8)?,
                newest_mtime_ns: r.get(9)?,
                errors: count(10)?,
                changed: count(11)?,
                scan_ns: count(12)?,
                detail: r.get(13)?,
            })
        })?;
        Ok(size)
    }

    fn read_samples(&self, id: i64) -> Result<Vec<Sample>> {
        let mut q = self.db.prepare_cached(
            "SELECT t_ns, late_ns, cost_ns, cpu_us, mem, tasks, procs, rss, rchar, wchar
             FROM samples WHERE run_id = ?1 ORDER BY seq",
        )?;
        let rows = q.query_map([id], |r| {
            let int = |i: usize| r.get::<_, i64>(i).map(|v| v as u64);
            let optional = |i: usize| r.get::<_, Option<i64>>(i).map(|v| v.map(|v| v as u64));
            let slow = |i: usize| optional(i).map(Option::unwrap_or_default);
            Ok(Sample {
                t_ns: int(0)?,
                late_ns: r.get(1)?,
                cost_ns: r.get(2)?,
                cpu_us: int(3)?,
                mem: int(4)?,
                tasks: r.get(5)?,
                has_slow: r.get::<_, Option<i64>>(6)?.is_some(),
                procs: slow(6)? as u32,
                rss: slow(7)?,
                rss_max: 0, // only its peak matters, and that is a metric
                rchar: optional(8)?,
                wchar: optional(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn insert_size(tx: &Transaction, run: i64, name: &str, moment: &str, s: &Size) -> Result<()> {
    tx.prepare_cached(
        "INSERT INTO path_sizes VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
    )?
    .execute(params![
        run,
        name,
        moment,
        s.state.as_str(),
        s.kind.map(Kind::as_str),
        s.logical_bytes.map(|v| v as i64),
        s.allocated_bytes.map(|v| v as i64),
        s.files as i64,
        s.directories as i64,
        s.links as i64,
        s.others as i64,
        s.shared_links as i64,
        s.newest_mtime_ns,
        s.errors as i64,
        s.changed as i64,
        s.scan_ns as i64,
        s.detail
    ])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics as m;
    use crate::platform::{Exit, ProcessList, ProcessUsage};
    use crate::sizes::scan;

    fn record(label: &str) -> RunRecord {
        RunRecord {
            label: Some(label.into()),
            tags: vec!["t1".into()],
            annotations: [("Size in DB".to_string(), "42".to_string())].into(),
            started_at: "2026-12-23T10:00:00Z".into(),
            program: "prog".into(),
            args: vec!["a b".into(), "ü".into()],
            backend: "cgroup".into(),
            interval_ns: 10_000_000,
            exit: Some(Exit::Signal(9)),
            metrics: vec![
                Metric::new(m::CPU_TOTAL, 1.5e9, Quality::Exact, "cpu.stat"),
                Metric::missing(m::RSS_TREE_PEAK, "no samples"),
            ],
            warnings: vec!["w1".into(), "w2".into()],
            samples: vec![
                Sample { t_ns: 1, cpu_us: 2, ..Default::default() },
                Sample { t_ns: 3, has_slow: true, rss: 4096, procs: 2, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    fn boot(id: &str) -> Option<Boot> {
        Some(Boot { id: Some(id.into()), source: "test".into(), uptime_ns: Some(5) })
    }

    fn sizes(input_bytes: u64) -> Vec<PathSizes> {
        let dir = tempfile::tempdir().unwrap();
        let known = Size { logical_bytes: Some(input_bytes), newest_mtime_ns: Some(-1), ..scan(dir.path()) };
        let missing = scan(&dir.path().join("nothing"));
        let unknown = Size {
            state: State::Unreadable,
            logical_bytes: None,
            allocated_bytes: None,
            detail: Some("why".into()),
            ..missing.clone()
        };
        let path = |name: &str, role, before, after| PathSizes {
            name: name.into(),
            role,
            path: format!("/{name}"),
            before,
            after,
        };
        vec![path("input", Role::Input, known.clone(), known), path("db", Role::Output, missing, unknown)]
    }

    fn all() -> Query {
        Query { warmup: Warmup::Include, ..Default::default() }
    }

    fn ids(store: &Store, selectors: &[&str], filter: Filter, warmup: Warmup) -> Vec<i64> {
        let selectors = selectors.iter().map(|s| s.parse().unwrap()).collect();
        store.select(&Query { selectors, filter, warmup }).unwrap().iter().filter_map(|r| r.id).collect()
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let mark = Mark { mark: MarkKind::Stale, reason: Some("r".into()), marked_at: "2026-12-24T00:00:00Z".into() };
        let main = ProcessUsage {
            pid: 7,
            parent: None,
            name: "a \"b\"".into(),
            first_ns: 0,
            last_ns: 9,
            cpu_ns: Some(5),
            rss_peak: Some(4096),
            read_bytes: Some(0),
            written_bytes: None,
        };
        let child = ProcessUsage { parent: Some(0), cpu_ns: None, rss_peak: None, pid: u32::MAX, ..main.clone() };
        let list = ProcessList { quality: Quality::Sampled, processes: vec![main, child], unlisted: 3 };
        let mut run =
            RunRecord { boot: boot("b1"), marks: vec![mark], sizes: sizes(7), processes: Some(list), ..record("x") };
        let id = Store::create_or_open(&path).unwrap().insert(&mut run).unwrap();
        let store = Store::open(&path).unwrap();
        let mut back = store.select(&Query { selectors: vec![Selector::Run(id)], ..all() }).unwrap().remove(0);
        store.load_samples(&mut back).unwrap();
        store.load_processes(&mut back).unwrap();
        assert_eq!(format!("{run:?}"), format!("{back:?}"));
    }

    #[test]
    fn a_failed_write_leaves_no_partial_run() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        store.insert(&mut record("good")).unwrap();
        let mut bad = record("bad");
        bad.metrics.push(bad.metrics[0].clone()); // violates the primary key after the run row exists
        assert!(store.insert(&mut bad).is_err());
        assert_eq!(bad.id, None);
        assert_eq!(store.select(&all()).unwrap().len(), 1);
    }

    #[test]
    fn groups_warmups_and_selectors() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        let mut warm = RunRecord { warmup: true, ..record("a") };
        store.insert(&mut warm).unwrap();
        let mut second = RunRecord { group: warm.group, ..record("a") };
        store.insert(&mut second).unwrap();
        let mut other = record("b");
        store.insert(&mut other).unwrap();
        assert_ne!(other.group, warm.group);
        let ids = |s: &[&str]| ids(&store, s, Filter::default(), Warmup::Exclude);
        assert_eq!(ids(&["a"]), [2]);
        assert_eq!(ids(&["group:1"]), [2]);
        assert_eq!(ids(&["#1"]), [1]);
        assert_eq!(ids(&["last"]), [3]);
        assert_eq!(ids(&["tag:t1"]), [2, 3]);
        assert_eq!(ids(&["1..3"]), [2, 3]);
        assert_eq!(ids(&["1", "b"]), [1, 3]);
        assert_eq!(ids(&[]), [2, 3]);
        for missing in ["99", "nothing", "50..60"] {
            let selectors = vec![Selector::Label("a".into()), missing.parse().unwrap()];
            let error = store.select(&Query { selectors, ..Default::default() }).unwrap_err();
            assert!(matches!(&error, StoreError::NoMatch(_)), "{missing}: {error}");
        }
    }

    #[test]
    fn filters() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        let ok = Some(Exit::Code(0));
        let imported = RunRecord { exit: None, started_at: "2025-01-02 03:04:05".into(), ..record("old") };
        for mut run in [
            RunRecord { exit: ok, warmup: true, ..record("a") },
            RunRecord { exit: ok, tags: vec!["t1".into(), "t2".into()], ..record("a") },
            RunRecord { exit: ok, partial: true, program: "other".into(), ..record("b") },
            RunRecord { started_at: "2026-12-24T10:00:00Z".into(), ..record("c") },
            imported,
        ] {
            store.insert(&mut run).unwrap();
        }
        let none = Filter::default;
        let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        for (filter, expected) in [
            (none(), &[1, 2, 3, 4, 5][..]),
            (Filter { program: Some("the".into()), ..none() }, &[3]),
            (Filter { labels: words(&["a", "c"]), ..none() }, &[1, 2, 4]),
            (Filter { tags: words(&["t1", "t2"]), ..none() }, &[2]),
            (Filter { since: Some("2026-12-24".into()), ..none() }, &[4]),
            (Filter { until: Some("2026-12-24".into()), ..none() }, &[1, 2, 3, 5]),
            (Filter { since: Some("2025-01-02 03".into()), until: Some("2025-01-02 04".into()), ..none() }, &[5]),
            (Filter { host: Some(1), ..none() }, &[1, 2, 3, 4, 5]),
            (Filter { host: Some(2), ..none() }, &[]),
            (Filter { exit: ExitFilter::Ok, ..none() }, &[1, 2]),
            (Filter { exit: ExitFilter::Failed, ..none() }, &[3, 4]),
            (Filter { notes: vec![("Size in DB".into(), None)], ..none() }, &[1, 2, 3, 4, 5]),
            (Filter { notes: vec![("Size in DB".into(), Some("41".into()))], ..none() }, &[]),
            (Filter { labels: words(&["a"]), exit: ExitFilter::Failed, ..none() }, &[]),
            (Filter { program: Some("' OR 1 = 1 --".into()), ..none() }, &[]),
        ] {
            assert_eq!(ids(&store, &[], filter.clone(), Warmup::Include), expected, "{filter:?}");
        }
        assert_eq!(ids(&store, &["a"], none(), Warmup::Only), [1]);
    }

    #[test]
    fn last_is_the_last_run_that_fits_the_filter() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        for label in ["a", "b"] {
            store.insert(&mut record(label)).unwrap();
        }
        let filter = Filter { labels: vec!["a".into()], ..Default::default() };
        assert_eq!(ids(&store, &["last"], filter, Warmup::Exclude), [1]);
    }

    #[test]
    fn repeats_are_counted_per_configuration_and_boot() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        let other = |r: RunRecord| RunRecord { args: vec!["other".into()], ..r };
        for mut run in [
            RunRecord { boot: boot("b1"), ..record("x") },
            RunRecord { boot: boot("b1"), ..other(record("x")) },
            RunRecord { boot: boot("b1"), ..record("y") },
            RunRecord { boot: boot("b2"), ..record("x") },
            record("x"), // like a run of highwater 0.1, which recorded no boot
            RunRecord { boot: Some(Boot { id: None, source: "why".into(), uptime_ns: None }), ..record("x") },
        ] {
            store.insert(&mut run).unwrap();
        }
        let found: Vec<_> = store
            .select(&all())
            .unwrap()
            .iter()
            .map(|r| r.position.map(|p| (p.config_repeat, p.boot_run, p.boot_repeat)).unwrap())
            .collect();
        let known = |c, run, repeat| (c, Some(run), Some(repeat));
        let expected =
            [known(1, 1, 1), known(1, 2, 1), known(2, 3, 2), known(3, 1, 1), (4, None, None), (5, None, None)];
        assert_eq!(found, expected);
        let by = |boot| ids(&store, &[], Filter { boot: Some(boot), ..Default::default() }, Warmup::Include);
        assert_eq!((by(BootFilter::First), by(BootFilter::Repeat)), (vec![1, 2, 4], vec![3]));

        let args = record("x").args;
        assert_eq!(store.previous_in_boot("b1", None, "prog", &args, None).unwrap(), Some(3));
        assert_eq!(store.previous_in_boot("b1", None, "prog", &args, Some("/elsewhere")).unwrap(), None);
        assert_eq!(store.previous_in_boot("b3", None, "prog", &args, None).unwrap(), None);
    }

    #[test]
    fn a_declared_input_counts_across_commands() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        let on = |bytes, args: &[&str]| RunRecord {
            boot: boot("b1"),
            sizes: sizes(bytes),
            args: args.iter().map(|a| a.to_string()).collect(),
            ..record("x")
        };
        for mut run in [on(5, &["fast"]), on(5, &["best"]), on(6, &["best"]), on(5, &["best"])] {
            store.insert(&mut run).unwrap();
        }
        let runs = store.select(&all()).unwrap();
        let found: Vec<_> = runs.iter().filter_map(|r| r.position).map(|p| (p.config_repeat, p.boot_repeat)).collect();
        assert_eq!(found, [(1, Some(1)), (1, Some(2)), (1, Some(1)), (2, Some(3))]);
        let key = runs[0].input_key();
        assert!(key.is_some());
        assert_eq!(store.previous_in_boot("b1", key.as_deref(), "other", &[], None).unwrap(), Some(4));
        assert_eq!(store.previous_in_boot("b1", None, "prog", &["best".into()], None).unwrap(), None);
    }

    #[test]
    fn marks_and_tags_change_all_runs_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        for _ in 0..2 {
            store.insert(&mut record("a")).unwrap();
        }
        let mark = |mark, reason: &str| Mark { mark, reason: Some(reason.into()), marked_at: "t".into() };
        store.mark(&[1, 2], &mark(MarkKind::Faulty, "busy")).unwrap();
        store.mark(&[1], &mark(MarkKind::Faulty, "very busy")).unwrap();
        store.mark(&[1], &mark(MarkKind::Stale, "old")).unwrap();
        assert!(store.mark(&[2, 77], &mark(MarkKind::Stale, "x")).is_err());
        let marks = |store: &Store| -> Vec<Vec<String>> {
            let runs = store.select(&all()).unwrap();
            runs.iter().map(|r| r.marks.iter().map(|m| m.reason.clone().unwrap()).collect()).collect()
        };
        assert_eq!(marks(&store), [vec!["very busy", "old"], vec!["busy"]]);
        store.clear_marks(&[1, 2], &[MarkKind::Faulty]).unwrap();
        assert_eq!(marks(&store), [vec!["old"], vec![]]);
        store.tag(&[1, 2], &["new".into()], &["t1".into()]).unwrap();
        assert!(store.select(&all()).unwrap().iter().all(|r| r.tags == ["new"]));
    }

    /// Other programs rely on these names. Add columns or a `v2_` view, but never change them.
    #[test]
    fn documented_views_keep_their_columns() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        for (view, columns) in [
            (
                "v1_runs",
                "run_id group_id warmup label started_at program args cwd backend interval_ns exit_code exit_signal \
                 timed_out partial tool_version host_id faulty stale boot_id boot_source uptime_ns input_key \
                 config_repeat boot_run boot_repeat",
            ),
            ("v1_metrics", "run_id metric_id value unit quality source"),
            ("v1_samples", "run_id seq t_ns late_ns cpu_us mem_bytes tasks procs rss_bytes rchar wchar"),
            ("v1_notes", "run_id key value"),
            ("v1_tags", "run_id tag"),
            ("v1_warnings", "run_id seq text"),
            (
                "v1_sizes",
                "run_id name role path moment state kind logical_bytes allocated_bytes files directories links \
                 others shared_links newest_mtime_ns errors changed scan_ns detail",
            ),
            (
                "v1_configurations",
                "program args cwd input_key runs used warmups faulty stale boots first_since_boot first_run_id \
                 last_run_id",
            ),
            ("v1_hosts", "host_id os kernel cpu_model cpus governor virtual_machine"),
            ("v1_factors", "run_id name value number"),
            ("v1_experiments", "experiment_id name directory ordering seed reboot started_at planned_runs runs"),
            ("v1_experiment_runs", "run_id experiment_id position block repeated_later"),
            (
                "v1_processes",
                "run_id seq parent_seq pid name first_ns last_ns cpu_ns rss_peak_bytes read_bytes written_bytes \
                 quality",
            ),
        ] {
            let q = store.db.prepare(&format!("SELECT * FROM {view}")).unwrap();
            assert_eq!(q.column_names().collect::<Vec<_>>().join(" "), columns, "{view}");
        }
    }

    #[test]
    fn annotations_are_replaced_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        let id = store.insert(&mut record("a")).unwrap();
        store.annotate(&[id], &[("Size in DB".into(), "7".into()), ("n".into(), "v".into())]).unwrap();
        let run = store.select(&all()).unwrap().remove(0);
        assert_eq!(run.annotations["Size in DB"], "7");
        assert!(store.annotate(&[77], &[]).is_err());
    }

    #[test]
    fn foreign_and_newer_databases_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other.db");
        Connection::open(&path).unwrap().execute_batch("CREATE TABLE t (x)").unwrap();
        assert!(matches!(Store::create_or_open(&path), Err(StoreError::Foreign(_))));
        let path = dir.path().join("new.db");
        drop(Store::create_or_open(&path).unwrap());
        Connection::open(&path).unwrap().pragma_update(None, "user_version", 99).unwrap();
        assert!(matches!(Store::open(&path), Err(StoreError::TooNew { found: 99, .. })));
        assert!(matches!(Store::open(&dir.path().join("none.db")), Err(StoreError::Missing(_))));
    }
}
