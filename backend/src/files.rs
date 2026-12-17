//! Local file jobs and paired file metadata. The peer loop owns connections and private staging.
//! A direction has exactly one possible recorder: the authenticated recipient.
//! File policy is independent of history receipts and never inferred from chat.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    fs::{self, File},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub use lalia_core::files::Key;
use lalia_core::files::{
    self as core, Access, Download, Effect, Event, Offer, PolicyRefusal, Refusal, Report,
    Retention, Share, Source, State, WaitingFor,
};
use lalia_core::history::channel::FileObject;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

pub use crate::blob::network::network_blob;
use crate::{
    Peer,
    blob::{Blob, BlobId, BlobStore, Export, PreparedImport, Stamp},
    blob_transport::Staged,
};

mod recorder;
pub(crate) mod simulation;
use recorder::Budget;

#[derive(Clone, Copy, Debug)]
pub struct Policy {
    pub max_bytes: u64,
    pub recorder: bool,
    pub trust_recorder: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidCommand,
    Busy,
    Cancelled,
    StalePending,
    FileChanged,
    PostFailed,
    Library(&'static str),
    WrongPeer,
    InvalidMessage,
    NotTrusted,
    TooLarge,
    InvalidPath,
    DestinationExists,
    Unavailable,
    Storage,
    Reopen,
    Core(core::Error),
}

impl From<core::Error> for Error {
    fn from(e: core::Error) -> Self {
        Self::Core(e)
    }
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use core::Error::*;
        f.write_str(match *self {
            Self::InvalidCommand => "invalid_command",
            Self::Busy => "file_busy",
            Self::Cancelled => "file_cancelled",
            Self::StalePending => "stale_pending",
            Self::FileChanged => "file_changed",
            Self::PostFailed => "file_post_failed",
            Self::Library(code) => code,
            Self::WrongPeer => "wrong_peer",
            Self::InvalidMessage => "invalid_message",
            Self::NotTrusted => "not_trusted",
            Self::TooLarge => "too_large",
            Self::InvalidPath => "invalid_path",
            Self::DestinationExists => "destination_exists",
            Self::Unavailable => "unavailable",
            Self::Storage => "storage",
            Self::Reopen => "reopen",
            Self::Core(e) => match e {
                InvalidOffer => "invalid_offer",
                InvalidFilename => "invalid_filename",
                InvalidRecorder => "invalid_recorder",
                ConflictingOffer => "conflicting_offer",
                UnknownOffer => "unknown_offer",
                NotRecipient => "not_recipient",
                NotSender => "not_sender",
                Closed => "closed",
                WrongEvidence => "wrong_evidence",
                InvalidStage => "invalid_stage",
                TooLarge => "too_large",
                ProgressOutOfBounds => "progress_out_of_bounds",
                AttemptsExhausted => "attempts_exhausted",
                InvalidSnapshot => "invalid_snapshot",
            },
        })
    }
}

impl std::error::Error for Error {}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

fn blob(value: core::Blob) -> Blob {
    Blob {
        id: BlobId::from_bytes(value.id),
        size: value.size,
    }
}

fn identity(value: Blob) -> core::Blob {
    core::Blob {
        id: *value.id.as_bytes(),
        size: value.size,
    }
}

fn failure(error: &io::Error) -> Result<core::Failure, Error> {
    match error.kind() {
        ErrorKind::InvalidData => Ok(core::Failure::Integrity),
        ErrorKind::NotFound => Ok(core::Failure::Disk),
        _ => Err(Error::Storage),
    }
}

/// A future field may restrict consent. Reject unsupported terms instead of
/// acknowledging a different grant. Identity comes only from the connection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub chat: String,
    pub id: String,
    pub hash: BlobId,
    pub size: u64,
}

impl Reference {
    fn of(share: &Share) -> Self {
        Self {
            chat: share.chat.clone(),
            id: share.id.clone(),
            hash: BlobId::from_bytes(share.blob.id),
            size: share.blob.size,
        }
    }

    fn share(self, sender: &str, recipient: &str) -> Share {
        Share {
            chat: self.chat,
            id: self.id,
            sender: sender.into(),
            recipient: recipient.into(),
            blob: core::Blob {
                id: *self.hash.as_bytes(),
                size: self.size,
            },
        }
    }
}

fn original_lease(lease: &u64) -> bool {
    *lease == 0
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Message {
    Offer {
        file: Reference,
        filename: String,
        access: Access,
    },
    Approve {
        file: Reference,
        #[serde(default, skip_serializing_if = "original_lease")]
        lease: u64,
    },
    Retention {
        file: Reference,
        #[serde(default, skip_serializing_if = "original_lease")]
        lease: u64,
        retention: Retention,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<Refusal>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Offer {
        chat: String,
        id: String,
        path: PathBuf,
    },
    Approve {
        chat: String,
        id: String,
    },
    Revoke {
        chat: String,
        id: String,
    },
    Expire {
        chat: String,
        id: String,
    },
    Download {
        chat: String,
        id: String,
    },
    Verify {
        chat: String,
        id: String,
    },
    Cancel {
        chat: String,
        id: String,
    },
    CancelPending {
        seq: u64,
    },
    Export {
        chat: String,
        id: String,
        path: PathBuf,
    },
    Open {
        chat: String,
        id: String,
        sender: String,
    },
}

fn parse_action(mut action: Value, local: &str, remote: &str) -> Result<Action, Error> {
    // The operation determines the book, except for opening a copy
    // (both directions). Reject a mismatched explicit card identity.
    if let Some(fields) = action.as_object_mut()
        && !matches!(
            fields.get("op").and_then(Value::as_str),
            Some("open" | "cancel_pending")
        )
        && let Some(sender) = fields.remove("sender")
    {
        let expected = match fields.get("op").and_then(Value::as_str) {
            Some("download" | "verify" | "cancel" | "export") => remote,
            _ => local,
        };
        if sender.as_str() != Some(expected) {
            return Err(Error::WrongPeer);
        }
    }
    serde_json::from_value(action).map_err(|_| Error::InvalidCommand)
}

#[derive(Debug, Eq, PartialEq)]
pub enum Transfer {
    Fetch {
        key: Key,
        attempt: u64,
        blob: Blob,
        offset: u64,
    },
    Stop {
        key: Key,
        blob: Blob,
        attempt: u64,
        discard: bool,
    },
    Publish {
        key: Key,
        attempt: u64,
        blob: Blob,
    },
}

/// A blocking read of one installed blob. Only the coordinator can issue
/// checks. The job identity distinguishes successive checks of one attempt,
/// including across reopen, when the persisted attempt number may be reused.
pub struct CacheCheck {
    key: Key,
    attempt: u64,
    blob: Blob,
    store: Arc<BlobStore>,
    previous: Option<Stamp>,
    urgent: bool,
    cancelled: AtomicBool,
}

impl fmt::Debug for CacheCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CacheCheck")
            .field("key", &self.key)
            .field("attempt", &self.attempt)
            .finish_non_exhaustive()
    }
}

pub struct Checked {
    job: Arc<CacheCheck>,
    result: io::Result<Option<Stamp>>,
}

impl CacheCheck {
    pub fn urgent(&self) -> bool {
        self.urgent
    }

    pub fn run(self: Arc<Self>) -> Checked {
        let result = self.store.recheck(self.blob, self.previous, &mut |_| {
            if self.cancelled.load(Ordering::Relaxed) {
                return Err(ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        Checked { job: self, result }
    }

    /// A lost worker cannot certify any bytes, nor leave the offer waiting
    /// for a callback that will never arrive.
    pub fn failed(self: Arc<Self>) -> Checked {
        Checked {
            job: self,
            result: Err(io::Error::other("verification worker stopped")),
        }
    }
}

struct PendingCheck {
    job: Arc<CacheCheck>,
    replay: bool,
    download: bool,
}

impl Drop for PendingCheck {
    fn drop(&mut self) {
        self.job.cancelled.store(true, Ordering::Relaxed);
    }
}

struct CacheChecks {
    store: Arc<BlobStore>,
    pending: BTreeMap<Key, PendingCheck>,
    verified: HashMap<Blob, Stamp>,
    last: BTreeMap<Key, (u64, &'static str)>,
}

enum CheckFor {
    Validate,
    Replay,
    Download,
    Verify,
}

impl CacheChecks {
    fn request(&mut self, row: &Offer, reason: CheckFor) -> Option<Arc<CacheCheck>> {
        let key = row.share.key();
        let mut replay = matches!(reason, CheckFor::Replay);
        let mut download = matches!(reason, CheckFor::Download);
        let explicit = download || matches!(reason, CheckFor::Verify);
        if let Some(pending) = self.pending.get_mut(&key)
            && pending.job.attempt == row.attempt
        {
            if !explicit || (pending.job.urgent && pending.job.previous.is_none()) {
                pending.replay |= replay;
                pending.download |= download;
                return None;
            }
            // Promote the explicit request without inheriting a background
            // metadata shortcut. Superseding drops the old cancellation guard.
            replay |= pending.replay;
            download |= pending.download;
        }
        let blob = blob(row.share.blob);
        let job = Arc::new(CacheCheck {
            key: key.clone(),
            attempt: row.attempt,
            blob,
            store: self.store.clone(),
            previous: if !explicit && row.download == Download::Cached {
                self.verified.get(&blob).copied()
            } else {
                None
            },
            urgent: explicit || managed(row) || row.download == Download::Publishing,
            cancelled: AtomicBool::new(false),
        });
        self.pending.insert(
            key,
            PendingCheck {
                job: job.clone(),
                replay,
                download,
            },
        );
        Some(job)
    }

    fn take(&mut self, job: &Arc<CacheCheck>) -> Option<PendingCheck> {
        let pending = self.pending.get(&job.key)?;
        if !Arc::ptr_eq(&pending.job, job) {
            return None;
        }
        self.pending.remove(&job.key)
    }
}

#[derive(Default, Debug)]
pub struct Effects {
    pub seq: Option<u64>,
    pub file_path: Option<String>,
    pub file_stamp: Option<String>,
    pub error: Option<Error>,
    pub send: Vec<Message>,
    pub transfers: Vec<Transfer>,
    pub checks: Vec<Arc<CacheCheck>>,
}

impl Effects {
    fn result(result: Result<Self, Error>) -> Self {
        result.unwrap_or_else(|error| Self {
            error: Some(error),
            ..Self::default()
        })
    }
}

/// The disk worker cannot commit a book or grant access to a peer.
pub enum Local {
    Reply(Effects),
    CancelPending { seq: Option<u64>, target: u64 },
    Work(Job),
}

type Progress<'a> = dyn FnMut(u64, u64) -> io::Result<()> + 'a;
type Work = Box<dyn FnOnce(&mut Progress<'_>) -> Result<Prepared, Error> + Send>;

pub struct Job {
    pub seq: Option<u64>,
    pub op: &'static str,
    pub chat: String,
    pub sender: String,
    pub id: String,
    pub filename: String,
    pub total: Option<u64>,
    run: Work,
}

pub struct Prepared(Completion);

#[derive(Eq, PartialEq)]
pub enum NetworkResult {
    Imported(FileObject),
    Opened(String, Option<String>),
    Preview(Zeroizing<Vec<u8>>),
    Exported,
    CacheLost,
}

impl fmt::Debug for NetworkResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Imported(_) => "Imported(..)",
            Self::Opened(..) => "Opened(..)",
            Self::Preview(..) => "Preview(..)",
            Self::Exported => "Exported",
            Self::CacheLost => "CacheLost",
        })
    }
}

enum Completion {
    Imported(Share, String, PreparedImport),
    NetworkImport(PreparedImport, FileObject),
    NetworkOpen(NamedTempFile, Option<Stamp>),
    NetworkPreview(Zeroizing<Vec<u8>>),
    Export(Export),
    Exported,
    Opened(String, Option<String>),
    CacheLost(Key, u64, core::Failure),
    NetworkCacheLost,
}

// Only a paired incoming copy can provide evidence for a book transition.
enum CopySource {
    Incoming(Key, u64),
    Outgoing,
    Network,
}

impl CopySource {
    fn lost(self, error: io::Error) -> Result<Prepared, Error> {
        Ok(Prepared(match self {
            Self::Incoming(key, attempt) => Completion::CacheLost(key, attempt, failure(&error)?),
            Self::Outgoing => return Err(Error::Unavailable),
            Self::Network => {
                failure(&error)?;
                Completion::NetworkCacheLost
            }
        }))
    }
}

impl Prepared {
    /// After the owner accepts the result, publish any export on the
    /// blocking worker. Other results still need the coordinator.
    pub fn publish_export(self) -> Result<Self, Error> {
        let Completion::Export(export) = self.0 else {
            return Ok(self);
        };
        export.publish().map_err(export_error)?;
        Ok(Self(Completion::Exported))
    }

    /// Finish an accepted local job. Publishing an import in the same private
    /// store used for preparation grants no peer access to the bytes.
    pub fn finish_network(self, store: &BlobStore) -> Result<NetworkResult, Error> {
        Ok(match self.0 {
            Completion::NetworkImport(import, object) => {
                store.publish_import(import)?;
                NetworkResult::Imported(object)
            }
            Completion::NetworkOpen(mut file, stamp) => {
                let path = file.path().to_str().ok_or(Error::InvalidPath)?.to_owned();
                // Until acceptance, dropping even a queued result removes the copy.
                file.disable_cleanup(true);
                NetworkResult::Opened(path, stamp.map(|s| s.to_string()))
            }
            Completion::Opened(path, stamp) => NetworkResult::Opened(path, stamp),
            Completion::NetworkPreview(bytes) => NetworkResult::Preview(bytes),
            Completion::Export(export) => {
                export.publish().map_err(export_error)?;
                NetworkResult::Exported
            }
            Completion::Exported => NetworkResult::Exported,
            Completion::NetworkCacheLost => NetworkResult::CacheLost,
            Completion::Imported(..) | Completion::CacheLost(..) => {
                return Err(Error::InvalidCommand);
            }
        })
    }
}

impl Job {
    /// The network coordinator validates the key and display name before
    /// starting work. All filesystem access happens on the worker.
    pub fn network_offer(
        store: Arc<BlobStore>,
        seq: u64,
        (chat, sender, id): Key,
        path: PathBuf,
        limit: u64,
        review: Option<Review>,
    ) -> Result<Self, Error> {
        if review.as_ref().is_some_and(|r| r.recipient != chat) {
            return Err(Error::WrongPeer);
        }
        let expected = review.as_ref().map(|r| r.expected);
        let filename = offer_name(&path)?.to_owned();
        Ok(Self {
            seq: Some(seq),
            op: "offer",
            chat,
            sender,
            id,
            filename,
            total: expected.map(|blob| blob.size),
            run: Box::new(move |progress| {
                let (input, size) = import_source(&path, limit, review, progress)?;
                let (import, object) = store
                    .prepare_network_import(input, size, expected, &mut |n| progress(n, size))
                    .map_err(import_error)?;
                Ok(Prepared(Completion::NetworkImport(import, object)))
            }),
        })
    }

    pub fn network_open(
        store: Arc<BlobStore>,
        seq: u64,
        (chat, sender, id): Key,
        filename: String,
        content: FileObject,
    ) -> Self {
        Self {
            seq: Some(seq),
            op: "open",
            chat,
            sender,
            id,
            filename,
            total: Some(content.size),
            run: Box::new(move |progress| {
                let mut file = store.network_open_temp()?;
                if let Err(error) =
                    store.decrypt_network(&content, &mut file, &mut |n| progress(n, content.size))
                {
                    return CopySource::Network.lost(error);
                }
                let stamp = crate::blob::stamp(file.as_file())?;
                Ok(Prepared(Completion::NetworkOpen(file, stamp)))
            }),
        }
    }

    pub fn previewable(filename: &str, size: u64) -> bool {
        (1..=2 * 1024 * 1024).contains(&size)
            && filename.rsplit_once('.').is_some_and(|(_, ext)| {
                ["png", "jpg", "jpeg"]
                    .iter()
                    .any(|s| ext.eq_ignore_ascii_case(s))
            })
    }

    pub fn network_preview(
        store: Arc<BlobStore>,
        seq: u64,
        (chat, sender, id): Key,
        filename: String,
        content: FileObject,
    ) -> Result<Self, Error> {
        if !Self::previewable(&filename, content.size) {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            seq: Some(seq),
            op: "preview",
            chat,
            sender,
            id,
            filename,
            total: Some(content.size),
            run: Box::new(move |progress| {
                let mut bytes = Zeroizing::new(Vec::with_capacity(
                    content.size.try_into().map_err(|_| Error::TooLarge)?,
                ));
                if let Err(error) =
                    store.decrypt_network(&content, &mut *bytes, &mut |n| progress(n, content.size))
                {
                    return CopySource::Network.lost(error);
                }
                Ok(Prepared(Completion::NetworkPreview(bytes)))
            }),
        })
    }

    fn open(
        store: Arc<BlobStore>,
        seq: Option<u64>,
        (chat, sender, id): Key,
        filename: String,
        content: Blob,
        source: CopySource,
    ) -> Self {
        Self {
            seq,
            op: "open",
            chat,
            sender,
            id,
            filename,
            total: Some(content.size),
            run: Box::new(move |progress| {
                let (path, stamp) =
                    match store.verified_path(content, &mut |n| progress(n, content.size)) {
                        Ok(path) => path,
                        Err(error) => return source.lost(error),
                    };
                Ok(Prepared(Completion::Opened(
                    path.into_os_string()
                        .into_string()
                        .map_err(|_| Error::InvalidPath)?,
                    stamp.map(|s| s.to_string()),
                )))
            }),
        }
    }

    pub fn network_export(
        store: Arc<BlobStore>,
        seq: u64,
        (chat, sender, id): Key,
        filename: String,
        content: FileObject,
        path: PathBuf,
    ) -> Self {
        Self {
            seq: Some(seq),
            op: "export",
            chat,
            sender,
            id,
            filename,
            total: Some(content.size),
            run: Box::new(move |progress| {
                let mut export = Export::new(&path).map_err(export_error)?;
                let mut check = |n| progress(n, content.size);
                if let Err(error) = store.decrypt_network(&content, &mut export.file, &mut check) {
                    return CopySource::Network.lost(error);
                }
                export.file.as_file().sync_all()?;
                check(content.size)?;
                Ok(Prepared(Completion::Export(export)))
            }),
        }
    }

    fn export(
        store: Arc<BlobStore>,
        seq: Option<u64>,
        (chat, sender, id): Key,
        filename: String,
        content: Blob,
        path: PathBuf,
        source: CopySource,
    ) -> Self {
        Self {
            seq,
            op: "export",
            chat,
            sender,
            id,
            filename,
            total: Some(content.size),
            run: Box::new(move |progress| {
                let mut check = |n| progress(n, content.size);
                let error = match store.prepare_export(content, &path, &mut check) {
                    Ok(export) => return Ok(Prepared(Completion::Export(export))),
                    Err(error) => error,
                };
                // A missing destination directory isn't evidence that the
                // cached source disappeared.
                check(0)?;
                if let Err(error) = store.verified_path(content, &mut check) {
                    return source.lost(error);
                }
                Err(export_error(error))
            }),
        }
    }

    pub fn run(self) -> Result<Prepared, Error> {
        self.run_with(|_, _| true)
    }

    /// Report bytes copied or verified. False stops the worker, including
    /// error diagnosis; the owner must also discard any result already queued.
    pub fn run_with(self, mut progress: impl FnMut(u64, u64) -> bool) -> Result<Prepared, Error> {
        let mut cancelled = false;
        let mut bytes = 0;
        let mut check = |n, total| {
            bytes = bytes.max(n);
            cancelled = cancelled || !progress(bytes, total);
            if cancelled {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok(())
            }
        };
        // An unknown length must not look like a measured empty file.
        if let Some(total) = self.total {
            check(0, total).map_err(|_| Error::Cancelled)?;
        }
        let result = (self.run)(&mut check);
        if cancelled {
            return Err(Error::Cancelled);
        }
        result
    }
}

fn export_error(error: io::Error) -> Error {
    match error.kind() {
        ErrorKind::AlreadyExists => Error::DestinationExists,
        ErrorKind::InvalidData => Error::Unavailable,
        ErrorKind::NotFound | ErrorKind::InvalidInput => Error::InvalidPath,
        _ => Error::Storage,
    }
}

/// An already reviewed file must match both the recipient and the digest
/// selected at review. Only the local folder browser constructs these.
pub struct Review {
    pub recipient: String,
    pub expected: Blob,
    pub open: fn(&Path) -> io::Result<File>,
}

fn offer_name(path: &Path) -> Result<&str, Error> {
    path.file_name()
        .and_then(|s| s.to_str())
        .ok_or(Error::InvalidPath)
}

fn prepare_import(
    store: &BlobStore,
    path: &Path,
    limit: u64,
    review: Option<Review>,
    progress: &mut Progress<'_>,
) -> Result<PreparedImport, Error> {
    let expected = review.as_ref().map(|r| r.expected);
    let (input, total) = import_source(path, limit, review, progress)?;
    store
        .prepare_import(input, total, expected, &mut |n| progress(n, total))
        .map_err(import_error)
}

fn import_error(error: io::Error) -> Error {
    match error.kind() {
        ErrorKind::InvalidData => Error::FileChanged,
        _ => Error::Storage,
    }
}

fn import_source(
    path: &Path,
    limit: u64,
    review: Option<Review>,
    progress: &mut Progress<'_>,
) -> Result<(File, u64), Error> {
    // Even stat can block on a network mount. Never touch the user's path
    // from the chat loop, including on file_busy.
    let (total, measured) = match &review {
        Some(review) => (review.expected.size, None),
        None => {
            let meta = path.symlink_metadata().map_err(|_| Error::InvalidPath)?;
            if !meta.is_file() {
                return Err(Error::InvalidPath);
            }
            (meta.len(), Some(meta))
        }
    };
    let mut check = |n| progress(n, total);
    check(0)?;
    if total > limit {
        return Err(Error::TooLarge);
    }
    let input = if let Some(review) = review {
        (review.open)(path).map_err(|_| Error::InvalidPath)?
    } else {
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, open};
            // The entry could have become a symlink or FIFO since the
            // directory lookup. Check the opened handle too.
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            File::from(open(path, flags, Mode::empty()).map_err(|_| Error::InvalidPath)?)
        }
        #[cfg(not(unix))]
        File::open(path).map_err(|_| Error::InvalidPath)?
    };
    check(0)?;
    let meta = input.metadata()?;
    if !meta.is_file() {
        return Err(Error::InvalidPath);
    }
    // NOFOLLOW protects the leaf, not its parents. Even a regular file
    // of the same length may no longer be the one we measured. Reviewed
    // imports instead have a pinned opener and an expected digest.
    #[cfg(unix)]
    if measured
        .as_ref()
        .is_some_and(|old| Stamp::from(old) != Stamp::from(&meta))
    {
        return Err(Error::FileChanged);
    }
    #[cfg(not(unix))]
    let _ = measured;
    if meta.len() != total {
        return Err(Error::FileChanged);
    }
    Ok((input, total))
}

/// Accumulate transitions, including locally generated recorder results, before
/// committing. Neither callbacks nor the transport can inject arbitrary events.
struct Change {
    state: State,
    effects: Effects,
    budget: Option<Budget>,
}

impl Change {
    fn step(&mut self, key: &Key, event: Event<'_>) -> Result<(), Error> {
        let (state, effects) = self.state.step(key, event)?;
        self.state = state;
        if let Some(budget) = &mut self.budget {
            budget.check(self.state.get(key).ok_or(core::Error::UnknownOffer)?)?;
        }
        for effect in effects {
            let key = key.clone();
            self.effects.transfers.push(match effect {
                Effect::Fetch {
                    attempt,
                    source: Source::Sender | Source::Local,
                    blob: b,
                    offset,
                } => Transfer::Fetch {
                    key,
                    attempt,
                    blob: blob(b),
                    offset,
                },
                Effect::Fetch { .. } => return Err(Error::WrongPeer),
                Effect::Stop { attempt, discard } => Transfer::Stop {
                    blob: blob(self.get(&key)?.share.blob),
                    key,
                    attempt,
                    discard,
                },
                Effect::Publish { attempt, blob: b } => Transfer::Publish {
                    key,
                    attempt,
                    blob: blob(b),
                },
                // Handled by approval and closure in the same transaction.
                Effect::Retain { .. } | Effect::Release { .. } => continue,
            });
        }
        Ok(())
    }

    fn get(&self, key: &Key) -> Result<&Offer, Error> {
        self.state.get(key).ok_or(core::Error::UnknownOffer.into())
    }

    /// Admit the transfer and its lease in the same commit, including when
    /// a cache check discovers that a replacement is needed.
    fn start_save(&mut self, key: &Key, local: &str) -> Result<(), Error> {
        if let Some(budget) = &mut self.budget
            && let Err(reason) =
                budget.reserve(self.state.get(key).ok_or(core::Error::UnknownOffer)?)
        {
            return self.record(key, Report::LocalPolicy(reason));
        }
        self.step(key, Event::Download(local))
    }

    fn announce(&mut self, key: &Key) -> Result<(), Error> {
        let row = self.get(key)?;
        let file = Reference::of(&row.share);
        let copy = &row.copies[0];
        let approval = matches!(copy.retention, Retention::Saving(_) | Retention::Retained)
            .then_some(copy.lease);
        self.effects.send.push(Message::Offer {
            file: file.clone(),
            filename: row.filename.clone(),
            access: row.access,
        });
        if let Some(lease) = approval {
            self.effects.send.push(Message::Approve { file, lease });
        }
        Ok(())
    }

    /// A stored lease alone can never authorize a positive replay.
    fn receipt(&mut self, key: &Key) -> Result<(), Error> {
        let row = self.get(key)?;
        if row.download == Download::Cached && managed(row) {
            return Ok(());
        }
        self.send_receipt(key)
    }

    fn send_receipt(&mut self, key: &Key) -> Result<(), Error> {
        let row = self.get(key)?;
        let copy = &row.copies[0];
        let retention = copy.retention;
        if row.access == Access::Open && retention != Retention::Unrequested {
            if retention == Retention::Retained && row.download != Download::Cached {
                return Err(core::Error::InvalidSnapshot.into());
            }
            let file = Reference::of(&row.share);
            self.effects.send.push(Message::Retention {
                file,
                lease: copy.lease,
                retention,
                reason: copy.refusal,
            });
        }
        Ok(())
    }

    fn record(&mut self, key: &Key, report: Report) -> Result<(), Error> {
        let row = self.get(key)?;
        let share = row.share.clone();
        self.step(
            key,
            Event::Storage {
                by: &share.recipient,
                share: &share,
                lease: row.copies[0].lease,
                report,
            },
        )
    }
}

fn managed(row: &Offer) -> bool {
    matches!(
        row.sender_retention(),
        Some(Retention::Saving(_) | Retention::Retained)
    )
}

/// Each transaction changes only one direction. The local pair lock covers
/// both, including first creation. A checksum protects the exact core snapshot.
struct Book {
    path: PathBuf,
    state: State,
    uncertain: bool,
    budget: Option<Budget>,
}

impl Book {
    fn open(
        path: PathBuf,
        peer: Peer,
        sender: &str,
        recipient: &str,
        limit: u64,
    ) -> Result<Self, Error> {
        let mut state = match fs::read(&path) {
            Ok(bytes) => {
                let (hash, saved) = bytes
                    .split_at_checked(32)
                    .ok_or(core::Error::InvalidSnapshot)?;
                if hash != blake3::hash(saved).as_bytes() {
                    return Err(core::Error::InvalidSnapshot.into());
                }
                State::restore(peer, &[recipient], saved)?
            }
            Err(e) if e.kind() == ErrorKind::NotFound => State::new(peer, &[recipient])?,
            Err(e) => return Err(e.into()),
        };
        if state
            .offers()
            .any(|r| r.share.sender != sender || r.share.recipient != recipient)
        {
            return Err(core::Error::InvalidSnapshot.into());
        }
        state.restrict(|r| {
            r.share.blob.size <= limit
                && matches!(r.copies.as_slice(), [copy] if copy.recorder == recipient)
        });
        Ok(Self {
            path,
            state,
            uncertain: false,
            budget: None,
        })
    }

    fn change(&self) -> Result<Change, Error> {
        if self.uncertain {
            return Err(Error::Reopen);
        }
        Ok(Change {
            state: self.state.clone(),
            effects: Effects::default(),
            budget: self.budget.clone(),
        })
    }

    fn commit(&mut self, change: Change) -> Result<Effects, Error> {
        if self.state != change.state {
            let bytes = change.state.save()?;
            if bytes != self.state.save()? {
                let dir = self.path.parent().ok_or(Error::InvalidPath)?;
                let mut tmp = NamedTempFile::new_in(dir)?;
                tmp.write_all(blake3::hash(&bytes).as_bytes())?;
                tmp.write_all(&bytes)?;
                tmp.as_file().sync_all()?;
                tmp.persist(&self.path).map_err(|_| Error::Storage)?;
                #[cfg(unix)]
                {
                    self.uncertain = true;
                    File::open(dir)
                        .and_then(|d| d.sync_all())
                        .map_err(|_| Error::Reopen)?;
                    self.uncertain = false;
                }
            }
            self.state = change.state;
        }
        self.budget = change.budget;
        Ok(change.effects)
    }
}

pub struct Coordinator {
    local: String,
    remote: String,
    store: Arc<BlobStore>,
    policy: Policy,
    incoming: Book,
    outgoing: Book,
    pending: BTreeSet<Key>,
    checks: CacheChecks,
    // Workers deliver terminal results once. If the metadata write failed,
    // retry the result on explicit request, without publishing it prematurely.
    deferred: BTreeMap<Key, (u64, Event<'static>)>,
    // The worker has stopped, but a transient read or lock failure kept
    // us from measuring its final charge. Never infer this from progress.
    unsettled: BTreeMap<Key, u64>,
    online: bool,
    _lock: File,
}

impl Coordinator {
    /// `dir` is the existing profile directory. Supply the same endpoint IDs
    /// used to construct the configured `peer`, in local, remote order.
    pub fn open(
        dir: &Path,
        peer: Peer,
        local: &str,
        remote: &str,
        store: Arc<BlobStore>,
        policy: Policy,
    ) -> Result<Self, Error> {
        let policy = Policy {
            max_bytes: policy.max_bytes.min(core::MAX_BYTES),
            ..policy
        };
        let dir = std::path::absolute(dir)?;
        let pair = serde_json::to_vec(&(local, remote)).map_err(|_| Error::WrongPeer)?;
        let path = |suffix: &str| dir.join(format!("files-{}.{suffix}", blake3::hash(&pair)));
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path("lock"))?;
        lock.try_lock().map_err(|_| Error::Storage)?;
        let mut incoming = Book::open(path("in"), peer.clone(), remote, local, policy.max_bytes)?;
        let mut outgoing = Book::open(path("out"), peer, local, remote, policy.max_bytes)?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        outgoing
            .state
            .restrict(|r| policy.trust_recorder || !managed(r));
        let mut pending = BTreeSet::new();
        let mut recovery = incoming.change()?;
        for row in incoming.state.offers() {
            if row.sender_retention() == Some(Retention::Retained)
                && row.download != Download::Cached
            {
                return Err(core::Error::InvalidSnapshot.into());
            }
            let key = row.share.key();
            // Stop recorder work before stage reconciliation can restart it.
            // A completed download remains available for ordinary local use.
            if !policy.recorder && managed(row) {
                if row.sender_retention() == Some(Retention::Retained) {
                    // Even older senders honor revocation after verification;
                    // a refusal only applies to a pending save.
                    recovery.record(&key, Report::Revoked)?;
                } else {
                    recovery.step(&key, Event::Cancel(local))?;
                    recovery.record(&key, Report::LocalPolicy(PolicyRefusal::Disabled))?;
                }
            }
        }
        incoming.commit(recovery)?;
        for row in incoming.state.offers() {
            if matches!(
                row.download,
                Download::Waiting | Download::Failed(core::Failure::Disk)
            ) && (row.bytes > 0 || row.share.blob.size == 0)
            {
                pending.insert(row.share.key());
            }
        }
        Ok(Self {
            local: local.into(),
            remote: remote.into(),
            checks: CacheChecks {
                store: store.clone(),
                pending: BTreeMap::new(),
                verified: HashMap::new(),
                last: BTreeMap::new(),
            },
            store,
            policy,
            incoming,
            outgoing,
            pending,
            deferred: BTreeMap::new(),
            unsettled: BTreeMap::new(),
            online: false,
            _lock: lock,
        })
    }

    /// Before accepting traffic, inspect each private stage. The saved count
    /// is an upper bound, never permission to skip bytes missing from disk.
    pub fn pending_stages(&self) -> Vec<(Key, Blob, u64)> {
        self.pending
            .iter()
            .filter_map(|key| {
                let row = self.incoming.state.get(key)?;
                Some((key.clone(), blob(row.share.blob), row.bytes))
            })
            .collect()
    }

    /// Sweep the pair's private store and reconcile all visible stages before
    /// connecting. A busy or unreadable stage fails only its own download.
    pub fn recover_stages(&mut self) -> Result<Vec<Transfer>, Error> {
        self.recover(None)
    }

    /// Dedicated service startup. Reconcile the locked store and reserve
    /// space for unfinished work before releasing any effects to workers.
    pub fn recover_recorder(&mut self, bytes: u64) -> Result<Vec<Transfer>, Error> {
        if (self.policy.recorder && bytes > core::MAX_BYTES)
            || self.incoming.state.stored_offer_count() > recorder::MAX_OFFERS
        {
            return Err(Error::TooLarge);
        }
        if self
            .outgoing
            .state
            .offers()
            .any(|r| r.access == Access::Open)
        {
            return Err(Error::NotTrusted);
        }
        self.recover(Some(bytes))
    }

    fn recover(&mut self, limit: Option<u64>) -> Result<Vec<Transfer>, Error> {
        if (limit.is_some() && self.online) || self.incoming.budget.is_some() {
            return Err(core::Error::InvalidStage.into());
        }
        let mut change = self.incoming.change()?;
        self.store
            .sweep_stages(change.state.stages().map(|(key, b)| (key, blob(b))))?;
        for (key, blob, committed) in self.pending_stages() {
            // Reconciliation of a full checkpoint (including an empty
            // file) can start a worker. Don't restart a failed lease.
            let row = change.get(&key)?;
            if limit.is_some()
                && !managed(row)
                && (blob.size == 0 || matches!(row.download, Download::Failed(_)))
            {
                continue;
            }
            let event = match Staged::recovery_offset(
                &self.store,
                blob,
                self.policy.max_bytes,
                &key,
                committed,
            ) {
                Ok(offset) => Event::Reconcile(offset),
                Err(_) => Event::LocalLoss(core::Failure::Disk),
            };
            change.step(&key, event)?;
            if limit.is_some()
                && matches!(change.get(&key)?.download, Download::Failed(_))
                && matches!(
                    change.get(&key)?.sender_retention(),
                    Some(Retention::Saving(_))
                )
            {
                change.record(&key, Report::Expired)?;
            }
        }
        if let Some(limit) = limit {
            let payloads = self.store.payloads()?;
            for row in self.incoming.state.offers() {
                if matches!(row.sender_retention(), Some(Retention::Saving(_)))
                    && matches!(row.download, Download::Failed(_))
                    && !self.pending.contains(&row.share.key())
                {
                    // A failed post-install check can leave the digest on
                    // disk but no checkpoint. Don't count it as a stage or
                    // require a second copy to reopen the recorder.
                    let key = row.share.key();
                    if payloads.contains_key(&blob(row.share.blob).id.to_string()) {
                        change.record(&key, Report::Expired)?;
                    } else {
                        change.step(&key, Event::Download(&self.local))?;
                    }
                }
            }
            change.budget = Some(Budget::restore(&payloads, &change.state, limit)?);
        }
        let effects = self.incoming.commit(change)?;
        self.pending.clear();
        Ok(effects.transfers)
    }

    /// Schedule even ordinary and closed caches on startup and reconnect.
    /// The driver can accept traffic immediately, without waiting for reads.
    pub fn check_caches(&mut self) -> Vec<Arc<CacheCheck>> {
        self.incoming
            .state
            .offers()
            .filter(|row| {
                row.download == Download::Cached
                    || (self.online
                        && row.download == Download::Publishing
                        && matches!(self.deferred.get(&row.share.key()),
                    Some((attempt, Event::Published(_))) if *attempt == row.attempt))
            })
            .filter_map(|row| {
                let reason = if self.online {
                    CheckFor::Replay
                } else {
                    CheckFor::Validate
                };
                self.checks.request(row, reason)
            })
            .collect()
    }

    /// Supply a verified, resumable prefix length, zero for a missing stage.
    /// A full stage emits Fetch at EOF for a local remeasurement, even offline.
    pub fn reconcile(&mut self, key: &Key, stable_bytes: u64) -> Effects {
        if !self.pending.contains(key) {
            return Effects::result(Err(core::Error::InvalidStage.into()));
        }
        let effects = Effects::result(self.incoming.change().and_then(|mut change| {
            change.step(key, Event::Reconcile(stable_bytes))?;
            self.incoming.commit(change)
        }));
        if effects.error.is_none() {
            self.pending.remove(key);
        }
        effects
    }

    /// Re-evaluate this allowlist for each authenticated GET. The transport
    /// verifies the selected blob before releasing any bytes.
    pub fn authorized(&self, authenticated: &str) -> Vec<Blob> {
        if authenticated != self.remote || self.outgoing.uncertain {
            return vec![];
        }
        self.outgoing
            .state
            .offers()
            .filter(|r| r.access == Access::Open)
            .map(|r| blob(r.share.blob))
            .collect()
    }

    /// The committed outbox is also the recovery log for attachment posts.
    /// Closed offers keep their place in chat history.
    pub fn attachments(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.outgoing.state.offers().map(|offer| {
            (
                offer.share.chat.as_str(),
                offer.share.id.as_str(),
                offer.filename.as_str(),
            )
        })
    }

    pub fn connected(&mut self) -> Effects {
        Effects::result(self.connection(true))
    }

    pub fn disconnected(&mut self) -> Effects {
        Effects::result(self.connection(false))
    }

    fn connection(&mut self, online: bool) -> Result<Effects, Error> {
        if !self.pending.is_empty() {
            return Err(core::Error::InvalidStage.into());
        }
        if online && !self.online && !self.incoming.uncertain {
            // Recheck only acknowledged stops, once on reconnection. A
            // failed recheck keeps its charge and cannot block other work.
            for (key, attempt) in std::mem::take(&mut self.unsettled) {
                let _ = self.stage_closed(&key, attempt);
            }
        }
        let mut change = self.incoming.change()?;
        if online {
            let mut replay = self.outgoing.change()?;
            for row in self.outgoing.state.offers() {
                replay.announce(&row.share.key())?;
            }
            change.effects.send = replay.effects.send;
        }
        for row in self.incoming.state.offers() {
            let key = row.share.key();
            change.step(&key, Event::Reachable(Source::Sender, online))?;
            if online {
                change.receipt(&key)?;
            }
        }
        // Going offline only forgets reachability and pauses network reads.
        // Restore already turns Fetching into Waiting. Don't make stopping
        // the worker (or starting a fresh attempt later) depend on a write.
        if !online
            && change
                .effects
                .transfers
                .iter()
                .all(|t| matches!(t, Transfer::Stop { discard: false, .. }))
        {
            self.incoming.state = change.state;
            self.incoming.budget = change.budget;
            self.online = false;
            return Ok(change.effects);
        }
        let mut effects = self.incoming.commit(change)?;
        self.online = online;
        if online {
            effects.checks = self.check_caches();
        }
        Ok(effects)
    }

    pub fn line(&mut self, line: &[u8]) -> Option<Effects> {
        match self.begin(line)? {
            Local::Reply(reply) => Some(reply),
            Local::CancelPending { seq, .. } => Some(Effects {
                seq,
                error: Some(Error::StalePending),
                ..Default::default()
            }),
            Local::Work(job) => Some(self.complete(job.seq, job.run())),
        }
    }

    pub fn begin(&mut self, line: &[u8]) -> Option<Local> {
        let mut value: Value = serde_json::from_slice(line).ok()?;
        if value["op"] != "file" {
            return None;
        }
        let seq = value["seq"].as_u64();
        if self.incoming.budget.is_some() {
            return Some(Self::reply(seq, Err(Error::NotTrusted)));
        }
        let action = if seq.is_none() && !value["seq"].is_null() {
            Err(Error::InvalidCommand)
        } else {
            parse_action(value["action"].take(), &self.local, &self.remote)
        };
        Some(match action {
            Ok(Action::CancelPending { seq: target }) => Local::CancelPending { seq, target },
            Ok(Action::Offer { chat, id, path }) => self.prepare_offer(seq, chat, id, path, None),
            Ok(Action::Open { chat, id, sender }) => {
                let outgoing = sender == self.local;
                let key = (chat, sender, id);
                let book = if outgoing {
                    &self.outgoing
                } else {
                    &self.incoming
                };
                let Some(row) = book.state.get(&key) else {
                    return Some(Self::reply(seq, Err(core::Error::UnknownOffer.into())));
                };
                if !outgoing && row.download != Download::Cached {
                    return Some(Self::reply(seq, Err(Error::Unavailable)));
                }
                let source = if outgoing {
                    CopySource::Outgoing
                } else {
                    CopySource::Incoming(key.clone(), row.attempt)
                };
                Local::Work(Job::open(
                    self.store.clone(),
                    seq,
                    key,
                    row.filename.clone(),
                    blob(row.share.blob),
                    source,
                ))
            }
            Ok(Action::Export { chat, id, path }) => {
                let key = (chat, self.remote.clone(), id);
                let Some(row) = self.incoming.state.get(&key) else {
                    return Some(Self::reply(seq, Err(core::Error::UnknownOffer.into())));
                };
                if row.download != Download::Cached {
                    return Some(Self::reply(seq, Err(Error::Unavailable)));
                }
                Local::Work(Job::export(
                    self.store.clone(),
                    seq,
                    key.clone(),
                    row.filename.clone(),
                    blob(row.share.blob),
                    path,
                    CopySource::Incoming(key, row.attempt),
                ))
            }
            other => Self::reply(seq, other.and_then(|action| self.command(action))),
        })
    }

    fn reply(seq: Option<u64>, result: Result<Effects, Error>) -> Local {
        let mut reply = Effects::result(result);
        reply.seq = seq;
        Local::Reply(reply)
    }

    pub fn prepare_offer(
        &self,
        seq: Option<u64>,
        chat: String,
        id: String,
        path: PathBuf,
        review: Option<Review>,
    ) -> Local {
        if self.incoming.budget.is_some() {
            return Self::reply(seq, Err(Error::NotTrusted));
        }
        if id.len() > 1024 || id.contains(char::is_control) {
            return Self::reply(seq, Err(core::Error::InvalidOffer.into()));
        }
        if review.as_ref().is_some_and(|r| r.recipient != self.remote) {
            return Self::reply(seq, Err(Error::WrongPeer));
        }
        if self.outgoing.uncertain {
            return Self::reply(seq, Err(Error::Reopen));
        }
        let name = match offer_name(&path) {
            Ok(name) => name,
            Err(error) => return Self::reply(seq, Err(error)),
        };
        // Use the core's full display-name and audience rules before touching
        // the path. For a repeat, defer the content comparison until measured.
        let mut share = Share {
            chat: chat.clone(),
            id: id.clone(),
            sender: self.local.clone(),
            recipient: self.remote.clone(),
            blob: core::Blob {
                id: [0; 32],
                size: 0,
            },
        };
        let expected = review.as_ref().map(|r| r.expected);
        if let Some(blob) = expected {
            share.blob = identity(blob);
        } else if let Some(row) = self.outgoing.state.get(&share.key()) {
            share.blob = row.share.blob;
        }
        if let Err(e) = self.outgoing.state.offer(&self.local, share.clone(), name) {
            return Self::reply(seq, Err(e.into()));
        }
        let limit = self.policy.max_bytes;
        if expected.is_some_and(|blob| blob.size > limit) {
            return Self::reply(seq, Err(Error::TooLarge));
        }
        let name = name.to_owned();
        let store = self.store.clone();
        Local::Work(Job {
            seq,
            op: "offer",
            chat,
            sender: self.local.clone(),
            id,
            filename: name.clone(),
            total: expected.map(|b| b.size),
            run: Box::new(move |progress| {
                let import = prepare_import(&store, &path, limit, review, progress)?;
                share.blob = identity(import.blob);
                Ok(Prepared(Completion::Imported(share, name, import)))
            }),
        })
    }

    pub fn complete(&mut self, seq: Option<u64>, result: Result<Prepared, Error>) -> Effects {
        // A worker can have prepared an import before service startup.
        if self.incoming.budget.is_some() {
            return Effects {
                seq,
                error: Some(Error::NotTrusted),
                ..Default::default()
            };
        }
        let mut reply = Effects::result(result.and_then(|Prepared(done)| match done {
            Completion::Opened(path, stamp) => Ok(Effects {
                file_path: Some(path),
                file_stamp: stamp,
                ..Default::default()
            }),
            Completion::Export(export) => {
                export.publish().map_err(export_error)?;
                Ok(Effects::default())
            }
            Completion::Exported => Ok(Effects::default()),
            Completion::CacheLost(key, attempt, failure) => {
                let mut change = self.incoming.change()?;
                let row = change.get(&key)?;
                let current = row.attempt == attempt && row.download == Download::Cached;
                if current {
                    change.step(&key, Event::LocalLoss(failure))?;
                    change.receipt(&key)?;
                }
                change.effects.error = Some(Error::Unavailable);
                let effects = self.incoming.commit(change)?;
                if current {
                    self.checks.last.insert(key, (attempt, "lost"));
                }
                Ok(effects)
            }
            Completion::Imported(share, name, import) => {
                let key = share.key();
                let mut change = self.outgoing.change()?;
                change.state = change.state.offer(&self.local, share, &name)?;
                self.store.publish_import(import)?;
                change.announce(&key)?;
                self.outgoing.commit(change)
            }
            Completion::NetworkImport(..)
            | Completion::NetworkOpen(..)
            | Completion::NetworkPreview(..)
            | Completion::NetworkCacheLost => Err(Error::InvalidCommand),
        }));
        reply.seq = seq;
        reply
    }

    fn command(&mut self, action: Action) -> Result<Effects, Error> {
        use Action::*;
        let incoming = matches!(action, Download { .. } | Verify { .. } | Cancel { .. });
        let mut change = if incoming {
            self.incoming.change()?
        } else {
            self.outgoing.change()?
        };
        let key = match action {
            Export { .. } | Offer { .. } | Open { .. } | CancelPending { .. } => {
                unreachable!("handled by begin")
            }
            Approve { chat, id } => {
                if !self.policy.trust_recorder {
                    return Err(Error::NotTrusted);
                }
                let key = (chat, self.local.clone(), id);
                change.step(
                    &key,
                    Event::Approve {
                        by: &self.local,
                        recorder: &self.remote,
                        lease: change.get(&key)?.copies[0].approval_lease()?,
                    },
                )?;
                key
            }
            Revoke { ref chat, ref id } | Expire { ref chat, ref id } => {
                let key = (chat.clone(), self.local.clone(), id.clone());
                change.step(
                    &key,
                    if matches!(action, Expire { .. }) {
                        Event::Expire
                    } else {
                        Event::Revoke(&self.local)
                    },
                )?;
                key
            }
            Verify { chat, id } => {
                let row = change.get(&(chat, self.remote.clone(), id))?;
                if row.download != core::Download::Cached {
                    return Err(Error::Unavailable);
                }
                let mut effects = Effects::default();
                effects
                    .checks
                    .extend(self.checks.request(row, CheckFor::Verify));
                return Ok(effects);
            }
            Download { ref chat, ref id } | Cancel { ref chat, ref id } => {
                let key = (chat.clone(), self.remote.clone(), id.clone());
                if self.pending.contains(&key) {
                    return Err(core::Error::InvalidStage.into());
                }
                if matches!(action, Download { .. }) {
                    let row = change.get(&key)?;
                    if let Some(event) = self.deferred_result(row) {
                        return self.callback(&key, row.attempt, event.clone());
                    }
                    if row.download == core::Download::Cached {
                        let mut effects = Effects::default();
                        effects
                            .checks
                            .extend(self.checks.request(row, CheckFor::Download));
                        return Ok(effects);
                    }
                    change.step(&key, Event::Download(&self.local))?;
                } else {
                    change.step(&key, Event::Cancel(&self.local))?;
                    if matches!(
                        change.get(&key)?.sender_retention(),
                        Some(Retention::Saving(_))
                    ) {
                        change.record(&key, Report::RefusedFor(Refusal::Cancelled))?;
                        change.receipt(&key)?;
                    }
                }
                let effects = self.incoming.commit(change)?;
                if matches!(action, Cancel { .. }) {
                    if self
                        .incoming
                        .state
                        .get(&key)
                        .is_some_and(|r| r.download == core::Download::Cached)
                    {
                        if let Some(check) = self.checks.pending.get_mut(&key) {
                            check.download = false;
                        }
                    } else {
                        self.checks.pending.remove(&key);
                    }
                }
                return Ok(effects);
            }
        };
        change.announce(&key)?;
        self.outgoing.commit(change)
    }

    pub fn receive(&mut self, authenticated: &str, message: Message) -> Effects {
        if authenticated != self.remote {
            return Effects::result(Err(Error::WrongPeer));
        }
        if !self.pending.is_empty() {
            return Effects::result(Err(core::Error::InvalidStage.into()));
        }
        Effects::result(self.remote_message(message))
    }

    fn remote_message(&mut self, message: Message) -> Result<Effects, Error> {
        let mut change = self.incoming.change()?;
        match message {
            Message::Offer {
                file,
                filename,
                access,
            } => {
                if file.id.len() > 1024 || file.id.contains(char::is_control) {
                    return Err(core::Error::InvalidOffer.into());
                }
                if file.size > self.policy.max_bytes {
                    return Err(Error::TooLarge);
                }
                let share = file.share(&self.remote, &self.local);
                let key = share.key();
                let fresh = change.state.get(&key).is_none();
                if fresh
                    && change.budget.is_some()
                    && change.state.stored_offer_count() >= recorder::MAX_OFFERS
                {
                    return Err(Error::TooLarge);
                }
                change.state = change.state.offer(&self.remote, share, &filename)?;
                match access {
                    Access::Open if fresh => {
                        change.step(&key, Event::Reachable(Source::Sender, self.online))?
                    }
                    Access::Open => {}
                    Access::Revoked => change.step(&key, Event::Revoke(&self.remote))?,
                    Access::Expired => change.step(&key, Event::Expire)?,
                }
            }
            Message::Approve { file, lease } => {
                let share = file.share(&self.remote, &self.local);
                let key = share.key();
                let row = change.get(&key)?;
                if row.share != share {
                    return Err(core::Error::WrongEvidence.into());
                }
                let before = row.sender_retention();
                change.step(
                    &key,
                    Event::Approve {
                        by: &self.remote,
                        recorder: &self.local,
                        lease,
                    },
                )?;
                let row = change.get(&key)?;
                if before != row.sender_retention()
                    && matches!(row.sender_retention(), Some(Retention::Saving(_)))
                {
                    if !self.policy.recorder {
                        change.record(&key, Report::LocalPolicy(PolicyRefusal::Disabled))?;
                    } else if !row.can_request_sender() {
                        change.record(&key, Report::RefusedFor(Refusal::SourceDenied))?;
                    } else if row.download != Download::Cached {
                        change.start_save(&key, &self.local)?;
                    }
                }
                change.receipt(&key)?;
                let mut effects = self.incoming.commit(change)?;
                let row = self
                    .incoming
                    .state
                    .get(&key)
                    .ok_or(core::Error::UnknownOffer)?;
                if managed(row) {
                    // A successful renewal now owns the whole reservation,
                    // even if offline and still using the old attempt ID.
                    self.unsettled.remove(&key);
                }
                if row.download == Download::Cached && managed(row) {
                    effects
                        .checks
                        .extend(self.checks.request(row, CheckFor::Replay));
                }
                return Ok(effects);
            }
            Message::Retention {
                file,
                lease,
                retention,
                reason,
            } => {
                if !self.policy.trust_recorder {
                    return Err(Error::NotTrusted);
                }
                if reason.is_some() && retention != Retention::Refused {
                    return Err(Error::InvalidMessage);
                }
                let mut outgoing = self.outgoing.change()?;
                let share = file.share(&self.local, &self.remote);
                let report = match retention {
                    Retention::Saving(n) => Report::Progress(n),
                    Retention::Retained => Report::VerifiedRetention,
                    Retention::Refused => reason.map_or(Report::Refused, Report::RefusedFor),
                    Retention::Revoked => Report::Revoked,
                    Retention::Expired => Report::Expired,
                    Retention::Unrequested => return Err(Error::InvalidMessage),
                };
                outgoing.step(
                    &share.key(),
                    Event::Storage {
                        by: &self.remote,
                        share: &share,
                        lease,
                        report,
                    },
                )?;
                return self.outgoing.commit(outgoing);
            }
        }
        self.incoming.commit(change)
    }

    pub fn progress(&mut self, key: &Key, attempt: u64, bytes: u64) -> Effects {
        Effects::result(self.callback(key, attempt, Event::Progress { attempt, bytes }))
    }

    pub fn measured(&mut self, key: &Key, attempt: u64, actual: Blob) -> Effects {
        Effects::result(self.callback(
            key,
            attempt,
            Event::Measured {
                attempt,
                actual: identity(actual),
            },
        ))
    }

    pub fn published(&mut self, key: &Key, attempt: u64) -> Effects {
        Effects::result(self.callback(key, attempt, Event::Published(attempt)))
    }

    /// Only a matching, completed check may finish publication, promote a
    /// cached copy, or replay a retained lease. Re-read policy and consent:
    /// a cancellation, closure or local read failure can overtake the worker.
    pub fn checked(&mut self, checked: Checked) -> Effects {
        Effects::result(self.finish_check(checked))
    }

    fn finish_check(&mut self, Checked { job, result }: Checked) -> Result<Effects, Error> {
        let key = &job.key;
        let Some(pending) = self.checks.take(&job) else {
            return Ok(Effects::default());
        };
        let mut change = self.incoming.change()?;
        let row = change.get(key)?;
        if row.attempt != job.attempt
            || !matches!(row.download, Download::Publishing | Download::Cached)
        {
            return Ok(Effects::default());
        }
        let publishing = row.download == Download::Publishing;
        let saving = matches!(row.sender_retention(), Some(Retention::Saving(_)));
        let retained = row.sender_retention() == Some(Retention::Retained);
        let loss = match result {
            Ok(stamp) => {
                if let Some(stamp) = stamp {
                    self.checks.verified.insert(job.blob, stamp);
                }
                None
            }
            Err(error) => {
                self.checks.verified.remove(&job.blob);
                match failure(&error) {
                    Ok(loss) => Some(loss),
                    Err(e) => {
                        // No evidence of loss. Retry publication like a failed
                        // metadata commit. A cache can be rechecked on demand.
                        self.checks
                            .last
                            .insert(key.clone(), (job.attempt, "unverifiable"));
                        if publishing {
                            self.deferred
                                .insert(key.clone(), (job.attempt, Event::Published(job.attempt)));
                        }
                        return Err(e);
                    }
                }
            }
        };
        if publishing {
            if let Some(budget) = &mut change.budget {
                // The worker consumed the stage. A failed check can race
                // another installation, so account from the current name.
                let installed = if loss.is_some() {
                    self.store
                        .installed_len(job.blob.id)
                        .unwrap_or(job.blob.size)
                } else {
                    job.blob.size
                };
                budget.settle(key, job.blob.id, 0, installed)?;
            }
            change.step(key, Event::Published(job.attempt))?;
        }
        if let Some(failure) = loss {
            change.step(key, Event::LocalLoss(failure))?;
            if publishing {
                // The stage has already been consumed. End this lease now;
                // only a new approval can buy another stage. Transient
                // verification errors above keep the original checkpoint.
                if saving && change.budget.is_some() {
                    change.record(key, Report::Expired)?;
                    change.receipt(key)?;
                }
                change.effects.error = Some(Error::Unavailable);
            } else {
                // A newly approved save or explicit download can replace a
                // bad cache. Replaying a retained lease alone never can.
                let manual = pending.download && change.budget.is_none();
                if (manual || saving) && change.get(key)?.can_request_sender() {
                    change.start_save(key, &self.local)?;
                }
                if retained || saving {
                    change.receipt(key)?;
                }
            }
        } else if self.policy.recorder && change.get(key)?.access == Access::Open {
            if saving {
                change.record(key, Report::VerifiedRetention)?;
            }
            if saving || (pending.replay && retained) {
                change.send_receipt(key)?;
            }
        }
        let effects = if publishing {
            self.commit_callback(key, job.attempt, Event::Published(job.attempt), change)
        } else {
            self.incoming.commit(change)
        }?;
        let status = if loss.is_some() { "lost" } else { "verified" };
        self.checks.last.insert(key.clone(), (job.attempt, status));
        Ok(effects)
    }

    /// The reader lost its local stage, not access to the sender.
    pub fn stage_failed(&mut self, key: &Key, attempt: u64) -> Effects {
        Effects::result(self.callback(key, attempt, Event::LocalLoss(core::Failure::Disk)))
    }

    /// Worker acknowledgment, after closing a failed or denied reader or
    /// finishing a discard. A newer lease can reuse the same attempt number
    /// while offline, so matching the attempt alone is insufficient.
    pub fn stage_closed(&mut self, key: &Key, attempt: u64) -> Result<(), Error> {
        let Some(budget) = &mut self.incoming.budget else {
            return Ok(());
        };
        if self.incoming.uncertain {
            return Err(Error::Reopen);
        }
        if let Some(row) = self.incoming.state.get(key) {
            if row.attempt != attempt {
                return Ok(());
            }
            if !managed(row)
                && let Err(error) = budget.closed(row, &self.store)
            {
                self.unsettled.insert(key.clone(), attempt);
                return Err(error);
            }
            self.unsettled.remove(key);
        }
        Ok(())
    }

    /// Count committed decisions even in chat-only service mode.
    pub fn recorder_policy_refusals(&self) -> Option<Value> {
        self.incoming.budget.as_ref()?;
        let (mut disabled, mut capacity, mut publishing, mut unspecified) = (0, 0, 0, 0);
        for row in self.incoming.state.offers() {
            let copy = &row.copies[0];
            if row.access == Access::Open && copy.refusal == Some(Refusal::Policy) {
                match copy.policy_refusal() {
                    Some(PolicyRefusal::Disabled) => disabled += 1,
                    Some(PolicyRefusal::Capacity) => capacity += 1,
                    Some(PolicyRefusal::Publishing) => publishing += 1,
                    None => unspecified += 1,
                }
            }
        }
        Some(json!({
            "disabled": disabled, "capacity": capacity,
            "publishing": publishing, "unspecified": unspecified,
        }))
    }

    /// Aggregate operator facts only; never sent to the remote peer.
    pub fn recorder_quota(&self) -> Option<Value> {
        let budget = self.incoming.budget.as_ref()?;
        self.policy.recorder.then(|| {
            json!({
                "limit": budget.limit,
                "charged": budget.limit - budget.remaining,
                "remaining": budget.remaining,
                "unsettled": self.unsettled.len(),
            })
        })
    }

    pub fn failed(&mut self, key: &Key, attempt: u64, kind: ErrorKind) -> Effects {
        let denied = kind == ErrorKind::PermissionDenied
            && self
                .incoming
                .state
                .get(key)
                .is_some_and(|r| matches!(r.download, Download::Fetching(Source::Sender)));
        Effects::result(self.callback(
            key,
            attempt,
            if denied {
                Event::Denied(attempt)
            } else {
                Event::Failed(attempt)
            },
        ))
    }

    fn deferred_result(&self, row: &Offer) -> Option<&Event<'static>> {
        if !matches!(row.download, Download::Fetching(_) | Download::Publishing) {
            return None;
        }
        let (attempt, event) = self.deferred.get(&row.share.key())?;
        (*attempt == row.attempt).then_some(event)
    }

    fn callback(
        &mut self,
        key: &Key,
        attempt: u64,
        event: Event<'static>,
    ) -> Result<Effects, Error> {
        let mut change = self.incoming.change()?;
        let row = change.get(key)?;
        let current = match row.download {
            Download::Fetching(_) => !matches!(event, Event::Published(_)),
            Download::Publishing => matches!(event, Event::Published(_) | Event::Failed(_)),
            _ => false,
        };
        if !current || row.attempt != attempt || self.pending.contains(key) {
            return Ok(Effects::default());
        }
        if matches!(event, Event::Published(_)) {
            // This includes retrying a deferred metadata commit. The bytes
            // may have changed since that commit failed; never reuse proof.
            let mut effects = Effects::default();
            effects
                .checks
                .extend(self.checks.request(row, CheckFor::Validate));
            return Ok(effects);
        }
        let saving = matches!(row.sender_retention(), Some(Retention::Saving(_)));
        let previous = row.bytes;
        change.step(key, event.clone())?;
        let report = match event {
            Event::Progress { bytes, .. } if bytes > previous => Some(Report::Progress(bytes)),
            Event::Denied(_) => Some(Report::RefusedFor(Refusal::SourceDenied)),
            // No interactive retry in service mode. A terminal disk or
            // integrity failure ends the lease; a route failure only waits.
            _ if change.budget.is_some()
                && matches!(change.get(key)?.download, Download::Failed(_)) =>
            {
                Some(Report::Expired)
            }
            _ => None,
        };
        if saving && let Some(report) = report {
            change.record(key, report)?;
            change.receipt(key)?;
        }
        self.commit_callback(key, attempt, event, change)
    }

    fn commit_callback(
        &mut self,
        key: &Key,
        attempt: u64,
        event: Event<'static>,
        change: Change,
    ) -> Result<Effects, Error> {
        let result = self.incoming.commit(change);
        if !matches!(event, Event::Progress { .. }) {
            if matches!(result, Err(Error::Storage)) {
                self.deferred.insert(key.clone(), (attempt, event));
            } else if result.is_ok() {
                self.deferred.remove(key);
            }
        }
        result
    }

    pub fn view(&self) -> Value {
        let rows = self
            .outgoing
            .state
            .offers()
            .chain(self.incoming.state.offers());
        Value::Array(
            rows.map(|row| {
                let sending = row.share.sender == self.local;
                let key = row.share.key();
                let checking = !sending
                    && self.checks.pending.get(&key).is_some_and(|c| {
                        c.job.attempt == row.attempt
                            && matches!(row.download, Download::Cached | Download::Publishing)
                    });
                Card {
                    sending,
                    online: self.online,
                    trust_recorder: self.policy.trust_recorder,
                    uncertain: if sending {
                        self.outgoing.uncertain
                    } else {
                        self.incoming.uncertain
                    },
                    deferred: !sending && !checking && self.deferred_result(row).is_some(),
                    checking,
                    last_check: self
                        .checks
                        .last
                        .get(&key)
                        .and_then(|&(attempt, status)| (row.attempt == attempt).then_some(status)),
                }
                .render(row)
            })
            .collect(),
        )
    }
}

#[derive(Default)]
struct Card {
    sending: bool,
    online: bool,
    trust_recorder: bool,
    uncertain: bool,
    deferred: bool,
    checking: bool,
    last_check: Option<&'static str>,
}

impl Card {
    fn render(&self, row: &Offer) -> Value {
        let Self {
            sending,
            online,
            trust_recorder,
            uncertain,
            deferred,
            checking,
            last_check,
        } = *self;
        let waiting = row.waiting_for().map(|reason| match reason {
            WaitingFor::Reachability => "reachability",
            WaitingFor::Retention => "retention",
            WaitingFor::SourceFailed => "source_failed",
            WaitingFor::SourceDenied => "source_denied",
        });
        // Keep the local JSONL vocabulary independent of the durable
        // enum representation. Progress and failure are distinct facts.
        let access = match row.access {
            Access::Open => "open",
            Access::Revoked => "revoked",
            Access::Expired => "expired",
        };
        let (download, failure) = match row.download {
            _ if deferred => ("failed", Some("disk")),
            Download::Offered => ("offered", None),
            Download::Waiting => ("waiting", None),
            Download::Fetching(Source::Local) => ("verifying", None),
            Download::Fetching(_) => ("fetching", None),
            Download::Publishing => ("publishing", None),
            Download::Cached => ("cached", None),
            Download::Failed(core::Failure::Integrity) => ("failed", Some("integrity")),
            Download::Failed(core::Failure::Disk) => ("failed", Some("disk")),
            Download::Closed => ("closed", None),
        };
        let (retention, saved) = match row.sender_retention() {
            None | Some(Retention::Unrequested) => ("unrequested", None),
            Some(Retention::Saving(n)) => ("saving", Some(n)),
            Some(Retention::Retained) => ("retained", Some(row.share.blob.size)),
            Some(Retention::Refused) => ("refused", None),
            Some(Retention::Revoked) => ("revoked", None),
            Some(Retention::Expired) => ("expired", None),
        };
        let refusal = row.copies.first().and_then(|c| c.refusal).map(|v| match v {
            Refusal::Policy => "policy",
            Refusal::Cancelled => "cancelled",
            Refusal::SourceDenied => "source_denied",
        });
        let status = match row.sender.status {
            core::SourceStatus::Allowed => "allowed",
            core::SourceStatus::Failed => "failed",
            core::SourceStatus::Denied => "denied",
        };
        let mut controls = vec![];
        let retryable = deferred
            || (row.retryable() && (row.can_request_sender() || row.available(&Source::Local)));
        if sending {
            controls.push("open");
            if row.access == Access::Open && !uncertain {
                if trust_recorder && row.copies[0].can_approve() {
                    controls.push("approve");
                }
                controls.extend(["revoke", "expire"]);
            }
        } else if row.download == Download::Cached {
            controls.extend(["open", "export"]);
            if !checking && !uncertain {
                controls.push("verify");
            }
        } else if row.access == Access::Open && !uncertain {
            if retryable || (row.download == Download::Offered && row.can_request_sender()) {
                controls.push("download");
            }
            if !matches!(row.download, Download::Offered | Download::Closed) {
                controls.push("cancel");
            }
        }
        json!({
            "chat":row.share.chat, "id":row.share.id, "sender":row.share.sender,
            "recipient":row.share.recipient, "filename":row.filename,
            "outgoing":sending, "blob":blob(row.share.blob), "access":access,
            "download":download, "checking":checking, "last_check":last_check,
            "bytes":row.bytes, "waiting_for":waiting,
            "failure":failure, "retryable":retryable, "refusal":refusal,
            "sender_online":sending || row.sender.online, "source_status":status,
            "retention":retention, "saved_bytes":saved, "recorder":row.share.recipient,
            "can_approve":controls.contains(&"approve"), "controls":controls,
            "recorder_online":!sending || online,
        })
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;

    fn key() -> Key {
        ("General".into(), "sender".into(), "attachment".into())
    }

    fn review(data: &[u8]) -> Review {
        Review {
            recipient: key().0,
            expected: Blob {
                id: BlobId::from_bytes(*blake3::hash(data).as_bytes()),
                size: data.len() as u64,
            },
            open: |path| File::open(path),
        }
    }

    #[test]
    fn reviewed_offer_requires_the_selected_chat_and_opener() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(BlobStore::open(dir.path().join("blobs")).unwrap());
        let path = dir.path().join("file");
        fs::write(&path, b"abc").unwrap();
        let offer =
            |review| Job::network_offer(store.clone(), 1, key(), path.clone(), 3, Some(review));
        let mut wrong = review(b"abc");
        wrong.recipient = "Other".into();
        assert!(matches!(offer(wrong), Err(Error::WrongPeer)));

        let mut denied = review(b"abc");
        denied.open = |_| Err(ErrorKind::PermissionDenied.into());
        assert!(matches!(
            offer(denied).unwrap().run(),
            Err(Error::InvalidPath)
        ));
    }

    #[test]
    fn reviewed_offer_checks_the_plaintext_as_it_is_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(BlobStore::open(dir.path().join("blobs")).unwrap());
        let path = dir.path().join("file");
        let data = vec![42; 65537];
        let offer = || {
            let review = Some(review(&data));
            Job::network_offer(store.clone(), 1, key(), path.clone(), 65537, review).unwrap()
        };
        fs::write(&path, &data[..65536]).unwrap();
        assert!(matches!(offer().run(), Err(Error::FileChanged)));

        fs::write(&path, &data).unwrap();
        let result = offer().run_with(|n, _| {
            if n == 65536 {
                // Replace the unread tail without changing the length.
                let mut replacement = data.clone();
                replacement[65536] ^= 1;
                fs::write(&path, replacement).unwrap();
            }
            true
        });
        assert!(matches!(result, Err(Error::FileChanged)));
        assert!(store.payloads().unwrap().is_empty());

        fs::write(&path, &data).unwrap();
        let prepared = offer().run().unwrap();
        let NetworkResult::Imported(object) = prepared.finish_network(&store).unwrap() else {
            panic!("expected a sealed file");
        };
        let mut clear = Vec::new();
        let source = store.open_verified(network_blob(&object).unwrap()).unwrap();
        crate::blob::network::decrypt(source, &object, &mut clear, &mut |_| Ok(())).unwrap();
        assert!(clear == data);
    }

    fn offer(store: &Arc<BlobStore>, dir: &Path, data: &[u8]) -> FileObject {
        let path = dir.join("file");
        fs::write(&path, data).unwrap();
        let size = data.len() as u64;
        let job = Job::network_offer(store.clone(), 1, key(), path, size, None).unwrap();
        let mut last = 0;
        let prepared = job
            .run_with(|n, total| {
                assert_eq!(total, size);
                assert!((last..=total).contains(&n));
                last = n;
                true
            })
            .unwrap();
        assert_eq!(last, size);
        let NetworkResult::Imported(object) = prepared.finish_network(store).unwrap() else {
            panic!("expected a sealed file");
        };
        assert_eq!(object.size, size);
        object
    }

    #[test]
    fn fresh_ciphertexts_and_authenticated_recovery_including_empty_files() {
        for (size, tags) in [(0, 1), (65536, 1), (131075, 3)] {
            let dir = tempfile::tempdir().unwrap();
            let source = Arc::new(BlobStore::open(dir.path().join("source")).unwrap());
            let dest = Arc::new(BlobStore::open(dir.path().join("dest")).unwrap());
            let data = vec![42; size];
            let object = offer(&source, dir.path(), &data);
            let other = offer(&source, dir.path(), &data);
            assert!(object.key != other.key);
            assert_ne!(object.ciphertext, other.ciphertext);
            let blob = network_blob(&object).unwrap();
            assert_eq!(blob.size, object.size + 16 * tags);
            assert!(
                !dir.path()
                    .join("source")
                    .join(blake3::hash(&data).to_string())
                    .exists()
            );
            let mut stage = dest.resume_stage(&key(), blob).unwrap();
            let mut input = source.open_verified(blob).unwrap();
            io::copy(&mut input, &mut stage.file).unwrap();
            drop(stage);

            // Both sides of a crash during publication must authenticate the
            // key, even though the ciphertext already has a valid measurement.
            let mut wrong = object.clone();
            wrong.key[0] ^= 1;
            for _ in 0..2 {
                let stage =
                    Staged::resume(dest.clone(), blob, blob.size, &key(), blob.size).unwrap();
                assert_eq!(
                    stage.verify_network(&wrong).unwrap_err().kind(),
                    ErrorKind::InvalidData
                );
                stage.verify_network(&object).unwrap();
                assert_eq!(stage.publish().unwrap(), blob);
            }
            let output = dir.path().join("export");
            let export = Job::network_export(
                dest.clone(),
                2,
                key(),
                "file".into(),
                object,
                output.clone(),
            );
            assert_eq!(
                export
                    .run()
                    .unwrap()
                    .publish_export()
                    .unwrap()
                    .finish_network(&dest),
                Ok(NetworkResult::Exported)
            );
            assert!(fs::read(output).unwrap() == data);
        }
    }

    #[test]
    fn cancellation_between_chunks_drops_private_copies_and_imports() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("blobs");
        let store = Arc::new(BlobStore::open(&root).unwrap());
        let data = vec![42; 65537];
        let path = dir.path().join("file");
        fs::write(&path, &data).unwrap();
        let cancel = |job: Job| {
            let result = job.run_with(|n, total| {
                assert_eq!(total, 65537);
                assert!(n <= 65536);
                n < 65536
            });
            assert!(matches!(result, Err(Error::Cancelled)));
        };
        cancel(Job::network_offer(store.clone(), 1, key(), path, 65537, None).unwrap());
        let entries = || {
            fs::read_dir(&root)
                .unwrap()
                .filter(|e| e.as_ref().unwrap().file_name() != ".imports.lock")
                .count()
        };
        assert_eq!(entries(), 0);
        let object = offer(&store, dir.path(), &data);
        let open = || Job::network_open(store.clone(), 2, key(), "file".into(), object.clone());
        cancel(open());
        drop(open().run().unwrap());
        assert_eq!(entries(), 1);
        let out = dir.path().join("copy");
        cancel(Job::network_export(
            store.clone(),
            3,
            key(),
            "file".into(),
            object.clone(),
            out.clone(),
        ));
        assert!(!out.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[hegel::test(test_cases = 16)]
    fn an_offer_cannot_read_a_same_size_substitute_after_measurement(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let root = tempfile::tempdir().unwrap();
        let selected = root.path().join("selected");
        let other = root.path().join("other");
        let saved = root.path().join("saved");
        let depth = tc.draw(gs::integers::<usize>().max_value(4));
        let name = PathBuf::from("dir/".repeat(depth)).join("file");
        for (dir, bytes) in [(&selected, b"abc"), (&other, b"xyz")] {
            let path = dir.join(&name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let link = tc.draw(gs::booleans());
        let mut swapped = false;
        let result = import_source(&selected.join(name), 3, None, &mut |n, total| {
            assert_eq!((n, total), (0, 3));
            if !swapped {
                fs::rename(&selected, &saved)?;
                if link {
                    std::os::unix::fs::symlink(&other, &selected)?;
                } else {
                    fs::rename(&other, &selected)?;
                }
                swapped = true;
            }
            Ok(())
        });
        assert!(swapped);
        assert!(matches!(
            result,
            Err(Error::FileChanged | Error::InvalidPath)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn offer_rejects_oversize_and_a_link_swapped_in_after_measurement() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(BlobStore::open(dir.path().join("blobs")).unwrap());
        let path = dir.path().join("file");
        fs::write(&path, b"abc").unwrap();
        let offer =
            |limit| Job::network_offer(store.clone(), 1, key(), path.clone(), limit, None).unwrap();
        assert!(matches!(offer(2).run(), Err(Error::TooLarge)));

        let other = dir.path().join("other");
        fs::write(&other, b"xyz").unwrap();
        let result = offer(3).run_with(|_, _| {
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&other, &path).unwrap();
            true
        });
        assert!(matches!(result, Err(Error::InvalidPath)));
    }

    #[test]
    fn open_and_export_verify_bytes_and_distinguish_destination_errors() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("blobs");
        let store = Arc::new(BlobStore::open(&root).unwrap());
        let content = offer(&store, dir.path(), b"abc");
        let blob = network_blob(&content).unwrap();
        let stored = root.join(blob.id.to_string());
        let mut sealed = fs::read(&stored).unwrap();
        assert_eq!(sealed.len(), 19);
        assert_eq!(blake3::hash(&sealed).as_bytes(), &content.ciphertext);
        let open = || Job::network_open(store.clone(), 1, key(), "file".into(), content.clone());
        let export = |path| {
            Job::network_export(
                store.clone(),
                2,
                key(),
                "file".into(),
                content.clone(),
                path,
            )
        };
        let finish = |job: Job| job.run().and_then(|done| done.finish_network(&store));
        let NetworkResult::Opened(path, stamp) = finish(open()).unwrap() else {
            panic!("expected a verified path");
        };
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        assert_eq!(stamp.is_some(), cfg!(unix));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }
        let NetworkResult::Opened(next, _) = finish(open()).unwrap() else {
            panic!("expected another verified copy");
        };
        assert!(!Path::new(&path).exists());
        BlobStore::open(&root)
            .unwrap()
            .reap_network_opens()
            .unwrap();
        assert!(!Path::new(&next).exists());
        store.verify(blob).unwrap();
        assert_eq!(
            finish(export(dir.path().join("missing/file"))),
            Err(Error::InvalidPath)
        );

        let out = dir.path().join("copy");
        let copy = export(out.clone()).run().unwrap();
        assert!(!out.exists());
        fs::write(&out, b"mine").unwrap();
        assert_eq!(copy.finish_network(&store), Err(Error::DestinationExists));
        assert_eq!(fs::read(&out).unwrap(), b"mine");
        fs::remove_file(&out).unwrap();
        assert_eq!(finish(export(out.clone())), Ok(NetworkResult::Exported));
        assert_eq!(fs::read(&out).unwrap(), b"abc");
        fs::remove_file(&out).unwrap();

        // Authentic ciphertext filed under the wrong digest must fail too.
        let mut misplaced = content.clone();
        misplaced.ciphertext[0] ^= 1;
        fs::write(
            root.join(network_blob(&misplaced).unwrap().id.to_string()),
            &sealed,
        )
        .unwrap();
        assert_eq!(
            finish(Job::network_open(
                store.clone(),
                1,
                key(),
                "file".into(),
                misplaced
            )),
            Ok(NetworkResult::CacheLost)
        );
        sealed[18] ^= 1;
        fs::write(&stored, &sealed).unwrap();
        assert_eq!(finish(open()), Ok(NetworkResult::CacheLost));
        assert_eq!(finish(export(out.clone())), Ok(NetworkResult::CacheLost));
        assert!(!out.exists());
        fs::write(&stored, &sealed[..18]).unwrap();
        assert_eq!(finish(open()), Ok(NetworkResult::CacheLost));
        fs::remove_file(stored).unwrap();
        assert_eq!(finish(open()), Ok(NetworkResult::CacheLost));
    }
}
