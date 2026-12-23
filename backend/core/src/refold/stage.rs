//! Temporary ordered winners for a single attempt. Consuming a prefix removes
//! it, so neither the last turn nor cancellation needs a whole-item delete.
use crate::db::Transaction;
use anyhow::{Result, ensure};
use lalia_contract::{FoldPage, ItemEntry};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::wire::{decode, encode};
use rusqlite::{OptionalExtension, params};

pub(crate) fn init(tx: &Transaction<'_>) -> Result<()> {
    tx.raw().execute_batch(
        "CREATE TEMP TABLE attempts(id INTEGER PRIMARY KEY, chat BLOB NOT NULL,
             feature INTEGER NOT NULL, item BLOB NOT NULL, discarded INTEGER NOT NULL DEFAULT 0);
         CREATE UNIQUE INDEX temp.active_attempt ON attempts(chat) WHERE discarded=0;
         CREATE INDEX temp.discarded_attempts ON attempts(chat) WHERE discarded=1;
         CREATE TEMP TABLE candidates(
             attempt INTEGER NOT NULL, stamp INTEGER NOT NULL, device BLOB NOT NULL,
             event BLOB NOT NULL, author BLOB NOT NULL, received INTEGER NOT NULL,
             nr INTEGER NOT NULL, payload BLOB NOT NULL, slot INTEGER NOT NULL,
             PRIMARY KEY(attempt,stamp,device,event)) WITHOUT ROWID;
         CREATE UNIQUE INDEX temp.slot_author ON candidates(attempt,author) WHERE slot=1;",
    )?;
    Ok(())
}

pub(crate) fn abandon(tx: &Transaction<'_>, chat: AudienceId) -> Result<()> {
    tx.execute(
        "UPDATE attempts SET discarded=1 WHERE chat=?1 AND discarded=0",
        [chat.as_bytes()],
    )?;
    Ok(())
}

pub(super) fn abandon_key(
    tx: &Transaction<'_>,
    chat: AudienceId,
    tag: u32,
    item: &[u8],
) -> Result<()> {
    tx.execute(
        "UPDATE attempts SET discarded=1 WHERE chat=?1 AND discarded=0 AND feature=?2 AND item=?3",
        params![chat.as_bytes(), tag, item],
    )?;
    Ok(())
}

pub(super) fn collect(
    tx: &Transaction<'_>,
    chat: AudienceId,
    limit: usize,
) -> Result<(usize, bool)> {
    let mut head =
        tx.prepare("SELECT id FROM attempts WHERE chat=?1 AND discarded=1 ORDER BY id LIMIT 1")?;
    let mut removed = 0;
    // Even an abandoned attempt with no winners costs a dispatch.
    for _ in 0..limit {
        let Some(id) = head
            .query_row([chat.as_bytes()], |r| r.get::<_, i64>(0))
            .optional()?
        else {
            return Ok((removed, false));
        };
        removed += tx.execute(
            "DELETE FROM candidates WHERE (attempt,stamp,device,event) IN
         (SELECT attempt,stamp,device,event FROM candidates WHERE attempt=?1 LIMIT ?2)",
            params![id, i64::try_from(limit - removed)?],
        )?;
        if removed == limit
            && tx
                .prepare("SELECT 1 FROM candidates WHERE attempt=?1 LIMIT 1")?
                .exists([id])?
        {
            return Ok((removed, true));
        }
        tx.execute("DELETE FROM attempts WHERE id=?1", [id])?;
        if removed == limit {
            break;
        }
    }
    Ok((removed, head.exists([chat.as_bytes()])?))
}

struct Create {
    stamp_ms: i64,
    device: DeviceId,
    event_id: EventId,
    author: AuthorId,
    received_ms: i64,
    nr: i64,
    payload: Vec<u8>,
}

pub(super) struct Winners {
    id: i64,
    create: Option<Create>,
    slots: usize,
    remaining: usize,
    pub changed: i64,
}

impl Winners {
    pub fn begin(tx: &Transaction<'_>, chat: AudienceId, key: &super::Key) -> Result<Self> {
        let id = tx.query_row(
            "INSERT INTO attempts(chat,feature,item) VALUES(?1,?2,?3) RETURNING id",
            params![chat.as_bytes(), key.0, key.1],
            |r| r.get(0),
        )?;
        Ok(Self {
            id,
            create: None,
            slots: 0,
            remaining: 0,
            changed: 0,
        })
    }

    pub fn has_primary(&self) -> bool {
        self.create.is_some() || self.slots != 0
    }

    pub fn create(&self) -> Option<ItemEntry<'_>> {
        self.create.as_ref().map(|c| ItemEntry {
            stamp_ms: c.stamp_ms,
            device: c.device,
            event_id: c.event_id,
            author: c.author,
            received_ms: c.received_ms,
            nr: c.nr,
            payload: &c.payload,
            decoded: (),
        })
    }

    pub fn stage(&mut self, tx: &Transaction<'_>, page: FoldPage<'_>) -> Result<()> {
        self.changed = self.changed.max(page.changed);
        if let Some(e) = page.create
            && self.create.as_ref().is_none_or(|c| {
                (e.stamp_ms, e.device, e.event_id) < (c.stamp_ms, c.device, c.event_id)
            })
        {
            self.create = Some(Create {
                stamp_ms: e.stamp_ms,
                device: e.device,
                event_id: e.event_id,
                author: e.author,
                received_ms: e.received_ms,
                nr: e.nr,
                payload: e.payload.to_vec(),
            });
        }
        let mut insert = tx.prepare(
            "INSERT INTO candidates(attempt,stamp,device,event,author,received,nr,payload,slot)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(attempt,author) WHERE slot=1 DO NOTHING",
        )?;
        let mut replace = tx.prepare(
            "UPDATE candidates SET stamp=?2, device=?3, event=?4, received=?6, nr=?7, payload=?8
             WHERE attempt=?1 AND author=?5 AND slot=1 AND (stamp,device,event)<(?2,?3,?4)",
        )?;
        for (slot, entries) in [(false, page.on), (true, page.slots)] {
            for e in entries {
                let author = encode(&e.author)?;
                let values = params![
                    self.id,
                    e.stamp_ms,
                    e.device.as_bytes(),
                    e.event_id.as_bytes(),
                    author,
                    e.received_ms,
                    e.nr,
                    e.payload,
                    slot
                ];
                if insert.execute(values)? == 1 {
                    self.remaining += 1;
                    self.slots += usize::from(slot);
                } else {
                    replace.execute(&values[..8])?;
                }
            }
        }
        Ok(())
    }

    pub fn drain(
        &mut self,
        tx: &Transaction<'_>,
        limit: usize,
        mut apply: impl FnMut(ItemEntry<'_>),
    ) -> Result<usize> {
        let n = limit.min(self.remaining);
        if n == 0 {
            return Ok(0);
        }
        let mut query = tx.prepare(
            "SELECT stamp,device,event,author,received,nr,payload,slot FROM candidates
             WHERE attempt=?1 ORDER BY stamp,device,event LIMIT ?2",
        )?;
        let mut rows = query.query(params![self.id, i64::try_from(n)?])?;
        let mut consumed = Vec::with_capacity(n);
        while let Some(r) = rows.next()? {
            let stamp_ms: i64 = r.get(0)?;
            let device = DeviceId::from_bytes(r.get(1)?);
            let event_id = EventId::from_bytes(r.get(2)?);
            if self.create.is_some() || r.get::<_, bool>(7)? {
                apply(ItemEntry {
                    stamp_ms,
                    device,
                    event_id,
                    author: decode(r.get_ref(3)?.as_blob()?)?,
                    received_ms: r.get(4)?,
                    nr: r.get(5)?,
                    payload: r.get_ref(6)?.as_blob()?,
                    decoded: (),
                });
            }
            consumed.push((stamp_ms, device, event_id));
        }
        ensure!(consumed.len() == n, "incomplete staged history");
        let mut delete = tx.prepare(
            "DELETE FROM candidates WHERE attempt=?1 AND stamp=?2 AND device=?3 AND event=?4",
        )?;
        for (stamp, device, event) in consumed {
            delete.execute(params![self.id, stamp, device.as_bytes(), event.as_bytes()])?;
        }
        self.remaining -= n;
        Ok(n)
    }

    pub fn finished(&self) -> bool {
        self.remaining == 0
    }

    pub fn close(self, tx: &Transaction<'_>) -> Result<()> {
        tx.execute("DELETE FROM attempts WHERE id=?1", [self.id])?;
        Ok(())
    }
}
