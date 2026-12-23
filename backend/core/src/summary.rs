//! Cross-audience effects are fields of projected items.
use std::collections::BTreeMap;

use crate::db::Connection;
use anyhow::Result;
use lalia_contract::{ChatStatus, SummaryEffect, SummaryFlag, UnreadCount};
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::personal::ItemRef;
use lalia_proto::wire::decode;
use rusqlite::{OptionalExtension, params};

use crate::CoreStore;

/// Shown as "999+".
pub(crate) const UNREAD_LIMIT: u32 = 1000;

/// The settings and count actually shown on a chat-list row. Explicitly
/// setting a flag to its default leaves this view unchanged.
#[derive(Debug, PartialEq, Eq)]
pub struct Summary {
    pub muted: bool,
    pub dimmed: bool,
    pub unread: UnreadCount,
}

impl Summary {
    pub(crate) fn read(
        db: &Connection,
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
            muted: settings.muted.unwrap_or_default(),
            dimmed: settings.dimmed.unwrap_or_default(),
            unread,
        })
    }
}

#[derive(Default)]
pub(crate) struct Settings {
    pub muted: Option<bool>,
    pub dimmed: Option<bool>,
    /// Per writing device, the count up to which the member has seen its items.
    pub seen: BTreeMap<DeviceId, i64>,
}

impl CoreStore {
    pub fn personal_audience(&self) -> Option<AudienceId> {
        self.wakes.personal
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
    let Some(home) = personal(db)? else {
        return Ok(true);
    };
    let status = crate::changes::chat_status(db, home, 0, None)?;
    Ok(matches!(status, ChatStatus::Ready { .. }))
}

/// The devices with items that can be unread in this chat, one seek each.
fn next_writer(
    db: &Connection,
    chat: AudienceId,
    after: Option<DeviceId>,
) -> Result<Option<DeviceId>> {
    let after = after.as_ref().map_or(&[][..], |d| d.as_bytes());
    Ok(db
        .prepare(
            "SELECT primary_device FROM items INDEXED BY idx_items_count
             WHERE chat=?1 AND primary_device>?2 AND unread>0 ORDER BY primary_device LIMIT 1",
        )?
        .query_row(params![chat.as_bytes(), after], |r| {
            r.get(0).map(DeviceId::from_bytes)
        })
        .optional()?)
}

/// What a reader has seen whose window ends at `item`, in a frame that was
/// read when `arrival` was the latest entry number of the store. None if
/// this item is not here.
///
/// A mark says "up to this count", so it stops below the first item of its
/// writer that was not in view. That item, and all later ones, stay unread
/// although some of them were seen: a badge too many, never a lost message.
/// Counts that are missing below the mark count as read. Only one feature
/// of a chat may have unread items, because the mark names none.
fn seen(
    db: &Connection,
    chat: AudienceId,
    item: &ItemRef,
    arrival: i64,
) -> Result<Option<Vec<(DeviceId, i64)>>> {
    let Some(place) = db
        .query_row(
            "SELECT place FROM items WHERE chat=?1 AND feature=?2 AND is_damage=0 AND item=?3",
            params![chat.as_bytes(), item.feature.to_tag(), &item.item],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let marks = Settings::read(db, chat)?.seen;
    let mut stmt = db.prepare(
        "SELECT count, unread<=?4 AND (place<?5 OR (place=?5 AND item<=?6))
         FROM items INDEXED BY idx_items_count
         WHERE chat=?1 AND primary_device=?2 AND count>?3 AND unread>0 ORDER BY count",
    )?;
    let mut risen = Vec::new();
    let mut writer = None;
    while let Some(device) = next_writer(db, chat, writer)? {
        writer = Some(device);
        let before = marks.get(&device).copied().unwrap_or(0);
        let mut rows = stmt.query(params![
            chat.as_bytes(),
            device.as_bytes(),
            before,
            arrival,
            place,
            &item.item
        ])?;
        // Nothing stops a writer from signing one count twice. The mark
        // moves to a count only after all its items.
        let (mut mark, mut last, mut open) = (before, before, true);
        while open && let Some(row) = rows.next()? {
            let count = row.get(0)?;
            if count != last {
                mark = last;
                last = count;
            }
            open = row.get(1)?;
        }
        if open {
            mark = last;
        }
        if mark > before {
            risen.push((device, mark));
        }
    }
    Ok(Some(risen))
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
    /// The read marks that rise when a member saw this window: `seen`.
    pub fn seen(
        &self,
        chat: AudienceId,
        item: &ItemRef,
        arrival: i64,
    ) -> Result<Option<Vec<(DeviceId, i64)>>> {
        seen(&self.conn, chat, item, arrival)
    }
}

impl Settings {
    pub(crate) fn read(db: &Connection, chat: AudienceId) -> Result<Self> {
        let mut settings = Self::default();
        let mut stmt = db.prepare(
            "SELECT effect FROM items WHERE effect_chat=?1 AND chat=(
                SELECT v FROM meta JOIN chat_access ON chat=v WHERE k='personal')",
        )?;
        let mut rows = stmt.query([chat.as_bytes()])?;
        while let Some(row) = rows.next()? {
            let effect = decode::<SummaryEffect>(row.get_ref(0)?.as_blob()?)?;
            anyhow::ensure!(effect.target() == chat, "inconsistent summary target");
            match effect {
                SummaryEffect::Flag(_, SummaryFlag::Muted, value) => settings.muted = Some(value),
                SummaryEffect::Flag(_, SummaryFlag::Dimmed, value) => settings.dimmed = Some(value),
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
        let mut stmt = db.prepare(
            "SELECT count(*) FROM (SELECT 1 FROM items INDEXED BY idx_items_count
             WHERE chat=?1 AND primary_device=?2 AND count>?3 AND unread>0 LIMIT ?4)",
        )?;
        let (mut total, mut writer) = (0, None);
        while total < limit
            && let Some(device) = next_writer(db, chat, writer)?
        {
            writer = Some(device);
            let seen = self.seen.get(&device).copied().unwrap_or(0);
            total += stmt.query_row(
                params![chat.as_bytes(), device.as_bytes(), seen, limit - total],
                |r| r.get::<_, i64>(0),
            )?;
        }
        Ok(u64::try_from(total)?)
    }
}
