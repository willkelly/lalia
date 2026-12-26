//! Arrival-order chunked rebuild (`core-tables.md` T1 RUN, T3, T4, S7).

use crate::db::{Connection, Transaction};
use anyhow::Result;
use lalia_contract::{NotShown, StoreDamageRow, default_item_key};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use rusqlite::{OptionalExtension, params};

use crate::changes::{Changes, Wakes};
use crate::classify::{
    ClassifiedRow, Entry, RankWriter, Write, classify_raw_row, payload_reason, upsert_damage_row_tx,
};
use crate::fold::{FoldStmts, New, refold_items_tx};
use crate::names;
use crate::ordinary;
use crate::original;
use crate::refold::{self, Cleanup, EntryVisits, Partial, Touched, Turn};
use crate::registry::FeatureRegistry;

/// The messages of a page that this version can show at last. They come as if
/// they had just arrived, and are folded at once.
#[allow(clippy::too_many_arguments, reason = "disjoint parts of one turn")]
fn show_page(
    tx: &Transaction<'_>,
    wakes: &mut Wakes,
    registry: &FeatureRegistry,
    local_author: Option<AuthorId>,
    chat: AudienceId,
    versions: &[crate::sync::Projection],
    changes: &mut Changes,
    ranks: &mut RankWriter<'_>,
) -> Result<()> {
    let arrived = crate::meta::ENTRY.read(tx)?;
    let mut touched = Touched::default();
    for version in versions {
        let args = (&mut *changes, &mut touched, &mut *ranks);
        crate::tx::place(tx, wakes, registry, local_author, version, args)?;
    }
    crate::page::retire(tx, versions, changes, ranks)?;
    refold::retire_live(tx, chat, touched.keys())?;
    let items = touched
        .keys()
        .map(|(tag, item)| (FeatureLabel::from_tag(*tag), item.as_slice()));
    let new = New {
        arrived,
        written: None,
        waiting: &[],
    };
    refold_items_tx(tx, registry, chat, items, local_author, new, changes)
}

/// Persisted per-chat rebuild run state (`core-tables.md` T1 + PINNED 14:50).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatRunState {
    pub version: u32,
    pub cap: i64,
    pub next: Option<i64>,
    pub done_rows: u64,
    pub total_rows: u64,
}

/// Result of one chunked rebuild step (`core-tables.md` T1 RUN, `C12`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RebuildChunkOutcome {
    AlreadyDone,
    Page {
        has_more: bool,
        /// The first page is not whole yet. Nothing of the walk was done.
        first_page: bool,
        cleanup: Cleanup,
        #[cfg(any(test, feature = "test-support"))]
        work: crate::worker::observe::Work,
        skipped_bad_entries: usize,
        /// It has added to the table of that name.
        unreadable: bool,
    },
}

/// Start a fresh rebuild run for `aud` at `version` inside an existing transaction (`T1`).
pub(crate) fn start_chat_rebuild_tx(
    tx: &Transaction<'_>,
    aud: AudienceId,
    version: u32,
) -> Result<ChatRunState> {
    let ab = aud.as_bytes().as_slice();
    refold::abandon(tx, aud)?;
    tx.execute("DELETE FROM unreadable WHERE chat=?1", [ab])?;
    let cap: i64 = tx.query_row(
        "SELECT COALESCE(MAX(nr), 0) FROM entries WHERE chat=(SELECT short FROM names WHERE id=?1) AND nr >= 1",
        params![ab],
        |r| r.get(0),
    )?;
    let _ = tx.execute(
        "INSERT INTO chats(chat, version, cap, next, done_rows, total_rows, generation)
         VALUES (?1, ?2, ?3, 1, 0, 0, 1)
         ON CONFLICT(chat) DO UPDATE SET
             version = excluded.version,
             generation = chats.generation + 1,
             folding = 0, held = 0, retired = 0,
             sweeping = 0,
             cap = excluded.cap,
             next = 1,
             done_rows = 0,
             total_rows = 2 * chats.entry_rows",
        params![ab, i64::from(version), cap],
    )?;
    chat_run_state_conn(tx, aud)?.ok_or_else(|| anyhow::anyhow!("missing new rebuild run"))
}

pub(crate) fn chat_run_state_conn(
    conn: &Connection,
    aud: AudienceId,
) -> Result<Option<ChatRunState>> {
    Ok(conn
        .query_row(
            "SELECT version, cap, next, done_rows, total_rows FROM chats WHERE chat = ?1",
            params![aud.as_bytes().as_slice()],
            |r| {
                Ok(ChatRunState {
                    version: r.get(0)?,
                    cap: r.get(1)?,
                    next: r.get(2)?,
                    done_rows: crate::schema::read_u64(r, 3)?,
                    total_rows: crate::schema::read_u64(r, 4)?,
                })
            },
        )
        .optional()?)
}

/// Store-level damage list: every `entries` row whose chat has no id of 32 bytes, or `nr < 1` (`T3`).
pub(crate) const DAMAGE_ROWS: &str =
    "SELECT (SELECT id FROM names WHERE short=e.chat) AS chat, nr, (SELECT id FROM names WHERE short=device), event
     FROM entries e WHERE e.chat IN (SELECT short FROM names WHERE length(id) != 32) OR nr < 1";

pub(crate) fn store_damage_rows_conn(conn: &Connection) -> Result<Vec<StoreDamageRow>> {
    let mut stmt = conn.prepare(DAMAGE_ROWS)?;
    let mut rows = stmt
        .query_map([], damage_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.sort_by(|a, b| (a.nr, &a.chat_raw).cmp(&(b.nr, &b.chat_raw)));
    Ok(rows)
}

pub(crate) fn damage_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoreDamageRow> {
    let chat_raw: Vec<u8> = r.get(0)?;
    let nr: i64 = r.get(1)?;
    let reason = if chat_raw.len() != 32 {
        format!("invalid chat id length {}", chat_raw.len())
    } else {
        format!("invalid nr {nr}")
    };
    Ok(StoreDamageRow {
        chat_raw,
        nr,
        device_raw: r.get(2)?,
        event_raw: r.get(3)?,
        reason,
    })
}

/// Process ONE arrival-order chunk of at most `chunk_size` entries (`nr <= chats.cap`) for `aud`,
/// or as much of the `first_page` as long as that has rows of an older run.
#[allow(
    clippy::too_many_arguments,
    reason = "single chunk execution transaction"
)]
pub(crate) fn rebuild_chat_chunk_conn(
    conn: &mut Connection,
    wakes: &mut Wakes,
    registry: &FeatureRegistry,
    local_author: Option<AuthorId>,
    aud: AudienceId,
    version: u32,
    chunk_size: usize,
    first_page: bool,
    fault: &mut crate::fault::Commit,
    partial: &mut Option<Partial>,
) -> Result<RebuildChunkOutcome> {
    let aud_b = aud.as_bytes().as_slice();
    #[cfg(any(test, feature = "test-support"))]
    let start = std::time::Instant::now();
    let tx = conn.transaction()?;
    if !crate::changes::is_readable(&tx, aud)? {
        return Ok(RebuildChunkOutcome::AlreadyDone);
    }
    let Some((cap_nr, Some(start_next), generation, folding, sweeping)) = tx
        .query_row(
            "SELECT cap, next, generation, folding, sweeping
             FROM chats WHERE chat = ?1 AND version = ?2",
            params![aud_b, version],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(RebuildChunkOutcome::AlreadyDone);
    };

    let eff_chunk = chunk_size.max(1);
    let keys = if first_page {
        refold::first_page(&tx, registry, aud, generation)?
    } else {
        Vec::new()
    };
    let first_page = !keys.is_empty();
    Partial::keep(partial, &tx, aud, generation, first_page)?;
    let mut turn = Turn {
        chat: aud,
        generation,
        budget: eff_chunk,
        registry,
        local_author,
        first_page,
        visits: EntryVisits::default(),
        bad: 0,
        settled: 0,
    };
    let mut changes = Changes::new(version, registry);
    changes.capture(&tx, aud)?;
    if first_page {
        turn.run_first_page(&tx, &keys, partial, &mut changes)?;
        changes.commit(tx, wakes, fault)?;
        #[cfg(any(test, feature = "test-support"))]
        let work = crate::worker::observe::Work::new(turn.visits, start)?;
        return Ok(RebuildChunkOutcome::Page {
            has_more: true,
            first_page,
            cleanup: Cleanup::default(),
            #[cfg(any(test, feature = "test-support"))]
            work,
            skipped_bad_entries: turn.bad,
            unreadable: false,
        });
    }
    let start_nr = start_next.max(1);
    // Only a short page proves exhaustion. An exact multiple ends with an empty turn.
    let mut page = if sweeping || folding {
        Vec::new()
    } else {
        let mut stmt = tx.prepare(concat!(
            "SELECT e.device, e.event, e.feature, e.item, e.mark, e.nr, e.author, e.stamp,
                    r.unavailable, r.hour, e.record, e.count, e.number,",
            original::content_columns!(),
            " FROM entries e LEFT JOIN sync_records r ON r.record_no=e.record
             WHERE e.chat=?1 AND e.nr >= ?2 AND e.nr <= ?3
             ORDER BY e.nr ASC LIMIT ?4"
        ))?;
        stmt.query_map(
            params![
                names::find(&tx, aud_b)?,
                start_nr,
                cap_nr,
                i64::try_from(eff_chunk)?
            ],
            |r| {
                let unavailable: Option<bool> = r.get(8)?;
                let payload = original::content(&tx, r, 13)?;
                let intact: Option<bool> = r.get(13)?;
                let (device, event) = (names::id(&tx, r.get(0)?)?, r.get::<_, Vec<u8>>(1)?);
                let own = [device.as_slice(), &event].concat();
                Ok((
                    device,
                    event,
                    r.get::<_, u32>(2)?,
                    ordinary::key(&tx, r.get(3)?, &own)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    names::id(&tx, r.get(6)?)?,
                    r.get::<_, Option<i64>>(7)?,
                    payload,
                    r.get::<_, Option<i64>>(9)?.zip(unavailable),
                    r.get::<_, Option<i64>>(10)?,
                    r.get::<_, Option<i64>>(11)?,
                    r.get::<_, Option<names::ItemNo>>(3)?.is_none(),
                    r.get::<_, Option<i64>>(12)?,
                    intact == Some(true),
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    // This version may be able to show it. Then many entries come in its place,
    // so the turn ends with it.
    let last = page.iter().position(|row| crate::page::is_whole(row.13));
    if let Some(last) = last {
        page.truncate(last + 1);
    }
    let rows_scanned = page.len();
    let mut visits = EntryVisits {
        arrivals: u64::try_from(rows_scanned)?,
        ..Default::default()
    };
    let last_orig_nr = page.last().map_or(start_nr - 1, |row| row.5);
    let mut touched = Touched::default();
    // The materialized page can still contain a mark that a preceding MOVE
    // reactivated. It earns its original credit but no longer has a rank.
    let mut reactivated = std::collections::BTreeSet::new();
    let mut skipped_bad_entries = 0usize;
    let mut unreadable = false;
    // An older version could save an entry without knowing its count.
    let mut counts = std::collections::BTreeMap::new();

    let mut ranks = RankWriter::new(&tx, registry);
    let mut stmts = FoldStmts::new(&tx, aud, i64::MAX)?;
    for row in &page {
        let (
            dev_b,
            ev_b,
            feat_tag,
            item_key,
            mark_raw,
            nr,
            author_cbor,
            stored_stamp,
            payload,
            accepted,
            record,
            stored_count,
            alone,
            number,
            unmarked,
        ) = row;
        let payload = payload.as_deref();
        if payload.is_none() && *mark_raw == 0 && *unmarked {
            // The walk cannot tell a lost key from a damaged record. The owner
            // of the store looks at it, also after a stop right here.
            tx.prepare("INSERT OR IGNORE INTO unreadable(record,chat) VALUES(?1,?2)")?
                .execute(params![record, aud_b])?;
            unreadable = true;
        }
        if payload.is_none()
            && *mark_raw == 0
            && let (Ok(device), Ok(event)) =
                (dev_b.as_slice().try_into(), ev_b.as_slice().try_into())
        {
            let (device, event) = (DeviceId::from_bytes(device), EventId::from_bytes(event));
            let report = crate::tx::envelope_damage(aud, device, event, *nr);
            changes.damage.push(report);
            // It keeps its item and its number until a good copy is back.
            if item_key.is_empty() {
                let place = stored_stamp.unwrap_or_default();
                let why = NotShown::Damaged;
                upsert_damage_row_tx(&tx, aud, *feat_tag, *nr, place, why, payload_reason(why))?;
                skipped_bad_entries += 1;
            } else {
                ranks.unreadable(aud, *nr, *feat_tag, item_key)?;
                touched.note(*feat_tag, item_key.clone(), *nr, true);
            }
            continue;
        }
        let payload = payload.unwrap_or_default();
        if crate::page::is_whole(*number)
            && let (Some(record), Ok(author)) = (*record, lalia_proto::wire::decode(author_cbor))
            && let Some(versions) = crate::page::again(&tx, registry, aud, author, record)?
        {
            show_page(
                &tx,
                wakes,
                registry,
                local_author,
                aud,
                &versions,
                &mut changes,
                &mut ranks,
            )?;
            continue;
        }
        let label = FeatureLabel::from_tag(*feat_tag);
        let transfer = accepted
            .filter(|_| *mark_raw == 0)
            .map(|(hour, unavailable)| {
                let mut hour = lalia_proto::sync::Hour::new(hour)
                    .ok_or_else(|| anyhow::anyhow!("invalid saved hour"))?;
                if number.is_some() {
                    hour = crate::page::saved_hour(registry, ev_b, payload, hour);
                }
                anyhow::Ok((hour, unavailable))
            })
            .transpose()?;
        match classify_raw_row(
            registry,
            label,
            dev_b,
            ev_b,
            *mark_raw,
            *nr,
            author_cbor,
            *stored_stamp,
            payload,
            transfer,
        )? {
            ClassifiedRow::Damaged { nr, place, reason } => {
                skipped_bad_entries += 1;
                let why = NotShown::Damaged;
                upsert_damage_row_tx(&tx, aud, *feat_tag, nr, place, why, &reason)?;
                if *alone {
                    // Its notice stands for it, so no list has it as a message.
                    let chat = names::number(&tx, aud_b)?;
                    ordinary::set_item(&tx, chat, nr, Some(names::item(&tx, item_key)?))?;
                }
            }
            ClassifiedRow::Mark => {
                if !item_key.is_empty() && !reactivated.contains(nr) {
                    ranks.mark(aud, *nr, *feat_tag, item_key)?;
                }
            }
            ClassifiedRow::Live {
                device,
                event_id,
                author,
                destination,
                nr,
            } => {
                let entry = default_item_key(device, event_id);
                let count = registry.count(label, &entry, payload);
                if let Some(count) = count {
                    let last = counts.entry(device).or_insert(count);
                    *last = count.max(*last);
                }
                let count = count.filter(|_| Some(author) != local_author);
                let now = ordinary::count(count, *stored_stamp);
                if now != *stored_count {
                    tx.prepare("UPDATE entries SET count=?3 WHERE chat=?1 AND nr=?2")?
                        .execute(params![names::find(&tx, aud_b)?, nr, now])?;
                }
                let entry = Entry {
                    chat: aud,
                    device,
                    event: event_id,
                    feature: *feat_tag,
                    record: *record,
                    number: *number,
                    author: author_cbor,
                    count,
                };
                if matches!(
                    destination.not_shown,
                    Some(NotShown::Damaged | NotShown::Failed)
                ) {
                    skipped_bad_entries += 1;
                }
                if destination.item != *item_key {
                    let (new_nr, prior) = entry.save(
                        &tx,
                        &mut changes,
                        Write::Rebuild {
                            item: item_key,
                            nr,
                            page_end: last_orig_nr,
                        },
                        destination,
                        &mut touched,
                        &mut ranks,
                    )?;
                    if let Some(old_nr) = prior {
                        visits.probes += 1;
                        reactivated.insert(old_nr);
                    } else if item_key.is_empty() {
                        crate::files::found_message(&tx, aud, device, new_nr)?;
                    }
                    continue;
                } else if let Some(why) = destination.not_shown {
                    let place = destination.stamp.unwrap_or_default();
                    let reason = payload_reason(why);
                    upsert_damage_row_tx(&tx, aud, *feat_tag, nr, place, why, reason)?;
                } else {
                    ranks.live(&entry, nr, &destination)?;
                    if *alone
                        && let Some((entry, shown)) =
                            ordinary::unchanged(&tx, registry, aud, label, nr, local_author)?
                    {
                        // Its two credits are earned here, so nothing is noted.
                        let folded = (Some(shown), Some(&entry));
                        stmts.upsert(&tx, aud, label, item_key, folded, &mut changes)?;
                        continue;
                    }
                }
            }
        }
        if !item_key.is_empty() {
            touched.note(*feat_tag, item_key.clone(), *nr, true);
        }
    }

    drop(ranks);
    drop(stmts);
    for (device, count) in counts {
        crate::summary::used_count(&tx, aud, device, count)?;
    }
    turn.visits = visits;
    turn.bad = skipped_bad_entries;
    let mut held = 0;
    let full = rows_scanned == eff_chunk || last.is_some();
    let finished = if sweeping {
        true
    } else if folding {
        turn.run(&tx, partial, &mut changes)?
    } else {
        held = touched.save(&tx, aud, generation, rows_scanned)?;
        !full && !refold::pending(&tx, aud, generation)?
    };
    let (cleanup, more_cleanup) = refold::collect(
        &tx,
        aud,
        generation,
        eff_chunk,
        finished,
        sweeping,
        &mut changes,
    )?;
    let sweep = finished && more_cleanup;
    let has_more = !finished || sweep;
    let next = has_more.then(|| if full { last_orig_nr + 1 } else { cap_nr + 1 });
    // Each crossed membership earns two credits in total. Hold back its
    // projection credit until the key settles or a live write retires it.
    let delta = held - turn.settled;
    tx.execute(
        "UPDATE chats SET next=?2, folding=?3, sweeping=?4, retired=0,
         done_rows=done_rows+?5-?6+retired, held=held+?6-retired WHERE chat=?1",
        params![
            aud_b,
            next,
            !full && !finished,
            sweep,
            2 * i64::try_from(rows_scanned)?,
            delta
        ],
    )?;
    changes.commit(tx, wakes, fault)?;
    #[cfg(any(test, feature = "test-support"))]
    let work = crate::worker::observe::Work::new(turn.visits, start)?;
    #[cfg(any(test, feature = "test-support"))]
    wakes.global.wal.turn(aud, work.write_lock_us);
    Ok(RebuildChunkOutcome::Page {
        has_more,
        first_page,
        cleanup,
        #[cfg(any(test, feature = "test-support"))]
        work,
        skipped_bad_entries: turn.bad,
        unreadable,
    })
}
