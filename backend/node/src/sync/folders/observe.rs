//! What tests ask the shared folders and what they hold up for them. Everywhere
//! else the code asks without knowing: in the app nothing is held or counted.
use notify::Watcher;

use super::*;

#[cfg(not(feature = "test-support"))]
#[derive(Default)]
pub(in crate::sync) struct Probe;

#[cfg(not(feature = "test-support"))]
impl Folders {
    pub(super) fn identity(&self, root: &Path) -> Option<Vec<u8>> {
        volume::identity(root)
    }

    pub(super) fn wait_if_held(&self) {
        let Probe = self.probe;
    }

    pub(super) fn has_heard(&self, _: &[String]) {}

    pub(super) async fn has_read_shares(&self) {}

    pub(super) async fn read_finished(&self, _: &str) {}

    pub(super) fn has_read(&self, _: u64, _: u64) {}

    pub(super) fn has_noted_unsent(&self) {}

    pub(super) fn has_followed(&self) {}

    pub(super) fn has_answered(&self, _: u64, _: u64) {}

    pub(super) fn limited(
        &self,
        watcher: impl Watcher + Send + 'static,
    ) -> notify::Result<Box<dyn Watcher + Send>> {
        let Probe = self.probe;
        Ok(Box::new(watcher))
    }
}

/// Before a disk is asked for this path.
#[cfg(not(feature = "test-support"))]
pub(super) fn wait_if_silent(_: &Path) {}

#[cfg(feature = "test-support")]
#[path = "view_trial.rs"]
mod view_trial;
#[cfg(feature = "test-support")]
pub use view_trial::try_view;

#[cfg(feature = "test-support")]
pub(in crate::sync) use drawn::Probe;
#[cfg(feature = "test-support")]
pub use drawn::Watches;
#[cfg(feature = "test-support")]
pub(super) use silence::wait as wait_if_silent;

/// Drives that do not answer, for everything that a walk asks them.
#[cfg(feature = "test-support")]
pub mod silence {
    use std::path::{Path, PathBuf};
    use std::sync::{Condvar, Mutex, PoisonError};

    /// And whether somebody waits for it.
    static DRIVES: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());
    static CHANGED: Condvar = Condvar::new();

    /// The drive answers again when this is dropped.
    pub struct Silent(PathBuf);

    /// Nothing at `drive` or below it answers.
    pub fn drive(drive: PathBuf) -> Silent {
        let mut drives = DRIVES.lock().unwrap_or_else(PoisonError::into_inner);
        drives.push((drive.clone(), false));
        Silent(drive)
    }

    impl Silent {
        /// Blocks until somebody waits for this drive.
        pub fn is_asked(&self) {
            let mut drives = DRIVES.lock().unwrap_or_else(PoisonError::into_inner);
            while !drives
                .iter()
                .any(|(drive, asked)| *asked && *drive == self.0)
            {
                drives = CHANGED.wait(drives).unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    impl Drop for Silent {
        fn drop(&mut self) {
            let mut drives = DRIVES.lock().unwrap_or_else(PoisonError::into_inner);
            drives.retain(|(drive, _)| *drive != self.0);
            CHANGED.notify_all();
        }
    }

    pub(in crate::sync) fn wait(path: &Path) {
        let mut drives = DRIVES.lock().unwrap_or_else(PoisonError::into_inner);
        while let Some((_, asked)) = drives.iter_mut().find(|(d, _)| path.starts_with(d)) {
            if !std::mem::replace(asked, true) {
                CHANGED.notify_all();
            }
            drives = CHANGED.wait(drives).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(feature = "test-support")]
mod drawn {
    use notify::{ErrorKind, RecursiveMode};
    use tokio::sync::oneshot;

    use super::*;

    /// A computer that lets Lalia watch only a few folders, or none.
    #[derive(Clone, Copy, Debug)]
    pub enum Watches {
        /// It has no watcher to give.
        None,
        Only(usize),
    }

    type Finished = (String, oneshot::Sender<()>);

    #[derive(Default)]
    pub struct Probe {
        /// An invented disk at this root. None means the system has no ID.
        volumes: Mutex<BTreeMap<PathBuf, Option<Vec<u8>>>>,
        /// The system has told of these.
        pub(in crate::sync) heard: watch::Sender<BTreeSet<String>>,
        pub(in crate::sync) watches: Mutex<Option<Watches>>,
        hold: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        /// A look waits for that.
        pub(in crate::sync) held: watch::Sender<bool>,
        hold_lists: Mutex<Option<oneshot::Receiver<()>>>,
        /// After hashing a file, before deciding whether to save the batch.
        read_finished: Mutex<Option<oneshot::Sender<Finished>>>,
        /// A reading of the lists waits for that.
        pub(in crate::sync) lists_held: watch::Sender<bool>,
        /// A list goes out, or has gone out.
        pub(in crate::sync) unsent: watch::Sender<()>,
        /// What is wanted follows one more list.
        followed: watch::Sender<()>,
        /// The lists are read as the chats and files were at these revisions,
        /// or newer.
        pub(in crate::sync) read: watch::Sender<Option<(u64, u64)>>,
        passes: std::sync::atomic::AtomicUsize,
        /// The views were answered after this question and this change of a
        /// file.
        pub(in crate::sync) answered: watch::Sender<(u64, u64)>,
    }

    struct Limited<W> {
        watcher: W,
        left: usize,
    }

    impl<W: Watcher> Watcher for Limited<W> {
        fn new<F: notify::EventHandler>(_: F, _: notify::Config) -> notify::Result<Self> {
            Err(notify::Error::generic("it is made around another one"))
        }

        fn watch(&mut self, folder: &Path, mode: RecursiveMode) -> notify::Result<()> {
            let left = self.left.checked_sub(1);
            self.left = left.ok_or_else(|| notify::Error::new(ErrorKind::MaxFilesWatch))?;
            self.watcher.watch(folder, mode)
        }

        fn unwatch(&mut self, folder: &Path) -> notify::Result<()> {
            self.watcher.unwatch(folder)
        }

        fn kind() -> notify::WatcherKind {
            W::kind()
        }
    }

    /// What the folders ask.
    impl Folders {
        pub fn identity(&self, root: &Path) -> Option<Vec<u8>> {
            let invented = locked(&self.probe.volumes).get(root).cloned();
            invented.unwrap_or_else(|| volume::identity(root))
        }

        /// As a drive that is gone does it.
        pub fn wait_if_held(&self) {
            let Some(hold) = locked(&self.probe.hold).take() else {
                return;
            };
            self.probe.held.send_replace(true);
            hold.recv().ok();
            self.probe.held.send_replace(false);
        }

        /// Whoever waits for a notice looks when it has done its work.
        pub fn has_heard(&self, paths: &[String]) {
            let add = |heard: &mut BTreeSet<String>| heard.extend(paths.iter().cloned());
            self.probe.heard.send_modify(add);
        }

        /// The rest of the reading works with what was saved until here.
        pub async fn has_read_shares(&self) {
            let Some(hold) = locked(&self.probe.hold_lists).take() else {
                return;
            };
            self.probe.lists_held.send_replace(true);
            hold.await.ok();
            self.probe.lists_held.send_replace(false);
        }

        pub async fn read_finished(&self, path: &str) {
            let Some(tell) = locked(&self.probe.read_finished).take() else {
                return;
            };
            let (resume, hold) = oneshot::channel();
            if tell.send((path.to_owned(), resume)).is_ok() {
                hold.await.ok();
            }
        }

        pub fn has_noted_unsent(&self) {
            self.probe.unsent.send_replace(());
        }

        pub fn has_followed(&self) {
            self.probe.followed.send_replace(());
        }

        pub fn has_read(&self, state: u64, files: u64) {
            self.probe.passes.fetch_add(1, Ordering::Relaxed);
            self.probe.read.send_replace(Some((state, files)));
        }

        pub fn has_answered(&self, ask: u64, files: u64) {
            self.probe.answered.send_replace((ask, files));
        }

        pub fn limited(
            &self,
            watcher: impl Watcher + Send + 'static,
        ) -> notify::Result<Box<dyn Watcher + Send>> {
            match *locked(&self.probe.watches) {
                None => Ok(Box::new(watcher)),
                Some(Watches::None) => Err(notify::Error::generic("no watcher is left")),
                Some(Watches::Only(left)) => Ok(Box::new(Limited { watcher, left })),
            }
        }
    }

    /// What the tests ask.
    impl Folders {
        pub(in crate::sync) fn hold_next_look(&self) -> std::sync::mpsc::Sender<()> {
            let (answers, hold) = std::sync::mpsc::channel();
            *locked(&self.probe.hold) = Some(hold);
            answers
        }

        pub(in crate::sync) fn is_looking(&self, now: u64) -> bool {
            let is_due = |own: &Own| own.due().is_some_and(|due| due <= now);
            let view = self.view();
            view.own
                .values()
                .any(|own| own.runs || own.reads || is_due(own))
        }

        /// A list waits to go out into a chat that may be written.
        pub(in crate::sync) fn owes_list(&self, writes: impl Fn(AudienceId) -> bool) -> bool {
            let view = self.view();
            let mut own = view.own.iter();
            own.any(|((chat, _), own)| own.unsent && writes(*chat))
        }

        pub(in crate::sync) fn is_noticed(&self) -> bool {
            self.view().own.values().any(|own| own.notice.is_some())
        }

        /// As if a minute were over since the noted files were asked.
        pub(in crate::sync) fn end_minute(&self) {
            for own in self.view().own.values_mut() {
                own.noted.values_mut().for_each(|file| file.due = 0);
            }
            self.wake.notify_one();
        }
    }

    impl Node {
        /// The next completed read waits for the test to let it return.
        pub fn hold_finished_read(&self) -> oneshot::Receiver<(String, oneshot::Sender<()>)> {
            let (tell, finished) = oneshot::channel();
            *locked(&self.folders.probe.read_finished) = Some(tell);
            finished
        }

        pub fn set_folder_volume(&self, root: &Path, volume: Option<&[u8]>) {
            let mut volumes = locked(&self.folders.probe.volumes);
            volumes.insert(root.to_owned(), volume.map(<[u8]>::to_vec));
        }

        /// While this is held, a click on a file or on Follow waits before it is
        /// saved, as on a slow disk.
        pub async fn hold_clicks(&self) -> impl Sized + '_ {
            self.folders.making.lock().await
        }

        /// The lists are read once more, and that reading goes on only when
        /// something is sent. While one waits already, it is the next one.
        pub async fn hold_lists(&self) -> oneshot::Sender<()> {
            let (goes_on, hold) = oneshot::channel();
            let mut held = self.folders.probe.lists_held.subscribe();
            // One that no reading has met yet comes first.
            while locked(&self.folders.probe.hold_lists).is_some() {
                held.changed().await.expect("the node is open");
            }
            *locked(&self.folders.probe.hold_lists) = Some(hold);
            self.files.view_changed();
            held.wait_for(|&held| held).await.expect("the node is open");
            goes_on
        }

        /// The writer has stored the list but has not written its entry yet.
        pub async fn offer_before_entry(
            &self,
            (chat, share): ShareKey,
            bytes: Vec<u8>,
        ) -> Result<()> {
            let hash = BlobHash::from_bytes(*blake3::hash(&bytes).as_bytes());
            let (_tag, size) = self.keep_list(bytes).await?;
            self.save_input(move |s| s.store.offer_list(chat, &share, hash, size))
                .await
        }

        /// Resume the reader with the list it decoded earlier.
        pub async fn finish_list_read(
            &self,
            (chat, share): ShareKey,
            hash: BlobHash,
        ) -> Result<()> {
            self.save_input(move |s| s.store.drop_older_lists(chat, &share, hash))
                .await
        }

        /// An earlier version let go of the newest list by mistake.
        pub async fn lose_list(&self, (chat, share): ShareKey, hash: BlobHash) -> Result<()> {
            self.save_input(move |s| s.store.withdraw_list(chat, &share, hash))
                .await
        }

        /// While this is held, nothing that is wanted follows this folder.
        pub async fn hold_follow(&self, share: ShareKey) -> impl Sized {
            self.folders.following.enter(share).await
        }

        /// Includes passes that waited because the database was stopped.
        pub fn list_passes(&self) -> usize {
            self.folders.probe.passes.load(Ordering::Relaxed)
        }

        pub fn saved_wishes(&self) -> Result<Vec<(ShareKey, String)>> {
            self.running().store.folder_wishes()
        }

        /// Wait until what is wanted follows the lists that are read.
        pub async fn lists_followed(&self) {
            let mut followed = self.watch_followed();
            while !self.folders.view().following.is_empty() {
                followed.changed().await.expect("the node is open");
            }
        }

        /// A Follow finished, even if it changed no rows.
        pub fn watch_followed(&self) -> watch::Receiver<()> {
            self.folders.probe.followed.subscribe()
        }

        /// Whether the last reading had what the person has seen until now.
        pub(in crate::sync) fn sees_as_saved(&self) -> Result<bool> {
            let saved = self.running().store.seen_lists()?;
            let view = self.folders.view();
            let mut known = view.known.iter().flatten();
            Ok(known.all(|(key, known)| match saved.get(&key.1) {
                Some((hash, false)) => matches!(&known.seen, Seen::Files(seen, _) if seen == hash),
                Some((_, true)) | None => true,
            }))
        }
    }
}
