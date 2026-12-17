//! Immutable, private folder pages. Only relative names in the authenticated
//! tree participate in routing; they are never file names in the page store.
use crate::network_sync::FolderPage;
use iroh::endpoint::{Connection, ReadError, VarInt};
use lalia_core::{
    folders::{
        Entry, Error, Listing, MAX_DEPTH, Offer, component,
        pages::{self, Child, Link, Page, Root, Step},
    },
    history::Id,
};
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::watch;
use zeroize::Zeroizing;

mod selection;
pub use selection::Selection;

type Bytes = Zeroizing<Vec<u8>>;
const STAGE: &str = ".folder-pages-";
const RANDOM_CHARS: usize = 24;

/// The subscribed origin no longer offers this revision. Replan against
/// the next announcement; this never establishes absence of any file.
pub const REVISION_GONE: VarInt = VarInt::from_u32(0x474f4e45);

/// A publisher holds exactly one complete generation. The page files live
/// until the last user of this generation releases it.
#[derive(Clone, Default)]
pub enum Announcement {
    #[default]
    Withdrawn,
    Inline(Arc<Listing>, bool),
    Paged(Arc<Tree>, bool),
}

impl Announcement {
    pub fn offer(&self) -> Option<(Offer<'_>, bool)> {
        match self {
            Self::Withdrawn => None,
            Self::Inline(listing, auto) => Some((Offer::Inline(listing), *auto)),
            Self::Paged(tree, auto) => Some((Offer::Paged(tree.root()), *auto)),
        }
    }
}

fn invalid(_: Error) -> io::Error {
    ErrorKind::InvalidData.into()
}

// Allocate only for the bounded page, even if a local copy has been
// truncated, replaced or extended. The caller must verify the whole page.
fn read(path: &Path) -> io::Result<Bytes> {
    let mut options = File::options();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    let mut file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || !(1..=pages::MAX_PAGE as u64).contains(&meta.len()) {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = Zeroizing::new(vec![0; meta.len() as usize]);
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0])? != 0 {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

/// Build the next generation alongside the previous one. Each generation
/// owns its names, so dropping a cancelled build or the last reader of an
/// old tree cannot delete pages still in use.
struct Stage<'a> {
    dir: Generation,
    previous: Option<&'a Tree>,
}

struct Generation {
    path: PathBuf,
    temporary: Option<tempfile::TempDir>,
    // A blocking worker can outlive the session that started it. Even
    // after profile reopen, only reap a generation with no live holder.
    #[cfg(unix)]
    _lock: File,
}

impl Generation {
    fn path(&self) -> &Path {
        &self.path
    }

    fn load(&self, hash: Id) -> io::Result<Bytes> {
        read(&self.path.join(hex::encode(hash)))
    }
}

fn discard(cleanup: impl FnOnce() -> io::Result<()> + Send + 'static) {
    let job = move || {
        if let Err(e) = cleanup()
            && e.kind() != ErrorKind::NotFound
        {
            eprintln!("Could not remove temporary folder index: {}", e.kind());
        }
    };
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn_blocking(job);
    } else {
        job();
    }
}

impl Drop for Generation {
    fn drop(&mut self) {
        if let Some(dir) = self.temporary.take() {
            discard(move || dir.close());
        }
    }
}

/// The single staging location for a locked profile. Share this handle
/// with planning workers so startup can also find interrupted selections.
#[derive(Clone)]
pub struct Profile(PathBuf);

impl Profile {
    /// Call once under the profile lock, before starting any scans.
    pub fn open(path: &Path) -> Self {
        if let Err(error) = reap_stages(path) {
            eprintln!(
                "Could not inspect abandoned folder indexes: {}",
                error.kind()
            );
        }
        Self(path.to_owned())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Capture the names synchronously so a later build cannot be swept. Never
/// recurse through another directory or follow a link from an orphan.
fn reap_stages(profile: &Path) -> io::Result<()> {
    for entry in profile.read_dir()? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .and_then(|s| s.strip_prefix(STAGE))
            .is_some_and(|id| {
                id.len() == RANDOM_CHARS && id.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            && entry.file_type()?.is_dir()
        {
            let path = entry.path();
            discard(move || reap(&path));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn stage_directory(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open};
    Ok(open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

#[cfg(unix)]
fn reap(path: &Path) -> io::Result<()> {
    use rustix::fs::{AtFlags, Dir, FileType, unlinkat};
    let fd = stage_directory(path)?;
    match fd.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => return Ok(()),
        Err(fs::TryLockError::Error(e)) => return Err(e),
    }
    for entry in Dir::read_from(&fd)? {
        let entry = entry?;
        let name = entry.file_name();
        let bytes = name.to_bytes();
        if bytes.len() == 64
            && bytes.iter().all(u8::is_ascii_hexdigit)
            && entry.file_type() == FileType::RegularFile
        {
            unlinkat(&fd, name, AtFlags::empty())?;
        }
    }
    fs::remove_dir(path)
}

#[cfg(not(unix))]
fn reap(path: &Path) -> io::Result<()> {
    for entry in path.read_dir()? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            fs::remove_file(entry.path())?;
        }
    }
    fs::remove_dir(path)
}

pub struct Tree {
    dir: Generation,
    root: Root,
    revision: Id,
}

impl<'a> Stage<'a> {
    fn new(parent: &Path, previous: Option<&'a Tree>) -> io::Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(STAGE).rand_bytes(RANDOM_CHARS);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let dir = builder.tempdir_in(parent)?;
        #[cfg(unix)]
        let lock = {
            let lock = stage_directory(dir.path())?;
            lock.try_lock()?;
            lock
        };
        Ok(Self {
            dir: Generation {
                path: dir.path().to_owned(),
                temporary: Some(dir),
                #[cfg(unix)]
                _lock: lock,
            },
            previous,
        })
    }

    fn put(&self, link: Link, bytes: &[u8]) -> io::Result<()> {
        let name = hex::encode(link.hash);
        let path = self.dir.path().join(&name);
        // A repeated subtree can occur more than once even in one scan.
        if path.try_exists()? {
            return if read(&path)?.as_slice() == bytes {
                Ok(())
            } else {
                Err(ErrorKind::InvalidData.into())
            };
        }
        if let Some(previous) = self.previous {
            let old = previous.dir.path().join(name);
            if read(&old).is_ok_and(|prior| prior.as_slice() == bytes)
                && fs::hard_link(old, &path).is_ok()
            {
                return Ok(());
            }
        }
        // No reader sees this directory until every page has succeeded.
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(path)?.write_all(bytes)
    }

    // Keep only one input row and the bounded radix lookahead per open
    // directory. The directory stack is bounded independently of radix depth.
    fn directory(
        &self,
        input: &mut std::iter::Peekable<impl Iterator<Item = io::Result<Entry>>>,
        prefix: &str,
        depth: u8,
    ) -> io::Result<Link> {
        struct BuildError(io::Error);
        impl From<Error> for BuildError {
            fn from(error: Error) -> Self {
                Self(invalid(error))
            }
        }
        let rows = std::iter::from_fn(|| {
            let entry = match input.peek()? {
                Ok(entry) => entry,
                Err(_) => return input.next().map(|row| row.map(Child::File)),
            };
            let relative = entry.path.strip_prefix(prefix)?;
            if let Some((name, _)) = relative.split_once('/') {
                if depth == MAX_DEPTH || !component(name) {
                    return Some(Err(ErrorKind::InvalidData.into()));
                }
                let name = name.to_owned();
                let child = self.directory(input, &format!("{prefix}{name}/"), depth + 1);
                return Some(child.map(|link| Child::Directory(name, link)));
            }
            input.next().map(|row| {
                row.map(|mut entry| {
                    entry.path.drain(..prefix.len());
                    Child::File(entry)
                })
            })
        });
        pages::build(rows.map(|row| row.map_err(BuildError)), |link, bytes| {
            self.put(link, bytes).map_err(BuildError)
        })
        .map_err(|e| e.0)
    }
}

impl Tree {
    /// Stage a large tree from a depth-first scan, siblings in UTF-8 byte
    /// order. This is component order (`a/z` before `a!`), not flat path
    /// order. Invalid or incomplete scans leave no published generation.
    pub fn build(
        parent: &Path,
        previous: Option<&Tree>,
        name: String,
        entries: impl IntoIterator<Item = io::Result<Entry>>,
    ) -> io::Result<Self> {
        if !component(&name) {
            return Err(ErrorKind::InvalidData.into());
        }
        let stage = Stage::new(parent, previous)?;
        let directory = stage.directory(&mut entries.into_iter().fuse().peekable(), "", 0)?;
        let root = Root {
            name,
            directory,
            metadata: vec![],
        };
        let revision = root.revision().map_err(invalid)?;
        Ok(Self {
            dir: stage.dir,
            root,
            revision,
        })
    }

    pub fn root(&self) -> &Root {
        &self.root
    }

    pub fn revision(&self) -> Id {
        self.revision
    }

    /// Walk a complete generation in the same component order as `build`.
    /// Only retain one leaf per open directory, not a work list containing
    /// every descendant. Any error terminates the entire traversal.
    pub fn entries(&self) -> impl Iterator<Item = io::Result<Entry>> + '_ {
        self.dir.entries(self.root.directory)
    }

    /// Return only a page on the requested route from this exact root.
    /// A guessed digest, even one present in this generation, is no grant.
    pub fn page(
        &self,
        revision: Id,
        path: &str,
        row: Option<u64>,
        hash: Id,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Bytes> {
        if revision != self.revision {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let mut route = self
            .root
            .route(path, row)
            .map_err(|_| ErrorKind::InvalidInput)?;
        loop {
            if cancelled() {
                return Err(ErrorKind::Interrupted.into());
            }
            let next = route.request().link().hash;
            // Keep filesystem failures (including EACCES) distinct from
            // rejecting an invalid or unauthorized route.
            let bytes = self.dir.load(next).map_err(io::Error::other)?;
            // A bad row in an otherwise valid directory is a request error,
            // not a corrupt generation. Only reverify on the error path.
            let request = route.request().clone();
            let step = route.advance(&bytes).map_err(|error| {
                if request.verify(&bytes).is_err() {
                    invalid(error)
                } else {
                    ErrorKind::InvalidInput.into()
                }
            })?;
            if next == hash {
                return Ok(bytes);
            }
            let Step::Next(child) = step else {
                return Err(ErrorKind::PermissionDenied.into());
            };
            route = child;
        }
    }
}

impl Generation {
    fn entries(&self, directory: Link) -> impl Iterator<Item = io::Result<Entry>> + '_ {
        let mut stack = vec![Directory::new(directory, 0)];
        let mut prefix = String::new();
        std::iter::from_fn(move || {
            loop {
                let dir = stack.last_mut()?;
                prefix.truncate(dir.prefix_len);
                match dir.next(self) {
                    Ok(Some(Child::File(mut entry))) => {
                        entry.path.insert_str(0, &prefix);
                        return Some(Ok(entry));
                    }
                    Ok(Some(Child::Directory(name, link))) => {
                        prefix.push_str(&name);
                        prefix.push('/');
                        stack.push(Directory::new(link, prefix.len()));
                    }
                    Ok(None) => {
                        stack.pop();
                    }
                    Err(error) => {
                        stack.clear();
                        return Some(Err(error));
                    }
                }
            }
        })
    }
}

struct Directory {
    link: Link,
    prefix_len: usize,
    next: u64,
    rows: std::vec::IntoIter<Child>,
}

impl Directory {
    fn new(link: Link, prefix_len: usize) -> Self {
        Self {
            link,
            prefix_len,
            next: 0,
            rows: Vec::new().into_iter(),
        }
    }

    fn accept(&mut self, offset: u64, rows: Vec<Child>) -> io::Result<()> {
        if offset != 0 || rows.is_empty() || rows.len() as u64 > self.link.count - self.next {
            return Err(ErrorKind::InvalidData.into());
        }
        self.next += rows.len() as u64;
        self.rows = rows.into_iter();
        Ok(())
    }

    fn next(&mut self, tree: &Generation) -> io::Result<Option<Child>> {
        if let Some(row) = self.rows.next() {
            return Ok(Some(row));
        }
        if self.next == self.link.count {
            return Ok(None);
        }
        let mut request = self.link.directory();
        let mut offset = self.next;
        loop {
            let bytes = tree.load(request.link().hash)?;
            match request.verify(&bytes).map_err(invalid)?.page {
                Page::Branch(branch) => {
                    (request, offset) = branch.at(offset).ok_or(ErrorKind::InvalidData)?;
                }
                Page::Leaf(rows) => {
                    self.accept(offset, rows)?;
                    return Ok(self.rows.next());
                }
            }
        }
    }
}

/// One browser or planner on one live origin subscription. The driver
/// retires the grant on replacement, withdrawal, pause or permission loss.
/// Even hits in this small cache must pass the current route's checks.
pub struct Reader {
    connection: Connection,
    grant: watch::Receiver<()>,
    root: Root,
    revision: Id,
    cache: VecDeque<(Id, Bytes)>,
}

impl Reader {
    /// Supply the root verified against this origin's subscription.
    pub fn new(connection: Connection, grant: watch::Receiver<()>, root: Root) -> io::Result<Self> {
        if connection.alpn() != crate::transport::ALPN {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let revision = root.revision().map_err(invalid)?;
        Ok(Self {
            connection,
            grant,
            root,
            revision,
            cache: VecDeque::new(),
        })
    }

    async fn fetch(connection: &Connection, request: FolderPage) -> io::Result<Bytes> {
        let mut stream = request.open(connection).await?;
        // Read through FIN. No trailing bytes, JSON receipts, or truncated
        // responses can stand in for an authenticated page.
        let mut bytes = Zeroizing::new(vec![0; pages::MAX_PAGE + 1]);
        let mut len = 0;
        while let Some(n) = stream.read(&mut bytes[len..]).await.map_err(|e| match e {
            ReadError::Reset(REVISION_GONE) => io::Error::from(ErrorKind::StaleNetworkFileHandle),
            ReadError::Reset(iroh_blobs::protocol::ERR_PERMISSION) => {
                ErrorKind::PermissionDenied.into()
            }
            other => other.into(),
        })? {
            len += n;
            if len > pages::MAX_PAGE {
                return Err(ErrorKind::InvalidData.into());
            }
        }
        bytes.truncate(len);
        Ok(bytes)
    }

    fn check(&self) -> io::Result<()> {
        if self.grant.has_changed().unwrap_or(true) || self.connection.close_reason().is_some() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    fn remember(&mut self, hash: Id, bytes: Bytes) {
        // At most 16 wire buffers (~786 KiB) independent of tree size.
        if self.cache.len() == 16 {
            self.cache.pop_front();
        }
        self.cache.push_back((hash, bytes));
    }

    async fn uncached(&mut self, hash: Id, path: &str, row: Option<u64>) -> io::Result<Bytes> {
        let request = FolderPage {
            revision: self.revision,
            hash,
            path: path.to_owned(),
            row,
        };
        // `changed` marks a notification as seen. Keep the original
        // receiver pinned to the grant that created this reader.
        let mut cancelled = self.grant.clone();
        let result = tokio::select! {
            biased;
            _ = cancelled.changed() => return Err(ErrorKind::PermissionDenied.into()),
            bytes = Self::fetch(&self.connection, request) => bytes,
        };
        if let Err(error) = &result
            && matches!(
                error.kind(),
                ErrorKind::StaleNetworkFileHandle | ErrorKind::PermissionDenied
            )
        {
            // A stream reset can arrive before the signed change.
            // Retire cached routes too, even if the caller retries.
            self.grant.mark_changed();
            self.cache.clear();
        }
        result
    }

    /// Resolve a named entry or one directory window. Missing bytes are
    /// an error, never evidence that a previously followed file is gone.
    pub async fn resolve<'a>(&mut self, path: &'a str, row: Option<u64>) -> io::Result<Step<'a>> {
        let mut route = self.root.route(path, row).map_err(invalid)?;
        loop {
            self.check()?;
            let hash = route.request().link().hash;
            let bytes = if let Some(i) = self.cache.iter().position(|(id, _)| *id == hash) {
                self.cache.remove(i).unwrap().1
            } else {
                self.uncached(hash, path, row).await?
            };
            let step = route.advance(&bytes).map_err(invalid)?;
            self.remember(hash, bytes);
            self.check()?;
            match step {
                Step::Next(next) => route = next,
                final_step => return Ok(final_step),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia_core::history::channel::FileObject;

    fn entry(path: String) -> Entry {
        Entry {
            path,
            file: FileObject {
                size: 42,
                ciphertext: [1; 32],
                key: [2; 32],
            },
            digest: [3; 32],
        }
    }

    fn rows() -> impl Iterator<Item = io::Result<Entry>> {
        (0..5000)
            .map(|i| Ok(entry(format!("a/photos/{i:04}"))))
            .chain([Ok(entry("a!".into())), Ok(entry("b/title".into()))])
    }

    #[test]
    fn startup_only_reaps_abandoned_pages_under_reserved_names() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let parent = profile.path();
        let orphan = Stage::new(parent, None)?
            .dir
            .temporary
            .take()
            .unwrap()
            .keep();
        fs::write(orphan.join(hex::encode([1; 32])), b"incomplete")?;
        let unrelated = parent.join(format!("{STAGE}notes"));
        fs::create_dir(&unrelated)?;
        let keep = unrelated.join(hex::encode([2; 32]));
        fs::write(&keep, b"other")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            &unrelated,
            parent.join(format!("{STAGE}{}", "z".repeat(RANDOM_CHARS))),
        )?;
        Profile::open(parent);
        assert!(!orphan.try_exists()?);
        assert_eq!(fs::read(keep)?, b"other");
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn profile_reopen_does_not_sweep_a_live_generation() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let tree = Tree::build(tmp.path(), None, "Books".into(), rows())?;
        Profile::open(tmp.path());
        assert!(
            tree.entries()
                .map(Result::unwrap)
                .eq(rows().map(Result::unwrap))
        );
        drop(tree);
        assert_eq!(tmp.path().read_dir()?.count(), 0);
        Ok(())
    }

    #[test]
    fn stage_reuses_immutable_pages_but_never_trusts_stored_bytes() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let build = |old: Option<&Tree>| Tree::build(profile.path(), old, "Library".into(), rows());
        let first = build(None)?;
        let tree = build(Some(&first))?;
        assert_eq!(first.revision, tree.revision);
        assert_eq!(tree.root.directory.files, 5002);
        assert_eq!(tree.root.directory.count, 3);
        let root = tree.root.directory.hash;
        let root_path = tree.dir.path().join(hex::encode(root));
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(root_path.metadata()?.nlink(), 2);
            assert_eq!(root_path.metadata()?.mode() & 0o077, 0);
            assert_eq!(tree.dir.path().metadata()?.mode() & 0o077, 0);
        }
        drop(first);
        let revision = tree.revision;
        let page = |path, row, hash| tree.page(revision, path, row, hash, || false);
        let bytes = page("a/photos", Some(4980), root)?;
        let Step::Next(next) = tree
            .root
            .route("a/photos", Some(4980))
            .unwrap()
            .advance(&bytes)
            .unwrap()
        else {
            panic!()
        };
        let child = next.request().link().hash;
        assert!(page("a/photos/4980", None, child).is_ok());
        assert!(page("b", Some(0), child).is_err());
        assert!(page("a/..", None, root).is_err());
        assert!(tree.page([0; 32], "", Some(0), root, || false).is_err());
        assert!(tree.page(revision, "", Some(0), root, || true).is_err());
        fs::write(&root_path, &bytes[..bytes.len() - 1])?;
        assert!(page("a/photos/4980", None, child).is_err());
        let repaired = build(Some(&tree))?;
        assert_eq!(repaired.revision, revision);
        assert_eq!(repaired.dir.load(root)?, bytes);
        drop((tree, repaired));
        assert_eq!(profile.path().read_dir()?.count(), 0);
        Ok(())
    }

    #[test]
    fn a_late_failure_cannot_leave_a_partial_generation() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        assert!(Tree::build(profile.path(), None, "Library".into(), rows().take(4096)).is_err());
        for tail in [
            Err(ErrorKind::Interrupted.into()),
            Ok(entry("a/duplicate".into())),
            Ok(entry("b/title".into())),
            Ok(entry("c/../x".into())),
        ] {
            assert!(
                Tree::build(profile.path(), None, "Library".into(), rows().chain([tail])).is_err()
            );
            assert_eq!(profile.path().read_dir()?.count(), 0);
        }
        let deep = |depth| rows().chain([Ok(entry(format!("{}x", "z/".repeat(depth))))]);
        assert!(Tree::build(profile.path(), None, "Library".into(), deep(32)).is_ok());
        assert!(Tree::build(profile.path(), None, "Library".into(), deep(33)).is_err());
        Ok(())
    }

    #[test]
    fn an_incomplete_walk_cannot_look_like_a_shorter_listing() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let tree = Tree::build(profile.path(), None, "Library".into(), rows())?;
        assert!(
            tree.entries()
                .map(Result::unwrap)
                .eq(rows().map(Result::unwrap))
        );
        let bytes = tree.dir.load(tree.root.directory.hash)?;
        let Step::Next(next) = tree
            .root
            .route("b/title", None)
            .unwrap()
            .advance(&bytes)
            .unwrap()
        else {
            panic!()
        };
        fs::remove_file(
            tree.dir
                .path()
                .join(hex::encode(next.request().link().hash)),
        )?;
        let mut entries = tree.entries();
        for _ in 0..5001 {
            entries.next().unwrap()?;
        }
        assert_eq!(
            entries.next().unwrap().unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert!(entries.next().is_none());
        Ok(())
    }
}
