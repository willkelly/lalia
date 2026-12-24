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
use lalia_core::{Asked, Bytes, FileKey, FileRow, Save};
use lalia_proto::files::{Exchange, Fetch, FileId, Moment, clean_name};
use lalia_proto::ids::BlobHash;
use lalia_proto::sync_gate::FeatureLabel;

use super::*;

mod fetch;
mod give;
mod notes;
mod save;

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
}

/// What this device could not do itself. One timer tries all of it again.
#[derive(Default)]
struct Faults {
    store: Option<String>,
    saves: BTreeMap<FileKey, String>,
    /// The bytes should be here, but reading failed. Until it works, or the
    /// file is known to be gone, it is not offered.
    unread: BTreeSet<BlobHash>,
    /// Failed just now, and the driver has not heard of it.
    doubted: BTreeSet<BlobHash>,
    next: u64,
    tries: u32,
}

const FIRST_WAIT: u64 = 1_000;
const LAST_WAIT: u64 = 15 * 60_000;

impl Faults {
    fn any(&self) -> bool {
        self.store.is_some() || !self.saves.is_empty() || !self.unread.is_empty()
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
    /// The next read for another device fails, once.
    #[cfg(feature = "test-support")]
    read_fault: std::sync::atomic::AtomicBool,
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
        Self {
            dir,
            store: Default::default(),
            exchange: Mutex::new(Exchange::new(local, trust)),
            view: Mutex::default(),
            connections: Mutex::default(),
            wake: watch::Sender::default(),
            changed: watch::Sender::default(),
            #[cfg(feature = "test-support")]
            read_fault: Default::default(),
        }
    }

    async fn store(&self) -> Result<&FsStore> {
        self.store
            .get_or_try_init(|| async {
                let dir = self.dir.as_ref().context("this profile keeps no files")?;
                let mut options = Options::new(dir);
                // `sync_db` must hold against a power cut too.
                options.crash_consistency = CrashConsistency::PowerLoss;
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
    /// file and cannot read it now.
    async fn stored(&self, hash: BlobHash) -> Result<Option<u64>> {
        let blobs = self.store().await?.blobs();
        let size = match blobs.status(blob(hash)).await? {
            BlobStatus::Complete { size } => size,
            BlobStatus::NotFound | BlobStatus::Partial { .. } => return Ok(None),
        };
        let last = blobs.export_ranges(blob(hash), size.saturating_sub(1)..size);
        match last.concatenate().await {
            Ok(_) => Ok(Some(size)),
            Err(_) if self.is_deleted(hash, size) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Somebody deleted the store's own file. The store says only that it
    /// cannot read it. Small ones are in its database.
    fn is_deleted(&self, hash: BlobHash, size: u64) -> bool {
        let Some(dir) = &self.dir else { return false };
        let options = Options::new(dir);
        let path = options.path.data_path(&blob(hash));
        size > options.inline.max_data_inlined
            && std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
    }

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
                match exchange.moment(id) {
                    Moment::Fetching(from) => FileState::Fetching {
                        from,
                        done: view.done.get(&id).copied().unwrap_or_default(),
                    },
                    Moment::Waiting => FileState::Waiting,
                    Moment::NobodyHasIt => FileState::NobodyHasIt,
                    Moment::NobodyOnline => FileState::NobodyOnline,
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
            (Bytes::Here | Bytes::Local | Bytes::Barred, Save::Done { folder, name }) => {
                FileState::Saved(Path::new(folder).join(name))
            }
            (Bytes::Barred, _) => FileState::NoAccess,
        }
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

    /// Copy a file of this computer into the store, to be sent in this chat.
    /// It is durable before the message field shows it.
    pub async fn add_draft_file(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        path: PathBuf,
    ) -> Result<(u32, FileRef)> {
        let raw = path.file_name().context("not a file")?.to_string_lossy();
        let name = clean_name(&raw);
        let source = path.clone();
        let meta = self
            .tasks
            .blocking(move || std::fs::metadata(source))
            .await??;
        ensure!(meta.is_file(), "not a plain file");
        // Its comparison with the store must not miss these bytes.
        self.files_ready().await?;
        let store = self.files.store().await?;
        let added = store.blobs().add_path(path).temp_tag().await;
        let tag = added.map_err(|e| anyhow::anyhow!("read the file: {e:#}"))?;
        let hash = BlobHash::from_bytes(*tag.hash().as_bytes());
        // It may have changed since the question above.
        let size = self
            .files
            .stored(hash)
            .await?
            .context("lost while reading")?;
        store.sync_db().await?;
        let file = FileRef { hash, size, name };
        let saved = file.clone();
        let number = self
            .input(move |s| s.store.add_draft_file(chat, feature, &saved))
            .await?;
        Ok((number, file))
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

    /// Fetch a file that a message names, and save it in `folder` if given.
    pub async fn want_file(&self, key: FileKey, folder: Option<String>) -> Result<Asked> {
        let asked = self
            .input(move |s| s.store.want_file(&key, folder.as_deref()))
            .await?;
        self.files.try_again();
        Ok(asked)
    }

    pub async fn cancel_file(&self, key: FileKey) -> Result<()> {
        self.input(move |s| s.store.cancel_file(&key)).await
    }

    pub(super) fn start_files(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let files = self.files.clone();
        let clock = self.driver.clock.clone();
        let mut rows = self.state.lock().unwrap().store.watch_files();
        let mut wake = files.wake.subscribe();
        rows.mark_changed();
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
                }
            }
        });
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
            let doubt = !*checked || faults.store.is_some() || !faults.unread.is_empty();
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
    fn try_again(&self) {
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
        // written together. Without such rows the store stays closed.
        let held = rows.iter().filter(|r| r.bytes != Bytes::Wanted);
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
        let id = |row: &FileRow| FileId {
            chat: row.key.chat,
            hash: row.file.hash,
        };
        let mut wanted = Vec::new();
        for row in rows.iter().filter(|r| r.bytes == Bytes::Wanted) {
            if !wanted.iter().any(|&(file, _)| file == id(row)) {
                wanted.push((id(row), row.file.size));
            }
        }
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

    fn publish(&self, rows: Vec<FileRow>) {
        let mut view = locked(&self.view);
        let keys: BTreeSet<_> = rows.iter().map(|r| &r.key).collect();
        view.faults.saves.retain(|key, _| keys.contains(key));
        let held = rows.iter().filter(|r| r.bytes != Bytes::Wanted);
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
            .blocking(move || node.state.lock().unwrap().store.files())
            .await?
    }
}
