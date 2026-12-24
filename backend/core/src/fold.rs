//! Generic item fold and projection update.
//!
//! An item's place is its own signed stamp. Neither parents nor receipt times are consulted,
//! so receive, command, and rebuild touch ONLY the affected item (no `ORDER` pass, no cascade).

use crate::db::Transaction;
use anyhow::Result;
use lalia_contract::{Primary, Projection};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use rusqlite::{OptionalExtension, params};

use crate::changes::Changes;
use crate::effective::failed_item;
use crate::registry::{Failed, FeatureRegistry};

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExistingItemRow {
    row_id: i64,
    generation: i64,
    status: i64,
    stamp: i64,
    place: i64,
    time: i64,
    after: Option<Vec<u8>>,
    unread: i64,
    count: Option<i64>,
    changed: i64,
    data: Vec<u8>,
    text: Option<String>,
    primary: Primary,
    target: Option<AudienceId>,
    effect: Option<Vec<u8>>,
}

pub(crate) const HISTORY_PAGE: &str = "SELECT device, event, author, stamp, nr, mark, payload FROM entries INDEXED BY idx_entries_item WHERE chat=?1 AND feature=?2 AND item=?3 AND nr>?4 AND nr<=?5 ORDER BY nr LIMIT ?6";

/// Prepared hot-path SQL statements reused across a rebuild chunk or `commit_tx_plan`.
pub(crate) struct FoldStmts<'a> {
    generation: i64,
    existing: rusqlite::CachedStatement<'a>,
    stamp_generation: rusqlite::CachedStatement<'a>,
    upd_item: rusqlite::CachedStatement<'a>,
    ins_item: rusqlite::CachedStatement<'a>,
    del_item: rusqlite::CachedStatement<'a>,
    upd_text: rusqlite::CachedStatement<'a>,
    del_text: rusqlite::CachedStatement<'a>,
}

impl<'a> FoldStmts<'a> {
    pub(crate) fn new(tx: &'a Transaction<'_>, chat: AudienceId) -> Result<Self> {
        Ok(Self {
            generation: tx.query_row("SELECT generation FROM chats WHERE chat=?1", [chat.as_bytes()], |r| r.get(0))?,
            existing: tx.prepare(
                "SELECT i.row, i.status, i.stamp, i.place, i.time, i.after, i.unread, i.changed, i.data, t.text, i.generation,
                    i.primary_device,i.primary_event,i.create_nr,i.effect_chat,i.effect,i.count
                 FROM items i LEFT JOIN item_texts t ON t.row=i.row WHERE i.chat=?1 AND i.feature=?2 AND i.is_damage=0 AND i.item=?3",
            )?,
            stamp_generation: tx.prepare("UPDATE items SET generation=?1 WHERE row=?2")?,
            upd_item: tx.prepare(
                "UPDATE items SET status=?1, stamp=?2, place=?3, time=?4, after=?5, unread=?6, changed=?7, data=?8, generation=?9,
                    primary_device=?10,primary_event=?11,create_nr=?12,effect_chat=?13,effect=?14,count=?16 WHERE row=?15",
            )?,
            ins_item: tx.prepare(
                "INSERT INTO items(chat, feature, is_damage, item, status, stamp, place, time, after, unread, changed, data, generation,
                    primary_device,primary_event,create_nr,effect_chat,effect,count)
                 VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,?13,?14,?15,?16,?17,?18)",
            )?,
            del_item: tx.prepare("DELETE FROM items WHERE row=?1")?,
            upd_text: tx.prepare(
                "INSERT INTO item_texts(row, text) VALUES (?1, ?2) ON CONFLICT(row) DO UPDATE SET text=excluded.text",
            )?,
            del_text: tx.prepare("DELETE FROM item_texts WHERE row=?1")?,
        })
    }

    fn remove(&mut self, row: i64) -> Result<()> {
        self.del_text.execute([row])?;
        self.del_item.execute([row])?;
        Ok(())
    }

    /// Write a complete projection to `items`/`item_texts` ONLY where different.
    /// `place = view.stamp`. Every window field counts, including `changed`.
    pub(crate) fn upsert(
        &mut self,
        tx: &Transaction<'_>,
        chat: AudienceId,
        feature: FeatureLabel,
        item_key: &[u8],
        shown_opt: Option<Projection>,
        changes: &mut Changes,
    ) -> Result<()> {
        let feat_tag = i64::from(feature.to_tag());
        let old_opt = self
            .existing
            .query_row(
                params![chat.as_bytes().as_slice(), feat_tag, item_key],
                |r| {
                    Ok(ExistingItemRow {
                        row_id: r.get(0)?,
                        status: r.get(1)?,
                        stamp: r.get(2)?,
                        place: r.get(3)?,
                        time: r.get(4)?,
                        after: r.get(5)?,
                        unread: r.get(6)?,
                        count: r.get(16)?,
                        changed: r.get(7)?,
                        data: r.get(8)?,
                        text: r.get(9)?,
                        generation: r.get(10)?,
                        primary: Primary {
                            device: DeviceId::from_bytes(r.get(11)?),
                            event: EventId::from_bytes(r.get(12)?),
                            create_nr: r.get(13)?,
                        },
                        target: r.get::<_, Option<_>>(14)?.map(AudienceId::from_bytes),
                        effect: r.get(15)?,
                    })
                },
            )
            .optional()?;
        // An item that cannot be shown here is not deleted.
        if let Some(shown) = &shown_opt
            && shown.view.status != lalia_contract::ItemStatus::Failed
        {
            changes.files |= crate::files::correct(tx, chat, feature, item_key, &shown.files)?;
            changes.files |=
                crate::files::find_strays(tx, chat, feature, item_key, shown, old_opt.is_none())?;
        }
        let target = shown_opt
            .as_ref()
            .and_then(|p| p.effect.as_ref())
            .map(|e| e.target());
        for chat in old_opt
            .as_ref()
            .and_then(|r| r.target)
            .into_iter()
            .chain(target)
        {
            changes.capture_summary(tx, chat)?;
        }
        match (old_opt, shown_opt) {
            (None, None) => Ok(()),
            (Some(old), None) => {
                self.remove(old.row_id)?;
                changes.removed_row(chat);
                Ok(())
            }
            (
                old_opt,
                Some(Projection {
                    view,
                    primary,
                    effect,
                    files: _,
                    named_by: _,
                }),
            ) => {
                let effect = effect.as_ref().map(encode).transpose()?;
                let target_bytes = target.as_ref().map(AudienceId::as_bytes);
                let new_status = view.status as i64;
                let new_place = view.stamp;
                let new_time = view.time;
                let (row_id, old_text, visible_changed) = if let Some(old) = old_opt {
                    let meta_same = (
                        old.status,
                        old.stamp,
                        old.place,
                        old.time,
                        old.unread,
                        old.count,
                        old.changed,
                    ) == (
                        new_status,
                        view.stamp,
                        new_place,
                        new_time,
                        view.unread,
                        view.count,
                        view.changed,
                    ) && old.after == view.after
                        && old.data == view.data
                        && old.primary == primary;
                    if !meta_same || old.effect != effect || old.target != target {
                        let _ = self.upd_item.execute(params![
                            new_status,
                            view.stamp,
                            new_place,
                            new_time,
                            view.after.as_deref(),
                            view.unread,
                            view.changed,
                            view.data.as_slice(),
                            self.generation,
                            primary.device.as_bytes(),
                            primary.event.as_bytes(),
                            primary.create_nr,
                            target_bytes,
                            effect,
                            old.row_id,
                            view.count,
                        ])?;
                    } else if old.generation != self.generation {
                        self.stamp_generation
                            .execute([self.generation, old.row_id])?;
                    }
                    let text_changed = old.text != view.text;
                    (old.row_id, old.text, !meta_same || text_changed)
                } else {
                    let _ = self.ins_item.execute(params![
                        chat.as_bytes().as_slice(),
                        feat_tag,
                        item_key,
                        new_status,
                        view.stamp,
                        new_place,
                        new_time,
                        view.after.as_deref(),
                        view.unread,
                        view.changed,
                        view.data.as_slice(),
                        self.generation,
                        primary.device.as_bytes(),
                        primary.event.as_bytes(),
                        primary.create_nr,
                        target_bytes,
                        effect,
                        view.count,
                    ])?;
                    (tx.raw().last_insert_rowid(), None, true)
                };
                if old_text != view.text {
                    match view.text {
                        Some(ref txt) => {
                            let _ = self.upd_text.execute(params![row_id, txt.as_str()])?;
                        }
                        None => {
                            let _ = self.del_text.execute(params![row_id])?;
                        }
                    }
                }
                changes.shown_row(chat, primary, visible_changed);
                Ok(())
            }
        }
    }
}

/// Check for older projections after the entry walk. On subsequent turns
/// remove one bounded page and report whether another page is needed.
pub(crate) fn sweep_items_tx(
    tx: &Transaction<'_>,
    chat: AudienceId,
    generation: i64,
    limit: usize,
    changes: &mut Changes,
) -> Result<(usize, bool)> {
    let mut stmt = tx.prepare(
        "SELECT row, effect_chat FROM items INDEXED BY idx_items_generation
         WHERE chat=?1 AND generation<?2 LIMIT ?3",
    )?;
    // Materialize the page before mutating the index that supplies it.
    let mut rows = stmt.query(params![
        chat.as_bytes(),
        generation,
        i64::try_from(limit)? + 1
    ])?;
    let mut stale = Vec::new();
    let mut more = false;
    while let Some(r) = rows.next()? {
        if stale.len() == limit {
            more = true;
            break;
        }
        stale.push((
            r.get(0)?,
            r.get::<_, Option<_>>(1)?.map(AudienceId::from_bytes),
        ));
    }
    drop(rows);
    let removed = stale.len();
    if !stale.is_empty() {
        let mut stmts = FoldStmts::new(tx, chat)?;
        for (row, target) in stale {
            if let Some(target) = target {
                changes.capture_summary(tx, target)?;
            }
            stmts.remove(row)?;
        }
    }
    Ok((removed, more))
}

/// Fold the final memberships of all live writes in a transaction.
/// `created` is the new item of a command of this device.
pub(crate) fn refold_items_tx<'a>(
    tx: &Transaction<'_>,
    registry: &FeatureRegistry,
    chat: AudienceId,
    items: impl IntoIterator<Item = (FeatureLabel, &'a [u8])>,
    created: Option<&[u8]>,
    local_author: Option<AuthorId>,
    changes: &mut Changes,
) -> Result<()> {
    let mut stmts = FoldStmts::new(tx, chat)?;
    let mut reader = crate::effective::Statements::new(tx);
    for (feat, key) in items {
        if key.is_empty() {
            continue;
        }
        let history = reader.load(registry, chat, feat, key, None)?;
        let shown = match history.project(registry, feat, key, local_author) {
            Ok(shown) => shown,
            Err(Failed) => failed_item(tx, registry, chat, feat, key)?,
        };
        if let Some(shown) = &shown
            && created == Some(key)
        {
            changes.files |= crate::files::sent(tx, chat, feat, key, &shown.files)?;
        }
        stmts.upsert(tx, chat, feat, key, shown, changes)?;
    }
    Ok(())
}
