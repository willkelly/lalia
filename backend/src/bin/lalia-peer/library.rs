//! Private, session-only folder browser. Only a matching local confirmation
//! releases an offer. Neither a scan nor a review has access to a blob store.

#[path = "library/tree.rs"]
pub(crate) mod tree;

use std::{
    cmp::Ordering,
    fs::File,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use lalia::blob::{Blob, BlobId};
use lalia_core::files::MAX_BYTES;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::{JoinError, JoinSet};

type Result<T> = std::result::Result<T, &'static str>;

const MAX_PAGE: usize = 200;

#[derive(Clone, Copy)]
struct ScanLimits {
    records: usize,
    window: usize,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Sort {
    Name,
    Size,
    Modified,
    Kind,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Choose {
        path: PathBuf,
    },
    Refresh {},
    Enter {
        name: String,
        revision: Option<u64>,
    },
    Up {
        revision: Option<u64>,
    },
    Page {
        offset: usize,
        limit: Option<usize>,
        sort: Option<Sort>,
        revision: Option<u64>,
    },
    Review {
        name: String,
        chat: String,
        revision: Option<u64>,
    },
    Confirm {
        id: String,
    },
    Cancel {},
    Close {},
}

fn kind(name: &str) -> &'static str {
    let ext = Path::new(name).extension().and_then(|s| s.to_str());
    match ext.unwrap_or_default().to_ascii_lowercase().as_str() {
        "mp4" | "m4v" | "mkv" | "webm" | "mov" | "avi" => "video",
        "m4b" | "aax" => "audiobook",
        "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" | "aac" => "audio",
        "epub" | "pdf" | "mobi" | "azw3" | "cbz" => "ebook",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "avif" => "image",
        _ => "other",
    }
}

#[derive(Clone, Hash, Serialize)]
struct Entry {
    name: String,
    kind: &'static str,
    size: u64,
    modified: i64,
    #[serde(skip)]
    stamp: disk::Stamp,
}

impl Sort {
    fn compare(self, a: &Entry, b: &Entry) -> Ordering {
        let by = match self {
            Sort::Name => Ordering::Equal,
            Sort::Size => b.size.cmp(&a.size),
            Sort::Modified => b.modified.cmp(&a.modified),
            Sort::Kind => a.kind.cmp(b.kind),
        };
        by.then_with(|| a.name.cmp(&b.name))
    }
}

#[derive(Clone, Copy)]
struct PageSpec {
    offset: usize,
    limit: usize,
    sort: Sort,
}

#[derive(Clone, Copy, PartialEq)]
struct Snapshot {
    total: usize,
    skipped: usize,
    directory: disk::Stamp,
    fingerprint: u64,
}

#[derive(Clone, Copy)]
enum Scan<'a> {
    Fresh,
    Enter(&'a disk::Stamp),
    Page(&'a Snapshot),
}

impl Snapshot {
    fn scan(
        path: &Path,
        ticket: &Ticket,
        limit: usize,
        scan: Scan<'_>,
        mut visit: impl FnMut(Entry),
    ) -> Result<Self> {
        let mut total = 0;
        let mut fingerprint = 0u64;
        let (directory, count) = disk::entries(path, ticket, limit, scan, |entry| {
            // Directory iteration order is unspecified. Review still
            // compares the exact stamp and measures the opened file.
            let mut hash = DefaultHasher::new();
            entry.hash(&mut hash);
            fingerprint = fingerprint.wrapping_add(hash.finish());
            total += 1;
            visit(entry);
        })?;
        let snapshot = Self {
            total,
            skipped: count - total,
            directory,
            fingerprint,
        };
        if let Scan::Page(old) = scan
            && *old != snapshot
        {
            return Err("folder_changed");
        }
        Ok(snapshot)
    }
}

#[derive(Clone)]
struct Location {
    root: PathBuf,
    // Only names from visible, validated directory entries. Never accept
    // a path from the client after choose, even for going up.
    breadcrumbs: Vec<String>,
    revision: u64,
}

impl Location {
    fn path(&self) -> PathBuf {
        let mut path = self.root.clone();
        path.extend(&self.breadcrumbs);
        path
    }
}

struct Folder {
    location: Location,
    snapshot: Snapshot,
    stale: bool,
    first: usize,
    entries: Vec<Entry>,
    page: PageSpec,
}

impl Folder {
    fn covers(&self, page: PageSpec) -> bool {
        self.first <= page.offset
            && (page.offset + page.limit).min(self.snapshot.total)
                <= self.first + self.entries.len()
    }

    // Seek from the last cached row preceding the requested page. A jump
    // across several windows advances by a whole window per pass.
    fn cursor(&self, page: PageSpec) -> Option<(usize, Entry)> {
        if page.sort != self.page.sort || page.offset <= self.first {
            return None;
        }
        let preceding = &self.entries[..(page.offset - self.first).min(self.entries.len())];
        Some((self.first + preceding.len(), preceding.last()?.clone()))
    }

    fn read(
        location: Location,
        page: PageSpec,
        limits: ScanLimits,
        scan: Scan<'_>,
        mut cursor: Option<(usize, Entry)>,
        ticket: &Ticket,
    ) -> Result<Self> {
        let compare = |a: &Entry, b: &Entry| page.sort.compare(a, b);
        let window = limits.window.max(page.limit);
        let path = location.path();
        loop {
            let first = cursor.as_ref().map_or(0, |(first, _)| *first);
            let mut entries = Vec::new();
            let snapshot = Snapshot::scan(&path, ticket, limits.records, scan, |entry| {
                if let Some((_, after)) = &cursor
                    && !compare(&entry, after).is_gt()
                {
                    return;
                }
                entries.push(entry);
                // Keep the smallest window after the cursor, never an
                // offset-sized prefix or a filesystem-order sample.
                if entries.len() == 2 * window {
                    entries.select_nth_unstable_by(window, compare);
                    entries.truncate(window);
                }
            })?;
            entries.sort_unstable_by(compare);
            entries.truncate(window);
            let folder = Self {
                location: location.clone(),
                snapshot,
                stale: false,
                first,
                entries,
                page,
            };
            if folder.covers(page) {
                return Ok(folder);
            }
            cursor = Some(folder.cursor(page).ok_or("folder_changed")?);
        }
    }

    fn visible(&self) -> &[Entry] {
        let rest = &self.entries[self.page.offset - self.first..];
        &rest[..rest.len().min(self.page.limit)]
    }

    fn entry(&self, name: &str, folder: bool) -> Result<&Entry> {
        self.visible()
            .iter()
            .find(|e| e.name == name && (e.kind == "folder") == folder)
            .ok_or("unknown_entry")
    }

    fn page(&self) -> Value {
        json!({
            "entries":self.visible(), "offset":self.page.offset, "limit":self.page.limit,
            "sort":self.page.sort, "total":self.snapshot.total,
            "skipped":self.snapshot.skipped, "breadcrumbs":self.location.breadcrumbs,
            "revision":self.location.revision, "stale":self.stale,
        })
    }
}

pub(super) struct Offer {
    pub path: PathBuf,
    pub expected: Blob,
    pub chat: String,
    pub recipient: String,
    pub id: String,
}

impl Offer {
    fn review(&self) -> Value {
        json!({
            "filename":self.path.file_name().and_then(|s| s.to_str()),
            "blob":self.expected, "chat":self.chat, "recipient":self.recipient,
            "id":self.id, "retention":"separate_approval",
        })
    }
}

#[derive(Default)]
struct Effects {
    pub seq: Option<u64>,
    pub error: Option<&'static str>,
    pub effect: Option<Effect>,
}

pub(super) struct Reply {
    pub seq: Option<u64>,
    pub result: Result<Option<Offer>>,
}

enum Effect {
    Work(Job),
    Offer(Offer),
}

enum Update {
    Folder(Folder),
    Cached(PageSpec),
    Review(Offer),
}

// The browser owns the sole strong reference. Replacing or closing it
// cancels the worker and invalidates even an already queued completion.
type Ticket = Weak<Busy>;

enum Busy {
    Scanning,
    Measuring(String),
}

struct Job(Box<dyn FnOnce() -> Completion + Send>);

struct Completion {
    ticket: Ticket,
    result: Result<Update>,
}

impl Job {
    pub fn run(self) -> Completion {
        (self.0)()
    }
}

pub(super) struct Library {
    chats: Vec<String>,
    // A pairing has one fixed recipient. In a public network the signed
    // channel itself is the reviewed destination.
    recipient: Option<String>,
    max_bytes: u64,
    limits: ScanLimits,
    revision: u64,
    folder: Option<Folder>,
    pending: Option<Arc<Busy>>,
    review: Option<Offer>,
    scans: JoinSet<Completion>,
    queued: Option<Job>,
}

impl Library {
    pub fn new<'a>(
        chats: impl IntoIterator<Item = &'a str>,
        recipient: Option<String>,
        max_bytes: u64,
    ) -> Self {
        Self {
            chats: chats.into_iter().map(str::to_owned).collect(),
            recipient,
            max_bytes: max_bytes.min(MAX_BYTES),
            limits: ScanLimits {
                records: 131_072,
                window: 4096,
            },
            revision: 0,
            folder: None,
            pending: None,
            review: None,
            scans: JoinSet::new(),
            queued: None,
        }
    }

    pub fn set_public_chats(&mut self, chats: Vec<String>) {
        // A paired browser's destinations are fixed at construction.
        if self.recipient.is_some() {
            return;
        }
        if let Some(Busy::Measuring(chat)) = self.pending.as_deref()
            && !chats.contains(chat)
        {
            self.pending = None;
            self.queued = None;
        }
        if self
            .review
            .as_ref()
            .is_some_and(|offer| !chats.contains(&offer.chat))
        {
            self.review = None;
        }
        self.chats = chats;
    }

    pub fn view(&self) -> Value {
        let busy = self.pending.as_deref().map(|job| match job {
            Busy::Scanning => "scanning",
            Busy::Measuring(_) => "measuring",
        });
        json!({
            "busy":busy, "max_bytes":self.max_bytes,
            "page":self.folder.as_ref().map(Folder::page),
            "review":self.review.as_ref().map(Offer::review),
        })
    }

    /// Drop any private folder state, including the ticket of a queued
    /// measurement. Keep the single worker slot until its task returns.
    pub fn close(&mut self) {
        self.pending = None;
        self.review = None;
        self.folder = None;
        self.queued = None;
    }

    /// Local stdin only. A job acknowledges its command now; its completion
    /// is a subsequent snapshot without a second command receipt.
    pub fn dispatch(&mut self, line: Value, file_busy: bool) -> Option<Reply> {
        let reply = self.line(line, file_busy)?;
        let result = match reply.effect {
            Some(Effect::Work(job)) => {
                // Bound repeated changes of folder to one worker and one successor.
                if self.scans.is_empty() {
                    self.scans.spawn_blocking(move || job.run());
                } else {
                    self.queued = Some(job);
                }
                Ok(None)
            }
            Some(Effect::Offer(offer)) => Ok(Some(offer)),
            None => reply.error.map_or(Ok(None), Err),
        };
        Some(Reply {
            seq: reply.seq,
            result,
        })
    }

    pub async fn next(&mut self) -> Option<&'static str> {
        loop {
            let Some(done) = self.scans.join_next().await else {
                return std::future::pending().await;
            };
            if let Some(reply) = self.joined(done) {
                return reply.error;
            }
        }
    }

    fn line(&mut self, mut line: Value, file_busy: bool) -> Option<Effects> {
        if line["op"] != "library" {
            return None;
        }
        let seq = line["seq"].as_u64();
        let result = if seq.is_none() && !line["seq"].is_null() {
            Err("invalid_command")
        } else {
            serde_json::from_value(line["action"].take())
                .map_err(|_| "invalid_command")
                .and_then(|action| self.command(action, file_busy))
        };
        let mut effects = Effects {
            seq,
            ..Effects::default()
        };
        match result {
            Ok(effect) => effects.effect = effect,
            Err(error) => effects.error = Some(error),
        }
        Some(effects)
    }

    fn start(
        &mut self,
        status: Busy,
        work: impl FnOnce(&Ticket) -> Result<Update> + Send + 'static,
    ) -> Effect {
        self.review = None;
        let ticket = Arc::downgrade(self.pending.insert(Arc::new(status)));
        Effect::Work(Job(Box::new(move || Completion {
            result: if ticket.strong_count() == 0 {
                Err("cancelled")
            } else {
                work(&ticket)
            },
            ticket,
        })))
    }

    fn joined(&mut self, done: std::result::Result<Completion, JoinError>) -> Option<Effects> {
        // Only one worker runs. If there is a successor, even a join
        // failure (which has no ticket) belongs to a superseded request.
        if let Some(job) = self.queued.take() {
            self.scans.spawn_blocking(move || job.run());
            return None;
        }
        match done {
            Ok(done) => self.complete(done),
            Err(_) => {
                self.pending.take()?;
                Some(Effects {
                    error: Some("unavailable"),
                    ..Effects::default()
                })
            }
        }
    }

    fn complete(&mut self, done: Completion) -> Option<Effects> {
        if !Weak::ptr_eq(&done.ticket, &Arc::downgrade(self.pending.as_ref()?)) {
            return None;
        }
        let measuring = matches!(self.pending.as_deref(), Some(Busy::Measuring(_)));
        self.pending = None;
        let mut effects = Effects::default();
        match done.result {
            Ok(Update::Folder(folder)) => self.folder = Some(folder),
            Ok(Update::Cached(page)) => self.folder.as_mut()?.page = page,
            Ok(Update::Review(offer)) => self.review = Some(offer),
            Err(error) => {
                // An unavailable review may be a removed file or a
                // substitution rejected by the no-follow open.
                if (matches!(error, "folder_changed" | "file_changed" | "invalid_path")
                    || (measuring && error == "unavailable"))
                    && let Some(folder) = &mut self.folder
                {
                    folder.stale = true;
                }
                effects.error = Some(error);
            }
        }
        Some(effects)
    }

    fn at_revision(&self, revision: Option<u64>) -> Result<&Folder> {
        let folder = self.folder.as_ref().ok_or("no_folder")?;
        if revision.is_some_and(|r| r != folder.location.revision) {
            return Err("stale_page");
        }
        Ok(folder)
    }

    fn current(&self, revision: Option<u64>) -> Result<&Folder> {
        let folder = self.at_revision(revision)?;
        if folder.stale {
            return Err("folder_changed");
        }
        Ok(folder)
    }

    fn scan(
        &mut self,
        mut location: Location,
        mut page: PageSpec,
        directory: Option<disk::Stamp>,
    ) -> Effect {
        page.offset = 0;
        self.revision += 1;
        location.revision = self.revision;
        let limits = self.limits;
        self.start(Busy::Scanning, move |ticket| {
            let scan = directory.as_ref().map_or(Scan::Fresh, Scan::Enter);
            Folder::read(location, page, limits, scan, None, ticket).map(Update::Folder)
        })
    }

    fn command(&mut self, action: Action, file_busy: bool) -> Result<Option<Effect>> {
        use Action::*;
        match action {
            Choose { path } => {
                self.folder = None;
                let page = PageSpec {
                    sort: Sort::Name,
                    offset: 0,
                    limit: 50,
                };
                let location = Location {
                    root: path,
                    breadcrumbs: Vec::new(),
                    revision: 0,
                };
                return Ok(Some(self.scan(location, page, None)));
            }
            Refresh {} => {
                let folder = self.folder.as_ref().ok_or("no_folder")?;
                return Ok(Some(self.scan(folder.location.clone(), folder.page, None)));
            }
            Close {} => self.close(),
            Cancel {} => {
                self.pending = None;
                self.review = None;
                self.queued = None;
            }
            _ if self.pending.is_some() => return Err("busy"),
            Enter { name, revision } => {
                let folder = self.current(revision)?;
                let entry = folder.entry(&name, true)?;
                let mut location = folder.location.clone();
                location.breadcrumbs.push(entry.name.clone());
                return Ok(Some(self.scan(location, folder.page, Some(entry.stamp))));
            }
            Up { revision } => {
                // Only the breadcrumb is needed. The child may no longer
                // exist; scan the parent afresh from the chosen root.
                let folder = self.at_revision(revision)?;
                let mut location = folder.location.clone();
                location.breadcrumbs.pop().ok_or("at_root")?;
                return Ok(Some(self.scan(location, folder.page, None)));
            }
            Page {
                offset,
                limit,
                sort,
                revision,
            } => {
                let folder = self.current(revision)?;
                let limit = limit.unwrap_or(folder.page.limit);
                if !(1..=MAX_PAGE).contains(&limit) || offset > folder.snapshot.total {
                    return Err("invalid_page");
                }
                let sort = sort.unwrap_or(folder.page.sort);
                let page = PageSpec {
                    offset,
                    limit,
                    sort,
                };
                let location = folder.location.clone();
                let snapshot = folder.snapshot;
                let cached = sort == folder.page.sort && folder.covers(page);
                let cursor = folder.cursor(page);
                let limits = self.limits;
                return Ok(Some(self.start(Busy::Scanning, move |ticket| {
                    let scan = Scan::Page(&snapshot);
                    if cached {
                        // The directory stamp alone misses in-place writes.
                        Snapshot::scan(&location.path(), ticket, limits.records, scan, |_| {})?;
                        return Ok(Update::Cached(page));
                    }
                    Folder::read(location, page, limits, scan, cursor, ticket).map(Update::Folder)
                })));
            }
            Review {
                name,
                chat,
                revision,
            } => {
                self.review = None;
                if !self.chats.contains(&chat) {
                    return Err("invalid_chat");
                }
                let folder = self.current(revision)?;
                let entry = folder.entry(&name, false)?.clone();
                if entry.size > self.max_bytes {
                    return Err("too_large");
                }
                let path = folder.location.path().join(&entry.name);
                let recipient = self.recipient.clone().unwrap_or_else(|| chat.clone());
                return Ok(Some(self.start(
                    Busy::Measuring(chat.clone()),
                    move |ticket| {
                        let expected = measure(&path, &entry, ticket)?;
                        Ok(Update::Review(Offer {
                            path,
                            expected,
                            chat,
                            recipient,
                            id: hex::encode(rand::random::<[u8; 16]>()),
                        }))
                    },
                )));
            }
            Confirm { id } => {
                if file_busy && self.review.as_ref().is_some_and(|o| o.id == id) {
                    return Err("file_busy");
                }
                let offer = self.review.take_if(|o| o.id == id).ok_or("stale_review")?;
                return Ok(Some(Effect::Offer(offer)));
            }
        }
        Ok(None)
    }
}

fn measure(path: &Path, entry: &Entry, ticket: &Ticket) -> Result<Blob> {
    let mut file = open_file(path).map_err(|_| "unavailable")?;
    let unchanged = |file: &File| {
        if disk::stamp(file)? == entry.stamp {
            Ok(())
        } else {
            Err("file_changed")
        }
    };
    unchanged(&file)?;
    let mut hash = blake3::Hasher::new();
    let mut buffer = [0; 64 * 1024];
    let mut input = (&mut file).take(entry.size + 1);
    loop {
        if ticket.strong_count() == 0 {
            return Err("cancelled");
        }
        match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hash.update(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("unavailable"),
        };
    }
    unchanged(&file)?;
    if hash.count() != entry.size {
        return Err("file_changed");
    }
    Ok(Blob {
        id: BlobId::from_bytes(*hash.finalize().as_bytes()),
        size: hash.count(),
    })
}

pub(super) use disk::open_file;

#[cfg(unix)]
mod disk {
    use super::*;
    use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, Stat};
    use std::{ffi::OsStr, path::Component};

    fn dir_flags() -> OFlags {
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
    }

    pub(super) fn child_directory(dir: &File, name: &OsStr) -> io::Result<File> {
        Ok(fs::openat(dir, name, dir_flags(), Mode::empty())?.into())
    }

    // Resolve one component at a time from a pinned directory. NOFOLLOW
    // on the final file alone wouldn't protect a replaced parent.
    pub(super) fn traverse(
        path: &Path,
        mut ancestor: impl FnMut(&File) -> io::Result<()>,
    ) -> io::Result<File> {
        let mut parts = path.components();
        if parts.next() != Some(Component::RootDir) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut dir = fs::open("/", dir_flags(), Mode::empty())?.into();
        for part in parts {
            let Component::Normal(name) = part else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            ancestor(&dir)?;
            dir = child_directory(&dir, name)?;
        }
        Ok(dir)
    }

    pub(super) fn directory(path: &Path) -> io::Result<File> {
        traverse(path, |_| Ok(()))
    }

    pub(crate) fn open_file(path: &Path) -> io::Result<File> {
        let dir = directory(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        child_file(&dir, name)
    }

    pub(super) fn child_file(dir: &File, name: &OsStr) -> io::Result<File> {
        let stat = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if !FileType::from_raw_mode(stat.st_mode).is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = File::from(fs::openat(dir, name, flags, Mode::empty())?);
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(file)
    }

    #[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    pub(super) struct Stamp {
        device: i128,
        inode: i128,
        size: i64,
        modified: i128,
        changed: i128,
    }

    pub(super) fn identity(s: &Stat) -> Stamp {
        Stamp {
            device: s.st_dev.into(),
            inode: s.st_ino.into(),
            size: s.st_size,
            modified: i128::from(s.st_mtime) * 1_000_000_000 + i128::from(s.st_mtime_nsec),
            changed: i128::from(s.st_ctime) * 1_000_000_000 + i128::from(s.st_ctime_nsec),
        }
    }

    pub(super) fn stamp(file: &File) -> Result<Stamp> {
        fs::fstat(file)
            .map(|s| identity(&s))
            .map_err(|_| "unavailable")
    }

    // Match the paired file display-name policy. Never turn a lossy
    // conversion or a display label into a different local path.
    pub(super) fn display_name(bytes: &[u8]) -> Option<&str> {
        let name = std::str::from_utf8(bytes).ok()?;
        if name.len() > 255
            || name
                .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
                .is_empty()
            || matches!(name, "." | "..")
            || name.contains(['/', '\\', ':'])
            || name.contains(char::is_control)
            || name.contains(['\u{061c}', '\u{200e}', '\u{200f}'])
            || name.contains(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        {
            return None;
        }
        Some(name)
    }

    pub(super) fn entries(
        path: &Path,
        ticket: &Ticket,
        limit: usize,
        scan: Scan<'_>,
        mut visit: impl FnMut(Entry),
    ) -> Result<(Stamp, usize)> {
        let dir = directory(path).map_err(|error| match scan {
            Scan::Fresh => "invalid_path",
            // A child may be listable in its parent but unreadable.
            Scan::Enter(_) if error.kind() == io::ErrorKind::PermissionDenied => "unavailable",
            _ => "folder_changed",
        })?;
        let before = stamp(&dir)?;
        let expected = match scan {
            Scan::Fresh => None,
            Scan::Enter(child) => Some(child),
            Scan::Page(old) => Some(&old.directory),
        };
        if expected.is_some_and(|old| *old != before) {
            return Err("folder_changed");
        }
        let mut count = 0;
        let records = Dir::read_from(&dir).map_err(|_| "unavailable")?;
        for (index, item) in records.enumerate() {
            if ticket.strong_count() == 0 {
                return Err("cancelled");
            }
            // Even rejected names and non-files consume the scan budget.
            if index == limit {
                return Err("folder_too_large");
            }
            let item = item.map_err(|_| "unavailable")?;
            let raw = item.file_name().to_bytes();
            if matches!(raw, b"." | b"..") {
                continue;
            }
            count += 1;
            let Some(name) = display_name(raw) else {
                continue;
            };
            let s = match fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(s) => s,
                Err(rustix::io::Errno::NOENT) => return Err("folder_changed"),
                Err(_) => return Err("unavailable"),
            };
            let ty = FileType::from_raw_mode(s.st_mode);
            let (kind, size) = if ty.is_dir() {
                ("folder", 0)
            } else if ty.is_file() {
                (
                    kind(name),
                    u64::try_from(s.st_size).map_err(|_| "unavailable")?,
                )
            } else {
                continue;
            };
            if size <= MAX_BYTES {
                visit(Entry {
                    name: name.into(),
                    kind,
                    size,
                    modified: s.st_mtime,
                    stamp: identity(&s),
                });
            }
        }
        if stamp(&dir)? != before {
            return Err("folder_changed");
        }
        Ok((before, count))
    }
}

#[cfg(not(unix))]
mod disk {
    use super::*;

    pub(super) type Stamp = ();

    pub(crate) fn open_file(_: &Path) -> io::Result<File> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn stamp(_: &File) -> Result<Stamp> {
        Err("unsupported")
    }

    pub(super) fn entries(
        _: &Path,
        _: &Ticket,
        _: usize,
        _: Scan<'_>,
        _: impl FnMut(Entry),
    ) -> Result<(Stamp, usize)> {
        Err("unsupported")
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use lalia::blob::BlobStore;
    use std::{cmp::Reverse, fs, os::unix::fs::symlink};

    fn browser(limit: u64) -> Library {
        Library::new(["#dev"], Some("b".into()), limit)
    }

    fn line(lib: &mut Library, action: Value) -> Effects {
        let command = json!({"op":"library","seq":7,"action":action});
        let result = lib.line(command, false).unwrap();
        assert_eq!(result.seq, Some(7));
        result
    }

    fn local(lib: &mut Library, action: Value) {
        let result = line(lib, action);
        assert_eq!(result.error, None);
        assert!(result.effect.is_none());
    }

    fn job(lib: &mut Library, action: Value) -> Job {
        let result = line(lib, action);
        assert_eq!(result.error, None);
        let Some(Effect::Work(job)) = result.effect else {
            panic!("expected local work")
        };
        job
    }

    fn finish(lib: &mut Library, action: Value) {
        let done = job(lib, action).run();
        let result = lib.complete(done).unwrap();
        assert_eq!((result.seq, result.error), (None, None));
        assert!(result.effect.is_none());
    }

    fn review(name: &str) -> Value {
        json!({"op":"review","name":name,"chat":"#dev"})
    }

    #[test]
    fn only_withdrawing_the_reviewed_channel_retires_the_measurement() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("first"), "data").unwrap();
        let mut lib = Library::new(["#dev", "#other"], None, 128);
        finish(&mut lib, json!({"op":"choose","path":root.path()}));
        for removed in ["#dev", "#other"] {
            let measured = job(&mut lib, review("first")).run();
            let remaining = if removed == "#dev" { "#other" } else { "#dev" };
            lib.set_public_chats(vec![remaining.into()]);
            lib.set_public_chats(vec!["#dev".into(), "#other".into()]);
            lib.complete(measured);
            let view = lib.view();
            if removed == "#dev" {
                assert!(view["review"].is_null());
            } else {
                assert_eq!(view["review"]["recipient"], "#dev");
                lib.set_public_chats(vec!["#other".into()]);
                lib.set_public_chats(vec!["#dev".into()]);
                let confirm = json!({"op":"confirm", "id":view["review"]["id"]});
                assert_eq!(line(&mut lib, confirm).error, Some("stale_review"));
            }
        }
    }

    #[test]
    fn only_visible_children_can_be_entered_and_up_stops_at_the_chosen_root() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("books/audio");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.path().join("a"), b"").unwrap();
        fs::write(nested.join("clip.m4b"), b"book").unwrap();
        symlink("books", root.path().join("alias")).unwrap();
        let mut lib = browser(10);
        finish(&mut lib, json!({"op":"choose","path":root.path()}));
        assert_eq!(lib.view()["page"]["breadcrumbs"], json!([]));
        assert_eq!(line(&mut lib, json!({"op":"up"})).error, Some("at_root"));
        for name in ["a", ".", "..", "../books", "books/audio", "/books", "alias"] {
            let result = line(&mut lib, json!({"op":"enter","name":name}));
            assert_eq!(result.error, Some("unknown_entry"));
            assert!(result.effect.is_none());
        }
        let enter = json!({"op":"enter","name":"books"});
        finish(&mut lib, json!({"op":"page","offset":0,"limit":1}));
        assert_eq!(line(&mut lib, enter.clone()).error, Some("unknown_entry"));
        finish(&mut lib, json!({"op":"page","offset":1}));
        let root_page = lib.view()["page"].clone();
        assert_eq!(root_page["entries"][0]["kind"], "folder");
        let cancelled = job(&mut lib, enter.clone()).run();
        local(&mut lib, json!({"op":"cancel"}));
        assert!(lib.complete(cancelled).is_none());
        assert_eq!(lib.view()["page"], root_page);
        finish(&mut lib, enter);
        assert_ne!(lib.view()["page"]["revision"], root_page["revision"]);
        finish(&mut lib, json!({"op":"enter","name":"audio"}));
        assert_eq!(lib.view()["page"]["breadcrumbs"], json!(["books", "audio"]));
        finish(&mut lib, review("clip.m4b"));
        let view = lib.view();
        assert!(!view.to_string().contains(root.path().to_str().unwrap()));
        assert_eq!(view["review"]["filename"], "clip.m4b");
        let confirm = json!({"op":"confirm","id":view["review"]["id"]});
        let Some(Effect::Offer(offer)) = line(&mut lib, confirm).effect else {
            panic!()
        };
        assert_eq!(offer.path, nested.join("clip.m4b"));
        finish(&mut lib, json!({"op":"up"}));
        assert_eq!(lib.view()["page"]["breadcrumbs"], json!(["books"]));
        finish(&mut lib, json!({"op":"up"}));
        assert_eq!(lib.view()["page"]["breadcrumbs"], json!([]));
        assert_eq!(line(&mut lib, json!({"op":"up"})).error, Some("at_root"));
    }

    #[test]
    fn entering_a_replaced_child_never_lists_the_substitute() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("private"), b"").unwrap();
        let child = root.path().join("child");
        fs::create_dir(&child).unwrap();
        let mut lib = browser(0);
        finish(&mut lib, json!({"op":"choose","path":root.path()}));
        let pending = job(&mut lib, json!({"op":"enter","name":"child"}));
        fs::rename(&child, root.path().join("old")).unwrap();
        symlink(outside.path(), &child).unwrap();
        assert_eq!(
            lib.complete(pending.run()).unwrap().error,
            Some("folder_changed")
        );
        assert!(!lib.view().to_string().contains("private"));
        assert_eq!(lib.view()["page"]["breadcrumbs"], json!([]));
        assert_eq!(lib.view()["page"]["stale"], true);
    }

    #[test]
    fn entering_a_missing_or_recreated_child_requires_a_fresh_listing() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("child");
        let mut lib = browser(0);
        for replace in [false, true] {
            fs::create_dir(&child).unwrap();
            finish(&mut lib, json!({"op":"choose","path":root.path()}));
            let pending = job(&mut lib, json!({"op":"enter","name":"child"}));
            if replace {
                // Keep the old inode alive even on filesystems that reuse it.
                fs::rename(&child, root.path().join("old")).unwrap();
                fs::create_dir(&child).unwrap();
                fs::write(child.join("private"), b"").unwrap();
            } else {
                fs::remove_dir(&child).unwrap();
            }
            let result = lib.complete(pending.run()).unwrap();
            assert_eq!(result.error, Some("folder_changed"));
            let page = &lib.view()["page"];
            assert_eq!(page["breadcrumbs"], json!([]));
            assert_eq!(page["entries"][0]["name"], "child");
            assert_eq!(page["stale"], true);
        }
    }

    #[test]
    fn denied_child_keeps_the_parent_usable() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("locked");
        fs::create_dir(&child).unwrap();
        fs::write(root.path().join("sibling"), b"").unwrap();
        fs::set_permissions(&child, fs::Permissions::from_mode(0o100)).unwrap();
        // Privileged runners can bypass the mode bits.
        if fs::read_dir(&child).is_ok() {
            return;
        }
        let mut lib = browser(0);
        finish(&mut lib, json!({"op":"choose","path":root.path()}));
        let parent = lib.view()["page"].clone();
        let denied = job(&mut lib, json!({"op":"enter","name":"locked"})).run();
        assert_eq!(lib.complete(denied).unwrap().error, Some("unavailable"));
        assert_eq!(lib.view()["page"], parent);
        finish(
            &mut lib,
            json!({"op":"page","offset":0,"revision":parent["revision"]}),
        );
        finish(&mut lib, review("sibling"));
        fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
        finish(&mut lib, json!({"op":"refresh"}));
        finish(&mut lib, json!({"op":"enter","name":"locked"}));
        // Losing access to the current folder still invalidates its page.
        fs::set_permissions(&child, fs::Permissions::from_mode(0o100)).unwrap();
        let denied = job(&mut lib, json!({"op":"page","offset":0})).run();
        fs::set_permissions(child, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(lib.complete(denied).unwrap().error, Some("folder_changed"));
        assert_eq!(lib.view()["page"]["stale"], true);
    }

    #[hegel::test]
    fn stale_deleted_child_can_recover_only_to_a_fresh_parent(tc: TestCase) {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("gone");
        fs::create_dir(&child).unwrap();
        let mut lib = browser(0);
        finish(&mut lib, json!({"op":"choose","path":root.path()}));
        let old = lib.view()["page"]["revision"].clone();
        finish(&mut lib, json!({"op":"enter","name":"gone"}));
        fs::remove_dir(&child).unwrap();
        let done = job(&mut lib, json!({"op":"page","offset":0})).run();
        assert_eq!(lib.complete(done).unwrap().error, Some("folder_changed"));
        let stale = lib.view()["page"].clone();
        assert_eq!(stale["stale"], true);
        let up = json!({"op":"up","revision":stale["revision"]});
        let wrong = json!({"op":"up","revision":old});
        assert_eq!(line(&mut lib, wrong).error, Some("stale_page"));
        for op in tc.draw(
            gs::vecs(gs::integers::<u8>().max_value(4))
                .min_size(1)
                .max_size(10),
        ) {
            match op {
                0 => {
                    let late = job(&mut lib, up.clone()).run();
                    local(&mut lib, json!({"op":"cancel"}));
                    assert!(lib.complete(late).is_none());
                }
                1 => {
                    let failed = job(&mut lib, json!({"op":"refresh"})).run();
                    assert_eq!(lib.complete(failed).unwrap().error, Some("invalid_path"));
                }
                _ => {
                    let action = match op {
                        2 => json!({"op":"page","offset":0}),
                        3 => json!({"op":"enter","name":"other"}),
                        _ => review("other"),
                    };
                    assert_eq!(line(&mut lib, action).error, Some("folder_changed"));
                }
            }
            assert_eq!(lib.view()["page"], stale);
        }
        fs::write(root.path().join("new"), b"").unwrap();
        finish(&mut lib, up.clone());
        let parent = &lib.view()["page"];
        assert_eq!(parent["breadcrumbs"], json!([]));
        assert_eq!(parent["stale"], false);
        assert_ne!(parent["revision"], stale["revision"]);
        assert_eq!(parent["entries"][0]["name"], "new");
        assert_eq!(line(&mut lib, up).error, Some("stale_page"));
        finish(&mut lib, review("new"));
    }

    #[test]
    fn up_from_a_stale_child_never_follows_a_replaced_parent() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        let child = parent.join("child");
        fs::create_dir_all(&child).unwrap();
        let mut lib = browser(0);
        finish(&mut lib, json!({"op":"choose","path":root.path()}));
        finish(&mut lib, json!({"op":"enter","name":"parent"}));
        finish(&mut lib, json!({"op":"enter","name":"child"}));
        fs::remove_dir(&child).unwrap();
        let failed = job(&mut lib, json!({"op":"refresh"})).run();
        assert_eq!(lib.complete(failed).unwrap().error, Some("invalid_path"));
        let stale = lib.view()["page"].clone();
        assert_eq!(stale["stale"], true);
        fs::rename(&parent, root.path().join("original")).unwrap();
        symlink("original", &parent).unwrap();
        let failed = job(&mut lib, json!({"op":"up"})).run();
        assert_eq!(lib.complete(failed).unwrap().error, Some("invalid_path"));
        assert_eq!(lib.view()["page"], stale);
    }

    #[test]
    fn skipped_count_includes_unrepresentable_names_but_not_dot_records() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let root = tempfile::tempdir().unwrap();
        for bytes in [
            b"\xff".as_slice(),
            b"song:1",
            "hide\u{202e}".as_bytes(),
            b"a\\b",
            b"\n",
        ] {
            fs::write(root.path().join(OsStr::from_bytes(bytes)), b"").unwrap();
        }
        fs::create_dir(root.path().join("bad:name")).unwrap();
        fs::write(root.path().join("ok"), b"").unwrap();
        // Most Unix filesystems reject longer names before enumeration.
        assert!(disk::display_name(&[b'x'; 255]).is_some());
        assert!(disk::display_name(&[b'x'; 256]).is_none());
        let mut lib = browser(0);
        finish(&mut lib, json!({"op":"choose","path":root.path()}));
        let page = &lib.view()["page"];
        assert_eq!(page["total"], 1);
        assert_eq!(page["skipped"], 6);
        assert_eq!(page["entries"][0]["name"], "ok");
    }

    #[test]
    fn cached_page_detects_in_place_writes_and_stays_stale_until_refresh() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("clip");
        fs::write(&path, b"old").unwrap();
        let mut lib = browser(10);
        finish(&mut lib, json!({"op":"choose","path":root.path()}));
        let revision = lib.view()["page"]["revision"].clone();
        let page = json!({"op":"page","offset":1,"revision":revision});
        let pending = job(&mut lib, page.clone());
        fs::write(&path, b"changed").unwrap();
        assert_eq!(
            lib.complete(pending.run()).unwrap().error,
            Some("folder_changed")
        );
        assert_eq!(lib.view()["page"]["offset"], 0);
        let late = job(&mut lib, json!({"op":"refresh"})).run();
        local(&mut lib, json!({"op":"cancel"}));
        assert!(lib.complete(late).is_none());
        assert_eq!(line(&mut lib, json!({"op":"up"})).error, Some("at_root"));
        for action in [
            page.clone(),
            review("clip"),
            json!({"op":"enter","name":"x"}),
        ] {
            let failed = line(&mut lib, action);
            assert_eq!(failed.error, Some("folder_changed"));
            assert!(failed.effect.is_none());
        }
        finish(&mut lib, json!({"op":"refresh"}));
        let fresh = lib.view()["page"].clone();
        assert_eq!(fresh["stale"], false);
        assert_ne!(fresh["revision"], revision);
        assert_eq!(fresh["entries"][0]["size"], 7);
        assert_eq!(line(&mut lib, page).error, Some("stale_page"));
        assert_eq!(lib.view()["page"], fresh);
        finish(
            &mut lib,
            json!({"op":"page","offset":1,"revision":fresh["revision"]}),
        );
        assert_eq!(lib.view()["page"]["entries"], json!([]));
        assert_eq!(
            line(&mut lib, json!({"op":"page","offset":2})).error,
            Some("invalid_page")
        );
    }

    #[hegel::test]
    fn pages_partition_one_snapshot_even_with_size_ties(tc: TestCase) {
        let dir = tempfile::tempdir().unwrap();
        let mut expected = Vec::new();
        for (i, size) in tc
            .draw(gs::vecs(gs::integers::<u8>().max_value(6)).max_size(25))
            .into_iter()
            .enumerate()
        {
            let name = format!("📚{i}.EPUB");
            fs::write(dir.path().join(&name), vec![0; usize::from(size)]).unwrap();
            expected.push((Reverse(u64::from(size)), name));
        }
        expected.sort();
        let mut lib = browser(10);
        finish(&mut lib, json!({"op":"choose","path":dir.path()}));
        let revision = lib.view()["page"]["revision"].clone();
        let limit = tc.draw(gs::integers::<usize>().min_value(1).max_value(10));
        let mut seen = Vec::new();
        for offset in (0..=expected.len()).step_by(limit) {
            finish(
                &mut lib,
                json!({"op":"page","offset":offset,"limit":limit,"sort":"size","revision":revision}),
            );
            let page = &lib.view()["page"];
            assert_eq!(page["revision"], revision);
            assert_eq!(page["total"], expected.len());
            let entries = page["entries"].as_array().unwrap();
            assert_eq!(entries.len(), limit.min(expected.len() - offset));
            for entry in entries {
                assert_eq!(entry["kind"], "ebook");
                seen.push((
                    Reverse(entry["size"].as_u64().unwrap()),
                    entry["name"].as_str().unwrap().to_owned(),
                ));
            }
        }
        assert_eq!(seen, expected);
        fs::write(dir.path().join("new"), b"late").unwrap();
        let done = job(&mut lib, json!({"op":"page","offset":0})).run();
        assert_eq!(lib.complete(done).unwrap().error, Some("folder_changed"));
        assert_eq!(lib.view()["page"]["stale"], true);
        assert_eq!(lib.view()["page"]["total"], expected.len());
    }

    #[hegel::test]
    fn windowed_pages_match_a_full_sort_across_jumps_and_ties(tc: TestCase) {
        use std::time::{Duration, UNIX_EPOCH};

        let dir = tempfile::tempdir().unwrap();
        let sizes = tc.draw(
            gs::vecs(gs::integers::<u8>().max_value(3))
                .min_size(101)
                .max_size(115),
        );
        let mut rows = Vec::new();
        for (i, &size) in sizes.iter().enumerate().rev() {
            let (ext, kind) = if i % 3 == 0 {
                ("jpg", "image")
            } else {
                ("mp3", "audio")
            };
            let name = format!("{i}.{ext}");
            let path = dir.path().join(&name);
            fs::write(&path, vec![0; usize::from(size)]).unwrap();
            let modified = u64::from(size % 2) + 1;
            File::open(path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(modified))
                .unwrap();
            rows.push((name, size, modified, kind));
        }
        let mut lib = browser(10);
        lib.limits.window = 50;
        finish(&mut lib, json!({"op":"choose","path":dir.path()}));
        let limit = tc.draw(gs::integers::<usize>().min_value(2).max_value(25));
        let jump = tc.draw(gs::integers::<usize>().max_value(rows.len()));
        for (offset, sort) in [
            (49, "name"),
            (100, "size"),
            (jump, "size"),
            (0, "kind"),
            (rows.len(), "kind"),
            (50, "modified"),
        ] {
            rows.sort();
            match sort {
                "size" => rows.sort_by_key(|row| Reverse(row.1)),
                "modified" => rows.sort_by_key(|row| Reverse(row.2)),
                "kind" => rows.sort_by_key(|row| row.3),
                _ => {}
            }
            let result = line(
                &mut lib,
                json!({"op":"page","offset":offset,"limit":limit,"sort":sort}),
            );
            assert_eq!(result.error, None);
            if let Some(Effect::Work(job)) = result.effect {
                assert_eq!(lib.view()["busy"], "scanning");
                assert_eq!(lib.complete(job.run()).unwrap().error, None);
            }
            let page = &lib.view()["page"];
            assert_eq!(page["total"], rows.len());
            assert_eq!(page["offset"], offset);
            assert_eq!(page["sort"], sort);
            let actual: Vec<_> = page["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["name"].as_str().unwrap())
                .collect();
            let expected: Vec<_> = rows[offset..]
                .iter()
                .take(limit)
                .map(|row| row.0.as_str())
                .collect();
            assert_eq!(actual, expected);
            assert!(lib.folder.as_ref().unwrap().entries.len() <= 50);
        }
    }

    #[test]
    fn failed_page_scans_keep_the_last_page_and_invalidate_review() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..51 {
            fs::write(dir.path().join(format!("{i:02}")), b"a").unwrap();
        }
        let mut lib = browser(10);
        lib.limits = ScanLimits {
            records: 60,
            window: 50,
        };
        finish(&mut lib, json!({"op":"choose","path":dir.path()}));
        finish(&mut lib, json!({"op":"page","offset":50}));
        assert_eq!(line(&mut lib, review("00")).error, Some("unknown_entry"));
        finish(&mut lib, review("50"));
        let mut before = lib.view();
        fs::write(dir.path().join("00"), b"changed").unwrap();
        let done = job(&mut lib, json!({"op":"page","offset":0})).run();
        assert_eq!(lib.complete(done).unwrap().error, Some("folder_changed"));
        before["page"]["stale"] = json!(true);
        assert_eq!(lib.view()["page"], before["page"]);
        let confirm = json!({"op":"confirm","id":before["review"]["id"]});
        assert_eq!(line(&mut lib, confirm).error, Some("stale_review"));
        for i in 0..10 {
            symlink("00", dir.path().join(format!("link{i}"))).unwrap();
        }
        let done = job(&mut lib, json!({"op":"refresh"})).run();
        assert_eq!(lib.complete(done).unwrap().error, Some("folder_too_large"));
        assert_eq!(lib.view()["page"], before["page"]);
        assert!(lib.view()["busy"].is_null());
    }

    #[tokio::test]
    async fn failed_worker_reports_only_if_current_and_runs_the_latest_request() {
        async fn fail(lib: &mut Library) -> JoinError {
            let Effect::Work(work) = lib.start(Busy::Scanning, |_| panic!("scan failure")) else {
                panic!("expected worker");
            };
            lib.scans.spawn_blocking(move || work.run());
            lib.scans.join_next().await.unwrap().err().unwrap()
        }

        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("latest"), b"").unwrap();
        let mut lib = browser(0);
        let failed = fail(&mut lib).await;
        let reply = lib.joined(Err(failed)).unwrap();
        assert_eq!((reply.seq, reply.error), (None, Some("unavailable")));
        assert!(lib.view()["busy"].is_null());

        let failed = fail(&mut lib).await;
        local(&mut lib, json!({"op":"cancel"}));
        assert!(lib.joined(Err(failed)).is_none());

        let failed = fail(&mut lib).await;
        lib.queued = Some(job(&mut lib, json!({"op":"choose","path":dir.path()})));
        assert!(lib.joined(Err(failed)).is_none());
        assert_eq!(lib.view()["busy"], "scanning");
        assert_eq!(lib.next().await, None);
        assert_eq!(lib.view()["page"]["entries"][0]["name"], "latest");
        assert!(lib.view()["busy"].is_null());
    }

    #[hegel::test]
    fn only_the_current_review_can_release_one_offer(tc: TestCase) {
        let dir = tempfile::tempdir().unwrap();
        let bytes = tc.draw(gs::vecs(gs::integers::<u8>()).max_size(128));
        fs::write(dir.path().join("first"), &bytes).unwrap();
        fs::write(dir.path().join("second"), b"other").unwrap();
        let mut lib = browser(128);
        finish(&mut lib, json!({"op":"choose","path":dir.path()}));
        finish(&mut lib, review("first"));
        let first = lib.view()["review"].clone();
        assert_eq!(first["blob"]["id"], blake3::hash(&bytes).to_string());
        assert_eq!(first["blob"]["size"], bytes.len());
        let confirm = json!({"op":"confirm","id":first["id"]});
        let mut current = true;
        for op in tc.draw(gs::vecs(gs::integers::<u8>().max_value(3)).max_size(12)) {
            match op {
                0 => local(&mut lib, json!({"op":"cancel"})),
                1 => finish(&mut lib, review("second")),
                2 => finish(&mut lib, review("first")),
                _ => finish(&mut lib, json!({"op":"refresh"})),
            }
            current = false;
        }
        let result = line(&mut lib, confirm.clone());
        assert_eq!(matches!(result.effect, Some(Effect::Offer(_))), current);
        assert_eq!(line(&mut lib, confirm).error, Some("stale_review"));
    }

    #[tokio::test]
    async fn browse_refresh_review_and_import_only_the_confirmed_bytes() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..300 {
            fs::write(dir.path().join(format!("{i:03}.m4b")), b"book").unwrap();
        }
        let mut lib = browser(200_000);
        finish(&mut lib, json!({"op":"choose","path":dir.path()}));
        assert_eq!(lib.view()["page"]["total"], 300);
        let path = dir.path().join("film.MKV");
        let data = vec![17; 150_003];
        fs::write(&path, &data).unwrap();
        finish(&mut lib, json!({"op":"refresh"}));
        assert_eq!(lib.view()["page"]["total"], 301);
        assert_eq!(
            line(&mut lib, review("film.MKV")).error,
            Some("unknown_entry")
        );
        finish(&mut lib, json!({"op":"page","offset":300}));
        assert_eq!(lib.view()["page"]["entries"][0]["kind"], "video");
        let work = job(&mut lib, review("film.MKV"));
        assert_eq!(lib.view()["busy"], "measuring");
        let done = tokio::task::spawn_blocking(move || work.run())
            .await
            .unwrap();
        assert!(lib.complete(done).unwrap().effect.is_none());
        let view = lib.view();
        assert!(!view.to_string().contains(dir.path().to_str().unwrap()));
        let item = &view["review"];
        assert_eq!(item["filename"], "film.MKV");
        assert_eq!(item["chat"], "#dev");
        assert_eq!(item["recipient"], "b");
        assert_eq!(item["retention"], "separate_approval");
        assert_eq!(item["blob"]["id"], blake3::hash(&data).to_string());
        let redirected = json!({"op":"confirm","id":item["id"],"chat":"#other"});
        let refused = line(&mut lib, redirected);
        assert_eq!(refused.error, Some("invalid_command"));
        assert!(refused.effect.is_none());
        let confirm = json!({"op":"confirm","id":item["id"]});
        let command = json!({"op":"library","seq":9,"action":confirm});
        let busy = lib.line(command, true).unwrap();
        assert_eq!((busy.seq, busy.error), (Some(9), Some("file_busy")));
        assert!(busy.effect.is_none());
        assert_eq!(lib.view()["review"], *item);
        let Some(Effect::Offer(offer)) = line(&mut lib, confirm).effect else {
            panic!()
        };
        assert_eq!(offer.path, path);
        assert_eq!(json!(offer.expected), item["blob"]);
        assert_eq!(offer.id, item["id"]);
        assert_eq!(offer.chat, "#dev");
        assert_eq!(offer.recipient, "b");
        local(&mut lib, json!({"op":"close"}));
        assert!(lib.view()["page"].is_null());

        let store = BlobStore::open(dir.path().join("store")).unwrap();
        let import =
            || store.import_verified(open_file(&offer.path).unwrap(), offer.expected, 200_000);
        fs::write(&path, vec![18; data.len()]).unwrap();
        assert!(import().is_err());
        assert!(store.verify(offer.expected).is_err());
        fs::write(&path, &data).unwrap();
        assert_eq!(import().unwrap(), offer.expected);
        store.verify(offer.expected).unwrap();
    }

    #[test]
    fn cancellation_discards_even_a_finished_job_and_cannot_retarget_a_share() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), b"").unwrap();
        let mut lib = browser(0);
        finish(&mut lib, json!({"op":"choose","path":dir.path()}));
        let late = job(&mut lib, review("a")).run();
        local(&mut lib, json!({"op":"cancel"}));
        let current = job(&mut lib, review("a"));
        assert!(lib.complete(late).is_none());
        assert!(lib.view()["review"].is_null());
        assert_eq!(lib.view()["busy"], "measuring");
        local(&mut lib, json!({"op":"close"}));
        assert!(lib.complete(current.run()).is_none());
        assert!(lib.view()["review"].is_null());
    }

    #[test]
    fn reject_substitutions_and_never_follow_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("folder");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("file");
        fs::write(&path, b"a").unwrap();
        fs::write(dir.join("large"), b"ab").unwrap();
        fs::write(dir.join("unsafe\u{202e}"), b"").unwrap();
        symlink(&path, dir.join("link")).unwrap();
        fs::create_dir(dir.join("subdir")).unwrap();
        let mut lib = browser(1);
        assert!(lib.line(json!({"op":"file"}), false).is_none());
        let choose = json!({"op":"choose","path":dir});
        finish(&mut lib, choose.clone());
        assert_eq!(lib.view()["page"]["total"], 3);
        assert_eq!(lib.view()["page"]["skipped"], 2);
        for (action, error) in [
            (review("link"), "unknown_entry"),
            (review("../file"), "unknown_entry"),
            (review("subdir"), "unknown_entry"),
            (review("large"), "too_large"),
            (
                json!({"op":"review","chat":"#other","name":"file"}),
                "invalid_chat",
            ),
            (
                json!({"op":"review","chat":"#dev","name":"file","recipient":"c"}),
                "invalid_command",
            ),
            (json!({"op":"page","offset":0,"limit":0}), "invalid_page"),
            (json!({"op":"page","offset":u64::MAX}), "invalid_page"),
        ] {
            let failed = line(&mut lib, action);
            assert_eq!(failed.error, Some(error));
            assert!(failed.effect.is_none());
        }
        let work = job(&mut lib, review("file"));
        fs::rename(&path, dir.join("original")).unwrap();
        fs::write(&path, b"b").unwrap();
        assert_eq!(
            lib.complete(work.run()).unwrap().error,
            Some("file_changed")
        );
        assert_eq!(line(&mut lib, review("file")).error, Some("folder_changed"));
        finish(&mut lib, json!({"op":"refresh"}));
        fs::remove_file(&path).unwrap();
        symlink("original", &path).unwrap();
        assert!(open_file(&path).is_err());
        let done = job(&mut lib, review("file")).run();
        assert_eq!(lib.complete(done).unwrap().error, Some("unavailable"));
        assert_eq!(lib.view()["page"]["stale"], true);
        fs::rename(&dir, root.path().join("renamed")).unwrap();
        symlink("renamed", &dir).unwrap();
        assert!(open_file(&dir.join("original")).is_err());
        let done = job(&mut lib, choose).run();
        assert_eq!(lib.complete(done).unwrap().error, Some("invalid_path"));
        assert!(lib.view()["review"].is_null());
    }
}
