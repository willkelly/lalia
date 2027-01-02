//! Files of the shown items: clicks on them, the bytes over the product's
//! own second connection, and what a device gives to whom.
use super::features::{FILES, Key, Pick, content, own_file};
use super::*;
use iroh_blobs::get::fsm::{self, ConnectedNext, RequestCounters};
use iroh_blobs::get::request::get_blob;
use iroh_blobs::protocol::{ChunkRanges, ChunkRangesSeq, GetManyRequest, GetRequest};
use lalia_core::{Asked as Answer, Bytes, FileKey, FileRow, PathState, Save, StoreFault};
use lalia_node::LinkClock;
use lalia_node::link_io::Transport;
use lalia_node::sync::WorkItem;
use lalia_node::sync::files::{FileState, LeftFiles};
use lalia_proto::chat::AttachmentRef;
use lalia_proto::ids::BlobHash;
use lalia_proto::sync_gate::FeatureLabel;
use std::cell::RefCell;
use std::path::PathBuf;

type Named = BTreeMap<Key, Vec<AttachmentRef>>;

/// Some of the small files (`features::FILES`), but not all.
const SMALL_LIMIT: u64 = 70;
/// More than all files.
const LARGE_LIMIT: u64 = 1_000_000;
/// Free beyond the reserve: just less than nothing, just enough for the
/// smallest, and for all but the large file.
const LITTLE_ROOM: [i64; 3] = [-1, 10, 49_950];
pub const NO_ROOM: &str = "no room for this file";
/// The person already has a file with this name.
const TAKEN: (&str, &str) = ("note.txt", "not from Lalia");

/// The disk refused the file, and the row said why.
const REFUSED: &str = "refused file";
/// A device could not read it just once when another one asked.
const UNREAD: &str = "unread file";
/// The same again. Then it waits before it looks.
const UNREAD_WAITS: &str = "unread file waits";
/// A small limit or a full disk had driven it out at the end.
pub(super) const GIVEN_UP: &str = "file given up";
const MAKING_ROOM: &str = "making room";
const MOVED: &str = "sent without a copy, then moved";
/// Nobody names it, and nothing here could name it later.
pub const STRAY_GONE: &str = "stray went, all had caught up";
/// Here nothing excuses a file that is taken once more.
const REFUSED_AT_REST: &str = "refused file waits, no step under way";
/// Two copies waited for their folders, and one of them came first.
const BROKEN_FOLDERS: &str = "broken folders";
const NO_ROOM_SAID: &str = "no room";
/// A linked device has it, and one that reads none of its chats asks for it.
const WITHHELD: &str = "withheld file";
/// It came in a chat of both, and was asked for after the last message with it
/// was deleted or the bytes were given up.
const UNNAMED: &str = "file of a deleted message";
/// This device may not read its chat any more.
const BARRED: &str = "barred file";
/// It is here through a chat that the device knew before all rows said gone.
const LAPSED: &str = "way that lapsed";
/// It is here and no chat is known for it: the note was refused, or the app
/// ended before it.
const NO_WAY: &str = "local file found by a later start";
/// It was chosen here for a message that was not sent.
const CHOSEN: &str = "local file that was only chosen";
/// An older table did not know it, in an item of others or in an own one.
const FOUND: [&str; 2] = ["file that an older table finds", "own file that comes back"];
/// It came through another chat.
const ELSEWHERE: &str = "file elsewhere";
/// The files were lost between two starts.
pub const LOST: &str = "lost files";
pub const WANTED_AT_START: &str = "file wanted at the start";
/// It waited until this device sent it itself.
pub const WANTED_AND_SENT: &str = "file wanted, then sent";
/// What `check` counts.
pub const JUDGED: [&str; 7] = [
    FOUND_LATER,
    "own file back and here",
    "own file back and wanted",
    "stored file without an excuse",
    "click without an excuse",
    "row of a file that only the store had",
    "file found by a later start, then lost",
];
const FOUND_LATER: &str = "file found by a later start";
pub const CASES: [&str; 20] = [
    MOVED,
    BROKEN_FOLDERS,
    REFUSED,
    UNREAD,
    UNREAD_WAITS,
    GIVEN_UP,
    MAKING_ROOM,
    REFUSED_AT_REST,
    NO_ROOM_SAID,
    WITHHELD,
    UNNAMED,
    BARRED,
    FOUND[0],
    FOUND[1],
    JUDGED[3],
    JUDGED[4],
    ELSEWHERE,
    LOST,
    WANTED_AT_START,
    WANTED_AND_SENT,
];

#[derive(Clone)]
struct Click {
    content: (BlobHash, u64),
    /// With the folder, if the file must be saved.
    folder: Option<String>,
    /// A new click after Cancel can get the bytes through another chat.
    after_cancel: bool,
}

/// What the person at one device has clicked on, and has sent.
#[derive(Clone, Default)]
pub struct Asked {
    wanted: RefCell<BTreeMap<FileKey, Click>>,
    /// Played once. That alone keeps a file wanted only while the film is open,
    /// and what had come by then stays.
    played: BTreeSet<FileKey>,
    /// Cancel while the bytes were not here can remove the row.
    cancelled: BTreeSet<FileKey>,
    sent: BTreeSet<Key>,
    /// Sent before the store lost its files.
    sent_and_lost: BTreeSet<Key>,
    /// The files are gone when the app starts the next time.
    pub lose: bool,
    /// The person did something to these where they lie. Their device may have
    /// found out.
    moved: BTreeSet<BlobHash>,
    /// Contents that it had let go of when an older table came back, which can
    /// name them again.
    let_go: BTreeSet<BlobHash>,
    /// The store had these when an older table came back. An item that names
    /// one gets it without a click.
    kept: BTreeSet<BlobHash>,
    /// Those of them that no row used then.
    unused: BTreeSet<BlobHash>,
    /// Items that named one of those when the older table came back, and that
    /// were here or with every other device. Each must find it when it is
    /// shown here: nothing says before that no item is left. An item that is
    /// written later can come after all has caught up, and finds nothing then.
    /// Nothing here sees a content of others that went before that: OPEN in
    /// `doc/design/roadmap.md`.
    due: BTreeSet<(Key, BlobHash)>,
    /// A row used these again at an earlier check. The device takes one that a
    /// later message names until everything has caught up. That can have
    /// happened since such a check, and nothing here says when. So from the
    /// first check with a row on, no later message is asked for one.
    back: RefCell<BTreeSet<BlobHash>>,
    /// Sent after the older table was copied.
    sent_later: BTreeSet<Key>,
    /// Files that came to an item by a change of this device.
    brought: BTreeSet<(Key, BlobHash)>,
    /// Those that came after the older table was copied.
    brought_later: BTreeSet<(Key, BlobHash)>,
    /// The disk had little room once.
    tight: bool,
    /// This device had a small limit once, so it can have given up what is
    /// neither its own nor to be saved.
    limited: bool,
}

/// Each is a row of the table in `files.md`. After a loss it goes on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    Clicked,
    Sent,
    OnDisk,
}

/// The others save where the person chose.
fn is_own(seed: u8) -> bool {
    seed % 2 == 1
}

impl Asked {
    /// A table begun anew: it learns every item from others, also what this
    /// device sent itself.
    pub fn anew(entries: impl Iterator<Item = (Key, (AudienceId, MessageRef))>) -> Self {
        let mut asked = Self::default();
        for (item, id) in entries {
            asked.sent(item, id);
        }
        asked.sent_later = std::mem::take(&mut asked.sent);
        asked
    }

    /// A further click must not undo a save of the same file.
    fn want(
        &mut self,
        key: FileKey,
        content: (BlobHash, u64),
        folder: Option<String>,
        after_cancel: bool,
    ) {
        let wanted = self.wanted.get_mut();
        let old = wanted.remove(&key).filter(|old| old.content == content);
        let after_cancel = after_cancel || old.as_ref().is_some_and(|c| c.after_cancel);
        let folder = folder.or_else(|| old.and_then(|old| old.folder));
        wanted.insert(
            key,
            Click {
                content,
                folder,
                after_cancel,
            },
        );
    }

    pub fn play(&mut self, key: &FileKey) {
        self.played.insert(key.clone());
    }

    /// Whether nothing but a film explains that this device fetches it.
    fn only_played(&self, key: &FileKey, disk: &OnDisk) -> bool {
        let item = Key(key.chat, key.feature, key.item.clone());
        self.played.contains(key)
            && !self.wanted.borrow().contains_key(key)
            && !matches!(
                self.why(&item, key, disk.at_start, false),
                Some(Why::Sent | Why::OnDisk)
            )
    }

    /// Only the entry that creates an item brings files along.
    pub fn sent(&mut self, item: Key, (_, id): (AudienceId, MessageRef)) -> bool {
        let own = [id.device.as_bytes().as_slice(), id.event_id.as_bytes()].concat();
        item.2 == own && self.sent.insert(item)
    }

    /// A change of this device named these files for the first time.
    pub fn brought(&mut self, item: &Key, files: &[AttachmentRef]) {
        for file in files {
            let file = (item.clone(), file.blob_hash);
            self.brought_later.remove(&file);
            self.brought.insert(file);
        }
    }

    /// Whether an older table learns from others that this device named it.
    fn comes_back(&self, item: &Key, hash: BlobHash) -> bool {
        self.sent_later.contains(item) || self.brought_later.contains(&(item.clone(), hash))
    }

    /// Delete the store of a closed device, if that was drawn.
    pub fn lose(&mut self, db: &std::path::Path) -> bool {
        let dir = store(db);
        let lost = std::mem::take(&mut self.lose) && dir.exists();
        if lost {
            std::fs::remove_dir_all(dir).unwrap();
            self.lost();
        }
        lost
    }

    /// What this device let go of does not come back with an older table.
    pub fn keep_let_go(&mut self, before: Self) {
        self.let_go.extend(before.let_go);
        let brought = before.brought.difference(&self.brought).cloned();
        self.brought_later.extend(brought);
        self.brought_later.extend(before.brought_later);
        self.sent_later.extend(before.sent_later);
        self.sent_later.extend(before.sent);
        // Without its bytes it comes back too, and is wanted then.
        self.sent_later.extend(before.sent_and_lost);
        self.limited |= before.limited;
        self.tight |= before.tight;
        self.moved.extend(before.moved);
    }

    /// Why this device may have the file, from what was drawn and never from
    /// its rows. The table with these reasons is in `files.md`, section 3.
    fn why(&self, item: &Key, key: &FileKey, on_disk: bool, playing: bool) -> Option<Why> {
        let sent = [&self.sent, &self.sent_and_lost, &self.sent_later];
        // Cancel after Play leaves bytes that are here. If they are lost
        // later, the device still needs what it sent, even with no player.
        if sent.iter().any(|sent| sent.contains(item)) {
            Some(Why::Sent)
        } else if self.wanted.borrow().contains_key(key) || self.cancelled.contains(key) || playing
        {
            // Only a current Play can ask for the bytes again on its own.
            Some(Why::Clicked)
        } else if on_disk {
            Some(Why::OnDisk)
        } else {
            self.played.contains(key).then_some(Why::Clicked)
        }
    }

    /// What was sent need not be here any more.
    pub fn lost(&mut self) {
        self.sent_and_lost.append(&mut self.sent);
        self.due.clear();
    }
}

fn store(db: &std::path::Path) -> PathBuf {
    let mut dir = db.as_os_str().to_owned();
    dir.push("-files");
    dir.into()
}

/// A restored row can name an original whose last use went away. Restoring
/// the database does not restore the check values. A single piece can be
/// checked against the published hash alone.
fn missing_checks(peer: &Peer, row: &FileRow) -> bool {
    if row.stored || row.lies != Some(PathState::Changed) || row.file.size <= 16 << 10 {
        return false;
    }
    let db = peer.core.path.as_deref().unwrap();
    let checks = store(db)
        .join("checks")
        .join(hex::encode(row.file.hash.as_bytes()));
    !checks.try_exists().unwrap()
}

/// What a device has when an older table comes back.
pub(super) struct Held {
    /// All that its store has. A file that was taken out of the message field
    /// can still be among them, for as long as the next collection takes.
    pub stored: BTreeMap<BlobHash, u64>,
    /// Those that a row uses. They stay.
    used: BTreeSet<BlobHash>,
}

/// What the drawn steps say about the disk of one device.
pub struct OnDisk {
    /// The bytes can have been there when it started. Whether the table knew
    /// them is not drawn, so this is wider than the product. The core test
    /// `only_what_may_go_goes_and_no_more_than_needed` compares it exactly.
    pub at_start: bool,
    /// They were, and its files were lost after that.
    pub lost: bool,
}

/// Through which chats the bytes can have come to each device, by the drawn
/// steps: who sent a file where, and who was linked with whom after that. The
/// product's own word for it is checked against this.
#[derive(Default)]
pub struct Ways {
    /// Original bytes chosen anywhere in this history, including choices
    /// that never reached a commit. A mirror can later rename a copy.
    originals: BTreeMap<BlobHash, Vec<u8>>,
    /// Replacements with the same size and time, and the last opening of
    /// the device that tried one. The path includes the device and hash.
    swaps: BTreeMap<PathBuf, Option<usize>>,
    known: BTreeSet<(u8, AudienceId, BlobHash)>,
    /// What the person at a device has clicked on or chosen since it started.
    /// Nothing else brings bytes to its disk.
    had: BTreeSet<(DeviceId, BlobHash)>,
    /// What was chosen for a message there since it started. If the message
    /// is refused, the bytes stay for another one that names them.
    chosen: BTreeSet<(DeviceId, BlobHash)>,
    /// The same before that. A start can find it and not know how it came.
    had_before: BTreeSet<(DeviceId, BlobHash)>,
    lost: BTreeSet<(DeviceId, BlobHash)>,
    /// Who could give what at the last check, or has sent it since. A device
    /// that lost its bytes, or gave them up, cannot.
    could: BTreeSet<(u8, AudienceId, BlobHash)>,
    /// The same at the check that is under way.
    can: BTreeSet<(u8, AudienceId, BlobHash)>,
    /// These were linked with the first device at some time since the last
    /// check.
    pub linked: BTreeSet<u8>,
    /// Files that a device waits for in a chat, and who was linked with it
    /// meanwhile and could give them. The last bytes of a file can come just
    /// before a Link ends, and the note that it is here in a later step.
    coming: BTreeMap<(u8, AudienceId, BlobHash), BTreeSet<u8>>,
    /// An older store came back. It does not know every way.
    returned: BTreeSet<u8>,
    /// One read for another device fails here some time.
    pub unread: BTreeSet<u8>,
    /// Contents that a device had once, and that no row of it names now.
    unnamed: BTreeMap<u8, BTreeSet<BlobHash>>,
    /// The device had no use for the content any more, so it may have given it
    /// up and does not know this way now.
    forgotten: BTreeSet<(u8, AudienceId, BlobHash)>,
    /// The bytes were lost or given up when they had been saved, and no other
    /// row of the device needed them. So it may not know this way now either.
    gone: BTreeSet<(u8, AudienceId, BlobHash)>,
    /// Copies that were still to be saved when the right to read was lost.
    unsaved: BTreeSet<(u8, FileKey)>,
    /// How often a device was seen with a file that it must not use now.
    barred: usize,
    /// How often only `gone` explained that a way is not known.
    lapsed: usize,
    /// How often only a later start explained that no way is known.
    no_way: usize,
    /// How often only a choice explained it.
    only_chosen: usize,
}

impl Ways {
    fn remember(&mut self, file: &AttachmentRef) {
        let bytes = self.originals.entry(file.blob_hash).or_insert_with(|| {
            let bytes = content(&file.name);
            assert_eq!(
                blake3::hash(&bytes).as_bytes(),
                file.blob_hash.as_bytes(),
                "{file:?}"
            );
            bytes
        });
        assert_eq!(u64::try_from(bytes.len()).unwrap(), file.size, "{file:?}");
    }

    pub(super) fn content_of(&self, hash: BlobHash) -> &[u8] {
        &self.originals[&hash]
    }

    pub fn had(&mut self, device: DeviceId, hash: BlobHash) {
        self.had.insert((device, hash));
    }

    fn chose(&mut self, device: DeviceId, hash: BlobHash, path: &std::path::Path) {
        self.swaps.remove(path);
        self.had(device, hash);
        self.chosen.insert((device, hash));
    }

    pub(super) fn first_read_after_swap(&mut self, p: &Peer, hash: BlobHash, name: &str) -> bool {
        if self.swaps.is_empty() {
            return false;
        }
        let Some(folder) = own_folder(p) else {
            return false;
        };
        let path = original(&folder, hash, name);
        self.swaps
            .get_mut(&path)
            .is_some_and(|last| last.replace(p.opened) != Some(p.opened))
    }

    /// The device starts again, with or without its files.
    pub fn starts(&mut self, device: DeviceId, lost: bool) {
        let of = |had: &(DeviceId, BlobHash)| had.0 == device;
        self.had_before.extend(self.had.extract_if(.., of));
        if lost {
            let gone = self.had_before.iter().filter(|had| of(had));
            self.lost.extend(gone.copied());
        }
        self.chosen.retain(|chosen| !of(chosen));
    }

    pub fn on_disk(&self, device: DeviceId, hash: BlobHash) -> OnDisk {
        OnDisk {
            at_start: self.had_before.contains(&(device, hash)),
            lost: self.lost.contains(&(device, hash)),
        }
    }

    pub fn sent(&mut self, seed: u8, chat: AudienceId, files: &[AttachmentRef]) {
        let ways = files.iter().map(|file| (seed, chat, file.blob_hash));
        self.known.extend(ways.clone());
        self.could.extend(ways);
    }

    fn came(&self, seed: u8, chat: AudienceId, hash: BlobHash) -> bool {
        self.known.contains(&(seed, chat, hash))
    }

    /// An older table comes back, but the file store stays as it is.
    pub fn returned(&mut self, seed: u8, asked: &mut Asked) {
        self.returned.insert(seed);
        asked
            .let_go
            .extend(self.unnamed.get(&seed).into_iter().flatten());
    }

    /// Nothing needs these contents now, so the device lets them go.
    fn note_unnamed(&mut self, seed: u8, rows: &[FileRow]) {
        let of = self.known.iter().filter(|w| w.0 == seed);
        let unnamed: BTreeSet<_> = of
            .filter(|w| rows.iter().all(|row| row.file.hash != w.2))
            .copied()
            .collect();
        self.forgotten.extend(&unnamed);
        let of = self.known.iter().filter(|w| w.0 == seed);
        let gone = of.filter(|w| {
            let mut rows = rows.iter().filter(|row| row.file.hash == w.2).peekable();
            rows.peek().is_some() && rows.all(|row| row.bytes == Bytes::Gone)
        });
        self.gone.extend(gone.copied());
        self.unnamed
            .insert(seed, unnamed.into_iter().map(|w| w.2).collect());
    }

    /// At the last check the device could not give the file. Now it has it
    /// again, in a chat through which it had it before, so others can have it
    /// from here already. Either a row names bytes that the store still had, or
    /// lost bytes came again another way, as when they are sent in another chat.
    fn has_it_again(&mut self, seed: u8, rows: &[FileRow]) {
        let here = rows.iter().filter(|row| row.bytes == Bytes::Here);
        let ways = here.map(|row| (seed, row.key.chat, row.file.hash));
        let back = ways.filter(|w| self.known.contains(w));
        self.could.extend(back);
    }

    /// `rows` of a device that was linked with these neighbours only since the
    /// last check, and what a start of it can have found in the store.
    fn check(&mut self, seed: u8, neighbours: &[u8], rows: &[FileRow]) {
        self.note_unnamed(seed, rows);
        // The last bytes can come just before the message that asked for them
        // is deleted. Then no row says any more through which chat they came.
        let can_have_come = |way: &(u8, AudienceId, BlobHash), givers: &BTreeSet<u8>| {
            let mut of = rows.iter().map(|r| (seed, r.key.chat, r.file.hash));
            let gives = |&d: &u8| self.could.contains(&(d, way.1, way.2));
            way.0 == seed
                && of.all(|w| w != *way)
                && (!givers.is_empty() || neighbours.iter().any(gives))
        };
        let ended = self.coming.iter().filter(|(w, by)| can_have_come(w, by));
        let ended: Vec<_> = ended.map(|(way, _)| *way).collect();
        self.coming.retain(|way, _| {
            let mut of = rows.iter().map(|r| (seed, r.key.chat, r.file.hash));
            way.0 != seed || of.any(|w| w == *way)
        });
        // What came through one chat explains the rows of the others, wherever
        // they stand.
        let (here, others): (Vec<_>, Vec<_>) =
            rows.iter().partition(|row| row.bytes == Bytes::Here);
        for row in here.into_iter().chain(others) {
            let (chat, hash) = (row.key.chat, row.file.hash);
            let copy = (seed, row.key.clone());
            self.barred += usize::from(row.bytes == Bytes::Barred);
            match (row.bytes, &row.save) {
                (Bytes::Barred, Save::Done { .. }) => {
                    assert!(
                        !self.unsaved.contains(&copy),
                        "saved without a right: {row:?}"
                    );
                }
                (Bytes::Barred, _) => {
                    self.unsaved.insert(copy);
                }
                _ => {
                    self.unsaved.remove(&copy);
                }
            }
            let way = (seed, chat, hash);
            let mut givers = self.coming.remove(&way).unwrap_or_default();
            givers.extend(
                neighbours
                    .iter()
                    .filter(|&&d| self.could.contains(&(d, chat, hash))),
            );
            let known = self.known.contains(&way);
            match row.bytes {
                Bytes::Wanted | Bytes::Barred => {
                    self.coming.insert(way, givers);
                }
                Bytes::Here => {
                    assert!(
                        // Everybody has an empty file.
                        known || !givers.is_empty() || row.file.size == 0,
                        "nobody could give it to {seed} in this chat: {row:?}, linked {neighbours:?}"
                    );
                    self.known.insert(way);
                    self.could.insert(way);
                    self.can.insert(way);
                    self.forgotten.remove(&way);
                    self.gone.remove(&way);
                }
                Bytes::Local if !self.returned.contains(&seed) => {
                    assert!(
                        !known || self.forgotten.contains(&way) || self.gone.contains(&way),
                        "{seed} forgot the way: {row:?}"
                    );
                    self.lapsed += usize::from(known && !self.forgotten.contains(&way));
                    let came = self.known.iter().any(|w| (w.0, w.2) == (seed, hash));
                    let found = self.on_disk(id(seed), hash).at_start;
                    let chosen = self.chosen.contains(&(id(seed), hash));
                    let why = (came, chosen, found);
                    self.only_chosen += usize::from(why == (false, true, false));
                    self.no_way += usize::from(why == (false, false, true));
                    let ended = ended.iter().find(|w| w.2 == hash);
                    let ended = ended.filter(|_| why == (false, false, false));
                    self.known.extend(ended);
                    let explained = came || chosen || found || ended.is_some();
                    assert!(explained, "no other way led to {seed}: {row:?}");
                }
                Bytes::Gone => {
                    let saved = matches!(row.save, Save::Done { .. });
                    assert!(saved || row.lies.is_some(), "{row:?}");
                }
                Bytes::Local | Bytes::Draft => {}
            }
        }
    }
}

pub(super) fn key(item: &Key, part: usize) -> FileKey {
    FileKey {
        chat: item.0,
        feature: item.1,
        item: item.2.clone(),
        part: part.try_into().unwrap(),
    }
}

/// Put the files of a message into the message field, or only say where they
/// lie. Then they are held until the message is saved.
pub async fn choose(
    peer: &Peer,
    keeps: Pick,
    ways: &RefCell<Ways>,
    chat: AudienceId,
    feature: FeatureLabel,
    files: &[AttachmentRef],
) -> (Vec<u32>, Option<LeftFiles>) {
    let mut numbers = Vec::new();
    if files.is_empty() {
        return (numbers, None);
    }
    let node = &*peer.node;
    let dir = tempfile::tempdir().unwrap();
    let lasting = keeps_in_place(keeps, peer.seed).then(|| own_folder(peer));
    let lasting = lasting.flatten();
    node.set_files_stay(lasting.is_some());
    if let Some(folder) = &lasting
        && keeps.0 >> 8 & 1 == 1
        && files.iter().all(|file| file.size > 0)
    {
        let mut paths = Vec::new();
        for file in files {
            let path = put_back(folder, file, &mut ways.borrow_mut());
            ways.borrow_mut()
                .chose(node.device_id(), file.blob_hash, &path);
            paths.push(path);
        }
        let left = || node.leave_files(paths.clone());
        let left = peer.act("commit", left).await;
        for (left, file) in left.files.iter().zip(files) {
            let left = left.as_ref().expect("it can stay");
            let expected = (file.blob_hash, file.size, &file.name);
            assert_eq!((left.hash, left.size, &left.name), expected);
        }
        let clear = || peer.node.clear_check_values();
        peer.act("commit", clear).await;
        return (numbers, Some(left));
    }
    for file in files {
        let folder = lasting.as_deref().unwrap_or(dir.path());
        let path = put_back(folder, file, &mut ways.borrow_mut());
        ways.borrow_mut()
            .chose(node.device_id(), file.blob_hash, &path);
        let room = node.free_room();
        let drafts = || {
            let rows = node.file_table().unwrap().into_iter();
            let rows = rows.filter(|row| row.bytes == Bytes::Draft);
            rows.map(|row| row.key).collect::<Vec<_>>()
        };
        let before = drafts();
        let add = || async {
            let number = node.next_draft_file().await.unwrap();
            let added = node
                .add_draft_file(number, chat, feature, path.clone(), false)
                .await
                .map(|added| added.map(|file| (number, file)));
            if added.is_err() {
                assert_eq!(drafts(), before, "a refused file waits for a message");
            }
            match added {
                Err(error) if error.to_string().contains("Not enough room") => Ok(Err(error)),
                added => added.map(Ok),
            }
        };
        let mut added = peer.act("commit", add).await;
        let needs_none = lasting.is_some() && file.size > 0;
        let fits = needs_none || room.is_none_or(|room| i64::try_from(file.size).unwrap() <= room);
        assert_eq!(
            added.is_ok(),
            fits,
            "{} with {room:?}: {added:?}",
            file.name
        );
        if added.is_err() {
            // The person frees some.
            node.set_free_room(None).await.unwrap();
            added = peer.act("commit", add).await;
        }
        let (number, (added, _)) = added.unwrap().unwrap();
        let expected = (file.blob_hash, file.size, &file.name);
        assert_eq!((added.hash, added.size, &added.name), expected);
        numbers.push(number);
    }
    (numbers, None)
}

/// The files that were put aside.
const ASIDE: &str = "aside";

/// The clock has reached this wait, and the device has taken its turn. Without
/// a store nothing else shows that.
async fn past(node: &Node, due: u64) {
    let mut changed = node.watch_files();
    while node.files_due() == Some(due) {
        worker::waits("the timer to be heard", changed.changed())
            .await
            .unwrap();
    }
}

/// The store may stop while a read is waiting, even after a list pass.
async fn stopped(p: &Peer) -> u64 {
    let mut files = p.node.watch_files();
    loop {
        files.borrow_and_update();
        if let Some(why) = p.node.stalled_work().get(&WorkItem::Files) {
            assert!(p.node.files_refused() > 0, "no refusal for {why}");
            let hook = p.failures() > 0 && why.contains("constraint failed");
            assert!(why == NO_ROOM || hook, "{} stopped: {why}", p.seed);
            if let Some(due) = p.node.files_due() {
                return due;
            }
            assert!(files.has_changed().unwrap(), "no retry for {why}");
        }
        files.changed().await.unwrap();
    }
}

pub(super) async fn retry_read(p: &Peer) -> ! {
    loop {
        let due = stopped(p).await;
        p.route.reach(due);
        past(&p.node, due).await;
    }
}

/// Even in the middle of a fetch, require both the revision and the rows.
pub(super) async fn rows_judged(p: &Peer) {
    let what = format!("the rows of {}", p.seed);
    tokio::select! {
        biased;
        loaded = worker::waits(&what, p.node.files_loaded()) => loaded.unwrap(),
        never = retry_read(p) => never,
    }
}

fn keeps_in_place(keeps: Pick, seed: u8) -> bool {
    keeps.0 >> (seed % 8) & 1 == 1
}

/// Where the person at this device has the files that stay there.
fn own_folder(peer: &Peer) -> Option<PathBuf> {
    let table = peer.core.path.as_deref()?;
    let folder = table.with_file_name(format!("own files {}", peer.seed));
    std::fs::create_dir_all(&folder).unwrap();
    Some(folder)
}

// A mirror can rename a copy to the name of another file. Each has to keep
// both its bytes and its name, even when both are chosen at once.
fn original(folder: &std::path::Path, hash: BlobHash, name: &str) -> PathBuf {
    folder.join(hex::encode(hash.as_bytes())).join(name)
}

/// As before, choose in name order. Include originals that are put aside.
fn originals(folder: &std::path::Path) -> Vec<PathBuf> {
    let mut files = BTreeSet::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let dir = entry.unwrap().path();
        for base in [dir.clone(), dir.join(ASIDE)] {
            for entry in std::fs::read_dir(base).unwrap() {
                let name = entry.unwrap().file_name();
                if name != ASIDE {
                    files.insert((name, dir.clone()));
                }
            }
        }
    }
    files
        .into_iter()
        .map(|(name, dir)| dir.join(name))
        .collect()
}

fn aside(path: &std::path::Path) -> PathBuf {
    let name = path.file_name().unwrap();
    path.parent().unwrap().join(ASIDE).join(name)
}

/// The file as it was, with its time, or a new one.
fn put_back(folder: &std::path::Path, file: &AttachmentRef, ways: &mut Ways) -> PathBuf {
    ways.remember(file);
    let path = original(folder, file.blob_hash, &file.name);
    if aside(&path).exists() {
        std::fs::rename(aside(&path), &path).unwrap();
    } else if !path.exists() {
        std::fs::create_dir_all(path.parent().unwrap().join(ASIDE)).unwrap();
        std::fs::write(&path, ways.content_of(file.blob_hash)).unwrap();
    }
    path
}

/// Which of these contents an older table knew in full. It is read before the
/// device opens it. After a loss there is none.
pub(super) fn known(db: &std::path::Path, held: &BTreeMap<BlobHash, u64>) -> BTreeSet<BlobHash> {
    if !db.exists() {
        return BTreeSet::new();
    }
    let db = rusqlite::Connection::open(db).unwrap();
    let sql = "SELECT 1 FROM file_bytes WHERE hash=?1 AND reached=?2";
    let mut lines = db.prepare(sql).unwrap();
    let mut is_known = |hash: &BlobHash, size: u64| {
        let size = i64::try_from(size).unwrap();
        lines.exists((hash.as_bytes(), size)).unwrap()
    };
    let known = held.iter().filter(|&(hash, &size)| is_known(hash, size));
    known.map(|(&hash, _)| hash).collect()
}

/// The rows of one device against what it shows and what was clicked. The
/// answer counts rows that no click explains: found by a later start, and of
/// own messages that came back, here and still wanted. Then what a limit or a
/// small disk could have excused, but was judged without: a content in the
/// store, and a click. The last ones are excused only because the store had the
/// content without a row when an older table came back.
pub fn check(
    kit: &features::Kit,
    peer: &Peer,
    named: &Named,
    ready: impl Fn(AudienceId) -> bool,
    reads: impl Fn(AudienceId) -> bool,
    before: &[FileRow],
    after: &[FileRow],
) -> [usize; 7] {
    let on_disk = |hash| kit.ways.borrow().on_disk(peer.node.device_id(), hash);
    let mut seen = [0; 7];
    let of = |row: &FileRow| (row.file.hash, row.file.size);
    for row in after.iter().filter(|row| row.bytes != Bytes::Draft) {
        assert_eq!(row.bytes == Bytes::Barred, !reads(row.key.chat), "{row:?}");
    }
    let held = after.iter().filter(|row| row.bytes.may_be_read());
    let held: BTreeSet<_> = held.map(of).collect();
    for row in after.iter().filter(|row| row.bytes == Bytes::Wanted) {
        assert!(!held.contains(&of(row)), "waits for what is here: {row:?}");
    }
    let none = Asked::default();
    let asked = kit.files.get(&peer.seed).unwrap_or(&none);
    // The same part can later name another file, or even the original
    // again. Only an observed change of the message ends the old click.
    asked.wanted.borrow_mut().retain(|key, click| {
        let item = Key(key.chat, key.feature, key.item.clone());
        named.get(&item).is_none_or(|files| {
            files
                .get(key.part as usize)
                .is_some_and(|file| (file.blob_hash, file.size) == click.content)
        })
    });
    let wanted = asked.wanted.borrow();
    for row in before.iter().filter(|row| after.contains(row)) {
        assert_ne!(row.bytes, Bytes::Draft, "a draft outlived its message");
        let FileKey {
            chat,
            feature,
            item,
            part,
        } = &row.key;
        // What comes out of a shared folder is judged in `sync_peer_folders`.
        if !ready(*chat) || *feature == lalia_proto::sync_gate::FeatureLabel::Folders {
            continue;
        }
        let item = Key(*chat, *feature, item.clone());
        let file = named.get(&item).and_then(|n| n.get(*part as usize));
        let file = file.unwrap_or_else(|| panic!("nothing names {row:?}"));
        assert_eq!(
            (row.file.hash, row.file.size, &row.file.name),
            (file.blob_hash, file.size, &file.name)
        );
        let hash = file.blob_hash;
        let disk = on_disk(hash);
        let playing = kit.films.is_open(peer.seed, row);
        let why = asked.why(&item, &row.key, disk.at_start, playing);
        let why = why.unwrap_or_else(|| panic!("nobody asked for {row:?}"));
        if why == Why::OnDisk {
            // It fetches nothing. Only what was shown and is gone comes again.
            let again = row.bytes == Bytes::Wanted;
            let gone = disk.lost || asked.let_go.contains(&hash);
            assert!(gone || !again, "fetched without a click: {row:?}");
            seen[if again { 6 } else { 0 }] += 1;
            seen[5] += usize::from(asked.unused.contains(&hash));
        }
        let clicked = wanted.get(&row.key);
        let folder = match &row.save {
            Save::No => None,
            Save::Asked { folder, .. } | Save::Done { folder, .. } => Some(folder),
        };
        assert_eq!(folder, clicked.and_then(|c| c.folder.as_ref()), "{row:?}");
    }
    let row = |key: &FileKey| before.iter().chain(after).find(|row| row.key == *key);
    for (item, files) in named {
        for (part, file) in files.iter().enumerate() {
            let key = key(item, part);
            let row = row(&key);
            // Cancel ends the wait of this part of the returning message.
            // A later click asks anew, possibly for bytes from another chat.
            let cancelled = asked.cancelled.contains(&key);
            let comes_back = !cancelled && asked.comes_back(item, file.blob_hash);
            let again = wanted.get(&key).is_some_and(|c| c.after_cancel);
            let let_go = asked.let_go.contains(&file.blob_hash);
            let unproven =
                let_go && row.is_some_and(|r| r.bytes == Bytes::Gone && missing_checks(peer, r));
            // Whoever has saved a copy needs no other. So an older table can
            // name again what this device had let go since, and fetch nothing.
            // That explains no loss once the bytes were here again.
            let copied = let_go
                && !asked.back.borrow().contains(&file.blob_hash)
                && row
                    .is_some_and(|r| r.bytes == Bytes::Gone && matches!(r.save, Save::Done { .. }));
            // A message that is sent again brings only its own files.
            let by_edit = (item.clone(), file.blob_hash);
            if asked.sent.contains(item) && !asked.brought_later.contains(&by_edit) {
                let bytes = row.map(|row| row.bytes);
                // An older copy can want a file it had let go. The person
                // can then cancel that wait, even on their own message.
                let stopped = bytes.is_none() && let_go && cancelled;
                let wanted = bytes == Some(Bytes::Wanted) && let_go;
                let moved = asked.moved.contains(&file.blob_hash)
                    && matches!(bytes, Some(Bytes::Gone | Bytes::Wanted));
                assert!(
                    stopped
                        || wanted
                        || copied
                        || moved
                        || unproven
                        || matches!(bytes, Some(Bytes::Here | Bytes::Barred)),
                    "sent: {key:?} is {bytes:?}"
                );
            }
            let due = asked.due.contains(&(item.clone(), file.blob_hash));
            let due = due && !asked.back.borrow().contains(&file.blob_hash);
            if due && ready(item.0) && reads(item.0) {
                let bytes = row.map(|row| row.bytes);
                let own = comes_back;
                let excused = asked.limited || asked.tight;
                let is_right = match bytes {
                    Some(Bytes::Here) => true,
                    Some(Bytes::Local) => !own || again,
                    _ => !own && excused,
                };
                seen[3] += usize::from(!own && !excused);
                assert!(is_right, "in the store: {key:?} is {bytes:?}, own {own}");
            }
            // An own message that comes back brings its file along. If that is
            // here for any use, it is not wanted: see above.
            if comes_back && ready(item.0) && reads(item.0) {
                let bytes = row.map(|row| row.bytes);
                let lost = on_disk(file.blob_hash).lost;
                let moved = asked.moved.contains(&file.blob_hash);
                let copied = copied || bytes == Some(Bytes::Gone) && (lost || moved);
                let local = again && bytes == Some(Bytes::Local);
                assert!(
                    copied
                        || local
                        || unproven
                        || matches!(bytes, Some(Bytes::Here | Bytes::Wanted)),
                    "came back: {key:?} is {bytes:?}, lost {lost}"
                );
                seen[1] += usize::from(bytes == Some(Bytes::Here));
                seen[2] += usize::from(bytes == Some(Bytes::Wanted));
            }
            if let Some(Click { folder, .. }) = wanted.get(&key) {
                let excused = asked.limited || asked.tight;
                let given_up = excused && folder.is_none();
                assert!(row.is_some() || given_up, "forgot {key:?}");
                seen[4] += usize::from(folder.is_none() && !excused);
            }
        }
    }
    asked
        .back
        .borrow_mut()
        .extend(held.iter().map(|&(hash, _)| hash));
    seen
}

/// HEGEL_SEED=752830177700 LALIA_BATCH=18. The other device has the
/// message but never asked for its bytes. A short-lived draft must not
/// cost the only copy while the original message is still on its way back.
#[test]
fn the_last_copy_waits_for_its_message_across_a_restart() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let mut t = Trace::default();
            let mut totals = Seen::default();
            h.features.keeps = Pick(0);
            h.restore(restore::Step::Copy(0), &mut t, &mut totals).await;
            h.connect().await;
            h.post_file(0, Channel, &mut totals).await;
            h.drain(0).await;
            h.disconnect(&mut t).await;
            h.files_rest().await;
            let rows = h.peers[0].node.file_table().unwrap();
            let [row] = &rows[..] else { panic!("{rows:?}") };
            assert_eq!(row.bytes, Bytes::Here);
            assert!(row.stored && row.lies.is_none());
            let key = &row.key;
            let file = &row.file;
            let only = [(file.hash, file.size)];
            let other = &h.peers[1];
            assert!(other.node.files_in_store().await.unwrap().is_empty());
            assert!(
                h.features
                    .shown_files(other)
                    .keys()
                    .any(|item| self::key(item, 0) == *key)
            );
            h.restore(restore::Step::PutBack(0), &mut t, &mut totals)
                .await;
            let n = &h.peers[0].node;
            assert!(n.file_table().unwrap().is_empty());
            assert_eq!(n.files_in_store().await.unwrap(), only);

            let path = dir.path().join(&file.name);
            std::fs::write(&path, h.features.ways.borrow().content_of(file.hash)).unwrap();
            n.set_files_stay(false);
            let number = n.next_draft_file().await.unwrap();
            let added = n.add_draft_file(number, key.chat, key.feature, path.clone(), false);
            assert_eq!(added.await.unwrap().unwrap().0.hash, file.hash);
            std::fs::remove_file(path).unwrap();
            n.remove_draft_file(number).await.unwrap();
            h.files_rest().await;
            assert!(n.file_table().unwrap().is_empty());
            assert_eq!(n.files_in_store().await.unwrap(), only);

            h.restart(0, &mut t).await;
            h.files_rest().await;
            let n = &h.peers[0].node;
            let left = n.files_in_store().await.unwrap();
            let other = h.peers[1].node.files_in_store().await.unwrap();
            assert!(other.is_empty());
            assert_eq!(left, only, "lost the only copy before reconnecting");
            h.connect().await;
            h.drain(0).await;
            h.files_rest().await;
            let rows = h.peers[0].node.file_table().unwrap();
            let back = rows.iter().find(|r| r.key == *key).unwrap();
            assert_eq!(back.file.hash, file.hash);
            assert_eq!(back.bytes, Bytes::Here);
            assert!(back.stored);
            h.disconnect(&mut t).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// HEGEL_SEED=838443315495 LALIA_BATCH=0. The person saved a file of their
/// own message, then deleted the message, and the bytes went. An older table
/// names the file again until the deletion is back. The saved copy is enough.
#[test]
fn a_deleted_own_file_returns_as_the_saved_copy() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let mut t = Trace::default();
            let mut totals = Seen::default();
            h.features.keeps = Pick(0);
            h.connect().await;
            h.post_file(0, Channel, &mut totals).await;
            h.drain(0).await;
            let target = h.newest_post(0, Channel, |_| true).unwrap();
            let key = h.peers[0].node.file_table().unwrap()[0].key.clone();
            let folder = h.folder(h.peers[0].seed).to_str().unwrap().to_owned();
            h.want_file(0, key.clone(), Some(folder)).await;
            h.files_rest().await;
            saved_original(&h.peers[0]);
            h.check(false);
            h.restore(restore::Step::Copy(0), &mut t, &mut totals).await;

            let event = h.next_event();
            let id = (Channel.a(), h.peers[0].message(event));
            let delete = features::delete(id, target);
            let ask = features::Ask::Again(&delete, false);
            let sent = h.send(0, Channel, Some(event), ask, &mut totals).await;
            assert!(sent.is_some());
            h.drain(0).await;
            h.files_rest().await;
            let n = &h.peers[0].node;
            assert!(n.file_table().unwrap().is_empty());
            assert!(n.files_in_store().await.unwrap().is_empty());

            h.disconnect(&mut t).await;
            h.restore(restore::Step::PutBack(0), &mut t, &mut totals)
                .await;
            h.files_rest().await;
            let rows = h.peers[0].node.files(&[Channel.a()]);
            let [(row, FileState::Saved(_))] = &rows[..] else {
                panic!("{rows:?}");
            };
            assert_eq!((&row.key, row.bytes), (&key, Bytes::Gone));
            saved_original(&h.peers[0]);
            h.check(false);

            // The same content is sent again. An older table that comes back
            // while it is here must not lose it, and nothing excuses that.
            h.post_file(0, Channel, &mut totals).await;
            h.files_rest().await;
            h.restore(restore::Step::Copy(0), &mut t, &mut totals).await;
            h.restore(restore::Step::PutBack(0), &mut t, &mut totals)
                .await;
            h.files_rest().await;
            h.check(false);

            h.connect().await;
            h.drain(0).await;
            h.files_rest().await;
            let rows = h.peers[0].node.file_table().unwrap();
            let [row] = &rows[..] else { panic!("{rows:?}") };
            assert_ne!(row.key, key);
            assert_eq!(row.bytes, Bytes::Here);
            h.check(false);
            h.disconnect(&mut t).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// A short history in which a device goes back to an older table, and what it
/// had sent since then came to nobody. Its files are strays, and they go once
/// all has caught up. In the long histories chance alone seldom brings that.
pub(super) fn strays_on_purpose(tc: &hegel::TestCase, t: &mut Trace, totals: &mut Seen) {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let i = below(2);
    let sure = evidence::history() == 0;
    // Every post draws whether it has files, except in the first history.
    let mut post = || Change::Post(i, CHANNELS[below(2)]);
    let mut changes = vec![Change::Link, post(), Change::Drain];
    // The older table must not know the file yet.
    if let Change::Post(i, r) = changes[1]
        && sure
    {
        changes[1] = Change::Text(i, r);
    }
    let copy = [restore::Step::Apart, restore::Step::Copy(i)];
    changes.extend(copy.map(Change::Restore));
    changes.extend(std::iter::repeat_with(&mut post).take(6));
    changes.push(Change::Restore(restore::Step::PutBack(i)));
    changes.extend([Change::Link, Change::Drain]);
    let (first, plan) = (below(2), live::draw(tc));
    eprintln!("peer-strays first={first} {changes:?}");
    eprintln!("peer-live {plan:?}");
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut history = History::new(dir.path(), [3_600_000; 2], false).await;
        history.features.draw(tc);
        history.only_files = sure;
        history.run(&changes, &plan, first, t, totals).await;
        let went = history.features.seen.of(STRAY_GONE);
        assert!(!sure || went > 0, "no stray came and went");
        totals.add(&history.features.seen);
    });
}

/// Clicks between the other steps, and devices that ask for everything.
pub(super) fn draw(changes: &mut Vec<Change>, from: usize, devices: usize, tc: &hegel::TestCase) {
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(12)) {
        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(from)
                .max_value(changes.len()),
        );
        let device = || tc.draw(gs::integers::<usize>().max_value(devices - 1));
        let i = device();
        let change = match tc.draw(gs::integers::<u8>().max_value(12)) {
            12 => Change::OwnFile(i, Pick(tc.draw(gs::integers()))),
            0 => Change::TakeFiles(i, device()),
            1 => Change::FileFault(i, tc.draw(gs::booleans()), Pick(tc.draw(gs::integers()))),
            2 => Change::LoseFiles(i),
            3 => Change::UnreadFile(i),
            4 => Change::FileLimit(i, tc.draw(gs::booleans())),
            5 => {
                let little = tc.draw(gs::integers::<usize>().max_value(LITTLE_ROOM.len()));
                Change::FreeRoom(i, little, Pick(tc.draw(gs::integers())))
            }
            6..=8 => Change::Play(i, Pick(tc.draw(gs::integers()))),
            _ => Change::File(i, Pick(tc.draw(gs::integers()))),
        };
        changes.insert(at, change);
    }
    // What still waits then meets a disk that fails. Often something does,
    // because this device is not linked when the person clicks.
    let i = tc.draw(gs::integers::<usize>().max_value(devices - 1));
    // A click that finds too little room.
    if tc.draw(gs::integers::<u8>().max_value(2)) == 0 {
        let i = tc.draw(gs::integers::<usize>().max_value(devices - 1));
        let little = tc.draw(gs::integers::<usize>().max_value(LITTLE_ROOM.len() - 1));
        let pick = Pick(tc.draw(gs::integers()));
        changes.push(Change::FreeRoom(i, little, pick));
    }
    if tc.draw(gs::integers::<u8>().max_value(2)) == 0 {
        changes.push(Change::Restart(i));
        let click = || Change::File(i, Pick(tc.draw(gs::integers())));
        changes.extend([click(), click(), click(), click()]);
    }
    let notes = tc.draw(gs::booleans());
    let pick = Pick(tc.draw(gs::integers()));
    changes.extend([Change::FileFault(i, notes, pick), Change::UnreadFile(i)]);
}

fn hash(name: &str) -> iroh_blobs::Hash {
    iroh_blobs::Hash::new(content(name))
}

/// The bytes of one file, if this connection gives them.
async fn take(conn: &iroh::endpoint::Connection, name: &str) -> Option<Vec<u8>> {
    let bytes = get_blob(conn.clone(), hash(name)).bytes().await.ok()?;
    Some(bytes.to_vec())
}

/// Ask for a file in the list, naming only the list.
async fn take_child(conn: &iroh::endpoint::Connection, child: u64) -> Option<Vec<u8>> {
    let request = GetRequest::builder()
        .child(child, ChunkRanges::all())
        .build(hash("list.bin"));
    let start = fsm::start(conn.clone(), request, RequestCounters::default());
    let ConnectedNext::StartChild(at) = start.next().await.ok()?.next().await.ok()? else {
        panic!("asked for a child");
    };
    let at = at.next(hash(FILES[usize::try_from(child).unwrap()]));
    Some(at.concatenate_into_vec().await.ok()?.1)
}

async fn take_many(conn: &iroh::endpoint::Connection, name: &str) -> Option<Vec<u8>> {
    let request = GetManyRequest::new(vec![hash(name)], ChunkRangesSeq::all());
    let start = fsm::start_get_many(conn.clone(), request, RequestCounters::default());
    let at = start.await.ok()?.ok()?.next(hash(name));
    Some(at.concatenate_into_vec().await.ok()?.1)
}

impl History {
    /// A plain post with a file that no other chat has.
    pub(super) async fn post_file(&mut self, i: usize, r: Room, totals: &mut Seen) {
        self.post_named(i, r, &own_file(r.a()), totals).await;
    }

    async fn post_named(&mut self, i: usize, r: Room, name: &str, totals: &mut Seen) {
        let event = self.next_event();
        let id = (r.a(), self.peers[i].message(event));
        let post = features::post(id, "a file".to_owned());
        let post = features::with_file(post, name);
        let sent = self.send(
            i,
            r,
            Some(event),
            features::Ask::Again(&post, false),
            totals,
        );
        assert!(sent.await.is_some());
    }

    fn folder(&self, seed: u8) -> PathBuf {
        let folder = self.dir.join(format!("downloads {seed}"));
        if !folder.exists() {
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join(TAKEN.0), TAKEN.1).unwrap();
        }
        folder
    }

    pub(super) fn may_read(&self, i: usize, chat: AudienceId) -> bool {
        let p = &self.peers[i];
        ROOMS
            .into_iter()
            .any(|r| r.a() == chat && p.model.reads(r, p.seed))
    }

    pub(super) fn lose_files(&mut self, i: usize) {
        if let Some(p) = self.peers.get(i) {
            self.features.files.entry(p.seed).or_default().lose = true;
        }
    }

    /// One of the files that stay where they are is put aside, and maybe
    /// another one is there now. Or it comes back.
    pub(super) fn own_file(&mut self, i: usize, mut pick: Pick) {
        let Some(p) = self.peers.get(i) else { return };
        let Some(folder) = own_folder(p) else { return };
        let act = pick.next(3);
        let Some(path) = pick.of(&originals(&folder)) else {
            return;
        };
        if aside(&path).exists() {
            self.features.ways.get_mut().swaps.remove(&path);
            return std::fs::rename(aside(&path), &path).unwrap();
        }
        let original = std::fs::read(&path).unwrap();
        let hash = BlobHash::from_bytes(*iroh_blobs::Hash::new(&original).as_bytes());
        let asked = self.features.files.entry(p.seed).or_default();
        asked.moved.insert(hash);
        std::fs::rename(&path, aside(&path)).unwrap();
        let size = original.len().try_into().unwrap();
        self.features.films.moved(p.seed, (hash, size));
        self.features.seen.count(MOVED);
        match act {
            0 => {}
            1 => std::fs::write(&path, "another one").unwrap(),
            // The same size and time. Only the proof finds it out.
            _ => {
                let old = std::fs::metadata(aside(&path)).unwrap();
                let replacement = vec![0xee; original.len()];
                std::fs::write(&path, &replacement).unwrap();
                let file = std::fs::File::options().write(true).open(&path).unwrap();
                let time = old.modified().unwrap();
                file.set_modified(time).unwrap();
                if original.len() == replacement.len()
                    && original != replacement
                    && file.metadata().unwrap().modified().unwrap() == time
                {
                    self.features.ways.get_mut().swaps.insert(path, None);
                }
            }
        }
    }

    /// Everything is where it was, and each device finds that out.
    async fn own_files_back(&mut self) {
        self.files_rest().await;
        for p in &self.peers {
            let Some(folder) = own_folder(p) else {
                continue;
            };
            for path in originals(&folder) {
                if aside(&path).exists() {
                    std::fs::rename(aside(&path), path).unwrap();
                }
            }
            // What was only chosen lies there too, until the next clearing.
            p.act("commit", || p.node.clear_check_values()).await;
            p.node.look_at_files().await.unwrap();
            rows_judged(p).await;
        }
        self.features.ways.get_mut().swaps.clear();
        for asked in self.features.files.values_mut() {
            asked.moved.clear();
        }
    }

    /// The disk refuses the next file, and the person wants one that is not
    /// here.
    pub(super) async fn fail_file(&mut self, i: usize, notes: bool, pick: Pick) -> Option<FileKey> {
        let p = self.peers.get(i)?;
        p.node.set_store_fault(if notes {
            StoreFault::FailNextFileNotes(NO_ROOM.into())
        } else {
            StoreFault::FailNextFile(NO_ROOM.into())
        });
        self.want_missing(i, pick).await
    }

    /// The Link ends while the dial for a file still waits for an answer. The
    /// next Link brings the file.
    async fn silent_dial(&mut self, i: usize, pick: Pick, t: &mut Trace) {
        self.files_rest().await;
        let route = self.peers[i].route.clone();
        route.silent.send_replace(true);
        self.want_missing(i, pick).await;
        let mut silent = route.silent.subscribe();
        let dialled = silent.wait_for(|silent| !silent);
        worker::waits("a dial for the file", dialled).await.unwrap();
        self.disconnect(t).await;
        self.check_fetches().await;
        self.connect().await;
        self.rest().await;
        self.features.seen.count("silent dial for a file");
    }

    /// The store or the database refuses a file that a linked device gives.
    /// No clock moves here, so it has to wait. Only a step that was under way
    /// may take it once more. That is a fault, OPEN in `doc/design/roadmap.md`.
    async fn refused_file(&mut self, i: usize, mut pick: Pick) {
        self.files_rest().await;
        // A second failed read would leave the giver waiting for its timer
        // before the receiving disk could refuse the file.
        let givers = if i == 0 { 1..self.peers.len() } else { 0..1 };
        for j in givers {
            self.peers[j].node.clear_file_read_fault();
        }
        self.peers[i].node.missed_file_refusal();
        self.peers[i].node.file_proofs();
        let key = match pick.next(3) {
            0 => {
                let p = &self.peers[i];
                p.node.fail_next_file_write(NO_ROOM.into());
                self.want_missing(i, pick).await
            }
            n => self.fail_file(i, n == 1, pick).await,
        };
        let key = key.expect("a file that somebody gives");
        let p = &self.peers[i];
        let mut changed = p.node.watch_files();
        let fault = FileState::StoreFault(NO_ROOM.into());
        let now = || {
            let rows = p.node.files(&ROOMS.map(Room::a));
            rows.into_iter().find(|(row, _)| row.key == key)
        };
        // If the word was over before this looks, it shows in the bytes.
        while now().is_none_or(|(row, state)| row.bytes == Bytes::Wanted && state != fault) {
            let missing = || format!("not refused: {:?}", now());
            worker::waits_or("the refusal of a file", missing, changed.changed())
                .await
                .unwrap();
        }
        self.files_rest().await;
        let (now, due) = (now(), self.peers[i].node.files_due());
        let waits = now.as_ref().is_some_and(|(_, state)| *state == fault) && due.is_some();
        // A reload already under way can find the whole file in the store
        // after the note for this chat failed. Stored and Local together
        // mean another chat reached the end, and this one did not.
        let came = now.as_ref().is_some_and(|(row, _)| {
            row.bytes == Bytes::Here || row.bytes == Bytes::Local && row.stored && !row.given
        });
        let missed = self.peers[i].node.missed_file_refusal();
        let proofs = self.peers[i].node.file_proofs();
        assert!(
            waits || came && missed,
            "a refused file did not wait: {now:?}, due {due:?}, went on after {proofs:?}"
        );
        let which = match (waits, missed) {
            (true, false) => REFUSED_AT_REST,
            (true, true) => "refused file waits, a step under way",
            (false, _) => "refused file taken once more",
        };
        eprintln!("peer-files {which}");
        self.features.seen.count(which);
    }

    async fn want_missing(&mut self, i: usize, mut pick: Pick) -> Option<FileKey> {
        let (offered, others) = self.missing_files(i);
        let key = pick.of(if offered.is_empty() {
            &others
        } else {
            &offered
        })?;
        self.want_file(i, key.clone(), None).await;
        Some(key)
    }

    /// What this device could want and has no row for: first what a linked
    /// device can give, then the rest.
    fn missing_files(&self, i: usize) -> (Vec<FileKey>, Vec<FileKey>) {
        let p = &self.peers[i];
        let here = p.node.file_table().unwrap();
        let mut offered = BTreeSet::new();
        for (j, q) in self.peers.iter().enumerate() {
            // Each device is linked with the first one only.
            if (i == 0) != (j == 0) && p.handle(id(q.seed)).is_some() {
                let rows = q.node.file_table().unwrap().into_iter();
                let rows = rows.filter(|r| r.bytes == Bytes::Here && self.may_read(j, r.key.chat));
                offered.extend(rows.map(|r| (r.key.chat, r.file.hash)));
            }
        }
        let mut missing = (Vec::new(), Vec::new());
        for (item, files) in self.features.shown_files(p) {
            if !self.may_read(i, item.0) {
                continue;
            }
            for (part, file) in files.iter().enumerate() {
                let hash = file.blob_hash;
                // Everybody has an empty file: it needs no fetch and no room.
                if file.size == 0 || here.iter().any(|row| row.file.hash == hash) {
                    continue;
                }
                let list = if offered.contains(&(item.0, hash)) {
                    &mut missing.0
                } else {
                    &mut missing.1
                };
                list.push(key(&item, part));
            }
        }
        missing
    }

    /// A small limit holds some of the files, but not all.
    pub(super) async fn limit_files(&mut self, i: usize, small: bool) {
        if let Some(p) = self.peers.get(i) {
            let limit = small.then_some(SMALL_LIMIT);
            p.act("commit", || p.node.set_file_limit(limit)).await;
            self.features.files.entry(p.seed).or_default().limited |= small;
        }
    }

    /// The disk has no room for the larger files, and the person wants one that
    /// is not here. Or it has enough for all.
    pub(super) async fn free_room(&mut self, i: usize, little: usize, pick: Pick) {
        let Some(p) = self.peers.get(i) else { return };
        let room = LITTLE_ROOM.get(little).copied();
        p.node.set_free_room(room).await.unwrap();
        if room.is_some() {
            self.features.files.entry(p.seed).or_default().tight = true;
            self.want_missing(i, pick).await;
        }
    }

    /// The first file was here. It must go for the second, while the
    /// message that names it stays. Count only what settle_files sees.
    pub(super) async fn give_up_file(&mut self) {
        self.connect().await;
        let mut seen = Seen::default();
        for name in ["long.bin", "note.txt"] {
            self.post_named(1, Channel, name, &mut seen).await;
        }
        self.drain(0).await;
        assert!(self.make_room(Pick(0)).await);
        let mut trace = Trace::default();
        self.settle_files(&mut trace).await;
        self.check(true);
        self.disconnect(&mut trace).await;
        for p in &self.peers {
            live::close(p).await;
        }
    }

    /// The disk is full, and somebody wants a file that is smaller than one that
    /// can go for it. True if anybody could do that. Who waits for something
    /// else would be told of the room and not of that.
    async fn make_room(&mut self, mut pick: Pick) -> bool {
        let mut can = Vec::new();
        for (i, p) in self.peers.iter().enumerate() {
            let rows = p.node.file_table().unwrap();
            if rows.iter().any(|row| row.bytes == Bytes::Wanted) {
                continue;
            }
            let named = self.features.shown_files(p);
            let size = |key: &FileKey| {
                let item = Key(key.chat, key.feature, key.item.clone());
                named[&item][key.part as usize].size
            };
            let offered = self.missing_files(i).0;
            let large = offered.iter().max_by_key(|key| size(key));
            let small = offered.iter().min_by_key(|key| size(key));
            if let (Some(large), Some(small)) = (large, small)
                && size(small) < size(large)
            {
                can.push((i, large.clone(), small.clone()));
            }
        }
        let Some((i, large, small)) = pick.of(&can) else {
            return false;
        };
        self.want_file(i, large, None).await;
        self.settle_device(i).await;
        // Another device can take it from here before it goes.
        self.check_ways();
        let readable = |p: &Peer| -> BTreeSet<_> {
            let rows = p.node.file_table().unwrap().into_iter();
            let rows = rows.filter(|row| row.bytes.may_be_read());
            rows.map(|row| row.key).collect()
        };
        let p = &self.peers[i];
        let full = p.node.files_in_store().await.unwrap();
        p.node
            .set_disk_size(full.iter().map(|(_, size)| size).sum())
            .await
            .unwrap();
        p.act("commit", || p.node.set_file_limit(Some(LARGE_LIMIT)))
            .await;
        let (here, before) = (readable(p), p.node.made_room());
        self.features.files.entry(p.seed).or_default().tight = true;
        self.want_file(i, small.clone(), None).await;
        let p = &self.peers[i];
        rows_judged(p).await;
        let made = p.node.made_room() - before;
        assert!(
            made > 0,
            "nothing goes for {small:?}: {:?}, limit and own {:?}, stored {full:?}",
            p.node.files(&ROOMS.map(Room::a)),
            p.node.file_room().await.unwrap()
        );
        self.features.seen.many(MAKING_ROOM, made);
        self.settle_device(i).await;
        let now = readable(&self.peers[i]);
        assert!(now.contains(&small), "no room was made for {small:?}");
        assert!(!here.is_subset(&now), "nothing went for {small:?}");
        let p = &self.peers[i];
        p.node.set_free_room(None).await.unwrap();
        p.act("commit", || p.node.set_file_limit(None)).await;
        true
    }

    pub(super) fn unread_file(&mut self, i: usize) {
        if let Some(p) = self.peers.get(i) {
            p.node.fail_next_file_read();
            self.features.ways.get_mut().unread.insert(p.seed);
        }
    }

    /// What the store of this device has when an older table comes back.
    pub(super) async fn held_files(&self, i: usize) -> Held {
        let node = &self.peers[i].node;
        let stored = node.files_in_store().await.unwrap();
        let rows = node.file_table().unwrap();
        // A message can be sent and deleted in the same step. Whether the
        // store has let go of its file by now depends on the time.
        let mut ways = self.features.ways.borrow_mut();
        ways.note_unnamed(self.peers[i].seed, &rows);
        let used = rows.iter();
        let used = used.filter(|r| matches!(r.bytes, Bytes::Here | Bytes::Local) && r.stored);
        // The store calls an empty file complete on every device. So after the
        // return nothing says that this one had it.
        let used = used.filter(|r| r.file.size > 0);
        let used: BTreeMap<_, _> = used.map(|r| (r.file.hash, r.file.size)).collect();
        let stored = stored.into_iter().chain(used.clone()).collect();
        let used = used.into_keys().collect();
        Held { stored, used }
    }

    /// The older table is back, and the device has looked into its store.
    /// What it knew is no news to it: others get no row for that by themselves.
    pub(super) async fn keep_files(&mut self, i: usize, held: &Held, known: &BTreeSet<BlobHash>) {
        self.peers[i].node.files_ready().await.unwrap();
        let used: BTreeSet<_> = held.used.difference(known).copied().collect();
        let mut due = BTreeSet::new();
        for p in &self.peers {
            for (item, files) in self.features.shown_files(p) {
                let files = files.iter().map(|file| file.blob_hash);
                let files = files.filter(|hash| used.contains(hash));
                due.extend(files.map(|hash| (item.clone(), hash)));
            }
        }
        let asked = self.features.files.entry(self.peers[i].seed).or_default();
        // The store has an empty file at any time, so it says nothing about one
        // of others (`files.md` 6). The person clicks again.
        let empty = BlobHash::from_bytes(*iroh_blobs::Hash::EMPTY.as_bytes());
        due.retain(|(item, hash)| *hash != empty || asked.sent_later.contains(item));
        asked.due = due;
        asked.back.take();
        // What a row still had here just before, the older table did not let
        // go. So an earlier return excuses no loss of it any more.
        asked.let_go.retain(|hash| !held.used.contains(hash));
        let stored = held.stored.keys().copied();
        let stored: BTreeSet<_> = stored.filter(|hash| !known.contains(hash)).collect();
        asked.unused.extend(stored.difference(&held.used));
        asked.kept.extend(stored);
        self.keep_due();
    }

    /// Whoever joins, or goes back to an older table, can lack an item. A
    /// device that catches up with it does not hear of the item in time.
    pub(super) fn keep_due(&mut self) {
        let shown = self.peers.iter().map(|p| self.features.shown_files(p));
        let shown: Vec<_> = shown.collect();
        for (i, p) in self.peers.iter().enumerate() {
            let Some(asked) = self.features.files.get_mut(&p.seed) else {
                continue;
            };
            asked.due.retain(|(item, _)| {
                let mut others = (shown.iter().enumerate()).filter(|&(j, _)| j != i);
                shown[i].contains_key(item) || others.all(|(_, shown)| shown.contains_key(item))
            });
        }
    }

    /// A content that a row has named again comes and goes like any other.
    /// So no other item has a claim to it any more either.
    pub(super) fn named_again(&mut self) {
        for p in &self.peers {
            let Some(asked) = self.features.files.get_mut(&p.seed) else {
                continue;
            };
            let rows = p.node.file_table().unwrap();
            for row in rows {
                let before = asked.due.len();
                asked.due.retain(|(_, hash)| *hash != row.file.hash);
                if asked.due.len() < before {
                    let item = Key(row.key.chat, row.key.feature, row.key.item);
                    let own = usize::from(asked.sent_later.contains(&item));
                    self.features.seen.count(FOUND[own]);
                }
            }
        }
    }

    /// Every way of the bytes to each device, as the devices are linked.
    pub(super) fn check_ways(&self) {
        let leaves = self.peers.iter().skip(1).map(|p| p.seed);
        let up = leaves.filter(|&d| self.peers[0].handle(id(d)).is_some());
        self.check_ways_with(up.collect());
    }

    /// Check before a table, file store or right goes away too: the hub
    /// can have received and given the same bytes since the last check.
    /// `up` counts only links still live. `linked` remembers earlier ones.
    pub(super) fn check_ways_with(&self, up: BTreeSet<u8>) {
        let mut ways = self.features.ways.borrow_mut();
        let Some((first, leaves)) = self.peers.split_first() else {
            return;
        };
        ways.linked.extend(&up);
        let linked: Vec<_> = ways.linked.iter().copied().collect();
        let rows = |p: &Peer| p.node.file_table().unwrap();
        for p in &self.peers {
            ways.has_it_again(p.seed, &rows(p));
        }
        ways.check(first.seed, &linked, &rows(first));
        for p in leaves {
            let hub = [first.seed];
            let neighbours = if linked.contains(&p.seed) {
                &hub[..]
            } else {
                &[]
            };
            ways.check(p.seed, neighbours, &rows(p));
        }
        ways.linked = up;
        ways.could = std::mem::take(&mut ways.can);
    }

    pub(super) async fn click_file(&mut self, i: usize, mut pick: Pick) {
        if i >= self.peers.len() {
            first::note(format_args!("skipped: no peer {i}"));
            return;
        }
        let mut named = self.features.shown_files(&self.peers[i]);
        named.retain(|item, _| self.may_read(i, item.0));
        let all: Vec<_> = named
            .iter()
            .flat_map(|(item, files)| (0..files.len()).map(|part| key(item, part)))
            .collect();
        let act = pick.next(4);
        let Some(key) = pick.of(&all) else {
            first::note(format_args!("skipped: no file"));
            return;
        };
        first::target(i, format_args!("file {key:?} action={act}"));
        if act == 3 {
            return self.cancel_file(i, key).await;
        }
        let folder = self.folder(self.peers[i].seed);
        let folder = folder.into_os_string().into_string().unwrap();
        let folder = (act != 0).then_some(folder);
        self.want_file(i, key, folder).await;
    }

    pub(super) async fn want_file(&mut self, i: usize, key: FileKey, folder: Option<String>) {
        let p = &self.peers[i];
        let item = Key(key.chat, key.feature, key.item.clone());
        let before = self.features.shown_files(p);
        let to = folder.clone().map(|folder| lalia_node::SaveTo {
            folder,
            is_own: is_own(p.seed),
        });
        let want = || p.node.want_file(key.clone(), to.clone());
        let answer = p.act("commit", want).await;
        if answer == Answer::NotFound {
            // Somebody deleted it just now.
            let named = self.features.shown_files(&self.peers[i]);
            assert!(!named.contains_key(&Key(key.chat, key.feature, key.item)));
            return;
        }
        let named = self.features.shown_files(p);
        let file = [&named, &before]
            .into_iter()
            .find_map(|view| view.get(&item)?.get(key.part as usize))
            .expect("a successful click names a file");
        let hash = file.blob_hash;
        self.features.ways.get_mut().had(p.node.device_id(), hash);
        let asked = self.features.files.entry(p.seed).or_default();
        let again = asked.cancelled.remove(&key);
        asked.want(key, (hash, file.size), folder, again);
    }

    pub(super) async fn cancel_file(&mut self, i: usize, key: FileKey) {
        let p = &self.peers[i];
        let here = || {
            let mut rows = p.node.file_table().unwrap().into_iter();
            rows.any(|row| row.key == key && row.bytes.may_be_read())
        };
        let was_here = here();
        p.act("commit", || p.node.cancel_file(key.clone())).await;
        // Bytes that are here stay, and a film plays on.
        if !was_here || !here() {
            self.features.films.cancelled(p.seed, &key);
        }
        let asked = self.features.files.entry(p.seed).or_default();
        if was_here {
            // Cancel stops a save, but the click still explains the bytes.
            if let Some(click) = asked.wanted.get_mut().get_mut(&key) {
                click.folder = None;
            }
        } else {
            asked.wanted.get_mut().remove(&key);
            asked.cancelled.insert(key);
        }
        // It can have been saved before the click.
        for row in p.node.file_table().unwrap() {
            if let (Save::Done { folder, .. }, true) = (row.save, row.bytes != Bytes::Wanted) {
                asked.want(row.key, (row.file.hash, row.file.size), Some(folder), false);
            }
        }
    }

    /// `i` asks `j` for the bytes of every file there is. The answer: how
    /// often a read failed, and how often it then had to wait for the timer.
    pub(super) async fn take_files(&mut self, i: usize, j: usize) -> [usize; 2] {
        if i == j || i.max(j) >= self.peers.len() {
            return [0; 2];
        }
        let (from, to) = (&self.peers[i], &self.peers[j]);
        let linked = to.handle(id(from.seed)).is_some();
        if linked {
            to.node.files_linked(id(from.seed)).await.unwrap();
        }
        harness::introduce(&from.node, &to.node);
        let conn = from.node.endpoint().files(id(to.seed)).await.unwrap();
        self.check_ways();
        let fails = self.features.ways.borrow().unread.contains(&to.seed);
        let mut changed = to.node.watch_files();
        let (mut withheld, mut unnamed, mut unread, mut waits) = (0, 0, 0, 0);
        let own = ROOMS.map(|r| own_file(r.a()));
        for name in FILES.into_iter().chain(own.iter().map(String::as_str)) {
            let file = BlobHash::from_bytes(*hash(name).as_bytes());
            let uses = || {
                let mut rows = to.node.file_table().unwrap();
                rows.retain(|row| row.file.hash == file);
                rows.into_iter()
                    .map(|row| (row.key.chat, row.bytes))
                    .collect::<Vec<_>>()
            };
            // The giver may be fetching this file itself. An answer counts
            // only if its table said the same before and after it. So each
            // further question follows a change, and a file that is fetched,
            // lost and fetched again has only a few.
            let mut moved = 0;
            loop {
                let rows = uses();
                rows_judged(to).await;
                let shared = |chat: AudienceId| {
                    ROOMS.into_iter().any(|r| {
                        r.a() == chat && [from.seed, to.seed].iter().all(|&d| to.model.reads(r, d))
                    })
                };
                let has = |row: &(AudienceId, Bytes)| row.1 == Bytes::Here;
                let given = linked && rows.iter().any(|row| has(row) && shared(row.0));
                changed.borrow_and_update();
                let mut bytes = take(&conn, name).await;
                // One read failed. The file is offered again by itself.
                while given && fails && bytes.is_none() && uses() == rows {
                    unread += 1;
                    // Not the first doubt about this file: it waits for the timer.
                    if let Some(due) = to.node.files_due() {
                        waits += 1;
                        to.route.reach(due);
                    }
                    worker::waits("a file to be offered again", changed.changed())
                        .await
                        .unwrap();
                    changed.borrow_and_update();
                    bytes = take(&conn, name).await;
                }
                if uses() != rows {
                    moved += 1;
                    assert!(
                        moved < 8,
                        "STILL BUSY: {name}: the giver's table never rests"
                    );
                    continue;
                }
                assert_eq!(
                    bytes,
                    given.then(|| content(name)),
                    "{name} linked={linked}"
                );
                withheld += usize::from(linked && !given && rows.iter().any(has));
                let came = {
                    let ways = self.features.ways.borrow();
                    let mut rooms = ROOMS.into_iter().map(|r| r.a());
                    rooms.any(|chat| shared(chat) && ways.came(to.seed, chat, file))
                };
                unnamed += usize::from(linked && came && rows.is_empty());
                break;
            }
            self.features
                .seen
                .many("file while the giver's table moved", moved);
            assert_eq!(take_many(&conn, name).await, None);
        }
        for child in 0..2 {
            assert_eq!(take_child(&conn, child).await, None);
        }
        conn.close(0u32.into(), b"done");
        self.features.seen.many(WITHHELD, withheld);
        self.features.seen.many(UNNAMED, unnamed);
        self.features.seen.many(UNREAD, unread);
        self.features.seen.many(UNREAD_WAITS, waits);
        [unread, waits]
    }

    /// Every file that somebody in reach has must arrive and be saved. For
    /// the others the app says the true reason.
    pub(super) async fn settle_files(&mut self, t: &mut Trace) {
        self.check_fetches().await;
        self.own_files_back().await;
        for p in &self.peers {
            let rows = p.node.files(&ROOMS.map(Room::a));
            let seen = &self.features.seen;
            for (_, state) in &rows {
                seen.many(
                    NO_ROOM_SAID,
                    usize::from(matches!(state, FileState::NoRoom(_))),
                );
            }
            seen.many(MAKING_ROOM, p.node.made_room());
            if let Some(asked) = self.features.files.get(&p.seed) {
                let wanted = asked.wanted.borrow();
                let gone = wanted
                    .keys()
                    .filter(|&key| rows.iter().all(|(row, _)| row.key != *key));
                seen.many(GIVEN_UP, gone.count());
            }
            // From here on nothing is given up and everything fits.
            p.act("commit", || p.node.set_file_limit(None)).await;
            p.node.set_free_room(None).await.unwrap();
            p.node.files_ready().await.unwrap();
        }
        for i in 0..self.peers.len() {
            self.settle_device(i).await;
        }
        // Whatever the history did, one file comes only after a larger one has
        // gone for it, and one only after the disk refused it.
        if self.make_room(self.features.room).await {
            for i in 0..self.peers.len() {
                self.settle_device(i).await;
            }
        }
        let mut pick = self.features.refused;
        let mut can = (0..self.peers.len()).collect::<Vec<_>>();
        can.retain(|&i| !self.missing_files(i).0.is_empty());
        if let Some(i) = pick.of(&can) {
            if pick.next(3) == 0 {
                self.silent_dial(i, pick, t).await;
            } else {
                self.refused_file(i, pick).await;
            }
            // Others may have waited for the same file.
            for i in 0..self.peers.len() {
                self.settle_device(i).await;
            }
        }
        if self.broken_folders(self.features.room).await {
            self.features.seen.count(BROKEN_FOLDERS);
        }
        for leaf in 1..self.peers.len() {
            self.take_files(0, leaf).await;
            self.take_files(leaf, 0).await;
        }
        // The second doubt about one file waits for the timer.
        for first in [true, false] {
            self.unread_file(1);
            let [unread, waits] = self.take_files(0, 1).await;
            assert!(
                first || unread == 0 || waits > 0,
                "a second doubt was looked into at once"
            );
        }
        // The right comes back before the end, so it is counted on the way.
        let ways = self.features.ways.get_mut();
        for (cell, n) in [
            (BARRED, &mut ways.barred),
            (LAPSED, &mut ways.lapsed),
            (NO_WAY, &mut ways.no_way),
            (CHOSEN, &mut ways.only_chosen),
        ] {
            self.features.seen.many(cell, std::mem::take(n));
        }
    }

    /// Fetches, copies and what the stores give up come to an end by
    /// themselves, or a device would never sleep.
    pub(super) async fn files_rest(&self) -> Vec<(&Peer, u64)> {
        let all: Vec<_> = self.peers.iter().collect();
        self.files_rest_at(&all).await
    }

    /// No clock moves here. A refused save can stop both reading and
    /// sending. A scheduled look alone is no fault: looks_settle owns it.
    pub(super) async fn files_rest_at<'a>(&self, peers: &[&'a Peer]) -> Vec<(&'a Peer, u64)> {
        let news = Moves::saved(peers.iter().copied());
        for _ in 0..200 {
            let before = news.revisions();
            let followed: Vec<_> = peers.iter().map(|p| p.node.watch_followed()).collect();
            let rest = peers.iter().map(|&p| async move {
                let n = &p.node;
                let missing = || {
                    let waits = (n.files_move(), n.waits(), n.folders_due());
                    format!("{}; {waits:?}; {:?}", n.files_leave(), n.files(&ROOMS.map(Room::a)))
                };
                let what = format!("files and lists of {} to rest", p.seed);
                worker::waits_or(&what, missing, async {
                    n.files_rest().await.unwrap();
                    tokio::select! {
                        biased;
                        _ = stopped(p) => {}
                        result = async { n.lists_read().await?; n.lists_sent().await } => result.unwrap(),
                    }
                    n.lists_followed().await;
                    if let Some(at) = n.files_due().filter(|&at| at <= p.route.time()) {
                        past(n, at).await;
                    }
                    n.files_due().map(|at| (p, at))
                })
                .await
            });
            let done = n0_future::join_all(rest).await;
            // A later list or another device can start work here again.
            if before == news.revisions() && !followed.iter().any(|w| w.has_changed().unwrap()) {
                let parked: Vec<_> = done.into_iter().flatten().collect();
                assert!(parked.iter().all(|(p, at)| *at > p.route.time()));
                return parked;
            }
        }
        panic!("STILL BUSY: files and lists at {:?}", news.revisions())
    }

    /// Nothing but room on the disk is missing here, and nobody makes any.
    fn waits_for_room(&self, p: &Peer) -> bool {
        let asked = self.features.files.get(&p.seed);
        let failed = |state: &FileState| {
            matches!(
                state,
                // Saving at rest: the store refused something, and its timer
                // comes first.
                FileState::StoreFault(_)
                    | FileState::CannotSave(_)
                    | FileState::Unreadable
                    | FileState::Saving
            )
        };
        let files = p.node.files(&ROOMS.map(Room::a));
        asked.is_some_and(|asked| asked.tight) && !files.iter().any(|(_, state)| failed(state))
    }

    /// A file without room on the disk may wait for ever.
    pub(super) fn folder_due(&self, p: &Peer) -> Option<u64> {
        p.node.files_due().filter(|_| {
            self.waits_for_room(p) && !p.node.stalled_work().contains_key(&WorkItem::Files)
        })
    }

    /// Two copies go to folders that cannot be made. Folders that the person
    /// chose wait for a click. Of the others, one can be made after a while.
    /// That does not end the wait for the other, and no commit does.
    async fn broken_folders(&mut self, mut pick: Pick) -> bool {
        let mut can = Vec::new();
        for (i, p) in self.peers.iter().enumerate() {
            let named = self.features.shown_files(p);
            let mut rows = p.node.file_table().unwrap();
            rows.retain(|r| {
                let item = Key(r.key.chat, r.key.feature, r.key.item.clone());
                let here = matches!(r.bytes, Bytes::Here | Bytes::Local);
                here && r.save == Save::No && named.contains_key(&item)
            });
            if let [one, two, ..] = &rows[..] {
                can.push((i, [one.key.clone(), two.key.clone()]));
            }
        }
        let Some((i, keys)) = pick.of(&can) else {
            return false;
        };
        let seed = self.peers[i].seed;
        let folders = [0, 1].map(|n| self.dir.join(format!("broken {seed} {n}")));
        for (key, folder) in keys.iter().zip(&folders) {
            std::fs::write(folder, "a file").unwrap();
            let folder = folder.to_str().unwrap().to_owned();
            self.want_file(i, key.clone(), Some(folder)).await;
        }
        let (node, route) = (self.peers[i].node.clone(), self.peers[i].route.clone());
        let state = |key: &FileKey| {
            let rows = node.files(&ROOMS.map(Room::a));
            let mut rows = rows.into_iter().filter(|(row, _)| row.key == *key);
            rows.next().unwrap().1
        };
        let fails = |key| matches!(state(key), FileState::CannotSave(_));
        let saved = |key| matches!(state(key), FileState::Saved(_));
        self.files_rest().await;
        if !is_own(seed) {
            // Chosen by the person: no fault, no timer, and never made anew.
            let waits = |key| matches!(state(key), FileState::NotThere(_));
            for (key, folder) in keys.iter().zip(&folders) {
                assert!(waits(key), "a copy in no folder");
                std::fs::remove_file(folder).unwrap();
                std::fs::create_dir(folder).unwrap();
            }
            let p = &self.peers[i];
            p.act("commit", || p.node.rebuild(keys[0].chat)).await;
            while self.work(i).await {}
            self.quiet().await;
            self.files_rest().await;
            assert!(keys.iter().all(waits), "nobody clicked");
            assert_eq!(node.files_due(), None, "it waits for a click");
            for key in keys.clone() {
                self.want_file(i, key, None).await;
            }
            self.files_rest().await;
            assert!(keys.iter().all(saved));
            return true;
        }
        assert!(keys.iter().all(fails), "a copy in no folder");
        let mut due = route.now() + 1000;
        assert_eq!(node.files_due(), Some(due), "the first wait");
        // The database works all the time.
        let p = &self.peers[i];
        let before = p.commits();
        p.act("commit", || p.node.rebuild(keys[0].chat)).await;
        while self.work(i).await {}
        assert!(self.peers[i].commits() > before);
        self.quiet().await;
        self.files_rest().await;
        assert_eq!(node.files_due(), Some(due), "a commit moved the wait");
        route.advance(due);
        past(&node, due).await;
        self.files_rest().await;
        due += 2000;
        assert_eq!(node.files_due(), Some(due), "both failed again");
        std::fs::remove_file(&folders[0]).unwrap();
        route.advance(due);
        past(&node, due).await;
        self.files_rest().await;
        assert!(saved(&keys[0]) && fails(&keys[1]));
        due += 4000;
        assert_eq!(node.files_due(), Some(due), "one that ended well moved it");
        std::fs::remove_file(&folders[1]).unwrap();
        route.advance(due);
        past(&node, due).await;
        self.files_rest().await;
        assert!(keys.iter().all(saved));
        assert_eq!(node.files_due(), None, "nothing waits any more");
        true
    }

    /// They rest, and none waits to be tried again. Only a file without room
    /// on the disk may wait for ever.
    pub(super) async fn files_done(&self) {
        let peers: Vec<_> = self.peers.iter().collect();
        self.files_done_at(&peers, 3).await;
    }

    pub(super) async fn files_done_at(&self, peers: &[&Peer], limit: usize) {
        for tried in 0.. {
            let mut parked = self.files_rest_at(peers).await;
            parked.retain(|(p, _)| self.folder_due(p).is_none());
            if parked.is_empty() {
                return;
            }
            for (p, due) in parked {
                if p.node.files_due() != Some(due) {
                    continue;
                }
                let files = || p.node.files(&ROOMS.map(Room::a));
                assert!(tried < limit, "peer {}: {:?}", p.seed, files());
                p.route.reach(due);
                past(&p.node, due).await;
            }
        }
    }

    /// A fetch ends with its Link. What counts as here when room is made for a
    /// file is really here.
    pub(super) async fn check_fetches(&self) {
        for p in &self.peers {
            let what = format!("the end of the fetches of {} with their Link", p.seed);
            worker::waits(&what, p.node.fetches_ended()).await.unwrap();
            for (file, counted, has) in p.node.files_counted().await.unwrap() {
                assert!(
                    counted <= has,
                    "peer {}: {counted} bytes of {file:?} count as here, the store has {has}",
                    p.seed
                );
            }
        }
    }

    pub(super) async fn settle_device(&mut self, i: usize) {
        let of = |i: usize, bytes: Bytes| -> BTreeSet<_> {
            let rows = self.peers[i].node.file_table().unwrap().into_iter();
            rows.filter(|row| row.bytes == bytes)
                .map(|row| (row.key.chat, row.file.hash))
                .collect()
        };
        // Each device is linked with the first one only. So the first one can
        // get what the others have now, and they get what it has then: bytes
        // that came to it through another chat are not offered in this one.
        let (mut refused, mut elsewhere) = (0, 0);
        let p = &self.peers[i];
        let givers = if i == 0 { 1..self.peers.len() } else { 0..1 };
        let offered: Vec<_> = givers.map(|j| (j, of(j, Bytes::Here))).collect();
        let mut here = of(i, Bytes::Wanted);
        here.retain(|file| {
            offered.iter().any(|(j, has)| {
                has.contains(file) && [i, *j].iter().all(|&d| self.may_read(d, file.0))
            })
        });
        let neighbours: Vec<_> = match i {
            0 => (1..self.peers.len()).collect(),
            _ => vec![0],
        };
        let settled = |rows: &[(FileRow, FileState)]| {
            rows.iter().all(|(row, state)| {
                let file = (row.key.chat, row.file.hash);
                let disk = self
                    .features
                    .ways
                    .borrow()
                    .on_disk(p.node.device_id(), file.1);
                let asked = self.features.files.get(&p.seed);
                if row.bytes == Bytes::Wanted
                    && asked.is_some_and(|asked| asked.only_played(&row.key, &disk))
                    && !self.features.films.is_open(p.seed, row)
                {
                    // Its wish ends in a moment.
                    return false;
                }
                if row.bytes == Bytes::Wanted && !here.contains(&file) {
                    // The bytes can also come through another chat.
                    let asked = self.may_read(i, file.0)
                        && neighbours.iter().any(|&j| self.may_read(j, file.0));
                    let mut readers = DEVICES.into_iter().filter(|&d| {
                        d != p.seed
                            && ROOMS
                                .iter()
                                .any(|&r| r.a() == file.0 && p.model.reads(r, d))
                    });
                    let all = readers.all(|d| p.handle(id(d)).is_some());
                    let reason = if self.may_read(i, file.0) && all {
                        FileState::NobodyLeft
                    } else if asked {
                        FileState::NobodyHasIt
                    } else {
                        FileState::NobodyOnline
                    };
                    return *state == reason;
                }
                match &row.save {
                    Save::No | Save::Asked { .. } if row.bytes == Bytes::Barred => {
                        *state == FileState::NoAccess
                    }
                    Save::No if row.bytes == Bytes::Gone => *state == FileState::Moved,
                    Save::No
                        if row.bytes == Bytes::Here
                            && row.lies.is_some()
                            && !row.stored
                            && !row.given =>
                    {
                        *state == FileState::OnlyHere
                    }
                    Save::No => *state == FileState::Here,
                    Save::Asked { .. } | Save::Done { .. } => {
                        matches!(state, FileState::Saved(_))
                    }
                }
            })
        };
        let mut changed = p.node.watch_files();
        let mut tries = 0;
        loop {
            rows_judged(p).await;
            changed.borrow_and_update();
            let rows = p.node.files(&ROOMS.map(Room::a));
            if settled(&rows) {
                break;
            }
            // Until the next attempt every file that has not arrived says
            // what the disk said, and then again whom it waits for.
            let mut wanted = rows.iter().filter(|(row, _)| row.bytes == Bytes::Wanted);
            let fault = FileState::StoreFault(NO_ROOM.into());
            if wanted.clone().any(|(_, state)| *state == fault) {
                assert!(wanted.all(|(_, state)| *state == fault), "{rows:?}");
                refused += 1;
            }
            // Room is made by the next run of the store, in real time. No timer
            // helps there.
            let makes_room = rows.iter().any(|(_, s)| *s == FileState::MakingRoom);
            if makes_room {
                worker::waits("a run of the store of files", p.node.stored_files())
                    .await
                    .unwrap();
                tries += 1;
            }
            // Also of those that doubt a file which they should give.
            for (j, q) in self.peers.iter().enumerate() {
                if let Some(due) = q.node.files_due().filter(|_| j != i || !makes_room) {
                    q.route.reach(due);
                    tries += 1;
                }
            }
            // A person must not wait for a file that is tried without end.
            assert!(
                tries < 100,
                "STILL BUSY: peer {} never settles: {rows:?}, offered {offered:?}",
                p.seed
            );
            let missing = || {
                let waits = rows.iter().filter(|(row, _)| row.bytes == Bytes::Wanted);
                let readers: BTreeMap<_, Vec<_>> = waits
                    .map(|(row, _)| {
                        let of = ROOMS.into_iter().filter(|r| r.a() == row.key.chat);
                        let of: Vec<_> = of.collect();
                        let reads = |&d: &u8| of.iter().any(|&r| p.model.reads(r, d));
                        (row.key.chat, DEVICES.into_iter().filter(reads).collect())
                    })
                    .collect();
                let others = DEVICES.into_iter().filter(|&d| d != p.seed);
                let linked: Vec<_> = others.filter(|&d| p.handle(id(d)).is_some()).collect();
                format!(
                    "readers {readers:?}, linked {linked:?}, offered {offered:?}, it stays with {rows:?}"
                )
            };
            let what = format!("the files of {}", p.seed);
            worker::waits_or(&what, missing, changed.changed())
                .await
                .unwrap();
        }
        let rows = p.node.file_table().unwrap();
        if let Some(stored) = p.node.stored_files().await.unwrap() {
            let of = |which: fn(Bytes) -> bool| -> BTreeSet<_> {
                let rows = rows.iter().filter(|r| r.file.size > 0 && which(r.bytes));
                rows.map(|r| r.file.hash).collect()
            };
            let mut needed = of(|b| matches!(b, Bytes::Draft | Bytes::Here | Bytes::Local));
            let lies = rows.iter().filter(|r| !r.stored && r.lies.is_some());
            for row in lies {
                needed.remove(&row.file.hash);
            }
            assert!(needed.is_subset(&stored), "lost: {needed:?} of {stored:?}");
            let mut useful = of(|b| b != Bytes::Gone);
            // They go once every chat has caught up. A lost key prevents that,
            // and so does what this version does not show.
            let asked = self.features.files.get(&p.seed);
            let strays = asked.into_iter().flat_map(|asked| &asked.kept);
            // The store always has the content of an empty file.
            let empty = BlobHash::from_bytes(*blake3::hash(b"").as_bytes());
            let strays = strays.filter(|&s| *s != empty && !useful.contains(s));
            let strays: BTreeSet<_> = strays.copied().collect();
            let reads = (SCOPES.into_iter()).filter(|&r| p.model.reads(r, p.seed));
            let hides = self.features.hides(p, &reads.map(Room::a).collect());
            // In this star the two members always meet. If the roster
            // names a sibling, only a sibling can supply our member's
            // list and compare Personal. Any one on a Link suffices.
            let head = &p.model.head;
            let owner = |d| head.kind(d).member();
            let absent = owner(p.seed).is_some_and(|member| {
                let sibling = |d| d != p.seed && head.active(d) && owner(d) == Some(member);
                DEVICES.into_iter().any(sibling)
                    && !neighbours.iter().any(|&j| sibling(self.peers[j].seed))
            });
            let unreadable = ROOMS.into_iter().any(|r| self.unreadable(p.seed, r));
            let waits = absent || hides.is_some() || unreadable;
            if waits {
                if let Some(why) = hides.filter(|_| !strays.is_disjoint(&stored)) {
                    eprintln!("peer-files {why}: {strays:?}");
                    self.features.seen.count(why);
                }
                useful.extend(&strays);
            }
            if !stored.is_subset(&useful) {
                let mut partials = self.played_files(i);
                for (hash, _) in p.node.files_in_store().await.unwrap() {
                    partials.remove(&hash);
                }
                useful.extend(partials);
            }
            assert!(
                stored.is_subset(&useful),
                "nobody needs {stored:?}: {rows:?}"
            );
            if !waits && !strays.is_empty() {
                eprintln!("peer-files {STRAY_GONE}");
                self.features.seen.count(STRAY_GONE);
            }
        }
        elsewhere += rows.iter().filter(|r| r.bytes == Bytes::Local).count();
        let mut saved = BTreeSet::new();
        for (row, state) in p.node.files(&ROOMS.map(Room::a)) {
            if let FileState::Saved(path) = state {
                let bytes = std::fs::read(&path).unwrap();
                assert_eq!(bytes, self.features.ways.borrow().content_of(row.file.hash));
                assert!(saved.insert(path), "two files in one place");
            }
        }
        let folder = self.folder(p.seed);
        let taken = std::fs::read_to_string(folder.join(TAKEN.0)).unwrap();
        assert_eq!(taken, TAKEN.1, "changed a file of the person");
        let mut names = BTreeSet::new();
        for entry in std::fs::read_dir(folder).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(!name.ends_with(".part"), "left {name}");
            names.insert(name);
        }
        let marked = names.remove(".lalia-own");
        let has_saved = names.len() > 1;
        assert!(marked || !(is_own(p.seed) && has_saved), "{names:?}");
        assert!(!marked || is_own(p.seed), "a folder of the person");
        self.features.seen.many(REFUSED, refused);
        self.features.seen.many(ELSEWHERE, elsewhere);
    }
}

/// HEGEL_SEED=864828400829 LALIA_BATCH=12. A fetch stops at the first
/// refused commit. Only a durable file whose way was noted can finish
/// without asking its giver again.
#[test]
fn a_refused_fetch_waits_after_one_try() {
    evidence::fixed(|| {
        worker::run(async {
            for note in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
                h.connect().await;
                h.post_file(1, Channel, &mut Seen::default()).await;
                h.drain(0).await;
                let rows = h.peers[1].node.file_table().unwrap();
                let [source] = &rows[..] else {
                    panic!("{rows:?}");
                };
                assert!(source.stored && source.file.size > 0);
                let node = h.peers[0].node.clone();
                let mut requests = node.file_requests();
                let before = node.files_refused();
                node.set_store_fault(if note {
                    StoreFault::FailNextFileNotes(NO_ROOM.into())
                } else {
                    StoreFault::FailNextFile(NO_ROOM.into())
                });
                h.want_file(0, source.key.clone(), None).await;
                let route = &h.peers[0].route;
                let due = route.now() + 1000;
                let parked = h.files_rest().await;
                let seed = h.peers[0].seed;
                let only = matches!(&parked[..], [(p, at)] if p.seed == seed && *at == due);
                assert!(only, "lost the refused file retry");
                assert_eq!(route.now(), due - 1000);
                assert_eq!(node.files_refused() - before, 1, "progress note: {note}");
                assert_eq!(node.files_due(), Some(due));
                assert_eq!(node.store_due(), Some(due));
                let rows = node.files(&[Channel.a()]);
                assert_eq!(rows[0].1, FileState::StoreFault(NO_ROOM.into()));
                assert_eq!(rows[0].0.bytes, Bytes::Wanted);
                assert!(requests.borrow_and_update().is_some());
                route.advance(due - 1);
                h.files_rest().await;
                assert_eq!(node.files_due(), Some(due));
                assert!(!requests.has_changed().unwrap());
                route.advance(due);
                past(&node, due).await;
                h.files_rest().await;
                assert_eq!(node.files_due(), None);
                assert_eq!(node.file_table().unwrap()[0].bytes, Bytes::Here);
                assert_eq!(requests.has_changed().unwrap(), note);
                h.disconnect(&mut Trace::default()).await;
                for p in &h.peers {
                    live::close(p).await;
                }
            }
        });
    });
}

/// Only the sender ever saw the post. Its sibling stays offline.
#[test]
fn a_stray_waits_for_a_sibling_of_its_own_member() {
    evidence::fixed(|| {
        worker::run(async {
            for (i, sibling) in [(0, 4), (1, 5)] {
                let dir = tempfile::tempdir().unwrap();
                let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
                let (mut t, mut totals) = (Trace::default(), Seen::default());
                h.roster(i, sibling).await;
                h.restore(restore::Step::Copy(i), &mut t, &mut totals).await;
                h.post_file(i, Channel, &mut totals).await;
                let only = h.peers[i].node.files_in_store().await.unwrap();
                assert_eq!(only.len(), 1);
                h.restore(restore::Step::PutBack(i), &mut t, &mut totals)
                    .await;
                assert!(h.peers[i].node.file_table().unwrap().is_empty());
                h.connect().await;
                h.drain(0).await;
                h.settle_device(i).await;
                assert_eq!(h.peers[i].node.files_in_store().await.unwrap(), only);
                assert_eq!(h.features.seen.of(STRAY_GONE), 0);

                if i == 0 {
                    h.add_peer(0, 3_600_000).await; // A sibling, though 4 stays away.
                } else {
                    h.roster(i, 4).await;
                    h.roster(i, 5).await; // Only the other member has a sibling.
                }
                h.drain(0).await;
                h.settle_device(i).await;
                assert!(h.peers[i].node.files_in_store().await.unwrap().is_empty());
                assert_eq!(h.features.seen.of(STRAY_GONE), 1);
                h.disconnect(&mut t).await;
                for p in &h.peers {
                    live::close(p).await;
                }
            }
        });
    });
}

/// HEGEL_SEED=604452180049 LALIA_BATCH=2. Between two ordinary checks
/// the hub receives a file, gives it to the other leaf and loses its table.
#[test]
fn the_hub_can_give_a_file_before_its_table_is_replaced() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let (mut t, mut totals) = (Trace::default(), Seen::default());
            h.add_peer(0, 3_600_000).await;
            h.connect().await;
            h.drain(0).await;
            h.restore(restore::Step::Copy(0), &mut t, &mut totals).await;
            h.post_file(1, Bridged, &mut totals).await;
            h.drain(0).await;
            let rows = h.peers[1].node.file_table().unwrap();
            let [source] = &rows[..] else {
                panic!("{rows:?}");
            };
            assert_eq!(source.key.chat, Bridged.a());
            assert!(source.file.size > 0 && source.stored);
            for i in [0, 2] {
                assert!(h.peers[i].node.file_table().unwrap().is_empty());
                h.want_file(i, source.key.clone(), None).await;
                h.files_rest().await;
                let rows = h.peers[i].node.file_table().unwrap();
                let [got] = &rows[..] else {
                    panic!("{rows:?}");
                };
                assert_eq!(got.key, source.key);
                assert_eq!(got.file.hash, source.file.hash);
                assert!(got.stored && got.bytes == Bytes::Here);
            }
            h.disconnect(&mut t).await;
            h.restore(restore::Step::PutBack(0), &mut t, &mut totals)
                .await;
            assert!(h.peers[0].node.file_table().unwrap().is_empty());
            h.check_ways();
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// HEGEL_SEED=781637269114 LALIA_BATCH=1. Cancel leaves a complete
/// file alone, but removes the request if its bytes were already lost.
#[test]
fn cancel_before_and_after_losing_a_sent_file() {
    evidence::fixed(|| {
        worker::run(async {
            for cancel_first in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
                let mut t = Trace::default();
                h.roster(0, 5).await; // One other reader stays offline.
                h.connect().await;
                h.post_file(1, Channel, &mut Seen::default()).await;
                h.drain(0).await;
                h.play_film(1, Pick(1)).await;
                let rows = h.peers[1].node.file_table().unwrap();
                let [row] = &rows[..] else {
                    panic!("{rows:?}");
                };
                let key = &row.key;
                assert!(h.features.films.is_open(2, row));
                if cancel_first {
                    h.cancel_file(1, key.clone()).await;
                }
                assert_eq!(h.peers[1].node.file_table().unwrap()[0].bytes, Bytes::Here);
                h.lose_files(1);
                h.disconnect(&mut t).await;
                h.restart(1, &mut t).await;
                h.connect().await;
                h.drain(0).await;
                h.settle_device(1).await;
                let rows = h.peers[1].node.files(&[Channel.a()]);
                let [(row, state)] = &rows[..] else {
                    panic!("{rows:?}");
                };
                assert_eq!(&row.key, key);
                assert_eq!(row.bytes, Bytes::Wanted);
                assert_eq!(*state, FileState::NobodyHasIt);
                if !cancel_first {
                    h.cancel_file(1, key.clone()).await;
                    h.settle_device(1).await;
                    assert!(h.peers[1].node.file_table().unwrap().is_empty());
                    assert!(h.peers[1].node.files(&[Channel.a()]).is_empty());
                }
                h.check(false);
                h.disconnect(&mut t).await;
                for p in &h.peers {
                    live::close(p).await;
                }
            }
        });
    });
}

/// Give each holder the same message attachment in its own place. Replace
/// it without changing its length or modification time, then ask for it.
async fn changed_originals(h: &mut History, holders: usize) {
    h.features.keeps = Pick(6);
    h.connect().await;
    for i in 0..holders {
        h.post_file(i, Channel, &mut Seen::default()).await;
    }
    h.drain(0).await;
    let mut keys = Vec::new();
    for i in 0..holders {
        let rows = h.peers[i].node.file_table().unwrap();
        let [row] = &rows[..] else {
            panic!("{rows:?}");
        };
        assert_eq!(row.lies, Some(PathState::There));
        assert!(!row.stored);
        keys.push(row.key.clone());
        h.own_file(i, Pick(2));
        let folder = own_folder(&h.peers[i]).unwrap();
        let path = original(&folder, row.file.hash, &row.file.name);
        let old = std::fs::metadata(aside(&path)).unwrap();
        let new = std::fs::metadata(&path).unwrap();
        assert_eq!(old.len(), new.len());
        assert_eq!(old.modified().unwrap(), new.modified().unwrap());
        assert_ne!(std::fs::read(path).unwrap(), content(&row.file.name));
    }
    for (i, key) in keys.into_iter().enumerate() {
        let other = 1 - i;
        let folder = h.folder(h.peers[other].seed);
        h.want_file(other, key, Some(folder.to_str().unwrap().to_owned()))
            .await;
    }
}

fn saved_original(p: &Peer) {
    let rows = p.node.file_table().unwrap();
    let mut copies = rows.iter().filter_map(|row| match &row.save {
        Save::Done { folder, name } => Some(PathBuf::from(folder).join(name)),
        Save::No | Save::Asked { .. } => None,
    });
    let path = copies.next().unwrap_or_else(|| panic!("{rows:?}"));
    assert!(copies.next().is_none());
    assert_eq!(
        std::fs::read(path).unwrap(),
        content(&own_file(Channel.a()))
    );
}

#[test]
fn a_failed_proof_holds_until_the_original_is_back() {
    evidence::fixed(|| {
        worker::run(async {
            for how in ["rename", "copy", "another path"] {
                let dir = tempfile::tempdir().unwrap();
                let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
                changed_originals(&mut h, 1).await;
                h.drain(0).await;
                let node = &h.peers[0].node;
                let state = || node.file_table().unwrap()[0].lies;
                assert_eq!(state(), Some(PathState::Changed));
                node.look_at_files().await.unwrap();
                assert_eq!(state(), Some(PathState::Changed), "offered bad bytes again");
                let folder = own_folder(&h.peers[0]).unwrap();
                let [path]: [PathBuf; 1] = originals(&folder).try_into().unwrap();
                let original = aside(&path);
                match how {
                    "rename" => std::fs::rename(original, path).unwrap(),
                    "copy" => {
                        let time = std::fs::metadata(&original).unwrap().modified().unwrap();
                        std::fs::copy(original, &path).unwrap();
                        let file = std::fs::File::options().write(true).open(&path).unwrap();
                        file.set_modified(time).unwrap();
                    }
                    _ => {
                        let left = node.leave_files(vec![original]).await.unwrap();
                        assert!(left.files[0].is_some());
                    }
                }
                node.look_at_files().await.unwrap();
                assert_eq!(state(), Some(PathState::There), "{how}");
                h.drain(0).await;
                saved_original(&h.peers[1]);
                h.disconnect(&mut Trace::default()).await;
                for p in &h.peers {
                    live::close(p).await;
                }
            }
        });
    });
}

/// HEGEL_SEED=517252733137 LALIA_BATCH=8. Each device wants what
/// it no longer has. Neither can answer yes until a good copy appears.
#[test]
fn two_changed_originals_rest_and_a_third_copy_answers_both() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            changed_originals(&mut h, 2).await;
            // Catch the first renewed offer even if the devices never rest.
            let node = h.peers[0].node.clone();
            let offered_again = async move {
                let mut changed = node.watch_files();
                let mut failed = false;
                loop {
                    changed.borrow_and_update();
                    let state = node.file_table().unwrap()[0].lies;
                    if failed && state == Some(PathState::There) {
                        break;
                    }
                    failed |= state == Some(PathState::Changed);
                    changed.changed().await.unwrap();
                }
            };
            tokio::select! {
                () = h.drain(0) => {}
                () = offered_again => panic!("offered the unchanged bad original again"),
            }
            for p in &h.peers {
                let rows = p.node.file_table().unwrap();
                assert!(rows.iter().any(|r| matches!(r.save, Save::Asked { .. })));
                for row in rows {
                    assert_eq!(row.lies, Some(PathState::Changed));
                    assert!(!row.stored);
                }
                assert_eq!(p.node.files_due(), None);
            }
            h.add_peer(0, 3_600_000).await;
            h.post_file(2, Channel, &mut Seen::default()).await;
            h.drain(0).await;
            for p in &h.peers[..2] {
                saved_original(p);
            }
            h.disconnect(&mut Trace::default()).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// The files of a device are lost, and with them the check values of a film
/// that lies in its own place. It counts as there until a look, also when an
/// older table comes back, and cannot be given any more
/// (HEGEL_SEED=467601075664, LALIA_BATCH=10).
#[test]
fn a_look_after_the_check_values_are_lost() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let (mut t, mut totals) = (Trace::default(), Seen::default());
            h.connect().await;
            h.drain(0).await;
            // Its files stay where they are.
            h.features.keeps = Pick(1 << h.peers[0].seed);
            let event = h.next_event();
            let post = features::post((Channel.a(), h.peers[0].message(event)), "a film".into());
            let post = features::with_file(post, "long.bin");
            let ask = Ask::Again(&post, false);
            let sent = h.send(0, Channel, Some(event), ask, &mut totals).await;
            assert!(sent.is_some());
            h.drain(0).await;
            let row = |h: &History| {
                let rows = h.peers[0].node.file_table().unwrap();
                let row = rows.into_iter().find(|row| row.file.name == "long.bin");
                row.map(|row| (row.bytes, row.lies))
            };
            let there = Some((Bytes::Here, Some(PathState::There)));
            h.lose_files(0);
            h.disconnect(&mut t).await;
            // The first start since the film was sent. A copy starts it again.
            h.restart(0, &mut t).await;
            h.restore(restore::Step::Copy(0), &mut t, &mut totals).await;
            h.restore(restore::Step::PutBack(0), &mut t, &mut totals)
                .await;
            assert_eq!(row(&h), there);
            h.check(false);
            h.peers[0].node.look_at_files().await.unwrap();
            assert_eq!(row(&h), Some((Bytes::Gone, Some(PathState::Changed))));
            h.check(false);
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}
