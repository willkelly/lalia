//! Opens everything that a store has saved, for a person who wants to know
//! before an update whether the new version can read it. Never in an app.
use crate::original::{content, content_columns};
use crate::sync::Record;
use anyhow::{Result, ensure};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::wire::SignedEnvelope;

/// What a store holds. None of it says anything about the store as a whole.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Checked {
    pub records: u64,
    /// Those that another device has to send again.
    pub damaged: u64,
    pub messages: u64,
    /// Those of a damaged record.
    pub closed: u64,
}

impl crate::CoreStore {
    /// An error if this store cannot be trusted. It ends early, with what was
    /// found until then, when `go_on` says no.
    pub fn check(&self, go_on: &dyn Fn() -> bool) -> Result<Checked> {
        let judge = |error| self.conn.health.judge(error);
        let checked = self.open_all(go_on).map_err(judge)?;
        // Not every reader passes it on.
        ensure!(!self.is_unreadable(), crate::Unreadable);
        Ok(checked)
    }

    fn open_all(&self, go_on: &dyn Fn() -> bool) -> Result<Checked> {
        let db = &self.conn;
        let said: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        ensure!(said == "ok", "SQLite finds damage in the file");
        let mut found = Checked::default();
        let mut all = db.prepare("SELECT record_no FROM sync_records")?;
        for n in all.query_map([], |r| r.get(0))? {
            if !go_on() {
                return Ok(found);
            }
            let Some(record) = Record::read(db, n?)? else {
                continue;
            };
            let good = record.damage.is_none()
                && SignedEnvelope::from_bytes(&record.raw)
                    .is_ok_and(|env| entry_envelope_hash(&env) == record.id);
            found.records += 1;
            found.damaged += u64::from(!good);
        }
        let mut all = db.prepare(concat!(
            "SELECT ",
            content_columns!(),
            " FROM entries e JOIN sync_records r ON r.record_no=e.record WHERE e.mark=0",
        ))?;
        let mut rows = all.query([])?;
        while let Some(r) = rows.next()? {
            if !go_on() {
                break;
            }
            let said = content(db, r, 0)?;
            found.messages += 1;
            found.closed += u64::from(said.is_none());
        }
        Ok(found)
    }
}
