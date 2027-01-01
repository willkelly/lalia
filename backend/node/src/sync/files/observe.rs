//! What tests ask the files and what they draw for them. Everywhere else the
//! code asks without knowing: in the app nothing is drawn or counted.
use std::panic::Location;
use std::time::Duration;

use super::*;

impl Files {
    // Only a unit test can occupy the Internet mark on the unfinished copy.
    pub(super) fn before_mark(&self) {
        #[cfg(all(test, any(windows, target_os = "macos")))]
        self.before_copy();
    }

    /// Only a unit test can take away the copy inside the store.
    pub(super) fn after_add(&self) {
        #[cfg(test)]
        self.after_copy();
    }
}

/// Also the longest wait of a file that is wanted again just after it was
/// given up.
pub(super) const INTERVAL: Duration = if cfg!(feature = "test-support") {
    Duration::from_millis(20)
} else {
    Duration::from_secs(60)
};

#[cfg(not(feature = "test-support"))]
#[derive(Default)]
pub(super) struct Probe;

#[cfg(not(feature = "test-support"))]
impl Files {
    pub(super) fn read_fails(&self) -> bool {
        false
    }

    pub(super) fn take_bytes(&self) -> Result<()> {
        Ok(())
    }

    pub(super) fn before_copy(&self) {}

    pub(super) fn after_copy(&self) {}

    pub(super) async fn before_piece(&self) {}

    pub(super) async fn before_table(&self) {}

    pub(super) fn requested(&self, _: DeviceId, _: BlobHash, _: u64) {}

    pub(super) fn stays(&self) -> bool {
        false
    }

    /// What a read of a disk does first, on its own thread.
    pub(super) fn before_read(&self, _: &Path) -> impl FnOnce() + Send + 'static + use<> {
        || {}
    }

    pub(super) async fn drawn_room(&self) -> Option<u64> {
        None
    }

    pub(super) fn has_dealt(&self, _: &Node, _: u64) {}

    pub(super) fn has_asked(&self) {
        let Probe = self.probe;
    }

    pub(super) fn has_decided(&self) {}

    pub(super) fn count_making_room(&self, _: &[FileRow]) {}

    pub(in crate::sync) fn has_noted(&self) {}

    pub(super) async fn has_begun(&self) {}

    pub(super) fn is_refused(&self, _: bool) {}

    pub(in crate::sync) fn has_committed(&self, _: &'static Location<'static>) {}
}

#[cfg(feature = "test-support")]
pub(super) use drawn::Probe;

#[cfg(feature = "test-support")]
mod drawn {
    use std::sync::atomic::AtomicUsize;

    use iroh_blobs::Hash;

    use super::super::collect::{Collection, LEFT_FREE};
    use super::*;

    #[derive(Clone, Copy)]
    enum Disk {
        /// Always so much is free.
        Free(u64),
        /// So large, with the files of the store on it.
        Size(u64),
    }

    #[derive(Default)]
    struct Runs {
        asked: u64,
        /// Start numbers of the last two runs that decided what to keep.
        decided: [u64; 2],
    }

    /// What the driver had heard at the end of its last step.
    #[derive(Clone, Copy, PartialEq)]
    struct Dealt {
        wake: u64,
        due: u64,
        times: u64,
    }

    #[derive(Default)]
    pub struct Probe {
        /// Up to where the driver has done everything.
        rested: watch::Sender<Option<Dealt>>,
        /// The next read for another device fails, once.
        read_fault: AtomicBool,
        /// The store refuses the next file that has been loaded, once.
        write_fault: Mutex<Option<String>>,
        /// What is free, instead of what the system says.
        disk: Mutex<Option<Disk>>,
        /// Happens between the judging of a file and its copy.
        before_copy: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// Happens when a copy for the person has its name, and that is not
        /// known yet.
        after_copy: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// So many more pieces come from other devices. None: all of them.
        pieces: watch::Sender<Option<u64>>,
        requested: watch::Sender<Option<(DeviceId, BlobHash, u64)>>,
        /// No read of a disk begins while a test holds this.
        disk_holds: Arc<Mutex<()>>,
        /// No step of the driver begins while a test holds this.
        driver_holds: Arc<tokio::sync::Mutex<()>>,
        /// The driver reports each full read before waiting at the gate.
        pub(in crate::sync::files) table_reads: watch::Sender<usize>,
        pub(in crate::sync::files) table_gate: tokio::sync::Mutex<()>,
        /// Only reads under this path, after so many of them. Each says when
        /// it begins to hang.
        hung: Mutex<Option<Hung>>,
        /// A chosen file stays where it is, also in a folder that passes.
        stays: AtomicBool,
        /// Only tests that wait for deletion need to hear of an idle run.
        runs: watch::Sender<Runs>,
        /// How often a file was said to wait until others are gone. That is over
        /// with the next run, so whoever only looks now and then misses it.
        made_room: AtomicUsize,
        /// How many commits were only steps on the way to another one.
        notes: AtomicUsize,
        /// The task of the driver while it takes a step.
        stepping: Mutex<Option<tokio::task::Id>>,
        /// Something was refused, and not everybody can know it yet.
        refused: AtomicBool,
        /// Both at once, and another task was refused, so the step could not
        /// know it.
        missed: AtomicBool,
        /// The commits after a refusal that said that the database works.
        proofs: Mutex<Vec<&'static Location<'static>>>,
    }

    struct Hung {
        under: PathBuf,
        pass: usize,
        says: std::sync::mpsc::Sender<()>,
    }

    impl Node {
        /// Wait for the transfer scheduler itself, independently of the call view.
        pub async fn files_heard_call(&self, joined: bool) -> Result<()> {
            let mut wake = self.files.watch_exchange();
            while self.files.exchange().in_call() != joined {
                wake.changed().await?;
            }
            Ok(())
        }

        /// The films whose players the file driver knows are waiting, in
        /// the order in which it would ask a giver for them.
        pub fn waiting_films(&self) -> Vec<BlobHash> {
            self.files
                .exchange()
                .wanted()
                .iter()
                .filter(|w| matches!(w.2, Turn::Waiting(_)))
                .map(|w| w.0.hash)
                .collect()
        }

        /// Keep an existing player’s watch alive without opening a new one.
        pub fn hold_open_film(&self, key: &FileKey) -> impl Sized + use<> {
            locked(&self.files.films.players)
                .playing()
                .find(|(movie, _)| *movie == key)
                .and_then(|(_, film)| film.upgrade())
                .expect("the player has an open film")
        }
    }

    /// What the files ask.
    impl Files {
        pub fn take_bytes(&self) -> Result<()> {
            match locked(&self.probe.write_fault).take() {
                Some(reason) => Err(anyhow::anyhow!(reason)),
                None => Ok(()),
            }
        }

        pub fn read_fails(&self) -> bool {
            self.probe.read_fault.swap(false, Ordering::SeqCst)
        }

        pub fn before_copy(&self) {
            if let Some(change) = locked(&self.probe.before_copy).take() {
                change();
            }
        }

        pub fn after_copy(&self) {
            if let Some(change) = locked(&self.probe.after_copy).take() {
                change();
            }
        }

        pub async fn before_table(&self) {
            self.probe.table_reads.send_modify(|count| *count += 1);
            drop(self.probe.table_gate.lock().await);
        }

        /// Whoever is slow to give is slow to be read here.
        pub async fn before_piece(&self) {
            let mut left = self.probe.pieces.subscribe();
            // The sender lives in `self`.
            left.wait_for(|left| *left != Some(0)).await.ok();
            self.probe.pieces.send_if_modified(|left| {
                *left = left.map(|left| left.saturating_sub(1));
                false
            });
        }

        pub fn requested(&self, peer: DeviceId, hash: BlobHash, at: u64) {
            self.probe.requested.send_replace(Some((peer, hash, at)));
        }

        pub(in crate::sync) fn requests(
            &self,
        ) -> watch::Receiver<Option<(DeviceId, BlobHash, u64)>> {
            self.probe.requested.subscribe()
        }

        pub fn stays(&self) -> bool {
            self.probe.stays.load(Ordering::SeqCst)
        }

        pub async fn drawn_room(&self) -> Option<u64> {
            let disk = (*locked(&self.probe.disk))?;
            Some(match disk {
                Disk::Free(free) => free,
                Disk::Size(size) => size - self.taken().await.unwrap(),
            })
        }

        /// The driver has looked at everything up to this wake.
        pub fn has_dealt(&self, node: &Node, wake: u64) {
            *locked(&self.probe.stepping) = None;
            let dealt = {
                let view = locked(&self.view);
                Some(Dealt {
                    wake,
                    due: view.due,
                    times: view.times,
                })
            };
            let news = self.probe.rested.send_replace(dealt) != dealt;
            if news
                && self.moves().is_none()
                && let Ok(state) = node.state.lock()
            {
                state.progress.send_replace(());
            }
        }

        pub async fn has_begun(&self) {
            drop(self.probe.driver_holds.lock().await);
            *locked(&self.probe.stepping) = tokio::task::try_id();
            if self.probe.refused.load(Ordering::SeqCst) {
                self.probe.missed.store(true, Ordering::SeqCst);
            }
        }

        /// A commit that lets go on what the database had stopped.
        pub(in crate::sync) fn has_committed(&self, from: &'static Location<'static>) {
            if self.stopped.borrow().database.is_some() {
                locked(&self.probe.proofs).push(from);
            }
        }

        /// From the refusal until every step that begins knows it.
        pub fn is_refused(&self, now: bool) {
            self.probe.refused.store(now, Ordering::SeqCst);
            let stepping = *locked(&self.probe.stepping);
            if stepping.is_some() && stepping != tokio::task::try_id() {
                self.probe.missed.store(true, Ordering::SeqCst);
            }
        }

        /// The caller holds the view, so nobody sees half of this run.
        pub fn has_asked(&self) {
            self.probe.runs.send_modify(|r| r.asked += 1);
        }

        /// Still under the view lock, after publishing what is leaving.
        pub fn has_decided(&self) {
            self.probe.runs.send_modify(|r| {
                r.decided = [r.decided[1], r.asked];
            });
        }

        pub fn count_making_room(&self, rows: &[FileRow]) {
            let exchange = self.exchange();
            let view = locked(&self.view);
            let state = self.states(&view, &exchange);
            let made = rows
                .iter()
                .filter(|row| state(row) == FileState::MakingRoom)
                .count();
            self.probe.made_room.fetch_add(made, Ordering::SeqCst);
        }
    }

    /// What the tests ask.
    impl Files {
        pub fn shown(&self) -> (u64, Arc<Vec<FileRow>>) {
            let view = locked(&self.view);
            (view.revision, view.rows.clone())
        }

        pub fn fail_next_write(&self, reason: String) {
            *locked(&self.probe.write_fault) = Some(reason);
        }

        pub fn fail_next_read(&self) {
            self.probe.read_fault.store(true, Ordering::SeqCst);
        }

        pub fn is_linked(&self, peer: DeviceId) -> bool {
            self.exchange().is_linked(peer)
        }

        pub fn has_outlived(&self) -> bool {
            self.exchange().has_outlived()
        }

        pub fn has_noted(&self) {
            self.probe.notes.fetch_add(1, Ordering::SeqCst);
        }

        /// Commits that released nothing, as they prove nothing.
        pub fn notes_kept(&self) -> usize {
            self.probe.notes.load(Ordering::SeqCst)
        }

        pub fn missed_refusal(&self) -> bool {
            self.probe.missed.swap(false, Ordering::SeqCst)
        }

        /// Where the commits were that let refused files go on, since the last
        /// such question.
        pub fn proofs(&self) -> Vec<&'static Location<'static>> {
            std::mem::take(&mut locked(&self.probe.proofs))
        }

        /// How often the database refused a step.
        pub fn refused_steps(&self) -> u64 {
            self.stopped.borrow().times
        }

        fn runs(&self) -> u64 {
            self.probe.runs.borrow().asked
        }

        /// For every wanted file how much counts as here, and how much is. Not for
        /// those that the store may just be deleting.
        pub(in crate::sync) async fn counted(
            &self,
            node: &Node,
        ) -> Result<Vec<(FileId, u64, u64)>> {
            let rows = node.file_table()?;
            let wanted = rows.iter().filter(|r| r.bytes == Bytes::Wanted);
            let mut wanted: Vec<_> = wanted.map(|r| (id(r), r.file.size)).collect();
            wanted.retain(|(f, _)| !locked(&self.view).collection.holds_back(&f.hash));
            let mut counted = Vec::new();
            let come = self
                .come(node, &wanted, &BTreeMap::new())
                .await
                .map_err(Fault::error)?;
            for ((file, size), come) in wanted.into_iter().zip(come) {
                let has = match self.opened().await? {
                    Some(_) => len(&self.stored_parts(file.hash).await?, size),
                    None => 0,
                };
                counted.push((file, come, has));
            }
            Ok(counted)
        }

        /// Every content of the store, once it has let go of what nobody needs.
        /// None if there is no store.
        pub(in crate::sync) async fn stored_after_collection(
            &self,
        ) -> Result<Option<BTreeSet<BlobHash>>> {
            let Some(store) = self.opened().await? else {
                return Ok(None);
            };
            // The run that begins next sees all rows of now. It is over when the
            // one after it begins.
            let mut runs = self.probe.runs.subscribe();
            let end = self.runs() + 2;
            runs.wait_for(|r| r.asked >= end).await?;
            let stored = store.blobs().list().hashes().await?;
            let stored = stored.into_iter().filter(|&h| h != Hash::EMPTY);
            let stored = stored.map(|h| BlobHash::from_bytes(*h.as_bytes()));
            Ok(Some(stored.collect()))
        }

        /// Something was said that no finished step of the driver has dealt
        /// with. A step hears the timer first and starts the copies last.
        fn is_told(&self) -> bool {
            let stopped = self.stopped.borrow();
            self.probe.rested.borrow().is_none_or(|dealt| {
                dealt.wake != *self.wake.borrow()
                    || dealt.due != stopped.due
                    || stopped.database.is_none() && dealt.times != stopped.times
            })
        }

        /// What the files still do by themselves. A file whose holder is away
        /// rests, and so does one that waits for the timer.
        pub(in crate::sync) fn moves(&self) -> Option<&'static str> {
            let exchange = self.exchange();
            let view = locked(&self.view);
            if !exchange.rests() {
                Some("a fetch")
            } else if view.clearing || !view.saving.is_empty() {
                Some("a copy")
            } else if !view.looking.is_empty() {
                Some("a look at a file of the person")
            } else if self.is_told() {
                Some("the driver of the files")
            } else {
                None
            }
        }

        pub(in crate::sync) fn leaves(&self) -> String {
            let Collection {
                given_up,
                leaving,
                hollow,
                ..
            } = &locked(&self.view).collection;
            let runs = self.runs();
            format!("given up {given_up:?}, leaving {leaving:?}, hollow {hollow:?}, run {runs}")
        }

        /// Wait until nothing moves and the store has nothing to give up. Its
        /// collection runs on real time, whatever the clock of a test says.
        pub(in crate::sync) async fn rests(&self, node: &Node) -> Result<()> {
            let mut changed = self.changed.subscribe();
            let mut rested = self.probe.rested.subscribe();
            let mut runs = self.probe.runs.subscribe();
            let mut from = self.runs();
            loop {
                changed.borrow_and_update();
                rested.borrow_and_update();
                runs.borrow_and_update();
                // A stopped driver cannot reload rows until go_on. It must
                // still finish its transfers, copies and collection below.
                let moves = if self.database_stopped() {
                    self.moves().is_some()
                } else {
                    node.files_move().is_some()
                };
                {
                    let view = locked(&self.view);
                    let Collection {
                        given_up,
                        leaving,
                        hollow,
                        ..
                    } = &view.collection;
                    // While the database or the file store refuses work,
                    // collect clears `given_up` but skips the other two.
                    let stopped = self.stopped.borrow().database.is_some();
                    let waits = stopped || view.faults.store.is_some();
                    let left = !waits && !(leaving.is_empty() && hollow.is_empty());
                    // Clearing an unused path after the first decision can
                    // leave a partial file for the second to give up. Both
                    // must begin here and decide, unless decisions are stopped.
                    let runs = runs.borrow();
                    let done = if waits {
                        runs.asked >= from + 2
                    } else {
                        runs.decided[0] > from
                    };
                    if moves || !given_up.is_empty() || left {
                        from = runs.asked;
                    } else if self.store.get().is_none() || done {
                        return Ok(());
                    }
                }
                tokio::select! {
                    result = changed.changed() => result?,
                    result = rested.changed() => result?,
                    result = runs.changed() => result?,
                }
            }
        }

        pub(in crate::sync) async fn stored_now(&self) -> Result<Vec<(BlobHash, u64)>> {
            match self.opened().await? {
                Some(_) => self.all_stored().await,
                None => Ok(Vec::new()),
            }
        }

        pub(in crate::sync) fn let_come(&self, pieces: Option<u64>) {
            self.probe.pieces.send_replace(pieces);
        }

        pub(in crate::sync) fn made_room(&self) -> usize {
            self.probe.made_room.load(Ordering::SeqCst)
        }

        pub(in crate::sync) fn set_room(&self) -> Option<i64> {
            match (*locked(&self.probe.disk))? {
                Disk::Free(free) => Some(free.checked_signed_diff(LEFT_FREE).unwrap()),
                Disk::Size(_) => None,
            }
        }

        /// So much more than the reserve is free, or less.
        pub(in crate::sync) fn set_free_room(&self, over: Option<i64>) {
            *locked(&self.probe.disk) =
                over.map(|over| Disk::Free(LEFT_FREE.saturating_add_signed(over)));
        }

        pub(in crate::sync) fn set_disk_size(&self, size: u64) {
            *locked(&self.probe.disk) = Some(Disk::Size(LEFT_FREE + size));
        }

        pub fn before_read(&self, path: &Path) -> impl FnOnce() + Send + 'static + use<> {
            let holds = self.probe.disk_holds.clone();
            let mut hung = locked(&self.probe.hung);
            let (hangs, says) = match &mut *hung {
                None => (true, None),
                Some(hung) if !path.starts_with(&hung.under) => (false, None),
                Some(hung) if hung.pass > 0 => {
                    hung.pass -= 1;
                    (false, None)
                }
                Some(hung) => (true, Some(hung.says.clone())),
            };
            move || {
                if let Some(says) = says {
                    says.send(()).ok();
                }
                if hangs {
                    drop(locked(&holds));
                }
            }
        }

        pub(in crate::sync) fn set_hung(
            &self,
            under: PathBuf,
            pass: usize,
        ) -> std::sync::mpsc::Receiver<()> {
            let (says, hears) = std::sync::mpsc::channel();
            *locked(&self.probe.hung) = Some(Hung { under, pass, says });
            hears
        }

        pub(in crate::sync) fn disk_holds(&self) -> Arc<Mutex<()>> {
            self.probe.disk_holds.clone()
        }

        pub(in crate::sync) async fn hold_driver(&self) -> tokio::sync::OwnedMutexGuard<()> {
            self.probe.driver_holds.clone().lock_owned().await
        }

        /// Whatever a test did to the files of the person is found out now.
        pub(in crate::sync) async fn look_at_all(self: &Arc<Self>, node: &Node) -> Result<()> {
            for hash in node.input(|s| s.store.contents_with_paths()).await? {
                self.look_at(hash).await?;
            }
            Ok(())
        }

        pub(in crate::sync) async fn clear_now(&self, node: &Arc<Node>) -> Result<()> {
            self.clear_checks(node).await.map_err(Fault::error)
        }

        pub(in crate::sync) fn set_stays(&self, stays: bool) {
            self.probe.stays.store(stays, Ordering::SeqCst);
        }

        pub(in crate::sync) fn before_next_copy(&self, change: Box<dyn FnOnce() + Send>) {
            *locked(&self.probe.before_copy) = Some(change);
        }

        pub(in crate::sync) fn after_next_copy(&self, change: Box<dyn FnOnce() + Send>) {
            *locked(&self.probe.after_copy) = Some(change);
        }

        /// Just after a start the store is still closed. Then this opens it, or
        /// a test would hear that nothing is in it. None if this device has
        /// not needed one yet. So these questions do not show whether the app
        /// itself opens its store after a start.
        async fn opened(&self) -> Result<Option<&FsStore>> {
            Ok(if self.store.get().is_some() || self.has_store() {
                Some(self.store().await?)
            } else {
                None
            })
        }

        /// By all files that the store has in full.
        async fn taken(&self) -> Result<u64> {
            let Some(store) = self.opened().await? else {
                return Ok(0);
            };
            let mut taken = 0;
            for hash in store.blobs().list().hashes().await? {
                if let BlobStatus::Complete { size } = store.blobs().status(hash).await? {
                    taken += size;
                }
            }
            Ok(taken)
        }
    }
}
