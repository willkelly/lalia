//! Typed store-fault injection seam (`structure-gate.md` §2 & §4d, `partb-structure.md` S7).
//!
//! Every fault fails a REAL SQLite transaction right before `tx.commit()` (or via SQLite's real
//! `commit_hook`), exercising real rollback with zero raw SQLite connection exposure.

#[cfg(any(test, feature = "test-support"))]
use rusqlite::hooks::Action;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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
    /// A disk with a little room: abort every commit that adds a sync record,
    /// count it in `refused`, and let the smaller ones pass.
    NoRoomForRecords { refused: Arc<AtomicUsize> },
    /// The database may not grow, so SQLite itself finds the disk full.
    DiskFull,
}

/// Stands in every library that holds the hooks for our tests, so that
/// `tool/hook_check.py` finds it and nobody packs one.
#[cfg(any(test, feature = "test-support"))]
pub const TEST_SUPPORT: &str = "lalia built with the hooks for tests";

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
fn clear_record_hooks(conn: &mut Connection) {
    let conn = conn.raw_mut();
    drop(conn.update_hook(None::<fn(Action, &str, &str, i64)>));
    drop(conn.rollback_hook(None::<fn()>));
}

#[cfg(any(test, feature = "test-support"))]
fn may_have_pages(conn: &Connection, most: u32) {
    let limit = format!("PRAGMA max_page_count={most}");
    let limited = conn.raw().execute_batch(&limit);
    assert!(limited.is_ok(), "{limited:?}");
}

#[cfg(any(test, feature = "test-support"))]
impl FaultState {
    pub(crate) fn install(&mut self, conn: &mut Connection, fault: StoreFault) {
        let notes = matches!(fault, StoreFault::FailNextFileNotes(_));
        match fault {
            StoreFault::None => {
                *self = Self::default();
                drop(conn.raw_mut().commit_hook(None::<fn() -> bool>));
                clear_record_hooks(conn);
                may_have_pages(conn, u32::MAX - 1);
            }
            // SQLite takes the number of pages that are there.
            StoreFault::DiskFull => may_have_pages(conn, 1),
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
            StoreFault::NoRoomForRecords { refused } => {
                let added = Arc::new(AtomicBool::new(false));
                let (row, end) = (added.clone(), added.clone());
                let seen = move |action, _: &str, table: &str, _| {
                    if action == Action::SQLITE_INSERT && table == "sync_records" {
                        row.store(true, Ordering::SeqCst);
                    }
                };
                drop(conn.raw_mut().update_hook(Some(seen)));
                let ended = move || end.store(false, Ordering::SeqCst);
                drop(conn.raw_mut().rollback_hook(Some(ended)));
                drop(conn.raw_mut().commit_hook(Some(move || {
                    let full = added.swap(false, Ordering::SeqCst);
                    refused.fetch_add(usize::from(full), Ordering::SeqCst);
                    full
                })));
            }
            StoreFault::CommitHook { fail_at, counter } => {
                clear_record_hooks(conn);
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

/// A single failed lookup on one connection, while making an original.
#[derive(Default)]
pub(crate) struct NameRead {
    #[cfg(test)]
    pub(crate) fail: std::cell::Cell<Option<crate::names::Short>>,
}

impl NameRead {
    pub(crate) fn check(&self, _name: crate::names::Short) -> rusqlite::Result<()> {
        #[cfg(test)]
        if self.fail.get() == Some(_name) {
            self.fail.set(None);
            let code = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR_READ);
            return Err(rusqlite::Error::SqliteFailure(code, None));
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
