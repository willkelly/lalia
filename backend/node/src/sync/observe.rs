use super::app_writer::{AppAction, AppRefuse, Grant};
pub use super::facts::Observation;
use super::*;
use crate::CommandOutcome;
use iroh::address_lookup::memory::MemoryLookup;
use lalia_contract::UnreadCount;
use lalia_proto::link::Keeper;
use lalia_proto::sync::pair::{self, Binding, Pair};
use std::sync::atomic::{AtomicUsize, Ordering};

type Sink = Arc<dyn for<'a> Fn(Observation<'a>) + Send + Sync>;

impl Grant {
    /// The peer kit can click without opening a pane first.
    pub async fn click(
        self: &Arc<Self>,
        action_id: String,
        action: AppAction,
    ) -> Result<CommandOutcome<AppRefuse>> {
        self.click_at(self.reading().unwrap_or(u64::MAX), action_id, action)
            .await
            .map(|(outcome, _)| outcome)
    }
}

#[derive(Default)]
pub(super) struct Observer(Option<Sink>);

impl Observer {
    pub(super) fn record<'a>(&self, fact: impl FnOnce() -> Observation<'a>) {
        if let Some(sink) = &self.0 {
            sink(fact());
        }
    }
}

/// Asks a node for a sign of life, along the way that every input takes. It
/// saves nothing, wakes nobody and does not keep the node open.
pub struct Pulse {
    tasks: Arc<NodeTasks>,
    inputs: mpsc::WeakSender<Input>,
}

/// Whoever works on it holds a copy, so it also ends when the node closes.
pub struct SignOfLife(Arc<AtomicUsize>);

impl Pulse {
    pub fn ask(&self) -> SignOfLife {
        let place = Arc::new(AtomicUsize::new(0));
        let (at, inputs) = (place.clone(), self.inputs.clone());
        self.tasks.spawn(async move {
            at.store(1, Ordering::SeqCst);
            let Some(inputs) = inputs.upgrade() else {
                return;
            };
            let read: Input = Box::new(move |s| {
                at.store(2, Ordering::SeqCst);
                drop(s.store.is_readable(AudienceId::from_bytes([0; 32])));
            });
            drop(inputs.send(read).await);
        });
        SignOfLife(place)
    }
}

impl SignOfLife {
    /// Where it still waits. None once it has its answer.
    pub fn open_at(&self) -> Option<&'static str> {
        let at = self.0.load(Ordering::SeqCst);
        let places = [
            "its own loop does not run",
            "the writer of its store does not take it",
            "a read of its store does not come back",
        ];
        (Arc::strong_count(&self.0) > 1).then(|| places[at])
    }
}

impl Node {
    pub fn pulse(&self) -> Pulse {
        Pulse {
            tasks: self.tasks.clone(),
            inputs: self.inputs.downgrade(),
        }
    }

    /// Somebody has the state right now. All devices of a process share one
    /// loop, so one that keeps its state for long can stop the others too.
    pub fn is_held(&self) -> bool {
        self.state.is_held()
    }

    pub async fn open_with_relays(setup: Setup, relays: profile::Relays) -> Result<Arc<Self>> {
        let node = Self::launch_with_writer(setup, None, Some(Arc::new(relays))).await?;
        node.start_worker();
        Ok(node)
    }

    /// Only while one stands. After a close another one takes its place.
    pub fn endpoint(&self) -> iroh::Endpoint {
        self.online().expect("an open endpoint").endpoint
    }

    /// Without relays there is nobody to ask where a peer is.
    pub fn add_address(&self, addr: iroh::EndpointAddr) -> Result<()> {
        let peer = DeviceId::from_bytes(*addr.id.as_bytes());
        self.endpoint()
            .address_lookup()?
            .add(MemoryLookup::from_endpoint_info([addr]));
        self.with_links(|links, _| links.keeper.news(peer))?;
        self.driver.wake.notify_one();
        Ok(())
    }

    pub fn file_table(&self) -> Result<Vec<lalia_core::FileRow>> {
        self.running().store.files()
    }

    /// The next look through a shared folder gets no answer from the drive
    /// until something is sent.
    pub fn hold_next_look(&self) -> std::sync::mpsc::Sender<()> {
        self.folders.hold_next_look()
    }

    pub async fn look_is_held(&self) {
        let mut held = self.folders.probe.held.subscribe();
        held.wait_for(|&held| held).await.expect("the node is open");
    }

    /// Wait until no look is left, also none that begins again, and every file
    /// that they found is read.
    pub async fn looks_end(&self) -> Result<()> {
        let mut changed = self.watch_files();
        while self.folders.is_looking(self.driver.clock.now()) {
            changed.changed().await?;
        }
        Ok(())
    }

    /// When the next own folder is looked through by itself, a file in one is
    /// asked again, or a list goes out.
    pub fn folders_due(&self) -> Option<u64> {
        self.folders.due()
    }

    /// From the next look on. None: as many as this computer has.
    pub fn set_watches(&self, watches: Option<folders::observe::Watches>) {
        *files::locked(&self.folders.probe.watches) = watches;
    }

    /// What the last looks have found is asked again now, not in a minute. For
    /// a test that runs by the time of the computer.
    pub fn end_folder_minute(&self) {
        self.folders.end_minute();
    }

    /// Wait until the system has told of a change in an own folder.
    pub async fn folder_noticed(&self) {
        let mut heard = self.folders.probe.heard.subscribe();
        while !self.folders.is_noticed() {
            heard.changed().await.expect("the node is open");
        }
    }

    /// Every path that the system has told of since the last call, up to this
    /// one.
    pub async fn folder_news(&self, last: &str) -> BTreeSet<String> {
        let mut heard = self.folders.probe.heard.subscribe();
        let done = heard.wait_for(|heard| heard.contains(last)).await;
        drop(done.expect("the node is open"));
        self.folders.probe.heard.send_replace(BTreeSet::new())
    }

    /// Wait until the lists of all folders are those that the chats name now,
    /// and those that the person has seen.
    pub async fn lists_read(&self) -> Result<()> {
        let (state, files) = (*self.watch_state().borrow(), *self.watch_files().borrow());
        let mut read = self.folders.probe.read.subscribe();
        read.wait_for(|read| read.is_some_and(|read| read.0 >= state && read.1 >= files))
            .await?;
        // A list can be seen without another change of the table of files.
        while !self.sees_as_saved()? {
            read.changed().await?;
        }
        Ok(())
    }

    /// Wait until every own list has gone out whose chat may be written. A send
    /// that had to wait for its chat runs beside the reading of the lists.
    pub async fn lists_sent(&self) -> Result<()> {
        let mut unsent = self.folders.probe.unsent.subscribe();
        let (mut state, mut files) = (self.watch_state(), self.watch_files());
        loop {
            let directory = self.directory()?;
            if !self.folders.owes_list(|chat| directory.writes(chat)) {
                return Ok(());
            }
            tokio::select! {
                more = unsent.changed() => more?,
                more = state.changed() => more?,
                more = files.changed() => more?,
            }
        }
    }

    /// Wait until the open views of folders show all that is known now.
    pub async fn views_answered(&self) -> Result<()> {
        let mut answered = self.folders.probe.answered.subscribe();
        let now = |answered: &(u64, u64)| {
            *answered == (*self.folders.asks.borrow(), *self.watch_files().borrow())
        };
        answered.wait_for(now).await?;
        Ok(())
    }

    /// Wait until requests are judged by all that is saved now.
    pub async fn files_loaded(&self) -> Result<()> {
        self.files_until(|| {
            // Two changes can cancel while the driver is about to show the
            // first. At startup both revisions can be zero before the read.
            let (shown, rows) = self.files.shown();
            let state = self.running();
            let saved = *state.store.watch_files().borrow();
            Ok(shown >= saved && *rows == state.store.files()?)
        })
        .await
    }

    /// Wait until the files say so. A closed node says nothing any more.
    async fn files_until(&self, so: impl Fn() -> Result<bool>) -> Result<()> {
        let mut changed = self.watch_files();
        while !so()? {
            tokio::select! {
                news = changed.changed() => news?,
                () = self.inputs.closed() => anyhow::bail!("the node is closed"),
            }
        }
        Ok(())
    }

    /// Wait until this peer and this device can ask each other for files.
    pub async fn files_linked(&self, peer: DeviceId) -> Result<()> {
        self.files_until(|| Ok(self.files.is_linked(peer))).await
    }

    /// The last Link has gone, with all its file questions.
    pub async fn files_unlinked(&self, peer: DeviceId) -> Result<()> {
        self.files_until(|| Ok(!self.files.is_linked(peer))).await
    }

    /// What the files still do by themselves.
    pub fn files_move(&self) -> Option<&'static str> {
        // A stopped database can rest with matching rows but an older revision.
        let loaded = || *self.files.shown().1 == self.running().store.files().expect("the table");
        self.files
            .moves()
            .or_else(|| (!loaded()).then_some("the table of files"))
    }

    /// What their store still has to let go, for the text of a failure.
    pub fn files_leave(&self) -> String {
        self.files.leaves()
    }

    /// Wait until they do nothing more, also in their store. Reading a list of
    /// a shared folder can save what was seen of it, and can move files.
    pub async fn files_rest(&self) -> Result<()> {
        let mut read = self.folders.probe.read.subscribe();
        loop {
            self.files.rests(self).await?;
            let (state, files) = (*self.watch_state().borrow(), *self.watch_files().borrow());
            let mut held = self.folders.probe.lists_held.subscribe();
            tokio::select! {
                pass = read.wait_for(|read| read.is_some_and(|r| r.0 >= state && r.1 >= files)) => {
                    let _ = pass?;
                }
                // The test itself holds them back.
                held = held.wait_for(|held| *held) => {
                    let _ = held?;
                    return Ok(());
                }
                () = self.inputs.closed() => return Ok(()),
            }
            if *self.watch_files().borrow() == files {
                return Ok(());
            }
        }
    }

    /// Wait until no fetch runs over a Link that has ended.
    pub async fn fetches_ended(&self) -> Result<()> {
        self.files_until(|| Ok(!self.files.has_outlived())).await
    }

    /// The next device that asks for a file finds it unreadable, once.
    pub fn fail_next_file_read(&self) {
        self.files.fail_next_read();
    }

    /// Cancel a failure of the next read if no device has asked yet.
    pub fn clear_file_read_fault(&self) {
        self.files.read_fails();
    }

    /// The store refuses the next file that has been loaded, once. The
    /// database still works.
    pub fn fail_next_file_write(&self, reason: String) {
        self.files.fail_next_write(reason);
    }

    /// Every content of the file store that is not empty, after it has let go
    /// of what nobody needs. None if there is no store.
    pub async fn stored_files(&self) -> Result<Option<BTreeSet<lalia_proto::ids::BlobHash>>> {
        self.files.stored_after_collection().await
    }

    /// Every content that the file store has in full now, also what nobody needs
    /// any more. Nothing if there is no store.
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

    /// So many more pieces of files come from other devices. None: as fast as
    /// they can.
    pub fn let_come(&self, pieces: Option<u64>) {
        self.files.let_come(pieces);
    }

    /// The giver, file and first byte of the latest range requested from a peer.
    pub fn file_requests(
        &self,
    ) -> watch::Receiver<Option<(DeviceId, lalia_proto::ids::BlobHash, u64)>> {
        self.files.requests()
    }

    /// Files may take so much more on the disk. None: what the system says.
    pub async fn set_free_room(&self, over: Option<i64>) -> Result<()> {
        self.files.set_free_room(over);
        self.try_files_again().await
    }

    /// The disk has so much beside the reserve, and the files lie on it.
    pub async fn set_disk_size(&self, size: u64) -> Result<()> {
        self.files.set_disk_size(size);
        self.try_files_again().await
    }

    /// Happens once, after the next file was judged and before it is copied.
    /// Chosen files stay where they are, also in the folders of a test.
    pub fn set_files_stay(&self, stay: bool) {
        self.files.set_stays(stay);
    }

    /// Clear what no file needs, as after each change of the files.
    pub async fn clear_check_values(self: &Arc<Self>) -> Result<()> {
        self.files.clear_now(self).await
    }

    pub async fn look_at_files(&self) -> Result<()> {
        self.files.look_at_all(self).await
    }

    /// While this is locked no disk answers, for files that are given from
    /// where they lie.
    pub fn disk_holds(&self) -> Arc<std::sync::Mutex<()>> {
        self.files.disk_holds()
    }

    /// Until this is dropped the driver of the files learns nothing new from
    /// the table.
    pub async fn hold_file_driver(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.files.hold_driver().await
    }

    /// Only files under this path wait for `disk_holds`, and the first `pass`
    /// reads there do not. The answer hears of each that begins to wait.
    pub fn only_hung(
        &self,
        under: std::path::PathBuf,
        pass: usize,
    ) -> std::sync::mpsc::Receiver<()> {
        self.files.set_hung(under, pass)
    }

    pub fn before_next_copy(&self, change: impl FnOnce() + Send + 'static) {
        self.files.before_next_copy(Box::new(change));
    }

    /// The same between the name of a saved copy and the note of it.
    pub fn after_next_copy(&self, change: impl FnOnce() + Send + 'static) {
        self.files.after_next_copy(Box::new(change));
    }

    pub fn free_room(&self) -> Option<i64> {
        self.files.set_room()
    }

    /// How often the database refused a step of the files, which run whenever
    /// they can.
    pub fn files_refused(&self) -> u64 {
        self.files.refused_steps()
    }

    /// Whether a file was refused, since the last such question, while a step of
    /// the files was under way. That step can still take the file once more.
    pub fn missed_file_refusal(&self) -> bool {
        self.files.missed_refusal()
    }

    /// The commits since the last such question that ended a refusal of files,
    /// for the text of a failure.
    pub fn file_proofs(&self) -> Vec<&'static std::panic::Location<'static>> {
        self.files.proofs()
    }

    /// Commits that say nothing about the store: of files on their way, and of
    /// sessions that still compare. The writer counts each before it goes on.
    pub fn files_noted(&self) -> usize {
        let _writer = self.running();
        self.files.notes_kept()
    }

    /// When the one timer for faults is due.
    pub fn retry_due(&self) -> Option<u64> {
        self.running().retry.due()
    }

    /// When a chat whose preparation failed gets its next turn. It has a wait of
    /// its own (`core-tables.md`, T1).
    pub fn rebuild_due(&self) -> Option<u64> {
        self.running().worker.next_due_ms()
    }

    /// Whether a failed read has used this chat's one rebuild since open.
    pub fn rebuilt_after_read(&self, chat: AudienceId) -> bool {
        self.running().work.rebuilt.contains(&chat)
    }

    /// The three waits in words, for the message of a test.
    pub fn waits(&self) -> String {
        format!("{:?}", self.running().retry)
    }

    /// The same without the folders of the files.
    pub fn store_due(&self) -> Option<u64> {
        self.running().retry.store_due()
    }

    /// When a file that waits for a folder or the database is tried again.
    pub fn files_due(&self) -> Option<u64> {
        let s = self.running();
        let saved = s.work.stalled.contains_key(&WorkItem::Files);
        let saved = saved.then(|| s.retry.own.due());
        saved
            .flatten()
            .into_iter()
            .chain(s.retry.folders.due())
            .min()
    }

    pub(super) fn running(&self) -> shared::Held<'_> {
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
            let before = s.store.changes();
            s.store.start_chat_rebuild_version(a, version)?;
            s.saved(s.store.changes() > before, None);
            s.reconcile(WorkItem::Rebuild(a));
            s.work.notify.notify_one();
            s.progress.send_replace(());
            Ok(())
        })
        .await
    }
}
