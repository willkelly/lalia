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
