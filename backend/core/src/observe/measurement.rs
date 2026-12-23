//! Scoped observations of the single writer. Measure between drains, with no pinned readers.
use std::io::ErrorKind;
use std::ops::Range;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use lalia_proto::ids::AudienceId;

use crate::CoreStore;

const CAPACITY: usize = 16_384;

#[derive(Clone, Copy, Debug)]
pub struct WalState {
    pub log: i32,
    pub backfilled: i32,
    pub bytes: u64,
    pub page_size: u64,
}

impl WalState {
    fn read(store: &CoreStore) -> Result<Option<Self>> {
        let Some(path) = super::path(store) else {
            return Ok(None);
        };
        let (log, backfilled) = super::wal(store)?;
        let page_size: u32 = store.conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        let mut file = path.as_os_str().to_owned();
        file.push("-wal");
        let bytes = match std::fs::metadata(file) {
            Ok(meta) => meta.len(),
            Err(e) if e.kind() == ErrorKind::NotFound && log == 0 => 0,
            Err(e) => return Err(e.into()),
        };
        Ok(Some(Self {
            log,
            backfilled,
            bytes,
            page_size: u64::from(page_size),
        }))
    }
}

/// One WAL hook or an explicit commit that wrote no frames (including in-memory turns).
/// Only rebuild turns have a chat and a measured lock interval. Autocommit writes
/// (draft save/delete and initial stream ID) have no explicit commit.
#[derive(Debug, Default)]
pub struct WalCommit {
    pub chat: Option<AudienceId>,
    pub lock_us: Option<u64>,
    /// Excludes the nested PASSIVE, unlike `commit_interval`.
    pub commit_us: Option<u64>,
    pub passive_us: u64,
    pub commit_interval: Option<Range<Instant>>,
    pub passive_interval: Option<Range<Instant>>,
    pub frames: i32,
    pub log: i32,
    /// SQLite's cumulative (log, backfilled) after PASSIVE.
    pub passive: Option<(i32, i32)>,
}

impl WalCommit {
    pub(crate) fn record_passive(&mut self, start: Instant, result: &Result<(i32, i32)>) {
        self.passive_interval = Some(start..Instant::now());
        self.passive = result.as_ref().ok().copied();
    }
}

#[derive(Debug)]
pub struct WalMeasurement {
    pub start: Option<WalState>,
    pub end: Option<WalState>,
    pub commits: Vec<WalCommit>,
}

struct Recording {
    start: Option<WalState>,
    commits: Vec<WalCommit>,
    log: i32,
    backfilled: i32,
    error: Option<&'static str>,
}

impl Recording {
    fn push(&mut self, commit: WalCommit) {
        if self.commits.len() == CAPACITY {
            self.error = Some("WAL measurement exceeded 16384 commits");
        } else {
            self.commits.push(commit);
        }
    }

    fn finish(mut self, end: Option<WalState>) -> Result<WalMeasurement> {
        if let Some(reason) = self.error {
            anyhow::bail!(reason);
        }
        if let Some(state) = end {
            ensure!(
                (state.log, state.backfilled) == (self.log, self.backfilled),
                "WAL changed outside the measured writer"
            );
        }
        for commit in &mut self.commits {
            if let Some(range) = &commit.passive_interval {
                ensure!(
                    commit.passive.is_some(),
                    "PASSIVE failed during measurement"
                );
                commit.passive_us = u64::try_from((range.end - range.start).as_micros())?;
            }
            if let Some(range) = &commit.commit_interval {
                let total = u64::try_from((range.end - range.start).as_micros())?;
                commit.commit_us = Some(
                    total
                        .checked_sub(commit.passive_us)
                        .context("PASSIVE outside commit")?,
                );
            }
        }
        Ok(WalMeasurement {
            start: self.start,
            end,
            commits: self.commits,
        })
    }
}

/// Shared by the writer and its synchronous hook. No buffer or mutex is needed
/// until the first measurement. Only the caller at finish interprets timing data.
#[derive(Default)]
pub(crate) struct WalMeter(OnceLock<Mutex<Option<Recording>>>);

impl WalMeter {
    fn with_recording<T>(&self, f: impl FnOnce(&mut Recording) -> T) -> Option<T> {
        let mut slot = self.0.get()?.lock().unwrap_or_else(|e| e.into_inner());
        slot.as_mut().map(f)
    }

    pub(crate) fn hook(&self, log: i32, mut commit: WalCommit) {
        self.with_recording(|run| {
            // A fully backfilled WAL restarts at frame one on the next write.
            let restart = run.log == run.backfilled;
            commit.frames = if restart { log } else { log - run.log };
            commit.log = log;
            if commit.frames <= 0 {
                run.error = Some("unexpected WAL frame sequence");
            }
            run.log = log;
            if restart {
                run.backfilled = 0;
            }
            if let Some((end, done)) = commit.passive {
                if end != log || done != log {
                    run.error = Some("measurement requires a single writer without pinned readers");
                }
                run.backfilled = done;
            }
            run.push(commit);
        });
    }

    pub(crate) fn before_commit(&self) -> Option<(usize, Instant)> {
        let index = self.with_recording(|run| run.commits.len())?;
        Some((index, Instant::now()))
    }

    pub(crate) fn committed(&self, before: Option<(usize, Instant)>) {
        let Some((index, start)) = before else { return };
        let end = Instant::now();
        self.with_recording(|run| {
            if run.commits.len() == index {
                run.push(WalCommit {
                    log: run.log,
                    ..WalCommit::default()
                });
            }
            if let Some(commit) = run.commits.get_mut(index) {
                commit.commit_interval = Some(start..end);
            }
        });
    }

    pub(crate) fn turn(&self, chat: AudienceId, lock_us: u64) {
        self.with_recording(|run| {
            if let Some(last) = run.commits.last_mut()
                && last.commit_interval.is_some()
                && last.chat.is_none()
            {
                last.chat = Some(chat);
                last.lock_us = Some(lock_us);
            } else {
                run.error = Some("missing rebuild commit");
            }
        });
    }
}

impl CoreStore {
    /// Start one measurement on this store, before issuing the writes to measure.
    pub fn start_wal_measurement(&self) -> Result<()> {
        let meter = self.wakes.global.wal.0.get_or_init(Mutex::default);
        let mut slot = meter.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(slot.is_none(), "WAL measurement already active");
        let start = WalState::read(self)?;
        *slot = Some(Recording {
            start,
            commits: Vec::with_capacity(CAPACITY),
            log: start.map_or(0, |s| s.log),
            backfilled: start.map_or(0, |s| s.backfilled),
            error: None,
        });
        Ok(())
    }

    /// Stop before shutdown. Returns an error if the bounded recording overflowed.
    pub fn finish_wal_measurement(&self) -> Result<WalMeasurement> {
        let run = self
            .wakes
            .global
            .wal
            .0
            .get()
            .and_then(|meter| meter.lock().unwrap_or_else(|e| e.into_inner()).take())
            .context("no active WAL measurement")?;
        run.finish(WalState::read(self)?)
    }
}
