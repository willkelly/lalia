//! Counters and read-only snapshots of the rebuild worker.
use std::collections::BTreeMap;
use std::time::Instant;

use anyhow::Result;
use lalia_contract::{ChatStatus, UnreadCount};
use lalia_proto::ids::AudienceId;

use super::RebuildWorker;
use crate::refold::{Cleanup, EntryVisits};
use crate::store::CoreStore;

/// Observable per-chat rebuild state reported by `WorkerObservation` (`C10`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatWorkerInfo {
    pub status: ChatStatus,
    pub run: u64,
    pub cap: i64,
    pub next_nr: Option<i64>,
    pub done: u64,
    pub total: u64,
    pub held: u64,
    pub due_ms: Option<u64>,
    pub delay_ms: Option<u64>,
}

/// Observable snapshot of the single rebuild worker (`C3`/`C10`/`C12`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerObservation {
    pub idle: bool,
    pub active_job: Option<(AudienceId, u32, u64)>,
    pub queue: Vec<(AudienceId, u32, u64)>,
    pub next_due_ms: Option<u64>,
    pub queue_high_water: usize,
    pub last_chunk_rows_scanned: usize,
    /// Entries consumed from the current arrival page.
    pub last_chunk_processed_entries: usize,
    pub last_chunk_entry_visits: usize,
    pub total_entry_visits: u64,
    pub last_chunk_visits: EntryVisits,
    pub total_visits: EntryVisits,
    pub last_chunk_obsolete_keys: usize,
    pub last_chunk_obsolete_ranks: usize,
    pub last_chunk_discarded_candidates: usize,
    pub last_chunk_stale_items: usize,
    pub last_chunk_vm_steps: u64,
    pub total_vm_steps: u64,
    pub last_chunk_write_lock_us: u64,
    pub max_chunk_write_lock_us: u64,
    pub chats: BTreeMap<AudienceId, ChatWorkerInfo>,
}

impl WorkerObservation {
    /// Whether the last turn kept the write lock only for its own rows: its
    /// work must not grow with the chat. Code of ours that is slow without
    /// `SQLite` calls does not show here, only in the measured times.
    /// The costliest empty turn measured on upgrade took 396 steps:
    /// check status and read marks before and after, check for pending
    /// keys and stale rows, and mark the chat ready. Keep 400 for that.
    /// Moving edits costs at most 384 fixed steps including page
    /// exhaustion and 957 per edit (rounded up to 960) to leave one
    /// key and give a distinct ordinary message a number and a row.
    /// Answers how much of its limit the turn used, in percent.
    pub fn check_turn_cost(&self) -> u64 {
        let handled = self.last_chunk_entry_visits
            + self.last_chunk_obsolete_keys
            + self.last_chunk_obsolete_ranks
            + self.last_chunk_discarded_candidates
            + self.last_chunk_stale_items;
        let steps = 400 + 960 * handled as u64;
        assert!(
            self.last_chunk_vm_steps <= steps,
            "a turn over {handled} rows took {} steps, more than {steps}",
            self.last_chunk_vm_steps
        );
        self.last_chunk_vm_steps * 100 / steps
    }
}

/// Measured inside one committed chunk.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Work {
    visits: EntryVisits,
    /// Wall-clock time that the SQLite write transaction was held.
    pub(crate) write_lock_us: u64,
}

impl Work {
    pub(crate) fn new(visits: EntryVisits, start: Instant) -> Result<Self> {
        Ok(Self {
            visits,
            write_lock_us: u64::try_from(start.elapsed().as_micros())?,
        })
    }
}

#[derive(Default)]
pub(super) struct Counters {
    queue_high_water: usize,
    turns: u64,
    last: Work,
    cleanup: Cleanup,
    vm_steps: u64,
    total_visits: EntryVisits,
    total_vm_steps: u64,
    max_write_lock_us: u64,
}

impl RebuildWorker {
    pub(super) fn record_queued(&mut self) {
        let seen = &mut self.observed;
        seen.queue_high_water = seen.queue_high_water.max(self.queue.len());
    }

    pub(super) fn record_step(&mut self, vm_steps: u64, cleanup: Cleanup, work: Work) {
        let seen = &mut self.observed;
        seen.turns += 1;
        seen.last = work;
        seen.cleanup = cleanup;
        seen.vm_steps = vm_steps;
        seen.total_visits += work.visits;
        seen.total_vm_steps = seen.total_vm_steps.saturating_add(vm_steps);
        seen.max_write_lock_us = seen.max_write_lock_us.max(work.write_lock_us);
    }

    /// How many turns of work were saved.
    pub fn turns(&self) -> u64 {
        self.observed.turns
    }

    pub fn has_pending(&self) -> bool {
        !self.queue.is_empty()
    }

    pub fn is_stalled(&self, aud: AudienceId) -> bool {
        self.stalled.contains_key(&aud)
    }

    /// ONE authoritative `(ChatStatus, UnreadCount)` reader (`S2h/i`, `S3` no swallowed errors).
    pub fn chat_state(
        &self,
        store: &CoreStore,
        aud: AudienceId,
    ) -> Result<(ChatStatus, UnreadCount)> {
        let (status, summary) = self.chat_summary(store, aud)?;
        Ok((status, summary.unread))
    }

    /// Pure read-only snapshot of the rebuild worker's state (`C3`/`C10`).
    pub fn observation(&self, store: &CoreStore) -> Result<WorkerObservation> {
        let mut runs: BTreeMap<_, _> = store
            .pending_rebuild_chats()?
            .into_iter()
            .map(|a| (a, 0))
            .collect();
        runs.extend(self.queue.iter().map(|&(a, _, run)| (a, run)));
        runs.extend(self.stalled.iter().map(|(&a, st)| (a, st.run)));
        let mut chats = BTreeMap::new();
        for (aud, run) in runs {
            let status = self.chat_status(store, aud)?;
            let rs = store.chat_run_state(aud)?;
            let stalled = self.stalled.get(&aud);
            let _ = chats.insert(
                aud,
                ChatWorkerInfo {
                    status,
                    run,
                    cap: rs.map_or(0, |r| r.cap),
                    next_nr: rs.and_then(|r| r.next),
                    done: rs.map_or(0, |r| r.done_rows),
                    total: rs.map_or(0, |r| r.total_rows),
                    held: crate::refold::held(&store.conn, aud)?,
                    due_ms: stalled.map(|s| s.due_ms),
                    delay_ms: stalled.and_then(|_| self.backoff_ms.get(&aud).copied()),
                },
            );
        }
        let seen = &self.observed;
        // Every visited arrival is one row scanned and processed.
        let rows = usize::try_from(seen.last.visits.arrivals)?;
        Ok(WorkerObservation {
            idle: !self.has_pending(),
            // A step holds the worker exclusively, so no job is active here.
            active_job: None,
            queue: self.queue.iter().copied().collect(),
            next_due_ms: self.next_due_ms(),
            queue_high_water: seen.queue_high_water,
            last_chunk_rows_scanned: rows,
            last_chunk_processed_entries: rows,
            last_chunk_entry_visits: usize::try_from(seen.last.visits.total())?,
            total_entry_visits: seen.total_visits.total(),
            last_chunk_visits: seen.last.visits,
            total_visits: seen.total_visits,
            last_chunk_obsolete_keys: seen.cleanup.obsolete_keys,
            last_chunk_obsolete_ranks: seen.cleanup.obsolete_ranks,
            last_chunk_discarded_candidates: seen.cleanup.discarded_candidates,
            last_chunk_stale_items: seen.cleanup.stale_items,
            last_chunk_vm_steps: seen.vm_steps,
            total_vm_steps: seen.total_vm_steps,
            last_chunk_write_lock_us: seen.last.write_lock_us,
            max_chunk_write_lock_us: seen.max_write_lock_us,
            chats,
        })
    }
}
