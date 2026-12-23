//! SQLite storage. Every run is written in one transaction.
use crate::metrics::{self, Metric, Quality};
use crate::platform::Sample;
use crate::record::RunRecord;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params, params_from_iter};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

/// Marks the file as ours ("HWtr"), so another program's database is never modified.
const APPLICATION_ID: i32 = 0x4857_7472;
const VERSION: i32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("there is no result store at '{0}'")]
    Missing(String),
    #[error("'{0}' is an SQLite database, but not a highwater store")]
    Foreign(String),
    #[error("'{path}' was written by a newer version of highwater (schema {found}, this version knows {VERSION})")]
    TooNew { path: String, found: i32 },
    #[error("no run matches '{0}'")]
    NoMatch(String),
    #[error("result store: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("result store: {0}")]
    Json(#[from] serde_json::Error),
}
type Result<T> = std::result::Result<T, StoreError>;

/// Which runs a command applies to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    /// The most recent run.
    Last,
    Run(i64),
    Group(i64),
    Label(String),
    Tag(String),
}

impl FromStr for Selector {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Selector, String> {
        let id = |n: &str| n.parse().map_err(|_| format!("'{n}' is not a number"));
        Ok(match s.split_once(':') {
            Some(("group", n)) => Selector::Group(id(n)?),
            Some(("tag", t)) => Selector::Tag(t.into()),
            Some(("label", l)) => Selector::Label(l.into()),
            _ if s == "last" => Selector::Last,
            _ if s.starts_with('#') => Selector::Run(id(&s[1..])?),
            _ if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => Selector::Run(id(s)?),
            _ if s.is_empty() => return Err("empty selector".into()),
            _ => Selector::Label(s.into()),
        })
    }
}

impl std::fmt::Display for Selector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Selector::Last => write!(f, "last"),
            Selector::Run(n) => write!(f, "#{n}"),
            Selector::Group(n) => write!(f, "group:{n}"),
            Selector::Label(l) => write!(f, "{l}"),
            Selector::Tag(t) => write!(f, "tag:{t}"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub label: Option<String>,
    pub tag: Option<String>,
    /// Compared with the start time as text, so any prefix of an RFC 3339 date works.
    pub since: Option<String>,
    pub program: Option<String>,
}

pub struct Store {
    db: Connection,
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
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let app: i32 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        let version: i32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let tables: i64 = tx.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
        if app != APPLICATION_ID {
            if tables > 0 || app != 0 {
                return Err(StoreError::Foreign(path.display().to_string()));
            }
            tx.execute_batch(include_str!("schema.sql"))?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.pragma_update(None, "user_version", VERSION)?;
        } else if version > VERSION {
            return Err(StoreError::TooNew { path: path.display().to_string(), found: version });
        }
        tx.commit()?;
        Ok(Store { db })
    }

    /// Stores a run and sets its id, and its group if it has none yet.
    pub fn insert(&mut self, run: &mut RunRecord) -> Result<i64> {
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let host = serde_json::to_string(&run.host)?;
        tx.execute("INSERT OR IGNORE INTO hosts (info) VALUES (?1)", [&host])?;
        let host: i64 = tx.query_row("SELECT id FROM hosts WHERE info = ?1", [&host], |r| r.get(0))?;
        let group = match run.group {
            Some(g) => g,
            None => tx.query_row("SELECT coalesce(max(group_id), 0) + 1 FROM runs", [], |r| r.get(0))?,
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
                host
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
        }
        tx.commit()?;
        run.id = Some(id);
        run.group = Some(group);
        Ok(id)
    }

    /// Runs matching a selector, oldest first. Warmups are included only when named by id.
    pub fn select(&self, selector: &Selector, with_samples: bool) -> Result<Vec<RunRecord>> {
        let (condition, value): (_, rusqlite::types::Value) = match selector {
            Selector::Last => ("id = (SELECT max(id) FROM runs WHERE warmup = 0 AND ?1 = 0)", 0.into()),
            Selector::Run(n) => ("id = ?1", (*n).into()),
            Selector::Group(n) => ("group_id = ?1 AND warmup = 0", (*n).into()),
            Selector::Label(l) => ("label = ?1 AND warmup = 0", l.clone().into()),
            Selector::Tag(t) => ("id IN (SELECT run_id FROM tags WHERE tag = ?1) AND warmup = 0", t.clone().into()),
        };
        let runs = self.load(condition, &[value], with_samples)?;
        if runs.is_empty() { Err(StoreError::NoMatch(selector.to_string())) } else { Ok(runs) }
    }

    pub fn list(&self, filter: &Filter) -> Result<Vec<RunRecord>> {
        let mut conditions = vec!["1 = 1"];
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        for (sql, value) in [
            ("label = ?", &filter.label),
            ("id IN (SELECT run_id FROM tags WHERE tag = ?)", &filter.tag),
            ("started_at >= ?", &filter.since),
            ("instr(program, ?) > 0", &filter.program),
        ] {
            if let Some(v) = value {
                conditions.push(sql);
                values.push(v.clone().into());
            }
        }
        self.load(&conditions.join(" AND "), &values, false)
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

    /// Sets annotations on a run, replacing values with the same key.
    pub fn annotate(&mut self, run: i64, notes: &[(String, String)]) -> Result<()> {
        let tx = self.db.transaction()?;
        let known: Option<()> = tx.query_row("SELECT 1 FROM runs WHERE id = ?1", [run], |_| Ok(())).optional()?;
        known.ok_or_else(|| StoreError::NoMatch(format!("#{run}")))?;
        for (key, value) in notes {
            tx.execute("INSERT OR REPLACE INTO annotations VALUES (?1, ?2, ?3)", params![run, key, value])?;
        }
        tx.commit()?;
        Ok(())
    }

    fn load(&self, condition: &str, values: &[rusqlite::types::Value], with_samples: bool) -> Result<Vec<RunRecord>> {
        let mut query = self.db.prepare(&format!(
            "SELECT id, group_id, warmup, label, started_at, program, args, cwd, env_names, backend, interval_ns,
                    exit, timed_out, partial, tool_version, (SELECT info FROM hosts WHERE hosts.id = host_id)
             FROM runs WHERE {condition} ORDER BY id"
        ))?;
        let mut rows = query.query(params_from_iter(values))?;
        let mut runs = Vec::new();
        while let Some(r) = rows.next()? {
            runs.push(self.read_run(r, with_samples)?);
        }
        Ok(runs)
    }

    fn read_run(&self, r: &Row, with_samples: bool) -> Result<RunRecord> {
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
        metrics.sort_by_key(|m| metrics::ALL.iter().chain(metrics::LEGACY).position(|d| *d == m.def));

        let samples = if with_samples { self.read_samples(id)? } else { Vec::new() };
        Ok(RunRecord {
            id: Some(id),
            group: Some(r.get(1)?),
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
            metrics,
            warnings: firsts("SELECT text, '' FROM warnings WHERE run_id = ?1 ORDER BY seq")?,
            samples,
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics as m;
    use crate::platform::Exit;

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

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let mut run = record("x");
        let id = Store::create_or_open(&path).unwrap().insert(&mut run).unwrap();
        let back = Store::open(&path).unwrap().select(&Selector::Run(id), true).unwrap().remove(0);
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
        assert_eq!(store.list(&Filter::default()).unwrap().len(), 1);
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
        let ids = |s: &str| -> Vec<i64> {
            store.select(&s.parse().unwrap(), false).unwrap().iter().filter_map(|r| r.id).collect()
        };
        assert_eq!(ids("a"), [2]);
        assert_eq!(ids("group:1"), [2]);
        assert_eq!(ids("#1"), [1]);
        assert_eq!(ids("last"), [3]);
        assert_eq!(ids("tag:t1"), [2, 3]);
        assert!(matches!(store.select(&Selector::Run(99), false), Err(StoreError::NoMatch(_))));
        assert_eq!(store.list(&Filter { label: Some("a".into()), ..Default::default() }).unwrap().len(), 2);
    }

    #[test]
    fn annotations_are_replaced_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        let id = store.insert(&mut record("a")).unwrap();
        store.annotate(id, &[("Size in DB".into(), "7".into()), ("n".into(), "v".into())]).unwrap();
        let run = store.select(&Selector::Run(id), false).unwrap().remove(0);
        assert_eq!(run.annotations["Size in DB"], "7");
        assert!(store.annotate(77, &[]).is_err());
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
