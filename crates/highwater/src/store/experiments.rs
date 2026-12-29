//! Experiments and the place of their runs.
use super::{Result, Store};
use crate::experiment::plan::Plan;
use crate::experiment::{Factor, Level, Order, Place, Reboot};
use rusqlite::{OptionalExtension, Row, Transaction, params};

/// An experiment as it was started.
#[derive(Clone, Debug, PartialEq)]
pub struct Experiment {
    pub name: String,
    /// The folder of the benchmark file.
    pub directory: String,
    pub file_text: String,
    pub order: Order,
    pub seed: Option<u64>,
    pub reboot: Reboot,
    pub plan: Plan,
    pub started_at: String,
}

/// What happened at one position of the plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub run: i64,
    /// Starting at 1.
    pub position: i64,
    pub group: i64,
    pub boot_id: Option<String>,
    pub partial: bool,
    /// Exited with 0 and in time.
    pub succeeded: bool,
}

/// For columns whose checks allow no other text.
fn known<T>(value: Option<T>) -> rusqlite::Result<T> {
    value.ok_or(rusqlite::Error::InvalidQuery)
}

impl Store {
    pub fn start_experiment(&mut self, e: &Experiment) -> Result<i64> {
        self.db.execute(
            "INSERT INTO experiments (id, name, directory, file_text, ordering, seed, reboot, plan, started_at)
             VALUES (max(coalesce((SELECT max(id) FROM experiments), 0),
                         coalesce((SELECT max(experiment_id) FROM deleted_runs), 0)) + 1,
                     ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                e.name,
                e.directory,
                e.file_text,
                e.order.as_str(),
                e.seed.map(|s| s as i64),
                e.reboot.as_str(),
                serde_json::to_string(&e.plan)?,
                e.started_at
            ],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// The newest experiment with this name.
    pub fn latest_experiment(&self, name: &str) -> Result<Option<(i64, Experiment)>> {
        let sql = "SELECT id, name, directory, file_text, ordering, seed, reboot, started_at, plan
                   FROM experiments WHERE name = ?1 ORDER BY id DESC LIMIT 1";
        let read = |r: &Row| {
            let experiment = Experiment {
                name: r.get(1)?,
                directory: r.get(2)?,
                file_text: r.get(3)?,
                order: known(Order::parse(&r.get::<_, String>(4)?))?,
                seed: r.get::<_, Option<i64>>(5)?.map(|s| s as u64),
                reboot: known(Reboot::parse(&r.get::<_, String>(6)?))?,
                started_at: r.get(7)?,
                plan: Plan { configurations: Vec::new(), steps: Vec::new() },
            };
            Ok((r.get(0)?, experiment, r.get::<_, String>(8)?))
        };
        let Some((id, mut experiment, plan)) = self.db.query_row(sql, [name], read).optional()? else {
            return Ok(None);
        };
        experiment.plan = serde_json::from_str(&plan)?;
        Ok(Some((id, experiment)))
    }

    /// Every run of an experiment, oldest first.
    pub fn attempts(&self, experiment: i64) -> Result<Vec<Attempt>> {
        let mut q = self.db.prepare(
            "SELECT e.run_id, e.position, r.group_id, c.boot_id, r.partial,
                    coalesce(json_extract(r.exit, '$.code') = 0, 0) AND r.timed_out = 0 AND r.partial = 0
             FROM experiment_runs e JOIN runs r ON r.id = e.run_id LEFT JOIN run_context c ON c.run_id = e.run_id
             WHERE e.experiment_id = ?1 ORDER BY e.run_id",
        )?;
        let rows = q.query_map([experiment], |r| {
            Ok(Attempt {
                run: r.get(0)?,
                position: r.get(1)?,
                group: r.get(2)?,
                boot_id: r.get(3)?,
                partial: r.get(4)?,
                succeeded: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn read_place(&self, run: i64) -> Result<Option<Place>> {
        let mut q = self.db.prepare_cached(
            "SELECT r.experiment_id, e.name, e.ordering, e.seed, e.reboot, r.position, r.block, r.repeated_later
             FROM v1_experiment_runs r JOIN experiments e ON e.id = r.experiment_id WHERE r.run_id = ?1",
        )?;
        let place = q.query_row([run], |r| {
            Ok(Place {
                experiment: r.get(0)?,
                name: r.get(1)?,
                order: known(Order::parse(&r.get::<_, String>(2)?))?,
                seed: r.get::<_, Option<i64>>(3)?.map(|s| s as u64),
                reboot: known(Reboot::parse(&r.get::<_, String>(4)?))?,
                position: r.get(5)?,
                block: r.get(6)?,
                repeated_later: r.get(7)?,
            })
        });
        Ok(place.optional()?)
    }

    pub(super) fn read_factors(&self, run: i64) -> Result<Vec<Factor>> {
        let mut q =
            self.db.prepare_cached("SELECT name, value, number FROM factors WHERE run_id = ?1 ORDER BY name")?;
        let rows = q.query_map([run], |r| {
            Ok(Factor { name: r.get(0)?, level: Level { text: r.get(1)?, number: r.get(2)? } })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

pub(super) fn insert_place(tx: &Transaction, run: i64, place: Option<&Place>, factors: &[Factor]) -> Result<()> {
    if let Some(p) = place {
        let row = params![run, p.experiment, p.position, p.block];
        tx.execute("INSERT INTO experiment_runs VALUES (?1, ?2, ?3, ?4)", row)?;
    }
    for f in factors {
        let row = params![run, f.name, f.level.text, f.level.number];
        tx.execute("INSERT INTO factors VALUES (?1, ?2, ?3, ?4)", row)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::experiment::plan::steps;
    use crate::platform::Exit;
    use crate::record::RunRecord;
    use crate::store::{ExperimentFilter, Filter, Query};

    fn experiment(name: &str) -> Experiment {
        Experiment {
            name: name.into(),
            directory: "/bench".into(),
            file_text: "version = 1".into(),
            order: Order::Random,
            seed: Some(7),
            reboot: Reboot::Off,
            plan: Plan {
                configurations: vec![vec![("n".into(), "1".into())], vec![("n".into(), "2".into())]],
                steps: steps(2, 0, 2, Order::Random, 7),
            },
            started_at: "2026-12-29T00:00:00Z".into(),
        }
    }

    fn run(experiment: i64, position: i64, code: i32, n: &str) -> RunRecord {
        let place = Place {
            experiment,
            name: "x".into(),
            order: Order::Random,
            seed: Some(7),
            reboot: Reboot::Off,
            position,
            block: Some((position + 1) / 2),
            repeated_later: false,
        };
        RunRecord {
            started_at: "2026-12-29T00:00:00Z".into(),
            program: "p".into(),
            exit: Some(Exit::Code(code)),
            place: Some(place),
            factors: vec![Factor { name: "n".into(), level: Level { text: n.into(), number: n.parse().ok() } }],
            ..Default::default()
        }
    }

    #[test]
    fn experiments_come_back_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        assert_eq!(store.latest_experiment("x").unwrap(), None);
        store.start_experiment(&experiment("x")).unwrap();
        let second = Experiment { started_at: "later".into(), ..experiment("x") };
        store.start_experiment(&second).unwrap();
        store.start_experiment(&experiment("y")).unwrap();
        assert_eq!(store.latest_experiment("x").unwrap(), Some((2, second)));
        // The seed belongs to a random order and to no other.
        assert!(store.start_experiment(&Experiment { seed: None, ..experiment("z") }).is_err());
    }

    #[test]
    fn an_experiment_goes_with_its_last_run() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        for name in ["x", "y"] {
            let id = store.start_experiment(&experiment(name)).unwrap();
            store.insert(&mut run(id, 1, 0, "1")).unwrap();
            store.insert(&mut run(id, 2, 0, "2")).unwrap();
        }
        assert_eq!(store.delete(&[2], "t").unwrap(), 0);
        assert_eq!(store.attempts(1).unwrap().len(), 1, "the position can be measured again");
        assert_eq!(store.delete(&[3, 4], "t").unwrap(), 1);
        assert_eq!(store.latest_experiment("y").unwrap(), None);
        assert_eq!(store.start_experiment(&experiment("z")).unwrap(), 3, "the number of y is not used again");
    }

    #[test]
    fn a_repeated_position_counts_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        let id = store.start_experiment(&experiment("x")).unwrap();
        for mut r in [run(id, 1, 0, "1"), run(id, 2, 3, "2"), run(id, 2, 0, "2")] {
            store.insert(&mut r).unwrap();
        }
        assert!(store.insert(&mut run(99, 1, 0, "1")).is_err(), "an unknown experiment");
        let attempts = store.attempts(id).unwrap();
        let found: Vec<_> = attempts.iter().map(|a| (a.position, a.succeeded)).collect();
        assert_eq!(found, [(1, true), (2, false), (2, true)]);

        let runs = store.select(&Query::default()).unwrap();
        let places: Vec<_> = runs.iter().filter_map(|r| r.place.as_ref()).map(|p| p.repeated_later).collect();
        assert_eq!(places, [false, true, false]);
        assert_eq!(runs[0].place, run(id, 1, 0, "1").place);
        assert_eq!(runs[0].factors, run(id, 1, 0, "1").factors);

        let ids = |filter| -> Vec<i64> {
            let runs = store.select(&Query { filter, ..Default::default() }).unwrap();
            runs.iter().filter_map(|r| r.id).collect()
        };
        let factor = |v: &str| Filter { factors: vec![("n".into(), v.into())], ..Default::default() };
        assert_eq!((ids(factor("2")), ids(factor("3"))), (vec![2, 3], vec![]));
        let of = |e| Filter { experiment: Some(e), ..Default::default() };
        assert_eq!(ids(of(ExperimentFilter::Name("x".into()))), [1, 2, 3]);
        assert_eq!(ids(of(ExperimentFilter::Name("y".into()))), [0i64; 0]);
        assert_eq!(ids(of(ExperimentFilter::Id(id))), [1, 2, 3]);
    }
}
