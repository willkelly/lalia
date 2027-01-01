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
use iroh_blobs::protocol::ChunkRanges;
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::store::fs::options::{CrashConsistency, Options};
use lalia_contract::FileRef;
use lalia_core::{
    Asked, Bytes, FileKey, FileRow, FolderUse, OwnShare, PathState, Save, SaveTo, SharedContent,
    SharedFile, unread_of,
};
use lalia_proto::files::{Exchange, Fetch, FileId, LinkId, Moment, Turn, clean_name};
use lalia_proto::ids::{BlobHash, MemberId};
use lalia_proto::sync_gate::FeatureLabel;

use tokio::sync::mpsc;

use super::*;
use crate::own_folder::disk_of_folder;

mod collect;
#[cfg(test)]
mod collect_tests;
mod fetch;
#[cfg(any(unix, windows))]
mod film;
mod give;
pub(crate) mod in_place;
mod notes;
mod observe;
mod pictures;
mod save;

pub use collect::NoRoom;
use collect::{AskKeep, Collection, KeepAsked};
use fetch::{PIECE, len, pieces};
#[cfg(any(unix, windows))]
pub use film::{DvdIndex, FilmClick, FilmIndex, SubtitleFile};
pub(super) use give::Give;
pub use in_place::LeftFiles;
pub use lalia_core::house::Progress as HouseProgress;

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
pub(super) enum Fault {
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
    pub(super) fn error(self) -> anyhow::Error {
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

/// A chosen file that is being read for the first time. It has no hash yet, so
/// it is no row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadingFile {
    /// As it was given out when the file was chosen.
    pub number: u32,
    pub done: u64,
    pub size: u64,
    pub may_have_place: bool,
}

impl ReadingFile {
    fn new(number: u32) -> Self {
        Self {
            number,
            done: 0,
            size: 0,
            may_have_place: false,
        }
    }
}

/// What the person sees beside the rows. Nothing here is saved.
#[derive(Default)]
struct View {
    /// Last notice from the core shown to readers. Folder choices can
    /// change without a change to any FileRow.
    revision: u64,
    rows: Arc<Vec<FileRow>>,
    /// Disk and per-chat measurements for the last admission decision.
    space: Arc<collect::Space>,
    /// All that lies outside the store, sent or in an own shared folder.
    lying: BTreeMap<BlobHash, Lying>,
    /// The store has what the rows say. Before that nothing is offered,
    /// fetched, saved or sent.
    checked: bool,
    /// What has come of a file through its chat, for as long as it is wanted. A
    /// fetch can end and begin again, and the table notes only the beginning.
    parts: BTreeMap<FileId, ChunkRanges>,
    /// Newly received channel bytes. A restart or an already accounted
    /// partial does not contribute to the transfer rate.
    downloaded: u64,
    /// The driver's last admission set, including transfers short of room.
    queue: BTreeMap<FileId, u64>,
    queue_change: u64,
    /// How much of each chosen file is read, by its number, and its size. A
    /// file that the person left out is taken from here, and its read ends.
    reading: BTreeMap<u32, ReadingFile>,
    saving: BTreeSet<FileKey>,
    /// A late Cancel left a file here. Its row need no longer exist.
    #[cfg(windows)]
    kept_copy: Option<PathBuf>,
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

/// A wait lasts for one missing read or for the first piece of an opening.
struct Wait {
    key: FileKey,
    hash: BlobHash,
    offset: u64,
    click: u32,
}

#[derive(Default)]
struct Aims {
    /// One place per player, most recent last.
    reading: BTreeMap<BlobHash, Vec<(u64, Arc<()>)>>,
    waiting: Vec<Arc<Wait>>,
}

impl Aims {
    fn place(&self, hash: BlobHash) -> Option<u64> {
        self.waiting
            .iter()
            .filter(|w| w.hash == hash)
            .max_by_key(|w| w.click)
            .map(|w| w.offset)
            .or_else(|| Some(self.reading.get(&hash)?.last()?.0))
    }
}

#[derive(Default)]
pub(super) struct House {
    inventory: OnceLock<lalia_core::house::Inventory>,
    downloads: AtomicBool,
}

#[derive(Default, Clone, Copy)]
pub struct Transfers {
    pub downloaded: u64,
    pub partial: u64,
    pub queue_change: u64,
    pub pending: bool,
}

pub(crate) struct Files {
    dir: Option<PathBuf>,
    /// Only House takes an inventory before allowing collection.
    pub(super) house: Option<House>,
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
    /// Which bytes should come next for each film.
    aims: watch::Sender<Aims>,
    /// Only a change in waits can give another file the next turn.
    turns: watch::Sender<()>,
    /// Each may hold a large picture in memory, so one at a time for all that
    /// lies on the same disks. One that hangs holds up only its disk.
    decoding: in_place::Lanes<BTreeSet<String>>,
    /// By the disk, and whether the file is large: a picture does not wait for a
    /// film.
    choosing: in_place::Lanes<(String, bool)>,
    exchanging: in_place::Lanes<u32>,
    reading: in_place::Lanes<String>,
    /// A disk thread removing a copy may outlive the node. The next node
    /// must wait for it before writing at the same path.
    copying: &'static in_place::Lanes<String>,
    /// Read between the check values of a file that stays where it is and the
    /// message or draft that names it.
    placing: Arc<tokio::sync::RwLock<()>>,
    failed_proofs: Arc<in_place::FailedProofs>,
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

pub(super) fn store_dir(db: &Path) -> PathBuf {
    let mut dir = db.as_os_str().to_owned();
    dir.push("-files");
    dir.into()
}

impl Files {
    pub(super) fn new(db: Option<&Path>, local: DeviceId, trust: Arc<Trust>) -> Self {
        static COPYING: OnceLock<in_place::Lanes<String>> = OnceLock::new();
        let dir = db.map(store_dir);
        let (asks, asked) = mpsc::unbounded_channel();
        Self {
            dir,
            house: None,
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
            aims: Default::default(),
            turns: Default::default(),
            decoding: Default::default(),
            choosing: Default::default(),
            exchanging: Default::default(),
            copying: COPYING.get_or_init(Default::default),
            reading: Default::default(),
            placing: Default::default(),
            failed_proofs: Default::default(),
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

    pub(super) fn database_stopped(&self) -> bool {
        self.stopped.borrow().database.is_some()
    }

    fn set_waits(&self, waits: bool) {
        locked(&self.view).faults.waits = waits;
    }

    /// The timer is due for what the folders refused.
    pub(super) fn try_folders(&self) {
        self.stopped.send_modify(|s| s.due += 1);
        self.view_changed();
    }

    fn exchange(&self) -> MutexGuard<'_, Exchange<Arc<Trust>>> {
        locked(&self.exchange)
    }

    pub(super) fn view_changed(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn wake_exchange(&self) {
        self.wake.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn exchange_changed(&self) {
        self.wake_exchange();
        self.view_changed();
    }

    pub(super) fn set_access(&self, trust: Arc<Trust>) {
        self.exchange().set_access(trust);
        self.exchange_changed();
    }

    /// What each of these devices is asked to have ready.
    pub(super) fn set_wished(&self, wished: BTreeSet<(DeviceId, FileId)>) {
        if self.exchange().set_wished(wished) {
            // Only the notes: this comes from the reading of the lists, which
            // every change of the view begins again.
            self.wake_exchange();
        }
    }

    /// What people ask for in this chat and this device has not got.
    pub(super) fn missed(&self, chat: AudienceId) -> Vec<(MemberId, BlobHash)> {
        let exchange = self.exchange();
        let roster = exchange.access().roster();
        let missed = exchange.missed().into_iter();
        let missed = missed.filter(|(_, file)| file.chat == chat);
        missed
            .filter_map(|(device, file)| Some((roster.device_owner(device)?, file.hash)))
            .collect()
    }

    /// Changes also when somebody asks for something, or no more.
    pub(super) fn watch_exchange(&self) -> watch::Receiver<u64> {
        self.wake.subscribe()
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
    pub(super) async fn whole(&self, hash: BlobHash) -> Result<Option<u64>> {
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

    // The writer can stop or resume even while we hold the view and the
    // exchange. That change belongs to the next answer, not the next row.
    fn states(
        &self,
        view: &View,
        exchange: &Exchange<Arc<Trust>>,
    ) -> impl Fn(&FileRow) -> FileState {
        let database = self.stopped.borrow().database.clone();
        move |row| Self::state(row, view, exchange, database.as_deref())
    }

    fn state(
        row: &FileRow,
        view: &View,
        exchange: &Exchange<Arc<Trust>>,
        database: Option<&str>,
    ) -> FileState {
        if let Some(fault) = view.faults.store.as_deref().or(database)
            && (row.bytes == Bytes::Wanted
                || !view.checked && matches!(row.save, Save::Asked { .. }))
        {
            return FileState::StoreFault(fault.to_owned());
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
                        done: view.parts.get(&id).map_or(0, |p| len(p, row.file.size)),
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

/// A saved use, not permission to read its post. Any committed file row
/// change invalidates it, even saving another file. Transfer wakeups do not.
pub struct SavedCopy {
    pub file: FileRef,
    pub path: PathBuf,
    rows: watch::Receiver<u64>,
    access: AccessWatch,
}

impl SavedCopy {
    /// Takes the state lock; never call from a writer input.
    pub fn current(&self) -> bool {
        self.access
            .check(|| matches!(self.rows.has_changed(), Ok(false)))
    }
}

/// Both the file name and the player need the own file before it has a hash.
fn own_film(s: &State, key: &FileKey) -> Result<Option<(OwnShare, SharedFile)>> {
    let Some((share, path)) = unread_of(key) else {
        return Ok(None);
    };
    if !s.store.sync()?.trust().rights(s.local, key.chat).reads {
        return Ok(None);
    }
    s.store.own_file(key.chat, share, path)
}

/// A cached list can outlive both the share and the permission to see it.
fn film_folder(
    s: &State,
    chat: AudienceId,
    share: &[u8],
) -> Result<Option<lalia_proto::folders::FolderState>> {
    let sync = s.store.sync()?;
    let trust = sync.trust();
    if !trust.rights(s.local, chat).reads {
        return Ok(None);
    }
    let folder = s.store.folder(chat, share)?;
    Ok(folder.filter(|f| !f.stopped && trust.roster().is_device_active(f.device)))
}

impl Node {
    /// Read just this key and subscribe to both changes under one lock.
    pub fn saved_copy(self: &Arc<Self>, key: &FileKey) -> Result<Option<SavedCopy>> {
        let state = self.state.lock()?;
        let access = self.access_watch(&state)?;
        let Some(FileRow {
            file,
            bytes: Bytes::Here | Bytes::Local | Bytes::Gone | Bytes::Barred,
            save: Save::Done { folder, name },
            ..
        }) = state.store.file(key)?
        else {
            return Ok(None);
        };
        Ok(Some(SavedCopy {
            file,
            path: Path::new(&folder).join(name),
            rows: state.store.watch_files(),
            access,
        }))
    }

    /// Grows when `files` could answer something else.
    pub fn watch_files(&self) -> watch::Receiver<u64> {
        self.files.changed.subscribe()
    }

    #[cfg(windows)]
    pub fn kept_copy(&self) -> Option<PathBuf> {
        locked(&self.files.view).kept_copy.clone()
    }

    /// The name of a file, clean as in its row and on the disk. None as long as
    /// its item is not here, or if this device may not read it. A film of a
    /// shared folder is named by the list, and once it is wanted by its use.
    pub async fn posted_name(&self, key: &FileKey) -> anyhow::Result<Option<String>> {
        let listed = self.listed_film(key);
        let key = key.clone();
        let file = self.input(move |s| {
            if listed.is_some()
                && let Some((share, _)) = lalia_core::film_of(&key)
                && film_folder(s, key.chat, share)?.is_none()
            {
                return Ok((None, None));
            }
            let own = own_film(s, &key)?.map(|(_, file)| file.path);
            let path = listed.map(|file| file.path).or(own);
            Ok((s.store.named_file(&key)?, path))
        });
        let (file, path) = file.await?;
        let name = file
            .map(|file| file.name)
            .or_else(|| Some(path?.rsplit('/').next()?.to_owned()));
        Ok(name.map(|name| clean_name(&name)))
    }

    /// Whether a room with this film ends: its message is deleted, or its
    /// folder is no longer shared. A film that a shared folder has no more
    /// ends no room.
    pub async fn is_film_over(&self, key: &FileKey) -> anyhow::Result<bool> {
        Ok(self.posted_name(key).await?.is_none() && !self.is_in_known_folder(key))
    }

    /// The files of these chats that are kept or wanted, and those of every
    /// chat that are not sent yet.
    pub fn files(&self, chats: &[AudienceId]) -> Vec<(FileRow, FileState)> {
        let exchange = self.files.exchange();
        let view = locked(&self.files.view);
        let waits = |r: &FileRow| r.key.item.is_empty();
        let rows = view.rows.iter();
        let rows = rows.filter(|r| waits(r) || chats.contains(&r.key.chat));
        let state = self.files.states(&view, &exchange);
        rows.map(|r| (r.clone(), state(r))).collect()
    }

    /// The chosen files that are being read, in the order of their numbers.
    pub fn reading_files(&self) -> Vec<ReadingFile> {
        locked(&self.files.view).reading.values().cloned().collect()
    }

    /// Wait until the store is known to have what the rows say. A message
    /// must not name a file that this device lost. If the inventory fails,
    /// tell the caller: the next action may be what lets the writer resume.
    pub async fn files_ready(&self) -> Result<()> {
        let mut changed = self.watch_files();
        loop {
            {
                let view = locked(&self.files.view);
                if view.checked {
                    return Ok(());
                }
                let stopped = self.files.stopped.borrow();
                if let Some(fault) = view.faults.store.as_ref().or(stopped.database.as_ref()) {
                    anyhow::bail!("{fault}");
                }
            }
            tokio::select! {
                news = changed.changed() => news?,
                () = self.inputs.closed() => return Err(self.refused("writer closed")),
            }
        }
    }

    /// What was on disk at startup, before the first collection or transfer.
    pub async fn house_inventory(&self) -> Result<lalia_core::house::Inventory> {
        self.files_ready().await?;
        self.files
            .house
            .as_ref()
            .and_then(|house| house.inventory.get())
            .copied()
            .context("no House inventory")
    }

    /// A full count for an operator report, independent of admission.
    pub async fn house_progress(&self) -> Result<HouseProgress> {
        self.file_input(|s| s.store.house_progress())
            .await
            .map_err(Fault::error)
    }

    /// Start alongside the operator's folders. A later match on a mount
    /// suspends only a request in the same channel.
    /// A zero budget still attaches live uses to completed pins.
    pub async fn keep_house(&self, limit: u64, ready: impl FnOnce()) -> Result<()> {
        let mut files = self.state.lock()?.store.watch_files();
        self.files
            .house
            .as_ref()
            .context("not House")?
            .downloads
            .store(limit > 0, Ordering::Release);
        self.file_input(|s| s.store.begin_house())
            .await
            .map_err(Fault::error)?;
        let mut ready = Some(ready);
        let mut after = None;
        loop {
            files.borrow_and_update();
            // Restored access can invalidate the cursor. Each page
            // releases the writer, including during the initial look.
            while self
                .file_input(|s| s.store.scan_house())
                .await
                .map_err(Fault::error)?
            {}
            loop {
                let page = self
                    .file_input(move |s| s.store.next_house(after, limit))
                    .await
                    .map_err(Fault::error)?;
                let Some(&(chat, _)) = page.last() else { break };
                after = Some(chat);
            }
            if let Some(start) = ready.take() {
                start();
            }
            files.changed().await?;
        }
    }

    /// Count each transfer once, even with several posts in that channel.
    pub fn house_transfers(&self) -> Transfers {
        let view = locked(&self.files.view);
        let partial = view
            .parts
            .iter()
            .filter_map(|(file, parts)| Some(len(parts, *view.queue.get(file)?)));
        Transfers {
            downloaded: view.downloaded,
            partial: partial.fold(0, u64::saturating_add),
            queue_change: view.queue_change,
            pending: !view.queue.is_empty(),
        }
    }

    /// Report the smallest shortfall: other transfers may still fit.
    pub fn house_pause(&self) -> Option<String> {
        let view = locked(&self.files.view);
        if let Some(error) = &view.faults.store {
            return Some(format!("downloads paused: {error}"));
        }
        let short = view
            .faults
            .no_room
            .values()
            .flatten()
            .map(|r| r.missing)
            .min()?;
        Some(format!(
            "waiting for disk space; minimum shortfall in bytes: {short}"
        ))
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

    /// Also one that is still being read: that ends with its next piece.
    pub async fn remove_draft_file(&self, number: u32) -> Result<()> {
        let was_read = locked(&self.files.view).reading.remove(&number);
        if was_read.is_some() {
            self.files.view_changed();
        }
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
        self.save_input(move |s| {
            // A copy that is here plays on. A refused Cancel stops nothing.
            let here = s.store.file(&key)?.is_some_and(|r| r.bytes.may_be_read());
            s.store.cancel_file(&key)?;
            if !here {
                s.files.cancel_openings(&key);
            }
            Ok(())
        })
        .await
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
    pub(super) async fn file_input<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T, Fault> {
        let run = |s: &mut State| run(s).inspect_err(|error| s.stall(WorkItem::Files, error));
        self.save_input(run).await.map_err(Fault::Database)
    }

    /// Reading the lists is file work too. The pass starts again on `go_on`.
    pub(super) async fn list_input<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.file_input(run).await.map_err(Fault::error)
    }

    /// A step on the way to another one. Its commit does not show that the
    /// database works: on a disk with a little room this one goes well each
    /// time and the last one does not.
    pub(super) async fn file_note<T: Send + 'static>(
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
            #[cfg(windows)]
            {
                view.kept_copy = None;
            }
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
            let before = s.retry.folders.due();
            run(s);
            // A try can fail in the same way again. Only the next deadline
            // tells whoever advances the clock that there is more to do.
            if s.retry.folders.due() != before {
                s.files.view_changed();
            }
            Ok(())
        });
        // Only a node that closes has no writer.
        if let Err(error) = told.await {
            tracing::debug!(?error, "no wait for a folder");
        }
    }

    pub(super) fn start_files(self: &Arc<Self>) -> Result<(), Ended> {
        // A join or leave can change outstanding requests even while the
        // file table waits for the writer. Ignore other changes to the call.
        let calls = self.files.clone();
        let mut voice = self.voice().view();
        self.tasks.spawn(async move {
            let mut joined = false;
            while voice.wait_for(|v| v.mine.is_some() != joined).await.is_ok() {
                joined = !joined;
                calls.exchange().set_in_call(joined);
                calls.wake_exchange();
            }
        });
        let weak = Arc::downgrade(self);
        let files = self.files.clone();
        files.node.set(weak.clone()).ok();
        let mut rows = self.state.lock()?.store.watch_files();
        let mut wake = files.wake.subscribe();
        let mut stopped = files.stopped.subscribe();
        let mut closed = files.films.closed.subscribe();
        let mut turns = files.turns.subscribe();
        // The last end of Lalia closed every film.
        let mut stops_watching = true;
        files.start_clearing(self);
        let mut asked = locked(&files.asks.1).take().expect("started once");
        self.tasks.spawn(async move {
            let mut check = true;
            loop {
                let seen = *wake.borrow_and_update();
                stopped.borrow_and_update();
                let revision = *rows.borrow_and_update();
                let Some(node) = weak.upgrade() else { return };
                files.has_begun().await;
                if stops_watching && files.stopped.borrow().database.is_none() {
                    match files.stop_watching(&node).await {
                        Ok(()) => stops_watching = false,
                        // It goes on with all other stopped work.
                        Err(fault) => tracing::error!(error = ?fault.error(), "close a film"),
                    }
                }
                {
                    // Keep taking turns while a refresh waits for the writer.
                    // Only this driver publishes orders, and a refresh uses
                    // the current waits after its last read.
                    let mut step = std::pin::pin!(files.step(&node, revision, check));
                    loop {
                        tokio::select! {
                            () = &mut step => break,
                            _ = turns.changed() => files.reorder(),
                        }
                    }
                }
                files.has_dealt(&node, seen);
                drop(node);
                check = false;
                tokio::select! {
                    result = rows.changed() => {
                        if result.is_err() { return }
                    }
                    _ = wake.changed() => {}
                    _ = stopped.changed() => {}
                    // The sender lives in `files`.
                    _ = closed.changed() => stops_watching = true,
                    _ = turns.changed() => files.reorder(),
                    Some(answer) = asked.recv() => {
                        let Some(node) = weak.upgrade() else { return };
                        let keep = files.collect(&node).await;
                        // What the last run gave up may be fetched now.
                        // This look alone is no news from the core.
                        check = true;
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
    async fn step(self: &Arc<Self>, node: &Arc<Node>, revision: u64, check: bool) {
        self.look_for_asked();
        let (stops, times, tries) = {
            let stopped = self.stopped.borrow();
            (stopped.database.is_some(), stopped.times, stopped.due)
        };
        let mut failed = false;
        let (waits, due, changed) = {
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
            (waits, !waits && doubt, view.revision != revision)
        };
        if failed {
            node.folder_failed().await;
        }
        if stops {
            // Each further step can need a commit. One that fails would lead
            // here again at once, so they all wait for `go_on`.
            return;
        }
        if check || changed || due || self.lags(times) {
            match self.reload(node, waits, self.lags(times), revision).await {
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
        let mut started = false;
        while let Some(fetch) = {
            // Take the node lock first. A path change after this choice
            // does not interrupt a transfer.
            let Ok(state) = node.state.lock() else { return };
            self.exchange()
                .next_fetch(|peer| state.devices.file_route(peer))
        } {
            self.start_fetch(node, fetch);
            started = true;
        }
        // Waiting became Fetching, even if no byte ever comes.
        if started {
            self.view_changed();
        }
        // By the answer of this step. A file without room begins the next wait
        // while the table is read, before the copies have had their turn.
        self.start_saves(node, waits);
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
        if self.house.is_some() {
            self.view_changed();
        }
        node.folder_failed().await;
        self.is_refused(false);
    }

    async fn reload(
        &self,
        node: &Arc<Node>,
        waits: bool,
        again: bool,
        revision: u64,
    ) -> Result<(), Fault> {
        let mut rows = self.read_table(node).await?;
        let shared = node.file_input(|s| s.store.shared_contents()).await?;
        let (checked, failed, unread, mut news) = {
            let mut view = locked(&self.view);
            let places = lying(&rows, &shared);
            let moved = view.lying != places;
            view.lying = places;
            let faults = &view.faults;
            (
                view.checked,
                again || faults.store.is_some(),
                faults.unread.clone(),
                moved,
            )
        };
        if !checked && waits {
            // Only the rows are shown.
            self.show(rows, news, revision);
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
                self.show(rows, true, revision);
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
                    self.show(rows, true, revision);
                    return Ok(());
                }
                Err(Fault::Database(error)) => {
                    self.show(rows, true, revision);
                    return Err(Fault::Database(error));
                }
            }
            let mut view = locked(&self.view);
            view.checked = true;
            view.faults.store = None;
            // Even an empty table can have somebody waiting in files_ready.
            news = true;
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
                    news = true;
                }
            }
        }
        {
            let view = &mut *locked(&self.view);
            let wanted = rows.iter().filter(|row| {
                row.bytes == Bytes::Wanted || self.house.is_some() && row.bytes == Bytes::Local
            });
            let mut needed: BTreeSet<_> = wanted.map(id).collect();
            needed.extend(view.collection.closed.iter().map(|film| FileId {
                chat: film.key.chat,
                hash: film.hash,
            }));
            view.parts.retain(|file, _| needed.contains(file));
        }
        let space = self.measure(node, &rows, None).await?;
        let wanted = self.that_fit(&rows, &space);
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
        let lacks = {
            let mut exchange = self.exchange();
            let mut view = locked(&self.view);
            let here = here.filter(|f| !view.faults.is_doubted(f.hash)).collect();
            news |= view.lying != lying || view.faults.unread != unread;
            view.lying = lying;
            view.space = Arc::new(space);
            let lacks = !view.faults.no_room.is_empty();
            drop(view);
            news |= exchange.set_here(here);
            news |= exchange.set_wanted(wanted);
            lacks
        };
        // Each run of the collection leads here, mostly for nothing.
        self.show(rows, news, revision);
        if lacks {
            node.folder_failed().await;
        }
        Ok(())
    }

    /// The table can be older than the store. Then it learns here which files
    /// its items name. True if there were any that it did not know.
    async fn find_strays(&self, node: &Arc<Node>) -> Result<bool, Fault> {
        let Some(dir) = &self.dir else {
            return Ok(false);
        };
        // A missing store also settles any marks left in an older table.
        // Do not create it just to look, or mistake an error for absence.
        let exists = dir.join("blobs.db").try_exists()?;
        if let Some(house) = &self.house {
            // The ordinary stray walk can recover uses for old messages.
            // House discovers uses separately, after checking mounts and
            // bridge sources. Merely finding the bytes supplies no receipt.
            let counts = self.inventory(node, exists).await?;
            house
                .inventory
                .set(counts)
                .map_err(|_| anyhow::anyhow!("House inventory already taken"))?;
            return Ok(true);
        }
        let stored = if exists {
            self.all_stored().await?
        } else {
            Vec::new()
        };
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
    fn show(&self, rows: Vec<FileRow>, news: bool, revision: u64) {
        let mut view = locked(&self.view);
        let previous = std::mem::replace(&mut view.revision, revision);
        if !news && *view.rows == rows {
            if previous != revision {
                self.view_changed();
            }
            return;
        }
        let keys: BTreeSet<_> = rows.iter().map(|r| &r.key).collect();
        view.faults.saves.retain(|key, _| keys.contains(key));
        let held = rows.iter().filter(|r| r.bytes.should_be_here());
        let held: BTreeSet<_> = held.map(|r| r.file.hash).collect();
        view.faults.unread.retain(|hash| held.contains(hash));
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

    async fn read_table(&self, node: &Node) -> Result<Vec<FileRow>, Fault> {
        self.before_table().await;
        let rows = node.file_input(|s| s.store.files()).await?;
        let lists = node.lists_to_follow(&rows);
        if lists.is_empty() {
            return Ok(rows);
        }
        // Before asking for obsolete bytes. The store checks both the list
        // and what is still wanted. No new uses, so no wait for a disk.
        node.file_input(move |s| {
            for ((chat, share), known) in lists {
                if let Some(list) = known.shown {
                    s.store
                        .follow_list(chat, &share, list, &known.files, false)?;
                }
            }
            s.store.files()
        })
        .await
    }
}
