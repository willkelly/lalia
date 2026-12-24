//! Typed store-fault injection seam (`structure-gate.md` §2 & §4d, `partb-structure.md` S7).
//!
//! Every fault fails a REAL SQLite transaction right before `tx.commit()` (or via SQLite's real
//! `commit_hook`), exercising real rollback with zero raw SQLite connection exposure.

#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(any(test, feature = "test-support"))]
use crate::db::Connection;

#[cfg(any(test, feature = "test-support"))]
use crate::store::CoreStore;

/// Typed store fault installed on `CoreStore` under `cfg(any(test, feature = "test-support"))`.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone)]
pub enum StoreFault {
    /// Clear any active fault and commit hook.
    None,
    /// Fail the next `rebuild_chat_chunk` inside its real SQLite transaction right before commit
    /// (fires on BOTH normal and empty-finish paths).
    FailNextRebuildChunk(String),
    /// Fail the next `commit_tx_plan` or `execute_command_tx` inside its real SQLite transaction
    /// right before commit.
    FailNextCommit(String),
    /// Fail the transaction that would note the next file as complete, and the
    /// note about its pieces after it: what an app leaves that ends there.
    FailNextFile(String),
    /// The same, but the note before it is refused too.
    FailNextFileNotes(String),
    /// Install SQLite's real `commit_hook`: counts every commit in `counter` and aborts (rolls back)
    /// any commit whose 0-based sequence index is `>= fail_at` (when `Some`).
    CommitHook {
        fail_at: Option<usize>,
        counter: Arc<AtomicUsize>,
    },
}

/// Stands in every library that holds the hooks for our tests, so that
/// `tool/desktop-pack.py` refuses to pack it.
#[cfg(any(test, feature = "test-support"))]
const TEST_SUPPORT: &str = "lalia built with the hooks for tests";

#[derive(Default)]
pub(crate) struct FaultState {
    pub(crate) chunk: Commit,
    pub(crate) plan: Commit,
    pub(crate) file: Commit,
    pub(crate) reached: Commit,
    /// Also refuse the notes before `file` fails.
    pub(crate) notes: bool,
}

#[cfg(any(test, feature = "test-support"))]
impl FaultState {
    pub(crate) fn install(&mut self, conn: &mut Connection, fault: StoreFault) {
        let notes = matches!(fault, StoreFault::FailNextFileNotes(_));
        match fault {
            StoreFault::None => {
                *self = Self::default();
                drop(conn.raw_mut().commit_hook(None::<fn() -> bool>));
            }
            StoreFault::FailNextRebuildChunk(msg) => {
                self.chunk.failure = Some(msg);
            }
            StoreFault::FailNextCommit(msg) => {
                self.plan.failure = Some(msg);
            }
            StoreFault::FailNextFile(msg) | StoreFault::FailNextFileNotes(msg) => {
                self.notes = notes;
                self.reached.failure = Some(msg.clone());
                self.file.failure = Some(msg);
            }
            StoreFault::CommitHook { fail_at, counter } => {
                drop(conn.raw_mut().commit_hook(Some(move || {
                    let idx = counter.fetch_add(1, Ordering::SeqCst);
                    fail_at.is_some_and(|limit| idx >= limit)
                })));
            }
        }
    }
}

/// Only a transaction reaching the commit boundary can consume a fault.
#[derive(Clone, Default)]
pub(crate) struct Commit {
    #[cfg(any(test, feature = "test-support"))]
    failure: Option<String>,
}

impl Commit {
    /// A fault is installed and has not fired.
    pub(crate) fn waits(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        return self.failure.is_some();
        #[cfg(not(any(test, feature = "test-support")))]
        false
    }

    pub(crate) fn check(&mut self) -> anyhow::Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(reason) = std::hint::black_box((TEST_SUPPORT, self.failure.take())).1 {
            anyhow::bail!(reason);
        }
        Ok(())
    }
}

#[cfg(any(test, feature = "test-support"))]
impl CoreStore {
    /// Install a typed `StoreFault` (fails real SQLite transactions, never skips them).
    pub fn set_fault(&mut self, fault: StoreFault) {
        self.fault.install(&mut self.conn, fault);
    }
}
