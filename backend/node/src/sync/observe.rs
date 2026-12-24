pub use super::facts::Observation;
use super::*;
use iroh::address_lookup::memory::MemoryLookup;
use lalia_contract::UnreadCount;
use lalia_proto::link::Keeper;
use lalia_proto::sync::pair::{self, Binding, Pair};

type Sink = Arc<dyn for<'a> Fn(Observation<'a>) + Send + Sync>;

#[derive(Default)]
pub(super) struct Observer(Option<Sink>);

impl Observer {
    pub(super) fn record<'a>(&self, fact: impl FnOnce() -> Observation<'a>) {
        if let Some(sink) = &self.0 {
            sink(fact());
        }
    }
}

impl Node {
    pub async fn open_with_relays(setup: Setup, relays: profile::Relays) -> Result<Arc<Self>> {
        let node = Self::launch_with_writer(setup, None, Some(relays)).await?;
        node.start_worker();
        Ok(node)
    }

    /// Without relays there is nobody to ask where a peer is.
    pub fn add_address(&self, addr: iroh::EndpointAddr) -> Result<()> {
        let peer = DeviceId::from_bytes(*addr.id.as_bytes());
        self.endpoint
            .address_lookup()?
            .add(MemoryLookup::from_endpoint_info([addr]));
        self.with_links(|links, _| links.keeper.news(peer))?;
        self.driver.wake.notify_one();
        Ok(())
    }

    pub fn file_table(&self) -> Result<Vec<lalia_core::FileRow>> {
        self.running().store.files()
    }

    /// Wait until requests are judged by all that is saved now.
    pub async fn files_loaded(&self) -> Result<()> {
        let mut changed = self.watch_files();
        while *self.files.rows() != self.file_table()? {
            changed.changed().await?;
        }
        Ok(())
    }

    /// Wait until this peer and this device can ask each other for files.
    pub async fn files_linked(&self, peer: DeviceId) -> Result<()> {
        let mut changed = self.watch_files();
        while !self.files.is_linked(peer) {
            changed.changed().await?;
        }
        Ok(())
    }

    /// Wait until no fetch runs over a Link that has ended.
    pub async fn fetches_ended(&self) -> Result<()> {
        let mut changed = self.watch_files();
        while self.files.has_outlived() {
            changed.changed().await?;
        }
        Ok(())
    }

    /// The next device that asks for a file finds it unreadable, once.
    pub fn fail_next_file_read(&self) {
        self.files.fail_next_read();
    }

    /// Every content of the file store that is not empty, after it has let go
    /// of what nobody needs. None if it was never opened.
    pub async fn stored_files(&self) -> Result<Option<BTreeSet<lalia_proto::ids::BlobHash>>> {
        self.files.stored_after_collection().await
    }

    /// Every content that the file store has in full now, also what nobody needs
    /// any more. Nothing if it was never opened.
    pub async fn files_in_store(&self) -> Result<Vec<(lalia_proto::ids::BlobHash, u64)>> {
        self.files.stored_now().await
    }

    /// For every wanted file: which, how many bytes count as here when room is
    /// made for it, and how many the file store has.
    pub async fn files_counted(&self) -> Result<Vec<(lalia_proto::files::FileId, u64, u64)>> {
        self.files.counted(self).await
    }

    /// How often a file was said to wait until others are gone, since the start.
    pub fn made_room(&self) -> usize {
        self.files.made_room()
    }

    /// Files may take so much more on the disk. None: what the system says.
    pub fn set_free_room(&self, over: Option<i64>) {
        self.files.set_free_room(over);
        self.files.try_again();
    }

    /// The disk has so much beside the reserve, and the files lie on it.
    pub fn set_disk_size(&self, size: u64) {
        self.files.set_disk_size(size);
        self.files.try_again();
    }

    /// Happens once, after the next file was judged and before it is copied.
    pub fn before_next_copy(&self, change: impl FnOnce() + Send + 'static) {
        self.files.before_next_copy(Box::new(change));
    }

    pub fn free_room(&self) -> Option<i64> {
        self.files.set_room()
    }

    /// When a waiting file is tried again.
    pub fn files_due(&self) -> Option<u64> {
        self.files.next_due(self.driver.clock.now())
    }

    fn running(&self) -> shared::Held<'_> {
        self.state.lock().expect("a test looks into a running node")
    }

    /// Runs under the writer. The subscriber must not call back into this node.
    pub fn set_sync_observer(&self, sink: Option<Sink>) {
        self.running().observer.0 = sink;
    }

    /// As a slow commit does.
    pub fn while_locked(&self, wait: impl FnOnce()) {
        let _state = self.state.lock().unwrap();
        wait();
    }

    /// Announces every change of the jobs, of a pair and of its stream.
    pub fn watch_progress(&self) -> watch::Receiver<()> {
        self.running().progress.subscribe()
    }

    pub fn live_streams(&self) -> BTreeMap<(DeviceId, AudienceId), (Binding, bool)> {
        let s = self.running();
        s.pairs
            .live
            .iter()
            .map(|(&key, live)| {
                let pair::State::Open(start, _) = s.pairs.map[&key].state() else {
                    panic!("live stream without an open pair");
                };
                (key, (start.binding, live.dirty))
            })
            .collect()
    }

    pub fn inspect_sync<T>(
        &self,
        inspect: impl FnOnce(&Keeper, &Trust, &Lists, &BTreeMap<(DeviceId, AudienceId), Pair>) -> T,
    ) -> T {
        let s = self.running();
        let read = s.store.sync().expect("sync store");
        inspect(&s.devices.keeper, read.trust(), &s.lists, &s.pairs.map)
    }

    pub fn contact(&self, peer: DeviceId) -> lalia_proto::link::State {
        self.running()
            .devices
            .keeper
            .state(peer, self.driver.clock.now())
    }

    pub fn chat_state(&self, a: AudienceId) -> Result<(ChatStatus, UnreadCount)> {
        let s = self.state.lock()?;
        s.worker.chat_state(&s.store, a)
    }

    pub async fn rebuild(&self, a: AudienceId) -> Result<()> {
        self.input(move |s| {
            ensure!(s.store.is_readable(a)?, "rebuild denied");
            let version = s.store.view_version();
            s.store.start_chat_rebuild_version(a, version)?;
            s.work_ready();
            s.reconcile(WorkItem::Rebuild(a));
            s.work.notify.notify_one();
            s.progress.send_replace(());
            Ok(())
        })
        .await
    }
}
