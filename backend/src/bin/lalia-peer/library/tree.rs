//! A private review of a whole folder. A monitor only invalidates the
//! review; it never updates the snapshot or offers any of its files.

use super::disk;
use lalia::blob::network::ReviewIndexes;
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
#[path = "tree/index.rs"]
mod index;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stamp {
    identity: disk::Stamp,
    size: u64,
}

impl Stamp {
    pub fn size(&self) -> u64 {
        self.size
    }
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub name: String,
    pub count: usize,
    pub bytes: u64,
    pub skipped: usize,
    /// Stable across edits to the directory, unlike its full scan stamp.
    /// Absent when the filesystem cannot distinguish a recycled inode.
    pub root_id: Option<[u8; 32]>,
    root: PathBuf,
    // The empty relative path denotes the selected root.
    #[cfg(target_os = "linux")]
    entries: index::Index,
}

#[cfg(target_os = "linux")]
pub use linux::{Monitor, check_lease, check_writer};

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use index::{Builder, Index, Mark};
    use lalia_core::{folders::MAX_DEPTH, history::channel::FileObject};
    use rustix::fs::{
        self, AtFlags, Dir, FileType,
        inotify::{self, CreateFlags, WatchFlags as Watch},
    };
    use std::os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    };
    use tokio::io::{Interest, unix::AsyncFd};

    const MAX_FILES: usize = 4096;
    const MAX_PATH_BYTES: usize = 1 << 20;
    const MAX_ENTRIES: usize = 131_072;

    fn visible(bytes: &[u8]) -> Option<&str> {
        let name = disk::display_name(bytes)?;
        lalia_core::folders::component(name).then_some(name)
    }

    fn root_name(root: &Path) -> io::Result<&str> {
        root.file_name()
            .and_then(|s| visible(s.as_bytes()))
            .ok_or(io::ErrorKind::InvalidInput.into())
    }

    fn changed() -> io::Error {
        io::Error::other("folder changed")
    }

    fn check(file: &File, expected: disk::Stamp) -> io::Result<()> {
        if disk::identity(&fs::fstat(file)?) != expected {
            return Err(changed());
        }
        Ok(())
    }

    // A paused writer can pass two metadata scans. Probe with a Linux
    // read lease; dropping the returned file releases it immediately.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    pub fn check_writer(file: File) -> io::Result<File> {
        use std::ffi::c_int;
        // rustix does not expose the lease commands. These constants use
        // the Linux x86-64 and AArch64 fcntl and signal ABIs.
        const F_SETSIG: c_int = 10;
        const F_SETLEASE: c_int = 1024;
        const F_RDLCK: c_int = 0;
        const SIGURG: c_int = 23;
        unsafe extern "C" {
            fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        }
        // If a writer races the close, notify via the normally ignored
        // SIGURG instead of fatal SIGIO. Never change process signal handlers.
        for (cmd, arg) in [(F_SETSIG, SIGURG), (F_SETLEASE, F_RDLCK)] {
            // SAFETY: file owns the descriptor, and both commands take an int.
            if unsafe { fcntl(file.as_raw_fd(), cmd, arg) } == -1 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(file)
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub fn check_writer(_: File) -> io::Result<File> {
        Err(io::ErrorKind::Unsupported.into())
    }

    // During a lease break F_GETLEASE reports the *target* type, even
    // before the writer's open completes or the kernel revokes the lease.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    pub fn check_lease(file: &File) -> io::Result<()> {
        use std::ffi::c_int;
        const F_GETLEASE: c_int = 1025;
        const F_RDLCK: c_int = 0;
        unsafe extern "C" {
            fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        }
        // SAFETY: file owns the descriptor and F_GETLEASE takes no argument.
        match unsafe { fcntl(file.as_raw_fd(), F_GETLEASE) } {
            F_RDLCK => Ok(()),
            -1 => Err(io::Error::last_os_error()),
            _ => Err(io::ErrorKind::WouldBlock.into()),
        }
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub fn check_lease(_: &File) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn root_id(dir: &File) -> Option<[u8; 32]> {
        use std::os::unix::fs::MetadataExt;
        let meta = dir.metadata().ok()?;
        let birth = meta
            .created()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        let mut hash = blake3::Hasher::new_derive_key("lalia/local/folder/directory");
        hash.update(&meta.dev().to_be_bytes());
        hash.update(&meta.ino().to_be_bytes());
        hash.update(&birth.as_nanos().to_be_bytes());
        Some(*hash.finalize().as_bytes())
    }

    impl Snapshot {
        pub fn slots(&self) -> usize {
            self.entries.len()
        }

        // Ordinals include directories and are local to this snapshot.
        pub fn files(&self) -> impl Iterator<Item = io::Result<(usize, String, Stamp)>> + '_ {
            self.entries
                .rows()
                .enumerate()
                .filter_map(|(i, row)| match row {
                    Ok((path, Mark::File(stamp))) => Some(Ok((i, path, stamp))),
                    Ok((_, Mark::Directory(_))) => None,
                    Err(e) => Some(Err(e)),
                })
        }

        pub fn stamp(&self, relative: &str) -> io::Result<Option<(usize, Stamp)>> {
            Ok(match self.entries.find(relative)? {
                Some((i, Mark::File(stamp))) => Some((i, stamp)),
                _ => None,
            })
        }

        fn expected(&self, relative: &str) -> io::Result<Stamp> {
            self.stamp(relative)?
                .map(|(_, stamp)| stamp)
                .ok_or_else(changed)
        }

        fn directory(&self, relative: &str) -> io::Result<disk::Stamp> {
            match self.entries.find(relative)? {
                Some((_, Mark::Directory(stamp))) => Ok(stamp),
                _ => Err(changed()),
            }
        }

        // A clean inotify queue alone does not prove that the selected
        // path still resolves to this directory (e.g. a new mount).
        pub fn verify_root(&self, root: &Path) -> io::Result<()> {
            if root.as_os_str() != self.root.as_os_str() {
                return Err(changed());
            }
            check(&disk::directory(root)?, self.directory("")?)
        }

        pub fn open(&self, relative: &str) -> io::Result<File> {
            let expected = self.expected(relative)?;
            let mut dir = disk::directory(&self.root)?;
            check(&dir, self.directory("")?)?;
            let mut start = 0;
            for (end, _) in relative.match_indices('/') {
                let stamp = self.directory(&relative[..end])?;
                dir = disk::child_directory(&dir, relative[start..end].as_ref())?;
                check(&dir, stamp)?;
                start = end + 1;
            }
            let name = visible(&relative.as_bytes()[start..]).ok_or_else(changed)?;
            let file = disk::child_file(&dir, name.as_ref())?;
            check(&file, expected.identity)?;
            Ok(file)
        }

        pub fn verify(&self, relative: &str, file: &File) -> io::Result<()> {
            // A moved parent can leave the original file descriptor intact.
            // Check both the binding under the selected root and the handle.
            self.open(relative)?;
            check(file, self.expected(relative)?.identity)
        }
    }

    pub struct Monitor {
        fd: OwnedFd,
        scratch: ReviewIndexes,
    }

    impl std::fmt::Debug for Monitor {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            self.fd.fmt(f)
        }
    }

    impl Monitor {
        pub fn new(scratch: &ReviewIndexes) -> io::Result<Self> {
            Ok(Self {
                fd: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?,
                scratch: scratch.clone(),
            })
        }

        fn watch(&self, parent: &File, name: &str, flags: Watch) -> io::Result<()> {
            // inotify has no *at call. Resolve just one no-follow component
            // under our pinned descriptor, including "." for the dir itself.
            let path = format!("/proc/self/fd/{}/{name}", parent.as_raw_fd());
            inotify::add_watch(&self.fd, path, Watch::DONT_FOLLOW | Watch::MASK_ADD | flags)
                .map_err(|e| {
                    if e == rustix::io::Errno::NOSPC {
                        io::Error::new(io::ErrorKind::StorageFull, WatchLimit)
                    } else {
                        io::Error::from(e)
                    }
                })?;
            Ok(())
        }

        /// Leave the queue intact. Any event, including overflow, watch
        /// removal or unmount, permanently invalidates this review.
        pub fn dirty(&self) -> io::Result<bool> {
            Ok(rustix::io::ioctl_fionread(&self.fd)? != 0)
        }

        pub async fn changed(&mut self) -> io::Result<()> {
            // SAFETY: the BorrowedFd pins this OwnedFd for the lifetime of
            // the registration. Nobody replaces it or closes it manually.
            let fd =
                unsafe { AsyncFd::register_with_interest(self.fd.as_fd(), Interest::READABLE)? };
            fd.async_io(Interest::READABLE, |_| {
                if self.dirty()? {
                    Ok(())
                } else {
                    Err(io::ErrorKind::WouldBlock.into())
                }
            })
            .await
        }
    }

    #[derive(Debug)]
    pub(super) struct WatchLimit;

    impl std::fmt::Display for WatchLimit {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("inotify watch quota exhausted")
        }
    }

    impl std::error::Error for WatchLimit {}

    enum Pass<'a> {
        Collect(&'a mut Snapshot),
        Recheck(&'a Snapshot, Seen),
    }

    #[derive(Default)]
    struct Seen {
        bytes: u64,
        skipped: usize,
    }

    impl Pass<'_> {
        fn snapshot(&self) -> &Snapshot {
            match self {
                Self::Collect(snapshot) => snapshot,
                Self::Recheck(expected, _) => expected,
            }
        }

        fn skip(&mut self) {
            match self {
                Self::Collect(snapshot) => snapshot.skipped += 1,
                Self::Recheck(_, seen) => seen.skipped += 1,
            }
        }
    }

    struct Scan<'a, F> {
        monitor: &'a Monitor,
        builder: Builder,
        pass: Pass<'a>,
        progress: &'a mut dyn FnMut(&Snapshot, &str),
        cancelled: F,
        entries: usize,
        files: usize,
        path_bytes: usize,
    }

    impl<F: Fn() -> bool> Scan<'_, F> {
        fn active(&self) -> io::Result<()> {
            if (self.cancelled)() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        }

        fn visit(
            &mut self,
            dir: &File,
            prefix: &str,
            depth: u8,
            stamp: disk::Stamp,
        ) -> io::Result<()> {
            (self.progress)(self.pass.snapshot(), prefix);
            let changes = Watch::ATTRIB
                | Watch::MODIFY
                | Watch::CLOSE_WRITE
                | Watch::DELETE_SELF
                | Watch::MOVE_SELF;
            if let Pass::Collect(_) = self.pass {
                self.monitor.watch(
                    dir,
                    ".",
                    Watch::ONLYDIR | changes | Watch::CREATE | Watch::DELETE | Watch::MOVE,
                )?;
            }
            check(dir, stamp)?;
            // Never descend through a different directory, even though
            // file rows are compared sequentially after the walk.
            if let Pass::Recheck(expected, _) = self.pass
                && expected.directory(prefix)? != stamp
            {
                return Err(changed());
            }
            self.builder.push(
                &self.monitor.scratch,
                prefix.to_owned(),
                Mark::Directory(stamp),
            )?;

            for item in Dir::read_from(dir)? {
                let item = item?;
                let raw = item.file_name().to_bytes();
                if matches!(raw, b"." | b"..") {
                    continue;
                }
                self.active()?;
                self.entries += 1;
                if self.entries > MAX_ENTRIES {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                let Some(name) = visible(raw) else {
                    self.pass.skip();
                    continue;
                };
                (self.progress)(self.pass.snapshot(), prefix);
                let stat = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
                let kind = FileType::from_raw_mode(stat.st_mode);
                if !kind.is_dir() && !kind.is_file() {
                    self.pass.skip();
                    continue;
                }
                let relative = if prefix.is_empty() {
                    name.to_owned()
                } else {
                    format!("{prefix}/{name}")
                };
                self.path_bytes += relative.len();
                if self.path_bytes > MAX_PATH_BYTES {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                let identity = disk::identity(&stat);
                if kind.is_dir() {
                    if depth == MAX_DEPTH {
                        return Err(io::ErrorKind::FileTooLarge.into());
                    }
                    let child = disk::child_directory(dir, name.as_ref())?;
                    self.visit(&child, &relative, depth + 1, identity)?;
                } else {
                    let size =
                        u64::try_from(stat.st_size).map_err(|_| io::ErrorKind::InvalidData)?;
                    self.files += 1;
                    if self.files > MAX_FILES || size > FileObject::MAX_SIZE {
                        return Err(io::ErrorKind::FileTooLarge.into());
                    }
                    // The manifest and the desktop both require a signed
                    // 64-bit total. Reject overflow before reading contents.
                    let bytes = match &mut self.pass {
                        Pass::Collect(snapshot) => &mut snapshot.bytes,
                        Pass::Recheck(_, seen) => &mut seen.bytes,
                    };
                    *bytes = bytes
                        .checked_add(size)
                        .filter(|&n| n <= i64::MAX as u64)
                        .ok_or(io::ErrorKind::FileTooLarge)?;
                    // A directory watch alone misses writes via hard links
                    // outside the tree. Also prove the file is readable.
                    if let Pass::Collect(_) = self.pass {
                        self.monitor.watch(dir, name, changes)?;
                    }
                    check(&disk::child_file(dir, name.as_ref())?, identity)?;
                    let stamp = Stamp { identity, size };
                    self.builder
                        .push(&self.monitor.scratch, relative, Mark::File(stamp))?;
                    if let Pass::Collect(snapshot) = &mut self.pass {
                        snapshot.count += 1;
                    }
                }
            }
            check(dir, stamp)
        }
    }

    impl Monitor {
        pub fn scan(
            &self,
            root: &Path,
            cancelled: impl Fn() -> bool,
            progress: &mut dyn FnMut(&Snapshot, &str),
        ) -> io::Result<Snapshot> {
            let mut snapshot = Snapshot {
                name: root_name(root)?.to_owned(),
                root: root.to_owned(),
                count: 0,
                bytes: 0,
                entries: Index::Memory(Vec::new()),
                skipped: 0,
                root_id: None,
            };
            let builder = self.walk(root, Pass::Collect(&mut snapshot), &cancelled, progress)?;
            snapshot.entries = builder.finish(&self.scratch, &cancelled)?;
            snapshot.verify_root(root)?;
            if cancelled() || self.dirty()? {
                return Err(changed());
            }
            Ok(snapshot)
        }

        /// The first pass installed a watch before checking each stamp.
        /// Only accept an identical tree under that uninterrupted watch.
        /// Never expose a new snapshot from a pass without new watches.
        pub fn recheck(
            &self,
            expected: &Snapshot,
            cancelled: impl Fn() -> bool,
            progress: &mut dyn FnMut(&str),
        ) -> io::Result<()> {
            if root_name(&expected.root)? != expected.name {
                return Err(changed());
            }
            let pass = Pass::Recheck(expected, Seen::default());
            let builder = self.walk(&expected.root, pass, &cancelled, &mut |_, path| {
                progress(path)
            })?;
            builder.verify(&self.scratch, &expected.entries, &cancelled)?;
            expected.verify_root(&expected.root)?;
            if cancelled() || self.dirty()? {
                return Err(changed());
            }
            Ok(())
        }

        fn walk(
            &self,
            root: &Path,
            pass: Pass<'_>,
            cancelled: impl Fn() -> bool,
            progress: &mut dyn FnMut(&Snapshot, &str),
        ) -> io::Result<Builder> {
            let mut scan = Scan {
                monitor: self,
                builder: Builder::default(),
                pass,
                progress,
                cancelled,
                entries: 0,
                files: 0,
                path_bytes: 0,
            };
            scan.active()?;
            let dir = disk::traverse(root, |ancestor| {
                if let Pass::Collect(_) = scan.pass {
                    self.watch(
                        ancestor,
                        ".",
                        Watch::ONLYDIR | Watch::MOVE_SELF | Watch::DELETE_SELF,
                    )?;
                }
                Ok(())
            })?;
            let stamp = disk::identity(&fs::fstat(&dir)?);
            let id = root_id(&dir);
            match &mut scan.pass {
                Pass::Collect(snapshot) => snapshot.root_id = id,
                Pass::Recheck(expected, _) if expected.root_id != id => return Err(changed()),
                Pass::Recheck(..) => {}
            }
            scan.visit(&dir, "", 0, stamp)?;
            scan.active()?;
            if let Pass::Recheck(expected, seen) = &scan.pass {
                if scan.files != expected.count
                    || seen.bytes != expected.bytes
                    || seen.skipped != expected.skipped
                {
                    return Err(changed());
                }
                expected.verify_root(root)?;
            }
            if self.dirty()? {
                return Err(changed());
            }
            Ok(scan.builder)
        }
    }
}

pub fn watch_limit(error: &io::Error) -> bool {
    #[cfg(target_os = "linux")]
    return error
        .get_ref()
        .is_some_and(|cause| cause.is::<linux::WatchLimit>());
    #[cfg(not(target_os = "linux"))]
    {
        let _ = error;
        false
    }
}

#[cfg(not(target_os = "linux"))]
pub use unsupported::{Monitor, check_writer};

#[cfg(all(test, target_os = "linux"))]
fn scan(root: &Path, cancelled: impl Fn() -> bool) -> io::Result<(Snapshot, Monitor)> {
    let scratch = ReviewIndexes::new(root.parent().unwrap_or(root));
    let monitor = Monitor::new(&scratch)?;
    Ok((monitor.scan(root, cancelled, &mut |_, _| {})?, monitor))
}

#[cfg(not(target_os = "linux"))]
mod unsupported {
    use super::*;

    #[derive(Debug)]
    pub enum Monitor {}

    pub fn check_writer(_: File) -> io::Result<File> {
        Err(io::ErrorKind::Unsupported.into())
    }

    impl Snapshot {
        pub fn slots(&self) -> usize {
            0
        }

        pub fn files(&self) -> std::iter::Empty<io::Result<(usize, String, Stamp)>> {
            std::iter::empty()
        }

        pub fn stamp(&self, _: &str) -> io::Result<Option<(usize, Stamp)>> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub fn verify_root(&self, _: &Path) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub fn open(&self, _: &str) -> io::Result<File> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub fn verify(&self, _: &str, _: &File) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    impl Monitor {
        pub fn new(_: &ReviewIndexes) -> io::Result<Self> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub fn scan(
            &self,
            _: &Path,
            _: impl Fn() -> bool,
            _: &mut dyn FnMut(&Snapshot, &str),
        ) -> io::Result<Snapshot> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub fn recheck(
            &self,
            _: &Snapshot,
            _: impl Fn() -> bool,
            _: &mut dyn FnMut(&str),
        ) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub fn dirty(&self) -> io::Result<bool> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub async fn changed(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "tree/tests.rs"]
mod tests;
