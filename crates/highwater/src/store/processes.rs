//! What single processes of a run used.
use super::{Result, Store};
use crate::metrics::Quality;
use crate::platform::{ProcessList, ProcessUsage};
use crate::record::RunRecord;
use rusqlite::{OptionalExtension, Transaction, params};

impl Store {
    pub fn load_processes(&self, run: &mut RunRecord) -> Result<()> {
        run.processes = run.id.map_or(Ok(None), |id| self.read_processes(id))?;
        Ok(())
    }

    fn read_processes(&self, run: i64) -> Result<Option<ProcessList>> {
        let list = self
            .db
            .prepare_cached("SELECT quality, unlisted FROM process_lists WHERE run_id = ?1")?
            .query_row([run], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .optional()?;
        let Some((quality, unlisted)) = list else { return Ok(None) };
        // The table allows no other text.
        let quality = Quality::parse(&quality).ok_or(rusqlite::Error::InvalidQuery)?;
        let mut q = self.db.prepare_cached(
            "SELECT pid, parent_seq, name, first_ns, last_ns, cpu_ns, rss_peak, read_bytes, written_bytes
             FROM processes WHERE run_id = ?1 ORDER BY seq",
        )?;
        let rows = q.query_map([run], |r| {
            let optional = |i: usize| r.get::<_, Option<i64>>(i).map(|v| v.map(|v| v as u64));
            Ok(ProcessUsage {
                pid: r.get(0)?,
                parent: optional(1)?.map(|seq| seq as usize),
                name: r.get(2)?,
                first_ns: r.get::<_, i64>(3)? as u64,
                last_ns: r.get::<_, i64>(4)? as u64,
                cpu_ns: optional(5)?,
                rss_peak: optional(6)?,
                read_bytes: optional(7)?,
                written_bytes: optional(8)?,
            })
        })?;
        let processes = rows.collect::<rusqlite::Result<_>>()?;
        Ok(Some(ProcessList { quality, processes, unlisted: unlisted as u64 }))
    }
}

pub(super) fn insert_processes(tx: &Transaction, run: i64, list: &ProcessList) -> Result<()> {
    let row = params![run, list.quality.as_str(), list.unlisted as i64];
    tx.execute("INSERT INTO process_lists VALUES (?1, ?2, ?3)", row)?;
    let mut add = tx.prepare("INSERT INTO processes VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)")?;
    for (seq, p) in list.processes.iter().enumerate() {
        add.execute(params![
            run,
            seq as i64,
            p.parent.map(|seq| seq as i64),
            p.pid,
            p.name,
            p.first_ns as i64,
            p.last_ns as i64,
            p.cpu_ns.map(|v| v as i64),
            p.rss_peak.map(|v| v as i64),
            p.read_bytes.map(|v| v as i64),
            p.written_bytes.map(|v| v as i64)
        ])?;
    }
    Ok(())
}
