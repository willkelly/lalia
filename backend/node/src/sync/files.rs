//! Files of the chats (`doc/design/files.md`). The table in the core says
//! what is wanted, the exchange who has it, and the file store holds bytes.
//!
//! The exchange has a lock of its own, which is held for a moment only and
//! never while waiting. Whoever holds the node's lock may take it, not the
//! other way round.
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError, Weak};

use iroh::endpoint::Connection;
use iroh_blobs::api::blobs::BlobStatus;
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::store::fs::options::{CrashConsistency, Options};
use lalia_contract::FileRef;
use lalia_core::{Asked, Bytes, FileKey, FileRow, Save, SaveTo};
use lalia_proto::files::{Exchange, Fetch, FileId, LinkId, Moment, clean_name};
use lalia_proto::ids::BlobHash;
use lalia_proto::sync_gate::FeatureLabel;

use tokio::sync::mpsc;

use super::*;

mod collect;
#[cfg(test)]
mod collect_tests;
mod fetch;
mod give;
mod notes;
mod pictures;
mod save;

pub use collect::NoRoom;
use collect::{AskKeep, Collection, KeepAsked};
use fetch::PIECE;
pub(super) use give::Give;

/// How one use of a file stands now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileState {
    /// Waits in the message field.
    Draft,
    Fetching {
        from: DeviceId,
        done: u64,
    },
    Waiting,
    NobodyHasIt,
    NobodyOnline,
    /// Every device of the chat is online, and none has it.
    NobodyLeft,
    /// Those who have it have something else than the message says.
    Mismatch,
    /// Lalia's own store cannot be opened or refuses the bytes.
    StoreFault(String),
    Here,
    Saving,
    CannotSave(String),
    Saved(PathBuf),
    /// This device may not read the chat any more.
    NoAccess,
    /// The bytes are here, but reading them failed. It is tried again.
    Unreadable,
    /// It does not fit, and other files are given up for it.
    MakingRoom,
    /// It does not fit, and nothing can be given up.
    NoRoom(NoRoom),
}

/// What this device could not do itself. One timer tries all of it again.
#[derive(Default)]
struct Faults {
    store: Option<String>,
    saves: BTreeMap<FileKey, String>,
    /// The bytes should be here, but reading failed. Until it works, or the
    /// file is known to be gone, it is not offered.
    unread: BTreeSet<BlobHash>,
    /// These do not fit. None: room is being made.
    no_room: BTreeMap<FileId, Option<NoRoom>>,
    /// Failed just now, and the driver has not heard of it.
    doubted: BTreeSet<BlobHash>,
    next: u64,
    tries: u32,
}

const FIRST_WAIT: u64 = 1_000;
const LAST_WAIT: u64 = 15 * 60_000;

impl Faults {
    fn any(&self) -> bool {
        self.store.is_some()
            || !self.saves.is_empty()
            || !self.unread.is_empty()
            || !self.no_room.is_empty()
    }

    fn is_doubted(&self, hash: BlobHash) -> bool {
        self.unread.contains(&hash) || self.doubted.contains(&hash)
    }

    fn waits(&self, now: u64) -> bool {
        self.any() && self.next > now
    }

    /// Several of one round count once.
    fn failed(&mut self, now: u64) {
        if self.next <= now {
            let wait = FIRST_WAIT.saturating_mul(1 << self.tries.min(20));
            self.next = now.saturating_add(wait.min(LAST_WAIT));
            self.tries += 1;
        }
    }

    fn over(&mut self) {
        if !self.any() {
            *self = Self::default();
        }
    }

    /// A click could help.
    fn try_now(&mut self) {
        self.next = 0;
        self.tries = 0;
    }
}

/// What the person sees beside the rows. Nothing here is saved.
#[derive(Default)]
struct View {
    rows: Arc<Vec<FileRow>>,
    /// The store has what the rows say. Before that nothing is offered,
    /// fetched, saved or sent.
    checked: bool,
    done: BTreeMap<FileId, u64>,
    saving: BTreeSet<FileKey>,
    faults: Faults,
    /// Only the first doubt about a file is looked into at once. Later ones
    /// wait for the timer, or a bad disk would keep this device busy.
    looked: BTreeSet<BlobHash>,
    collection: Collection,
}

pub(crate) struct Files {
    dir: Option<PathBuf>,
    /// Opened with the first file.
    store: tokio::sync::OnceCell<FsStore>,
    exchange: Mutex<Exchange<Arc<Trust>>>,
    view: Mutex<View>,
    /// Connections for bytes, beside the Links. They end with them.
    connections: Mutex<Vec<Connection>>,
    /// Something may start or may have to be said.
    wake: watch::Sender<()>,
    changed: watch::Sender<u64>,
    /// The store asks here what to keep. The driver takes the other end.
    asks: (AskKeep, Mutex<Option<KeepAsked>>),
    decoding: tokio::sync::Mutex<()>,
    exchanging: tokio::sync::Mutex<()>,
    /// The next read for another device fails, once.
    #[cfg(feature = "test-support")]
    read_fault: std::sync::atomic::AtomicBool,
    /// What is free, instead of what the system says.
    #[cfg(feature = "test-support")]
    disk: Mutex<Option<collect::Disk>>,
    /// Happens between the judging of a file and its copy.
    #[cfg(feature = "test-support")]
    before_copy: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn blob(hash: BlobHash) -> iroh_blobs::Hash {
    iroh_blobs::Hash::from_bytes(*hash.as_bytes())
}

impl Files {
    pub(super) fn new(db: Option<&Path>, local: DeviceId, trust: Arc<Trust>) -> Self {
        let dir = db.map(|db| {
            let mut dir = db.as_os_str().to_owned();
            dir.push("-files");
            dir.into()
        });
        let (asks, asked) = mpsc::unbounded_channel();
        Self {
            dir,
            store: Default::default(),
            exchange: Mutex::new(Exchange::new(local, trust)),
            view: Mutex::default(),
            connections: Mutex::default(),
            wake: watch::Sender::default(),
            changed: watch::Sender::default(),
            asks: (asks, Mutex::new(Some(asked))),
            decoding: Default::default(),
            exchanging: Default::default(),
            #[cfg(feature = "test-support")]
            read_fault: Default::default(),
            #[cfg(feature = "test-support")]
            disk: Mutex::default(),
            #[cfg(feature = "test-support")]
            before_copy: Mutex::default(),
        }
    }

    async fn store(&self) -> Result<&FsStore> {
        self.store
            .get_or_try_init(|| async {
                let dir = self.dir.as_ref().context("this profile keeps no files")?;
                let mut options = Options::new(dir);
                // `sync_db` must hold against a power cut too.
                options.crash_consistency = CrashConsistency::PowerLoss;
                options.gc = Some(self.collection());
                FsStore::load_with_opts(dir.join("blobs.db"), options)
                    .await
                    .map_err(|e| anyhow::anyhow!("{e:#}"))
            })
            .await
    }

    fn exchange(&self) -> MutexGuard<'_, Exchange<Arc<Trust>>> {
        locked(&self.exchange)
    }

    #[cfg(feature = "test-support")]
    pub(super) fn rows(&self) -> Arc<Vec<FileRow>> {
        locked(&self.view).rows.clone()
    }

    #[cfg(feature = "test-support")]
    pub(super) fn fail_next_read(&self) {
        use std::sync::atomic::Ordering;
        self.read_fault.store(true, Ordering::SeqCst);
    }

    #[cfg(feature = "test-support")]
    pub(super) fn is_linked(&self, peer: DeviceId) -> bool {
        self.exchange().is_linked(peer)
    }

    #[cfg(feature = "test-support")]
    pub(super) fn has_outlived(&self) -> bool {
        self.exchange().has_outlived()
    }

    fn view_changed(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn exchange_changed(&self) {
        self.wake.send_replace(());
        self.view_changed();
    }

    pub(super) fn set_access(&self, trust: Arc<Trust>) {
        self.exchange().set_access(trust);
        self.exchange_changed();
    }

    /// The size of a file that the store has in full. An error if it has the
    /// file and cannot read it now. After `sync_db` this holds: what a run of
    /// the store deletes under a file that is just added is deleted by then.
    async fn stored(&self, hash: BlobHash) -> Result<Option<u64>> {
        let Some(size) = self.whole(hash).await? else {
            return Ok(None);
        };
        let blobs = self.store().await?.blobs();
        let last = blobs.export_ranges(blob(hash), size.saturating_sub(1)..size);
        last.concatenate().await?;
        Ok(Some(size))
    }

    /// The same, but the store does not have to read it. Right after a file
    /// was added again, the store can still have an older copy of it open that
    /// somebody has cut.
    async fn whole(&self, hash: BlobHash) -> Result<Option<u64>> {
        let blobs = self.store().await?.blobs();
        let size = match blobs.status(blob(hash)).await? {
            BlobStatus::Complete { size } => size,
            BlobStatus::NotFound | BlobStatus::Partial { .. } => return Ok(None),
        };
        // Reading alone would not tell: an open file can be read to its end.
        if self.is_damaged(hash, size) {
            locked(&self.view).collection.hollow.insert(hash, size);
            return Ok(None);
        }
        Ok(Some(size))
    }

    /// Where the store has the bytes of this file. None if it is so small that
    /// they are in its database. The path is right for the same reason as in
    /// `is_damaged`.
    fn copy_path(&self, hash: BlobHash, size: u64) -> Option<PathBuf> {
        let Options { path, inline, .. } = Options::new(self.dir.as_ref()?);
        (size > inline.max_data_inlined).then(|| path.data_path(&blob(hash)))
    }

    /// Somebody deleted or cut what the store wrote for this file: its bytes,
    /// or the hashes of a large one. The store says only that it cannot read
    /// it. What is small is in its database.
    ///
    /// The paths are right only for the options that the store is opened with.
    /// `a_giver_whose_copy_vanished_says_so` fails if a new version of the
    /// library puts its files elsewhere.
    fn is_damaged(&self, hash: BlobHash, size: u64) -> bool {
        let Some(dir) = &self.dir else { return false };
        let Options { path, inline, .. } = Options::new(dir);
        let copy = self.copy_path(hash, size);
        let hash = blob(hash);
        // Two hashes for each piece but the first.
        let hashes = size.div_ceil(PIECE).saturating_sub(1) * 64;
        let short = |path: PathBuf, len: u64| match std::fs::symlink_metadata(path) {
            Ok(meta) => meta.len() < len,
            Err(e) => e.kind() == ErrorKind::NotFound,
        };
        copy.is_some_and(|copy| short(copy, size))
            || hashes > inline.max_outboard_inlined && short(path.outboard_path(&hash), hashes)
    }

    /// Those that this device gives files to.
    fn close_connections(&self, peer: DeviceId) {
        locked(&self.connections).retain(|conn| {
            let ends = conn.remote_id().as_bytes() == peer.as_bytes();
            if ends {
                conn.close(0u32.into(), b"link ended");
            }
            !ends
        });
    }

    fn state(&self, row: &FileRow, view: &View, exchange: &Exchange<Arc<Trust>>) -> FileState {
        if let Some(fault) = &view.faults.store
            && (row.bytes == Bytes::Wanted
                || !view.checked && matches!(row.save, Save::Asked { .. }))
        {
            return FileState::StoreFault(fault.clone());
        }
        match (row.bytes, &row.save) {
            (Bytes::Draft, _) => FileState::Draft,
            (Bytes::Wanted, _) => {
                let id = FileId {
                    chat: row.key.chat,
                    hash: row.file.hash,
                };
                if view.collection.holds_back(&id.hash) {
                    return FileState::Waiting;
                }
                match view.faults.no_room.get(&id) {
                    Some(Some(no_room)) => return FileState::NoRoom(*no_room),
                    Some(None) => return FileState::MakingRoom,
                    None => {}
                }
                match exchange.moment(id) {
                    Moment::Fetching(from) => FileState::Fetching {
                        from,
                        done: view.done.get(&id).copied().unwrap_or_default(),
                    },
                    Moment::Waiting => FileState::Waiting,
                    Moment::NobodyHasIt => FileState::NobodyHasIt,
                    Moment::NobodyOnline => FileState::NobodyOnline,
                    Moment::NobodyLeft => FileState::NobodyLeft,
                    Moment::Mismatch => FileState::Mismatch,
                }
            }
            (Bytes::Here | Bytes::Local, Save::No) if view.faults.is_doubted(row.file.hash) => {
                FileState::Unreadable
            }
            (Bytes::Here | Bytes::Local, Save::No) => FileState::Here,
            (Bytes::Here | Bytes::Local, Save::Asked { .. }) => {
                match view.faults.saves.get(&row.key) {
                    Some(reason) => FileState::CannotSave(reason.clone()),
                    None => FileState::Saving,
                }
            }
            // What lies outside Lalia belongs to the person.
            (_, Save::Done { folder, name }) => FileState::Saved(Path::new(folder).join(name)),
            // Only saved files are gone.
            (Bytes::Barred | Bytes::Gone, _) => FileState::NoAccess,
        }
    }
}

fn id(row: &FileRow) -> FileId {
    FileId {
        chat: row.key.chat,
        hash: row.file.hash,
    }
}

impl Node {
    /// Grows when `files` could answer something else.
    pub fn watch_files(&self) -> watch::Receiver<u64> {
        self.files.changed.subscribe()
    }

    /// The files of these chats that are kept, wanted or not sent yet.
    pub fn files(&self, chats: &[AudienceId]) -> Vec<(FileRow, FileState)> {
        let exchange = self.files.exchange();
        let view = locked(&self.files.view);
        let rows = view.rows.iter().filter(|r| chats.contains(&r.key.chat));
        rows.map(|r| (r.clone(), self.files.state(r, &view, &exchange)))
            .collect()
    }

    /// Wait until the store is known to have what the rows say. A message
    /// must not name a file that this device lost.
    pub async fn files_ready(&self) -> Result<()> {
        let mut changed = self.watch_files();
        loop {
            {
                let view = locked(&self.files.view);
                if view.checked {
                    return Ok(());
                }
                if let Some(fault) = &view.faults.store {
                    anyhow::bail!("{fault}");
                }
            }
            changed.changed().await?;
        }
    }

    pub async fn remove_draft_file(&self, number: u32) -> Result<()> {
        self.input(move |s| s.store.remove_draft_file(number)).await
    }

    /// Fetch a file that a message names, and save it if a place is given.
    pub async fn want_file(&self, key: FileKey, to: Option<SaveTo>) -> Result<Asked> {
        let asked = self
            .input(move |s| s.store.want_file(&key, to.as_ref()))
            .await?;
        self.files.try_again();
        Ok(asked)
    }

    /// How much room files of others may take here, or None for as much as
    /// there is, and how much own ones take beside them.
    pub async fn file_room(&self) -> Result<(Option<u64>, u64)> {
        self.input(|s| Ok((s.store.file_limit()?, s.store.own_files()?)))
            .await
    }

    pub async fn set_file_limit(&self, limit: Option<u64>) -> Result<()> {
        self.input(move |s| s.store.set_file_limit(limit)).await?;
        self.files.try_again();
        Ok(())
    }

    pub async fn cancel_file(&self, key: FileKey) -> Result<()> {
        self.input(move |s| s.store.cancel_file(&key)).await
    }

    pub(super) fn start_files(self: &Arc<Self>) -> Result<(), Ended> {
        let weak = Arc::downgrade(self);
        let files = self.files.clone();
        let clock = self.driver.clock.clone();
        let mut rows = self.state.lock()?.store.watch_files();
        let mut wake = files.wake.subscribe();
        rows.mark_changed();
        let mut asked = locked(&files.asks.1).take().expect("started once");
        self.tasks.spawn(async move {
            loop {
                wake.borrow_and_update();
                let changed = rows.has_changed().unwrap_or(false);
                rows.borrow_and_update();
                let Some(node) = weak.upgrade() else { return };
                let now = clock.now();
                files.step(&node, changed, now).await;
                drop(node);
                let due = files.next_due(now);
                let later = async {
                    match due {
                        Some(at) => clock.until(at).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    result = rows.changed() => {
                        if result.is_err() { return }
                        rows.mark_changed();
                    }
                    _ = wake.changed() => {}
                    () = later => {}
                    Some(answer) = asked.recv() => {
                        let Some(node) = weak.upgrade() else { return };
                        let keep = files.collect(&node).await;
                        // What the last run gave up may be fetched now.
                        rows.mark_changed();
                        // Nobody waits for it: the store is closing.
                        answer.send(keep).ok();
                    }
                }
            }
        });
        Ok(())
    }
}

impl Files {
    async fn step(self: &Arc<Self>, node: &Arc<Node>, changed: bool, now: u64) {
        let (waits, due) = {
            let mut view = locked(&self.view);
            let View {
                checked,
                faults,
                looked,
                ..
            } = &mut *view;
            let doubted = std::mem::take(&mut faults.doubted);
            if !doubted.is_empty() {
                // Whoever asks when it is tried again hears of the new wait.
                self.view_changed();
            }
            for hash in doubted {
                faults.unread.insert(hash);
                if looked.insert(hash) {
                    faults.next = 0;
                } else {
                    faults.failed(now);
                }
            }
            let waits = faults.waits(now);
            let doubt = !*checked
                || faults.store.is_some()
                || !faults.unread.is_empty()
                || !faults.no_room.is_empty();
            (waits, !waits && doubt)
        };
        if (changed || due)
            && let Err(error) = self.reload(node, waits, now).await
        {
            tracing::error!(?error, "read the table of files");
        }
        {
            let mut view = locked(&self.view);
            if view.checked && !view.faults.waits(now) && view.faults.store.take().is_some() {
                // From now on a file may wait for its sources only.
                self.exchange_changed();
            }
            if !view.checked || view.faults.store.is_some() {
                return;
            }
        }
        while let Some(fetch) = {
            let mut exchange = self.exchange();
            exchange.next_fetch()
        } {
            self.start_fetch(node, fetch);
        }
        self.start_saves(node, now);
    }

    pub(super) fn next_due(&self, now: u64) -> Option<u64> {
        let view = locked(&self.view);
        view.faults.waits(now).then_some(view.faults.next)
    }

    fn store_failed(&self, now: u64, reason: String) {
        let mut view = locked(&self.view);
        view.faults.store = Some(reason);
        view.faults.failed(now);
    }

    /// A click of the person ends every wait that it could help.
    pub(super) fn try_again(&self) {
        self.exchange().retry();
        locked(&self.view).faults.try_now();
        self.exchange_changed();
    }

    async fn reload(&self, node: &Arc<Node>, waits: bool, now: u64) -> Result<()> {
        let mut rows = self.read_table(node).await?;
        let (checked, failed, unread) = {
            let view = locked(&self.view);
            let faults = &view.faults;
            (view.checked, faults.store.is_some(), faults.unread.clone())
        };
        if !checked && waits {
            // Only the rows are shown.
            self.publish(rows);
            return Ok(());
        }
        // At the start every file is in doubt: the store and the rows were not
        // written together. Without such rows only a store that is already
        // there is opened, below.
        let held = rows.iter().filter(|r| r.bytes.should_be_here());
        let held = held.map(|r| r.file.hash);
        let doubted: BTreeSet<_> = held.filter(|h| !checked || unread.contains(h)).collect();
        if !waits && !doubted.is_empty() {
            if let Err(error) = self.store().await {
                tracing::error!(?error, "open the file store");
                self.store_failed(
                    now,
                    format!("Files cannot be opened on this device: {error:#}"),
                );
                self.publish(rows);
                return Ok(());
            }
            let (lost, unread) = self.look(&doubted).await;
            if !lost.is_empty() {
                node.input(move |s| {
                    let mut lost = lost.into_iter();
                    lost.try_for_each(|hash| s.store.file_lost(hash))
                })
                .await?;
                rows = self.read_table(node).await?;
            }
            let faults = &mut locked(&self.view).faults;
            faults.unread.retain(|hash| !doubted.contains(hash));
            if !unread.is_empty() {
                faults.unread.extend(unread);
                faults.failed(now);
            }
        }
        if !checked {
            match self.find_strays(node).await {
                Ok(false) => {}
                Ok(true) => rows = self.read_table(node).await?,
                Err(error) => {
                    tracing::error!(?error, "look for files that the table does not know");
                    self.store_failed(now, format!("{error:#}"));
                    self.publish(rows);
                    return Ok(());
                }
            }
            let mut view = locked(&self.view);
            view.checked = true;
            view.faults.store = None;
            view.faults.over();
        }
        // Only then can the store have a file that a row waits for.
        if !waits && (!checked || failed) {
            match self.found(&rows).await {
                Ok(found) if found.is_empty() => {}
                Ok(found) => {
                    node.input(move |s| {
                        let mut found = found.into_iter();
                        found.try_for_each(|(hash, size)| s.store.file_found(hash, size))
                    })
                    .await?;
                    rows = self.read_table(node).await?;
                }
                Err(error) => {
                    tracing::error!(?error, "look into the file store");
                    self.store_failed(now, format!("{error:#}"));
                }
            }
        }
        let wanted = self.that_fit(node, &rows, now).await?;
        let here = rows.iter().filter(|r| r.bytes == Bytes::Here).map(id);
        let mut exchange = self.exchange();
        let view = locked(&self.view);
        let here = here.filter(|f| !view.faults.is_doubted(f.hash)).collect();
        drop(view);
        exchange.set_here(here);
        exchange.set_wanted(wanted);
        drop(exchange);
        self.publish(rows);
        Ok(())
    }

    /// The table can be older than the store. Then it learns here which files
    /// its items name. True if there were any that it did not know.
    async fn find_strays(&self, node: &Arc<Node>) -> Result<bool> {
        let made = |dir: &PathBuf| dir.join("blobs.db").exists();
        if !self.dir.as_ref().is_some_and(made) {
            return Ok(false);
        }
        let stored = self.all_stored().await?;
        if !node
            .input(move |s| s.store.set_stored_files(&stored))
            .await?
        {
            return Ok(false);
        }
        locked(&self.view).collection.strays = Some(Default::default());
        let mut next = Some(0);
        while let Some(after) = next {
            next = node.input(move |s| s.store.find_stray_files(after)).await?;
        }
        Ok(true)
    }

    fn publish(&self, rows: Vec<FileRow>) {
        let mut view = locked(&self.view);
        let keys: BTreeSet<_> = rows.iter().map(|r| &r.key).collect();
        view.faults.saves.retain(|key, _| keys.contains(key));
        let held = rows.iter().filter(|r| r.bytes.should_be_here());
        let held: BTreeSet<_> = held.map(|r| r.file.hash).collect();
        view.faults.unread.retain(|hash| held.contains(hash));
        view.faults.over();
        drop(keys);
        view.rows = Arc::new(rows);
        drop(view);
        self.exchange_changed();
    }

    /// The wanted files that the store has in full. Those with a noted way are
    /// here, so nobody has to give them again.
    async fn found(&self, rows: &[FileRow]) -> Result<BTreeSet<(BlobHash, u64)>> {
        let mut found = BTreeSet::new();
        for row in rows.iter().filter(|r| r.bytes == Bytes::Wanted) {
            let FileRef { hash, size, .. } = row.file;
            if self.stored(hash).await? == Some(size) {
                found.insert((hash, size));
            }
        }
        if !found.is_empty() {
            // A fetch may just have ended and not have done this yet.
            self.store().await?.sync_db().await?;
        }
        Ok(found)
    }

    /// Which of these files are gone, and which cannot be read now. One bad
    /// file does not hold up the others.
    async fn look(&self, files: &BTreeSet<BlobHash>) -> (Vec<BlobHash>, Vec<BlobHash>) {
        let (mut lost, mut unread) = (Vec::new(), Vec::new());
        for &hash in files {
            match self.stored(hash).await {
                Ok(Some(_)) => {}
                Ok(None) => lost.push(hash),
                Err(error) => {
                    tracing::error!(?error, "read a file of the store");
                    unread.push(hash);
                }
            }
        }
        (lost, unread)
    }

    async fn read_table(&self, node: &Arc<Node>) -> Result<Vec<FileRow>> {
        let node = node.clone();
        let tasks = node.tasks.clone();
        tasks
            .blocking(move || node.state.lock()?.store.files())
            .await?
    }
}
