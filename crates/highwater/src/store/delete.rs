//! Deleting runs, or only their time series.
use super::{Result, Store, StoreError};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::collections::BTreeSet;

impl Store {
    /// Deletes all of these runs or none. Experiments that have no run left go with them. Gives the
    /// number of these experiments.
    pub fn delete(&mut self, runs: &[i64], now: &str) -> Result<usize> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // The counters of the remaining runs must stay as they are.
        tx.execute_batch(
            "CREATE TEMP TABLE counters AS SELECT run_id, config_repeat, boot_run, boot_repeat FROM v1_runs;
             DELETE FROM gaps;",
        )?;
        let mut experiments = BTreeSet::new();
        for &run in runs {
            let experiment: Option<Option<i64>> = tx
                .prepare_cached(
                    "INSERT INTO deleted_runs
                     SELECT r.id, r.group_id, e.experiment_id, ?2
                     FROM runs r LEFT JOIN experiment_runs e ON e.run_id = r.id WHERE r.id = ?1
                     RETURNING experiment_id",
                )?
                .query_row(params![run, now], |r| r.get(0))
                .optional()?;
            experiments.extend(experiment.ok_or_else(|| StoreError::NoMatch(format!("#{run}")))?);
            tx.prepare_cached("DELETE FROM runs WHERE id = ?1")?.execute([run])?;
        }
        tx.execute_batch(
            "INSERT INTO gaps
             SELECT v.run_id, c.config_repeat - v.config_repeat, coalesce(c.boot_run - v.boot_run, 0),
                    coalesce(c.boot_repeat - v.boot_repeat, 0)
             FROM v1_runs v JOIN temp.counters c ON c.run_id = v.run_id
             WHERE c.config_repeat <> v.config_repeat OR c.boot_run <> v.boot_run OR c.boot_repeat <> v.boot_repeat;
             DROP TABLE temp.counters;",
        )?;
        let mut emptied = 0;
        for experiment in experiments {
            emptied += tx.execute(
                "DELETE FROM experiments
                 WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM experiment_runs WHERE experiment_id = ?1)",
                [experiment],
            )?;
        }
        tx.commit()?;
        Ok(emptied)
    }

    /// Deletes the time series and keeps everything else.
    pub fn delete_samples(&mut self, runs: &[i64]) -> Result<()> {
        self.for_each(runs, |tx, run| {
            tx.prepare_cached("DELETE FROM samples WHERE run_id = ?1")?.execute([run])?;
            Ok(())
        })
    }

    pub fn count_samples(&self, runs: &[i64]) -> Result<u64> {
        let mut q = self.db.prepare("SELECT count(*) FROM samples WHERE run_id = ?1")?;
        runs.iter().map(|run| Ok(q.query_row([run], |r| r.get::<_, i64>(0))? as u64)).sum()
    }

    /// Gives the space of deleted runs back, and overwrites what they contained.
    pub fn compact(&self) -> Result<()> {
        Ok(self.db.execute_batch("VACUUM")?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::Boot;
    use crate::platform::Sample;
    use crate::record::RunRecord;
    use crate::store::{Query, Warmup};

    fn store_with(runs: &[(&str, Option<&str>)]) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create_or_open(&dir.path().join("s.db")).unwrap();
        runs.iter().for_each(|(program, boot)| add(&mut store, program, *boot));
        (dir, store)
    }

    fn add(store: &mut Store, program: &str, boot: Option<&str>) {
        let boot = boot.map(|id| Boot { id: Some(id.into()), source: "test".into(), uptime_ns: None });
        let samples = vec![Sample::default(); 3];
        let mut run = RunRecord { program: program.into(), boot, samples, ..Default::default() };
        store.insert(&mut run).unwrap();
    }

    fn runs(store: &Store) -> Vec<RunRecord> {
        store.select(&Query { warmup: Warmup::Include, ..Default::default() }).unwrap()
    }

    /// Id, repeat of the command, number in the boot, repeat in the boot.
    fn counters(store: &Store) -> Vec<(i64, i64, Option<i64>, Option<i64>)> {
        let counters = |r: &RunRecord| {
            let p = r.position.unwrap();
            (r.id.unwrap(), p.config_repeat, p.boot_run, p.boot_repeat)
        };
        runs(store).iter().map(counters).collect()
    }

    #[test]
    fn a_repeated_run_never_becomes_the_first_since_a_boot() {
        let b1 = Some("b1");
        let (_dir, mut store) =
            store_with(&[("a", b1), ("a", b1), ("b", b1), ("a", b1), ("b", b1), ("a", None), ("a", Some("b2"))]);
        let before = counters(&store);
        store.delete(&[1, 3], "t").unwrap();
        let kept: Vec<_> = before.iter().copied().filter(|c| ![1, 3].contains(&c.0)).collect();
        assert_eq!(counters(&store), kept);
        store.delete(&[4], "t").unwrap();
        let kept: Vec<_> = kept.into_iter().filter(|c| c.0 != 4).collect();
        assert_eq!(counters(&store), kept);
        // Later runs go on counting from the last run that is left. For 'a' in b1 that is the second.
        add(&mut store, "a", b1);
        assert_eq!(counters(&store).last(), Some(&(8, 6, Some(6), Some(3))));
    }

    #[test]
    fn numbers_are_never_used_again() {
        let (_dir, mut store) = store_with(&[("a", None), ("b", None), ("c", None)]);
        store.delete(&[2, 3], "t").unwrap();
        add(&mut store, "d", None);
        let found: Vec<_> = runs(&store).iter().map(|r| (r.id, r.group)).collect();
        assert_eq!(found, [(Some(1), Some(1)), (Some(4), Some(4))]);
        let deleted: i64 = store.db.query_row("SELECT count(*) FROM deleted_runs", [], |r| r.get(0)).unwrap();
        assert_eq!(deleted, 2);
    }

    #[test]
    fn all_or_nothing_and_no_leftovers() {
        let (_dir, mut store) = store_with(&[("a", Some("b")), ("a", Some("b"))]);
        let before = counters(&store);
        assert!(matches!(store.delete(&[1, 77], "t"), Err(StoreError::NoMatch(_))));
        assert_eq!(counters(&store), before);
        assert_eq!(store.count_samples(&[1, 2]).unwrap(), 6);
        store.delete(&[1], "t").unwrap();
        store.compact().unwrap();
        for table in ["runs", "run_context", "gaps"] {
            let rows: i64 = store.db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap();
            assert_eq!(rows, 1, "{table}");
        }
        assert_eq!(store.count_samples(&[1, 2]).unwrap(), 3);
        store.delete_samples(&[2]).unwrap();
        assert_eq!((store.count_samples(&[2]).unwrap(), runs(&store).len()), (0, 1));
    }
}
