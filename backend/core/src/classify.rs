//! Single T3 row classifier and `MOVE`/reclassification helpers (`partb-structure.md` S2f/S2g).
//!
//! Every entry in `entries` is classified in the exact T3 order:
//! 1. `(chat, nr)` trusted (`chat.len() == 32 && nr >= 1`)
//! 2. `mark` flag in `{0, 1}`
//! 3. `device` (32 bytes) and `event` (16 bytes) widths
//! 4. `AuthorId` CBOR decode (for live rows `mark == 0`)
//! 5. Feature `aim(payload)` (`Item | ForwardUnknown | Damaged`)

use crate::db::Transaction;
use anyhow::Result;
use lalia_contract::{AimOutcome, DamageItemData, NotShown, Rank, RawEntryRow};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};
use rusqlite::params;

use crate::changes::Changes;
use crate::registry::FeatureRegistry;

/// The result of feature extraction is shared by admission and re-extraction.
pub(crate) struct Destination {
    pub item: Vec<u8>,
    pub stamp: Option<i64>,
    pub damaged: Option<NotShown>,
    pub rank: Option<Rank>,
}

impl Destination {
    pub(crate) fn new(
        (aim, stamp, rank): (AimOutcome, i64, Option<Rank>),
        signed: Option<i64>,
    ) -> Self {
        match aim {
            AimOutcome::Item(item) => Self {
                item,
                stamp: Some(stamp),
                damaged: None,
                rank,
            },
            AimOutcome::ForwardUnknown { signed_time_ms } => Self {
                item: Vec::new(),
                stamp: signed_time_ms,
                damaged: None,
                rank: None,
            },
            AimOutcome::Damaged { signed_time_ms } => {
                Self::unread(NotShown::Damaged, signed_time_ms, signed)
            }
            AimOutcome::Failed { signed_time_ms } => {
                Self::unread(NotShown::Failed, signed_time_ms, signed)
            }
        }
    }

    fn unread(why: NotShown, readable: Option<i64>, signed: Option<i64>) -> Self {
        Self {
            item: Vec::new(),
            stamp: readable.or_else(|| signed.and_then(lalia_contract::checked_stamp)),
            damaged: Some(why),
            rank: None,
        }
    }
}

#[derive(PartialEq, Eq)]
pub(crate) enum Write<'a> {
    Winner,
    Repair,
    Rebuild {
        item: &'a [u8],
        nr: i64,
        page_end: i64,
    },
}

pub(crate) struct Entry<'a> {
    pub chat: AudienceId,
    pub device: DeviceId,
    pub event: EventId,
    pub feature: u32,
    pub author: &'a [u8],
    pub received: i64,
    pub payload: &'a [u8],
}

struct Membership {
    feature: u32,
    item: Vec<u8>,
    nr: i64,
    // A departure mark has no receipt.
    receipt: Option<i64>,
}

/// Move the previous winner out first, then reactivate or create the
/// destination. A reactivated mark can retire an as-yet-unvisited row.
impl Entry<'_> {
    pub(crate) fn save(
        &self,
        tx: &Transaction<'_>,
        changes: &mut Changes,
        mode: Write<'_>,
        destination: Destination,
        touched: &mut crate::refold::Touched,
        ranks: &mut RankWriter<'_>,
    ) -> Result<(i64, Option<i64>)> {
        // The walk already holds the departure row. Seek only the old
        // membership at the destination when re-extracting that row.
        let mut previous = tx.prepare(match mode {
            Write::Rebuild { .. } => {
                "SELECT feature,item,nr,CASE WHEN mark=0 THEN received END FROM entries
                WHERE chat=?1 AND device=?2 AND event=?3 AND feature=?4 AND item=?5"
            }
            Write::Winner | Write::Repair => {
                "SELECT feature,item,nr,CASE WHEN mark=0 THEN received END FROM entries
                WHERE chat=?1 AND device=?2 AND event=?3 AND (mark=0 OR (feature=?4 AND item=?5))"
            }
        })?;
        let mut rows = previous
            .query_map(
                params![
                    self.chat.as_bytes(),
                    self.device.as_bytes(),
                    self.event.as_bytes(),
                    self.feature,
                    &destination.item,
                ],
                |r| {
                    Ok(Membership {
                        feature: r.get(0)?,
                        item: r.get(1)?,
                        nr: r.get(2)?,
                        receipt: r.get(3)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let prior_destination = rows
            .iter()
            .find(|row| row.feature == self.feature && row.item == destination.item)
            .map(|row| row.nr);
        if let Write::Rebuild { item, nr, .. } = mode {
            debug_assert_ne!(item, destination.item);
            rows.push(Membership {
                feature: self.feature,
                item: item.to_vec(),
                nr,
                receipt: Some(self.received),
            });
        }
        let mut counted = false;
        let mut received = self.received;
        let mut keep_nr = None;
        for Membership {
            feature,
            item,
            nr,
            receipt,
        } in rows
        {
            let same = self.feature == feature && item == destination.item;
            ranks.remove(self.chat, nr)?;
            if delete_damage_row_tx(tx, self.chat, feature, nr)? {
                changes.notice_changed(self.chat, nr);
            }
            if mode == Write::Repair
                && let Some(receipt) = receipt
            {
                received = receipt;
                if same && nr >= 1 {
                    keep_nr = Some(nr);
                }
            }
            if !matches!(mode, Write::Rebuild { page_end, .. } if nr <= page_end)
                && keep_nr != Some(nr)
            {
                advance_walk_done_if_pending_tx(tx, self.chat, nr)?;
            }
            if same {
                counted = nr >= 1;
            } else if let Some(mark) =
                move_entry_out_tx(tx, self.chat, self.device, self.event, feature, &item)?
            {
                ranks.mark(self.chat, mark, feature, &item)?;
                touched.note(feature, item, mark, destination.item.is_empty());
            }
        }
        let nr = match keep_nr {
            Some(nr) => nr,
            None => crate::meta::ENTRY.advance(tx)?,
        };
        if !counted {
            tx.execute(
                "UPDATE chats SET entry_rows=entry_rows+1 WHERE chat=?1",
                [self.chat.as_bytes()],
            )?;
        }
        // Only a new membership sets first. A return reactivates the mark
        // without overwriting the first arrival at that destination.
        tx.execute(
            "INSERT INTO entries(chat, device, event, feature, item, mark, nr, first, author, stamp, received, payload)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(chat, device, event, feature, item) DO UPDATE SET
                 mark=0, nr=excluded.nr, author=excluded.author, stamp=excluded.stamp,
                 received=excluded.received, payload=excluded.payload",
            params![self.chat.as_bytes(), self.device.as_bytes(), self.event.as_bytes(),
                self.feature, destination.item, nr, self.author, destination.stamp, received, self.payload],
        )?;
        if let Some(why) = destination.damaged {
            upsert_damage_row_tx(
                tx,
                self.chat,
                self.feature,
                nr,
                destination.stamp.unwrap_or_default(),
                why,
                payload_reason(why),
            )?;
            changes.notice_changed(self.chat, nr);
        }
        if !destination.item.is_empty() {
            ranks.live(self, nr, &destination)?;
            touched.note(self.feature, destination.item, nr, true);
        }
        Ok((nr, prior_destination))
    }
}

/// One set of prepared writes per live batch or worker page.
pub(crate) struct RankWriter<'a> {
    registry: &'a FeatureRegistry,
    statements: crate::effective::Statements<'a>,
}

impl<'a> RankWriter<'a> {
    pub fn new(tx: &'a Transaction<'_>, registry: &'a FeatureRegistry) -> Self {
        Self {
            registry,
            statements: crate::effective::Statements::new(tx),
        }
    }

    fn remove(&mut self, chat: AudienceId, nr: i64) -> Result<()> {
        self.statements
            .prepare("DELETE FROM ranks WHERE chat=?1 AND nr=?2")?
            .execute(params![chat.as_bytes(), nr])?;
        Ok(())
    }

    pub fn live(&mut self, entry: &Entry<'_>, nr: i64, destination: &Destination) -> Result<()> {
        if let Some(rank) = &destination.rank {
            let live = self.statements.prepare(
                "INSERT OR REPLACE INTO ranks(chat,nr,generation,feature,item,role,bucket,stamp,device,event)
                 SELECT ?1,?2,generation,?3,?4,?5,?6,?7,?8,?9 FROM chats WHERE chat=?1",
            )?;
            let n = live.execute(params![
                entry.chat.as_bytes(),
                nr,
                entry.feature,
                destination.item,
                i64::try_from(rank.role)?,
                rank.group,
                destination.stamp,
                entry.device.as_bytes(),
                entry.event.as_bytes()
            ])?;
            anyhow::ensure!(n == 1, "missing rank generation");
        }
        Ok(())
    }

    pub fn mark(&mut self, chat: AudienceId, nr: i64, feature: u32, item: &[u8]) -> Result<()> {
        if self
            .registry
            .ops(FeatureLabel::from_tag(feature))
            .is_none_or(|ops| ops.roles().is_empty())
        {
            return Ok(());
        }
        let mark = self.statements.prepare(
            "INSERT OR REPLACE INTO ranks(chat,nr,generation,feature,item)
             SELECT ?1,?2,generation,?3,?4 FROM chats WHERE chat=?1",
        )?;
        let n = mark.execute(params![chat.as_bytes(), nr, feature, item])?;
        anyhow::ensure!(n == 1, "missing mark generation");
        Ok(())
    }
}

/// One decoded, validated row from `entries` ready to be fed into `FeatureRegistry::fold_item`.
pub(crate) struct OwnedEntryRow {
    pub(crate) device: DeviceId,
    pub(crate) event_id: EventId,
    pub(crate) author: Option<AuthorId>,
    pub(crate) stamp_ms: i64,
    pub(crate) nr: i64,
    pub(crate) mark: bool,
    pub(crate) payload: Vec<u8>,
}

impl OwnedEntryRow {
    pub(crate) fn as_raw(&self) -> RawEntryRow<'_> {
        RawEntryRow {
            device: self.device,
            event_id: self.event_id,
            author: self.author,
            stamp_ms: self.stamp_ms,
            nr: self.nr,
            mark: self.mark,
            payload: &self.payload,
        }
    }
}

/// Result of classifying ONE raw `entries` row with trusted `(chat, nr)` (`core-tables.md` T3).
pub(crate) enum ClassifiedRow {
    Mark,
    Live {
        device: DeviceId,
        event_id: EventId,
        destination: Destination,
        nr: i64,
    },
    Damaged {
        nr: i64,
        place: i64,
        reason: String,
    },
}

/// Both the walk and item histories apply T3's structural checks in order.
/// A mark has no author or payload to decode.
pub(crate) fn entry_header(
    mark: i64,
    device: &[u8],
    event: &[u8],
    author: &[u8],
) -> Result<(DeviceId, EventId, Option<AuthorId>), String> {
    if !matches!(mark, 0 | 1) {
        return Err(format!("invalid mark value {mark}"));
    }
    let (Ok(db), Ok(eb)) = (device.try_into(), event.try_into()) else {
        return Err("invalid device/event id width".to_owned());
    };
    let author = if mark == 1 {
        None
    } else {
        Some(decode(author).map_err(|_| "invalid author".to_owned())?)
    };
    Ok((DeviceId::from_bytes(db), EventId::from_bytes(eb), author))
}

/// Single authoritative T3 classifier for a row with trusted `(chat, nr >= 1)` (`S2g`).
#[allow(
    clippy::too_many_arguments,
    reason = "mirrors raw entries table columns"
)]
pub(crate) fn classify_raw_row(
    registry: &FeatureRegistry,
    label: FeatureLabel,
    dev_b: &[u8],
    ev_b: &[u8],
    mark_raw: i64,
    nr: i64,
    author_cbor: &[u8],
    stored_stamp: Option<i64>,
    payload: &[u8],
    transfer: Option<(lalia_proto::sync::Hour, bool)>,
) -> Result<ClassifiedRow> {
    let (device, event_id, author) = match entry_header(mark_raw, dev_b, ev_b, author_cbor) {
        Ok(header) => header,
        Err(reason) => {
            return Ok(ClassifiedRow::Damaged {
                nr,
                // The place of T3 damage: its signed time if readable, else
                // its public hour. Only an old entry can have neither.
                place: registry
                    .readable_signed_time(label, ev_b, payload)
                    .or(stored_stamp)
                    .and_then(lalia_contract::checked_stamp)
                    .or(transfer.map(|(hour, _)| hour.placement()))
                    .unwrap_or_default(),
                reason,
            });
        }
    };
    let Some(author) = author else {
        return Ok(ClassifiedRow::Mark);
    };
    let aim = registry.ranked_entry(label, device, event_id, payload, author, transfer)?;
    Ok(ClassifiedRow::Live {
        device,
        event_id,
        destination: Destination::new(aim, stored_stamp),
        nr,
    })
}

/// `core-tables.md` PINNED 16:40 PROGRESS: when a live receive/replacement moves a pending row
/// `old_nr` out of the active rebuild walk (`next <= old_nr <= cap`), retire both
/// the classification credit and the projection credit.
pub(crate) fn advance_walk_done_if_pending_tx(
    tx: &Transaction<'_>,
    chat: AudienceId,
    old_nr: i64,
) -> Result<()> {
    tx.execute(
        "UPDATE chats SET done_rows = done_rows + 2
         WHERE chat = ?1 AND next IS NOT NULL AND ?2 >= next AND ?2 <= cap",
        params![chat.as_bytes().as_slice(), old_nr],
    )?;
    Ok(())
}

pub(crate) const fn payload_reason(why: NotShown) -> &'static str {
    match why {
        NotShown::Damaged => "damaged payload",
        NotShown::Failed => "the feature panicked",
    }
}

pub(crate) fn upsert_damage_row_tx(
    tx: &Transaction<'_>,
    chat: AudienceId,
    feat_tag: u32,
    nr: i64,
    place: i64,
    why: NotShown,
    reason: &str,
) -> Result<()> {
    let key = nr.to_be_bytes();
    let data = encode(&DamageItemData {
        nr,
        reason: reason.to_owned(),
    })?;
    let _ = tx.execute(
        "INSERT INTO items(chat, feature, is_damage, item, status, stamp, place, time, after, unread, changed, data, generation)
         VALUES (?1, ?2, 1, ?3, ?4, ?5, ?5, ?5, NULL, 0, ?6, ?7, (SELECT generation FROM chats WHERE chat=?1))
         ON CONFLICT(chat, feature, is_damage, item) DO UPDATE SET
             status=excluded.status, stamp=excluded.stamp, place=excluded.place,
             time=excluded.time, after=NULL, unread=0, count=NULL, changed=excluded.changed, data=excluded.data,
             generation=excluded.generation",
        params![
            chat.as_bytes().as_slice(),
            feat_tag,
            key.as_slice(),
            why.status() as i64,
            place,
            nr,
            data.as_slice(),
        ],
    )?;
    Ok(())
}

pub(crate) fn delete_damage_row_tx(
    tx: &Transaction<'_>,
    chat: AudienceId,
    feat_tag: u32,
    nr: i64,
) -> Result<bool> {
    let key = nr.to_be_bytes();
    let removed = tx.execute(
        "DELETE FROM items WHERE chat=?1 AND feature=?2 AND is_damage=1 AND item=?3",
        params![chat.as_bytes().as_slice(), feat_tag, key.as_slice()],
    )?;
    Ok(removed != 0)
}

/// Move an entry OUT of `(chat, device, event, feat_tag, old_item)`: writes a departure mark
/// (preserving `first`) if `old_item` is non-empty, or deletes an `X''` placeholder row.
pub(crate) fn move_entry_out_tx(
    tx: &Transaction<'_>,
    chat: AudienceId,
    device: DeviceId,
    event_id: EventId,
    feat_tag: u32,
    old_item: &[u8],
) -> Result<Option<i64>> {
    let (cb, db, eb) = (
        chat.as_bytes().as_slice(),
        device.as_bytes().as_slice(),
        event_id.as_bytes().as_slice(),
    );
    if !old_item.is_empty() {
        let nr_mark = crate::meta::ENTRY.advance(tx)?;
        let _ = tx.execute(
            "UPDATE entries SET mark=1, nr=?1, author=X'', stamp=NULL, received=0, payload=X''
             WHERE chat=?2 AND device=?3 AND event=?4 AND feature=?5 AND item=?6",
            params![nr_mark, cb, db, eb, feat_tag, old_item],
        )?;
        Ok(Some(nr_mark))
    } else {
        let removed = tx.execute(
            "DELETE FROM entries WHERE chat=?1 AND device=?2 AND event=?3 AND feature=?4 AND item=X''",
            params![cb, db, eb, feat_tag],
        )?;
        tx.execute(
            "UPDATE chats SET entry_rows=entry_rows-?1 WHERE chat=?2",
            params![i64::try_from(removed)?, cb],
        )?;
        Ok(None)
    }
}

pub(crate) fn map_entry_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<OwnedEntryRow>> {
    let nr: i64 = r.get(4)?;
    let mark_raw: i64 = r.get(5)?;
    if nr < 1 {
        return Ok(None);
    }
    let (dev_b, ev_b, auth_b): (Vec<u8>, Vec<u8>, Vec<u8>) = (r.get(0)?, r.get(1)?, r.get(2)?);
    let Ok((device, event_id, author)) = entry_header(mark_raw, &dev_b, &ev_b, &auth_b) else {
        return Ok(None);
    };
    let stamp_opt: Option<i64> = r.get(3)?;
    Ok(Some(OwnedEntryRow {
        device,
        event_id,
        author,
        stamp_ms: stamp_opt.unwrap_or(0),
        nr,
        mark: mark_raw == 1,
        payload: r.get(6)?,
    }))
}
