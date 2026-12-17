//! Transient, device-owned shares. A follower can supply verified bytes,
//! but only the original device can grant access through a live listing.
use super::*;
use lalia::folder_pages::{Announcement, REVISION_GONE, Tree};
use lalia_core::folders::{self, Listing};

#[path = "folder_link.rs"]
mod link;
#[cfg(all(test, target_os = "linux"))]
#[path = "folder_provider_tests.rs"]
mod provider_tests;
#[path = "folder_save.rs"]
mod save;
#[path = "folder_source.rs"]
mod source;
#[path = "folder_sync.rs"]
mod sync;
use sync::Review;

const PAGE: usize = 25;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Origin {
    revision: Id,
    pub(super) digest: Id,
}

struct Share {
    revision: Id,
    listing: Arc<Listing>,
    bytes: u64,
    auto_publish: bool,
}

struct CopySource {
    sender: EndpointId,
    revision: Id,
    index: usize,
    path: PathBuf,
}

impl Share {
    fn new(listing: Arc<Listing>, auto_publish: bool) -> Option<Self> {
        let revision = folders::revision(&listing).ok()?;
        let bytes = listing.entries.iter().map(|entry| entry.file.size).sum();
        Some(Self {
            revision,
            listing,
            bytes,
            auto_publish,
        })
    }

    // A digest alone is never a grant. Pin a request to the exact source
    // and the revision the member browsed, even for identical content.
    fn id(&self, sender: EndpointId, index: usize) -> Id {
        let mut hash = blake3::Hasher::new_derive_key("lalia/live/folder/file");
        hash.update(sender.as_bytes());
        hash.update(&self.revision);
        hash.update(&(index as u64).to_be_bytes());
        *hash.finalize().as_bytes()
    }

    fn card(&self, sender: EndpointId, index: usize) -> Option<Card> {
        let entry = self.listing.entries.get(index)?;
        Some(Card {
            scope: Scope::Public(None),
            author: sender,
            event: self.id(sender, index),
            filename: entry.path.rsplit('/').next()?.to_owned(),
            blob: network_blob(&entry.file).ok()?,
            object: entry.file.clone(),
            folder: Some(Origin {
                revision: self.revision,
                digest: entry.digest,
            }),
        })
    }
}

struct Saving {
    sender: EndpointId,
    revision: Id,
    path: PathBuf,
    done: usize,
    progress: watch::Receiver<usize>,
    count: usize,
    prefix: String,
    single: bool,
    follow: bool,
    task: tokio::task::JoinHandle<io::Result<save::Update>>,
    completed: Option<io::Result<save::Update>>,
}

impl Drop for Saving {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Saving {
    async fn next(slot: &mut Option<Self>) {
        let Some(saving) = slot else {
            return std::future::pending().await;
        };
        tokio::select! {
            Ok(()) = saving.progress.changed() => saving.done = *saving.progress.borrow_and_update(),
            result = &mut saving.task => saving.completed = Some(result.unwrap_or_else(|e| Err(io::Error::other(e)))),
        }
    }
}

struct Download {
    sender: EndpointId,
    path: PathBuf,
    prefix: String,
    single: bool,
    follow: bool,
    previous: Option<BTreeMap<String, Id>>,
    root_id: Option<Id>,
    directories: Option<sync::Directories>,
    restore: BTreeSet<String>,
}

fn receipt_key(key: &SigningKey) -> zeroize::Zeroizing<Id> {
    zeroize::Zeroizing::new(blake3::derive_key(
        "lalia/local/folder-backup-receipt",
        key.as_bytes(),
    ))
}

impl Download {
    fn start(
        self,
        share: Arc<Share>,
        store: Arc<BlobStore>,
        local: EndpointId,
        peers: Vec<Connection>,
        dir: &Path,
        key: &SigningKey,
    ) -> Saving {
        let Self {
            sender,
            path,
            prefix,
            single,
            follow,
            previous,
            root_id,
            directories,
            restore,
        } = self;
        let selection = share.selection(&prefix, single);
        let (updates, progress) = watch::channel(0);
        let revision = share.revision;
        let count = selection.len();
        let target = path.clone();
        let cache = dir.join("network.blobs");
        // Only the derived receipt key crosses into the download worker.
        let receipts = previous.as_ref().map(|_| receipt_key(key));
        let task = tokio::spawn(async move {
            let checking = updates.clone();
            let (mut output, pending) = tokio::task::spawn_blocking(move || {
                let mut output = save::Update::prepare(&target, single, previous, root_id, || {
                    checking.is_closed()
                })?;
                if let Some(dirs) = directories {
                    output.track(dirs, || checking.is_closed())?;
                }
                output.check_names(&selection, || checking.is_closed())?;
                for path in restore {
                    output.restore(path)?;
                }
                let mut pending = vec![];
                let mut needed = 0_u64;
                let mut largest = 0;
                for (index, entry) in selection {
                    if checking.is_closed() {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    if !output.reuse(&entry)? {
                        needed += entry.file.size;
                        largest = largest.max(
                            FileObject::sealed_len(entry.file.size)
                                .ok_or(io::ErrorKind::InvalidData)?,
                        );
                        pending.push((index, entry));
                    }
                }
                // Staging holds only one ciphertext at a time. On a common
                // volume it competes with the whole verified output tree.
                #[cfg(target_os = "linux")]
                if largest != 0 {
                    use std::os::unix::fs::MetadataExt;
                    if fs::metadata(&cache)?.dev()
                        == fs::metadata(crate::parent_dir(&target))?.dev()
                    {
                        needed = needed.saturating_add(largest);
                    } else if save::free(&cache)?.saturating_sub(largest) < 64 << 20 {
                        return Err(io::ErrorKind::StorageFull.into());
                    }
                }
                save::available(&target, needed)?;
                if let Some(key) = receipts {
                    output.prepare_backups(&key, || checking.is_closed())?;
                }
                Ok::<_, io::Error>((output, pending))
            })
            .await??;
            let reused = count - pending.len();
            for (done, (index, entry)) in pending.into_iter().enumerate() {
                let card = share
                    .card(sender, index)
                    .ok_or(io::ErrorKind::InvalidData)?;
                let staged = fetch(store.clone(), local, &peers, &card).await?;
                let cancel = updates.clone();
                output = tokio::task::spawn_blocking(move || {
                    output.push(&staged, &entry, || cancel.is_closed())?;
                    Ok::<_, io::Error>(output)
                })
                .await??;
                updates.send_replace(reused + done + 1);
            }
            Ok(output)
        });
        Saving {
            sender,
            revision,
            path,
            done: 0,
            progress,
            count,
            prefix,
            single,
            follow,
            task,
            completed: None,
        }
    }
}

async fn fetch(
    store: Arc<BlobStore>,
    local: EndpointId,
    peers: &[Connection],
    card: &Card,
) -> io::Result<Staged> {
    let mut staged = Staged::new(store, card.blob, FileObject::sealed_len(LIMIT).unwrap())?;
    for connection in peers {
        let offset = staged.offset();
        let request = FileRequest {
            event: card.event,
            offset,
            via: vec![local],
        };
        let Ok(recv) = request.open(connection).await else {
            continue;
        };
        match staged.receive_file(recv, offset, |_| Ok(())).await {
            Ok(measured) if measured == card.blob => return Ok(staged),
            Err(blob_transport::FetchError::Local(e)) => return Err(e),
            _ => (),
        }
    }
    Err(io::Error::other("folder transfer failed"))
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Choose {
        path: PathBuf,
    },
    Rescan,
    Review {
        id: String,
        offset: usize,
    },
    Confirm {
        id: String,
        #[serde(default)]
        auto_publish: bool,
    },
    AutoPublish {
        revision: String,
        enabled: bool,
    },
    Destination {
        path: PathBuf,
    },
    Reshare {
        enabled: bool,
    },
    Download {
        sender: EndpointId,
        revision: String,
        prefix: String,
        file: bool,
    },
    Follow {
        sender: EndpointId,
        revision: String,
        prefix: String,
    },
    Retry {
        sender: EndpointId,
        revision: String,
        prefix: String,
    },
    Rebind {
        sender: EndpointId,
        revision: String,
        prefix: String,
        replacement: String,
    },
    Check {
        sender: EndpointId,
        revision: String,
        prefix: String,
    },
    Restore {
        sender: EndpointId,
        revision: String,
        prefix: String,
        #[serde(default, deserialize_with = "restore_path")]
        path: Option<String>,
    },
    RestoreFolder {
        sender: EndpointId,
        revision: String,
        prefix: String,
        path: String,
    },
    Unfollow {
        sender: EndpointId,
        name: String,
        prefix: String,
    },
    Cancel,
    Stop {
        revision: String,
    },
    Browse {
        sender: EndpointId,
        revision: String,
        offset: usize,
        prefix: Option<String>,
    },
    Save {
        sender: EndpointId,
        revision: String,
        path: PathBuf,
    },
    CancelSave,
}

// Only an omitted path means all. A malformed single-file request,
// including an explicit null, can never broaden the user's selection.
fn restore_path<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

pub(super) struct Folders {
    source: source::Source,
    // Only the first, private review has a launch channel. An approved
    // root belongs to the network, including after a restart.
    review_chat: Option<String>,
    updates: watch::Sender<Announcement>,
    links: BTreeMap<EndpointId, link::Link>,
    tx: mpsc::Sender<link::Change>,
    rx: mpsc::Receiver<link::Change>,
    connected: usize,
    shares: BTreeMap<EndpointId, Arc<Share>>,
    serving: BTreeMap<Id, usize>,
    // (recipient, remote origin); None is our own publication. Losing
    // one link or listing must not interrupt unrelated long downloads.
    grants: BTreeMap<(EndpointId, Option<EndpointId>), watch::Sender<()>>,
    damage: watch::Sender<Option<std::sync::Weak<Tree>>>,
    damaged: watch::Receiver<Option<std::sync::Weak<Tree>>>,
    page: Option<sync::Page>,
    preferences: sync::Preferences,
    prefs_loaded: bool,
    prefs_error: bool,
    copies: BTreeMap<Id, CopySource>,
    saving: Option<Saving>,
    problem: Option<String>,
    saved: Option<PathBuf>,
}

impl Default for Folders {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel(8);
        let (damage, damaged) = watch::channel(None);
        Self {
            source: Default::default(),
            review_chat: None,
            updates: watch::Sender::default(),
            links: BTreeMap::new(),
            tx,
            rx,
            connected: 0,
            shares: BTreeMap::new(),
            serving: BTreeMap::new(),
            grants: BTreeMap::new(),
            damage,
            damaged,
            page: None,
            preferences: sync::Preferences::default(),
            prefs_loaded: false,
            prefs_error: false,
            copies: BTreeMap::new(),
            saving: None,
            problem: None,
            saved: None,
        }
    }
}

impl Folders {
    pub(super) fn retain_review(&mut self, allowed: impl FnOnce(&str) -> bool) {
        if self.review_chat.as_deref().is_some_and(|id| !allowed(id)) {
            self.source.cancel();
            self.review_chat = None;
        }
    }

    pub(super) fn no_preferences(dir: &Path) -> bool {
        sync::Preferences::absent(dir)
    }

    pub(super) fn reshare(&self) -> bool {
        self.preferences.reshare
    }

    pub(super) fn invalidate_providers(&mut self) {
        self.grants.clear();
    }

    fn grant(&mut self, recipient: EndpointId, origin: Option<EndpointId>) -> watch::Receiver<()> {
        self.grants
            .entry((recipient, origin))
            .or_default()
            .subscribe()
    }

    pub(super) async fn next(slot: &mut Option<Self>) {
        let Some(state) = slot else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = state.source.update() => (),
            () = Saving::next(&mut state.saving) => (),
            Ok(()) = state.damaged.changed() => {
                let tree = state.damaged.borrow_and_update().as_ref().and_then(std::sync::Weak::upgrade);
                if let Some(tree) = tree
                    && matches!(&*state.updates.borrow(), Announcement::Paged(current, _) if Arc::ptr_eq(&tree, current))
                {
                    eprintln!("Could not verify the current shared folder index; withdrawing it.");
                    state.updates.send_replace(Announcement::Withdrawn);
                    state.grants.retain(|(_, origin), _| origin.is_some());
                    state.serving.clear();
                    state.problem = Some("Could not verify the shared folder index. Check storage and rescan the folder.".into());
                }
            }
            Some(change) = state.rx.recv() => {
                if state.links.get(&change.sender).is_some_and(|l| l.matches(change.connection)) {
                    if let Some(old) = state.shares.get(&change.sender)
                        && change.share.as_ref().is_none_or(|s| old.revision != s.revision) {
                        state.grants.retain(|(_, origin), _| *origin != Some(change.sender));
                    }
                    if let Some(share) = change.share {
                        state.shares.insert(change.sender,Arc::new(share));
                    } else {
                        state.shares.remove(&change.sender);
                    }
                }
            }
        }
    }

    pub(super) fn refresh(
        &mut self,
        dir: &Path,
        directory: &Directory,
        links: &mut BTreeMap<EndpointId, Live>,
        local: EndpointId,
        key: &SigningKey,
        store: &Arc<BlobStore>,
    ) {
        if !self.prefs_loaded {
            self.prefs_loaded = true;
            match sync::Preferences::load(dir, directory.genesis(), local, key) {
                Ok(prefs) => self.preferences = prefs,
                Err(_) => {
                    self.prefs_error = true;
                    self.preferences.reshare = false;
                }
            }
        }
        self.source
            .load(dir, directory.genesis(), *local.as_bytes(), key);
        self.source
            .publish_if_ready(dir, directory.genesis(), *local.as_bytes(), key);
        let eligible = |endpoint: EndpointId, connection: &Connection| {
            let grant = directory.local_grant(endpoint)?;
            (connection.alpn() == transport::ALPN
                && connection.close_reason().is_none()
                && directory.roster.permits_general(&grant))
            .then_some(grant)
        };
        let before = self.links.len();
        self.links.retain(|&id, l| {
            links.get(&id).is_some_and(|live| {
                eligible(id, &live.connection)
                    .is_some_and(|g| l.current(&live.connection, g.signing_key))
            })
        });
        let prior = self.shares.len();
        self.shares
            .retain(|&id, _| id == local || self.links.contains_key(&id));
        if self.shares.len() != prior || self.links.len() != before {
            self.grants.retain(|(peer, origin), _| {
                self.links.contains_key(peer)
                    && origin.is_none_or(|id| self.shares.contains_key(&id))
            });
        }
        let mut connected = BTreeSet::new();
        for (&id, live) in links.iter_mut() {
            let connection = &live.connection;
            if let Some(grant) = eligible(id, connection) {
                let peer = self.links.entry(id).or_insert_with(|| {
                    link::Link::new(
                        connection.clone(),
                        directory.genesis(),
                        grant.signing_key,
                        self.tx.clone(),
                    )
                });
                if let Some((challenge, stream)) = live.folder_request.take() {
                    peer.subscribe(
                        stream,
                        challenge,
                        local,
                        directory.genesis(),
                        key,
                        self.updates.subscribe(),
                    );
                }
                if peer.subscribed() {
                    connected.insert(grant.account);
                }
            }
        }
        if let Some(grant) = directory.local_grant(local) {
            connected.remove(&grant.account);
        }
        self.connected = connected.len();
        let auto = self.source.auto_publish();
        if self
            .shares
            .get(&local)
            .map(|s| (s.revision, s.auto_publish))
            != self.source.revision.map(|revision| (revision, auto))
        {
            self.shares.remove(&local);
            if let Some(listing) = &self.source.approved
                && let Some(share) = Share::new(listing.clone(), auto)
            {
                self.shares.insert(local, Arc::new(share));
            }
        }
        let visible = self
            .source
            .visible()
            .map_or(Announcement::Withdrawn, |listing| {
                Announcement::Inline(listing, auto)
            });
        self.announce(local, visible);
        if self.page.as_ref().is_some_and(|page| {
            self.shares
                .get(&page.sender)
                .is_none_or(|s| s.revision != page.revision)
        }) {
            self.page = None;
        }
        let shares = &self.shares;
        self.copies.retain(|_, copy| {
            shares
                .get(&copy.sender)
                .is_some_and(|share| share.revision == copy.revision)
        });
        for follow in &mut self.preferences.follows {
            let current = shares.get(&follow.sender).filter(|s| follow.current(s));
            follow.review.retain(current.map(|s| s.revision));
        }
        if let Some(saving) = &mut self.saving {
            if self
                .shares
                .get(&saving.sender)
                .is_none_or(|s| s.revision != saving.revision)
            {
                if !saving.follow {
                    self.problem = Some(
                        "The shared folder changed or disconnected. No folder was saved.".into(),
                    );
                }
                self.saving = None;
            } else if let Some(result) = saving.completed.take() {
                let mut follow = self
                    .preferences
                    .follows
                    .iter_mut()
                    .find(|f| saving.follow && f.path == saving.path);
                let result = result.and_then(|output| {
                    let root_id = if saving.follow {
                        Some(output.root_id()?)
                    } else {
                        None
                    };
                    let publication = output.finish()?;
                    if let Some(f) = &mut follow {
                        f.root_id = root_id;
                    }
                    Ok(publication)
                });
                let mut changed = false;
                let restored = follow.as_mut().and_then(|f| {
                    f.review.on_save(saving.revision, &result, || {
                        save::replacement(&f.path)
                            .ok()
                            .filter(|candidate| f.root_id != Some(candidate.0))
                    })
                });
                match result {
                    // Re-enter normal scheduling below, retaining only
                    // unfulfilled restore requests for this same revision.
                    Ok(save::Publication::Replan {
                        published,
                        directories,
                    }) => {
                        if let Some(f) = follow
                            && (!published.is_empty()
                                || f.directories.as_ref() != Some(&directories))
                        {
                            f.directories = Some(directories);
                            f.checkpoint(published);
                            changed = true;
                        }
                    }
                    Ok(save::Publication::Complete {
                        removed,
                        mut directories,
                    }) => {
                        let share = &self.shares[&saving.sender];
                        let mut hashes = BTreeMap::new();
                        for (index, entry) in share.selection(&saving.prefix, saving.single) {
                            if removed.contains_key(&entry.path) {
                                let id = share.id(saving.sender, index);
                                if self
                                    .copies
                                    .get(&id)
                                    .is_some_and(|c| c.path == saving.path.join(&entry.path))
                                {
                                    self.copies.remove(&id);
                                }
                                continue;
                            }
                            let path = if saving.single {
                                saving.path.clone()
                            } else {
                                saving.path.join(&entry.path)
                            };
                            self.copies.insert(
                                share.id(saving.sender, index),
                                CopySource {
                                    sender: saving.sender,
                                    revision: saving.revision,
                                    index,
                                    path,
                                },
                            );
                            hashes.insert(entry.path, entry.digest);
                        }
                        if let Some(f) = follow {
                            if let Some(request) = restored {
                                if request.files.iter().any(|path| removed.contains_key(path)) {
                                    self.problem = Some(
                                        "Some files stayed removed because a local file is in the way. Move it aside and choose Get it again.".into(),
                                    );
                                }
                                if let Some(folder) = request.folder {
                                    directories.removed.remove(&folder);
                                }
                            }
                            directories.complete(share, &f.prefix, &hashes);
                            f.directories = Some(directories);
                            f.removed = removed.keys().cloned().collect();
                            hashes.extend(removed);
                            f.previous = Some(hashes);
                            changed = true;
                        }
                        self.saved = Some(saving.path.clone());
                    }
                    Err(error) if saving.follow && error.kind() == io::ErrorKind::NotConnected => {
                        self.problem = Some(
                            if follow.is_some_and(|f| f.review.replacement().is_some()) {
                                "Sync paused: the original destination folder was replaced or moved. Reconnect it and choose Retry sync, or confirm the folder now at this path with Use this folder."
                            } else {
                                "Sync paused: the original destination folder is unavailable. Reconnect it and choose Retry sync."
                            }.into(),
                        );
                    }
                    Err(error) if error.kind() == io::ErrorKind::StorageFull => {
                        self.problem =
                            Some("Not enough free space for the download and temporary files.".into())
                    }
                    Err(error) if saving.follow && error.kind() == io::ErrorKind::QuotaExceeded => {
                        self.problem = Some(
                            "Sync paused: storage needs review. Check older copies in .lalia-backups and your storage quota, then choose Retry sync.".into(),
                        )
                    }
                    Err(error)
                        if saving.follow && error.kind() == io::ErrorKind::CrossesDevices =>
                    {
                        self.problem = Some(
                            "Sync paused. Keep .lalia-backups on the same filesystem as the synced files, then choose Retry sync.".into(),
                        )
                    }
                    Err(error) if error.get_ref().is_some_and(|e| e.is::<save::NameCollision>()) => {
                        self.problem = Some(error.to_string())
                    }
                    Err(error) if saving.follow && error.kind() == io::ErrorKind::AlreadyExists => {
                        let path = error.get_ref().map_or_else(String::new, |path| format!(" to “\u{2068}{path}\u{2069}”"));
                        self.problem = Some(format!(
                            "Sync paused to protect local changes{path}. Move your edits aside and choose Retry sync."
                        ))
                    }
                    Err(error) if saving.follow && error.kind() == io::ErrorKind::NotADirectory => {
                        self.problem = Some(
                            "Sync paused. Check the destination and make sure any .lalia-backups links point to existing directories, then choose Retry sync.".into(),
                        )
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        self.problem = Some("That destination already exists. Choose a new name.".into())
                    }
                    Err(_) => {
                        self.problem = Some(
                            "Could not download and verify the entire folder. Check the connection and destination.".into(),
                        )
                    }
                }
                if changed
                    && self
                        .preferences
                        .persist(dir, directory.genesis(), local, key)
                        .is_err()
                {
                    self.prefs_error = true;
                }
                self.saving = None;
            }
        }
        if self.saving.is_none() && !self.prefs_error {
            for f in &mut self.preferences.follows {
                let Some(share) = self.shares.get(&f.sender) else {
                    continue;
                };
                if !f.review.can_save(share.revision) || !f.current(share) {
                    continue;
                }
                if self
                    .source
                    .root
                    .as_ref()
                    .is_some_and(|root| f.path.starts_with(root))
                {
                    f.review.interrupt(share.revision);
                    self.problem =
                        Some("Choose a download location outside your shared folder.".into());
                    continue;
                }
                let download = Download {
                    sender: f.sender,
                    prefix: f.prefix.clone(),
                    path: f.path.clone(),
                    single: false,
                    follow: true,
                    previous: f.previous.clone(),
                    root_id: f.root_id,
                    directories: f.directories.clone(),
                    restore: f.restoring(share.revision),
                };
                self.saving = Some(download.start(
                    share.clone(),
                    store.clone(),
                    local,
                    sources(links, f.sender, &[]),
                    dir,
                    key,
                ));
                break;
            }
        }
    }

    fn selected(&self, sender: EndpointId, revision: &str) -> Result<&Arc<Share>> {
        self.shares
            .get(&sender)
            .filter(|share| hex::encode(share.revision) == revision)
            .ok_or_else(|| "stale_folder".into())
    }

    fn check_target(&self, path: &Path, dir: &Path) -> Result<()> {
        if !path.is_absolute()
            || path.file_name().is_none()
            || path.starts_with(dir)
            || self
                .source
                .root
                .as_ref()
                .is_some_and(|root| path.starts_with(root))
        {
            return Err(
                "Choose a download location outside your profile and shared folder.".into(),
            );
        }
        Ok(())
    }

    fn announce(&mut self, local: EndpointId, visible: Announcement) {
        match (&*self.updates.borrow(), &visible) {
            (Announcement::Inline(old, prior), Announcement::Inline(new, auto))
                if Arc::ptr_eq(old, new) && prior == auto =>
            {
                return;
            }
            (Announcement::Paged(old, prior), Announcement::Paged(new, auto))
                if old.revision() == new.revision() && prior == auto =>
            {
                return;
            }
            (Announcement::Withdrawn, Announcement::Withdrawn) => return,
            _ => (),
        }
        self.grants.retain(|(_, origin), _| origin.is_some());
        self.serving.clear();
        let Announcement::Inline(listing, auto) = visible else {
            self.updates.send_replace(visible);
            return;
        };
        let mut announcement = Announcement::default();
        if let Some(owner) = self.shares.get(&local) {
            let current = if Arc::ptr_eq(&owner.listing, &listing) {
                Some(owner.clone())
            } else {
                Share::new(listing, auto).map(Arc::new)
            };
            if let Some(current) = current {
                // The visible subset may have different indices from
                // the owner's approval while changes await review.
                let approved = &owner.listing.entries;
                for (i, entry) in current.listing.entries.iter().enumerate() {
                    if let Ok(index) = approved.binary_search_by(|e| e.path.cmp(&entry.path))
                        && &approved[index] == entry
                    {
                        self.serving.insert(current.id(local, i), index);
                    }
                }
                announcement = Announcement::Inline(current.listing.clone(), auto);
            }
        }
        self.updates.send_replace(announcement);
    }

    pub(super) fn view(&mut self, local: EndpointId) -> Value {
        let shares:Vec<_>=self.shares.iter().map(|(&sender,s)| json!({
            "sender":sender.to_string(),"revision":hex::encode(s.revision),"status":"listed",
            "name":s.listing.name,"count":s.listing.entries.len(),"bytes":s.bytes,"online":true,
            "auto_publish":s.auto_publish,
        })).collect();
        let page = self.page.as_ref().map(|p| &p.view);
        let follows: Vec<_> = self
            .preferences
            .follows
            .iter()
            .map(|f| {
                let status = if self
                    .saving
                    .as_ref()
                    .is_some_and(|s| s.follow && s.path == f.path)
                {
                    "syncing"
                } else {
                    match f.review {
                        Review::Current(_) => "current",
                        Review::Failed { .. } => "failed",
                        Review::Waiting | Review::Restoring(_) => "waiting",
                    }
                };
                let removed: Vec<_> = f
                    .removed
                    .iter()
                    .map(|path| {
                        let available = self
                            .shares
                            .get(&f.sender)
                            .is_some_and(|s| f.available(s, path));
                        json!({"path":path,"available":available})
                    })
                    .collect();
                let removed_folders: Vec<_> =
                    f.directories.iter().flat_map(|d| &d.removed).collect();
                json!({"sender":f.sender.to_string(),"name":f.name,"prefix":f.prefix,"path":f.path,
                "status":status,"removed":removed,"removed_folders":removed_folders,
                "replacement":f.review.replacement().map(|(id, _)| hex::encode(id)),
                "replacement_empty":f.review.replacement().is_some_and(|(_, empty)| empty)})
            })
            .collect();
        let save = self.saving.as_ref().map(|s| {
            let listing = &self.shares[&s.sender].listing;
            json!({"sender":s.sender.to_string(),"revision":hex::encode(s.revision),
                "count":s.count,"done":s.done,"name":listing.name})
        });
        debug_assert_eq!(
            self.source.revision,
            self.shares.get(&local).map(|s| s.revision)
        );
        let prefs_problem = self.prefs_error.then_some(
            "Could not verify or save folder preferences. Automatic downloads are paused.",
        );
        let destination = self.preferences.destination();
        let free_bytes = destination
            .as_deref()
            .and_then(|dir| save::free(dir).ok())
            .map(|n| n.min(i64::MAX as u64));
        json!({"busy":self.source.busy(),"scan":self.source.progress(),
            "public_channels":true,"review_chat":self.review_chat,
            "problem":prefs_problem.or(self.problem.as_deref()).or(self.source.problem),
            "destination":destination, "free_bytes":free_bytes,"reshare":self.preferences.reshare,
            "auto_publish":self.source.auto_publish(),"follows":follows,
            "can_retry":!self.prefs_error,
            "can_restore":!self.prefs_error,
            "can_restore_folder":!self.prefs_error,
            "connected":self.connected,"shares":shares,"review":self.source.view(),"page":page,
            "save":save,"saved":self.saved.take()})
    }

    pub(super) fn cards(
        &self,
        previous: &BTreeMap<Id, Card>,
        saved: &BTreeMap<Id, Saved>,
    ) -> Vec<Card> {
        // Keep active downloads visible across page changes without hashing
        // every file in every share again on each progress notification.
        let mut result = Vec::new();
        if let Some(page) = &self.page {
            let share = &self.shares[&page.sender];
            result.extend(
                page.indices
                    .iter()
                    .filter_map(|&index| share.card(page.sender, index)),
            );
        }
        let visible: BTreeSet<_> = result.iter().map(|card| card.event).collect();
        for (id, card) in previous {
            if let Some(origin) = card.folder
                && saved.contains_key(id)
                && !visible.contains(id)
                && self
                    .shares
                    .get(&card.author)
                    .is_some_and(|s| s.revision == origin.revision)
            {
                result.push(card.clone());
            }
        }
        result
    }
}

impl Session<'_> {
    pub(in crate::network) fn folder_command(
        &mut self,
        seq: Option<u64>,
        command: Value,
    ) -> (Option<u64>, Option<String>) {
        let result = self.folder_action(seq, command);
        let error = result.err().map(|e| {
            if e.is::<io::Error>() {
                "storage".to_owned()
            } else {
                e.to_string()
            }
        });
        if let Some(files) = &mut self.files {
            files.error = error.clone();
        }
        (seq, error)
    }

    fn folder_action(&mut self, seq: Option<u64>, mut command: Value) -> Result<()> {
        if !self.can_offer() || !self.directory.roster.general_folders() {
            if let Some(files) = &mut self.files {
                files.folders = None;
            }
            return Err("not_trusted".into());
        }
        let mut action = command["action"].take();
        let target = action
            .as_object_mut()
            .ok_or("invalid_command")?
            .remove("chat")
            .ok_or("invalid_command")?;
        let chat = target.as_str().ok_or("invalid_command")?;
        let op: Command = serde_json::from_value(action).map_err(|_| "invalid_command")?;
        seq.ok_or("invalid_command")?;
        let files = self.files.as_mut().ok_or("folder_unavailable")?;
        let state = files.folders.as_mut().ok_or("folder_unavailable")?;
        let allowed = |id: &str| {
            self.general
                .as_ref()
                .is_some_and(|g| g.file_target(&self.directory, id))
        };
        state.retain_review(allowed);
        if !allowed(chat) {
            return Err("not_trusted".into());
        }
        if matches!(op, Command::Review { .. } | Command::Confirm { .. })
            && state.review_chat.as_deref().is_some_and(|id| id != chat)
        {
            return Err("stale_review".into());
        }
        state.problem = None;
        let persist = |prefs: &sync::Preferences| {
            prefs.persist(self.dir, self.directory.genesis(), self.local, &self.key)
        };
        match op {
            Command::Choose { path } => {
                let profile = self.dir.canonicalize()?;
                if profile.starts_with(&path)
                    || path.starts_with(&profile)
                    || state
                        .preferences
                        .follows
                        .iter()
                        .any(|f| f.path.starts_with(&path) || path.starts_with(&f.path))
                    || state
                        .saving
                        .as_ref()
                        .is_some_and(|s| s.path.starts_with(&path) || path.starts_with(&s.path))
                {
                    return Err("Choose a folder outside your profile and synced downloads.".into());
                }
                state.source.choose(path)?;
                state.review_chat = Some(chat.to_owned());
            }
            Command::Rescan => state.source.rescan()?,
            Command::Cancel => {
                state.source.cancel();
                state.review_chat = None;
            }
            Command::Review { id, offset } => state.source.page(&id, offset)?,
            Command::Confirm { id, auto_publish } => {
                state.source.confirm_with_auto(
                    &id,
                    auto_publish,
                    self.dir,
                    self.directory.genesis(),
                    *self.local.as_bytes(),
                    &self.key,
                )?;
                state.review_chat = None;
            }
            Command::AutoPublish { revision, enabled } => {
                state.selected(self.local, &revision)?;
                state.source.set_auto_publish(
                    enabled,
                    self.dir,
                    self.directory.genesis(),
                    *self.local.as_bytes(),
                    &self.key,
                )?;
            }
            Command::Destination { path } => {
                state.check_target(&path, &self.dir.canonicalize()?)?;
                let mut prefs = state.preferences.clone();
                prefs.set_destination(path)?;
                persist(&prefs)?;
                state.preferences = prefs;
                state.prefs_error = false;
            }
            Command::Reshare { enabled } => {
                if !enabled {
                    // Stop in-flight providers even on a read-only disk.
                    state.preferences.reshare = false;
                    state.grants.retain(|(_, origin), _| origin.is_none());
                    files.grants.retain(|event, _| {
                        files
                            .cards
                            .get(event)
                            .is_some_and(|c| c.author == self.local)
                    });
                }
                let mut prefs = state.preferences.clone();
                prefs.reshare = enabled;
                if persist(&prefs).is_err() {
                    state.prefs_error = true;
                    return Err(
                        "Could not save resharing preferences. Check storage before restarting."
                            .into(),
                    );
                }
                state.preferences = prefs;
                state.prefs_error = false;
            }
            Command::Follow {
                sender,
                revision,
                prefix,
            } => {
                if sender == self.local {
                    return Err("folder_unavailable".into());
                }
                let share = state.selected(sender, &revision)?;
                state.check_target(
                    &state.preferences.destination().ok_or("invalid_path")?,
                    &self.dir.canonicalize()?,
                )?;
                let mut prefs = state.preferences.clone();
                prefs.follow(sender, share, prefix)?;
                let target = &prefs.follows.last().unwrap().path;
                if state.saving.as_ref().is_some_and(|s| s.path == *target) {
                    return Err("folder_busy".into());
                }
                persist(&prefs)?;
                state.preferences = prefs;
                state.prefs_error = false;
            }
            Command::Rebind {
                sender,
                revision,
                prefix,
                replacement,
            } => {
                if state.prefs_error {
                    return Err("folder_unavailable".into());
                }
                let share = state.selected(sender, &revision)?.clone();
                let index = state
                    .preferences
                    .follows
                    .iter()
                    .position(|f| {
                        f.matches(sender, &share.listing.name, &prefix)
                            && f.review.checked(share.revision)
                            && f.current(&share)
                    })
                    .ok_or("stale_folder")?;
                let follow = &mut state.preferences.follows[index];
                // A confirmation for a previous mount must never rebind a
                // different directory now occupying the same path. The worker
                // checks this pin again before inspecting or staging files.
                let candidate = follow.review.replacement().ok_or("stale_folder")?;
                if save::replacement(&follow.path).ok() != Some(candidate) {
                    follow.review.withdraw_replacement(share.revision);
                    return Err("stale_folder".into());
                }
                if hex::encode(candidate.0) != replacement {
                    return Err("stale_folder".into());
                }
                let mut prefs = state.preferences.clone();
                prefs.follows[index].rebind(candidate.0)?;
                persist(&prefs)?;
                state.preferences = prefs;
            }
            Command::Retry {
                sender,
                ref revision,
                ref prefix,
            }
            | Command::Check {
                sender,
                ref revision,
                ref prefix,
            }
            | Command::Restore {
                sender,
                ref revision,
                ref prefix,
                ..
            }
            | Command::RestoreFolder {
                sender,
                ref revision,
                ref prefix,
                ..
            } => {
                if state.prefs_error {
                    return Err("folder_unavailable".into());
                }
                let share = state.selected(sender, revision)?.clone();
                let follow = state
                    .preferences
                    .follows
                    .iter_mut()
                    .find(|f| f.matches(sender, &share.listing.name, prefix))
                    .filter(|f| f.current(&share))
                    .ok_or("stale_folder")?;
                match op {
                    Command::Restore { path, .. } => {
                        follow.request_restore(&share, path.as_deref(), None)?
                    }
                    Command::RestoreFolder { path, .. } => {
                        follow.request_restore(&share, None, Some(path))?
                    }
                    _ => follow
                        .review
                        .requeue(share.revision, matches!(op, Command::Retry { .. }))?,
                }
            }
            Command::Unfollow {
                sender,
                name,
                prefix,
            } => {
                let mut prefs = state.preferences.clone();
                let index = prefs
                    .follows
                    .iter()
                    .position(|f| f.matches(sender, &name, &prefix))
                    .ok_or("stale_folder")?;
                let removed = prefs.follows.remove(index);
                persist(&prefs)?;
                state.preferences = prefs;
                state.prefs_error = false;
                if state
                    .saving
                    .as_ref()
                    .is_some_and(|s| s.follow && s.path == removed.path)
                {
                    state.saving = None;
                }
            }
            Command::Stop { revision } => {
                state.selected(self.local, &revision)?;
                state.source.stopped(self.dir)?;
            }
            Command::Browse {
                sender,
                revision,
                offset,
                prefix,
            } => {
                let share = state.selected(sender, &revision)?;
                state.page = Some(sync::Page::new(share, sender, prefix, offset)?);
            }
            Command::Save { .. } | Command::Download { .. } => {
                if state.saving.is_some() {
                    return Err("folder_busy".into());
                }
                let (sender, revision, prefix, single, destination) = match op {
                    Command::Save {
                        sender,
                        revision,
                        path,
                    } => (sender, revision, String::new(), false, Some(path)),
                    Command::Download {
                        sender,
                        revision,
                        prefix,
                        file,
                    } => (sender, revision, prefix, file, None),
                    _ => unreachable!(),
                };
                let share = state.selected(sender, &revision)?.clone();
                if !state.links.contains_key(&sender) {
                    return Err("folder_unavailable".into());
                }
                let path = match destination {
                    Some(path) => path,
                    None => {
                        state.check_target(
                            &state.preferences.destination().ok_or("invalid_path")?,
                            &self.dir.canonicalize()?,
                        )?;
                        state.preferences.target(&share, &prefix, single)?
                    }
                };
                state.check_target(&path, &self.dir.canonicalize()?)?;
                let download = Download {
                    sender,
                    path,
                    prefix,
                    single,
                    follow: false,
                    previous: None,
                    root_id: None,
                    directories: None,
                    restore: BTreeSet::new(),
                };
                state.saving = Some(download.start(
                    share,
                    files.store.clone(),
                    self.local,
                    sources(&self.links, sender, &[]),
                    self.dir,
                    &self.key,
                ));
            }
            Command::CancelSave => {
                let saving = state.saving.take().ok_or("folder_unavailable")?;
                if saving.follow
                    && let Some(f) = state
                        .preferences
                        .follows
                        .iter_mut()
                        .find(|f| f.path == saving.path)
                {
                    f.review.interrupt(saving.revision);
                }
            }
        }
        Ok(())
    }
}

impl Files {
    pub(in crate::network) fn serve_page(
        &mut self,
        connection: &Connection,
        request: lalia::network_sync::FolderPage,
        mut send: SendStream,
    ) {
        use iroh_blobs::protocol::{ERR_INTERNAL, ERR_PERMISSION};
        let Some(state) = &mut self.folders else {
            let _ = send.reset(ERR_PERMISSION);
            return;
        };
        let sender = connection.remote_id();
        let Some(mut active) = state
            .links
            .get(&sender)
            .and_then(|link| link.pages(connection))
        else {
            let _ = send.reset(ERR_PERMISSION);
            return;
        };
        if *active.borrow_and_update() != Some(request.revision) {
            let _ = send.reset(REVISION_GONE);
            return;
        }
        let mut updates = state.updates.subscribe();
        let Announcement::Paged(tree, _) = updates.borrow_and_update().clone() else {
            let _ = send.reset(REVISION_GONE);
            return;
        };
        if request.revision != tree.revision() {
            let _ = send.reset(REVISION_GONE);
            return;
        }
        let Some(slot) = self.slots.acquire(sender) else {
            let _ = send.reset(ERR_INTERNAL);
            return;
        };
        let grant = state.grant(sender, None);
        let damage = state.damage.clone();
        while self.serving.try_join_next().is_some() {}
        self.serving.spawn(async move {
            // The worker owns the slot through its last disk read, even if
            // the request is cancelled. Recheck all epochs before writing.
            let work = tokio::task::spawn_blocking(move || {
                let page = tree.page(
                    request.revision,
                    &request.path,
                    request.row,
                    request.hash,
                    || {
                        grant.has_changed().unwrap_or(true)
                            || active.has_changed().unwrap_or(true)
                            || updates.has_changed().unwrap_or(true)
                    },
                );
                (page, tree, slot, grant, active, updates)
            });
            let Ok((page, tree, _slot, mut grant, mut active, mut updates)) = work.await else {
                let _ = send.reset(ERR_INTERNAL);
                return;
            };
            let page = match page {
                Ok(bytes) => bytes,
                Err(error) => {
                    match error.kind() {
                        io::ErrorKind::InvalidData | io::ErrorKind::Other => {
                            // Coalesce without blocking the provider. Hold the
                            // publication epoch while reporting damage so an
                            // old worker cannot overwrite a newer report.
                            let current = updates.borrow();
                            if matches!(&*current, Announcement::Paged(live, _) if Arc::ptr_eq(&tree, live)) {
                                damage.send_replace(Some(Arc::downgrade(&tree)));
                            }
                            let _ = send.reset(REVISION_GONE);
                        }
                        io::ErrorKind::Interrupted => {
                            let _ = send.reset(if grant.has_changed().unwrap_or(true) {
                                ERR_PERMISSION
                            } else {
                                REVISION_GONE
                            });
                        }
                        _ => {
                            let _ = send.reset(ERR_PERMISSION);
                        }
                    }
                    return;
                }
            };
            drop(tree);
            let reset = tokio::select! {
                biased;
                _ = grant.changed() => Some(ERR_PERMISSION),
                _ = active.changed() => Some(REVISION_GONE),
                _ = updates.changed() => Some(REVISION_GONE),
                result = send.write_all(&page) => result.err().map(|_| ERR_INTERNAL),
            };
            if let Some(code) = reset {
                let _ = send.reset(code);
            } else {
                let _ = send.finish();
            }
        });
    }

    pub(in crate::network) fn serve_folder(
        &mut self,
        connection: &Connection,
        request: FileRequest,
        send: SendStream,
    ) {
        let Some(state) = self.folders.as_mut() else {
            return;
        };
        let sender = connection.remote_id();
        if request.via != [sender]
            || !state
                .links
                .get(&sender)
                .is_some_and(|l| l.matches(connection.stable_id()) && l.subscribed())
        {
            return;
        }
        let Some(slot) = self.slots.acquire(sender) else {
            return;
        };
        let connection = connection.clone();
        while self.serving.try_join_next().is_some() {}
        if let Some(&index) = state.serving.get(&request.event) {
            let Some(revision) = state.source.revision else {
                return;
            };
            let Some(entry) = state
                .source
                .approved
                .as_ref()
                .and_then(|l| l.entries.get(index))
            else {
                return;
            };
            let Some((file, approved)) = state.source.open(revision, entry) else {
                return;
            };
            let grant = state.grant(sender, None);
            self.serving.spawn(async move {
                let _slot = slot;
                let _ = blob_transport::serve_reviewed(
                    &connection,
                    send,
                    file,
                    approved,
                    request.offset,
                    grant,
                )
                .await;
            });
            return;
        }
        // A helper answers the original event ID only. Never advertise a
        // second listing or proxy a request onward to another member.
        if !state.preferences.reshare {
            return;
        }
        if let Some(card) = self.cards.get(&request.event)
            && let Some(origin) = card.folder
            && state
                .shares
                .get(&card.author)
                .is_some_and(|s| s.revision == origin.revision)
            && matches!(self.saved.get(&request.event), Some(Saved::Cached))
        {
            let store = self.store.clone();
            let blob = card.blob;
            let grant = state.grant(sender, Some(card.author));
            self.serving.spawn(async move {
                let _slot = slot;
                let _ = blob_transport::serve_file(
                    &connection,
                    send,
                    store,
                    blob,
                    request.offset,
                    grant,
                )
                .await;
            });
            return;
        }
        let Some(copy) = state.copies.get(&request.event) else {
            return;
        };
        let Some(share) = state
            .shares
            .get(&copy.sender)
            .filter(|s| s.revision == copy.revision)
        else {
            return;
        };
        let entry = share.listing.entries[copy.index].clone();
        let path = copy.path.clone();
        let grant = state.grant(sender, Some(copy.sender));
        let profile = self.profile.clone();
        self.serving.spawn(async move {
            let _slot = slot;
            // A downloaded path may now contain private edits. Authenticate
            // the whole plaintext before reusing the publisher's file key.
            let Ok(Ok((file, approved, grant))) = tokio::task::spawn_blocking(move || {
                let file = library::open_file(&path)?;
                let approved = lalia::blob::network::ReviewedSource::measure_in(
                    profile.path(),
                    file.try_clone()?,
                    entry.file.size,
                    Some((&entry.file, entry.digest)),
                    &mut |_| {
                        if grant.has_changed().unwrap_or(true) {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                        Ok(())
                    },
                )?;
                Ok::<_, io::Error>((file, Arc::new(approved), grant))
            })
            .await
            else {
                return;
            };
            let _ = blob_transport::serve_reviewed(
                &connection,
                send,
                file,
                approved,
                request.offset,
                grant,
            )
            .await;
        });
    }
}
