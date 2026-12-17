//! The signed event is the card. Disk jobs have no peer authority;
//! even verified bytes are served only for an authorized, locally held card.
use super::*;
use crate::{library, sharing::Pending as DiskJob};
use iroh::endpoint::SendStream;
use lalia::{
    blob::{Blob, BlobStore, StageName},
    blob_transport::{self, Staged},
    files::{Error, Job, NetworkResult, Prepared, Review, network_blob},
    network_sync::FileRequest,
};
use lalia_core::{
    Envelope,
    files::valid_filename,
    history::channel::{FileObject, General, native_chat},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;

#[path = "folders_live.rs"]
mod live;
#[path = "playback.rs"]
mod playback;

const LIMIT: u64 = FileObject::MAX_SIZE;
const MAX_PROVIDERS: usize = 8;
const MAX_DOWNLOADS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Public(Option<Id>),
    Direct {
        owner: Id,
        peer: Id,
        sent: bool,
        checkpoint: Id,
        policy: Id,
    },
}

impl Scope {
    // An account can fetch from its own devices and from the sender.
    // The recipient never answers the sender (no download receipts).
    fn permits(self, account: Id, serving: bool) -> bool {
        match self {
            Self::Public(_) => true,
            Self::Direct {
                owner, peer, sent, ..
            } => account == owner || account == peer && sent == serving,
        }
    }
}

fn direct_checkpoint(key: &SigningKey, peer: Id, author: EndpointId, event: Id) -> Id {
    let mut hash = blake3::Hasher::new_derive_key("lalia/direct/download");
    hash.update(key.as_bytes())
        .update(&peer)
        .update(author.as_bytes())
        .update(&event);
    *hash.finalize().as_bytes()
}

#[derive(Clone, PartialEq, Eq)]
struct Card {
    event: Id,
    scope: Scope,
    author: EndpointId,
    filename: String,
    object: FileObject,
    // Bao, resume offsets and durable checkpoints are ciphertext-relative.
    blob: Blob,
    // Only live folder entries expose their plaintext digest to members.
    folder: Option<live::Origin>,
}

impl Card {
    fn chat(&self) -> String {
        match &self.scope {
            Scope::Public(Some(id)) => native_chat(id),
            Scope::Public(None) => GENERAL_CHAT.into(),
            Scope::Direct { peer, .. } => format!("@{}", hex::encode(peer)),
        }
    }

    fn public_post(&self) -> bool {
        self.folder.is_none() && matches!(self.scope, Scope::Public(_))
    }

    fn checkpoint(&self) -> Id {
        match self.scope {
            Scope::Direct { checkpoint, .. } => checkpoint,
            Scope::Public(_) => self.event,
        }
    }

    fn wanted(&self, offset: u64) -> Saved {
        match self.scope {
            Scope::Direct { policy, .. } => Saved::Private(offset, policy),
            Scope::Public(_) => Saved::Wanted(offset),
        }
    }

    fn stage(&self) -> StageName {
        match self.scope {
            Scope::Direct { checkpoint, .. } => StageName::private(checkpoint),
            Scope::Public(_) => StageName::offer(&self.key(), self.blob),
        }
    }

    fn key(&self) -> lalia_core::files::Key {
        (
            self.chat(),
            self.author.to_string(),
            hex::encode(self.event),
        )
    }
}

// A checkpoint is local intent, never a grant. Bind it to the exact
// authenticated post, not a caller-supplied digest or reusable client ID.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Saved {
    Wanted(u64),
    Private(u64, Id),
    Cached,
}

struct Transfer {
    stop: Option<oneshot::Sender<()>>,
    attempt: u64,
    // A withdrawal can hide the card before the worker releases its lock.
    checkpoint: Id,
    stage: StageName,
}

impl Transfer {
    fn new(card: &Card, attempt: u64, stop: oneshot::Sender<()>) -> Self {
        Self {
            stop: Some(stop),
            attempt,
            checkpoint: card.checkpoint(),
            stage: card.stage(),
        }
    }
}

pub(super) struct Files {
    store: Arc<BlobStore>,
    profile: lalia::folder_pages::Profile,
    saved: BTreeMap<Id, Saved>,
    cards: BTreeMap<Id, Card>,
    permitted: BTreeSet<Id>,
    serving: JoinSet<()>,
    slots: ProviderSlots,
    grants: BTreeMap<Id, watch::Sender<()>>,
    downloads: BTreeMap<Id, Transfer>,
    failed: BTreeMap<Id, &'static str>,
    serial: u64,
    tx: mpsc::Sender<Update>,
    rx: mpsc::Receiver<Update>,
    job: Option<DiskJob>,
    library: library::Library,
    folders: Option<live::Folders>,
    playback: playback::Playback,
    opened: Option<(String, Option<String>)>,
    preview: Option<(u64, Id, zeroize::Zeroizing<Vec<u8>>)>,
    error: Option<String>,
}

pub(super) enum Update {
    Disk(Box<(DiskJob, std::result::Result<Prepared, Error>)>),
    Library(Option<&'static str>),
    Progress(Id, u64, u64),
    Done(Id, u64, std::result::Result<Box<Staged>, &'static str>),
    Refresh,
}

impl Files {
    fn reshare(&self) -> bool {
        self.folders.as_ref().map_or_else(
            || live::Folders::no_preferences(self.profile.path()),
            live::Folders::reshare,
        )
    }

    /// Look up the signed event first. A digest alone cannot confer the
    /// rights of a different offer, even if the cache has matching bytes.
    pub(super) fn watch_chat(&self, media: &str, hosting: bool) -> Option<String> {
        let (event, _) = media.strip_prefix("general:")?.split_once(':')?;
        let mut id = [0; 32];
        hex::decode_to_slice(event, &mut id).ok()?;
        let card = self.cards.get(&id)?;
        (self.permitted.contains(&id)
            && card.public_post()
            && media == format!("general:{}:{}", hex::encode(id), card.blob.id)
            && (!hosting
                || matches!(self.saved.get(&id), Some(Saved::Cached))
                || self.playback.playing(id)))
        .then(|| card.chat())
    }

    pub(super) fn open(dir: &Path) -> io::Result<Self> {
        let path = dir.join("network.downloads");
        let saved = match fs::File::open(&path) {
            Ok(file) => {
                let entries: Vec<(Id, Saved)> = serde_json::from_reader(io::BufReader::new(file))?;
                if !entries.is_sorted_by(|a, b| a.0 < b.0) {
                    return Err(invalid("invalid download list"));
                }
                entries.into_iter().collect()
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        let store = Arc::new(BlobStore::open(dir.join("network.blobs"))?);
        store.reap_network_opens()?;
        let (tx, rx) = mpsc::channel(32);
        Ok(Self {
            store,
            profile: lalia::folder_pages::Profile::open(dir),
            saved,
            cards: BTreeMap::new(),
            permitted: BTreeSet::new(),
            serving: JoinSet::new(),
            slots: ProviderSlots::default(),
            grants: BTreeMap::new(),
            downloads: BTreeMap::new(),
            failed: BTreeMap::new(),
            serial: 0,
            tx,
            rx,
            job: None,
            library: library::Library::new([GENERAL_CHAT], None, LIMIT),
            folders: None,
            playback: playback::Playback::default(),
            opened: None,
            preview: None,
            error: None,
        })
    }

    pub(super) fn remember_direct(
        &mut self,
        key: &SigningKey,
        peer: Id,
        author: EndpointId,
        event: Id,
    ) -> Result<()> {
        self.save_at(
            direct_checkpoint(key, peer, author, event),
            Some(Saved::Cached),
        )
        .map_err(|_| Error::PostFailed.into())
    }

    fn saved(&self, card: &Card) -> Option<Saved> {
        match self.saved.get(&card.checkpoint()).copied()? {
            Saved::Cached => Some(Saved::Cached),
            state @ (Saved::Wanted(n) | Saved::Private(n, _)) => {
                (state == card.wanted(n)).then_some(state)
            }
        }
    }

    fn save_at(&mut self, id: Id, state: Option<Saved>) -> io::Result<()> {
        let mut next = self.saved.clone();
        if let Some(state) = state {
            next.insert(id, state);
        } else {
            next.remove(&id);
        }
        // Live subscriptions and their transfer intent die with the link.
        if self.cards.get(&id).is_some_and(|c| c.folder.is_some()) {
            self.saved = next;
            return Ok(());
        }
        self.persist(next)
    }

    fn persist(&mut self, next: BTreeMap<Id, Saved>) -> io::Result<()> {
        let durable = next
            .iter()
            .filter(|(id, _)| self.cards.get(*id).is_none_or(|c| c.folder.is_none()));
        let bytes = serde_json::to_vec(&durable.collect::<Vec<_>>())?;
        let path = self.profile.path().join("network.downloads");
        stage(&path, &bytes)?.persist(&path)?;
        self.saved = next;
        #[cfg(unix)]
        fs::File::open(self.profile.path())?.sync_all()?;
        Ok(())
    }

    pub(super) async fn next(slot: &mut Option<Self>) -> Update {
        let Some(files) = slot else {
            return std::future::pending().await;
        };
        tokio::select! {
            result = DiskJob::poll_job(&mut files.job) => result.map_or(Update::Refresh, |r| Update::Disk(Box::new(r))),
            error = files.library.next() => Update::Library(error),
            () = live::Folders::next(&mut files.folders) => Update::Refresh,
            Some(update) = files.rx.recv() => update,
            Some(_) = files.serving.join_next() => Update::Refresh,
        }
    }

    fn run(&mut self, job: Job) -> Result<bool> {
        if self.job.is_some() {
            return Err(Error::Busy.into());
        }
        self.job = Some(DiskJob::start(job));
        Ok(true)
    }

    fn offer(
        &mut self,
        seq: u64,
        local: EndpointId,
        chat: String,
        id: String,
        path: PathBuf,
        review: Option<Review>,
    ) -> Result<bool> {
        if !path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(valid_filename)
        {
            return Err(Error::InvalidPath.into());
        }
        let key = (chat, local.to_string(), id);
        self.run(Job::network_offer(
            self.store.clone(),
            seq,
            key,
            path,
            LIMIT,
            review,
        )?)
    }

    fn browse(
        &mut self,
        seq: u64,
        command: Value,
        local: EndpointId,
        allowed: impl Fn(&str) -> bool,
    ) -> Result<bool> {
        let reply = self
            .library
            .dispatch(command, self.job.is_some())
            .ok_or(Error::InvalidCommand)?;
        let Some(offer) = reply.result.map_err(Error::Library)? else {
            return Ok(false);
        };
        if offer.recipient != offer.chat || !allowed(&offer.chat) {
            return Err(Error::NotTrusted.into());
        }
        let review = Review {
            recipient: offer.recipient,
            expected: offer.expected,
            open: library::open_file,
        };
        self.offer(seq, local, offer.chat, offer.id, offer.path, Some(review))
    }

    fn command(
        &mut self,
        seq: u64,
        action: &Value,
        local: EndpointId,
        writable: bool,
    ) -> Result<bool> {
        let op = action["op"].as_str().ok_or(Error::InvalidCommand)?;
        if op == "cancel_pending" {
            let target = action["seq"].as_u64().ok_or(Error::InvalidCommand)?;
            if let Some(error) = DiskJob::cancel(&mut self.job, Some(seq), target).error {
                return Err(error.into());
            }
            return Ok(false);
        }
        let chat = action["chat"].as_str().ok_or(Error::InvalidCommand)?;
        if chat != GENERAL_CHAT && native_scope(chat).is_none() && direct::account(chat).is_none() {
            return Err(Error::NotTrusted.into());
        }
        let id = action["id"].as_str().ok_or(Error::InvalidCommand)?;
        let path = || {
            action["path"]
                .as_str()
                .map(PathBuf::from)
                .ok_or(Error::InvalidPath)
        };
        if op == "offer" {
            if !writable
                || !action["sender"].is_null()
                || id.trim().is_empty()
                || id.contains(':')
                || id.len() > history::channel::MAX_CLIENT_ID
            {
                return Err(Error::InvalidCommand.into());
            }
            return self.offer(seq, local, chat.into(), id.into(), path()?, None);
        }
        let mut event = [0; 32];
        hex::decode_to_slice(id, &mut event).map_err(|_| Error::InvalidCommand)?;
        let card = self.cards.get(&event).ok_or(Error::Unavailable)?;
        if chat != card.chat()
            || matches!(card.scope, Scope::Direct { .. }) && !action["sender"].is_string()
            || !action["sender"].is_null() && action["sender"] != card.author.to_string()
        {
            return Err(Error::WrongPeer.into());
        }
        let saved = self.saved(card);
        let cached = matches!(saved, Some(Saved::Cached));
        match op {
            "download"
                if !cached && self.permitted.contains(&event) && card.object.size <= LIMIT =>
            {
                if saved.is_none() {
                    self.save_at(card.checkpoint(), Some(card.wanted(0)))?;
                }
                self.failed.remove(&self.cards[&event].checkpoint());
            }
            "cancel" if matches!(saved, Some(Saved::Wanted(_))) => {
                self.cancel(card.checkpoint(), card.stage())?;
            }
            "preview"
                if cached
                    && card.folder.is_none()
                    && self.permitted.contains(&event)
                    && action["sender"].is_string() =>
            {
                return self.run(Job::network_preview(
                    self.store.clone(),
                    seq,
                    card.key(),
                    card.filename.clone(),
                    card.object.clone(),
                )?);
            }
            "open" if cached => {
                return self.run(Job::network_open(
                    self.store.clone(),
                    seq,
                    card.key(),
                    card.filename.clone(),
                    card.object.clone(),
                ));
            }
            "export" if cached => {
                return self.run(Job::network_export(
                    self.store.clone(),
                    seq,
                    card.key(),
                    card.filename.clone(),
                    card.object.clone(),
                    path()?,
                ));
            }
            _ => return Err(Error::Unavailable.into()),
        }
        Ok(false)
    }

    // A delayed cancel may outlive both the card and the keys that opened
    // its history. It can only drop this exact request, never open a file.
    fn cancel_private(&mut self, key: &SigningKey, peer: Id, action: &Value) -> Result<bool> {
        let author = action["sender"].as_str().ok_or(Error::WrongPeer)?.parse()?;
        let mut event = [0; 32];
        hex::decode_to_slice(
            action["id"].as_str().ok_or(Error::InvalidCommand)?,
            &mut event,
        )?;
        let checkpoint = direct_checkpoint(key, peer, author, event);
        if matches!(self.saved.get(&checkpoint), Some(Saved::Private(..))) {
            self.cancel(checkpoint, StageName::private(checkpoint))?;
        }
        Ok(false)
    }

    fn cancel(&mut self, checkpoint: Id, stage: StageName) -> io::Result<()> {
        self.save_at(checkpoint, None)?;
        self.stop_download(checkpoint, stage)
    }

    fn stop_download(&mut self, checkpoint: Id, stage: StageName) -> io::Result<()> {
        self.failed.remove(&checkpoint);
        if let Some(transfer) = self
            .downloads
            .values_mut()
            .find(|t| t.checkpoint == checkpoint)
        {
            transfer.stop.take();
        } else {
            self.store.discard_named(stage)?;
        }
        Ok(())
    }

    fn restrict_transfers(&mut self) {
        if let Some(job) = &mut self.job
            && matches!(job.op, "open" | "export" | "preview")
        {
            let mut event = [0; 32];
            if hex::decode_to_slice(&job.id, &mut event).is_err()
                || !self.cards.contains_key(&event)
                || job.op == "preview" && !self.permitted.contains(&event)
            {
                job.withdraw_copy();
            }
        }
        self.grants
            .retain(|id, grant| self.permitted.contains(id) && grant.receiver_count() != 0);
        for (id, transfer) in &mut self.downloads {
            if !self.permitted.contains(id) {
                transfer.stop.take();
            }
        }
    }

    // Retiring a connection can leave it open for proof delivery. Drop
    // every provider grant before handing it off; the next request must
    // pass all checks against the new directory.
    pub(super) fn invalidate_routes(&mut self) {
        self.grants.clear();
        self.playback.invalidate_except(&BTreeSet::new());
        if let Some(folders) = &mut self.folders {
            folders.invalidate_providers();
        }
        for transfer in self.downloads.values_mut() {
            transfer.stop.take();
        }
    }

    pub(super) fn source_online(&mut self) {
        self.failed.retain(|_, reason| *reason != "unavailable");
    }

    fn finish(&mut self, update: Update) {
        match update {
            Update::Refresh => (),
            Update::Progress(id, attempt, bytes) if self.current(id, attempt) => {
                let card = &self.cards[&id];
                let checkpoint = card.checkpoint();
                if self.save_at(checkpoint, Some(card.wanted(bytes))).is_err() {
                    self.downloads.get_mut(&id).unwrap().stop.take();
                    self.failed.insert(checkpoint, "disk");
                }
            }
            Update::Done(id, attempt, result) => {
                let current = self.current(id, attempt);
                let transfer = self.downloads.remove(&id);
                if !current {
                    drop(result);
                    if let Some(transfer) = transfer
                        && !self.saved.contains_key(&transfer.checkpoint)
                        && let Err(error) = self.store.discard_named(transfer.stage)
                    {
                        self.error = Some(error.to_string());
                    }
                    return;
                }
                match result {
                    Ok(stage) => {
                        let card = &self.cards[&id];
                        let checkpoint = card.checkpoint();
                        if self
                            .save_at(checkpoint, Some(card.wanted(card.blob.size)))
                            .is_err()
                            || stage.publish().is_err()
                            || self.save_at(checkpoint, Some(Saved::Cached)).is_err()
                        {
                            self.failed.insert(checkpoint, "disk");
                        }
                    }
                    Err(reason) => {
                        self.failed.insert(self.cards[&id].checkpoint(), reason);
                    }
                }
            }
            _ => (),
        }
    }

    fn current(&self, id: Id, attempt: u64) -> bool {
        self.permitted.contains(&id)
            && self
                .downloads
                .get(&id)
                .is_some_and(|transfer| transfer.attempt == attempt && transfer.stop.is_some())
    }

    fn start(
        &mut self,
        local: EndpointId,
        links: &BTreeMap<EndpointId, Live>,
        account: impl Fn(EndpointId) -> Option<Id>,
    ) {
        for &event in &self.permitted {
            let card = &self.cards[&event];
            let Some(Saved::Wanted(offset) | Saved::Private(offset, _)) = self.saved(card) else {
                continue;
            };
            if self.downloads.len() >= MAX_DOWNLOADS {
                break;
            }
            if self.downloads.contains_key(&event) || self.failed.contains_key(&card.checkpoint()) {
                continue;
            }
            let card = card.clone();
            let mut peers = sources(links, card.author, &[]);
            if matches!(card.scope, Scope::Direct { .. }) {
                peers.retain(|c| {
                    account(c.remote_id()).is_some_and(|id| card.scope.permits(id, false))
                });
            }
            if peers.is_empty() && offset != card.blob.size {
                continue;
            }
            self.serial += 1;
            let attempt = self.serial;
            let (stop, stopped) = oneshot::channel();
            self.downloads
                .insert(event, Transfer::new(&card, attempt, stop));
            let store = self.store.clone();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                // A new attempt must not race the old stage lock, including
                // while a blocking resume or final write is still running.
                let result =
                    download(local, card, offset, peers, store, &tx, (attempt, stopped)).await;
                let _ = tx
                    .send(Update::Done(event, attempt, result.map(Box::new)))
                    .await;
            });
        }
    }
}

impl Session<'_> {
    // Policy changes, not snapshot delivery, are the withdrawal boundary.
    // Drop a pending worker's acceptance even if access returns in this turn.
    pub(super) fn suspend_private_files(&mut self) {
        let writable = self.read_only().is_none();
        let Some(files) = &mut self.files else { return };
        let allowed = |peer| {
            writable
                && self
                    .direct
                    .file_owner(&self.directory, self.local, peer)
                    .is_some()
        };
        if let Some(job) = &mut files.job
            && let Some(peer) = direct::account(&job.chat)
            && !allowed(peer)
        {
            job.withdraw_copy();
        }
        files.permitted.retain(|id| match files.cards[id].scope {
            Scope::Direct { peer, .. } => allowed(peer),
            Scope::Public(_) => true,
        });
        files.restrict_transfers();
    }

    pub(super) fn restrict_private_files(&mut self) {
        self.suspend_private_files();
        let Some(files) = &mut self.files else { return };
        if !self.direct.blocks_known()
            || !files
                .saved
                .values()
                .any(|s| matches!(s, Saved::Private(..)))
        {
            return;
        }
        // Keep temporary holds, including incomplete sibling block checks.
        // A committed block or removal also retires hidden downloads.
        let roster = &self.directory.roster;
        let removed: BTreeSet<_> = roster.removed_accounts().collect();
        let retired = roster
            .retired_direct_devices()
            .any(|id| id == *self.local.as_bytes());
        let current: BTreeSet<_> = roster
            .revisions()
            .filter_map(|id| roster.stable_account(&id))
            .filter(|peer| {
                !retired && !removed.contains(peer) && !self.direct.explicitly_blocked(peer)
            })
            .map(|peer| self.direct.download_tag(&self.key, peer))
            .collect();
        let cancelled: Vec<_> = files
            .saved
            .extract_if(
                ..,
                |_, state| matches!(state, Saved::Private(_, policy) if !current.contains(policy)),
            )
            .map(|(id, _)| id)
            .collect();
        if !cancelled.is_empty() {
            if let Err(e) = files.persist(files.saved.clone()) {
                files.error = Some(e.to_string());
            }
            for id in cancelled {
                if let Err(e) = files.stop_download(id, StageName::private(id)) {
                    files.error = Some(e.to_string());
                }
            }
        }
    }

    fn direct_file_target(&self, chat: &str) -> bool {
        self.read_only().is_none()
            && direct::account(chat)
                .and_then(|peer| self.direct.file_owner(&self.directory, self.local, peer))
                .is_some()
    }

    fn files_enabled(&self) -> bool {
        self.directory.roster.general_files()
            && self.general.is_some()
            && self.read_only().is_none()
    }

    pub(super) fn can_offer(&self) -> bool {
        self.read_only().is_none()
            && self
                .general
                .as_ref()
                .is_some_and(|chat| chat.can_offer(&self.directory))
            && self
                .directory
                .local_grant(self.local)
                .is_some_and(|g| self.directory.roster.permits_general(&g))
    }

    pub(super) fn file_command(
        &mut self,
        seq: Option<u64>,
        command: Value,
    ) -> (Option<u64>, Option<String>) {
        let writable = self.can_offer();
        let action = &command["action"];
        let target = action["chat"].as_str().unwrap_or_default();
        let private = self.direct_file_target(target);
        #[cfg(target_os = "linux")]
        let streaming = self.can_watch() && !self.parties.local_only();
        let Some(files) = self.files.as_mut() else {
            return (seq, Some("Files are unavailable in this network.".into()));
        };
        let allowed = |id: &str| {
            writable
                && self
                    .general
                    .as_ref()
                    .is_some_and(|chat| chat.file_target(&self.directory, id))
        };
        let result = match seq {
            #[cfg(target_os = "linux")]
            Some(_)
                if streaming && command["op"] == "file" && command["action"]["op"] == "stream" =>
            {
                files.stream(&command["action"], &self.links)
            }
            Some(seq) if command["op"] == "file" => {
                if let Some(peer) = direct::account(target) {
                    if action["op"] == "cancel" {
                        files.cancel_private(&self.key, peer, action)
                    } else if !private {
                        Err(Error::NotTrusted.into())
                    } else if action["op"] == "offer"
                        && action["id"]
                            .as_str()
                            .is_some_and(|id| self.direct.has_client(peer, id))
                    {
                        Err(Error::PostFailed.into())
                    } else {
                        files.command(seq, action, self.local, true)
                    }
                } else if target.starts_with('@') {
                    Err(Error::NotTrusted.into())
                } else {
                    let can_post = action["op"] == "offer" && allowed(target);
                    files.command(seq, action, self.local, can_post)
                }
            }
            Some(seq) if writable => files.browse(seq, command, self.local, allowed),
            Some(_) => {
                files.library.close();
                Err(Error::NotTrusted.into())
            }
            None => Err(Error::InvalidCommand.into()),
        };
        match result {
            Ok(true) => (None, None),
            Ok(false) => (seq, None),
            Err(e) => {
                files.error = Some(e.to_string());
                (seq, files.error.clone())
            }
        }
    }

    pub(super) fn file_update(
        &mut self,
        update: Update,
        routes: &mut Routes,
    ) -> (Option<u64>, Option<String>) {
        let writable = self.can_offer();
        let files = self.files.as_mut().unwrap();
        if let Update::Library(error) = update {
            files.error = error.map(str::to_owned);
            return (None, files.error.clone());
        }
        let Update::Disk(result) = update else {
            files.finish(update);
            return (None, None);
        };
        let (job, result) = *result;
        let seq = job.seq;
        let private = direct::account(&job.chat);
        let finish = || -> Result<()> {
            let prepared = result?;
            if job.op == "offer"
                && private.is_some_and(|peer| self.direct.has_client(peer, &job.id))
            {
                return Err(Error::PostFailed.into());
            }
            // Recheck before installing staged ciphertext as well as signing
            // the offer. A pause can overtake a completed worker.
            if private.is_some() && !self.direct_file_target(&job.chat) && job.op != "export"
                || private.is_none()
                    && job.op == "offer"
                    && (!writable
                        || !self
                            .general
                            .as_ref()
                            .is_some_and(|chat| chat.file_target(&self.directory, &job.chat)))
            {
                return Err(Error::NotTrusted.into());
            }
            let files = self.files.as_mut().unwrap();
            match prepared.finish_network(&files.store)? {
                NetworkResult::Imported(object) => {
                    if let Some(peer) = private {
                        let submitted =
                            self.submit_direct(peer, &job.id, &job.filename, Some(&object));
                        return self
                            .history
                            .log
                            .written(submitted)
                            .map_err(|_| Error::PostFailed.into());
                    }
                    let chat = self.general.as_mut().ok_or(Error::Unavailable)?;
                    let post = Envelope {
                        chat: job.chat.clone(),
                        id: job.id.clone(),
                        text: job.filename,
                        reply: None,
                        ts: None,
                        extensions: BTreeMap::new(),
                    };
                    let identity = lalia_core::files::Blob {
                        id: object.ciphertext,
                        size: object.size,
                    };
                    let submitted = chat.submit_body(
                        &mut self.history,
                        &self.directory,
                        &self.key,
                        post,
                        Some(object),
                    );
                    if self.history.log.written(submitted).is_err() {
                        return Err(Error::PostFailed.into());
                    }
                    let device = self
                        .directory
                        .local_grant(self.local)
                        .ok_or(Error::NotTrusted)?
                        .device;
                    let rows = match native_scope(&job.chat) {
                        Some(scope) => chat.native_rows(&self.directory, scope)?,
                        None => chat.channel.rows().map_err(invalid)?,
                    };
                    let id = rows
                        .iter()
                        .find_map(|row| {
                            let (author, post) = row.message.as_ref()?;
                            (*author == device
                                && post.chat == job.chat
                                && post.id == job.id
                                && General::attachment(post) == Some(identity))
                            .then(|| row.slot.key.event())
                        })
                        .ok_or(Error::PostFailed)?;
                    files.save_at(id, Some(Saved::Cached))?;
                }
                NetworkResult::Opened(path, stamp) => files.opened = Some((path, stamp)),
                NetworkResult::Preview(bytes) => {
                    let mut event = [0; 32];
                    hex::decode_to_slice(job.id, &mut event)?;
                    files.preview = Some((seq.ok_or(Error::InvalidCommand)?, event, bytes));
                }
                NetworkResult::CacheLost => {
                    let mut id = [0; 32];
                    hex::decode_to_slice(job.id, &mut id)?;
                    let card = files.cards.get(&id).ok_or(Error::Unavailable)?;
                    files.save_at(card.checkpoint(), None)?;
                    return Err(Error::Unavailable.into());
                }
                NetworkResult::Exported => (),
            }
            Ok(())
        };
        let error = finish().err().map(|e| e.to_string());
        self.files.as_mut().unwrap().error = error.clone();
        if job.op == "offer" && self.history.log.failure().is_none() && error.is_none() {
            if let Some(peer) = private {
                self.wake_direct(peer, routes);
            } else {
                self.wake_offline(routes);
            }
        }
        (seq, error)
    }

    // Rebuild from the same projection that drives the visible chat. An
    // unverified deposit, withdrawn post or stale stream cannot serve bytes.
    pub(super) fn file_view(&mut self, snapshot: &mut Value) {
        let writable = self.files_enabled();
        let can_offer = self.can_offer();
        let can_watch = self.can_watch();
        let direct_files = self.read_only().is_none() && self.direct.ready();
        let pending_direct = self
            .files
            .as_ref()
            .and_then(|files| files.job.as_ref())
            .is_some_and(|job| self.direct_file_target(&job.chat));
        let Some(files) = &mut self.files else { return };
        let preview = files.preview.take();
        if direct_files {
            snapshot["direct_files"] = true.into();
        }
        let mut cards = BTreeMap::new();
        let mut permitted = BTreeSet::new();
        let mut rows = vec![];
        for row in snapshot["rows"].as_array_mut().unwrap() {
            let Some(target) = row["chat"].as_str() else {
                continue;
            };
            if row.get("gap").is_some() {
                continue;
            }
            let mut event = [0; 32];
            if hex::decode_to_slice(row["event_id"].as_str().unwrap_or_default(), &mut event)
                .is_err()
            {
                continue;
            }
            let outgoing = row["author"] == lalia_core::LOCAL;
            let author = if outgoing {
                self.local
            } else {
                let Ok(endpoint) = row["author"].as_str().unwrap_or_default().parse() else {
                    continue;
                };
                endpoint
            };
            let (scope, file, available) = if let Some(peer) = direct::account(target) {
                if !direct_files || row["status"] == "rejected" {
                    continue;
                }
                let Some((post, file)) = self.direct.file_post(&event) else {
                    continue;
                };
                let Some(owner) = self.direct.file_owner(&self.directory, self.local, peer) else {
                    continue;
                };
                let sent = post.sender == owner;
                if (post.sender, post.recipient) != if sent { (owner, peer) } else { (peer, owner) }
                {
                    continue;
                }
                let checkpoint = direct_checkpoint(&self.key, peer, author, event);
                let policy = self.direct.download_tag(&self.key, peer);
                (
                    Scope::Direct {
                        owner,
                        peer,
                        sent,
                        checkpoint,
                        policy,
                    },
                    file.clone(),
                    true,
                )
            } else {
                let scope = native_scope(target);
                if target != GENERAL_CHAT && scope.is_none() {
                    continue;
                }
                let Some(chat) = &self.general else { continue };
                let Some(file) = chat.channel.file_in(&event, scope) else {
                    continue;
                };
                (
                    Scope::Public(scope),
                    file,
                    writable
                        && chat.file_allowed(&self.directory, &event)
                        && chat.file_target(&self.directory, target),
                )
            };
            let Ok(blob) = network_blob(&file) else {
                continue;
            };
            let card = Card {
                event,
                scope,
                author,
                filename: row["text"].as_str().unwrap_or_default().to_owned(),
                blob,
                object: file,
                folder: None,
            };
            let available = available && card.object.size <= LIMIT;
            if available {
                permitted.insert(event);
            }
            row["file"] = json!({"id":row["event_id"],"sender":author.to_string()});
            rows.push(files.describe(
                &card,
                outgoing,
                available,
                self.status.get(&author) == Some(&Status::Full),
                &row["id"],
                &row["ts"],
            ));
            cards.insert(event, card);
        }
        let mut targets = vec![];
        if can_offer && let Some(chat) = &self.general {
            targets.push(GENERAL_CHAT.to_owned());
            targets.extend(
                snapshot["chats"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["id"].as_str())
                    .filter(|&id| id != GENERAL_CHAT && chat.file_target(&self.directory, id))
                    .map(str::to_owned),
            );
        }
        if can_offer && writable && self.directory.roster.general_folders() {
            let folders = files.folders.get_or_insert_with(live::Folders::default);
            folders.retain_review(|chat| targets.iter().any(|target| target == chat));
            folders.refresh(
                self.dir,
                &self.directory,
                &mut self.links,
                self.local,
                &self.key,
                &files.store,
            );
            snapshot["folders"] = folders.view(self.local);
            for card in folders.cards(&files.cards, &files.saved) {
                let outgoing = card.author == self.local;
                if !outgoing {
                    permitted.insert(card.event);
                }
                rows.push(files.describe(
                    &card,
                    outgoing,
                    !outgoing,
                    true,
                    &Value::Null,
                    &Value::Null,
                ));
                cards.insert(card.event, card);
            }
        } else {
            files.folders = None;
        }
        for (id, old) in &files.cards {
            if old.folder.is_some() && !cards.contains_key(id) {
                files.saved.remove(id);
                files.failed.remove(id);
            }
        }
        files.cards = cards;
        files.permitted = permitted;
        files.restrict_transfers();
        if let Some((seq, event, bytes)) = preview
            && snapshot["seq"] == seq
            && snapshot["error"].is_null()
            && files.permitted.contains(&event)
            && matches!(
                files.saved.get(&files.cards[&event].checkpoint()),
                Some(Saved::Cached)
            )
        {
            snapshot["file_preview"] = hex::encode(&*bytes).into();
        }
        let detached = files.refresh_player(&self.links, can_watch, self.parties.solo_media());
        if detached {
            self.parties.detach_player();
        }
        if can_watch || self.parties.local_only() {
            #[cfg(target_os = "linux")]
            {
                snapshot["watch_streaming"] = true.into();
            }
        }
        files.start(self.local, &self.links, |id| {
            self.directory.active_account(id)
        });
        snapshot["files"] = Value::Array(rows);
        snapshot["file_max_bytes"] = LIMIT.into();
        snapshot["file_free_bytes"] = files.store.free_bytes().into();
        if let Some(job) = &mut files.job
            && job.op == "offer"
            && !pending_direct
            && !targets.contains(&job.chat)
        {
            job.withdraw_copy();
        }
        snapshot["file_offer_chats"] = json!(targets);
        files.library.set_public_chats(targets);
        if can_offer {
            snapshot["library"] = files.library.view();
        } else {
            files.library.close();
        }
        if let Some(job) = &files.job {
            snapshot["file_pending"] = json!(job);
        }
        if let Some(error) = files.error.take() {
            snapshot["file_error"] = error.clone().into();
            snapshot["error_kind"] = error.into();
        }
        if let Some((path, stamp)) = files.opened.take() {
            snapshot["file_path"] = path.into();
            if let Some(stamp) = stamp {
                snapshot["file_stamp"] = stamp.into();
            }
        }
    }

    // Called only for the current authenticated full link. A DM request
    // never falls through to public serving, forwarding or folder lookup.
    pub(super) fn serve_file(
        &mut self,
        source: EndpointId,
        request: FileRequest,
        stream: SendStream,
    ) {
        let Some(link) = self.links.get(&source) else {
            return;
        };
        let writable = self.read_only().is_none();
        let Some(files) = &mut self.files else { return };
        if let Some(card) = files.cards.get(&request.event)
            && let Scope::Direct { owner, peer, .. } = card.scope
        {
            if !writable
                || request.via != [source]
                || self.direct.file_owner(&self.directory, self.local, peer) != Some(owner)
                || !self
                    .directory
                    .active_account(source)
                    .is_some_and(|id| card.scope.permits(id, true))
                || self
                    .direct
                    .file_post(&request.event)
                    .is_none_or(|(_, file)| file != &card.object)
            {
                return;
            }
        } else {
            let Some(chat) = &self.general else { return };
            if !self
                .directory
                .local_grant(source)
                .is_some_and(|grant| self.directory.roster.permits_general(&grant))
            {
                return;
            }
            if !files.can_serve(chat, &self.directory, &request.event) {
                if chat.can_offer(&self.directory) && self.directory.roster.general_folders() {
                    files.serve_folder(&link.connection, request, stream);
                }
                return;
            }
        }
        files.serve(self.local, &self.links, &link.connection, request, stream);
    }
}

impl Files {
    fn describe(
        &self,
        card: &Card,
        outgoing: bool,
        available: bool,
        online: bool,
        post: &Value,
        ts: &Value,
    ) -> Value {
        let event = card.event;
        let size = card.object.size;
        let failed = self.failed.get(&card.checkpoint());
        let mut controls = vec![];
        let (state, bytes) = match self.saved(card) {
            Some(Saved::Cached) => {
                if available && card.folder.is_none() && Job::previewable(&card.filename, size) {
                    controls.push("preview");
                }
                controls.extend(["open", "export"]);
                ("cached", size)
            }
            Some(Saved::Wanted(n) | Saved::Private(n, _)) => {
                // Report only complete authenticated chunk boundaries.
                // Reserve full completion for the published cache entry.
                let bytes = (n / (65536 + 16) * 65536).min(size.saturating_sub(1));
                controls.push("cancel");
                if failed.is_some() {
                    if available {
                        controls.push("download");
                    }
                    ("failed", bytes)
                } else if self.downloads.contains_key(&event) {
                    ("fetching", bytes)
                } else {
                    ("waiting", bytes)
                }
            }
            None => {
                if available {
                    controls.push("download");
                }
                ("offered", 0)
            }
        };
        let chat = card.chat();
        let mut row = json!({
            "chat":chat,"sender":card.author.to_string(),"recipient":chat,
            "id":hex::encode(event),"post_id":post,"ts":ts,
            "filename":card.filename,"outgoing":outgoing,"blob":Blob {id:card.blob.id, size},
            "access":if available {"open"} else if size > LIMIT {"too_large"} else {"unavailable"},
            "download":state,"bytes":bytes,"failure":failed,"retryable":failed.is_some() && available,
            "sender_online":online,
            "source_status":"allowed","retention":"unrequested","recorder":"",
            "recorder_online":false,"can_approve":false,"controls":controls,
        });
        if card.folder.is_some() {
            row["folder"] = true.into();
        }
        row
    }
}

// Only the driver admits requests. Each task owns the sole strong reference
// to its slot, releasing both limits together even on cancellation.
#[derive(Default)]
struct ProviderSlots([std::sync::Weak<EndpointId>; MAX_PROVIDERS]);

impl ProviderSlots {
    fn acquire(&mut self, endpoint: EndpointId) -> Option<Arc<EndpointId>> {
        let active = self.0.iter().filter_map(std::sync::Weak::upgrade);
        if active.filter(|id| **id == endpoint).count() >= 2 {
            return None;
        }
        let slot = self.0.iter_mut().find(|slot| slot.strong_count() == 0)?;
        let owner = Arc::new(endpoint);
        *slot = Arc::downgrade(&owner);
        Some(owner)
    }
}

impl Files {
    pub(super) fn can_serve(
        &self,
        chat: &general::Chat,
        directory: &Directory,
        event: &Id,
    ) -> bool {
        self.cards.get(event).is_some_and(|card| {
            let Scope::Public(scope) = card.scope else {
                return false;
            };
            card.folder.is_none()
                && chat.file_allowed(directory, event)
                && scope.is_none_or(|scope| {
                    chat.check_channel_delivery(directory, &scope).is_ok()
                        && chat.channel.file_in(event, Some(scope)).is_some()
                })
        })
    }

    fn serve(
        &mut self,
        local: EndpointId,
        links: &BTreeMap<EndpointId, Live>,
        connection: &Connection,
        mut request: FileRequest,
        mut send: SendStream,
    ) {
        let event = request.event;
        let Some(card) = self.cards.get(&event) else {
            return;
        };
        if card.folder.is_some()
            || !self.permitted.contains(&event)
            || card.public_post() && card.author != local && !self.reshare()
            || request.via.contains(&local)
            || !request.offset.is_multiple_of(blob_transport::BLOCK)
            || (request.offset != 0 && request.offset >= card.blob.size)
        {
            return;
        }
        let Some(slot) = self.slots.acquire(connection.remote_id()) else {
            return;
        };
        let cached = matches!(self.saved.get(&card.checkpoint()), Some(Saved::Cached));
        if !cached && (!card.public_post() || request.via.len() >= 8 || card.author == local) {
            return;
        }
        // A slot may already be free before Files::next reaps its task.
        while self.serving.try_join_next().is_some() {}
        self.grants.retain(|_, grant| grant.receiver_count() != 0);
        let mut grant = self.grants.entry(event).or_default().subscribe();
        let connection = connection.clone();
        let blob = card.blob;
        if cached {
            let store = self.store.clone();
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
        } else {
            request.via.push(local);
            let peers = sources(links, card.author, &request.via);
            self.serving.spawn(async move {
                let _slot = slot;
                let stopped = send.stopped();
                tokio::select! {
                    biased;
                    _ = grant.changed() => {
                        let _ = send.reset(iroh_blobs::protocol::ERR_PERMISSION);
                    }
                    _ = connection.closed() => (),
                    _ = stopped => (),
                    result = relay(request, peers, blob.size, &mut send) => {
                        // Dropping a send stream would turn a failed upstream
                        // into a clean FIN, even after the last Bao leaf.
                        if result.is_err() {
                            let _ = send.reset(iroh_blobs::protocol::ERR_INTERNAL);
                        }
                    }
                }
            });
        }
    }
}

fn suffix_len(size: u64, offset: u64) -> u64 {
    // Bao sends one 64-byte hash pair per internal node. The skipped
    // prefix consists of one complete subtree per set bit of its block
    // count. Each is represented by a single leaf in the remaining tree.
    let data = size - offset;
    let skipped = offset / blob_transport::BLOCK;
    let leaves = data.div_ceil(blob_transport::BLOCK).max(1) + u64::from(skipped.count_ones());
    data + 64 * (leaves - 1)
}

async fn relay(
    request: FileRequest,
    peers: Vec<Connection>,
    size: u64,
    send: &mut SendStream,
) -> io::Result<()> {
    for peer in peers {
        let Ok(mut recv) = request.open(&peer).await else {
            continue;
        };
        let mut header = [0; 8];
        if recv.read_exact(&mut header).await.is_err() || u64::from_le_bytes(header) != size {
            continue;
        }
        // Commit to this source before forwarding anything. Only the
        // requester can verify the Bao proofs and resume a broken suffix.
        send.write_all(&header).await?;
        let len = suffix_len(size, request.offset);
        let mut body = tokio::io::AsyncReadExt::take(&mut recv, len);
        if tokio::io::copy(&mut body, send).await? != len || recv.read(&mut [0]).await?.is_some() {
            return Err(invalid("invalid file response length"));
        }
        send.finish()?;
        return Ok(());
    }
    Err(io::ErrorKind::NotFound.into())
}

fn sources(
    links: &BTreeMap<EndpointId, Live>,
    author: EndpointId,
    exclude: &[EndpointId],
) -> Vec<Connection> {
    let mut peers: Vec<_> = links
        .iter()
        .filter(|(endpoint, link)| {
            !exclude.contains(endpoint)
                && link.connection.alpn() == transport::ALPN
                && link.connection.close_reason().is_none()
        })
        .map(|(_, link)| link.connection.clone())
        .collect();
    peers.sort_by_key(|c| c.remote_id() != author);
    peers
}

async fn download(
    local: EndpointId,
    card: Card,
    offset: u64,
    peers: Vec<Connection>,
    store: Arc<BlobStore>,
    tx: &mpsc::Sender<Update>,
    (attempt, stopped): (u64, oneshot::Receiver<()>),
) -> std::result::Result<Staged, &'static str> {
    let name = card.stage();
    let mut stage = tokio::task::spawn_blocking(move || {
        if store.free_bytes().is_some_and(|free| {
            free < card
                .blob
                .size
                .saturating_sub(offset)
                .saturating_add(64 << 20)
        }) {
            return Err(io::ErrorKind::StorageFull.into());
        }
        if card.folder.is_some() {
            return Staged::new(store, card.blob, FileObject::sealed_len(LIMIT).unwrap());
        }
        Staged::resume_named(
            store,
            card.blob,
            FileObject::sealed_len(LIMIT).unwrap(),
            name,
            offset,
        )
    })
    .await
    .map_err(|_| "disk")?
    .map_err(|_| "disk")?;
    let fetch = async {
        if stage.measured() == Some(card.blob) {
            return Ok(());
        }
        for connection in peers {
            let offset = stage.offset();
            let request = FileRequest {
                event: card.event,
                offset,
                via: vec![local],
            };
            let Ok(recv) = request.open(&connection).await else {
                continue;
            };
            let progress = |bytes| {
                // Dropping a superseded checkpoint only costs re-fetching a prefix.
                let _ = tx.try_send(Update::Progress(card.event, attempt, bytes));
                Ok(())
            };
            match stage.receive_file(recv, offset, progress).await {
                Ok(actual) if actual == card.blob => return Ok(()),
                Ok(_) => {
                    // A damaged prefix must not survive into the next attempt.
                    let _ = tx.send(Update::Progress(card.event, attempt, 0)).await;
                }
                Err(blob_transport::FetchError::Local(_)) => return Err("disk"),
                _ => (),
            }
        }
        Err("unavailable")
    };
    tokio::select! {
        biased;
        _ = stopped => {
            stage.drain().await;
            return Err("cancelled");
        }
        result = fetch => result?,
    }
    // A valid Bao tree does not imply the sender supplied the right key.
    // Keep the stage lock until verification ends, even if cancelled.
    tokio::task::spawn_blocking(move || {
        match card.folder {
            Some(origin) => stage.verify_reviewed(&card.object, origin.digest),
            None => stage.verify_network(&card.object),
        }
        .map_err(|_| "integrity")?;
        Ok(stage)
    })
    .await
    .map_err(|_| "disk")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use bao_tree::{BaoTree, ChunkNum, ChunkRanges};
    use blob_transport::BLOCK;
    use iroh::{
        Endpoint,
        endpoint::{ReadError, ReadToEndError},
    };
    use iroh_blobs::{
        protocol::{ERR_INTERNAL, ERR_PERMISSION},
        store::IROH_BLOCK_SIZE,
    };

    #[hegel::test]
    fn verified_downloads_follow_their_original_intent(tc: hegel::TestCase) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(download_interleavings(tc))
            .unwrap();
    }

    async fn download_interleavings(tc: hegel::TestCase) -> Result<()> {
        use hegel::generators as gs;
        let tmp = tempfile::tempdir()?;
        let local = iroh::SecretKey::from_bytes(&[1; 32]).public();
        let author = iroh::SecretKey::from_bytes(&[2; 32]).public();
        let mut files = Files::open(tmp.path())?;
        let path = tmp.path().join("same.png");
        fs::write(&path, b"same content")?;
        let key = (GENERAL_CHAT.into(), author.to_string(), "source".into());
        let imported = Job::network_offer(files.store.clone(), 1, key, path, LIMIT, None)?
            .run_with(|_, _| true)?
            .finish_network(&files.store)?;
        let NetworkResult::Imported(object) = imported else {
            unreachable!()
        };

        // Two signed post IDs, deliberately the same encrypted object.
        // Start at the crash boundary after installation but before the
        // download receipt. Both workers really verify the installed bytes.
        let events = [[3; 32], [4; 32]];
        let blob = network_blob(&object)?;
        for event in events {
            files.cards.insert(
                event,
                Card {
                    event,
                    scope: Scope::Public(None),
                    author,
                    filename: "same.png".into(),
                    blob,
                    object: object.clone(),
                    folder: None,
                },
            );
            files.permitted.insert(event);
            files.save_at(event, Some(Saved::Wanted(blob.size)))?;
        }
        files.start(local, &BTreeMap::new(), |_| None);
        assert_eq!(files.downloads.len(), events.len());
        let mut results = BTreeMap::new();
        for _ in events {
            let update = files.rx.recv().await.unwrap();
            let Update::Done(event, _, Ok(_)) = update else {
                panic!("expected verified bytes")
            };
            assert!(results.insert(event, update).is_none());
        }

        // Hold both completions outside the coordinator. Cancellation
        // erases intent, loss of authority only suspends it. Neither
        // restoring the grant nor requesting again revives the old job.
        let mut wanted = [true; 2];
        let mut original = [true; 2];
        for seq in 2..2 + tc.draw(gs::integers::<u64>().max_value(16)) {
            let i = tc.draw(gs::integers::<usize>().max_value(1));
            let id = events[i];
            match tc.draw(gs::integers::<u8>().max_value(2)) {
                0 => {
                    files.permitted.remove(&id);
                    files.restrict_transfers();
                    files.permitted.insert(id);
                    original[i] = false;
                }
                1 => {
                    files.invalidate_routes();
                    original.fill(false);
                }
                _ => {
                    let op = if wanted[i] { "cancel" } else { "download" };
                    let action = json!({"op":op, "chat":GENERAL_CHAT, "id":hex::encode(id), "sender":author});
                    files.command(seq, &action, local, true)?;
                    wanted[i] = !wanted[i];
                    original[i] = false;
                }
            }
        }
        let first = tc.draw(gs::integers::<usize>().max_value(1));
        for i in [first, 1 - first] {
            files.finish(results.remove(&events[i]).unwrap());
        }
        drop(files);
        let reopened = Files::open(tmp.path())?;
        for (i, id) in events.iter().enumerate() {
            match reopened.saved.get(id) {
                Some(Saved::Cached) => assert!(original[i]),
                Some(Saved::Wanted(_)) => assert!(wanted[i] && !original[i]),
                Some(Saved::Private(..)) => panic!("public download marked private"),
                None => assert!(!wanted[i]),
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn withdrawal_during_local_copy_only_commits_an_already_accepted_export() -> Result<()> {
        for private in [false, true] {
            withdraw_copy(private).await?;
        }
        Ok(())
    }

    async fn withdraw_copy(private: bool) -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let (a, b, admitted, _) = paused::profiles(tmp.path()).await?;
        let account = hex::encode(admitted.active_account(b.id()).unwrap());
        let chat = if private {
            format!("@{account}")
        } else {
            GENERAL_CHAT.to_owned()
        };
        let mut host = paused::session(&alice, admitted.clone())?;
        host.open_files();
        let mut routes = Routes::start(a, vec![], admitted.genesis(), transport::CHAT_GENERATION)?;
        let source = tmp.path().join("example.jpg");
        let view =
            paused::offer_file_in(&mut host, &mut routes, &chat, &source, b"original").await?;
        let card = &view["files"][0];
        for (seq, op, finishing) in [
            (2, "export", false),
            (3, "open", true),
            (4, "export", true),
            (5, "preview", false),
            (6, "preview", true),
        ] {
            let dest = tmp.path().join(format!("result-{seq}"));
            let command = json!({"op":"file","action":{"op":op,"chat":chat,
                "sender":card["sender"],"id":card["id"],"path":dest}});
            assert_eq!(host.file_command(Some(seq), command), (None, None));
            if finishing {
                loop {
                    let next = Files::next(&mut host.files).await;
                    assert_eq!(host.file_update(next, &mut routes), (None, None));
                    if host.snapshot(None, None)?["file_pending"]["phase"] == "finishing" {
                        break;
                    }
                }
            }
            // The exact same card is visible again before the worker's
            // result. The intervening withdrawal must not be forgotten.
            if private {
                host.apply(json!({"op":"set_dm_block","account":account,"blocked":true}))?;
            } else {
                host.file_view(&mut json!({"rows":[]}));
                assert_eq!(host.snapshot(None, None)?["files"][0]["id"], card["id"]);
            }
            let result = loop {
                let next = Files::next(&mut host.files).await;
                let (done, error) = host.file_update(next, &mut routes);
                if let Some(done) = done {
                    assert_eq!(done, seq);
                    break error;
                }
            };
            if finishing && op == "export" {
                assert_eq!(result, None);
                assert_eq!(fs::read(dest)?, b"original");
            } else {
                assert_eq!(result, Some(Error::Cancelled.to_string()));
                assert!(!dest.try_exists()?);
            }
            let snapshot = host.snapshot(Some(seq), result)?;
            assert!(snapshot.get("file_path").is_none());
            assert!(snapshot.get("file_preview").is_none());
            if private {
                assert_eq!(snapshot["files"], json!([]));
                host.apply(json!({"op":"set_dm_block","account":account,"blocked":false,"review":host.block_review()}))?;
            }
            assert_eq!(host.snapshot(None, None)?["files"][0]["download"], "cached");
        }
        Ok(())
    }

    #[test]
    fn preview_limits_are_independent_of_download_limits() {
        for filename in ["image.png", "Photo.JPG", "a.b.Jpeg"] {
            assert!(!Job::previewable(filename, 0));
            assert!(Job::previewable(filename, 2 * 1024 * 1024));
            assert!(!Job::previewable(filename, 2 * 1024 * 1024 + 1));
        }
        for filename in ["png", "movie.mpg", "image.jpg.exe", "vector.svg"] {
            assert!(!Job::previewable(filename, 1));
        }
    }

    #[tokio::test]
    async fn a_private_offer_needs_current_policy_even_after_preparation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let (a, b, admitted, paused) = paused::profiles(tmp.path()).await?;
        let mut host = paused::session(&alice, admitted.clone())?;
        host.general = None;
        host.open_files();
        let mut routes = Routes::start(a, vec![], admitted.genesis(), transport::CHAT_GENERATION)?;
        let account = hex::encode(admitted.active_account(b.id()).unwrap());
        let chat = format!("@{account}");
        let path = tmp.path().join("private.png");
        fs::write(&path, "not yet shared")?;
        let offer =
            json!({"op":"file","action":{"op":"offer","chat":chat,"id":"private","path":path}});
        for block in [true, false] {
            assert_eq!(host.file_command(Some(2), offer.clone()), (None, None));
            loop {
                let next = Files::next(&mut host.files).await;
                assert_eq!(host.file_update(next, &mut routes), (None, None));
                if host.snapshot(None, None)?["file_pending"]["phase"] == "finishing" {
                    break;
                }
            }
            if block {
                host.apply(json!({"op":"set_dm_block","account":account,"blocked":true}))?;
                // Policy may change twice before the UI sees a snapshot.
                host.apply(json!({"op":"set_dm_block","account":account,"blocked":false,"review":host.block_review()}))?;
                assert!(host.direct_file_target(&chat));
            } else {
                // No projection between loss of authority and completion.
                host.directory = paused.clone();
            }
            let next = Files::next(&mut host.files).await;
            let (seq, error) = host.file_update(next, &mut routes);
            assert_eq!(seq, Some(2));
            assert!(error.is_some());
            host.directory = admitted.clone();
            let view = host.snapshot(None, None)?;
            assert_eq!(view["rows"], json!([]));
            assert_eq!(view["files"], json!([]));
            assert_eq!(fs::read_dir(alice.join("network.blobs"))?.count(), 0);
        }
        host.submit_direct(
            admitted.active_account(b.id()).unwrap(),
            "private",
            "text",
            None,
        )?;
        assert!(host.file_command(Some(3), offer).1.is_some());
        assert!(host.files.as_ref().unwrap().job.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_received_download_survives_a_hold_but_not_removal() -> Result<()> {
        for remove in [true, false] {
            received_download(remove).await?;
        }
        Ok(())
    }

    async fn received_download(remove: bool) -> Result<()> {
        use lalia::network_sync::{Direct, DirectAck};
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("reader");
        let bob = tmp.path().join("writer");
        let (directory, sibling) = direct::paired_profiles(tmp.path())?;
        let a = paused::endpoint(&alice).await?;
        let b = paused::endpoint(&bob).await?;
        let c = Relay::default()
            .builder(None, None)?
            .secret_key(iroh::SecretKey::from_bytes(&[22; 32]))
            .alpns(network_routes::alpns())
            .bind()
            .await?;
        assert_eq!(c.id(), sibling);
        let mut sender = paused::session(&alice, directory.clone())?;
        let mut receiver = paused::session(&bob, directory.clone())?;
        // Only file requests on this link, no folder subscriptions.
        receiver.general = None;
        sender.open_files();
        receiver.open_files();
        let mut routes = Routes::start(
            crate::tests::local(tmp.path()).await,
            vec![],
            directory.genesis(),
            transport::CHAT_GENERATION,
        )?;
        let chat = |id| format!("@{}", hex::encode(directory.active_account(id).unwrap()));
        paused::offer_file_in(
            &mut sender,
            &mut routes,
            &chat(b.id()),
            &tmp.path().join("private.jpg"),
            b"private",
        )
        .await?;
        let (tx, rx) = oneshot::channel();
        sender.sync_direct(b.id(), true, Direct::Next(0, tx))?;
        let push = rx.await?.unwrap();
        let (tx, rx) = oneshot::channel();
        receiver.sync_direct(a.id(), true, Direct::Receive(push.wire, tx))?;
        assert!(matches!(rx.await?, Ok(DirectAck::Accepted { .. })));
        let event = push.event;
        let action = |op, author| json!({"op":"file","action":{"op":op,"chat":chat(a.id()),"id":hex::encode(event),"sender":author}});
        let (out, incoming) = link(&b, &a).await;
        receiver
            .links
            .insert(a.id(), Live::new(out, oneshot::channel().0));
        let request = FileRequest {
            event,
            offset: 0,
            via: vec![b.id()],
        };
        let receive = async || {
            let (stream, mut recv) = incoming.accept_bi().await.unwrap();
            let wire: Value =
                serde_json::from_slice(&recv.read_to_end(1024).await.unwrap()).unwrap();
            assert_eq!(
                wire,
                json!({"chat_file":hex::encode(event),"offset":0,"via":[b.id().to_string()]})
            );
            stream
        };
        // Hold a real request at the sender until withdrawal stops it.
        let paused = Arc::new(paused::pause(&alice, &directory)?);
        for cancel in [true, false] {
            assert_eq!(
                receiver.snapshot(None, None)?["files"][0]["download"],
                "offered"
            );
            assert_eq!(
                receiver.file_command(Some(2), action("download", a.id())),
                (Some(2), None)
            );
            // The first projection starts the worker after describing the card.
            assert_eq!(
                receiver.snapshot(None, None)?["files"][0]["download"],
                "waiting"
            );
            assert_eq!(
                receiver.snapshot(None, None)?["files"][0]["download"],
                "fetching"
            );
            let _held = receive().await;
            if remove {
                let root = SigningKey::from_bytes(
                    &fs::read(alice.join("network.root"))?.try_into().unwrap(),
                );
                let revision = directory.local_grant(b.id()).unwrap().account;
                let removed = directory
                    .roster
                    .remove(&root, revision, &[])
                    .map_err(invalid)?;
                receiver.publish_directory(directory.with_roster(removed))?;
            } else {
                receiver.directory = paused.clone();
                receiver.suspend_private_files();
            }
            // The worker must release its stage without the provider
            // responding. Don't wait for a remote QUIC acknowledgement.
            assert!(
                receiver.files.as_ref().unwrap().downloads[&event]
                    .stop
                    .is_none()
            );
            let done = receiver.files.as_mut().unwrap().rx.recv().await.unwrap();
            assert!(matches!(done, Update::Done(id, _, Err("cancelled")) if id == event));
            receiver.file_update(done, &mut routes);
            if remove {
                assert_eq!(fs::read(bob.join("network.downloads"))?, b"[]");
                assert_eq!(fs::read_dir(bob.join("network.blobs"))?.count(), 0);
                return Ok(());
            }
            assert_eq!(receiver.snapshot(None, None)?["files"], json!([]));
            receiver.file_command(Some(3), action("cancel", c.id()));
            if cancel {
                assert_eq!(
                    receiver.file_command(Some(4), action("cancel", a.id())),
                    (Some(4), None)
                );
                assert_eq!(fs::read_dir(bob.join("network.blobs"))?.count(), 0);
            }
            receiver.directory = directory.clone();
        }
        assert_eq!(
            receiver.snapshot(None, None)?["files"][0]["download"],
            "waiting"
        );
        assert_eq!(
            receiver.snapshot(None, None)?["files"][0]["download"],
            "fetching"
        );
        let stream = receive().await;
        sender
            .links
            .insert(b.id(), Live::new(incoming.clone(), oneshot::channel().0));
        sender.serve_file(b.id(), request, stream);
        loop {
            let update = receiver.files.as_mut().unwrap().rx.recv().await.unwrap();
            let finished = matches!(update, Update::Done(..));
            receiver.file_update(update, &mut routes);
            if finished {
                break;
            }
        }
        assert_eq!(
            receiver.snapshot(None, None)?["files"][0]["download"],
            "cached"
        );
        // The original author cannot probe the recipient's cache. A
        // second device belonging to the recipient can read the same bytes.
        for (endpoint, allowed) in [(&a, false), (&c, true)] {
            let (client, server) = link(endpoint, &b).await;
            let id = endpoint.id();
            receiver
                .links
                .insert(id, Live::new(server.clone(), oneshot::channel().0));
            let request = FileRequest {
                event,
                offset: 0,
                via: vec![id],
            };
            let mut recv = request.open(&client).await?;
            receiver.serve_file(id, request, accept(&server).await);
            assert_eq!(!recv.read_to_end(4096).await?.is_empty(), allowed);
        }
        Ok(())
    }

    #[tokio::test]
    async fn private_bytes_require_a_single_hop_from_a_participant_even_with_the_event_id()
    -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let (a, b, _, _) = paused::profiles(tmp.path()).await?;
        let carol = tmp.path().join("carol");
        configure_fixture(
            &carol,
            &[
                "request".into(),
                "127.0.0.1:4513".into(),
                tmp.path().join("pin").into(),
            ],
        )?;
        configure_fixture(
            &alice,
            &["invite".into(), carol.join("network.request").into()],
        )?;
        let c = paused::endpoint(&carol).await?;
        let (directory, _) = Directory::load(&alice, a.id())?;
        assert!(directory.active(c.id()));
        let account = hex::encode(directory.active_account(b.id()).unwrap());
        let mut host = paused::session(&alice, Arc::new(directory))?;
        host.general = None;
        host.open_files();
        let routes_endpoint = crate::tests::local(tmp.path()).await;
        let mut routes = Routes::start(
            routes_endpoint,
            vec![],
            host.directory.genesis(),
            transport::CHAT_GENERATION,
        )?;
        let path = tmp.path().join("private.png");
        fs::write(&path, b"private contents")?;
        let chat = format!("@{account}");
        let offer =
            json!({"op":"file","action":{"op":"offer","chat":chat,"id":"private","path":path}});
        assert_eq!(host.file_command(Some(1), offer), (None, None));
        loop {
            let next = Files::next(&mut host.files).await;
            let (seq, error) = host.file_update(next, &mut routes);
            assert_eq!(error, None);
            if seq == Some(1) {
                break;
            }
        }
        let view = host.snapshot(None, None)?;
        let card = &view["files"][0];
        assert_eq!(card["chat"], chat);
        let event = hex::decode(card["id"].as_str().unwrap())?
            .try_into()
            .unwrap();
        let media = format!(
            "general:{}:{}",
            hex::encode(event),
            card["blob"]["id"].as_str().unwrap()
        );
        assert!(
            host.files
                .as_ref()
                .unwrap()
                .watch_chat(&media, false)
                .is_none()
        );
        let (bob, from_bob) = link(&b, &a).await;
        let (other, from_other) = link(&c, &a).await;
        for incoming in [from_bob, from_other] {
            host.links.insert(
                incoming.remote_id(),
                Live::new(incoming, oneshot::channel().0),
            );
        }
        for (id, client, via, allowed, block) in [
            (c.id(), &other, vec![c.id()], false, false),
            (b.id(), &bob, vec![c.id(), b.id()], false, false),
            (b.id(), &bob, vec![b.id()], true, false),
            (b.id(), &bob, vec![b.id()], false, true),
        ] {
            if block {
                // Recheck before the next snapshot invalidates the card.
                host.apply(json!({"op":"set_dm_block","account":account,"blocked":true}))?;
            }
            let request = FileRequest {
                event,
                offset: 0,
                via,
            };
            let mut recv = request.open(client).await?;
            let incoming = &host.links[&id].connection;
            let stream = accept(incoming).await;
            host.serve_file(id, request, stream);
            assert_eq!(!recv.read_to_end(4096).await?.is_empty(), allowed);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_returning_channel_does_not_resurrect_an_in_flight_offer() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let (a, _, admitted, _) = paused::profiles(tmp.path()).await?;
        let mut host = paused::session(&alice, admitted.clone())?;
        host.open_files();
        let mut routes = Routes::start(a, vec![], admitted.genesis(), transport::CHAT_GENERATION)?;
        host.apply(json!({"op":"create_channel","id":"studio","name":"Studio"}))?;
        let view = host.snapshot(Some(1), None)?;
        let chat = &view["created_channel"];
        let path = tmp.path().join("score.png");
        fs::write(&path, "unpublished")?;
        let offer =
            json!({"op":"file","action":{"op":"offer","chat":chat,"id":"file","path":path}});
        assert_eq!(host.file_command(Some(2), offer), (None, None));
        loop {
            let next = Files::next(&mut host.files).await;
            assert_eq!(host.file_update(next, &mut routes), (None, None));
            if host.snapshot(None, None)?["file_pending"]["phase"] == "finishing" {
                break;
            }
        }
        // The worker has finished reading, but publication has not happened.
        host.file_view(&mut json!({"rows":[], "chats":[]}));
        assert_eq!(
            host.snapshot(None, None)?["file_offer_chats"],
            json!([GENERAL_CHAT, chat])
        );
        let next = Files::next(&mut host.files).await;
        assert_eq!(
            host.file_update(next, &mut routes),
            (Some(2), Some(Error::Cancelled.to_string()))
        );
        let after = host.snapshot(None, None)?;
        assert_eq!(after["rows"], json!([]));
        assert_eq!(after["files"], json!([]));
        assert_eq!(fs::read_dir(alice.join("network.blobs"))?.count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_returning_channel_cannot_publish_a_withdrawn_folder_review() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let (_, _, admitted, _) = paused::profiles(tmp.path()).await?;
        let mut host = paused::session(&alice, admitted)?;
        host.open_files();
        host.apply(json!({"op":"create_channel","id":"studio","name":"Studio"}))?;
        let chat = host.snapshot(Some(1), None)?["created_channel"].take();
        let root = tmp.path().join("private");
        fs::create_dir(&root)?;
        fs::write(root.join("draft"), "unpublished")?;
        for during_scan in [true, false] {
            let choose = json!({"action":{"op":"choose","chat":chat,"path":root}});
            assert_eq!(host.folder_command(Some(2), choose), (Some(2), None));
            let mut view = host.snapshot(None, None)?;
            while !during_scan && view["folders"]["busy"] == true {
                assert!(matches!(
                    Files::next(&mut host.files).await,
                    Update::Refresh
                ));
                view = host.snapshot(None, None)?;
            }
            let id = &view["folders"]["review"]["id"];
            assert_eq!(id.is_string(), !during_scan);
            host.file_view(&mut json!({"rows":[], "chats":[]}));
            let back = host.snapshot(None, None)?;
            assert_eq!(back["file_offer_chats"], json!([GENERAL_CHAT, chat]));
            assert_eq!(back["folders"]["busy"], false);
            assert!(back["folders"]["review"].is_null());
            if !during_scan {
                let confirm = json!({"action":{"op":"confirm","chat":chat,"id":id}});
                assert_eq!(
                    host.folder_command(Some(3), confirm),
                    (Some(3), Some("stale_review".into()))
                );
            }
            assert!(!alice.join("network.folder").exists());
        }
        Ok(())
    }

    #[tokio::test]
    async fn removal_between_folder_selection_and_review_refuses_measurement() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        let (_, b, admitted, _) = paused::profiles(tmp.path()).await?;
        let mut guest = paused::session(&bob, admitted.clone())?;
        guest.open_files();
        let mut routes = Routes::start(b, vec![], admitted.genesis(), transport::CHAT_GENERATION)?;
        let folder = tmp.path().join("private");
        fs::create_dir(&folder)?;
        fs::write(folder.join("film.mp4"), "unpublished")?;
        let choose = json!({"op":"library","action":{"op":"choose","path":folder}});
        assert_eq!(guest.file_command(Some(1), choose), (Some(1), None));
        let done = Files::next(&mut guest.files).await;
        assert_eq!(guest.file_update(done, &mut routes), (None, None));
        let page = guest.snapshot(None, None)?["library"]["page"].take();
        assert_eq!(page["total"], 1);

        let root =
            SigningKey::from_bytes(&fs::read(alice.join("network.root"))?.try_into().unwrap());
        let grant = admitted.local_grant(guest.local).unwrap();
        let mut removed = (*admitted).clone();
        removed.roster = admitted.roster.remove(&root, grant.account, &[]).unwrap();
        assert!(removed.roster.general_files());
        assert!(!removed.roster.requires_update());
        assert!(!removed.roster.permits_general(&grant));
        guest.directory = Arc::new(removed);
        // Before any snapshot can clear the selected folder.
        let review = json!({"op":"library","action":{"op":"review","chat":GENERAL_CHAT,
            "name":"film.mp4","revision":page["revision"]}});
        assert_eq!(
            guest.file_command(Some(2), review),
            (Some(2), Some("not_trusted".into()))
        );
        assert!(guest.files.as_ref().unwrap().library.view()["page"].is_null());
        let view = guest.snapshot(None, None)?;
        assert!(view.get("library").is_none());
        assert_eq!(view["file_offer_chats"], json!([]));
        Ok(())
    }

    #[test]
    fn stalled_requester_leaves_six_slots_for_others() {
        let mut slots = ProviderSlots::default();
        let endpoint = || iroh::SecretKey::generate().public();
        let stalled = endpoint();
        let first = slots.acquire(stalled).unwrap();
        let _second = slots.acquire(stalled).unwrap();
        assert!(slots.acquire(stalled).is_none());
        let _others = [(); 6].map(|_| slots.acquire(endpoint()).unwrap());
        assert!(slots.acquire(endpoint()).is_none());
        drop(first);
        let _replacement = slots.acquire(stalled).unwrap();
        assert!(slots.acquire(endpoint()).is_none());
    }

    #[test]
    fn suffix_lengths_match_bao_traversal() {
        for size in [0, 1, BLOCK, 7 * BLOCK, 16 * BLOCK + 1, 31 * BLOCK - 1] {
            let tree = BaoTree::new(size, IROH_BLOCK_SIZE);
            for block in 0..tree.blocks() {
                let offset = block * BLOCK;
                let ranges = ChunkRanges::from(ChunkNum::full_chunks(offset)..);
                let encoded: usize = tree
                    .ranges_pre_order_chunks_iter_ref(&ranges, 0)
                    .map(|item| item.without_ranges().size())
                    .sum();
                assert_eq!(suffix_len(size, offset), u64::try_from(encoded).unwrap());
            }
        }
    }

    async fn link(client: &Endpoint, server: &Endpoint) -> (Connection, Connection) {
        let (out, incoming) = tokio::join!(client.connect(server.addr(), transport::ALPN), async {
            server.accept().await.unwrap().await.unwrap()
        });
        (out.unwrap(), incoming)
    }

    async fn accept(connection: &Connection) -> SendStream {
        let (send, mut recv) = connection.accept_bi().await.unwrap();
        recv.read_to_end(1024).await.unwrap();
        send
    }

    #[tokio::test]
    async fn courier_switches_only_before_a_valid_header() {
        let local = async || crate::tests::local(tempfile::tempdir().unwrap().path()).await;
        let (client, courier, author, alternate) = tokio::join!(local(), local(), local(), local());
        let (out, incoming) = link(&client, &courier).await;
        let (preferred, first) = link(&courier, &author).await;
        let (fallback, second) = link(&courier, &alternate).await;
        let links = [preferred, fallback]
            .map(|connection| {
                let retire = oneshot::channel().0;
                (connection.remote_id(), Live::new(connection, retire))
            })
            .into();
        let dir = tempfile::tempdir().unwrap();
        let mut files = Files::open(dir.path()).unwrap();
        let event = [42; 32];
        files.permitted.insert(event);
        let request = FileRequest {
            event,
            offset: 0,
            via: vec![client.id()],
        };
        let start = async |files: &mut Files, size| {
            files.cards.insert(
                event,
                Card {
                    event,
                    scope: Scope::Public(None),
                    folder: None,
                    author: author.id(),
                    filename: "test".into(),
                    object: FileObject {
                        ciphertext: [0; 32],
                        size: 0,
                        key: [0; 32],
                    },
                    blob: Blob {
                        id: lalia::blob::BlobId::from_bytes([0; 32]),
                        size,
                    },
                },
            );
            let recv = request.open(&out).await.unwrap();
            files.serve(
                courier.id(),
                &links,
                &incoming,
                request.clone(),
                accept(&incoming).await,
            );
            recv
        };

        for bad in [None, Some(&[0; 7][..]), Some(&[1; 8][..])] {
            let mut recv = start(&mut files, 0).await;
            let mut send = accept(&first).await;
            if let Some(bytes) = bad {
                send.write_all(bytes).await.unwrap();
                send.finish().unwrap();
            } else {
                send.reset(ERR_INTERNAL).unwrap();
            }
            let mut byte = [0];
            let mut send = tokio::select! {
                send = accept(&second) => send,
                early = recv.read(&mut byte) => panic!("forwarded a failed header: {early:?}"),
            };
            send.write_all(&[0; 8]).await.unwrap();
            send.finish().unwrap();
            assert_eq!(recv.read_to_end(8).await.unwrap(), [0; 8]);
        }

        for body in [None, Some(&b"a"[..]), Some(&b"abc"[..]), Some(&b"ab"[..])] {
            let mut recv = start(&mut files, 2).await;
            let mut send = accept(&first).await;
            send.write_all(&2u64.to_le_bytes()).await.unwrap();
            let mut header = [0; 8];
            recv.read_exact(&mut header).await.unwrap();
            assert_eq!(header, 2u64.to_le_bytes());
            if let Some(bytes) = body {
                send.write_all(bytes).await.unwrap();
                send.finish().unwrap();
            } else {
                send.reset(ERR_INTERNAL).unwrap();
            }
            tokio::select! {
                _ = second.accept_bi() => panic!("retried after forwarding the header"),
                result = recv.read_to_end(2) => {
                    if body == Some(b"ab") {
                        assert_eq!(result.unwrap(), b"ab");
                    } else {
                        assert_eq!(result, Err(ReadToEndError::Read(ReadError::Reset(ERR_INTERNAL))));
                    }
                }
            }
        }

        // All bytes are present, but the upstream hasn't sent FIN yet.
        let mut recv = start(&mut files, 0).await;
        let mut send = accept(&first).await;
        send.write_all(&[0; 8]).await.unwrap();
        recv.read_exact(&mut [0; 8]).await.unwrap();
        files.invalidate_routes();
        assert_eq!(
            recv.read(&mut [0]).await,
            Err(ReadError::Reset(ERR_PERMISSION))
        );
    }
}
