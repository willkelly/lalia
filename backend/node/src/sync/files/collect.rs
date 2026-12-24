//! What the store keeps, and whether a file fits (`doc/design/files.md` 6).
//!
//! iroh-blobs deletes nothing when told. At an interval it asks what to keep,
//! and deletes the rest. It says nothing when it is done, but it asks again
//! only after that.
use std::collections::HashSet;
use std::time::Duration;

use iroh_blobs::Hash;
use iroh_blobs::store::{GcConfig, ProtectOutcome};
use lalia_proto::trust::SyncScope;
use tokio::sync::oneshot;

use super::*;

/// None: delete nothing this time.
type Keep = Option<HashSet<Hash>>;
pub(super) type AskKeep = mpsc::UnboundedSender<oneshot::Sender<Keep>>;
pub(super) type KeepAsked = mpsc::UnboundedReceiver<oneshot::Sender<Keep>>;

/// Also the longest wait of a file that is wanted again just after it was
/// given up.
const INTERVAL: Duration = if cfg!(feature = "test-support") {
    Duration::from_millis(20)
} else {
    Duration::from_secs(60)
};

/// The database needs this much on the same disk.
const LEFT_FREE: u64 = 250_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoRoom {
    /// So much the person has to free. Files that may go give the rest.
    pub missing: u64,
    /// The person has chosen that nothing is given up.
    pub no_limit: bool,
}

impl std::fmt::Display for NoRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.words("get"))
    }
}

impl NoRoom {
    fn words(self, to: &str) -> String {
        let mb = self.missing.div_ceil(1_000_000);
        let more = if self.no_limit {
            " Files of others make room by themselves if you choose a limit in the settings."
        } else {
            ""
        };
        format!("Not enough room. Free up another {mb} MB to {to} this file.{more}")
    }
}

/// What of the wanted files has room.
struct Room {
    fit: Vec<(FileId, u64)>,
    /// So much is to be given up for others of them.
    missing: u64,
    no_room: BTreeMap<FileId, Option<NoRoom>>,
}

/// So much has to go until this fits beside the reserve.
fn lacks(needed: u64, free: u64) -> u64 {
    needed.saturating_add(LEFT_FREE).saturating_sub(free)
}

#[cfg(feature = "test-support")]
#[derive(Clone, Copy)]
pub(super) enum Disk {
    /// Always so much is free.
    Free(u64),
    /// So large, with the files of the store on it.
    Size(u64),
}

#[derive(Default)]
pub(super) struct Collection {
    /// The store may be deleting these until it asks again. A row that wants
    /// one waits for that.
    given_up: BTreeSet<BlobHash>,
    /// The store calls these complete, but they are damaged, so a fetch would
    /// fail. With their size. The next run makes the store forget them.
    pub hollow: BTreeMap<BlobHash, u64>,
    /// The size of a file that was chosen and needs room.
    chosen: u64,
    /// Parts of files whose row was never written are known to nobody. The
    /// first run finds them, so it is never broken off.
    ran: bool,
    /// Given up by the last run. The table says so until the store has deleted
    /// them.
    leaving: BTreeSet<BlobHash>,
    /// What could still bring an item that names a stray. None: there are no
    /// strays.
    pub strays: Option<CaughtUp>,
    /// How often the store has asked.
    #[cfg(feature = "test-support")]
    runs: u64,
    /// How often a file was said to wait until others are gone. That is over
    /// with the next run, so whoever only looks now and then misses it.
    #[cfg(feature = "test-support")]
    made_room: usize,
}

/// What has caught up at some time since the start.
#[derive(Clone, Default)]
pub(super) struct CaughtUp {
    /// These have named all chats that they may name here.
    lists: BTreeSet<DeviceId>,
    chats: BTreeSet<AudienceId>,
}

impl State {
    /// The one set of contents that must not go now, whatever the limit says.
    /// Whoever needs one that the table alone would let go adds it here.
    fn files_in_use(&self, caught_up: bool) -> Result<BTreeSet<BlobHash>> {
        let mut in_use = BTreeSet::new();
        if !caught_up {
            in_use.extend(self.store.strays()?);
        }
        Ok(in_use)
    }

    /// True once nobody can bring an item any more that was saved before the
    /// start.
    fn has_caught_up(&self, ticked: &mut CaughtUp) -> Result<bool> {
        let read = self.store.sync()?;
        let (trust, roster) = (read.trust(), read.trust().roster());
        let local = self.local;
        let others = roster.known_devices().into_iter();
        let others: Vec<_> = others
            .filter(|&d| d != local && roster.is_device_active(d))
            .collect();
        let named = |d: &&DeviceId| self.lists.has_all_of(trust, **d);
        ticked.lists.extend(others.iter().filter(named));
        for a in pairs::audiences(trust) {
            if ticked.chats.contains(&a) || !trust.rights(local, a).reads {
                continue;
            }
            let shares = |&d: &DeviceId| trust.session(d, a) != SyncScope::None;
            let mut pairs = self.pairs.map.iter().filter(|(key, _)| key.1 == a);
            let compared = pairs.any(|(_, pair)| pair.in_sync(&self.devices.keeper, trust))
                || !others.iter().any(shares);
            let status = self.worker.chat_status(&self.store, a)?;
            if compared && matches!(status, ChatStatus::Ready { .. }) && !read.holds_unread(a)? {
                ticked.chats.insert(a);
            }
        }
        let owner = |d: &DeviceId| roster.device_owner(*d);
        let lists = || ticked.lists.iter().filter(|&&d| roster.is_device_active(d));
        let knows_all = |d: &DeviceId| roster.is_blind_peer(*d) || owner(d) == owner(&local);
        let members: BTreeSet<_> = others.iter().filter_map(owner).collect();
        let every_member = !members.is_empty()
            && members
                .iter()
                .all(|&m| lists().any(|d| owner(d) == Some(m)));
        let mut readable = pairs::audiences(trust).filter(|&a| trust.rights(local, a).reads);
        Ok((lists().any(knows_all) || every_member) && readable.all(|a| ticked.chats.contains(&a)))
    }
}

impl Collection {
    /// A row that wants this waits for the next runs.
    pub fn holds_back(&self, hash: &BlobHash) -> bool {
        self.given_up.contains(hash) || self.hollow.contains_key(hash)
    }
}

impl Files {
    pub(super) fn collection(&self) -> GcConfig {
        let asks = self.asks.0.clone();
        GcConfig {
            interval: INTERVAL,
            add_protected: Some(Arc::new(move |live| {
                let asks = asks.clone();
                Box::pin(async move {
                    let (answer, keep) = oneshot::channel();
                    // No answer: the app is closing.
                    let keep = match asks.send(answer) {
                        Ok(()) => tasks::answer(keep, asks.closed()).await.flatten(),
                        Err(_) => None,
                    };
                    match keep {
                        Some(keep) => {
                            live.extend(keep);
                            ProtectOutcome::Continue
                        }
                        None => ProtectOutcome::Abort,
                    }
                })
            })),
        }
    }

    pub(super) async fn collect(&self, node: &Arc<Node>) -> Keep {
        let (chosen, waits) = {
            let mut view = locked(&self.view);
            view.collection.given_up.clear();
            #[cfg(feature = "test-support")]
            {
                view.collection.runs += 1;
                self.view_changed();
            }
            if !view.checked || view.faults.store.is_some() {
                return None;
            }
            let chosen = std::mem::take(&mut view.collection.chosen);
            let waits = view.faults.no_room.values().any(Option::is_none);
            (chosen, waits)
        };
        let missing = match self.missing(node, chosen, waits).await {
            Ok(missing) => missing,
            Err(error) => {
                tracing::error!(?error, "measure the free room");
                return None;
            }
        };
        let (gone, mut strays) = {
            let collection = &mut locked(&self.view).collection;
            let leaving = std::mem::take(&mut collection.leaving);
            (leaving, collection.strays.clone())
        };
        let gone = match self.not_stored(gone).await {
            Ok(gone) => gone,
            Err(error) => {
                tracing::error!(?error, "ask the store what it has deleted");
                return None;
            }
        };
        let decided = node.input(move |s| {
            s.store.files_deleted(&gone)?;
            let limit = s.store.file_limit()?;
            let caught_up = match &mut strays {
                Some(ticked) => s.has_caught_up(ticked)?,
                None => false,
            };
            let in_use = s.files_in_use(caught_up)?;
            let collected = s.store.collect_files(limit, missing, &in_use)?;
            let left = !s.store.strays()?.is_empty();
            Ok((collected, strays.filter(|_| left)))
        });
        let (collected, strays) = match decided.await {
            Ok(decided) => decided,
            Err(error) => {
                tracing::error!(?error, "decide which files to keep");
                return None;
            }
        };
        let hollow = self.to_forget();
        let collection = &mut locked(&self.view).collection;
        collection.strays = strays;
        collection.leaving.clone_from(&collected.given_up);
        let first = !std::mem::replace(&mut collection.ran, true);
        if collected.given_up.is_empty() && hollow.is_empty() && !first {
            return None;
        }
        let keep = collected.keep.difference(&hollow).copied().map(blob);
        let keep = keep.collect();
        collection.given_up = collected.given_up;
        collection.given_up.extend(hollow);
        Some(keep)
    }

    async fn not_stored(&self, mut files: BTreeSet<BlobHash>) -> Result<BTreeSet<BlobHash>> {
        for hash in files.clone() {
            let status = self.store().await?.blobs().status(blob(hash)).await?;
            if !matches!(status, BlobStatus::NotFound) {
                files.remove(&hash);
            }
        }
        Ok(files)
    }

    /// Every file that the store has in full and undamaged.
    pub(super) async fn all_stored(&self) -> Result<Vec<(BlobHash, u64)>> {
        let blobs = self.store().await?.blobs();
        let mut stored = Vec::new();
        for hash in blobs.list().hashes().await? {
            let of = BlobHash::from_bytes(*hash.as_bytes());
            if let BlobStatus::Complete { size } = blobs.status(hash).await?
                && hash != Hash::EMPTY
                && !self.is_damaged(of, size)
            {
                stored.push((of, size));
            }
        }
        Ok(stored)
    }

    /// The hollow files that are still hollow now: the person may have added
    /// one again since the loss was noted.
    pub(super) fn to_forget(&self) -> BTreeSet<BlobHash> {
        let hollow = std::mem::take(&mut locked(&self.view).collection.hollow);
        let still = |&(hash, size): &_| self.is_damaged(hash, size);
        hollow
            .into_iter()
            .filter(still)
            .map(|(hash, _)| hash)
            .collect()
    }

    /// The room that a run has to make. Measured when it begins: only then has
    /// the store ended its last deleting, so nothing is given up twice.
    async fn missing(&self, node: &Arc<Node>, chosen: u64, waits: bool) -> Result<u64> {
        let mut missing = 0;
        if waits {
            let rows = self.read_table(node).await?;
            missing = self.room(node, &rows).await?.missing;
        }
        if chosen > 0 {
            missing = missing.max(lacks(chosen, self.free_room(node).await));
        }
        Ok(missing)
    }

    /// The wanted files, less those that do not fit or may just be deleted.
    pub(super) async fn that_fit(
        &self,
        node: &Arc<Node>,
        rows: &[FileRow],
        now: u64,
    ) -> Result<Vec<(FileId, u64)>> {
        let Room { fit, no_room, .. } = self.room(node, rows).await?;
        #[cfg(feature = "test-support")]
        let exchange = self.exchange();
        let mut view = locked(&self.view);
        view.faults.no_room = no_room;
        #[cfg(feature = "test-support")]
        {
            let says = |row: &&FileRow| self.state(row, &view, &exchange) == FileState::MakingRoom;
            let made = rows.iter().filter(says).count();
            view.collection.made_room += made;
        }
        if !view.faults.no_room.is_empty() {
            view.faults.failed(now);
        }
        Ok(fit)
    }

    /// How many bytes of these files need no room any more.
    async fn come(&self, node: &Node, files: Vec<FileId>) -> Result<Vec<u64>> {
        let asked = files.clone();
        let noted = node.input(move |s| {
            let noted = asked.iter().map(|f| s.store.file_reached(f.chat, f.hash));
            noted.collect::<Result<Vec<_>>>()
        });
        let mut come = Vec::new();
        for (file, noted) in files.iter().zip(noted.await?) {
            let done = locked(&self.view).done.get(file).copied();
            // A store that cannot be read has nothing. The fetch says why.
            let here = self.here(file.hash, noted.max(done.unwrap_or_default()));
            come.push(here.await.unwrap_or_default());
        }
        Ok(come)
    }

    /// For every wanted file how much counts as here, and how much is. Not for
    /// those that the store may just be deleting.
    #[cfg(feature = "test-support")]
    pub(in crate::sync) async fn counted(&self, node: &Node) -> Result<Vec<(FileId, u64, u64)>> {
        let rows = node.file_table()?;
        let wanted = rows.iter().filter(|r| r.bytes == Bytes::Wanted);
        let mut wanted: Vec<_> = wanted.map(id).collect();
        wanted.retain(|f| !locked(&self.view).collection.holds_back(&f.hash));
        let mut counted = Vec::new();
        for (file, come) in wanted.iter().zip(self.come(node, wanted.clone()).await?) {
            let has = match self.store.get() {
                Some(_) => self.here(file.hash, u64::MAX).await?,
                None => 0,
            };
            counted.push((*file, come, has));
        }
        Ok(counted)
    }

    async fn room(&self, node: &Arc<Node>, rows: &[FileRow]) -> Result<Room> {
        let mut wanted = Vec::new();
        for row in rows.iter().filter(|r| r.bytes == Bytes::Wanted) {
            if !wanted.iter().any(|&(file, _)| file == id(row)) {
                wanted.push((id(row), row.file.size));
            }
        }
        let mut no_room = BTreeMap::new();
        let mut missing = 0;
        if !wanted.is_empty() {
            wanted.retain(|(file, _)| !locked(&self.view).collection.holds_back(&file.hash));
            let files = wanted.iter().map(|w| w.0).collect();
            let come = self.come(node, files).await?;
            let (mut may_go, no_limit) = node
                .input(|s| {
                    let may_go = s.store.files_may_go(&s.files_in_use(false)?)?;
                    Ok((may_go, s.store.file_limit()?.is_none()))
                })
                .await?;
            let mut free = self.free_room(node).await;
            let mut come = come.into_iter();
            wanted.retain(|&(file, size)| {
                let needed = size.saturating_sub(come.next().unwrap_or_default());
                let lacks = lacks(needed, free);
                // One that has begun is never stopped for this.
                if lacks == 0 || matches!(self.exchange().moment(file), Moment::Fetching(_)) {
                    free = free.saturating_sub(needed);
                    return true;
                }
                if lacks <= may_go {
                    may_go -= lacks;
                    missing += lacks;
                    free = LEFT_FREE;
                    no_room.insert(file, None);
                } else {
                    let why = NoRoom {
                        missing: lacks - may_go,
                        no_limit,
                    };
                    no_room.insert(file, Some(why));
                }
                false
            });
        }
        Ok(Room {
            fit: wanted,
            missing,
            no_room,
        })
    }

    /// Whether a chosen file of this size can be taken. If not, room for the
    /// next try is made if possible.
    pub(super) async fn has_room(&self, node: &Node, needed: u64) -> Result<()> {
        let free = self.free_room(node).await;
        let lacks = lacks(needed, free);
        if lacks == 0 {
            return Ok(());
        }
        let asked = node.input(|s| {
            let may_go = s.store.files_may_go(&s.files_in_use(false)?)?;
            Ok((may_go, s.store.file_limit()?))
        });
        let (may_go, limit) = asked.await?;
        if lacks <= may_go {
            locked(&self.view).collection.chosen = needed;
            anyhow::bail!(
                "Not enough room yet. Other files are given up for it. Choose it again in a minute."
            );
        }
        let why = NoRoom {
            missing: lacks - may_go,
            no_limit: limit.is_none(),
        };
        anyhow::bail!(why.words("add"));
    }

    /// What is free on the disk. A system that does not say it lets the write
    /// decide.
    async fn free_room(&self, node: &Node) -> u64 {
        #[cfg(feature = "test-support")]
        {
            let disk = *locked(&self.disk);
            match disk {
                Some(Disk::Free(free)) => return free,
                Some(Disk::Size(size)) => return size - self.taken().await.unwrap(),
                None => {}
            }
        }
        let Some(dir) = self.dir.clone() else {
            return 0;
        };
        // The folder is made with the first file, on the disk of its parent.
        let at = dir.parent().map(Path::to_owned).unwrap_or(dir);
        let free = node.tasks.blocking(move || fs4::available_space(at)).await;
        match free {
            Ok(Ok(free)) => free,
            Ok(Err(error)) => {
                tracing::error!(?error, "ask for the free room");
                u64::MAX
            }
            Err(_) => 0,
        }
    }
}

#[cfg(feature = "test-support")]
impl Files {
    /// Every content of the store, once it has let go of what nobody needs.
    /// None if it was never opened.
    pub(in crate::sync) async fn stored_after_collection(
        &self,
    ) -> Result<Option<BTreeSet<BlobHash>>> {
        let Some(store) = self.store.get() else {
            return Ok(None);
        };
        // The run that begins next sees all rows of now. It is over when the
        // one after it begins.
        let mut changed = self.changed.subscribe();
        let end = locked(&self.view).collection.runs + 2;
        while locked(&self.view).collection.runs < end {
            changed.changed().await?;
        }
        let stored = store.blobs().list().hashes().await?;
        let stored = stored.into_iter().filter(|&h| h != Hash::EMPTY);
        let stored = stored.map(|h| BlobHash::from_bytes(*h.as_bytes()));
        Ok(Some(stored.collect()))
    }

    pub(in crate::sync) async fn stored_now(&self) -> Result<Vec<(BlobHash, u64)>> {
        match self.store.get() {
            Some(_) => self.all_stored().await,
            None => Ok(Vec::new()),
        }
    }

    pub(in crate::sync) fn made_room(&self) -> usize {
        locked(&self.view).collection.made_room
    }

    pub(in crate::sync) fn set_room(&self) -> Option<i64> {
        match (*locked(&self.disk))? {
            Disk::Free(free) => Some(free.checked_signed_diff(LEFT_FREE).unwrap()),
            Disk::Size(_) => None,
        }
    }

    /// So much more than the reserve is free, or less.
    pub(in crate::sync) fn set_free_room(&self, over: Option<i64>) {
        *locked(&self.disk) = over.map(|over| Disk::Free(LEFT_FREE.saturating_add_signed(over)));
    }

    pub(in crate::sync) fn set_disk_size(&self, size: u64) {
        *locked(&self.disk) = Some(Disk::Size(LEFT_FREE + size));
    }

    pub(in crate::sync) fn before_next_copy(&self, change: Box<dyn FnOnce() + Send>) {
        *locked(&self.before_copy) = Some(change);
    }

    pub(super) fn change_before_copy(&self) -> Option<Box<dyn FnOnce() + Send>> {
        locked(&self.before_copy).take()
    }

    /// By all files that the store has in full.
    async fn taken(&self) -> Result<u64> {
        let Some(store) = self.store.get() else {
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
