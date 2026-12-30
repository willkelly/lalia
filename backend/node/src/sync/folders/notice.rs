//! What makes Lalia look through an own folder by itself, and when a file in
//! it counts as finished being written (`doc/design/folders.md` 11.1).
//!
//! A notice of the system is never believed, it only starts a look a minute
//! later. What a look finds new is asked for its size and time once more after
//! another minute, and is read if both are the same then.
use lalia_core::OwnShare;
use notify::event::{AccessKind, AccessMode};
use notify::{ErrorKind, Event, EventKind, RecursiveMode, Watcher};

use super::*;

/// From a notice to the look, between checks of a file, or to retry a full disk.
pub(super) const MINUTE_MS: u64 = 60_000;

/// The size of a file, and when it was changed.
pub(super) type Mark = (u64, i64);

/// A file that is new or different, until it is read.
pub(super) struct Noted {
    pub mark: Mark,
    pub due: u64,
    /// It was the same a minute later, so it is read in its turn.
    same: bool,
    /// It was different again. So nobody can say when it is finished.
    changes: bool,
    /// Reading it has failed.
    failed: bool,
    /// What the others are told of it until it is read.
    known: Option<Known>,
}

/// They know it with a content.
#[derive(Clone, Copy)]
struct Known {
    size: u64,
    /// That content, if size and time are still the same. Then the file is only
    /// read again because it was away for a while, and nothing is news yet.
    hash: Option<BlobHash>,
}

impl Noted {
    fn new(mark: Mark, now: u64) -> Self {
        Self {
            mark,
            due: now + MINUTE_MS,
            same: false,
            changes: false,
            failed: false,
            known: None,
        }
    }

    fn is_written(&self) -> bool {
        self.changes && !self.same
    }

    fn changed(&mut self, mark: Mark, now: u64) {
        let known = self.known.map(|known| Known {
            hash: None,
            ..known
        });
        *self = Self {
            changes: true,
            known,
            ..Self::new(mark, now)
        };
    }
}

pub(super) type AllNoted = BTreeMap<String, Noted>;

/// What a look has left to be read. `before` is what the table said.
pub(super) fn note(noted: &mut AllNoted, before: &[SharedFile], unread: &[SharedFile], now: u64) {
    let mut old = std::mem::take(noted);
    let known: BTreeMap<_, _> = before
        .iter()
        .filter(|file| file.hash.is_some())
        .map(|file| (&file.path, file))
        .collect();
    for file in unread {
        let mark = (file.size, file.time);
        let mut now_noted = match old.remove(&file.path) {
            Some(mut noted) => {
                if noted.mark != mark {
                    noted.changed(mark, now);
                }
                noted
            }
            None => Noted::new(mark, now),
        };
        now_noted.known = now_noted.known.or(known.get(&file.path).map(|known| Known {
            size: known.size,
            hash: known.hash.filter(|_| (known.size, known.time) == mark),
        }));
        noted.insert(file.path.clone(), now_noted);
    }
}

/// What the others are told of the files that are here. One that is still
/// being written is no news to them.
pub(super) fn told(files: Vec<SharedFile>, noted: &AllNoted) -> Vec<SharedFile> {
    let told = files
        .into_iter()
        .filter_map(|file| match noted.get(&file.path) {
            Some(Noted {
                known: Some(known), ..
            }) => Some(SharedFile {
                size: known.size,
                hash: known.hash,
                ..file
            }),
            Some(noted) if noted.is_written() => None,
            _ => Some(file),
        });
    told.collect()
}

/// How the system tells of changes in one shared folder. It ends when this is
/// dropped.
pub(super) struct Watch {
    watcher: Box<dyn Watcher + Send>,
    /// This walk's decisions, shared with the callback. It must never ask a
    /// disk, which could be gone.
    folders: Arc<Mutex<BTreeMap<PathBuf, Scope>>>,
    /// Some folder is not watched, so what changes there is not told.
    failed: bool,
}

#[derive(Clone, Copy)]
enum Scope {
    /// A mark may be removed. Nothing saved here is news.
    Mark,
    Contents,
}

/// `None` when something may be lost.
fn watcher(hears: impl Fn(Option<&Event>) + Send + 'static) -> notify::Result<impl Watcher + Send> {
    let config = notify::Config::default().with_follow_symlinks(false);
    let hears = move |event: notify::Result<Event>| hears(event.as_ref().ok());
    notify::RecommendedWatcher::new(hears, config)
}

impl Watch {
    /// Watch even before asking for the mark, lest its removal go unheard.
    pub(super) fn enter(&mut self, folder: &Path, is_root: bool) {
        locked(&self.folders).insert(folder.to_owned(), Scope::Mark);
        // Linux needs one watch per folder, including one for a mark found
        // only on disk. The others watch all of it at once.
        let mode = if cfg!(target_os = "linux") {
            RecursiveMode::NonRecursive
        } else if is_root {
            RecursiveMode::Recursive
        } else {
            return;
        };
        if let Err(error) = self.watcher.watch(folder, mode) {
            // Then the look cannot read it either.
            use std::io::ErrorKind::{NotFound, PermissionDenied};
            let is_unreadable = matches!(&error.kind, ErrorKind::PathNotFound)
                || matches!(&error.kind, ErrorKind::Io(error)
                    if matches!(error.kind(), PermissionDenied | NotFound));
            if !is_unreadable && !std::mem::replace(&mut self.failed, true) {
                tracing::info!("a shared folder is not watched: {error}");
            }
        }
    }

    pub(super) fn contents(&self, folder: &Path, shared: bool) {
        let mut folders = locked(&self.folders);
        let scope = folders.get_mut(folder).expect("the folder was entered");
        *scope = if shared { Scope::Contents } else { Scope::Mark };
    }

    /// None if the system does not tell of everything that changes there.
    pub(super) fn complete(self) -> Option<Self> {
        (!self.failed).then_some(self)
    }
}

/// The changed files, from the shared folder down. Empty if it is not known
/// which. None if it is about nothing that is shared.
fn news(
    event: &Event,
    root: &Path,
    own: &[PathBuf],
    folders: &BTreeMap<PathBuf, Scope>,
) -> Option<Vec<String>> {
    if event.need_rescan() || event.paths.is_empty() {
        return Some(Vec::new());
    }
    // Lalia opens and reads the files itself.
    if let EventKind::Access(kind) = event.kind
        && kind != AccessKind::Close(AccessMode::Write)
    {
        return None;
    }
    let shared = event.paths.iter().filter_map(|path| {
        let below = path.strip_prefix(root).ok()?;
        if below.as_os_str().is_empty() {
            return Some(String::new());
        }
        // A recursive watch tells of descendants too. Only the immediate
        // children of folders the walk reads count. A new or replaced
        // folder is itself such a child; the next look finds its files.
        let parent = path.parent()?;
        let scope = folders.get(parent)?;
        let name = path.file_name()?;
        let loaded = parent != root && name == own_folder::LOADED;
        let below = if name == own_folder::MARK || loaded {
            // Changing the mark changes the folder itself.
            below.parent()?
        } else if matches!(scope, Scope::Mark)
            || walk::is_private(name)
            || walk::is_unfinished(name)
            || own.contains(path)
        {
            return None;
        } else {
            below
        };
        let parts = below.iter().map(|name| name.to_string_lossy());
        Some(parts.collect::<Vec<_>>().join("/"))
    });
    Some(shared.collect::<Vec<_>>()).filter(|paths| !paths.is_empty())
}

/// Whether the drive belongs to another computer, or may: a program gives it.
/// What others change there is not told here.
fn may_be_remote(root: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        // NFS, the three of SMB, Ceph, AFS and 9P, from linux/magic.h. The
        // last is FUSE, for the drives that a program gives, such as sshfs.
        // It does not say which program.
        const REMOTE: [u32; 8] = [
            0x6969,
            0xff53_4d42,
            0xfe53_4d42,
            0x517b,
            0x00c3_6400,
            0x5346_414f,
            0x0102_1997,
            0x6573_5546,
        ];
        // The number has another type on each kind of computer.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        rustix::fs::statfs(root).is_ok_and(|disk| REMOTE.contains(&(disk.f_type as u32)))
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        windows_remote(root, |drive| {
            // SAFETY: drive is a terminated wide drive root for the whole call.
            unsafe { GetDriveTypeW(drive.as_ptr()) }
        })
    }
    #[cfg(target_os = "macos")]
    {
        !local_volume(rustix::fs::statfs(root).ok().map(|disk| disk.f_flags))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = root;
        false
    }
}

#[cfg(windows)]
fn windows_remote(root: &Path, drive_type: impl FnOnce([u16; 4]) -> u32) -> bool {
    use std::path::{Component, Prefix};
    // UNC paths (including verbatim UNC) need no call to the server.
    let Some(Component::Prefix(prefix)) = root.components().next() else {
        return true;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return true;
    };
    let drive = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // Only removable, fixed, CD-ROM and RAM drives are known to be local.
    !matches!(drive_type(drive), 2 | 3 | 5 | 6)
}

#[cfg(target_os = "macos")]
fn local_volume(flags: Option<u32>) -> bool {
    // Darwin sys/mount.h. An unknown volume may miss changes too.
    const MNT_LOCAL: u32 = 0x1000;
    flags.is_some_and(|flags| flags & MNT_LOCAL != 0)
}

impl Own {
    pub(super) fn notice(&mut self, now: u64) {
        self.notice.get_or_insert(now + MINUTE_MS);
    }

    /// Files that are not known to be written still, and are not read yet.
    pub(super) fn waiting(&self) -> usize {
        self.noted
            .values()
            .filter(|file| !file.is_written())
            .count()
    }

    /// What is new and may be finished in a minute goes into the same list, and
    /// a file that is gone goes into none.
    pub(super) fn may_tell(&self) -> bool {
        self.waiting() == 0 && !self.is_old
    }

    pub(super) fn written(&self) -> Vec<String> {
        let written = self.noted.iter().filter(|(_, file)| file.is_written());
        written.map(|(path, _)| path.clone()).collect()
    }

    fn asks(&self) -> Option<u64> {
        let waits = self.noted.values().filter(|file| !file.same);
        waits.map(|file| file.due).min()
    }

    /// The noted files that are to be asked again, and when the next one is.
    pub(super) fn asked_by(&self, now: u64) -> (impl Iterator<Item = &String>, Option<u64>) {
        let waits = || self.noted.iter().filter(|(_, file)| !file.same);
        let next = waits().map(|(_, file)| file.due).filter(|due| *due > now);
        let due = waits().filter(move |(_, file)| file.due <= now);
        (due.map(|(path, _)| path), next.min())
    }

    /// Asking or reading has failed for a reason of its own.
    pub(super) fn ask_later(&mut self, now: u64) {
        for file in self.noted.values_mut() {
            (file.same, file.due) = (false, file.due.max(now + MINUTE_MS));
        }
    }

    pub(super) fn has_to_ask(&self, now: u64) -> bool {
        self.asks().is_some_and(|due| due <= now)
    }

    /// When something is to be done for it, unless that goes on already.
    pub(super) fn due(&self) -> Option<u64> {
        let look = self.notice.filter(|_| !self.runs);
        let list = self.list_at.filter(|_| self.may_tell());
        let read = self.asks().into_iter().chain(list).min();
        let read = read.filter(|_| !self.reads);
        look.into_iter().chain(read).min()
    }
}

impl Folders {
    /// The system tells of a change in a shared folder.
    pub(super) fn hear(&self, key: &ShareKey, paths: &[String], now: u64) {
        let mut view = self.view();
        let Some(own) = view.own.get_mut(key) else {
            return;
        };
        // It is asked anyway. One that was the same is not asked again, and may
        // be read already, so only a look finds what was changed since.
        let is_asked = |path: &String| own.noted.get(path).is_some_and(|file| !file.same);
        if !paths.is_empty() && paths.iter().all(is_asked) {
            return;
        }
        own.notice(now);
        drop(view);
        self.wake.notify_one();
    }

    /// Watch a folder that is looked through now, and say whether the system
    /// tells of every change in it.
    pub(super) fn watch(
        self: &Arc<Self>,
        key: &ShareKey,
        root: &Path,
        own: &[PathBuf],
        clock: Arc<dyn crate::link_timer::LinkClock>,
    ) -> Option<Watch> {
        let (folders, key) = (Arc::downgrade(self), key.clone());
        let (root, own) = (root.to_owned(), own.to_vec());
        let watching = Arc::new(Mutex::new(BTreeMap::new()));
        let watched = watching.clone();
        let hears = move |event: Option<&Event>| {
            let paths = event.map_or(Some(Vec::new()), |event| {
                news(event, &root, &own, &locked(&watched))
            });
            if let (Some(paths), Some(folders)) = (paths, folders.upgrade()) {
                folders.hear(&key, &paths, clock.now());
                folders.has_heard(&paths);
            }
        };
        match watcher(hears).and_then(|watcher| self.limited(watcher)) {
            Ok(watcher) => Some(Watch {
                watcher,
                folders: watching,
                failed: false,
            }),
            Err(error) => {
                tracing::info!("a shared folder is not watched: {error}");
                None
            }
        }
    }

    /// It may wait for a notice that is on its way into the view, so the view
    /// is free when it is dropped.
    pub(super) fn end_watch(&self, key: &ShareKey) {
        let mut view = self.view();
        let old = view.own.get_mut(key).and_then(|own| own.watch.take());
        drop(view);
        drop(old);
    }

    pub(super) fn keep_watch(&self, key: &ShareKey, root: &Path, watch: Option<Watch>) {
        let watch = watch.and_then(Watch::complete);
        let is_told = watch.is_some() && !may_be_remote(root);
        // One that nobody shares any more ends here.
        if let Some(own) = self.view().own.get_mut(key) {
            own.watch = watch;
            own.is_told = is_told;
        }
    }

    pub(in crate::sync) fn due(&self) -> Option<u64> {
        self.view().own.values().filter_map(Own::due).min()
    }
}

impl Node {
    /// One timer for all shared folders, for whatever is due first.
    pub(in crate::sync) fn start_folder_timer(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let clock = self.driver.clock.clone();
        let folders = self.folders.clone();
        self.tasks.spawn(async move {
            loop {
                let now = clock.now();
                let Some(node) = weak.upgrade() else { return };
                let due: Vec<_> = {
                    let mut view = folders.view();
                    let due = view.own.iter_mut();
                    let due = due.filter(|(_, own)| own.due().is_some_and(|due| due <= now));
                    due.map(|(key, own)| {
                        let looks = !own.runs && own.notice.is_some_and(|due| due <= now);
                        (key.clone(), looks)
                    })
                    .collect()
                };
                for (key, looks) in due {
                    if looks {
                        node.begin(key, false);
                    } else {
                        node.read(&key);
                    }
                }
                drop(node);
                let next = async {
                    match folders.due() {
                        Some(at) => clock.until(at).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    () = folders.wake.notified() => {}
                    () = next => {}
                }
            }
        });
    }

    /// Ask the noted files that are due for their size and time once more, and
    /// say which ones are to be read, the small ones first.
    pub(super) async fn finished_files(
        &self,
        key: &ShareKey,
        share: &OwnShare,
    ) -> Result<Vec<SharedFile>> {
        let now = self.driver.clock.now();
        let due: Vec<_> = {
            let view = self.folders.view();
            let noted = view.own.get(key).map(|own| own.noted.iter());
            let due = noted.into_iter().flatten();
            due.filter(|(_, file)| !file.same && file.due <= now)
                .map(|(path, file)| (path.clone(), file.mark, share.place(path)))
                .collect()
        };
        let answers = if due.is_empty() {
            Vec::new()
        } else {
            let asked = apart(move || {
                due.into_iter()
                    .map(|(path, mark, at)| (path, mark, walk::mark(&at)))
                    .collect::<Vec<_>>()
            });
            asked.await?
        };
        let mut files: Vec<_> = {
            let mut view = self.folders.view();
            let Some(own) = view.own.get_mut(key) else {
                return Ok(Vec::new());
            };
            let now = self.driver.clock.now();
            for (path, asked, answer) in answers {
                let Some(file) = own.noted.get_mut(&path) else {
                    continue;
                };
                // A look during the question may have noted the very size
                // and time we got back. Its own minute must pass first.
                if file.mark != asked || file.due > now {
                    continue;
                }
                match answer {
                    Ok(Some(mark)) if mark != file.mark => file.changed(mark, now),
                    // It cannot be read, although it is finished.
                    Ok(Some(_)) if file.failed => {
                        own.noted.remove(&path);
                        own.unreadable.insert(path);
                        self.folders.waits.send_modify(|n| *n = n.wrapping_add(1));
                    }
                    Ok(Some(_)) => file.same = true,
                    Ok(None) => {
                        own.noted.remove(&path);
                        own.left = own.left.saturating_sub(1);
                        own.is_old = true;
                        own.notice(now);
                    }
                    Err(error) => {
                        tracing::info!("a shared file does not answer: {error}");
                        own.noted.remove(&path);
                    }
                }
            }
            let same = own.noted.iter().filter(|(_, file)| file.same);
            same.map(|(path, file)| SharedFile {
                path: path.clone(),
                size: file.mark.0,
                time: file.mark.1,
                hash: None,
            })
            .collect()
        };
        files.sort_by_key(|file| (view::kind_of(&file.path) == view::Kind::Other, file.size));
        if !files.is_empty() {
            let (share, marks) = (key.1.clone(), files.clone());
            self.save_input(move |s| s.store.mark_files(&share, &marks))
                .await?;
        }
        Ok(files)
    }

    /// Reading this file has ended.
    pub(super) fn was_read(&self, key: &ShareKey, file: &SharedFile, is_read: bool) {
        let mut view = self.folders.view();
        let Some(own) = view.own.get_mut(key) else {
            return;
        };
        let mark = (file.size, file.time);
        // A look can have found it different meanwhile.
        if let Some(noted) = own.noted.get_mut(&file.path).filter(|f| f.mark == mark) {
            if is_read {
                own.noted.remove(&file.path);
            } else {
                (noted.same, noted.failed, noted.due) = (false, true, 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::input_tests;
    use std::task::{Context, Waker};

    #[cfg(windows)]
    #[test]
    fn only_local_drives_can_rely_on_notices() {
        for path in [r"\\host\share\films", r"\\?\UNC\host\share\films"] {
            assert!(windows_remote(Path::new(path), |_| unreachable!()));
        }
        for path in [r"Z:\films", r"\\?\Z:\films"] {
            for kind in 0..=7 {
                let remote = windows_remote(Path::new(path), |drive| {
                    assert_eq!(String::from_utf16(&drive).unwrap(), "Z:\\\0");
                    kind
                });
                assert_eq!(remote, matches!(kind, 0 | 1 | 4 | 7), "{path} {kind}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_a_known_local_disk_can_rely_on_notices() {
        assert!(local_volume(Some(0x1001)));
        assert!(!local_volume(Some(0x0001)));
        assert!(!local_volume(None));
        let dir = tempfile::tempdir().unwrap();
        assert!(may_be_remote(&dir.path().join("missing")));
    }

    /// Give even a non-recursive system the notices of a recursive one.
    #[test]
    fn a_folder_is_heard_during_the_walk_until_the_walk_finds_a_mark() {
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let inside = root.join("inside");
        fs::create_dir(&inside).unwrap();
        for name in ["a", "b"] {
            fs::write(inside.join(name), "").unwrap();
        }
        let mut watch = Watch {
            watcher: Box::new(watcher(|_| {}).unwrap()),
            folders: Default::default(),
            failed: false,
        };
        let folders = watch.folders.clone();
        let heard = |event: &Event| news(event, &root, &[], &locked(&folders));
        let event = Event::new(EventKind::Any).add_path(inside.join("a"));
        let mut marked = false;
        let walked = walk::walk_watching(&root, &[], Some(&mut watch), |files| {
            if files == 1 && !marked {
                assert_eq!(heard(&event).unwrap(), ["inside/a"]);
                fs::write(inside.join(own_folder::LOADED), "").unwrap();
                marked = true;
            }
            true
        })
        .unwrap();
        assert!(marked);
        assert_eq!(walked.left_out.own, 1);
        assert_eq!(heard(&event), None);
        let moved = event.add_path(root.join("outside"));
        assert_eq!(heard(&moved).unwrap(), ["outside"]);
    }

    #[tokio::test]
    async fn a_new_look_gets_its_own_minute() {
        let dir = tempfile::tempdir().unwrap();
        let node = input_tests::open(&dir.path().join("store.db")).await;
        let share = OwnShare {
            chat: AudienceId::from_bytes([1; 32]),
            share: b"share".to_vec(),
            root: text(dir.path()).unwrap().into(),
            looked_ms: 0,
        };
        let key = (share.chat, share.share.clone());
        let files = ["same", "size", "time"].map(|path| {
            let at = share.place(path);
            std::fs::write(&at, b"second").unwrap();
            let (size, time) = walk::mark(&at).unwrap().unwrap();
            SharedFile {
                path: path.into(),
                size,
                time,
                hash: None,
            }
        });
        let mut first = files.clone();
        first[1].size -= 1;
        first[2].time -= 1;
        {
            let mut view = node.folders.view();
            let own = view.own.entry(key.clone()).or_default();
            own.reads = true;
            note(&mut own.noted, &[], &first, 0);
        }
        node.end_folder_minute();
        // The disk answers the first question with exactly what the second
        // look found. Only the unchanged file has stood still for a minute.
        let held = observe::silence::drive(dir.path().to_owned());
        let mut ask = std::pin::pin!(node.finished_files(&key, &share));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(ask.as_mut().poll(&mut cx).is_pending());
        held.is_asked();
        {
            let mut view = node.folders.view();
            let own = view.own.get_mut(&key).unwrap();
            note(&mut own.noted, &[], &files, node.driver.clock.now());
        }
        drop(held);
        assert_eq!(ask.await.unwrap(), files[..1]);
        assert_eq!(node.folders.view().own[&key].written(), ["size", "time"]);
        node.was_read(&key, &files[0], true);
        node.end_folder_minute();
        let ready = node.finished_files(&key, &share).await.unwrap();
        assert_eq!(ready, files[1..]);
        node.shutdown().await.unwrap();
    }
}
