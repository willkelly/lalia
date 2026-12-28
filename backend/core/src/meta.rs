use crate::db::{Connection, Transaction};
use anyhow::{Context, Result};
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::link::Capabilities;
use lalia_proto::roster::RosterState;
use minicbor::bytes::ByteVec;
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

/// An older app can have taken a removal without knowing about these rows.
/// Check on open as well as in the transaction accepting a new roster.
pub(crate) fn forget_hellos(db: &Connection, roster: &RosterState, local: DeviceId) -> Result<()> {
    if !roster.is_device_active(local) {
        db.execute("DELETE FROM meta WHERE k GLOB 'hello:*'", [])?;
        return Ok(());
    }
    let mut keys =
        db.prepare("SELECT unhex(substr(k,7)) FROM meta WHERE k GLOB 'hello:*' AND length(k)=70")?;
    let mut rows = keys.query([])?;
    let mut gone = Vec::new();
    while let Some(row) = rows.next()? {
        if let Some(id) = row.get::<_, Option<[u8; 32]>>(0)?
            && !roster.is_device_active(DeviceId::from_bytes(id))
        {
            gone.push(id);
        }
    }
    drop(rows);
    for id in gone {
        db.execute("DELETE FROM meta WHERE k='hello:'||hex(?1)", [id])?;
    }
    Ok(())
}

impl crate::CoreStore {
    /// The store belongs to one local device. An acknowledgement is
    /// independent of installed packages, roster changes and later Hellos.
    pub fn readers_acknowledged(&self, chat: AudienceId, kind: u64) -> Result<bool> {
        Ok(self
            .conn
            .prepare("SELECT 1 FROM meta WHERE k='readers:'||?1||':'||hex(?2) AND v=X'01'")?
            .exists(params![i64::try_from(kind)?, chat.as_bytes()])?)
    }

    pub fn acknowledge_readers(&mut self, chat: AudienceId, kind: u64) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO meta(k,v) VALUES('readers:'||?1||':'||hex(?2),X'01')
             ON CONFLICT(k) DO UPDATE SET v=excluded.v",
            params![i64::try_from(kind)?, chat.as_bytes()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// This profile belongs to one network. A missing list means we met
    /// this device but do not know what it supports.
    pub fn last_hello(&self, device: DeviceId) -> Result<Option<(i64, Option<Capabilities>)>> {
        let raw: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT v FROM meta WHERE k='hello:'||hex(?1)",
                [device.as_bytes()],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else { return Ok(None) };
        let mut input = minicbor::Decoder::new(&raw);
        let Ok((met, pairs)) = input.decode::<(i64, Option<ByteVec>)>() else {
            return Ok(None);
        };
        if input.position() != raw.len() {
            return Ok(None);
        }
        Ok(Some((
            met,
            pairs.as_deref().and_then(|raw| Capabilities::decode(raw)),
        )))
    }

    pub fn remember_hello(
        &mut self,
        device: DeviceId,
        now: i64,
        capabilities: Option<&Capabilities>,
    ) -> Result<()> {
        const DAY_MS: i64 = 86_400_000;
        if !self.sync()?.trust().roster().is_device_active(device) {
            return Ok(());
        }
        if let Some((met, old)) = self.last_hello(device)?
            && old.as_ref() == capabilities
            && (0..=DAY_MS).contains(&now.saturating_sub(met))
        {
            return Ok(());
        }
        let pairs = capabilities.map(|list| ByteVec::from(list.encode()));
        let value = minicbor::to_vec((now, pairs))?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO meta(k,v) VALUES('hello:'||hex(?1),?2)
             ON CONFLICT(k) DO UPDATE SET v=excluded.v",
            params![device.as_bytes(), value],
        )?;
        tx.commit()?;
        Ok(())
    }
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
