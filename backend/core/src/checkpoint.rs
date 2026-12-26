//! Backfill on the writer between transactions so the next write can restart the WAL.
use std::sync::Arc;

use anyhow::{Result, ensure};
use rusqlite::{Connection, MAIN_DB, hooks::Wal, wal::CheckpointMode};

use crate::changes::Global;

/// Trigger a checkpoint after this many WAL frames await backfill.
pub const CHECKPOINT_PAGES: i32 = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MaintenanceProblem {
    Checkpoint(String),
}

impl std::fmt::Display for MaintenanceProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Checkpoint(error) => write!(f, "WAL checkpoint failed: {error}"),
        }
    }
}

pub(crate) fn install(writer: &mut Connection, global: Arc<Global>) -> Result<()> {
    writer.wal_hook(Some(move |wal: &mut Wal, pages| {
        #[cfg(any(test, feature = "test-support"))]
        let mut sample = crate::observe::WalCommit::default();
        // The hook counts all frames, including those already backfilled.
        if pages >= CHECKPOINT_PAGES {
            match counts(wal.checkpoint_v2(CheckpointMode::NOOP)) {
                Ok((log, done)) if log - done < CHECKPOINT_PAGES => {}
                Ok(_) => {
                    #[cfg(any(test, feature = "test-support"))]
                    let start = std::time::Instant::now();
                    let result = counts(wal.checkpoint_v2(CheckpointMode::PASSIVE));
                    #[cfg(any(test, feature = "test-support"))]
                    sample.record_passive(start, &result);
                    report(&global, &result);
                }
                Err(error) => report(&global, &Err(error)),
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        global.wal.hook(pages, sample);
        // SQLite has committed. A maintenance failure cannot undo that write.
        Ok(())
    }))?;
    Ok(())
}

pub(crate) fn counts(result: rusqlite::Result<(i32, i32)>) -> Result<(i32, i32)> {
    let (log, done) = result?;
    ensure!(
        (0..=log).contains(&done),
        "invalid WAL counts: {log}, {done}"
    );
    Ok((log, done))
}

pub(crate) fn drain(writer: &Connection, global: &Global) -> Result<()> {
    let result = counts(writer.wal_checkpoint_v2(Some(MAIN_DB), CheckpointMode::PASSIVE));
    report(global, &result);
    result.map(|_| ())
}

fn report(global: &Global, result: &Result<(i32, i32)>) {
    global.maintenance(result.as_ref().err().map(|error| {
        tracing::error!(%error, "WAL checkpoint failed");
        MaintenanceProblem::Checkpoint(error.to_string())
    }));
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;
    use lalia_proto::ids::{DeviceId, NetworkId};
    use rusqlite::ffi;

    use crate::{CoreConfig, CoreStore, is_disk_full};

    /// Stands for a full disk: SQLite refuses the checkpoint, and all that was
    /// saved lies in its log.
    #[test]
    fn a_store_closes_without_its_last_checkpoint_and_keeps_everything() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        let device = DeviceId::from_bytes([2; 32]);
        let open = || {
            let sync = crate::sync::Config {
                network: NetworkId::from_bytes([3; 32]),
                service: device,
                local: device,
                limits: Default::default(),
            };
            CoreStore::open(CoreConfig::persistent(&path, Vec::new()), sync).unwrap()
        };
        let mut store = open();
        store.add_download_folder("films").unwrap();
        store.conn.raw().execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(store.drain_checkpoints().is_err());
        store.release_writer().unwrap();
        assert!(store.maintenance_problem().is_some());
        store.conn.raw().execute_batch("ROLLBACK").unwrap();
        // The fence holds: this one writes no more.
        assert!(store.add_download_folder("more").is_err(), "it was saved");
        // The next one gets the writer while this one is still there.
        let next = open();
        assert_eq!(next.download_folders().unwrap(), ["films"]);
    }

    #[test]
    fn a_full_disk_is_told_from_a_faulty_one() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA max_page_count=2; CREATE TABLE t(a)")
            .unwrap();
        let full = db.execute("INSERT INTO t VALUES(zeroblob(100000))", []);
        assert!(is_disk_full(&*full.context("save").unwrap_err()));
        let of = |code| rusqlite::Error::SqliteFailure(ffi::Error::new(code), None);
        assert!(is_disk_full(&of(ffi::SQLITE_IOERR_SHMSIZE)));
        assert!(!is_disk_full(&of(ffi::SQLITE_IOERR_READ)));
        assert!(!is_disk_full(&std::io::Error::other("something else")));
    }
}
