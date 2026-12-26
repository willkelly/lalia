//! Single arrival-order chunked rebuild worker (`core-tables.md` T1, `S2h/i/j`, `S3`, `S4`, `S5`).
//!
//! - ONE `chat_summary` helper returning `(ChatStatus, Summary)` (no swallowed errors).
//! - ONE backoff map (`backoff_ms`, 1 s doubling to 60 s, cleared on chunk success/finish/restart).
//! - Catches BOTH store errors AND panicking feature folds (`catch_unwind`) -> transitions chat
//!   to `STALLED` and keeps serving sibling chats (worker never exits).
//! - Pinned order (T1b): the first pages of the chats on a screen, the person's own chat, the
//!   rest of the chats on a screen, then fair round-robin 1 chunk/turn.

#[cfg(any(test, feature = "test-support"))]
pub(crate) mod observe;

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};

use anyhow::Result;
use lalia_contract::{ChatStatus, CommandRefusal, WindowCursor};
use lalia_proto::ids::{AudienceId, DeviceId};

use crate::rebuild::RebuildChunkOutcome;
use crate::refold::Partial;
use crate::store::CoreStore;

/// Initial retry backoff for a stalled rebuild chunk (`core-tables.md` PINNED 14:50: 1 s).
pub const REBUILD_BACKOFF_INITIAL_MS: u64 = 1_000;
/// Maximum retry backoff for a stalled rebuild chunk (`core-tables.md` PINNED 14:50: 60 s).
pub const REBUILD_BACKOFF_MAX_MS: u64 = 60_000;

/// In-RAM stalled rebuild metadata (`core-tables.md` T1).
/// Progress `(next_nr, done, total)` lives in ONE home only (`chats` table) and is always read
/// live in `chat_status`, never frozen in RAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalledRun {
    pub version: u32,
    pub run: u64,
    /// On the clock that `step_once` is given.
    pub due_ms: u64,
    pub error: String,
}

/// Outcome of one `RebuildWorker::step_once` execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepWorkerOutcome {
    Idle,
    Progressed {
        chat: AudienceId,
        skipped_bad_entries: usize,
    },
    Finished {
        chat: AudienceId,
        skipped_bad_entries: usize,
    },
    Stalled {
        chat: AudienceId,
        error: String,
    },
    AlreadyDone {
        chat: AudienceId,
    },
}

/// Single-threaded state machine for the one chunked rebuild worker (`T1`).
#[derive(Default)]
pub struct RebuildWorker {
    run_seq: u64,
    partial: BTreeMap<AudienceId, Partial>,
    queue: VecDeque<(AudienceId, u32, u64)>,
    stalled: BTreeMap<AudienceId, StalledRun>,
    backoff_ms: BTreeMap<AudienceId, u64>,
    priority: Vec<AudienceId>,
    /// Each chat on a screen, and whether its first page is still to be prepared.
    first_pages: BTreeMap<AudienceId, bool>,
    /// False only if `CoreStore::next_unreadable` has nothing.
    pub unreadable: bool,
    #[cfg(any(test, feature = "test-support"))]
    observed: observe::Counters,
}

impl RebuildWorker {
    /// Initialize from persisted pending rebuilds on store open (`T1` open-app row).
    pub fn from_store(store: &CoreStore) -> Result<Self> {
        let mut w = Self {
            unreadable: store.next_unreadable(0)?.is_some(),
            ..Self::default()
        };
        w.on_access_change(store, store.pending_rebuild_chats()?)?;
        Ok(w)
    }

    fn next_run_id(&mut self) -> u64 {
        self.run_seq = self.run_seq.saturating_add(1);
        self.run_seq
    }

    fn enqueue(&mut self, aud: AudienceId, ver: u32, run: u64) {
        self.queue.retain(|&(a, _, _)| a != aud);
        self.queue.push_back((aud, ver, run));
        #[cfg(any(test, feature = "test-support"))]
        self.record_queued();
    }

    fn enqueue_new(&mut self, aud: AudienceId, ver: u32) {
        let run = self.next_run_id();
        if let Some(left) = self.first_pages.get_mut(&aud) {
            *left = true;
        }
        self.enqueue(aud, ver, run);
    }

    fn next_job(&self, personal: Option<AudienceId>) -> usize {
        let place = |chat| self.queue.iter().position(|&(a, _, _)| a == chat);
        let first = |chat| self.first_pages.get(chat) == Some(&true);
        let first_pages = self.priority.iter().filter(|&chat| first(chat));
        // Without the person's own chat no count and no choice of what to
        // announce is known, and it is small.
        first_pages
            .copied()
            .chain(personal)
            .chain(self.priority.iter().copied())
            .find_map(place)
            .unwrap_or(0)
    }

    pub fn next_due_ms(&self) -> Option<u64> {
        self.stalled.values().map(|s| s.due_ms).min()
    }

    pub fn stalled_chats(&self) -> impl Iterator<Item = AudienceId> + '_ {
        self.stalled.keys().copied()
    }

    pub fn stalled_error(&self, aud: AudienceId) -> Option<String> {
        self.stalled.get(&aud).map(|s| s.error.clone())
    }

    /// The chats that run before all others, in this order (`core-tables.md`, T1b).
    pub fn set_priority(&mut self, chats: Vec<AudienceId>) {
        self.priority = chats;
    }

    /// The chats on a screen, the one opened last first. Their newest pages
    /// come before the rest of any chat.
    pub fn show(&mut self, chats: Vec<AudienceId>) {
        let left = |&chat| (chat, self.first_pages.get(&chat) != Some(&false));
        self.first_pages = chats.iter().map(left).collect();
        self.set_priority(chats);
    }

    /// `CoreStore::seen` for a chat that a member can have on a screen.
    pub fn read_marks(
        &self,
        store: &CoreStore,
        chat: AudienceId,
        end: &WindowCursor,
        arrival: i64,
    ) -> Result<Vec<(DeviceId, i64)>, CommandRefusal<Infallible>> {
        let failed = |e: anyhow::Error| crate::tx::refused(&e);
        match self.chat_status(store, chat).map_err(failed)? {
            ChatStatus::Ready { .. } => {}
            ChatStatus::Denied => return Err(CommandRefusal::NoAccess),
            ChatStatus::Preparing { done, total, .. } | ChatStatus::Stalled { done, total, .. } => {
                return Err(CommandRefusal::NotOpenYet { done, total });
            }
        }
        store.seen(chat, end, arrival).map_err(failed)
    }

    pub fn chat_summary(
        &self,
        store: &CoreStore,
        aud: AudienceId,
    ) -> Result<(ChatStatus, crate::Summary)> {
        let status = self.chat_status(store, aud)?;
        let summary = crate::Summary::read(
            &store.conn,
            &store.registry,
            aud,
            &status,
            store.unread_limit,
        )?;
        Ok((status, summary))
    }

    pub fn chat_status(&self, store: &CoreStore, aud: AudienceId) -> Result<ChatStatus> {
        crate::changes::chat_status(
            &store.conn,
            aud,
            store.view_version(),
            self.stalled.get(&aud),
        )
    }

    /// Start a new rebuild run `(version, run)` for `aud` (`T1`).
    pub fn on_start_rebuild(
        &mut self,
        store: &CoreStore,
        aud: AudienceId,
        version: u32,
    ) -> Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        let _work = store.meter.resume(aud);
        let readable = store.is_readable(aud)?;
        self.partial.remove(&aud);
        let _ = self.stalled.remove(&aud);
        let _ = self.backoff_ms.remove(&aud);
        if readable {
            self.enqueue_new(aud, version);
        } else {
            let _ = self.next_run_id();
            self.queue.retain(|&(a, _, _)| a != aud);
        }
        Ok(())
    }

    fn cancel(&mut self, aud: AudienceId) -> bool {
        self.partial.remove(&aud);
        let queued = self.queue.len();
        self.queue.retain(|&(a, _, _)| a != aud);
        let stalled = self.stalled.remove(&aud);
        let backoff = self.backoff_ms.remove(&aud);
        let had_work = queued != self.queue.len() || stalled.is_some() || backoff.is_some();
        if had_work {
            let _ = self.next_run_id();
        }
        had_work
    }

    /// Reconcile worker queue/timers after an access change (`T1` ACCESS axis).
    /// Returns audiences that were cancelled (`DENIED`) or re-enqueued (`READABLE`).
    pub fn on_access_change(
        &mut self,
        store: &CoreStore,
        audiences: impl IntoIterator<Item = AudienceId>,
    ) -> Result<(Vec<AudienceId>, bool)> {
        let mut changed = Vec::new();
        let mut need_notify = false;
        for aud in audiences {
            #[cfg(any(test, feature = "test-support"))]
            let _work = store.meter.resume(aud);
            if !store.is_readable(aud)? {
                if self.cancel(aud) {
                    changed.push(aud);
                }
            } else if !self.queue.iter().any(|&(a, _, _)| a == aud)
                && !self.stalled.contains_key(&aud)
                && let Some(rs) = store.chat_run_state(aud)?
                && rs.next.is_some()
            {
                self.enqueue_new(aud, rs.version);
                changed.push(aud);
                need_notify = true;
            }
        }
        Ok((changed, need_notify))
    }

    /// Promote every stalled chat whose `due_ms <= now_ms` back to `PREPARING` (`T1`).
    /// Returns the chats that transitioned to PREPARING in this turn.
    fn promote_due_stalled(&mut self, now_ms: u64) -> Vec<AudienceId> {
        let due: Vec<_> = self
            .stalled
            .extract_if(.., |_, st| st.due_ms <= now_ms)
            .collect();
        let mut woken = Vec::new();
        for (aud, st) in due {
            self.enqueue(aud, st.version, st.run);
            woken.push(aud);
        }
        woken
    }

    /// Execute at most ONE chunk of the next due readable `PREPARING` chat (`T1`/`S4`/`S5`).
    /// Catches BOTH store errors AND panicking feature folds -> `STALLED` (never panics out!).
    /// Returns `(outcome, promoted_from_stalled)`. Nobody may be able to set
    /// the clock of `now_ms` back, or a stalled chat waits until then.
    pub fn step_once(
        &mut self,
        store: &mut CoreStore,
        now_ms: u64,
    ) -> (StepWorkerOutcome, Vec<AudienceId>) {
        let promoted = self.promote_due_stalled(now_ms);
        store.wakes.worker_transition(promoted.iter().copied());

        // Restart and cancellation remove the prior queued or stalled run.
        // Only this turn owns the job until it finishes, stalls or requeues.
        let index = self.next_job(store.wakes.personal);
        let Some((aud, job_ver, job_run)) = self.queue.remove(index) else {
            return (StepWorkerOutcome::Idle, promoted);
        };

        // Reinstall the accumulator only after a successful commit. A panic
        // or rollback leaves the durable key at the head of its page.
        let mut partial = self.partial.remove(&aud);
        let first = self.first_pages.get(&aud) == Some(&true);
        #[cfg(any(test, feature = "test-support"))]
        let before = store.meter.get(aud).total_vm_steps;
        // S4 (`#354`): catch panics inside feature folds so tx rolls back, chat stalls, and worker
        // continues serving sibling chats without ever dying.
        let chunk_res = match catch_unwind(AssertUnwindSafe(|| {
            store.rebuild_chat_chunk(aud, job_ver, first, &mut partial)
        })) {
            Ok(res) => res,
            Err(payload) => {
                let panic_msg = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "panic inside feature fold".to_owned());
                Err(anyhow::anyhow!("rebuild chunk panicked: {panic_msg}"))
            }
        };

        let outcome = match chunk_res {
            Ok(RebuildChunkOutcome::Page {
                has_more,
                first_page,
                cleanup,
                #[cfg(any(test, feature = "test-support"))]
                work,
                skipped_bad_entries,
                unreadable,
            }) => {
                self.unreadable |= unreadable;
                #[cfg(any(test, feature = "test-support"))]
                self.record_step(store.meter.get(aud).total_vm_steps - before, cleanup, work);
                debug_assert!(
                    cleanup.discarded_candidates
                        + cleanup.obsolete_keys
                        + cleanup.obsolete_ranks
                        + cleanup.stale_items
                        <= store.chunk_size()
                );
                let _ = self.backoff_ms.remove(&aud);
                let _ = self.stalled.remove(&aud);
                if let Some(left) = self.first_pages.get_mut(&aud) {
                    *left = first_page;
                }
                if has_more {
                    if let Some(fold) = partial {
                        self.partial.insert(aud, fold);
                    }
                    self.enqueue(aud, job_ver, job_run);
                    StepWorkerOutcome::Progressed {
                        chat: aud,
                        skipped_bad_entries,
                    }
                } else {
                    StepWorkerOutcome::Finished {
                        chat: aud,
                        skipped_bad_entries,
                    }
                }
            }
            Ok(RebuildChunkOutcome::AlreadyDone) => {
                let _ = self.stalled.remove(&aud);
                let _ = self.backoff_ms.remove(&aud);
                StepWorkerOutcome::AlreadyDone { chat: aud }
            }
            Err(e) => {
                let msg = format!("rebuild chunk {aud:?}: {e}");
                let delay = self
                    .backoff_ms
                    .get(&aud)
                    .map_or(REBUILD_BACKOFF_INITIAL_MS, |&prev| {
                        prev.saturating_mul(2).min(REBUILD_BACKOFF_MAX_MS)
                    });
                let _ = self.backoff_ms.insert(aud, delay);
                let due_ms = now_ms.saturating_add(delay);
                let _ = self.stalled.insert(
                    aud,
                    StalledRun {
                        version: job_ver,
                        run: job_run,
                        due_ms,
                        error: msg.clone(),
                    },
                );
                store.wakes.worker_transition([aud]);
                StepWorkerOutcome::Stalled {
                    chat: aud,
                    error: msg,
                }
            }
        };
        (outcome, promoted)
    }
}
