//! Read-only snapshots, queue state and store-fault forwarding.

use anyhow::Result;
use lalia_core::{SnapshotCursor, StoreFault};

use crate::AudienceId;

impl crate::sync::Node {
    pub fn start_wal_measurement(&self) -> Result<()> {
        self.state.lock().unwrap().store.start_wal_measurement()
    }

    pub fn finish_wal_measurement(&self) -> Result<lalia_core::observe::WalMeasurement> {
        self.state.lock().unwrap().store.finish_wal_measurement()
    }

    pub fn rebuild_work(&self, chat: AudienceId) -> Result<lalia_core::RebuildWork> {
        self.state.lock().unwrap().store.rebuild_work(chat)
    }

    pub fn set_store_fault(&self, fault: StoreFault) {
        self.state.lock().unwrap().store.set_fault(fault);
    }

    pub fn observe_snapshot(&self) -> Result<SnapshotCursor> {
        let state = self.state.lock().unwrap();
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
        let state = self.state.lock().unwrap();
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
        self.state.lock().unwrap().store.sync()?.record(a, id)
    }
}
