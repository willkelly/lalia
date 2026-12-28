//! What lies in a folder that is shared, and what of it stays private
//! (`doc/design/folders.md` 3). Only metadata is read here.
//!
//! The walk goes down from the shared folder and never follows a link. All
//! of it can wait for a long time on a drive that is gone, so it belongs on
//! a thread that nothing else waits for.
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use lalia_proto::files::{MAX_FOLDER_FILES, is_shareable_path};

use super::notice::Watch;
use super::observe::wait_if_silent;
use crate::own_folder::{LOADED, MARK};

mod unhashed;
#[cfg(windows)]
mod windows;
pub(in crate::sync) use unhashed::Original;
#[cfg(windows)]
pub(in crate::sync) use windows::{open_chosen, open_local};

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
    pub libraries: u32,
    pub links: u32,
    pub disks: u32,
    pub names: u32,
    /// Pipes, sockets and devices.
    pub special: u32,
    /// Another program is still loading them.
    pub unfinished: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Walked {
    /// Sorted by path.
    pub files: Vec<Found>,
    pub left_out: LeftOut,
    /// A folder that needs fetching counts once. Its contents are unknown.
    pub(super) cloud_files: u32,
    pub(super) cloud_folders: u32,
    /// Files and folders that could not be looked at. Whatever a list says of
    /// them stays, but is not ready.
    pub unread: Vec<String>,
}

impl Walked {
    fn skip_cloud(&mut self, meta: &Metadata) {
        if meta.is_dir() {
            self.cloud_folders += 1;
        } else {
            self.cloud_files += 1;
        }
    }

    pub(super) fn cloud_warning(&self) -> Option<String> {
        Some(match (self.cloud_files, self.cloud_folders) {
            (0, 0) => return None,
            (1, 0) => "1 file is only in the cloud.".into(),
            (n, 0) => format!("{n} files are only in the cloud."),
            (0, 1) => "1 folder is only in the cloud.".into(),
            (0, n) => format!("{n} folders are only in the cloud."),
            (files, folders) => {
                let file = if files == 1 { "file" } else { "files" };
                let folder = if folders == 1 { "folder" } else { "folders" };
                format!("{files} {file} and {folders} {folder} are only in the cloud.")
            }
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum NoWalk {
    #[error("The folder cannot be opened: {0}")]
    Unreadable(#[from] Error),
    #[error("This is not a folder.")]
    NoFolder,
    #[error("This folder is only in the cloud.")]
    Cloud,
    #[error("Lalia saves files from private chats here, so this folder cannot be shared.")]
    Own,
    #[error("This folder is hidden, or inside a hidden one. Lalia never shares hidden files.")]
    Hidden,
    #[error("Lalia does not share photo libraries or apps. Choose a folder with ordinary files.")]
    Library,
    #[error("This folder has more than 20,000 files. Share a folder inside it.")]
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

/// Whether two looks saw the same folder or file.
#[cfg_attr(windows, repr(C))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::sync) struct Place {
    disk: u64,
    #[cfg(unix)]
    nr: u64,
    #[cfg(windows)]
    nr: [u8; 16],
}

#[cfg(unix)]
impl Place {
    pub(in crate::sync) fn of(meta: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            disk: meta.dev(),
            nr: meta.ino(),
        }
    }

    pub(in crate::sync) fn opened(file: &File) -> Result<Self> {
        Ok(Self::of(&file.metadata()?))
    }
}

#[cfg(any(windows, test))]
const INVALID_PARAMETER: i32 = 87;

#[cfg(any(windows, test))]
fn check_file_id(ok: i32, disk: u64, nr: [u8; 16]) -> Result<()> {
    if ok == 0 {
        return Err(Error::last_os_error());
    }
    if disk == 0 || nr == [0; 16] {
        // As with an unsupported FILE_ID_INFO query, only a chosen file
        // can fall back to comparing the two handles without an ID.
        return Err(Error::from_raw_os_error(INVALID_PARAMETER));
    }
    Ok(())
}

#[cfg(windows)]
pub(in crate::sync) const OPEN_REPARSE_POINT: u32 = 0x0020_0000;

#[cfg(windows)]
pub(in crate::sync) fn open_for_attributes(path: &Path) -> Result<File> {
    attributes(path, 0)
}

#[cfg(windows)]
fn attributes(path: &Path, flags: u32) -> Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const READ_ATTRIBUTES: u32 = 0x80;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    File::options()
        .access_mode(READ_ATTRIBUTES)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT | flags)
        .open(path)
}

/// Look at the name itself. Take attributes and identity from one look,
/// including for a directory or a junction.
fn located(path: &Path) -> Result<(Metadata, Original, bool)> {
    #[cfg(unix)]
    {
        let meta = look_at(path)?;
        let place = Place::of(&meta);
        let link = is_link(&meta);
        Ok((meta, place, link))
    }
    #[cfg(windows)]
    {
        wait_if_silent(path);
        let file = attributes(path, windows::OPEN_NO_RECALL)?;
        let (meta, id, link) = windows::inspect(path, &file)?;
        let held = Original {
            file: file.into(),
            id,
        };
        Ok((meta, held, link))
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

/// The names that are hidden on every system.
pub(super) fn is_private(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b".")
}

/// A library can be on a shared drive, whichever system reads it.
fn library(name: &OsStr) -> bool {
    const ENDINGS: [&[u8]; 5] = [
        b".app",
        b".photoslibrary",
        b".musiclibrary",
        b".tvlibrary",
        b".imovielibrary",
    ];
    let name = name.as_encoded_bytes();
    ENDINGS.iter().any(|end| {
        name.len() >= end.len() && name[name.len() - end.len()..].eq_ignore_ascii_case(end)
    })
}

/// Only directories count. An ordinary file can have the same ending.
pub(in crate::sync) fn in_library(path: &Path) -> bool {
    path.parent()
        .is_some_and(|parent| parent.iter().any(library))
}

/// Browsers and other programs give these names to what they are loading.
pub(super) fn is_unfinished(name: &OsStr) -> bool {
    const ENDINGS: [&str; 5] = ["part", "partial", "crdownload", "download", "!qB"];
    let ending = Path::new(name).extension();
    ending.is_some_and(|ending| ENDINGS.iter().any(|of| ending.eq_ignore_ascii_case(of)))
}

/// Symlinks, and on Windows everything else that leads somewhere else.
pub(in crate::sync) fn is_link(meta: &Metadata) -> bool {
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

fn cloud_only(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        needs_recall(meta.file_attributes())
    }
    #[cfg(unix)]
    {
        let _ = meta;
        false
    }
}

#[cfg(any(windows, test))]
fn needs_recall(attributes: u32) -> bool {
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x40000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x400000;
    attributes & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(any(windows, test))]
fn known_cloud_tag(tag: u32) -> bool {
    const ONEDRIVE: u32 = 0x8000_0021;
    const CLOUD: u32 = 0x9000_001a;
    // IO_REPARSE_TAG_CLOUD and CLOUD_1 through CLOUD_F only.
    tag == ONEDRIVE || tag & !0xf000 == CLOUD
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
    wait_if_silent(path);
    std::fs::symlink_metadata(path)
}

/// The size of a shared file and when it was changed. None if there is no file
/// there now.
pub(super) fn mark(path: &Path) -> Result<Option<(u64, i64)>> {
    if in_library(path) {
        return Ok(None);
    }
    match located(path) {
        Ok((meta, _, false)) if meta.is_file() && !cloud_only(&meta) => {
            Ok(Some((meta.len(), nanos(meta.modified()?))))
        }
        Ok(_) => Ok(None),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn real_path(path: &Path) -> Result<PathBuf> {
    wait_if_silent(path);
    std::fs::canonicalize(path)
}

/// Such a folder is known by itself, however it is reached and also when it
/// was moved, and no other disk is asked about it.
fn is_marked(folder: &Path, mark: &str) -> Result<bool> {
    match look_at(&folder.join(mark)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether this real path is Lalia's own or lies in what is. `own` are the
/// known paths, for a folder that has lost its mark. What came out of a shared
/// folder is not private, although it lies among what is.
pub(super) fn is_own(path: &Path, own: &[PathBuf]) -> Result<bool> {
    for folder in path.ancestors() {
        if own.iter().any(|own| own == folder) || is_marked(folder, MARK)? {
            return Ok(true);
        }
        if is_marked(folder, LOADED)? {
            return Ok(false);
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
    if root.to_str().is_none() {
        return Err(Error::new(ErrorKind::InvalidData, "invalid folder name").into());
    }
    let (meta, _held, link) = located(&root)?;
    if !meta.is_dir() || link {
        return Err(NoWalk::NoFolder);
    }
    if cloud_only(&meta) {
        return Err(NoWalk::Cloud);
    }
    if root.iter().any(library) {
        return Err(NoWalk::Library);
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
        if is_private(name) || is_marked_hidden(&meta) && !of_disks {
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
    let disk = |path| Ok::<_, Error>(located(path)?.1.place().disk);
    Ok((disk(root)? != disk(parent)?).then_some(Wide::Disk))
}

struct Folder {
    /// Empty for the shared folder itself.
    path: String,
    /// Itself and every folder around it, up to the shared one.
    way: Vec<(PathBuf, Original)>,
}

/// Everything in `root` that is shared. `progress` hears the number of files
/// so far whenever it has got further, and says whether to go on.
pub fn walk(
    root: &Path,
    own: &[PathBuf],
    progress: impl FnMut(usize) -> bool,
) -> std::result::Result<Walked, NoWalk> {
    walk_watching(root, own, None, progress)
}

/// Watch each folder before reading it. A change before then is seen by
/// this look, one after it can ask for another.
pub(super) fn walk_watching(
    root: &Path,
    own: &[PathBuf],
    watch: Option<&mut Watch>,
    progress: impl FnMut(usize) -> bool,
) -> std::result::Result<Walked, NoWalk> {
    walk_entering(root, own, watch, |_| {}, progress)
}

/// Tests can check which folders are entered before their entries are read.
fn walk_entering(
    root: &Path,
    own: &[PathBuf],
    mut watch: Option<&mut Watch>,
    mut enter: impl FnMut(&Path),
    mut progress: impl FnMut(usize) -> bool,
) -> std::result::Result<Walked, NoWalk> {
    let (meta, held, link) = located(root)?;
    if !meta.is_dir() || link {
        return Err(NoWalk::NoFolder);
    }
    if cloud_only(&meta) {
        return Err(NoWalk::Cloud);
    }
    if root.iter().any(library) {
        return Err(NoWalk::Library);
    }
    let top = held.place();
    let mut walked = Walked::default();
    let mut open = vec![Folder {
        path: String::new(),
        way: vec![(root.to_owned(), held)],
    }];
    while let Some(folder) = open.pop() {
        let mut found = Walked::default();
        let mut inside = Vec::new();
        let before = walked.files.len();
        let mut goes_on = true;
        let at = folder.way.last().map_or(root, |(path, _)| path);
        let is_marked = || {
            // What came by itself does not go on by itself.
            let is_loaded = !folder.path.is_empty() && is_marked(at, LOADED)?;
            Ok::<_, Error>(is_loaded || is_marked(at, MARK)?)
        };
        if let Some(watch) = &mut watch {
            watch.enter(at, folder.path.is_empty());
        }
        let read = if is_marked().unwrap_or_default() {
            Ok(true)
        } else {
            if let Some(watch) = &watch {
                watch.contents(at, true);
            }
            enter(at);
            look_into(&folder, own, top, &mut found, &mut inside, |files| {
                goes_on = progress(before + files);
                goes_on
            })
            // Lalia marks a folder before it saves there, so ask again last.
            .and_then(|()| is_marked())
        };
        if !goes_on {
            return Err(NoWalk::Cancelled);
        }
        // Somebody can have put a link in the place of a folder just before
        // it was read. Then this came from somewhere else.
        let read = read.and_then(|marked| same_way(&folder.way).map(|()| marked));
        match read {
            Ok(true) if folder.path.is_empty() => return Err(NoWalk::Own),
            Ok(true) => {
                if let Some(watch) = &watch {
                    watch.contents(at, false);
                }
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
        walked.cloud_files += found.cloud_files;
        walked.cloud_folders += found.cloud_folders;
        if walked.files.len() > MAX_FOLDER_FILES {
            return Err(NoWalk::TooMany);
        }
        open.append(&mut inside);
    }
    walked.files.sort_unstable();
    walked.unread.sort_unstable();
    Ok(walked)
}

fn same_way(way: &[(PathBuf, Original)]) -> Result<()> {
    for (path, held) in way {
        let (meta, now, link) = located(path)?;
        if !meta.is_dir()
            || link
            || cloud_only(&meta)
            || now.place() != held.place()
            || cfg!(windows) && path.file_name().is_some() && is_marked_hidden(&meta)
        {
            return Err(Error::other("the folder was exchanged"));
        }
        #[cfg(windows)]
        windows::check_folder(path, held, &held.file)?;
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
    #[cfg(windows)]
    let _held = windows::hold_for_listing(&folder.way)?;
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
            found.left_out.own += 1;
            continue;
        }
        let path = name.to_str().map(|name| match folder.path.as_str() {
            "" => name.to_owned(),
            above => format!("{above}/{name}"),
        });
        #[cfg(windows)]
        {
            if path.is_none() {
                found.left_out.names += 1;
                continue;
            }
            // RECALL_ON_OPEN may only be reported by directory enumeration.
            let listed = entry.metadata()?;
            if cloud_only(&listed) {
                found.skip_cloud(&listed);
                continue;
            }
        }
        // What the folder itself says of a file can be old on Windows.
        let (meta, place, link) = match located(&full) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            #[cfg(windows)]
            Err(e) if e.kind() == ErrorKind::InvalidData => return Err(e),
            Err(_) => {
                found.unread.extend(path.filter(|p| is_shareable_path(p)));
                continue;
            }
        };
        if meta.is_dir() && !link && library(&name) {
            found.left_out.libraries += 1;
        } else if is_private(&name) || is_marked_hidden(&meta) {
            found.left_out.hidden += 1;
        } else if is_unfinished(&name) {
            found.left_out.unfinished += 1;
        } else if link {
            found.left_out.links += 1;
        } else if cloud_only(&meta) {
            found.skip_cloud(&meta);
        } else if !meta.is_dir() && !meta.is_file() {
            found.left_out.special += 1;
        } else if place.place().disk != top.disk {
            found.left_out.disks += 1;
        } else if let Some(path) = path.filter(|p| is_shareable_path(p)) {
            if meta.is_dir() {
                let mut way = folder.way.clone();
                way.push((full, place));
                inside.push(Folder { path, way });
            } else {
                #[cfg(windows)]
                if place.check_name(&full).is_err() {
                    found.unread.push(path);
                    continue;
                }
                found.files.push(Found {
                    path,
                    size: meta.len(),
                    time: nanos(meta.modified()?),
                });
            }
        } else {
            found.left_out.names += 1;
        }
    }
    Ok(())
}

impl LeftOut {
    fn add(&mut self, more: Self) {
        self.own += more.own;
        self.hidden += more.hidden;
        self.libraries += more.libraries;
        self.links += more.links;
        self.disks += more.disks;
        self.names += more.names;
        self.special += more.special;
        self.unfinished += more.unfinished;
    }
}

#[test]
fn only_library_folders_and_their_contents_are_left_out() {
    let place = tempfile::tempdir().unwrap();
    let at = place.path().canonicalize().unwrap();
    let shared = at.join("shared");
    let inside = shared.join("project.logicx");
    std::fs::create_dir_all(&inside).unwrap();
    for name in [
        "a.ApP",
        "b.PHOTOSLIBRARY",
        "c.musicLibrary",
        "d.tvLibrary",
        "e.iMovieLibrary",
    ] {
        let library = inside.join(name);
        let child = library.join("private");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(child.join("secret"), b"secret").unwrap();
        for chosen in [&library, &child] {
            assert!(matches!(root(chosen, &[]), Err(NoWalk::Library)));
            assert!(matches!(walk(chosen, &[], |_| true), Err(NoWalk::Library)));
        }
        std::fs::write(shared.join(name), b"public").unwrap();
    }
    std::fs::create_dir(inside.join("work.fcpbundle")).unwrap();
    std::fs::write(inside.join("work.fcpbundle/clip"), b"project").unwrap();
    let mut entered = Vec::new();
    let enter = |path: &Path| entered.push(path.to_owned());
    let result = walk_entering(&shared, &[], None, enter, |_| true).unwrap();
    assert_eq!(
        entered,
        [shared, inside.clone(), inside.join("work.fcpbundle")]
    );
    assert_eq!(result.files.len(), 6);
    assert_eq!(result.left_out.libraries, 5);
    assert!(result.unread.is_empty());
}

#[cfg(test)]
#[path = "walk_tests.rs"]
mod walk_tests;
#[cfg(test)]
#[path = "walk_windows_tests.rs"]
mod walk_windows_tests;
