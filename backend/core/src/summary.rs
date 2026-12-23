//! Cross-audience effects are fields of projected items. Resolve a read
//! reference in this store at the point of use, including after a MOVE.
use crate::db::Connection;
use anyhow::Result;
use lalia_contract::{ChatStatus, SummaryEffect, SummaryFlag, UnreadCount};
use lalia_proto::ids::AudienceId;
use lalia_proto::personal::ItemRef;
use lalia_proto::wire::decode;
use rusqlite::{OptionalExtension, params};

use crate::CoreStore;

/// The settings and count actually shown on a chat-list row. Explicitly
/// setting a flag to its default leaves this view unchanged.
#[derive(Debug, PartialEq, Eq)]
pub struct Summary {
    pub muted: bool,
    pub dimmed: bool,
    pub unread: UnreadCount,
}

impl Summary {
    pub(crate) fn read(db: &Connection, chat: AudienceId, status: &ChatStatus) -> Result<Self> {
        let settings = Settings::read(db, chat)?;
        let unread = match status {
            ChatStatus::Denied => UnreadCount::None,
            ChatStatus::Preparing { .. } | ChatStatus::Stalled { .. } => UnreadCount::Unknown,
            ChatStatus::Ready { .. } => UnreadCount::Known(settings.unread(db, chat)?),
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
    pub read_arrival: i64,
    /// The winning reference paired with its current Create nr here (zero if absent).
    pub read_reference: Option<(ItemRef, i64)>,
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

pub(crate) fn here(db: &Connection, chat: AudienceId, item: &ItemRef) -> Result<i64> {
    Ok(db
        .query_row(
            "SELECT create_nr FROM items WHERE chat=?1 AND feature=?2 AND is_damage=0 AND item=?3",
            params![chat.as_bytes(), item.feature.to_tag(), &item.item],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten()
        .unwrap_or(0))
}

impl Settings {
    pub(crate) fn read(db: &Connection, chat: AudienceId) -> Result<Self> {
        let read_arrival = db
            .query_row(
                "SELECT nr FROM read_arrivals WHERE chat=?1",
                [chat.as_bytes()],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let mut settings = Self {
            read_arrival,
            ..Self::default()
        };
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
                SummaryEffect::ReadThrough(_, item) => {
                    let nr = here(db, chat, &item)?;
                    settings.read_reference = Some((item, nr));
                }
            }
        }
        Ok(settings)
    }

    pub(crate) fn threshold(&self) -> i64 {
        self.read_arrival
            .max(self.read_reference.as_ref().map_or(0, |(_, nr)| *nr))
    }

    fn unread(&self, db: &Connection, chat: AudienceId) -> Result<u64> {
        Ok(db.query_row(
            "SELECT count(*) FROM (SELECT 1 FROM items WHERE chat=?1 AND unread>?2 LIMIT 1000)",
            params![chat.as_bytes(), self.threshold()],
            |row| crate::schema::read_u64(row, 0),
        )?)
    }
}
