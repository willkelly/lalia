//! Shared folders between the devices of a history (`doc/design/folders.md` 5
//! and 11.4 to 11.6). One device shares what lies on its disk, others look at
//! the list, get files and follow it, and one device passes on what another
//! one has shared.
//!
//! The model knows what was drawn: what lies in each folder, and what each
//! person has clicked on. From the design it says which files must then lie
//! on whose disk, and that no others do. The rows of the product are only
//! compared with that.
use super::live::{Done, Live};
use super::worker::waits;
use super::*;
use lalia_core::{Bytes, FileRow, FolderUse, PathState, Save};
use lalia_node::sync::folders::{
    FirstLook, KnownShare, ListState, Look, Pick as Click, PickState, ShareKey,
};
use lalia_proto::ids::BlobHash;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// What can lie in a folder. The last one is hidden.
const PATHS: [&str; 6] = ["a.txt", "b/c.txt", "b/d/e.txt", "b/é.txt", "f", "b/.hidden"];
/// The larger ones come in several parts.
const SIZES: [usize; 4] = [0, 3, 700, 40_000];

#[derive(Clone, Copy, Debug)]
pub(super) enum Act {
    Share,
    /// Files change, and their owner looks again.
    Change,
    /// The disk is unplugged or plugged in again, and its owner looks again.
    Plug,
    Get,
    Cancel,
    /// The person deletes a copy.
    Remove,
    Follow,
    StopFollow,
    /// The folder with the copies is gone for a while.
    Gone,
    /// The disk of this device refuses the next file.
    Refuse,
    Stop,
    Restart,
}

/// What must have happened in a whole run, and not only been tried.
const CELLS: [&str; 25] = [
    "shared",
    "nothing new",
    "a file of the chat lies there too",
    "away",
    "back",
    "not ready",
    "a click on what is not ready",
    "got",
    "a newer version beside the old one",
    "cancelled",
    "cancelled while followed",
    "removed, and it stays away",
    "all of it followed",
    "only what comes later followed",
    "a folder inside followed",
    "came by itself",
    "left alone by a follow",
    "no longer followed",
    "the folder for copies was gone",
    "refused by a disk",
    "waits for its owner",
    "given on by another device",
    "stopped with copies",
    "removed device with copies",
    "restarted",
];

pub(super) fn cells() -> impl Iterator<Item = String> {
    CELLS.into_iter().map(cell)
}

fn cell(name: &str) -> String {
    format!("folders {name}")
}

/// Now and then, and always beginning with a folder that is shared. Most of
/// the drawn numbers are small or zero, so each is mixed with its place.
pub(super) fn draw(tc: &hegel::TestCase) -> Vec<(usize, Act, Pick, bool)> {
    let place = std::cell::Cell::new(0_u32);
    let mixed = || {
        let n: u32 = tc.draw(gs::integers());
        place.set(place.get() + 1);
        let n = n ^ place.get().wrapping_mul(0x5bd1_e995);
        let n = (n ^ (n >> 15)).wrapping_mul(0x9e37_79b9);
        Pick(n.rotate_left(16))
    };
    if tc.draw(gs::integers::<usize>().max_value(2)) != 0 {
        return Vec::new();
    }
    let step = |act| (mixed().next(6), act, mixed(), mixed().next(3) == 0);
    let mut steps = vec![step(Act::Share)];
    for _ in 0..8 + mixed().next(9) {
        steps.push(step(match mixed().next(20) {
            0 => Act::Share,
            1..=4 => Act::Change,
            5 => Act::Plug,
            6..=8 => Act::Get,
            9 => Act::Cancel,
            10 | 11 => Act::Remove,
            12..=14 => Act::Follow,
            15 => Act::StopFollow,
            16 => Act::Gone,
            17 => Act::Refuse,
            18 => Act::Stop,
            _ => Act::Restart,
        }));
    }
    steps
}

type Hash = [u8; 32];
/// The size of each file, and its content once it was read.
type Files = BTreeMap<String, (u64, Option<Hash>)>;

struct Share {
    key: ShareKey,
    /// Its number among the chats of this phase.
    chat: usize,
    by: u8,
    root: PathBuf,
    /// What its owner has put there and may be shared.
    files: Files,
    /// When each of them was written. The list says it too.
    dates: BTreeMap<String, u64>,
    /// The dates in the newest list.
    told: BTreeMap<String, u64>,
    away: bool,
    /// Every state of the folder that the others were told, and may have seen.
    lists: Vec<Files>,
    ended: bool,
}

#[derive(Clone, Debug)]
struct Use {
    size: u64,
    hash: Hash,
    saved: bool,
    followed: bool,
}

/// What one device has out of one share.
#[derive(Default)]
struct Taken {
    uses: BTreeMap<String, Use>,
    /// For each followed folder what it leaves alone.
    follows: BTreeMap<String, BTreeSet<String>>,
    /// Everything that Lalia has saved and nobody has deleted.
    copies: BTreeMap<PathBuf, Hash>,
    /// What was wanted for a while and may have been saved before that ended.
    maybe: BTreeSet<Hash>,
    /// Where the copies go now, and where they went before.
    folders: BTreeSet<PathBuf>,
    /// The first list that this device may have seen since the last check.
    from: usize,
}

impl Taken {
    /// Whether a new file at this path comes by itself.
    fn follows(&self, path: &str) -> bool {
        let mut follows = self.follows.iter();
        follows.any(|(folder, skip)| is_inside(path, folder) && !skip.contains(path))
    }

    /// One list must explain the whole answer, in the order of the ticks
    /// (folders.md 11.8). A pending use follows its path to new content;
    /// neither it nor a follow need have caught up with this list yet.
    fn at_click<'a>(
        &self,
        ticked: &Files,
        lists: [&'a Files; 2],
        answers: &[PickState],
    ) -> Option<&'a Files> {
        if answers.len() != ticked.len() {
            return None;
        }
        lists.into_iter().find(|list| {
            ticked.iter().enumerate().all(|(n, (path, &(size, hash)))| {
                let answer = answers[n];
                let Some(&(now, ready)) = list.get(path) else {
                    return answer == PickState::Gone;
                };
                let Some(content) = ready else {
                    return answer == PickState::NotReady;
                };
                let old = self.uses.get(path);
                let saved = old.filter(|of| of.saved);
                if saved.is_some_and(|of| of.hash == content) {
                    return answer == PickState::Taken;
                }
                if answer == PickState::Taken {
                    return saved.is_none() && (old.is_some() || self.follows(path));
                }
                if hash.is_none() || (size, hash) == (now, ready) {
                    answer == PickState::Good
                } else {
                    answer == PickState::Changed
                }
            })
        })
    }

    fn wants_newer(&self, path: &str) -> bool {
        self.follows(path) || self.uses.get(path).is_some_and(|of| !of.saved)
    }

    /// A pending choice follows its path too. An intervening version
    /// could have been saved before this click replaced the choice.
    fn replace_use(&mut self, path: String, of: Use, lists: &[Files]) {
        if self.wants_newer(&path) {
            let since = lists.iter().skip(self.from);
            let come = since.filter_map(|list| list.get(&path)?.1);
            self.maybe.extend(come);
        }
        self.drop_use(&path);
        self.uses.insert(path, of);
    }

    /// Nobody shares it any more, and what was wanted can have come just before
    /// that, in the content of any list since the last look. A click on an older
    /// list takes the newer content by itself.
    fn end(&mut self, lists: &[Files]) {
        for (path, (_, hash)) in lists.iter().flatten() {
            if self.wants_newer(path) {
                self.maybe.extend(hash);
            }
        }
        self.maybe.extend(self.uses.values().map(|of| of.hash));
        self.uses.clear();
        self.follows.clear();
    }

    /// It is no longer wanted, but it can just have been saved.
    fn drop_use(&mut self, path: &str) {
        if let Some(gone) = self.uses.remove(path) {
            self.maybe.insert(gone.hash);
        }
    }
}

fn is_inside(path: &str, folder: &str) -> bool {
    folder.is_empty() || path.starts_with(&format!("{folder}/"))
}

pub(super) struct Folders {
    /// Apart from the profiles, in which nothing can be shared.
    base: tempfile::TempDir,
    shares: Vec<Share>,
    taken: BTreeMap<(u8, usize), Taken>,
    /// So many files were written. Each gets another time.
    written: u64,
    actions: u64,
    pub(super) seen: Seen,
}

impl Folders {
    pub(super) fn new() -> Self {
        // A name with a dot would hide everything in it.
        let base = tempfile::Builder::new().prefix("lalia").tempdir().unwrap();
        Self {
            base,
            shares: Vec::new(),
            taken: BTreeMap::new(),
            written: 0,
            actions: 0,
            seen: Seen::default(),
        }
    }

    fn base(&self) -> PathBuf {
        fs::canonicalize(self.base.path()).unwrap()
    }

    fn downloads(&self, seed: u8) -> PathBuf {
        self.base().join(format!("downloads {seed}/Lalia"))
    }

    fn count(&self, name: &str) {
        assert!(CELLS.contains(&name), "{name}");
        self.seen.count(cell(name));
    }

    fn taken(&mut self, seed: u8, s: usize) -> &mut Taken {
        self.taken.entry((seed, s)).or_default()
    }

    fn action(&mut self) -> String {
        self.actions += 1;
        format!("folder action {}", self.actions)
    }

    /// Up to three files are new, different or gone. One of them may be
    /// closed to Lalia, so that it cannot be read. Some are files that the
    /// same device has sent in the chat.
    fn change(&mut self, s: usize, sent: &[String], pick: &mut Pick) {
        for _ in 0..1 + pick.next(3) {
            let path = PATHS[pick.next(PATHS.len())];
            let act = pick.next(5);
            let share = &mut self.shares[s];
            let place = share.root.join(path);
            if act == 0 && share.files.len() > 1 {
                if place.exists() {
                    fs::remove_file(&place).unwrap();
                }
                share.files.remove(path);
                share.dates.remove(path);
                continue;
            }
            let is_sent = pick.next(3) == 0;
            let bytes = if let Some(name) = pick.of(sent).filter(|_| is_sent) {
                self.count("a file of the chat lies there too");
                features::content(&name)
            } else {
                // Few contents, so that two paths often have the same.
                let content = u8::try_from(pick.next(3)).unwrap();
                vec![content; SIZES[pick.next(SIZES.len())]]
            };
            let is_closed = act == 1 && !bytes.is_empty();
            self.put(s, path, &bytes, is_closed);
        }
    }

    /// As `change`, but the others hear of it. A hidden file is never told, and
    /// one that is not there cannot go.
    fn change_told(&mut self, s: usize, sent: &[String], pick: &mut Pick) {
        let before = self.shares[s].dates.clone();
        self.change(s, sent, pick);
        if self.shares[s].dates == before {
            self.put(s, PATHS[0], &[0; 3], false);
        }
    }

    fn put(&mut self, s: usize, path: &str, bytes: &[u8], is_closed: bool) {
        self.written += 1;
        let share = &mut self.shares[s];
        let place = share.root.join(path);
        let hash = write(&place, bytes, self.written);
        close(&place, is_closed);
        if !path.contains("/.") {
            let file = (bytes.len() as u64, (!is_closed).then_some(hash));
            share.files.insert(path.to_owned(), file);
            share.dates.insert(path.to_owned(), self.written);
        }
    }
}

/// A click on the first list got what the second one says, and then the folder
/// ended. The model called that copy one that nobody asked for (HEGEL_SEED=1,
/// LALIA_BATCH=19).
#[test]
fn what_was_clicked_can_come_in_a_newer_content() {
    use PickState::{Changed, Gone, Good, NotReady, Taken as Already};

    let list = |content: u8| {
        let file = |n| (1, Some([n; 32]));
        Files::from([("a".to_owned(), file(content)), ("b".to_owned(), file(9))])
    };
    // The owner reads a and replaces b. Get can see either list, never
    // the ready a of the second with the unchanged b of the first.
    let mut ticks = list(1);
    ticks.insert("a".into(), (7, None));
    let mut ready = list(1);
    ready.insert("b".into(), (1, Some([8; 32])));
    let none = Taken::default();
    let check = |answers: &[PickState]| none.at_click(&ticks, [&ticks, &ready], answers);
    assert_eq!(check(&[NotReady, Good]), Some(&ticks));
    assert_eq!(check(&[Good, Changed]), Some(&ready));
    for wrong in [
        &[Good][..],
        &[Good, Changed, Gone],
        &[Changed, Good],
        &[Changed, Changed],
        &[Already, Changed],
        &[Good, Good],
        &[Good, Gone],
    ] {
        assert_eq!(check(wrong), None, "{wrong:?}");
    }
    let mut later = ticks.clone();
    later.remove("b");
    let gone = none.at_click(&ready, [&later; 2], &[NotReady, Gone]);
    assert_eq!(gone, Some(&later));
    assert_eq!(none.at_click(&ticks, [&later; 2], &[Good, Gone]), None);
    let mut resized = ready.clone();
    resized.get_mut("b").unwrap().0 += 1;
    assert_eq!(none.at_click(&ready, [&resized; 2], &[Good, Good]), None);

    let mut follow = Taken::default();
    follow.follows.insert(String::new(), BTreeSet::new());
    let came = follow.at_click(&ticks, [&ready; 2], &[Already, Changed]);
    assert_eq!(came, Some(&ready));

    let clicked = Use {
        size: 1,
        hash: [1; 32],
        saved: false,
        followed: false,
    };
    for saved in [false, true] {
        let of = Use {
            saved,
            ..clicked.clone()
        };
        let mut taken = Taken {
            uses: BTreeMap::from([("a".to_owned(), of.clone())]),
            ..Taken::default()
        };
        let same = taken.at_click(&ticks, [&ready; 2], &[Already, Changed]);
        assert_eq!(same, Some(&ready));
        let newer = list(2);
        let again = taken.at_click(&ticks, [&newer; 2], &[Already, Good]);
        assert_eq!(again.is_some(), !saved);
        taken.end(&[list(1), list(2)]);
        let come = if saved { 1..=1 } else { 1..=2 };
        let come = come.map(|content| [content; 32]);
        assert_eq!(taken.maybe, come.collect());

        // The second click sees 3. Only an unsaved choice could have
        // picked up 2. Version 0 predates the check, and b was never chosen.
        taken.maybe.clear();
        taken.from = 1;
        taken.uses.insert("a".into(), of);
        let new = Use {
            hash: [3; 32],
            ..clicked.clone()
        };
        taken.replace_use("a".into(), new, &[list(0), list(1), list(2), list(3)]);
        let come = if saved { 1..=1 } else { 1..=3 };
        assert_eq!(taken.maybe, come.map(|n| [n; 32]).collect());
        assert_eq!(taken.uses["a"].hash, [3; 32]);
    }
}

/// The step that waits for a newer list waited without end when the drawn
/// change was a hidden file (HEGEL_SEED=582087437073, batch 18).
#[test]
fn a_change_that_is_told_is_in_the_list() {
    let mut folders = Folders::new();
    let root = folders.base().join("root");
    folders.shares.push(Share {
        key: (AudienceId::from_bytes([1; 32]), vec![0]),
        chat: 0,
        by: 0,
        root,
        files: Files::new(),
        dates: BTreeMap::new(),
        told: BTreeMap::new(),
        away: false,
        lists: Vec::new(),
        ended: false,
    });
    for n in 0..300 {
        let before = folders.shares[0].dates.clone();
        folders.change_told(0, &[], &mut Pick(n));
        assert_ne!(folders.shares[0].dates, before, "change {n}");
    }
}

fn write(place: &Path, bytes: &[u8], nr: u64) -> Hash {
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    // One that is closed cannot be written.
    if place.exists() {
        fs::remove_file(place).unwrap();
    }
    fs::write(place, bytes).unwrap();
    let opened = fs::File::options().write(true).open(place).unwrap();
    let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + nr);
    opened.set_modified(time).unwrap();
    *blake3::hash(bytes).as_bytes()
}

#[cfg(unix)]
fn close(place: &Path, is_closed: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if is_closed { 0 } else { 0o600 };
    fs::set_permissions(place, fs::Permissions::from_mode(mode)).unwrap();
}

/// All files below a folder, without the marks of Lalia.
fn below(folder: &Path, found: &mut BTreeMap<PathBuf, Hash>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            below(&path, found);
        } else if path.file_name().unwrap() != ".lalia-loaded" {
            let hash = *blake3::hash(&fs::read(&path).unwrap()).as_bytes();
            found.insert(path, hash);
        }
    }
}

fn files_of(known: &KnownShare) -> Files {
    let files = known.files.iter().map(|listed| {
        assert!(!listed.newer);
        let hash = listed.file.hash.map(|hash| *hash.as_bytes());
        (listed.file.path.clone(), (listed.file.size, hash))
    });
    files.collect()
}

/// A changed file is asked again a little later, so time goes on until no
/// look and no list waits for it. No time passes while the test writes
/// files, so after this no look begins before it has written all of them.
async fn looks_settle(p: &Peer) {
    for _ in 1..200 {
        let looks = p.node.looks_end();
        ends(p, "the looks at its folders", looks).await.unwrap();
        let Some(due) = p.node.folders_due() else {
            return;
        };
        p.route.reach(due);
    }
    panic!("STILL BUSY: {} looks again without end", p.seed);
}

/// The words for a wait at one device.
#[track_caller]
fn ends<F: Future>(p: &Peer, what: &str, work: F) -> impl Future<Output = F::Output> + use<F> {
    waits(&format!("{what} at device {}", p.seed), work)
}

fn known(p: &Peer, key: &ShareKey) -> Option<KnownShare> {
    let known = p.node.known_shares()?;
    let share = known.into_iter().find(|(k, ..)| k == key);
    share.map(|(_, share, _)| share)
}

/// The files out of a share that a device wants or has, by path.
fn rows(p: &Peer, key: &ShareKey) -> BTreeMap<String, (FileRow, bool)> {
    let all = p.node.file_table().unwrap().into_iter();
    let of = all.filter_map(|row| {
        let of = FolderUse::of(&row.key)?;
        ((row.key.chat, &of.share) == (key.0, &key.1)).then_some((of.path, (row, of.followed)))
    });
    of.collect()
}

fn is_saved(row: &FileRow) -> bool {
    matches!(row.save, Save::Done { .. })
}

fn content(row: &FileRow) -> (u64, Hash) {
    (row.file.size, *row.file.hash.as_bytes())
}

impl Live<'_> {
    fn seed(&self, i: usize) -> u8 {
        self.h.peers[i].seed
    }

    fn at(&self, seed: u8) -> Option<usize> {
        self.h.peers.iter().position(|p| p.seed == seed)
    }

    /// The device saves files from now on, and looks through its own folders.
    pub(super) async fn start_folders(&mut self, i: usize) {
        let Some(folders) = &self.folders else { return };
        let p = &self.h.peers[i];
        let downloads = folders.downloads(p.seed);
        let starts = p.node.start_folders(downloads.to_str().unwrap().to_owned());
        ends(p, "its start", starts).await.unwrap();
        self.looked(i).await;
    }

    /// Every look has ended. What the device has told the others is what lies
    /// there, and it said nothing if that is what they know.
    async fn looked(&mut self, i: usize) {
        let p = &self.h.peers[i];
        looks_settle(p).await;
        // A chat that is read again takes the list once it is ready, without
        // another look.
        let shares = &self.folders.as_ref().unwrap().shares;
        let own = shares.iter().filter(|s| s.by == p.seed && !s.ended);
        let chats: BTreeSet<_> = own.map(|s| s.key.0).collect();
        let is_open = |p: &Peer| chats.iter().all(|&a| features::Kit::is_open(p, a));
        while !is_open(&self.h.peers[i]) {
            let works = waits("a chat is read", self.work(i)).await;
            assert!(works, "nobody reads the chat to its end");
        }
        let p = &self.h.peers[i];
        let sent = async || {
            p.node.lists_read().await?;
            p.node.lists_sent().await
        };
        loop {
            looks_settle(p).await;
            let now = p.route.time();
            tokio::select! {
                done = ends(p, "its own lists", sent()) => done.unwrap(),
                never = files::retry_read(p) => never,
            }
            if now == p.route.time() && p.node.folders_due().is_none() {
                break;
            }
        }
        let new = self.h.features.learn_folders(p);
        let shares = &mut self.folders.as_mut().unwrap().shares;
        let own = p.node.own_folders().unwrap();
        for share in shares.iter_mut().filter(|s| s.by == p.seed) {
            let row = own.iter().find(|own| own.share.share == share.key.1);
            assert_eq!(row.is_some(), !share.ended);
            let Some(row) = row else { continue };
            let look = if share.away { Look::Away } else { Look::Quiet };
            assert_eq!(row.look, look, "{row:?}");
            assert_eq!(row.problem.is_some(), share.away, "{row:?}");
            let sent: Vec<_> = new.iter().filter(|(of, _)| *of == share.key.1).collect();
            let is_told = share.lists.last() == Some(&share.files) && share.told == share.dates;
            let is_new = !share.away && !is_told;
            let files = &share.files;
            let last = share.lists.last();
            assert_eq!(!sent.is_empty(), is_new, "{sent:?} of {files:?}, {row:?}");
            if !is_new {
                continue;
            }
            // First the names, if something had to be read, and then the rest.
            assert!(sent.len() <= 2, "{sent:?}, {last:?}, then {files:?}");
            let closed = files.values().filter(|f| f.1.is_none()).count();
            assert_eq!(row.unread, closed, "{row:?}");
            // Until a different file is read, its size is the one that the
            // others know its content by.
            let old_size = |path: &String| {
                let is_same = share.told.get(path) == share.dates.get(path);
                let (size, hash) = last?.get(path)?;
                (!is_same && hash.is_some()).then_some(*size)
            };
            let names = files.iter().map(|(path, f)| old_size(path).unwrap_or(f.0));
            let names = names.sum::<u64>();
            let bytes = files.values().map(|f| f.0).sum::<u64>();
            for (nr, (_, list)) in sent.iter().enumerate() {
                let all = if nr + 1 < sent.len() { names } else { bytes };
                let want = (files.len() as u64, all);
                let told = (list.files, list.bytes);
                assert_eq!(told, want, "{last:?}, then {files:?}, {row:?}");
            }
            share.lists.push(share.files.clone());
            share.told.clone_from(&share.dates);
        }
    }

    /// Whose device has these bytes and may give them to this one now.
    fn givers(&self, i: usize, s: usize, hash: Hash) -> Vec<usize> {
        let folders = self.folders.as_ref().unwrap();
        let chat = folders.shares[s].chat;
        let a = self.chats[chat].a;
        let linked = if i == 0 { 1..self.h.peers.len() } else { 0..1 };
        let has = |&j: &usize| {
            let p = &self.h.peers[j];
            let mut own = (folders.shares.iter())
                .filter(|o| (o.by, o.chat) == (p.seed, chat) && !o.ended && !o.away);
            own.any(|o| o.files.values().any(|f| f.1 == Some(hash)))
                || p.node.file_table().unwrap().iter().any(|row| {
                    let here = row.bytes == Bytes::Here && row.key.chat == a;
                    // What it gives from an own folder is judged above.
                    let lies = row.stored || row.lies == Some(PathState::There);
                    here && lies && content(row).1 == hash
                })
        };
        linked
            .filter(|&j| self.reads(j, chat))
            .filter(has)
            .collect()
    }

    /// The files that this device has sent or got in the chat of a share.
    fn sent_files(&self, i: usize, a: AudienceId) -> Vec<String> {
        let all = self.h.peers[i].node.file_table().unwrap().into_iter();
        let sent = all.filter(|row| {
            row.bytes == Bytes::Here && row.key.chat == a && FolderUse::of(&row.key).is_none()
        });
        let names: BTreeSet<_> = sent.map(|row| row.file.name).collect();
        names.into_iter().collect()
    }

    fn is_shared(&self, s: usize) -> bool {
        let share = &self.folders.as_ref().unwrap().shares[s];
        !share.ended && self.h.head.active(share.by)
    }

    /// What this device must still do with a share, if anything.
    fn lacks(&self, i: usize, s: usize) -> Option<String> {
        let (p, share) = (&self.h.peers[i], &self.folders.as_ref().unwrap().shares[s]);
        if !self.reads(i, share.chat) || !self.is_shared(s) {
            return None;
        }
        let rows = rows(p, &share.key);
        let Some(known) = known(p, &share.key) else {
            return Some(format!("{i} does not know folder {s}"));
        };
        if known.list != ListState::Here || files_of(&known) != *share.lists.last().unwrap() {
            return Some(format!("{i} shows {:?} {:?}", known.list, files_of(&known)));
        }
        for (path, (row, _)) in rows.iter().filter(|(_, (row, _))| !is_saved(row)) {
            let hash = content(row).1;
            let givers = self.givers(i, s, hash);
            if row.bytes == Bytes::Wanted && givers.is_empty() {
                continue;
            }
            let from = givers.into_iter().map(|j| {
                let mut rows = self.h.peers[j].node.file_table().unwrap();
                rows.retain(|other| content(other).1 == hash);
                (j, rows)
            });
            let mut state = p.node.files(&[share.key.0]);
            state.retain(|(other, _)| other.key == row.key);
            return Some(format!(
                "{i} has not saved {path}: {row:?}, {state:?}, which these have: {:?}",
                from.collect::<Vec<_>>()
            ));
        }
        // Follow has finished. check_folder judges missing and stale wants.
        None
    }

    /// A notice can arrive after looked. Even an unchanged list can have a
    /// read waiting for its next minute. A look can start file work again.
    async fn folder_rows(&self, peers: &[&Peer]) {
        let news = Moves::saved(peers.iter().copied());
        let shares = &self.folders.as_ref().unwrap().shares;
        let times = || peers.iter().map(|p| p.route.time()).collect::<Vec<_>>();
        for _ in 0..200 {
            let before = (news.revisions(), times());
            self.h.files_done_at(peers, 100).await;
            for &p in peers {
                files::rows_judged(p).await;
                looks_settle(p).await;
            }
            let due = peers.iter().any(|p| p.node.folders_due().is_some());
            if due || before != (news.revisions(), times()) {
                continue;
            }
            for own in peers.iter().flat_map(|p| p.node.own_folders().unwrap()) {
                let share = shares.iter().find(|s| s.key.1 == own.share.share).unwrap();
                let look = if share.away { Look::Away } else { Look::Quiet };
                assert_eq!(own.look, look, "{own:?}");
                assert_eq!(own.problem.is_some(), share.away, "{own:?}");
            }
            return;
        }
        panic!("STILL BUSY: folder reads at {:?}", news.revisions())
    }

    /// Until every device has what it can get, and then compare them all.
    pub(super) async fn settle_folders(&mut self) {
        let Some(count) = self.folders.as_ref().map(|f| f.shares.len()) else {
            return;
        };
        let mut news = Moves::saved(&self.h.peers);
        let devices = self.h.peers.len();
        let all = || (0..devices).flat_map(|i| (0..count).map(move |s| (i, s)));
        for round in 0.. {
            waits("all is quiet", self.settle()).await;
            news.seen();
            let peers: Vec<_> = self.h.peers.iter().collect();
            self.folder_rows(&peers).await;
            let pending = || all().find_map(|(i, s)| self.lacks(i, s).map(|l| (i, s, l)));
            let mut left = pending();
            if left.is_none() {
                // What a chat or another folder still gives stays proven.
                for &p in &peers {
                    let clears = p.node.clear_check_values();
                    ends(p, "clearing check values", clears).await.unwrap();
                }
                self.folder_rows(&peers).await;
                left = pending();
            }
            let Some((i, s, lacks)) = left else { break };
            let _peer = first::checking(i);
            let _pending = first::waiting(|| format!("peer {i} to settle folder {s}"));
            // A relay that said No can still tell its reader Yes.
            assert!(round < 200, "STILL BUSY: {lacks}");
            waits(&lacks, news.changed()).await;
        }
        for (i, s) in all() {
            self.check_folder(i, s);
        }
    }

    fn check_folder(&mut self, i: usize, s: usize) {
        let _peer = first::checking(i);
        let p = &self.h.peers[i];
        let is_shared = self.is_shared(s);
        // All devices have a Link with the first one only.
        let share = &self.folders.as_ref().unwrap().shares[s];
        let is_linked = i == 0 || self.seed(0) == share.by;
        let reads = self.reads(i, share.chat);
        let rows = rows(p, &share.key);
        let waits = rows.values().any(|(row, _)| row.bytes == Bytes::Wanted);
        let follows = p.node.follows().unwrap();
        let p = p.seed;
        let is_own = share.by == p;
        let folders = self.folders.as_mut().unwrap();
        let share = &folders.shares[s];
        let mut seen = Vec::new();
        let taken = folders.taken.entry((p, s)).or_default();
        let lists = &share.lists[taken.from.min(share.lists.len() - 1)..];
        let newest = share.lists.last().unwrap();
        let offered = |path: &str, file: (u64, Hash)| {
            let file = Some(&(file.0, Some(file.1)));
            lists.iter().any(|list| list.get(path) == file)
        };
        assert!(!is_own || rows.is_empty(), "loads its own files: {rows:?}");
        if !is_shared {
            assert!(!reads || rows.is_empty(), "{p} keeps {rows:?}");
            seen.extend((!taken.copies.is_empty()).then_some(if share.ended {
                "stopped with copies"
            } else {
                "removed device with copies"
            }));
            taken.end(lists);
        }
        let of_share = follows.iter().map(|(follow, ..)| follow);
        let of_share = of_share.filter(|follow| follow.share == share.key.1);
        let followed: BTreeSet<_> = of_share.map(|follow| &follow.path).collect();
        assert_eq!(followed, taken.follows.keys().collect(), "{p} follows");
        for (path, (row, by_itself)) in &rows {
            let now = content(row);
            let in_newest = newest.get(path) == Some(&(now.0, Some(now.1)));
            match taken.uses.get(path) {
                Some(of) if of.saved => {
                    assert_eq!((of.size, of.hash), now, "{path} was replaced");
                    assert!(is_saved(row), "{path} is loaded again: {row:?}");
                    continue;
                }
                Some(of) => {
                    let same = (of.size, of.hash) == now;
                    assert!(same || offered(path, now), "nobody offers {row:?}");
                }
                None => {
                    assert!(taken.follows(path), "{p} never asked for {row:?}");
                    assert!(offered(path, now), "nobody offers {row:?}");
                    assert!(by_itself);
                }
            }
            if !is_saved(row) && reads {
                let unread = newest.get(path).is_some_and(|file| file.1.is_none());
                assert!(in_newest || unread, "wants what is gone: {row:?}");
                seen.push("waits for its owner");
            }
            if let Save::Done { folder, name } = &row.save {
                let copy = Path::new(folder).join(name);
                let old = taken.copies.insert(copy.clone(), now.1);
                assert_eq!(old, None, "saved over {copy:?}");
                seen.push(if *by_itself { "came by itself" } else { "got" });
                seen.extend((!is_linked).then_some("given on by another device"));
            }
            let of = Use {
                size: now.0,
                hash: now.1,
                saved: is_saved(row),
                followed: *by_itself,
            };
            taken.uses.insert(path.clone(), of);
        }
        let gone: Vec<_> = taken
            .uses
            .keys()
            .filter(|path| !rows.contains_key(*path))
            .cloned()
            .collect();
        for path in gone {
            let of = &taken.uses[&path];
            assert!(!of.saved, "{p} forgot that it has {path}");
            // It ends with its path, also if that comes back later.
            let was_gone = lists.iter().any(|list| !list.contains_key(&path));
            assert!(!reads || was_gone, "{p} forgot {path}");
            taken.drop_use(&path);
        }
        for (path, (_, hash)) in newest.iter().filter(|_| reads && is_shared && !is_own) {
            if hash.is_none() {
                seen.push("not ready");
            } else if taken.follows(path) {
                assert!(taken.uses.contains_key(path), "{p} lacks {path}");
            } else if !taken.follows.is_empty() && !taken.uses.contains_key(path) {
                seen.push("left alone by a follow");
            }
        }
        let mut found = BTreeMap::new();
        for folder in &taken.folders {
            below(folder, &mut found);
        }
        for (copy, hash) in &found {
            if !taken.copies.contains_key(copy) {
                assert!(taken.maybe.contains(hash), "nobody asked for {copy:?}");
                taken.copies.insert(copy.clone(), *hash);
            }
        }
        assert_eq!(found, taken.copies, "the disk of {p}, {waits}");
        taken.maybe.clear();
        if reads {
            taken.from = share.lists.len() - 1;
        }
        eprintln!("peer-folder {s} at {p}: {seen:?}");
        for name in seen {
            folders.count(name);
        }
    }

    /// A device was removed for good, and its Link with it. What it has
    /// shared goes everywhere, and it may see nothing any more itself.
    pub(super) async fn folders_without_a_device(&mut self) {
        let Some(folders) = &self.folders else {
            return;
        };
        let shares = &folders.shares;
        let all = (0..self.h.peers.len()).flat_map(|i| (0..shares.len()).map(move |s| (i, s)));
        let gone = all.filter(|&(i, s)| !self.is_shared(s) && self.reads(i, shares[s].chat));
        let gone: Vec<_> = gone.collect();
        let readers: BTreeSet<_> = gone.iter().map(|&(i, _)| i).collect();
        let peers: Vec<_> = readers.iter().map(|&i| &self.h.peers[i]).collect();
        self.folder_rows(&peers).await;
        for (i, s) in gone {
            self.check_folder(i, s);
        }
    }

    pub(super) async fn act_folder(&mut self, by: usize, act: Act, mut pick: Pick) -> Done {
        if self.folders.is_none() {
            self.folders = Some(Folders::new());
            for i in 0..self.h.peers.len() {
                self.start_folders(i).await;
            }
        }
        let i = by % self.h.peers.len();
        first::target(i, format_args!("folder {act:?}"));
        let shares = &self.folders.as_ref().unwrap().shares;
        let live: Vec<_> = (0..shares.len()).filter(|&s| self.is_shared(s)).collect();
        match act {
            Act::Share => self.share_folder(i, pick).await,
            Act::Change | Act::Plug | Act::Stop => {
                let s = pick.of(&live).ok_or("no folder")?;
                let i = self.at(shares[s].by).unwrap();
                first::target(i, format_args!("owner {act:?} folder {s}"));
                if !self.may_write(i, shares[s].chat) {
                    return Err("cannot write there");
                }
                self.act_owner(i, s, act, pick).await;
                Ok(())
            }
            Act::Restart => {
                waits("a device opens again", self.reopen_simply(i)).await;
                self.folders.as_ref().unwrap().count("restarted");
                Ok(())
            }
            Act::Refuse => {
                let node = &self.h.peers[i].node;
                node.fail_next_file_write("a full disk".into());
                self.folders.as_ref().unwrap().count("refused by a disk");
                Ok(())
            }
            Act::Get | Act::Cancel | Act::Remove | Act::Follow | Act::StopFollow | Act::Gone => {
                // This device or, if there is nothing for it to do, another.
                let devices = (0..self.h.peers.len()).map(|n| (i + n) % self.h.peers.len());
                let fits = devices.map(|i| {
                    let fits = live.iter().filter(|&&s| self.fits(i, s, act));
                    (i, fits.copied().collect::<Vec<_>>())
                });
                let (i, fits) = fits
                    .into_iter()
                    .find(|(_, fits)| !fits.is_empty())
                    .ok_or("no folder for this")?;
                let s = pick.of(&fits).unwrap();
                first::target(i, format_args!("{act:?} folder {s}"));
                match act {
                    Act::Get => self.get_files(i, s, pick).await,
                    Act::Cancel => self.cancel_use(i, s, pick).await,
                    Act::Remove => self.remove_copy(i, s, pick),
                    Act::Follow => self.follow(i, s, pick).await,
                    Act::StopFollow => self.stop_follow(i, s, pick).await,
                    Act::Gone => self.lose_folder(i, s, pick).await,
                    Act::Share
                    | Act::Change
                    | Act::Plug
                    | Act::Refuse
                    | Act::Stop
                    | Act::Restart => unreachable!("not one of these"),
                }
            }
        }
    }

    /// Whether this can be done there, with the folder of another device.
    fn fits(&self, i: usize, s: usize, act: Act) -> bool {
        let folders = self.folders.as_ref().unwrap();
        let (p, share) = (&self.h.peers[i], &folders.shares[s]);
        let taken = folders.taken.get(&(p.seed, s));
        share.by != p.seed
            && self.reads(i, share.chat)
            && match act {
                Act::Cancel => (rows(p, &share.key).values()).any(|(row, _)| !is_saved(row)),
                Act::Remove => taken.is_some_and(|taken| !taken.copies.is_empty()),
                Act::StopFollow => taken.is_some_and(|taken| !taken.follows.is_empty()),
                Act::Gone => taken.is_some_and(|taken| !taken.folders.is_empty()),
                Act::Get | Act::Follow => true,
                Act::Share | Act::Change | Act::Plug | Act::Refuse | Act::Stop | Act::Restart => {
                    false
                }
            }
    }

    fn may_write(&self, i: usize, c: usize) -> bool {
        let p = &self.h.peers[i];
        self.chats[c]
            .room
            .is_some_and(|r| p.model.writes(r, p.seed))
    }

    async fn share_folder(&mut self, i: usize, mut pick: Pick) -> Done {
        // A bridge has no app and belongs to nobody, so it shares nothing.
        if self.seed(i) == profile::BRIDGE {
            return Err("a bridge shares no folder");
        }
        let chats: Vec<_> = (0..self.chats.len())
            .filter(|&c| self.chats[c].room.is_some_and(|r| CHANNELS.contains(&r)))
            .filter(|&c| self.may_write(i, c))
            .collect();
        let chat = pick.of(&chats).ok_or("no chat for a folder")?;
        let a = self.chats[chat].a;
        let seed = self.seed(i);
        let sent = self.sent_files(i, a);
        let folders = self.folders.as_mut().unwrap();
        let s = folders.shares.len();
        first::target(i, format_args!("share folder {s} in chat {chat}"));
        // Two of them have the same name.
        let root = folders.base().join(format!("disk {seed} {s}/Films"));
        folders.shares.push(Share {
            key: (a, Vec::new()),
            chat,
            by: seed,
            root: root.clone(),
            files: Files::from([("a.txt".to_owned(), (0, None))]),
            dates: BTreeMap::from([("a.txt".to_owned(), folders.written + 1)]),
            told: BTreeMap::new(),
            away: false,
            lists: Vec::new(),
            ended: false,
        });
        folders.written += 1;
        let hash = write(&root.join("a.txt"), &[7; 9], folders.written);
        folders.shares[s]
            .files
            .insert("a.txt".into(), (9, Some(hash)));
        folders.change(s, &sent, &mut pick);
        let action = folders.action();
        let node = self.h.peers[i].node.clone();
        let mut changed = node.watch_files();
        assert!(node.choose_folder(a, root));
        while matches!(node.first_look(), Some(FirstLook::Looking { .. })) {
            let looks = changed.changed();
            ends(&self.h.peers[i], "the first look", looks)
                .await
                .unwrap();
        }
        let first = node.first_look();
        assert!(matches!(first, Some(FirstLook::Reviewed(_))), "{first:?}");
        let shares = node.share_folder(action);
        let shares = ends(&self.h.peers[i], "sharing", shares).await;
        let answer = shares.unwrap();
        let CommandOutcome::Done {
            device, event_id, ..
        } = answer
        else {
            panic!("{answer:?}")
        };
        let folders = self.folders.as_mut().unwrap();
        let key = lalia_node::chat_item_key(MessageRef { device, event_id });
        folders.shares[s].key.1 = key;
        folders.count("shared");
        self.looked(i).await;
        Ok(())
    }

    async fn act_owner(&mut self, i: usize, s: usize, act: Act, mut pick: Pick) {
        looks_settle(&self.h.peers[i]).await;
        let node = self.h.peers[i].node.clone();
        let chat = self.folders.as_ref().unwrap().shares[s].key.0;
        let sent = self.sent_files(i, chat);
        let folders = self.folders.as_mut().unwrap();
        let action = folders.action();
        let away = folders.base().join(format!("unplugged {s}"));
        let (key, was_away) = (folders.shares[s].key.clone(), folders.shares[s].away);
        let root = folders.shares[s].root.clone();
        if matches!(act, Act::Stop) {
            let share = &mut folders.shares[s];
            share.ended = true;
            let stops = node.stop_folder(key.0, key.1, action);
            let answer = ends(&self.h.peers[i], "a stop", stops).await.unwrap();
            assert!(matches!(answer, CommandOutcome::Done { .. }), "{answer:?}");
            return self.looked(i).await;
        }
        if matches!(act, Act::Plug) && !was_away {
            fs::rename(&root, &away).unwrap();
            folders.shares[s].away = true;
            folders.count("away");
        } else {
            if was_away {
                fs::rename(&away, &root).unwrap();
                folders.shares[s].away = false;
                folders.count("back");
            }
            if matches!(act, Act::Change) {
                folders.change(s, &sent, &mut pick);
            }
            let share = &folders.shares[s];
            if share.lists.last() == Some(&share.files) {
                folders.count("nothing new");
            }
        }
        node.look_again(key);
        self.looked(i).await;
    }

    /// The list that this person sees, which is one that was sent. Whoever
    /// sees none yet waits for it.
    async fn shown(&mut self, i: usize, s: usize) -> Option<Files> {
        // A click can overtake a transfer or Follow. Only the list and
        // the rows already saved have to be visible.
        let p = &self.h.peers[i];
        tokio::select! {
            read = ends(p, "its lists", p.node.lists_read()) => read.unwrap(),
            never = files::retry_read(p) => never,
        }
        files::rows_judged(p).await;
        let key = &self.folders.as_ref().unwrap().shares[s].key;
        if known(p, key).is_none_or(|known| known.shown.is_none()) {
            self.settle_folders().await;
        }
        let share = &self.folders.as_ref().unwrap().shares[s];
        Self::sent(share, known(&self.h.peers[i], &share.key))
    }

    fn sent(share: &Share, known: Option<KnownShare>) -> Option<Files> {
        let known = known?;
        known.shown?;
        let shown = files_of(&known);
        // Between the names and the contents of one look some have none yet,
        // and those that were known keep their size until then.
        let lists = &share.lists;
        let sent = lists.iter().enumerate().any(|(nr, list)| {
            let is_told = |(path, &(size, hash)): (&String, &(u64, Option<Hash>))| {
                let now = list.get(path);
                let old = lists[..nr].iter().filter_map(|list| list.get(path));
                now == Some(&(size, hash))
                    || (now.is_some() && hash.is_none())
                        && now.into_iter().chain(old).any(|file| file.0 == size)
            };
            shown.len() == list.len() && shown.iter().all(is_told)
        });
        assert!(sent, "never sent: {shown:?}");
        Some(shown)
    }

    /// Two files are ticked, whatever they are. One is newer than what the
    /// device has, if there is any.
    async fn get_files(&mut self, i: usize, s: usize, mut pick: Pick) -> Done {
        let shown = self.shown(i, s).await.ok_or("no list yet")?;
        let p = &self.h.peers[i];
        files::rows_judged(p).await;
        let all: Vec<_> = shown.into_iter().collect();
        let mut ticked = BTreeMap::new();
        let taken = self.folders.as_ref().unwrap().taken.get(&(p.seed, s));
        let newer = all.iter().filter(|(path, (_, hash))| {
            let of = taken.and_then(|taken| taken.uses.get(path));
            of.is_some_and(|of| of.saved && hash.is_some_and(|hash| hash != of.hash))
        });
        let newer: Vec<_> = newer.cloned().collect();
        let first = pick.of(&newer).or_else(|| pick.of(&all)).unwrap();
        ticked.extend([first, pick.of(&all).unwrap()]);
        self.click(i, s, ticked).await;
        Ok(())
    }

    /// Until this device shows the newest list, even with its copies away.
    async fn delivered(&mut self, i: usize, s: usize) {
        let by = self.folders.as_ref().unwrap().shares[s].by;
        let owner = self.at(by).unwrap();
        for round in 0.. {
            waits("all is quiet", self.settle()).await;
            let path = BTreeSet::from([i, owner, 0]);
            let path: Vec<_> = path.into_iter().map(|j| &self.h.peers[j]).collect();
            let mut news = Moves::saved(path.iter().copied());
            self.folder_rows(&path).await;
            let share = &self.folders.as_ref().unwrap().shares[s];
            let newest = known(&self.h.peers[owner], &share.key).unwrap().state.list;
            if let Some(list) = known(&self.h.peers[i], &share.key)
                && list.list == ListState::Here
                && list.shown.is_some()
                && list.state.list == newest
            {
                assert_eq!(files_of(&list), share.files, "not the newest list");
                return;
            }
            let lacks = format!("{i} to show folder {s}: {newest:?}");
            assert!(round < 200, "STILL BUSY: {lacks}");
            waits(&lacks, news.changed()).await;
        }
    }

    async fn newest_list(&mut self, i: usize, s: usize) {
        self.delivered(i, s).await;
        let share = &self.folders.as_ref().unwrap().shares[s];
        for (path, (row, _)) in rows(&self.h.peers[i], &share.key) {
            let (size, hash) = content(&row);
            assert_eq!(share.files.get(&path), Some(&(size, Some(hash))));
        }
    }

    /// The person gets these files, as the list shows them.
    async fn click(&mut self, i: usize, s: usize, ticked: Files) {
        first::target(i, format_args!("click folder {s} count={}", ticked.len()));
        let p = &self.h.peers[i];
        let share = &self.folders.as_ref().unwrap().shares[s];
        let clicks = ticked.iter().map(|(path, &(size, hash))| Click {
            key: share.key.clone(),
            path: path.clone(),
            size,
            hash: hash.map(BlobHash::from_bytes),
        });
        // Get judges the ticks together before its first wait. A list
        // arriving while it saves the choices must not explain the answer.
        let mut gets = std::pin::pin!(p.node.get_folder_files(clicks.collect()));
        let before = known(p, &share.key);
        let first = n0_future::future::poll_once(&mut gets).await;
        let after = known(p, &share.key);
        let answers = match first {
            Some(done) => done,
            None => ends(p, "a click on files", gets).await,
        };
        let answers = answers.unwrap_or_else(|error| {
            panic!("a click on what the device shows is refused: {error:#}, {ticked:?}")
        });
        let before = Self::sent(share, before).unwrap_or_default();
        let after = Self::sent(share, after).unwrap_or_default();
        let seed = p.seed;
        let folder = self.loaded(i, s).await;
        let folders = self.folders.as_mut().unwrap();
        for (index, ((size, hash), answer)) in ticked.values().zip(&answers).enumerate() {
            first::note(format_args!(
                "click {index} size={size} ready={} answer={answer:?}",
                hash.is_some()
            ));
        }
        let taken = folders.taken(seed, s);
        let Some(list) = taken.at_click(&ticked, [&before, &after], &answers) else {
            first::difference("one list explains all answers at Get", true, false);
            panic!("Get {ticked:?} answered {answers:?}, before {before:?}, after {after:?}");
        };
        taken.folders.extend(folder);
        for (n, path) in ticked.into_keys().enumerate() {
            match answers[n] {
                PickState::Changed | PickState::Gone | PickState::Taken => continue,
                PickState::NotReady => {
                    folders.count("a click on what is not ready");
                    continue;
                }
                PickState::Good => {}
            }
            let (size, hash) = list[&path];
            let hash = hash.expect("Good needs a ready file at Get");
            let taken = folders.taken(seed, s);
            if taken.uses.get(&path).is_some_and(|old| old.saved) {
                folders.count("a newer version beside the old one");
            }
            let of = Use {
                size,
                hash,
                saved: false,
                followed: false,
            };
            let taken = folders.taken.get_mut(&(seed, s)).unwrap();
            taken.replace_use(path, of, &folders.shares[s].lists);
        }
    }

    /// The folder for the copies, as the app shows it.
    async fn loaded(&self, i: usize, s: usize) -> Option<PathBuf> {
        let folders = self.folders.as_ref().unwrap();
        let downloads = folders.downloads(self.seed(i));
        let hex = hex::encode(&folders.shares[s].key.1);
        // Lalia wrote into it whose it is.
        let all = fs::read_dir(downloads).ok()?;
        let mut all = all.map(|entry| entry.unwrap().path());
        all.find(|folder| {
            let mark = fs::read_to_string(folder.join(".lalia-loaded"));
            mark.is_ok_and(|mark| mark.contains(&hex))
        })
    }

    async fn cancel_use(&mut self, i: usize, s: usize, mut pick: Pick) -> Done {
        let p = &self.h.peers[i];
        let key = self.folders.as_ref().unwrap().shares[s].key.clone();
        let open = rows(p, &key).into_iter();
        let open: Vec<_> = open.filter(|(_, (row, _))| !is_saved(row)).collect();
        let (path, (row, _)) = pick.of(&open).ok_or("nothing to cancel")?;
        let cancels = p.node.cancel_file(row.key.clone());
        ends(p, "cancelling a file", cancels).await.unwrap();
        let now = rows(p, &key).remove(&path);
        if now.is_some_and(|(now, _)| is_saved(&now)) {
            return Err("it was saved before the click");
        }
        let seed = p.seed;
        let folders = self.folders.as_mut().unwrap();
        let taken = folders.taken(seed, s);
        taken.drop_use(&path);
        taken.maybe.insert(content(&row).1);
        let mut followed = false;
        for (folder, skip) in &mut taken.follows {
            if is_inside(&path, folder) {
                skip.insert(path.clone());
                followed = true;
            }
        }
        folders.count("cancelled");
        if followed {
            folders.count("cancelled while followed");
        }
        Ok(())
    }

    /// Its use stays, so the file does not come back.
    fn remove_copy(&mut self, i: usize, s: usize, mut pick: Pick) -> Done {
        let seed = self.seed(i);
        let folders = self.folders.as_mut().unwrap();
        let taken = folders.taken(seed, s);
        let copies: Vec<_> = taken.copies.keys().cloned().collect();
        let copy = pick.of(&copies).ok_or("no copy")?;
        fs::remove_file(&copy).unwrap();
        taken.copies.remove(&copy);
        folders.count("removed, and it stays away");
        Ok(())
    }

    async fn follow(&mut self, i: usize, s: usize, mut pick: Pick) -> Done {
        let only_later = pick.next(2) == 0;
        let path = ["", "", "b", "b/d"][pick.next(4)];
        let shown = self.shown(i, s).await.ok_or("no list yet")?;
        let p = &self.h.peers[i];
        let key = self.folders.as_ref().unwrap().shares[s].key.clone();
        let followed = p.node.follow_folder(key, path.into(), only_later);
        ends(p, "following", followed).await.unwrap();
        let seed = p.seed;
        let folder = self.loaded(i, s).await;
        let folders = self.folders.as_mut().unwrap();
        let taken = folders.taken(seed, s);
        taken.folders.extend(folder);
        if taken.follows.contains_key(path) {
            return Err("it is followed already");
        }
        let there = shown
            .into_keys()
            .filter(|file| only_later && is_inside(file, path));
        taken.follows.insert(path.to_owned(), there.collect());
        folders.count(match (only_later, path) {
            (_, "b" | "b/d") => "a folder inside followed",
            (true, _) => "only what comes later followed",
            (false, _) => "all of it followed",
        });
        Ok(())
    }

    async fn stop_follow(&mut self, i: usize, s: usize, mut pick: Pick) -> Done {
        let seed = self.seed(i);
        let folders = self.folders.as_mut().unwrap();
        let key = folders.shares[s].key.clone();
        let lists = folders.shares[s].lists.clone();
        let taken = folders.taken(seed, s);
        let all: Vec<_> = taken.follows.keys().cloned().collect();
        let path = pick.of(&all).ok_or("nothing is followed")?;
        // Whatever it wanted can just have been saved.
        for (file, (_, hash)) in lists.iter().flatten() {
            if taken.follows(file) {
                taken.maybe.extend(hash);
            }
        }
        taken.follows.remove(&path);
        let open = taken
            .uses
            .iter()
            .filter(|(file, of)| of.followed && !of.saved && is_inside(file, &path));
        let open: Vec<_> = open.map(|(file, _)| file.clone()).collect();
        for file in open {
            if !taken.follows(&file) {
                taken.drop_use(&file);
            }
        }
        folders.count("no longer followed");
        let p = &self.h.peers[i];
        let stops = p.node.stop_follow(key.clone(), path);
        ends(p, "an end of following", stops).await.unwrap();
        // A file that was saved before the click stays, with its use.
        for (path, (row, by_itself)) in rows(p, &key) {
            let folders = self.folders.as_mut().unwrap();
            let taken = folders.taken(seed, s);
            if taken.uses.contains_key(&path) || taken.follows(&path) {
                continue;
            }
            assert!(is_saved(&row) && by_itself, "nobody wants {row:?}");
            let Save::Done { folder, name } = &row.save else {
                unreachable!()
            };
            let (size, hash) = content(&row);
            assert!(taken.maybe.contains(&hash), "nobody asked for {row:?}");
            let copy = Path::new(folder).join(name);
            assert_eq!(taken.copies.insert(copy, hash), None);
            let of = Use {
                size,
                hash,
                saved: true,
                followed: true,
            };
            taken.uses.insert(path, of);
        }
        Ok(())
    }

    /// The folder for the copies is gone while its owner adds a file. Nothing
    /// is made in its place, and it goes on when the folder is back.
    async fn lose_folder(&mut self, i: usize, s: usize, mut pick: Pick) -> Done {
        self.settle_folders().await;
        let folder = self.loaded(i, s).await.ok_or("no folder for copies")?;
        let seed = self.seed(i);
        let folders = self.folders.as_mut().unwrap();
        let share = &folders.shares[s];
        let (chat, by, key) = (share.chat, share.by, share.key.clone());
        let is_open = share.away || folders.taken(seed, s).uses.values().any(|of| !of.saved);
        let owner = self.at(by).unwrap();
        if is_open || !self.may_write(owner, chat) {
            return Err("something else waits");
        }
        looks_settle(&self.h.peers[owner]).await;
        let sent = self.sent_files(owner, key.0);
        let before = rows(&self.h.peers[i], &key);
        let old = known(&self.h.peers[i], &key).unwrap().shown;
        let folders = self.folders.as_mut().unwrap();
        let aside = folders.base().join(format!("aside {seed} {s}"));
        fs::rename(&folder, &aside).unwrap();
        folders.change_told(s, &sent, &mut pick);
        let node = self.h.peers[owner].node.clone();
        node.look_again(key.clone());
        self.looked(owner).await;
        // The list comes, and nothing is wanted or made.
        self.delivered(i, s).await;
        let follows = self.h.peers[i].node.follows().unwrap();
        let mut of = follows.iter().filter(|(f, ..)| f.share == key.1);
        if !before.is_empty() || known(&self.h.peers[i], &key).unwrap().shown != old {
            assert!(of.all(|(.., problem)| problem.is_some()), "{follows:?}");
        }
        let now = rows(&self.h.peers[i], &key);
        assert_eq!(now, before, "wanted without a folder");
        assert!(!folder.exists(), "{folder:?} was made again");
        fs::rename(&aside, &folder).unwrap();
        self.folders
            .as_ref()
            .unwrap()
            .count("the folder for copies was gone");
        // A start asks for the folder again.
        waits("a device opens again", self.reopen_simply(i)).await;
        Ok(())
    }
}

/// A file whose owner is not there stays on its way, and follows its path to
/// what lies there later. A click on that is no second one (HEGEL_SEED=145,
/// LALIA_BATCH=2).
#[test]
fn a_click_on_what_has_followed_its_owner() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let mut t = Trace::default();
            h.connect().await;
            h.drain(0).await;
            let mut live = live::begin(&mut h, 0).await;
            live.act_folder(0, Act::Share, Pick(0)).await.unwrap();
            live.settle_folders().await;
            let mut clicked = Vec::new();
            // An empty file would need nobody, and be there at once.
            for (place, bytes) in [("disk 1 0/Films", &[7; 9][..]), ("unplugged 0", &[1; 3])] {
                let folders = live.folders.as_mut().unwrap();
                folders.written += 1;
                let nr = folders.written;
                let hash = write(&folders.base().join(place).join("a.txt"), bytes, nr);
                let share = &mut folders.shares[0];
                let file = (bytes.len() as u64, Some(hash));
                share.files.insert("a.txt".into(), file);
                share.dates.insert("a.txt".into(), nr);
                let (key, away) = (share.key.clone(), share.away);
                if !away {
                    live.h.peers[0].node.look_again(key);
                    live.looked(0).await;
                    live.newest_list(1, 0).await;
                }
                live.act_folder(0, Act::Plug, Pick(0)).await.unwrap();
                live.newest_list(1, 0).await;
                clicked.push(file);
                // Simulate a tick from before the owner read the file,
                // when the list could still show an earlier size.
                let tick = if away { file } else { (1, None) };
                let ticks = Files::from([("a.txt".into(), tick)]);
                live.click(1, 0, ticks).await;
                if !away {
                    let of = &live.folders.as_ref().unwrap().taken[&(2, 0)].uses["a.txt"];
                    assert_eq!((of.size, Some(of.hash)), file);
                }
                let key = &live.folders.as_ref().unwrap().shares[0].key;
                let row = &rows(&live.h.peers[1], key)["a.txt"].0;
                assert!(away || !is_saved(row), "it came without its owner");
            }
            assert_ne!(clicked[0], clicked[1]);
            live.settle_folders().await;
            let of = &live.folders.as_ref().unwrap().taken[&(2, 0)].uses["a.txt"];
            assert!(of.saved && Some(of.hash) == clicked[1].1, "{of:?}");
            h.disconnect(&mut t).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// The disk of a device refuses the newest list while its folder of copies is
/// gone. It tries again when the time has come, or sooner if anything else
/// lets it (HEGEL_SEED=274, LALIA_BATCH=10).
#[test]
fn a_disk_refuses_the_list_while_the_copies_are_gone() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let mut t = Trace::default();
            h.connect().await;
            h.drain(0).await;
            let mut live = live::begin(&mut h, 0).await;
            for (by, act) in [(0, Act::Share), (1, Act::Follow)] {
                live.act_folder(by, act, Pick(0)).await.unwrap();
                live.settle_folders().await;
            }
            {
                // Repeat the same click. Neither the list nor the rows change.
                use n0_future::future::poll_once;
                let viewer = &live.h.peers[1];
                let node = &viewer.node;
                let key = live.folders.as_ref().unwrap().shares[0].key.clone();
                let turn = node.hold_follow(key.clone()).await;
                node.follow_folder(key, String::new(), true).await.unwrap();
                assert!(poll_once(node.lists_followed()).await.is_none());
                node.files_rest().await.unwrap();
                let peers = [viewer];
                let rest = tokio::task::unconstrained(live.h.files_rest_at(&peers));
                let mut rest = std::pin::pin!(rest);
                assert!(poll_once(&mut rest).await.is_none());
                // Two fresh collection decisions since the first poll.
                node.files_rest().await.unwrap();
                assert!(poll_once(&mut rest).await.is_none(), "rested before Follow");
                drop(turn);
                assert!(waits("rest after Follow", rest).await.is_empty());
            }
            for act in [Act::Refuse, Act::Gone] {
                live.act_folder(1, act, Pick(0)).await.unwrap();
            }
            live.settle_folders().await;
            h.disconnect(&mut t).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}
