use crate::db::{Connection, Transaction};
use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, params, types::FromSql};

pub(crate) fn read<T: FromSql>(db: &Connection, key: &str) -> Result<Option<T>> {
    Ok(db
        .query_row("SELECT v FROM meta WHERE k=?", [key], |r| r.get(0))
        .optional()?)
}

pub(crate) fn save(db: &Connection, key: &str, value: &[u8]) -> Result<()> {
    db.execute(
        "INSERT INTO meta(k, v) VALUES(?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
        params![key, value],
    )?;
    Ok(())
}

pub(crate) struct Counter(&'static str, &'static str);

pub(crate) const ENTRY: Counter = Counter("next_nr", "entry number exhausted");
pub(crate) const GENERATION: Counter = Counter("sync_generation", "generation exhausted");

impl Counter {
    pub(crate) fn read(&self, db: &Connection) -> Result<i64> {
        Ok(read(db, self.0)?.map_or(0, i64::from_be_bytes))
    }

    pub(crate) fn advance(&self, tx: &Transaction<'_>) -> Result<i64> {
        let next = self.read(tx)?.checked_add(1).context(self.1)?;
        save(tx, self.0, &next.to_be_bytes())?;
        Ok(next)
    }
}
