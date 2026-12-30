//! Shared folders (`doc/design/folders.md`). The table in the core says where
//! the own ones lie and what the last look found, the walk looks, and the
//! list goes to the others as a file.
//!
//! A drive that is gone can hold a look or a read for as long as it is gone.
//! So each one has a thread of its own, and nothing ever waits for its end,
//! also not closing Lalia.
//!
//! What a look finds new or different is read once. From then on it is given
//! from where it lies, by the same code as a sent file (`files/in_place.rs`).
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use lalia_contract::{CommandOutcome, CommandRequest};
use lalia_core::{OwnShare, ReadFile, SharedFile};
use lalia_features::{FoldersCommand, FoldersFeature, FoldersRefuse};
use lalia_proto::chat::MessageRef;
use lalia_proto::files::{FolderFile, TooMuch, clean_name, write_list};
use lalia_proto::ids::BlobHash;

use super::files::in_place::{Lanes, Placed, apart};
use super::files::{Fault, locked};
use super::*;
use crate::own_folder;

mod get;
mod lists;
mod notice;
pub mod observe;
pub mod view;
mod volume;
mod waits;
pub mod walk;
pub use get::{Pick, PickState, is_saved};
pub use lists::{KnownShare, ListState, Seen};
pub use waits::Waited;
use waits::Whom;
use walk::{LeftOut, NoWalk, Walked, Wide};

/// The key of a share's item, and the chat in which it is shared.
pub type ShareKey = (AudienceId, Vec<u8>);

/// A person shares a folder on a particular disk. House shares whatever
/// the operator mounts read-only at the configured path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChosenBy {
    Person,
    Operator,
}

/// The screen counts in steps.
const SHOWN_EACH: usize = 50;
/// So many read files wait for one commit at most, and so many bytes. An end
/// of Lalia before it means that they are read again. Until then nobody can
/// play them either.
const COMMIT_FILES: usize = 100;
const COMMIT_BYTES: u64 = 100_000_000;
/// The next list goes out at the latest when the last one is so old.
const LIST_EACH_MS: i64 = 3_600_000;

/// Finished reads whose hashes are not in the store yet.
#[derive(Default)]
struct Batch {
    files: Vec<(SharedFile, Option<Placed>)>,
    bytes: u64,
}

/// The folder that the person has chosen and not shared yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirstLook {
    Looking {
        files: usize,
    },
    Reviewed(Review),
    /// It cannot be shared, for this reason.
    Refused(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub name: String,
    pub files: u64,
    pub bytes: u64,
    pub left_out: LeftOut,
    /// What could not be looked at.
    pub unread: u64,
    pub wide: Option<Wide>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    Looking {
        files: usize,
    },
    /// So many files are left.
    Reading {
        left: usize,
    },
    #[default]
    Quiet,
    /// The folder or its disk is not there, or the folder is empty.
    Away,
}

/// A folder that this device shares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnFolder {
    pub share: OwnShare,
    pub look: Look,
    /// So many could not be read since the last look.
    pub unread: usize,
    /// These are still being written, so they are not offered.
    pub written: Vec<String>,
    /// The system does not tell of every change in it.
    pub silent: bool,
    /// Why the others may see something old.
    pub problem: Option<String>,
    pub published: Option<Published>,
}

/// What went out in the last list in this process. Only newly read bytes
/// count towards the rate, even when most checks survived a restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Published {
    pub hash: BlobHash,
    pub files: usize,
    pub ready: usize,
    pub bytes: u64,
    pub ready_bytes: u64,
    pub read_bytes: u64,
    pub elapsed: std::time::Duration,
}

/// The latest saved look, even if no list has gone out yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub files: usize,
    pub ready: usize,
    pub bytes: u64,
    pub ready_bytes: u64,
    /// Newly read in this process, including files since replaced.
    pub read_bytes: u64,
}

impl Reading {
    fn of(files: &[SharedFile], read_bytes: u64) -> Self {
        let mut reading = Self {
            files: files.len(),
            bytes: sum(files),
            read_bytes,
            ..Self::default()
        };
        for file in files.iter().filter(|file| file.hash.is_some()) {
            reading.ready += 1;
            reading.ready_bytes = reading.ready_bytes.saturating_add(file.size);
        }
        reading
    }
}

struct First {
    chat: AudienceId,
    look: FirstLook,
    nr: u64,
}

#[derive(Default)]
struct Own {
    first_read: Option<std::time::Instant>,
    read_bytes: u64,
    published: Option<Published>,
    look: Look,
    look_problem: Option<String>,
    /// A read or its list failed. Only the complete list ends the problem.
    work_problem: Option<String>,
    /// The number of the last look that somebody wanted. An older one ends.
    nr: u64,
    /// A thread is out.
    runs: bool,
    /// So many looks have ended and were saved.
    looks: u64,
    /// Files are read, or wait for their turn.
    reads: bool,
    /// So many files are not read.
    left: usize,
    /// What the last look has found new, until it is read.
    noted: notice::AllNoted,
    /// A read failed and the file was unchanged. A new look tries again.
    unreadable: BTreeSet<String>,
    /// The system has told of a change, so a look is due then.
    notice: Option<u64>,
    watch: Option<notice::Watch>,
    is_told: bool,
    /// A file or its disk is gone. Only a new look can supply a list.
    is_old: bool,
    /// Somebody waits for the next list, also if the last one is new.
    at_once: bool,
    /// The same click has not got the names of the files yet. They go out once,
    /// before any new file is read.
    names: bool,
    /// The last look that has ended, by its `nr`.
    looked: u64,
    /// A list waits for the last one to be old enough, or for room on disk.
    list_at: Option<u64>,
    /// When the reading for a click, or for the start of Lalia, began.
    began: Option<u64>,
    /// The disk on whose turn this folder waits, and whether somebody waits for
    /// the file.
    queued: Option<(String, bool)>,
    /// Somebody at a screen waits for the next list.
    hurry: bool,
    /// So many files were read because others asked for them, and the number
    /// of the last one for each person.
    turn: u64,
    turns: BTreeMap<lalia_proto::ids::MemberId, u64>,
    /// The list has not gone out, because the chat may not be written now, or
    /// is still being prepared, or the database refused the save.
    unsent: bool,
    /// One task is already trying the unsent list.
    retrying: bool,
}

impl Own {
    /// Nothing more goes out from this look, even if the right disk returns
    /// before a timer or the chat is ready. A fresh look starts again.
    fn away(&mut self, problem: String) {
        self.look = Look::Away;
        self.look_problem = Some(problem);
        self.work_problem = None;
        self.is_old = true;
        self.noted.clear();
        self.left = 0;
        self.list_at = None;
        self.unsent = false;
        self.hurry = false;
        self.began = None;
        self.at_once = false;
    }
}

#[derive(Default)]
struct View {
    first: Option<First>,
    own: BTreeMap<ShareKey, Own>,
    /// Every folder that is shared now. None until the chats were read once.
    known: Option<BTreeMap<ShareKey, KnownShare>>,
    /// Folders that a person looks at. Their lists are fetched however large.
    opened: BTreeSet<ShareKey>,
    /// Why nothing comes out of a followed folder.
    follow_problems: BTreeMap<ShareKey, String>,
    /// So many tasks run or wait for each followed folder.
    following: BTreeMap<ShareKey, usize>,
    nr: u64,
    /// Where Lalia saves files. Nothing is looked at before that is known.
    downloads: Option<PathBuf>,
    /// What is on the screen.
    views: view::Views,
    /// The person waits for these files, the last click at the end.
    waits: Vec<Arc<(ShareKey, String)>>,
    /// These are got as soon as their owner has read them.
    gets: BTreeSet<(ShareKey, String)>,
}

pub(crate) struct Folders {
    /// Never shared.
    profile: Option<PathBuf>,
    chosen_by: OnceLock<ChosenBy>,
    view: Mutex<View>,
    sending: Lanes<ShareKey>,
    following: Lanes<ShareKey>,
    /// One folder for files out of shares is made at a time.
    making: tokio::sync::Mutex<()>,
    /// Counts what the screen asks for. Only the newest question is answered.
    pub(super) asks: watch::Sender<u64>,
    /// Counts how often `View::waits` has changed.
    waits: watch::Sender<u64>,
    /// Something is due at another time.
    wake: tokio::sync::Notify,
    pub(super) probe: observe::Probe,
}

impl Folders {
    pub(super) fn new(db: Option<&Path>) -> Self {
        Self {
            profile: db.and_then(Path::parent).map(walk::real),
            chosen_by: OnceLock::new(),
            view: Mutex::default(),
            sending: Lanes::default(),
            following: Lanes::default(),
            making: Default::default(),
            asks: watch::Sender::default(),
            waits: watch::Sender::default(),
            wake: Default::default(),
            probe: Default::default(),
        }
    }

    fn view(&self) -> MutexGuard<'_, View> {
        locked(&self.view)
    }

    /// Only on the thread asking the disk.
    fn volume(&self, root: &Path) -> Option<Vec<u8>> {
        if self.chosen_by.get() == Some(&ChosenBy::Operator) {
            return None;
        }
        self.identity(root)
    }
}

fn found(walked: &Walked) -> Vec<SharedFile> {
    let files = walked.files.iter().map(|file| SharedFile {
        path: file.path.clone(),
        size: file.size,
        time: file.time,
        hash: None,
    });
    files.collect()
}

fn list_of(files: &[SharedFile]) -> Result<Vec<u8>> {
    let files: Vec<_> = files
        .iter()
        .map(|file| FolderFile {
            path: file.path.clone(),
            size: file.size,
            hash: file.hash,
            date_ms: Some(file.time.div_euclid(1_000_000)),
        })
        .collect();
    write_list(&files).map_err(|much| {
        anyhow::anyhow!(match much {
            TooMuch::Files => NoWalk::TooMany.to_string(),
            TooMuch::Names =>
                "The names in this folder are too long together. Share a folder inside it.".into(),
        })
    })
}

fn sum(files: &[SharedFile]) -> u64 {
    files
        .iter()
        .fold(0, |all, file| all.saturating_add(file.size))
}

/// Only text can go through the table and to the screen.
fn text(path: &Path) -> Result<&str> {
    path.to_str()
        .context("The name of this folder cannot be used by Lalia.")
}

const EMPTY: &str = "This folder is empty, or nothing in it can be shared.";
const AWAY: &str = "The folder is empty or its disk is not connected. The others still see the \
                    list. Look again when it is there.";

fn review_warnings(walked: &Walked) -> Result<Vec<String>> {
    let warning = walked.cloud_warning();
    if walked.files.is_empty() {
        if let Some(warning) = warning {
            anyhow::bail!("{warning} Nothing in this folder can be shared.");
        }
        anyhow::bail!(EMPTY);
    }
    Ok(warning.into_iter().collect())
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Away(String);

/// Sending has already reported the problem. The read still has to stop.
#[derive(Debug, thiserror::Error)]
#[error("sending the list")]
struct SendingList;

fn storage_full(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::StorageFull)
    })
}

fn folder_name(root: &Path) -> String {
    let name = root.file_name().unwrap_or(root.as_os_str());
    clean_name(&name.to_string_lossy())
}

fn message_ref(share: &[u8]) -> Result<MessageRef> {
    lalia_features::decode_chat_item_key(share).context("not a share")
}

impl Node {
    /// Lalia saves files in this folder from now on. The own folders are
    /// looked through once this is known.
    pub async fn start_folders(self: &Arc<Self>, downloads: String) -> Result<()> {
        for share in self.prepare_folders(downloads, ChosenBy::Person).await? {
            self.look_again(share);
        }
        Ok(())
    }

    /// Return the shares without starting their walks. House starts one at a
    /// time on the same disk, including when resuming an interrupted read.
    pub async fn prepare_folders(
        &self,
        downloads: String,
        chosen_by: ChosenBy,
    ) -> Result<Vec<ShareKey>> {
        ensure!(
            *self.folders.chosen_by.get_or_init(|| chosen_by) == chosen_by,
            "cannot change who chose the shared folders"
        );
        let folder = downloads.clone();
        let shares = self
            .save_input(move |s| {
                s.store.add_download_folder(&folder)?;
                s.store.own_shares()
            })
            .await?;
        self.folders.view().downloads = Some(downloads.into());
        // A follow could not go on before this.
        self.files.view_changed();
        Ok(shares.into_iter().map(|s| (s.chat, s.share)).collect())
    }

    /// Lalia's own folders, which are never shared, as far as their paths are
    /// known. Their disks are not asked: a drive may be off.
    async fn own_places(&self) -> Result<Vec<PathBuf>, Fault> {
        if self.folders.view().downloads.is_none() {
            return Err(anyhow::anyhow!("Lalia is starting").into());
        }
        let folders = self.file_input(|s| s.store.download_folders()).await?;
        let folders = folders.into_iter().map(PathBuf::from);
        Ok(folders.chain(self.folders.profile.clone()).collect())
    }

    pub fn first_look(&self) -> Option<FirstLook> {
        self.folders.view().first.as_ref().map(|f| f.look.clone())
    }

    /// Look through a folder that the person has chosen. Nobody else sees
    /// anything yet. False if another one is not finished.
    pub fn choose_folder(self: &Arc<Self>, chat: AudienceId, chosen: PathBuf) -> bool {
        let nr = {
            let mut view = self.folders.view();
            if view
                .first
                .as_ref()
                .is_some_and(|f| !matches!(f.look, FirstLook::Refused(_)))
            {
                return false;
            }
            view.nr += 1;
            let look = FirstLook::Looking { files: 0 };
            let nr = view.nr;
            view.first = Some(First { chat, look, nr });
            nr
        };
        self.files.view_changed();
        let node = Arc::downgrade(self);
        self.tasks.spawn(async move {
            let look = match Self::review(&node, chat, chosen, nr).await {
                Ok(Some(review)) => FirstLook::Reviewed(review),
                // Cancelled.
                Ok(None) => return,
                Err(error) => FirstLook::Refused(format!("{error:#}")),
            };
            let Some(node) = node.upgrade() else { return };
            let is_new = {
                let mut view = node.folders.view();
                let first = view.first.as_mut().filter(|f| f.nr == nr);
                first.map(|first| first.look = look).is_some()
            };
            if !is_new
                && let Err(error) = node.forget_choice(nr).await
                && is_failure(&error)
            {
                tracing::error!(?error, "forget a chosen folder");
            }
            node.files.view_changed();
        });
        true
    }

    async fn review(
        weak: &std::sync::Weak<Self>,
        chat: AudienceId,
        chosen: PathBuf,
        nr: u64,
    ) -> Result<Option<Review>> {
        let node = weak.upgrade().context("closing")?;
        let own = node.own_places().await.map_err(Fault::error)?;
        let (folders, files) = (node.folders.clone(), node.files.clone());
        drop(node);
        let answer = apart(move || {
            let root = walk::root(&chosen, &own)?;
            let volume = folders.volume(&root);
            let walked = walk::walk(&root, &own, |files_so_far| {
                let mut view = folders.view();
                let Some(first) = view.first.as_mut().filter(|f| f.nr == nr) else {
                    return false;
                };
                if files_so_far % SHOWN_EACH == 0 {
                    first.look = FirstLook::Looking {
                        files: files_so_far,
                    };
                    drop(view);
                    files.view_changed();
                }
                true
            })?;
            let wide = walk::wide(&root, std::env::home_dir().as_deref())?;
            Ok::<_, NoWalk>((root, volume, walked, wide))
        });
        let (root, volume, walked, wide) = match answer.await? {
            Ok(looked) => looked,
            Err(NoWalk::Cancelled) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let warnings = review_warnings(&walked)?;
        let files = found(&walked);
        list_of(&files)?;
        let review = Review {
            name: folder_name(&root),
            files: u64::try_from(files.len())?,
            bytes: sum(&files),
            left_out: walked.left_out,
            unread: u64::try_from(walked.unread.len())?,
            wide,
            warnings,
        };
        let root = text(&root)?.to_owned();
        let node = weak.upgrade().context("closing")?;
        let now = node.clock.now_ms();
        let folders = node.folders.clone();
        let waits = node.save_input(move |s| {
            ensure!(!s.store.is_shared(&root)?, "You already share this folder.");
            // Another one can be chosen by now.
            let waits = folders.view().first.as_ref().is_some_and(|f| f.nr == nr);
            if waits {
                s.store
                    .await_share(chat, &root, volume.as_deref(), &files, now)?;
            }
            Ok(waits)
        });
        Ok(waits.await?.then_some(review))
    }

    /// The person does not want to share the chosen folder.
    pub async fn cancel_choice(&self) -> Result<()> {
        let nr = {
            let mut view = self.folders.view();
            view.first = None;
            view.nr += 1;
            view.nr
        };
        self.files.view_changed();
        self.forget_choice(nr).await
    }

    /// Unless another folder was chosen after `nr`.
    async fn forget_choice(&self, nr: u64) -> Result<()> {
        let folders = self.folders.clone();
        self.save_input(move |s| {
            if folders.view().first.as_ref().is_none_or(|f| f.nr <= nr) {
                s.store.drop_awaited_share()?;
            }
            Ok(())
        })
        .await
    }

    /// Share the folder that was looked through. Its place and `Share` are
    /// written in one commit.
    pub async fn share_folder(
        self: &Arc<Self>,
        action_id: String,
    ) -> Result<CommandOutcome<FoldersRefuse>> {
        let (chat, name, nr) = {
            let view = self.folders.view();
            let first = view.first.as_ref().context("No folder is chosen.")?;
            let FirstLook::Reviewed(review) = &first.look else {
                bail!("The folder is not looked through yet.");
            };
            (first.chat, review.name.clone(), first.nr)
        };
        let request = CommandRequest {
            chat,
            action_id,
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: FoldersCommand::Share { name },
        };
        let folders = self.folders.clone();
        let outcome = self
            .input(move |s| {
                // The commit shares the folder that waits now.
                let waits = folders.view().first.as_ref().is_some_and(|f| f.nr == nr);
                ensure!(waits, "Another folder was chosen meanwhile.");
                s.restage(|s| s.command::<FoldersFeature>(&request, &[]))
            })
            .await?;
        if let CommandOutcome::Done {
            device, event_id, ..
        } = &outcome
        {
            self.folders.view().first.take_if(|f| f.nr == nr);
            let share = lalia_contract::default_item_key(*device, *event_id);
            self.look_again((chat, share));
        }
        Ok(outcome)
    }

    pub async fn stop_folder(
        &self,
        chat: AudienceId,
        share: Vec<u8>,
        action_id: String,
    ) -> Result<CommandOutcome<FoldersRefuse>> {
        let command = FoldersCommand::Stop {
            share: message_ref(&share)?,
        };
        let outcome = self
            .command::<FoldersFeature>(CommandRequest {
                chat,
                action_id,
                base_nr: None,
                base_fingerprint: None,
                explicit_event_id: None,
                command,
            })
            .await?;
        if matches!(outcome, CommandOutcome::Done { .. }) {
            let _ended = self.folders.view().own.remove(&(chat, share));
            self.files.view_changed();
        }
        Ok(outcome)
    }

    /// The folders that this device shares.
    pub fn own_folders(&self) -> Result<Vec<OwnFolder>> {
        let shares = self.state.lock()?.store.own_shares()?;
        let view = self.folders.view();
        let shares = shares.into_iter().map(|share| {
            let own = view.own.get(&(share.chat, share.share.clone()));
            let left = own.map(Own::waiting).unwrap_or_default();
            let not_read = own.map_or(0, |own| own.left.saturating_sub(own.noted.len()));
            OwnFolder {
                share,
                look: match own.map(|own| own.look) {
                    Some(Look::Quiet) if left > 0 => Look::Reading { left },
                    look => look.unwrap_or_default(),
                },
                unread: not_read,
                written: own.map(Own::written).unwrap_or_default(),
                silent: own
                    .is_some_and(|own| own.look != Look::Away && own.looks > 0 && !own.is_told),
                problem: own
                    .and_then(|o| o.look_problem.as_ref().or(o.work_problem.as_ref()))
                    .cloned(),
                published: own.and_then(|own| own.published),
            }
        });
        Ok(shares.collect())
    }

    /// Sample only for a progress report. The ordinary folder watch need
    /// not walk the files whenever something changes.
    pub async fn folder_reading(&self, share: &OwnShare) -> Result<Reading> {
        let key = (share.chat, share.share.clone());
        let folders = self.folders.clone();
        self.input(move |s| {
            let files = s.store.shared_files(&key.1)?;
            let read = folders.view().own.get(&key).map_or(0, |own| own.read_bytes);
            Ok(Reading::of(&files, read))
        })
        .await
    }

    /// Look through an own folder from the front, and tell the others at once.
    pub fn look_again(self: &Arc<Self>, key: ShareKey) {
        self.folders.view().own.entry(key.clone()).or_default();
        self.begin(key, true);
    }

    /// Look through an own folder. `at_once` if a person wants it.
    fn begin(self: &Arc<Self>, key: ShareKey, at_once: bool) {
        let begins = {
            let mut view = self.folders.view();
            view.nr += 1;
            let nr = view.nr;
            let Some(own) = view.own.get_mut(&key) else {
                return;
            };
            own.at_once |= at_once;
            if at_once {
                own.began = None;
            }
            own.names |= at_once;
            own.nr = nr;
            own.look = Look::Looking { files: 0 };
            !std::mem::replace(&mut own.runs, true)
        };
        self.files.view_changed();
        if begins {
            let node = Arc::downgrade(self);
            self.tasks
                .spawn(async move { while Self::look(&node, &key).await {} });
        }
    }

    /// One look at an own folder. True if another one is wanted.
    async fn look(weak: &std::sync::Weak<Self>, key: &ShareKey) -> bool {
        let Some(node) = weak.upgrade() else {
            return false;
        };
        let nr = {
            let mut view = node.folders.view();
            let Some(own) = view.own.get_mut(key) else {
                return false;
            };
            own.look = Look::Looking { files: 0 };
            // What is told from now on may be missing in this look.
            own.notice = None;
            own.nr
        };
        let begun = node.begin_look(key, nr).await;
        drop(node);
        let looked = match begun {
            Ok(Some(answer)) => match answer.await {
                Ok(looked) => looked.map_err(Into::into),
                Err(error) => Err(error),
            },
            // It is no longer shared.
            Ok(None) => return false,
            Err(error) => Err(error),
        };
        let Some(node) = weak.upgrade() else {
            return false;
        };
        let (look, problem) = node.end_look(key, nr, looked).await;
        let again = {
            let mut view = node.folders.view();
            let Some(own) = view.own.get_mut(key) else {
                return false;
            };
            if own.nr == nr {
                own.runs = false;
                if look == Look::Away {
                    own.away(problem.unwrap_or_else(|| AWAY.into()));
                } else if own.look != Look::Away {
                    // A read can find the disk gone while the names go out.
                    own.look = look;
                    own.look_problem = problem;
                }
                own.names = false;
                if own.notice.take().is_some() {
                    own.notice(node.driver.clock.now());
                }
            }
            own.nr != nr
        };
        node.folders.wake.notify_one();
        node.files.view_changed();
        again
    }

    /// Ask on a disk thread, then compare on the writer. In particular an
    /// older share learns its first ID before the walk can start.
    async fn checked_root(
        &self,
        key: &ShareKey,
        for_walk: bool,
    ) -> Result<Option<(PathBuf, Vec<PathBuf>)>, Fault> {
        let share = key.1.clone();
        let root = self.file_input(move |s| s.store.share_root(&share)).await?;
        let Some(root) = root else {
            return Ok(None);
        };
        let own = self.own_places().await?;
        let folders = self.folders.clone();
        let looking = for_walk.then(|| key.clone());
        let asked = apart(move || {
            if let Some(key) = looking {
                folders.wait_if_held();
                // The system watches only so many folders.
                folders.end_watch(&key);
            }
            let here = walk::root(Path::new(&root), &own).map_err(|error| {
                if matches!(&error, NoWalk::Unreadable(e) if e.kind() == std::io::ErrorKind::NotFound) {
                    Away(AWAY.into())
                } else {
                    Away(error.to_string())
                }
            })?;
            if here != Path::new(&root) {
                return Err(Away(NoWalk::Moved.to_string()));
            }
            let found = folders.volume(&here);
            Ok((here, own, found))
        });
        let (root, own, found) = asked.await??;
        if self.folders.chosen_by.get() != Some(&ChosenBy::Operator) {
            let share = key.1.clone();
            let checked = self.file_input(move |s| {
                let known = s.store.share_volume(&share, found.as_deref())?;
                Ok((known, found))
            });
            let (known, found) = checked.await?;
            if known.is_some() && known != found {
                let why = if found.is_some() {
                    let name = folder_name(&root);
                    format!(
                        "{name} is on another disk. Connect the disk you shared and choose Look again."
                    )
                } else {
                    AWAY.into()
                };
                return Err(Away(why).into());
            }
        }
        Ok(Some((root, own)))
    }

    async fn begin_look(
        &self,
        key: &ShareKey,
        nr: u64,
    ) -> Result<Option<impl Future<Output = Result<Result<Walked, NoWalk>>> + use<>>> {
        let checked = self.checked_root(key, true).await.map_err(Fault::error)?;
        let Some((root, own)) = checked else {
            let _ended = self.folders.view().own.remove(key);
            return Ok(None);
        };
        let (folders, files, key) = (self.folders.clone(), self.files.clone(), key.clone());
        let clock = self.driver.clock.clone();
        let begun = apart(move || {
            let mut watch = folders.watch(&key, &root, &own, clock);
            let walked = walk::walk_watching(&root, &own, watch.as_mut(), |files_so_far| {
                let mut view = folders.view();
                let Some(own) = view.own.get_mut(&key).filter(|own| own.nr == nr) else {
                    return false;
                };
                if files_so_far % SHOWN_EACH == 0 {
                    own.look = Look::Looking {
                        files: files_so_far,
                    };
                    drop(view);
                    files.view_changed();
                }
                true
            });
            // One that is empty can be filled again, one that is gone cannot.
            let is_there = matches!(&walked, Ok(_) | Err(NoWalk::TooMany));
            folders.keep_watch(&key, &root, watch.filter(|_| is_there));
            walked
        });
        Ok(Some(begun))
    }

    /// Nothing is taken out of a list because a disk may only be unplugged.
    async fn end_look(
        self: &Arc<Self>,
        key: &ShareKey,
        nr: u64,
        looked: Result<Walked>,
    ) -> (Look, Option<String>) {
        let walked = match looked {
            Ok(walked)
                if walked.files.is_empty()
                    && walked.unread.is_empty()
                    && walked.left_out.libraries == 0 =>
            {
                return (Look::Away, Some(AWAY.into()));
            }
            Ok(walked) => walked,
            Err(error) => {
                let look = match error.downcast_ref() {
                    Some(NoWalk::TooMany) => Look::Quiet,
                    Some(_) | None => Look::Away,
                };
                return (look, Some(format!("{error:#}")));
            }
        };
        let (share, now) = (key.1.clone(), self.clock.now_ms());
        let saved = self.save_input(move |s| {
            let before = s.store.shared_files(&share)?;
            let is_shared = s
                .store
                .save_look(&share, &found(&walked), &walked.unread, now)?;
            Ok((is_shared, before, s.store.unread_files(&share)?))
        });
        let looked = match saved.await {
            Ok((true, before, unread)) => {
                let names = {
                    let mut view = self.folders.view();
                    let Some(own) = view.own.get_mut(key) else {
                        return (Look::Quiet, None);
                    };
                    let now = self.driver.clock.now();
                    notice::note(&mut own.noted, &before, &unread, now);
                    own.unreadable.clear();
                    own.left = unread.len();
                    own.looks += 1;
                    own.looked = nr;
                    own.is_old = false;
                    // A click after this look began has one of its own.
                    own.nr == nr && std::mem::take(&mut own.names)
                };
                // Only a person waits for the names alone.
                let sent = if names {
                    self.send_list(key, true).await
                } else {
                    Ok(())
                };
                if let Err(error) = &sent
                    && error.is::<Away>()
                {
                    return (Look::Away, Some(error.to_string()));
                }
                self.read(key);
                Ok(())
            }
            Ok((false, ..)) => Ok(()),
            Err(error) => Err(error),
        };
        (Look::Quiet, looked.err().map(|error| format!("{error:#}")))
    }

    /// A look has ended, or a noted file is due, or a list.
    fn read(self: &Arc<Self>, key: &ShareKey) {
        let begins = {
            let mut view = self.folders.view();
            let Some(own) = view.own.get_mut(key) else {
                return;
            };
            !std::mem::replace(&mut own.reads, true)
        };
        if begins {
            let (node, key) = (Arc::downgrade(self), key.clone());
            self.tasks
                .spawn(async move { while Self::read_files(&node, &key).await {} });
        }
    }

    /// Read what is finished of the noted files. True if there was another look
    /// meanwhile.
    async fn read_files(weak: &std::sync::Weak<Self>, key: &ShareKey) -> bool {
        let Some(node) = weak.upgrade() else {
            return false;
        };
        let Some(looks) = node.folders.view().own.get(key).map(|own| own.looks) else {
            return false;
        };
        let read = match node.begin_reading(key).await {
            Ok(Some((share, finished))) => {
                let files = node.files.clone();
                drop(node);
                Self::read_each(weak, files, key, &share, finished, looks).await
            }
            // It is no longer shared.
            Ok(None) => return false,
            Err(error) => Err(error),
        };
        let Some(node) = weak.upgrade() else {
            return false;
        };
        let read = match read {
            Ok(()) => node.round_ended(key).await.context(SendingList),
            Err(error) => Err(error),
        };
        let again = {
            let mut view = node.folders.view();
            let Some(own) = view.own.get_mut(key) else {
                return false;
            };
            own.reads = own.looks != looks;
            if let Err(error) = read
                && !own.reads
                && own.look != Look::Away
            {
                if !error.is::<SendingList>() {
                    own.work_problem = Some(format!("{error:#}"));
                }
                own.ask_later(node.driver.clock.now());
            }
            own.reads
        };
        node.folders.wake.notify_one();
        node.files.view_changed();
        again
    }

    async fn begin_reading(&self, key: &ShareKey) -> Result<Option<(OwnShare, Vec<SharedFile>)>> {
        let share = key.1.clone();
        let shares = self.input(|s| s.store.own_shares()).await?;
        let Some(share) = shares.into_iter().find(|s| s.share == share) else {
            return Ok(None);
        };
        let finished = self.finished_files(key, &share).await?;
        self.files.view_changed();
        Ok(Some((share, finished)))
    }

    /// Whatever is finished was read, and one list tells all of it.
    async fn round_ended(&self, key: &ShareKey) -> Result<()> {
        let at_once = {
            let mut view = self.folders.view();
            let Some(own) = view.own.get_mut(key).filter(|own| own.may_tell()) else {
                return Ok(());
            };
            let now = self.driver.clock.now();
            let is_due = own.list_at.take_if(|due| *due <= now).is_some();
            // Whoever has clicked since waits for what the next look finds.
            let is_answer = own.looked == own.nr && std::mem::take(&mut own.at_once);
            if is_answer {
                own.began = None;
            }
            is_answer || is_due
        };
        self.send_list(key, at_once).await
    }

    /// One after the other. A disk may hold this for ever, so the node may
    /// close meanwhile. What cannot be read now waits for the next look.
    async fn read_each(
        weak: &std::sync::Weak<Self>,
        files: Arc<super::files::Files>,
        key: &ShareKey,
        share: &OwnShare,
        finished: Vec<SharedFile>,
        looks: u64,
    ) -> Result<()> {
        let mut batch = Batch::default();
        // All of them lie on the same one.
        let mut disk = String::new();
        let mut left = finished;
        loop {
            let Some(node) = weak.upgrade() else {
                return Ok(());
            };
            let paths = left.iter().map(|file| &file.path);
            let Some((at, whom)) = node.who_waits(key).first(paths) else {
                return Ok(());
            };
            let file = left.remove(at);
            node.begins_reading(key, whom);
            let place = share.place(&file.path);
            if disk.is_empty() {
                disk = files.disk(&place).await?;
            }
            node.set_queued(key, Some((disk.clone(), whom != Whom::Nobody)));
            drop(node);
            let placed =
                Self::read_or_drop(weak, &files, share, &file, &disk, &left, &mut batch).await;
            let Some(node) = weak.upgrade() else {
                return Ok(());
            };
            // Saving the batch can fail before we have the disk.
            if placed.is_err() {
                node.set_queued(key, None);
            }
            let placed = placed?;
            // The next round reads what the newest look has found.
            let is_over = || {
                let now = node.driver.clock.now();
                let is_other =
                    |own: &Own| own.look == Look::Away || own.looks != looks || own.has_to_ask(now);
                node.folders.view().own.get(key).is_none_or(is_other)
            };
            let Some(placed) = placed else {
                left.insert(at, file);
                if is_over() {
                    return node.save_read(key, batch.files).await;
                }
                continue;
            };
            node.folders.read_finished(&file.path).await;
            // Whoever has begun to wait since counts too.
            let failed = match placed {
                Ok(placed) => {
                    batch.bytes += file.size;
                    batch.files.push((file, placed));
                    None
                }
                Err(error) => {
                    tracing::info!("a shared file is not ready: {error:#}");
                    node.was_read(key, &file, false);
                    Some(file.path)
                }
            };
            let waits = node.who_waits(key);
            if node
                .finish_batch(key, &mut batch, &waits, failed, left.is_empty())
                .await?
                && is_over()
            {
                return Ok(());
            }
        }
    }

    /// Save once if the batch is full, the round ends or somebody waits.
    /// A failed read can also end a wait.
    async fn finish_batch(
        &self,
        key: &ShareKey,
        batch: &mut Batch,
        waits: &waits::Waits,
        failed: Option<String>,
        is_last: bool,
    ) -> Result<bool> {
        let paths = || {
            batch
                .files
                .iter()
                .map(|(file, _)| &file.path)
                .chain(&failed)
        };
        let whom = waits.first(paths()).map_or(Whom::Nobody, |(_, whom)| whom);
        let is_full = batch.files.len() >= COMMIT_FILES || batch.bytes >= COMMIT_BYTES;
        if !is_last && !is_full && whom == Whom::Nobody {
            return Ok(false);
        }
        let hurry = whom != Whom::Nobody && paths().any(|path| waits.wants_to_play(path));
        self.save_read(key, std::mem::take(batch).files).await?;
        if hurry && let Some(own) = self.folders.view().own.get_mut(key) {
            own.hurry = true;
        }
        self.files.view_changed();
        if !is_last || whom != Whom::Nobody {
            self.send_list(key, matches!(whom, Whom::Me(_)))
                .await
                .context(SendingList)?;
        }
        Ok(true)
    }

    fn begins_reading(&self, key: &ShareKey, whom: Whom) {
        let mut view = self.folders.view();
        let Some(own) = view.own.get_mut(key) else {
            return;
        };
        own.first_read.get_or_insert_with(std::time::Instant::now);
        if own.at_once {
            own.began.get_or_insert(self.driver.clock.now());
        }
        if let Whom::Other { who, .. } = whom {
            own.turn += 1;
            own.turns.insert(who, own.turn);
        }
    }

    /// None if somebody waits for another one of these files, and this one has
    /// to begin again later.
    async fn read_or_drop(
        weak: &std::sync::Weak<Self>,
        files: &Arc<super::files::Files>,
        share: &OwnShare,
        file: &SharedFile,
        disk: &str,
        left: &[SharedFile],
        batch: &mut Batch,
    ) -> Result<Option<Result<Option<Placed>>>> {
        // A blocking read can outlive its future. Stop it before releasing
        // the turn, even if saving the batch or sending a list fails.
        struct StopRead(Arc<AtomicBool>);
        impl Drop for StopRead {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }

        let key = (share.chat, share.share.clone());
        let is_dropped = Arc::new(AtomicBool::new(false));
        let goes_on = {
            let (node, key, is_dropped) = (weak.clone(), key.clone(), is_dropped.clone());
            move || {
                // Another look may have changed what is to be read.
                let is_shared = |node: Arc<Self>| {
                    let view = node.folders.view();
                    view.own.get(&key).is_some_and(|own| own.look != Look::Away)
                };
                !is_dropped.load(Ordering::Relaxed) && node.upgrade().is_some_and(is_shared)
            }
        };
        let mark = (file.size, file.time);
        let (root, at) = ((&share.root).into(), share.place(&file.path));
        let mut turn = std::pin::pin!(files.read_turn(disk));
        let mut held = None;
        let read = files.read_shared(root, at, disk.to_owned(), mark, goes_on);
        let mut read = std::pin::pin!(read);
        let _stop = StopRead(is_dropped);
        let Some(node) = weak.upgrade() else {
            return Ok(None);
        };
        let clock = node.driver.clock.clone();
        let (mut asked, mut waits) = (files.watch_exchange(), node.folders.waits.subscribe());
        drop(node);
        loop {
            asked.borrow_and_update();
            waits.borrow_and_update();
            let next = {
                let Some(node) = weak.upgrade() else {
                    return Ok(None);
                };
                // A wish can arrive or return after the read ended, even
                // while another folder has the disk. Keep our turn and read.
                let people = node.who_waits(&key);
                if !batch.files.is_empty()
                    && node.finish_batch(&key, batch, &people, None, false).await?
                {
                    continue;
                }
                let (gives_way, next) =
                    node.gives_way(&key, disk, file, left, &people, held.is_some());
                if gives_way {
                    return Ok(None);
                }
                next
            };
            let next = async {
                match next {
                    Some(at) => clock.until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                guard = &mut turn, if held.is_none() => {
                    held = Some(guard);
                    if let Some(node) = weak.upgrade() {
                        node.set_queued(&key, None);
                    }
                }
                placed = &mut read, if held.is_some() => return Ok(Some(placed)),
                _ = asked.changed() => {}
                _ = waits.changed() => {}
                () = next => {
                    let Some(node) = weak.upgrade() else {
                        return Ok(None);
                    };
                    let now = node.driver.clock.now();
                    let is_due = {
                        let mut view = node.folders.view();
                        let own = view.own.get_mut(&key);
                        let own = own.filter(|own| own.list_due().is_some_and(|due| due <= now));
                        own.is_some_and(|own| own.list_at.take().is_some())
                    };
                    if is_due {
                        node.send_list(&key, true).await.context(SendingList)?;
                    }
                }
            }
        }
    }

    async fn save_read(
        &self,
        key: &ShareKey,
        read: Vec<(SharedFile, Option<Placed>)>,
    ) -> Result<()> {
        // A later look can still use this hash. files_read checks the name,
        // size and time; only the disk must be checked here.
        let checked = self.check_before_save(key, None);
        if read.is_empty() || !checked.await.map_err(Fault::error)? {
            return Ok(());
        }
        // Nothing clears their check values before the commit.
        let mut guards = Vec::new();
        let mut files = Vec::new();
        for (mut file, placed) in read {
            let (hash, at) = match placed {
                Some(Placed { hash, at, guard }) => {
                    guards.push(guard);
                    (hash, Some(at))
                }
                None => (BlobHash::from_bytes(*blake3::hash(b"").as_bytes()), None),
            };
            file.hash = Some(hash);
            files.push(ReadFile { file, at });
        }
        let (share, read) = (key.1.clone(), files.clone());
        self.save_input(move |s| s.store.files_read(&share, &files))
            .await?;
        for ReadFile { file, .. } in &read {
            self.was_read(key, file, true);
        }
        if let Some(own) = self.folders.view().own.get_mut(key) {
            own.left = own.left.saturating_sub(read.len());
            for file in read {
                own.read_bytes = own.read_bytes.saturating_add(file.file.size);
            }
        }
        Ok(())
    }

    /// The disk can change after the walk, while a read or a list waits.
    /// Only a list depends on a particular look.
    async fn check_before_save(
        &self,
        key: &ShareKey,
        list_look: Option<u64>,
    ) -> Result<bool, Fault> {
        let checked = self.checked_root(key, false).await;
        let mut view = self.folders.view();
        let Some(own) = view.own.get_mut(key) else {
            return Ok(false);
        };
        if list_look.is_some_and(|looks| own.looks != looks || own.is_old) {
            return Ok(false);
        }
        match checked {
            Err(Fault::Folder(error)) if error.is::<Away>() => {
                own.away(error.to_string());
                drop(view);
                self.folders.wake.notify_one();
                self.files.view_changed();
                Err(Fault::Folder(error))
            }
            result => Ok(result?.is_some()),
        }
    }

    /// Tell the others what is in the folder, if that differs from what they
    /// were told last. If not `at_once`, then when the last one is old enough.
    async fn send_list(&self, key: &ShareKey, at_once: bool) -> Result<()> {
        // A look and a read may both end now. The newer list goes out last.
        let _turn = self.folders.sending.enter(key.clone()).await;
        self.send_in_turn(key, at_once).await
    }

    async fn send_in_turn(&self, key: &ShareKey, at_once: bool) -> Result<()> {
        // Noted first, so that whoever hears that the chat is ready sees it.
        self.set_unsent(key, true);
        // A second send may already be waiting for its turn when the first
        // one fails. Leave both to the same retry of the stopped file work.
        if self.files.database_stopped() {
            return Ok(());
        }
        let (looks, complete) = {
            let view = self.folders.view();
            let Some(own) = view.own.get(key).filter(|own| own.looks > 0 && !own.is_old) else {
                drop(view);
                self.set_unsent(key, false);
                return Ok(());
            };
            (own.looks, own.may_tell())
        };
        let sent = match self.try_send_list(key, at_once, looks).await {
            Ok(false) | Err(Fault::Database(_)) => return Ok(()),
            sent => sent.map(drop).map_err(Fault::error),
        };
        // Neither the names alone nor a list deferred to the timer suffices.
        let problem = sent.as_ref().err().map(|e| format!("{e:#}"));
        let mut changed = false;
        if let Some(own) = self.folders.view().own.get_mut(key)
            && own.looks == looks
            && !own.is_old
            && (sent.is_err() || (complete && own.may_tell() && own.list_at.is_none()))
        {
            // After the last read there may be no file left to ask again.
            // Even the same shortage needs another turn of the timer.
            if sent.as_ref().is_err_and(storage_full) {
                own.list_at = Some(self.driver.clock.now() + notice::MINUTE_MS);
                self.folders.wake.notify_one();
            }
            if own.work_problem != problem {
                own.work_problem = problem;
                changed = true;
            }
        }
        self.set_unsent(key, false);
        if changed {
            self.files.view_changed();
        }
        sent
    }

    /// False if the chat takes no list now.
    async fn try_send_list(
        &self,
        key: &ShareKey,
        at_once: bool,
        looks: u64,
    ) -> Result<bool, Fault> {
        let (chat, share) = key.clone();
        let read = self.file_input(move |s| {
            Ok((
                s.store.shared_files(&share)?,
                s.store.folder(chat, &share)?,
                s.store.sync()?.trust().rights(s.local, chat).writes,
            ))
        });
        let (files, state, writes) = read.await?;
        if state.as_ref().is_some_and(|state| state.stopped) {
            return Ok(true);
        }
        // While the chat is read again after an update, nothing is known of it.
        let Some(state) = state.filter(|_| writes) else {
            return Ok(false);
        };
        let mut files = {
            let view = self.folders.view();
            match view.own.get(key) {
                Some(own) if !own.is_old && own.looks == looks => notice::told(files, &own.noted),
                Some(_) | None => return Ok(true),
            }
        };
        // An unread ancestor could retain entries from an earlier version.
        files.retain(|file| !walk::in_library(Path::new(&file.path)));
        let bytes = list_of(&files)?;
        let hash = BlobHash::from_bytes(*blake3::hash(&bytes).as_bytes());
        let is_new = state.list.is_none_or(|list| list.hash != hash);
        let age = state.list.map(|list| self.clock.now_ms() - list.stamp_ms);
        let waits = {
            let mut view = self.folders.view();
            let Some(own) = view.own.get_mut(key) else {
                return Ok(true);
            };
            let now = self.driver.clock.now();
            let rest = age.map_or(0, |age| own.list_waits(now, age));
            let waits = is_new && !at_once && rest > 0;
            if waits {
                let at = now + rest.unsigned_abs();
                own.list_at = Some(own.list_at.map_or(at, |before| before.min(at)));
            } else {
                (own.list_at, own.hurry) = (None, false);
            }
            waits
        };
        if waits {
            self.folders.wake.notify_one();
            return Ok(true);
        }
        // An earlier version could let go of the very list its entry names.
        // A look makes the same bytes again, without another entry.
        let kept = if is_new || !self.has_list(key, hash).await? {
            Some(self.keep_list(bytes).await?)
        } else {
            None
        };
        if !self.check_before_save(key, Some(looks)).await? {
            return Ok(true);
        }
        let share = key.1.clone();
        if !is_new {
            return self
                .file_note(move |s| {
                    if let Some((_tag, size)) = kept {
                        if s.store.folder(chat, &share)? != Some(state) {
                            return Ok(());
                        }
                        s.store.offer_list(chat, &share, hash, size)?;
                    }
                    s.store.list_sent(&share, &files)
                })
                .await
                .map(|()| true);
        }
        let (_tag, size) = kept.expect("a new list is always stored");
        let bytes = sum(&files);
        let command = FoldersCommand::List {
            share: message_ref(&share)?,
            hash,
            size,
            files: u64::try_from(files.len())?,
            bytes,
        };
        // The same list again after another one is another action.
        let before = state.list.map(|list| list.stamp_ms);
        let action_id = format!("{before:?} {}", hex::encode(hash.as_bytes()));
        // The offer can be saved again on every attempt even on a disk
        // that keeps refusing the entry. Only the command proves recovery.
        let outcome = self
            .file_note(move |s| {
                s.store.offer_list(chat, &share, hash, size)?;
                let outcome = s.restage(|s| {
                    let request = CommandRequest {
                        chat,
                        action_id: action_id.clone(),
                        base_nr: None,
                        base_fingerprint: None,
                        explicit_event_id: None,
                        command: command.clone(),
                    };
                    s.command::<FoldersFeature>(&request, &[])
                })?;
                if let CommandOutcome::Refused(ref why) = outcome {
                    s.store.withdraw_list(chat, &share, hash)?;
                    if matches!(
                        why,
                        CommandRefusal::DiskFull | CommandRefusal::StoreError(_)
                    ) {
                        anyhow::bail!("{why}");
                    }
                } else {
                    s.store.list_sent(&share, &files)?;
                }
                Ok((outcome, files))
            })
            .await?;
        let (outcome, files) = outcome;
        match outcome {
            CommandOutcome::Done { .. } => {
                let reading = Reading::of(&files, 0);
                if let Some(own) = self.folders.view().own.get_mut(key) {
                    own.published = Some(Published {
                        hash,
                        files: files.len(),
                        ready: reading.ready,
                        bytes,
                        ready_bytes: reading.ready_bytes,
                        read_bytes: own.read_bytes,
                        elapsed: own
                            .first_read
                            .map(|start| start.elapsed())
                            .unwrap_or_default(),
                    });
                }
                self.files.view_changed();
                Ok(true)
            }
            CommandOutcome::Refused(CommandRefusal::Feature(FoldersRefuse::Stopped)) => Ok(true),
            CommandOutcome::Refused(CommandRefusal::NotOpenYet { .. }) => Ok(false),
            CommandOutcome::Refused(refusal) => Err(anyhow::anyhow!("{refusal}").into()),
        }
    }

    /// Collection can have given up the list before the store deletes it.
    async fn has_list(&self, key: &ShareKey, hash: BlobHash) -> Result<bool, Fault> {
        let (chat, share) = key.clone();
        let lists = self
            .file_input(move |s| s.store.folder_lists(chat, &share))
            .await?;
        let offered = lists
            .iter()
            .any(|row| row.file.hash == hash && row.stored && row.bytes == lalia_core::Bytes::Here);
        Ok(offered && self.files.whole(hash).await?.is_some())
    }

    /// Whether a file that is saved here can be seen by everybody. A share is
    /// known by its real path, so its disk is not asked. The disk of `folder`
    /// is, and whoever waits for the answer waits for that disk.
    pub async fn is_in_shared_folder(&self, folder: PathBuf) -> Result<bool> {
        let shares = self.input(|s| s.store.own_shares()).await?;
        let own = self.own_places().await.map_err(Fault::error)?;
        let answer = apart(move || {
            let folder = walk::real(&folder);
            Ok(shares.iter().any(|s| folder.starts_with(&s.root)) && !walk::is_own(&folder, &own)?)
        });
        answer.await?
    }

    fn set_unsent(&self, key: &ShareKey, unsent: bool) {
        if let Some(own) = self.folders.view().own.get_mut(key) {
            own.unsent = unsent;
        }
        self.folders.has_noted_unsent();
    }

    /// The chat could not be written when the last look ended.
    fn send_again(self: &Arc<Self>, key: ShareKey) {
        let writes = match self.directory() {
            Ok(directory) => directory.writes(key.0),
            Err(_) => return,
        };
        if !writes {
            return;
        }
        {
            let mut view = self.folders.view();
            let Some(own) = view.own.get_mut(&key) else {
                return;
            };
            if !own.unsent || std::mem::replace(&mut own.retrying, true) {
                return;
            }
        }
        // The disk may not answer. Reading all the other lists must go on.
        let node = self.clone();
        self.tasks.spawn(async move {
            let _turn = node.folders.sending.enter(key.clone()).await;
            let unsent = {
                let mut view = node.folders.view();
                let Some(own) = view.own.get_mut(&key) else {
                    return;
                };
                own.retrying = false;
                own.unsent
            };
            if unsent {
                drop(node.send_in_turn(&key, true).await);
            }
        });
    }
}
