//! An ordinary message has no row in `items`, because all of it stands in its
//! own entry. `entries.item` is NULL exactly then: the entry is the only one of
//! its item, and the item has the entry's own key (long-history.md, 5b).
//! Everybody who reads both lists of messages does it here.
mod unread;
pub(crate) use unread::Unread;

use crate::classify::{OwnedEntryRow, entry_rows, map_entry_row};
use crate::db::{Connection, Transaction};
use crate::names::{self, ItemNo, Short};
use crate::registry::FeatureRegistry;
use anyhow::Result;
use lalia_contract::{
    ItemStatus, Projection, WindowCursor, WindowPart, decode_default_item_key, default_item_key,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use rusqlite::{OptionalExtension, params};

/// Why a message is not shown whose own columns cannot be read.
pub(crate) const BAD_HEADER: &str = "damaged entry";

/// The key of the item of an entry, whose own key is `own`.
pub(crate) fn key(db: &Connection, item: Option<ItemNo>, own: &[u8]) -> rusqlite::Result<Vec<u8>> {
    item.map_or_else(|| Ok(own.to_vec()), |n| names::item_key(db, n))
}

/// What `entries.count` keeps of the signed count: 0 if the entry can never be
/// unread, and nothing if it is the signed time.
pub(crate) fn count(count: Option<i64>, stamp: Option<i64>) -> Option<i64> {
    match count {
        None => Some(0),
        count if count == stamp => None,
        count => count,
    }
}

/// `unread` and `count` of the view, from the columns of the entry.
pub(crate) fn unread(nr: i64, count: Option<i64>, stamp: i64) -> (i64, Option<i64>) {
    match count.unwrap_or(stamp) {
        0 if count.is_some() => (0, None),
        count => (nr, Some(count)),
    }
}

/// The entry that alone is the item with this key.
pub(crate) fn entry(
    db: &Connection,
    chat: AudienceId,
    label: FeatureLabel,
    item: &[u8],
) -> Result<Option<OwnedEntryRow>> {
    let Some((device, event)) = decode_default_item_key(item) else {
        return Ok(None);
    };
    by_event(db, chat, label, (device, event), true)
}

fn by_event(
    db: &Connection,
    chat: AudienceId,
    label: FeatureLabel,
    (device, event): (DeviceId, EventId),
    ordinary_only: bool,
) -> Result<Option<OwnedEntryRow>> {
    Ok(db
        .prepare(entry_rows!(
            "INDEXED BY idx_entries_event",
            "e.chat=?1 AND e.device=?2 AND substr(e.event,4,5)=substr(?3,4,5) AND e.event=?3
             AND e.feature=?4 AND (e.item IS NULL OR NOT ?5) AND e.mark=0 AND e.nr>=1"
        ))?
        .query_row(
            params![
                names::find(db, chat.as_bytes())?,
                names::find(db, device.as_bytes())?,
                event.as_bytes(),
                label.to_tag(),
                ordinary_only
            ],
            |r| map_entry_row(db, r),
        )
        .optional()?
        .flatten())
}

impl crate::CoreStore {
    /// Arrival and content of a particular live entry, including one
    /// that has since acquired edits. A later change to the item has
    /// its own arrival number.
    pub fn entry_content(
        &self,
        chat: AudienceId,
        label: FeatureLabel,
        entry: (DeviceId, EventId),
    ) -> Result<Option<(i64, Vec<u8>)>> {
        if crate::sync::erasing(&self.conn, chat)? {
            return Ok(None);
        }
        Ok(by_event(&self.conn, chat, label, entry, false)?
            .and_then(|row| row.payload.map(|payload| (row.nr, payload))))
    }
}

/// Whether an ordinary message was here at this number, in another version.
pub(crate) fn replaced(
    db: &Connection,
    chat: AudienceId,
    label: FeatureLabel,
    item: &[u8],
    base: i64,
) -> Result<bool> {
    let Some(now) = entry(db, chat, label, item)? else {
        return Ok(false);
    };
    Ok(now.nr > base
        && db
            .prepare("SELECT 1 FROM entries WHERE chat=?1 AND nr=?2 AND first<=?3")?
            .exists(params![names::find(db, chat.as_bytes())?, now.nr, base])?)
}

pub(crate) fn by_number(
    db: &Connection,
    chat: AudienceId,
    nr: i64,
) -> Result<Option<OwnedEntryRow>> {
    Ok(db
        .prepare(entry_rows!("", "e.chat=?1 AND e.nr=?2 AND e.item IS NULL"))?
        .query_row(params![names::find(db, chat.as_bytes())?, nr], |r| {
            map_entry_row(db, r)
        })
        .optional()?
        .flatten())
}

/// Whether the view needs no more than the entry. The four things that are
/// saved of it (feature, key, time and count) come from the version that wrote
/// them, so what today's code says has to be the same.
pub(crate) fn needs_no_row(entry: &OwnedEntryRow, item: &[u8], p: &Projection) -> bool {
    default_item_key(entry.device, entry.event_id) == item
        && !entry.mark
        && p.view.status == ItemStatus::Shown
        && p.view.stamp == entry.stamp_ms
        && p.effect.is_none()
        && (p.primary.device, p.primary.event) == (entry.device, entry.event_id)
        && (p.view.unread, p.view.count) == unread(entry.nr, entry.count, entry.stamp_ms)
}

/// What today's code makes of an ordinary message, if it can be read.
pub(crate) fn view(
    registry: &FeatureRegistry,
    label: FeatureLabel,
    entry: &OwnedEntryRow,
    local_author: Option<AuthorId>,
) -> Option<Projection> {
    entry.payload.as_ref()?;
    let item = default_item_key(entry.device, entry.event_id);
    registry
        .fold_item(label, &item, &[entry.as_raw()], local_author)
        .ok()?
}

/// The message with this number, if it is an ordinary one and stays one with
/// today's code. An entry that comes to it later brings the row with it.
pub(crate) fn unchanged(
    db: &Connection,
    registry: &FeatureRegistry,
    chat: AudienceId,
    label: FeatureLabel,
    nr: i64,
    local_author: Option<AuthorId>,
) -> Result<Option<(OwnedEntryRow, Projection)>> {
    // The walk may have joined it since it read its page.
    let Some(entry) = by_number(db, chat, nr)? else {
        return Ok(None);
    };
    let item = default_item_key(entry.device, entry.event_id);
    let shown = view(registry, label, &entry, local_author);
    let shown = shown.filter(|p| needs_no_row(&entry, &item, p));
    Ok(shown.map(|p| (entry, p)))
}

/// The number of an own item that has other entries, or had some.
pub(crate) fn shared(
    tx: &Transaction<'_>,
    chat: Short,
    feature: u32,
    own: &[u8],
) -> Result<Option<ItemNo>> {
    let Some(item) = names::find_item(tx, own)? else {
        return Ok(None);
    };
    Ok(tx
        .prepare(
            "SELECT 1 FROM entries INDEXED BY idx_entries_item WHERE chat=?1 AND feature=?2 AND item=?3 LIMIT 1",
        )?
        .exists(params![chat, feature, item])?
        .then_some(item))
}

/// Another entry comes to the item: its message is no longer an ordinary one,
/// if it was. The row says where it stands. What else it shows is folded in the
/// same commit, or by the rebuild that moved the entry. Until then the row is
/// one of an older run, and no page shows it. This takes the message where it
/// is saved and does not aim it again.
pub(crate) fn join(
    tx: &Transaction<'_>,
    chat: Short,
    feature: u32,
    item: &[u8],
    number: ItemNo,
) -> Result<bool> {
    let Some((device, event)) = decode_default_item_key(item) else {
        return Ok(false);
    };
    let Some(device) = names::find(tx, device.as_bytes())? else {
        return Ok(false);
    };
    let message = tx
        .prepare(
            "UPDATE entries SET item=?5 WHERE chat=?1 AND nr=(
                 SELECT nr FROM entries INDEXED BY idx_entries_event
                 WHERE chat=?1 AND device=?2 AND substr(event,4,5)=substr(?3,4,5) AND event=?3
                   AND feature=?4 AND item IS NULL AND mark=0)
             RETURNING nr,stamp,count",
        )?
        .query_row(
            params![chat, device, event.as_bytes(), feature, number],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((nr, stamp, count)) = message {
        let (unread, count) = unread(nr, count, stamp);
        tx.prepare(
            "INSERT INTO items(chat,feature,item,status,stamp,place,tie,time,unread,count,changed,data,primary_device,primary_event,create_nr,generation)
             VALUES(?1,?2,?3,?4,?5,?5,?6,?5,?7,?8,?9,X'',?10,?11,?9,
                    (SELECT generation-1 FROM chats WHERE chat=(SELECT id FROM names WHERE short=?1)))",
        )?
        .execute(params![
            chat,
            feature,
            number,
            ItemStatus::Shown as i64,
            stamp,
            names::tie(item),
            unread,
            count,
            nr,
            device,
            event.as_bytes()
        ])?;
    }
    Ok(message.is_some())
}

/// Where a walk through all items goes on. First come those with a row, then
/// the ordinary messages of each chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ItemPlace {
    #[default]
    Start,
    AfterRow(i64),
    /// The number of the chat, and of the entry.
    AfterEntry(i64, i64),
}

/// The chat, the feature and the whole key of an item.
type ItemId = (AudienceId, FeatureLabel, Vec<u8>);

/// One page of all items that are not damaged, and where the next one begins.
pub(crate) fn all_items(
    db: &Connection,
    after: ItemPlace,
    limit: usize,
) -> Result<(Vec<ItemId>, Option<ItemPlace>)> {
    let (sql, from) = match after {
        ItemPlace::Start => (WITH_ROW, (0, 0)),
        ItemPlace::AfterRow(row) => (WITH_ROW, (0, row)),
        ItemPlace::AfterEntry(chat, nr) => (WITHOUT_ROW, (chat, nr)),
    };
    let mut stmt = db.prepare(sql)?;
    let most = i64::try_from(limit)?;
    let rows = stmt.query_map((from.0, from.1, most), |r| {
        let chat = AudienceId::from_bytes(r.get(2)?);
        let item = (chat, FeatureLabel::from_tag(r.get(3)?), r.get(4)?);
        Ok((r.get(0)?, r.get(1)?, item))
    })?;
    let rows = rows.collect::<rusqlite::Result<Vec<(i64, i64, ItemId)>>>()?;
    let last = rows.last().filter(|_| rows.len() == limit);
    let next = match (after, last) {
        (ItemPlace::AfterEntry(..), last) => {
            last.map(|&(chat, nr, _)| ItemPlace::AfterEntry(chat, nr))
        }
        (_, Some(&(_, row, _))) => Some(ItemPlace::AfterRow(row)),
        (_, None) => Some(ItemPlace::AfterEntry(0, 0)),
    };
    Ok((rows.into_iter().map(|row| row.2).collect(), next))
}

const WITH_ROW: &str = "SELECT ?1,i.row,c.id,i.feature,k.key
     FROM items i CROSS JOIN names c ON c.short=i.chat CROSS JOIN item_bytes k ON k.key_no=i.item
     WHERE i.row>?2 AND i.is_damage=0 ORDER BY i.row LIMIT ?3";
const WITHOUT_ROW: &str = "SELECT e.chat,e.nr,c.id,e.feature,CAST(d.id||e.event AS BLOB)
     FROM entries e CROSS JOIN names c ON c.short=e.chat CROSS JOIN names d ON d.short=e.device
     WHERE (e.chat,e.nr)>(?1,?2) AND e.item IS NULL AND e.mark=0 AND e.nr>=1
     ORDER BY e.chat,e.nr LIMIT ?3";

/// The message gets a row, or needs none any more.
pub(crate) fn set_item(
    tx: &Transaction<'_>,
    chat: Short,
    nr: i64,
    item: Option<ItemNo>,
) -> Result<()> {
    tx.prepare("UPDATE entries SET item=?3 WHERE chat=?1 AND nr=?2")?
        .execute(params![chat, nr, item])?;
    Ok(())
}

/// A message on a page of a chat, before what it says is read.
pub(crate) enum Spot {
    /// The row in `items`.
    Row(i64),
    /// The number of the entry.
    Ordinary(i64),
}

/// The messages on one side of a place, the next one first.
pub(crate) fn page(
    db: &Connection,
    chat: AudienceId,
    label: FeatureLabel,
    part: WindowPart<'_>,
    limit: usize,
) -> Result<Vec<(WindowCursor, Spot)>> {
    macro_rules! rows {
        ($than:literal, $order:literal) => {
            concat!(
                "SELECT place,is_damage,tie,row FROM items INDEXED BY idx_items_window
                 WHERE chat=?1 AND feature=?2 AND (place,is_damage,tie)",
                $than,
                "(?3,?4,?5)
                 ORDER BY place ",
                $order,
                ",is_damage ",
                $order,
                ",tie ",
                $order,
                " LIMIT ?6"
            )
        };
    }
    // The list has only the time. Those of one time are sorted here.
    macro_rules! entries {
        ($side:literal, $than:literal, $order:literal) => {
            concat!(
                "SELECT e.stamp,0,CAST(substr(n.id,1,4)||e.event AS BLOB) AS tie,e.nr
                 FROM entries e INDEXED BY idx_entries_ordinary CROSS JOIN names n ON n.short=e.device
                 WHERE e.chat=?1 AND e.feature=?2 AND e.item IS NULL AND e.nr>=1 AND e.mark=0
                   AND e.stamp", $side, "=?3 AND (e.stamp", $side, "?3
                        OR (0,CAST(substr(n.id,1,4)||e.event AS BLOB))", $than, "(?4,?5))
                 ORDER BY e.stamp ", $order, ",tie ", $order, " LIMIT ?6"
            )
        };
    }
    let (rows, entries) = match part {
        WindowPart::From(_) => (rows!(">=", "ASC"), entries!(">", ">=", "ASC")),
        WindowPart::Newest | WindowPart::Before(_) => {
            (rows!("<", "DESC"), entries!("<", "<", "DESC"))
        }
    };
    let (place, damage, tie) = match part {
        // No message reaches this place.
        WindowPart::Newest => (i64::MAX, 2, &[][..]),
        WindowPart::Before(at) | WindowPart::From(at) => (at.place, at.damage.into(), &at.tie[..]),
    };
    let (chat, limit_n) = (names::find(db, chat.as_bytes())?, i64::try_from(limit)?);
    let read = |sql, spot: fn(i64) -> Spot| {
        db.prepare(sql)?
            .query_map(
                params![chat, label.to_tag(), place, damage, tie, limit_n],
                |r| {
                    let at = WindowCursor {
                        place: r.get(0)?,
                        damage: r.get(1)?,
                        tie: r.get(2)?,
                    };
                    Ok((at, spot(r.get(3)?)))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()
    };
    let mut page = read(rows, Spot::Row)?;
    page.extend(read(entries, Spot::Ordinary)?);
    page.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    if !matches!(part, WindowPart::From(_)) {
        page.reverse();
    }
    page.truncate(limit);
    Ok(page)
}

/// One item, if it is here.
pub(crate) fn find(
    db: &Connection,
    chat: AudienceId,
    label: FeatureLabel,
    item: &[u8],
) -> Result<Vec<(WindowCursor, Spot)>> {
    let at = |place| WindowCursor {
        place,
        damage: false,
        tie: names::tie(item),
    };
    let row = db
        .query_row(
            "SELECT place,row FROM items WHERE chat=?1 AND feature=?2 AND is_damage=0 AND item=?3",
            params![
                names::find(db, chat.as_bytes())?,
                label.to_tag(),
                names::find_item(db, item)?
            ],
            |r| Ok((at(r.get(0)?), Spot::Row(r.get(1)?))),
        )
        .optional()?;
    Ok(match row {
        Some(row) => vec![row],
        None => entry(db, chat, label, item)?
            .map(|e| (at(e.stamp_ms), Spot::Ordinary(e.nr)))
            .into_iter()
            .collect(),
    })
}

/// The next writer with messages here that can be unread, one seek in each list.
pub(crate) fn next_writer(
    db: &Connection,
    chat: Short,
    after: Option<Short>,
) -> Result<Option<Short>> {
    Ok(db
        .prepare(
            "SELECT min(d) FROM (
                 SELECT (SELECT primary_device FROM items INDEXED BY idx_items_count
                         WHERE chat=?1 AND primary_device>ifnull(?2,0) AND unread>0 ORDER BY primary_device LIMIT 1) AS d
                 UNION ALL
                 SELECT (SELECT device FROM entries INDEXED BY idx_entries_unread
                         WHERE chat=?1 AND device>ifnull(?2,0) AND item IS NULL AND nr>=1 AND ifnull(count,1)<>0
                         ORDER BY device LIMIT 1))",
        )?
        .query_row(params![chat, after], |r| r.get(0))?)
}

/// How many messages of a writer have a count above this one, up to a limit.
pub(crate) fn unread_of(
    db: &Connection,
    chat: Short,
    writer: Short,
    above: i64,
    limit: i64,
) -> Result<i64> {
    let rows: i64 = db
        .prepare(
            "SELECT count(*) FROM (SELECT 1 FROM items INDEXED BY idx_items_count
             WHERE chat=?1 AND primary_device=?2 AND count>?3 AND unread>0 LIMIT ?4)",
        )?
        .query_row(params![chat, writer, above, limit], |r| r.get(0))?;
    let ordinary: i64 = db
        .prepare(
            "SELECT count(*) FROM (SELECT 1 FROM entries INDEXED BY idx_entries_unread
             WHERE chat=?1 AND device=?2 AND ifnull(count,stamp)>?3
               AND item IS NULL AND nr>=1 AND ifnull(count,1)<>0 LIMIT ?4)",
        )?
        .query_row(params![chat, writer, above, limit - rows], |r| r.get(0))?;
    Ok(rows + ordinary)
}

/// Both lists of the messages of a writer that can be unread, by their count:
/// the count, the number, the place and the tie.
pub(crate) const BY_COUNT: &str =
    "SELECT count AS c,unread,place,tie FROM items INDEXED BY idx_items_count
     WHERE chat=?1 AND primary_device=?2 AND count>?3 AND unread>0
     UNION ALL
     SELECT ifnull(count,stamp),nr,stamp,CAST((SELECT substr(id,1,4) FROM names WHERE short=device)||event AS BLOB)
     FROM entries INDEXED BY idx_entries_unread
     WHERE chat=?1 AND device=?2 AND ifnull(count,stamp)>?3 AND item IS NULL AND nr>=1 AND ifnull(count,1)<>0
     ORDER BY c";

/// The highest place below `limit` held in one chat and feature, one seek in each list.
pub(crate) fn top_place(
    db: &Connection,
    chat: AudienceId,
    label: FeatureLabel,
    limit: i64,
) -> Result<Option<i64>> {
    Ok(db
        .prepare(
            "SELECT max(p) FROM (
                 SELECT (SELECT place FROM items WHERE chat=?1 AND feature=?2 AND place<?3
                         ORDER BY place DESC LIMIT 1) AS p
                 UNION ALL
                 SELECT (SELECT stamp FROM entries INDEXED BY idx_entries_ordinary
                         WHERE chat=?1 AND feature=?2 AND item IS NULL AND nr>=1 AND stamp<?3
                         ORDER BY stamp DESC LIMIT 1))",
        )?
        .query_row(
            params![names::find(db, chat.as_bytes())?, label.to_tag(), limit],
            |r| r.get(0),
        )?)
}
