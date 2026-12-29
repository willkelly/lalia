//! Single T3 row classifier and `MOVE`/reclassification helpers (`partb-structure.md` S2f/S2g).
//!
//! Every entry in `entries` is classified in the exact T3 order:
//! 1. `(chat, nr)` trusted (`chat.len() == 32 && nr >= 1`)
//! 2. `mark` flag in `{0, 1}`
//! 3. `device` (32 bytes) and `event` (16 bytes) widths
//! 4. `AuthorId` CBOR decode (for live rows `mark == 0`)
//! 5. Feature `aim(payload)` (`Item | Newer | Damaged | Nothing`)

use crate::db::{Connection, Transaction};
use anyhow::Result;
use lalia_contract::{AimOutcome, DamageItemData, NotShown, Rank, RawEntryRow, default_item_key};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};
use rusqlite::params;

use crate::changes::Changes;
use crate::names::{self, number};
use crate::ordinary;
use crate::registry::FeatureRegistry;

/// The result of feature extraction is shared by admission and re-extraction.
pub(crate) struct Destination {
    pub item: Vec<u8>,
    pub stamp: Option<i64>,
    /// The entry has a row of its own instead of an item.
    pub not_shown: Option<NotShown>,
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
                not_shown: None,
                rank,
            },
            AimOutcome::Nothing => Self {
                item: Vec::new(),
                stamp: None,
                not_shown: None,
                rank: None,
            },
            AimOutcome::Newer { signed_time_ms } => Self {
                item: Vec::new(),
                stamp: signed_time_ms.or(Some(stamp)),
                not_shown: Some(NotShown::Newer),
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
            not_shown: Some(why),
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
    /// The row of the signed record that holds it.
    pub record: Option<i64>,
    /// Its number in a page (`page.rs`).
    pub number: Option<i64>,
    pub author: &'a [u8],
    /// The signed count of a message, if it can be unread.
    pub count: Option<i64>,
}

struct Membership {
    feature: u32,
    item: Vec<u8>,
    nr: i64,
    mark: bool,
    ordinary: bool,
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
        let chat = number(tx, self.chat.as_bytes())?;
        let device = number(tx, self.device.as_bytes())?;
        let entry = default_item_key(self.device, self.event);
        let mut previous = tx.prepare(match mode {
            Write::Rebuild { .. } => {
                "SELECT feature,item,nr,mark FROM entries INDEXED BY idx_entries_event
                WHERE chat=?1 AND device=?2 AND substr(event,4,5)=substr(?3,4,5) AND event=?3 AND feature=?4 AND item=?5"
            }
            Write::Winner | Write::Repair => {
                "SELECT feature,item,nr,mark FROM entries INDEXED BY idx_entries_event
                WHERE chat=?1 AND device=?2 AND substr(event,4,5)=substr(?3,4,5) AND event=?3 AND (mark=0 OR (feature=?4 AND item=?5))"
            }
        })?;
        let mut rows = previous
            .query_map(
                params![
                    chat,
                    device,
                    self.event.as_bytes(),
                    self.feature,
                    names::find_item(tx, &destination.item)?
                ],
                |r| {
                    Ok(Membership {
                        feature: r.get(0)?,
                        item: ordinary::key(tx, r.get(1)?, &entry)?,
                        nr: r.get(2)?,
                        mark: r.get(3)?,
                        ordinary: r.get_ref(1)? == rusqlite::types::ValueRef::Null,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let prior_destination = rows
            .iter()
            .find(|row| row.feature == self.feature && row.item == destination.item)
            .map(|row| row.nr);
        // A replacement can have a new number and still stand alone.
        if !rows.is_empty() || mode != Write::Winner {
            changes.replaced(self.chat);
        }
        if let Write::Rebuild { item, nr, .. } = mode {
            debug_assert_ne!(item, destination.item);
            rows.push(Membership {
                feature: self.feature,
                item: item.to_vec(),
                nr,
                mark: false,
                // The run tells of its progress, and so of this too.
                ordinary: false,
            });
        }
        // The chat says whether it has something of a feature that is not here.
        let unregistered = |tag| ranks.registry.ops(FeatureLabel::from_tag(tag)).is_none();
        if unregistered(self.feature) || rows.iter().any(|row| unregistered(row.feature)) {
            changes.capture_summary(tx, self.chat)?;
        }
        let mut counted = false;
        let mut keep_nr = None;
        for Membership {
            feature,
            item,
            nr,
            mark,
            ordinary,
        } in rows
        {
            let same = self.feature == feature && item == destination.item;
            ranks.remove(self.chat, nr)?;
            if delete_damage_row_tx(tx, self.chat, feature, nr)? {
                changes.notice_changed(self.chat, nr);
            }
            if mode == Write::Repair && !mark && same && nr >= 1 {
                keep_nr = Some(nr);
            }
            if !matches!(mode, Write::Rebuild { page_end, .. } if nr <= page_end)
                && keep_nr != Some(nr)
            {
                advance_walk_done_if_pending_tx(tx, self.chat, nr)?;
            }
            if same {
                counted = nr >= 1;
            } else if let Some(mark) = move_entry_out_tx(tx, self.chat, nr, &item)? {
                ranks.mark(self.chat, mark, feature, &item)?;
                if ordinary {
                    // No row goes away that would tell it.
                    changes.removed_row(self.chat);
                }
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
        // An entry with a rank is one of several, whatever its key.
        let item = if destination.item == entry && destination.rank.is_none() {
            ordinary::shared(tx, chat, self.feature, &entry)?
        } else {
            let item = names::item(tx, &destination.item)?;
            if ordinary::join(tx, chat, self.feature, &destination.item, item)? {
                changes.replaced(self.chat);
            }
            Some(item)
        };
        // Only a new membership sets first. A return reactivates the mark
        // without overwriting the first arrival at that destination. No list
        // keeps one row for each event, feature and item: this is the only
        // place that adds one, and it has looked for it above.
        let sql = if prior_destination.is_some() {
            "UPDATE entries SET mark=0, first=nullif(ifnull(first,nr),?6), nr=?6, author=?7, stamp=?8, record=?9, count=?10, item=?5, number=?12
             WHERE chat=?1 AND nr=?11 AND device=?2 AND event=?3 AND feature=?4"
        } else {
            "INSERT INTO entries(chat, device, event, feature, item, mark, nr, author, stamp, record, count, number)
             SELECT ?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?9, ?10, ?12 WHERE ?11 IS NULL"
        };
        let n = tx.prepare(sql)?.execute(params![
            chat,
            device,
            self.event.as_bytes(),
            self.feature,
            item,
            nr,
            number(tx, self.author)?,
            destination.stamp,
            self.record,
            ordinary::count(self.count, destination.stamp),
            prior_destination,
            self.number
        ])?;
        anyhow::ensure!(n == 1, "lost the row of an entry");
        if let Some(why) = destination.not_shown {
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

    pub(crate) fn remove(&mut self, chat: AudienceId, nr: i64) -> Result<()> {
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
        self.unranked(chat, nr, feature, item, None)
    }

    /// An entry whose record has no good copy. What it would change is not
    /// known, so its item cannot be folded until it is.
    pub fn unreadable(
        &mut self,
        chat: AudienceId,
        nr: i64,
        feature: u32,
        item: &[u8],
    ) -> Result<()> {
        self.unranked(chat, nr, feature, item, Some(crate::effective::UNREADABLE))
    }

    fn unranked(
        &mut self,
        chat: AudienceId,
        nr: i64,
        feature: u32,
        item: &[u8],
        role: Option<i64>,
    ) -> Result<()> {
        if self
            .registry
            .ops(FeatureLabel::from_tag(feature))
            .is_none_or(|ops| ops.roles().is_empty())
        {
            return Ok(());
        }
        let mark = self.statements.prepare(
            "INSERT OR REPLACE INTO ranks(chat,nr,generation,feature,item,role)
             SELECT ?1,?2,generation,?3,?4,?5 FROM chats WHERE chat=?1",
        )?;
        let n = mark.execute(params![chat.as_bytes(), nr, feature, item, role])?;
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
    pub(crate) record: Option<i64>,
    pub(crate) number: Option<i64>,
    /// None while there is no good copy of its record. It cannot be folded then.
    pub(crate) payload: Option<Vec<u8>>,
    /// None for an ordinary message.
    pub(crate) item: Option<names::ItemNo>,
    /// As it is saved.
    pub(crate) count: Option<i64>,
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
            payload: self.payload.as_deref().unwrap_or_default(),
        }
    }
}

/// The feature gets its history only if all of it can be read.
pub(crate) fn readable(rows: &[OwnedEntryRow]) -> bool {
    rows.iter().all(|row| row.payload.is_some())
}

/// Result of classifying ONE raw `entries` row with trusted `(chat, nr)` (`core-tables.md` T3).
pub(crate) enum ClassifiedRow {
    Mark,
    Live {
        device: DeviceId,
        event_id: EventId,
        author: AuthorId,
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
        author,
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
        NotShown::Newer => "from a later version",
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
        "INSERT INTO items(chat, feature, is_damage, item, status, stamp, place, time, after, unread, changed, data, generation, tie)
         VALUES ((SELECT short FROM names WHERE id=?1), ?2, 1, ?3, ?4, ?5, ?5, ?5, NULL, 0, ?6, ?7, (SELECT generation FROM chats WHERE chat=?1), ?8)
         ON CONFLICT(chat, feature, is_damage, item) DO UPDATE SET
             status=excluded.status, stamp=excluded.stamp, place=excluded.place,
             time=excluded.time, after=NULL, unread=0, count=NULL, changed=excluded.changed, data=excluded.data,
             generation=excluded.generation",
        params![
            chat.as_bytes().as_slice(),
            feat_tag,
            names::item(tx, &key)?,
            why.status() as i64,
            place,
            nr,
            data.as_slice(),
            names::tie(&key),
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
    let Some(item) = names::find_item(tx, &key)? else {
        return Ok(false);
    };
    let removed = tx.execute(
        "DELETE FROM items WHERE chat=?1 AND feature=?2 AND is_damage=1 AND item=?3",
        params![names::find(tx, chat.as_bytes())?, feat_tag, item],
    )?;
    Ok(removed != 0)
}

/// Move entry `nr` out of its item: write a departure mark that keeps `first`,
/// or delete the placeholder of an entry that had no item.
pub(crate) fn move_entry_out_tx(
    tx: &Transaction<'_>,
    chat: AudienceId,
    nr: i64,
    old_item: &[u8],
) -> Result<Option<i64>> {
    let number = number(tx, chat.as_bytes())?;
    if !old_item.is_empty() {
        let nr_mark = crate::meta::ENTRY.advance(tx)?;
        tx.execute(
            "UPDATE entries SET mark=1, first=ifnull(first,nr), nr=?1, author=0, stamp=NULL, record=NULL, number=NULL, count=NULL, item=?4
             WHERE chat=?2 AND nr=?3",
            params![nr_mark, number, nr, names::item(tx, old_item)?],
        )?;
        Ok(Some(nr_mark))
    } else {
        let removed = tx.execute(
            "DELETE FROM entries WHERE chat=? AND nr=?",
            params![number, nr],
        )?;
        tx.execute(
            "UPDATE chats SET entry_rows=entry_rows-?1 WHERE chat=?2",
            params![i64::try_from(removed)?, chat.as_bytes()],
        )?;
        Ok(None)
    }
}

/// Remove every membership, including old departure marks. A surviving
/// protected version goes through the usual placement and fold afterwards.
pub(crate) fn erase(
    tx: &Transaction<'_>,
    chat: AudienceId,
    device: DeviceId,
    event: EventId,
    changes: &mut Changes,
    touched: &mut crate::refold::Touched,
    ranks: &mut RankWriter<'_>,
) -> Result<()> {
    let own = default_item_key(device, event);
    let short = number(tx, chat.as_bytes())?;
    let rows = tx
        .prepare(
            "SELECT nr,feature,item FROM entries INDEXED BY idx_entries_event
        WHERE chat=?1 AND device=?2 AND substr(event,4,5)=substr(?3,4,5) AND event=?3",
        )?
        .query_map(
            params![short, number(tx, device.as_bytes())?, event.as_bytes()],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, u32>(1)?,
                    ordinary::key(tx, r.get(2)?, &own)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (nr, feature, item) in rows {
        ranks.remove(chat, nr)?;
        if delete_damage_row_tx(tx, chat, feature, nr)? {
            changes.notice_changed(chat, nr);
        }
        advance_walk_done_if_pending_tx(tx, chat, nr)?;
        move_entry_out_tx(tx, chat, nr, &[])?;
        crate::files::take_found(tx, chat, nr)?;
        changes.erased.insert((chat, feature, item.clone()));
        touched.note(feature, item, nr, false);
    }
    changes.replaced(chat);
    changes.removed_row(chat);
    Ok(())
}

/// Entries with what they say, for `map_entry_row`.
macro_rules! entry_rows {
    ($index:literal, $which:literal) => {
        concat!(
            "SELECT e.device,e.event,e.author,e.stamp,e.nr,e.mark,e.record,e.number,e.item,e.count,",
            crate::original::content_columns!(),
            " FROM entries e ",
            $index,
            " LEFT JOIN sync_records r ON r.record_no=e.record WHERE ",
            $which
        )
    };
}
pub(crate) use entry_rows;

/// Reads a row of `entry_rows`.
pub(crate) fn map_entry_row(
    db: &Connection,
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Option<OwnedEntryRow>> {
    let nr: i64 = r.get(4)?;
    let mark_raw: i64 = r.get(5)?;
    if nr < 1 {
        return Ok(None);
    }
    let dev_b = names::id(db, r.get(0)?)?;
    let ev_b: Vec<u8> = r.get(1)?;
    let auth_b = names::id(db, r.get(2)?)?;
    let Ok((device, event_id, author)) = entry_header(mark_raw, &dev_b, &ev_b, &auth_b) else {
        return Ok(None);
    };
    let stamp_opt: Option<i64> = r.get(3)?;
    let mark = mark_raw == 1;
    let payload = if mark {
        Some(Vec::new())
    } else {
        crate::original::content(db, r, 10)?
    };
    Ok(Some(OwnedEntryRow {
        device,
        event_id,
        author,
        stamp_ms: stamp_opt.unwrap_or(0),
        nr,
        mark,
        record: r.get(6)?,
        number: r.get(7)?,
        payload,
        item: r.get(8)?,
        count: r.get(9)?,
    }))
}
