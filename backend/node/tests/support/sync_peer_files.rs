//! Files of the shown items: clicks on them, the bytes over the product's
//! own second connection, and what a device gives to whom.
use super::features::{FILES, Key, Pick, content, own_file};
use super::*;
use iroh_blobs::get::fsm::{self, ConnectedNext, RequestCounters};
use iroh_blobs::get::request::get_blob;
use iroh_blobs::protocol::{ChunkRanges, ChunkRangesSeq, GetManyRequest, GetRequest};
use lalia_core::{Asked as Answer, Bytes, FileKey, FileRow, Save, StoreFault};
use lalia_node::link_io::Transport;
use lalia_node::sync::files::FileState;
use lalia_proto::chat::AttachmentRef;
use lalia_proto::ids::BlobHash;
use lalia_proto::sync_gate::FeatureLabel;
use std::path::PathBuf;
use std::time::Duration;

type Named = BTreeMap<Key, Vec<AttachmentRef>>;

/// Only a broken build takes this long.
const LIMIT: Duration = Duration::from_secs(60);
/// Some of the small files (`features::FILES`), but not all.
const SMALL_LIMIT: u64 = 70;
/// More than all files.
const LARGE_LIMIT: u64 = 1_000_000;
/// Free beyond the reserve: just less than nothing, just enough for the
/// smallest, and for all but the large file.
const LITTLE_ROOM: [i64; 3] = [-1, 10, 49_950];
const NO_ROOM: &str = "no room for this file";
/// The person already has a file with this name.
const TAKEN: (&str, &str) = ("note.txt", "not from Lalia");

/// The disk refused the file, and the row said why.
const REFUSED: &str = "refused file";
/// A device could not read it just once when another one asked.
const UNREAD: &str = "unread file";
/// The same again. Then it waits before it looks.
const UNREAD_WAITS: &str = "unread file waits";
/// A small limit or a full disk had driven it out at the end.
const GIVEN_UP: &str = "file given up";
const MAKING_ROOM: &str = "making room";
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
pub const JUDGED: [&str; 6] = [
    "file found by a later start",
    "own file back and here",
    "own file back and wanted",
    "stored file without an excuse",
    "click without an excuse",
    "row of a file that only the store had",
];
pub const CASES: [&str; 17] = [
    REFUSED,
    UNREAD,
    UNREAD_WAITS,
    GIVEN_UP,
    MAKING_ROOM,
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

/// What the person at one device has clicked on, and has sent.
#[derive(Clone, Default)]
pub struct Asked {
    /// With the folder, if the file must be saved.
    wanted: BTreeMap<FileKey, Option<String>>,
    /// What is here stays when nobody wants it any more.
    cancelled: BTreeSet<FileKey>,
    sent: BTreeSet<Key>,
    /// Sent before the store lost its files.
    sent_and_lost: BTreeSet<Key>,
    /// The files are gone when the app starts the next time.
    pub lose: bool,
    /// Contents that it had let go of when an older table came back, which can
    /// name them again.
    let_go: BTreeSet<BlobHash>,
    /// The store had these when an older table came back. An item that names
    /// one gets it without a click.
    kept: BTreeSet<BlobHash>,
    /// Those of them that no row used then.
    unused: BTreeSet<BlobHash>,
    /// Those of them that must be here as soon as an item names them again:
    /// the item is here or with every other device, so nothing says before it
    /// comes that no item is left.
    due: BTreeSet<BlobHash>,
    /// Contents that this device waited for, and how often it had been opened
    /// again by then. The app can end between the last byte and the note of it.
    /// Then the next start finds the file for every item that names it.
    waited: BTreeMap<BlobHash, usize>,
    /// Sent after the older table was copied.
    sent_later: BTreeSet<Key>,
    /// The disk had little room once.
    tight: bool,
    /// This device had a small limit once, so it can have given up what is
    /// neither its own nor to be saved.
    limited: bool,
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

    /// Only the entry that creates an item brings files along.
    pub fn sent(&mut self, item: Key, (_, id): (AudienceId, MessageRef)) -> bool {
        let own = [id.device.as_bytes().as_slice(), id.event_id.as_bytes()].concat();
        item.2 == own && self.sent.insert(item)
    }

    /// Delete the store of a closed device, if that was drawn.
    pub fn lose(&mut self, db: &std::path::Path) -> bool {
        let mut dir = db.as_os_str().to_owned();
        dir.push("-files");
        let lost = std::mem::take(&mut self.lose) && std::path::Path::new(&dir).exists();
        if lost {
            std::fs::remove_dir_all(dir).unwrap();
            self.lost();
        }
        lost
    }

    /// What this device let go of does not come back with an older table.
    pub fn keep_let_go(&mut self, before: Self) {
        self.let_go.extend(before.let_go);
        self.sent_later.extend(before.sent_later);
        self.sent_later.extend(before.sent);
        self.waited.extend(before.waited);
        self.limited |= before.limited;
        self.tight |= before.tight;
    }

    /// Whether the bytes can have come before this opening without a note.
    fn found(&self, hash: BlobHash, opened: usize) -> bool {
        let waited = self.waited.get(&hash);
        waited.is_some_and(|&before| before < opened)
    }

    /// What was sent need not be here any more.
    pub fn lost(&mut self) {
        self.sent_and_lost.append(&mut self.sent);
        self.due.clear();
    }
}

/// What a device has when an older table comes back.
pub(super) struct Held {
    /// All that its store has. A file that was taken out of the message field
    /// can still be among them, for as long as the next collection takes.
    pub stored: BTreeMap<BlobHash, u64>,
    /// Those that a row uses. They stay.
    used: BTreeSet<BlobHash>,
}

/// Through which chats the bytes can have come to each device, by the drawn
/// steps: who sent a file where, and who was linked with whom after that. The
/// product's own word for it is checked against this.
#[derive(Default)]
pub struct Ways {
    known: BTreeSet<(u8, AudienceId, BlobHash)>,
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
    unread: BTreeSet<u8>,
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
}

impl Ways {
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

    /// `rows` of a device that was linked with these neighbours only since the
    /// last check, and what a start of it can have found in the store.
    fn check(
        &mut self,
        seed: u8,
        neighbours: &[u8],
        rows: &[FileRow],
        found: impl Fn(BlobHash) -> bool,
    ) {
        self.note_unnamed(seed, rows);
        self.coming.retain(|way, _| {
            let mut of = rows.iter().map(|r| (seed, r.key.chat, r.file.hash));
            way.0 != seed || of.any(|w| w == *way)
        });
        for row in rows {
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
                        known || !givers.is_empty(),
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
                    assert!(came || found(hash), "no other way led to {seed}: {row:?}");
                    self.no_way += usize::from(!came);
                }
                Bytes::Gone => assert!(matches!(row.save, Save::Done { .. }), "{row:?}"),
                Bytes::Local | Bytes::Draft => {}
            }
        }
    }
}

fn key(item: &Key, part: usize) -> FileKey {
    FileKey {
        chat: item.0,
        feature: item.1,
        item: item.2.clone(),
        part: part.try_into().unwrap(),
    }
}

/// Put the files of a message into the message field.
pub async fn choose(
    node: &Node,
    chat: AudienceId,
    feature: FeatureLabel,
    files: &[AttachmentRef],
) -> Vec<u32> {
    let mut numbers = Vec::new();
    if files.is_empty() {
        return numbers;
    }
    let dir = tempfile::tempdir().unwrap();
    for file in files {
        let path = dir.path().join(&file.name);
        std::fs::write(&path, content(&file.name)).unwrap();
        let room = node.free_room();
        let mut added = node
            .add_draft_file(chat, feature, path.clone(), false)
            .await;
        let fits = room.is_none_or(|room| i64::try_from(file.size).unwrap() <= room);
        assert_eq!(
            added.is_ok(),
            fits,
            "{} with {room:?}: {added:?}",
            file.name
        );
        if let Err(error) = &added {
            // Nothing was added, and the person frees some.
            assert!(error.to_string().contains("Not enough room"), "{error}");
            node.set_free_room(None);
            added = node.add_draft_file(chat, feature, path, false).await;
        }
        let (number, added) = added.unwrap().unwrap();
        let expected = (file.blob_hash, file.size, &file.name);
        assert_eq!((added.hash, added.size, &added.name), expected);
        numbers.push(number);
    }
    numbers
}

/// Which of these contents an older table knew in full. It is read before the
/// device opens it.
pub(super) fn known(db: &std::path::Path, held: &BTreeMap<BlobHash, u64>) -> BTreeSet<BlobHash> {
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
    asked: Option<&Asked>,
    opened: usize,
    named: &Named,
    ready: impl Fn(AudienceId) -> bool,
    reads: impl Fn(AudienceId) -> bool,
    before: &[FileRow],
    after: &[FileRow],
) -> [usize; 6] {
    let mut seen = [0; 6];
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
    let asked = asked.unwrap_or(&none);
    for row in before.iter().filter(|row| after.contains(row)) {
        assert_ne!(row.bytes, Bytes::Draft, "a draft outlived its message");
        let FileKey {
            chat,
            feature,
            item,
            part,
        } = &row.key;
        if !ready(*chat) {
            continue;
        }
        let item = Key(*chat, *feature, item.clone());
        let file = named.get(&item).and_then(|n| n.get(*part as usize));
        let file = file.unwrap_or_else(|| panic!("nothing names {row:?}"));
        assert_eq!(
            (row.file.hash, row.file.size, &row.file.name),
            (file.blob_hash, file.size, &file.name)
        );
        let clicked = asked.wanted.get(&row.key);
        let explained = clicked.is_some()
            || asked.cancelled.contains(&row.key)
            || asked.sent.contains(&item)
            || asked.sent_and_lost.contains(&item)
            || asked.sent_later.contains(&item);
        seen[5] += usize::from(!explained && asked.unused.contains(&file.blob_hash));
        if !explained && !asked.kept.contains(&file.blob_hash) {
            let found = asked.found(file.blob_hash, opened);
            assert!(
                found && row.bytes == Bytes::Local,
                "nobody asked for {row:?}"
            );
            seen[0] += 1;
        }
        let folder = match &row.save {
            Save::No => None,
            Save::Asked { folder, .. } | Save::Done { folder, .. } => Some(folder),
        };
        assert_eq!(folder, clicked.and_then(Option::as_ref), "{row:?}");
    }
    let row = |key: &FileKey| before.iter().chain(after).find(|row| row.key == *key);
    for (item, files) in named {
        for (part, file) in files.iter().enumerate() {
            let key = key(item, part);
            let row = row(&key);
            if asked.sent.contains(item) {
                let bytes = row.map(|row| row.bytes);
                let let_go = bytes == Some(Bytes::Wanted) && asked.let_go.contains(&file.blob_hash);
                assert!(
                    let_go || matches!(bytes, Some(Bytes::Here | Bytes::Barred)),
                    "sent: {key:?} is {bytes:?}"
                );
            }
            if asked.due.contains(&file.blob_hash) && ready(item.0) && reads(item.0) {
                let bytes = row.map(|row| row.bytes);
                let own = asked.sent_later.contains(item);
                let excused = asked.limited || asked.tight;
                let is_right = match bytes {
                    Some(Bytes::Here) => true,
                    Some(Bytes::Local) => !own,
                    _ => !own && excused,
                };
                seen[3] += usize::from(!own && !excused);
                assert!(is_right, "in the store: {key:?} is {bytes:?}, own {own}");
            }
            // An own message that comes back brings its file along. If that is
            // here for any use, it is not wanted: see above.
            if asked.sent_later.contains(item) && ready(item.0) && reads(item.0) {
                let bytes = row.map(|row| row.bytes);
                let stopped = bytes.is_none() && asked.cancelled.contains(&key);
                assert!(
                    stopped || matches!(bytes, Some(Bytes::Here | Bytes::Wanted)),
                    "came back: {key:?} is {bytes:?}"
                );
                seen[1] += usize::from(bytes == Some(Bytes::Here));
                seen[2] += usize::from(bytes == Some(Bytes::Wanted));
            }
            if let Some(folder) = asked.wanted.get(&key) {
                let excused = asked.limited || asked.tight;
                let given_up = excused && folder.is_none();
                assert!(row.is_some() || given_up, "forgot {key:?}");
                seen[4] += usize::from(folder.is_none() && !excused);
            }
        }
    }
    seen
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
        let change = match tc.draw(gs::integers::<u8>().max_value(8)) {
            0 => Change::TakeFiles(i, device()),
            1 => Change::FileFault(i, tc.draw(gs::booleans()), Pick(tc.draw(gs::integers()))),
            2 => Change::LoseFiles(i),
            3 => Change::UnreadFile(i),
            4 => Change::FileLimit(i, tc.draw(gs::booleans())),
            5 => {
                let little = tc.draw(gs::integers::<usize>().max_value(LITTLE_ROOM.len()));
                Change::FreeRoom(i, little, Pick(tc.draw(gs::integers())))
            }
            _ => Change::File(i, Pick(tc.draw(gs::integers()))),
        };
        changes.insert(at, change);
    }
    let i = tc.draw(gs::integers::<usize>().max_value(devices - 1));
    // A click that finds too little room.
    if tc.draw(gs::integers::<u8>().max_value(2)) == 0 {
        let i = tc.draw(gs::integers::<usize>().max_value(devices - 1));
        let little = tc.draw(gs::integers::<usize>().max_value(LITTLE_ROOM.len() - 1));
        let pick = Pick(tc.draw(gs::integers()));
        changes.push(Change::FreeRoom(i, little, pick));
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
    fn folder(&self, seed: u8) -> PathBuf {
        let folder = self.dir.join(format!("downloads {seed}"));
        if !folder.exists() {
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join(TAKEN.0), TAKEN.1).unwrap();
        }
        folder
    }

    fn may_read(&self, i: usize, chat: AudienceId) -> bool {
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

    /// The disk refuses the next file, and the person wants one that is not
    /// here.
    pub(super) async fn fail_file(&mut self, i: usize, notes: bool, pick: Pick) {
        let Some(p) = self.peers.get(i) else { return };
        p.node.set_store_fault(if notes {
            StoreFault::FailNextFileNotes(NO_ROOM.into())
        } else {
            StoreFault::FailNextFile(NO_ROOM.into())
        });
        self.want_missing(i, pick).await;
    }

    async fn want_missing(&mut self, i: usize, mut pick: Pick) {
        let (offered, others) = self.missing_files(i);
        if let Some(key) = pick.of(if offered.is_empty() {
            &others
        } else {
            &offered
        }) {
            self.want_file(i, key, None).await;
        }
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
                if here.iter().any(|row| row.file.hash == hash) {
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
            p.node.set_file_limit(limit).await.unwrap();
            self.features.files.entry(p.seed).or_default().limited |= small;
        }
    }

    /// The disk has no room for the larger files, and the person wants one that
    /// is not here. Or it has enough for all.
    pub(super) async fn free_room(&mut self, i: usize, little: usize, pick: Pick) {
        let Some(p) = self.peers.get(i) else { return };
        let room = LITTLE_ROOM.get(little).copied();
        p.node.set_free_room(room);
        if room.is_some() {
            self.features.files.entry(p.seed).or_default().tight = true;
            self.want_missing(i, pick).await;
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
        let readable = |p: &Peer| -> BTreeSet<_> {
            let rows = p.node.file_table().unwrap().into_iter();
            let rows = rows.filter(|row| row.bytes.may_be_read());
            rows.map(|row| row.key).collect()
        };
        let p = &self.peers[i];
        let full = p.node.files_in_store().await.unwrap();
        p.node
            .set_disk_size(full.iter().map(|(_, size)| size).sum());
        p.node.set_file_limit(Some(LARGE_LIMIT)).await.unwrap();
        let (here, before) = (readable(p), p.node.made_room());
        self.features.files.entry(p.seed).or_default().tight = true;
        self.want_file(i, small.clone(), None).await;
        let p = &self.peers[i];
        p.node.files_loaded().await.unwrap();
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
        p.node.set_free_room(None);
        p.node.set_file_limit(None).await.unwrap();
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
        let used = used.filter(|r| matches!(r.bytes, Bytes::Here | Bytes::Local));
        let used: BTreeMap<_, _> = used.map(|r| (r.file.hash, r.file.size)).collect();
        let stored = stored.into_iter().chain(used.clone()).collect();
        let used = used.into_keys().collect();
        Held { stored, used }
    }

    /// The older table is back, and the device has looked into its store.
    /// What it knew is no news to it: others get no row for that by themselves.
    pub(super) async fn keep_files(&mut self, i: usize, held: &Held, known: &BTreeSet<BlobHash>) {
        self.peers[i].node.files_ready().await.unwrap();
        let named = |p: &Peer| -> BTreeSet<_> {
            let named = self.features.shown_files(p).into_values().flatten();
            named.map(|file| file.blob_hash).collect()
        };
        let named_here = named(&self.peers[i]);
        let used: BTreeSet<_> = held.used.difference(known).copied().collect();
        let mut everywhere = used.clone();
        for (j, p) in self.peers.iter().enumerate() {
            if j != i {
                let named = named(p);
                everywhere.retain(|hash| named.contains(hash));
            }
        }
        let due = used.iter().copied();
        let due = due.filter(|hash| named_here.contains(hash) || everywhere.contains(hash));
        let due = due.collect();
        let asked = self.features.files.entry(self.peers[i].seed).or_default();
        asked.due = due;
        let stored = held.stored.keys().copied();
        let stored: BTreeSet<_> = stored.filter(|hash| !known.contains(hash)).collect();
        asked.unused.extend(stored.difference(&held.used));
        asked.kept.extend(stored);
    }

    /// A content that a row has named again comes and goes like any other.
    pub(super) fn named_again(&mut self) {
        for p in &self.peers {
            let Some(asked) = self.features.files.get_mut(&p.seed) else {
                continue;
            };
            let rows = p.node.file_table().unwrap();
            for row in rows.iter().filter(|row| row.bytes == Bytes::Wanted) {
                asked.waited.entry(row.file.hash).or_insert(p.opened);
            }
            for row in rows {
                if asked.due.remove(&row.file.hash) {
                    let item = Key(row.key.chat, row.key.feature, row.key.item);
                    let own = usize::from(asked.sent_later.contains(&item));
                    self.features.seen.count(FOUND[own]);
                }
            }
        }
    }

    /// Every way of the bytes to each device, as the devices are linked.
    pub(super) fn check_ways(&self) {
        let mut ways = self.features.ways.borrow_mut();
        let Some((first, leaves)) = self.peers.split_first() else {
            return;
        };
        let up = leaves.iter().map(|p| p.seed);
        let up: BTreeSet<_> = up.filter(|&d| first.handle(id(d)).is_some()).collect();
        ways.linked.extend(&up);
        let linked: Vec<_> = ways.linked.iter().copied().collect();
        let files = &self.features.files;
        let found = |p: &Peer| {
            let (asked, opened) = (files.get(&p.seed), p.opened);
            move |hash| asked.is_some_and(|asked| asked.found(hash, opened))
        };
        let rows = |p: &Peer| p.node.file_table().unwrap();
        ways.check(first.seed, &linked, &rows(first), found(first));
        for p in leaves {
            let hub = [first.seed];
            let neighbours = if linked.contains(&p.seed) {
                &hub[..]
            } else {
                &[]
            };
            ways.check(p.seed, neighbours, &rows(p), found(p));
        }
        ways.linked = up;
        ways.could = std::mem::take(&mut ways.can);
    }

    pub(super) async fn click_file(&mut self, i: usize, mut pick: Pick) {
        if i >= self.peers.len() {
            return;
        }
        let mut named = self.features.shown_files(&self.peers[i]);
        named.retain(|item, _| self.may_read(i, item.0));
        let all: Vec<_> = named
            .iter()
            .flat_map(|(item, files)| (0..files.len()).map(|part| key(item, part)))
            .collect();
        let act = pick.next(4);
        let Some(key) = pick.of(&all) else { return };
        let folder = self.folder(self.peers[i].seed);
        let folder = folder.into_os_string().into_string().unwrap();
        let p = &self.peers[i];
        let asked = self.features.files.entry(p.seed).or_default();
        if act == 3 {
            p.node.cancel_file(key.clone()).await.unwrap();
            asked.wanted.remove(&key);
            asked.cancelled.insert(key);
            // It can have been saved before the click.
            for row in p.node.file_table().unwrap() {
                if let (Save::Done { folder, .. }, true) = (row.save, row.bytes != Bytes::Wanted) {
                    let asked = self.features.files.entry(p.seed).or_default();
                    asked.wanted.entry(row.key).or_insert(Some(folder));
                }
            }
            return;
        }
        let folder = (act != 0).then_some(folder);
        self.want_file(i, key, folder).await;
    }

    async fn want_file(&mut self, i: usize, key: FileKey, folder: Option<String>) {
        let p = &self.peers[i];
        let to = folder.clone().map(|folder| lalia_node::SaveTo {
            folder,
            is_own: is_own(p.seed),
        });
        let answer = p.node.want_file(key.clone(), to).await.unwrap();
        if answer == Answer::NotFound {
            // Somebody deleted it just now.
            let named = self.features.shown_files(&self.peers[i]);
            assert!(!named.contains_key(&Key(key.chat, key.feature, key.item)));
            return;
        }
        let asked = self.features.files.entry(p.seed).or_default();
        let rows = p.node.file_table().unwrap();
        if let Some(row) = rows.iter().find(|row| row.key == key) {
            asked.waited.entry(row.file.hash).or_insert(p.opened);
        }
        let old = asked.wanted.entry(key).or_default();
        *old = folder.or(old.take());
    }

    /// `i` asks `j` for the bytes of every file there is.
    pub(super) async fn take_files(&mut self, i: usize, j: usize) {
        if i == j || i.max(j) >= self.peers.len() {
            return;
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
                to.node.files_loaded().await.unwrap();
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
                        to.route.advance(due);
                    }
                    let wait = tokio::time::timeout(LIMIT, changed.changed()).await;
                    wait.expect("offered again").unwrap();
                    changed.borrow_and_update();
                    bytes = take(&conn, name).await;
                }
                if uses() != rows {
                    moved += 1;
                    assert!(moved < 8, "{name}: the giver's table never rests");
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
    }

    /// Every file that somebody in reach has must arrive and be saved. For
    /// the others the app says the true reason.
    pub(super) async fn settle_files(&mut self) {
        self.check_fetches().await;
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
            let asked = self.features.files.get(&p.seed);
            let gone = asked.into_iter().flat_map(|asked| asked.wanted.keys());
            let gone = gone.filter(|&key| rows.iter().all(|(row, _)| row.key != *key));
            seen.many(GIVEN_UP, gone.count());
            // From here on nothing is given up and everything fits.
            p.node.set_file_limit(None).await.unwrap();
            p.node.set_free_room(None);
            p.node.files_ready().await.unwrap();
        }
        for i in 0..self.peers.len() {
            self.settle_device(i).await;
        }
        // Whatever the history did, one file comes only after the disk
        // refused it.
        let mut pick = self.features.refused;
        let mut can = (0..self.peers.len()).collect::<Vec<_>>();
        can.retain(|&i| !self.missing_files(i).0.is_empty());
        if let Some(i) = pick.of(&can) {
            self.fail_file(i, pick.next(2) == 0, pick).await;
            // Others may have waited for the same file.
            for i in 0..self.peers.len() {
                self.settle_device(i).await;
            }
        }
        // Or only after a larger one has gone for it.
        if self.make_room(self.features.room).await {
            for i in 0..self.peers.len() {
                self.settle_device(i).await;
            }
        }
        for leaf in 1..self.peers.len() {
            self.take_files(0, leaf).await;
            self.take_files(leaf, 0).await;
        }
        // The second doubt about one file waits for the timer.
        for _ in 0..2 {
            self.unread_file(1);
            self.take_files(0, 1).await;
        }
        // The right comes back before the end, so it is counted on the way.
        let ways = self.features.ways.get_mut();
        for (cell, n) in [
            (BARRED, &mut ways.barred),
            (LAPSED, &mut ways.lapsed),
            (NO_WAY, &mut ways.no_way),
        ] {
            self.features.seen.many(cell, std::mem::take(n));
        }
    }

    /// A fetch ends with its Link. What counts as here when room is made for a
    /// file is really here.
    pub(super) async fn check_fetches(&self) {
        for p in &self.peers {
            let ended = tokio::time::timeout(LIMIT, p.node.fetches_ended()).await;
            assert!(ended.is_ok(), "peer {}: a fetch outlives its Link", p.seed);
            for (file, counted, has) in p.node.files_counted().await.unwrap() {
                assert!(
                    counted <= has,
                    "peer {}: {counted} bytes of {file:?} count as here, the store has {has}",
                    p.seed
                );
            }
        }
    }

    async fn settle_device(&mut self, i: usize) {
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
                    Save::No => *state == FileState::Here,
                    Save::Asked { .. } | Save::Done { .. } => {
                        matches!(state, FileState::Saved(_))
                    }
                }
            })
        };
        let mut changed = p.node.watch_files();
        loop {
            p.node.files_loaded().await.unwrap();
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
            // Also of those that doubt a file which they should give.
            for q in &self.peers {
                if let Some(due) = q.node.files_due() {
                    q.route.advance(due);
                }
            }
            let wait = tokio::time::timeout(LIMIT, changed.changed()).await;
            wait.unwrap_or_else(|_| {
                panic!("peer {} stays with {rows:?}, offered {offered:?}", p.seed)
            })
            .unwrap();
        }
        let rows = p.node.file_table().unwrap();
        if let Some(stored) = p.node.stored_files().await.unwrap() {
            let of = |which: fn(Bytes) -> bool| -> BTreeSet<_> {
                let rows = rows.iter().filter(|r| r.file.size > 0 && which(r.bytes));
                rows.map(|r| r.file.hash).collect()
            };
            let needed = of(|b| matches!(b, Bytes::Draft | Bytes::Here | Bytes::Local));
            assert!(needed.is_subset(&stored), "lost: {needed:?} of {stored:?}");
            let mut useful = of(|b| b != Bytes::Gone);
            // They go once every chat has caught up, which a lost key prevents.
            if ROOMS.into_iter().any(|r| self.unreadable(p.seed, r)) {
                let asked = self.features.files.get(&p.seed);
                useful.extend(asked.into_iter().flat_map(|asked| &asked.kept));
            }
            assert!(
                stored.is_subset(&useful),
                "nobody needs {stored:?}: {rows:?}"
            );
        }
        elsewhere += rows.iter().filter(|r| r.bytes == Bytes::Local).count();
        let mut saved = BTreeSet::new();
        for (row, state) in p.node.files(&ROOMS.map(Room::a)) {
            if let FileState::Saved(path) = state {
                let bytes = std::fs::read(&path).unwrap();
                assert_eq!(bytes, content(&row.file.name));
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
