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
/// Free beyond the reserve: just less than nothing, just enough for the
/// smallest, and for all but the large file.
const LITTLE_ROOM: [i64; 3] = [-1, 10, 49_950];
const NO_ROOM: &str = "no room for this file";
/// The person already has a file with this name.
const TAKEN: (&str, &str) = ("note.txt", "not from Lalia");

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
    /// This device had a small limit once, so it can have given up what is
    /// neither its own nor to be saved.
    limited: bool,
}

impl Asked {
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
    }

    /// What was sent need not be here any more.
    pub fn lost(&mut self) {
        self.sent_and_lost.append(&mut self.sent);
    }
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
    /// Copies that were still to be saved when the right to read was lost.
    unsaved: BTreeSet<(u8, FileKey)>,
    /// How often a device was seen with a file that it must not use now.
    barred: usize,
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

    /// `rows` of a device that was linked with these neighbours only since the
    /// last check.
    fn check(&mut self, seed: u8, neighbours: &[u8], rows: &[FileRow]) {
        // Nothing needs these contents now, so the device lets them go.
        let of = self.known.iter().filter(|w| w.0 == seed);
        let unnamed: BTreeSet<_> = of
            .filter(|w| rows.iter().all(|row| row.file.hash != w.2))
            .copied()
            .collect();
        self.forgotten.extend(&unnamed);
        self.unnamed
            .insert(seed, unnamed.into_iter().map(|w| w.2).collect());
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
                }
                Bytes::Local if !self.returned.contains(&seed) => {
                    assert!(
                        !known || self.forgotten.contains(&way),
                        "{seed} forgot the way: {row:?}"
                    );
                    assert!(
                        self.known.iter().any(|w| (w.0, w.2) == (seed, hash)),
                        "no other way led to {seed}: {row:?}"
                    );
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

/// The rows of one device against what it shows and what was clicked.
pub fn check(
    asked: Option<&Asked>,
    named: &Named,
    ready: impl Fn(AudienceId) -> bool,
    reads: impl Fn(AudienceId) -> bool,
    before: &[FileRow],
    after: &[FileRow],
) {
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
        assert!(
            clicked.is_some()
                || asked.cancelled.contains(&row.key)
                || asked.sent.contains(&item)
                || asked.sent_and_lost.contains(&item),
            "nobody asked for {row:?}"
        );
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
            if let Some(folder) = asked.wanted.get(&key) {
                let given_up = asked.limited && folder.is_none();
                assert!(row.is_some() || given_up, "forgot {key:?}");
            }
        }
    }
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
            5 => Change::FreeRoom(i, tc.draw(gs::integers::<usize>().max_value(3))),
            _ => Change::File(i, Pick(tc.draw(gs::integers()))),
        };
        changes.insert(at, change);
    }
    let i = tc.draw(gs::integers::<usize>().max_value(devices - 1));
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
    pub(super) async fn fail_file(&mut self, i: usize, notes: bool, mut pick: Pick) {
        let Some(p) = self.peers.get(i) else { return };
        p.node.set_store_fault(if notes {
            StoreFault::FailNextFileNotes(NO_ROOM.into())
        } else {
            StoreFault::FailNextFile(NO_ROOM.into())
        });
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

    /// The disk has no room for the larger files, or enough for all.
    pub(super) fn free_room(&mut self, i: usize, little: usize) {
        if let Some(p) = self.peers.get(i) {
            p.node.set_free_room(LITTLE_ROOM.get(little).copied());
        }
    }

    pub(super) fn unread_file(&mut self, i: usize) {
        if let Some(p) = self.peers.get(i) {
            p.node.fail_next_file_read();
            self.features.ways.get_mut().unread.insert(p.seed);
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
        ways.check(first.seed, &linked, &first.node.file_table().unwrap());
        for p in leaves {
            let hub = [first.seed];
            let neighbours = if linked.contains(&p.seed) {
                &hub[..]
            } else {
                &[]
            };
            ways.check(p.seed, neighbours, &p.node.file_table().unwrap());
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
        let answer = p.node.want_file(key.clone(), folder.clone()).await.unwrap();
        if answer == Answer::NotFound {
            // Somebody deleted it just now.
            let named = self.features.shown_files(&self.peers[i]);
            assert!(!named.contains_key(&Key(key.chat, key.feature, key.item)));
            return;
        }
        let asked = self.features.files.entry(p.seed).or_default();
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
        to.node.files_loaded().await.unwrap();
        harness::introduce(&from.node, &to.node);
        let conn = from.node.endpoint().files(id(to.seed)).await.unwrap();
        self.check_ways();
        let rows = to.node.file_table().unwrap();
        let fails = self.features.ways.borrow().unread.contains(&to.seed);
        let mut changed = to.node.watch_files();
        let (mut withheld, mut unnamed, mut unread, mut waits) = (0, 0, 0, 0);
        let own = ROOMS.map(|r| own_file(r.a()));
        for name in FILES.into_iter().chain(own.iter().map(String::as_str)) {
            let file = BlobHash::from_bytes(*hash(name).as_bytes());
            let given = linked
                && rows.iter().any(|row| {
                    let mut rooms = ROOMS.into_iter();
                    row.file.hash == file
                        && row.bytes == Bytes::Here
                        && rooms.any(|r| {
                            r.a() == row.key.chat
                                && [from.seed, to.seed].iter().all(|&d| to.model.reads(r, d))
                        })
                });
            let has = |row: &FileRow| row.file.hash == file && row.bytes == Bytes::Here;
            withheld += usize::from(linked && !given && rows.iter().any(has));
            let read = ROOMS
                .into_iter()
                .filter(|&r| [from.seed, to.seed].iter().all(|&d| to.model.reads(r, d)));
            let came = {
                let ways = self.features.ways.borrow();
                read.map(|r| r.a())
                    .any(|chat| ways.came(to.seed, chat, file))
            };
            let named = rows.iter().any(|row| row.file.hash == file);
            unnamed += usize::from(linked && came && !named);
            changed.borrow_and_update();
            let mut bytes = take(&conn, name).await;
            // One read failed. The file is offered again by itself.
            while given && fails && bytes.is_none() {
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
            assert_eq!(
                bytes,
                given.then(|| content(name)),
                "{name} linked={linked}"
            );
            assert_eq!(take_many(&conn, name).await, None);
        }
        for child in 0..2 {
            assert_eq!(take_child(&conn, child).await, None);
        }
        conn.close(0u32.into(), b"done");
        self.features.seen.withheld_files += withheld;
        self.features.seen.unnamed_files += unnamed;
        self.features.seen.unread_files += unread;
        self.features.seen.unread_waits += waits;
    }

    /// Every file that somebody in reach has must arrive and be saved. For
    /// the others the app says the true reason.
    pub(super) async fn settle_files(&mut self) {
        for p in &self.peers {
            let rows = p.node.files(&ROOMS.map(Room::a));
            let seen = &mut self.features.seen;
            for (_, state) in &rows {
                seen.no_room += usize::from(matches!(state, FileState::NoRoom(_)));
                seen.making_room += usize::from(*state == FileState::MakingRoom);
            }
            let asked = self.features.files.get(&p.seed);
            let gone = asked.into_iter().flat_map(|asked| asked.wanted.keys());
            let gone = gone.filter(|&key| rows.iter().all(|(row, _)| row.key != *key));
            seen.given_up_files += gone.count();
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
        self.features.seen.barred_files += std::mem::take(&mut self.features.ways.get_mut().barred);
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
            let useful = of(|b| b != Bytes::Gone);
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
        for entry in std::fs::read_dir(folder).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(!name.ends_with(".part"), "left {name}");
        }
        self.features.seen.refused_files += refused;
        self.features.seen.files_elsewhere += elsewhere;
    }
}
