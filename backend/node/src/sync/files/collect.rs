//! What the store keeps, and whether a file fits (`doc/design/files.md` 6).
//!
//! iroh-blobs deletes nothing when told. At an interval it asks what to keep,
//! and deletes the rest. It says nothing when it is done, but it asks again
//! only after that.
use std::cmp::Reverse;
use std::collections::HashSet;
use std::io;

use iroh_blobs::Hash;
use iroh_blobs::store::{GcConfig, ProtectOutcome};
use lalia_core::house::Stored;
use lalia_proto::trust::SyncScope;
use tokio::sync::oneshot;

use super::*;

/// None: delete nothing this time.
type Keep = Option<HashSet<Hash>>;
pub(super) type AskKeep = mpsc::UnboundedSender<oneshot::Sender<Keep>>;
pub(super) type KeepAsked = mpsc::UnboundedReceiver<oneshot::Sender<Keep>>;

/// The database needs this much on the same disk.
pub(super) const LEFT_FREE: u64 = 250_000_000;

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

/// A change of turn changes none of these. Each file has its own proof
/// through its chat, even when another chat wants the same bytes.
#[derive(Default)]
pub(super) struct Space {
    come: BTreeMap<FileId, u64>,
    downloads: Option<BTreeMap<FileId, u64>>,
    free: u64,
    may_go: u64,
    no_limit: bool,
}

impl Space {
    fn eligible(&self, row: &FileRow) -> bool {
        if let Some(allowed) = &self.downloads
            && row.key.feature == FeatureLabel::Chat
        {
            matches!(row.bytes, Bytes::Wanted | Bytes::Local)
                && allowed.get(&id(row)) == Some(&row.file.size)
        } else {
            row.bytes == Bytes::Wanted
        }
    }
}

/// What of the wanted files has room.
struct Room {
    fit: Vec<(FileId, u64, Turn)>,
    /// So much is to be given up for others of them.
    missing: u64,
    no_room: BTreeMap<FileId, Option<NoRoom>>,
}

/// So much has to go until this fits beside the reserve.
fn lacks(needed: u64, free: u64) -> u64 {
    needed.saturating_add(LEFT_FREE).saturating_sub(free)
}

#[derive(Default)]
pub(super) struct Collection {
    /// The store may be deleting these until it asks again. A row that wants
    /// one waits for that.
    pub given_up: BTreeSet<BlobHash>,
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
    pub leaving: BTreeSet<BlobHash>,
    /// Unfinished films in close order, just for this session. Each key
    /// keeps its own chat's proof even if the bytes are shared.
    pub closed: Vec<Closed>,
    /// What could still bring an item that names a stray. None: there are no
    /// strays.
    pub strays: Option<CaughtUp>,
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
        in_use.extend(self.store.watched_files(&self.files.open_films())?);
        in_use.extend(self.store.lists_in_use()?);
        in_use.extend(self.store.house_pins()?);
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
            if compared
                && matches!(status, ChatStatus::Ready { .. })
                && !read.holds_unread(a)?
                && !self.store.holds_unshown(a)?
            {
                ticked.chats.insert(a);
            }
        }
        let owner = |d: &DeviceId| roster.device_owner(*d);
        let lists = || ticked.lists.iter().filter(|&&d| roster.is_device_active(d));
        // The roster names every chat of a bridge, so any one list will do. A
        // blind holder, an unknown kind and a device that the roster lacks have
        // no owner either, but keep their strays: nothing says that of them.
        let bridge = roster.is_bridge_device(local);
        let own = |d: &DeviceId| owner(d).is_some_and(|m| owner(&local) == Some(m));
        let knows_all = |d: &DeviceId| bridge || roster.is_blind_peer(*d) || own(d);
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

#[derive(Clone)]
pub(super) struct Closed {
    pub key: FileKey,
    pub hash: BlobHash,
    size: u64,
    order: u64,
}

/// One observation per content, shared by the room check and collection.
pub(super) struct Recent {
    closed: Vec<Closed>,
    ranges: BTreeMap<BlobHash, ChunkRanges>,
    folders: Arc<folders::Folders>,
}

#[derive(Default)]
struct Candidates {
    closed: Vec<Closed>,
    parts: Vec<(BlobHash, u64)>,
}

impl Recent {
    /// Only the writer can say whether each name still gives access. A
    /// folder's list reader may be a step behind the entry in the chat.
    fn current(&self, s: &State) -> Result<Candidates> {
        let mut candidates = Candidates::default();
        if self.ranges.is_empty() {
            return Ok(candidates);
        }
        let read = s.store.sync()?;
        let trust = read.trust();
        if !trust.roster().is_device_active(s.local) {
            return Ok(candidates);
        }
        for film in &self.closed {
            let key = &film.key;
            let Some(ranges) = self.ranges.get(&film.hash) else {
                continue;
            };
            if ranges.is_empty() || !trust.rights(s.local, key.chat).reads {
                continue;
            }
            if let Some((share, of)) = lalia_core::film_of(key) {
                let Some(folder) = film_folder(s, key.chat, share)? else {
                    continue;
                };
                let at = (key.chat, share.to_vec());
                if of != film.hash
                    || folder
                        .list
                        .is_some_and(|list| self.folders.unlisted(&at, list.hash, of))
                {
                    continue;
                }
            } else if s.store.named_file(key)?.is_none_or(|f| f.hash != film.hash) {
                continue;
            }
            let held = len(ranges, film.size);
            if held == 0 {
                continue;
            }
            candidates.closed.push(film.clone());
            // A live alias can have finished meanwhile. Its row
            // decides whether the complete file stays.
            if held < film.size {
                candidates.parts.push((film.hash, held));
            }
        }
        Ok(candidates)
    }

    fn may_go(&self, s: &State) -> Result<u64> {
        let parts = self.current(s)?.parts;
        s.store
            .files_may_go_with_parts(&s.files_in_use(false)?, &parts)
    }
}

/// The films that a person watches or waits for. Nothing gives up their files
/// to make room.
#[derive(Default)]
pub(super) struct Films {
    pub(super) players: Mutex<Players>,
    pub closed: watch::Sender<()>,
}

#[derive(Default)]
pub(super) struct Players {
    open: BTreeMap<FileKey, Uses>,
    last_close: u64,
    /// Last film close for each key. A subtitle use can outlast the film,
    /// or start before the file driver has processed its close.
    pending: BTreeMap<FileKey, u64>,
}

/// A shared folder names content by hash: the same bytes can have both uses.
/// Keep the single watch until the last of both kinds closes.
#[derive(Default)]
struct Uses {
    film: Option<Weak<OpenFilm>>,
    subtitles: Option<Weak<OpenFilm>>,
    cancels: u64,
}

#[derive(Clone, Copy)]
enum Use {
    Film,
    Subtitles,
}

impl Uses {
    fn slot(&mut self, kind: Use) -> &mut Option<Weak<OpenFilm>> {
        match kind {
            Use::Film => &mut self.film,
            Use::Subtitles => &mut self.subtitles,
        }
    }
}

impl Players {
    pub(super) fn playing(&self) -> impl Iterator<Item = (&FileKey, &Weak<OpenFilm>)> {
        self.open
            .iter()
            .filter_map(|(key, uses)| Some((key, uses.film.as_ref()?)))
    }
}

/// Shared by all players with the same use, including those waiting for it.
pub(super) struct OpenFilm {
    pub(super) key: FileKey,
    kind: Use,
    files: Weak<Files>,
}

/// A click keeps the use alive, even before its task has started. A later
/// click can share the use but have seen a different number of Cancels.
#[cfg(any(unix, windows))]
#[derive(Clone)]
pub(super) struct Opening {
    pub(super) film: Arc<OpenFilm>,
    cancels: u64,
}

#[cfg(any(unix, windows))]
impl Opening {
    pub(super) fn cancelled(&self, files: &Files) -> bool {
        locked(&files.films.players).open[&self.film.key].cancels != self.cancels
    }
}

impl Drop for OpenFilm {
    fn drop(&mut self) {
        if let Some(files) = self.files.upgrade() {
            // A new player may have replaced this dead weak reference
            // while the destructor waited for the lock.
            let mut players = locked(&files.films.players);
            let Players {
                open,
                last_close,
                pending,
            } = &mut *players;
            let Some(uses) = open.get_mut(&self.key) else {
                return;
            };
            let current = uses.slot(self.kind);
            if !current
                .as_ref()
                .is_some_and(|p| std::ptr::eq(p.as_ptr(), self))
            {
                return;
            }
            *current = None;
            if matches!(self.kind, Use::Film) {
                *last_close += 1;
                pending.insert(self.key.clone(), *last_close);
            }
            // An expired weak pointer can still have a destructor waiting
            // here. Let that destructor record its close under the same lock.
            if uses.film.is_some() || uses.subtitles.is_some() {
                drop(players);
                files.turns.send_replace(());
                return;
            }
            open.remove(&self.key);
            drop(players);
            files.films.closed.send_replace(());
            if lalia_core::film_of(&self.key).is_some() {
                files.view_changed();
            }
        }
    }
}

impl Files {
    #[cfg(any(unix, windows))]
    pub(super) fn open_film(self: &Arc<Self>, key: &FileKey) -> Opening {
        self.open_use(key, Use::Film)
    }

    #[cfg(any(unix, windows))]
    pub(super) fn open_subtitles(self: &Arc<Self>, key: &FileKey) -> Opening {
        self.open_use(key, Use::Subtitles)
    }

    #[cfg(any(unix, windows))]
    fn open_use(self: &Arc<Self>, key: &FileKey, kind: Use) -> Opening {
        let mut players = locked(&self.films.players);
        let uses = players.open.entry(key.clone()).or_default();
        let cancels = uses.cancels;
        let current = uses.slot(kind);
        if let Some(film) = current.as_ref().and_then(Weak::upgrade) {
            return Opening { film, cancels };
        }
        let open = Arc::new(OpenFilm {
            key: key.clone(),
            kind,
            files: Arc::downgrade(self),
        });
        *current = Some(Arc::downgrade(&open));
        drop(players);
        self.turns.send_replace(());
        Opening {
            film: open,
            cancels,
        }
    }

    pub(super) fn cancel_openings(&self, key: &FileKey) {
        let mut players = locked(&self.films.players);
        if let Some(uses) = players.open.get_mut(key) {
            uses.cancels += 1;
            drop(players);
            // Even a wait for a list, before there is a row to remove.
            self.view_changed();
        }
    }

    /// What was wanted only for a film that is closed is wanted no more.
    pub(super) async fn stop_watching(&self, node: &Arc<Node>) -> Result<(), Fault> {
        node.file_input(|s| {
            let players = &s.files.films.players;
            let (open, pending) = {
                let players = locked(players);
                let open: Vec<_> = players.open.keys().cloned().collect();
                let mut pending = players.pending.clone();
                pending.retain(|key, _| !players.open.contains_key(key));
                (open, pending)
            };
            let stopped = s.store.stop_watching_with_sizes(&open)?;
            // A player that opened and closed during the commit will have
            // its own wake. Leave that newer close for the next turn.
            locked(players)
                .pending
                .retain(|key, order| pending.get(key) != Some(order));
            // A wake can cover several closes. The database gives no order,
            // and at startup it can also return watches of the last session.
            let mut stopped: BTreeMap<_, _> = stopped
                .into_iter()
                .map(|(key, hash, size)| (key, (hash, size)))
                .collect();
            let closed = &mut locked(&s.files.view).collection.closed;
            closed.retain(|film| {
                !pending.contains_key(&film.key) || !stopped.contains_key(&film.key)
            });
            for (key, order) in pending {
                if let Some((hash, size)) = stopped.remove(&key) {
                    closed.push(Closed {
                        key,
                        hash,
                        size,
                        order,
                    });
                }
            }
            closed.sort_unstable_by_key(|film| film.order);
            Ok(())
        })
        .await
    }

    pub(in crate::sync) fn open_films(&self) -> Vec<FileKey> {
        locked(&self.films.players).open.keys().cloned().collect()
    }

    async fn recent(&self, node: &Node) -> Result<Arc<Recent>> {
        let closed = {
            let view = locked(&self.view);
            let collection = &view.collection;
            let mut closed = collection.closed.clone();
            closed.retain(|film| !collection.holds_back(&film.hash));
            closed
        };
        let mut ranges = BTreeMap::new();
        if self.store.get().is_some() {
            let hashes: BTreeSet<_> = closed.iter().map(|film| film.hash).collect();
            for hash in hashes {
                ranges.insert(hash, self.stored_parts(hash).await?);
            }
        }
        Ok(Arc::new(Recent {
            closed,
            ranges,
            folders: node.folders.clone(),
        }))
    }

    pub(super) fn collection(&self) -> GcConfig {
        let asks = self.asks.0.clone();
        GcConfig {
            interval: observe::INTERVAL,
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
            self.has_asked();
            let stops = self.stopped.borrow().database.is_some();
            if !view.checked || view.faults.store.is_some() || stops {
                return None;
            }
            let chosen = std::mem::take(&mut view.collection.chosen);
            let waits = view.faults.no_room.values().any(Option::is_none);
            (chosen, waits)
        };
        // A paused House still reconciles a completion or withdrawal.
        if self.house.is_some()
            && let Err(fault) = self.settle_house(node).await
        {
            tracing::error!(error = ?fault.error(), "reconcile cancelled House transfers");
            return None;
        }
        let recent = match self.recent(node).await {
            Ok(recent) => recent,
            Err(error) => {
                tracing::error!(?error, "measure the pieces of closed films");
                return None;
            }
        };
        let missing = match self.missing(node, chosen, waits, recent.clone()).await {
            Ok(missing) => missing,
            Err(fault) => {
                let error = fault.error();
                if is_failure(&error) {
                    tracing::error!(?error, "measure the free room");
                }
                return None;
            }
        };
        let (gone, mut strays) = {
            let collection = &locked(&self.view).collection;
            (collection.leaving.clone(), collection.strays.clone())
        };
        let gone = match self.not_stored(gone).await {
            Ok(gone) => gone,
            Err(error) => {
                tracing::error!(?error, "ask the store what it has deleted");
                return None;
            }
        };
        let stored = match self.stored_hashes().await {
            Ok(stored) => stored,
            Err(error) => {
                tracing::error!(?error, "ask the store what it holds");
                return None;
            }
        };
        let decided = node.file_input(move |s| {
            s.store.files_deleted(&gone)?;
            let limit = s.store.file_limit()?;
            let caught_up = match &mut strays {
                Some(ticked) => s.has_caught_up(ticked)?,
                None => false,
            };
            let in_use = s.files_in_use(caught_up)?;
            let Candidates { closed, parts } = recent.current(s)?;
            let collected = s
                .store
                .collect_files_with_parts(limit, missing, &in_use, &parts)?;
            let left = !s.store.strays()?.is_empty();
            Ok((collected, strays.filter(|_| left), closed))
        });
        let (collected, strays, mut closed) = match decided.await {
            Ok(decided) => decided,
            Err(fault) => {
                let error = fault.error();
                if is_failure(&error) {
                    tracing::error!(?error, "decide which files to keep");
                }
                return None;
            }
        };
        if let Err(error) = self.clear_checks(node).await.map_err(Fault::error)
            && is_failure(&error)
        {
            tracing::error!(?error, "clear check values");
        }
        let hollow = self.to_forget();
        let mut unwanted: BTreeSet<_> = stored.difference(&collected.keep).copied().collect();
        unwanted.extend(&collected.given_up);
        unwanted.extend(&hollow);
        closed.retain(|film| collected.keep.contains(&film.hash) && !hollow.contains(&film.hash));
        let view = &mut *locked(&self.view);
        view.parts.retain(|file, _| !unwanted.contains(&file.hash));
        let collection = &mut view.collection;
        collection.closed = closed;
        collection.strays = strays;
        collection.leaving.clone_from(&collected.given_up);
        let first = !std::mem::replace(&mut collection.ran, true);
        collection.given_up = unwanted;
        self.has_decided();
        if collection.given_up.is_empty() && !first {
            return None;
        }
        let keep = collected.keep.difference(&hollow).copied().map(blob);
        Some(keep.collect())
    }

    async fn stored_hashes(&self) -> Result<BTreeSet<BlobHash>> {
        let Some(store) = self.store.get() else {
            return Ok(BTreeSet::new());
        };
        let mut stored = BTreeSet::new();
        for hash in store.blobs().list().hashes().await? {
            if hash != Hash::EMPTY {
                stored.insert(BlobHash::from_bytes(*hash.as_bytes()));
            }
        }
        Ok(stored)
    }

    async fn settle_house(&self, node: &Node) -> Result<(), Fault> {
        let mut hashes = node.file_input(|s| s.store.abandoned_house()).await?;
        {
            let exchange = self.exchange();
            hashes.retain(|&hash| !exchange.fetching(hash));
        }
        if hashes.is_empty() {
            return Ok(());
        }
        self.store().await?.sync_db().await?;
        let mut checked = Vec::new();
        for hash in hashes {
            let content = self.inventory_entry(hash).await?;
            if let Stored::Complete(size) = content
                && self.stored(hash).await? != Some(size)
            {
                return Err(anyhow::anyhow!("House file changed during sync").into());
            }
            checked.push((hash, content));
        }
        node.file_input(move |s| s.store.settle_house(checked))
            .await
    }

    async fn not_stored(&self, mut files: BTreeSet<BlobHash>) -> Result<BTreeSet<BlobHash>> {
        for hash in files.clone() {
            // The store always has the content of an empty file, and never
            // deletes it.
            let empty = blob(hash) == Hash::EMPTY;
            let status = self.store().await?.blobs().status(blob(hash)).await?;
            if !empty && !matches!(status, BlobStatus::NotFound) {
                files.remove(&hash);
            }
        }
        Ok(files)
    }

    async fn inventory_entry(&self, of: BlobHash) -> Result<Stored> {
        let hash = blob(of);
        let blobs = self.store().await?.blobs();
        Ok(match blobs.status(hash).await? {
            BlobStatus::NotFound => Stored::Missing,
            BlobStatus::Complete { size } if self.is_damaged(of, size) => {
                locked(&self.view).collection.hollow.insert(of, size);
                Stored::Damaged(size)
            }
            BlobStatus::Complete { size } => Stored::Complete(size),
            BlobStatus::Partial { .. } => Stored::Partial(blobs.observe(hash).await?.total_bytes()),
        })
    }

    /// Partial sizes in the store can describe a whole file even when
    /// only its last piece came. Count the present ranges, clipping the
    /// last piece only when we know its length.
    pub(super) async fn inventory(
        &self,
        node: &Node,
        exists: bool,
    ) -> Result<lalia_core::house::Inventory, Fault> {
        let mut absent = node.file_input(|s| s.store.house_pins()).await?;
        absent.remove(&BlobHash::from_bytes(*Hash::EMPTY.as_bytes()));
        let hashes = if exists {
            self.store().await?.blobs().list().hashes().await?
        } else {
            Vec::new()
        };
        let mut counts = lalia_core::house::Inventory::default();
        let mut pages = hashes.chunks(200);
        loop {
            let page = pages.next().unwrap_or_default();
            let mut stored = Vec::new();
            for &hash in page {
                if hash == Hash::EMPTY {
                    continue;
                }
                let of = BlobHash::from_bytes(*hash.as_bytes());
                absent.remove(&of);
                let content = self.inventory_entry(of).await?;
                if matches!(content, Stored::Missing) {
                    return Err(anyhow::anyhow!("missing file during House inventory").into());
                }
                stored.push((of, content));
            }
            if pages.len() == 0 {
                while stored.len() < 200 {
                    let Some(hash) = absent.pop_first() else {
                        break;
                    };
                    stored.push((hash, Stored::Missing));
                }
            }
            let last = pages.len() == 0 && absent.is_empty();
            counts = node
                .file_input(move |s| s.store.inventory_house(counts, stored, last))
                .await?;
            if last {
                return Ok(counts);
            }
        }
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
    async fn missing(
        &self,
        node: &Arc<Node>,
        chosen: u64,
        waits: bool,
        recent: Arc<Recent>,
    ) -> Result<u64, Fault> {
        let mut missing = 0;
        if waits {
            let rows = self.read_table(node).await?;
            let space = self.measure(node, &rows, Some(recent)).await?;
            missing = self.room(&rows, &space).missing;
        }
        if chosen > 0 {
            missing = missing.max(lacks(chosen, self.free_room(node).await));
        }
        Ok(missing)
    }

    /// Only the order changed. Even if the writer is stopped, the next
    /// transfer must be chosen for the player that waits now.
    pub(super) fn reorder(&self) {
        let (rows, space) = {
            let view = locked(&self.view);
            (view.rows.clone(), view.space.clone())
        };
        let wanted = self.that_fit(&rows, &space);
        if self.exchange().set_wanted(wanted) {
            self.exchange_changed();
        }
    }

    /// The wanted files, less those that do not fit or may just be deleted.
    pub(super) fn that_fit(&self, rows: &[FileRow], space: &Space) -> Vec<(FileId, u64, Turn)> {
        let Room { fit, no_room, .. } = self.room(rows, space);
        {
            let mut view = locked(&self.view);
            if let Some(queue) = &space.downloads
                && &view.queue != queue
            {
                view.queue.clone_from(queue);
                view.queue_change = view.queue_change.wrapping_add(1);
                self.view_changed();
            }
            // Even if the same file still does not fit, the amount missing
            // can have changed without a change of any row or fetch.
            if view.faults.no_room != no_room {
                view.faults.no_room = no_room;
                self.view_changed();
            }
        }
        self.count_making_room(rows);
        fit
    }

    /// How many bytes of these files need no room any more.
    pub(super) async fn come(
        &self,
        node: &Node,
        files: &[(FileId, u64)],
        ranges: &BTreeMap<BlobHash, ChunkRanges>,
    ) -> Result<Vec<u64>, Fault> {
        let asked: Vec<_> = files.iter().map(|&(file, _)| file).collect();
        let noted = node.file_input(move |s| {
            let noted = asked.iter().map(|f| s.store.file_reached(f.chat, f.hash));
            noted.collect::<Result<Vec<_>>>()
        });
        let mut come = Vec::new();
        let mut other = BTreeMap::new();
        for (&(file, size), noted) in files.iter().zip(noted.await?) {
            let proof = self.proved(file, noted);
            if proof.is_empty() {
                come.push(0);
                continue;
            }
            // A store that cannot be read has nothing. The fetch says why.
            let hash = file.hash;
            let stored = match ranges.get(&hash).or_else(|| other.get(&hash)) {
                Some(parts) => parts,
                None => {
                    let parts = self.stored_parts(hash).await.unwrap_or_default();
                    other.entry(hash).or_insert(parts)
                }
            };
            come.push(len(&(&proof & stored), size));
        }
        Ok(come)
    }

    pub(super) async fn measure(
        &self,
        node: &Arc<Node>,
        rows: &[FileRow],
        recent: Option<Arc<Recent>>,
    ) -> Result<Space, Fault> {
        let downloads = if let Some(house) = &self.house {
            Some(if house.downloads.load(Ordering::Acquire) {
                node.file_input(|s| s.store.house_downloads())
                    .await?
                    .into_iter()
                    .map(|(chat, hash, size)| (FileId { chat, hash }, size))
                    .collect()
            } else {
                BTreeMap::new()
            })
        } else {
            None
        };
        let mut space = Space {
            downloads,
            ..Space::default()
        };
        let mut files = BTreeMap::new();
        for row in rows {
            if space.eligible(row) && !locked(&self.view).collection.holds_back(&row.file.hash) {
                files.entry(id(row)).or_insert(row.file.size);
            }
        }
        if !files.is_empty() {
            let recent = match recent {
                Some(recent) => recent,
                None => self.recent(node).await?,
            };
            let files: Vec<_> = files.into_iter().collect();
            let come = self.come(node, &files, &recent.ranges).await?;
            space.come = files.into_iter().map(|(id, _)| id).zip(come).collect();
            (space.may_go, space.no_limit) = node
                .file_input(move |s| Ok((recent.may_go(s)?, s.store.file_limit()?.is_none())))
                .await?;
            space.free = self.free_room(node).await;
        }
        Ok(space)
    }

    fn room(&self, rows: &[FileRow], space: &Space) -> Room {
        let mut wanted: Vec<(FileId, u64, Turn)> = Vec::new();
        let mut known = BTreeMap::new();
        let open: BTreeSet<_> = locked(&self.films.players)
            .playing()
            .map(|(key, _)| key.clone())
            .collect();
        let mut stored = BTreeSet::new();
        let waiting = self.aims.borrow().waiting.clone();
        let mut by_hash = BTreeMap::new();
        for row in rows {
            if !space.eligible(row) || !space.come.contains_key(&id(row)) {
                continue;
            }
            let turn = if space.downloads.is_some() && row.key.feature == FeatureLabel::Chat {
                if row.stored {
                    stored.insert(row.file.hash);
                }
                Turn::House
            } else if open.contains(&row.key) {
                for w in &waiting {
                    if w.key == row.key && w.hash == row.file.hash {
                        let newest = by_hash.entry(w.hash).or_insert(w.click);
                        *newest = (*newest).max(w.click);
                    }
                }
                Turn::Watched
            } else {
                turn(&row.key)
            };
            let at = *known.entry(id(row)).or_insert(wanted.len());
            match wanted.get_mut(at) {
                Some(same) => same.2 = same.2.min(turn),
                None => wanted.push((id(row), row.file.size, turn)),
            }
        }
        // One writer serves all players of the same bytes, including one
        // already fetching through a different chat. Keep the proofs separate.
        for (file, _, turn) in &mut wanted {
            if let Some(&click) = by_hash.get(&file.hash) {
                *turn = Turn::Waiting(Reverse(click));
            }
        }
        // The first ones get the room.
        wanted.sort_by_key(|&(_, size, turn)| turn.priority(size));
        let mut no_room = BTreeMap::new();
        let mut missing = 0;
        if !wanted.is_empty() {
            wanted.retain(|(file, ..)| !locked(&self.view).collection.holds_back(&file.hash));
            let mut may_go = space.may_go;
            let mut free = space.free;
            let mut charged = BTreeMap::new();
            wanted.retain(|&(file, size, turn)| {
                let mut needed = size.saturating_sub(space.come[&file]);
                if turn == Turn::House && stored.contains(&file.hash) {
                    needed = 0;
                }
                // The exchange downloads one copy per hash. An alias can
                // have a different number of pieces accounted for.
                let prior = charged.get(&file.hash).copied().unwrap_or(0);
                let extra = needed.saturating_sub(prior);
                let lacks = lacks(extra, free);
                // An interactive download already in progress gets to finish.
                if lacks == 0
                    || self.house.is_none()
                        && matches!(self.exchange().moment(file), Moment::Fetching(_))
                {
                    free = free.saturating_sub(extra);
                    if turn == Turn::House && needed > prior {
                        charged.insert(file.hash, needed);
                    }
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
                        no_limit: space.no_limit,
                    };
                    no_room.insert(file, Some(why));
                }
                false
            });
        }
        Room {
            fit: wanted,
            missing,
            no_room,
        }
    }

    /// Whether a chosen file of this size can be taken. If not, room for the
    /// next try is made if possible.
    pub(super) async fn has_room(&self, node: &Node, needed: u64) -> Result<()> {
        let free = self.free_room(node).await;
        let lacks = lacks(needed, free);
        if lacks == 0 {
            return Ok(());
        }
        let recent = self.recent(node).await?;
        let asked = node.input(move |s| Ok((recent.may_go(s)?, s.store.file_limit()?)));
        let (may_go, limit) = asked.await?;
        let why = if lacks <= may_go {
            locked(&self.view).collection.chosen = needed;
            "Not enough room yet. Other files are given up for it. Choose it again in a minute."
                .to_owned()
        } else {
            NoRoom {
                missing: lacks - may_go,
                no_limit: limit.is_none(),
            }
            .words("add")
        };
        Err(io::Error::new(ErrorKind::StorageFull, why).into())
    }

    /// What is free on the disk. A system that does not say it lets the write
    /// decide.
    async fn free_room(&self, node: &Node) -> u64 {
        if let Some(free) = self.drawn_room().await {
            return free;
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
                if self.house.is_some() { 0 } else { u64::MAX }
            }
            Err(_) => 0,
        }
    }
}
