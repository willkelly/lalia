//! Generic item fold and projection update.
//!
//! An item's place is its own signed stamp. Neither parents nor receipt times are consulted,
//! so receive, command, and rebuild touch ONLY the affected item (no `ORDER` pass, no cascade).

use crate::db::Transaction;
use anyhow::Result;
use lalia_contract::{FileRef, ItemRowView, ItemStatus, Primary, Projection};
use lalia_proto::chat::{AuthorId, ChatPayload};
use lalia_proto::ids::{AudienceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeSet;

use crate::changes::Changes;
use crate::classify::{OwnedEntryRow, readable};
use crate::effective::failed_item;
use crate::names;
use crate::ordinary;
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

impl ExistingItemRow {
    fn view(self) -> ItemRowView {
        ItemRowView {
            status: ItemStatus::from_i64(self.status).unwrap_or(ItemStatus::Damaged),
            stamp: self.stamp,
            time: self.time,
            after: self.after,
            unread: self.unread,
            count: self.count,
            changed: self.changed,
            data: self.data,
            text: self.text,
        }
    }
}

pub(crate) const HISTORY_PAGE: &str = crate::classify::entry_rows!(
    "INDEXED BY idx_entries_item",
    "e.chat=?1 AND e.feature=?2 AND e.item=?3 AND e.nr>?4 AND e.nr<=?5 ORDER BY e.nr LIMIT ?6"
);

/// Prepared hot-path SQL statements reused across a rebuild chunk or `commit_tx_plan`.
pub(crate) struct FoldStmts<'a> {
    chat: names::Short,
    generation: i64,
    /// Entries with a higher number came in this commit.
    arrived: i64,
    /// Rebuilds have found messages in this chat that nobody has looked at.
    found: bool,
    existing: crate::db::Statement<'a>,
    stamp_generation: crate::db::Statement<'a>,
    upd_item: crate::db::Statement<'a>,
    ins_item: crate::db::Statement<'a>,
    del_item: crate::db::Statement<'a>,
    upd_text: crate::db::Statement<'a>,
    del_text: crate::db::Statement<'a>,
}

impl<'a> FoldStmts<'a> {
    pub(crate) fn new(tx: &'a Transaction<'_>, chat: AudienceId, arrived: i64) -> Result<Self> {
        Ok(Self {
            arrived,
            found: crate::files::has_found(tx, chat)?,
            chat: names::number(tx, chat.as_bytes())?,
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
                    primary_device,primary_event,create_nr,effect_chat,effect,count,tie)
                 VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,?13,?14,?15,?16,?17,?18,?19)",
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

    fn old(
        &mut self,
        tx: &Transaction<'_>,
        feature: FeatureLabel,
        item_key: &[u8],
    ) -> Result<Option<ExistingItemRow>> {
        let feat_tag = i64::from(feature.to_tag());
        Ok(self
            .existing
            .query_row(
                params![self.chat, feat_tag, names::find_item(tx, item_key)?],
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
                            device: names::device(tx, r.get(11)?)?,
                            event: EventId::from_bytes(r.get(12)?),
                            create_nr: r.get(13)?,
                        },
                        target: r.get::<_, Option<_>>(14)?.map(AudienceId::from_bytes),
                        effect: r.get(15)?,
                    })
                },
            )
            .optional()?)
    }

    /// The message is an ordinary one again, so its row goes.
    fn drop_row(
        &mut self,
        tx: &Transaction<'_>,
        chat: AudienceId,
        feature: FeatureLabel,
        item_key: &[u8],
        now: &Projection,
        changes: &mut Changes,
    ) -> Result<()> {
        let Some(old) = self.old(tx, feature, item_key)? else {
            changes.shown_row(chat, now.primary, true);
            return Ok(());
        };
        if let Some(target) = old.target {
            changes.capture_summary(tx, target)?;
        }
        self.remove(old.row_id)?;
        let same = old.generation == self.generation
            && old.place == now.view.stamp
            && old.view() == now.view;
        changes.shown_row(chat, now.primary, !same);
        Ok(())
    }

    /// Every item comes here, whether it has a row or not. The answer is
    /// whether the rows of its files changed.
    fn follow_files(
        &mut self,
        tx: &Transaction<'_>,
        chat: AudienceId,
        feature: FeatureLabel,
        item_key: &[u8],
        shown: &Projection,
    ) -> Result<bool> {
        let (mut corrected, replaced) =
            crate::files::correct(tx, chat, feature, item_key, &shown.files)?;
        if feature == FeatureLabel::Folders {
            corrected |= crate::folders::correct(tx, chat, item_key, shown)?;
        }
        if tx.house
            && feature == FeatureLabel::Chat
            && chat.is_channel_id()
            && (!shown.files.is_empty() || shown.view.status == lalia_contract::ItemStatus::Deleted)
            && crate::changes::is_readable(tx, chat)?
        {
            corrected |= crate::house::sources(tx, chat, item_key, shown)?;
        }
        if shown.files.is_empty() && !self.found {
            return Ok(corrected);
        }
        // A file shows for the first time with the entry that names it, or
        // with the message if that comes later. That an item has no row does
        // not make it new: a message gets one with its first edit. Another
        // version of an entry keeps its first number.
        let create = shown.primary.create_nr;
        let named: BTreeSet<_> = shown
            .named_by
            .values()
            .chain(&shown.placed_by)
            .map(|by| by.nr)
            .collect();
        let mut new = BTreeSet::new();
        // What a rebuild has found, a message or an edit, counts once, also if
        // a message names no files.
        for nr in named.iter().copied().chain(create) {
            let first: Option<i64> = tx
                .prepare("SELECT ifnull(first,nr) FROM entries WHERE chat=?1 AND nr=?2")?
                .query_row(params![self.chat, nr], |r| r.get(0))
                .optional()?;
            // Nothing is looked for: only a damaged store lacks the entry.
            // An error would come back at each look and freeze the item.
            let Some(first) = first else { continue };
            let found = self.found && crate::files::take_found(tx, chat, first)?;
            if found || first > self.arrived {
                new.insert(nr);
            }
        }
        if create.is_some_and(|nr| new.contains(&nr)) {
            new = named;
        }
        let found = crate::files::find_strays(tx, chat, feature, item_key, shown, &new, &replaced)?;
        Ok(corrected || found)
    }

    /// Write a complete projection to `items`/`item_texts` ONLY where different.
    /// `place = view.stamp`. Every window field counts, including `changed`.
    /// `alone` is the entry that the item was folded from, if it was the only
    /// one: it may do without a row (long-history.md, 5b).
    pub(crate) fn upsert(
        &mut self,
        tx: &Transaction<'_>,
        chat: AudienceId,
        feature: FeatureLabel,
        item_key: &[u8],
        (shown_opt, alone): (Option<Projection>, Option<&OwnedEntryRow>),
        changes: &mut Changes,
    ) -> Result<()> {
        changes.writer(chat, feature, item_key, shown_opt.as_ref().map(|p| &p.view));
        // An item that cannot be shown here is not deleted.
        if let Some(shown) = &shown_opt
            && shown.view.status != lalia_contract::ItemStatus::Failed
        {
            changes.files |= self.follow_files(tx, chat, feature, item_key, shown)?;
        }
        if let Some(entry) = alone {
            let ordinary = entry.item.is_none();
            // Nothing is written for a message that cannot be read.
            if ordinary && entry.payload.is_none() {
                return Ok(());
            }
            let stays = (shown_opt.as_ref()).filter(|p| ordinary::needs_no_row(entry, item_key, p));
            match stays {
                Some(p) if ordinary => {
                    if entry.nr > self.arrived {
                        changes.arrived(chat);
                    }
                    changes.shown_row(chat, p.primary, false);
                    return Ok(());
                }
                Some(_) => ordinary::set_item(tx, self.chat, entry.nr, None)?,
                None if ordinary => {
                    let item = names::item(tx, item_key)?;
                    ordinary::set_item(tx, self.chat, entry.nr, Some(item))?;
                }
                None => {}
            }
            if let Some(p) = stays {
                return self.drop_row(tx, chat, feature, item_key, p, changes);
            }
        }
        let feat_tag = i64::from(feature.to_tag());
        let old_opt = self.old(tx, feature, item_key)?;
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
                    ..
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
                    // An older row ends the page until this run has folded it.
                    let stale = old.generation != self.generation;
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
                            names::number(tx, primary.device.as_bytes())?,
                            primary.event.as_bytes(),
                            primary.create_nr,
                            target_bytes,
                            effect,
                            old.row_id,
                            view.count,
                        ])?;
                    } else if stale {
                        self.stamp_generation
                            .execute([self.generation, old.row_id])?;
                    }
                    let text_changed = old.text != view.text;
                    (old.row_id, old.text, stale || !meta_same || text_changed)
                } else {
                    let _ = self.ins_item.execute(params![
                        self.chat,
                        feat_tag,
                        names::item(tx, item_key)?,
                        new_status,
                        view.stamp,
                        new_place,
                        new_time,
                        view.after.as_deref(),
                        view.unread,
                        view.changed,
                        view.data.as_slice(),
                        self.generation,
                        names::number(tx, primary.device.as_bytes())?,
                        primary.event.as_bytes(),
                        primary.create_nr,
                        target_bytes,
                        effect,
                        view.count,
                        names::tie(item_key),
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
         WHERE chat=(SELECT short FROM names WHERE id=?1) AND generation<?2 LIMIT ?3",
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
        let mut stmts = FoldStmts::new(tx, chat, i64::MAX)?;
        for (row, target) in stale {
            if let Some(target) = target {
                changes.capture_summary(tx, target)?;
            }
            stmts.remove(row)?;
        }
    }
    Ok((removed, more))
}

/// What a commit brings.
#[derive(Clone, Copy)]
pub(crate) struct New<'a> {
    /// Entries with a higher number came in this commit.
    pub(crate) arrived: i64,
    /// The item that a command of this device writes, and the files that it
    /// named before if it was there.
    pub(crate) written: Option<&'a (Vec<u8>, Option<Vec<FileRef>>)>,
    /// As in `TxPlan`.
    pub(crate) waiting: &'a [u32],
}

/// Fold the final memberships of all live writes in a transaction.
pub(crate) fn refold_items_tx<'a>(
    tx: &Transaction<'_>,
    registry: &FeatureRegistry,
    chat: AudienceId,
    items: impl IntoIterator<Item = (FeatureLabel, &'a [u8])>,
    local_author: Option<AuthorId>,
    new: New<'_>,
    changes: &mut Changes,
) -> Result<()> {
    let mut stmts = FoldStmts::new(tx, chat, new.arrived)?;
    let mut reader = crate::effective::Statements::new(tx);
    for (feat, key) in items {
        if key.is_empty() {
            continue;
        }
        let history = reader.load(registry, chat, feat, key, None)?;
        let mut shown = match history.project(registry, feat, key, local_author) {
            Ok(shown) => shown,
            Err(Failed) => failed_item(tx, registry, chat, feat, key, !readable(&history.rows))?,
        };
        // The reduced history has only the winning edit. It can put back
        // the very file of the post, in the very same place. Include the
        // previous winner when finding who placed each file, so a place
        // that really stayed the same can stay cancelled.
        if feat == FeatureLabel::Chat
            && history.changed.is_some()
            && let Some(now) = &mut shown
            && !now.files.is_empty()
            && now.primary.create_nr.is_some_and(|nr| nr <= new.arrived)
            && let Some(by @ AuthorId::Device(bridge)) = local_author
            && bridge == now.primary.device
            && let Some(ops) = registry.ops(feat)
        {
            let edit = history.rows.iter().find_map(|r| {
                let row = r.as_raw();
                if row.nr <= new.arrived || row.device != bridge {
                    return None;
                }
                let ChatPayload::Edit { .. } = decode(row.payload).ok()? else {
                    return None;
                };
                let rank = crate::registry::aim(ops, bridge, row.event_id, row.payload).2?;
                Some((rank.role, by))
            });
            if let Some(role) = edit {
                crate::effective::creator_entries(
                    tx,
                    chat,
                    feat,
                    key,
                    role,
                    new.arrived,
                    |prior| {
                        let mut rows = history.raw();
                        rows.push(prior);
                        // Both folds show the final list. The longer fold credits
                        // the returning part to the edit and leaves a neighbour
                        // that stayed in place with its old entry. If it fails,
                        // keep the original attribution from the reduced fold.
                        if let Ok(Some(full)) = registry.fold_item(feat, key, &rows, local_author)
                            && full.files == now.files
                        {
                            now.named_by = full.named_by;
                            now.placed_by = full.placed_by;
                        }
                        false
                    },
                )?;
            }
        }
        let erased = !changes.erased.is_empty()
            && changes
                .erased
                .contains(&(chat, feat.to_tag(), key.to_vec()));
        if erased {
            if shown.is_none() {
                changes.files |= crate::files::correct(tx, chat, feat, key, &[])?.0;
            }
            // A replacement can name different files, or none at all.
            // The surviving projection supplies its own live sources below.
            if tx.house && feat == FeatureLabel::Chat && chat.is_channel_id() {
                changes.files |= crate::house::withdraw(tx, chat, key)?;
            }
        }
        if let Some(shown) = &shown
            && let Some((_, before)) = new.written.filter(|(item, _)| item.as_slice() == key)
        {
            // A lost post can be written again after its deletion arrived.
            // Then it names no files and the drafts stay in the field.
            let waiting = if shown.view.status == ItemStatus::Deleted && shown.files.is_empty() {
                &[][..]
            } else {
                new.waiting
            };
            changes.files |= crate::files::sent(
                tx,
                (chat, feat, key),
                before.as_deref(),
                &shown.files,
                waiting,
            )?;
            changes.took_drafts |= !waiting.is_empty();
            // A folder names no files here, so `sent` refuses none of its lists.
            // A folder that is only changed is not the one that was looked at.
            if feat == FeatureLabel::Folders && before.is_none() {
                crate::folders::shared(tx, key)?;
            }
        }
        let alone = history.rows.iter().find(|row| row.item.is_none());
        // Erasing a post and all its edits can expose an older protected
        // post as an ordinary entry. The ordinary fast path assumes there
        // is no previous item row, including its searchable text.
        if erased
            && alone.is_some()
            && let Some(old) = stmts.old(tx, feat, key)?
        {
            if let Some(target) = old.target {
                changes.capture_summary(tx, target)?;
            }
            stmts.remove(old.row_id)?;
            changes.removed_row(chat);
        }
        if changes.watch_edits && feat == FeatureLabel::Chat && (alone.is_none() || erased) {
            changes.edited(chat, key, shown.as_ref(), new.arrived, |post, role| {
                // A correction which keeps a name must not create another
                // unread reason, even after restart. Fold just the original
                // and the creator's last edit before this batch.
                let Some(original) = history.rows.iter().find(|r| r.nr == post) else {
                    return Ok(false);
                };
                let mut added = false;
                let none = crate::effective::creator_entries(
                    tx,
                    chat,
                    feat,
                    key,
                    role,
                    new.arrived,
                    |prior| {
                        let pair = [original.as_raw(), prior];
                        if let Ok(Some(old)) = registry.fold_item(feat, key, &pair, local_author) {
                            added = old.recipients.is_none_or(|r| !r.named);
                        }
                        false
                    },
                )?;
                Ok(none || added)
            })?;
        }
        stmts.upsert(tx, chat, feat, key, (shown, alone), changes)?;
    }
    Ok(())
}
