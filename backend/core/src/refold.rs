//! Classify the whole capped walk before folding: even the final arrival
//! can move to any earlier key. A key spanning turns is selected in nr order, then its
//! winners are consumed in signed order. No reader survives a transaction.
use std::collections::BTreeMap;

use crate::db::{Connection, Transaction};
use anyhow::{Result, ensure};
use lalia_contract::{ItemEntry, Projection, RawEntryRow, RowFold, WindowPart};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::AudienceId;
use lalia_proto::sync_gate::FeatureLabel;
use rusqlite::{OptionalExtension, params};

use crate::changes::Changes;
use crate::classify::{OwnedEntryRow, map_entry_row, readable};
use crate::effective::failed_item;
use crate::fold::{FoldStmts, HISTORY_PAGE, sweep_items_tx};
use crate::names;
use crate::ordinary;
use crate::registry::{Failed, FeatureRegistry, guarded};

mod stage;
use stage::Winners;

type Key = (u32, Vec<u8>);

#[derive(Default)]
pub(crate) struct Touched(BTreeMap<Key, (i64, i64)>);

impl Touched {
    pub fn note(&mut self, tag: u32, item: Vec<u8>, nr: i64, credit: bool) {
        let (tail, credits) = self.0.entry((tag, item)).or_default();
        *tail = (*tail).max(nr);
        *credits += i64::from(credit);
    }

    pub fn keys(&self) -> impl Iterator<Item = &Key> {
        self.0.keys()
    }

    pub fn save(
        self,
        tx: &Transaction<'_>,
        chat: AudienceId,
        generation: i64,
        arrivals: usize,
    ) -> Result<i64> {
        // At most one origin and one destination per arrival.
        debug_assert!(self.0.len() <= 2 * arrivals);
        let mut insert = tx.prepare(
            "INSERT INTO refold_keys(chat,generation,feature,item,tail,credits) VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(chat,generation,feature,item) DO UPDATE SET
               tail=max(tail,excluded.tail), credits=credits+excluded.credits"
        )?;
        let mut held = 0;
        for ((tag, item), (tail, credits)) in self.0 {
            insert.execute(params![
                chat.as_bytes(),
                generation,
                tag,
                item,
                tail,
                credits
            ])?;
            held += credits;
        }
        Ok(held)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntryVisits {
    pub arrivals: u64,
    pub probes: u64,
    pub history: u64,
    pub drained: u64,
}

impl EntryVisits {
    pub(crate) fn total(self) -> u64 {
        self.arrivals + self.probes + self.history + self.drained
    }

    fn remaining(self, budget: usize) -> Result<usize> {
        budget
            .checked_sub(usize::try_from(self.total() - self.arrivals)?)
            .ok_or_else(|| anyhow::anyhow!("exceeded shared refold budget"))
    }
}

impl std::ops::AddAssign for EntryVisits {
    fn add_assign(&mut self, other: Self) {
        self.arrivals += other.arrivals;
        self.probes += other.probes;
        self.history += other.history;
        self.drained += other.drained;
    }
}

pub(crate) use stage::{abandon, init};

/// A live write (including same-nr repair) projects both ends of a move.
/// Release the retired credits on the next worker turn, even for the last key.
pub(crate) fn retire_live<'a>(
    tx: &Transaction<'_>,
    chat: AudienceId,
    keys: impl Iterator<Item = &'a Key>,
) -> Result<()> {
    if let Some(generation) = tx
        .query_row(
            "SELECT generation FROM chats WHERE chat=?1 AND next IS NOT NULL",
            [chat.as_bytes()],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        let mut delete = tx.prepare("DELETE FROM refold_keys WHERE chat=?1 AND generation=?2 AND feature=?3 AND item=?4 RETURNING credits")?;
        let mut retired = 0i64;
        for (tag, item) in keys {
            if let Some(credits) = delete
                .query_row(params![chat.as_bytes(), generation, tag, item], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()?
            {
                stage::abandon_key(tx, chat, *tag, item)?;
                retired += credits;
            }
        }
        if retired != 0 {
            tx.execute(
                "UPDATE chats SET retired=retired+?2 WHERE chat=?1",
                params![chat.as_bytes(), retired],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn pending(db: &Connection, chat: AudienceId, generation: i64) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM refold_keys WHERE chat=?1 AND generation=?2 LIMIT 1")?
        .exists(params![chat.as_bytes(), generation])?)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cleanup {
    pub discarded_candidates: usize,
    pub obsolete_keys: usize,
    pub obsolete_ranks: usize,
    pub stale_items: usize,
}

/// A single cleanup allowance, independent of arrival and history work.
/// Discarded scratch and superseded generations can be collected immediately.
/// Older projections must wait for all current keys to settle.
pub(crate) fn collect(
    tx: &Transaction<'_>,
    chat: AudienceId,
    generation: i64,
    budget: usize,
    finished: bool,
    sweeping: bool,
    changes: &mut Changes,
) -> Result<(Cleanup, bool)> {
    let (discarded_candidates, more_temp) = stage::collect(tx, chat, budget)?;
    let (obsolete_keys, more_keys) =
        collect_keys(tx, chat, generation, budget - discarded_candidates)?;
    // Spend the remaining cleanup allowance on obsolete ranks as soon as
    // the last key settles. Only stale projections wait for a sweep turn.
    let mut more_ranks = false;
    let mut obsolete_ranks = 0;
    if finished {
        let limit = budget - discarded_candidates - obsolete_keys;
        if limit > 0 {
            obsolete_ranks = tx.execute(
                "DELETE FROM ranks WHERE chat=?1 AND nr IN
                 (SELECT nr FROM ranks WHERE chat=?1 AND generation<?2 LIMIT ?3)",
                params![chat.as_bytes(), generation, i64::try_from(limit)?],
            )?;
        }
        more_ranks = tx
            .prepare("SELECT 1 FROM ranks WHERE chat=?1 AND generation<?2 LIMIT 1")?
            .exists(params![chat.as_bytes(), generation])?;
    }
    let (stale_items, more_items) = if finished {
        let limit = if sweeping {
            budget - discarded_candidates - obsolete_keys - obsolete_ranks
        } else {
            0
        };
        sweep_items_tx(tx, chat, generation, limit, changes)?
    } else {
        (0, false)
    };
    Ok((
        Cleanup {
            discarded_candidates,
            obsolete_keys,
            obsolete_ranks,
            stale_items,
        },
        more_temp || more_keys || more_ranks || more_items,
    ))
}

fn collect_keys(
    tx: &Transaction<'_>,
    chat: AudienceId,
    generation: i64,
    limit: usize,
) -> Result<(usize, bool)> {
    let mut old = tx.prepare(
        "SELECT generation,feature,item FROM refold_keys WHERE chat=?1 AND generation<?2 LIMIT ?3",
    )?;
    let mut keys = old
        .query_map(
            params![chat.as_bytes(), generation, i64::try_from(limit)? + 1],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let more = keys.len() > limit;
    let mut removed = 0;
    if !keys.is_empty() {
        keys.truncate(limit);
        let mut delete = tx.prepare(
            "DELETE FROM refold_keys WHERE chat=?1 AND generation=?2 AND feature=?3 AND item=?4",
        )?;
        for (old, tag, key) in keys {
            removed += delete.execute(params![chat.as_bytes(), old, tag, key])?;
        }
    }
    Ok((removed, more))
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn held(db: &Connection, chat: AudienceId) -> Result<u64> {
    Ok(db
        .query_row(
            "SELECT held FROM chats WHERE chat=?1",
            [chat.as_bytes()],
            |r| crate::schema::read_u64(r, 0),
        )
        .optional()?
        .unwrap_or(0))
}

pub(crate) struct Partial {
    /// Begun for the first page. The walk can still give this item other
    /// entries, so what is staged counts only for that page.
    first_page: bool,
    generation: i64,
    key: Key,
    cursor: i64,
    winners: Winners,
    reducer: Option<Box<dyn RowFold>>,
}

/// The newest rows of every feature that this run has not written yet. The
/// order is the one of the older view: a row that changes its place or goes
/// away does so when the walk has seen all entries. Damage rows are the
/// walk's too.
pub(crate) fn first_page(
    tx: &Transaction<'_>,
    registry: &FeatureRegistry,
    chat: AudienceId,
    generation: i64,
) -> Result<Vec<Key>> {
    let mut stale = tx.prepare(
        "SELECT (SELECT key FROM item_bytes WHERE key_no=item) FROM items
         WHERE row=?1 AND is_damage=0 AND generation<>?2",
    )?;
    let mut keys = Vec::new();
    for label in registry.labels() {
        let limit = crate::MAX_WINDOW_PAGE_SIZE;
        for (_, spot) in ordinary::page(tx, chat, label, WindowPart::Newest, limit)? {
            if let ordinary::Spot::Row(row) = spot
                && let Some(key) = stale
                    .query_row([row, generation], |r| r.get(0))
                    .optional()?
            {
                keys.push((label.to_tag(), key));
            }
        }
    }
    Ok(keys)
}

pub(crate) struct Turn<'a> {
    pub chat: AudienceId,
    pub generation: i64,
    pub budget: usize,
    pub registry: &'a FeatureRegistry,
    pub local_author: Option<AuthorId>,
    pub first_page: bool,
    pub visits: EntryVisits,
    pub bad: usize,
    pub settled: i64,
}

impl Partial {
    /// Leave what was begun in the other kind of turn, or for another run. A
    /// turn that failed took the reducer with it, but the TEMP rows of the last
    /// commit still stand: without the one, nobody goes on with the other.
    pub fn keep(
        partial: &mut Option<Self>,
        tx: &Transaction<'_>,
        chat: AudienceId,
        generation: i64,
        first_page: bool,
    ) -> Result<()> {
        if partial
            .as_ref()
            .is_none_or(|p| (p.generation, p.first_page) != (generation, first_page))
        {
            abandon(tx, chat)?;
            *partial = None;
        }
        Ok(())
    }
}

impl Turn<'_> {
    /// Items for the first page, each from all its entries so far. They earn no
    /// credits: the walk still has to pass those entries.
    pub fn run_first_page(
        &mut self,
        tx: &Transaction<'_>,
        keys: &[Key],
        partial: &mut Option<Partial>,
        changes: &mut Changes,
    ) -> Result<()> {
        let mut history = tx.prepare(HISTORY_PAGE)?;
        let mut stmts = FoldStmts::new(tx, self.chat, i64::MAX)?;
        let mut last = tx.prepare(
            "SELECT nr FROM entries WHERE chat=?1 AND feature=?2 AND item=?3 AND nr>=1 ORDER BY nr DESC LIMIT 1",
        )?;
        let chat = names::find(tx, self.chat.as_bytes())?;
        for key in keys {
            // A live write has finished the item that was begun.
            if partial.as_ref().is_some_and(|p| p.key != *key) {
                abandon(tx, self.chat)?;
                *partial = None;
            }
            let tail = last
                .query_row(params![chat, key.0, names::find_item(tx, &key.1)?], |r| {
                    r.get(0)
                })
                .optional()?
                .unwrap_or(0);
            if self.visits.remaining(self.budget)? == 0
                || !self.fold(tx, key, tail, &mut history, &mut stmts, partial, changes)?
            {
                break;
            }
        }
        Ok(())
    }

    /// The first obligation stays in SQLite until its projection commits.
    pub fn run(
        &mut self,
        tx: &Transaction<'_>,
        partial: &mut Option<Partial>,
        changes: &mut Changes,
    ) -> Result<bool> {
        let aud = self.chat;
        let chat = aud.as_bytes();
        let entry_chat = names::find(tx, chat)?;
        let mut history = tx.prepare(HISTORY_PAGE)?;
        let mut stmts = FoldStmts::new(tx, self.chat, i64::MAX)?;
        let mut later = tx.prepare(
            "SELECT nr FROM entries INDEXED BY idx_entries_item WHERE chat=?1 AND feature=?2 AND item=?3 AND nr>?4 ORDER BY nr DESC LIMIT 1"
        )?;
        let mut head = tx.prepare(
            "SELECT feature,item,tail,credits FROM refold_keys WHERE chat=?1 AND generation=?2 ORDER BY feature,item LIMIT 1"
        )?;
        let mut delete = tx.prepare(
            "DELETE FROM refold_keys WHERE chat=?1 AND generation=?2 AND feature=?3 AND item=?4",
        )?;
        loop {
            let next = head
                .query_row(params![chat, self.generation], |r| {
                    Ok(((r.get(0)?, r.get(1)?), r.get(2)?, r.get::<_, i64>(3)?))
                })
                .optional()?;
            let Some((key, mut tail, credits)) = next else {
                *partial = None;
                return Ok(true);
            };
            if self.visits.remaining(self.budget)? == 0 {
                return Ok(false);
            }
            if partial
                .as_ref()
                .is_some_and(|p| p.generation != self.generation || p.key != key)
            {
                *partial = None;
            }
            // A live write can precede discovery of this key during phase 1.
            if partial.is_none()
                && let Some(nr) = later
                    .query_row(
                        params![entry_chat, key.0, names::find_item(tx, &key.1)?, tail],
                        |r| r.get(0),
                    )
                    .optional()?
            {
                tail = nr;
                self.visits.probes += 1;
                tx.execute("UPDATE refold_keys SET tail=?5 WHERE chat=?1 AND generation=?2 AND feature=?3 AND item=?4",
                    params![chat,self.generation,key.0,key.1,tail])?;
            }
            if self.visits.remaining(self.budget)? == 0
                || !self.fold(tx, &key, tail, &mut history, &mut stmts, partial, changes)?
            {
                return Ok(false);
            }
            delete.execute(params![chat, self.generation, key.0, key.1])?;
            self.settled += credits;
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one key under the page's shared budget and transaction"
    )]
    fn fold(
        &mut self,
        tx: &Transaction<'_>,
        key: &Key,
        tail: i64,
        history: &mut crate::db::Statement<'_>,
        stmts: &mut FoldStmts<'_>,
        partial: &mut Option<Partial>,
        changes: &mut Changes,
    ) -> Result<bool> {
        let label = FeatureLabel::from_tag(key.0);
        let current = partial.take();
        let mut cursor = current.as_ref().map_or(0, |p| p.cursor);
        let mut owned = Vec::new();
        let bad = self.bad;
        let alone = match cursor {
            0 => ordinary::entry(tx, self.chat, label, &key.1)?,
            _ => None,
        };
        if let Some(entry) = alone {
            cursor = tail;
            self.visits.history += 1;
            owned.push(entry);
        } else if cursor < tail {
            let limit = self.visits.remaining(self.budget)?;
            let mut rows = history.query(params![
                names::find(tx, self.chat.as_bytes())?,
                key.0,
                names::find_item(tx, &key.1)?,
                cursor,
                tail,
                i64::try_from(limit)?
            ])?;
            while let Some(row) = rows.next()? {
                cursor = row.get(4)?;
                self.visits.history += 1;
                match map_entry_row(tx, row)? {
                    Some(row) => owned.push(row),
                    None => self.bad += 1,
                }
            }
            ensure!(
                cursor == tail || self.visits.remaining(self.budget)? == 0,
                "missing refold tail"
            );
        }
        let raw: Vec<_> = owned.iter().map(OwnedEntryRow::as_raw).collect();
        if current.is_none() && cursor == tail {
            let damaged = !readable(&owned);
            let folded = if !damaged {
                self.registry
                    .fold_item(label, &key.1, &raw, self.local_author)
            } else {
                Err(Failed)
            };
            let shown = match folded {
                Ok(shown) => shown,
                Err(Failed) => failed_item(tx, self.registry, self.chat, label, &key.1, damaged)?,
            };
            // An entry that cannot be read belongs to the item all the same.
            let alone = owned
                .first()
                .filter(|_| (owned.len(), self.bad) == (1, bad));
            stmts.upsert(tx, self.chat, label, &key.1, (shown, alone), changes)?;
            return Ok(true);
        }
        let mut work = match current {
            Some(work) => work,
            None => Partial {
                first_page: self.first_page,
                generation: self.generation,
                key: key.clone(),
                cursor: 0,
                winners: Winners::begin(
                    tx,
                    self.chat,
                    key,
                    self.registry
                        .ops(label)
                        .is_some_and(|ops| ops.shows_without_create),
                )?,
                reducer: None,
            },
        };
        let damaged = !readable(&owned);
        let page = if !damaged {
            self.advance(tx, key, &raw, cursor, tail, &mut work)?
        } else {
            Err(Failed)
        };
        let shown = match page {
            Ok(None) => {
                *partial = Some(work);
                return Ok(false);
            }
            Ok(Some(shown)) => {
                work.winners.close(tx)?;
                shown
            }
            Err(Failed) => {
                // What is staged must not reach the next item.
                abandon(tx, self.chat)?;
                failed_item(tx, self.registry, self.chat, label, &key.1, damaged)?
            }
        };
        stmts.upsert(tx, self.chat, label, &key.1, (shown, None), changes)?;
        Ok(true)
    }

    /// One page of an item with a long history. The projection once it is done.
    fn advance(
        &mut self,
        tx: &Transaction<'_>,
        key: &Key,
        raw: &[RawEntryRow<'_>],
        cursor: i64,
        tail: i64,
        work: &mut Partial,
    ) -> Result<Result<Option<Option<Projection>>, Failed>> {
        let label = FeatureLabel::from_tag(key.0);
        if work.cursor < tail {
            work.cursor = cursor;
            if let Some(ops) = self.registry.ops(label) {
                let page = match guarded(label, &key.1, || (ops.select)(&key.1, raw)) {
                    Ok(page) => page,
                    Err(failed) => return Ok(Err(failed)),
                };
                work.winners.stage(tx, page)?;
                if cursor == tail && work.winners.has_primary() {
                    let create = work.winners.create();
                    work.reducer = match guarded(label, &key.1, || (ops.start_fold)(create)) {
                        Ok(reducer) => reducer,
                        Err(failed) => return Ok(Err(failed)),
                    };
                }
            }
        }
        if cursor < tail {
            return Ok(Ok(None));
        }
        let remaining = self.visits.remaining(self.budget)?;
        let mut added = Ok(());
        let consumed = work.winners.drain(tx, remaining, |row: ItemEntry<'_>| {
            if let (Some(reducer), Ok(())) = (&mut work.reducer, &added) {
                added = guarded(label, &key.1, || reducer.add(row));
            }
        })?;
        self.visits.drained += u64::try_from(consumed)?;
        if let Err(failed) = added {
            return Ok(Err(failed));
        }
        if !work.winners.finished() {
            return Ok(Ok(None));
        }
        let (reducer, changed) = (work.reducer.take(), work.winners.changed);
        let finish = || reducer.and_then(|f| f.finish(changed, self.local_author));
        Ok(guarded(label, &key.1, finish).map(Some))
    }
}
