//! Read-only snapshots, queue state and store-fault forwarding.

use anyhow::Result;
use lalia_core::{SnapshotCursor, StoreFault};

use crate::AudienceId;

impl crate::sync::Node {
    /// The disk to record when putting back a file of an older profile.
    pub fn disk_of(path: &std::path::Path) -> Option<std::path::PathBuf> {
        crate::sync::files::in_place::disk_of(path)
    }

    pub fn start_wal_measurement(&self) -> Result<()> {
        self.state.lock()?.store.start_wal_measurement()
    }

    pub fn finish_wal_measurement(&self) -> Result<lalia_core::observe::WalMeasurement> {
        self.state.lock()?.store.finish_wal_measurement()
    }

    pub fn rebuild_work(&self, chat: AudienceId) -> Result<lalia_core::RebuildWork> {
        self.state.lock()?.store.rebuild_work(chat)
    }

    /// How many pieces of rebuild work have run, or 0 once the node has ended.
    pub fn rebuild_turns(&self) -> u64 {
        self.state.lock().map_or(0, |s| s.worker.turns())
    }

    pub fn set_store_fault(&self, fault: StoreFault) {
        let mut state = self.state.lock().expect("the node runs");
        state.store.set_fault(fault);
    }

    pub fn observe_snapshot(&self) -> Result<SnapshotCursor> {
        let state = self.state.lock()?;
        let worker = state.worker.observation(&state.store)?;
        lalia_core::snapshot(&state.store, Some(worker))
    }

    pub fn jobs(&self, after_generation: i64) -> Result<Vec<lalia_core::sync::Job>> {
        self.state
            .lock()
            .unwrap()
            .store
            .sync()?
            .jobs(after_generation)
    }

    pub fn inclusion_page(
        &self,
        a: AudienceId,
        after: i64,
        limit: usize,
    ) -> Result<(i64, bool, Vec<lalia_core::sync::Inclusion>)> {
        let state = self.state.lock()?;
        let read = state.store.sync()?;
        Ok((
            read.high_water(a)?,
            read.ready(a)?,
            read.inclusions(a, after, limit)?,
        ))
    }

    pub fn record(
        &self,
        a: AudienceId,
        id: crate::EntryHash,
    ) -> Result<Option<lalia_core::sync::Record>> {
        self.state.lock()?.store.sync()?.record(a, id)
    }
}
