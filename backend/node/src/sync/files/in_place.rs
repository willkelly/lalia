//! Files of the person that are given from where they lie, without a copy
//! (`doc/design/files.md` 6). The person can change them at any time. So a
//! file is opened anew for each block and compared, and each piece is proven
//! against its hash before it is used or goes out.
use bao_tree::io::EncodeError;
use bao_tree::io::fsm::encode_ranges_validated;
use bao_tree::io::outboard::PreOrderOutboard;
use bao_tree::io::sync::CreateOutboard;
use bao_tree::{BaoTree, BlockSize, ChunkRanges};
use bytes::Bytes as Buffer;
use iroh_io::{AsyncSliceReader, AsyncStreamWriter};
use lalia_core::{OwnPath, PathState};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::time::Duration;
use tokio::sync::{OwnedRwLockReadGuard, Semaphore};
use tokio::task::JoinHandle;

use super::fetch::percent;
use super::*;
use crate::sync::folders::walk::Original;

mod identity;
use identity::Identity;

/// So much is read while the file is open.
const BLOCK: u64 = 1 << 20;
/// So many reads of one disk may be out. If they all hang, only what lies on
/// this disk waits.
const TURNS: usize = 4;
/// What one check value stands for: 16 chunks of 1 KiB.
const GROUP: BlockSize = BlockSize::from_chunk_log(4);
pub(super) const CHANGED: &str = "This file has changed. Choose it again.";

/// One at a time for each key, in the order in which they came.
pub(in crate::sync) struct Lanes<K>(Mutex<BTreeMap<K, Arc<tokio::sync::Mutex<()>>>>);

impl<K> Default for Lanes<K> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<K: Ord> Lanes<K> {
    pub(in crate::sync) async fn enter(&self, key: K) -> tokio::sync::OwnedMutexGuard<()> {
        let lane = {
            let mut lanes = locked(&self.0);
            // Those that somebody is in or waits for.
            lanes.retain(|_, lane| Arc::strong_count(lane) > 1);
            lanes.entry(key).or_default().clone()
        };
        lane.lock_owned().await
    }
}

/// On a thread that nothing waits for, also not the end of the app: a disk
/// that is gone can hold it as long as it likes.
pub(in crate::sync) async fn apart<T: Send + 'static>(
    run: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    let (answer, done) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("lalia-disk".into())
        // Nobody may wait for it any more.
        .spawn(move || answer.send(run()).ok())?;
    Ok(done.await?)
}

#[derive(Default)]
pub(super) struct Disks(Mutex<BTreeMap<String, Arc<Semaphore>>>);

impl Disks {
    /// In its turn on this disk, on a thread of its own.
    pub(super) async fn on<T: Send + 'static>(
        &self,
        disk: &str,
        before: impl FnOnce() + Send + 'static,
        run: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T> {
        let turns = {
            let mut disks = locked(&self.0);
            let turns = disks.entry(disk.to_owned());
            turns
                .or_insert_with(|| Arc::new(Semaphore::new(TURNS)))
                .clone()
        };
        let turn = turns.acquire_owned().await?;
        apart(move || {
            before();
            let result = run();
            drop(turn);
            result
        })
        .await
    }
}

/// Opening a pipe could wait for ever.
pub(super) fn open_plain(path: &Path) -> io::Result<std::fs::File> {
    plain(path).map(|(file, _)| file)
}

fn plain(path: &Path) -> io::Result<(std::fs::File, std::fs::Metadata)> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed());
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(ErrorKind::IsADirectory, "not a plain file"));
    }
    Ok((file, meta))
}

/// Size and time of change of the opened file.
fn mark(file: &std::fs::File) -> io::Result<(u64, i64)> {
    marked(&file.metadata()?)
}

fn marked(meta: &std::fs::Metadata) -> io::Result<(u64, i64)> {
    Ok((meta.len(), modified(meta.modified()?)))
}

fn modified(time: std::time::SystemTime) -> i64 {
    let nanos = |d: Duration| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX);
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(after) => nanos(after),
        Err(before) => -nanos(before.duration()),
    }
}

/// The folder where the disk of this path begins, as far as the path exists.
#[cfg(unix)]
pub(crate) fn disk_of(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let device = |at: &Path| Some(std::fs::metadata(at).ok()?.dev());
    let mut above = path.ancestors().skip(1);
    let (mut start, own) = above.find_map(|at| Some((at, device(at)?)))?;
    for at in above {
        if device(at) != Some(own) {
            break;
        }
        start = at;
    }
    Some(start.to_owned())
}

#[cfg(not(unix))]
pub(crate) fn disk_of(path: &Path) -> Option<PathBuf> {
    let root = path.ancestors().last()?;
    std::fs::metadata(root).ok()?;
    Some(root.to_owned())
}

fn open_saved(path: &Path) -> io::Result<(std::fs::File, std::fs::Metadata)> {
    #[cfg(windows)]
    {
        let file = folders::walk::open_local(path)?;
        let meta = file.metadata()?;
        Ok((file, meta))
    }
    #[cfg(unix)]
    {
        plain(path)
    }
}

fn opened(at: &OwnPath) -> Result<(std::fs::File, std::fs::Metadata), PathState> {
    let path = Path::new(&at.path);
    // An earlier version could have indexed this path.
    if folders::walk::in_library(path) {
        return Err(PathState::Changed);
    }
    match open_saved(path) {
        Ok(pair) => Ok(pair),
        Err(error) => {
            let kind = error.kind();
            let gone = matches!(kind, ErrorKind::NotFound | ErrorKind::NotADirectory);
            let on_disk = || disk_of(path).is_some_and(|disk| disk == Path::new(&at.disk));
            let changed = matches!(kind, ErrorKind::IsADirectory | ErrorKind::InvalidData)
                || gone && on_disk();
            Err(if changed {
                PathState::Changed
            } else {
                PathState::Away
            })
        }
    }
}

fn open_same(at: &OwnPath) -> Result<std::fs::File, PathState> {
    let (file, meta) = opened(at)?;
    if marked(&meta).map_err(|_| PathState::Away)? != (at.size, at.time) {
        return Err(PathState::Changed);
    }
    Ok(file)
}

struct Version {
    mark: (u64, i64),
    identity: Identity,
}

/// One failed content proof per hash and path, for this run only.
#[derive(Default)]
pub(super) struct FailedProofs(Mutex<BTreeMap<BlobHash, BTreeMap<String, Version>>>);

impl FailedProofs {
    fn forget(&self, hash: BlobHash, path: &str) {
        if let Some(paths) = locked(&self.0).get_mut(&hash) {
            paths.remove(path);
        }
    }

    fn open(&self, hash: BlobHash, at: &OwnPath) -> Result<(std::fs::File, Version), PathState> {
        let (file, meta) = opened(at)?;
        let mark = marked(&meta).map_err(|_| PathState::Away)?;
        let identity = Identity::of(&file, &meta);
        if let Some(paths) = locked(&self.0).get_mut(&hash)
            && let Some(old) = paths.get(&at.path)
        {
            if old.mark == mark && !old.identity.differs(identity) {
                return Err(PathState::Changed);
            }
            paths.remove(&at.path);
        }
        if mark != (at.size, at.time) {
            return Err(PathState::Changed);
        }
        Ok((file, Version { mark, identity }))
    }
}

struct Block {
    bytes: Buffer,
    version: Version,
}

fn read_block(
    failed: &FailedProofs,
    hash: BlobHash,
    at: &OwnPath,
    start: u64,
) -> Result<Block, PathState> {
    let (mut file, version) = failed.open(hash, at)?;
    let mut block = Vec::new();
    file.seek(SeekFrom::Start(start))
        .and_then(|_| file.take(BLOCK).read_to_end(&mut block))
        .map_err(|_| PathState::Away)?;
    Ok(Block {
        bytes: block.into(),
        version,
    })
}

#[derive(Debug)]
struct Found(PathState);

impl std::fmt::Display for Found {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the file is not as it was: {:?}", self.0)
    }
}

impl std::error::Error for Found {}

/// What a failed proof says of the path.
fn state_of(error: &EncodeError) -> PathState {
    let found = if let EncodeError::Io(error) = error {
        error.get_ref().and_then(|e| e.downcast_ref::<Found>())
    } else {
        None
    };
    // A wrong or missing piece, or check values that do not fit.
    found.map_or(PathState::Changed, |found| found.0)
}

type Reading = JoinHandle<Result<Result<Block, PathState>>>;
type OnWait = Box<dyn Fn(bool) + Send + Sync>;

/// One file, block by block.
struct Blocks {
    files: Arc<Files>,
    hash: BlobHash,
    at: OwnPath,
    block: Option<(u64, Block)>,
    /// Only for somebody who gets it from its start to its end.
    ahead: Option<(u64, Reading)>,
    /// Hears that all that was read is used up and the disk has not answered,
    /// and that it has.
    on_wait: Option<OnWait>,
}

impl Blocks {
    fn begin(&self, start: u64) -> Reading {
        let (files, hash, at) = (self.files.clone(), self.hash, self.at.clone());
        tokio::spawn(async move {
            let disk = at.disk.clone();
            let before = files.before_read(Path::new(&at.path));
            let failed = files.failed_proofs.clone();
            let read = files
                .disks
                .on(&disk, before, move || read_block(&failed, hash, &at, start));
            // The app may close meanwhile.
            read.await
        })
    }

    async fn next(&mut self, start: u64) -> io::Result<Block> {
        let reading = match self.ahead.take() {
            Some((at, reading)) if at == start => reading,
            _ => self.begin(start),
        };
        let waits = self.on_wait.as_ref().filter(|_| !reading.is_finished());
        if let Some(say) = waits {
            say(true);
        }
        let read = reading.await;
        if let Some(say) = waits {
            say(false);
        }
        let read = read.map_err(io::Error::other)?.map_err(io::Error::other)?;
        let block = read.map_err(|state| io::Error::other(Found(state)))?;
        let after = start + BLOCK;
        if self.on_wait.is_some() && after < self.at.size {
            self.ahead = Some((after, self.begin(after)));
        }
        Ok(block)
    }
}

impl AsyncSliceReader for Blocks {
    async fn read_at(&mut self, offset: u64, len: usize) -> io::Result<Buffer> {
        let start = offset / BLOCK * BLOCK;
        if self.block.as_ref().is_none_or(|(at, _)| *at != start) {
            self.block = Some((start, self.next(start).await?));
        }
        let block = &self.block.as_ref().expect("just read").1.bytes;
        // A group never lies in two blocks.
        let from = usize::try_from(offset - start).map_err(io::Error::other)?;
        let from = from.min(block.len());
        Ok(block.slice(from..(from + len).min(block.len())))
    }

    async fn size(&mut self) -> io::Result<u64> {
        Ok(self.at.size)
    }
}

impl Files {
    /// These bytes as they lie there, unproven. Only for the person whose own
    /// file it is. An error if the file was another one before or after.
    pub(super) async fn own_bytes(
        &self,
        at: &OwnPath,
        root: String,
        original: Option<&Original>,
        range: Range<u64>,
    ) -> Result<(Original, Vec<u8>)> {
        let before = self.before_read(Path::new(&at.path));
        let original = original.cloned();
        let at = at.clone();
        let disk = at.disk.clone();
        let read = move || {
            let mut file = open_same(&at)?;
            let (root, path) = (Path::new(&root), Path::new(&at.path));
            let first =
                Original::check(root, path, &file, original).map_err(|_| PathState::Changed)?;
            let mut bytes = Vec::new();
            file.seek(SeekFrom::Start(range.start))
                .and_then(|_| {
                    (&mut file)
                        .take(range.end - range.start)
                        .read_to_end(&mut bytes)
                })
                .map_err(|_| PathState::Away)?;
            if mark(&file).ok() != Some((at.size, at.time)) {
                return Err(PathState::Changed);
            }
            let place =
                Original::check(root, path, &file, Some(first)).map_err(|_| PathState::Changed)?;
            Ok((place, bytes))
        };
        let bytes = self.disks.on(&disk, before, read).await?;
        bytes.map_err(|state| Found(state).into())
    }
}

/// The check values of one content, in a file of ours.
struct Checks {
    path: PathBuf,
    piece: Option<(u64, Buffer)>,
}

impl AsyncSliceReader for Checks {
    async fn read_at(&mut self, offset: u64, len: usize) -> io::Result<Buffer> {
        const PIECE: u64 = 64 << 10;
        let start = offset / PIECE * PIECE;
        let piece = match &self.piece {
            Some((at, piece)) if *at == start => piece.clone(),
            _ => {
                let path = self.path.clone();
                let read = tokio::task::spawn_blocking(move || {
                    let mut file = std::fs::File::open(path)?;
                    file.seek(SeekFrom::Start(start))?;
                    let mut piece = Vec::new();
                    file.take(PIECE).read_to_end(&mut piece)?;
                    io::Result::Ok(Buffer::from(piece))
                });
                read.await??
            }
        };
        self.piece = Some((start, piece.clone()));
        let from = usize::try_from(offset - start).map_err(io::Error::other)?;
        let end = from + len;
        if piece.len() < end {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        Ok(piece.slice(from..end))
    }

    async fn size(&mut self) -> io::Result<u64> {
        Err(ErrorKind::Unsupported.into())
    }
}

/// Takes the proven bytes and leaves out the check values between them. It is
/// asked for whole groups only, so no piece holds both.
#[derive(Default)]
struct Proven(Vec<u8>);

impl AsyncStreamWriter for Proven {
    async fn write(&mut self, _: &[u8]) -> io::Result<()> {
        Ok(())
    }

    async fn write_bytes(&mut self, piece: Buffer) -> io::Result<()> {
        self.0.extend_from_slice(&piece);
        Ok(())
    }

    async fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Hashes the start of what is read through it.
struct Judged<R, G> {
    file: R,
    start: blake3::Hasher,
    left: u64,
    done: u64,
    /// Asked before each piece, with how much is read.
    goes_on: G,
}

impl<R: Read, G: Fn(u64) -> bool> Read for Judged<R, G> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if !(self.goes_on)(self.done) {
            return Err(io::Error::other("nobody needs this file any more"));
        }
        let n = self.file.read(buffer)?;
        let counted = usize::try_from(self.left).unwrap_or(usize::MAX).min(n);
        self.start.update(&buffer[..counted]);
        self.left -= counted as u64;
        self.done += n as u64;
        Ok(n)
    }
}

/// A file that was read once, to be given from its place.
pub(super) struct Taken {
    hash: BlobHash,
    pub(super) at: OwnPath,
    checks: Vec<u8>,
}

/// So many first bytes with this hash were found fit to be sent.
type JudgedBy = (u64, BlobHash);

/// A file chosen by hand. Shared folders use Original::check around the
/// same hash, even on disks where the chosen file needs no file number.
pub(super) fn take_in(
    path: String,
    disk: String,
    judged: Option<JudgedBy>,
    goes_on: impl Fn(u64, u64) -> bool,
) -> Result<Option<Taken>> {
    #[cfg(windows)]
    let (file, before) = folders::walk::open_chosen(Path::new(&path))?;
    #[cfg(windows)]
    let initial = (before.size, modified(before.modified));
    #[cfg(unix)]
    let file = open_plain(Path::new(&path))?;
    #[cfg(unix)]
    let initial = mark(&file)?;
    let progress = |done| goes_on(done, initial.0);
    let taken = hash_file(&file, path, disk, initial, judged, progress)?;
    #[cfg(windows)]
    if let Some(taken) = &taken {
        let same = before.matches(Path::new(&taken.at.path), &file);
        ensure!(matches!(same, Ok(true)), CHANGED);
    }
    Ok(taken)
}

/// None: an empty file needs no place.
fn hash_file(
    file: &std::fs::File,
    path: String,
    disk: String,
    (size, time): (u64, i64),
    judged: Option<JudgedBy>,
    goes_on: impl Fn(u64) -> bool,
) -> Result<Option<Taken>> {
    if size == 0 {
        return Ok(None);
    }
    let mut read = Judged {
        file,
        start: blake3::Hasher::new(),
        left: judged.map_or(0, |(start, _)| start),
        done: 0,
        goes_on,
    };
    let tree = PreOrderOutboard::<Vec<u8>>::create_sized(&mut read, size, GROUP);
    let tree = tree.map_err(|error| {
        if error.kind() == ErrorKind::UnexpectedEof {
            anyhow::anyhow!(CHANGED)
        } else {
            anyhow::anyhow!("read the file: {error}")
        }
    })?;
    let at = OwnPath {
        path,
        disk,
        size,
        time,
    };
    let same = mark(file)? == (size, time);
    #[cfg(unix)]
    let same = same && Original::named(Path::new(&at.path), file).is_ok();
    let start = BlobHash::from_bytes(*read.start.finalize().as_bytes());
    ensure!(
        same && judged.is_none_or(|(_, judged)| start == judged),
        CHANGED
    );
    Ok(Some(Taken {
        hash: BlobHash::from_bytes(*tree.root.as_bytes()),
        at,
        checks: tree.data,
    }))
}

/// The real path and its disk, if the file is to stay there. A folder that is
/// emptied by itself is none, and Lalia's own is none either.
fn lasting(path: &Path, own: Option<&Path>) -> io::Result<Option<(String, String)>> {
    let found = real(path)?;
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    let home = var("HOME").or_else(|| var("USERPROFILE"));
    let mut passing = vec![std::env::temp_dir()];
    passing
        .extend(["/tmp", "/var/tmp", "/run/user", "/dev/shm", "/var/folders"].map(PathBuf::from));
    passing.extend(own.map(Path::to_owned));
    passing.extend(
        ["XDG_CACHE_HOME", "XDG_RUNTIME_DIR"]
            .into_iter()
            .filter_map(var),
    );
    passing.extend(
        home.iter().flat_map(|home| {
            [".cache", ".var/app", "Library/Caches"].map(|cache| home.join(cache))
        }),
    );
    let real_passing = passing.iter().filter_map(|dir| dir.canonicalize().ok());
    let passing: Vec<_> = real_passing.collect();
    let stays = |real: &str| !passing.iter().any(|dir| Path::new(real).starts_with(dir));
    Ok(found.filter(|(real, _)| stays(real)))
}

/// A chosen file that waits for its row. Until then nothing clears its check
/// values.
pub(in crate::sync) struct Placed {
    pub hash: BlobHash,
    pub at: OwnPath,
    pub guard: OwnedRwLockReadGuard<()>,
}

/// Files that a message names next. Hold this until that is saved: before,
/// nothing says that anybody needs them.
pub struct LeftFiles {
    /// In the order of the paths. None for one that cannot be given from its
    /// place: it is empty, or lies in a folder that is emptied by itself.
    pub files: Vec<Option<FileRef>>,
    _placing: Vec<OwnedRwLockReadGuard<()>>,
}

impl Node {
    /// Look at a plain file outside Lalia, in the turn of its disk. One that
    /// hangs holds up only what else lies there.
    pub async fn look_at_file<T: Send + 'static>(
        &self,
        path: PathBuf,
        look: impl FnOnce(std::fs::File) -> io::Result<T> + Send + 'static,
    ) -> Result<T> {
        let disk = self.files.disk(&path).await?;
        let before = self.files.before_read(&path);
        let looked = (self.files.disks).on(&disk, before, move || look(open_plain(&path)?));
        Ok(looked.await??)
    }

    /// Reads files outside Lalia once and gives them from where they lie, as
    /// soon as a message of this device names them.
    pub async fn leave_files(&self, paths: Vec<PathBuf>) -> Result<LeftFiles> {
        self.files_ready().await?;
        let mut left = LeftFiles {
            files: Vec::new(),
            _placing: Vec::new(),
        };
        for path in paths {
            let name = path.file_name().context("this is no file")?;
            let name = name.to_string_lossy().into_owned();
            let disk = self.files.disk(&path).await?;
            let left_there = self.files.leave(path, &disk, None, None).await?;
            let Some(Placed { hash, at, guard }) = left_there else {
                left.files.push(None);
                continue;
            };
            let file = FileRef {
                hash,
                size: at.size,
                name,
                shape: None,
            };
            left.files.push(Some(file.clone()));
            left._placing.push(guard);
            self.save_input(move |s| s.store.add_own_path(&file, &at))
                .await?;
        }
        Ok(left)
    }
}

impl Files {
    fn checks_dir(&self) -> Result<PathBuf> {
        let dir = self.dir.as_ref().context("this profile keeps no files")?;
        Ok(dir.join("checks"))
    }

    fn node(&self) -> Result<Arc<Node>> {
        let node = self.node.get().and_then(Weak::upgrade);
        node.context("closing")
    }

    /// The disk of a file that a person has just chosen, for its turn there.
    /// Nobody knows yet which one may hang, so this waits for no turn.
    pub(in crate::sync) async fn disk(&self, path: &Path) -> Result<String> {
        // A saved Windows path already has its volume prefix. Do not
        // reopen a potential placeholder just to choose a read queue.
        #[cfg(windows)]
        if let Some(std::path::Component::Prefix(prefix)) = path.components().next()
            && prefix.kind().is_verbatim()
            && let Some(root) = path.ancestors().last().and_then(Path::to_str)
        {
            return Ok(root.to_owned());
        }
        Ok(self.disk_and_size(path).await?.0)
    }

    pub(super) async fn disk_and_size(&self, path: &Path) -> Result<(String, u64)> {
        let (path, before) = (path.to_owned(), self.before_read(path));
        let disk = apart(move || {
            before();
            let size = std::fs::metadata(&path).ok()?.len();
            Some((disk_of(&path.canonicalize().ok()?)?, size))
        });
        // The next one who opens the file says what is wrong with it.
        let (disk, size) = disk.await?.unwrap_or_default();
        Ok((disk.to_string_lossy().into_owned(), size))
    }

    /// For the thread that reads the chosen file `number`: whether it is still
    /// wanted. The thread may outlive this device.
    pub(super) fn reads(
        self: &Arc<Self>,
        number: u32,
    ) -> impl Fn(u64, u64) -> bool + Send + 'static {
        let files = Arc::downgrade(self);
        move |done, size| {
            let Some(files) = files.upgrade() else {
                return false;
            };
            let mut view = locked(&files.view);
            let Some(reading) = view.reading.get_mut(&number) else {
                return false;
            };
            let is_news =
                reading.size != size || percent(reading.done, size) != percent(done, size);
            reading.done = done;
            reading.size = size;
            drop(view);
            if is_news {
                files.view_changed();
            }
            true
        }
    }

    /// Reads a file in full once and leaves it where it is. None if it cannot
    /// stay there: then it is copied. One that the person has just chosen has a
    /// number.
    pub(super) async fn leave(
        self: &Arc<Self>,
        path: PathBuf,
        on: &str,
        judged: Option<JudgedBy>,
        number: Option<u32>,
    ) -> Result<Option<Placed>> {
        let own = self.dir.as_ref().and_then(|dir| dir.parent());
        let own = own.map(Path::to_owned);
        let stays = self.stays();
        let found = self.disks.on(on, self.before_read(&path), move || {
            // A test chooses files in a folder that passes.
            let own = own.filter(|_| !stays);
            if stays {
                real(&path)
            } else {
                lasting(&path, own.as_deref())
            }
        });
        let Some((path, disk)) = found.await?? else {
            return Ok(None);
        };
        // A file chosen individually may be copied, but never serve it
        // from a path inside a library.
        if folders::walk::in_library(Path::new(&path)) {
            return Ok(None);
        }
        let guard = self.placing.clone().read_owned().await;
        self.before_copy();
        let before = self.before_read(Path::new(&path));
        let files = Arc::downgrade(self);
        let taken = self.disks.on(on, before, move || {
            let Some(number) = number else {
                return take_in(path, disk, judged, |_, _| true);
            };
            let goes_on = files.upgrade().context("closed")?.reads(number);
            take_in(path, disk, judged, goes_on)
        });
        match taken.await?? {
            Some(taken) => Ok(Some(self.keep_checks(taken, guard).await?)),
            None => Ok(None),
        }
    }

    /// The turn to read files of shared folders on this disk. Reading a large
    /// one takes long, and the other turns are for giving.
    pub(in crate::sync) async fn read_turn(&self, disk: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.reading.enter(disk.to_owned()).await
    }

    /// Reads a file of a shared folder once, which stays where it is. It must
    /// be as `size` and `time` say, and lie in `root` without a link on the
    /// way. None: it is empty and needs no place.
    pub(in crate::sync) async fn read_shared(
        &self,
        root: PathBuf,
        path: PathBuf,
        disk: String,
        (size, time): (u64, i64),
        goes_on: impl Fn() -> bool + Send + 'static,
    ) -> Result<Option<Placed>> {
        ensure!(
            !folders::walk::in_library(&path),
            folders::walk::NoWalk::Library
        );
        let before = self.before_read(&path);
        let on = disk.clone();
        let taken = self.disks.on(&on, before, move || {
            let (file, meta) = open_saved(&path)?;
            ensure!(marked(&meta)? == (size, time), CHANGED);
            let opened = Original::check(&root, &path, &file, None)?;
            let name = path.to_str().context("not a shared file")?.to_owned();
            let taken = hash_file(&file, name, disk, mark(&file)?, None, |_| goes_on())?;
            // Asked last: whatever changes later, only this content goes out.
            Original::check(&root, &path, &file, Some(opened))?;
            ensure!(mark(&file)? == (size, time), CHANGED);
            Ok(taken)
        });
        let Some(taken) = taken.await?? else {
            return Ok(None);
        };
        let guard = self.placing.clone().read_owned().await;
        Ok(Some(self.keep_checks(taken, guard).await?))
    }

    async fn keep_checks(
        &self,
        Taken { hash, at, checks }: Taken,
        guard: OwnedRwLockReadGuard<()>,
    ) -> Result<Placed> {
        if !checks.is_empty() {
            let dir = self.checks_dir()?;
            let name = hex::encode(hash.as_bytes());
            self.node()?
                .tasks
                .blocking(move || -> io::Result<()> {
                    use std::io::Write;
                    std::fs::create_dir_all(&dir)?;
                    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
                    file.write_all(&checks)?;
                    file.as_file().sync_all()?;
                    file.persist(dir.join(name))?;
                    save::sync_folder(&dir)
                })
                .await??;
        }
        // Choosing it again or reading a shared file has proved the whole
        // content, even on a system that cannot tell two versions apart.
        self.failed_proofs.forget(hash, &at.path);
        Ok(Placed { hash, at, guard })
    }

    /// Remove check values that no row needs. Not while a file is chosen.
    pub(super) async fn clear_checks(&self, node: &Arc<Node>) -> Result<(), Fault> {
        let Ok(_guard) = self.placing.clone().try_write_owned() else {
            return Ok(());
        };
        let dir = self.checks_dir()?;
        let named = node.file_input(|s| s.store.forget_paths()).await?;
        locked(&self.failed_proofs.0).retain(|hash, _| named.contains(hash));
        let cleared = node.tasks.blocking(move || {
            let names: BTreeSet<_> = named.iter().map(|h| hex::encode(h.as_bytes())).collect();
            let entries = match std::fs::read_dir(dir) {
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                entries => entries?,
            };
            for entry in entries {
                let entry = entry?;
                if !entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| names.contains(name))
                {
                    std::fs::remove_file(entry.path())?;
                }
            }
            io::Result::Ok(())
        });
        Ok(cleared.await??)
    }

    /// An answer to another device asks this in the network runtime.
    pub(super) async fn own_paths(&self, hash: BlobHash) -> Result<Vec<(OwnPath, PathState)>> {
        let node = self.node()?;
        let tasks = node.tasks.clone();
        let paths = async move { node.input(move |s| s.store.own_paths(hash)).await };
        tasks.node(paths).await?
    }

    /// Notes what a look or a read has found, if it is news. An answer to
    /// another device does so in the network runtime.
    pub(super) async fn seen(
        self: &Arc<Self>,
        hash: BlobHash,
        (at, known): &(OwnPath, PathState),
        state: PathState,
    ) -> Result<()> {
        if state == *known {
            return Ok(());
        }
        let node = self.node()?;
        let tasks = node.tasks.clone();
        let (files, at) = (self.clone(), at.clone());
        let noted = async move { files.note_seen(&node, hash, at, state).await };
        tasks.node(noted).await?
    }

    async fn note_seen(
        self: &Arc<Self>,
        node: &Node,
        hash: BlobHash,
        at: OwnPath,
        state: PathState,
    ) -> Result<()> {
        let path = at.path;
        let noted =
            node.file_input(move |s| s.store.path_seen(hash, &path, state, &s.files.open_films()));
        if !noted.await.map_err(Fault::error)? {
            return Ok(());
        }
        if state != PathState::There {
            // The next look at the table finds another place, if there is one.
            self.exchange().withdraw(hash);
            self.exchange_changed();
            return Ok(());
        }
        // Its disk is back, so others on it may be.
        let disk = at.disk;
        let missing = node.input(move |s| s.store.missing_on(&disk)).await?;
        for hash in missing {
            let missed = self.exchange().is_missed(hash);
            if missed {
                self.start_look(hash);
            }
        }
        Ok(())
    }

    /// Whether this file is where it was, and can be proven.
    pub(super) async fn look_at(self: &Arc<Self>, hash: BlobHash) -> Result<bool> {
        let mut there = false;
        let checks = self.checks_dir()?.join(hex::encode(hash.as_bytes()));
        let checks = tokio::task::spawn_blocking(move || {
            std::fs::metadata(checks).map_or(0, |meta| meta.len())
        });
        let checks = checks.await?;
        for at in self.own_paths(hash).await? {
            let (disk, look) = (at.0.disk.clone(), at.0.clone());
            let before = self.before_read(Path::new(&look.path));
            let failed = self.failed_proofs.clone();
            let state = self
                .disks
                .on(&disk, before, move || failed.open(hash, &look).err());
            let proven = checks == BaoTree::new(at.0.size, GROUP).outboard_size();
            let state = match state.await? {
                Some(state) => state,
                None if proven || at.0.size <= PIECE => PathState::There,
                None => PathState::Changed,
            };
            self.seen(hash, &at, state).await?;
            there |= state == PathState::There;
        }
        Ok(there)
    }

    /// Somebody asks for a file that was not there the last time.
    pub(super) fn start_look(self: &Arc<Self>, hash: BlobHash) {
        let Ok(node) = self.node() else { return };
        if !locked(&self.view).looking.insert(hash) {
            return;
        }
        let files = self.clone();
        // A boxed one, because a look can start others.
        let look: std::pin::Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
            if let Err(error) = files.look_at(hash).await
                && is_failure(&error)
            {
                tracing::warn!(?error, "look for a file");
            }
            locked(&files.view).looking.remove(&hash);
            files.exchange_changed();
        });
        node.tasks.spawn(look);
    }

    /// Those that were asked for in vain and may be back.
    pub(super) fn look_for_asked(self: &Arc<Self>) {
        let mut asked = self.exchange().take_refused();
        if asked.is_empty() {
            return;
        }
        asked.retain(|hash| {
            let lying = locked(&self.view).lying.get(hash).copied();
            lying.is_some_and(|lying| lying.state != PathState::There)
        });
        for hash in asked {
            self.start_look(hash);
        }
    }

    /// Whether it is given from where it lies, as far as the last look knows.
    pub(super) fn lies_there(&self, hash: BlobHash) -> bool {
        let lying = locked(&self.view).lying.get(&hash).copied();
        lying.is_some_and(|lying| !lying.stored && lying.state == PathState::There)
    }

    /// Writes these ranges of a file and what proves them.
    async fn prove(
        self: &Arc<Self>,
        hash: BlobHash,
        at: &OwnPath,
        ranges: &ChunkRanges,
        on_wait: Option<OnWait>,
        to: impl AsyncStreamWriter,
    ) -> Result<(), EncodeError> {
        let mut blocks = Blocks {
            files: self.clone(),
            hash,
            at: at.clone(),
            block: None,
            ahead: None,
            on_wait,
        };
        let checks = self.checks_dir().map_err(io::Error::other)?;
        let tree = PreOrderOutboard {
            // The only thing that is trusted.
            root: blake3::Hash::from_bytes(*hash.as_bytes()),
            tree: BaoTree::new(at.size, GROUP),
            data: Checks {
                path: checks.join(hex::encode(hash.as_bytes())),
                piece: None,
            },
        };
        let result = encode_ranges_validated(&mut blocks, tree, ranges, to).await;
        // The encoder compares the leaf immediately after reading it. A
        // prefetched block, or a new file at the path, may already differ.
        if let Err(EncodeError::LeafHashMismatch(_)) = &result
            && let Some((_, block)) = blocks.block
        {
            locked(&self.failed_proofs.0)
                .entry(hash)
                .or_default()
                .insert(at.path.clone(), block.version);
        }
        result
    }

    /// These proven bytes of a file, from the store or from where it lies.
    /// None if this device does not have them, or not any more. Of a file that
    /// is still being fetched it gives what has come.
    pub(super) async fn bytes(
        self: &Arc<Self>,
        hash: BlobHash,
        size: u64,
        range: Range<u64>,
    ) -> Result<Option<Buffer>> {
        let range = range.start.min(size)..range.end.min(size);
        if self.store.get().is_some() || self.has_store() {
            let whole = self.whole(hash).await?;
            if whole == Some(size) || self.has_part(hash, &range).await? {
                let blobs = self.store().await?.blobs();
                let bytes = blobs.export_ranges(blob(hash), range.clone());
                let bytes = bytes.concatenate().await?;
                ensure!(
                    bytes.len() as u64 == range.end - range.start,
                    "the file store lost a file"
                );
                return Ok(Some(bytes.into()));
            }
        }
        let first = range.start / PIECE;
        let groups = first * 16..range.end.div_ceil(PIECE) * 16;
        let ranges = pieces(&range);
        for at in self.own_paths(hash).await? {
            if at.0.size != size {
                continue;
            }
            let mut proven = Proven::default();
            let result = self.prove(hash, &at.0, &ranges, None, &mut proven).await;
            let state = result.as_ref().err().map(state_of);
            self.seen(hash, &at, state.unwrap_or(PathState::There))
                .await?;
            if state.is_none() {
                let end = size.min(groups.end * 1024);
                ensure!(
                    proven.0.len() as u64 == end - first * PIECE,
                    "a proof gave {} bytes instead of those from {} to {end}",
                    proven.0.len(),
                    first * PIECE
                );
                let from = usize::try_from(range.start - first * PIECE)?;
                let len = usize::try_from(range.end - range.start)?;
                return Ok(Some(Buffer::from(proven.0).slice(from..from + len)));
            }
        }
        Ok(None)
    }

    /// Whether the store was ever opened: a profile that only gives files from
    /// where they lie needs none for them.
    pub(super) fn has_store(&self) -> bool {
        let dir = self.dir.as_ref();
        dir.is_some_and(|dir| dir.join("blobs.db").exists())
    }

    /// Give a file from where it lies. False: the answer broke off.
    pub(super) async fn give_own(
        self: &Arc<Self>,
        peer: DeviceId,
        hash: BlobHash,
        ranges: &ChunkRanges,
        to: &mut impl iroh_blobs::util::SendStream,
    ) -> Result<bool> {
        for at in self.own_paths(hash).await? {
            let mut wire = Wire {
                to: &mut *to,
                files: self,
                peer,
                hash,
                size: Some(at.0.size),
                broken: false,
            };
            let files = self.clone();
            let on_wait = Box::new(move |waits| {
                files.exchange().say_disk(peer, hash, waits);
                files.exchange_changed();
            });
            let proven = self.prove(hash, &at.0, ranges, Some(on_wait), &mut wire);
            let Err(error) = proven.await else {
                return Ok(true);
            };
            let Wire { size, broken, .. } = wire;
            if broken {
                return Ok(false);
            }
            self.seen(hash, &at, state_of(&error)).await?;
            if size.is_none() {
                // The beginning of an answer cannot be taken back.
                return Ok(false);
            }
        }
        Ok(false)
    }
}

/// The answer to another device. It may lose its right at any piece.
struct Wire<'a, W> {
    to: &'a mut W,
    files: &'a Files,
    peer: DeviceId,
    hash: BlobHash,
    /// Goes out before the first piece. The pieces prove it.
    size: Option<u64>,
    broken: bool,
}

impl<W: iroh_blobs::util::SendStream> Wire<'_, W> {
    async fn send(&mut self, piece: Buffer) -> io::Result<()> {
        let may = self.files.exchange().gives(self.peer, self.hash);
        let sent = async {
            if !may {
                return Err(ErrorKind::PermissionDenied.into());
            }
            if let Some(size) = self.size.take() {
                self.to.send(&size.to_le_bytes()).await?;
            }
            self.to.send_bytes(piece).await
        };
        let sent = sent.await;
        self.broken |= sent.is_err();
        sent
    }
}

impl<W: iroh_blobs::util::SendStream> AsyncStreamWriter for Wire<'_, W> {
    async fn write(&mut self, piece: &[u8]) -> io::Result<()> {
        self.send(Buffer::copy_from_slice(piece)).await
    }

    async fn write_bytes(&mut self, piece: Buffer) -> io::Result<()> {
        self.send(piece).await
    }

    async fn sync(&mut self) -> io::Result<()> {
        self.to.sync().await
    }
}

/// None: Lalia cannot write such a name down. That stays so. An error only says
/// that the disk does not have the file now.
fn real(path: &Path) -> io::Result<Option<(String, String)>> {
    let real = path.canonicalize()?;
    let disk = disk_of(&real).ok_or(ErrorKind::NotFound)?;
    let text = |path: PathBuf| path.into_os_string().into_string().ok();
    Ok(text(real).zip(text(disk)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(path: &Path, disk: &Path) -> OwnPath {
        let (size, time) = open_plain(path).and_then(|f| mark(&f)).unwrap();
        OwnPath {
            path: path.to_str().unwrap().into(),
            disk: disk.to_str().unwrap().into(),
            size,
            time,
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_chosen_file_can_be_reopened_but_must_not_move_during_hashing() {
        use std::fs::{self, File};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("film");
        let moved = root.join("old");
        fs::write(&path, b"one").unwrap();
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        let here = at(&path, &disk_of(&path).unwrap());
        let taken = take_in(here.path.clone(), here.disk.clone(), None, |_, _| true);
        let taken = taken.unwrap().unwrap();
        assert_eq!(taken.hash.as_bytes(), blake3::hash(b"one").as_bytes());
        let failed = FailedProofs::default();
        let block = read_block(&failed, taken.hash, &taken.at, 0).unwrap();
        assert_eq!(&block.bytes[..], b"one");

        let replace = |_, _| {
            if !moved.exists() {
                fs::rename(&path, &moved).unwrap();
                fs::write(&path, b"two").unwrap();
                File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(time)
                    .unwrap();
            }
            true
        };
        assert!(take_in(here.path, here.disk, None, replace).is_err());
        assert_eq!(fs::read(moved).unwrap(), b"one");
        open_same(&taken.at).expect("the replacement has the same size and time");
    }

    #[tokio::test]
    async fn a_replacement_during_hashing_is_refused_even_with_the_same_mark() {
        use std::fs::{self, File};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("Films");
        fs::create_dir(&root).unwrap();
        let path = root.join("film");
        fs::write(&path, b"one").unwrap();
        let here = at(&path, &disk_of(&path).unwrap());
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        let id = DeviceId::from_bytes([1; 32]);
        let trust = Trust::new(lalia_proto::ids::NetworkId::from_bytes([2; 32]), id, id);
        let files = Files::new(None, id, Arc::new(trust));
        let replace = {
            let path = path.clone();
            let moved = root.join("old");
            move || {
                if !moved.exists() {
                    fs::rename(&path, &moved).unwrap();
                    fs::write(&path, b"two").unwrap();
                    File::options()
                        .write(true)
                        .open(&path)
                        .unwrap()
                        .set_modified(time)
                        .unwrap();
                }
                true
            }
        };
        let read = files.read_shared(
            root.clone(),
            path.clone(),
            here.disk.clone(),
            (here.size, here.time),
            replace,
        );
        assert!(read.await.is_err());
        assert_eq!(fs::read(root.join("old")).unwrap(), b"one");
        assert_eq!(fs::read(&path).unwrap(), b"two");
        open_same(&here).expect("the size and time match");
        let again = files.read_shared(root, path, here.disk, (here.size, here.time), || true);
        let placed = again.await.unwrap().unwrap();
        assert_eq!(placed.hash.as_bytes(), blake3::hash(b"two").as_bytes());
    }

    #[cfg(windows)]
    #[test]
    fn a_lock_or_offline_mark_stops_reads_until_removed() {
        use std::fs::{self, File};
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("Films");
        fs::create_dir(&plain).unwrap();
        let root = plain.canonicalize().unwrap();
        let path = root.join("film");
        fs::write(&path, b"one").unwrap();
        fs::write(root.join("other"), b"two").unwrap();
        let here = at(&path, &disk_of(&path).unwrap());
        let failed = FailedProofs::default();
        let hash = BlobHash::from_bytes(*blake3::hash(b"one").as_bytes());
        let read = || read_block(&failed, hash, &here, 0);
        let lock = File::options()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(read().is_err());
        let walked = folders::walk::walk(&root, &[], |_| true).unwrap();
        assert!(walked.files.iter().any(|file| file.path == "other"));
        drop(lock);
        assert_eq!(&read().unwrap().bytes[..], b"one");
        for flag in ["+o", "-o"] {
            let set = std::process::Command::new("attrib")
                .arg(flag)
                .arg(plain.join("film"))
                .status()
                .unwrap();
            assert!(set.success());
            assert_eq!(read().is_err(), flag == "+o");
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_junction_cannot_supply_a_block_with_the_right_size_and_time() {
        use std::fs::{self, File};

        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        let inside = shared.join("inside");
        let moved = dir.path().join("moved");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&inside).unwrap();
        fs::create_dir(&outside).unwrap();
        let root = shared.canonicalize().unwrap();
        let path = root.join("inside").join("film");
        fs::write(&path, b"one").unwrap();
        let here = at(&path, &disk_of(&path).unwrap());
        let id = DeviceId::from_bytes([1; 32]);
        let trust = Trust::new(lalia_proto::ids::NetworkId::from_bytes([2; 32]), id, id);
        let files = Arc::new(Files::new(
            Some(&dir.path().join("db")),
            id,
            Arc::new(trust),
        ));
        // One piece needs only the published hash, with no outboard file.
        let hash = BlobHash::from_bytes(*blake3::hash(b"one").as_bytes());
        let all = ChunkRanges::all();
        let mut to = Receiver {
            got: Vec::new(),
            path: path.clone(),
            edit: None,
            is_open: false,
            edited: None,
        };
        let other = outside.join("film");
        fs::write(&other, b"two").unwrap();
        File::options()
            .write(true)
            .open(&other)
            .unwrap()
            .set_modified(fs::metadata(&path).unwrap().modified().unwrap())
            .unwrap();
        fs::rename(&inside, &moved).unwrap();
        let linked = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&inside)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(linked.status.success(), "{linked:?}");
        let through_junction = mark(&File::open(&path).unwrap()).unwrap();
        assert_eq!(through_junction, (here.size, here.time));
        assert!(files.prove(hash, &here, &all, None, &mut to).await.is_err());
        assert!(to.got.is_empty());
        fs::remove_dir(&inside).unwrap();
        fs::rename(&moved, &inside).unwrap();
        files.prove(hash, &here, &all, None, &mut to).await.unwrap();
        assert_eq!(to.got, b"one");
    }

    #[tokio::test]
    async fn an_unhashed_read_refuses_a_reused_name_and_times() {
        use std::fs::{self, File, FileTimes};
        #[cfg(windows)]
        use std::os::windows::fs::FileTimesExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("Films");
        fs::create_dir(&root).unwrap();
        let path = root.join("film");
        fs::write(&path, b"one").unwrap();
        let here = at(&path, &disk_of(&path).unwrap());
        let id = DeviceId::from_bytes([1; 32]);
        let trust = Trust::new(lalia_proto::ids::NetworkId::from_bytes([2; 32]), id, id);
        let files = Files::new(None, id, Arc::new(trust));
        let name = || root.to_str().unwrap().to_owned();
        let (first, _) = files.own_bytes(&here, name(), None, 0..0).await.unwrap();
        let read = || files.own_bytes(&here, name(), Some(&first), 1..3);
        assert_eq!(read().await.unwrap().1, b"ne");

        // Keep the old file alive, and force even the creation time to be
        // reused on Windows, independently of NTFS tunnelling.
        let meta = fs::metadata(&path).unwrap();
        let times = FileTimes::new().set_modified(meta.modified().unwrap());
        #[cfg(windows)]
        let times = times.set_created(meta.created().unwrap());
        let moved = root.join("old");
        fs::rename(&path, &moved).unwrap();
        assert!(read().await.is_err());
        fs::write(&path, b"two").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(times)
            .unwrap();
        let replacement = open_same(&here).expect("same size and modification time");
        #[cfg(windows)]
        assert_eq!(
            replacement.metadata().unwrap().created().unwrap(),
            meta.created().unwrap()
        );
        drop(replacement);
        assert!(
            read().await.is_err(),
            "the old player received another file"
        );
        let (_, bytes) = files.own_bytes(&here, name(), None, 0..3).await.unwrap();
        assert_eq!(bytes, b"two");

        fs::remove_file(&path).unwrap();
        fs::rename(moved, &path).unwrap();
        assert_eq!(read().await.unwrap().1, b"ne");
        let absent = root.join("absent").to_str().unwrap().to_owned();
        let open = files.own_bytes(&here, absent.clone(), None, 0..0);
        assert!(open.await.is_err());
        let later = files.own_bytes(&here, absent, Some(&first), 0..3);
        assert!(later.await.is_err());
    }

    #[test]
    fn earlier_index_entries_cannot_serve_a_library() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("Family.PhotosLibrary");
        std::fs::create_dir(&library).unwrap();
        let private = library.join("photo");
        let public = dir.path().join("example.app");
        for file in [&private, &public] {
            std::fs::write(file, b"file").unwrap();
        }
        assert!(open_same(&at(&public, dir.path())).is_ok());
        assert!(matches!(
            open_same(&at(&private, dir.path())),
            Err(PathState::Changed)
        ));
        let failed = FailedProofs::default();
        let hash = BlobHash::from_bytes(*blake3::hash(b"file").as_bytes());
        assert!(failed.open(hash, &at(&public, dir.path())).is_ok());
        assert!(matches!(
            failed.open(hash, &at(&private, dir.path())),
            Err(PathState::Changed)
        ));
    }

    #[tokio::test]
    async fn a_failed_piece_belongs_to_the_block_that_was_read() {
        // By the time the second piece fails, the path already names the
        // original again. Reading ahead must not blame that file.
        struct Restore(PathBuf);
        impl AsyncStreamWriter for Restore {
            async fn write(&mut self, _: &[u8]) -> io::Result<()> {
                Ok(())
            }

            async fn write_bytes(&mut self, piece: Buffer) -> io::Result<()> {
                assert_eq!(piece.len() as u64, PIECE);
                std::fs::rename(self.0.with_extension("old"), &self.0)
            }

            async fn sync(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let node = super::super::super::input_tests::open(&dir.path().join("db")).await;
        let files = &node.files;
        files.set_stays(true);
        let path = dir.path().join("film");
        let mut data = vec![1; SIZE];
        std::fs::write(&path, &data).unwrap();
        let placed = files
            .leave(path.clone(), "", None, None)
            .await
            .unwrap()
            .unwrap();
        let Placed { hash, at, .. } = &placed;
        let (hash, all) = (*hash, ChunkRanges::all());
        let checks = files
            .checks_dir()
            .unwrap()
            .join(hex::encode(hash.as_bytes()));
        let mut tree = std::fs::read(&checks).unwrap();
        let read = || files.prove(hash, at, &all, None, Proven::default());
        std::fs::remove_file(&checks).unwrap();
        assert!(matches!(read().await, Err(EncodeError::Io(_))));
        tree[0] ^= 1;
        std::fs::write(&checks, &tree).unwrap();
        assert!(matches!(
            read().await,
            Err(EncodeError::ParentHashMismatch(_))
        ));
        tree[0] ^= 1;
        std::fs::write(&checks, tree).unwrap();
        read().await.expect("a read or check value fault passed");

        let time = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::rename(&path, path.with_extension("old")).unwrap();
        data[usize::try_from(PIECE).unwrap()] ^= 1;
        std::fs::write(&path, &data).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(time).unwrap();
        drop(file);
        let ahead: OnWait = Box::new(|_| {});
        let load = files.prove(hash, at, &all, Some(ahead), Restore(path.clone()));
        assert!(matches!(load.await, Err(EncodeError::LeafHashMismatch(_))));
        assert!(!path.with_extension("old").exists());
        read().await.expect("the restored file was blamed");

        // If neither field is available a new request proves nothing.
        // Choosing the same file again reads it all, so that does.
        let unknown = Version {
            mark: (at.size, at.time),
            identity: Identity::default(),
        };
        locked(&files.failed_proofs.0)
            .entry(hash)
            .or_default()
            .insert(at.path.clone(), unknown);
        assert_eq!(state_of(&read().await.unwrap_err()), PathState::Changed);
        let chosen = files.leave(path, "", None, None).await.unwrap().unwrap();
        assert_eq!(chosen.hash, hash);
        read().await.expect("the person chose it again");
        drop((chosen, placed));
        node.shutdown().await.unwrap();
    }

    /// If the noted disk is there, the file was moved. If not, the disk is
    /// away, also when an empty folder is left where it was.
    #[test]
    fn a_missing_file_is_told_from_a_missing_disk() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let path = dir.join("one/two/file");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "x").unwrap();
        let disk = disk_of(&path).unwrap();
        assert!(dir.starts_with(&disk));
        let here = at(&path, &disk);
        let elsewhere = at(&path, &dir.join("one"));
        assert!(open_same(&here).is_ok());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(open_same(&here).err(), Some(PathState::Changed));
        assert_eq!(open_same(&elsewhere).err(), Some(PathState::Away));
        // Also with the folders above it.
        std::fs::remove_dir_all(dir.join("one")).unwrap();
        assert_eq!(open_same(&here).err(), Some(PathState::Changed));
        assert_eq!(open_same(&elsewhere).err(), Some(PathState::Away));
    }

    #[test]
    fn folders_that_are_emptied_keep_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "x").unwrap();
        let lasting = |path: &Path, own| lasting(path, own).unwrap();
        assert_eq!(lasting(&file, None), None, "a temporary folder");
        let source = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = source.join("Cargo.toml");
        assert!(lasting(&manifest, None).is_some());
        assert_eq!(lasting(&manifest, Some(source)), None, "Lalia's own");
        // That says nothing about where it lies when its disk is back.
        let away = super::lasting(&source.join("away/file"), None);
        assert_eq!(away.unwrap_err().kind(), ErrorKind::NotFound);
    }

    #[test]
    fn a_disk_that_hangs_holds_up_no_other() {
        let run = tokio::runtime::Runtime::new().unwrap();
        let disks = Arc::new(Disks::default());
        let held = Arc::new(Mutex::new(()));
        let holds = locked(&held);
        run.block_on(async {
            let mut hung = tokio::task::JoinSet::new();
            let (begins, mut begun) = tokio::sync::mpsc::unbounded_channel();
            for _ in 0..TURNS + 2 {
                let (disks, held, begins) = (disks.clone(), held.clone(), begins.clone());
                let before = move || begins.send(()).unwrap();
                hung.spawn(async move { disks.on("a", before, move || drop(locked(&held))).await });
            }
            for _ in 0..TURNS {
                begun.recv().await.unwrap();
            }
            assert!(begun.try_recv().is_err(), "too many turns at once");
            let other = disks.on("b", || {}, || 7);
            let other = tokio::time::timeout(Duration::from_secs(30), other).await;
            assert_eq!(other.expect("another disk waits").unwrap(), 7);
            assert!(hung.try_join_next().is_none());
            drop(holds);
            while let Some(ended) = hung.join_next().await {
                ended.unwrap().unwrap();
            }
        });
    }

    const SIZE: usize = 8 << 20;
    type Edit = fn(&Path) -> io::Result<()>;

    /// The worst case: neither the size nor the time tells of it.
    fn change_unseen(path: &Path) -> io::Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        let mut file = options.read(true).write(true).open(path)?;
        let time = file.metadata()?.modified()?;
        file.seek(SeekFrom::Start(SIZE as u64 - 1000))?;
        file.write_all(b"changed")?;
        file.set_modified(time)
    }

    fn save_anew(path: &Path) -> io::Result<()> {
        std::fs::write(path, vec![7; SIZE])?;
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).open(path)?.set_modified(later)
    }

    fn cut(path: &Path) -> io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).open(path)?.set_len(SIZE as u64 / 2)
    }

    fn lengthen(path: &Path) -> io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        let mut file = options.append(true).open(path)?;
        std::io::Write::write_all(&mut file, b"more")
    }

    fn rename(path: &Path) -> io::Result<()> {
        std::fs::rename(path, path.with_extension("old"))
    }

    fn replace(path: &Path) -> io::Result<()> {
        let new = path.with_extension("new");
        std::fs::write(&new, vec![7; SIZE])?;
        std::fs::rename(new, path)
    }

    /// Rust can use a newer way than most programs, which Windows refuses less
    /// often. This is the old one.
    #[cfg(windows)]
    fn replace_the_old_way(path: &Path) -> io::Result<()> {
        let new = path.with_extension("new");
        std::fs::write(&new, vec![7; SIZE])?;
        let mut command = std::process::Command::new("cmd");
        let moved = command.args(["/C", "move", "/Y"]).arg(new).arg(path);
        let moved = moved.output()?;
        if moved.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&moved.stderr).into_owned();
        Err(io::Error::other(said))
    }

    fn delete(path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    /// Whoever loads it. In the middle the person does something to the file.
    struct Receiver {
        got: Vec<u8>,
        path: PathBuf,
        edit: Option<Edit>,
        /// The file is open for a block meanwhile.
        is_open: bool,
        edited: Option<io::Result<()>>,
    }

    impl AsyncStreamWriter for Receiver {
        async fn write(&mut self, piece: &[u8]) -> io::Result<()> {
            self.got.extend_from_slice(piece);
            if self.got.len() > SIZE / 4
                && let Some(edit) = self.edit.take()
            {
                let open = self.is_open.then(|| open_plain(&self.path).unwrap());
                self.edited = Some(edit(&self.path));
                drop(open);
            }
            Ok(())
        }

        async fn write_bytes(&mut self, piece: Buffer) -> io::Result<()> {
            self.write(&piece).await
        }

        async fn sync(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Lalia hinders nobody who works with a file that others load.
    #[test]
    fn the_person_can_do_everything_and_no_wrong_byte_goes_out() {
        let edits: &[(&str, Edit)] = &[
            ("changed unseen", change_unseen),
            ("saved anew", save_anew),
            ("cut", cut),
            ("longer", lengthen),
            ("renamed", rename),
            ("replaced", replace),
            ("deleted", delete),
            #[cfg(windows)]
            ("replaced the old way", replace_the_old_way),
        ];
        let mut data = vec![0; SIZE];
        blake3::Hasher::new().finalize_xof().fill(&mut data);
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (path, disk) = (dir.join("film.mkv"), disk_of(&dir).unwrap());
        let id = DeviceId::from_bytes([1; 32]);
        let trust = Trust::new(lalia_proto::ids::NetworkId::from_bytes([2; 32]), id, id);
        let files = Files::new(Some(&dir.join("db")), id, Arc::new(trust));
        let files = Arc::new(files);
        let run = tokio::runtime::Runtime::new().unwrap();
        let load = |hash, at: &OwnPath, edit: Option<Edit>, is_open| {
            let mut to = Receiver {
                got: Vec::new(),
                path: path.clone(),
                edit,
                is_open,
                edited: None,
            };
            // Read ahead, as for another device.
            let ahead: OnWait = Box::new(|_| {});
            let all = ChunkRanges::all();
            let sent = files.prove(hash, at, &all, Some(ahead), &mut to);
            let sent = run.block_on(sent);
            (sent, to)
        };
        // Every case is tried, so that one run on another system tells all.
        let mut refused = Vec::new();
        for &(name, edit) in edits {
            for is_open in [false, true] {
                std::fs::write(&path, &data).unwrap();
                let (at_disk, name_of) = (disk.to_str().unwrap(), path.to_str().unwrap());
                let taken = take_in(name_of.into(), at_disk.into(), None, |_, _| true);
                let Taken { hash, at, checks } = taken.unwrap().unwrap();
                let checks_dir = files.checks_dir().unwrap();
                std::fs::create_dir_all(&checks_dir).unwrap();
                std::fs::write(checks_dir.join(hex::encode(hash.as_bytes())), checks).unwrap();
                let (whole, truth) = load(hash, &at, None, false);
                whole.unwrap();
                let (sent, to) = load(hash, &at, Some(edit), is_open);
                // Windows allows this way for no file that is open anywhere.
                // Lalia has it open for one block at a time, so the program
                // is refused only in that moment, and nothing is harmed.
                if name == "replaced the old way" && is_open {
                    to.edited.expect("no edit").expect_err("it is allowed now");
                    sent.expect("the file is as it was");
                    assert!(to.got == truth.got);
                    continue;
                }
                if let Err(error) = to.edited.expect("no edit") {
                    refused.push(format!("{name}, open {is_open}: {error}"));
                    continue;
                }
                let error = sent.expect_err("all of it arrived");
                assert_eq!(state_of(&error), PathState::Changed, "{name}: {error}");
                assert!(truth.got.starts_with(&to.got), "a wrong byte: {name}");
                assert!(to.got.len() < truth.got.len(), "{name}");
                if name == "renamed" {
                    std::fs::rename(path.with_extension("old"), &path).unwrap();
                    load(hash, &at, None, false).0.expect("it is back");
                }
            }
        }
        assert!(refused.is_empty(), "the person cannot: {refused:#?}");
    }
}
