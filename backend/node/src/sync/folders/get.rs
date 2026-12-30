//! What this device takes out of shared folders: files that the person has
//! chosen, and whatever is new in a followed one (`doc/design/folders.md` 11.4
//! and 11.6). Each file is an ordinary use, so fetching and saving are those of
//! every other file.
use lalia_core::{Bytes, FileKey, FileRow, FolderUse, Follow, Save, film_of};
use lalia_proto::files::{Change, ListedFile, compare_lists};

use super::*;
use crate::sync::files::FileState;
use crate::sync::folders::lists::{KnownShare, Seen};

/// A chosen file, with what was seen of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub key: ShareKey,
    pub path: String,
    pub size: u64,
    /// None if its owner had not read it.
    pub hash: Option<BlobHash>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickState {
    Good,
    /// Its owner has not read it yet.
    NotReady,
    /// It is here or on its way.
    Taken,
    Changed,
    /// Or its folder is no longer shared.
    Gone,
}

pub(super) type Uses = BTreeMap<(ShareKey, String), (FileRow, FileState)>;

fn pick_state(file: &FolderFile, uses: &Uses, pick: &Pick) -> PickState {
    let Some(hash) = file.hash else {
        return PickState::NotReady;
    };
    let taken = uses.get(&(pick.key.clone(), pick.path.clone()));
    if taken.is_some_and(|(row, _)| row.file.hash == hash) {
        return PickState::Taken;
    }
    let same = pick
        .hash
        .is_none_or(|seen| (seen, pick.size) == (hash, file.size));
    if same {
        PickState::Good
    } else {
        PickState::Changed
    }
}

impl KnownShare {
    fn at(&self, path: &str) -> Option<&ListedFile> {
        let at = self
            .files
            .binary_search_by(|f| f.file.path.as_str().cmp(path));
        self.files.get(at.ok()?)
    }

    fn listed(&self, hash: BlobHash) -> Option<&FolderFile> {
        let mut listed = self.files.iter().filter(|listed| !listed.newer);
        let listed = listed.find(|listed| listed.file.hash == Some(hash))?;
        Some(&listed.file)
    }
}

impl Folders {
    /// A list only answers for the exact version named by the current share.
    pub(in crate::sync) fn current_list(
        &self,
        key: &ShareKey,
        list: BlobHash,
    ) -> Option<Arc<Vec<ListedFile>>> {
        let view = self.view();
        let known = view.known.as_ref()?.get(key)?;
        (known.shown == Some(list)).then(|| known.files.clone())
    }

    /// Only a list that matches the current share can establish removal.
    pub(in crate::sync) fn unlisted(&self, key: &ShareKey, list: BlobHash, hash: BlobHash) -> bool {
        let view = self.view();
        let known = view.known.as_ref().and_then(|shares| shares.get(key));
        known.is_some_and(|share| share.shown == Some(list) && share.listed(hash).is_none())
    }
}

impl Node {
    /// All files out of shared folders that this device wants or has.
    pub fn folder_uses(&self) -> Uses {
        let chats: BTreeSet<_> = {
            let view = self.folders.view();
            view.known.iter().flatten().map(|(key, _)| key.0).collect()
        };
        let rows = self.files(&chats.into_iter().collect::<Vec<_>>());
        let uses = rows.into_iter().filter_map(|(row, state)| {
            let FolderUse { share, path, .. } = FolderUse::of(&row.key)?;
            Some((((row.key.chat, share), path), (row, state)))
        });
        uses.collect()
    }

    pub fn check_folder_picks(&self, picks: &[Pick]) -> Result<Vec<PickState>> {
        self.judge_picks(picks, |_, _, _| {})
    }

    /// A click is judged against one view. Keep the files from that same
    /// view: while making one folder, another list can lose its hashes.
    fn judge_picks(
        &self,
        picks: &[Pick],
        mut choose: impl FnMut(&ShareKey, &str, &FolderFile),
    ) -> Result<Vec<PickState>> {
        let uses = self.folder_uses();
        let view = self.folders.view();
        let known = view.known.as_ref().context("Lalia is starting")?;
        let states = picks.iter().map(|pick| {
            let Some(share) = known.get(&pick.key) else {
                return PickState::Gone;
            };
            let Some(ListedFile { file, newer: false }) = share.at(&pick.path) else {
                return PickState::Gone;
            };
            let state = pick_state(file, &uses, pick);
            if state == PickState::Good {
                choose(&pick.key, &share.state.name, file);
            }
            state
        });
        Ok(states.collect())
    }

    /// Get the good ones of these files. The answer says of each what it was.
    pub async fn get_folder_files(self: &Arc<Self>, picks: Vec<Pick>) -> Result<Vec<PickState>> {
        let mut chosen = BTreeMap::new();
        let states = self.judge_picks(&picks, |key, name, file| {
            let (_, files) = chosen
                .entry(key.clone())
                .or_insert_with(|| (name.to_owned(), BTreeMap::new()));
            files.insert(file.path.clone(), file.clone());
        })?;
        for (key, (name, files)) in chosen {
            self.make_loaded_folder(&key, &name).await?;
            let files: Vec<_> = files.into_values().collect();
            let (chat, share) = key;
            let at = (chat, share.clone());
            self.list_input(move |s| s.store.get_folder_files(chat, &share, &files))
                .await?;
            self.follow_newest(&at);
        }
        self.try_files_again().await?;
        Ok(states)
    }

    /// A file with the content of this film, in the newest list that is here.
    pub(in crate::sync) fn listed_film(&self, film: &FileKey) -> Option<FolderFile> {
        let (share, hash) = film_of(film)?;
        let view = self.folders.view();
        let share = view.known.as_ref()?.get(&(film.chat, share.to_vec()))?;
        share.listed(hash).cloned()
    }

    /// Whether the folder of this film is shared now, as far as is known.
    pub(in crate::sync) fn is_in_known_folder(&self, film: &FileKey) -> bool {
        let Some((share, _)) = film_of(film) else {
            return false;
        };
        let view = self.folders.view();
        let known = view.known.as_ref();
        known.is_none_or(|known| known.contains_key(&(film.chat, share.to_vec())))
    }

    fn known_share(&self, key: &ShareKey) -> Result<KnownShare> {
        let view = self.folders.view();
        let known = view.known.as_ref().context("Lalia is starting")?;
        let share = known.get(key).cloned();
        share.context("This folder is no longer shared.")
    }

    /// Where the files of this share are saved. If it is not there, a new one
    /// is made: only Lalia makes it, so nothing of the person is in it.
    async fn make_loaded_folder(&self, (chat, share): &ShareKey, name: &str) -> Result<()> {
        let _turn = self.folders.making.lock().await;
        let of = share.clone();
        let known = self.list_input(move |s| s.store.loaded_folder(&of)).await?;
        let downloads = self.folders.view().downloads.clone();
        let downloads = downloads.context("Lalia is starting")?;
        let (name, of) = (clean_name(name), hex::encode(share));
        let made = apart(move || {
            if known.is_some_and(|known| own_folder::is_loaded(Path::new(&known))) {
                return Ok(None);
            }
            own_folder::make_loaded(&downloads, &name, &of).map(Some)
        });
        let Some(made) = made.await?? else {
            return Ok(());
        };
        let (chat, share, made) = (*chat, share.clone(), text(&made)?.to_owned());
        self.list_input(move |s| s.store.set_loaded_folder(chat, &share, &made))
            .await
    }

    /// New files of this folder, or of `path` in it, come by themselves.
    pub async fn follow_folder(
        self: &Arc<Self>,
        key: ShareKey,
        path: String,
        only_later: bool,
    ) -> Result<()> {
        let share = self.known_share(&key)?;
        ensure!(share.state.device != self.local, "This is your own folder.");
        // What is there now is not known without a list.
        ensure!(
            !only_later || share.shown.is_some(),
            "The list of this folder is not here yet."
        );
        self.make_loaded_folder(&key, &share.state.name).await?;
        let (at, files) = (key.clone(), share.files.clone());
        self.save_input(move |s| {
            let there = only_later.then_some(&files[..]);
            s.store.follow(at.0, &at.1, &path, there)
        })
        .await?;
        self.follow_newest(&key);
        Ok(())
    }

    pub async fn stop_follow(&self, (_, share): ShareKey, path: String) -> Result<()> {
        self.save_input(move |s| s.store.stop_follow(&share, &path))
            .await
    }

    /// Every follow, with the folder where its files are saved, and why nothing
    /// comes.
    pub fn follows(&self) -> Result<Vec<(Follow, String, Option<String>)>> {
        let state = self.state.lock()?;
        let follows = state.store.follows()?.into_iter().map(|follow| {
            let folder = state.store.loaded_folder(&follow.share)?;
            let key = (follow.chat, follow.share.clone());
            let problem = self.folders.view().follow_problems.get(&key).cloned();
            Ok((follow, folder.unwrap_or_default(), problem))
        });
        follows.collect()
    }

    /// A file that was here when the list came can be wanted again, for
    /// instance if its only local copy changed before it could be saved.
    /// Only a missing path or a known different content needs another commit.
    pub(in crate::sync) fn lists_to_follow(
        &self,
        rows: &[FileRow],
    ) -> BTreeMap<ShareKey, KnownShare> {
        let mut checked = BTreeMap::new();
        for row in rows.iter().filter(|row| row.bytes == Bytes::Wanted) {
            let Some(file) = FolderUse::of(&row.key) else {
                continue;
            };
            let key = (row.key.chat, file.share);
            let (share, needed) = checked
                .entry(key)
                .or_insert_with_key(|key| (self.known_share(key).ok(), false));
            let Some(share) = share else {
                continue;
            };
            if *needed || share.list != ListState::Here || share.state.device == self.local {
                continue;
            }
            *needed = share.at(&file.path).is_none_or(|listed| {
                listed
                    .file
                    .hash
                    .is_some_and(|hash| (hash, listed.file.size) != (row.file.hash, row.file.size))
            });
        }
        checked
            .into_iter()
            .filter_map(|(key, (share, needed))| needed.then_some((key, share?)))
            .collect()
    }

    /// The newest list is here, or somebody has just followed the folder. What
    /// is wanted follows it at once. New files are wanted only if their folder
    /// is there, and its disk may not answer.
    ///
    /// Each click and each list calls this after it is saved and known. So
    /// whichever is the later one finds the other, however they cross. The
    /// store does nothing for a list that is not its newest, so it is no matter
    /// if the tasks of two lists change places.
    pub(super) fn follow_newest(self: &Arc<Self>, key: &ShareKey) {
        // One that has ended has no use left.
        let Ok(share) = self.known_share(key) else {
            return;
        };
        let Some(list) = share.shown else { return };
        let (weak, key, files) = (Arc::downgrade(self), key.clone(), share.files);
        let folders = self.folders.clone();
        *self
            .folders
            .view()
            .following
            .entry(key.clone())
            .or_default() += 1;
        self.tasks.spawn(async move {
            // Until the answer is noted: the last one counts.
            let _turn = folders.following.enter(key.clone()).await;
            let followed = Self::follow_list(&weak, &key, list, files).await;
            let Some(node) = weak.upgrade() else { return };
            let failed = followed.as_ref().is_err_and(is_failure);
            let problem = followed.err().map(|error| format!("{error:#}"));
            let changed = {
                let mut view = node.folders.view();
                if let Some(left) = view.following.get_mut(&key) {
                    *left -= 1;
                }
                view.following.retain(|_, left| *left > 0);
                let before = match &problem {
                    Some(problem) => view.follow_problems.insert(key, problem.clone()),
                    None => view.follow_problems.remove(&key),
                };
                before != problem
            };
            node.folders.has_followed();
            // Said once: a change here asks again.
            if changed {
                if let Some(problem) = problem.filter(|_| failed) {
                    tracing::error!(problem, "follow a folder");
                }
                node.files.view_changed();
            }
        });
    }

    async fn follow_list(
        weak: &std::sync::Weak<Self>,
        key: &ShareKey,
        list: BlobHash,
        files: Arc<Vec<ListedFile>>,
    ) -> Result<()> {
        let node = weak.upgrade().context("closing")?;
        let (at, all) = (key.clone(), files.clone());
        node.list_input(move |s| s.store.follow_list(at.0, &at.1, list, &all, false))
            .await?;
        let of = key.1.clone();
        let folder = node.list_input(move |s| {
            let followed = s.store.follows()?.iter().any(|f| f.share == of);
            Ok(followed.then_some(s.store.loaded_folder(&of)?))
        });
        let Some(folder) = folder.await? else {
            return Ok(());
        };
        let folder = folder.context("no folder for these files")?;
        drop(node);
        let at = folder.clone();
        let there = apart(move || own_folder::is_loaded(Path::new(&at))).await?;
        ensure!(
            there,
            "{folder} is not there. Bring it back, or stop following."
        );
        let node = weak.upgrade().context("closing")?;
        let at = key.clone();
        node.list_input(move |s| s.store.follow_list(at.0, &at.1, list, &files, true))
            .await?;
        node.try_files_again().await
    }

    /// The person has seen these lists.
    pub async fn mark_folders_seen(&self, seen: Vec<(ShareKey, BlobHash)>) -> Result<()> {
        self.save_input(move |s| {
            for ((chat, share), hash) in &seen {
                s.store.list_seen(*chat, share, *hash, false)?;
            }
            Ok(())
        })
        .await
    }
}

impl KnownShare {
    /// Everything that is new to the person. Nothing if the folder itself is.
    pub fn news(&self) -> Vec<(&ListedFile, Change)> {
        match &self.seen {
            Seen::Nothing => Vec::new(),
            Seen::Files(_, seen) => compare_lists(seen, &self.files),
        }
    }
}

/// Whether a copy of this file lies outside Lalia.
pub fn is_saved(row: &FileRow) -> bool {
    matches!(row.save, Save::Done { .. })
}
