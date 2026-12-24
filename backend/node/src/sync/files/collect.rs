//! What the store keeps, and whether a file fits (`doc/design/files.md` 6).
//!
//! iroh-blobs deletes nothing when told. At an interval it asks what to keep,
//! and deletes the rest. It says nothing when it is done, but it asks again
//! only after that.
use std::collections::HashSet;
use std::time::Duration;

use iroh_blobs::Hash;
use iroh_blobs::store::{GcConfig, ProtectOutcome};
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
    /// Bytes whose row was never written are known to nobody. The first run
    /// finds them, so it is never broken off.
    ran: bool,
    /// How often the store has asked.
    #[cfg(feature = "test-support")]
    runs: u64,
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
        let decided = node.input(move |s| {
            let limit = s.store.file_limit()?;
            s.store.collect_files(limit, missing)
        });
        let collected = match decided.await {
            Ok(collected) => collected,
            Err(error) => {
                tracing::error!(?error, "decide which files to keep");
                return None;
            }
        };
        let hollow = self.to_forget();
        let collection = &mut locked(&self.view).collection;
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
        let mut view = locked(&self.view);
        view.faults.no_room = no_room;
        if !view.faults.no_room.is_empty() {
            view.faults.failed(now);
        }
        Ok(fit)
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
            let files = wanted.clone();
            let (reached, may_go, no_limit) = node
                .input(move |s| {
                    let reached = files
                        .iter()
                        .map(|f| s.store.file_reached(f.0.chat, f.0.hash));
                    let reached: Vec<_> = reached.collect::<Result<_>>()?;
                    let no_limit = s.store.file_limit()?.is_none();
                    Ok((reached, s.store.files_may_go()?, no_limit))
                })
                .await?;
            let mut free = self.free_room(node).await;
            let mut may_go = may_go;
            let mut reached = reached.into_iter();
            wanted.retain(|&(file, size)| {
                let come = reached.next().unwrap_or_default();
                let come = come.max(locked(&self.view).done.get(&file).copied().unwrap_or(0));
                let needed = size.saturating_sub(come);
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
        let asked = node.input(|s| Ok((s.store.files_may_go()?, s.store.file_limit()?)));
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
