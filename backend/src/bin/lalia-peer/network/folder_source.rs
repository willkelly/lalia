//! The private half of a device's folder share. A filesystem event only
//! starts a scan. Only the driver can publish a clean, complete result
//! under a fresh review or this device's signed consent for that root.
use super::*;
use crate::library::tree::{self, Monitor, Snapshot};
use lalia::blob::network::{ReviewArchive, ReviewIndexes, ReviewedSource};
use lalia_core::folders::{self, Entry, Listing};
use std::time::{Duration, Instant};

const CONFIG: &str = "network.folder";
// Hex-encoded frame plus the escaped absolute path and policy.
const MAX_CONFIG: u64 = 2 * folders::MAX_WIRE as u64 + 32 * 1024;
const SCAN_ERROR: &str =
    "Could not read or watch the entire folder. Check access and folder limits, then rescan.";
const SCAN_LIMIT: &str = "This folder exceeds the listing limits. Try a smaller subfolder (up to 4,096 files, 32 levels and 1 MiB of paths).";
const WATCH_LIMIT: &str = "Linux has no more file watches available. Close other folder watchers and rescan, or choose a smaller folder.";
const INDEX_FULL: &str =
    "Not enough space for the folder index. Free space on the Lalia profile drive and rescan.";
const INDEX_READ_ONLY: &str =
    "The Lalia profile drive is read-only. Make it writable and rescan the folder.";
const INDEX_UNSUPPORTED: &str =
    "The Lalia profile drive needs to support anonymous temporary files for this folder.";
const LOST: &str = "Could not verify the saved folder. Choose the folder again to share it.";
const SAVE_ERROR: &str =
    "Could not save the folder approval. Check storage and rescan before publishing changes.";
const ROOT_CHANGED: &str =
    "Could not verify the original folder. Stop sharing and choose the folder again.";
const WRITING: &str = "A file is open for writing. Waiting for it to close before publishing.";
const UNVERIFIED: &str = "Could not check for open writers. Review the changes manually or rescan.";

// Only this device retains its approval. Bind the private root path to the
// approved tree on a separate topic from live announcements.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    root: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    policy: Option<Policy>,
    approval: String,
}

impl Binding {
    fn read(file: fs::File) -> Option<Self> {
        use std::io::Read;
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > MAX_CONFIG {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    root_id: Id,
    auto_publish: bool,
}

fn binding(root: &Path, policy: Option<Policy>) -> Id {
    let path = root.as_os_str().as_encoded_bytes();
    let Some(policy) = policy else {
        // Existing approvals are manual only.
        return blake3::derive_key("lalia/local/folder", path);
    };
    let mut hash = blake3::Hasher::new_derive_key("lalia/local/folder/policy");
    hash.update(&[u8::from(policy.auto_publish)]);
    hash.update(&policy.root_id);
    hash.update(path);
    *hash.finalize().as_bytes()
}

// Keep the old file at the staging name until the new directory entry
// is durable. Never roll back an opt-out to a signed opt-in.
fn install(
    path: &Path,
    staged: tempfile::NamedTempFile,
    revoking: bool,
    sync: impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    if revoking {
        staged.persist(path).map_err(|e| e.error)?;
        return sync();
    }
    #[cfg(target_os = "linux")]
    if path.try_exists()? {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        if !path.symlink_metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        renameat_with(CWD, staged.path(), CWD, path, RenameFlags::EXCHANGE)?;
        if let Err(error) = sync() {
            if fs::rename(staged.path(), path).is_err() {
                fs::remove_file(path)?;
            }
            sync()?;
            return Err(error);
        }
        return Ok(());
    }
    staged.persist_noclobber(path).map_err(|e| e.error)?;
    if let Err(error) = sync() {
        fs::remove_file(path)?;
        sync()?;
        return Err(error);
    }
    Ok(())
}

const MEMORY_FILES: usize = 1024;

struct Measurements {
    data: Records,
    count: usize,
    bytes: u64,
}

enum Records {
    Memory(BTreeMap<usize, Arc<ReviewedSource>>),
    Disk(ReviewArchive),
}

impl Measurements {
    fn new(indexes: &ReviewIndexes, snapshot: &Snapshot, previous: &Cache) -> io::Result<Self> {
        // Never keep readers from older archives in the memory table:
        // shrinking and growing repeatedly must not pin generations.
        let archived = previous
            .0
            .as_deref()
            .is_some_and(|(_, prior)| matches!(prior.data, Records::Disk(_)));
        let data = if snapshot.count > MEMORY_FILES || (archived && snapshot.count != 0) {
            Records::Disk(ReviewArchive::new(indexes, snapshot.slots())?)
        } else {
            Records::Memory(BTreeMap::new())
        };
        Ok(Self {
            data,
            count: 0,
            bytes: 0,
        })
    }

    fn get(&self, i: usize) -> io::Result<Option<Arc<ReviewedSource>>> {
        match &self.data {
            Records::Memory(map) => Ok(map.get(&i).filter(|s| !s.damaged()).cloned()),
            Records::Disk(table) => Ok(table.get(i)?.map(Arc::new)),
        }
    }

    fn insert(
        &mut self,
        i: usize,
        source: Arc<ReviewedSource>,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<()> {
        let size = source.object().size;
        match &mut self.data {
            Records::Memory(map) => {
                if map.insert(i, source).is_some() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            Records::Disk(table) => table.insert(i, &source, cancelled)?,
        }
        self.count += 1;
        self.bytes += size;
        Ok(())
    }

    fn damaged(&self) -> bool {
        match &self.data {
            Records::Memory(map) => map.values().any(|s| s.damaged()),
            Records::Disk(table) => table.damaged(),
        }
    }

    // Merge the two component-ordered snapshots. An insertion can shift
    // every ordinal; only the same path and full stamp permit reuse.
    fn reuse(
        &mut self,
        snapshot: &Snapshot,
        previous: &Cache,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<()> {
        let Some((old, sources)) = previous.0.as_deref() else {
            return Ok(());
        };
        let mut prior = old.files();
        let mut head = prior.next().transpose()?;
        for row in snapshot.files() {
            let (i, path, stamp) = row?;
            while let Some((j, name, previous_stamp)) = &head {
                if cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                match name.split('/').cmp(path.split('/')) {
                    std::cmp::Ordering::Greater => break,
                    std::cmp::Ordering::Equal => {
                        if stamp == *previous_stamp {
                            let source = match &sources.data {
                                Records::Memory(_) => sources.get(*j)?,
                                Records::Disk(table) => table.reusable(*j)?.map(Arc::new),
                            };
                            if let Some(source) = source {
                                self.insert(i, source, &cancelled)?;
                            }
                        }
                        head = prior.next().transpose()?;
                        break;
                    }
                    std::cmp::Ordering::Less => head = prior.next().transpose()?,
                }
            }
            if head.is_none() {
                break;
            }
        }
        Ok(())
    }
}

// Only files that finished measurement and verification have a source.
// Even on a retry, a new watched traversal must match their full stamps.
#[derive(Default)]
struct Cache(Option<Box<(Snapshot, Measurements)>>);

struct Scan {
    snapshot: Snapshot,
    sources: Measurements,
    monitor: Monitor,
    visible: Option<Arc<Listing>>,
    auto_problem: Option<&'static str>,
}

impl Scan {
    fn into_cache(self) -> Cache {
        Cache(Some(Box::new((self.snapshot, self.sources))))
    }
}

enum ScanError {
    Dirty(Cache),
    Failed(&'static str),
}

type ScanResult = std::result::Result<(Scan, Option<Review>), ScanError>;

struct Worker {
    progress: watch::Receiver<Option<Progress>>,
    pace: tokio::time::Interval,
    task: tokio::task::JoinHandle<ScanResult>,
}

// Keep the latest observation even if the next read blocks. Pace the
// desktop on the receiving side; never queue a snapshot per file or MiB.
#[derive(Serialize)]
struct Progress {
    phase: &'static str,
    name: String,
    path: String,
    count: usize,
    bytes: u64,
    done: usize,
    done_bytes: u64,
    seconds: Option<u64>,
}

impl Progress {
    fn new(phase: &'static str, snapshot: &Snapshot, path: &str) -> Self {
        Self {
            phase,
            name: snapshot.name.clone(),
            path: path.to_owned(),
            count: snapshot.count,
            bytes: snapshot.bytes,
            done: 0,
            done_bytes: 0,
            seconds: None,
        }
    }
}

fn estimate(elapsed: Duration, cached: u64, done: u64, total: u64) -> Option<u64> {
    let measured = done.checked_sub(cached)?;
    let left = total.checked_sub(done)?;
    if elapsed.as_secs() == 0 || measured == 0 || left == 0 {
        return None;
    }
    let seconds = elapsed
        .as_millis()
        .checked_mul(u128::from(left))?
        .div_ceil(u128::from(measured) * 1000);
    u32::try_from(seconds).ok().map(u64::from)
}

fn index_error(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => INDEX_FULL,
        io::ErrorKind::ReadOnlyFilesystem => INDEX_READ_ONLY,
        io::ErrorKind::Unsupported => INDEX_UNSUPPORTED,
        _ => SCAN_ERROR,
    }
}

fn scan(
    indexes: &ReviewIndexes,
    root: &Path,
    approved: Option<&Arc<Listing>>,
    expected_root: Option<Id>,
    previous: Cache,
    stopped: impl Fn() -> bool,
    progress: &mut dyn FnMut(Progress),
) -> ScanResult {
    let monitor = Monitor::new(indexes).map_err(|_| ScanError::Failed(SCAN_ERROR))?;
    let cancelled = || stopped() || monitor.dirty().unwrap_or(true);
    let snapshot = match monitor.scan(root, cancelled, &mut |snapshot, path| {
        progress(Progress::new("discover", snapshot, path));
    }) {
        Ok(snapshot) => snapshot,
        // inotify_add_watch returns ENOSPC when the user's watch quota
        // is exhausted. Retrying a dirty scan cannot free that quota.
        Err(e) if tree::watch_limit(&e) => {
            return Err(ScanError::Failed(WATCH_LIMIT));
        }
        Err(_) if monitor.dirty().unwrap_or(false) => return Err(ScanError::Dirty(previous)),
        Err(e) if e.kind() == io::ErrorKind::FileTooLarge => {
            return Err(ScanError::Failed(SCAN_LIMIT));
        }
        Err(e) => return Err(ScanError::Failed(index_error(e))),
    };
    if expected_root.is_some() && expected_root != snapshot.root_id {
        return Err(ScanError::Failed(ROOT_CHANGED));
    }
    let mut sources = Measurements::new(indexes, &snapshot, &previous)
        .map_err(|e| ScanError::Failed(index_error(e)))?;
    if let Err(e) = sources.reuse(&snapshot, &previous, cancelled) {
        if e.kind() == io::ErrorKind::Interrupted && monitor.dirty().unwrap_or(false) {
            return Err(ScanError::Dirty(previous));
        }
        return Err(ScanError::Failed(index_error(e)));
    }
    drop(previous);
    let result = (|| {
        let listing = measure(
            indexes,
            &snapshot,
            approved.map(Arc::as_ref),
            &mut sources,
            cancelled,
            progress,
        )?;
        let (review, visible) = Review::diff(approved, listing);
        let mut auto_problem = None;
        if expected_root.is_some()
            && let Some(review) = &review
        {
            // The same queue covers both full traversals, measurement and
            // the final commit. Never approve a prefix from a partial write.
            let mut verify = |path: &str| {
                progress(Progress {
                    done: snapshot.count,
                    done_bytes: snapshot.bytes,
                    ..Progress::new("verify", &snapshot, path)
                })
            };
            monitor
                .recheck(&snapshot, cancelled, &mut verify)
                .map_err(index_error)?;
            for row in &review.rows {
                if let Row::New(i, _) = row {
                    let path = &review.listing.entries[*i].path;
                    verify(path);
                    if cancelled() {
                        return Err(SCAN_ERROR);
                    }
                    let file = snapshot.open(path).map_err(|_| SCAN_ERROR)?;
                    if let Err(error) = tree::check_writer(file) {
                        auto_problem = Some(if error.kind() == io::ErrorKind::WouldBlock {
                            WRITING
                        } else {
                            UNVERIFIED
                        });
                        break;
                    }
                }
            }
        }
        Ok((review, visible, auto_problem))
    })();
    if monitor.dirty().map_err(|_| ScanError::Failed(SCAN_ERROR))? {
        return Err(ScanError::Dirty(Cache(Some(Box::new((snapshot, sources))))));
    }
    let (review, visible, auto_problem) = result.map_err(ScanError::Failed)?;
    Ok((
        Scan {
            snapshot,
            sources,
            monitor,
            visible,
            auto_problem,
        },
        review,
    ))
}

fn measure(
    indexes: &ReviewIndexes,
    snapshot: &Snapshot,
    approved: Option<&Listing>,
    sources: &mut Measurements,
    cancelled: impl Fn() -> bool,
    progress: &mut dyn FnMut(Progress),
) -> std::result::Result<Listing, &'static str> {
    let started = Instant::now();
    let cached = sources.bytes;
    let mut ready = cached;
    let mut entries = Vec::with_capacity(snapshot.count);
    for row in snapshot.files() {
        let (i, path, stamp) = row.map_err(index_error)?;
        if cancelled() {
            return Err(SCAN_ERROR);
        }
        let source = if let Some(source) = sources.get(i).map_err(index_error)? {
            source
        } else {
            let prior = approved.and_then(|old| {
                let index = old
                    .entries
                    .binary_search_by(|entry| entry.path.cmp(&path))
                    .ok()?;
                let entry = &old.entries[index];
                (entry.file.size == stamp.size()).then_some((&entry.file, entry.digest))
            });
            let mut report = |done_bytes| {
                progress(Progress {
                    done: sources.count,
                    done_bytes,
                    seconds: estimate(started.elapsed(), cached, done_bytes, snapshot.bytes),
                    ..Progress::new("measure", snapshot, &path)
                })
            };
            report(ready);
            let mut measure = |expected: Option<_>| {
                let file = snapshot.open(&path)?;
                // An approved object needs two passes. A changed plaintext
                // replaces the second pass with a fresh seal. Count each
                // file only once, including when estimating time remaining.
                let fresh = expected.is_none();
                let source = indexes.measure_candidate(
                    file.try_clone()?,
                    stamp.size(),
                    expected,
                    &mut |n| {
                        if cancelled() {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                        let done_bytes = ready
                            + match (prior.is_some(), fresh) {
                                (true, true) => (stamp.size() + n) / 2,
                                (true, false) => n / 2,
                                (false, _) => n,
                            };
                        report(done_bytes);
                        Ok(())
                    },
                )?;
                snapshot.verify(&path, &file)?;
                Ok::<_, io::Error>(source)
            };
            let source = match measure(prior) {
                Ok(None) if !cancelled() => measure(None),
                result => result,
            }
            .map_err(index_error)?
            .ok_or(SCAN_ERROR)?;
            let source = Arc::new(source);
            sources
                .insert(i, source.clone(), &cancelled)
                .map_err(index_error)?;
            ready += stamp.size();
            source
        };
        entries.push(Entry {
            path,
            file: source.object().clone(),
            digest: source.digest(),
        });
    }
    // The legacy inline wire format uses flat path order, while the scan
    // and paged trees keep a directory's entire subtree together.
    entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(Listing {
        name: snapshot.name.clone(),
        entries,
    })
}

struct Review {
    id: String,
    offset: usize,
    added: usize,
    changed: usize,
    removed: usize,
    listing: Arc<Listing>,
    rows: Vec<Row>,
}

// Reuse the approved listing for unchanged and removed paths. Materialize
// JSON only for the visible page, never for an entire unchanged subtree.
enum Row {
    New(usize, &'static str),
    Prior(usize, &'static str),
}

impl Review {
    fn diff(old: Option<&Arc<Listing>>, listing: Listing) -> (Option<Self>, Option<Arc<Listing>>) {
        // Both inputs are in strict path order.
        let mut prior = old
            .into_iter()
            .flat_map(|l| &l.entries)
            .enumerate()
            .peekable();
        let mut added = 0;
        let mut changed = 0;
        let mut rows = Vec::new();
        let mut removed = Vec::new();
        let mut unchanged = Vec::new();
        for (index, new) in listing.entries.iter().enumerate() {
            while let Some((i, _)) = prior.next_if(|(_, entry)| entry.path < new.path) {
                removed.push(Row::Prior(i, "removed"));
            }
            if let Some((i, entry)) = prior.next_if(|(_, entry)| entry.path == new.path) {
                if entry == new {
                    unchanged.push(i);
                } else {
                    changed += 1;
                    rows.push(Row::New(index, "changed"));
                }
            } else {
                added += 1;
                rows.push(Row::New(index, "added"));
            }
        }
        removed.extend(prior.map(|(i, _)| Row::Prior(i, "removed")));
        if rows.is_empty() && removed.is_empty() && old.is_some_and(|o| o.name == listing.name) {
            return (None, old.cloned());
        }
        let visible = old.map(|old| {
            if old.entries.len() == unchanged.len() {
                return old.clone();
            }
            Arc::new(Listing {
                name: old.name.clone(),
                entries: unchanged.iter().map(|&i| old.entries[i].clone()).collect(),
            })
        });
        let count = removed.len();
        rows.append(&mut removed);
        rows.extend(unchanged.into_iter().map(|i| Row::Prior(i, "unchanged")));
        (
            Some(Self {
                id: hex::encode(rand::random::<Id>()),
                offset: 0,
                added,
                changed,
                removed: count,
                listing: Arc::new(listing),
                rows,
            }),
            visible,
        )
    }
}

#[derive(Default)]
pub(super) struct Source {
    indexes: Option<ReviewIndexes>,
    pub(super) revision: Option<Id>,
    pub(super) root: Option<PathBuf>,
    policy: Option<Policy>,
    pub(super) approved: Option<Arc<Listing>>,
    current: Option<Scan>,
    worker: Option<Worker>,
    review: Option<Review>,
    pub(super) problem: Option<&'static str>,
}

impl Source {
    pub(super) fn load(&mut self, dir: &Path, genesis: Id, endpoint: Id, key: &SigningKey) {
        if self.indexes.is_some() {
            return;
        }
        self.indexes = Some(ReviewIndexes::new(dir));
        let file = match fs::File::open(dir.join(CONFIG)) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return,
            Err(_) => {
                self.problem = Some(LOST);
                return;
            }
        };
        let restore = || {
            let saved = Binding::read(file)?;
            let listing = folders::restore(
                key.verifying_key().to_bytes(),
                genesis,
                endpoint,
                binding(&saved.root, saved.policy),
                &hex::decode(saved.approval).ok()?,
            )
            .ok()?;
            let revision = folders::revision(&listing).ok()?;
            Some((saved.root, saved.policy, revision, listing))
        };
        let Some((root, policy, revision, listing)) = restore() else {
            self.problem = Some(LOST);
            return;
        };
        self.root = Some(root);
        self.policy = policy;
        self.revision = Some(revision);
        self.approved = Some(Arc::new(listing));
        self.start();
    }

    pub(super) fn choose(&mut self, path: PathBuf) -> Result<()> {
        if self.indexes.is_none() {
            return Err("folder_unavailable".into());
        }
        if self.revision.is_some() || self.worker.is_some() || self.review.is_some() {
            return Err("folder_busy".into());
        }
        if !path.is_absolute() || path.file_name().is_none() {
            return Err("invalid_path".into());
        }
        self.root = Some(path);
        self.start();
        Ok(())
    }

    pub(super) fn rescan(&mut self) -> Result<()> {
        if self.worker.is_some() || self.root.is_none() {
            return Err("folder_unavailable".into());
        }
        self.start();
        Ok(())
    }

    fn start(&mut self) {
        self.start_with(Cache::default());
    }

    fn start_with(&mut self, cache: Cache) {
        self.problem = None;
        self.review = None;
        let root = self.root.clone().unwrap();
        let indexes = self.indexes.clone().unwrap();
        let approved = self.approved.clone();
        let expected_root = self.policy.filter(|p| p.auto_publish).map(|p| p.root_id);
        let previous = self.current.take();
        let (tx, progress) = watch::channel(None);
        self.worker = Some(Worker {
            progress,
            pace: tokio::time::interval(Duration::from_millis(250)),
            task: tokio::task::spawn_blocking(move || {
                // Retire invalidated watches on the worker before installing
                // a complete new set. A dirty worker returns only its cache.
                let cache = previous.map_or(cache, Scan::into_cache);
                scan(
                    &indexes,
                    &root,
                    approved.as_ref(),
                    expected_root,
                    cache,
                    || tx.is_closed(),
                    &mut |update| {
                        tx.send_replace(Some(update));
                    },
                )
            }),
        });
    }

    pub(super) fn cancel(&mut self) {
        if self.revision.is_none() {
            *self = Self::default();
        } else {
            self.review = None;
            if self.worker.take().is_some() {
                self.problem = Some("Folder scan cancelled. Rescan to resume serving files.");
            }
        }
    }

    pub(super) fn progress(&self) -> Option<Value> {
        self.worker
            .as_ref()?
            .progress
            .borrow()
            .as_ref()
            .map(|p| json!(p))
    }

    /// False for an intermediate update within the same scan.
    pub(super) async fn update(&mut self) -> bool {
        if let Some(worker) = &mut self.worker {
            let result = tokio::select! {
                biased;
                result = &mut worker.task => result,
                Ok(()) = async {
                    worker.pace.tick().await;
                    worker.progress.changed().await
                } => {
                    worker.pace.reset();
                    return false;
                },
            };
            self.worker = None;
            match result.unwrap_or(Err(ScanError::Failed(SCAN_ERROR))) {
                Err(ScanError::Dirty(cache)) => self.start_with(cache),
                Ok((scan, review)) => {
                    // An old path-only approval can acquire a directory
                    // identity after verifying the exact approved listing.
                    if self.policy.is_none() && review.is_none() {
                        self.policy = scan.snapshot.root_id.map(|root_id| Policy {
                            root_id,
                            auto_publish: false,
                        });
                    }
                    self.review = review;
                    if self.auto_publish() {
                        self.problem = scan.auto_problem;
                    }
                    self.current = Some(scan);
                }
                Err(ScanError::Failed(problem)) => self.problem = Some(problem),
            }
        } else if let Some(current) = self.current.as_mut() {
            let changed = tokio::select! {
                result = current.monitor.changed() => result,
                () = self.indexes.as_ref().unwrap().damaged() => {
                    // A late reader may have reported a retired measurement.
                    if !current.sources.damaged() {
                        return true;
                    }
                    Ok(())
                }
            };
            if changed.is_ok() {
                self.start();
            } else {
                self.current = None;
                self.review = None;
                self.problem = Some(SCAN_ERROR);
            }
        } else {
            std::future::pending().await
        }
        true
    }

    pub(super) fn busy(&self) -> bool {
        self.worker.is_some()
    }

    /// Only expose entries that are still identical to the approval.
    /// Check the queue even before the driver has selected the change.
    pub(super) fn visible(&self) -> Option<Arc<Listing>> {
        let scan = self.current.as_ref()?;
        if scan.monitor.dirty().ok()? {
            return None;
        }
        scan.visible.clone()
    }

    pub(super) fn page(&mut self, id: &str, offset: usize) -> Result<()> {
        let review = self
            .review
            .as_mut()
            .filter(|r| r.id == id)
            .ok_or("stale_review")?;
        if offset > review.rows.len() {
            return Err("invalid_page".into());
        }
        review.offset = offset;
        Ok(())
    }

    pub(super) fn view(&self) -> Option<Value> {
        let review = self.review.as_ref()?;
        let snapshot = &self.current.as_ref()?.snapshot;
        let entries: Vec<_> = review
            .rows
            .iter()
            .skip(review.offset)
            .take(PAGE)
            .map(|row| {
                let (entry, change) = match row {
                    Row::New(i, change) => (&review.listing.entries[*i], change),
                    Row::Prior(i, change) => (&self.approved.as_ref().unwrap().entries[*i], change),
                };
                json!({"path":entry.path,"size":entry.file.size,"change":change})
            })
            .collect();
        Some(json!({
            "id":review.id,"name":snapshot.name,"count":snapshot.count,"bytes":snapshot.bytes,
            "skipped":snapshot.skipped,"added":review.added,"changed":review.changed,
            "removed":review.removed,"offset":review.offset,"total":review.rows.len(),
            "entries":entries
        }))
    }

    pub(super) fn auto_publish(&self) -> bool {
        self.policy.is_some_and(|p| p.auto_publish)
    }

    pub(super) fn set_auto_publish(
        &mut self,
        enabled: bool,
        dir: &Path,
        genesis: Id,
        endpoint: Id,
        key: &SigningKey,
    ) -> Result<()> {
        let mut policy = self.policy.ok_or("folder_unavailable")?;
        if enabled && self.check_scan()?.snapshot.root_id != Some(policy.root_id) {
            return Err("folder_changed".into());
        }
        policy.auto_publish = enabled;
        // Disable even when the root is inaccessible. A failed write
        // must not rearm the running publisher or silently leave a
        // restorable opt-in when the old file can still be removed.
        let result = self.persist(None, Some(policy), dir, genesis, endpoint, key);
        if !enabled && matches!(self.problem, Some(WRITING | UNVERIFIED)) {
            self.problem = None;
        }
        if !enabled && result.is_err() {
            self.policy = Some(policy);
            let path = dir.join(CONFIG);
            if let Ok(file) = fs::File::open(&path)
                && let Some(saved) = Binding::read(file)
                && saved.policy.is_some_and(|p| p.auto_publish)
                && fs::remove_file(path).is_ok()
            {
                fs::File::open(dir)?.sync_all()?;
                return Err("Could not save the change. The saved approval was removed to keep automatic publishing off.".into());
            }
            return Err(
                "Could not save the change. Try again before restarting to keep automatic publishing off."
                    .into(),
            );
        }
        result?;
        if enabled && self.review.is_some() {
            // A pending manual review has had only one metadata pass.
            self.start();
        }
        Ok(())
    }

    pub(super) fn publish_if_ready(
        &mut self,
        dir: &Path,
        genesis: Id,
        endpoint: Id,
        key: &SigningKey,
    ) {
        if !self.auto_publish() || self.problem.is_some() || self.review.is_none() {
            return;
        }
        // Only an automatic scan with two clean passes can reach here.
        if self.publish(true, dir, genesis, endpoint, key).is_err() && !self.busy() {
            self.problem = Some(SAVE_ERROR);
        }
    }

    #[cfg(test)]
    pub(super) fn confirm(
        &mut self,
        id: &str,
        dir: &Path,
        genesis: Id,
        endpoint: Id,
        key: &SigningKey,
    ) -> Result<()> {
        self.confirm_with_auto(id, false, dir, genesis, endpoint, key)
    }

    pub(super) fn confirm_with_auto(
        &mut self,
        id: &str,
        auto_publish: bool,
        dir: &Path,
        genesis: Id,
        endpoint: Id,
        key: &SigningKey,
    ) -> Result<()> {
        if self.review.as_ref().is_none_or(|r| r.id != id) {
            return Err("stale_review".into());
        }
        if !auto_publish && self.auto_publish() {
            // Revoke consent for the old listing first. If committing the
            // new one fails, even the rollback copy must be manual.
            self.set_auto_publish(false, dir, genesis, endpoint, key)?;
        }
        self.publish(auto_publish, dir, genesis, endpoint, key)
    }

    fn check_scan(&mut self) -> Result<&Scan> {
        let scan = self.current.as_ref().ok_or("folder_unavailable")?;
        let root = self.root.as_deref().ok_or("folder_unavailable")?;
        if scan.snapshot.verify_root(root).is_err() || scan.monitor.dirty().unwrap_or(true) {
            self.start();
            return Err("folder_changed".into());
        }
        Ok(self.current.as_ref().unwrap())
    }

    fn publish(
        &mut self,
        auto_publish: bool,
        dir: &Path,
        genesis: Id,
        endpoint: Id,
        key: &SigningKey,
    ) -> Result<()> {
        let scan = self.check_scan()?;
        let policy = scan.snapshot.root_id.map(|root_id| Policy {
            root_id,
            auto_publish,
        });
        if auto_publish && policy.is_none() {
            return Err("folder_unavailable".into());
        }
        let listing = self.review.as_ref().ok_or("stale_review")?.listing.clone();
        self.persist(Some(listing), policy, dir, genesis, endpoint, key)
    }

    // A toggle signs the existing listing. A new approval replaces it
    // only once both the staged file and its directory are synced.
    fn persist(
        &mut self,
        update: Option<Arc<Listing>>,
        policy: Option<Policy>,
        dir: &Path,
        genesis: Id,
        endpoint: Id,
        key: &SigningKey,
    ) -> Result<()> {
        let listing = update
            .as_deref()
            .or(self.approved.as_deref())
            .ok_or("folder_unavailable")?;
        let revision = folders::revision(listing).map_err(|_| "invalid_folder")?;
        let root = self.root.clone().ok_or("stale_review")?;
        let needs_scan = update.is_some() || policy.is_some_and(|p| p.auto_publish);
        if needs_scan && dir.starts_with(&root) {
            return Err("invalid_path".into());
        }
        let approval = folders::approve(key, genesis, endpoint, binding(&root, policy), listing)
            .map_err(|_| "invalid_folder")?;
        let binding = Binding {
            root,
            policy,
            approval: hex::encode(approval),
        };
        let path = dir.join(CONFIG);
        let bytes = serde_json::to_vec(&binding)?;
        if bytes.len() as u64 > MAX_CONFIG {
            return Err("invalid_folder".into());
        }
        let directory = fs::File::open(dir)?;
        let staged = stage(&path, &bytes)?;
        if needs_scan {
            self.check_scan()?;
        }
        let revoking = self.auto_publish() && !policy.is_some_and(|p| p.auto_publish);
        install(&path, staged, revoking, || directory.sync_all())?;
        self.policy = policy;
        if let Some(listing) = update {
            self.review = None;
            self.problem = None;
            self.current.as_mut().unwrap().visible = Some(listing.clone());
            self.approved = Some(listing);
            self.revision = Some(revision);
        }
        Ok(())
    }

    pub(super) fn stopped(&mut self, dir: &Path) -> io::Result<()> {
        *self = Self {
            indexes: Some(ReviewIndexes::new(dir)),
            ..Self::default()
        };
        match fs::remove_file(dir.join(CONFIG)) {
            Ok(()) => fs::File::open(dir)?.sync_all(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub(super) fn open(
        &self,
        revision: Id,
        entry: &Entry,
    ) -> Option<(fs::File, Arc<ReviewedSource>)> {
        let visible = self.visible()?;
        let index = visible
            .entries
            .binary_search_by(|e| e.path.cmp(&entry.path))
            .ok()?;
        if self.revision != Some(revision) || &visible.entries[index] != entry {
            return None;
        }
        let scan = self.current.as_ref()?;
        let (i, _) = scan.snapshot.stamp(&entry.path).ok()??;
        let source = scan.sources.get(i).ok()??;
        if source.object() != &entry.file || source.digest() != entry.digest {
            return None;
        }
        Some((scan.snapshot.open(&entry.path).ok()?, source))
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "folder_source/tests.rs"]
mod tests;
