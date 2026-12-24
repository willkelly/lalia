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
use crate::refold::{self, Cleanup, EntryVisits, Partial, Touched, Turn};
use crate::registry::FeatureRegistry;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RebuildChunkOutcome {
    AlreadyDone,
    Page {
        has_more: bool,
        cleanup: Cleanup,
        #[cfg(any(test, feature = "test-support"))]
        work: crate::worker::observe::Work,
        skipped_bad_entries: usize,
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
    let cap: i64 = tx.query_row(
        "SELECT COALESCE(MAX(nr), 0) FROM entries WHERE chat = ?1 AND nr >= 1",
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

/// Store-level damage list: every `entries` row with untrusted `chat.len() != 32` or `nr < 1` (`T3`).
pub(crate) const DAMAGE_ROWS: &str =
    "SELECT chat, nr, device, event FROM entries WHERE length(chat) != 32 OR nr < 1";

pub(crate) fn store_damage_rows_conn(conn: &Connection) -> Result<Vec<StoreDamageRow>> {
    let mut stmt = conn
        .raw()
        .prepare(&format!("{DAMAGE_ROWS} ORDER BY nr,chat"))?;
    let rows = stmt
        .query_map([], damage_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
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

/// Process ONE arrival-order chunk of at most `chunk_size` entries (`nr <= chats.cap`) for `aud`.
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
    let start_nr = start_next.max(1);
    // Only a short page proves exhaustion. An exact multiple ends with an empty turn.
    let page = if sweeping || folding {
        Vec::new()
    } else {
        let mut stmt = tx.prepare(
            "SELECT device, event, feature, item, mark, nr, author, stamp, received, payload,
                    EXISTS(SELECT 1 FROM accepted_entries a WHERE a.audience_id=e.chat
                       AND a.author_device=e.device AND a.event_id=e.event AND length(a.envelope_cbor)>0)
             FROM entries e WHERE chat = ?1 AND nr >= ?2 AND nr <= ?3
             ORDER BY nr ASC LIMIT ?4",
        )?;
        stmt.query_map(
            params![aud_b, start_nr, cap_nr, i64::try_from(eff_chunk)?],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Vec<u8>>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, Vec<u8>>(9)?,
                    r.get::<_, bool>(10)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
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
    // An older version could save an entry without knowing its count.
    let mut counts = std::collections::BTreeMap::new();

    let mut changes = Changes::new(version);
    changes.capture(&tx, aud)?;
    let mut ranks = RankWriter::new(&tx, registry);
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
            received_ms,
            payload,
            has_envelope,
        ) = row;
        if !has_envelope
            && *mark_raw == 0
            && let (Ok(device), Ok(event)) =
                (dev_b.as_slice().try_into(), ev_b.as_slice().try_into())
        {
            changes.damage.push(crate::tx::envelope_damage(
                aud,
                DeviceId::from_bytes(device),
                EventId::from_bytes(event),
                *nr,
            ));
        }
        let label = FeatureLabel::from_tag(*feat_tag);
        let transfer = if *mark_raw == 0 && *has_envelope {
            let (hour, unavailable) = tx.query_row(
                "SELECT hour,unavailable FROM accepted_entries WHERE audience_id=? AND author_device=? AND event_id=?",
                params![aud_b,dev_b,ev_b], |r| Ok((r.get(0)?,r.get(1)?)))?;
            Some((
                lalia_proto::sync::Hour::new(hour)
                    .ok_or_else(|| anyhow::anyhow!("invalid saved hour"))?,
                unavailable,
            ))
        } else {
            None
        };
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
            }
            ClassifiedRow::Mark => {
                if !item_key.is_empty() && !reactivated.contains(nr) {
                    ranks.mark(aud, *nr, *feat_tag, item_key)?;
                }
            }
            ClassifiedRow::Live {
                device,
                event_id,
                destination,
                nr,
                ..
            } => {
                let entry = default_item_key(device, event_id);
                if let Some(count) = registry.count(label, &entry, payload) {
                    let last = counts.entry(device).or_insert(count);
                    *last = count.max(*last);
                }
                let entry = Entry {
                    chat: aud,
                    device,
                    event: event_id,
                    feature: *feat_tag,
                    author: author_cbor,
                    received: *received_ms,
                    payload,
                };
                if destination.damaged.is_some() {
                    skipped_bad_entries += 1;
                }
                if destination.item != *item_key {
                    let (_, prior) = entry.save(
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
                    }
                    continue;
                } else if let Some(why) = destination.damaged {
                    let place = destination.stamp.unwrap_or_default();
                    let reason = payload_reason(why);
                    upsert_damage_row_tx(&tx, aud, *feat_tag, nr, place, why, reason)?;
                } else {
                    ranks.live(&entry, nr, &destination)?;
                }
            }
        }
        if !item_key.is_empty() {
            touched.note(*feat_tag, item_key.clone(), *nr, true);
        }
    }

    drop(ranks);
    for (device, count) in counts {
        crate::summary::used_count(&tx, aud, device, count)?;
    }
    let mut turn = Turn {
        chat: aud,
        generation,
        budget: eff_chunk,
        registry,
        local_author,
        visits,
        bad: skipped_bad_entries,
        settled: 0,
    };
    let mut held = 0;
    let full = rows_scanned == eff_chunk;
    let finished = if sweeping {
        true
    } else if folding {
        // After a rollback the last committed TEMP rows may still exist, but
        // the reducer has been discarded. Fence them before restarting.
        if partial.is_none() {
            refold::abandon(&tx, aud)?;
        }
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
        cleanup,
        #[cfg(any(test, feature = "test-support"))]
        work,
        skipped_bad_entries: turn.bad,
    })
}
