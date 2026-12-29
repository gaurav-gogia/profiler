//! Creates new stores and brings older ones to the current schema.
use super::{Result, StoreError};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// Marks the file as ours ("HWtr"), so another program's database is never modified.
const APPLICATION_ID: i32 = 0x4857_7472;

/// Applied in order. The schema version of a store is the number of migrations it has seen.
const MIGRATIONS: &[&str] = &[
    include_str!("schema.sql"),
    include_str!("migrations/0002.sql"),
    include_str!("migrations/0003.sql"),
    include_str!("migrations/0004.sql"),
];
pub(super) const VERSION: i32 = MIGRATIONS.len() as i32;

/// An upgrade that happened when the store was opened.
#[derive(Debug)]
pub struct Upgrade {
    pub from: i32,
    pub to: i32,
    /// The store as it was before.
    pub backup: PathBuf,
}

pub(super) fn migrate(db: &mut Connection, path: &Path) -> Result<Option<Upgrade>> {
    migrate_with(db, path, MIGRATIONS)
}

fn migrate_with(db: &mut Connection, path: &Path, migrations: &[&str]) -> Result<Option<Upgrade>> {
    let name = || path.display().to_string();
    let newest = migrations.len() as i32;
    // Taking the write lock first means that nobody can add a run between backup and upgrade.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let app: i32 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let tables: i64 = tx.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
    let is_new = app == 0 && tables == 0;
    if !is_new && (app != APPLICATION_ID || version < 1) {
        return Err(StoreError::Foreign(name()));
    }
    if version > newest {
        return Err(StoreError::TooNew { path: name(), found: version });
    }
    if is_new {
        apply(&tx, migrations, newest)?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.commit()?;
        return Ok(None);
    }
    if version == newest {
        return Ok(None);
    }
    let backup = Backup::write(path, version)?;
    apply(&tx, &migrations[version as usize..], newest)?;
    // From here on the backup stays, even if the commit fails.
    let backup = backup.keep()?;
    tx.commit()?;
    Ok(Some(Upgrade { from: version, to: newest, backup }))
}

fn apply(tx: &Transaction, migrations: &[&str], version: i32) -> Result<()> {
    for sql in migrations {
        tx.execute_batch(sql)?;
    }
    Ok(tx.pragma_update(None, "user_version", version)?)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// A copy under a temporary name. It is deleted again unless `keep` is called.
struct Backup {
    partial: PathBuf,
    path: PathBuf,
}

impl Backup {
    fn write(store: &Path, version: i32) -> Result<Backup> {
        let path = with_suffix(store, &format!(".v{version}.bak"));
        let failed = |source: io::Error| StoreError::Backup { path: path.display().to_string(), source };
        if path.try_exists().map_err(failed)? {
            return Err(StoreError::BackupExists(path.display().to_string()));
        }
        let partial = with_suffix(&path, &format!(".{}.tmp", std::process::id()));
        let backup = Backup { partial, path: path.clone() };
        let target =
            backup.partial.to_str().ok_or_else(|| failed(io::Error::other("the path is not valid Unicode")))?;
        // A connection of its own, because a transaction is open on the other one. Copying the
        // file directly would drop the locks of this process on Unix.
        Connection::open_with_flags(store, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|db| db.execute("VACUUM INTO ?1", [target]))
            .map_err(|e| failed(io::Error::other(e)))?;
        // SQLite does not flush the copy to the disk by itself.
        File::options().write(true).open(&backup.partial).and_then(|f| f.sync_all()).map_err(failed)?;
        Ok(backup)
    }

    fn keep(self) -> Result<PathBuf> {
        fs::rename(&self.partial, &self.path)
            .map_err(|source| StoreError::Backup { path: self.path.display().to_string(), source })?;
        Ok(self.path.clone())
    }
}

impl Drop for Backup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.partial); // absent after `keep`
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Query, Store, Warmup};
    use super::*;

    /// Written by the released highwater 0.1.0.
    const V1_STORE: &[u8] = include_bytes!("../../tests/data/store-v1.db");

    fn v1_store() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        fs::write(&path, V1_STORE).unwrap();
        (dir, path)
    }

    fn files(dir: &tempfile::TempDir) -> Vec<String> {
        let mut names: Vec<_> =
            fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn version(path: &Path) -> i32 {
        Connection::open(path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
    }

    /// Every row of every table that version 1 has.
    fn v1_rows(path: &Path) -> Vec<String> {
        let db = Connection::open(path).unwrap();
        let mut out = Vec::new();
        for table in ["hosts", "runs", "metrics", "samples", "annotations", "tags", "warnings", "calibrations"] {
            let mut query = db.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let columns = query.column_count();
            let mut rows = query.query([]).unwrap();
            while let Some(r) = rows.next().unwrap() {
                let cells: Vec<_> = (0..columns).map(|i| r.get::<_, rusqlite::types::Value>(i).unwrap()).collect();
                out.push(format!("{table} {cells:?}"));
            }
        }
        out
    }

    #[test]
    fn a_v1_store_is_upgraded_once_and_keeps_its_rows() {
        let (dir, path) = v1_store();
        let before = v1_rows(&path);
        assert!(before.len() > 100);
        let store = Store::open(&path).unwrap();
        let upgrade = store.upgraded.as_ref().unwrap();
        assert_eq!((upgrade.from, upgrade.to), (1, VERSION));
        let every_run = Query { warmup: Warmup::Include, ..Default::default() };
        assert_eq!(store.select(&every_run).unwrap().len(), 8);
        let problems: i64 =
            store.db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r.get(0)).unwrap();
        assert_eq!(problems, 0);
        drop(store);
        assert_eq!(v1_rows(&path), before);
        assert_eq!((version(&path), version(&dir.path().join("s.db.v1.bak"))), (VERSION, 1));
        assert_eq!(v1_rows(&dir.path().join("s.db.v1.bak")), before);
        assert!(Store::open(&path).unwrap().upgraded.is_none());
        assert_eq!(files(&dir), ["s.db", "s.db.v1.bak"]);
    }

    #[test]
    fn a_failed_upgrade_changes_nothing() {
        let (dir, path) = v1_store();
        let broken = [MIGRATIONS[0], "CREATE TABLE extra (x); DELETE FROM runs; SELECT no_such_function();"];
        let mut db = Connection::open(&path).unwrap();
        assert!(matches!(migrate_with(&mut db, &path, &broken), Err(StoreError::Sql(_))));
        drop(db);
        assert!(fs::read(&path).unwrap() == V1_STORE);
        assert_eq!(files(&dir), ["s.db"]);
    }

    #[test]
    fn an_existing_backup_is_never_replaced() {
        let (dir, path) = v1_store();
        fs::write(dir.path().join("s.db.v1.bak"), "precious").unwrap();
        assert!(matches!(Store::open(&path), Err(StoreError::BackupExists(_))));
        assert!(fs::read(&path).unwrap() == V1_STORE);
        assert_eq!(fs::read(dir.path().join("s.db.v1.bak")).unwrap(), b"precious");
        assert_eq!(files(&dir), ["s.db", "s.db.v1.bak"]);
    }

    #[test]
    fn a_new_store_equals_an_upgraded_one() {
        let schema = |path: &Path| -> Vec<(String, Option<String>)> {
            let store = Store::create_or_open(path).unwrap();
            let mut q = store.db.prepare("SELECT name, sql FROM sqlite_schema ORDER BY name").unwrap();
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
        };
        let dir = tempfile::tempdir().unwrap();
        let new = schema(&dir.path().join("new.db"));
        for from in 1..MIGRATIONS.len() {
            let old = dir.path().join(format!("old{from}.db"));
            migrate_with(&mut Connection::open(&old).unwrap(), &old, &MIGRATIONS[..from]).unwrap();
            assert_eq!(version(&old), from as i32);
            assert_eq!(schema(&old), new, "from version {from}");
            assert_eq!(version(&with_suffix(&old, &format!(".v{from}.bak"))), from as i32);
        }
        assert!(!files(&dir).iter().any(|name| name.starts_with("new.db.")));
    }

    #[test]
    fn only_one_of_several_programs_upgrades() {
        let (_dir, path) = v1_store();
        let upgrades = std::thread::scope(|s| {
            let all: Vec<_> = (0..4).map(|_| s.spawn(|| Store::open(&path).unwrap().upgraded.is_some())).collect();
            all.into_iter().map(|t| t.join().unwrap()).filter(|upgraded| *upgraded).count()
        });
        assert_eq!(upgrades, 1);
    }
}
