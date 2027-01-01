//! One device shares a folder and another one looks into it, gets files out of
//! it, follows it and sees what is new (`doc/design/folders.md` 5, 11.3 to
//! 11.6), over real nodes and real disks. What the disk holds is drawn, and the model knows it only
//! from that.
#[path = "support/film_stream.rs"]
mod film_stream;
#[allow(dead_code, reason = "used by other tests")]
#[path = "support/gated_node.rs"]
mod gated_node;
#[path = "support/late_cancel.rs"]
mod late_cancel;
#[path = "../../test_common.rs"]
mod test_common;
#[path = "support/worker.rs"]
#[allow(dead_code)]
mod worker;

use gated_node::{Device, Loss, hold_disks, network};
use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_core::Bytes;
use lalia_node::film::FilmSource;
use lalia_node::sync::files::FileState;
use lalia_node::sync::folders::observe::Watches;
use lalia_node::sync::folders::view::{Asked, Change, Order, Place, Question};
use lalia_node::sync::folders::{
    ChosenBy, FirstLook, KnownShare, ListState, Look, OwnFolder, Pick, PickState, Seen, Waited,
    is_saved,
};
use lalia_node::{
    AttachmentRef, ChatCommand, ChatFeature, ChatItemData, CommandOutcome, CommandRequest,
    FeatureLabel, FileKey, FileRow, FolderState, FoldersFeature, SignedEnvelope, WindowRow,
    folder_film, unread_film,
};
use lalia_proto::files::{FolderFile, write_list};
use lalia_proto::folders::FoldersPayload;
use lalia_proto::ids::BlobHash;
use lalia_proto::link::State;
use lalia_proto::roster::{AudienceKind, Role};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, UNIX_EPOCH};
use test_common::{TestRosterBuilder, seed_aud};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

const SHARER: u8 = 1;
const VIEWER: u8 = 2;
/// The last one does not go to the others.
const PATHS: [&str; 6] = ["a.txt", "b/c.txt", "b/d/e.txt", "b/é.txt", "f", "b/.hidden"];

/// The larger one has check values of its own.
const SIZES: [usize; 4] = [0, 1, 3, 40_000];

/// The size of each file, when it was changed, in milliseconds, and its hash.
type File = (u64, i64, [u8; 32]);
type Files = BTreeMap<String, File>;

fn roster(version: u64, sharer_is_in: bool) -> SignedEnvelope {
    people(version, sharer_is_in).sign()
}

fn people(version: u64, sharer_is_in: bool) -> TestRosterBuilder {
    let mut r = TestRosterBuilder::new(network(), 250).version(version);
    r = r.member(SHARER, Role::Member, true);
    r = r.device(SHARER, SHARER, sharer_is_in);
    r = r
        .member(VIEWER, Role::Member, true)
        .device(VIEWER, VIEWER, true);
    r = r.audience(seed_aud(1), AudienceKind::Channel, &[SHARER, VIEWER]);
    r.audiences[0].initial_name = Some("general".to_owned());
    r
}

#[derive(Clone, Copy, Debug)]
enum Op {
    /// Written with this size and content, or one of those there is gone.
    File(usize, Option<(usize, u8)>),
    /// The disk is unplugged, or plugged in again.
    Plug,
    Look,
    /// A file is written, and nobody clicks. It is written so many times more,
    /// each time before Lalia asks for it again.
    Notice {
        path: usize,
        more: usize,
        /// The last list is older than an hour.
        old_list: bool,
        /// Another file goes at the same time.
        other_goes: bool,
        /// In the end it is deleted instead of finished.
        dropped: bool,
    },
    /// The sharer looks again, and the viewer hears of it.
    Show,
    /// Two clicks, one after the other.
    LookTwice,
    /// The drive answers only when everything else is done.
    Hang,
    RestartSharer,
    RestartViewer,
    /// The viewer clicks on one of the files that they see.
    Get(usize),
    /// One that they have is changed, and they click on it again.
    GetNewer(usize),
    Cancel(usize),
    /// The viewer deletes the copy.
    Remove(usize),
    /// Or only what comes later.
    Follow(bool),
    StopFollow,
    /// The viewer has no room for files of others.
    Tight,
    /// The viewer has seen what is on the screen, or what was there before it.
    MarkSeen(bool),
    Meet,
    /// Both play one of the listed files, and the viewer leaves it open.
    Watch(usize),
    /// Somebody has asked the sharer for each file.
    Asked,
}

fn ops(tc: &TestCase) -> Vec<Op> {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    // Half of the runs are only about what the viewer takes out of it.
    let viewer = tc.draw(gs::booleans());
    let kinds: Vec<usize> = if viewer {
        vec![
            0, 0, 0, 0, 6, 11, 13, 13, 16, 16, 16, 16, 17, 17, 18, 18, 18, 20, 22, 22, 22, 22, 26,
            26, 26, 27, 27, 27, 29, 29, 30, 30, 32,
        ]
    } else {
        (0..33).chain([11, 11, 12]).collect()
    };
    let op = |_| match kinds[below(kinds.len())] {
        0..=5 => {
            let content = (below(3) > 0).then(|| (below(SIZES.len()), below(3) as u8));
            Op::File(below(PATHS.len()).min(below(PATHS.len())), content)
        }
        6 => Op::Plug,
        7 | 8 => Op::Look,
        9 => Op::LookTwice,
        10 => Op::Hang,
        11 => Op::RestartSharer,
        12 => Op::RestartViewer,
        13..=15 => Op::Get(below(PATHS.len())),
        16 => Op::Cancel(below(PATHS.len())),
        17 => Op::Remove(below(PATHS.len())),
        18 | 19 => Op::Follow(tc.draw(gs::booleans())),
        20 => Op::StopFollow,
        21 => Op::Tight,
        22..=25 => Op::Show,
        26 => Op::GetNewer(below(PATHS.len())),
        27 => Op::MarkSeen(below(4) == 0),
        28 => Op::Meet,
        29 => Op::Watch(below(PATHS.len())),
        32 => Op::Asked,
        _ => Op::Notice {
            path: below(PATHS.len() - 1),
            more: below(4).saturating_sub(1),
            old_list: tc.draw(gs::booleans()),
            other_goes: tc.draw(gs::booleans()),
            dropped: below(4) == 0,
        },
    };
    // What seldom comes about by itself is the start of some.
    let first = match below(12) {
        _ if !viewer => vec![],
        // Nobody can give the file, so it cannot be here before the click.
        0 | 1 => vec![
            Op::Meet,
            Op::Plug,
            Op::Follow(false),
            Op::Meet,
            Op::Cancel(0),
        ],
        2 => vec![Op::Meet, Op::Get(0), Op::Meet, Op::GetNewer(0)],
        3 => vec![Op::Notice {
            path: 1,
            more: 0,
            old_list: true,
            other_goes: true,
            dropped: false,
        }],
        4 => vec![
            Op::Meet,
            Op::MarkSeen(false),
            Op::File(0, Some((3, 1))),
            Op::File(1, Some((3, 2))),
            Op::Show,
            Op::MarkSeen(false),
            Op::File(0, None),
            Op::Show,
        ],
        5 => vec![
            Op::File(0, Some((3, 1))),
            // An empty folder would count as away.
            Op::File(1, Some((3, 2))),
            Op::Show,
            Op::Watch(0),
            Op::RestartViewer,
            Op::Watch(0),
            Op::File(0, None),
            Op::Show,
            Op::RestartViewer,
        ],
        // A list comes back before the one after it has arrived.
        6 => {
            let goes = |path, dropped| Op::Notice {
                path,
                more: 0,
                old_list: true,
                other_goes: true,
                dropped,
            };
            let changed = Op::File(1, Some((2, 1)));
            let follow = Op::Follow(false);
            vec![
                Op::Meet,
                follow,
                goes(2, false),
                changed,
                goes(0, true),
                Op::Show,
            ]
        }
        // Somebody asks for a file while its folder is away, and it comes back
        // as it was.
        7 => vec![Op::Plug, Op::Asked, Op::Plug, Op::Show],
        _ => vec![Op::Meet],
    };
    let later: Vec<_> = (0..below(16) + 1).map(op).collect();
    first.into_iter().chain(later).collect()
}

/// A file that the viewer asked for or that came by itself.
#[derive(Clone, Debug)]
struct Use {
    file: File,
    saved: bool,
    followed: bool,
    /// The person took the copy away.
    removed: bool,
}

/// A film with its player.
struct Film {
    key: FileKey,
    file: File,
    player: film_stream::Stream,
}

impl Film {
    async fn open(device: &Device, share: &[u8], file: File) -> Self {
        let key = folder_film(seed_aud(1), share, BlobHash::from_bytes(file.2));
        Self::open_key(device, key, file).await
    }

    async fn open_key(device: &Device, key: FileKey, file: File) -> Self {
        assert!(device.node.posted_name(&key).await.unwrap().is_some());
        let film = device.node.film_when_here(&key, 1).await.unwrap().unwrap();
        assert_eq!(film.size(), file.0);
        let player = film_stream::open(film);
        let mut film = Self { key, file, player };
        assert!(film.plays().await);
        film
    }

    /// Whether the player still gets all of it, and nothing else.
    async fn plays(&mut self) -> bool {
        let mut bytes = vec![0; usize::try_from(self.file.0).unwrap()];
        if !bytes.is_empty() {
            let mut question = 0_u64.to_le_bytes().to_vec();
            question.extend((bytes.len() as u32).to_le_bytes());
            if self.player.write_all(&question).await.is_err()
                || self.player.read_exact(&mut bytes).await.is_err()
            {
                return false;
            }
        }
        *blake3::hash(&bytes).as_bytes() == self.file.2
    }
}

struct World {
    sharer: Device,
    viewer: Device,
    base: PathBuf,
    share: Vec<u8>,
    /// What lies on the disk.
    disk: Files,
    /// So many files were written.
    written: i64,
    plugged: bool,
    /// The last look has seen what lies there now.
    looked: bool,
    /// The system tells of what changes there.
    watched: bool,
    /// What the newest list says.
    listed: Files,
    /// What any list ever said.
    ever: BTreeSet<(String, File)>,
    /// The time of the newest list. The next one always has a later one.
    sent: i64,
    /// The last list since the meeting that lacked each path. A click on a
    /// later list starts afresh.
    missed: BTreeMap<String, i64>,
    /// What the viewer knows of the newest list.
    known: Files,
    /// The names in it, also of files that are not ready.
    known_names: BTreeSet<String>,
    uses: BTreeMap<String, Use>,
    /// What the follow leaves alone, if there is one.
    follow: Option<BTreeSet<String>>,
    /// The list on the viewer's screen, and the one before it.
    screens: Vec<(BlobHash, Files)>,
    /// What stood in the list that the viewer has marked as seen.
    marked: Option<Files>,
    /// What the viewer watches.
    film: Option<Film>,
    /// The same of those that were stopped.
    stopped: Vec<BTreeSet<String>>,
    /// Asked for, and no list had them any more before they were seen here.
    gone: BTreeSet<String>,
    seen: BTreeSet<&'static str>,
}

fn nth<T>(of: &BTreeMap<String, T>, n: usize) -> Option<String> {
    let n = n.checked_rem(of.len())?;
    of.keys().nth(n).cloned()
}

fn visible(disk: &Files) -> Files {
    let shown = disk.iter().filter(|(path, _)| !path.contains("/."));
    shown.map(|(path, file)| (path.clone(), *file)).collect()
}

fn names(share: &KnownShare) -> Files {
    let files = share.files.iter().filter_map(|listed| {
        assert!(!listed.newer);
        let file = &listed.file;
        let hash = *file.hash?.as_bytes();
        Some((file.path.clone(), (file.size, file.date_ms.unwrap(), hash)))
    });
    files.collect()
}

const HOUR: u64 = 3_600_000;
const MINUTE: u64 = 60_000;

/// Until everything that the last look has found is read and told. Time goes
/// on only to what is due.
async fn settled(device: &Device) {
    loop {
        device.node.looks_end().await.unwrap();
        let Some(due) = device.node.folders_due() else {
            return;
        };
        device.advance(due.max(device.now()));
    }
}

/// The content of the list with exactly these files.
fn list_of(files: &Files) -> BlobHash {
    BlobHash::from_bytes(*blake3::hash(&list_bytes(files)).as_bytes())
}

fn list_bytes(files: &Files) -> Vec<u8> {
    let files = files.iter().map(|(path, &(size, date, hash))| FolderFile {
        path: path.clone(),
        size,
        hash: Some(BlobHash::from_bytes(hash)),
        date_ms: Some(date),
    });
    write_list(&files.collect::<Vec<_>>()).unwrap()
}

/// Until it holds. Whatever a screen shows has changed before that.
async fn until(device: &Device, mut done: impl FnMut(&Device) -> bool) {
    let mut files = device.node.watch_files();
    let mut state = device.node.watch_state();
    while !done(device) {
        tokio::select! {
            r = files.changed() => r.unwrap(),
            r = state.changed() => r.unwrap(),
        }
    }
}

async fn pass(from: &mut Device, to: &Device) {
    if let State::Waiting { due_ms } = from.contact(to) {
        from.advance(due_ms);
    }
    if let Some(dial) = from.asked(to.id) {
        dial.go(to, Loss::None).await;
    }
}

/// The share as this device has it.
fn folder(device: &Device) -> Option<FolderState> {
    let page = device.node.window::<FoldersFeature>(seed_aud(1), None, 10);
    let row = page.ok()?.rows.into_iter().next()?;
    let WindowRow::Item { view, .. } = row else {
        panic!("a damaged share")
    };
    Some(lalia_node::decode_cbor(&view.data).unwrap())
}

impl World {
    async fn new(base: &Path, profiles: &Path, first: u64) -> Self {
        let mut written = 0;
        let disk = [("a.txt", first), ("b/.hidden", 1)].map(|(path, size)| {
            written += 1;
            let file = write_at(&base.join("Films"), path, size, 0, written);
            (path.to_owned(), file)
        });
        let sharer = Device::open(SHARER, profiles).await;
        let viewer = Device::open(VIEWER, &profiles.join("other")).await;
        for device in [&sharer, &viewer] {
            device.apply(&roster(1, true)).await;
        }
        let mut world = Self {
            sharer,
            viewer,
            base: base.to_owned(),
            share: Vec::new(),
            disk: Files::from(disk),
            written,
            plugged: true,
            looked: true,
            watched: false,
            listed: BTreeMap::new(),
            ever: BTreeSet::new(),
            sent: 0,
            missed: BTreeMap::new(),
            known: BTreeMap::new(),
            known_names: BTreeSet::new(),
            uses: BTreeMap::new(),
            follow: None,
            screens: Vec::new(),
            marked: None,
            film: None,
            stopped: Vec::new(),
            gone: BTreeSet::new(),
            seen: BTreeSet::new(),
        };
        world.start().await;
        world.start_viewer().await;
        world.share().await;
        world
    }

    async fn start(&self) {
        let downloads = self.base.join("Films/Lalia");
        let downloads = downloads.to_str().unwrap().to_owned();
        self.sharer.node.start_folders(downloads).await.unwrap();
    }

    /// Where the viewer finds what came out of the folder.
    fn loaded(&self) -> PathBuf {
        self.base.join("Viewer/Lalia/Films")
    }

    async fn start_viewer(&self) {
        let downloads = self.base.join("Viewer/Lalia");
        let downloads = downloads.to_str().unwrap().to_owned();
        self.viewer.node.start_folders(downloads).await.unwrap();
    }

    async fn share(&mut self) {
        let node = self.sharer.node.clone();
        assert!(node.choose_folder(seed_aud(1), self.base.join("Films")));
        until(&self.sharer, |d| {
            !matches!(d.node.first_look(), Some(FirstLook::Looking { .. }))
        })
        .await;
        let Some(FirstLook::Reviewed(review)) = node.first_look() else {
            panic!("{:?}", node.first_look())
        };
        let shown = visible(&self.disk);
        assert_eq!((&*review.name, review.wide), ("Films", None));
        assert_eq!(review.files, shown.len() as u64);
        assert_eq!(review.bytes, shown.values().map(|file| file.0).sum::<u64>());
        // One at a time, and nobody else sees anything yet.
        assert!(!node.choose_folder(seed_aud(1), self.base.clone()));
        assert_eq!(folder(&self.sharer), None);
        let shared = node.share_folder("share".into()).await.unwrap();
        let CommandOutcome::Done {
            device, event_id, ..
        } = shared
        else {
            panic!("{shared:?}")
        };
        self.share = lalia_node::chat_item_key(lalia_node::MessageRef { device, event_id });
        self.looked().await;
        self.after_look();
    }

    fn own(&self) -> OwnFolder {
        let mut own = self.sharer.node.own_folders().unwrap();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].share.share, self.share);
        own.remove(0)
    }

    async fn looked(&self) {
        settled(&self.sharer).await;
    }

    /// Compare with the disk after a look has ended.
    fn after_look(&mut self) {
        let shown = visible(&self.disk);
        let own = self.own();
        let is_there = self.plugged && !shown.is_empty();
        (self.looked, self.watched) = (is_there, self.plugged);
        assert_eq!((own.unread, own.silent), (0, false), "{own:?}");
        assert_eq!(own.written, [""; 0]);
        assert_eq!(own.look == Look::Quiet, is_there, "{own:?}");
        assert_eq!(own.problem.is_none(), is_there, "{own:?}");
        if !is_there {
            self.seen.insert("away");
        } else if self.sent == 0 || shown != self.listed {
            self.listed = shown.clone();
            self.ever.extend(shown);
            assert!(self.stamp() > self.sent, "no new list");
            self.sent = self.stamp();
            self.list_lacks();
        } else {
            self.seen.insert("nothing new");
        }
        assert_eq!(
            self.stamp(),
            self.sent,
            "a list goes out only if it differs"
        );
        let list = folder(&self.sharer).unwrap().list.unwrap();
        assert_eq!(list.hash, list_of(&self.listed));
        assert_eq!(list.files, self.listed.len() as u64);
        assert_eq!(
            list.bytes,
            self.listed.values().map(|file| file.0).sum::<u64>()
        );
    }

    fn stamp(&self) -> i64 {
        let list = folder(&self.sharer).unwrap().list;
        list.map_or(0, |list| list.stamp_ms)
    }

    /// A list can go out between two looks, for example while a file is
    /// still being written. Read every publication from the sharer's entries.
    fn list_stamps(&self) -> BTreeMap<i64, BlobHash> {
        let mut sent = BTreeMap::new();
        let mut pages = self.sharer.node.observe_snapshot().unwrap();
        while let Some(page) = pages.next_page(1000).unwrap() {
            for entry in page.entries {
                if entry.feature == i64::from(FeatureLabel::Folders.to_tag())
                    && entry.item == self.share
                    && let FoldersPayload::List { stamp_ms, hash, .. } =
                        lalia_node::decode_cbor(&entry.payload).unwrap()
                {
                    assert_eq!(sent.insert(stamp_ms, hash), None);
                }
            }
        }
        sent
    }

    // The same content can be published again. Count only publications
    // up to the signed entry the viewer knew at the time.
    fn shown_at(sent: &BTreeMap<i64, BlobHash>, known: KnownShare) -> i64 {
        let latest = known.state.list.unwrap();
        assert_eq!(sent.get(&latest.stamp_ms), Some(&latest.hash));
        let shown = known.shown.unwrap();
        sent.range(..=latest.stamp_ms)
            .rev()
            .find_map(|(&stamp, &hash)| (hash == shown).then_some(stamp))
            .unwrap_or_else(|| panic!("unknown list {shown:?} at {latest:?}: {sent:?}"))
    }

    fn check_list_order(&self, before: KnownShare, after: KnownShare) {
        let sent = self.list_stamps();
        let was = Self::shown_at(&sent, before);
        let is = Self::shown_at(&sent, after);
        assert!(is >= was, "an older list is back: {was} -> {is}, {sent:?}");
    }

    fn known(&self) -> Option<KnownShare> {
        let known = self.viewer.node.known_shares()?;
        assert!(known.len() <= 1);
        let ((_, share), known, _) = known.into_iter().next()?;
        assert_eq!(share, self.share);
        Some(known)
    }

    /// What the viewer has heard changes what it wants.
    fn follow_list(&mut self) {
        self.known.clone_from(&self.listed);
        self.known_names = self.listed.keys().cloned().collect();
        let listed = &self.listed;
        self.uses.retain(|path, of| {
            let now = listed.get(path);
            if let Some(now) = now.filter(|_| !of.saved) {
                of.file = *now;
            }
            if !of.saved && now.is_none() {
                self.gone.insert(path.clone());
            }
            of.saved || now.is_some()
        });
        let Some(skip) = &self.follow else { return };
        for (path, file) in listed {
            if !skip.contains(path) && !self.uses.contains_key(path) {
                let of = Use {
                    file: *file,
                    saved: false,
                    followed: true,
                    removed: false,
                };
                self.uses.insert(path.clone(), of);
            }
        }
    }

    /// Whether the viewer has every file that somebody can give, and nothing
    /// that nobody wanted.
    fn has_all(&self) -> bool {
        let can_give = self.looked && self.plugged;
        let uses = self.viewer.node.folder_uses();
        let has = |(path, of): (&String, &Use)| {
            let key = ((seed_aud(1), self.share.clone()), path.clone());
            let now = uses.get(&key).map(|(row, _)| row);
            let ended = || self.may_have_ended(path, of);
            now.map_or_else(ended, |row| {
                let hash = *row.file.hash.as_bytes();
                // It was saved just before it was changed, and a copy stays.
                let is_older = !of.saved && is_saved(row) && of.file.2 != hash;
                is_older || of.file.2 == hash && (is_saved(row) || !can_give)
            })
        };
        // What is no longer listed goes a moment after the new list is here.
        let is_wanted = |((_, path), (row, _)): (&(_, String), &(FileRow, _))| {
            is_saved(row) || self.uses.contains_key(path)
        };
        self.uses.iter().all(has) && uses.iter().all(is_wanted)
    }

    /// Compare the viewer's disk with the model.
    fn after_meet(&mut self) {
        let uses = self.viewer.node.folder_uses();
        for ((_, path), (row, _)) in &uses {
            let size = row.file.size;
            let hash = *row.file.hash.as_bytes();
            let was_listed = self
                .ever
                .iter()
                .find(|(listed, file)| listed == path && (file.0, file.2) == (size, hash));
            let Some((_, was_listed)) = was_listed else {
                panic!("{path} was never offered like that")
            };
            let of = self.uses.entry(path.clone()).or_insert_with(|| {
                // It was here before the list came that does not have it.
                let mut follows = self.follow.iter().chain(&self.stopped);
                let followed = follows.any(|skip| !skip.contains(path));
                let is_asked = followed || self.gone.contains(path);
                assert!(is_asked && is_saved(row), "nobody asked for {path}");
                Use {
                    file: *was_listed,
                    saved: false,
                    followed,
                    removed: false,
                }
            });
            if !is_saved(row) || of.removed {
                continue;
            }
            let lalia_core::Save::Done { folder, name } = &row.save else {
                unreachable!()
            };
            if !of.saved {
                of.file = *was_listed;
            }
            let copy = fs::read(Path::new(folder).join(name)).unwrap();
            assert_eq!(*blake3::hash(&copy).as_bytes(), of.file.2, "{path}");
            of.saved = true;
            self.seen
                .insert(if of.followed { "came by itself" } else { "got" });
            if path.contains('/') {
                self.seen.insert("a file in a folder");
            }
        }
    }

    fn list_lacks(&mut self) {
        // The viewer can still click on any earlier list, even one the
        // model has not heard from the viewer yet.
        for (path, _) in &self.ever {
            if !self.listed.contains_key(path) {
                self.missed.insert(path.clone(), self.sent);
            }
        }
    }

    /// The click on it may have ended with a list that did not have it, also
    /// when the newest one has it again. A follow would bring it back.
    fn may_have_ended(&self, path: &str, of: &Use) -> bool {
        let is_followed = self
            .follow
            .as_ref()
            .is_some_and(|skip| !skip.contains(path));
        !of.saved && !is_followed && self.missed.contains_key(path)
    }

    async fn meet(&mut self) {
        self.viewer.knows(&self.sharer);
        let mut files = self.viewer.node.watch_files();
        self.follow_list();
        loop {
            pass(&mut self.sharer, &self.viewer).await;
            pass(&mut self.viewer, &self.sharer).await;
            if let Some(due) = self.viewer.node.files_due() {
                self.viewer.advance(due.max(self.viewer.now()));
            }
            self.viewer.node.files_loaded().await.unwrap();
            let sent = folder(&self.sharer);
            let known = self.known();
            let shown = known.is_some_and(|known| {
                Some(&known.state) == sent.as_ref()
                    && known.list == ListState::Here
                    && known.shown == sent.as_ref().and_then(|sent| Some(sent.list?.hash))
            });
            if shown && self.has_all() {
                break;
            }
            tokio::select! {
                () = self.sharer.changed() => {}
                () = self.viewer.changed() => {}
                r = files.changed() => r.unwrap(),
            }
        }
        assert_eq!(names(&self.known().unwrap()), self.listed);
        self.seen.insert("shown to the other");
        let here = self.viewer.node.folder_uses();
        let is_here = |path: &str| here.keys().any(|(_, here)| here == path);
        for path in std::mem::take(&mut self.missed).into_keys() {
            // One that was saved must be here, as the loop has asked.
            if !is_here(&path) && self.uses.remove(&path).is_some() {
                self.seen.insert("a click ended by a list in between");
            }
        }
        self.after_meet();
        if let Some(film) = &mut self.film {
            // Whatever has become of the file, and whatever room there is.
            assert!(film.plays().await);
            if !self.listed.values().any(|file| file.2 == film.file.2) {
                self.seen.insert("a film that is no longer listed");
            }
        }
        // Files on their way would come while this looks.
        if self.looked && self.plugged {
            self.look_at_views().await;
        }
    }

    /// Compare what the viewer's screen shows with the model.
    async fn look_at_views(&mut self) {
        let node = &self.viewer.node;
        let view = |place, not_here, order, words: &str| Asked {
            question: Question {
                place,
                share: Some((seed_aud(1), self.share.clone())),
                path: String::new(),
                words: words.to_owned(),
                kind: None,
                not_here,
                order,
                descending: true,
            },
            limit: 500,
        };
        node.lists_read().await.unwrap();
        // Only the newest question of a view is answered at the end.
        for words in ["a", "É.TXT"] {
            node.show_folder_views(BTreeMap::from([
                ("new".into(), view(Place::WhatsNew, false, Order::Name, "")),
                ("wanted".into(), view(Place::All, true, Order::Size, "")),
                ("here".into(), view(Place::Here, false, Order::Name, "")),
                ("words".into(), view(Place::All, false, Order::Name, words)),
            ]));
        }
        node.views_answered().await.unwrap();
        let answers = node.folder_answers();
        let rows = |name: &str| {
            let rows = answers[name].rows.iter();
            rows.map(|row| row.file.path.clone()).collect::<Vec<_>>()
        };

        let shown = self.known().unwrap().shown.unwrap();
        for answer in answers.values() {
            assert!(!answer.gone && answer.missing.is_empty());
            assert_eq!(answer.lists, [((seed_aud(1), self.share.clone()), shown)]);
        }
        if self.screens.last().is_none_or(|(list, _)| *list != shown) {
            self.screens.push((shown, self.listed.clone()));
        }

        let mut words: Vec<_> = self.listed.keys().cloned().collect();
        words.retain(|path| path.ends_with("é.txt"));
        assert_eq!(rows("words"), words);

        let mut wanted: Vec<_> = self.listed.iter().collect();
        let uses = node.folder_uses().into_iter();
        let uses: BTreeMap<_, _> = uses.map(|((_, path), (row, _))| (path, row)).collect();
        wanted.retain(|(path, file)| {
            let row = uses.get(*path);
            !row.is_some_and(|row| is_saved(row) && *row.file.hash.as_bytes() == file.2)
        });
        wanted.sort_by_key(|(_, file)| std::cmp::Reverse(file.0));
        let sizes: Vec<_> = answers["wanted"].rows.iter().map(|r| r.file.size).collect();
        assert_eq!(sizes, wanted.iter().map(|w| w.1.0).collect::<Vec<_>>());
        let can_get = wanted.iter().filter(|(path, _)| {
            // A file that is wanted follows its path to a new content.
            uses.get(*path).is_none_or(is_saved)
        });
        assert_eq!(answers["wanted"].can_get, can_get.count());

        let here: BTreeSet<_> = rows("here").into_iter().collect();
        assert_eq!(here, uses.into_keys().collect());

        let new = &answers["new"];
        let folders: Vec<_> = new.folders.iter().map(|f| (f.first, f.files)).collect();
        let changes = new.rows.iter().map(|row| (&*row.file.path, row.change));
        let Some(marked) = &self.marked else {
            assert_eq!(folders, [(true, self.listed.len())]);
            assert_eq!(changes.count(), 0);
            return;
        };
        assert_eq!(folders, []);
        let all: BTreeSet<_> = marked.keys().chain(self.listed.keys()).collect();
        let expected = all.into_iter().filter_map(|path| {
            let change = match (marked.get(path), self.listed.get(path)) {
                (Some(old), Some(now)) if old.2 == now.2 => return None,
                (Some(_), Some(_)) => Change::Changed,
                (None, _) => Change::Added,
                (_, None) => Change::Gone,
            };
            Some((&**path, Some(change)))
        });
        let expected: BTreeMap<_, _> = expected.collect();
        assert_eq!(changes.collect::<BTreeMap<_, _>>(), expected);
        let kinds = expected.values().map(|change| match change {
            Some(Change::Added) => "added",
            Some(Change::Changed) => "changed",
            Some(Change::Gone) | None => "taken away",
        });
        self.seen.extend(kinds);
    }

    /// The person marks the list that they see. One that came since stays new.
    /// One that is replaced can be marked only while Lalia still has it.
    async fn mark_seen(&mut self, too_late: bool) {
        let back = 1 + usize::from(too_late);
        let Some(at) = self.screens.len().checked_sub(back) else {
            return;
        };
        let (list, files) = self.screens[at].clone();
        let is_shown = |world: &Self| world.known().is_some_and(|known| known.shown == Some(list));
        let was_shown = is_shown(self);
        let marks = vec![((seed_aud(1), self.share.clone()), list)];
        self.viewer.node.mark_folders_seen(marks).await.unwrap();
        self.viewer.node.files_loaded().await.unwrap();
        self.viewer.node.lists_read().await.unwrap();
        let seen = self.known().map(|known| known.seen);
        let is_marked = matches!(seen, Some(Seen::Files(seen, _)) if seen == list);
        // A newer one may have come just before the click.
        if is_marked || was_shown && is_shown(self) {
            self.marked = Some(files);
        }
    }

    /// The lists stay, although nothing has room.
    async fn collect(&mut self) {
        self.meet().await;
        let node = &self.viewer.node;
        node.set_file_limit(Some(0)).await.unwrap();
        // The app has no store before it needs one.
        if let Some(stored) = node.stored_files().await.unwrap() {
            let list = folder(&self.viewer).unwrap().list.unwrap();
            assert!(stored.contains(&list.hash), "a needed list went");
            self.seen.insert("no room for others");
        }
    }

    /// Another folder is looked through, and not shared.
    async fn choose_another(&self) {
        let node = &self.sharer.node;
        let other = self.base.join("Other");
        write(&other, "x.txt", 1);
        assert!(node.choose_folder(seed_aud(1), other));
        until(&self.sharer, |d| {
            matches!(d.node.first_look(), Some(FirstLook::Reviewed(_)))
        })
        .await;
        node.cancel_choice().await.unwrap();
        assert_eq!(node.first_look(), None);
    }

    /// The viewer may have heard of a newer list by itself.
    fn hear(&mut self) -> Option<KnownShare> {
        let known = self.known()?;
        self.known = names(&known);
        let names = known.files.iter().map(|listed| listed.file.path.clone());
        self.known_names = names.collect();
        for (path, file) in &self.known {
            assert!(self.ever.contains(&(path.clone(), *file)), "{path}");
        }
        Some(known)
    }

    async fn get_nth(&mut self, n: usize) {
        let shown = self.hear();
        let Some(path) = nth(&self.known, n) else {
            return;
        };
        // Taken leaves the old click in force. For a new one only lists
        // after the one on the screen can end it, even if already sent.
        if self.get(&path).await == Some(PickState::Good)
            && let Some(&last) = self.missed.get(&path)
            && let Some(shown) = shown
            && last <= Self::shown_at(&self.list_stamps(), shown)
        {
            self.missed.remove(&path);
        }
    }

    /// The click on a file, as the viewer sees it.
    async fn get(&mut self, path: &str) -> Option<PickState> {
        let file = self.known.get(path).copied()?;
        let pick = Pick {
            key: (seed_aud(1), self.share.clone()),
            path: path.to_owned(),
            size: file.0,
            hash: Some(BlobHash::from_bytes(file.2)),
        };
        let taken = self.uses.get(path).is_some_and(|of| of.file.2 == file.2);
        // It may be on its way by itself, or have come before the follow ended.
        let mut follows = self.follow.iter().chain(&self.stopped);
        let comes = !self.uses.contains_key(path) && follows.any(|skip| !skip.contains(path));
        let got = self.viewer.node.get_folder_files(vec![pick]).await.unwrap();
        let was_taken = got == [PickState::Taken];
        assert!(was_taken || got == [PickState::Good], "{path} {got:?}");
        // What is on its way takes the newest version by itself.
        let on_way = self.uses.get(path).filter(|of| !of.saved);
        let on_way = on_way.map(|of| of.followed);
        let may_differ = comes || on_way.is_some();
        assert!(was_taken == taken || may_differ, "{path} {got:?}");
        // A follow can still be waiting to ask for this file. If Get won
        // the race, the click survives Stop following.
        if taken && was_taken {
            return Some(got[0]);
        }
        if self.uses.get(path).is_some_and(|of| of.saved) {
            self.seen.insert("a newer version");
        }
        let of = Use {
            file,
            saved: false,
            followed: was_taken && on_way.unwrap_or(true),
            removed: false,
        };
        self.uses.insert(path.to_owned(), of);
        Some(got[0])
    }

    async fn cancel(&mut self, path: &str) {
        self.viewer.node.files_loaded().await.unwrap();
        let key = ((seed_aud(1), self.share.clone()), path.to_owned());
        let Some((row, _)) = self.viewer.node.folder_uses().remove(&key) else {
            return;
        };
        self.viewer.node.cancel_file(row.key).await.unwrap();
        let now = self.viewer.node.file_table().unwrap();
        // It may have been on its way here without a meeting.
        if self.uses.get(path).is_none_or(|of| !of.saved)
            && !now.iter().any(|now| now.file == row.file && is_saved(now))
        {
            self.uses.remove(path);
            if let Some(skip) = &mut self.follow {
                skip.insert(path.to_owned());
                self.seen.insert("cancelled while followed");
            }
        }
    }

    async fn watch(&mut self, n: usize) {
        self.meet().await;
        let Some(path) = nth(&self.listed, n).filter(|_| self.looked && self.plugged) else {
            return;
        };
        let file = self.listed[&path];
        // Meet waits for the viewer's list. After a restart the sharer's
        // screen may not have the row to click yet.
        self.sharer.node.lists_read().await.unwrap();
        for device in [&self.sharer, &self.viewer] {
            let film = Film::open(device, &self.share, file);
            self.film = Some(worker::waits("a click on Play", film).await);
        }
        self.seen.insert("watched");
        // Nothing of it counts as chosen, or is saved.
        self.meet().await;
    }

    /// The viewer has closed it. It goes with its file, but its room does not.
    async fn after_film(&mut self, film: &FileKey) {
        let node = &self.viewer.node;
        assert!(!node.is_film_over(film).await.unwrap());
        let known = self.known().unwrap();
        let mut files = known.files.iter().filter(|listed| !listed.newer);
        let is_listed = files.any(|listed| {
            *film == {
                let hash = listed.file.hash.unwrap_or(BlobHash::from_bytes([0; 32]));
                folder_film(seed_aud(1), &self.share, hash)
            }
        });
        if known.list != ListState::Here {
            return;
        }
        let rows = node.file_table().unwrap();
        let is_kept = rows.iter().any(|row| row.key == *film);
        assert_eq!(node.may_play(film).await.unwrap(), is_listed);
        if !is_listed {
            // As after a click on Cancel: nothing of it is left, and I stay.
            assert!(!is_kept, "a film nobody has");
            self.seen.insert("a film went with its file");
        } else if node.file_room().await.unwrap().0 != Some(0) {
            assert!(is_kept, "a film that is still there was forgotten");
            self.seen.insert("a film stayed");
        }
    }

    fn write(&mut self, path: &str, size: usize) {
        self.written += 1;
        let root = self.base.join("Films");
        let file = write_at(&root, path, size as u64, 0, self.written);
        self.disk.insert(path.to_owned(), file);
        self.looked = false;
    }

    /// What the newest list of the sharer says of a file.
    async fn told(&self, path: &str) -> Option<(u64, Option<BlobHash>)> {
        self.sharer.node.lists_read().await.unwrap();
        let known = self.sharer.node.known_shares().unwrap().remove(0).1;
        let mut files = known.told.iter().map(|listed| &listed.file);
        let file = files.find(|file| file.path == path)?;
        Some((file.size, file.hash))
    }

    /// The system tells of a new file, and it goes to the others by itself when
    /// nobody writes into it any more.
    async fn notice(&mut self, op: Op) {
        let Op::Notice {
            path,
            more,
            old_list,
            other_goes,
            dropped,
        } = op
        else {
            return;
        };
        let path = PATHS[path];
        // The system may have told of what was written before.
        settled(&self.sharer).await;
        if self.stamp() != self.sent {
            let shown = visible(&self.disk);
            let list = folder(&self.sharer).unwrap().list.unwrap();
            assert_eq!(list.hash, list_of(&shown), "a list of something else");
            self.ever.extend(shown.clone());
            (self.sent, self.listed) = (self.stamp(), shown);
            self.list_lacks();
        }
        if old_list {
            for device in [&self.sharer, &self.viewer] {
                device.wall_goes_on(HOUR as i64);
            }
        }
        // An hour can also have gone by before, without a new list.
        let age = self.sharer.wall_now() - self.stamp();
        let rest = HOUR.saturating_sub(age.max(0) as u64);
        let other = visible(&self.disk).into_keys().find(|other| other != path);
        if let Some(other) = other.filter(|_| other_goes) {
            fs::remove_file(self.base.join("Films").join(&other)).unwrap();
            self.disk.remove(&other);
        }
        let before = self.told(path).await;
        let began = self.sharer.now();
        let mut times = vec![(began, self.stamp())];
        self.write(path, 5);
        self.sharer.node.folder_noticed().await;
        for n in 0..=more {
            let Some(due) = self.sharer.node.folders_due() else {
                break;
            };
            self.sharer.advance(due.max(self.sharer.now()));
            self.sharer.node.looks_end().await.unwrap();
            times.push((self.sharer.now(), self.stamp()));
            if self.own().written == [path] {
                let told = self.told(path).await;
                let old = before.map(|(size, _)| (size, None));
                assert!(told == before || told == old, "{told:?}, not {before:?}");
                self.seen.insert("still being written");
            }
            if n < more {
                self.write(path, 6 + n);
            }
        }
        if dropped {
            fs::remove_file(self.base.join("Films").join(path)).unwrap();
            self.disk.remove(path);
        }
        if visible(&self.disk).is_empty() {
            settled(&self.sharer).await;
            times.push((self.sharer.now(), self.stamp()));
            let own = self.own();
            assert_eq!(own.look, Look::Away, "{own:?}");
            assert_eq!((own.unread, &*own.written), (0, &[][..]), "{own:?}");
            // The system still tells of what comes into it.
            self.write(path, 9);
            self.sharer.node.folder_noticed().await;
        }
        let shown = visible(&self.disk);
        loop {
            settled(&self.sharer).await;
            times.push((self.sharer.now(), self.stamp()));
            let list = folder(&self.sharer).unwrap().list.unwrap();
            if list.hash == list_of(&shown) {
                break;
            }
            self.sharer.node.folder_noticed().await;
        }
        let took = self.sharer.now() - began;
        assert!(
            took <= HOUR + (more as u64 + 8) * MINUTE,
            "{op:?}: {took} ms, clock and list stamps {times:?}"
        );
        if dropped {
            self.seen.insert("gone before it was finished");
        } else if rest > MINUTE {
            assert!(took >= rest, "a list went out {took} ms after another one");
            self.seen.insert("noticed, and waited for the hour");
        } else if more == 0 {
            // Together with the end of the other file.
            assert!(took <= 3 * MINUTE, "{took} ms for one new file");
            self.seen.insert("noticed, and told at once");
        }
        self.after_look();
    }

    async fn step(&mut self, op: Op) {
        let films = self.base.join("Films");
        let away = self.base.join("unplugged");
        let chat = seed_aud(1);
        match op {
            Op::File(at, size) => {
                let root = if self.plugged { films } else { away };
                let path = PATHS[at];
                match size {
                    Some((size, content)) => {
                        self.written += 1;
                        let size = SIZES[size] as u64;
                        let file = write_at(&root, path, size, content, self.written);
                        self.disk.insert(path.to_owned(), file);
                        self.looked = false;
                    }
                    None => {
                        let Some(path) = nth(&self.disk, at) else {
                            return;
                        };
                        self.disk.remove(&path);
                        fs::remove_file(root.join(path)).unwrap();
                        self.looked = false;
                    }
                }
            }
            Op::Plug => {
                let (from, to) = if self.plugged {
                    (films, away)
                } else {
                    (away, films)
                };
                fs::rename(from, to).unwrap();
                self.plugged = !self.plugged;
                (self.looked, self.watched) = (false, false);
            }
            Op::Notice { .. } => {
                if self.watched {
                    self.notice(op).await;
                }
            }
            Op::Look | Op::LookTwice | Op::Show => {
                for _ in 0..1 + usize::from(matches!(op, Op::LookTwice)) {
                    self.sharer.node.look_again((chat, self.share.clone()));
                }
                self.looked().await;
                self.after_look();
                if matches!(op, Op::Show) {
                    self.meet().await;
                }
            }
            Op::Hang => {
                let answers = self.sharer.node.hold_next_look();
                self.sharer.node.look_again((chat, self.share.clone()));
                self.sharer.node.look_is_held().await;
                assert_eq!(self.own().look, Look::Looking { files: 0 });
                assert_eq!(self.stamp(), self.sent, "a drive that is gone");
                self.sharer.node.look_again((chat, self.share.clone()));
                let other = self.choose_another();
                worker::waits("another folder is looked through while one hangs", other).await;
                assert_eq!(self.own().look, Look::Looking { files: 0 });
                answers.send(()).unwrap();
                self.looked().await;
                self.after_look();
                self.seen.insert("hung");
            }
            Op::RestartSharer => {
                self.sharer.restart().await;
                self.start().await;
                self.looked().await;
                self.after_look();
                self.seen.insert("restart");
            }
            Op::RestartViewer => {
                let film = self.film.take().map(|film| film.key);
                let before = self.known().filter(|known| known.shown.is_some());
                self.viewer.restart().await;
                self.start_viewer().await;
                let mut files = self.viewer.node.watch_files();
                self.viewer.node.lists_read().await.unwrap();
                // Another one may have come just before the restart.
                while before.is_some() && self.known().is_none_or(|known| known.shown.is_none()) {
                    files.changed().await.unwrap();
                }
                self.viewer.node.lists_read().await.unwrap();
                if let Some(before) = before {
                    self.check_list_order(before, self.known().unwrap());
                    self.seen.insert("a list shown again");
                }
                if let Some(film) = film {
                    self.after_film(&film).await;
                }
            }
            Op::Get(n) => {
                self.viewer.node.files_loaded().await.unwrap();
                self.get_nth(n).await;
            }
            Op::GetNewer(n) => {
                let Some(path) = nth(&self.uses, n).filter(|_| self.plugged) else {
                    return;
                };
                self.written += 1;
                let size = 10 + self.written as u64;
                let file = write_at(&films, &path, size, 0, self.written);
                self.disk.insert(path.clone(), file);
                self.sharer.node.look_again((chat, self.share.clone()));
                self.looked().await;
                self.after_look();
                self.meet().await;
                self.get(&path).await;
                self.meet().await;
            }
            Op::Cancel(n) => {
                // One that is still on its way, if there is any.
                let mut waits = self.uses.clone();
                waits.retain(|_, of| !of.saved);
                if let Some(path) = nth(&waits, n).or_else(|| nth(&self.uses, n)) {
                    self.cancel(&path).await;
                }
            }
            Op::Remove(n) => {
                let Some(path) = nth(&self.uses, n) else {
                    return;
                };
                let copy = self.loaded().join(&path);
                if let Some(of) = self.uses.get_mut(&path)
                    && of.saved
                    && !of.removed
                {
                    of.removed = true;
                    if copy.exists() {
                        fs::remove_file(copy).unwrap();
                        self.seen.insert("a copy was removed");
                    }
                }
            }
            Op::Follow(only_later) => {
                self.hear();
                if self.known_names.is_empty() || self.follow.is_some() {
                    return;
                }
                let key = (chat, self.share.clone());
                let node = &self.viewer.node;
                let followed = node.follow_folder(key, String::new(), only_later);
                followed.await.unwrap();
                let skip = self.known_names.iter().filter(|_| only_later);
                self.follow = Some(skip.cloned().collect());
                if self.known == self.listed {
                    self.follow_list();
                }
            }
            Op::StopFollow => {
                let Some(skip) = self.follow.take() else {
                    return;
                };
                self.stopped.push(skip);
                let node = &self.viewer.node;
                let key = (chat, self.share.clone());
                assert_eq!(node.follows().unwrap().len(), 1);
                node.stop_follow(key, String::new()).await.unwrap();
                assert_eq!(node.follows().unwrap(), []);
                self.uses.retain(|_, of| of.saved || !of.followed);
                self.seen.insert("no longer followed");
            }
            Op::Tight => self.collect().await,
            Op::MarkSeen(too_late) => self.mark_seen(too_late).await,
            Op::Meet => self.meet().await,
            Op::Watch(n) => self.watch(n).await,
            Op::Asked => self.sharer.node.look_at_files().await.unwrap(),
        }
    }

    /// The other one has heard of the end.
    async fn until_stopped(&mut self) {
        while !folder(&self.viewer).unwrap().stopped {
            pass(&mut self.sharer, &self.viewer).await;
            pass(&mut self.viewer, &self.sharer).await;
            tokio::select! {
                () = self.sharer.changed() => {}
                () = self.viewer.changed() => {}
            }
        }
    }

    /// It ends for both: by the click of the sharer, or with the device.
    async fn end(mut self, stopped: bool) -> BTreeSet<&'static str> {
        self.meet().await;
        if stopped {
            let (chat, share) = (seed_aud(1), self.share.clone());
            let node = self.sharer.node.clone();
            node.stop_folder(chat, share, "stop".into()).await.unwrap();
            assert_eq!(node.own_folders().unwrap(), []);
            // Nothing is kept or given for it any more.
            assert_eq!(node.file_table().unwrap(), []);
            // Of the folder itself nothing is changed.
            let root = if self.plugged { "Films" } else { "unplugged" };
            for (path, file) in &self.disk {
                let now = on_disk(&self.base.join(root).join(path));
                assert_eq!(now, *file);
            }
        } else {
            let rows = |device: &Device| {
                let channels = device
                    .node
                    .channels(&[seed_aud(1)], |_| Default::default())
                    .unwrap();
                (channels.tokens[&seed_aud(1)], folder(device))
            };
            let (token, share) = rows(&self.viewer);
            self.viewer.apply(&roster(2, false)).await;
            let (now, same) = rows(&self.viewer);
            // No entry has changed, but the app must read the row again: it
            // says that the folder is gone.
            assert_eq!(same, share);
            assert_ne!(now, token);
            self.seen.insert("device removed");
        }
        if stopped {
            self.until_stopped().await;
        }
        self.viewer.node.lists_read().await.unwrap();
        assert_eq!(self.known(), None);
        assert_eq!(self.viewer.node.folder_uses(), BTreeMap::new());
        assert_eq!(self.viewer.node.follows().unwrap(), []);
        if let Some(mut film) = self.film.take() {
            let node = &self.viewer.node;
            let gone = worker::waits("the end of a film", node.film_gone(&film.key, None)).await;
            gone.unwrap();
            assert_eq!(node.posted_name(&film.key).await.unwrap(), None);
            assert!(node.is_film_over(&film.key).await.unwrap());
            assert!(film.file.0 == 0 || !film.plays().await);
            self.seen.insert("a film ended");
        }
        // What was saved stays with the person.
        for (path, of) in self.uses.iter().filter(|(_, of)| of.saved && !of.removed) {
            let above = self.loaded().join(path);
            let copies = fs::read_dir(above.parent().unwrap()).unwrap();
            let mut copies = copies.map(|copy| fs::read(copy.unwrap().path()));
            let kept = copies
                .any(|copy| copy.is_ok_and(|copy| *blake3::hash(&copy).as_bytes() == of.file.2));
            assert!(kept, "the copy of {path} is gone");
        }
        worker::shutdown(&self.sharer.node, "sharer").await;
        worker::shutdown(&self.viewer.node, "viewer").await;
        self.seen
    }
}

/// Its name must not begin with a dot, or the folder counts as hidden.
fn place() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("lalia").tempdir().unwrap()
}

fn on_disk(file: &Path) -> File {
    let meta = fs::metadata(file).unwrap();
    let time = meta.modified().unwrap().duration_since(UNIX_EPOCH);
    let hash = *blake3::hash(&fs::read(file).unwrap()).as_bytes();
    let time = time.unwrap().as_millis().try_into().unwrap();
    (meta.len(), time, hash)
}

fn write(root: &Path, path: &str, size: u64) -> File {
    write_at(root, path, size, 0, 0)
}

/// Each time another second, or a quick change could keep the old time.
fn write_at(root: &Path, path: &str, size: u64, content: u8, second: i64) -> File {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, vec![content; size as usize]).unwrap();
    let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + second as u64);
    let opened = fs::File::options().write(true).open(&file).unwrap();
    opened.set_modified(time).unwrap();
    on_disk(&file)
}

/// A failed history may leave too few descriptors for the next one to open
/// its store. Keep the first counts, before shrinking can hide the cause.
#[cfg(target_os = "linux")]
struct Descriptors;

#[cfg(target_os = "linux")]
impl Descriptors {
    fn limits() -> &'static str {
        static LIMITS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        LIMITS.get_or_init(|| {
            let limits = fs::read_to_string("/proc/self/limits").unwrap_or_default();
            let soft = limits
                .lines()
                .find_map(|line| line.strip_prefix("Max open files"))
                .and_then(|line| line.split_whitespace().next())
                .unwrap_or("unknown");
            let instances = fs::read_to_string("/proc/sys/fs/inotify/max_user_instances")
                .unwrap_or_else(|_| "unknown".into());
            let instances = instances.trim();
            format!("open soft limit {soft}, inotify limit per user {instances}")
        })
    }
}

#[cfg(target_os = "linux")]
impl Drop for Descriptors {
    fn drop(&mut self) {
        static FIRST: std::sync::Once = std::sync::Once::new();
        if std::thread::panicking() {
            FIRST.call_once(|| {
                let limits = Self::limits();
                let entries = match fs::read_dir("/proc/self/fd") {
                    Ok(entries) => entries,
                    Err(e) => return eprintln!("cannot count open files: {e}; {limits}"),
                };
                let (mut open, mut watches) = (0_usize, 0);
                for entry in entries.flatten() {
                    open += 1;
                    let target = fs::read_link(entry.path());
                    if target.is_ok_and(|p| p == Path::new("anon_inode:inotify")) {
                        watches += 1;
                    }
                }
                // Leave out this reading of /proc/self/fd.
                let count = open.saturating_sub(1);
                eprintln!("after the failed history: {count} open, {watches} inotify; {limits}");
            });
        }
    }
}

#[test]
fn a_folder_is_shared_looked_at_and_stopped() {
    #[cfg(target_os = "linux")]
    Descriptors::limits();
    let seed = std::env::var("HEGEL_SEED")
        .ok()
        .map_or_else(|| RandomState::new().hash_one(0), |s| s.parse().unwrap());
    eprintln!("a_folder_is_shared_looked_at_and_stopped: HEGEL_SEED={seed}");
    let mut counts = BTreeMap::<_, u64>::new();
    Hegel::new(|tc: TestCase| {
        let first = tc.draw(gs::integers::<u64>().max_value(3));
        let ops = ops(&tc);
        let stopped = tc.draw(gs::booleans());
        eprintln!("folder {first} {ops:?} {stopped}");
        let (base, profiles) = (place(), place());
        fs::create_dir(profiles.path().join("other")).unwrap();
        let base = fs::canonicalize(base.path()).unwrap();
        // What Lalia saved in the middle of it stays private.
        write(&base.join("Films/Lalia"), "from a private chat.txt", 5);
        let mut seen = BTreeSet::new();
        worker::run_history(async {
            #[cfg(target_os = "linux")]
            let _descriptors = Descriptors;
            let mut world = World::new(&base, profiles.path(), first).await;
            for op in &ops {
                world.step(*op).await;
            }
            seen = world.end(stopped).await;
        });
        for event in seen {
            *counts.entry(event).or_default() += 1;
        }
    })
    .settings(Settings::new().test_cases(250).seed(Some(seed)))
    .run();
    eprintln!("folders {counts:?}");
    let expected = [
        "a copy was removed",
        "a file in a folder",
        "a list shown again",
        "a film ended",
        "a film stayed",
        "a film that is no longer listed",
        "a film went with its file",
        "a newer version",
        "added",
        "away",
        "came by itself",
        "cancelled while followed",
        "changed",
        "device removed",
        "gone before it was finished",
        "got",
        "hung",
        "no longer followed",
        "no room for others",
        "nothing new",
        "noticed, and told at once",
        "noticed, and waited for the hour",
        "restart",
        "shown to the other",
        "still being written",
        "taken away",
        "watched",
    ];
    assert!(
        expected.iter().all(|e| counts.contains_key(e)),
        "{counts:?}"
    );
}

/// HEGEL_SEED=12914309896669294237. The click is on b/c.txt in the first
/// notice. The second list is already here, but has not been shown yet.
#[test]
fn a_click_on_a_list_between_two_others() {
    use Op::*;
    let notice = |path, old_list, other_goes| Notice {
        path,
        more: 0,
        old_list,
        other_goes,
        dropped: false,
    };
    let swap = notice(1, false, true);
    for (first, second, loses_b) in [
        (swap, notice(0, true, true), true),
        (swap, notice(0, true, false), false),
        (notice(1, false, false), notice(1, true, true), false),
    ] {
        for click_first in [true, false] {
            eprintln!("click first {click_first}: {first:?}, {second:?}");
            let (base, profiles) = (place(), place());
            fs::create_dir(profiles.path().join("other")).unwrap();
            let base = fs::canonicalize(base.path()).unwrap();
            write(&base.join("Films/Lalia"), "from a private chat.txt", 5);
            worker::run_history(async {
                let mut world = World::new(&base, profiles.path(), 3).await;
                let node = world.viewer.node.clone();
                for op in [Meet, Get(3), first] {
                    world.step(op).await;
                }
                let first = list_of(&world.listed);
                passes(&mut world, |w| w.known().unwrap().shown == Some(first)).await;
                node.lists_read().await.unwrap();
                node.lists_followed().await;

                // The second list removes b, adds a, or removes a alone.
                let read = node.hold_lists().await;
                world.step(second).await;
                let second = list_of(&world.listed);
                passes(&mut world, |w| {
                    folder(&w.viewer).unwrap().list.unwrap().hash == second
                })
                .await;
                let show = node.hold_lists().await;
                read.send(()).unwrap();
                passes(&mut world, |_| {
                    let rows = node.file_table().unwrap();
                    rows.iter()
                        .any(|row| row.file.hash == second && row.bytes == Bytes::Here)
                })
                .await;
                world.step(Cancel(5)).await;
                assert_eq!(world.known().unwrap().shown, Some(first));
                // Both names can have the same bytes. Do not let them arrive
                // while we check what the list does to an unsaved click.
                node.let_come(Some(0));
                let held = node.hold_clicks().await;
                node.files_loaded().await.unwrap();
                let mut click = Box::pin(world.get_nth(3));
                assert!(n0_future::future::poll_once(&mut click).await.is_none());
                let publish = async {
                    show.send(()).unwrap();
                    node.lists_read().await.unwrap();
                    node.lists_followed().await;
                };
                if click_first {
                    drop(held);
                    click.await;
                    assert_eq!(world.known().unwrap().shown, Some(first));
                    publish.await;
                } else {
                    publish.await;
                    drop(held);
                    click.await;
                }
                assert_eq!(world.known().unwrap().shown, Some(second));
                node.lists_followed().await;
                node.files_loaded().await.unwrap();
                let path = "b/c.txt";
                let ended = world.may_have_ended(path, &world.uses[path]);
                assert_eq!(ended, loses_b);
                let key = ((seed_aud(1), world.share.clone()), path.to_owned());
                assert_eq!(node.folder_uses().contains_key(&key), !ended);
                node.let_come(None);
                for op in [
                    GetNewer(1),
                    MarkSeen(false),
                    MarkSeen(true),
                    StopFollow,
                    Asked,
                    Cancel(1),
                    MarkSeen(false),
                ] {
                    world.step(op).await;
                }
                assert!(world.uses[path].saved);
                world.end(false).await;
            });
        }
    }
}

/// The app brings its panes back once it is known which folders there are. So
/// every start gets there, whatever does not answer.
#[test]
fn every_start_gets_to_know_the_folders() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    let known = async |device: &Device| {
        let read = device.node.lists_read();
        worker::waits("reading which folders there are", read)
            .await
            .unwrap();
        device.node.known_shares().expect("it is known")
    };
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        assert_eq!(known(&world.viewer).await, []);
        world.meet().await;
        // Its own folder lies on a drive that is gone.
        world.sharer.restart().await;
        let answers = world.sharer.node.hold_next_look();
        world.start().await;
        world.sharer.node.look_is_held().await;
        assert_eq!(known(&world.sharer).await.len(), 1);
        answers.send(()).unwrap();
        world.looked().await;
        // Lalia cannot open its files.
        let files = profiles.path().join(format!("other/{VIEWER}.sqlite-files"));
        assert!(files.is_dir());
        world.viewer.node.shutdown().await.unwrap();
        fs::rename(&files, base.join("files")).unwrap();
        fs::write(&files, "").unwrap();
        world.viewer.restart().await;
        world.start_viewer().await;
        let shares = known(&world.viewer).await;
        assert_eq!((shares.len(), shares[0].1.list), (1, ListState::NotHere));
        let hash = BlobHash::from_bytes(world.listed["a.txt"].2);
        let key = folder_film(seed_aud(1), &world.share, hash);
        assert!(world.viewer.node.may_play(&key).await.unwrap());
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&world.viewer.node, "viewer").await;
    });
}

async fn post_with_files(peer: &Device, frames: usize) -> Vec<AttachmentRef> {
    let chat = seed_aud(1);
    let mut pixel = hex::decode("47494638396101000100800000000000ffffff").unwrap();
    let frame = hex::decode("2c0000000001000100000202440100").unwrap();
    pixel.extend(frame.repeat(frames));
    pixel.push(0x3b);
    let mut files = Vec::new();
    let mut waiting = Vec::new();
    for (name, bytes, shape) in [
        ("note.txt", b"some text".to_vec(), None),
        ("pixel.gif", pixel, Some((1, 1))),
    ] {
        let number = peer.node.next_draft_file().await.unwrap();
        let add = peer
            .node
            .add_draft_picture(number, chat, FeatureLabel::Chat, name.into(), bytes);
        let (file, _) = add.await.unwrap();
        assert_eq!(file.shape, shape);
        let (width, height) = shape.unzip();
        files.push(AttachmentRef {
            blob_hash: file.hash,
            size: file.size,
            name: file.name,
            mime: None,
            blind_ref: None,
            width,
            height,
        });
        waiting.push(number);
    }
    let request = CommandRequest {
        chat,
        action_id: "post".into(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: ChatCommand::Post {
            label: Default::default(),
            text: "two files".into(),
            reply_to: None,
            requested_ms: None,
            attachments: Some(files.clone()),
            link_preview: None,
            mentioned_member_ids: None,
            poll: None,
        },
    };
    let posted = peer.node.command_with::<ChatFeature>(request, waiting);
    assert!(matches!(posted.await.unwrap(), CommandOutcome::Done { .. }));
    files
}

/// House has its own ordinary profile. Nobody opens a picture, asks for a
/// file or follows a folder there. Its peers can still get what it shares.
#[test]
fn house_receives_messages_and_lists_and_serves_its_files() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 3).await;
        world.sharer.knows(&world.viewer);
        let files = post_with_files(&world.viewer, 1).await;
        world.meet().await;
        world.get("a.txt").await;
        world.meet().await;
        assert_eq!(fs::read(world.loaded().join("a.txt")).unwrap(), [0; 3]);

        let chat = seed_aud(1);
        passes(&mut world, |w| w.sharer.shown(chat) == ["two files"]).await;
        let house = world.sharer.node.clone();
        let page = house.window::<ChatFeature>(chat, None, 10).unwrap();
        let [WindowRow::Item { view, .. }] = page.rows.as_slice() else {
            panic!("expected the message with both attachments")
        };
        let data: ChatItemData = lalia_node::decode_cbor(&view.data).unwrap();
        assert_eq!(data.files, files);
        house.files_rest().await.unwrap();
        assert_eq!(*world.sharer.file_connections.borrow(), 0);

        let other = base.join("Other");
        let file = write(&other, "other.txt", 7);
        let list = list_of(&[("other.txt".into(), file)].into());
        share_another(&world.viewer, &other).await;
        passes(&mut world, |_| {
            let known = house.known_shares().unwrap_or_default();
            known.iter().any(|(_, share, _)| share.shown == Some(list))
        })
        .await;
        house.lists_read().await.unwrap();
        house.lists_followed().await;
        house.files_rest().await.unwrap();
        assert!(house.follows().unwrap().is_empty());
        assert!(house.folder_uses().is_empty());
        let rows = house.file_table().unwrap();
        assert!(rows.iter().all(|r| r.key.feature == FeatureLabel::Folders));
        let stored = house.files_in_store().await.unwrap();
        let has = |hash| stored.iter().any(|&(h, _)| h == hash);
        assert!(has(list));
        assert!(!has(BlobHash::from_bytes(file.2)));
        for attachment in files {
            assert!(!has(attachment.blob_hash), "{}", attachment.name);
        }
        worker::shutdown(&house, "House").await;
        worker::shutdown(&world.viewer.node, "peer").await;
    });
}

/// Only what may be shared starts a look, and reading it starts none.
#[test]
fn a_private_change_starts_no_look() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let films = base.join("Films");
    let marked = "loaded/.lalia-loaded";
    for path in ["a.txt", ".hidden/b.txt", "Lalia/a.txt", "c/d.txt", marked] {
        write(&films, path, 3);
    }
    worker::run(async {
        let device = Device::open(SHARER, profiles.path()).await;
        device.apply(&roster(1, true)).await;
        let node = &device.node;
        let downloads = films.join("Lalia").to_str().unwrap().to_owned();
        node.start_folders(downloads).await.unwrap();
        assert!(node.choose_folder(seed_aud(1), films.clone()));
        until(&device, |d| {
            matches!(d.node.first_look(), Some(FirstLook::Reviewed(_)))
        })
        .await;
        node.share_folder("share".into()).await.unwrap();
        settled(&device).await;
        let changes = [
            (".new", None),
            (".hidden/b.txt", None),
            ("Lalia/new.txt", None),
            ("film.mkv.part", None),
            ("loaded/film.mkv", None),
            ("c/x.CRDOWNLOAD", None),
            ("c/new.txt", Some("c/new.txt")),
            ("e/f/g.txt", Some("e")),
        ];
        for (n, (path, told)) in changes.into_iter().enumerate() {
            fs::read(films.join("a.txt")).unwrap();
            fs::read_dir(&films).unwrap().for_each(drop);
            write(&films, path, 4);
            // The system tells of everything in its order.
            let last = format!("{n}.txt");
            write(&films, &last, 1);
            let mut news = node.folder_news(&last).await;
            // One file can be told of more than once.
            news.retain(|path| !path.starts_with(|c: char| c.is_ascii_digit()));
            assert_eq!(news, told.into_iter().map(str::to_owned).collect());
        }
        while folder(&device).unwrap().list.unwrap().files != 12 {
            node.folder_noticed().await;
            settled(&device).await;
        }
        worker::shutdown(node, "sharer").await;
    });
}

#[test]
fn a_download_into_a_marked_folder_inside_a_share_starts_no_look_at_every_write() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let films = base.join("Films");
    write(&films, "a.txt", 1);
    write(&films, "loaded/.lalia-loaded", 1);
    write(&films, "moved/.lalia-own", 1);
    write(&films, "Library.PhotosLibrary/old", 1);
    worker::run(async {
        let device = sharing(&base, profiles.path(), None).await;
        let node = &device.node;
        let files = || folder(&device).unwrap().list.unwrap().files;
        for n in 1..=3 {
            write(&films, "loaded/film.mkv", n);
            write(&films, "moved/sub/file.txt", n);
            write(&films, "Library.PhotosLibrary/new", n);
            // Move in one visible file last, so there is just one notice
            // to wait for and no later write to it in the next round.
            let last = format!("{n}.txt");
            write(&base, &last, 1);
            fs::rename(base.join(&last), films.join(&last)).unwrap();
            let news = node.folder_news(&last).await;
            assert_eq!(news, [last].into());
            settled(&device).await;
            assert_eq!(files(), n + 1);
        }
        // The person takes the mark away, then replaces the other folder.
        // Each change by itself must lead to a look.
        fs::remove_file(films.join("loaded/.lalia-loaded")).unwrap();
        node.folder_news("loaded").await;
        settled(&device).await;
        assert_eq!(files(), 5);
        fs::rename(films.join("moved"), base.join("away")).unwrap();
        write(&films, "moved/new.txt", 1);
        node.folder_news("moved").await;
        settled(&device).await;
        assert_eq!(files(), 6);
        write(&films, "moved/another.txt", 1);
        node.folder_news("moved/another.txt").await;
        settled(&device).await;
        assert_eq!(files(), 7);
        worker::shutdown(node, "sharer").await;
    });
}

/// A drive can be gone for hours. Only its own share waits for it.
#[test]
fn a_look_that_hangs_holds_up_nothing_else() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let device = Device::open(SHARER, profiles.path()).await;
        device.apply(&roster(1, true)).await;
        let node = &device.node;
        let downloads = base.join("Lalia").to_str().unwrap().to_owned();
        node.start_folders(downloads).await.unwrap();
        for name in ["gone", "here"] {
            write(&base.join(name), "a.txt", 1);
            assert!(node.choose_folder(seed_aud(1), base.join(name)));
            until(&device, |d| {
                matches!(d.node.first_look(), Some(FirstLook::Reviewed(_)))
            })
            .await;
            node.share_folder(name.into()).await.unwrap();
            settled(&device).await;
        }
        // Sorted by where they lie.
        let [gone, here] = &node.own_folders().unwrap()[..] else {
            panic!("two folders are shared")
        };
        let answers = node.hold_next_look();
        node.look_again((seed_aud(1), gone.share.share.clone()));
        node.look_is_held().await;
        let looks = || {
            let own = node.own_folders().unwrap();
            [own[0].look, own[1].look]
        };
        node.look_again((seed_aud(1), here.share.share.clone()));
        let other = until(&device, |_| looks()[1] == Look::Quiet);
        worker::waits("the look at another shared folder", other).await;
        for (folder, shared) in [("gone/x", true), ("here", true), ("Lalia", false)] {
            let asked = node.is_in_shared_folder(base.join(folder));
            let asked = worker::waits("the question where a file is saved", asked).await;
            assert_eq!(asked.unwrap(), shared, "{folder}");
        }
        assert_eq!(looks()[0], Look::Looking { files: 0 });
        let stopped = node.stop_folder(seed_aud(1), gone.share.share.clone(), "stop".into());
        worker::waits("the end of the share", stopped)
            .await
            .unwrap();
        assert_eq!(node.own_folders().unwrap().len(), 1);
        worker::waits("closing Lalia", worker::shutdown(node, "sharer")).await;
        answers.send(()).unwrap();
    });
}

/// One device that shares this folder. Every look at it has ended.
async fn sharing(base: &Path, profiles: &Path, watches: Option<Watches>) -> Device {
    let device = sharer(base, profiles, watches).await;
    share_another(&device, &base.join("Films")).await;
    device
}

async fn sharer(base: &Path, profiles: &Path, watches: Option<Watches>) -> Device {
    let device = Device::open(SHARER, profiles).await;
    device.apply(&roster(1, true)).await;
    device.node.set_watches(watches);
    let downloads = base.join("Lalia").to_str().unwrap().to_owned();
    device.node.start_folders(downloads).await.unwrap();
    device
}

async fn share_another(device: &Device, folder: &Path) {
    let node = &device.node;
    assert!(node.choose_folder(seed_aud(1), folder.to_owned()));
    until(device, |d| {
        matches!(d.node.first_look(), Some(FirstLook::Reviewed(_)))
    })
    .await;
    let action = folder.to_str().unwrap().to_owned();
    node.share_folder(action).await.unwrap();
    settled(device).await;
}

#[test]
fn a_library_replacing_the_last_file_empties_the_list() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let films = base.join("Films");
    write(&films, "project/clip", 1);
    worker::run(async {
        let device = sharing(&base, profiles.path(), None).await;
        let node = &device.node;
        let list = || folder(&device).unwrap().list.unwrap();
        assert_eq!(list().files, 1);
        fs::rename(films.join("project"), films.join("project.app")).unwrap();
        node.folder_news("project.app").await;
        settled(&device).await;
        assert_eq!(list().hash, list_of(&Files::new()));
        fs::rename(films.join("project.app"), films.join("work")).unwrap();
        node.folder_news("work").await;
        settled(&device).await;
        assert_eq!(list().files, 1);
        worker::shutdown(node, "sharer").await;
    });
}

#[cfg(target_os = "macos")]
#[test]
fn a_renamed_folder_with_a_composed_name_keeps_reporting_writes() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let films = base.join("Films");
    write(&films, "Café/old", 1);
    worker::run(async {
        let device = sharing(&base, profiles.path(), None).await;
        let node = &device.node;
        fs::rename(films.join("cafe\u{301}"), films.join("Été")).unwrap();
        node.folder_noticed().await;
        settled(&device).await;
        write(&films, "e\u{301}te\u{301}/new", 2);
        // A final move at the root gives the test an answer even if the
        // parent of the preceding event was missed under another spelling.
        write(&base, "last", 1);
        fs::rename(base.join("last"), films.join("last")).unwrap();
        let news = node.folder_news("last").await;
        assert!(news.iter().any(|p| p.ends_with("/new")), "{news:?}");
        settled(&device).await;
        let files = ["Été/old", "Été/new", "last"].map(|p| (p.to_owned(), on_disk(&films.join(p))));
        assert_eq!(
            folder(&device).unwrap().list.unwrap().hash,
            list_of(&files.into())
        );
        worker::shutdown(node, "sharer").await;
    });
}

const OTHER_DISK: &str =
    "Films is on another disk. Connect the disk you shared and choose Look again.";
const MISSING: &str = "The folder is empty or its disk is not connected. The others still see the \
                       list. Look again when it is there.";

fn only_folder(device: &Device) -> OwnFolder {
    device.node.own_folders().unwrap().remove(0)
}

#[track_caller]
fn away(device: &Device, why: &str) {
    let own = only_folder(device);
    assert_eq!(own.look, Look::Away);
    assert_eq!(own.problem.as_deref(), Some(why));
}

/// Two invented disks take turns at one mount point. No real mounts.
#[test]
fn a_second_disk_at_the_same_path_is_not_shared() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    let a = base.join("disk-A");
    let b = base.join("disk-B");
    let public = write(&a, "public.txt", 1);
    let private = write(&b, "private.txt", 2);
    let list = |name: &str, file| list_of(&[(name.to_owned(), file)].into());
    fs::rename(&a, &root).unwrap();
    worker::run(async {
        let mut device = sharer(&base, profiles.path(), Some(Watches::None)).await;
        let downloads = base.join("Lalia").to_str().unwrap().to_owned();
        let change = device.node.prepare_folders(downloads, ChosenBy::Operator);
        assert!(change.await.is_err());
        device.node.set_folder_volume(&root, Some(b"A"));
        share_another(&device, &root).await;
        let published = |d: &Device| folder(d).unwrap().list.unwrap().hash;
        let shared = list("public.txt", public);
        assert_eq!(published(&device), shared);
        // Pull the first disk out. An empty mount point on the system disk
        // must not clear the old list.
        fs::rename(&root, &a).unwrap();
        fs::create_dir(&root).unwrap();
        let key = (seed_aud(1), only_folder(&device).share.share);
        device.node.set_folder_volume(&root, Some(b"system"));
        device.node.look_again(key.clone());
        settled(&device).await;
        away(&device, OTHER_DISK);
        assert_eq!(published(&device), shared);
        // A is back. A change there is an ordinary update.
        fs::remove_dir(&root).unwrap();
        fs::rename(&a, &root).unwrap();
        device.node.set_folder_volume(&root, Some(b"A"));
        let changed = write(&root, "public.txt", 3);
        device.node.look_again(key.clone());
        settled(&device).await;
        let last = list("public.txt", changed);
        assert_eq!(published(&device), last);
        assert_eq!(only_folder(&device).problem, None);
        device.restart().await;
        fs::rename(&root, &a).unwrap();
        fs::rename(&b, &root).unwrap();
        device.node.set_folder_volume(&root, Some(b"B"));
        let downloads = base.join("Lalia").to_str().unwrap().to_owned();
        device.node.start_folders(downloads).await.unwrap();
        settled(&device).await;
        let got = published(&device);
        assert_ne!(
            got,
            list("private.txt", private),
            "published disk B's private.txt"
        );
        assert_eq!(got, last);
        away(&device, OTHER_DISK);
        fs::rename(&root, &b).unwrap();
        device.node.look_again(key.clone());
        settled(&device).await;
        away(&device, MISSING);
        assert_eq!(published(&device), last);
        // A different folder on the original disk at this path counts.
        let new = write(&root, "new.txt", 4);
        device.node.set_folder_volume(&root, Some(b"A"));
        device.node.look_again(key);
        settled(&device).await;
        assert_eq!(published(&device), list("new.txt", new));
        assert_eq!(only_folder(&device).look, Look::Quiet);
        worker::shutdown(&device.node, "sharer").await;
    });
}

#[test]
fn a_known_disk_without_an_id_for_one_look_recovers_at_the_next() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    let id = [0xa7; 16];
    write(&root, "public.txt", 1);
    worker::run(async {
        let device = sharer(&base, profiles.path(), Some(Watches::None)).await;
        let node = &device.node;
        node.set_folder_volume(&root, Some(&id));
        share_another(&device, &root).await;
        let shared = only_folder(&device).share;
        let key = (shared.chat, shared.share);
        let before = folder(&device).unwrap().list.unwrap();
        let changed = write(&root, "public.txt", 2);
        device.wall_goes_on(1000);
        node.set_folder_volume(&root, None);
        node.look_again(key.clone());
        settled(&device).await;
        away(&device, MISSING);
        assert_eq!(only_folder(&device).share.looked_ms, shared.looked_ms);
        assert_eq!(folder(&device).unwrap().list, Some(before));

        node.set_folder_volume(&root, Some(&id));
        node.look_again(key);
        settled(&device).await;
        let own = only_folder(&device);
        assert_eq!((own.look, own.problem), (Look::Quiet, None));
        let updated = list_of(&[("public.txt".into(), changed)].into());
        assert_eq!(folder(&device).unwrap().list.unwrap().hash, updated);
        worker::shutdown(node, "sharer").await;
    });
}

#[test]
fn the_disk_is_the_one_reviewed_before_the_click_on_share() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    write(&root, "public.txt", 1);
    worker::run(async {
        let device = sharer(&base, profiles.path(), Some(Watches::None)).await;
        let node = &device.node;
        node.set_folder_volume(&root, Some(b"A"));
        assert!(node.choose_folder(seed_aud(1), root.clone()));
        until(&device, |d| {
            matches!(d.node.first_look(), Some(FirstLook::Reviewed(_)))
        })
        .await;
        fs::rename(&root, base.join("away")).unwrap();
        write(&root, "private.txt", 2);
        node.set_folder_volume(&root, Some(b"B"));
        node.share_folder("films".into()).await.unwrap();
        settled(&device).await;
        away(&device, OTHER_DISK);
        assert_eq!(folder(&device).unwrap().list, None);
        worker::shutdown(node, "sharer").await;
    });
}

#[test]
fn an_older_share_works_without_an_id_and_learns_the_first_one() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    let db =
        || rusqlite::Connection::open(profiles.path().join(format!("{SHARER}.sqlite"))).unwrap();
    write(&root, "public.txt", 1);
    worker::run(async {
        let device = sharer(&base, profiles.path(), Some(Watches::None)).await;
        device.node.set_folder_volume(&root, None);
        share_another(&device, &root).await;
        let first = folder(&device).unwrap().list.unwrap();
        let key = (seed_aud(1), only_folder(&device).share.share);
        worker::shutdown(&device.node, "sharer").await;
        drop(device);
        db().execute_batch("DROP TABLE share_volumes").unwrap();

        let device = Device::open(SHARER, profiles.path()).await;
        let node = &device.node;
        node.set_watches(Some(Watches::None));
        node.set_folder_volume(&root, None);
        write(&root, "public.txt", 2);
        let downloads = base.join("Lalia").to_str().unwrap().to_owned();
        node.start_folders(downloads).await.unwrap();
        settled(&device).await;
        let last = folder(&device).unwrap().list.unwrap();
        assert_ne!(first.hash, last.hash);
        node.set_folder_volume(&root, Some(b"A"));
        node.look_again(key.clone());
        settled(&device).await;
        assert_eq!(only_folder(&device).problem, None);
        node.set_folder_volume(&root, Some(b"B"));
        write(&root, "private.txt", 3);
        node.look_again(key.clone());
        settled(&device).await;
        away(&device, OTHER_DISK);
        assert_eq!(folder(&device).unwrap().list, Some(last));
        node.stop_folder(key.0, key.1, "stop".into()).await.unwrap();
        worker::shutdown(node, "sharer").await;
        let count: i64 = db()
            .query_row("SELECT count(*) FROM share_volumes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    });
}

#[test]
fn a_list_waiting_for_the_hour_checks_the_disk_again() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    write(&root, "first.txt", 1);
    worker::run(async {
        let device = sharer(&base, profiles.path(), None).await;
        let node = &device.node;
        node.set_folder_volume(&root, Some(b"A"));
        share_another(&device, &root).await;
        let before = folder(&device);
        // One notice. Let the look and the read finish, but not the hour.
        write(&base, "later.txt", 2);
        fs::rename(base.join("later.txt"), root.join("later.txt")).unwrap();
        node.folder_news("later.txt").await;
        for _ in 0..2 {
            goes_on(&device);
            node.looks_end().await.unwrap();
        }
        assert_eq!(folder(&device), before);
        assert!(node.folders_due().unwrap() > device.now() + MINUTE);
        node.set_folder_volume(&root, Some(b"B"));
        settled(&device).await;
        away(&device, OTHER_DISK);
        assert_eq!(folder(&device), before);
        node.set_folder_volume(&root, Some(b"A"));
        assert_eq!(node.folders_due(), None);
        node.look_again((seed_aud(1), only_folder(&device).share.share));
        settled(&device).await;
        assert_eq!(folder(&device).unwrap().list.unwrap().files, 2);
        worker::shutdown(node, "sharer").await;
    });
}

#[test]
fn a_long_read_counts_when_another_file_arrives() {
    long_read_during_a_look(false);
}

#[test]
fn a_long_read_counts_when_another_file_is_deleted() {
    long_read_during_a_look(true);
}

fn long_read_during_a_look(delete: bool) {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    let first = write(&root, "first.txt", 1);
    worker::run(async {
        let device = sharer(&base, profiles.path(), Some(Watches::None)).await;
        let node = &device.node;
        node.set_folder_volume(&root, Some(b"A"));
        share_another(&device, &root).await;
        let key = (seed_aud(1), only_folder(&device).share.share);
        let film = write(&root, "long.mkv", 3);
        node.look_again(key.clone());
        node.looks_end().await.unwrap();
        // Pass the disk lookup and hold the read across another whole look.
        let held = hold_disks(node.disk_holds());
        let reads = node.only_hung(root.join("long.mkv"), 1);
        goes_on(&device);
        let reads = tokio::task::spawn_blocking(move || {
            reads.recv().unwrap();
            reads
        })
        .await
        .unwrap();
        let mut expected = Files::from([("long.mkv".into(), film)]);
        if delete {
            fs::remove_file(root.join("first.txt")).unwrap();
        } else {
            expected.insert("first.txt".into(), first);
            expected.insert("new.txt".into(), write(&root, "new.txt", 2));
        }
        node.look_again(key);
        until(&device, |d| {
            !matches!(only_folder(d).look, Look::Looking { .. })
        })
        .await;
        assert!(matches!(only_folder(&device).look, Look::Reading { .. }));
        drop(held);
        settled(&device).await;
        assert_eq!(reads.try_iter().count(), 0, "the film was asked for again");
        assert_eq!(
            folder(&device).unwrap().list.unwrap().hash,
            list_of(&expected)
        );
        worker::shutdown(node, "sharer").await;
    });
}

#[test]
fn a_read_on_another_disk_leaves_no_hash_for_the_next_look() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    let first = write(&root, "first.txt", 1);
    worker::run(async {
        let device = sharer(&base, profiles.path(), Some(Watches::None)).await;
        let node = &device.node;
        node.set_folder_volume(&root, Some(b"A"));
        share_another(&device, &root).await;
        let key = (seed_aud(1), only_folder(&device).share.share);
        let public = write(&root, "later.txt", 2);
        node.look_again(key.clone());
        node.looks_end().await.unwrap();
        let names = folder(&device);
        assert_eq!(names.as_ref().unwrap().list.unwrap().files, 2);
        // Same name, size and time. Only the bytes and the disk differ.
        node.set_folder_volume(&root, Some(b"B"));
        write_at(&root, "later.txt", 2, 9, 0);
        settled(&device).await;
        away(&device, OTHER_DISK);
        assert_eq!(folder(&device), names);
        node.set_folder_volume(&root, Some(b"A"));
        write(&root, "later.txt", 2);
        node.look_again(key);
        settled(&device).await;
        let files = [("first.txt".into(), first), ("later.txt".into(), public)];
        let expected = list_of(&files.into());
        assert_eq!(folder(&device).unwrap().list.unwrap().hash, expected);
        worker::shutdown(node, "sharer").await;
    });
}

#[test]
fn an_operator_mount_never_binds_a_disk() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    write(&root, "first.txt", 1);
    worker::run(async {
        let device = Device::open(SHARER, profiles.path()).await;
        device.apply(&roster(1, true)).await;
        let node = &device.node;
        node.set_watches(Some(Watches::None));
        let downloads = base.join("Lalia").to_str().unwrap().to_owned();
        node.prepare_folders(downloads.clone(), ChosenBy::Operator)
            .await
            .unwrap();
        assert!(node.start_folders(downloads).await.is_err());
        node.set_folder_volume(&root, Some(b"A"));
        share_another(&device, &root).await;
        node.set_folder_volume(&root, Some(b"B"));
        write(&root, "second.txt", 2);
        node.look_again((seed_aud(1), only_folder(&device).share.share));
        settled(&device).await;
        assert_eq!(folder(&device).unwrap().list.unwrap().files, 2);
        worker::shutdown(node, "sharer").await;
        let db = rusqlite::Connection::open(profiles.path().join(format!("{SHARER}.sqlite")));
        let count: i64 = db
            .unwrap()
            .query_row("SELECT count(*) FROM share_volumes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    });
}

/// A chosen folder waits for the click on "Share", and another one gets a new
/// list meanwhile. Each keeps its own place.
#[test]
fn a_new_list_does_not_take_the_folder_that_waits() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let [films, music] = ["Films", "Music"].map(|name| base.join(name));
    write(&films, "old.txt", 1);
    write(&music, "song.txt", 2);
    worker::run(async {
        let device = sharing(&base, profiles.path(), None).await;
        let node = &device.node;
        assert!(node.choose_folder(seed_aud(1), films.clone()));
        until(&device, |d| {
            !matches!(d.node.first_look(), Some(FirstLook::Looking { .. }))
        })
        .await;
        assert!(matches!(
            node.first_look(),
            Some(FirstLook::Refused(why)) if why == "You already share this folder."
        ));
        assert!(node.choose_folder(seed_aud(1), music.clone()));
        until(&device, |d| {
            matches!(d.node.first_look(), Some(FirstLook::Reviewed(_)))
        })
        .await;
        write(&films, "new.txt", 3);
        node.folder_news("new.txt").await;
        settled(&device).await;
        let there = ["new.txt", "old.txt"];
        let there = there.map(|path| (path.to_owned(), on_disk(&films.join(path))));
        let list = folder(&device).unwrap().list.unwrap();
        assert_eq!(list.hash, list_of(&there.into()), "the list is old");
        node.share_folder("music".into()).await.unwrap();
        settled(&device).await;
        let own = node.own_folders().unwrap();
        let roots: BTreeSet<_> = own.iter().map(|f| f.share.root.as_str()).collect();
        assert_eq!(roots, [&films, &music].map(|p| p.to_str().unwrap()).into());
        assert_ne!(own[0].share.share, own[1].share.share);
        worker::shutdown(node, "sharer").await;
    });
}

/// The next thing that is due begins.
fn goes_on(device: &Device) {
    let due = device.node.folders_due().expect("something is due");
    device.advance(due.max(device.now()));
}

/// A file is changed after it was read, while another one is still read with
/// it. Nobody clicks, and the list does not keep what is no longer there.
#[test]
fn a_change_after_the_read_is_not_lost() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let films = base.join("Films");
    write(&films, "old.txt", 1);
    worker::run(async {
        let device = sharing(&base, profiles.path(), None).await;
        let node = &device.node;
        write_at(&films, "a.txt", 3, 1, 1);
        write(&films, "b.txt", 4);
        // The system has told of both when it tells of this one.
        write(&films, "c.txt", 2);
        node.folder_news("c.txt").await;
        // The small ones are read first.
        let held = hold_disks(node.disk_holds());
        let hung = node.only_hung(films.join("b.txt"), 0);
        // The look, and the question a minute later.
        goes_on(&device);
        node.looks_end().await.unwrap();
        goes_on(&device);
        tokio::task::spawn_blocking(move || hung.recv().unwrap())
            .await
            .unwrap();
        write_at(&films, "a.txt", 5, 2, 2);
        node.folder_news("a.txt").await;
        drop(held);
        settled(&device).await;
        let there = ["a.txt", "b.txt", "c.txt", "old.txt"];
        let there = there.map(|path| (path.to_owned(), on_disk(&films.join(path))));
        let list = folder(&device).unwrap().list.unwrap();
        assert_eq!(list.hash, list_of(&there.into()), "the list is old");
        worker::shutdown(node, "sharer").await;
    });
}

/// A computer lets a program watch only so many folders. Then the person hears
/// that a click is needed, and a click finds everything.
#[test]
fn a_folder_that_is_not_watched_says_so() {
    // One recursive watch covers both folders. On Linux one watch covers
    // only the root, so it is the second call that fails.
    let all = if cfg!(target_os = "linux") { 2 } else { 1 };
    for watches in [
        Watches::None,
        Watches::Only(0),
        Watches::Only(1),
        Watches::Only(2),
    ] {
        let silent = !matches!(watches, Watches::Only(n) if n >= all);
        let (base, profiles) = (place(), place());
        let base = fs::canonicalize(base.path()).unwrap();
        let films = base.join("Films");
        write(&films, "a.txt", 1);
        write(&films, "b/c.txt", 1);
        worker::run(async {
            let device = sharing(&base, profiles.path(), Some(watches)).await;
            let node = &device.node;
            let own = || node.own_folders().unwrap().remove(0);
            let files = || folder(&device).unwrap().list.unwrap().files;
            let is_silent = |silent: bool| {
                let own = own();
                assert_eq!(own.silent, silent, "{watches:?} {own:?}");
                assert_eq!((own.look, own.problem), (Look::Quiet, None), "{watches:?}");
            };
            is_silent(silent);
            assert_eq!(files(), 2);
            write(&films, "b/new.txt", 1);
            let click = || node.look_again((seed_aud(1), own().share.share));
            if silent {
                click();
            } else {
                node.folder_news("b/new.txt").await;
            }
            settled(&device).await;
            is_silent(silent);
            assert_eq!(files(), 3, "{watches:?}");
            // Another program has given some back.
            node.set_watches(None);
            click();
            settled(&device).await;
            is_silent(false);
            write(&films, "b/newer.txt", 1);
            node.folder_noticed().await;
            settled(&device).await;
            assert_eq!(files(), 4, "{watches:?}");
            worker::shutdown(node, "sharer").await;
        });
    }
}

/// A drive goes in the minute in which a new file on it waits to be asked
/// again: when that file is asked, or in a look before that. Only its own
/// share waits.
#[cfg(unix)]
#[test]
fn a_file_that_does_not_answer_holds_up_nothing_else() {
    use lalia_node::sync::folders::observe::silence;
    for (looks, comes_back) in [(false, false), (false, true), (true, false), (true, true)] {
        let (base, profiles) = (place(), place());
        let base = fs::canonicalize(base.path()).unwrap();
        let (films, here) = (base.join("Films"), base.join("here"));
        write(&films, "a.txt", 1);
        write(&here, "a.txt", 1);
        worker::run(async {
            let device = sharing(&base, profiles.path(), None).await;
            share_another(&device, &here).await;
            let node = &device.node;
            node.lists_read().await.unwrap();
            let own = |root: &Path| {
                let mut own = node.own_folders().unwrap();
                own.retain(|own| Path::new(&own.share.root) == root);
                own.remove(0)
            };
            let files = |root: &Path| {
                let share = own(root).share.share;
                let known = node.known_shares().unwrap();
                let known = known.into_iter().find(|((_, known), ..)| *known == share);
                known.unwrap().1.files.len()
            };
            // Moved in, it is one notice of the system. Written there, it is
            // several, and a late one asks for another look.
            write(&base, "new.txt", 1);
            fs::rename(base.join("new.txt"), films.join("new.txt")).unwrap();
            node.folder_noticed().await;
            goes_on(&device);
            node.looks_end().await.unwrap();
            let drive = Arc::new(silence::drive(films.clone()));
            if looks {
                node.look_again((seed_aud(1), own(&films).share.share));
            } else {
                goes_on(&device);
            }
            let asked = drive.clone();
            tokio::task::spawn_blocking(move || asked.is_asked())
                .await
                .unwrap();
            // Every screen asks this, and must not wait for the drive.
            let asks = node.clone();
            let state = tokio::task::spawn_blocking(move || asks.own_folders().map(drop));
            let state = worker::waits("the question how the folders stand", state).await;
            state.unwrap().unwrap();
            let waits = if looks {
                Look::Looking { files: 0 }
            } else {
                Look::Reading { left: 1 }
            };
            assert_eq!((own(&films).look, own(&films).problem), (waits, None));
            // The other one still hears, looks, asks and tells.
            write(&here, "new.txt", 1);
            node.folder_noticed().await;
            let told = until(&device, |d| {
                if let Some(due) = d.node.folders_due() {
                    d.advance(due.max(d.now()));
                }
                files(&here) == 2
            });
            worker::waits("the list of another folder", told).await;
            assert_eq!((files(&films), own(&films).look), (1, waits));
            if comes_back {
                drop(drive);
                settled(&device).await;
                node.lists_read().await.unwrap();
                assert_eq!((files(&films), own(&films).look), (2, Look::Quiet));
                worker::shutdown(node, "sharer").await;
            } else {
                let stopped = node.stop_folder(seed_aud(1), own(&films).share.share, "stop".into());
                worker::waits("the end of the share", stopped)
                    .await
                    .unwrap();
                worker::waits("closing Lalia", worker::shutdown(node, "sharer")).await;
                drop(drive);
            }
        });
    }
}

/// Nobody has confirmed the other place.
#[cfg(unix)]
#[test]
fn a_shared_folder_that_became_a_link_is_not_followed() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    write(&base.join("Films"), "a.txt", 1);
    write(&base.join("private"), "secret.txt", 1);
    worker::run(async {
        let device = Device::open(SHARER, profiles.path()).await;
        device.apply(&roster(1, true)).await;
        let node = &device.node;
        let downloads = base.join("Lalia").to_str().unwrap().to_owned();
        node.start_folders(downloads).await.unwrap();
        assert!(node.choose_folder(seed_aud(1), base.join("Films")));
        until(&device, |d| {
            matches!(d.node.first_look(), Some(FirstLook::Reviewed(_)))
        })
        .await;
        node.share_folder("share".into()).await.unwrap();
        settled(&device).await;
        let before = folder(&device);
        fs::rename(base.join("Films"), base.join("Old")).unwrap();
        std::os::unix::fs::symlink(base.join("private"), base.join("Films")).unwrap();
        // Known by the path that was confirmed. Nobody asks where it leads now.
        let private = node.is_in_shared_folder(base.join("private")).await;
        assert!(!private.unwrap(), "the other place is not shared");
        let own = node.own_folders().unwrap().remove(0);
        node.look_again((seed_aud(1), own.share.share));
        settled(&device).await;
        let own = node.own_folders().unwrap().remove(0);
        assert_eq!(own.look, Look::Away);
        assert!(own.problem.unwrap().contains("another place"));
        assert_eq!(folder(&device), before);
        worker::shutdown(node, "sharer").await;
    });
}

/// Lalia has saved files on a drive that is off now. That holds up only what
/// lies on it.
#[cfg(unix)]
#[test]
fn a_silent_download_folder_holds_up_no_other_one() {
    use lalia_node::sync::folders::observe::silence;
    // A drive can also be mounted in the middle of what is shared, and one
    // beside it can be reached through a link. A newer folder may follow.
    for (inside, through_link, earlier) in [
        (false, false, false),
        (false, false, true),
        (false, true, false),
        (false, true, true),
        (true, false, false),
        (true, false, true),
    ] {
        eprintln!("inside={inside} through_link={through_link} earlier={earlier}");
        let (base, profiles) = (place(), place());
        let base = fs::canonicalize(base.path()).unwrap();
        write(&base.join("Films"), "a.txt", 1);
        let drive = base.join(if inside { "Films/drive" } else { "drive" });
        write(&drive, "private.txt", 1);
        std::os::unix::fs::symlink(&drive, base.join("way")).unwrap();
        worker::run(async {
            let device = Device::open(SHARER, profiles.path()).await;
            device.apply(&roster(1, true)).await;
            let node = &device.node;
            let silent = silence::drive(drive.clone());
            let start = async |folder: PathBuf| {
                let folder = folder.to_str().unwrap().to_owned();
                let started = node.start_folders(folder);
                let what = "the start with a silent download folder";
                worker::waits(what, started).await.unwrap();
            };
            let way = base.join("way");
            start(if through_link { way } else { drive }).await;
            if earlier {
                start(base.join("new")).await;
            }
            assert!(node.choose_folder(seed_aud(1), base.join("Films")));
            let reviewed = until(&device, |d| {
                matches!(d.node.first_look(), Some(FirstLook::Reviewed(_)))
            });
            worker::waits("the first look at a folder on another disk", reviewed).await;
            let Some(FirstLook::Reviewed(review)) = node.first_look() else {
                panic!("it was reviewed")
            };
            assert_eq!((review.files, review.left_out.own), (1, inside.into()));
            node.share_folder("share".into()).await.unwrap();
            let looked = settled(&device);
            worker::waits("the look at a folder on another disk", looked).await;
            assert_eq!(folder(&device).unwrap().list.unwrap().files, 1);
            let asked = node.is_in_shared_folder(base.join("Films/new"));
            let asked = worker::waits("the question where a file is saved", asked).await;
            assert!(asked.unwrap());
            worker::waits("closing Lalia", worker::shutdown(node, "sharer")).await;
            drop(silent);
        });
    }
}

/// Two names in the shared folder can be one name on the disk of who loads
/// them, and the person can have put something there. All of it arrives beside
/// each other, and nothing goes through a link.
#[test]
fn names_that_fall_together_all_arrive() {
    // What the person has put there, and which name comes first.
    for (there, turned) in [
        (0, false),
        (0, true),
        (1, false),
        (1, true),
        (2, false),
        (2, true),
    ] {
        let paths = [
            "a:b.txt", "a_b.txt", "x?/f", "x*/f", "x_/g", "e_", "e:/f", "CON", "_CON",
        ];
        let (base, profiles) = (place(), place());
        fs::create_dir(profiles.path().join("other")).unwrap();
        let base = fs::canonicalize(base.path()).unwrap();
        worker::run(async {
            let mut world = World::new(&base, profiles.path(), 1).await;
            world.meet().await;
            // This makes the folder for the copies.
            world.get("a.txt").await;
            world.meet().await;
            let outside = base.join("outside");
            fs::create_dir(&outside).unwrap();
            match there {
                0 => {}
                #[cfg(unix)]
                1 => std::os::unix::fs::symlink(&outside, world.loaded().join("x_")).unwrap(),
                _ => fs::write(world.loaded().join("x_"), "mine").unwrap(),
            }
            for (n, path) in paths.iter().enumerate() {
                world.write(path, n + 2);
            }
            world
                .sharer
                .node
                .look_again((seed_aud(1), world.share.clone()));
            world.looked().await;
            world.after_look();
            world.meet().await;
            let mut left = paths;
            if turned {
                left.reverse();
            }
            // Some come one by one, and the others all at once after a restart.
            for (n, path) in left.into_iter().enumerate() {
                world.get(path).await;
                match n {
                    0..=3 => world.meet().await,
                    4 => world.step(Op::RestartViewer).await,
                    _ => {}
                }
            }
            world.meet().await;
            let loaded = world.loaded();
            let mut copies = BTreeSet::new();
            for ((_, path), (row, _)) in world.viewer.node.folder_uses() {
                let lalia_core::Save::Done { folder, name } = row.save else {
                    panic!("{path} is not saved")
                };
                let copy = Path::new(&folder).join(name);
                assert!(copy.starts_with(&loaded), "{copy:?}");
                assert_eq!(fs::canonicalize(&copy).unwrap(), copy);
                assert_eq!(fs::metadata(&copy).unwrap().len(), row.file.size);
                assert!(copies.insert(copy), "one copy for two files");
            }
            assert_eq!(copies.len(), paths.len() + 1);
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
            let numbered = copies
                .iter()
                .filter(|c| c.to_str().unwrap().contains("(2)"));
            assert!(numbered.count() >= 4, "{copies:?}");
            if there == 2 {
                assert_eq!(fs::read(loaded.join("x_")).unwrap(), b"mine");
            }
            worker::shutdown(&world.sharer.node, "sharer").await;
            worker::shutdown(&world.viewer.node, "viewer").await;
        });
    }
}

/// The folder with the copies is the person's: it can be on a stick or have
/// another name. Nothing is put into its place by itself.
#[test]
fn a_folder_of_copies_that_is_gone_is_not_made_by_itself() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        world.meet().await;
        world.step(Op::Follow(false)).await;
        world.meet().await;
        let (loaded, away) = (world.loaded(), base.join("Viewer/away"));
        fs::rename(&loaded, &away).unwrap();
        world.write("new.txt", 7);
        let key = (seed_aud(1), world.share.clone());
        world.sharer.node.look_again(key.clone());
        world.looked().await;
        world.after_look();
        world.sharer.knows(&world.viewer);
        let problem = |world: &World| {
            let follows = world.viewer.node.follows().unwrap();
            follows[0].2.clone()
        };
        while problem(&world).is_none() {
            pass(&mut world.sharer, &world.viewer).await;
            pass(&mut world.viewer, &world.sharer).await;
            let mut files = world.viewer.node.watch_files();
            if problem(&world).is_some() {
                break;
            }
            tokio::select! {
                () = world.sharer.changed() => {}
                () = world.viewer.changed() => {}
                r = files.changed() => r.unwrap(),
            }
        }
        assert!(problem(&world).unwrap().contains("not there"));
        assert!(!loaded.exists(), "nobody has asked for a new one");
        let new = (key, "new.txt".to_owned());
        assert!(!world.viewer.node.folder_uses().contains_key(&new));
        // Back again: the next change of anything asks for it.
        fs::rename(&away, &loaded).unwrap();
        world.step(Op::RestartViewer).await;
        world.meet().await;
        assert_eq!(problem(&world), None);
        assert_eq!(fs::read(loaded.join("new.txt")).unwrap(), [0; 7]);
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&world.viewer.node, "viewer").await;
    });
}

/// Lalia was killed while it wrote a copy that nobody wants any more. The next
/// start that finds the folder removes what is left, and nothing else.
#[test]
fn an_unfinished_copy_goes_with_the_next_start() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        let db = profiles.path().join(format!("other/{VIEWER}.sqlite"));
        let db = rusqlite::Connection::open(db).unwrap();
        let noted = || {
            let mut parts = db.prepare("SELECT path FROM copy_parts").unwrap();
            let parts = parts.query_map([], |r| r.get::<_, String>(0)).unwrap();
            parts.map(|part| PathBuf::from(part.unwrap())).collect()
        };
        // It is noted before it is written, and this keeps the note.
        db.execute_batch(
            "CREATE TRIGGER killed BEFORE DELETE ON copy_parts BEGIN SELECT RAISE(IGNORE); END",
        )
        .unwrap();
        world.meet().await;
        world.step(Op::Get(0)).await;
        world.meet().await;
        world.viewer.node.files_rest().await.unwrap();
        let parts: Vec<PathBuf> = noted();
        let [part] = &parts[..] else {
            panic!("{parts:?}")
        };
        let loaded = world.loaded();
        assert_eq!(part.parent(), Some(&*loaded));
        assert!(!part.exists(), "it has its name now");
        db.execute_batch("DROP TRIGGER killed").unwrap();
        let other = loaded.join(".lalia-0123456789abcdef.part");
        for path in [part, &other] {
            fs::write(path, "half").unwrap();
        }
        let away = base.join("Viewer/away");
        for is_there in [false, true] {
            if is_there {
                fs::rename(&away, &loaded).unwrap();
            } else {
                fs::rename(&loaded, &away).unwrap();
            }
            world.step(Op::RestartViewer).await;
            world.viewer.node.files_rest().await.unwrap();
            assert_eq!(noted().is_empty(), is_there);
        }
        assert!(!part.exists(), "it stays for ever");
        assert!(other.exists(), "Lalia has not noted this one");
        assert_eq!(fs::read(loaded.join("a.txt")).unwrap(), [0; 1]);
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&world.viewer.node, "viewer").await;
    });
}

/// The copy of a file has just got its name, and no row says so yet. Then the
/// person cancels it, and has maybe made something of it already, or its owner
/// ends the folder.
#[test]
fn a_copy_that_is_cancelled_at_the_last_moment_goes_if_it_is_still_that_file() {
    use late_cancel::Then::*;
    for then in late_cancel::CASES {
        let (base, profiles) = (place(), place());
        fs::create_dir(profiles.path().join("other")).unwrap();
        let base = fs::canonicalize(base.path()).unwrap();
        worker::run(async {
            let mut world = World::new(&base, profiles.path(), 1).await;
            world.meet().await;
            let node = world.viewer.node.clone();
            let key = ((seed_aud(1), world.share.clone()), "a.txt".to_owned());
            let (size, _, hash) = world.known["a.txt"];
            let get = || {
                let pick = Pick {
                    key: key.0.clone(),
                    path: key.1.clone(),
                    size,
                    hash: Some(BlobHash::from_bytes(hash)),
                };
                let node = node.clone();
                async move { node.get_folder_files(vec![pick]).await.unwrap() }
            };
            let (says, hears) = oneshot::channel();
            let (goes_on, waits) = mpsc::channel::<()>();
            node.after_next_copy(move || {
                says.send(()).unwrap();
                waits.recv().unwrap();
            });
            assert_eq!(get().await, [PickState::Good]);
            tokio::select! {
                () = passes(&mut world, |_| false) => {}
                named = hears => named.unwrap(),
            }
            let copy = world.loaded().join("a.txt");
            assert_eq!(fs::read(&copy).unwrap(), [0; 1]);
            let (row, _) = node.folder_uses().remove(&key).unwrap();
            assert!(!is_saved(&row), "{row:?}");

            let left = then.change(&copy, &base);
            if then == Ended {
                let sharer = world.sharer.node.clone();
                let stops = sharer.stop_folder(seed_aud(1), world.share.clone(), "stop".into());
                stops.await.unwrap();
                world.sharer.knows(&world.viewer);
                passes(&mut world, |w| w.known().is_none()).await;
            } else {
                node.cancel_file(row.key).await.unwrap();
            }
            goes_on.send(()).unwrap();
            let gone = |w: &World| !w.viewer.node.folder_uses().contains_key(&key);
            passes(&mut world, gone).await;
            node.files_rest().await.unwrap();
            if then == Cancelled {
                assert!(!copy.exists(), "nobody knows {copy:?}");
                assert_eq!(get().await, [PickState::Good]);
                passes(&mut world, |w| {
                    let uses = w.viewer.node.folder_uses();
                    uses.get(&key).is_some_and(|(row, _)| is_saved(row))
                })
                .await;
            }
            let kept = fs::read(&copy).unwrap_or_else(|e| panic!("{then:?}: {copy:?}: {e}"));
            assert_eq!(kept, left, "{then:?}");
            assert!(!world.loaded().join("a (2).txt").exists());
            worker::shutdown(&world.sharer.node, "sharer").await;
            worker::shutdown(&world.viewer.node, "viewer").await;
        });
    }
}

/// Leave the reader of A behind while B is offered or published. Even the
/// collection that finishes before the next reading must leave B alone.
mod newest_list {
    use super::*;

    enum When {
        Published,
        Offered,
        Interrupted,
        Abandoned,
        Lost,
    }

    async fn check(when: When) {
        let (base, profiles) = (place(), place());
        fs::create_dir(profiles.path().join("other")).unwrap();
        let base = fs::canonicalize(base.path()).unwrap();
        let mut world = World::new(&base, profiles.path(), 1).await;
        let key = (seed_aud(1), world.share.clone());
        world.write("b.txt", 2);
        world.sharer.node.look_again(key.clone());
        world.looked().await;
        world.after_look();
        let a = list_of(&world.listed);
        let both = matches!(when, When::Published);
        if both {
            world.meet().await;
        }
        // A deletion makes B in one step, with no new files to read.
        fs::remove_file(base.join("Films/b.txt")).unwrap();
        world.disk.remove("b.txt").unwrap();
        let files = visible(&world.disk);
        let b = list_of(&files);
        assert_ne!(a, b);
        if matches!(when, When::Offered | When::Interrupted | When::Abandoned) {
            // Split even the steps that normally share one turn of the writer.
            let owner = &world.sharer.node;
            owner
                .offer_before_entry(key.clone(), list_bytes(&files))
                .await
                .unwrap();
            if matches!(when, When::Interrupted) {
                world.sharer.restart().await;
                world.sharer.node.lists_read().await.unwrap();
            } else if matches!(when, When::Offered) {
                owner.finish_list_read(key.clone(), a).await.unwrap();
            }
            assert_eq!(folder(&world.sharer).unwrap().list.unwrap().hash, a);
            let kept = world.sharer.node.stored_files().await.unwrap().unwrap();
            assert!(kept.contains(&b), "lost the offered list before its entry");
            if matches!(when, When::Interrupted) {
                world.start().await;
            } else if matches!(when, When::Abandoned) {
                world.write("c.txt", 3);
            }
        }
        world.sharer.node.look_again(key.clone());
        world.looked().await;
        world.after_look();
        let sent = folder(&world.sharer).unwrap();
        let latest = sent.list.unwrap().hash;
        if matches!(when, When::Abandoned) {
            assert_ne!(latest, b);
            let kept = world.sharer.node.stored_files().await.unwrap().unwrap();
            assert!(!kept.contains(&b), "still keeping an abandoned offer");
        } else {
            assert_eq!(latest, b);
        }
        if both {
            world.meet().await;
            for device in [&world.sharer, &world.viewer] {
                let node = &device.node;
                let reading = node.hold_lists().await;
                node.finish_list_read(key.clone(), a).await.unwrap();
                let kept = node.stored_files().await.unwrap().unwrap();
                assert!(kept.contains(&b), "reading A lost B on {:?}", device.id);
                drop(reading);
            }
        }
        if matches!(when, When::Lost) {
            for restart in [false, true] {
                let owner = &world.sharer.node;
                let reading = owner.hold_lists().await;
                owner.lose_list(key.clone(), b).await.unwrap();
                assert!(!owner.stored_files().await.unwrap().unwrap().contains(&b));
                drop(reading);
                owner.lists_read().await.unwrap();
                if restart {
                    world.sharer.restart().await;
                    world.start().await;
                } else {
                    owner.look_again(key.clone());
                }
                world.looked().await;
                let node = &world.sharer.node;
                let kept = node.stored_files().await.unwrap().unwrap();
                assert!(kept.contains(&b), "missing after look, restart={restart}");
                assert_eq!(folder(&world.sharer).unwrap(), sent);
            }
        }
        world.sharer.node.lists_read().await.unwrap();
        let own = world.sharer.node.known_shares().unwrap().remove(0).1;
        assert_eq!((own.list, own.shown), (ListState::Here, Some(latest)));
        world.meet().await;
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&world.viewer.node, "viewer").await;
    }

    #[test]
    fn reading_an_older_list_keeps_the_newest() {
        worker::run(check(When::Published));
    }

    #[test]
    fn the_offer_lasts_until_the_entry() {
        worker::run(check(When::Offered));
    }

    #[test]
    fn the_offer_survives_a_restart_before_the_entry() {
        worker::run(check(When::Interrupted));
    }

    #[test]
    fn a_new_entry_releases_an_abandoned_offer() {
        worker::run(check(When::Abandoned));
    }

    #[test]
    fn a_look_restores_a_lost_list_without_another_entry() {
        worker::run(check(When::Lost));
    }
}

/// The other person can see a film before the sharer's own screen has its list.
#[test]
fn each_screen_gets_the_film_name_from_its_own_list() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        world.meet().await;
        let owner = world.sharer.node.clone();
        owner.lists_read().await.unwrap();
        let release = owner.hold_lists().await;
        world.write("film.mkv", 37);
        world.step(Op::Show).await;
        let file = world.listed["film.mkv"];
        let key = folder_film(seed_aud(1), &world.share, BlobHash::from_bytes(file.2));
        let viewer = &world.viewer.node;
        let name = Some("film.mkv".to_owned());
        assert_eq!(viewer.posted_name(&key).await.unwrap(), name);
        assert_eq!(owner.posted_name(&key).await.unwrap(), None);
        assert!(owner.may_play(&key).await.unwrap(), "the old list lacks it");
        assert!(owner.film_when_here(&key, 1).await.is_err());
        release.send(()).unwrap();
        owner.lists_read().await.unwrap();
        assert_eq!(owner.posted_name(&key).await.unwrap(), name);
        world.watch(1).await;
        assert_eq!(world.film.as_ref().unwrap().key, key);
        world.end(true).await;
    });
}

/// An old menu can still be open while the next list is being read.
#[test]
fn separate_subtitles_wait_for_the_new_list_and_keep_the_chosen_content() {
    use lalia_node::film::subtitles::{Format, read_text};
    use n0_future::future::poll_once;

    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        let owner = world.sharer.node.clone();
        let path = base.join("Films/film.en.srt");
        let caption = b"1\n00:00:02,000 --> 00:00:03,500\nFirst\n";
        world.write("film.mkv", 37);
        fs::write(&path, caption).unwrap();
        world.disk.insert("film.en.srt".into(), on_disk(&path));
        world.step(Op::Show).await;
        owner.lists_read().await.unwrap();
        let hash = BlobHash::from_bytes(world.listed["film.mkv"].2);
        let key = folder_film(seed_aud(1), &world.share, hash);
        let choices = owner.subtitle_files(&key).await.unwrap();
        let [sub] = &choices[..] else {
            panic!("{choices:?}")
        };
        let original = read_text(Format::Srt, caption).unwrap();
        let own = unread_film(seed_aud(1), &world.share, "film.mkv");
        let nearby = owner.subtitle_files(&own).await.unwrap();
        let [local] = &nearby[..] else {
            panic!("{nearby:?}")
        };
        assert_eq!(
            owner.read_subtitles(local, |_| {}).await.unwrap().as_ref(),
            Some(&original)
        );
        for changed in [false, true] {
            let release = owner.hold_lists().await;
            if changed {
                // Same name and length, different content and timestamp.
                let next = b"1\n00:00:02,000 --> 00:00:03,500\nLater\n";
                fs::write(&path, next).unwrap();
                let file = fs::File::options().write(true).open(&path).unwrap();
                file.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_100))
                    .unwrap();
                world.disk.insert("film.en.srt".into(), on_disk(&path));
                world.looked = false;
            } else {
                world.write("extra.txt", 73);
            }
            world.step(Op::Show).await;
            let mut reading = Box::pin(owner.read_subtitles(sub, |_| {}));
            assert!(poll_once(&mut reading).await.is_none());
            // Let the writer finish the request while the list is held.
            assert!(owner.may_play(&key).await.unwrap());
            assert!(poll_once(&mut reading).await.is_none());
            release.send(()).unwrap();
            let result = worker::waits("subtitles after a new list", reading)
                .await
                .unwrap();
            assert_eq!(result.as_ref(), (!changed).then_some(&original));
            owner.lists_read().await.unwrap();
        }
        assert!(owner.read_subtitles(local, |_| {}).await.unwrap().is_none());
        worker::shutdown(&owner, "sharer").await;
        worker::shutdown(&world.viewer.node, "viewer").await;
    });
}

#[test]
fn separate_subtitles_reject_a_replacement_of_either_half_of_a_dvd_pair() {
    for changed in ["film.idx", "film.sub"] {
        let (base, profiles) = (place(), place());
        fs::create_dir(profiles.path().join("other")).unwrap();
        let base = fs::canonicalize(base.path()).unwrap();
        worker::run(async {
            let mut world = World::new(&base, profiles.path(), 1).await;
            let owner = world.sharer.node.clone();
            world.write("film.mkv", 37);
            let index = b"size: 720x480\npalette: 000000,111111,222222,333333,444444,555555,666666,777777,888888,999999,aaaaaa,bbbbbb,cccccc,dddddd,eeeeee,ffffff\nid: en, index: 0\ntimestamp: 00:00:00:000, filepos: 0\n";
            let data = [
                0, 0, 1, 0xbd, 0, 14, 0x80, 0, 0, 0x20, 0, 10, 0, 5, 1, 0, 0, 0, 5, 255,
            ];
            for (name, bytes) in [("film.idx", &index[..]), ("film.sub", &data[..])] {
                let path = base.join("Films").join(name);
                fs::write(&path, bytes).unwrap();
                world.disk.insert(name.into(), on_disk(&path));
            }
            world.step(Op::Show).await;
            owner.lists_read().await.unwrap();
            let hash = BlobHash::from_bytes(world.listed["film.mkv"].2);
            let key = folder_film(seed_aud(1), &world.share, hash);
            let mut choices = owner.subtitle_files(&key).await.unwrap();
            assert_eq!(choices.len(), 1);
            let pair = owner
                .subtitle_index(choices.remove(0), |_| {})
                .await
                .unwrap()
                .unwrap();
            let ready = owner
                .subtitle_pictures(&pair, |_| {})
                .await
                .unwrap()
                .unwrap();
            let path = base.join("Films").join(changed);
            let mut bytes = fs::read(&path).unwrap();
            bytes[0] ^= 1;
            fs::write(&path, bytes).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_100))
                .unwrap();
            world.disk.insert(changed.into(), on_disk(&path));
            world.looked = false;
            world.step(Op::Show).await;
            owner.lists_read().await.unwrap();
            assert!(
                owner
                    .subtitle_pictures(&pair, |_| {})
                    .await
                    .unwrap()
                    .is_none(),
                "{changed}"
            );
            assert_eq!(ready.at(0, 0).unwrap().packet, data[10..]);
            worker::shutdown(&owner, "sharer").await;
            worker::shutdown(&world.viewer.node, "viewer").await;
        });
    }
}

/// Stop following cancels only the files the follow itself asked for.
#[test]
fn a_click_before_the_follow_asks_survives_stop_following() {
    for answer in [PickState::Taken, PickState::Good] {
        let (base, profiles) = (place(), place());
        fs::create_dir(profiles.path().join("other")).unwrap();
        let base = fs::canonicalize(base.path()).unwrap();
        worker::run(async {
            let mut world = World::new(&base, profiles.path(), 1).await;
            world.meet().await;
            world.step(Op::Plug).await;
            let node = world.viewer.node.clone();
            let key = (seed_aud(1), world.share.clone());
            let chosen = answer == PickState::Good;
            let turn = if chosen {
                Some(node.hold_follow(key.clone()).await)
            } else {
                None
            };
            world.step(Op::Follow(false)).await;
            if !chosen {
                node.lists_followed().await;
            }
            node.files_loaded().await.unwrap();
            assert_eq!(world.get("a.txt").await, Some(answer));
            world.step(Op::StopFollow).await;
            drop(turn);
            node.lists_followed().await;
            node.files_loaded().await.unwrap();
            let copy = world.loaded().join("a.txt");
            let file = (key, "a.txt".to_owned());
            assert_eq!(node.folder_uses().contains_key(&file), chosen);
            assert!(!copy.exists());
            let agreed_while_away = world.has_all();

            world.step(Op::Plug).await;
            world.step(Op::Look).await;
            if chosen {
                passes(&mut world, |_| is_saved(&node.folder_uses()[&file].0)).await;
                assert_eq!(fs::read(copy).unwrap(), [0]);
            } else {
                world.meet().await;
                assert!(node.folder_uses().is_empty());
                assert!(!copy.exists());
            }
            worker::shutdown(&world.sharer.node, "sharer").await;
            worker::shutdown(&node, "viewer").await;
            assert!(agreed_while_away, "the model lost the {answer:?} choice");
        });
    }
}

/// HEGEL_SEED=704394676344 LALIA_BATCH=8. No further change to this
/// device helps the list along. The timer of the refused work must do it.
#[test]
fn a_refused_list_request_waits_for_the_store_timer() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        let node = world.viewer.node.clone();
        world.viewer.knows(&world.sharer);
        node.lists_read().await.unwrap();
        let held = node.hold_lists().await;
        let hash = folder(&world.sharer).unwrap().list.unwrap().hash;
        passes(&mut world, |w| {
            folder(&w.viewer)
                .and_then(|s| s.list)
                .is_some_and(|l| l.hash == hash)
        })
        .await;
        // No session or job can take the refusal or prove recovery. The
        // next Link waits at the gate until the viewer wants the list.
        world.step(Op::RestartSharer).await;
        node.files_unlinked(world.sharer.id).await.unwrap();
        let jobs = node.pause_work().await;
        node.files_rest().await.unwrap();
        let requested = || {
            node.file_table()
                .unwrap()
                .iter()
                .any(|r| r.file.hash == hash)
        };
        assert!(!requested());
        // As in sync_peer_disk: the first commit wraps the counter to
        // zero, so the disk works again at once.
        let commits = Arc::new(AtomicUsize::new(usize::MAX));
        node.set_store_fault(lalia_node::StoreFault::CommitHook {
            fail_at: Some(usize::MAX),
            counter: commits.clone(),
        });
        let before = node.list_passes();
        drop(held);
        node.lists_read().await.unwrap();
        assert_eq!(commits.load(Ordering::SeqCst), 0);
        let due = node
            .files_due()
            .expect("the refused request must be tried again");
        assert_eq!(node.store_due(), Some(due));
        world.viewer.advance(due - 1);
        node.files_rest().await.unwrap();
        node.lists_read().await.unwrap();
        let passes = node.list_passes() - before;
        eprintln!("request: {passes} passes before the timer, commits: {commits:?}");
        assert!((2..=12).contains(&passes));
        assert_eq!(commits.load(Ordering::SeqCst), 0);
        assert_eq!(node.files_refused(), 1);
        assert!(!requested());
        world.viewer.advance(due);
        until(&world.viewer, |_| requested()).await;
        assert_eq!(commits.load(Ordering::SeqCst), 1);
        assert_eq!(node.files_due(), None);
        drop(jobs);
        world.meet().await;
        assert_eq!(world.known().unwrap().shown, Some(hash));
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&node, "viewer").await;
    });
}

/// A notice about a file whose bytes have not changed. Only the save of
/// the read fails. Its retry needs no other notice or look.
#[test]
fn a_refused_read_clears_its_problem_on_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    write(&root, "first.txt", 1);
    worker::run(async {
        let device = sharing(&base, profiles.path(), None).await;
        let node = &device.node;
        node.files_rest().await.unwrap();
        write_at(&base, "first.txt", 1, 0, 1);
        fs::rename(base.join("first.txt"), root.join("first.txt")).unwrap();
        node.folder_news("first.txt").await;
        goes_on(&device);
        node.looks_end().await.unwrap();
        let read = node.hold_finished_read();
        goes_on(&device);
        let (path, release) = read.await.unwrap();
        assert_eq!(path, "first.txt");
        let counter = Arc::new(AtomicUsize::new(0));
        node.set_store_fault(lalia_node::StoreFault::CommitHook {
            fail_at: Some(0),
            counter: counter.clone(),
        });
        release.send(()).unwrap();
        node.looks_end().await.unwrap();
        node.set_store_fault(lalia_node::StoreFault::None);
        assert_eq!(counter.load(Ordering::SeqCst), 1);
        let own = only_folder(&device);
        assert_eq!(own.look, Look::Reading { left: 1 });
        let why = own.problem.unwrap();
        assert!(why.contains("constraint failed"), "{why}");
        assert_eq!(node.files_due(), None);
        assert_eq!(node.folders_due(), Some(device.now() + MINUTE));
        // The read succeeds, but its list is still waiting for the hour.
        goes_on(&device);
        node.looks_end().await.unwrap();
        let own = only_folder(&device);
        assert_eq!(own.look, Look::Quiet);
        assert!(node.folders_due().unwrap() > device.now());
        assert_eq!(own.problem, Some(why), "list deferred");
        settled(&device).await;
        let own = only_folder(&device);
        assert_eq!(own.look, Look::Quiet);
        assert_eq!(own.problem, None, "saved the read on retry");
        worker::shutdown(node, "sharer").await;
    });
}

/// The look gives the names at once. If their list does not fit, finishing
/// the first round of reading cannot clear that error. Sending the full
/// list a minute later can, without a new look.
#[test]
fn a_refused_names_list_waits_for_a_successful_send() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    let first = write(&root, "first.txt", 1);
    worker::run(async {
        let device = sharing(&base, profiles.path(), Some(Watches::None)).await;
        let node = &device.node;
        let before = folder(&device);
        let next = write(&root, "next.txt", 2);
        node.set_free_room(Some(0)).await.unwrap();
        node.look_again((seed_aud(1), only_folder(&device).share.share));
        node.looks_end().await.unwrap();
        let own = only_folder(&device);
        assert_eq!(own.look, Look::Reading { left: 1 });
        assert_eq!(folder(&device), before);
        let why = own.problem.expect("the names did not fit");
        assert!(why.contains("Not enough room"), "{why}");
        assert_eq!(node.folders_due(), Some(device.now() + MINUTE));
        node.set_free_room(None).await.unwrap();
        assert_eq!(only_folder(&device).problem.as_ref(), Some(&why));
        // A player can ask for the list before the bytes have been read.
        node.lists_read().await.unwrap();
        let share = own.share.share;
        let film = folder_film(seed_aud(1), &share, BlobHash::from_bytes(next.2));
        node.tell_film(&film).await.unwrap();
        assert_eq!(folder(&device).unwrap().list.unwrap().files, 2);
        assert_eq!(only_folder(&device).problem, Some(why), "only the names");
        settled(&device).await;
        let files = [("first.txt".into(), first), ("next.txt".into(), next)];
        let sent = folder(&device).unwrap().list.unwrap().hash;
        assert_eq!(sent, list_of(&files.into()));
        assert_eq!(only_folder(&device).problem, None, "sent the full list");
        worker::shutdown(node, "sharer").await;
    });
}

/// No further notice or click after the last read. Its list alone does
/// not fit, and the folder must try it again by itself.
#[test]
fn a_refused_final_list_goes_out_when_room_returns() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    let first = write(&root, "first.txt", 1);
    worker::run(async {
        let device = sharing(&base, profiles.path(), Some(Watches::None)).await;
        let node = &device.node;
        let next = write(&root, "next.txt", 2);
        node.look_again((seed_aud(1), only_folder(&device).share.share));
        node.looks_end().await.unwrap();
        let names = folder(&device).unwrap().list.unwrap();
        assert_eq!(names.files, 2);
        assert_eq!(only_folder(&device).look, Look::Reading { left: 1 });
        assert_eq!(node.folders_due(), Some(device.now() + MINUTE));
        node.set_free_room(Some(0)).await.unwrap();
        goes_on(&device);
        node.looks_end().await.unwrap();
        let own = only_folder(&device);
        assert_eq!(node.folder_reading(&own.share).await.unwrap().ready, 2);
        for (mb, room) in [(1, -2_000_000), (3, -2_000_000), (3, 1_000_000)] {
            let due = device.now() + MINUTE;
            let own = only_folder(&device);
            assert_eq!(own.look, Look::Quiet);
            assert!(own.written.is_empty());
            let why = own.problem.unwrap();
            assert_eq!(
                why,
                format!("Not enough room. Free up another {mb} MB to add this file.")
            );
            assert_eq!(node.folders_due(), Some(due), "nothing retries the list");
            node.set_free_room(Some(room)).await.unwrap();
            device.advance(due - 1);
            node.looks_end().await.unwrap();
            assert_eq!(folder(&device).unwrap().list, Some(names));
            assert_eq!(only_folder(&device).problem, Some(why));
            device.advance(due);
            node.looks_end().await.unwrap();
        }
        let files = [("first.txt".into(), first), ("next.txt".into(), next)];
        let sent = folder(&device).unwrap().list.unwrap().hash;
        assert_eq!(sent, list_of(&files.into()));
        assert_eq!(node.folders_due(), None);
        assert_eq!(only_folder(&device).problem, None);
        worker::shutdown(node, "sharer").await;
    });
}

/// The walk finishes, but before its names can go out an earlier read
/// learns that the disk has gone. The older answer must not win.
#[test]
fn a_read_loses_the_disk_while_the_look_sends_names() {
    use lalia_node::sync::folders::observe::silence;

    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    let first = write(&root, "first.txt", 1);
    worker::run(async {
        let device = sharing(&base, profiles.path(), Some(Watches::None)).await;
        let node = &device.node;
        let key = (seed_aud(1), only_folder(&device).share.share);
        let long = write(&root, "long.mkv", 3);
        node.look_again(key.clone());
        node.looks_end().await.unwrap();
        let names = folder(&device).unwrap().list;
        let read = node.hold_finished_read();
        goes_on(&device);
        let (path, resume) = worker::waits("the first read", read).await.unwrap();
        assert_eq!(path, "long.mkv");
        // The walk has passed the root. Only the next check of the
        // root, before saving the names, asks about its parent again.
        let wait = async |gate: &Arc<silence::Silent>, what: &str| {
            let held = gate.clone();
            let asked = tokio::task::spawn_blocking(move || held.is_asked());
            worker::waits(what, asked).await.unwrap();
        };
        let walk = Arc::new(silence::drive(root.join("first.txt")));
        node.look_again(key.clone());
        wait(&walk, "the walk to enter Films").await;
        let send = Arc::new(silence::drive(base.join(".lalia-own")));
        drop(walk);
        wait(&send, "the names to reach the disk check").await;
        fs::rename(&root, base.join("away")).unwrap();
        resume.send(()).unwrap();
        worker::waits("the read to cancel the send", node.lists_sent())
            .await
            .unwrap();
        away(&device, MISSING);
        drop(send);
        node.looks_end().await.unwrap();
        away(&device, MISSING);
        assert_eq!(folder(&device).unwrap().list, names);
        fs::rename(base.join("away"), &root).unwrap();
        node.look_again(key);
        settled(&device).await;
        let files = [("first.txt".into(), first), ("long.mkv".into(), long)];
        let sent = folder(&device).unwrap().list.unwrap().hash;
        assert_eq!(sent, list_of(&files.into()));
        assert_eq!(only_folder(&device).look, Look::Quiet);
        assert_eq!(only_folder(&device).problem, None);
        worker::shutdown(node, "sharer").await;
    });
}

/// The disk keeps refusing the same step. Drain even the wake from stop,
/// then let the timer make one more attempt while the disk is full.
async fn refused_again(device: &Device, start: usize) -> u64 {
    let node = &device.node;
    let due = node.files_due().expect("first refusal");
    assert_eq!(node.store_due(), Some(due));
    node.files_rest().await.unwrap();
    node.lists_read().await.unwrap();
    let before = node.list_passes();
    let first = before - start;
    // Includes the changes of the look itself, before the first attempt.
    eprintln!("{first} passes before the first timer");
    assert!((1..=32).contains(&first));
    assert_eq!(node.files_refused(), 1);
    device.advance(due);
    until(device, |_| node.files_refused() >= 2).await;
    node.files_rest().await.unwrap();
    node.lists_read().await.unwrap();
    let later = node.files_due().expect("second refusal");
    assert!(later > due);
    assert_eq!(node.store_due(), Some(later));
    device.advance(later - 1);
    node.lists_read().await.unwrap();
    let passes = node.list_passes() - before;
    eprintln!(
        "list passes after one timer: {passes}, refused: {}",
        node.files_refused()
    );
    assert!((1..=12).contains(&passes));
    assert_eq!(node.files_refused(), 2);
    node.set_store_fault(lalia_node::StoreFault::None);
    later
}

/// A saved Get succeeds, but the last write, clearing the wish, fails.
#[test]
fn a_refused_list_wish_waits_for_the_store_timer() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        world.meet().await;
        // Nobody can give the file while the wish is being cleared.
        worker::shutdown(&world.sharer.node, "sharer").await;
        let device = &world.viewer;
        let node = &device.node;
        node.files_unlinked(world.sharer.id).await.unwrap();
        node.files_rest().await.unwrap();
        let held = node.hold_lists().await;
        let key = (seed_aud(1), world.share.clone());
        let wish = (key.clone(), "a.txt".to_owned());
        node.get_when_ready(key, wish.1.clone(), true)
            .await
            .unwrap();
        let commits = Arc::new(AtomicUsize::new(0));
        // Allow saving the download folder and the wanted file.
        node.set_store_fault(lalia_node::StoreFault::CommitHook {
            fail_at: Some(2),
            counter: commits.clone(),
        });
        let start = node.list_passes();
        drop(held);
        node.lists_read().await.unwrap();
        assert_eq!(commits.load(Ordering::SeqCst), 3);
        let due = refused_again(device, start).await;
        assert_eq!(commits.load(Ordering::SeqCst), 4);
        assert_eq!(node.saved_wishes().unwrap(), std::slice::from_ref(&wish));
        assert_eq!(node.folder_uses()[&wish].0.bytes, Bytes::Wanted);
        device.advance(due);
        until(device, |_| node.files_due().is_none()).await;
        node.lists_read().await.unwrap();
        assert!(node.saved_wishes().unwrap().is_empty());
        assert_eq!(node.folder_uses()[&wish].0.bytes, Bytes::Wanted);
        worker::shutdown(node, "viewer").await;
    });
}

/// The chat can be written. Only the commit of the new list entry fails.
#[test]
fn a_refused_list_entry_waits_for_the_store_timer() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let root = base.join("Films");
    write(&root, "first.txt", 1);
    write(&root, "other.txt", 2);
    worker::run(async {
        let device = sharer(&base, profiles.path(), Some(Watches::None)).await;
        let node = &device.node;
        share_another(&device, &root).await;
        let before = folder(&device).unwrap();
        assert_eq!(before.list.unwrap().files, 2);
        node.files_rest().await.unwrap();
        let refused = Arc::new(AtomicUsize::new(0));
        node.set_store_fault(lalia_node::StoreFault::NoRoomForRecords {
            refused: refused.clone(),
        });
        let start = node.list_passes();
        fs::remove_file(root.join("first.txt")).unwrap();
        node.look_again((seed_aud(1), only_folder(&device).share.share));
        node.looks_end().await.unwrap();
        node.lists_read().await.unwrap();
        assert!(refused.load(Ordering::SeqCst) > 0);
        let due = refused_again(&device, start).await;
        assert_eq!(refused.load(Ordering::SeqCst), 2);
        assert_eq!(folder(&device), Some(before));
        device.advance(due);
        until(&device, |d| folder(d).unwrap().list.unwrap().files == 1).await;
        node.lists_sent().await.unwrap();
        assert_eq!(only_folder(&device).problem, None);
        assert_eq!(node.files_due(), None);
        worker::shutdown(node, "sharer").await;
    });
}

/// Who follows a folder does not click. Its files come when the folder for
/// them is back, also without a newer list.
#[test]
fn a_followed_file_waits_for_its_folder_without_a_click() {
    followed_file(false, true);
}

/// A read failed while the source was away. Only a notice tells the
/// sharer to look again. The viewer may have lost its folder by then.
#[test]
fn a_withdrawn_file_comes_back_to_a_follower_without_a_click() {
    for missing in [false, true] {
        followed_file(true, missing);
    }
}

fn followed_file(withdrawn: bool, missing: bool) {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        world.meet().await;
        // Read the source either while it is gone or only after it returns.
        let held = (!withdrawn).then(|| hold_disks(world.sharer.node.disk_holds()));
        world.step(Op::Plug).await;
        world.step(Op::Follow(false)).await;
        world.meet().await;
        let key = ((seed_aud(1), world.share.clone()), "a.txt".to_owned());
        let state = |world: &World| world.viewer.node.folder_uses()[&key].1.clone();
        if withdrawn {
            let gone = passes(&mut world, |w| state(w) == FileState::NobodyLeft);
            worker::waits("the sharer withdrew the file", gone).await;
            assert_eq!(world.viewer.node.files_due(), None);
        }
        let (loaded, away) = (world.loaded(), base.join("Viewer/away"));
        if missing {
            fs::rename(&loaded, &away).unwrap();
        }
        world.step(Op::Plug).await;
        drop(held);
        if withdrawn {
            worker::waits("the disk was moved", world.sharer.node.folder_noticed()).await;
            worker::waits("the sharer looked again", world.looked()).await;
            world.after_look();
        }
        world.viewer.knows(&world.sharer);
        if missing {
            let absent = passes(&mut world, |w| matches!(state(w), FileState::NotThere(_)));
            worker::waits("the viewer missed its folder", absent).await;
            world.viewer.node.files_rest().await.unwrap();
            let first = world.viewer.node.files_due().expect("the first try");
            world.viewer.advance(first);
            let later = |d: &Device| d.node.files_due().is_some_and(|due| due > first);
            worker::waits("the second try", until(&world.viewer, later)).await;
            assert!(matches!(state(&world), FileState::NotThere(_)));
            assert!(!loaded.exists(), "it was made");
            fs::rename(&away, &loaded).unwrap();
            let second = world.viewer.node.files_due().expect("the second try");
            world.viewer.advance(second);
        }
        let saved = until(&world.viewer, |_| {
            matches!(state(&world), FileState::Saved(_))
        });
        worker::waits("the viewer saved the followed file", saved).await;
        assert_eq!(fs::read(loaded.join("a.txt")).unwrap(), [0; 1]);
        assert_eq!(world.stamp(), world.sent, "a new list went out");
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&world.viewer.node, "viewer").await;
    });
}

/// A list comes while a click waits for the disk. The click was on what the
/// list before it said, and what comes of it is as the new one says.
#[test]
fn a_click_that_a_list_overtakes_follows_that_list() {
    enum Click {
        Follow,
        Changed,
        Gone,
    }
    for click in [Click::Follow, Click::Changed, Click::Gone] {
        let (base, profiles) = (place(), place());
        fs::create_dir(profiles.path().join("other")).unwrap();
        let base = fs::canonicalize(base.path()).unwrap();
        worker::run(async {
            let mut world = World::new(&base, profiles.path(), 1).await;
            world.write("b.txt", 2);
            let key = (seed_aud(1), world.share.clone());
            world.sharer.node.look_again(key.clone());
            world.looked().await;
            world.after_look();
            world.meet().await;
            let node = world.viewer.node.clone();
            let old = world.known["b.txt"];
            let clicked = async {
                if matches!(click, Click::Follow) {
                    let all = node.follow_folder(key.clone(), String::new(), false);
                    return all.await.unwrap();
                }
                let pick = Pick {
                    key: key.clone(),
                    path: "b.txt".into(),
                    size: old.0,
                    hash: Some(BlobHash::from_bytes(old.2)),
                };
                let got = node.get_folder_files(vec![pick]).await.unwrap();
                assert_eq!(got, [PickState::Good]);
            };
            let mut clicked = std::pin::pin!(clicked);
            let held = node.hold_clicks().await;
            let waits = n0_future::future::poll_once(&mut clicked).await;
            assert!(waits.is_none(), "the click did not wait");

            match click {
                Click::Follow | Click::Changed => world.write("b.txt", 7),
                Click::Gone => {
                    fs::remove_file(base.join("Films/b.txt")).unwrap();
                    world.disk.remove("b.txt");
                }
            }
            world.sharer.node.look_again(key.clone());
            world.looked().await;
            world.after_look();
            world.meet().await;
            node.lists_read().await.unwrap();
            let followed = node.lists_followed();
            worker::waits("the new list is followed", followed).await;
            drop(held);
            clicked.await;
            // Before that a file that is still wanted looks like one that is not.
            node.files_loaded().await.unwrap();

            let listed = world.listed.get("b.txt").map(|file| file.2);
            let wanted = |device: &Device| {
                let uses = device.node.folder_uses();
                let of = uses.get(&(key.clone(), "b.txt".to_owned()));
                of.map(|(row, _)| *row.file.hash.as_bytes())
            };
            let follows = until(&world.viewer, |viewer| wanted(viewer) == listed);
            worker::waits("the click takes what the new list says", follows).await;
            worker::shutdown(&world.sharer.node, "sharer").await;
            worker::shutdown(&world.viewer.node, "viewer").await;
        });
    }
}

/// The list passed over two files that were here. Before either could be
/// saved the only local source changed (HEGEL_SEED=440963903568, batch 8).
#[test]
fn files_wanted_again_follow_the_list_already_here() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 3).await;
        let key = (seed_aud(1), world.share.clone());
        world.write("b/c.txt", 3);
        world.sharer.node.look_again(key.clone());
        world.looked().await;
        world.after_look();
        world.meet().await;

        // A file in the message field has the same bytes as both.
        let node = world.viewer.node.clone();
        let path = base.join("local.txt");
        fs::write(&path, [0; 3]).unwrap();
        node.set_files_stay(true);
        let n = node.next_draft_file().await.unwrap();
        let draft = node.add_draft_file(n, key.0, FeatureLabel::Chat, path.clone(), false);
        let (file, _) = draft.await.unwrap().unwrap();
        let picks = ["a.txt", "b/c.txt"].map(|path| Pick {
            key: key.clone(),
            path: path.into(),
            size: file.size,
            hash: Some(file.hash),
        });
        let held = hold_disks(node.disk_holds());
        let reads = node.only_hung(path.clone(), 0);
        assert_eq!(
            node.get_folder_files(picks.into()).await.unwrap(),
            [PickState::Good; 2]
        );
        tokio::task::spawn_blocking(move || reads.recv().unwrap())
            .await
            .unwrap();

        world.write("a.txt", 7);
        fs::remove_file(base.join("Films/b/c.txt")).unwrap();
        world.disk.remove("b/c.txt");
        world.sharer.node.look_again(key.clone());
        world.looked().await;
        world.after_look();
        let list = list_of(&world.listed);
        passes(&mut world, |w| w.known().unwrap().shown == Some(list)).await;
        node.lists_read().await.unwrap();
        node.lists_followed().await;
        node.files_loaded().await.unwrap();
        let uses = node.folder_uses();
        assert_eq!(uses.len(), 2);
        assert!(
            uses.values()
                .all(|(r, _)| r.bytes.may_be_read() && !is_saved(r))
        );

        fs::write(&path, b"changed").unwrap();
        drop(held);
        until(&world.viewer, |_| {
            node.folder_uses()
                .values()
                .all(|(r, _)| r.file.hash != file.hash || r.bytes == Bytes::Wanted)
        })
        .await;
        node.lists_read().await.unwrap();
        node.lists_followed().await;
        node.files_loaded().await.unwrap();
        let uses = node.folder_uses();
        assert_eq!(uses.len(), 1, "{uses:?}");
        let a = (key, "a.txt".into());
        assert_eq!(*uses[&a].0.file.hash.as_bytes(), world.listed["a.txt"].2);
        passes(&mut world, |_| is_saved(&node.folder_uses()[&a].0)).await;
        assert_eq!(fs::read(world.loaded().join("a.txt")).unwrap(), [0; 7]);
        assert!(!world.loaded().join("b/c.txt").exists());
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&node, "viewer").await;
    });
}

/// The lists are being read while the person clicks Follow for the first time,
/// and the folder for the copies vanishes at once. The person is told why
/// nothing comes, and it comes when the folder is back.
#[test]
fn a_folder_that_vanishes_at_the_click_is_told_and_asked_again() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        world.meet().await;
        let node = world.viewer.node.clone();
        let key = (seed_aud(1), world.share.clone());
        let problem = || node.follows().unwrap()[0].2.clone();
        let goes_on = worker::waits("the lists are read again", node.hold_lists()).await;
        let turn = node.hold_follow(key.clone()).await;
        let follow = node.follow_folder(key.clone(), String::new(), false);
        follow.await.unwrap();
        let (loaded, away) = (world.loaded(), base.join("Viewer/away"));
        fs::rename(&loaded, &away).unwrap();
        drop(turn);
        let what = "the click has found no folder";
        worker::waits(what, node.lists_followed()).await;
        assert!(problem().unwrap().contains("not there"));

        goes_on.send(()).unwrap();
        node.lists_read().await.unwrap();
        worker::waits("the lists are followed", node.lists_followed()).await;
        let told = problem().is_some_and(|why| why.contains("not there"));
        assert!(told, "nothing comes, and nobody says why");

        fs::rename(&away, &loaded).unwrap();
        // The next change of anything asks for it.
        drop(worker::waits("a change", node.hold_lists()).await);
        let wants = |device: &Device| {
            let uses = device.node.folder_uses();
            uses.contains_key(&(key.clone(), "a.txt".to_owned()))
        };
        worker::waits("it is asked again", until(&world.viewer, wants)).await;
        worker::waits("the lists are followed", node.lists_followed()).await;
        assert_eq!(problem(), None);
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&world.viewer.node, "viewer").await;
    });
}

/// The first list is already kept as seen. Only the mark that the folder
/// itself is new changes when the person sees it.
#[test]
fn marking_the_first_list_wakes_its_readers() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        world.meet().await;
        let node = &world.viewer.node;
        node.files_rest().await.unwrap();
        node.lists_read().await.unwrap();
        let known = world.known().unwrap();
        assert_eq!(known.seen, Seen::Nothing);
        let list = known.shown.unwrap();
        let rows = node.file_table().unwrap();
        let files = node.watch_files();
        let key = (seed_aud(1), world.share.clone());
        node.mark_folders_seen(vec![(key, list)]).await.unwrap();
        node.files_rest().await.unwrap();
        assert_eq!(rows, node.file_table().unwrap());
        assert!(files.has_changed().unwrap(), "the mark woke nobody");
        node.lists_read().await.unwrap();
        assert_eq!(world.known().unwrap().seen, Seen::Files(list, known.files));
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(node, "viewer").await;
    });
}

/// The older opening reaches the node last. The picture gets its turn
/// back when both films are fed, the folder download when both close.
#[test]
fn a_picture_and_a_folder_download_keep_their_pieces_across_two_clicks() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 4 << 20).await;
        world.write("b.txt", (4 << 20) + 1);
        world.write("c.txt", (4 << 20) + 2);
        world.step(Op::Show).await;
        let chat = seed_aud(1);
        let files = post_with_files(&world.sharer, 1 << 17).await;
        let picture = &files[1];
        assert!((1 << 20..2 << 20).contains(&picture.size));
        passes(&mut world, |w| w.viewer.shown(chat) == ["two files"]).await;
        let rows = world.sharer.node.file_table().unwrap();
        let row = rows
            .iter()
            .find(|r| r.file.hash == picture.blob_hash)
            .unwrap();
        let node = world.viewer.node.clone();
        node.files_rest().await.unwrap();
        node.let_come(Some(8));
        assert_eq!(world.get("a.txt").await, Some(PickState::Good));
        let hash = |path: &str| BlobHash::from_bytes(world.listed[path].2);
        let progress = |hash| {
            node.files(&[chat]).into_iter().find_map(|(row, state)| {
                if row.file.hash == hash
                    && let FileState::Fetching { done, .. } = state
                {
                    return Some(done);
                }
                None
            })
        };
        let a = hash("a.txt");
        let started = until(&world.viewer, |_| progress(a).is_some_and(|n| n > 0));
        worker::waits("a prefix of the download", started).await;
        node.let_come(Some(0));
        let prefix = progress(a).unwrap();
        let asked = node.want_file(row.key.clone(), None).await.unwrap();
        assert_eq!(asked, lalia_node::Asked::Done);
        let pixels = || progress(picture.blob_hash);
        until(&world.viewer, |_| pixels().is_some()).await;
        node.let_come(Some(8));
        until(&world.viewer, |_| pixels().is_some_and(|n| n > 0)).await;
        node.let_come(Some(0));
        let first = pixels().unwrap();
        let b = folder_film(chat, &world.share, hash("b.txt"));
        let c = folder_film(chat, &world.share, hash("c.txt"));
        let mut older = Box::pin(node.film_when_here(&b, 1));
        let mut newer = Box::pin(node.film_when_here(&c, 2));
        tokio::select! {
            _ = &mut newer => panic!("C opened before a piece came"),
            _ = until(&world.viewer, |_| progress(hash("c.txt")).is_some()) => {}
        }
        tokio::select! {
            _ = &mut older => panic!("B opened before a piece came"),
            _ = &mut newer => panic!("C opened before a piece came"),
            _ = until(&world.viewer, |_| node.waiting_films().len() == 2) => {}
        }
        assert_eq!(node.waiting_films(), [hash("c.txt"), hash("b.txt")]);
        node.let_come(Some(3));
        let c = tokio::select! {
            biased;
            _ = &mut older => panic!("B took C's turn"),
            result = newer => result.unwrap().unwrap(),
        };
        // Leave B's opening pending until we see its turn. It could
        // otherwise take the last permit of C and finish before we look.
        until(&world.viewer, |_| progress(hash("b.txt")).is_some()).await;
        node.let_come(Some(3));
        let b = older.await.unwrap().unwrap();
        node.let_come(Some(0));
        let mut requests = node.file_requests();
        let resumes = requests.wait_for(|r| r.is_some_and(|(_, h, _)| h == picture.blob_hash));
        let request = *worker::waits("the rest of the picture", resumes)
            .await
            .unwrap();
        assert!(request.unwrap().2 >= first, "lost the picture prefix");
        assert!(pixels().is_some_and(|n| n >= first));
        // Enough for the picture (under 128 pieces), too few to finish
        // even one of the films before the players close.
        node.let_come(Some(160));
        let ready = || {
            node.files(&[chat])
                .iter()
                .any(|(r, _)| r.file.hash == picture.blob_hash && r.bytes == Bytes::Here)
        };
        until(&world.viewer, |_| ready()).await;
        let decoded = node
            .picture(picture.blob_hash, picture.size, 1)
            .await
            .unwrap();
        let (frame, motion) = decoded.unwrap();
        assert_eq!(frame.pixels.rgba.len(), 4);
        // The large GIF repeats the same pixel, with no delay specified.
        let second = motion.unwrap().advance().unwrap();
        assert_eq!(second.pixels.rgba, frame.pixels.rgba);
        assert_eq!(second.delay_ms, 100);
        node.let_come(Some(0));
        drop((b, c));
        until(&world.viewer, |_| progress(a).is_some()).await;
        let resumes = requests.wait_for(|r| r.is_some_and(|(_, h, _)| h == a));
        let request = *worker::waits("the rest of the download", resumes)
            .await
            .unwrap();
        assert!(request.unwrap().2 >= prefix, "lost the folder prefix");
        assert!(progress(a).is_some_and(|n| n >= prefix));
        node.let_come(None);
        world.meet().await;
        assert_eq!(
            on_disk(&world.loaded().join("a.txt")).2,
            world.listed["a.txt"].2
        );
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&node, "viewer").await;
    });
}

/// The giver stops before the first piece of A. B can open anyway. Both
/// stay open when the older player asks last for a place neither has.
#[test]
fn the_newest_waiting_film_goes_first_until_it_can_read() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 8 << 20).await;
        world.write("b.txt", (8 << 20) + 1);
        world.step(Op::Show).await;
        let node = &world.viewer.node;
        node.files_rest().await.unwrap();
        let film = |path: &str| {
            let hash = BlobHash::from_bytes(world.listed[path].2);
            folder_film(seed_aud(1), &world.share, hash)
        };
        let (a, b) = (film("a.txt"), film("b.txt"));
        let one = BlobHash::from_bytes(world.listed["a.txt"].2);
        let two = BlobHash::from_bytes(world.listed["b.txt"].2);
        let fetching = |key: &FileKey| {
            node.files(&[key.chat])
                .iter()
                .any(|(row, state)| row.key == *key && matches!(state, FileState::Fetching { .. }))
        };
        node.let_come(Some(0));
        let mut first = Box::pin(node.film_when_here(&a, 1));
        let mut second = Box::pin(node.film_when_here(&b, 2));
        let mut requests = node.file_requests();
        tokio::select! {
            _ = &mut first => panic!("A opened without a byte"),
            _ = until(&world.viewer, |_| node.waiting_films() == [one]) => {}
        }
        requests.changed().await.unwrap();
        assert_eq!(
            *requests.borrow_and_update(),
            Some((world.sharer.id, one, 0))
        );
        assert!(fetching(&a));
        tokio::select! {
            _ = &mut first => panic!("A opened without a byte"),
            _ = &mut second => panic!("B opened without a byte"),
            _ = until(&world.viewer, |_| fetching(&b) && node.waiting_films() == [two, one]) => {}
        }
        node.let_come(Some(3));
        let mut newer = worker::waits("B opens before A", second)
            .await
            .unwrap()
            .unwrap();
        until(&world.viewer, |_| fetching(&a)).await;
        node.let_come(Some(3));
        let mut older = worker::waits("A resumes while B stays open", first)
            .await
            .unwrap()
            .unwrap();
        node.let_come(Some(0));
        let mut b_load = newer.loaded();
        let mut a_load = older.loaded();
        let mut b_read = Box::pin(newer.read(3 << 20, 1));
        let mut a_read = Box::pin(older.read(4 << 20, 1));
        tokio::select! {
            _ = &mut b_read => panic!("B's jump was already here"),
            r = b_load.wait_for(|load| load.waits) => drop(r.unwrap()),
        }
        tokio::select! {
            _ = &mut a_read => panic!("A's jump was already here"),
            r = a_load.wait_for(|load| load.waits) => drop(r.unwrap()),
        }
        until(&world.viewer, |_| node.waiting_films() == [two, one]).await;
        drop(
            requests
                .wait_for(|r| *r == Some((world.sharer.id, two, 3 << 20)))
                .await
                .unwrap(),
        );
        assert!(fetching(&b));
        node.let_come(Some(3));
        assert_eq!(
            worker::waits("B's jump", b_read).await.unwrap().as_ref(),
            &[0]
        );
        drop(
            requests
                .wait_for(|r| *r == Some((world.sharer.id, one, 4 << 20)))
                .await
                .unwrap(),
        );
        assert!(fetching(&a));
        assert_eq!(newer.read(0, 1).await.unwrap().as_ref(), &[0]);
        node.let_come(Some(3));
        assert_eq!(
            worker::waits("A's jump", a_read).await.unwrap().as_ref(),
            &[0]
        );
        // A second player of A waits further ahead. The older player
        // asks last. Cancelling just the newer read restores the old aim.
        node.let_come(Some(0));
        let mut third = node.film_when_here(&a, 3).await.unwrap().unwrap();
        let mut c_load = third.loaded();
        let mut c_read = Box::pin(third.read(7 << 20, 1));
        tokio::select! {
            _ = &mut c_read => panic!("the second player's jump was already here"),
            r = c_load.wait_for(|load| load.waits) => drop(r.unwrap()),
        }
        let mut back = Box::pin(older.read(2 << 20, 1));
        tokio::select! {
            _ = &mut back => panic!("the older player's jump was already here"),
            r = a_load.wait_for(|load| load.waits) => drop(r.unwrap()),
        }
        drop(
            requests
                .wait_for(|r| *r == Some((world.sharer.id, one, 7 << 20)))
                .await
                .unwrap(),
        );
        drop(c_read);
        assert!(!c_load.borrow().waits);
        drop(
            requests
                .wait_for(|r| *r == Some((world.sharer.id, one, 2 << 20)))
                .await
                .unwrap(),
        );
        node.let_come(Some(3));
        assert_eq!(
            worker::waits("A's old aim", back).await.unwrap().as_ref(),
            &[0]
        );
        drop(third);
        drop((older, newer));
        node.let_come(None);
        node.files_rest().await.unwrap();
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(node, "viewer").await;
    });
}

/// Collect between plays. After A and B close, the sharer goes away.
/// Playing A again needs both its beginning and a piece beyond a hole.
#[test]
fn recent_films_keep_their_pieces_in_close_order() {
    const SEEK: u64 = 5 << 20;
    const PIECE: u64 = 16 << 10;
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        let path = base.join("Films/a.txt");
        let mut bytes = vec![1; 8 << 20];
        bytes[SEEK as usize..].fill(2);
        fs::write(&path, bytes).unwrap();
        world.disk.insert("a.txt".into(), on_disk(&path));
        world.write("b.txt", 8 << 20);
        world.step(Op::Show).await;
        let node = &world.viewer.node;
        node.files_rest().await.unwrap();
        assert_eq!(node.file_room().await.unwrap().0, Some(10_000_000_000));
        let list = list_of(&world.listed);
        let film = |path: &str| {
            let hash = BlobHash::from_bytes(world.listed[path].2);
            (folder_film(seed_aud(1), &world.share, hash), hash)
        };
        let ((a, one), (b, two)) = (film("a.txt"), film("b.txt"));
        assert_ne!(one, two);
        let counted = async |hash: BlobHash| {
            let counted = node.files_counted().await.unwrap();
            let (_, proved, stored) = counted.iter().find(|c| c.0.hash == hash).copied().unwrap();
            assert!(proved > 3 * PIECE && proved <= stored && stored < SEEK);
            (proved, stored)
        };
        let closed = async |key: &FileKey, click: u32| {
            until(&world.viewer, |_| {
                node.file_table().unwrap().iter().all(|row| row.key != *key)
            })
            .await;
            node.files_rest().await.unwrap();
            let kept = node.stored_files().await.unwrap().unwrap();
            assert!(kept.contains(&one), "lost A after click {click}");
            assert_eq!(kept.contains(&two), click >= 2, "B after click {click}");
        };
        let play = async |key: &FileKey, hash: BlobHash, click: u32, expected: u8| {
            node.let_come(Some(3));
            let mut player = node.film_when_here(key, click).await.unwrap().unwrap();
            node.let_come(Some(0));
            let mut requests = node.file_requests();
            let mut read = Box::pin(player.read(SEEK, 1));
            let seek = Some((world.sharer.id, hash, SEEK));
            tokio::select! {
                _ = &mut read => panic!("the seek was already here"),
                r = requests.wait_for(|r| *r == seek) => drop(r.unwrap()),
            }
            node.let_come(Some(16));
            assert_eq!(read.await.unwrap().as_ref(), &[expected]);
            // The store can answer before the fetch reports its progress.
            // At most three pieces could have come before the seek.
            let proved = until(&world.viewer, |_| {
                node.files(&[key.chat]).iter().any(|(row, state)| {
                    row.key == *key
                        && matches!(state, FileState::Fetching { done, .. } if *done > 3 * PIECE)
                })
            });
            worker::waits("proof beyond the hole", proved).await;
            node.let_come(Some(0));
            // One permit might already have been taken. Wait for that run
            // to end and the next to block at its first piece. In particular
            // B must fit by itself at the limit computed before it closes.
            let mut back = Box::pin(player.read(2 << 20, 1));
            let gated = Some((world.sharer.id, hash, 2 << 20));
            tokio::select! {
                _ = &mut back => panic!("a piece came through the closed gate"),
                r = requests.wait_for(|r| *r == gated) => drop(r.unwrap()),
            }
            let parts = counted(hash).await;
            drop(back);
            drop(player);
            closed(key, click).await;
            parts
        };
        let (first, _) = play(&a, one, 1, 2).await;
        let (_, b_size) = play(&b, two, 2, 0).await;
        worker::shutdown(&world.sharer.node, "sharer").await;
        let open = worker::waits("the cached beginning", node.film_when_here(&a, 3)).await;
        let mut again = open.unwrap().unwrap();
        assert!(again.loaded().borrow().ahead(again.size()).end < SEEK);
        assert_eq!(again.read(0, 1).await.unwrap().as_ref(), &[1]);
        let jump = worker::waits("the cached seek", again.read(SEEK, 1)).await;
        assert_eq!(jump.unwrap().as_ref(), &[2]);
        let (proved, a_size) = counted(one).await;
        assert!(proved >= first, "lost A's proof beyond the hole");
        drop(again);
        closed(&a, 3).await;
        // Either partial alone fits. Closing A again made B the older one.
        node.set_file_limit(Some(a_size.max(b_size))).await.unwrap();
        let kept = node.stored_files().await.unwrap().unwrap();
        assert!(kept.contains(&one), "the most recently closed film fits");
        assert!(!kept.contains(&two), "no room for the older film");
        node.set_file_limit(Some(0)).await.unwrap();
        let kept = node.stored_files().await.unwrap().unwrap();
        assert!(!kept.contains(&one));
        assert!(kept.contains(&list), "a needed list went");
        worker::shutdown(node, "viewer").await;
    });
}

/// The same two rows close in both orders before the driver can run.
/// A one-byte draft should need just the older film to make room.
#[test]
fn a_draft_can_make_room_from_two_closes_in_one_wake() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 4 << 20).await;
        world.write("b.txt", (4 << 20) + 1);
        world.write("c.txt", 1);
        world.step(Op::Show).await;
        let node = world.viewer.node.clone();
        node.files_rest().await.unwrap();
        let chat = seed_aud(1);
        let [one, two] = ["a.txt", "b.txt"].map(|p| BlobHash::from_bytes(world.listed[p].2));
        let [a, b] = [one, two].map(|hash| folder_film(chat, &world.share, hash));
        let path = base.join("draft.txt");
        fs::write(&path, b"x").unwrap();
        node.set_files_stay(false);
        for click in [1, 3] {
            if click == 3 {
                // No limit protects complete files. Pieces left by Play
                // can still make room for this draft.
                node.set_file_limit(None).await.unwrap();
            }
            node.let_come(Some(3));
            let first = node.film_when_here(&a, click).await.unwrap().unwrap();
            node.let_come(Some(0));
            let mut requests = node.file_requests();
            let mut second = Box::pin(node.film_when_here(&b, click + 1));
            let started = requests.wait_for(|r| r.is_some_and(|(_, h, _)| h == two));
            tokio::select! {
                _ = &mut second => panic!("B opened before a piece came"),
                r = started => drop(r.unwrap()),
            }
            node.let_come(Some(3));
            let second = second.await.unwrap().unwrap();
            node.let_come(Some(0));
            let driver = node.hold_file_driver().await;
            drop(first);
            drop(second);
            let (older, newer) = if click == 1 {
                (one, two)
            } else {
                // A, B, A: the last close of A must win even when all
                // three notifications arrive before the same transaction.
                let again = node.film_when_here(&a, 5).await.unwrap().unwrap();
                drop(again);
                (two, one)
            };
            drop(driver);
            until(&world.viewer, |_| {
                node.file_table()
                    .unwrap()
                    .iter()
                    .all(|r| r.key != a && r.key != b)
            })
            .await;
            node.files_rest().await.unwrap();
            let kept = node.stored_files().await.unwrap().unwrap();
            assert!(kept.contains(&one) && kept.contains(&two));
            node.set_free_room(Some(0)).await.unwrap();
            let number = node.next_draft_file().await.unwrap();
            let add = node.add_draft_file(number, chat, FeatureLabel::Chat, path.clone(), false);
            let error = add.await.unwrap_err().to_string();
            assert!(error.contains("Choose it again"), "{error}");
            node.files_rest().await.unwrap();
            let kept = node.stored_files().await.unwrap().unwrap();
            assert!(!kept.contains(&older));
            assert!(kept.contains(&newer));
            if click == 1 {
                // A download can make room from the other film too. The
                // test disk always reports zero, even after that eviction.
                let before = node.made_room();
                assert_eq!(world.get("c.txt").await, Some(PickState::Good));
                node.files_rest().await.unwrap();
                assert!(node.made_room() > before);
                assert!(!node.stored_files().await.unwrap().unwrap().contains(&newer));
                world.cancel("c.txt").await;
            }
            node.set_free_room(None).await.unwrap();
        }
        // A new list is announced before it is read. The old proof
        // survives a new neighbour, and ends only on a known removal.
        world.sharer.knows(&world.viewer);
        node.let_come(None);
        for (path, stays) in [("d.txt", true), ("a.txt", false)] {
            let reader = node.hold_lists().await;
            world.write(path, 2);
            world.sharer.node.look_again((chat, world.share.clone()));
            world.looked().await;
            world.after_look();
            let list = list_of(&world.listed);
            passes(&mut world, |w| {
                let newest = folder(&w.viewer).unwrap().list;
                newest.is_some_and(|l| l.hash == list)
            })
            .await;
            assert_ne!(world.known().unwrap().shown, Some(list));
            assert!(node.stored_files().await.unwrap().unwrap().contains(&one));
            reader.send(()).unwrap();
            passes(&mut world, |w| w.known().unwrap().shown == Some(list)).await;
            node.files_rest().await.unwrap();
            assert_eq!(
                node.stored_files().await.unwrap().unwrap().contains(&one),
                stays
            );
        }
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&node, "viewer").await;
    });
}

/// A failed player can close its connection before the app asks why.
#[test]
fn closing_an_unfinished_film_does_not_remove_it_from_its_folder() {
    #[derive(Clone, Copy, Debug)]
    enum Step {
        Close,
        StopWatching,
        Reopen,
        NewList,
    }
    use Step::*;

    // The read task releases its player before the driver can retire that
    // watch. A new player and a new list can each arrive on either side
    // of both. Check the reason for failure at every cut in every order.
    for reopen in 0..=2 {
        for list in 0..=3 {
            let mut steps = vec![Close, StopWatching];
            steps.insert(reopen, Reopen);
            steps.insert(list, NewList);
            eprintln!("{steps:?}");
            worker::run_history(history(steps));
        }
    }

    async fn history(steps: Vec<Step>) {
        let (base, profiles) = (place(), place());
        fs::create_dir(profiles.path().join("other")).unwrap();
        let base = fs::canonicalize(base.path()).unwrap();
        let mut world = World::new(&base, profiles.path(), 1 << 20).await;
        world.meet().await;
        let node = world.viewer.node.clone();
        let hash = BlobHash::from_bytes(world.listed["a.txt"].2);
        let key = folder_film(seed_aud(1), &world.share, hash);
        node.let_come(Some(3));
        let player = worker::waits("the first pieces", node.film_when_here(&key, 1)).await;
        let mut player = Some(player.unwrap().unwrap());
        let mut again = None;
        let row = || {
            node.file_table()
                .unwrap()
                .into_iter()
                .find(|r| r.key == key)
        };
        assert_eq!(row().unwrap().bytes, Bytes::Wanted);
        assert!(node.may_play(&key).await.unwrap());
        for step in steps {
            match step {
                Close => drop(player.take()),
                StopWatching if again.is_none() => {
                    let closed = until(&world.viewer, |_| {
                        row().is_none_or(|r| r.bytes != Bytes::Wanted)
                    });
                    worker::waits("the temporary watch ends", closed).await;
                }
                StopWatching => assert!(row().is_some(), "the second player is open"),
                Reopen => {
                    let open = worker::waits("open the same film", node.film_when_here(&key, 2));
                    again = Some(open.await.unwrap().unwrap());
                }
                NewList => {
                    node.let_come(None);
                    world.write("other.txt", 3);
                    world.step(Op::Show).await;
                }
            }
            assert_eq!(
                node.posted_name(&key).await.unwrap().as_deref(),
                Some("a.txt")
            );
            assert!(node.may_play(&key).await.unwrap(), "after {step:?}");
        }
        drop(again);
        node.files_rest().await.unwrap();
        assert!(node.may_play(&key).await.unwrap());
        world.write("a.txt", 3);
        world.step(Op::Show).await;
        node.lists_read().await.unwrap();
        assert!(!node.may_play(&key).await.unwrap());
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&node, "viewer").await;
    }
}

/// The list that replaced the film has already been read. Nothing more
/// happens to the folder when the last player closes.
#[test]
fn closing_the_last_player_releases_an_unlisted_film() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        world.meet().await;
        let node = world.viewer.node.clone();
        let hash = BlobHash::from_bytes(world.listed["a.txt"].2);
        let key = folder_film(seed_aud(1), &world.share, hash);
        let one = node.film_when_here(&key, 1).await.unwrap().unwrap();
        let two = node.film_when_here(&key, 2).await.unwrap().unwrap();
        world.write("a.txt", 3);
        world.step(Op::Show).await;
        node.files_rest().await.unwrap();
        node.lists_read().await.unwrap();
        assert_ne!(world.listed["a.txt"].2, *hash.as_bytes());
        let files = node.watch_files();
        drop(one);
        assert!(node.may_play(&key).await.unwrap());
        assert!(!files.has_changed().unwrap(), "another player is open");
        drop(two);
        assert!(files.has_changed().unwrap(), "closing woke nobody");
        node.lists_read().await.unwrap();
        assert!(!node.may_play(&key).await.unwrap());
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&node, "viewer").await;
    });
}

/// Two lists came after the one on the screen, and only the first of them is
/// here. So it is shown while Lalia still has the one that the person marks as
/// seen. That counts, and what came since is new.
#[test]
fn a_list_that_was_just_replaced_can_be_marked() {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        world.meet().await;
        world.sharer.knows(&world.viewer);
        let node = world.viewer.node.clone();
        // Each reading of the lists waits, and the next one is told to wait
        // before it goes on.
        let mut goes_on = worker::waits("a reading", node.hold_lists()).await;
        let mut sent = Vec::new();
        for (path, last) in [("b.txt", false), ("c.txt", true)] {
            world.write(path, 2);
            let key = (seed_aud(1), world.share.clone());
            world.sharer.node.look_again(key);
            world.looked().await;
            world.after_look();
            let list = list_of(&world.listed);
            sent.push(list);
            let named = |world: &World| {
                let now = folder(&world.viewer).unwrap().list;
                now.is_some_and(|now| now.hash == list)
            };
            let names = passes(&mut world, named);
            worker::waits("the name of the list", names).await;
            let next = node.hold_lists().await;
            std::mem::replace(&mut goes_on, next).send(()).unwrap();
            // It is wanted now, and the first of them comes.
            let comes = passes(&mut world, |world| {
                let rows = world.viewer.node.file_table().unwrap();
                let mut rows = rows.iter().filter(|row| row.file.hash == list);
                rows.any(|row| last || row.bytes == Bytes::Here)
            });
            worker::waits("the list itself", comes).await;
        }
        let next = node.hold_lists().await;
        std::mem::replace(&mut goes_on, next).send(()).unwrap();
        let shown = |world: &World| world.known().unwrap().shown;
        let shows = passes(&mut world, |world| shown(world) == Some(sent[0]));
        worker::waits("the first of them is shown", shows).await;

        let after_the_click = async {
            node.mark_folders_seen(Vec::new()).await.unwrap();
            goes_on.send(()).unwrap();
        };
        tokio::join!(biased; world.mark_seen(false), after_the_click);
        worker::waits("the last list", world.meet()).await;
        assert!(world.marked.is_some(), "the click was lost");
        worker::shutdown(&world.sharer.node, "sharer").await;
        worker::shutdown(&world.viewer.node, "viewer").await;
    });
}

/// Let everything through between the two until it holds.
async fn passes(world: &mut World, done: impl Fn(&World) -> bool) {
    let mut files = world.viewer.node.watch_files();
    let mut own_files = world.sharer.node.watch_files();
    while !done(world) {
        pass(&mut world.sharer, &world.viewer).await;
        pass(&mut world.viewer, &world.sharer).await;
        // As in meet, let the viewer retry its folder after a restart.
        if let Some(due) = world.viewer.node.files_due() {
            world.viewer.advance(due.max(world.viewer.now()));
        }
        if done(world) {
            return;
        }
        tokio::select! {
            () = world.sharer.changed() => {}
            () = world.viewer.changed() => {}
            r = files.changed() => r.unwrap(),
            r = own_files.changed() => r.unwrap(),
        }
    }
}

/// The sharer reads a large folder for days. What somebody asks for is read
/// before all of it, and comes, also if they closed Lalia meanwhile.
#[test]
fn what_somebody_asks_for_is_read_first() {
    for (looks, room) in [(false, false), (true, false), (true, true)] {
        let (base, profiles) = (place(), place());
        fs::create_dir(profiles.path().join("other")).unwrap();
        let base = fs::canonicalize(base.path()).unwrap();
        worker::run(async {
            let mut world = World::new(&base, profiles.path(), 1).await;
            world.meet().await;
            for (path, size) in [("1.txt", 2), ("2.txt", 3), ("last.txt", 4)] {
                world.write(path, size);
            }
            let key = (seed_aud(1), world.share.clone());
            // It is read first, and that does not end.
            let held = hold_disks(world.sharer.node.disk_holds());
            // Let the lookup of the disk through. Only the read can give way.
            let hung = (world.sharer.node).only_hung(base.join("Films/1.txt"), 1);
            world.sharer.node.look_again(key.clone());
            world.sharer.node.looks_end().await.unwrap();
            goes_on(&world.sharer);
            let begins = move || {
                hung.recv().unwrap();
                hung
            };
            let hung = worker::waits("the first read", tokio::task::spawn_blocking(begins))
                .await
                .unwrap();
            // What each of them knows of these three.
            let ready = |device: &Device| {
                let known = device.node.known_shares().unwrap();
                let known = known
                    .into_iter()
                    .flat_map(|(_, known, ..)| known.files.to_vec());
                let known = known.map(|listed| (listed.file.path, listed.file.hash.is_some()));
                let known: BTreeMap<_, _> = known.collect();
                ["1.txt", "2.txt", "last.txt"].map(|path| known.get(path).copied())
            };
            let nothing = [Some(false); 3];
            let named = passes(&mut world, |world| ready(&world.viewer) == nothing);
            worker::waits("the names", named).await;
            let wish = (key.clone(), "last.txt".to_owned());
            if looks {
                // The new Play begins before the cancelled one hears of Cancel.
                let viewer = &world.viewer.node;
                let click = || viewer.wait_for_file(key.clone(), wish.1.clone());
                let mut old = std::pin::pin!(click());
                let mut new = std::pin::pin!(click());
                let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                assert!(old.as_mut().poll(&mut cx).is_pending());
                viewer.cancel_wait(key.clone(), wish.1.clone());
                assert!(new.as_mut().poll(&mut cx).is_pending());
                let end = old.as_mut().poll(&mut cx);
                assert!(matches!(end, std::task::Poll::Ready(Ok(Waited::Cancelled))));
                assert!(new.as_mut().poll(&mut cx).is_pending());
            }
            let waited = looks.then(|| {
                let viewer = world.viewer.node.clone();
                let (at, path) = wish.clone();
                tokio::spawn(async move { viewer.wait_for_file(at, path).await.unwrap() })
            });
            if !looks {
                let get = (world.viewer.node).get_when_ready(key.clone(), wish.1.clone(), true);
                get.await.unwrap();
                world.viewer.restart().await;
                world.start_viewer().await;
                // The wish can reach the sharer before the restart. Its
                // progress says nothing about the viewer's own list read.
                let read = world.viewer.node.lists_read();
                worker::waits("the saved list", read).await.unwrap();
                assert_eq!(ready(&world.viewer), nothing);
                world.viewer.knows(&world.sharer);
            }
            let first = [Some(false), Some(false), Some(true)];
            let read = passes(&mut world, |world| {
                let hashes = ready(&world.sharer);
                hashes.contains(&Some(true))
            });
            worker::waits("the reading of what they ask for", read).await;
            let hashes = ready(&world.sharer);
            assert_eq!(hashes, first, "only the requested file should be ready");
            eprintln!("Play={looks}, room={room}, hashes for 1, 2, last: {hashes:?}");
            // The other one begins again.
            let again = tokio::task::spawn_blocking(move || hung.recv().unwrap());
            worker::waits("the first read resumes", again)
                .await
                .unwrap();
            // The first list during a read is due after one minute, even
            // while the next file keeps the reader busy.
            assert_eq!(ready(&world.viewer), nothing);
            let file = on_disk(&base.join("Films/last.txt"));
            let hash = BlobHash::from_bytes(file.2);
            if room {
                // The owner opens a room before the minute is over.
                let film = folder_film(key.0, &key.1, hash);
                let before = world.stamp();
                world.sharer.node.tell_film(&film).await.unwrap();
                assert!(world.stamp() > before, "the room needs a list now");
            } else {
                world.sharer.advance(world.sharer.now() + MINUTE);
            }
            let told = passes(&mut world, |world| ready(&world.viewer) == first);
            worker::waits("the list with it", told).await;
            // Only a.txt and the requested last.txt have hashes in this list.
            let partial = world.own().published.unwrap();
            assert_eq!((partial.ready, partial.files), (2, 4));
            assert_eq!((partial.ready_bytes, partial.bytes), (5, 10));
            assert_eq!(partial.read_bytes, 5);
            assert!(!partial.elapsed.is_zero());
            let comes = passes(&mut world, |world| {
                let uses = world.viewer.node.folder_uses();
                looks || uses.get(&wish).is_some_and(|(row, _)| is_saved(row))
            });
            worker::waits("the file", comes).await;
            assert_eq!(ready(&world.sharer), first, "the rest is still held");
            if let Some(waited) = waited {
                let end = worker::waits("the wait", waited).await.unwrap();
                assert_eq!(end, Waited::Ready(hash));
            }
            let none = [BTreeSet::new(), BTreeSet::new()];
            let over = until(&world.viewer, |v| v.node.files_asked_for() == none);
            worker::waits("the wish", over).await;
            if room {
                // Stop while the first read is held. A second read of the
                // finished file would send a notice to this receiver.
                worker::waits("stop while reading", world.sharer.restart()).await;
            }
            drop(held);
            let reread = room.then(|| world.sharer.node.only_hung(base.join("Films/last.txt"), 0));
            if room {
                world.start().await;
            }
            settled(&world.sharer).await;
            world.sharer.node.lists_read().await.unwrap();
            assert_eq!(ready(&world.sharer), [Some(true); 3]);
            let complete = world.own().published.unwrap();
            assert_eq!((complete.ready, complete.files), (4, 4));
            assert_eq!((complete.ready_bytes, complete.bytes), (10, 10));
            // After a restart only the two remaining reads count for the rate.
            assert_eq!(complete.read_bytes, if room { 5 } else { 10 });
            assert!(!complete.elapsed.is_zero());
            if let Some(reread) = reread {
                assert_eq!(reread.try_recv(), Err(mpsc::TryRecvError::Empty));
            }
            worker::shutdown(&world.sharer.node, "sharer").await;
            worker::shutdown(&world.viewer.node, "viewer").await;
        });
    }
}

#[test]
fn a_saved_get_returns_for_a_file_in_the_unsaved_batch() {
    unsaved_batch(true);
}

#[test]
fn a_new_click_finds_a_file_in_the_unsaved_batch() {
    unsaved_batch(false);
}

/// last.txt has been read, but no one was asking for it when the read
/// ended. The next read of 1.txt need never end.
fn unsaved_batch(restart: bool) {
    let (base, profiles) = (place(), place());
    fs::create_dir(profiles.path().join("other")).unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    worker::run(async {
        let mut world = World::new(&base, profiles.path(), 1).await;
        world.meet().await;
        world.write("1.txt", 3);
        world.write("last.txt", if restart { 4 } else { 2 });
        let key = (seed_aud(1), world.share.clone());
        let path = "last.txt".to_owned();
        let hash = BlobHash::from_bytes(on_disk(&base.join("Films/last.txt")).2);
        let owner = world.sharer.node.clone();
        let held = hold_disks(owner.disk_holds());
        // The first path also gives the disk's name.
        let hung = owner.only_hung(base.join("Films/1.txt"), usize::from(restart));
        let begins = |hung: mpsc::Receiver<()>| {
            tokio::task::spawn_blocking(move || {
                hung.recv().unwrap();
                hung
            })
        };
        let listed = |device: &Device| {
            let known = device.node.known_shares()?;
            let file = known
                .first()?
                .1
                .files
                .iter()
                .find(|f| f.file.path == path)?;
            Some(file.file.hash)
        };
        owner.look_again(key.clone());
        owner.looks_end().await.unwrap();
        goes_on(&world.sharer);
        let names = passes(&mut world, |w| listed(&w.viewer) == Some(None));
        worker::waits("the names", names).await;
        let hung = if restart {
            let hung = worker::waits("the first read", begins(hung)).await.unwrap();
            let finished = owner.hold_finished_read();
            world
                .viewer
                .node
                .get_when_ready(key.clone(), path.clone(), true)
                .await
                .unwrap();
            let (read, resume) = worker::waits("the requested read", finished).await.unwrap();
            assert_eq!(read, path);
            world.viewer.restart().await;
            worker::waits("the old wish ends", owner.files_unlinked(world.viewer.id))
                .await
                .unwrap();
            resume.send(()).unwrap();
            hung
        } else {
            hung
        };
        let hung = worker::waits("1.txt after last.txt", begins(hung))
            .await
            .unwrap();
        assert_eq!(
            owner
                .folder_reading(&world.own().share)
                .await
                .unwrap()
                .ready,
            1
        );
        let mut click = std::pin::pin!(owner.wait_for_file(key.clone(), path.clone()));
        if restart {
            // The next list may go out as soon as the wish returns.
            world.sharer.wall_goes_on(120_000);
            world.sharer.advance(world.sharer.now() + MINUTE);
            world.start_viewer().await;
            world.viewer.knows(&world.sharer);
        } else {
            assert!(n0_future::future::poll_once(&mut click).await.is_none());
        }
        let saved = passes(&mut world, |w| listed(&w.sharer) == Some(Some(hash)));
        worker::waits("the finished file before 1.txt", saved).await;
        if !restart {
            assert_eq!(click.await.unwrap(), Waited::Ready(hash));
        }
        let told = passes(&mut world, |w| listed(&w.viewer) == Some(Some(hash)));
        worker::waits("the list with last.txt", told).await;
        if restart {
            let wish = (key.clone(), path.clone());
            let got = passes(&mut world, |w| {
                w.viewer
                    .node
                    .folder_uses()
                    .get(&wish)
                    .is_some_and(|(row, _)| is_saved(row))
            });
            worker::waits("the saved Get", got).await;
        }
        assert_eq!(world.own().published.unwrap().ready, 2);
        drop(held);
        settled(&world.sharer).await;
        assert_eq!(
            hung.try_recv(),
            Err(mpsc::TryRecvError::Empty),
            "1.txt restarted"
        );
        assert_eq!(
            world.own().published.unwrap().read_bytes,
            if restart { 8 } else { 6 }
        );
        worker::shutdown(&owner, "sharer").await;
        worker::shutdown(&world.viewer.node, "viewer").await;
    });
}

/// Only the owner knows that the read of this particular file failed.
#[test]
fn the_owner_hears_why_the_film_cannot_start() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let films = base.join("Films");
    write(&films, "a.txt", 1);
    worker::run(async {
        let device = sharing(&base, profiles.path(), None).await;
        let node = &device.node;
        let share = node.own_folders().unwrap().remove(0).share.share;
        let key = (seed_aud(1), share);
        let path = films.join("b.mp4");
        write(&films, "b.mp4", 40_000);
        #[cfg(unix)]
        {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
            assert_eq!(
                fs::File::open(&path).unwrap_err().kind(),
                std::io::ErrorKind::PermissionDenied
            );
        }
        #[cfg(windows)]
        let exclusive = {
            use std::os::windows::fs::OpenOptionsExt;
            let handle = fs::File::options()
                .read(true)
                .share_mode(0)
                .open(&path)
                .unwrap();
            // ERROR_SHARING_VIOLATION: visible in the folder, but unreadable.
            assert_eq!(fs::File::open(&path).unwrap_err().raw_os_error(), Some(32));
            handle
        };
        node.look_again(key.clone());
        node.looks_end().await.unwrap();
        let mut files = node.watch_files();
        let named = || {
            node.known_shares()
                .unwrap_or_default()
                .iter()
                .any(|(_, share, _)| share.files.iter().any(|row| row.file.path == "b.mp4"))
        };
        while !named() {
            files.changed().await.unwrap();
        }
        let click = || node.wait_for_file(key.clone(), "b.mp4".to_owned());
        let mut watch = std::pin::pin!(click());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(watch.as_mut().poll(&mut cx).is_pending());
        settled(&device).await;
        assert_eq!(node.own_folders().unwrap()[0].unread, 1);
        let answer = watch.as_mut().poll(&mut cx);
        assert!(
            matches!(answer, std::task::Poll::Ready(Ok(Waited::Unreadable))),
            "the owner still waits after the read failed"
        );
        assert_eq!(click().await.unwrap(), Waited::Unreadable);
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        #[cfg(windows)]
        drop(exclusive);
        node.look_again(key.clone());
        node.looks_end().await.unwrap();
        let mut retry = std::pin::pin!(click());
        assert!(retry.as_mut().poll(&mut cx).is_pending());
        settled(&device).await;
        assert!(matches!(retry.await.unwrap(), Waited::Ready(_)));
        worker::shutdown(node, "sharer").await;
    });
}

/// Before and after hashing, a separate index reader has the same authority
/// as the player, ending with that opening even with a second player.
#[test]
fn subtitle_lookups_end_with_the_opening_or_the_original_file() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let films = base.join("Films");
    write(&films, "a.txt", 1);
    // EBML DocType, an open-ended Segment, Tracks, one forced UTF-8 track.
    let head = b"\x1a\x45\xdf\xa3\x8b\x42\x82\x88matroska\x18\x53\x80\x67\xff\
                 \x16\x54\xae\x6b\x99\xae\x97\xd7\x81\x03\x83\x81\x11\
                 \x86\x8bS_TEXT/UTF8\x55\xaa\x81\x01";
    let path = films.join("sub.mkv");
    let put = || {
        fs::write(&path, head).unwrap();
        let opened = fs::File::options().write(true).open(&path).unwrap();
        opened
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
            .unwrap();
    };
    worker::run(async {
        let device = sharing(&base, profiles.path(), None).await;
        let node = &device.node;
        let share = node.own_folders().unwrap().remove(0).share.share;
        put();
        node.folder_news("sub.mkv").await;
        goes_on(&device);
        node.looks_end().await.unwrap();
        let key = unread_film(seed_aud(1), &share, "sub.mkv");
        let one = node.film_when_here(&key, 1).await.unwrap().unwrap();
        let two = node.film_when_here(&key, 2).await.unwrap().unwrap();
        let first = one.index().unwrap();
        let second = two.index().unwrap();
        assert_eq!(first.tracks().await.unwrap()[0].number, 3);
        drop(one);
        assert!(first.tracks().await.is_none());
        assert!(second.tracks().await.unwrap()[0].forced);
        fs::rename(&path, base.join("original")).unwrap();
        put();
        assert!(second.tracks().await.is_none());
        drop(two);

        // The replacement must be in the published list and the reader's
        // view of it before a click by hash can name it.
        node.folder_news("sub.mkv").await;
        settled(&device).await;
        node.lists_read().await.unwrap();
        let hash = BlobHash::from_bytes(on_disk(&path).2);
        let key = folder_film(seed_aud(1), &share, hash);
        let name = node.posted_name(&key).await.unwrap();
        assert_eq!(name.as_deref(), Some("sub.mkv"));
        let hashed = node.film_when_here(&key, 3).await.unwrap().unwrap();
        let index = hashed.index().unwrap();
        assert!(index.tracks().await.unwrap()[0].forced);
        fs::remove_file(&path).unwrap();
        assert!(index.tracks().await.is_none());
        drop(hashed);
        worker::shutdown(node, "sharer").await;
    });
}

/// Of an own file that is not read yet nothing is played any more once this
/// device may not read the chat, though its folder still lies there.
#[test]
fn an_unread_film_ends_with_the_right_to_read() {
    let (base, profiles) = (place(), place());
    let base = fs::canonicalize(base.path()).unwrap();
    let films = base.join("Films");
    write(&films, "a.txt", 1);
    worker::run(async {
        let device = sharing(&base, profiles.path(), None).await;
        let node = &device.node;
        let share = node.own_folders().unwrap().remove(0).share.share;
        let film = |path: &str| unread_film(seed_aud(1), &share, path);
        write(&films, "b.mp4", 40_000);
        node.folder_news("b.mp4").await;
        assert_eq!(node.posted_name(&film("b.mp4")).await.unwrap(), None);
        assert!(
            node.film_when_here(&film("b.mp4"), 1)
                .await
                .unwrap()
                .is_none()
        );
        // The look finds it, and the minute after it does not end.
        goes_on(&device);
        node.looks_end().await.unwrap();
        let file = on_disk(&films.join("b.mp4"));
        let name = node.posted_name(&film("b.mp4")).await.unwrap();
        assert_eq!(name.as_deref(), Some("b.mp4"));
        let mut player = Film::open_key(&device, film("b.mp4"), file).await;
        // A different file with the very same size, time and bytes is not
        // the one that was opened. Keep the old inode alive across the swap.
        fs::rename(films.join("b.mp4"), base.join("old")).unwrap();
        assert_eq!(write(&films, "b.mp4", 40_000), file);
        assert!(!player.plays().await, "the opened file was replaced");
        let mut player = Film::open_key(&device, film("b.mp4"), file).await;
        // Both chats are readable. Only one has this share.
        let mut both = people(2, true).audience(seed_aud(2), AudienceKind::Channel, &[SHARER]);
        both.audiences[1].initial_name = Some("other".to_owned());
        device.apply(&both.sign()).await;
        assert!(node.may_play(&player.key).await.unwrap());
        let elsewhere = unread_film(seed_aud(2), &share, "b.mp4");
        assert_eq!(node.posted_name(&elsewhere).await.unwrap(), None);
        assert!(!node.may_play(&elsewhere).await.unwrap(), "wrong chat");
        assert!(node.film_when_here(&elsewhere, 2).await.unwrap().is_none());
        both.version = 3;
        both.devices[0].active = false;
        device.apply(&both.sign()).await;
        assert!(!player.plays().await);
        assert!(!node.may_play(&player.key).await.unwrap());
        assert_eq!(node.posted_name(&player.key).await.unwrap(), None);
        worker::shutdown(node, "sharer").await;
    });
}
