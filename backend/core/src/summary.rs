//! Cross-audience effects are fields of projected items.
use std::collections::{BTreeMap, BTreeSet};

use crate::db::Connection;
use anyhow::Result;
use lalia_contract::{ChatStatus, ItemStatus, SummaryEffect, UnreadCount, WindowCursor};
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::personal::AlertLevel;
use lalia_proto::sync_gate::{FeatureLabel, RETIRED_FEATURES};
use lalia_proto::wire::decode;
use rusqlite::{OptionalExtension, params};

use crate::classify::{entry_rows, map_entry_row};
use crate::names;
use crate::ordinary;
use crate::{CoreStore, FeatureRegistry};

/// Shown as "999+".
pub(crate) const UNREAD_LIMIT: u32 = 1000;

/// The settings and count actually shown on a chat-list row. Explicitly
/// setting a flag to its default leaves this view unchanged.
#[derive(Debug, PartialEq, Eq)]
pub struct Summary {
    /// The member's own choice.
    pub alert: Option<AlertLevel>,
    pub dimmed: bool,
    pub unread: UnreadCount,
    /// It has entries of a feature that only a later version knows.
    pub needs_newer: bool,
}

impl Summary {
    pub(crate) fn read(
        db: &Connection,
        registry: &FeatureRegistry,
        chat: AudienceId,
        status: &ChatStatus,
        limit: u32,
    ) -> Result<Self> {
        let settings = Settings::read(db, chat)?;
        let unread = match status {
            ChatStatus::Denied => UnreadCount::None,
            // Without the marks every message would look unread.
            _ if !marks_ready(db)? => UnreadCount::Unknown,
            ChatStatus::Preparing { .. } | ChatStatus::Stalled { .. } => UnreadCount::Unknown,
            ChatStatus::Ready { .. } => UnreadCount::Known(settings.unread(db, chat, limit)?),
        };
        Ok(Self {
            alert: settings.alert,
            dimmed: settings.dimmed.unwrap_or_default(),
            unread,
            needs_newer: *status != ChatStatus::Denied && needs_newer(db, registry, chat)?,
        })
    }
}

/// One seek in each list for each feature of the chat.
fn needs_newer(db: &Connection, registry: &FeatureRegistry, chat: AudienceId) -> Result<bool> {
    let Some(short) = names::find(db, chat.as_bytes())? else {
        return Ok(false);
    };
    let mut next = db.prepare(
        "SELECT min(f) FROM (
             SELECT (SELECT feature FROM entries INDEXED BY idx_entries_item
                     WHERE chat=?1 AND feature>?2 AND item IS NOT NULL ORDER BY feature LIMIT 1) AS f
             UNION ALL
             SELECT (SELECT feature FROM entries INDEXED BY idx_entries_ordinary
                     WHERE chat=?1 AND feature>?2 AND item IS NULL AND nr>=1 ORDER BY feature LIMIT 1))",
    )?;
    let mut last = -1;
    while let Some(tag) = next.query_row(params![short, last], |r| r.get::<_, Option<u32>>(0))? {
        if registry.ops(FeatureLabel::from_tag(tag)).is_none() && !RETIRED_FEATURES.contains(&tag) {
            return Ok(true);
        }
        last = i64::from(tag);
    }
    Ok(false)
}

#[derive(Default)]
pub(crate) struct Settings {
    pub alert: Option<AlertLevel>,
    pub dimmed: Option<bool>,
    /// Per writing device, the count up to which the member has seen its items.
    pub seen: BTreeMap<DeviceId, i64>,
}

impl CoreStore {
    /// Something is here that this version does not show and another one may, or
    /// a good copy: an entry of a feature or a form that it does not know, one at
    /// which its feature panics, or a damaged one. It could name a file.
    pub fn holds_unshown(&self, chat: AudienceId) -> Result<bool> {
        // Written out as in the index. A wrong number would find nothing.
        const {
            assert!(ItemStatus::Damaged as i64 == 3);
            assert!(ItemStatus::Newer as i64 == 4);
            assert!(ItemStatus::Failed as i64 == 5);
        }
        let mut rows = self.conn.prepare(
            "SELECT 1 FROM items INDEXED BY idx_items_unshown
             WHERE chat=(SELECT short FROM names WHERE id=?1) AND status IN (3,4,5) LIMIT 1",
        )?;
        Ok(needs_newer(&self.conn, &self.registry, chat)? || rows.exists([chat.as_bytes()])?)
    }

    /// When the newest message of a prepared chat was written: one seek in
    /// each list. One that was deleted since counts too.
    pub fn newest_message(&self, chat: AudienceId) -> Result<Option<i64>> {
        let Some(short) = names::find(&self.conn, chat.as_bytes())? else {
            return Ok(None);
        };
        let mut newest = self.conn.prepare(
            "SELECT max(at) FROM (
                 SELECT (SELECT place FROM items INDEXED BY idx_items_window
                         WHERE chat=?1 AND feature=?2 ORDER BY place DESC LIMIT 1) AS at
                 UNION ALL
                 SELECT (SELECT stamp FROM entries INDEXED BY idx_entries_ordinary
                         WHERE chat=?1 AND feature=?2 AND item IS NULL AND nr>=1 AND mark=0
                         ORDER BY stamp DESC LIMIT 1))",
        )?;
        Ok(newest.query_row(params![short, FeatureLabel::Chat.to_tag()], |r| r.get(0))?)
    }

    pub fn personal_audience(&self) -> Option<AudienceId> {
        self.wakes.personal
    }

    /// What the member chose for channels without a choice of their own.
    /// Absent while the settings are prepared.
    pub fn alert_of_channels(&self) -> Result<Option<AlertLevel>> {
        let Some(home) = self.wakes.personal else {
            return Ok(Some(AlertLevel::Mentions));
        };
        // A new device can still choose to mute a chat while it waits
        // for the other device's read marks.
        if !personal_ready(&self.conn)? {
            return Ok(None);
        }
        let own = Settings::read(&self.conn, home)?.alert;
        Ok(Some(own.unwrap_or(AlertLevel::Mentions)))
    }

    pub fn listed_chats(&self) -> &std::collections::BTreeSet<AudienceId> {
        &self.wakes.listed
    }
}

pub(crate) fn listed(db: &Connection) -> Result<std::collections::BTreeSet<AudienceId>> {
    Ok(db
        .prepare("SELECT chat FROM listed_chats ORDER BY chat")?
        .query_map([], |r| r.get(0).map(AudienceId::from_bytes))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn personal(db: &Connection) -> Result<Option<AudienceId>> {
    Ok(crate::meta::read(db, "personal")?.map(AudienceId::from_bytes))
}

/// The read marks are entries of the personal chat. A store without one
/// belongs to no member and has no marks either.
pub(crate) fn marks_ready(db: &Connection) -> Result<bool> {
    Ok(personal_ready(db)? && !crate::sync::waiting_for_marks(db)?)
}

fn personal_ready(db: &Connection) -> Result<bool> {
    let Some(home) = personal(db)? else {
        return Ok(true);
    };
    let status = crate::changes::chat_status(db, home, 0, None)?;
    Ok(matches!(status, ChatStatus::Ready { .. }))
}

/// What a reader has seen whose window ends at `end`, in a frame that was
/// read when `arrival` was the latest entry number of the store. Any row can
/// be the end, also one that cannot be shown.
///
/// A mark says "up to this count", so it stops below the first item of its
/// writer that was not in view. That item, and all later ones, stay unread
/// although some of them were seen: a badge too many, never a lost message.
/// Counts that are missing below the mark count as read. Only one feature
/// of a chat may have unread items, because the mark names none.
fn seen(
    db: &Connection,
    chat: AudienceId,
    end: &WindowCursor,
    arrival: i64,
) -> Result<Vec<(DeviceId, i64)>> {
    let Some(short) = names::find(db, chat.as_bytes())? else {
        return Ok(Vec::new());
    };
    let marks = Settings::read(db, chat)?.seen;
    let mut stmt = db.prepare(ordinary::BY_COUNT)?;
    let mut risen = Vec::new();
    let mut writer = None;
    while let Some(number) = ordinary::next_writer(db, short, writer)? {
        writer = Some(number);
        let device = names::device(db, number)?;
        let before = marks.get(&device).copied().unwrap_or(0);
        let mut rows = stmt.query(params![short, number, before])?;
        // Nothing stops a writer from signing one count twice. The mark
        // moves to a count only after all its items.
        let (mut mark, mut last, mut open) = (before, before, true);
        while open && let Some(row) = rows.next()? {
            let count = row.get(0)?;
            if count != last {
                mark = last;
                last = count;
            }
            let at = WindowCursor {
                place: row.get(2)?,
                damage: false,
                tie: row.get(3)?,
            };
            open = row.get::<_, i64>(1)? <= arrival && at <= *end;
        }
        if open {
            mark = last;
        }
        if mark > before {
            risen.push((device, mark));
        }
    }
    // The writers were read by their numbers, which differ between devices.
    risen.sort_unstable();
    Ok(risen)
}

/// The last count of this device that arrived here in this chat.
pub(crate) fn last_count(db: &Connection, chat: AudienceId, device: DeviceId) -> Result<i64> {
    Ok(db
        .query_row(
            "SELECT count FROM last_counts WHERE chat=?1 AND device=?2",
            [chat.as_bytes(), device.as_bytes()],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

/// For every entry that is saved, so that a restored store learns its own
/// counts again from its peers and uses none of them twice.
pub(crate) fn used_count(
    db: &Connection,
    chat: AudienceId,
    device: DeviceId,
    count: i64,
) -> Result<()> {
    db.execute(
        "INSERT INTO last_counts(chat,device,count) VALUES(?1,?2,?3)
         ON CONFLICT(chat,device) DO UPDATE SET count=max(last_counts.count,excluded.count)",
        params![chat.as_bytes(), device.as_bytes(), count],
    )?;
    Ok(())
}

impl CoreStore {
    /// When the first message of this device was sent that can be unread for
    /// others, among the next entries after this number. Its own rows do not say
    /// it, because nobody has unread messages of their own. The second answer is
    /// where to go on, if there is more. An entry that comes or moves meanwhile
    /// gets a higher number, so the walk meets it later. One that is only
    /// repaired keeps its number, and can be missed. So ask when the own entries
    /// are here. Those of one packed page stand together in this order, so each
    /// page is opened once.
    pub fn first_counted(
        &self,
        chat: AudienceId,
        label: FeatureLabel,
        device: DeviceId,
        after: i64,
    ) -> Result<(Option<i64>, Option<i64>)> {
        const STEP: u32 = 256;
        if crate::sync::erasing(&self.conn, chat)? {
            return Ok((None, None));
        }
        let Some(chat) = names::find(&self.conn, chat.as_bytes())? else {
            return Ok((None, None));
        };
        let mut entries = self.conn.prepare(entry_rows!(
            "NOT INDEXED",
            "e.chat=?1 AND e.nr>?2 AND e.feature=?3 AND e.mark=0 ORDER BY e.nr LIMIT ?4"
        ))?;
        let entries = entries.query_map(params![chat, after, label.to_tag(), STEP], |r| {
            Ok((r.get(4)?, map_entry_row(&self.conn, r)?))
        })?;
        let (mut first, mut more, mut left): (Option<i64>, _, _) = (None, None, STEP);
        for entry in entries {
            let (nr, entry) = entry?;
            left -= 1;
            more = (left == 0).then_some(nr);
            let own = entry.filter(|entry| entry.device == device);
            let shown = own.and_then(|own| ordinary::view(&self.registry, label, &own, None));
            if let Some(view) = shown.map(|p| p.view).filter(|view| view.count.is_some()) {
                first = Some(first.map_or(view.time, |first| first.min(view.time)));
            }
        }
        Ok((first, more))
    }

    /// The read marks that rise when a member saw this window: `seen`.
    pub fn seen(
        &self,
        chat: AudienceId,
        end: &WindowCursor,
        arrival: i64,
    ) -> Result<Vec<(DeviceId, i64)>> {
        if crate::sync::erasing(&self.conn, chat)? {
            return Ok(Vec::new());
        }
        seen(&self.conn, chat, end, arrival)
    }
}

impl Settings {
    pub(crate) fn read(db: &Connection, chat: AudienceId) -> Result<Self> {
        let mut settings = Self::default();
        let mut stmt = db.prepare(
            "SELECT effect FROM items WHERE effect_chat=?1 AND chat=(
                SELECT short FROM meta JOIN chat_access ON chat=v JOIN names ON id=v WHERE k='personal')",
        )?;
        let mut rows = stmt.query([chat.as_bytes()])?;
        while let Some(row) = rows.next()? {
            let effect = decode::<SummaryEffect>(row.get_ref(0)?.as_blob()?)?;
            anyhow::ensure!(effect.target() == chat, "inconsistent summary target");
            match effect {
                SummaryEffect::Alert(_, level) => settings.alert = level,
                SummaryEffect::Dim(_, value) => settings.dimmed = Some(value),
                SummaryEffect::ReadUpTo(_, device, count) => {
                    settings.seen.insert(device, count);
                }
            }
        }
        Ok(settings)
    }

    /// Every writer has its own mark. The stop is for all of them together.
    fn unread(&self, db: &Connection, chat: AudienceId, limit: u32) -> Result<u64> {
        let limit = i64::from(limit);
        let Some(short) = names::find(db, chat.as_bytes())? else {
            return Ok(0);
        };
        let (mut total, mut writer) = (0, None);
        while total < limit
            && let Some(number) = ordinary::next_writer(db, short, writer)?
        {
            writer = Some(number);
            let seen = self.seen.get(&names::device(db, number)?);
            let seen = seen.copied().unwrap_or(0);
            total += ordinary::unread_of(db, short, number, seen, limit - total)?;
        }
        Ok(u64::try_from(total)?)
    }
}

/// Where an item stands in its chat, and its key.
pub type Place = (i64, Vec<u8>);

/// One item that counts as unread, as it is saved.
pub struct UnreadRow<'a> {
    pub nr: i64,
    pub changed: i64,
    pub at: Place,
    /// The item that it answers.
    pub after: Option<&'a [u8]>,
    pub data: &'a [u8],
    pub text: Option<&'a str>,
}

/// Messages by the number of the entry that brought them, with or without a row.
const UNREAD_ARRIVALS: &str =
    "SELECT e.nr,e.device,e.event,e.item,e.stamp,e.count,i.row,i.primary_device,i.count,i.place,
            CASE WHEN ?4 IS NULL THEN i.data END,
            CASE WHEN ?4 IS NULL AND i.row IS NOT NULL THEN (SELECT text FROM item_texts WHERE row=i.row) END
     FROM entries e LEFT JOIN items i
       ON i.chat=e.chat AND i.feature=e.feature AND i.is_damage=0 AND i.item=e.item AND i.unread=e.nr
     WHERE e.chat=?1 AND e.nr BETWEEN ?2 AND ?3 AND (?4 IS NULL OR e.feature=?4) AND e.nr>=1
       AND (i.row IS NOT NULL OR (e.item IS NULL AND e.mark=0 AND ifnull(e.count,1)<>0))
     ORDER BY e.nr";

struct Arrival {
    nr: i64,
    row: Option<i64>,
    writer: DeviceId,
    count: i64,
    at: Place,
}

impl Arrival {
    fn read(db: &Connection, r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let nr = r.get(0)?;
        let device = names::device(db, r.get(1)?)?;
        let own = [device.as_bytes().as_slice(), &r.get::<_, Vec<u8>>(2)?].concat();
        let item = ordinary::key(db, r.get(3)?, &own)?;
        let row: Option<i64> = r.get(6)?;
        Ok(if row.is_some() {
            Self {
                nr,
                row,
                writer: names::device(db, r.get(7)?)?,
                count: r.get(8)?,
                at: (r.get(9)?, item),
            }
        } else {
            let stamp = r.get(4)?;
            Self {
                nr,
                row,
                writer: device,
                count: r.get::<_, Option<i64>>(5)?.unwrap_or(stamp),
                at: (stamp, item),
            }
        })
    }

    fn is_unread(&self, seen: &BTreeMap<DeviceId, i64>) -> bool {
        self.count > seen.get(&self.writer).copied().unwrap_or(0)
    }
}

impl CoreStore {
    /// The number of the latest entry.
    pub fn arrival(&self) -> Result<i64> {
        crate::meta::ENTRY.read(&self.conn)
    }

    /// Did an entry of this feature arrive in `(after, through]`?
    /// Use only while the chat's history token holds: replacing an
    /// earlier entry can remove a feature without adding one.
    pub fn arrived(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        after: i64,
        through: i64,
    ) -> Result<bool> {
        Ok(self
            .conn
            .prepare("SELECT 1 FROM entries WHERE chat=?1 AND nr>?2 AND nr<=?3 AND feature=?4")?
            .exists(params![
                names::find(&self.conn, chat.as_bytes())?,
                after,
                through,
                feature.to_tag(),
            ])?)
    }

    /// Every unread item of one feature that came after entry `above`, however
    /// many. The limit of the count is only for what is shown.
    pub fn unread_above(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        above: i64,
        mut each: impl FnMut(UnreadRow<'_>) -> Result<()>,
    ) -> Result<()> {
        let db = &self.conn;
        if crate::sync::erasing(db, chat)? {
            return Ok(());
        }
        let seen = Settings::read(db, chat)?.seen;
        let mut arrived = db.prepare(UNREAD_ARRIVALS)?;
        let mut view = db.prepare(
            "SELECT i.after,i.data,t.text,i.changed FROM items i LEFT JOIN item_texts t ON t.row=i.row WHERE i.row=?1",
        )?;
        let mut rows = arrived.query(params![
            names::find(db, chat.as_bytes())?,
            above + 1,
            i64::MAX,
            feature.to_tag()
        ])?;
        while let Some(row) = rows.next()? {
            let new = Arrival::read(db, row)?;
            if !new.is_unread(&seen) {
                continue;
            }
            let (nr, at) = (new.nr, new.at);
            if let Some(row) = new.row {
                let mut rows = view.query([row])?;
                let row = rows.next()?.ok_or_else(|| anyhow::anyhow!("lost a row"))?;
                each(UnreadRow {
                    nr,
                    changed: row.get(3)?,
                    at,
                    after: row.get_ref(0)?.as_blob_or_null()?,
                    data: row.get_ref(1)?.as_blob()?,
                    text: row.get_ref(2)?.as_str_or_null()?,
                })?;
            } else if let Some(entry) = ordinary::by_number(db, chat, nr)?
                && let Some(p) =
                    ordinary::view(&self.registry, feature, &entry, self.local_author())
            {
                each(UnreadRow {
                    nr,
                    changed: nr,
                    at,
                    after: p.view.after.as_deref(),
                    data: &p.view.data,
                    text: p.view.text.as_deref(),
                })?;
            }
        }
        Ok(())
    }

    /// Those of the numbers whose items still count as unread.
    pub fn still_unread(
        &self,
        chat: AudienceId,
        numbers: &BTreeSet<i64>,
        mut check: impl FnMut(i64, &[u8], &[u8], Option<&str>) -> Result<()>,
    ) -> Result<BTreeMap<i64, Place>> {
        let db = &self.conn;
        if crate::sync::erasing(db, chat)? {
            return Ok(BTreeMap::new());
        }
        let seen = Settings::read(db, chat)?.seen;
        let mut arrived = db.prepare(UNREAD_ARRIVALS)?;
        let short = names::find(db, chat.as_bytes())?;
        let mut still = BTreeMap::new();
        for &nr in numbers {
            let mut rows = arrived.query(params![short, nr, nr, None::<u32>])?;
            if let Some(row) = rows.next()? {
                let new = Arrival::read(db, row)?;
                if !new.is_unread(&seen) {
                    continue;
                }
                if new.row.is_some() {
                    check(
                        nr,
                        &new.at.1,
                        row.get_ref(10)?.as_blob()?,
                        row.get_ref(11)?.as_str_or_null()?,
                    )?;
                }
                still.insert(nr, new.at);
            }
        }
        Ok(still)
    }
}
