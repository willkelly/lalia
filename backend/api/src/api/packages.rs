//! Local extension files. Only a reviewed package may enter the worker.
#[cfg(feature = "highlight-trial")]
use lalia_highlight_desktop::Worker;
use lalia_release::package::{self, Package};
use std::fs::{self, File, Metadata};
#[cfg(any(feature = "highlight-trial", feature = "installed-extensions"))]
use std::io::Write;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
#[cfg(feature = "highlight-trial")]
use std::time::{Duration, Instant};
#[cfg(any(feature = "highlight-trial", feature = "installed-extensions"))]
use tempfile::NamedTempFile;

pub mod dialog;
// Saved grants need the full API. The isolated package tests link neither
// test-support nor the host.
#[cfg(any(
    feature = "installed-extensions",
    all(test, feature = "highlight-trial", feature = "test-support")
))]
pub(crate) mod permissions;
#[cfg(any(
    feature = "installed-extensions",
    all(test, feature = "highlight-trial", feature = "test-support")
))]
mod records;
pub mod recovery;
#[cfg(any(
    all(windows, feature = "installed-extensions"),
    all(
        test,
        feature = "highlight-trial",
        feature = "test-support",
        target_os = "linux"
    )
))]
pub(crate) mod worker_profile;

#[cfg(test)]
mod tests;

fn link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

fn regular(path: &Path) -> io::Result<File> {
    let meta = fs::symlink_metadata(path)?;
    if link(&meta) || !meta.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    File::open(path)
}

#[cfg(feature = "highlight-trial")]
pub fn read_file(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    read_bounded(regular(path)?, limit)
}

fn read_package(path: &Path) -> io::Result<Vec<u8>> {
    let file = regular(path)?;
    let meta = file.metadata()?;
    if meta.is_file() && meta.len() > u64::try_from(package::MAX_LEN).unwrap() {
        return Err(io::Error::other(package::oversized(file)?));
    }
    read_bounded(file, package::MAX_LEN)
}

/// Limit the read itself even if the file grows.
fn read_bounded(file: File, limit: usize) -> io::Result<Vec<u8>> {
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("file changed"));
    }
    let mut bytes = Vec::new();
    let limit = limit.min(package::MAX_LEN);
    file.take(u64::try_from(limit).unwrap() + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other("file too large"));
    }
    Ok(bytes)
}

pub(super) fn invalid(error: &io::Error) -> Option<&package::Invalid> {
    error.get_ref()?.downcast_ref()
}

fn verify(bytes: &[u8]) -> io::Result<Package<'_>> {
    #[cfg(not(feature = "installed-extensions"))]
    let result = package::open(bytes);
    #[cfg(feature = "installed-extensions")]
    let result = package::inspect(bytes);
    result.map_err(io::Error::other)
}

/// The reviewed bytes are private and move into the install operation.
pub struct Review {
    bytes: Vec<u8>,
    source: Option<Box<dyn Fn() -> bool + Send>>,
}

impl Review {
    pub fn read(path: &Path) -> io::Result<Self> {
        let review = Self::verified(path)?;
        #[cfg(feature = "installed-extensions")]
        if !permissions::supported(&review.details().request) {
            return Err(io::Error::other(package::Invalid::Newer));
        }
        Ok(review)
    }

    // A signed copy with understood but unsupported requests can still
    // be identified, compared with its replacement and removed.
    fn verified(path: &Path) -> io::Result<Self> {
        let bytes = read_package(path)?;
        verify(&bytes)?;
        Ok(Self {
            bytes,
            source: None,
        })
    }

    pub(super) fn with_post(mut self, current: impl Fn() -> bool + Send + 'static) -> Self {
        self.source = Some(Box::new(current));
        self
    }

    fn current(&self) -> io::Result<()> {
        if self.source.as_ref().is_some_and(|check| !check()) {
            return Err(io::Error::other("something changed; inspect again"));
        }
        Ok(())
    }

    pub fn details(&self) -> Package<'_> {
        verify(&self.bytes).expect("immutable verified package")
    }

    /// The attachment identifies the whole signed file using the same
    /// BLAKE3 digest as the file transfer, independently of the package pin.
    pub(super) fn matches_file(&self, size: u64, hash: &[u8; 32]) -> bool {
        u64::try_from(self.bytes.len()) == Ok(size) && lalia_node::blake3_hash(&self.bytes) == *hash
    }
}

#[cfg(feature = "highlight-trial")]
fn reviewed(component: &[u8]) -> io::Result<()> {
    if component != include_bytes!("../../../../experiments/highlights/friends.wat") {
        return Err(io::Error::other("inspection only for this component"));
    }
    Ok(())
}

/// Prove the same closed set of replies in both orders, in fresh stores.
/// This trial can check its one known component against an exact oracle.
#[cfg(feature = "highlight-trial")]
pub(super) fn check(worker: &Path, component: &[u8]) -> io::Result<()> {
    reviewed(component)?;
    let mut worker = Worker::start(worker, component)?;
    exercise(|text, names, answers, deadline| worker.filter(text, names, answers, deadline))
}

#[cfg(feature = "highlight-trial")]
fn exercise(
    mut filter: impl FnMut(String, bool, bool, Instant) -> io::Result<u8>,
) -> io::Result<()> {
    let cases = ["", "film", "🎦\0film", "Film", "quiet", "film night"];
    let deadline = Instant::now() + Duration::from_secs(2);
    for text in cases.iter().chain(cases.iter().rev()) {
        for flags in 0..4 {
            let reply = filter(text.to_string(), flags & 1 != 0, flags & 2 != 0, deadline)?;
            if reply != if text.contains("film") { 3 } else { 0 } {
                return Err(io::Error::other("unexpected synthetic result"));
            }
        }
    }
    Ok(())
}

/// A dedicated directory under the developer's control. Hold the sidecar
/// through all checks and publication; a second opener must report busy.
pub struct Library {
    dir: PathBuf,
    lock: File,
}

impl Drop for Library {
    fn drop(&mut self) {
        // Closing our descriptor alone can leave a Unix lock held by
        // a concurrent child between fork and exec. Close follows even
        // if the OS refuses the explicit unlock.
        drop(self.lock.unlock());
    }
}

impl Library {
    pub fn open(dir: &Path) -> io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let meta = fs::symlink_metadata(dir)?;
        if link(&meta) || !meta.is_dir() {
            return Err(io::Error::other("expected a library directory"));
        }
        #[cfg(unix)]
        if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o077 != 0 {
            return Err(io::Error::other("library must be private"));
        }
        // Keep every later operation relative to the directory we locked,
        // even if the process changes its working directory.
        let dir = dir.canonicalize()?;
        let path = dir.join(".lock");
        match fs::symlink_metadata(&path) {
            Ok(meta) if link(&meta) || !meta.is_file() => return Err(io::Error::other("bad lock")),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        lock.try_lock()?;
        Ok(Self { dir, lock })
    }

    #[cfg(feature = "highlight-trial")]
    pub fn list(&self) -> io::Result<impl Iterator<Item = io::Result<Review>>> {
        let entries = fs::read_dir(&self.dir)?;
        Ok(entries.filter_map(|entry| {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(e) => return Some(Err(e)),
            };
            if path.extension()? != "lalia" {
                return None;
            }
            Some(Review::read(&path).and_then(|review| {
                if self.slot(&review.details()) != path {
                    return Err(io::Error::other("wrong slot"));
                }
                Ok(review)
            }))
        }))
    }

    fn slot(&self, package: &Package<'_>) -> PathBuf {
        self.dir.join(format!("filter-{}.lalia", package.name))
    }

    #[cfg(feature = "highlight-trial")]
    pub fn install(
        &mut self,
        review: Review,
        pin: [u8; 32],
        previous: Option<[u8; 32]>,
        worker: &Path,
    ) -> io::Result<()> {
        self.publish(review, pin, previous, |bytes| check(worker, bytes))
    }

    #[cfg(feature = "highlight-trial")]
    fn publish(
        &mut self,
        review: Review,
        pin: [u8; 32],
        previous: Option<[u8; 32]>,
        check: impl FnOnce(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let new = review.details();
        let dest = self.destination(&new, pin, previous)?;
        review.current()?;
        check(new.component)?;
        self.persist(review, dest, previous, || Ok(()))?;
        self.flush("installed")
    }

    #[cfg(any(feature = "highlight-trial", feature = "installed-extensions"))]
    fn destination(
        &self,
        new: &Package<'_>,
        pin: [u8; 32],
        previous: Option<[u8; 32]>,
    ) -> io::Result<PathBuf> {
        if new.pin != pin {
            return Err(io::Error::other("different package"));
        }
        let dest = self.slot(new);
        if let Some(old_pin) = previous {
            let previous = Review::verified(&dest)?;
            let old = previous.details();
            if old.name != new.name || old.pin != old_pin || old.publisher != new.publisher {
                return Err(io::Error::other("different installation or publisher"));
            }
        } else {
            if dest.try_exists()? {
                return Err(io::Error::other("already installed"));
            }
            self.require_space()?;
        }
        Ok(dest)
    }

    #[cfg(any(feature = "highlight-trial", feature = "installed-extensions"))]
    fn persist(
        &self,
        review: Review,
        dest: PathBuf,
        previous: Option<[u8; 32]>,
        live: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let mut tmp = NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(&review.bytes)?;
        tmp.as_file().sync_all()?;
        #[cfg(feature = "installed-extensions")]
        if previous.is_none() {
            self.forget(review.details().name)?;
        }
        live()?;
        review.current()?;
        if previous.is_some() {
            tmp.persist(dest)?;
        } else {
            tmp.persist_noclobber(dest)?;
        }
        Ok(())
    }

    // A failed sync cannot undo a successful rename or unlink.
    fn flush(&self, action: &str) -> io::Result<()> {
        lalia_node::flush(&self.dir).map_err(|e| {
            io::Error::other(format!(
                "package {action}, but could not sync the library: {e}"
            ))
        })
    }

    fn entry(&self, name: &str) -> io::Result<PathBuf> {
        if !package::valid_name(name) {
            return Err(io::Error::other("invalid slot name"));
        }
        // Match the supplied name against a directory entry. Never use it
        // as a path or open unrelated (possibly damaged) installations.
        let wanted = std::ffi::OsString::from(format!("filter-{name}.lalia"));
        let mut entries = self.entries()?;
        for entry in entries.by_ref().take(recovery::LIMIT) {
            let entry = entry?;
            if entry.file_name() != wanted {
                continue;
            }
            return Ok(entry.path());
        }
        if entries.next().transpose()?.is_some() {
            return Err(io::Error::other("incomplete library listing"));
        }
        Err(io::ErrorKind::NotFound.into())
    }

    fn installed(&self, name: &str) -> io::Result<Review> {
        let review = Review::verified(&self.entry(name)?)?;
        if review.details().name != name {
            return Err(io::Error::other("wrong slot"));
        }
        Ok(review)
    }

    fn unlink(&self, name: &str, pin: [u8; 32]) -> io::Result<()> {
        let review = self.installed(name)?;
        let installed = review.details();
        if installed.pin != pin {
            return Err(io::Error::other("different installation"));
        }
        fs::remove_file(self.slot(&installed))
    }

    #[cfg(not(feature = "installed-extensions"))]
    pub fn remove(&mut self, name: &str, pin: [u8; 32]) -> io::Result<()> {
        self.unlink(name, pin)?;
        self.flush("removed")
    }
}
