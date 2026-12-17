//! Prepare one requested folder privately. The driver owns the listing and
//! calls finish only after the last entry and a final authorization check.

use super::sync::Directories;
use lalia::blob_transport::Staged;
use lalia_core::folders::Entry;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

#[cfg(all(test, target_os = "linux"))]
use linux::Export;
#[cfg(target_os = "linux")]
pub(super) use linux::{Update, available, free, replacement, vacant};

#[derive(Debug)]
pub(super) struct NameCollision(String, String);

impl std::fmt::Display for NameCollision {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "“\u{2068}{}\u{2069}” and “\u{2068}{}\u{2069}” point to the same item here. Download a new copy on a drive that distinguishes these names.",
            self.0, self.1
        )
    }
}

impl std::error::Error for NameCollision {}

#[derive(Debug, PartialEq)]
pub(super) enum Publication {
    Complete {
        removed: BTreeMap<String, [u8; 32]>,
        directories: Directories,
    },
    Replan {
        published: BTreeMap<String, Option<[u8; 32]>>,
        directories: Directories,
    },
}

#[cfg(target_os = "linux")]
mod linux {
    use super::super::sync::REMOVED;
    use super::*;
    use rustix::{
        fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, Stat, inotify},
        io::Errno,
    };
    use std::{
        collections::BTreeSet,
        fs::{File, Permissions},
        io::{ErrorKind, Read, Write},
        os::{
            fd::{AsRawFd, OwnedFd},
            unix::fs::{MetadataExt, PermissionsExt},
        },
        path::Component,
    };

    use lalia_core::folders::component;

    fn directory(parent: &File, name: impl rustix::path::Arg) -> io::Result<File> {
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        Ok(fs::openat(parent, name, flags, Mode::empty())?.into())
    }

    fn ensure_directory(parent: &File, name: &str) -> io::Result<File> {
        match fs::mkdirat(parent, name, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => directory(parent, name),
            Err(e) => Err(e.into()),
        }
    }

    enum Missing {
        Reject,
        CreateDefault,
        Estimate,
    }

    fn walk(path: &Path, missing: Missing) -> io::Result<File> {
        if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
            return Err(ErrorKind::InvalidInput.into());
        }
        let default = if path.ends_with("Downloads/Lalia") {
            2
        } else if path.ends_with("Lalia")
            && std::env::var_os("XDG_DOWNLOAD_DIR")
                .is_some_and(|p| Some(Path::new(&p)) == path.parent())
        {
            1
        } else {
            0
        };
        let mut parts = path.components();
        let mut dir = File::open("/")?;
        parts.next();
        while let Some(Component::Normal(part)) = parts.next() {
            dir = match directory(&dir, part) {
                Err(e) if e.kind() == ErrorKind::NotFound && default > 0 => match missing {
                    Missing::Estimate => return Ok(dir),
                    Missing::CreateDefault if parts.clone().count() < default => {
                        ensure_directory(&dir, part.to_str().ok_or(ErrorKind::InvalidInput)?)?
                    }
                    _ => return Err(e),
                },
                result => result?,
            };
        }
        Ok(dir)
    }

    fn target(path: &Path, missing: Missing) -> io::Result<(File, &str)> {
        let invalid = ErrorKind::InvalidInput;
        let (_, name) = path
            .to_str()
            .ok_or(invalid)?
            .rsplit_once('/')
            .ok_or(invalid)?;
        if !component(name) {
            return Err(invalid.into());
        }
        Ok((walk(path.parent().ok_or(invalid)?, missing)?, name))
    }

    fn unused(dir: &File, name: &str) -> io::Result<bool> {
        match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => Ok(false),
            Err(Errno::NOENT) => Ok(true),
            Err(e) => Err(e.into()),
        }
    }

    fn destination(path: &Path) -> io::Result<(File, String)> {
        let (dir, name) = target(path, Missing::Reject)?;
        if !unused(&dir, name)? {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Ok((dir, name.to_owned()))
    }

    fn space(dir: &File) -> io::Result<u64> {
        let space = fs::fstatvfs(dir)?;
        Ok(space.f_bavail.saturating_mul(space.f_frsize))
    }

    pub fn free(path: &Path) -> io::Result<u64> {
        space(&walk(path, Missing::Estimate)?)
    }

    pub fn available(path: &Path, bytes: u64) -> io::Result<()> {
        let (parent, _) = target(path, Missing::CreateDefault)?;
        // Leave room for metadata and concurrent writes. This is a preflight,
        // not a reservation; staging must also handle running out of space.
        let free = space(&parent)?;
        if free.checked_sub(bytes).is_none_or(|left| left < 64 << 20) {
            return Err(ErrorKind::StorageFull.into());
        }
        Ok(())
    }

    pub fn vacant(path: &Path) -> io::Result<PathBuf> {
        let (parent, name) = target(path, Missing::CreateDefault)?;
        if unused(&parent, name)? {
            return Ok(path.to_owned());
        }
        let (stem, ext) = name.rfind('.').map_or((name, ""), |i| name.split_at(i));
        for i in 1..=10_000 {
            let suffix = format!(" ({i})");
            let limit = 255 - suffix.len();
            let (stem, ext) = if ext.len() + stem.chars().next().unwrap().len_utf8() > limit {
                (name, "")
            } else {
                (stem, ext)
            };
            let stem = &stem[..stem.floor_char_boundary(limit - ext.len())];
            let candidate = format!("{stem}{suffix}{ext}");
            if unused(&parent, &candidate)? {
                return Ok(path.with_file_name(candidate));
            }
        }
        Err(ErrorKind::AlreadyExists.into())
    }

    // Pin both sides of the rename. A writable parent can let someone
    // replace a sibling's name, so the rename source lives *inside* this
    // private directory. Never recursively delete by the sibling's name.
    struct Scratch {
        parent: File,
        name: String,
        dir: File,
    }

    impl Scratch {
        fn new(parent: File) -> io::Result<Self> {
            let name = format!(".lalia-folder-{}", hex::encode(rand::random::<[u8; 16]>()));
            fs::mkdirat(&parent, &name, Mode::RWXU)?;
            let dir = directory(&parent, &name).inspect_err(|_| {
                let _ = fs::unlinkat(&parent, &name, AtFlags::REMOVEDIR);
            })?;
            let scratch = Self { parent, name, dir };
            if fs::fstat(&scratch.dir)?.st_mode & 0o777 != 0o700 {
                return Err(ErrorKind::PermissionDenied.into());
            }
            Ok(scratch)
        }

        fn tempdir(&self) -> io::Result<tempfile::TempDir> {
            tempfile::Builder::new()
                .permissions(Permissions::from_mode(0o700))
                .tempdir_in(format!("/proc/self/fd/{}", self.dir.as_raw_fd()))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Ok(open) = fs::fstat(&self.dir)
                && let Ok(bound) = fs::statat(&self.parent, &self.name, AtFlags::SYMLINK_NOFOLLOW)
                && (bound.st_dev, bound.st_ino) == (open.st_dev, open.st_ino)
            {
                let _ = fs::unlinkat(&self.parent, &self.name, AtFlags::REMOVEDIR);
            }
        }
    }

    struct Tree {
        // TempDir's cleanup path uses scratch.dir, so it must drop first.
        root: tempfile::TempDir,
        scratch: Scratch,
        destination: String,
    }

    fn leaf(mut dir: File, path: &str, create: bool) -> io::Result<(File, &str)> {
        // Path::components would silently normalize empty and "." parts.
        let mut parts = path.split('/');
        if !parts
            .clone()
            .enumerate()
            .all(|(i, s)| i <= 32 && component(s))
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        let name = parts.next_back().unwrap();
        for part in parts {
            dir = if create {
                ensure_directory(&dir, part)?
            } else {
                directory(&dir, part)?
            };
        }
        Ok((dir, name))
    }

    impl Tree {
        fn staged(&self) -> io::Result<File> {
            directory(&self.scratch.dir, self.root.path().file_name().unwrap())
        }

        fn create(&self, path: &str) -> io::Result<File> {
            let (dir, name) = leaf(self.staged()?, path, true)?;
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            Ok(fs::openat(&dir, name, flags, Mode::RUSR | Mode::WUSR)?.into())
        }
    }

    struct Output {
        file: File,
        hash: blake3::Hasher,
    }

    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let n = self.file.write(bytes)?;
            self.hash.update(&bytes[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }

    pub struct Export(Option<Tree>);

    impl Export {
        pub fn new(path: &Path) -> io::Result<Self> {
            let (parent, destination) = destination(path)?;
            Self::prepare(parent, destination)
        }

        fn prepare(parent: File, destination: String) -> io::Result<Self> {
            let scratch = Scratch::new(parent)?;
            let root = scratch.tempdir()?;
            Ok(Self(Some(Tree {
                root,
                scratch,
                destination,
            })))
        }

        pub fn push(
            &mut self,
            stage: &Staged,
            entry: &Entry,
            cancelled: impl Fn() -> bool,
        ) -> io::Result<()> {
            // Any error drops the entire tree, even if the caller retains
            // this handle or accidentally calls finish after a failed push.
            let tree = self.0.take().ok_or(ErrorKind::InvalidInput)?;
            let mut check = |_| -> io::Result<()> {
                if cancelled() {
                    return Err(ErrorKind::Interrupted.into());
                }
                Ok(())
            };
            check(0)?;
            let mut output = Output {
                file: tree.create(&entry.path)?,
                hash: blake3::Hasher::new(),
            };
            stage.decrypt_network(&entry.file, &mut output, &mut check)?;
            if output.hash.count() != entry.file.size || output.hash.finalize() != entry.digest {
                return Err(ErrorKind::InvalidData.into());
            }
            output.file.sync_all()?;
            check(entry.file.size)?;
            self.0 = Some(tree);
            Ok(())
        }

        pub fn finish(self) -> io::Result<()> {
            let mut tree = self.0.ok_or(ErrorKind::InvalidInput)?;
            fs::renameat_with(
                &tree.scratch.dir,
                tree.root.path().file_name().unwrap(),
                &tree.scratch.parent,
                &tree.destination,
                RenameFlags::NOREPLACE,
            )?;
            tree.root.disable_cleanup(true);
            Ok(())
        }
    }

    #[derive(Clone, Copy, Eq, PartialEq)]
    struct Stamp {
        device: i128,
        inode: i128,
        owner: u32,
        group: u32,
        mode: Mode,
        size: u64,
        modified: i128,
        changed: i128,
    }

    impl Stamp {
        fn read(stat: Stat) -> io::Result<Self> {
            if !FileType::from_raw_mode(stat.st_mode).is_file() || stat.st_nlink != 1 {
                return Err(ErrorKind::AlreadyExists.into());
            }
            Ok(Self {
                device: stat.st_dev.into(),
                inode: stat.st_ino.into(),
                owner: stat.st_uid,
                group: stat.st_gid,
                mode: Mode::from_raw_mode(stat.st_mode),
                size: stat
                    .st_size
                    .try_into()
                    .map_err(|_| ErrorKind::InvalidData)?,
                modified: i128::from(stat.st_mtime) * 1_000_000_000
                    + i128::from(stat.st_mtime_nsec),
                changed: i128::from(stat.st_ctime) * 1_000_000_000 + i128::from(stat.st_ctime_nsec),
            })
        }

        fn at(dir: &File, name: &str) -> io::Result<Self> {
            Self::read(fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?)
        }

        fn check(self, dir: &File, name: &str, moved: bool) -> io::Result<()> {
            let mut current = Self::at(dir, name)?;
            if moved {
                // rename updates ctime, but preserves identity and mtime.
                current.changed = self.changed;
            }
            if self != current {
                return Err(ErrorKind::AlreadyExists.into());
            }
            Ok(())
        }
    }

    struct Local {
        stamp: Stamp,
        birth: Option<u128>,
        digest: [u8; 32],
        tracked: bool,
    }

    fn birth(meta: &std::fs::Metadata) -> Option<u128> {
        Some(
            meta.created()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos(),
        )
    }

    fn directory_id(dir: &File) -> io::Result<[u8; 32]> {
        let meta = dir.metadata()?;
        Ok(identity(meta.dev(), meta.ino(), birth(&meta)))
    }

    fn identity(device: u64, inode: u64, created: Option<u128>) -> [u8; 32] {
        let mut hash = blake3::Hasher::new_derive_key("lalia/local/folder/destination");
        hash.update(&device.to_le_bytes());
        hash.update(&inode.to_le_bytes());
        if let Some(created) = created {
            hash.update(&created.to_le_bytes());
        }
        *hash.finalize().as_bytes()
    }

    #[test]
    fn destination_without_birth_time_distinguishes_mounts_and_directories() {
        assert_ne!(identity(1, 2, None), identity(2, 2, None));
        assert_ne!(identity(1, 2, None), identity(1, 3, None));
        assert_ne!(identity(1, 2, None), identity(1, 2, Some(0)));
    }

    pub fn replacement(path: &Path) -> io::Result<([u8; 32], bool)> {
        let (parent, name) = target(path, Missing::Reject)?;
        let root = directory(&parent, name)?;
        let id = directory_id(&root)?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        for entry in Dir::new(fs::openat(&root, ".", flags, Mode::empty())?)? {
            // Mount housekeeping and our backups are not evidence that
            // the user's synced contents are present.
            if !matches!(
                entry?.file_name().to_bytes(),
                b"." | b".." | b"lost+found" | b".DS_Store" | b".lalia-backups"
            ) {
                return Ok((id, false));
            }
        }
        Ok((id, true))
    }

    impl Local {
        fn inspect(
            root: &File,
            path: &str,
            previous: Option<[u8; 32]>,
            cancelled: impl Fn() -> bool,
        ) -> io::Result<Option<Self>> {
            if cancelled() {
                return Err(ErrorKind::Interrupted.into());
            }
            let open = || {
                let (dir, name) = leaf(root.try_clone()?, path, false)?;
                let stamp = Stamp::at(&dir, name)?;
                Ok::<_, io::Error>((dir, name, stamp))
            };
            let (dir, name, stamp) = match open() {
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                result => result?,
            };
            let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let file = File::from(fs::openat(&dir, name, flags, Mode::empty())?);
            if Stamp::read(fs::fstat(&file)?)? != stamp {
                return Err(ErrorKind::AlreadyExists.into());
            }
            let mut hash = blake3::Hasher::new();
            let mut reader = (&file).take(stamp.size);
            let mut buf = [0; 64 * 1024];
            while reader.limit() > 0 {
                if cancelled() {
                    return Err(ErrorKind::Interrupted.into());
                }
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    return Err(ErrorKind::UnexpectedEof.into());
                }
                hash.update(&buf[..n]);
            }
            if Stamp::read(fs::fstat(&file)?)? != stamp {
                return Err(ErrorKind::AlreadyExists.into());
            }
            stamp.check(&dir, name, false)?;
            let digest = *hash.finalize().as_bytes();
            Ok(Some(Self {
                stamp,
                birth: file.metadata().ok().as_ref().and_then(birth),
                digest,
                tracked: previous == Some(digest),
            }))
        }
    }

    enum Action {
        Remove,
        Keep,
        Write([u8; 32]),
    }

    // Authenticate metadata separately so even a directory full of fake
    // receipts doesn't make the worker read unrelated files.
    fn identify(mut hash: blake3::Hasher, stamp: Stamp) -> blake3::Hasher {
        hash.update(&stamp.device.to_le_bytes());
        hash.update(&stamp.inode.to_le_bytes());
        hash.update(&stamp.owner.to_le_bytes());
        hash.update(&stamp.group.to_le_bytes());
        hash.update(&stamp.mode.bits().to_le_bytes());
        hash.update(&stamp.size.to_le_bytes());
        // Moving a file changes ctime, but not mtime.
        hash.update(&stamp.modified.to_le_bytes());
        hash
    }

    fn receipt(context: &blake3::Hasher, local: &Local) -> Option<String> {
        let mut hash = identify(context.clone(), local.stamp);
        let prefix = hash.finalize();
        // Birth time guards against inode reuse. Never infer order from it
        // or mtime: only a successful new publication supersedes a backup.
        hash.update(&local.birth?.to_le_bytes());
        hash.update(&local.digest);
        Some(format!("{}-{}", prefix.to_hex(), hash.finalize().to_hex()))
    }

    struct Backup {
        version: String,
        obsolete: Vec<(String, Stamp)>,
    }

    impl Backup {
        fn obsolete(
            versions: &File,
            context: Option<&blake3::Hasher>,
            edits: Option<&OwnedFd>,
            cancelled: impl Fn() -> bool,
        ) -> io::Result<Vec<(String, Stamp)>> {
            // A same-tick write can leave every stat field unchanged. Latch
            // edits through publication, ignoring our own renames. Failure
            // to watch a directory means keeping all of its older versions.
            use inotify::WatchFlags as Watch;
            let path = format!("/proc/self/fd/{}/.", versions.as_raw_fd());
            let flags = Watch::ONLYDIR | Watch::MODIFY | Watch::CLOSE_WRITE | Watch::ATTRIB;
            let context = context
                .filter(|_| edits.is_some_and(|fd| inotify::add_watch(fd, path, flags).is_ok()));
            let mut verified = vec![];
            let mut count = 0;
            let mut bytes = 0_u128;
            let mut largest = 0;
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let entries = Dir::new(fs::openat(versions, ".", flags, Mode::empty())?)?;
            for item in entries {
                if cancelled() {
                    return Err(ErrorKind::Interrupted.into());
                }
                let item = item?;
                let stat = match fs::statat(versions, item.file_name(), AtFlags::SYMLINK_NOFOLLOW) {
                    Err(Errno::NOENT) => continue,
                    result => result?,
                };
                if !FileType::from_raw_mode(stat.st_mode).is_file() {
                    continue;
                }
                // Keep room for one backup of any size. If older copies
                // accumulate (e.g. no birth times or leases), stop before
                // another download, never discard unverifiable versions.
                count += 1;
                let size = u128::try_from(stat.st_size).map_err(|_| ErrorKind::InvalidData)?;
                bytes += size;
                largest = largest.max(size);
                if count >= 8 || bytes - largest >= 1 << 30 {
                    return Err(ErrorKind::QuotaExceeded.into());
                }
                let Some(context) = context else { continue };
                let Ok(name) = item.file_name().to_str() else {
                    continue;
                };
                if name.len() != 129 || name.as_bytes()[64] != b'-' {
                    continue;
                }
                let Ok(stamp) = Stamp::read(stat) else {
                    continue;
                };
                let prefix = identify(context.clone(), stamp).finalize();
                if !name.starts_with(prefix.to_hex().as_str()) {
                    continue;
                }
                match Local::inspect(versions, name, None, &cancelled) {
                    Ok(Some(old)) if receipt(context, &old).as_deref() == Some(name) => {
                        verified.push((name.to_owned(), old.stamp));
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => return Err(e),
                    _ => (),
                }
            }
            Ok(verified)
        }

        fn prune(versions: &File, name: &str, stamp: Stamp, edits: &OwnedFd) -> io::Result<()> {
            // Never unlink a public name on the strength of a prior stat.
            // Isolate it first, verify the moved inode, and restore a raced
            // occupant if possible. Scratch never recursively removes data.
            stamp.check(versions, name, false)?;
            let private = Scratch::new(versions.try_clone()?)?;
            // Pin the inode and hold a read lease through unlink.
            let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let file = File::from(fs::openat(versions, name, flags, Mode::empty())?);
            let pinned = crate::library::tree::check_writer(file)?;
            if Stamp::read(fs::fstat(&pinned)?)? != stamp || rustix::io::ioctl_fionread(edits)? != 0
            {
                return Err(ErrorKind::AlreadyExists.into());
            }
            Self::retire(versions, name, stamp, private, pinned)
        }

        fn retire(
            versions: &File,
            name: &str,
            stamp: Stamp,
            private: Scratch,
            pinned: File,
        ) -> io::Result<()> {
            fs::renameat_with(versions, name, &private.dir, name, RenameFlags::NOREPLACE)?;
            let discard = stamp.check(&private.dir, name, true).and_then(|()| {
                // A writer can have resolved the old name but be waiting
                // on our lease. Restore the name before releasing that writer.
                crate::library::tree::check_lease(&pinned)?;
                fs::unlinkat(&private.dir, name, AtFlags::empty()).map_err(Into::into)
            });
            if discard.is_err() {
                let _ =
                    fs::renameat_with(&private.dir, name, versions, name, RenameFlags::NOREPLACE);
            }
            discard
        }
    }

    #[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
    #[test]
    fn a_writer_breaking_the_lease_keeps_the_original_backup_name() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let versions = File::open(root.path())?;
        let path = root.path().join("old");
        std::fs::write(&path, b"original")?;
        let stamp = Stamp::at(&versions, "old")?;
        let private = Scratch::new(versions.try_clone()?)?;
        let pinned = crate::library::tree::check_writer(File::open(&path)?)?;
        // A nonblocking open requests the same lease break as a waiting
        // writer, without having to schedule or wake another thread.
        let writer = fs::openat(
            &versions,
            "old",
            OFlags::WRONLY | OFlags::NONBLOCK,
            Mode::empty(),
        );
        assert_eq!(writer.unwrap_err(), Errno::AGAIN);
        let error = Backup::retire(&versions, "old", stamp, private, pinned).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        assert_eq!(std::fs::read(path)?, b"original");
        Ok(())
    }

    struct Change {
        local: Option<Local>,
        action: Action,
        backup: Option<Backup>,
        links: Vec<(usize, [u8; 32])>,
    }

    enum BackupWalk<'a> {
        Scan(&'a mut Vec<(usize, [u8; 32])>),
        Publish(&'a [(usize, [u8; 32])]),
    }

    impl Change {
        fn group(&self) -> &'static str {
            match self.action {
                Action::Remove => "removed",
                Action::Write(_) => "replaced",
                Action::Keep => unreachable!(),
            }
        }
    }

    struct Follow {
        root: File,
        changes: BTreeMap<String, Change>,
        removed: BTreeMap<String, [u8; 32]>,
        directories: Directories,
        backup_edits: Option<OwnedFd>,
    }

    impl Follow {
        // Find the first missing component, without following a replacement
        // link. A non-directory is an occupied name, not evidence of removal.
        fn missing_parent<'a>(root: &File, path: &'a str) -> io::Result<Option<&'a str>> {
            let mut dir = root.try_clone()?;
            let mut end = 0;
            for part in path.split('/') {
                if !component(part) {
                    return Err(ErrorKind::InvalidInput.into());
                }
                end += part.len();
                dir = match directory(&dir, part) {
                    Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Some(&path[..end])),
                    Err(e) if e.kind() == ErrorKind::NotADirectory => return Ok(None),
                    result => result?,
                };
                end += 1;
            }
            Ok(None)
        }

        fn track(&mut self, mut dirs: Directories, cancelled: impl Fn() -> bool) -> io::Result<()> {
            for path in std::mem::take(&mut dirs.present) {
                if cancelled() {
                    return Err(ErrorKind::Interrupted.into());
                }
                if let Some(missing) = Self::missing_parent(&self.root, &path)? {
                    dirs.observe_parent(missing);
                    dirs.removed.insert(missing.to_owned());
                } else {
                    dirs.present.insert(path);
                }
            }
            // Removing a parent supersedes any narrower exclusions.
            for path in std::mem::take(&mut dirs.removed) {
                if !dirs.excludes(&path) {
                    dirs.removed.insert(path);
                }
            }
            self.directories = dirs;
            Ok(())
        }

        // Preserve deliberate local redirects without holding a descriptor
        // per file during a download. Only links present at preflight may
        // redirect publication, and only to the same directory.
        fn versions(
            root: &File,
            path: &str,
            group: &str,
            source: Stamp,
            mut walk: BackupWalk<'_>,
        ) -> io::Result<File> {
            let mut dir = root.try_clone()?;
            let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
            // Detect a redirect to another disk before creating directories
            // there. The final no-replace rename also checks mount boundaries.
            let same_disk = |dir: &File| -> io::Result<()> {
                if i128::from(fs::fstat(dir)?.st_dev) != source.device {
                    return Err(ErrorKind::CrossesDevices.into());
                }
                Ok(())
            };
            let parts = [".lalia-backups", group].into_iter().chain(path.split('/'));
            for (depth, part) in parts.enumerate() {
                dir = match directory(&dir, part) {
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        same_disk(&dir)?;
                        if matches!(walk, BackupWalk::Scan(_)) {
                            return Err(e);
                        }
                        ensure_directory(&dir, part)?
                    }
                    Err(e) if e.kind() == ErrorKind::NotADirectory => {
                        // Read the link itself through its pinned descriptor.
                        let link = fs::openat(
                            &dir,
                            part,
                            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                            Mode::empty(),
                        )?;
                        let uid = rustix::process::geteuid().as_raw();
                        let stat = fs::fstat(&link)?;
                        if !FileType::from_raw_mode(stat.st_mode).is_symlink() || stat.st_uid != uid
                        {
                            return Err(e);
                        }
                        let target = fs::readlinkat(link, "", Vec::new())?;
                        let opened = match fs::openat(&dir, target, flags, Mode::empty()) {
                            Err(Errno::NOENT) => return Err(e),
                            result => File::from(result?),
                        };
                        same_disk(&opened)?;
                        if opened.metadata()?.uid() != uid {
                            return Err(e);
                        }
                        let pin = (depth, directory_id(&opened)?);
                        match &mut walk {
                            BackupWalk::Scan(links) => links.push(pin),
                            BackupWalk::Publish(links) if !links.contains(&pin) => return Err(e),
                            BackupWalk::Publish(_) => (),
                        }
                        opened
                    }
                    result => result?,
                };
            }
            same_disk(&dir)?;
            Ok(dir)
        }

        fn prepare_backups(
            &mut self,
            key: &[u8; 32],
            cancelled: impl Fn() -> bool,
        ) -> io::Result<()> {
            use inotify::CreateFlags;
            self.backup_edits = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).ok();
            let root = self.root.metadata()?;
            let context = birth(&root).map(|created| {
                let mut hash = blake3::Hasher::new_keyed(key);
                hash.update(&root.dev().to_le_bytes());
                hash.update(&root.ino().to_le_bytes());
                hash.update(&created.to_le_bytes());
                hash
            });
            for (path, change) in &mut self.changes {
                if cancelled() {
                    return Err(ErrorKind::Interrupted.into());
                }
                let Some(local) = &change.local else { continue };
                if !local.tracked || matches!(change.action, Action::Keep) {
                    continue;
                }
                let group = change.group();
                let hash = context.clone().map(|mut hash| {
                    hash.update(group.as_bytes());
                    hash.update(path.as_bytes());
                    hash
                });
                change.links.clear();
                let scan = Self::versions(
                    &self.root,
                    path,
                    group,
                    local.stamp,
                    BackupWalk::Scan(&mut change.links),
                )
                .and_then(|versions| {
                    Backup::obsolete(
                        &versions,
                        hash.as_ref(),
                        self.backup_edits.as_ref(),
                        &cancelled,
                    )
                });
                let obsolete = match scan {
                    Ok(verified) => verified,
                    Err(e) if e.kind() == ErrorKind::NotFound => vec![],
                    Err(e) => return Err(e),
                };
                if let Some(version) = hash.as_ref().and_then(|hash| receipt(hash, local)) {
                    change.backup = Some(Backup { version, obsolete });
                }
            }
            Ok(())
        }

        fn plan(&mut self, entry: &Entry, reuse: bool) -> io::Result<bool> {
            use std::collections::btree_map::Entry as Slot;
            if !self.changes.contains_key(&entry.path)
                && (self.removed.contains_key(&entry.path)
                    || self.directories.excludes(&entry.path)
                        && !self.directories.refill.contains(&entry.path))
            {
                self.removed.insert(entry.path.clone(), REMOVED);
                // A deleted local copy isn't a cache miss. Only an explicit
                // restore can make it a destination for another download.
                return if reuse {
                    Ok(true)
                } else {
                    Err(ErrorKind::AlreadyExists.into())
                };
            }
            let change = match self.changes.entry(entry.path.clone()) {
                Slot::Vacant(slot) => slot.insert(Change {
                    local: Local::inspect(&self.root, &entry.path, None, || false)?,
                    action: Action::Remove,
                    backup: None,
                    links: vec![],
                }),
                Slot::Occupied(slot) => slot.into_mut(),
            };
            if !matches!(change.action, Action::Remove) {
                return Err(ErrorKind::InvalidInput.into());
            }
            change.backup = None;
            change.links.clear();
            if let Some(local) = &change.local {
                // This also recovers already published files if an earlier
                // finish stopped halfway through the rename sequence.
                if reuse && local.digest == entry.digest && local.stamp.size == entry.file.size {
                    // Recheck the stamp at publication, just as for writes.
                    change.action = Action::Keep;
                    return Ok(true);
                }
                if !local.tracked {
                    return Err(io::Error::new(ErrorKind::AlreadyExists, entry.path.clone()));
                }
            }
            change.action = Action::Write(entry.digest);
            Ok(false)
        }

        // The commit loop runs in path order. Account for its completed
        // prefix so our own removals don't look like user deletions and
        // an already restored file can't come back twice.
        fn interrupted_before(&self, path: &str) -> Publication {
            let published = self
                .changes
                .range(..path.to_owned())
                .filter(|(path, _)| !self.removed.contains_key(*path))
                .map(|(path, change)| {
                    let digest = match change.action {
                        Action::Remove => None,
                        Action::Keep => Some(change.local.as_ref().unwrap().digest),
                        Action::Write(digest) => Some(digest),
                    };
                    (path.clone(), digest)
                })
                .collect();
            Publication::Replan {
                published,
                directories: self.directories.clone(),
            }
        }

        fn finish(mut self, tree: Tree) -> io::Result<Publication> {
            let pinned = fs::fstat(&self.root)?;
            let bound = fs::statat(
                &tree.scratch.parent,
                &tree.destination,
                AtFlags::SYMLINK_NOFOLLOW,
            )?;
            if (bound.st_dev, bound.st_ino) != (pinned.st_dev, pinned.st_ino) {
                return Err(ErrorKind::AlreadyExists.into());
            }
            // Catch conflicts across the whole listing before changing any
            // names. Hashing and syncing are complete before authorization.
            for path in &self.directories.present {
                if Self::missing_parent(&self.root, path)?.is_some() {
                    return Ok(self.interrupted_before(""));
                }
            }
            for (path, change) in &self.changes {
                if let Some(local) = &change.local {
                    if !local.tracked && !matches!(change.action, Action::Keep) {
                        return Err(io::Error::new(ErrorKind::AlreadyExists, path.clone()));
                    }
                    let check = leaf(self.root.try_clone()?, path, false)
                        .and_then(|(dir, name)| local.stamp.check(&dir, name, false));
                    match check {
                        Err(e) if e.kind() == ErrorKind::NotFound => {
                            return Ok(self.interrupted_before(""));
                        }
                        result => result?,
                    }
                } else if !self.removed.contains_key(path) {
                    match leaf(self.root.try_clone()?, path, false) {
                        Err(e) if e.kind() == ErrorKind::NotFound => (),
                        result => {
                            let (dir, name) = result?;
                            if !unused(&dir, name)? {
                                return Err(io::Error::new(ErrorKind::AlreadyExists, path.clone()));
                            }
                        }
                    }
                }
            }
            for (path, change) in &self.changes {
                if matches!(change.action, Action::Keep)
                    || (change.local.is_none() && matches!(change.action, Action::Remove))
                {
                    // A requested restore omitted from the listing stays
                    // removed. Do not even recreate its parent directories.
                    continue;
                }
                let (dir, name) = match leaf(self.root.try_clone()?, path, change.local.is_none()) {
                    Err(e)
                        if e.kind() == ErrorKind::NotADirectory
                            && self.removed.contains_key(path) =>
                    {
                        continue;
                    }
                    Err(e) if change.local.is_some() && e.kind() == ErrorKind::NotFound => {
                        return Ok(self.interrupted_before(path));
                    }
                    result => result?,
                };
                let publish = || -> io::Result<()> {
                    if matches!(change.action, Action::Write(_)) {
                        let (from, _) = leaf(tree.staged()?, path, false)?;
                        fs::renameat_with(from, name, &dir, name, RenameFlags::NOREPLACE)?;
                    }
                    Ok(())
                };
                if let Some(local) = &change.local {
                    // Without a stable identity, retain everything and leave
                    // this copy unreceipted too.
                    let version = change.backup.as_ref().map_or_else(
                        || hex::encode(rand::random::<[u8; 16]>()),
                        |b| b.version.clone(),
                    );
                    let backup = match Self::versions(
                        &self.root,
                        path,
                        change.group(),
                        local.stamp,
                        BackupWalk::Publish(&change.links),
                    ) {
                        // The user removed a directory during creation.
                        // Replan off the session thread with fresh authority.
                        Err(e) if e.kind() == ErrorKind::NotFound => {
                            return Ok(self.interrupted_before(path));
                        }
                        result => result?,
                    };
                    match local.stamp.check(&dir, name, false) {
                        Err(e) if e.kind() == ErrorKind::NotFound => {
                            return Ok(self.interrupted_before(path));
                        }
                        result => result?,
                    }
                    match fs::renameat_with(&dir, name, &backup, &version, RenameFlags::NOREPLACE) {
                        Err(Errno::NOENT)
                            if fs::fstat(&backup)?.st_nlink == 0 || unused(&dir, name)? =>
                        {
                            return Ok(self.interrupted_before(path));
                        }
                        result => result?,
                    }
                    // Once the move succeeded, the user is free to remove
                    // the new copy too. A different occupant is a conflict.
                    let moved = match local.stamp.check(&backup, &version, true) {
                        Err(e) if e.kind() == ErrorKind::NotFound => {
                            publish()?;
                            continue;
                        }
                        result => result,
                    };
                    if let Err(e) = moved.and_then(|()| publish()) {
                        // A raced occupant wins; the original remains safe in
                        // the backup if restoring its name is no longer possible.
                        let _ = fs::renameat_with(
                            &backup,
                            &version,
                            &dir,
                            name,
                            RenameFlags::NOREPLACE,
                        );
                        return Err(e);
                    }
                    if let (Some(plan), Some(edits)) = (&change.backup, &self.backup_edits) {
                        // Only retire verified copies seen before this
                        // publication. A late edit or race keeps extra data.
                        for (old, stamp) in &plan.obsolete {
                            if local.stamp.check(&backup, &version, true).is_err() {
                                break;
                            }
                            let _ = Backup::prune(&backup, old, *stamp, edits);
                        }
                    }
                } else if self.removed.contains_key(path) {
                    // A new occupant wins even if it appeared after the
                    // download. Leave this one marked and finish the rest.
                    match publish() {
                        Ok(()) => {
                            self.removed.remove(path);
                        }
                        Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                        Err(e) => return Err(e),
                    }
                } else {
                    publish()?;
                }
            }
            Ok(Publication::Complete {
                removed: self.removed,
                directories: self.directories,
            })
        }
    }

    enum Kind {
        Single(Option<String>),
        Folder,
        Follow(Follow),
    }

    pub struct Update {
        export: Export,
        kind: Kind,
        pending: BTreeMap<String, ([u8; 32], u64)>,
    }

    // Skip the extra per-name I/O only for filesystems known to use
    // byte-exact names. Check the actual parent: case folding can vary
    // by directory, and a subtree may be on a different mount.
    fn byte_exact(dir: &File) -> bool {
        // linux/magic.h and linux/fs.h. In particular, don't assume
        // that XFS is byte-exact: it supports ASCII-insensitive lookup.
        const BTRFS: u32 = 0x9123683e;
        const EXT4: u32 = 0xef53;
        const F2FS: u32 = 0xf2f52010;
        const CASEFOLD: u32 = 0x40000000;
        match fs::fstatfs(dir).map(|stat| stat.f_type as u32) {
            Ok(BTRFS) => true,
            Ok(EXT4 | F2FS) => {
                // Directory handles are usually O_PATH, which cannot
                // be used directly for FS_IOC_GETFLAGS.
                let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
                fs::openat(dir, ".", flags, Mode::empty())
                    .and_then(fs::ioctl_getflags)
                    .is_ok_and(|flags| flags.bits() & CASEFOLD == 0)
            }
            _ => false,
        }
    }

    fn sibling_parent(root: &File, parent: &str) -> io::Result<(File, bool)> {
        let mut dir = root.try_clone()?;
        for part in parent.split_terminator('/') {
            dir = match directory(&dir, part) {
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    return Ok((dir, false));
                }
                result => result?,
            };
        }
        Ok((dir, true))
    }

    // Lookups, not Unicode heuristics, decide which names are equivalent.
    // Check occupied siblings by identity. For two or more vacant names,
    // try exclusive creation in a private directory inheriting the rules
    // of the nearest existing parent (case folding can vary by directory).
    fn check_siblings<'a>(
        (dir, exists): (File, bool),
        parent: &str,
        names: impl Iterator<Item = (&'a str, &'a str)>,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<()> {
        let collision = |a, b| {
            let path = |name: &str| {
                if parent.is_empty() {
                    name.to_owned()
                } else {
                    format!("{parent}/{name}")
                }
            };
            io::Error::new(ErrorKind::AlreadyExists, NameCollision(path(a), path(b)))
        };
        let mut occupied = BTreeMap::new();
        let mut vacant = Vec::new();
        for (name, lookup) in names {
            if cancelled() {
                return Err(ErrorKind::Interrupted.into());
            }
            if exists {
                match fs::statat(&dir, lookup, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) => {
                        if let Some(previous) = occupied.insert((stat.st_dev, stat.st_ino), name) {
                            return Err(collision(previous, name));
                        }
                        continue;
                    }
                    Err(Errno::NOENT) => (),
                    Err(e) => return Err(e.into()),
                }
            }
            vacant.push((name, lookup));
        }
        if vacant.len() > 1 {
            let scratch = Scratch::new(dir)?;
            let probes = scratch.tempdir()?;
            for (i, &(name, lookup)) in vacant.iter().enumerate() {
                if cancelled() {
                    return Err(ErrorKind::Interrupted.into());
                }
                let path = probes.path().join(lookup);
                match File::create_new(&path) {
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                        // Only pay for a second lookup on a conflict.
                        let alias = path.symlink_metadata()?;
                        for &(previous, other) in &vacant[..i] {
                            if cancelled() {
                                return Err(ErrorKind::Interrupted.into());
                            }
                            let info = probes.path().join(other).symlink_metadata()?;
                            if (alias.dev(), alias.ino()) == (info.dev(), info.ino()) {
                                return Err(collision(previous, name));
                            }
                        }
                        return Err(e);
                    }
                    result => drop(result?),
                }
            }
        }
        Ok(())
    }

    #[test]
    fn distinct_siblings_must_survive_destination_lookup() -> io::Result<()> {
        // Model two filesystem equivalences at the lookup boundary, after
        // grouping by the sender's exact spelling. Exercise real exclusive
        // creates and inode comparisons even on a byte-sensitive test host.
        let check = |update: &Update, paths: &[&str]| -> io::Result<()> {
            update.for_siblings(paths.iter().copied(), &|| false, |root, parent, names| {
                let lookups = names.into_iter().map(|name| {
                    (
                        name,
                        match name {
                            "A" => "a",
                            "cafe\u{301}" => "café",
                            other => other,
                        },
                    )
                });
                check_siblings(sibling_parent(root, parent)?, parent, lookups, &|| false)
            })
        };
        let conflict = |result: io::Result<()>| {
            assert!(result.unwrap_err().get_ref().unwrap().is::<NameCollision>());
        };
        let parent = tempfile::tempdir()?;
        let dest = parent.path().join("tree");
        let fresh = Update::new(&dest, false, true, BTreeMap::new(), || false)?;
        conflict(check(&fresh, &["a", "A"]));
        let result = check(&fresh, &["dir/café/x", "dir/cafe\u{301}/y"]);
        let message = result.as_ref().unwrap_err().to_string();
        assert!(
            message.contains("\u{2068}dir/café\u{2069}")
                && message.contains("\u{2068}dir/cafe\u{301}\u{2069}")
        );
        conflict(result);
        conflict(check(&fresh, &["a", "A/y"]));
        check(&fresh, &["dir/a", "dir/b", "other/A"])?;
        drop(fresh);
        assert_eq!(parent.path().read_dir()?.count(), 0);

        std::fs::create_dir_all(dest.join("a"))?;
        std::fs::write(dest.join("a/café"), b"same")?;
        let digest = *blake3::hash(b"same").as_bytes();
        let mut previous = BTreeMap::from([("a/café".into(), digest)]);
        let follow = Update::new(&dest, false, false, previous.clone(), || false)?;
        // The old file could otherwise be reused and retired in one run.
        conflict(check(&follow, &["a/cafe\u{301}"]));
        conflict(check(&follow, &["a/café", "a/cafe\u{301}"]));
        conflict(check(&follow, &["A/new"]));
        check(&follow, &["a/café", "a/new"])?;
        drop(follow);
        // An older copy may already have recorded two aliases. Even an
        // empty listing must not start retiring the same object twice.
        previous.insert("a/cafe\u{301}".into(), digest);
        let legacy = Update::new(&dest, false, false, previous, || false)?;
        conflict(check(&legacy, &[]));
        drop(legacy);
        assert_eq!(std::fs::read(dest.join("a/café"))?, b"same");
        assert_eq!(dest.read_dir()?.count(), 1);

        std::fs::remove_dir_all(dest.join("a"))?;
        let previous = BTreeMap::from([("dir/café".into(), REMOVED)]);
        let mut follow = Update::new(&dest, false, false, previous, || false)?;
        let mut dirs = Directories::default();
        dirs.present.insert("a".into());
        follow.track(dirs, || false)?;
        conflict(check(&follow, &["dir/cafe\u{301}"]));
        conflict(check(&follow, &["A/new"]));
        check(&follow, &["dir/café", "a/new"])?;
        assert_eq!(dest.read_dir()?.count(), 0);
        Ok(())
    }

    impl Update {
        // Compare exact siblings once, including implicit directories. A
        // previous path can be retired while another spelling reuses its
        // bytes. A removed path must not be refilled under an alias either.
        fn for_siblings<'a>(
            &'a self,
            paths: impl Iterator<Item = &'a str>,
            cancelled: &impl Fn() -> bool,
            mut check: impl FnMut(&File, &str, BTreeSet<&str>) -> io::Result<()>,
        ) -> io::Result<()> {
            let tree = self.export.0.as_ref().ok_or(ErrorKind::InvalidInput)?;
            let root = match &self.kind {
                Kind::Single(_) => return Ok(()),
                Kind::Folder => &tree.scratch.dir,
                Kind::Follow(f) => &f.root,
            };
            let mut groups = BTreeMap::<_, BTreeSet<_>>::new();
            let mut record = |path: &'a str| -> io::Result<()> {
                if cancelled() {
                    return Err(ErrorKind::Interrupted.into());
                }
                let mut end = 0;
                for (depth, name) in path.split('/').enumerate() {
                    if depth > usize::from(lalia_core::folders::MAX_DEPTH) || !component(name) {
                        return Err(ErrorKind::InvalidInput.into());
                    }
                    groups.entry(&path[..end]).or_default().insert(name);
                    end += name.len() + usize::from(depth > 0);
                }
                Ok(())
            };
            for path in paths {
                record(path)?;
            }
            if let Kind::Follow(f) = &self.kind {
                for path in f
                    .changes
                    .keys()
                    .chain(f.removed.keys())
                    .chain(&f.directories.present)
                    .chain(&f.directories.removed)
                    .chain(&f.directories.refill)
                {
                    record(path)?;
                }
            }
            for (parent, names) in groups {
                if names.len() > 1 {
                    check(root, parent, names)?;
                }
            }
            Ok(())
        }

        pub fn check_names(
            &self,
            selection: &[(usize, Entry)],
            cancelled: impl Fn() -> bool,
        ) -> io::Result<()> {
            // A fresh tree has no existing children or mount points.
            if matches!(self.kind, Kind::Folder)
                && self
                    .export
                    .0
                    .as_ref()
                    .is_some_and(|tree| byte_exact(&tree.scratch.dir))
            {
                return Ok(());
            }
            let paths = selection.iter().map(|(_, entry)| entry.path.as_str());
            self.for_siblings(paths, &cancelled, |root, parent, names| {
                let target = sibling_parent(root, parent)?;
                if byte_exact(&target.0) {
                    return Ok(());
                }
                check_siblings(
                    target,
                    parent,
                    names.into_iter().map(|name| (name, name)),
                    &cancelled,
                )
            })
        }

        #[cfg(test)]
        pub fn new(
            path: &Path,
            single: bool,
            initial: bool,
            previous: BTreeMap<String, [u8; 32]>,
            cancelled: impl Fn() -> bool,
        ) -> io::Result<Self> {
            Self::prepare(
                path,
                single,
                (!initial).then_some(previous),
                (!initial)
                    .then(|| replacement(path).map(|r| r.0))
                    .transpose()?,
                cancelled,
            )
        }

        /// Run on the worker: even files omitted from this revision need
        /// to be verified before they can be retired.
        pub fn prepare(
            path: &Path,
            single: bool,
            previous: Option<BTreeMap<String, [u8; 32]>>,
            expected: Option<[u8; 32]>,
            cancelled: impl Fn() -> bool,
        ) -> io::Result<Self> {
            let (export, kind) = if let Some(previous) = previous {
                if single {
                    return Err(ErrorKind::InvalidInput.into());
                }
                let unavailable = |e: io::Error| match e.kind() {
                    ErrorKind::NotFound | ErrorKind::NotADirectory => {
                        io::Error::from(ErrorKind::NotConnected)
                    }
                    _ => e,
                };
                let (parent, name) = target(path, Missing::Reject).map_err(unavailable)?;
                let root = directory(&parent, name).map_err(unavailable)?;
                if let Some(id) = expected
                    && id != directory_id(&root)?
                {
                    return Err(ErrorKind::NotConnected.into());
                }
                let mut changes = BTreeMap::new();
                let mut removed = BTreeMap::new();
                let unbound = expected.is_none() && previous.values().any(|d| *d != REMOVED);
                for (path, digest) in previous {
                    if digest == REMOVED {
                        removed.insert(path, REMOVED);
                        continue;
                    }
                    let inspected = Local::inspect(&root, &path, Some(digest), &cancelled);
                    let local = match inspected {
                        // Unlink can also race open or hashing. Only treat an
                        // absent path as removed, not an inaccessible file.
                        Err(e)
                            if matches!(
                                e.kind(),
                                ErrorKind::AlreadyExists | ErrorKind::NotFound
                            ) =>
                        {
                            let absent = match leaf(root.try_clone()?, &path, false) {
                                Err(e) => e.kind() == ErrorKind::NotFound,
                                Ok((dir, name)) => unused(&dir, name)?,
                            };
                            if !absent {
                                return Err(e);
                            }
                            None
                        }
                        result => result?,
                    };
                    if let Some(local) = local {
                        changes.insert(
                            path,
                            Change {
                                local: Some(local),
                                action: Action::Remove,
                                backup: None,
                                links: vec![],
                            },
                        );
                    } else {
                        removed.insert(path, REMOVED);
                    }
                }
                // An older profile has no pin. An empty mount point would
                // otherwise silently opt out of the whole previous listing.
                if unbound && changes.is_empty() {
                    return Err(ErrorKind::NotConnected.into());
                }
                let export = Export::prepare(parent, name.to_owned())?;
                (
                    export,
                    Kind::Follow(Follow {
                        root,
                        changes,
                        removed,
                        directories: Directories::default(),
                        backup_edits: None,
                    }),
                )
            } else {
                let kind = if single {
                    Kind::Single(None)
                } else {
                    Kind::Folder
                };
                (Export::new(path)?, kind)
            };
            Ok(Self {
                export,
                kind,
                pending: BTreeMap::new(),
            })
        }

        // The initial directory moves intact. Never sample its name after
        // the move: it could already refer to a different mount.
        pub fn root_id(&self) -> io::Result<[u8; 32]> {
            match &self.kind {
                Kind::Follow(f) => directory_id(&f.root),
                Kind::Folder => directory_id(
                    &self
                        .export
                        .0
                        .as_ref()
                        .ok_or(ErrorKind::InvalidInput)?
                        .staged()?,
                ),
                Kind::Single(_) => Err(ErrorKind::InvalidInput.into()),
            }
        }

        fn plan(&mut self, entry: &Entry, reuse: bool) -> io::Result<bool> {
            match &mut self.kind {
                Kind::Follow(follow) => follow.plan(entry, reuse),
                Kind::Single(name) if name.is_some() || !component(&entry.path) => {
                    Err(ErrorKind::InvalidInput.into())
                }
                _ => Ok(false),
            }
        }

        pub fn track(&mut self, dirs: Directories, cancelled: impl Fn() -> bool) -> io::Result<()> {
            let Kind::Follow(follow) = &mut self.kind else {
                return Err(ErrorKind::InvalidInput.into());
            };
            follow.track(dirs, cancelled)
        }

        // Restore only into vacant names, never even adopting an existing
        // local file whose bytes happen to match today's remote version.
        pub fn restore(&mut self, path: String) -> io::Result<()> {
            let Kind::Follow(follow) = &mut self.kind else {
                return Err(ErrorKind::InvalidInput.into());
            };
            if !follow.removed.contains_key(&path) {
                return Err(ErrorKind::InvalidInput.into());
            }
            match leaf(follow.root.try_clone()?, &path, false) {
                Ok((dir, name)) if !unused(&dir, name)? => return Ok(()),
                Err(e) if e.kind() == ErrorKind::NotADirectory => return Ok(()),
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                _ => (),
            }
            follow.changes.insert(
                path,
                Change {
                    local: None,
                    action: Action::Remove,
                    backup: None,
                    links: vec![],
                },
            );
            Ok(())
        }

        pub fn reuse(&mut self, entry: &Entry) -> io::Result<bool> {
            let tree = self.export.0.take().ok_or(ErrorKind::InvalidInput)?;
            let keep = self.plan(entry, true)?;
            if !keep {
                self.pending
                    .insert(entry.path.clone(), (entry.digest, entry.file.size));
            }
            self.export.0 = Some(tree);
            Ok(keep)
        }

        // Run on the worker after planning the entire listing. Only then
        // do we know which paths were omitted rather than replaced.
        pub fn prepare_backups(
            &mut self,
            key: &[u8; 32],
            cancelled: impl Fn() -> bool,
        ) -> io::Result<()> {
            if let Kind::Follow(follow) = &mut self.kind {
                follow.prepare_backups(key, cancelled)?;
            }
            Ok(())
        }

        pub fn push(
            &mut self,
            stage: &Staged,
            entry: &Entry,
            cancelled: impl Fn() -> bool,
        ) -> io::Result<()> {
            let tree = self.export.0.take().ok_or(ErrorKind::InvalidInput)?;
            if let Some(expected) = self.pending.remove(&entry.path) {
                if expected != (entry.digest, entry.file.size) {
                    return Err(ErrorKind::InvalidInput.into());
                }
            } else {
                self.plan(entry, false)?;
            }
            if let Kind::Single(name) = &mut self.kind
                && name.replace(entry.path.clone()).is_some()
            {
                return Err(ErrorKind::InvalidInput.into());
            }
            self.export.0 = Some(tree);
            self.export.push(stage, entry, cancelled)
        }

        pub fn finish(self) -> io::Result<Publication> {
            if !self.pending.is_empty() {
                return Err(ErrorKind::InvalidInput.into());
            }
            match self.kind {
                Kind::Folder => self.export.finish()?,
                Kind::Single(None) => return Err(ErrorKind::InvalidInput.into()),
                Kind::Single(Some(name)) => {
                    let tree = self.export.0.ok_or(ErrorKind::InvalidInput)?;
                    fs::renameat_with(
                        tree.staged()?,
                        name,
                        &tree.scratch.parent,
                        &tree.destination,
                        RenameFlags::NOREPLACE,
                    )?;
                }
                Kind::Follow(follow) => {
                    return follow.finish(self.export.0.ok_or(ErrorKind::InvalidInput)?);
                }
            }
            Ok(Publication::Complete {
                removed: BTreeMap::new(),
                directories: Directories::default(),
            })
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn replacement(_: &Path) -> io::Result<([u8; 32], bool)> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(target_os = "linux"))]
pub(super) fn free(_: &Path) -> io::Result<u64> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(target_os = "linux"))]
pub(super) fn available(_: &Path, _: u64) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(target_os = "linux"))]
pub(super) fn vacant(_: &Path) -> io::Result<PathBuf> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(target_os = "linux"))]
pub(super) struct Update;

#[cfg(not(target_os = "linux"))]
impl Update {
    pub(super) fn check_names(&self, _: &[(usize, Entry)], _: impl Fn() -> bool) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn prepare(
        _: &Path,
        _: bool,
        _: Option<BTreeMap<String, [u8; 32]>>,
        _: Option<[u8; 32]>,
        _: impl Fn() -> bool,
    ) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn root_id(&self) -> io::Result<[u8; 32]> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn track(&mut self, _: Directories, _: impl Fn() -> bool) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn restore(&mut self, _: String) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn reuse(&mut self, _: &Entry) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn prepare_backups(&mut self, _: &[u8; 32], _: impl Fn() -> bool) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn push(&mut self, _: &Staged, _: &Entry, _: impl Fn() -> bool) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn finish(self) -> io::Result<Publication> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use lalia::{
        blob::BlobStore,
        files::{Job, NetworkResult, network_blob},
    };
    use std::{
        fs,
        io::ErrorKind,
        os::unix::fs::{MetadataExt, PermissionsExt, symlink},
        sync::Arc,
    };

    fn staged(bytes: &[u8]) -> (tempfile::TempDir, Staged, Entry) {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(BlobStore::open(root.path().join("cache")).unwrap());
        let source = root.path().join("original");
        fs::write(&source, bytes).unwrap();
        let key = ("chat".into(), "sender".into(), "file".into());
        let job = Job::network_offer(
            store.clone(),
            1,
            key.clone(),
            source.clone(),
            bytes.len() as u64,
            None,
        )
        .unwrap();
        let NetworkResult::Imported(file) = job.run().unwrap().finish_network(&store).unwrap()
        else {
            panic!("expected ciphertext");
        };
        fs::remove_file(source).unwrap();
        let entry = Entry {
            path: "dir/café".into(),
            file,
            digest: *blake3::hash(bytes).as_bytes(),
        };
        // Recover a measured stage from a completed import without a peer.
        let blob = network_blob(&entry.file).unwrap();
        let stage = Staged::resume(store, blob, blob.size, &key, blob.size).unwrap();
        (root, stage, entry)
    }

    #[test]
    fn publishes_the_whole_tree_only_at_finish_in_the_pinned_parent() {
        let (_cache, stage, mut entry) = staged(b"hello");
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        let moved = root.path().join("moved");
        let other = root.path().join("other");
        fs::create_dir(&parent).unwrap();
        fs::create_dir(&other).unwrap();
        let dest = parent.join("result");
        let mut export = Export::new(&dest).unwrap();
        fs::rename(&parent, &moved).unwrap();
        symlink(&other, &parent).unwrap();
        assert!(Export::new(&dest).is_err());
        export.push(&stage, &entry, || false).unwrap();
        entry.path = format!("{}{}", "dir/".repeat(32), "x".repeat(255));
        export.push(&stage, &entry, || false).unwrap();
        let saved = moved.join("result");
        assert!(!saved.exists());
        export.finish().unwrap();
        assert_eq!(fs::read(saved.join("dir/café")).unwrap(), b"hello");
        assert_eq!(fs::read(saved.join(entry.path)).unwrap(), b"hello");
        assert_eq!(
            saved.metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::read_dir(moved).unwrap().count(), 1);
        assert_eq!(fs::read_dir(other).unwrap().count(), 0);
    }

    #[test]
    fn neither_initial_nor_late_occupants_can_be_replaced() {
        let (_cache, stage, entry) = staged(b"hello");
        let root = tempfile::tempdir().unwrap();
        for name in ["empty", "file", "link"] {
            let dest = root.path().join(name);
            let mut export = Export::new(&dest).unwrap();
            export.push(&stage, &entry, || false).unwrap();
            match name {
                "empty" => fs::create_dir(&dest).unwrap(),
                "file" => fs::write(&dest, b"original").unwrap(),
                _ => symlink("absent", &dest).unwrap(),
            }
            assert!(matches!(Export::new(&dest), Err(e) if e.kind() == ErrorKind::AlreadyExists));
            assert_eq!(
                export.finish().unwrap_err().kind(),
                ErrorKind::AlreadyExists
            );
        }
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 3);
        assert_eq!(fs::read_dir(root.path().join("empty")).unwrap().count(), 0);
        assert_eq!(fs::read(root.path().join("file")).unwrap(), b"original");
        assert_eq!(
            fs::read_link(root.path().join("link")).unwrap(),
            Path::new("absent")
        );
    }

    #[test]
    fn folder_download_respects_the_destinations_actual_name_rules() -> io::Result<()> {
        let (_cache, stage, entry) = staged(b"same");
        let parent = tempfile::tempdir()?;
        for (left, right) in [("A", "a"), ("café", "cafe\u{301}")] {
            let dest = parent.path().join("tree");
            fs::create_dir(parent.path().join(left))?;
            let aliases = parent.path().join(right).try_exists()?;
            fs::remove_dir(parent.path().join(left))?;
            let mut left_entry = entry.clone();
            let mut right_entry = entry.clone();
            left_entry.path = format!("{left}/one");
            right_entry.path = format!("{right}/two");
            let selection = [(0, left_entry), (1, right_entry)];
            let mut update = Update::new(&dest, false, true, BTreeMap::new(), || false)?;
            let check = update.check_names(&selection, || false);
            if aliases {
                assert!(check.unwrap_err().get_ref().unwrap().is::<NameCollision>());
                drop(update);
            } else {
                check?;
                for (_, entry) in &selection {
                    update.push(&stage, entry, || false)?;
                }
                update.finish()?;
                assert_eq!(dest.read_dir()?.count(), 2);
                fs::remove_dir_all(dest)?;
            }
            assert_eq!(parent.path().read_dir()?.count(), 0);
        }
        Ok(())
    }

    #[test]
    fn invalid_paths_and_collisions_discard_even_previously_verified_files() {
        let (_cache, stage, entry) = staged(b"");
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("result");
        for path in [
            "",
            "/absolute",
            "../up",
            "dir/./x",
            "dir//x",
            "dir/",
            ".hidden/x",
            "dir/.hidden",
            "dir/ ",
            "dir/a:b",
            "dir/a\\b",
            "dir/a\nb",
            "a\u{202e}b",
            "a\u{2028}b",
            "a\u{2029}b",
            "a\u{2060}b",
            &"é".repeat(128),
            &format!("{}x", "dir/".repeat(33)),
            "dir/café",
            "dir",
            "dir/café/child",
        ] {
            let mut export = Export::new(&dest).unwrap();
            export.push(&stage, &entry, || false).unwrap();
            let next = Entry {
                path: path.into(),
                ..entry.clone()
            };
            assert!(export.push(&stage, &next, || false).is_err(), "{path:?}");
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
            assert!(export.finish().is_err());
        }
    }

    #[test]
    fn checks_authentication_size_and_plaintext_digest() {
        let (_cache, stage, entry) = staged(b"hello");
        let root = tempfile::tempdir().unwrap();
        let mut digest = entry.clone();
        digest.digest[0] ^= 1;
        let mut size = entry.clone();
        size.file.size -= 1;
        let mut key = entry;
        key.file.key[0] ^= 1;
        for bad in [digest, size, key] {
            let mut export = Export::new(&root.path().join("result")).unwrap();
            assert_eq!(
                export.push(&stage, &bad, || false).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn cancellation_during_decryption_or_after_worker_completion_cleans_up() {
        let (_cache, stage, entry) = staged(&vec![42; 200_000]);
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("result");
        let mut export = Export::new(&dest).unwrap();
        let checks = std::cell::Cell::new(0);
        let error = export
            .push(&stage, &entry, || {
                checks.set(checks.get() + 1);
                checks.get() == 3
            })
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Interrupted);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
        assert!(export.finish().is_err());
        let mut queued = Export::new(&dest).unwrap();
        queued.push(&stage, &entry, || false).unwrap();
        drop(queued);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn preflight_only_creates_default_directories_and_counts_dangling_links() {
        let root = tempfile::tempdir().unwrap();
        let custom = root.path().join("custom");
        assert!(available(&custom.join("file"), 1).is_err());
        assert!(vacant(&custom.join("file")).is_err());
        assert!(!custom.exists());
        let downloads = root.path().join("Downloads");
        let parent = downloads.join("Lalia");
        let target = parent.join("café.txt");
        assert!(free(&parent).unwrap() > 0);
        assert!(!downloads.exists());
        available(&target, 1).unwrap();
        assert_eq!(
            available(&target, u64::MAX).unwrap_err().kind(),
            ErrorKind::StorageFull
        );
        assert_eq!(vacant(&target).unwrap(), target);
        symlink("missing", &target).unwrap();
        fs::create_dir(parent.join("café (1).txt")).unwrap();
        assert_eq!(vacant(&target).unwrap(), parent.join("café (2).txt"));
        let long = parent.join(format!("{}.txt", "é".repeat(125)));
        fs::write(&long, []).unwrap();
        fs::write(vacant(&long).unwrap(), []).unwrap();
        fs::rename(&downloads, &custom).unwrap();
        symlink(&custom, &downloads).unwrap();
        assert!(free(&parent).is_err());
        assert!(vacant(&target).is_err());
        assert!(available(&target, 0).is_err());
    }

    #[test]
    fn single_download_publishes_only_the_requested_name_without_clobbering() {
        let (_cache, stage, mut entry) = staged(b"hello");
        entry.path = "original".into();
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("chosen");
        let prepare = || {
            let mut update = Update::new(&dest, true, true, BTreeMap::new(), || false).unwrap();
            assert!(!update.reuse(&entry).unwrap());
            update.push(&stage, &entry, || false).unwrap();
            update
        };
        let first = prepare();
        let second = prepare();
        assert!(!dest.exists());
        first.finish().unwrap();
        fs::write(&dest, b"edited").unwrap();
        assert_eq!(
            second.finish().unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(dest).unwrap(), b"edited");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    fn only_file(dir: &Path) -> PathBuf {
        let mut entries = fs::read_dir(dir).unwrap();
        let path = entries.next().unwrap().unwrap().path();
        assert!(entries.next().is_none());
        path
    }

    fn revision(dest: &Path, old: Option<&[u8]>, new: Option<&[u8]>) -> Update {
        revision_on(1, dest, old, new)
    }

    fn revision_on(device: u8, dest: &Path, old: Option<&[u8]>, new: Option<&[u8]>) -> Update {
        // Re-open the device key for every download, as after a restart.
        let signing = lalia_core::signed::SigningKey::from_bytes(&[device; 32]);
        let key = super::super::receipt_key(&signing);
        let previous = old
            .into_iter()
            .map(|bytes| ("dir/café".to_owned(), *blake3::hash(bytes).as_bytes()))
            .collect();
        let mut update = Update::new(dest, false, false, previous, || false).unwrap();
        let download = new.map(staged);
        if let Some((_, _, entry)) = &download {
            assert!(!update.reuse(entry).unwrap());
        }
        update.prepare_backups(&key, || false).unwrap();
        if let Some((_cache, stage, entry)) = download {
            update.push(&stage, &entry, || false).unwrap();
        }
        update
    }

    #[test]
    fn restarts_keep_the_last_replacement_and_last_removal_independently() {
        const CHILD: &str = "LALIA_TEST_CREATE_BACKUPS";
        if std::env::var_os(CHILD).is_some() {
            let dest = std::env::current_dir().unwrap().join("tree");
            fs::create_dir(&dest).unwrap();
            fs::create_dir(dest.join("dir")).unwrap();
            fs::write(dest.join("dir/café"), b"before").unwrap();
            revision(&dest, Some(b"before"), Some(b"removed"))
                .finish()
                .unwrap();
            revision(&dest, Some(b"removed"), None).finish().unwrap();
            return;
        }
        let root = tempfile::tempdir().unwrap();
        // The release gate counts Cargo's suite summaries. Keep the
        // nested harness output for diagnostics only.
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("restarts_keep_the_last_replacement_and_last_removal_independently")
            .current_dir(root.path())
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(child.status.success(), "{child:?}");
        let dest = root.path().join("tree");
        let file = dest.join("dir/café");
        let removed = dest.join(".lalia-backups/removed/dir/café");
        let replaced = dest.join(".lalia-backups/replaced/dir/café");
        assert_eq!(fs::read(only_file(&replaced)).unwrap(), b"before");
        assert_eq!(fs::read(only_file(&removed)).unwrap(), b"removed");
        revision(&dest, None, Some(b"a")).finish().unwrap();
        for (old, new) in [(b"a", b"b"), (b"b", b"c"), (b"c", b"d")] {
            // Recency follows publication order even with identical mtimes.
            fs::File::open(&file)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
            let inode = file.metadata().unwrap().ino();
            revision(&dest, Some(old), Some(new)).finish().unwrap();
            let backup = only_file(&replaced);
            assert_eq!(backup.metadata().unwrap().ino(), inode);
            assert_eq!(fs::read(backup).unwrap(), old);
        }
        revision(&dest, Some(b"d"), None).finish().unwrap();
        assert_eq!(fs::read(only_file(&removed)).unwrap(), b"d");
        revision(&dest, None, Some(b"e")).finish().unwrap();
        fs::File::open(&file)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        revision(&dest, Some(b"e"), None).finish().unwrap();
        assert_eq!(fs::read(only_file(&replaced)).unwrap(), b"c");
        assert_eq!(fs::read(only_file(&removed)).unwrap(), b"e");
        revision(&dest, None, Some(b"f")).finish().unwrap();
        revision(&dest, Some(b"f"), Some(b"g")).finish().unwrap();
        assert_eq!(fs::read(only_file(&replaced)).unwrap(), b"f");
        assert_eq!(fs::read(only_file(&removed)).unwrap(), b"e");
        assert_eq!(only_file(root.path()), dest);
    }

    #[test]
    fn extra_backups_pause_sync_before_another_version_is_published() {
        for (count, size) in [(8, 1), (2, 1 << 30)] {
            let root = tempfile::tempdir().unwrap();
            let dest = root.path().join("tree");
            fs::create_dir_all(dest.join("dir")).unwrap();
            let current = dest.join("dir/café");
            fs::write(&current, b"a").unwrap();
            revision(&dest, Some(b"a"), None).finish().unwrap();
            let versions = dest.join(".lalia-backups/removed/dir/café");
            fs::remove_file(only_file(&versions)).unwrap();
            for n in 0..count {
                fs::File::create(versions.join(n.to_string()))
                    .unwrap()
                    .set_len(size)
                    .unwrap();
            }
            fs::write(&current, b"b").unwrap();
            let previous = BTreeMap::from([("dir/café".into(), *blake3::hash(b"b").as_bytes())]);
            let mut update = Update::new(&dest, false, false, previous, || false).unwrap();
            let error = update.prepare_backups(&[1; 32], || false).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::QuotaExceeded);
            assert_eq!(fs::read(&current).unwrap(), b"b");
            assert_eq!(fs::read_dir(&versions).unwrap().count(), count);
            // After review, a single large previous copy is no obstacle.
            fs::rename(versions.join("0"), root.path().join("kept")).unwrap();
            revision(&dest, Some(b"b"), None).finish().unwrap();
            assert_eq!(fs::read_dir(versions).unwrap().count(), count);
            assert!(!current.exists());
        }
    }

    #[test]
    fn a_different_device_and_legacy_copies_are_not_authority_to_prune() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("dir")).unwrap();
        fs::write(dest.join("dir/café"), b"a").unwrap();
        let versions = dest.join(".lalia-backups/replaced/dir/café");
        revision_on(2, &dest, Some(b"a"), Some(b"b"))
            .finish()
            .unwrap();
        let other = only_file(&versions);
        let legacy = versions.join(format!("{}-{}", "a".repeat(64), "b".repeat(64)));
        fs::write(&legacy, b"legacy").unwrap();
        for (old, new) in [(b"b", b"c"), (b"c", b"d")] {
            revision(&dest, Some(old), Some(new)).finish().unwrap();
            assert_eq!(fs::read(&other).unwrap(), b"a");
            assert_eq!(fs::read(&legacy).unwrap(), b"legacy");
            assert_eq!(fs::read_dir(&versions).unwrap().count(), 3);
        }
        revision_on(2, &dest, Some(b"d"), Some(b"e"))
            .finish()
            .unwrap();
        assert!(!other.exists());
        assert_eq!(fs::read_dir(&versions).unwrap().count(), 3);
    }

    #[test]
    fn moving_a_receipted_file_between_histories_does_not_authorize_pruning() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("dir")).unwrap();
        fs::write(dest.join("dir/café"), b"a").unwrap();
        revision(&dest, Some(b"a"), Some(b"b")).finish().unwrap();
        revision(&dest, Some(b"b"), None).finish().unwrap();
        let removed = dest.join(".lalia-backups/removed/dir/café");
        let replaced = only_file(&dest.join(".lalia-backups/replaced/dir/café"));
        let moved = removed.join(replaced.file_name().unwrap());
        fs::rename(&replaced, &moved).unwrap();
        revision(&dest, None, Some(b"c")).finish().unwrap();
        revision(&dest, Some(b"c"), None).finish().unwrap();
        assert_eq!(fs::read(moved).unwrap(), b"a");
        assert_eq!(fs::read_dir(removed).unwrap().count(), 2);
    }

    #[test]
    fn edited_forged_or_raced_backups_are_never_pruned() {
        for group in ["replaced", "removed"] {
            for case in [
                "edit",
                "permissions",
                "forged",
                "late",
                "backdated",
                "swap",
                "writer",
                "closed writer",
                "link",
            ] {
                let root = tempfile::tempdir().unwrap();
                let dest = root.path().join("tree");
                fs::create_dir_all(dest.join("dir")).unwrap();
                fs::write(dest.join("dir/café"), b"original").unwrap();
                let replace = group == "replaced";
                revision(&dest, Some(b"original"), replace.then_some(b"second"))
                    .finish()
                    .unwrap();
                if !replace {
                    revision(&dest, None, Some(b"second")).finish().unwrap();
                }
                let versions = dest.join(".lalia-backups").join(group).join("dir/café");
                let mut old = only_file(&versions);
                if case == "edit" {
                    let modified = old.metadata().unwrap().modified().unwrap();
                    fs::write(&old, b"my edits").unwrap();
                    fs::File::open(&old)
                        .unwrap()
                        .set_modified(modified)
                        .unwrap();
                } else if case == "permissions" {
                    fs::set_permissions(&old, fs::Permissions::from_mode(0o400)).unwrap();
                } else if case == "forged" {
                    let mut name = old.file_name().unwrap().to_str().unwrap().to_owned();
                    let last = name.pop().unwrap();
                    name.push(if last == '0' { '1' } else { '0' });
                    let forged = versions.join(name);
                    fs::rename(old, &forged).unwrap();
                    old = forged;
                }
                let update = revision(&dest, Some(b"second"), replace.then_some(b"third"));
                let _writer = (case == "writer")
                    .then(|| fs::OpenOptions::new().write(true).open(&old).unwrap());
                if case == "closed writer" {
                    // CLOSE_WRITE without a write leaves the stamp intact.
                    // Only the latched inotify event can catch this case.
                    drop(fs::OpenOptions::new().write(true).open(&old).unwrap());
                } else if case == "late" {
                    fs::write(&old, b"late edit").unwrap();
                } else if case == "backdated" {
                    let modified = old.metadata().unwrap().modified().unwrap();
                    fs::write(&old, b"new edit").unwrap();
                    fs::File::open(&old)
                        .unwrap()
                        .set_modified(modified)
                        .unwrap();
                } else if case == "link" {
                    fs::hard_link(&old, dest.join("mine")).unwrap();
                } else if case == "swap" {
                    fs::remove_file(&old).unwrap();
                    symlink("elsewhere", &old).unwrap();
                }
                update.finish().unwrap();
                assert_eq!(fs::read_dir(versions).unwrap().count(), 2, "{case}");
                if case == "swap" {
                    assert!(old.is_symlink());
                } else {
                    assert!(old.is_file());
                }
            }
        }
    }

    #[test]
    fn backup_paths_respect_directory_links_and_changed_permissions() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("dir")).unwrap();
        fs::write(dest.join("dir/café"), b"original").unwrap();
        let history = dest.join(".lalia-backups");
        let other = root.path().join("other");
        revision(&dest, Some(b"original"), Some(b"second"))
            .finish()
            .unwrap();
        let versions = history.join("replaced/dir/café");
        for dir in [&history, &versions] {
            assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
            fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::rename(&history, &other).unwrap();
        symlink("../other", &history).unwrap();
        let copies = root.path().join("copies");
        fs::rename(&versions, &copies).unwrap();
        symlink(&copies, &versions).unwrap();
        revision(&dest, Some(b"second"), Some(b"third"))
            .finish()
            .unwrap();
        for dir in [&history, &versions] {
            assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o755);
        }
        assert!(history.is_symlink() && versions.is_symlink());
        assert_eq!(fs::read(only_file(&copies)).unwrap(), b"second");
        assert_eq!(fs::read(dest.join("dir/café")).unwrap(), b"third");
    }

    #[hegel::test(test_cases = 32)]
    fn a_late_backup_redirect_cannot_move_a_local_copy(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("dir")).unwrap();
        let file = dest.join("dir/café");
        fs::write(&file, b"original").unwrap();
        let replace = tc.draw(gs::booleans());
        let group = if replace { "replaced" } else { "removed" };
        let versions = dest.join(".lalia-backups").join(group).join("dir/café");
        let depth = tc.draw(gs::integers::<usize>().max_value(3));
        let redirect = versions.ancestors().nth(depth).unwrap();
        fs::create_dir_all(redirect.parent().unwrap()).unwrap();
        let first = root.path().join("first");
        let second = root.path().join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => symlink(&first, redirect).unwrap(),
            1 => fs::create_dir(redirect).unwrap(),
            _ => (),
        }
        let ready = revision(&dest, Some(b"original"), replace.then_some(b"new"));
        if redirect.is_symlink() {
            fs::remove_file(redirect).unwrap();
        } else if redirect.exists() {
            fs::remove_dir(redirect).unwrap();
        }
        symlink(&second, redirect).unwrap();
        assert_eq!(ready.finish().unwrap_err().kind(), ErrorKind::NotADirectory);
        assert_eq!(fs::read(&file).unwrap(), b"original");
        assert_eq!(fs::read_dir(&second).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&first).unwrap().count(), 0);
        // A new plan can follow a deliberate redirect.
        revision(&dest, Some(b"original"), replace.then_some(b"new"))
            .finish()
            .unwrap();
        assert_eq!(fs::read(only_file(&versions)).unwrap(), b"original");
    }

    #[hegel::test(test_cases = 32)]
    fn clearing_backup_history_does_not_interrupt_a_follow(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let replace = tc.draw(gs::booleans());
        let depth = tc.draw(gs::integers::<usize>().max_value(4));
        let step = tc.draw(gs::integers::<usize>().max_value(6));
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("dir")).unwrap();
        let file = dest.join("dir/café");
        let mine = dest.join("dir/notes");
        fs::write(&file, b"original").unwrap();
        fs::write(&mine, b"mine").unwrap();
        revision(&dest, Some(b"original"), replace.then_some(b"second"))
            .finish()
            .unwrap();
        if !replace {
            revision(&dest, None, Some(b"second")).finish().unwrap();
        }
        let group = if replace { "replaced" } else { "removed" };
        let versions = dest.join(".lalia-backups").join(group).join("dir/café");
        let old = only_file(&versions);
        let cleared = old.ancestors().nth(depth).unwrap();
        let clear = || {
            if depth == 0 {
                fs::remove_file(cleared).unwrap();
            } else {
                fs::remove_dir_all(cleared).unwrap();
            }
            assert_eq!(fs::read(&file).unwrap(), b"second");
        };
        let previous = BTreeMap::from([("dir/café".into(), *blake3::hash(b"second").as_bytes())]);
        let mut update = Update::new(&dest, false, false, previous, || false).unwrap();
        let download = replace.then(|| staged(b"third"));
        if let Some((_, _, entry)) = &download {
            assert!(!update.reuse(entry).unwrap());
        }
        // The cancellation checks give us deterministic interleavings
        // during directory enumeration and hashing, without a clock.
        let signing = lalia_core::signed::SigningKey::from_bytes(&[1; 32]);
        let key = super::super::receipt_key(&signing);
        let visit = std::cell::Cell::new(0);
        update
            .prepare_backups(&key, || {
                if visit.get() == step {
                    clear();
                }
                visit.set(visit.get() + 1);
                false
            })
            .unwrap();
        if let Some((_cache, stage, entry)) = download {
            update.push(&stage, &entry, || false).unwrap();
        }
        if visit.get() <= step {
            clear();
        }
        assert_eq!(
            update.finish().unwrap(),
            Publication::Complete {
                removed: BTreeMap::new(),
                directories: Directories::default(),
            }
        );
        assert_eq!(fs::read(only_file(&versions)).unwrap(), b"second");
        if depth > 0 {
            assert_eq!(cleared.metadata().unwrap().mode() & 0o777, 0o700);
        }
        if replace {
            assert_eq!(fs::read(file).unwrap(), b"third");
        } else {
            assert!(!file.exists());
        }
        assert_eq!(fs::read(mine).unwrap(), b"mine");
    }

    #[test]
    fn clearing_history_between_two_replacements_reuses_the_first_publication() {
        use super::super::sync::{Follow, REMOVED, Restore, Review};
        use std::os::fd::AsRawFd;
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        let history = dest.join(".lalia-backups");
        let replaced = history.join("replaced");
        fs::create_dir_all(&replaced).unwrap();
        let (_cache_a, stage_a, mut a) = staged(b"new a");
        let (_cache_b, stage_b, mut b) = staged(b"new b");
        a.path = "a".into();
        b.path = "b".into();
        fs::write(dest.join("a"), b"old a").unwrap();
        fs::write(dest.join("b"), b"old b").unwrap();
        fs::write(dest.join("archived"), b"gone upstream").unwrap();
        let previous = BTreeMap::from([
            (a.path.clone(), *blake3::hash(b"old a").as_bytes()),
            (b.path.clone(), *blake3::hash(b"old b").as_bytes()),
            (
                "archived".into(),
                *blake3::hash(b"gone upstream").as_bytes(),
            ),
            ("again".into(), REMOVED),
            ("later".into(), REMOVED),
        ]);
        let revision = [7; 32];
        let removed = std::collections::BTreeSet::from(["again".into(), "later".into()]);
        let mut follow = Follow {
            sender: iroh::SecretKey::from_bytes(&[4; 32]).public(),
            name: "tree".into(),
            prefix: String::new(),
            path: dest.clone(),
            root_id: None,
            previous: Some(previous),
            directories: None,
            removed: removed.clone(),
            review: Review::Restoring(Restore {
                revision,
                files: removed,
                folder: None,
            }),
        };
        let prepare = |follow: &Follow, first_done: bool| {
            let mut update = Update::new(
                &dest,
                false,
                false,
                follow.previous.clone().unwrap(),
                || false,
            )
            .unwrap();
            for path in follow.restoring(revision) {
                update.restore(path).unwrap();
            }
            assert_eq!(update.reuse(&a).unwrap(), first_done);
            assert!(!update.reuse(&b).unwrap());
            for name in ["again", "later"] {
                let mut restore = a.clone();
                restore.path = name.into();
                if !update.reuse(&restore).unwrap() {
                    update.push(&stage_a, &restore, || false).unwrap();
                }
            }
            update.prepare_backups(&[1; 32], || false).unwrap();
            if !first_done {
                update.push(&stage_a, &a, || false).unwrap();
            }
            update.push(&stage_b, &b, || false).unwrap();
            update
        };
        // Approve the link during preflight, then reproduce rmdir between
        // opening b's backup directory and the rename. procfs keeps the
        // original directory reachable through its descriptor.
        let removed = root.path().join("removed");
        fs::create_dir(&removed).unwrap();
        let pin = fs::File::open(&removed).unwrap();
        symlink(
            format!("/proc/self/fd/{}", pin.as_raw_fd()),
            replaced.join("b"),
        )
        .unwrap();
        let ready = prepare(&follow, false);
        fs::remove_dir(&removed).unwrap();
        let Publication::Replan { published, .. } = ready.finish().unwrap() else {
            panic!("expected interruption during b");
        };
        follow.checkpoint(published);
        assert!(!dest.join("archived").exists());
        assert_eq!(fs::read(dest.join("again")).unwrap(), b"new a");
        fs::remove_file(dest.join("again")).unwrap();
        assert!(!dest.join("later").exists());
        assert_eq!(fs::read(dest.join("a")).unwrap(), b"new a");
        let inode = dest.join("a").metadata().unwrap().ino();
        assert_eq!(fs::read(dest.join("b")).unwrap(), b"old b");
        fs::remove_dir_all(&history).unwrap();
        assert_eq!(
            prepare(&follow, true).finish().unwrap(),
            Publication::Complete {
                removed: BTreeMap::from([("again".into(), REMOVED)]),
                directories: Directories::default(),
            }
        );
        assert!(!dest.join("again").exists());
        assert_eq!(fs::read(dest.join("later")).unwrap(), b"new a");
        assert_eq!(dest.join("a").metadata().unwrap().ino(), inode);
        assert_eq!(fs::read(dest.join("b")).unwrap(), b"new b");
        assert!(!replaced.join("a").exists());
        assert_eq!(fs::read(only_file(&replaced.join("b"))).unwrap(), b"old b");
    }

    #[test]
    fn redirect_to_another_filesystem_preserves_the_live_file() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("dir")).unwrap();
        let file = dest.join("dir/café");
        fs::write(&file, b"original").unwrap();
        let ready = revision(&dest, Some(b"original"), Some(b"new"));
        // procfs is a different filesystem even in the single-UID test
        // namespace. Check both a late redirect and the next preflight.
        symlink("/proc/self", dest.join(".lalia-backups")).unwrap();
        assert_eq!(
            ready.finish().unwrap_err().kind(),
            ErrorKind::CrossesDevices
        );
        let previous = BTreeMap::from([("dir/café".into(), *blake3::hash(b"original").as_bytes())]);
        let mut update = Update::new(&dest, false, false, previous, || false).unwrap();
        assert_eq!(
            update
                .prepare_backups(&[1; 32], || false)
                .unwrap_err()
                .kind(),
            ErrorKind::CrossesDevices
        );
        assert_eq!(fs::read(file).unwrap(), b"original");
    }

    #[test]
    fn deleting_a_synced_file_during_a_scan_or_publish_is_not_a_conflict() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("dir")).unwrap();
        let (_cache, stage, entry) = staged(b"new");
        let path = dest.join(&entry.path);
        let original = *blake3::hash(b"old").as_bytes();
        let previous = BTreeMap::from([(entry.path.clone(), original)]);
        for during_read in [true, false] {
            fs::write(&path, b"old").unwrap();
            let calls = std::cell::Cell::new(0);
            let mut update = Update::new(&dest, false, false, previous.clone(), || {
                if during_read && calls.get() == 1 {
                    fs::remove_file(&path).unwrap();
                }
                calls.set(calls.get() + 1);
                false
            })
            .unwrap();
            if !during_read {
                assert!(!update.reuse(&entry).unwrap());
                update.push(&stage, &entry, || false).unwrap();
                fs::remove_file(&path).unwrap();
                assert_eq!(
                    update.finish().unwrap(),
                    Publication::Replan {
                        published: BTreeMap::new(),
                        directories: Directories::default(),
                    }
                );
                update = Update::new(&dest, false, false, previous.clone(), || false).unwrap();
            }
            assert!(update.reuse(&entry).unwrap());
            let Publication::Complete {
                removed,
                directories,
            } = update.finish().unwrap()
            else {
                panic!("a stable removal should finish");
            };
            assert!(!path.exists());
            assert_eq!(removed.len(), 1);
            // Even putting identical bytes back by hand cannot authorize
            // a later remote update to overwrite a local file.
            fs::write(&path, b"old").unwrap();
            let mut next = Update::new(&dest, false, false, removed.clone(), || false).unwrap();
            assert!(next.reuse(&entry).unwrap());
            assert_eq!(
                next.finish().unwrap(),
                Publication::Complete {
                    removed,
                    directories
                }
            );
            assert_eq!(fs::read(&path).unwrap(), b"old");
        }
    }

    #[test]
    fn unbound_destination_requires_confirmation_if_all_tracked_files_are_missing() {
        use super::super::sync::REMOVED;
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("unrelated"), b"mine").unwrap();
        let previous = BTreeMap::from([
            ("missing".into(), [1; 32]),
            ("keep".into(), *blake3::hash(b"kept").as_bytes()),
            ("removed".into(), REMOVED),
        ]);
        let prepare = || Update::prepare(&dest, false, Some(previous.clone()), None, || false);
        assert!(matches!(prepare(), Err(e) if e.kind() == ErrorKind::NotConnected));
        fs::write(dest.join("keep"), b"kept").unwrap();
        assert!(prepare().is_ok());
        assert_eq!(fs::read(dest.join("unrelated")).unwrap(), b"mine");
    }

    #[test]
    fn deleted_empty_parent_suppresses_an_addition_even_during_download() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("outer/inner")).unwrap();
        let (_cache, stage, mut entry) = staged(b"next");
        entry.path = "outer/new".into();
        let mut dirs = Directories::default();
        dirs.observe_parent("outer/inner/old");
        let prepare = |dirs| {
            let mut update = Update::new(&dest, false, false, BTreeMap::new(), || false).unwrap();
            update.track(dirs, || false).unwrap();
            update
        };
        let mut first = prepare(dirs);
        assert!(!first.reuse(&entry).unwrap());
        first.push(&stage, &entry, || false).unwrap();
        fs::remove_dir_all(dest.join("outer")).unwrap();
        let Publication::Replan { directories, .. } = first.finish().unwrap() else {
            panic!("published into a deleted directory");
        };
        let mut retry = prepare(directories);
        assert!(retry.reuse(&entry).unwrap());
        let Publication::Complete {
            removed,
            directories,
        } = retry.finish().unwrap()
        else {
            panic!("stable removal should finish");
        };
        assert!(removed.contains_key("outer/new"));
        assert_eq!(directories.removed, ["outer".to_owned()].into());
        assert!(!dest.join("outer").exists());
    }

    #[test]
    fn restore_omitted_from_listing_leaves_no_empty_directories() {
        use super::super::sync::REMOVED;
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir(&dest).unwrap();
        let previous = BTreeMap::from([("dir/unlisted".into(), REMOVED)]);
        let mut update = Update::new(&dest, false, false, previous.clone(), || false).unwrap();
        update.restore("dir/unlisted".into()).unwrap();
        let Publication::Complete { removed, .. } = update.finish().unwrap() else {
            panic!("unavailable removal should not block the follow");
        };
        assert_eq!(removed, previous);
        assert!(!dest.join("dir").exists());
    }

    #[test]
    fn restore_never_claims_a_new_occupant_even_if_it_appears_after_staging() {
        use super::super::sync::REMOVED;
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("dir")).unwrap();
        let (_cache, stage, entry) = staged(b"remote");
        let path = dest.join(&entry.path);
        let previous = BTreeMap::from([(entry.path.clone(), REMOVED)]);
        for contents in [b"remote", b"edited"] {
            for late in [false, true] {
                if !late {
                    fs::write(&path, contents).unwrap();
                }
                let mut update =
                    Update::new(&dest, false, false, previous.clone(), || false).unwrap();
                update.restore(entry.path.clone()).unwrap();
                assert_eq!(update.reuse(&entry).unwrap(), !late);
                if late {
                    update.push(&stage, &entry, || false).unwrap();
                    fs::write(&path, contents).unwrap();
                }
                let inode = path.metadata().unwrap().ino();
                assert_eq!(
                    update.finish().unwrap(),
                    Publication::Complete {
                        removed: previous.clone(),
                        directories: Directories::default(),
                    }
                );
                assert_eq!(path.metadata().unwrap().ino(), inode);
                assert_eq!(fs::read(&path).unwrap(), contents);
                fs::remove_file(&path).unwrap();
            }
        }
    }

    #[test]
    fn prior_hash_can_be_cancelled_mid_file() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("large"), vec![1; 200_000]).unwrap();
        let previous =
            BTreeMap::from([("large".into(), *blake3::hash(&vec![1; 200_000]).as_bytes())]);
        let checks = std::cell::Cell::new(0);
        let result = Update::new(&dest, false, false, previous, || {
            checks.set(checks.get() + 1);
            checks.get() == 3
        });
        assert!(matches!(result, Err(e) if e.kind() == ErrorKind::Interrupted));
        assert_eq!(only_file(&dest), dest.join("large"));
    }

    #[test]
    fn follow_reuses_verified_files_and_retires_only_previous_versions() {
        let (_cache, stage, mut entry) = staged(b"new");
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        let mut initial = Update::new(&dest, false, true, BTreeMap::new(), || false).unwrap();
        initial.push(&stage, &entry, || false).unwrap();
        assert!(!dest.exists());
        initial.finish().unwrap();
        let kept = dest.join(&entry.path);
        let inode = kept.metadata().unwrap().ino();
        let mut previous = BTreeMap::from([(entry.path.clone(), entry.digest)]);
        for path in ["dir/changed", "removed"] {
            fs::write(dest.join(path), b"old").unwrap();
            previous.insert(path.into(), *blake3::hash(b"old").as_bytes());
        }
        fs::write(dest.join("mine"), b"local").unwrap();
        let mut update = Update::new(&dest, false, false, previous, || false).unwrap();
        assert!(update.reuse(&entry).unwrap());
        let changed = ["dir/changed", "new/sub/file"];
        for path in changed {
            entry.path = path.into();
            assert!(!update.reuse(&entry).unwrap());
        }
        for path in changed.into_iter().rev() {
            entry.path = path.into();
            update.push(&stage, &entry, || false).unwrap();
        }
        assert_eq!(fs::read(dest.join("dir/changed")).unwrap(), b"old");
        assert!(dest.join("removed").exists());
        assert!(!dest.join("new").exists());
        update.finish().unwrap();
        assert_eq!(kept.metadata().unwrap().ino(), inode);
        assert_eq!(fs::read(dest.join("mine")).unwrap(), b"local");
        assert_eq!(fs::read(dest.join("dir/changed")).unwrap(), b"new");
        assert_eq!(fs::read(dest.join("new/sub/file")).unwrap(), b"new");
        assert!(!dest.join("removed").exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        let backup = dest.join(".lalia-backups");
        assert_eq!(backup.metadata().unwrap().mode() & 0o777, 0o700);
        for path in ["replaced/dir/changed", "removed/removed"] {
            let version = only_file(&backup.join(path));
            assert_eq!(fs::read(version).unwrap(), b"old");
        }
    }

    #[test]
    fn local_edits_block_replacement_removal_and_stale_reuse() {
        let (_cache, stage, entry) = staged(b"new");
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("dir")).unwrap();
        let path = dest.join(&entry.path);
        let old = *blake3::hash(b"old").as_bytes();
        let prepare = |digest| {
            Update::new(
                &dest,
                false,
                false,
                BTreeMap::from([(entry.path.clone(), digest)]),
                || false,
            )
            .unwrap()
        };
        fs::write(&path, b"own").unwrap();
        let mut conflict = prepare(old);
        assert!(conflict.reuse(&entry).is_err());
        assert!(conflict.finish().is_err());
        assert!(prepare(old).finish().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"own");

        fs::write(&path, b"old").unwrap();
        let mut late = prepare(old);
        late.push(&stage, &entry, || false).unwrap();
        fs::write(&path, b"late edit").unwrap();
        assert!(late.finish().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"late edit");

        fs::write(&path, b"new").unwrap();
        let mut reused = prepare(entry.digest);
        assert!(reused.reuse(&entry).unwrap());
        fs::rename(&path, dest.join("moved")).unwrap();
        symlink("../moved", &path).unwrap();
        assert!(reused.finish().is_err());
        assert!(path.is_symlink());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn follow_rejects_path_escapes_and_late_parent_links_without_publication() {
        let (_cache, stage, entry) = staged(b"new");
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir(&dest).unwrap();
        for path in ["../outside", ".hidden", "dir//bad"] {
            let previous = BTreeMap::from([(path.into(), entry.digest)]);
            assert!(Update::new(&dest, false, false, previous, || false).is_err());
        }
        let mut update = Update::new(&dest, false, false, BTreeMap::new(), || false).unwrap();
        update.push(&stage, &entry, || false).unwrap();
        symlink(root.path(), dest.join("dir")).unwrap();
        assert!(update.finish().is_err());
        assert!(!root.path().join("café").exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn incomplete_or_cancelled_updates_never_retire_previous_files() {
        let (_cache, stage, entry) = staged(b"new");
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tree");
        fs::create_dir_all(dest.join("dir")).unwrap();
        let path = dest.join(&entry.path);
        fs::write(&path, b"old").unwrap();
        let previous = BTreeMap::from([(entry.path.clone(), *blake3::hash(b"old").as_bytes())]);
        for cancel in [false, true] {
            let mut update = Update::new(&dest, false, false, previous.clone(), || false).unwrap();
            assert!(!update.reuse(&entry).unwrap());
            if cancel {
                let err = update.push(&stage, &entry, || true).unwrap_err();
                assert_eq!(err.kind(), ErrorKind::Interrupted);
            }
            assert!(update.finish().is_err());
            assert_eq!(fs::read(&path).unwrap(), b"old");
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        }
        // Recover a completed rename whose new digest wasn't persisted yet.
        fs::write(&path, b"new").unwrap();
        let mut retry = Update::new(&dest, false, false, previous, || false).unwrap();
        assert!(retry.reuse(&entry).unwrap());
        retry.finish().unwrap();
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
