//! Files of the chats (`doc/design/files.md`). The table in the core says
//! what is wanted, the exchange who has it, and the file store holds bytes.
//!
//! The exchange has a lock of its own, which is held for a moment only and
//! never while waiting. Whoever holds the node's lock may take it, not the
//! other way round.
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use iroh::endpoint::Connection;
use iroh_blobs::api::blobs::BlobStatus;
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::store::fs::options::{CrashConsistency, Options};
use lalia_contract::FileRef;
use lalia_core::{
    Asked, Bytes, FileKey, FileRow, FolderUse, PathState, Save, SaveTo, SharedContent,
};
use lalia_proto::files::{Exchange, Fetch, FileId, LinkId, Moment, Turn, clean_name};
use lalia_proto::ids::BlobHash;
use lalia_proto::sync_gate::FeatureLabel;

use tokio::sync::mpsc;

use super::*;
use crate::own_folder::disk_of_folder;

mod collect;
#[cfg(test)]
mod collect_tests;
mod fetch;
#[cfg(unix)]
mod film;
mod give;
pub(crate) mod in_place;
mod notes;
mod observe;
mod pictures;
mod save;

pub use collect::NoRoom;
use collect::{AskKeep, Collection, KeepAsked};
use fetch::PIECE;
pub(super) use give::Give;
pub use in_place::LeftFiles;

/// How one use of a file stands now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileState {
    /// Waits in the message field.
    Draft,
    Fetching {
        from: DeviceId,
        done: u64,
        /// The disk of that device has not answered it.
        waits: bool,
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
    /// The same. It is given from where it lies, and nobody else in the chat
    /// has got it yet.
    OnlyHere,
    /// It is not where it was sent from any more.
    Moved,
    /// The disk on which it lies does not answer.
    DiskAway,
    Saving,
    CannotSave(String),
    /// This folder of the person is not there, or its disk. It waits for a
    /// click, and what comes out of a share also for the timer.
    NotThere(PathBuf),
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

/// Why a file step of this device failed. Each kind has its own wait in the
/// one timer (`doc/design/files.md` 3).
enum Fault {
    /// The store of the files, or a folder for copies.
    Folder(anyhow::Error),
    /// A commit or a read of the table. It is stopped work of the node by now.
    Database(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for Fault {
    fn from(error: E) -> Self {
        Self::Folder(error.into())
    }
}

impl Fault {
    fn error(self) -> anyhow::Error {
        match self {
            Self::Folder(error) | Self::Database(error) => error,
        }
    }
}

/// What the writer tells the driver of the files.
#[derive(Default)]
struct Stopped {
    /// A step could not be saved or read. None: it may be tried again.
    database: Option<String>,
    /// How often that was so. One can come and go between two looks.
    times: u64,
    /// How often the wait for the folders was over.
    due: u64,
}

/// What the folders of the files refused.
#[derive(Default)]
struct Faults {
    store: Option<String>,
    saves: BTreeMap<FileKey, SaveFault>,
    /// The bytes should be here, but reading failed. Until it works, or the
    /// file is known to be gone, it is not offered.
    unread: BTreeSet<BlobHash>,
    /// These do not fit. None: room is being made.
    no_room: BTreeMap<FileId, Option<NoRoom>>,
    /// Failed just now, and the driver has not heard of it.
    doubted: BTreeSet<BlobHash>,
    /// Until the timer is due or a click could help.
    waits: bool,
}

/// Why the timer tries a copy again.
enum SaveFault {
    Refused(String),
    /// The folder of a share is not there. Who follows it does not click.
    NotThere,
}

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

    fn waits(&self) -> bool {
        self.any() && self.waits
    }
}

/// A content of this person that is given from its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lying {
    /// The best of its places.
    state: PathState,
    /// The store has it too and gives it.
    stored: bool,
}

/// What the person sees beside the rows. Nothing here is saved.
#[derive(Default)]
struct View {
    rows: Arc<Vec<FileRow>>,
    /// All that lies outside the store, sent or in an own shared folder.
    lying: BTreeMap<BlobHash, Lying>,
    /// The store has what the rows say. Before that nothing is offered,
    /// fetched, saved or sent.
    checked: bool,
    done: BTreeMap<FileId, u64>,
    saving: BTreeSet<FileKey>,
    /// The start still looks for copies that the last run left unfinished.
    clearing: bool,
    faults: Faults,
    /// Folders chosen for one file that the last look did not find. Only a
    /// click looks again.
    not_there: BTreeSet<String>,
    /// How often somebody clicked.
    clicks: u64,
    /// Only the first doubt about a file is looked into at once. Later ones
    /// wait for the timer, or a bad disk would keep this device busy.
    looked: BTreeSet<BlobHash>,
    collection: Collection,
    /// Files of the person that somebody asked for and that were not there.
    looking: BTreeSet<BlobHash>,
    /// What of `Stopped` the driver has dealt with.
    times: u64,
    due: u64,
}

pub(crate) struct Files {
    dir: Option<PathBuf>,
    /// Opened with the first file.
    store: Arc<tokio::sync::OnceCell<FsStore>>,
    closed: Arc<AtomicBool>,
    exchange: Mutex<Exchange<Arc<Trust>>>,
    view: Mutex<View>,
    /// Connections for bytes, beside the Links. They end with them.
    connections: Mutex<Vec<Connection>>,
    /// Something may start or may have to be said.
    wake: watch::Sender<u64>,
    changed: watch::Sender<u64>,
    stopped: watch::Sender<Stopped>,
    /// The store asks here what to keep. The driver takes the other end.
    asks: (AskKeep, Mutex<Option<KeepAsked>>),
    films: collect::Films,
    /// Each may hold a large picture in memory, so one at a time for all that
    /// lies on the same disks. One that hangs holds up only its disk.
    decoding: in_place::Lanes<BTreeSet<String>>,
    choosing: in_place::Lanes<String>,
    exchanging: in_place::Lanes<u32>,
    reading: in_place::Lanes<String>,
    /// A disk thread removing a copy may outlive the node. The next node
    /// must wait for it before writing at the same path.
    copying: &'static in_place::Lanes<String>,
    /// Read between the check values of a file that stays where it is and the
    /// message or draft that names it.
    placing: Arc<tokio::sync::RwLock<()>>,
    disks: in_place::Disks,
    node: OnceLock<Weak<Node>>,
    probe: observe::Probe,
}

pub(super) fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn blob(hash: BlobHash) -> iroh_blobs::Hash {
    iroh_blobs::Hash::from_bytes(*hash.as_bytes())
}

/// The one place that says what lies outside the store and how it stands.
fn lying(rows: &[FileRow], shared: &[SharedContent]) -> BTreeMap<BlobHash, Lying> {
    let mut lying: BTreeMap<_, Lying> = BTreeMap::new();
    let sent = rows.iter().map(|r| (r.file.hash, r.lies, r.stored));
    // What the store has in full, a row names.
    let shared = shared.iter().map(|c| (c.hash, c.lies, false));
    for (hash, state, stored) in sent.chain(shared) {
        let Some(state) = state else { continue };
        let known = lying.entry(hash).or_insert(Lying { state, stored });
        known.state = known.state.min(state);
        known.stored |= stored;
    }
    lying
}

impl Files {
    pub(super) fn new(db: Option<&Path>, local: DeviceId, trust: Arc<Trust>) -> Self {
        static COPYING: OnceLock<in_place::Lanes<String>> = OnceLock::new();
        let dir = db.map(|db| {
            let mut dir = db.as_os_str().to_owned();
            dir.push("-files");
            dir.into()
        });
        let (asks, asked) = mpsc::unbounded_channel();
        Self {
            dir,
            store: Default::default(),
            closed: Default::default(),
            exchange: Mutex::new(Exchange::new(local, trust)),
            view: Mutex::default(),
            connections: Mutex::default(),
            wake: watch::Sender::default(),
            changed: watch::Sender::default(),
            stopped: watch::Sender::default(),
            asks: (asks, Mutex::new(Some(asked))),
            films: Default::default(),
            decoding: Default::default(),
            choosing: Default::default(),
            exchanging: Default::default(),
            copying: COPYING.get_or_init(Default::default),
            reading: Default::default(),
            placing: Default::default(),
            disks: Default::default(),
            node: OnceLock::new(),
            probe: Default::default(),
        }
    }

    /// The opening goes on when nobody waits for it any more. Broken off, it
    /// would hold the lock of its database for a moment longer, and a start
    /// just after this end could not open the files.
    pub(super) async fn store(&self) -> Result<&FsStore> {
        if self.store.get().is_none() {
            let dir = self.dir.as_ref().context("this profile keeps no files")?;
            let db = dir.join("blobs.db");
            let mut options = Options::new(dir);
            // `sync_db` must hold against a power cut too.
            options.crash_consistency = CrashConsistency::PowerLoss;
            options.gc = Some(self.collection());
            let (store, closed) = (self.store.clone(), self.closed.clone());
            let opening = tokio::spawn(async move {
                let open = || async {
                    anyhow::ensure!(!closed.load(Ordering::SeqCst), "closing");
                    let opened = FsStore::load_with_opts(db, options).await;
                    opened.map_err(|e| anyhow::anyhow!("{e:#}"))
                };
                store.get_or_try_init(open).await.map(|_| ())
            });
            opening.await??;
        }
        self.store.get().context("closing")
    }

    /// Also one that is just being opened. No other is opened after this.
    /// Only the end of the node may ask for this: a router also ends when its
    /// endpoint closed by itself, and the next one gives the same files.
    pub(super) async fn close_store(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let none = || async { Err(()) };
        if let Ok(store) = self.store.get_or_try_init(none).await
            && let Err(error) = store.shutdown().await
        {
            tracing::error!(?error, "close the file store");
        }
    }

    /// `resume` starts it again, like all other stopped work of the node.
    pub(super) fn stop(&self, why: &str) {
        self.is_refused(true);
        self.stopped.send_modify(|s| {
            s.database = Some(why.to_owned());
            s.times += 1;
        });
        self.is_refused(false);
        self.view_changed();
    }

    pub(super) fn go_on(&self) {
        self.stopped.send_modify(|s| s.database = None);
        self.view_changed();
    }

    fn set_waits(&self, waits: bool) {
        locked(&self.view).faults.waits = waits;
    }

    /// The timer is due for what the folders refused.
    pub(super) fn try_folders(&self) {
        self.stopped.send_modify(|s| s.due += 1);
    }

    fn exchange(&self) -> MutexGuard<'_, Exchange<Arc<Trust>>> {
        locked(&self.exchange)
    }

    pub(super) fn view_changed(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn exchange_changed(&self) {
        self.wake.send_modify(|n| *n = n.wrapping_add(1));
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
        let database = self.stopped.borrow().database.clone();
        if let Some(fault) = view.faults.store.clone().or(database)
            && (row.bytes == Bytes::Wanted
                || !view.checked && matches!(row.save, Save::Asked { .. }))
        {
            return FileState::StoreFault(fault);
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
                        waits: exchange.disk_waits(from),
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
            (Bytes::Here, Save::No) if row.lies.is_some() && !row.stored && !row.given => {
                FileState::OnlyHere
            }
            (Bytes::Here | Bytes::Local, Save::No) => FileState::Here,
            (Bytes::Here | Bytes::Local, Save::Asked { folder, .. }) => {
                match view.faults.saves.get(&row.key) {
                    Some(SaveFault::Refused(reason)) => FileState::CannotSave(reason.clone()),
                    Some(SaveFault::NotThere) => FileState::NotThere(folder.into()),
                    None if view.not_there.contains(folder) => FileState::NotThere(folder.into()),
                    None => FileState::Saving,
                }
            }
            // What lies outside Lalia belongs to the person.
            (_, Save::Done { folder, name }) => FileState::Saved(Path::new(folder).join(name)),
            (Bytes::Gone, _) if row.lies == Some(PathState::Away) => FileState::DiskAway,
            (Bytes::Gone, _) if row.lies.is_some() => FileState::Moved,
            // Only saved files are gone.
            (Bytes::Barred | Bytes::Gone, _) => FileState::NoAccess,
        }
    }
}

fn turn(key: &FileKey) -> Turn {
    match FolderUse::of(key) {
        None => Turn::First,
        Some(FolderUse {
            followed: false, ..
        }) => Turn::Chosen,
        Some(_) => Turn::Followed,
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

    /// The name of a file, clean as in its row and on the disk. None as long as
    /// its item is not here, or if this device may not read it. A film of a
    /// shared folder is named by the list, and once it is wanted by its use.
    pub async fn posted_name(&self, key: &FileKey) -> anyhow::Result<Option<String>> {
        let listed = self.listed_film(key);
        let key = key.clone();
        let file = self.input(move |s| {
            let own = film::own_film(s, &key)?.map(|(_, file)| file.path);
            Ok((s.store.named_file(&key)?, own))
        });
        let (file, own) = file.await?;
        let name = file.map(|file| file.name).or_else(|| {
            let path = listed.map(|file| file.path).or(own)?;
            Some(path.rsplit('/').next()?.to_owned())
        });
        Ok(name.map(|name| clean_name(&name)))
    }

    /// Whether a room with this film ends: its message is deleted, or its
    /// folder is no longer shared. A film that a shared folder has no more
    /// ends no room.
    pub async fn is_film_over(&self, key: &FileKey) -> anyhow::Result<bool> {
        Ok(self.posted_name(key).await?.is_none() && !self.is_in_known_folder(key))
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
    /// must not name a file that this device lost. An error if this device
    /// closes before.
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
            self.barrier().await?;
            changed.changed().await?;
        }
    }

    /// Before a message names these. One that waits for it where the person
    /// has it may have changed since.
    pub async fn look_before_send(&self, files: Vec<(BlobHash, String)>) -> Result<()> {
        for (hash, name) in files {
            let uses = self.input(move |s| s.store.uses_of_file(hash)).await?;
            let lies = uses.iter().any(|r| r.lies.is_some() && !r.stored);
            ensure!(
                !lies || self.files.look_at(hash).await?,
                "{name} has changed or is gone. Choose it again."
            );
        }
        Ok(())
    }

    pub async fn remove_draft_file(&self, number: u32) -> Result<()> {
        self.save_input(move |s| s.store.remove_draft_file(number))
            .await
    }

    /// Fetch a file that a message names, and save it if a place is given.
    pub async fn want_file(&self, key: FileKey, to: Option<SaveTo>) -> Result<Asked> {
        let disk = match &to {
            Some(SaveTo {
                folder,
                is_own: false,
            }) => {
                // A look that fails must not count as "nothing was there".
                let at = PathBuf::from(folder);
                let look = in_place::apart(move || disk_of_folder(&at));
                (look.await?).with_context(|| format!("Cannot look at {folder}"))?
            }
            _ => None,
        };
        let disk = disk.and_then(|disk| disk.into_os_string().into_string().ok());
        let asked = self
            .save_input(move |s| s.store.want_file(&key, to.as_ref(), disk.as_deref()))
            .await?;
        self.try_files_again().await?;
        Ok(asked)
    }

    /// How much room files of others may take here, or None for as much as
    /// there is, and how much own ones take beside them.
    pub async fn file_room(&self) -> Result<(Option<u64>, u64)> {
        self.input(|s| Ok((s.store.file_limit()?, s.store.own_files()?)))
            .await
    }

    pub async fn set_file_limit(&self, limit: Option<u64>) -> Result<()> {
        self.save_input(move |s| s.store.set_file_limit(limit))
            .await?;
        self.try_files_again().await
    }

    pub async fn cancel_file(&self, key: FileKey) -> Result<()> {
        self.save_input(move |s| s.store.cancel_file(&key)).await
    }

    /// Something that a person saves. A failure is told to them, and they do
    /// it again.
    pub(super) async fn save_input<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.input(move |s| {
            let before = s.store.changes();
            let result = run(s)?;
            s.saved(s.store.changes() > before, None);
            Ok(result)
        })
        .await
    }

    /// A step of the files themselves. A failure is stopped work of the node.
    async fn file_input<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T, Fault> {
        let run = |s: &mut State| run(s).inspect_err(|error| s.stall(WorkItem::Files, error));
        self.save_input(run).await.map_err(Fault::Database)
    }

    /// A step on the way to another one. Its commit does not show that the
    /// database works: on a disk with a little room this one goes well each
    /// time and the last one does not.
    async fn file_note<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T, Fault> {
        let run = |s: &mut State| {
            let before = s.store.changes();
            let done = run(s).inspect_err(|error| s.stall(WorkItem::Files, error))?;
            if s.store.changes() > before {
                s.files.has_noted();
            }
            Ok(done)
        };
        self.input(run).await.map_err(Fault::Database)
    }

    /// A click of the person ends every wait that it could help.
    pub(super) async fn try_files_again(&self) -> Result<()> {
        self.files.exchange().retry();
        {
            let mut view = locked(&self.files.view);
            view.clicks += 1;
            view.not_there.clear();
        }
        self.input(|s| {
            s.files.set_waits(false);
            s.retry.folders_work();
            Ok(())
        })
        .await?;
        self.files.exchange_changed();
        Ok(())
    }

    /// A folder refused something, and the reason is noted. The writer orders
    /// this against a click and against what goes well, so nothing can wait
    /// without the timer.
    async fn folder_failed(&self) {
        self.folders(|s| {
            s.files.set_waits(true);
            s.retry.folder_fault();
        })
        .await;
    }

    /// Something ended well while `own` of the running fetches and copies are
    /// its own. The wait is over once no folder fault is left. While others
    /// run, that says nothing: right after a try everything runs.
    async fn folder_worked(&self, own: usize) {
        self.folders(move |s| {
            let fetches = s.files.exchange().running();
            let view = locked(&s.files.view);
            if view.faults.any() || fetches + view.saving.len() > own {
                return;
            }
            drop(view);
            s.files.set_waits(false);
            s.retry.folders_work();
        })
        .await;
    }

    async fn folders(&self, run: impl FnOnce(&mut State) + Send + 'static) {
        let told = self.input(|s| {
            run(s);
            Ok(())
        });
        // Only a node that closes has no writer.
        if let Err(error) = told.await {
            tracing::debug!(?error, "no wait for a folder");
        }
    }

    pub(super) fn start_files(self: &Arc<Self>) -> Result<(), Ended> {
        let weak = Arc::downgrade(self);
        let files = self.files.clone();
        files.node.set(weak.clone()).ok();
        let mut rows = self.state.lock()?.store.watch_files();
        let mut wake = files.wake.subscribe();
        let mut stopped = files.stopped.subscribe();
        rows.mark_changed();
        files.start_clearing(self);
        let mut asked = locked(&files.asks.1).take().expect("started once");
        self.tasks.spawn(async move {
            loop {
                let seen = *wake.borrow_and_update();
                stopped.borrow_and_update();
                let changed = rows.has_changed().unwrap_or(false);
                rows.borrow_and_update();
                let Some(node) = weak.upgrade() else { return };
                files.has_begun().await;
                files.step(&node, changed).await;
                files.has_dealt(&node, seen);
                drop(node);
                tokio::select! {
                    result = rows.changed() => {
                        if result.is_err() { return }
                        rows.mark_changed();
                    }
                    _ = wake.changed() => {}
                    _ = stopped.changed() => {}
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
    async fn step(self: &Arc<Self>, node: &Arc<Node>, changed: bool) {
        self.look_for_asked();
        let (stops, times, tries) = {
            let stopped = self.stopped.borrow();
            (stopped.database.is_some(), stopped.times, stopped.due)
        };
        let mut failed = false;
        let (waits, due) = {
            let mut view = locked(&self.view);
            let View {
                checked,
                faults,
                looked,
                times: known,
                due,
                ..
            } = &mut *view;
            if std::mem::replace(due, tries) != tries {
                faults.waits = false;
            }
            let doubted = std::mem::take(&mut faults.doubted);
            if !doubted.is_empty() {
                // Whoever asks when it is tried again hears of the new wait.
                self.view_changed();
            }
            for hash in doubted {
                faults.unread.insert(hash);
                if looked.insert(hash) {
                    faults.waits = false;
                } else {
                    failed = true;
                }
            }
            let waits = failed || faults.waits();
            let doubt = !*checked
                || *known != times
                || faults.store.is_some()
                || !faults.unread.is_empty()
                || !faults.no_room.is_empty();
            (waits, !waits && doubt)
        };
        if failed {
            node.folder_failed().await;
        }
        if stops {
            // Each further step can need a commit. One that fails would lead
            // here again at once, so they all wait for `go_on`.
            return;
        }
        if changed || due || self.lags(times) {
            match self.reload(node, waits, self.lags(times)).await {
                Ok(()) => locked(&self.view).times = times,
                Err(fault) => {
                    let error = fault.error();
                    if is_failure(&error) {
                        tracing::error!(?error, "read the table of files");
                    }
                    return;
                }
            }
        }
        {
            let mut view = locked(&self.view);
            if view.checked && !view.faults.waits() && view.faults.store.take().is_some() {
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
        self.start_saves(node);
        // What waited was cancelled, or its message is gone.
        let left = {
            let faults = &locked(&self.view).faults;
            faults.waits && !faults.any()
        };
        if left {
            node.folder_worked(0).await;
        }
    }

    /// Something that the database refused has not been tried again.
    fn lags(&self, times: u64) -> bool {
        locked(&self.view).times != times
    }

    async fn store_failed(&self, node: &Node, reason: String) {
        self.is_refused(true);
        locked(&self.view).faults.store = Some(reason);
        node.folder_failed().await;
        self.is_refused(false);
    }

    async fn reload(&self, node: &Arc<Node>, waits: bool, again: bool) -> Result<(), Fault> {
        let mut rows = self.read_table(node).await?;
        let shared = node.file_input(|s| s.store.shared_contents()).await?;
        let (checked, failed, unread) = {
            let mut view = locked(&self.view);
            view.lying = lying(&rows, &shared);
            let faults = &view.faults;
            (
                view.checked,
                again || faults.store.is_some(),
                faults.unread.clone(),
            )
        };
        if !checked && waits {
            // Only the rows are shown.
            self.show(rows, true);
            return Ok(());
        }
        // At the start every file is in doubt: the store and the rows were not
        // written together. Without such rows only a store that is already
        // there is opened, below.
        // What lies elsewhere is compared when it is used.
        let held = rows.iter().filter(|r| r.bytes.should_be_here());
        let held = held.filter(|r| r.stored || r.lies.is_none());
        let held = held.map(|r| r.file.hash);
        let doubted: BTreeSet<_> = held.filter(|h| !checked || unread.contains(h)).collect();
        if !waits {
            // So a failed read of it says nothing about the next use, and must
            // not keep it from being used: nothing else would look.
            let view = &mut *locked(&self.view);
            let lying = &view.lying;
            let elsewhere = |hash: &BlobHash| lying.get(hash).is_some_and(|l| !l.stored);
            view.faults.unread.retain(|hash| !elsewhere(hash));
        }
        if !waits && !doubted.is_empty() {
            if let Err(error) = self.store().await {
                tracing::error!(?error, "open the file store");
                let reason = format!("Files cannot be opened on this device: {error:#}");
                self.store_failed(node, reason).await;
                self.show(rows, true);
                return Ok(());
            }
            let (lost, unread) = self.look(&doubted).await;
            if !lost.is_empty() {
                node.file_input(move |s| {
                    let mut lost = lost.into_iter();
                    lost.try_for_each(|hash| s.store.file_lost(hash))
                })
                .await?;
                rows = self.read_table(node).await?;
            }
            let fails = !unread.is_empty();
            let doubts = {
                let faults = &mut locked(&self.view).faults;
                let before = faults.unread.len();
                faults.unread.retain(|hash| !doubted.contains(hash));
                let doubts = before > faults.unread.len();
                faults.unread.extend(unread);
                doubts
            };
            if fails {
                node.folder_failed().await;
            } else if doubts {
                node.folder_worked(0).await;
            }
        }
        if !checked {
            match self.find_strays(node).await {
                Ok(false) => {}
                Ok(true) => rows = self.read_table(node).await?,
                Err(Fault::Folder(error)) => {
                    tracing::error!(?error, "look for files that the table does not know");
                    self.store_failed(node, format!("{error:#}")).await;
                    self.show(rows, true);
                    return Ok(());
                }
                Err(Fault::Database(error)) => {
                    self.show(rows, true);
                    return Err(Fault::Database(error));
                }
            }
            let mut view = locked(&self.view);
            view.checked = true;
            view.faults.store = None;
        }
        // Only then can the store have a file that a row waits for.
        if !waits && (!checked || failed) {
            match self.found(&rows).await {
                Ok(found) if found.is_empty() => {}
                Ok(found) => {
                    node.file_input(move |s| {
                        let mut found = found.into_iter();
                        found.try_for_each(|(hash, size)| s.store.file_found(hash, size))
                    })
                    .await?;
                    rows = self.read_table(node).await?;
                }
                Err(error) => {
                    tracing::error!(?error, "look into the file store");
                    self.store_failed(node, format!("{error:#}")).await;
                }
            }
        }
        let wanted = self.that_fit(node, &rows).await?;
        let lying = lying(&rows, &shared);
        let here = rows.iter().filter(|r| r.bytes == Bytes::Here).map(id);
        let shared = shared.iter().filter(|content| {
            // Nobody ever asks for an empty one.
            lying
                .get(&content.hash)
                .is_some_and(|lying| lying.stored || lying.state == PathState::There)
        });
        let here = here.chain(shared.map(|content| FileId {
            chat: content.chat,
            hash: content.hash,
        }));
        let mut exchange = self.exchange();
        let mut view = locked(&self.view);
        let here = here.filter(|f| !view.faults.is_doubted(f.hash)).collect();
        view.lying = lying;
        drop(view);
        let mut news = exchange.set_here(here);
        news |= exchange.set_wanted(wanted);
        drop(exchange);
        // Each run of the collection leads here, mostly for nothing.
        self.show(rows, news);
        Ok(())
    }

    /// The table can be older than the store. Then it learns here which files
    /// its items name. True if there were any that it did not know.
    async fn find_strays(&self, node: &Arc<Node>) -> Result<bool, Fault> {
        let made = |dir: &PathBuf| dir.join("blobs.db").exists();
        if !self.dir.as_ref().is_some_and(made) {
            return Ok(false);
        }
        let stored = self.all_stored().await?;
        if !node
            .file_input(move |s| s.store.set_stored_files(&stored))
            .await?
        {
            return Ok(false);
        }
        locked(&self.view).collection.strays = Some(Default::default());
        let mut next = Some(lalia_core::ItemPlace::Start);
        while let Some(after) = next {
            next = node
                .file_input(move |s| s.store.find_stray_files(after))
                .await?;
        }
        Ok(true)
    }

    /// `news` says whether anything else has changed.
    fn show(&self, rows: Vec<FileRow>, mut news: bool) {
        let mut view = locked(&self.view);
        let keys: BTreeSet<_> = rows.iter().map(|r| &r.key).collect();
        view.faults.saves.retain(|key, _| keys.contains(key));
        let held = rows.iter().filter(|r| r.bytes.should_be_here());
        let held: BTreeSet<_> = held.map(|r| r.file.hash).collect();
        view.faults.unread.retain(|hash| held.contains(hash));
        drop(keys);
        news |= *view.rows != rows;
        view.rows = Arc::new(rows);
        drop(view);
        if news {
            self.exchange_changed();
        } else {
            self.view_changed();
        }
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

    async fn read_table(&self, node: &Node) -> Result<Vec<FileRow>, Fault> {
        node.file_input(|s| s.store.files()).await
    }
}
