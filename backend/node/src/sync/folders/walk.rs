//! What lies in a folder that is shared, and what of it stays private
//! (`doc/design/folders.md` 3). Nothing is opened here, only looked at.
//!
//! The walk goes down from the shared folder and never follows a link. All
//! of it can wait for a long time on a drive that is gone, so it belongs on
//! a thread that nothing else waits for.
use std::fs::Metadata;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use lalia_proto::files::{MAX_FOLDER_FILES, is_shareable_path};

use crate::own_folder::MARK;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Found {
    /// From the shared folder down, with `/`.
    pub path: String,
    pub size: u64,
    /// When it was changed, in nanoseconds.
    pub time: i64,
}

/// How many files and folders are not shared, by the reason. A folder that is
/// left out counts once, because nobody looks into it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    /// Lalia's own: where it saves files, and its data.
    pub own: u32,
    pub hidden: u32,
    pub links: u32,
    pub disks: u32,
    pub names: u32,
    /// Pipes, sockets and devices.
    pub special: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Walked {
    /// Sorted by path.
    pub files: Vec<Found>,
    pub left_out: LeftOut,
    /// Files and folders that could not be looked at. Whatever a list says of
    /// them stays, but is not ready.
    pub unread: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum NoWalk {
    #[error("The folder cannot be opened: {0}")]
    Unreadable(#[from] Error),
    #[error("This is not a folder.")]
    NoFolder,
    #[error("Lalia saves files from private chats here, so this folder cannot be shared.")]
    Own,
    #[error("This folder is hidden, or inside a hidden one. Lalia never shares hidden files.")]
    Hidden,
    #[error("This folder has more than 10,000 files. Share a folder inside it.")]
    TooMany,
    #[error("The path of this folder leads to another place now. Share that place itself.")]
    Moved,
    #[error("cancelled")]
    Cancelled,
}

/// More than a person may mean when they choose it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wide {
    /// The home folder, or one around it.
    Home,
    Disk,
}

/// Whether two looks saw the same folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    disk: u64,
    nr: u64,
}

impl Place {
    #[cfg(unix)]
    fn of(meta: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            disk: meta.dev(),
            nr: meta.ino(),
        }
    }

    /// Rust does not tell the number of a file here. Another disk can only
    /// be mounted in a folder as a reparse point, which is left out as such.
    #[cfg(windows)]
    fn of(meta: &Metadata) -> Self {
        use std::os::windows::fs::MetadataExt;
        Self {
            disk: 0,
            nr: meta.creation_time(),
        }
    }
}

/// The marks of the system, beside the dot at the start of a name.
fn is_marked_hidden(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
        meta.file_attributes() & HIDDEN_OR_SYSTEM != 0
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const HIDDEN: u32 = 0x8000;
        meta.st_flags() & HIDDEN != 0
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = meta;
        false
    }
}

/// Symlinks, and on Windows everything else that leads somewhere else.
fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn is_plain_folder(meta: &Metadata) -> bool {
    meta.is_dir() && !is_link(meta)
}

fn nanos(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).unwrap_or(i64::MAX),
        Err(before) => i64::try_from(before.duration().as_nanos()).map_or(i64::MIN, |n| -n),
    }
}

// Whatever this file asks a disk goes through these, so that a test can let
// a drive be silent for all of it.
fn look_at(path: &Path) -> Result<Metadata> {
    #[cfg(feature = "test-support")]
    silence::wait(path);
    std::fs::symlink_metadata(path)
}

fn real_path(path: &Path) -> Result<PathBuf> {
    #[cfg(feature = "test-support")]
    silence::wait(path);
    std::fs::canonicalize(path)
}

#[cfg(feature = "test-support")]
pub mod silence {
    use std::path::{Path, PathBuf};
    use std::sync::{Condvar, Mutex, PoisonError};

    static DRIVES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static ANSWERS: Condvar = Condvar::new();

    /// The drive answers again when this is dropped.
    pub struct Silent(PathBuf);

    /// Nothing at `drive` or below it answers.
    pub fn drive(drive: PathBuf) -> Silent {
        let mut drives = DRIVES.lock().unwrap_or_else(PoisonError::into_inner);
        drives.push(drive.clone());
        Silent(drive)
    }

    impl Drop for Silent {
        fn drop(&mut self) {
            let mut drives = DRIVES.lock().unwrap_or_else(PoisonError::into_inner);
            drives.retain(|drive| *drive != self.0);
            ANSWERS.notify_all();
        }
    }

    pub(super) fn wait(path: &Path) {
        let mut drives = DRIVES.lock().unwrap_or_else(PoisonError::into_inner);
        while drives.iter().any(|drive| path.starts_with(drive)) {
            drives = ANSWERS.wait(drives).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Such a folder is known by itself, however it is reached and also when it
/// was moved, and no other disk is asked about it.
fn is_marked(folder: &Path) -> Result<bool> {
    match look_at(&folder.join(MARK)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether this real path is Lalia's own or lies in what is. `own` are the
/// known paths, for a folder that has lost its mark.
pub(super) fn is_own(path: &Path, own: &[PathBuf]) -> Result<bool> {
    for folder in path.ancestors() {
        if own.iter().any(|own| own == folder) || is_marked(folder)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A folder may not be there yet: Lalia makes its own with the first file.
pub(super) fn real(folder: &Path) -> PathBuf {
    let real = folder.ancestors().find_map(|above| {
        let real = real_path(above).ok()?;
        Some(real.join(folder.strip_prefix(above).ok()?))
    });
    real.unwrap_or_else(|| folder.to_owned())
}

/// The real path of a folder that somebody chose, if it may be shared.
pub fn root(chosen: &Path, own: &[PathBuf]) -> std::result::Result<PathBuf, NoWalk> {
    let root = real_path(chosen)?;
    if !look_at(&root)?.is_dir() {
        return Err(NoWalk::NoFolder);
    }
    if is_own(&root, own)? {
        return Err(NoWalk::Own);
    }
    for folder in root.ancestors() {
        let meta = look_at(folder)?;
        // The top of a disk is marked as hidden on Windows, and the folder
        // of all other disks on macOS.
        let Some(name) = folder.file_name() else {
            continue;
        };
        let of_disks = cfg!(target_os = "macos") && folder == Path::new("/Volumes");
        if name.as_encoded_bytes().starts_with(b".") || is_marked_hidden(&meta) && !of_disks {
            return Err(NoWalk::Hidden);
        }
    }
    Ok(root)
}

/// Whether the person should be asked once more. `root` is a real path.
pub fn wide(root: &Path, home: Option<&Path>) -> Result<Option<Wide>> {
    let home = home.and_then(|home| real_path(home).ok());
    let Some(parent) = root.parent() else {
        return Ok(Some(Wide::Disk));
    };
    if home.is_some_and(|home| home.starts_with(root)) {
        return Ok(Some(Wide::Home));
    }
    let disk = |path| Ok::<_, Error>(Place::of(&look_at(path)?).disk);
    Ok((disk(root)? != disk(parent)?).then_some(Wide::Disk))
}

struct Folder {
    /// Empty for the shared folder itself.
    path: String,
    /// Itself and every folder around it, up to the shared one.
    way: Vec<(PathBuf, Place)>,
}

/// Everything in `root` that is shared. `progress` hears the number of files
/// so far whenever it has got further, and says whether to go on.
pub fn walk(
    root: &Path,
    own: &[PathBuf],
    mut progress: impl FnMut(usize) -> bool,
) -> std::result::Result<Walked, NoWalk> {
    let top = look_at(root)?;
    if !is_plain_folder(&top) {
        return Err(NoWalk::NoFolder);
    }
    let top = Place::of(&top);
    let mut walked = Walked::default();
    let mut open = vec![Folder {
        path: String::new(),
        way: vec![(root.to_owned(), top)],
    }];
    while let Some(folder) = open.pop() {
        let mut found = Walked::default();
        let mut inside = Vec::new();
        let before = walked.files.len();
        let mut goes_on = true;
        let read = look_into(&folder, own, top, &mut found, &mut inside, |files| {
            goes_on = progress(before + files);
            goes_on
        });
        if !goes_on {
            return Err(NoWalk::Cancelled);
        }
        // Somebody can have put a link in the place of a folder just before
        // it was read. Then this came from somewhere else.
        // Lalia marks a folder before it saves there, so this is asked last.
        let at = folder.way.last().map_or(root, |(path, _)| path);
        let read = read.and_then(|()| {
            let marked = is_marked(at)?;
            same_way(&folder.way).map(|()| marked)
        });
        match read {
            Ok(true) if folder.path.is_empty() => return Err(NoWalk::Own),
            Ok(true) => {
                walked.left_out.own += 1;
                continue;
            }
            Ok(false) => {}
            Err(error) if folder.path.is_empty() => return Err(error.into()),
            Err(_) => {
                walked.unread.push(folder.path);
                continue;
            }
        }
        walked.files.append(&mut found.files);
        walked.unread.append(&mut found.unread);
        walked.left_out.add(found.left_out);
        if walked.files.len() > MAX_FOLDER_FILES {
            return Err(NoWalk::TooMany);
        }
        open.append(&mut inside);
    }
    walked.files.sort_unstable();
    walked.unread.sort_unstable();
    Ok(walked)
}

fn same_way(way: &[(PathBuf, Place)]) -> Result<()> {
    for (path, place) in way {
        let meta = look_at(path)?;
        if !is_plain_folder(&meta) || Place::of(&meta) != *place {
            return Err(Error::other("the folder was exchanged"));
        }
    }
    Ok(())
}

fn look_into(
    folder: &Folder,
    own: &[PathBuf],
    top: Place,
    found: &mut Walked,
    inside: &mut Vec<Folder>,
    mut progress: impl FnMut(usize) -> bool,
) -> Result<()> {
    let at = folder.way.last().map_or(Path::new(""), |(path, _)| path);
    let left_out = &mut found.left_out;
    let entries = std::fs::read_dir(at)?;
    if !progress(0) {
        return Ok(());
    }
    for entry in entries {
        if found.files.len() > MAX_FOLDER_FILES || !progress(found.files.len()) {
            break;
        }
        let entry = entry?;
        let (full, name) = (entry.path(), entry.file_name());
        // Its drive may be off.
        if own.contains(&full) {
            left_out.own += 1;
            continue;
        }
        let path = name.to_str().map(|name| match folder.path.as_str() {
            "" => name.to_owned(),
            above => format!("{above}/{name}"),
        });
        // What the folder itself says of a file can be old on Windows.
        let meta = match look_at(&full) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => {
                found.unread.extend(path.filter(|p| is_shareable_path(p)));
                continue;
            }
        };
        if name.as_encoded_bytes().starts_with(b".") || is_marked_hidden(&meta) {
            left_out.hidden += 1;
        } else if is_link(&meta) {
            left_out.links += 1;
        } else if !meta.is_dir() && !meta.is_file() {
            left_out.special += 1;
        } else if meta.is_dir() && Place::of(&meta).disk != top.disk {
            left_out.disks += 1;
        } else if let Some(path) = path.filter(|p| is_shareable_path(p)) {
            if meta.is_dir() {
                let mut way = folder.way.clone();
                way.push((full, Place::of(&meta)));
                inside.push(Folder { path, way });
            } else {
                found.files.push(Found {
                    path,
                    size: meta.len(),
                    time: nanos(meta.modified()?),
                });
            }
        } else {
            left_out.names += 1;
        }
    }
    Ok(())
}

impl LeftOut {
    fn add(&mut self, more: Self) {
        self.own += more.own;
        self.hidden += more.hidden;
        self.links += more.links;
        self.disks += more.disks;
        self.names += more.names;
        self.special += more.special;
    }
}

#[cfg(test)]
#[path = "walk_tests.rs"]
mod walk_tests;
#[cfg(all(test, windows))]
#[path = "walk_windows_tests.rs"]
mod walk_windows_tests;
