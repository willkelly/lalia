//! Immutable, content-addressed files in a private local directory.
//! Only canonical digest names are live. Imports hold a shared lock so an
//! opener can distinguish a crashed import from another writer's staging file.
//! Resumable stages have their own locks and survive until the driver sweeps
//! them against its committed set of live offers.

use std::{
    collections::HashSet,
    fmt,
    fs::{self, File},
    io::{self, ErrorKind, Read, Seek, Write},
    path::{Path, PathBuf},
    str::FromStr,
};

use lalia_core::files::Key;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tempfile::{NamedTempFile, TempPath};

pub mod network;

const IMPORT_PREFIX: &str = ".lalia-import-";
const INDEX_PREFIX: &str = ".lalia-bao-";
const STAGE_PREFIX: &str = ".lalia-stage-";
const RANDOM_CHARS: usize = 16;

fn import_lock(dir: &Path) -> io::Result<File> {
    #[cfg(unix)]
    return File::open(dir);
    #[cfg(not(unix))]
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(".imports.lock"))
}

fn clean_imports(dir: &Path) -> io::Result<()> {
    let lock = import_lock(dir)?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => return Ok(()),
        Err(fs::TryLockError::Error(e)) => return Err(e),
    }
    clean_temps(dir, IMPORT_PREFIX)
}

fn clean_temps(dir: &Path, prefix: &str) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let temporary = name.strip_prefix(prefix).is_some_and(|id| {
            id.len() == RANDOM_CHARS && id.bytes().all(|c| c.is_ascii_alphanumeric())
        });
        // Only sweep indexes at startup under the exclusive import lock.
        // An unreadable payload is not evidence that it was removed.
        let orphan = prefix == IMPORT_PREFIX
            && name.strip_prefix(INDEX_PREFIX).is_some_and(|id| {
                id.parse::<BlobId>().is_ok()
                    && dir
                        .join(id)
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
            });
        if (temporary || orphan) && entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// BLAKE3 of the complete byte stream, encoded as 64 lowercase hex digits.
/// The digest is compatible with the raw blob hash used by Iroh Blobs.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BlobId(blake3::Hash);

impl BlobId {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(blake3::Hash::from_bytes(bytes))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        self.0.as_bytes()
    }
}

impl fmt::Display for BlobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl FromStr for BlobId {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hash = blake3::Hash::from_hex(s).map_err(|_| "invalid blob ID")?;
        if hash.to_hex().as_str() != s {
            return Err("noncanonical blob ID");
        }
        Ok(Self(hash))
    }
}

impl Serialize for BlobId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for BlobId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// A reference, not evidence of local availability. Both fields are verified.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct Blob {
    pub id: BlobId,
    pub size: u64,
}

/// Local identity of an immutable, previously hashed file. Only background
/// rechecks can reuse it to skip hashing. A desktop reader can also use it
/// to reject a replacement between hashing and opening the file.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl fmt::Display for Stamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}:{}:{}:{}:{}",
            self.device,
            self.inode,
            self.size,
            self.modified.0,
            self.modified.1,
            self.changed.0,
            self.changed.1
        )
    }
}

#[cfg(unix)]
impl From<&fs::Metadata> for Stamp {
    fn from(m: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            device: m.dev(),
            inode: m.ino(),
            size: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        }
    }
}

pub(crate) fn stamp(file: &File) -> io::Result<Option<Stamp>> {
    #[cfg(unix)]
    {
        Ok(Some(Stamp::from(&file.metadata()?)))
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(None)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

pub(crate) type Check<'a> = dyn FnMut(u64) -> io::Result<()> + 'a;

// Probe at most one byte past the limit, even for an infinite input.
fn copy(
    mut source: impl Read,
    mut target: impl Write,
    limit: u64,
    check: &mut Check<'_>,
) -> io::Result<Blob> {
    let mut hash = blake3::Hasher::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        check(hash.count())?;
        let left = limit - hash.count();
        let len = left.saturating_add(1).min(buffer.len() as u64) as usize;
        let read = source.read(&mut buffer[..len]);
        // Cancellation during the read counts even on EOF or Interrupted.
        check(hash.count())?;
        let n = match read {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if n as u64 > left {
            return Err(invalid("blob exceeds byte limit"));
        }
        target.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
    }
    Ok(Blob {
        id: BlobId(hash.finalize()),
        size: hash.count(),
    })
}

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub struct BlobStore {
    dir: PathBuf,
}

pub(crate) struct Import {
    pub file: NamedTempFile,
    _lock: File,
}

/// Dropping a prepared copy, including a queued worker result, publishes nothing.
pub(crate) struct PreparedImport {
    pub blob: Blob,
    import: Import,
    reuse: bool,
    outboard: Option<NamedTempFile>,
}

pub(crate) struct Export {
    pub file: NamedTempFile,
    path: PathBuf,
}

impl Export {
    pub fn new(destination: &Path) -> io::Result<Self> {
        let path = std::path::absolute(destination)?;
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "missing export file name"))?;
        let file = NamedTempFile::new_in(parent)?;
        Ok(Self { file, path })
    }

    pub fn publish(self) -> io::Result<()> {
        self.file.persist_noclobber(&self.path)?;
        sync_dir(self.path.parent().expect("validated export path"))
    }
}

pub(crate) fn stage_name(key: &Key, blob: Blob) -> String {
    // Length-prefix each field; even keys containing NULs or separators
    // cannot alias another offer or contribute path components.
    let mut hash = blake3::Hasher::new();
    for field in [&key.0, &key.1, &key.2] {
        hash.update(&(field.len() as u64).to_le_bytes());
        hash.update(field.as_bytes());
    }
    format!("{STAGE_PREFIX}{}-{}", hash.finalize(), blob.id)
}

/// Private checkpoints already bind a single signed offer. Cancellation
/// must still locate its stage after the message and blob ID are hidden.
pub struct StageName(String);

impl StageName {
    pub fn offer(key: &Key, blob: Blob) -> Self {
        Self(stage_name(key, blob))
    }

    pub fn private(checkpoint: [u8; 32]) -> Self {
        Self(format!("{STAGE_PREFIX}dm-{}", hex::encode(checkpoint)))
    }
}

fn is_stage(name: &str) -> bool {
    name.strip_prefix(STAGE_PREFIX)
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(key, id)| key.parse::<BlobId>().is_ok() && id.parse::<BlobId>().is_ok())
}

// Hold the file lock through unlink or rename. Recheck identity after taking
// it: another owner could have published between our open and try_lock.
fn lock_stage(path: &Path, create: bool) -> io::Result<Import> {
    let mut options = File::options();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => options.open(path)?,
        Ok(_) => return Err(invalid("invalid stage file")),
        Err(e) if create && e.kind() == ErrorKind::NotFound => {
            options.create_new(true).open(path)?
        }
        Err(e) => return Err(e),
    };
    file.try_lock()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata()?.nlink() != 1 {
            return Err(invalid("linked stage file"));
        }
    }
    let mut name = TempPath::try_from_path(path)?;
    name.disable_cleanup(true);
    let locked = file.try_clone()?;
    let file = NamedTempFile::from_parts(file, name);
    file.reopen()?;
    Ok(Import {
        file,
        _lock: locked,
    })
}

impl BlobStore {
    fn play_index_path(&self, id: BlobId) -> PathBuf {
        self.dir.join(format!("{INDEX_PREFIX}{id}"))
    }

    /// Space available to the current user on the actual staging volume.
    pub fn free_bytes(&self) -> Option<u64> {
        #[cfg(target_os = "linux")]
        {
            let space = rustix::fs::statvfs(&self.dir).ok()?;
            Some(
                space
                    .f_bavail
                    .saturating_mul(space.f_frsize)
                    .min(i64::MAX as u64),
            )
        }
        #[cfg(not(target_os = "linux"))]
        None
    }

    /// After a worker stops, count the actual stage (which can extend past
    /// its last checkpoint). Don't sample a writer that still holds the lock.
    pub(crate) fn closed_stage_len(&self, key: &Key, blob: Blob) -> io::Result<u64> {
        match lock_stage(&self.dir.join(stage_name(key, blob)), false) {
            Ok(stage) => Ok(stage.file.as_file().metadata()?.len()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }

    pub(crate) fn installed_len(&self, id: BlobId) -> io::Result<u64> {
        match self.dir.join(id.to_string()).symlink_metadata() {
            Ok(meta) if meta.is_file() => Ok(meta.len()),
            Ok(_) => Err(invalid("invalid recorder payload")),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }

    /// Actual payload lengths, including stages belonging to archived chats.
    /// The caller holds the pair lock and has not started any workers.
    pub(crate) fn payloads(&self) -> io::Result<std::collections::BTreeMap<String, u64>> {
        let mut lengths = std::collections::BTreeMap::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if is_stage(name) || name.parse::<BlobId>().is_ok() {
                let meta = entry.metadata()?;
                if !meta.is_file() {
                    return Err(invalid("invalid recorder payload"));
                }
                lengths.insert(name.into(), meta.len());
            }
        }
        Ok(lengths)
    }

    /// Open or create a dedicated directory in an existing profile. On Unix
    /// request mode 0700 at creation without changing existing permissions.
    pub fn open(dir: impl AsRef<Path>) -> io::Result<Self> {
        let dir = std::path::absolute(dir)?;
        #[cfg(unix)]
        let result = {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&dir)
        };
        #[cfg(not(unix))]
        let result = fs::create_dir(&dir);
        if let Err(e) = result
            && (e.kind() != ErrorKind::AlreadyExists || !dir.symlink_metadata()?.is_dir())
        {
            return Err(e);
        }
        if let Some(parent) = dir.parent() {
            sync_dir(parent)?;
        }
        clean_imports(&dir)?;
        sync_dir(&dir)?;
        Ok(Self { dir })
    }

    /// Import through EOF, failing with `InvalidData` rather than truncating.
    pub fn import(&self, source: impl Read, limit: u64) -> io::Result<Blob> {
        self.store(source, limit, None)
    }

    /// Receive an advertised blob. Reject a bad size or digest before publication.
    pub fn import_verified(
        &self,
        source: impl Read,
        expected: Blob,
        limit: u64,
    ) -> io::Result<Blob> {
        if expected.size > limit {
            return Err(invalid("blob exceeds byte limit"));
        }
        self.store(source, expected.size, Some(expected))
    }

    pub(crate) fn staging_file(&self) -> io::Result<Import> {
        let lock = import_lock(&self.dir)?;
        lock.lock_shared()?;
        let file = tempfile::Builder::new()
            .prefix(IMPORT_PREFIX)
            .rand_bytes(RANDOM_CHARS)
            .tempfile_in(&self.dir)?;
        Ok(Import { file, _lock: lock })
    }

    pub(crate) fn outboard(&self) -> io::Result<File> {
        tempfile::tempfile_in(&self.dir)
    }

    #[cfg(test)]
    pub(crate) fn resume_stage(&self, key: &Key, blob: Blob) -> io::Result<Import> {
        self.resume_named(StageName::offer(key, blob))
    }

    pub(crate) fn resume_named(&self, name: StageName) -> io::Result<Import> {
        // Close the create-before-lock gap with sweep, without holding a
        // directory lock for the transfer or blocking unrelated stages.
        let guard = import_lock(&self.dir)?;
        guard.lock_shared()?;
        let stage = lock_stage(&self.dir.join(name.0), true)?;
        sync_dir(&self.dir)?;
        Ok(stage)
    }

    pub(crate) fn discard_import(&self, stage: Import) -> io::Result<()> {
        stage.file.close()?;
        sync_dir(&self.dir)
    }

    /// Discard an inactive offer, including after restart. A live reader must
    /// first be stopped; an active lock returns `WouldBlock`.
    pub fn discard_stage(&self, key: &Key, blob: Blob) -> io::Result<()> {
        self.discard_named(StageName::offer(key, blob))
    }

    pub fn discard_named(&self, name: StageName) -> io::Result<()> {
        match lock_stage(&self.dir.join(name.0), false) {
            Ok(stage) => self.discard_import(stage),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Remove only inactive, canonical stages absent from the live offers.
    /// Skip a busy directory or stage rather than interfering with a writer.
    pub fn sweep_stages<'a>(
        &self,
        live: impl IntoIterator<Item = (&'a Key, Blob)>,
    ) -> io::Result<usize> {
        let live: HashSet<_> = live
            .into_iter()
            .map(|(key, blob)| stage_name(key, blob))
            .collect();
        let guard = import_lock(&self.dir)?;
        match guard.try_lock() {
            Ok(()) => (),
            Err(fs::TryLockError::WouldBlock) => return Ok(0),
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
        let mut removed = 0;
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !is_stage(name) || live.contains(name) || !entry.file_type()?.is_file() {
                continue;
            }
            match lock_stage(&entry.path(), false) {
                Ok(stage) => {
                    stage.file.close()?;
                    removed += 1;
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::NotFound) => (),
                Err(e) => return Err(e),
            }
        }
        if removed > 0 {
            sync_dir(&self.dir)?;
        }
        Ok(removed)
    }

    pub(crate) fn measure(file: File, limit: u64) -> io::Result<Blob> {
        copy(file, io::sink(), limit, &mut |_| Ok(()))
    }

    fn store(&self, source: impl Read, limit: u64, expected: Option<Blob>) -> io::Result<Blob> {
        let mut import = self.staging_file()?;
        let blob = copy(source, &mut import.file, limit, &mut |_| Ok(()))?;
        if expected.is_some_and(|e| e != blob) {
            return Err(invalid("blob content mismatch"));
        }
        self.install_verified(import, blob)
    }

    /// Hash the input as it is staged. Do any costly deduplication check
    /// here, off the event loop, without rereading the input or stage.
    pub(crate) fn prepare_import(
        &self,
        source: File,
        size: u64,
        expected: Option<Blob>,
        check: &mut Check<'_>,
    ) -> io::Result<PreparedImport> {
        check(0)?;
        let mut import = self.staging_file()?;
        let blob = copy(source, &mut import.file, size, check)?;
        if blob.size != size || expected.is_some_and(|e| e != blob) {
            return Err(invalid("blob content mismatch"));
        }
        self.prepare_install(import, blob, check)
    }

    fn prepare_install(
        &self,
        import: Import,
        blob: Blob,
        check: &mut Check<'_>,
    ) -> io::Result<PreparedImport> {
        let size = blob.size;
        check(size)?;
        import.file.as_file().sync_all()?;
        check(size)?;
        let reuse = match self.copy_verified(blob, io::sink(), &mut |_| check(size)) {
            Ok(_) => true,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => false,
            Err(e) => return Err(e),
        };
        check(size)?;
        Ok(PreparedImport {
            blob,
            import,
            reuse,
            outboard: None,
        })
    }

    /// The caller must have measured this exact private staging file.
    pub(crate) fn install_verified(&self, import: Import, blob: Blob) -> io::Result<Blob> {
        let prepared = self.prepare_install(import, blob, &mut |_| Ok(()))?;
        self.publish_import(prepared)?;
        Ok(blob)
    }

    pub(crate) fn publish_import(&self, prepared: PreparedImport) -> io::Result<()> {
        let file = prepared.import.file;
        let path = self.dir.join(prepared.blob.id.to_string());
        match file.persist_noclobber(&path) {
            Ok(_) => (),
            Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {
                if !path.symlink_metadata()?.is_file() {
                    return Err(invalid("invalid blob file"));
                }
                if prepared.reuse {
                    // A durable stage deliberately survives ordinary drop.
                    e.file.close()?;
                } else {
                    // Replace a damaged regular file, never edit it in place.
                    // Racing writers publish the same verified bytes.
                    e.file.persist(&path)?;
                }
            }
            Err(e) => return Err(e.into()),
        }
        if let Some(outboard) = prepared.outboard {
            // A lost cache is rebuilt on demand. Never fail publication of
            // the already installed payload just because a cache rename failed.
            let _ = outboard.persist(self.play_index_path(prepared.blob.id));
        }
        // Also covers another writer that published but hasn't synced yet.
        sync_dir(&self.dir)
    }

    /// The caller must verify the digest before releasing any bytes.
    pub(crate) fn open_sized(&self, blob: Blob) -> io::Result<File> {
        let path = self.dir.join(blob.id.to_string());
        if !path.symlink_metadata()?.is_file() {
            return Err(invalid("invalid blob file"));
        }
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != blob.size {
            return Err(invalid("blob content mismatch"));
        }
        Ok(file)
    }

    fn copy_verified(
        &self,
        blob: Blob,
        target: impl Write,
        check: &mut Check<'_>,
    ) -> io::Result<File> {
        let mut file = self.open_sized(blob)?;
        if copy(&mut file, target, blob.size, check)? != blob {
            return Err(invalid("blob content mismatch"));
        }
        Ok(file)
    }

    /// Missing files return `NotFound`; damaged content returns `InvalidData`.
    pub fn verify(&self, blob: Blob) -> io::Result<()> {
        self.copy_verified(blob, io::sink(), &mut |_| Ok(()))
            .map(drop)
    }

    pub(crate) fn recheck(
        &self,
        blob: Blob,
        previous: Option<Stamp>,
        check: &mut Check<'_>,
    ) -> io::Result<Option<Stamp>> {
        check(0)?;
        let mut file = self.open_sized(blob)?;
        let current = stamp(&file)?;
        if current.is_none() || current != previous {
            let actual = copy(&mut file, io::sink(), blob.size, check)?;
            if actual != blob {
                return Err(invalid("blob content mismatch"));
            }
        }
        if current != stamp(&self.open_sized(blob)?)? {
            return Err(io::Error::other("blob changed during verification"));
        }
        Ok(current)
    }

    /// For a trusted local read-only player that requires a filesystem path.
    pub(crate) fn verified_path(
        &self,
        blob: Blob,
        check: &mut Check<'_>,
    ) -> io::Result<(PathBuf, Option<Stamp>)> {
        let verified = self.recheck(blob, None, check)?;
        let path = std::path::absolute(self.dir.join(blob.id.to_string()))?;
        Ok((path, verified))
    }

    /// Stream without a temporary copy. Verify the entire file first, then
    /// rewind the same read-only handle. The store only replaces files by
    /// rename, so a repair cannot change an open stream. This requires that
    /// no outside writer modifies stored files in place while in use.
    pub fn open_verified(&self, blob: Blob) -> io::Result<File> {
        let mut file = self.copy_verified(blob, io::sink(), &mut |_| Ok(()))?;
        file.rewind()?;
        Ok(file)
    }

    /// Return an independent, verified snapshot for local use. Unlike
    /// [`Self::open_verified`], this needs temporary disk space for a full copy.
    pub fn read(&self, blob: Blob) -> io::Result<File> {
        let mut file = tempfile::tempfile_in(&self.dir)?;
        self.copy_verified(blob, &mut file, &mut |_| Ok(()))?;
        file.rewind()?;
        Ok(file)
    }

    /// Publish a verified copy at a new local path. Never replace an existing file.
    pub fn export(&self, blob: Blob, destination: impl AsRef<Path>) -> io::Result<()> {
        self.prepare_export(blob, destination.as_ref(), &mut |_| Ok(()))?
            .publish()
    }

    pub(crate) fn prepare_export(
        &self,
        blob: Blob,
        destination: &Path,
        check: &mut Check<'_>,
    ) -> io::Result<Export> {
        let mut export = Export::new(destination)?;
        check(0)?;
        self.copy_verified(blob, &mut export.file, check)?;
        check(blob.size)?;
        export.file.as_file().sync_all()?;
        check(blob.size)?;
        Ok(export)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[cfg(unix)]
    #[test]
    fn restoring_mtime_is_not_enough_to_reuse_a_verified_stamp() {
        use std::os::unix::fs::MetadataExt;

        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::open(dir.path()).unwrap();
        let blob = store.import(&b"abc"[..], 3).unwrap();
        let path = dir.path().join(blob.id.to_string());
        let mut file = File::options().write(true).open(path).unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        file.write_all(b"xyz").unwrap();
        file.set_modified(modified).unwrap();
        let m = file.metadata().unwrap();
        // Model an earlier verification even on a filesystem where both
        // writes fall within the same clock tick. Only ctime differs.
        let mut earlier = Stamp {
            device: m.dev(),
            inode: m.ino(),
            size: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        };
        assert!(stamp(&file).unwrap() == Some(earlier));
        let current = earlier.to_string();
        earlier.changed.1 = (earlier.changed.1 + 1) % 1_000_000_000;
        assert_ne!(current, earlier.to_string());
        let damaged = store.recheck(blob, Some(earlier), &mut |_| Ok(()));
        assert_eq!(damaged.err().unwrap().kind(), ErrorKind::InvalidData);
    }

    #[cfg(unix)]
    #[test]
    fn stamps_do_not_certify_replacements_or_races() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::open(dir.path()).unwrap();
        let blob = store.import(&b"abc"[..], 3).unwrap();
        let path = dir.path().join(blob.id.to_string());
        let previous = store.recheck(blob, None, &mut |_| Ok(())).unwrap();
        let mut progress = vec![];
        store
            .recheck(blob, previous, &mut |n| {
                progress.push(n);
                Ok(())
            })
            .unwrap();
        assert_eq!(progress, [0]);
        let replace = || {
            let mut replacement = NamedTempFile::new_in(dir.path()).unwrap();
            replacement.write_all(b"xyz").unwrap();
            replacement.persist(&path).unwrap();
        };
        let mut changed = false;
        let result = store.verified_path(blob, &mut |n| {
            if n > 0 && !changed {
                replace();
                changed = true;
            }
            Ok(())
        });
        assert_eq!(result.err().unwrap().kind(), ErrorKind::Other);
        let damaged = store.recheck(blob, previous, &mut |_| Ok(()));
        assert_eq!(damaged.err().unwrap().kind(), ErrorKind::InvalidData);
        store.import_verified(&b"abc"[..], blob, 3).unwrap();
        let (opened, current) = store.verified_path(blob, &mut |_| Ok(())).unwrap();
        assert_eq!(opened, path);
        assert_ne!(current.unwrap().to_string(), previous.unwrap().to_string());

        // Keep both the inode and size. Set a distinct mtime first so
        // this test also works on filesystems with coarse timestamps.
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        let mut writer = Some(file);
        let result = store.verified_path(blob, &mut |n| {
            if n == blob.size
                && let Some(mut file) = writer.take()
            {
                file.write_all(b"xyz")?;
            }
            Ok(())
        });
        assert!(writer.is_none());
        assert_eq!(fs::read(&path).unwrap(), b"xyz");
        assert_eq!(result.err().unwrap().kind(), ErrorKind::Other);
    }

    #[test]
    fn cancelled_during_eof_never_completes_even_for_empty_files() {
        struct Eof<'a>(&'a Cell<bool>);
        impl Read for Eof<'_> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                self.0.set(true);
                Ok(0)
            }
        }
        let cancelled = Cell::new(false);
        let result = copy(Eof(&cancelled), io::sink(), 0, &mut |_| {
            if cancelled.get() {
                Err(ErrorKind::Interrupted.into())
            } else {
                Ok(())
            }
        });
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Interrupted);
    }
}
