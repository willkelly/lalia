//! The lists of all shared folders. The newest one of each is always wanted, so
//! searching and what is new need nobody else (`doc/design/folders.md` 11.2).
use lalia_core::{Bytes, FileKey, film_of};
use lalia_proto::files::{ListedFile, MAX_LIST_BYTES, read_list};
use lalia_proto::folders::FolderState;
use lalia_proto::ids::MemberId;

use super::*;
use crate::sync::files::{FileState, blob};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListState {
    /// The one who shares has sent none yet.
    None,
    NotHere,
    Here,
    /// An older one is shown until the newest is here.
    Older,
    Unreadable,
}

/// What the person has seen of a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Nothing: the folder itself is new.
    Nothing,
    /// The files of this list.
    Files(BlobHash, Arc<Vec<ListedFile>>),
}

/// A folder that somebody shares now, as this device knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownShare {
    pub state: FolderState,
    pub member: MemberId,
    pub list: ListState,
    /// The list that `files` is from.
    pub shown: Option<BlobHash>,
    /// Sorted by path.
    pub files: Arc<Vec<ListedFile>>,
    /// The files of the list itself. In an own folder `files` has also the
    /// hashes of what was read since.
    pub told: Arc<Vec<ListedFile>>,
    pub seen: Seen,
    /// Lists that are here and are none.
    pub(super) bad: Option<BlobHash>,
}

struct Read {
    /// With the uses of their lists.
    shares: BTreeMap<ShareKey, (FolderState, MemberId, Vec<lalia_core::FileRow>)>,
    seen: BTreeMap<Vec<u8>, (BlobHash, bool)>,
    films: Vec<FileKey>,
}

impl State {
    /// Every folder that is shared now. Of one that is not any more, what this
    /// device wanted of it goes.
    fn read_shares(&mut self, opened: &BTreeSet<ShareKey>) -> Result<Read> {
        let trust = self.store.sync()?.shared_trust();
        let roster = trust.roster();
        let is_shared =
            |state: &FolderState| !state.stopped && roster.is_device_active(state.device);
        let mut shares = BTreeMap::new();
        let mut lists: BTreeMap<AudienceId, Vec<_>> = BTreeMap::new();
        for (chat, share, state) in self.store.shares()? {
            let member = roster.device_owner(state.device);
            let Some(member) = member.filter(|_| is_shared(&state)) else {
                continue;
            };
            if let Some(list) = state.list {
                lists.entry(chat).or_default().push((share.clone(), list));
            }
            shares.insert((chat, share), (state, member, Vec::new()));
        }
        for (chat, lists) in lists {
            let opened = opened.iter().filter(|key| key.0 == chat);
            let opened = opened.map(|key| key.1.clone()).collect();
            self.store.want_lists(chat, lists, &opened)?;
        }
        for ((chat, share), (_, _, lists)) in &mut shares {
            *lists = self.store.folder_lists(*chat, share)?;
        }
        for (chat, share) in self.store.used_shares()? {
            // Only what its entry says ends it: during a rebuild there is none.
            let state = self.store.folder(chat, &share)?;
            if state.is_some_and(|state| !is_shared(&state)) {
                self.store.leave_share(chat, &share)?;
            }
        }
        Ok(Read {
            shares,
            seen: self.store.seen_lists()?,
            films: self.store.folder_films()?,
        })
    }
}

impl Node {
    pub(in crate::sync) fn start_folder_lists(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let mut files = self.watch_files();
        let mut state = self.watch_state();
        self.tasks.spawn(async move {
            loop {
                let files_now = *files.borrow_and_update();
                let state_now = *state.borrow_and_update();
                let Some(node) = weak.upgrade() else { return };
                // `stop` wakes us too. Nothing can be tried again until
                // `go_on` wakes us with the database ready.
                if !node.files.database_stopped()
                    && let Err(error) = node.read_lists().await
                    && is_failure(&error)
                {
                    tracing::error!(?error, "read the lists of shared folders");
                }
                node.folders.has_read(state_now, files_now);
                drop(node);
                let woken = tokio::select! {
                    woken = files.changed() => woken,
                    woken = state.changed() => woken,
                };
                if woken.is_err() {
                    return;
                }
            }
        });
    }

    async fn read_lists(self: &Arc<Self>) -> Result<()> {
        let unsent: Vec<_> = {
            let view = self.folders.view();
            let unsent = view.own.iter().filter(|(_, own)| own.unsent);
            unsent.map(|(key, _)| key.clone()).collect()
        };
        for key in unsent {
            self.send_again(key);
        }
        let opened = self.folders.view().opened.clone();
        let read = self.list_input(move |s| s.read_shares(&opened)).await?;
        self.folders.has_read_shares().await;
        let mut before = self.folders.view().known.clone();
        let (mut known, mut newer) = (BTreeMap::new(), Vec::new());
        for (key, (state, member, lists)) in read.shares {
            let old = before.as_mut().and_then(|known| known.remove(&key));
            let is_own = state.device == self.local;
            // One that was shown while a newer one was missing is followed only
            // when it is the newest again.
            let was = old.as_ref().filter(|old| old.list == ListState::Here);
            let was = was.and_then(|old| old.shown);
            let mut share = self.read_newest(&key, state, member, lists, old).await?;
            let seen = read.seen.get(&key.1).copied();
            self.read_seen(&key, &mut share, seen, is_own).await?;
            if is_own {
                share.files = self.with_read(&key.1, &share.told).await?;
            }
            let is_newest = share.list == ListState::Here;
            // A folder that was not there may be back, or nobody follows it any
            // more. Only the store knows.
            let again = {
                let view = self.folders.view();
                view.follow_problems.contains_key(&key) && !view.following.contains_key(&key)
            };
            if is_newest && !is_own && (share.shown != was || again) {
                newer.push(key.clone());
            }
            known.insert(key, share);
        }
        self.publish_lists(known, &newer).await?;
        self.drop_films(read.films).await
    }

    async fn publish_lists(
        self: &Arc<Self>,
        known: BTreeMap<ShareKey, KnownShare>,
        newer: &[ShareKey],
    ) -> Result<()> {
        let changed = {
            let mut view = self.folders.view();
            let changed = view.known.as_ref() != Some(&known);
            view.known = Some(known);
            changed
        };
        for key in newer {
            self.follow_newest(key);
        }
        // Readers of the list must hear before a Get can fail or wait on a disk.
        if changed {
            self.files.view_changed();
        }
        self.follow_wishes().await
    }

    /// A film that its folder has no more goes, unless it is open here. One
    /// that is closed later goes with the next reading.
    async fn drop_films(&self, mut films: Vec<FileKey>) -> Result<()> {
        films.retain(|film| self.listed_film(film).is_none() && self.has_newest_list(film));
        if films.is_empty() {
            return Ok(());
        }
        self.list_input(move |s| {
            let open = s.files.open_films();
            films.retain(|film| !open.contains(film));
            s.store.drop_films(&films)
        })
        .await
    }

    /// Of the folder of this film.
    fn has_newest_list(&self, film: &FileKey) -> bool {
        let view = self.folders.view();
        let known = film_of(film).zip(view.known.as_ref());
        let share = known.and_then(|((share, _), known)| known.get(&(film.chat, share.to_vec())));
        share.is_some_and(|share| share.list == ListState::Here)
    }

    /// The files of the newest list, or of the last one that came.
    async fn read_newest(
        &self,
        (chat, share): &ShareKey,
        state: FolderState,
        member: MemberId,
        lists: Vec<lalia_core::FileRow>,
        old: Option<KnownShare>,
    ) -> Result<KnownShare> {
        let (mut shown, mut bad, mut files, seen) = match old {
            Some(old) => (old.shown, old.bad, old.told, old.seen),
            None => (None, None, Arc::default(), Seen::Nothing),
        };
        let newest = state.list;
        let is_newest = |hash: BlobHash| newest.is_some_and(|list| list.hash == hash);
        // The newest first, then the last one that came.
        let mut here: Vec<_> = lists
            .iter()
            .filter(|row| matches!(row.bytes, Bytes::Here | Bytes::Local))
            .map(|row| row.file.hash)
            .rev()
            .collect();
        here.sort_by_key(|&hash| !is_newest(hash));
        for hash in here {
            if shown == Some(hash) {
                break;
            }
            if bad == Some(hash) {
                continue;
            }
            let Some(bytes) = self.read_list_file(hash).await else {
                continue;
            };
            if let Some(list) = read_list(&bytes) {
                (shown, files) = (Some(hash), Arc::new(list));
                if is_newest(hash) {
                    let (chat, share) = (*chat, share.clone());
                    self.list_input(move |s| s.store.drop_older_lists(chat, &share, hash))
                        .await?;
                }
                break;
            }
            bad = Some(hash);
        }
        let list = match newest {
            None => ListState::None,
            Some(list) if shown == Some(list.hash) => ListState::Here,
            Some(list) if shown.is_none() => {
                if bad == Some(list.hash) || list.size > MAX_LIST_BYTES as u64 {
                    ListState::Unreadable
                } else {
                    ListState::NotHere
                }
            }
            Some(_) => ListState::Older,
        };
        Ok(KnownShare {
            state,
            member,
            list,
            shown,
            files: files.clone(),
            told: files,
            seen,
            bad,
        })
    }

    /// An own file is ready here as soon as it is read, before a list says so.
    async fn with_read(
        &self,
        share: &[u8],
        told: &Arc<Vec<ListedFile>>,
    ) -> Result<Arc<Vec<ListedFile>>> {
        if told.iter().all(|listed| listed.file.hash.is_some()) {
            return Ok(told.clone());
        }
        let share = share.to_vec();
        let read = self
            .list_input(move |s| s.store.shared_files(&share))
            .await?;
        let read: BTreeMap<_, _> = read.iter().map(|file| (&file.path, file)).collect();
        let mut files = told.to_vec();
        for ListedFile { file, .. } in files.iter_mut().filter(|f| f.file.hash.is_none()) {
            let read = read.get(&file.path).filter(|read| read.size == file.size);
            file.hash = read.and_then(|read| read.hash);
        }
        Ok(Arc::new(files))
    }

    /// None if it cannot be read now. What folders there are is known all the
    /// same, also if no file can be read at all.
    async fn read_list_file(&self, hash: BlobHash) -> Option<bytes::Bytes> {
        let store = match self.files.store().await {
            Ok(store) => store,
            Err(error) => {
                tracing::warn!(?error, "open the files for the list of a folder");
                return None;
            }
        };
        match store.blobs().get_bytes(blob(hash)).await {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                tracing::warn!(?error, "read the list of a folder");
                self.files.doubt(hash);
                None
            }
        }
    }

    /// The first list of a folder is seen at once: the folder is new, and not
    /// every file in it. The same holds if the last seen one is lost.
    async fn read_seen(
        &self,
        (chat, share): &ShareKey,
        known: &mut KnownShare,
        saved: Option<(BlobHash, bool)>,
        is_own: bool,
    ) -> Result<()> {
        let Some(shown) = known.shown else {
            return Ok(());
        };
        if is_own {
            known.seen = Seen::Files(shown, known.files.clone());
            return Ok(());
        }
        if let Some((hash, false)) = saved {
            if matches!(known.seen, Seen::Files(seen, _) if seen == hash) {
                return Ok(());
            }
            let files = if hash == shown {
                Some(known.files.clone())
            } else {
                let bytes = self.read_list_file(hash).await;
                bytes.and_then(|bytes| read_list(&bytes)).map(Arc::new)
            };
            if let Some(files) = files {
                known.seen = Seen::Files(hash, files);
                return Ok(());
            }
        }
        known.seen = Seen::Nothing;
        if saved.is_none_or(|(hash, _)| hash != shown) {
            let (chat, share) = (*chat, share.clone());
            self.list_input(move |s| s.store.first_seen(chat, &share, shown, saved))
                .await?;
        }
        Ok(())
    }

    /// Every folder that is shared now, with the reason why its newest list is
    /// not here. None until that is known.
    pub fn known_shares(&self) -> Option<Vec<(ShareKey, KnownShare, Option<FileState>)>> {
        let known = self.folders.view().known.clone()?;
        let chats: BTreeSet<_> = known.keys().map(|key| key.0).collect();
        let rows = self.files(&chats.into_iter().collect::<Vec<_>>());
        let of_list = |(key, share): (ShareKey, KnownShare)| {
            let lacks = matches!(share.list, ListState::NotHere | ListState::Older);
            let newest = share.state.list.filter(|_| lacks).map(|list| list.hash);
            let mut rows = rows.iter().filter(|(row, _)| {
                row.key.feature == FoldersFeature::LABEL
                    && row.key.item.starts_with(&key.1)
                    && Some(row.file.hash) == newest
            });
            let why = rows.next().map(|(_, state)| state.clone());
            (key, share, why)
        };
        Some(known.into_iter().map(of_list).collect())
    }

    /// The person looks at these folders now, and at no others.
    pub fn open_folders(&self, opened: BTreeSet<ShareKey>) {
        let news = {
            let mut view = self.folders.view();
            let news = view.opened != opened;
            view.opened = opened;
            news
        };
        if news {
            self.files.view_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::input_tests;
    use lalia_proto::chat::AuthorId;
    use lalia_proto::folders::FolderList;
    use std::task::{Context, Poll, Waker};

    fn listed(hash: Option<BlobHash>) -> KnownShare {
        let device = DeviceId::from_bytes([2; 32]);
        let files = ["get", "play"].map(|path| FolderFile {
            path: path.into(),
            size: 1,
            hash,
            date_ms: None,
        });
        let bytes = write_list(&files).unwrap();
        let files = Arc::new(read_list(&bytes).unwrap());
        let list = FolderList {
            hash: BlobHash::from_bytes(*blake3::hash(&bytes).as_bytes()),
            size: bytes.len() as u64,
            files: 2,
            bytes: 2,
            stamp_ms: 1,
        };
        KnownShare {
            state: FolderState {
                author: AuthorId::Device(device),
                device,
                name: "shared".into(),
                list: Some(list),
                stopped: false,
                stamp_ms: 0,
                newer: false,
            },
            member: MemberId::from_bytes([3; 32]),
            list: ListState::Here,
            shown: Some(list.hash),
            files: files.clone(),
            told: files,
            seen: Seen::Nothing,
            bad: None,
        }
    }

    /// While the folder for the first pick is made, the second one's
    /// owner reports a change but has not yet read the new content.
    #[tokio::test]
    async fn one_click_takes_both_files_from_the_lists_it_judged() {
        use crate::sync::relays::tests::peers;
        use lalia_proto::ids::AUDIENCE_TAG_CHANNEL;

        let dir = tempfile::tempdir().unwrap();
        let node = input_tests::open(&dir.path().join("store.db")).await;
        let mut channel = [1; 32];
        channel[0] = AUDIENCE_TAG_CHANNEL;
        let chat = AudienceId::from_bytes(channel);
        node.apply_roster(peers::roster(1, &[(1, true)], &[1]))
            .await
            .unwrap();
        node.files_ready().await.unwrap();
        let downloads = dir.path().join("downloads");
        node.start_folders(text(&downloads).unwrap().into())
            .await
            .unwrap();
        node.files_rest().await.unwrap();
        let _lists = node.hold_lists().await;
        let [a, b] = [1, 2].map(|n| (chat, vec![n; 48]));
        let hash = BlobHash::from_bytes([4; 32]);
        let both = |second| BTreeMap::from([(a.clone(), listed(Some(hash))), (b.clone(), second)]);
        node.publish_lists(both(listed(Some(hash))), &[])
            .await
            .unwrap();
        let picks = [a.clone(), b.clone()].map(|key| Pick {
            key,
            path: "get".into(),
            size: 1,
            hash: Some(hash),
        });
        let held = node.hold_clicks().await;
        let mut click = std::pin::pin!(node.get_folder_files(picks.to_vec()));
        assert!(n0_future::future::poll_once(&mut click).await.is_none());
        node.publish_lists(both(listed(None)), &[]).await.unwrap();
        assert_eq!(
            node.check_folder_picks(&picks).unwrap(),
            [PickState::Good, PickState::NotReady]
        );
        drop(held);
        let answer = click.await;
        node.lists_followed().await;
        assert!(node.stalled_work().is_empty());
        assert_eq!(node.files_due(), None);
        assert_eq!(answer.unwrap(), [PickState::Good; 2]);
        let rows = node.file_table().unwrap();
        assert_eq!(rows.len(), 2);
        for key in [a, b] {
            let row = rows
                .iter()
                .find(|r| r.key.item.starts_with(&key.1))
                .unwrap();
            assert_eq!((row.bytes, row.file.hash), (Bytes::Wanted, hash));
        }
        node.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_list_wakes_play_even_when_get_cannot_make_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let node = input_tests::open(&dir.path().join("store.db")).await;
        let downloads = dir.path().join("downloads");
        std::fs::write(&downloads, []).unwrap();
        node.start_folders(text(&downloads).unwrap().into())
            .await
            .unwrap();
        // Supply the two lists directly. No blob store runs to wake Play by chance.
        node.files_rest().await.unwrap();
        let _lists = node.hold_lists().await;
        let key = (AudienceId::from_bytes([1; 32]), b"share".to_vec());
        let known = |hash| BTreeMap::from([(key.clone(), listed(hash))]);
        let newer = std::slice::from_ref(&key);
        node.publish_lists(known(None), newer).await.unwrap();
        node.get_when_ready(key.clone(), "get".into(), true)
            .await
            .unwrap();
        let mut play = std::pin::pin!(node.wait_for_file(key.clone(), "play".into()));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(play.as_mut().poll(&mut cx).is_pending());

        let held = node.hold_clicks().await;
        let files = node.watch_files();
        let before = *files.borrow();
        let hash = BlobHash::from_bytes([4; 32]);
        let mut read = std::pin::pin!(node.publish_lists(known(Some(hash)), newer));
        assert!(read.as_mut().poll(&mut cx).is_pending());
        // Let the writer answer which files to get. Only the folder now waits.
        node.barrier().await.unwrap();
        assert!(read.as_mut().poll(&mut cx).is_pending());
        assert_eq!(node.known_shares().unwrap()[0].1, listed(Some(hash)));
        let during = *files.borrow();
        drop(held);
        let error = read.await.unwrap_err();
        let kind = error.downcast::<std::io::Error>().unwrap().kind();
        assert_eq!(kind, std::io::ErrorKind::AlreadyExists);
        let after = *files.borrow();
        node.publish_lists(known(Some(hash)), &[])
            .await
            .unwrap_err();
        let revisions = [during, after, *files.borrow()];
        let end = play.as_mut().poll(&mut cx);
        assert_eq!(revisions, [before + 1; 3], "Play: {end:?}");
        assert!(matches!(end, Poll::Ready(Ok(Waited::Ready(h))) if h == hash));
        node.shutdown().await.unwrap();
    }
}
