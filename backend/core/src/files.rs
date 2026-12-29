//! What this device wants and keeps of the files that items name
//! (`doc/design/files.md` 3). The bytes themselves live in the file store,
//! which never decides anything.
//!
//! `file_bytes` says which bytes this device holds, and through which chat it
//! got them. What a use may do with them follows from that alone, so it holds
//! for every use, whenever it was made.
//!
//! `own_paths` says where files of this person lie that were sent without a
//! copy. The person can change them at any time, so its state is only what the
//! last look found, and whoever reads such a file compares it first.
//!
//! One row of `files` is one use of a file. A person or a sent command makes
//! it, and it goes when its item no longer names the file. An item that is
//! not there says nothing: it may still arrive again.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use lalia_contract::{FileRef, Projection};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId};
use lalia_proto::sync_gate::FeatureLabel;
use rusqlite::{OptionalExtension, Row, params};

use crate::CoreStore;
use crate::folders::FolderUse;

use crate::db::Connection;
use crate::ordinary::ItemPlace;
use crate::schema::read_u64;

pub(crate) const TABLE: &str = "CREATE TABLE IF NOT EXISTS files (row INTEGER PRIMARY KEY, chat BLOB NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, part INTEGER NOT NULL, hash BLOB NOT NULL, size INTEGER NOT NULL, name TEXT NOT NULL, folder TEXT, target TEXT, saved INTEGER NOT NULL DEFAULT 0, width INTEGER, height INTEGER, place INTEGER, asked INTEGER NOT NULL DEFAULT 0, UNIQUE(chat, feature, item, part));
         CREATE INDEX IF NOT EXISTS idx_files_hash ON files(hash);
         CREATE TABLE IF NOT EXISTS file_bytes (hash BLOB, chat BLOB, reached INTEGER NOT NULL,
            whole INTEGER NOT NULL, given INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(hash, chat)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS own_paths (hash BLOB, path TEXT, disk TEXT NOT NULL, size INTEGER NOT NULL,
            time INTEGER NOT NULL, state INTEGER NOT NULL, PRIMARY KEY(hash, path)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS found_messages (chat BLOB, nr INTEGER, PRIMARY KEY(chat, nr)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS download_folders (path TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS chosen_folders (path TEXT PRIMARY KEY, disk TEXT) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS copy_parts (path TEXT PRIMARY KEY, disk TEXT) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS only_watched (chat BLOB, feature INTEGER, item BLOB, part INTEGER, PRIMARY KEY(chat, feature, item, part)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS pending_strays (hash BLOB PRIMARY KEY, size INTEGER NOT NULL) WITHOUT ROWID;
         CREATE TEMP TABLE IF NOT EXISTS strays (hash BLOB PRIMARY KEY, size INTEGER NOT NULL) WITHOUT ROWID;
         CREATE TEMP TABLE IF NOT EXISTS this_device (id BLOB NOT NULL);";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileKey {
    pub chat: AudienceId,
    pub feature: FeatureLabel,
    /// Empty while the file waits in the message field. Its part is then a
    /// number that no other waiting file has.
    pub item: Vec<u8>,
    pub part: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bytes {
    /// Read from this disk and not sent yet.
    Draft,
    Wanted,
    /// Sent by this device, or received in full, in this chat. Only this is
    /// offered to others.
    Here,
    /// They came through another chat. Offering them in this one could give
    /// a private file to somebody who only knows its hash.
    Local,
    /// This device may not read the chat now. Nothing may use the bytes, if
    /// they are here at all, until it may again.
    Barred,
    /// Not here and not wanted: the person has a saved copy.
    Gone,
}

impl Bytes {
    /// The one question of everything that reads the bytes for a person: a
    /// picture, a film, a copy to save. What waits in the message field is
    /// this person's own file.
    pub fn may_be_read(self) -> bool {
        matches!(self, Self::Draft | Self::Here | Self::Local)
    }

    /// The store is asked whether it has them.
    pub fn should_be_here(self) -> bool {
        !matches!(self, Self::Wanted | Self::Gone)
    }

    fn from_tag(tag: i64) -> Option<Self> {
        Some(match tag {
            0 => Self::Draft,
            1 => Self::Wanted,
            2 => Self::Here,
            3 => Self::Local,
            4 => Self::Barred,
            5 => Self::Gone,
            _ => return None,
        })
    }
}

/// What is known of the place and camera data of a waiting picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceData {
    Removed,
    /// The person wants to send the original.
    Kept,
    /// Lalia cannot look into this kind of file.
    Unknown,
}

impl PlaceData {
    fn tag(self) -> i64 {
        match self {
            Self::Removed => 1,
            Self::Kept => 2,
            Self::Unknown => 3,
        }
    }

    fn from_tag(tag: i64) -> Option<Self> {
        [Self::Removed, Self::Kept, Self::Unknown]
            .into_iter()
            .find(|p| p.tag() == tag)
    }
}

/// The copy of a file for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Save {
    No,
    /// Without a name until the bytes are here.
    Asked {
        folder: String,
        name: Option<String>,
    },
    Done {
        folder: String,
        name: String,
    },
}

/// Where a file shall be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveTo {
    pub folder: String,
    /// The usual folder, where Lalia saves without being asked for a place.
    /// Lalia makes no other.
    pub is_own: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRow {
    pub key: FileKey,
    pub file: FileRef,
    pub bytes: Bytes,
    /// The file store has all of it.
    pub stored: bool,
    /// It was sent or chosen without a copy: the best of its places.
    pub lies: Option<PathState>,
    /// Another device of this chat has got all of it from here.
    pub given: bool,
    pub save: Save,
    /// Only while it waits. None if there is nothing to say.
    pub place: Option<PlaceData>,
    /// It waits, and it can still change places with its original.
    pub original_known: bool,
}

/// What the last look at a file found that stays where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PathState {
    There,
    /// Another file by now, or none.
    Changed,
    /// Its disk is not there or does not answer.
    Away,
}

impl PathState {
    fn tag(self) -> i64 {
        match self {
            Self::There => 1,
            Self::Changed => 2,
            Self::Away => 3,
        }
    }

    pub(crate) fn from_tag(tag: i64) -> Option<Self> {
        [Self::There, Self::Changed, Self::Away]
            .into_iter()
            .find(|s| s.tag() == tag)
    }
}

/// A file of this person outside Lalia, as it was when its hash was taken.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OwnPath {
    pub path: String,
    /// The folder where its disk begins.
    pub disk: String,
    pub size: u64,
    /// When it was last changed, in the units of the reader.
    pub time: i64,
}

/// Where the original of a cleaned picture was, and what it contained. It is
/// kept in memory only and gets into no row, message or log.
#[derive(Clone)]
pub struct Original {
    pub path: std::path::PathBuf,
    pub hash: BlobHash,
    pub size: u64,
}

/// What is known of a chosen file beside its content.
#[derive(Clone, Default)]
pub struct Chosen {
    pub place: Option<PlaceData>,
    pub original: Option<Original>,
    /// It stays there. None: the store has a copy.
    pub at: Option<OwnPath>,
}

/// What the file store has to keep, and what it may delete.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Collected {
    pub keep: BTreeSet<BlobHash>,
    pub given_up: BTreeSet<BlobHash>,
}

/// The answer to a request that names a file by its item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Asked {
    Done,
    /// The item is not here, or does not name such a file.
    NotFound,
}

/// Everybody has the content of an empty file: the store always gives it, and
/// it neither comes nor goes. A size of 0 with another hash is a wrong claim.
macro_rules! empty {
    () => {
        "files.size=0 AND files.hash=x'af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262'"
    };
}

macro_rules! rows {
    ($which:literal) => {
        concat!(
            "SELECT chat,feature,item,part,hash,size,name,
                CASE WHEN item=x'' THEN 0
                    WHEN NOT EXISTS(SELECT 1 FROM chat_access a WHERE a.chat=files.chat) THEN 4
                    WHEN ",
            empty!(),
            " THEN 2
                    WHEN EXISTS(SELECT 1 FROM file_bytes b WHERE b.hash=files.hash AND b.reached=files.size AND b.whole)
                        OR EXISTS(SELECT 1 FROM own_paths p WHERE p.hash=files.hash AND p.size=files.size AND p.state=1)
                    THEN 3-EXISTS(SELECT 1 FROM file_bytes b WHERE b.hash=files.hash AND b.chat=files.chat AND b.reached=files.size)
                    ELSE CASE saved WHEN 1 THEN 5 ELSE 1 END END,
                folder,target,saved,width,height,place,
                ",
            empty!(),
            " OR EXISTS(SELECT 1 FROM file_bytes b WHERE b.hash=files.hash AND b.reached=files.size AND b.whole),
                (SELECT min(state) FROM own_paths p WHERE p.hash=files.hash AND p.size=files.size),
                EXISTS(SELECT 1 FROM file_bytes b WHERE b.hash=files.hash AND b.chat=files.chat AND b.given) FROM files ",
            $which
        )
    };
}
// `whole` is a fact of the bytes: one line that has it is enough. `reached` is
// a fact of its chat: only a chat that reached the end is `Here`.
const ALL: &str = rows!("ORDER BY row");
// Collection and House must keep seeing every use until its removal
// commits. Readers and transfers must see no partial channel meanwhile.
const VISIBLE: &str =
    rows!("WHERE item=x'' OR chat NOT IN (SELECT a FROM sync_jobs WHERE kind=8) ORDER BY row");
const VISIBLE_OF: &str = rows!(
    "WHERE hash=?1 AND (item=x'' OR chat NOT IN (SELECT a FROM sync_jobs WHERE kind=8)) ORDER BY row"
);
const ONE: &str = rows!("WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4");
const BELOW: &str =
    rows!("WHERE chat=?1 AND feature=?2 AND substr(item,1,length(?3))=?3 ORDER BY row");
const OF: &str = rows!("WHERE hash=?1 ORDER BY row");
// `only_watched` names uses that are wanted only because somebody plays the film.
// It is no new form of the store: a version that does not know it loads such a
// file to its end. Such a row has never been asked for (`asked` is 0). Every
// other wish changes that, so a mark that such a version leaves behind counts no
// more. It has the name of the use, because the number of a row comes again.
const ONLY_WATCHED: &str =
    rows!("WHERE (chat,feature,item,part) IN (SELECT * FROM only_watched) AND asked=0");

/// The start of the setting, 10 GB.
pub const FILE_LIMIT: u64 = 10_000_000_000;
const FILE_LIMIT_KEY: &str = "file_limit";

/// `saved`: the person has the file outside Lalia, as a copy or where it was
/// sent from. Without its bytes it is not wanted by itself.
const SAVED: i64 = 1;
/// The same, and the person has asked for the bytes again.
const SAVED_AND_ASKED: i64 = 2;

/// The chat of bytes that came through no chat, but from this disk.
const NO_CHAT: &[u8] = b"";
/// The chat of bytes that an older table does not know the way of.
const UNKNOWN_CHAT: &[u8] = b"?";
/// So many items are read for strays while the database is held.
pub(crate) const STRAY_PAGE: usize = 200;

fn file_row(r: &Row<'_>) -> rusqlite::Result<FileRow> {
    let bytes = r.get(7)?;
    let (folder, name) = (r.get::<_, Option<String>>(8)?, r.get(9)?);
    let save = match (folder, name, r.get(10)?) {
        (Some(folder), Some(name), true) => Save::Done { folder, name },
        (Some(folder), name, _) => Save::Asked { folder, name },
        (None, ..) => Save::No,
    };
    Ok(FileRow {
        key: FileKey {
            chat: AudienceId::from_bytes(r.get(0)?),
            feature: FeatureLabel::from_tag(r.get(1)?),
            item: r.get(2)?,
            part: r.get(3)?,
        },
        file: FileRef {
            hash: BlobHash::from_bytes(r.get(4)?),
            size: read_u64(r, 5)?,
            name: r.get(6)?,
            shape: r.get::<_, Option<u32>>(11)?.zip(r.get(12)?),
        },
        bytes: Bytes::from_tag(bytes).ok_or(rusqlite::Error::IntegralValueOutOfRange(7, bytes))?,
        stored: r.get(14)?,
        lies: r.get::<_, Option<i64>>(15)?.and_then(PathState::from_tag),
        given: r.get(16)?,
        save,
        place: r.get::<_, Option<i64>>(13)?.and_then(PlaceData::from_tag),
        original_known: false,
    })
}

pub(crate) fn get(db: &Connection, key: &FileKey) -> Result<Option<FileRow>> {
    Ok(db
        .query_row(
            ONE,
            params![
                key.chat.as_bytes(),
                key.feature.to_tag(),
                key.item,
                key.part
            ],
            file_row,
        )
        .optional()?)
}

pub(crate) fn named(
    db: &Connection,
    registry: &crate::FeatureRegistry,
    local: Option<lalia_proto::chat::AuthorId>,
    key: &FileKey,
) -> Result<Option<FileRef>> {
    if key.item.is_empty() || !crate::changes::is_readable(db, key.chat)? {
        return Ok(None);
    }
    if key.feature == FeatureLabel::Folders {
        // Only a list names it, and whoever reads that keeps the row right.
        return Ok(get(db, key)?.map(|row| row.file));
    }
    let mut reader = crate::effective::Statements::new(db);
    let history = reader.load(registry, key.chat, key.feature, &key.item, None)?;
    let shown = history.project(registry, key.feature, &key.item, local);
    let Ok(shown) = shown else { return Ok(None) };
    let part = usize::try_from(key.part)?;
    Ok(shown.and_then(|shown| shown.files.into_iter().nth(part)))
}

/// Every use of an item whose key begins like this, the oldest first.
pub(crate) fn uses_of_item(
    db: &Connection,
    chat: AudienceId,
    feature: FeatureLabel,
    start: &[u8],
) -> Result<Vec<FileRow>> {
    let mut stmt = db.prepare(BELOW)?;
    let rows = stmt.query_map(params![chat.as_bytes(), feature.to_tag(), start], file_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Somebody wants this for more than watching it, or it goes.
fn unmark(db: &Connection, key: &FileKey) -> Result<()> {
    db.execute(
        "DELETE FROM only_watched WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4",
        params![
            key.chat.as_bytes(),
            key.feature.to_tag(),
            key.item,
            key.part
        ],
    )?;
    Ok(())
}

/// Replaces a row of the same use.
pub(crate) fn put(db: &Connection, key: &FileKey, file: &FileRef) -> Result<()> {
    unmark(db, key)?;
    db.execute(
        "INSERT INTO files(chat,feature,item,part,hash,size,name,width,height) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(chat,feature,item,part) DO UPDATE SET
            hash=excluded.hash,size=excluded.size,name=excluded.name,
            width=excluded.width,height=excluded.height,
            folder=NULL,target=NULL,saved=0,place=NULL",
        params![
            key.chat.as_bytes(),
            key.feature.to_tag(),
            key.item,
            key.part,
            file.hash.as_bytes(),
            i64::try_from(file.size)?,
            file.name,
            file.shape.map(|s| s.0),
            file.shape.map(|s| s.1)
        ],
    )?;
    Ok(())
}

pub(crate) fn remove(db: &Connection, key: &FileKey) -> Result<bool> {
    unmark(db, key)?;
    let removed = db.execute(
        "DELETE FROM files WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4",
        params![
            key.chat.as_bytes(),
            key.feature.to_tag(),
            key.item,
            key.part
        ],
    )?;
    Ok(removed > 0)
}

fn only_watched(db: &Connection) -> Result<Vec<FileRow>> {
    let mut stmt = db.prepare(ONLY_WATCHED)?;
    let rows = stmt.query_map([], file_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn watch_marked(db: &Connection, key: &FileKey) -> Result<bool> {
    let mut stmt = db.prepare(
        "SELECT 1 FROM only_watched JOIN files USING(chat,feature,item,part)
         WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4 AND asked=0",
    )?;
    Ok(stmt.exists(params![
        key.chat.as_bytes(),
        key.feature.to_tag(),
        key.item,
        key.part
    ])?)
}

pub(crate) fn uses_of_file(db: &Connection, hash: BlobHash) -> Result<Vec<FileRow>> {
    let mut stmt = db.prepare(OF)?;
    Ok(stmt
        .query_map([hash.as_bytes()], file_row)?
        .collect::<rusqlite::Result<_>>()?)
}

fn unfinished(row: &FileRow) -> bool {
    row.bytes == Bytes::Wanted
        || row.bytes == Bytes::Barred && !row.stored && row.lies != Some(PathState::There)
}

/// Restore a saved copy or a sent original that Play asked for again.
/// A path for the same bytes in another message is neither.
fn end_watch(db: &Connection, key: &FileKey) -> Result<bool> {
    let kept = db.execute(
        "UPDATE files SET saved=?5
         WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4 AND saved<>0",
        params![
            key.chat.as_bytes(),
            key.feature.to_tag(),
            key.item,
            key.part,
            SAVED
        ],
    )?;
    if kept == 0 {
        return remove(db, key);
    }
    unmark(db, key)?;
    Ok(true)
}

/// Contents that may go, in the order in which they do.
fn may_go(contents: &BTreeMap<BlobHash, Content>) -> Vec<(BlobHash, u64)> {
    let mut may_go: Vec<_> = contents
        .iter()
        .filter(|(_, c)| !c.stays)
        .filter_map(|(&hash, c)| Some(((c.readable, !c.saved, c.asked), hash, c.held?)))
        .collect();
    may_go.sort_unstable();
    may_go
        .into_iter()
        .map(|(_, hash, size)| (hash, size))
        .collect()
}

/// What only a closed player keeps, oldest first. Several chats can have
/// played the same bytes. The last close decides their place in line.
fn partials(
    contents: &BTreeMap<BlobHash, Content>,
    in_use: &BTreeSet<BlobHash>,
    parts: &[(BlobHash, u64)],
) -> Vec<(BlobHash, u64)> {
    let mut seen = BTreeSet::new();
    let mut only = Vec::new();
    for &(hash, size) in parts.iter().rev() {
        if size > 0
            && seen.insert(hash)
            && !in_use.contains(&hash)
            && !contents.get(&hash).is_some_and(|c| c.named)
        {
            only.push((hash, size));
        }
    }
    only.reverse();
    only
}

/// This device holds all of these bytes. `from` is the chat in which they were
/// received or sent.
pub(crate) fn hold(
    db: &Connection,
    hash: BlobHash,
    size: u64,
    from: Option<AudienceId>,
) -> Result<()> {
    let from = from.as_ref().map_or(NO_CHAT, |chat| chat.as_bytes());
    db.execute(
        "INSERT INTO file_bytes(hash,chat,reached,whole) VALUES(?1,?2,?3,1)
         ON CONFLICT(hash,chat) DO UPDATE SET reached=excluded.reached,whole=1",
        params![hash.as_bytes(), from, i64::try_from(size)?],
    )?;
    Ok(())
}

// Whether the row `f` needs the note that its chat had the whole file. If the
// bytes come back in any way, it is offered there again. A saved file of others
// is not, but an own one is.
macro_rules! needs_note {
    () => {
        "((f.saved=0 OR EXISTS(SELECT 1 FROM file_bytes b WHERE b.hash=f.hash AND b.chat=x''))
            AND EXISTS(SELECT 1 FROM file_bytes b
                WHERE b.hash=f.hash AND b.chat=f.chat AND b.reached=f.size))"
    };
}

/// What all rows together say of one content.
#[derive(Default)]
struct Content {
    /// Some row needs its bytes, or the part of them that has come.
    named: bool,
    /// Some row needs the note that its chat had them all.
    noted: bool,
    /// Its size, if all of it is here.
    held: Option<u64>,
    stays: bool,
    /// This device sent or chose it.
    own: bool,
    readable: bool,
    saved: bool,
    asked: i64,
}

/// What is `in_use` stays, whatever else is true.
fn contents(db: &Connection, in_use: &BTreeSet<BlobHash>) -> Result<BTreeMap<BlobHash, Content>> {
    let mut contents = BTreeMap::<_, Content>::new();
    for row in db.prepare(ALL)?.query_map([], file_row)? {
        let row = row?;
        let content = contents.entry(row.file.hash).or_default();
        content.named |= !matches!(row.bytes, Bytes::Gone | Bytes::Barred);
        content.readable |= row.bytes != Bytes::Barred;
        content.saved |= matches!(row.save, Save::Done { .. });
        // A file in the message field is own, and one that waits is not held.
        content.stays |= row.bytes != Bytes::Barred && matches!(row.save, Save::Asked { .. });
    }
    let mut stmt = db.prepare(concat!(
        "SELECT f.hash,max(f.asked),
            (SELECT max(b.reached) FROM file_bytes b WHERE b.hash=f.hash AND b.whole),
            EXISTS(SELECT 1 FROM file_bytes b WHERE b.hash=f.hash AND b.chat=?1),max(",
        needs_note!(),
        ") FROM files f GROUP BY f.hash"
    ))?;
    let mut rows = stmt.query([NO_CHAT])?;
    while let Some(r) = rows.next()? {
        let hash = BlobHash::from_bytes(r.get(0)?);
        let content = contents.entry(hash).or_default();
        content.asked = r.get(1)?;
        content.held = r.get::<_, Option<i64>>(2)?.map(u64::try_from).transpose()?;
        content.named |= content.held.is_some();
        content.noted = r.get(4)?;
        // What this device chose itself is never given up.
        content.own = r.get(3)?;
        content.stays |= content.own || in_use.contains(&hash);
    }
    Ok(contents)
}

/// This content is now the last one asked for. A picture that stays on the
/// screen writes nothing.
fn touch(db: &Connection, hash: BlobHash) -> Result<()> {
    db.execute(
        "WITH others(last) AS (SELECT coalesce(max(asked),0) FROM files WHERE hash<>?1)
         UPDATE files SET asked=(SELECT last+1 FROM others)
         WHERE hash=?1 AND asked<=(SELECT last FROM others)
           AND NOT (asked=0 AND (chat,feature,item,part) IN (SELECT * FROM only_watched))",
        [hash.as_bytes()],
    )?;
    Ok(())
}

fn hashes(db: &Connection, sql: &'static str) -> Result<BTreeSet<BlobHash>> {
    let mut stmt = db.prepare(sql)?;
    let hashes = stmt.query_map([], |r| Ok(BlobHash::from_bytes(r.get(0)?)))?;
    Ok(hashes.collect::<rusqlite::Result<_>>()?)
}

/// The bytes have come through this chat, or were sent in it. They may lie
/// outside the store.
fn note_way(db: &Connection, hash: BlobHash, size: u64, chat: AudienceId) -> Result<()> {
    db.execute(
        "INSERT INTO file_bytes(hash,chat,reached,whole) VALUES(?1,?2,?3,0)
         ON CONFLICT(hash,chat) DO UPDATE SET reached=excluded.reached",
        params![hash.as_bytes(), chat.as_bytes(), i64::try_from(size)?],
    )?;
    Ok(())
}

fn forget_stray(db: &Connection, hash: BlobHash) -> Result<()> {
    db.execute("DELETE FROM strays WHERE hash=?1", [hash.as_bytes()])?;
    db.execute(
        "DELETE FROM pending_strays WHERE hash=?1",
        [hash.as_bytes()],
    )?;
    Ok(())
}

fn lies_there(db: &Connection, hash: BlobHash, size: u64) -> Result<bool> {
    let mut stmt = db.prepare("SELECT 1 FROM own_paths WHERE hash=?1 AND size=?2 AND state=1")?;
    Ok(stmt.exists(params![hash.as_bytes(), i64::try_from(size)?])?)
}

fn has_path(db: &Connection, hash: BlobHash) -> Result<bool> {
    let mut stmt = db.prepare("SELECT 1 FROM own_paths WHERE hash=?1")?;
    Ok(stmt.exists([hash.as_bytes()])?)
}

/// This content was just read there.
pub(crate) fn put_path(db: &Connection, hash: BlobHash, at: &OwnPath) -> Result<()> {
    db.execute(
        "INSERT INTO own_paths(hash,path,disk,size,time,state) VALUES(?1,?2,?3,?4,?5,1)
         ON CONFLICT(hash,path) DO UPDATE SET
            disk=excluded.disk,size=excluded.size,time=excluded.time,state=1",
        params![
            hash.as_bytes(),
            at.path,
            at.disk,
            i64::try_from(at.size)?,
            at.time
        ],
    )?;
    Ok(())
}

pub(crate) fn path_state(db: &Connection, hash: BlobHash, path: &str) -> Result<Option<PathState>> {
    let mut stmt = db.prepare("SELECT state FROM own_paths WHERE hash=?1 AND path=?2")?;
    let state = stmt.query_row(params![hash.as_bytes(), path], |r| r.get(0));
    Ok(state.optional()?.and_then(PathState::from_tag))
}

/// True if that is news.
pub(crate) fn set_path_state(
    db: &Connection,
    hash: BlobHash,
    path: &str,
    state: PathState,
) -> Result<bool> {
    let mut stmt =
        db.prepare("UPDATE own_paths SET state=?3 WHERE hash=?1 AND path=?2 AND state<>?3")?;
    Ok(stmt.execute(params![hash.as_bytes(), path, state.tag()])? > 0)
}

/// A chosen file is on this disk: as a copy in the store, or `at` its place.
/// The messages in which this device `sent` it have it again, if they had lost
/// it.
fn take(db: &Connection, file: &FileRef, at: Option<&OwnPath>, sent: &[FileKey]) -> Result<()> {
    if let Some(at) = at {
        put_path(db, file.hash, at)?;
    } else {
        hold(db, file.hash, file.size, None)?;
    }
    for key in sent {
        note_way(db, file.hash, file.size, key.chat)?;
        if at.is_some() && get(db, key)?.is_some_and(|row| row.save == Save::No) {
            set_saved(db, key, SAVED)?;
        }
    }
    Ok(())
}

fn is_stored(db: &Connection, hash: BlobHash, size: u64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT count(*)>0 FROM file_bytes WHERE hash=?1 AND whole AND reached=?2",
        params![hash.as_bytes(), i64::try_from(size)?],
        |r| r.get(0),
    )?)
}

/// Drop the rows of files that this item no longer names. The same content can
/// have another name now, as when the first of two equal files goes.
/// Report any change, and which parts lost their rows in this fold.
pub(crate) fn correct(
    db: &Connection,
    chat: AudienceId,
    feature: FeatureLabel,
    item: &[u8],
    named: &[FileRef],
) -> Result<(bool, BTreeSet<u32>)> {
    let mut stmt =
        db.prepare("SELECT part,hash,size FROM files WHERE chat=?1 AND feature=?2 AND item=?3")?;
    let mut rows = stmt.query(params![chat.as_bytes(), feature.to_tag(), item])?;
    let (mut gone, mut stay) = (BTreeSet::new(), Vec::new());
    while let Some(r) = rows.next()? {
        let (part, hash, size) = (r.get::<_, u32>(0)?, r.get(1)?, read_u64(r, 2)?);
        let file = named.get(usize::try_from(part)?);
        let same = |f: &&FileRef| f.hash == BlobHash::from_bytes(hash) && f.size == size;
        if let Some(file) = file.filter(same) {
            stay.push((part, file));
        } else {
            gone.insert(part);
        }
    }
    drop(rows);
    let mut changed = !gone.is_empty();
    for (part, file) in stay {
        let (width, height) = file.shape.unzip();
        changed |= db.execute(
            "UPDATE files SET name=?5,width=?6,height=?7
             WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4
                AND (name,width,height) IS NOT (?5,?6,?7)",
            params![
                chat.as_bytes(),
                feature.to_tag(),
                item,
                part,
                file.name,
                width,
                height
            ],
        )? > 0;
    }
    for &part in &gone {
        let item = item.to_vec();
        remove(
            db,
            &FileKey {
                chat,
                feature,
                item,
                part,
            },
        )?;
    }
    Ok((changed, gone))
}

/// A rebuild has understood an entry of this device that no version here could
/// read before: a message, or an edit, which may name files too. What names
/// the files is folded later, perhaps only after a
/// restart or by another run. Until then this says that nobody has seen them.
/// It is no view, so a rebuild of those does not empty it.
pub(crate) fn found_message(
    db: &Connection,
    chat: AudienceId,
    device: DeviceId,
    nr: i64,
) -> Result<()> {
    db.execute(
        "INSERT INTO found_messages(chat,nr) SELECT ?1,?2
         WHERE EXISTS(SELECT 1 FROM this_device WHERE id=?3)",
        params![chat.as_bytes(), nr, device.as_bytes()],
    )?;
    Ok(())
}

pub(crate) fn has_found(db: &Connection, chat: AudienceId) -> Result<bool> {
    let mut stmt = db.prepare("SELECT 1 FROM found_messages WHERE chat=?1")?;
    Ok(stmt.exists([chat.as_bytes()])?)
}

/// Whether nobody has seen the files that this entry names, which is true only once.
pub(crate) fn take_found(db: &Connection, chat: AudienceId, nr: i64) -> Result<bool> {
    let sql = "DELETE FROM found_messages WHERE chat=?1 AND nr=?2";
    Ok(db.execute(sql, params![chat.as_bytes(), nr])? > 0)
}

/// The store has bytes that this table does not know. An item that names them
/// gets them back. Only if this device named them there itself may it offer them
/// in this chat: anybody can name a hash. A file that this device named itself
/// always gets its row back. If the bytes are gone or leaving, it is wanted, as
/// after every loss. That holds only when the entry that names it is `new`
/// here: later the person may have stopped it.
pub(crate) fn find_strays(
    db: &Connection,
    chat: AudienceId,
    feature: FeatureLabel,
    item: &[u8],
    shown: &Projection,
    new: &BTreeSet<i64>,
    replaced: &BTreeSet<u32>,
) -> Result<bool> {
    let mut found = false;
    for (part, file) in (0..).zip(&shown.files) {
        let size = i64::try_from(file.size)?;
        let named = shown.named_by.get(&file.hash);
        let by = named.map(|by| by.device.as_bytes());
        // Two parts can name the same bytes. An own edit can move them
        // or add a copy without being the first to name them.
        let placed = shown.placed_by[usize::try_from(part)?];
        // A winning version can bring back an old name. Only the part
        // that just lost its row is new: another may have been cancelled.
        let new = replaced.contains(&part)
            || named.is_some_and(|by| {
                new.contains(&by.nr) || (placed.device == by.device && new.contains(&placed.nr))
            });
        let (own, stray): (bool, bool) = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM this_device WHERE id=?3),
                EXISTS(SELECT 1 FROM strays WHERE hash=?1 AND size=?2)",
            params![file.hash.as_bytes(), size, by],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if !stray && !(own && new) {
            continue;
        }
        // An own file that is not here is noted as after a loss: this chat had
        // it to the end. So it is `Here` through whatever chat the bytes come.
        let whole = stray || is_stored(db, file.hash, file.size)?;
        let lies = !whole && lies_there(db, file.hash, file.size)?;
        let item = item.to_vec();
        let key = FileKey {
            chat,
            feature,
            item,
            part,
        };
        if get(db, &key)?.is_none() {
            put(db, &key, file)?;
            if lies {
                set_saved(db, &key, SAVED)?;
            }
            found = true;
        }
        if lies {
            if own {
                note_way(db, file.hash, file.size, chat)?;
            }
            continue;
        }
        let ways: &[&[u8]] = if own {
            &[NO_CHAT, chat.as_bytes()]
        } else {
            &[UNKNOWN_CHAT]
        };
        for way in ways {
            found |= db.execute(
                "INSERT INTO file_bytes(hash,chat,reached,whole) VALUES(?1,?2,?3,?4)
                 ON CONFLICT DO UPDATE SET reached=excluded.reached,whole=excluded.whole
                 WHERE NOT whole AND (reached<>excluded.reached OR excluded.whole)",
                params![file.hash.as_bytes(), way, size, whole],
            )? > 0;
        }
    }
    Ok(found)
}

/// This device writes an item that named the files `before` until now, or none
/// if it is new. It must have what it names for the first time. The files that
/// waited under these numbers go with it, one for each that it names, or none.
pub(crate) fn sent(
    db: &Connection,
    (chat, feature, item): (AudienceId, FeatureLabel, &[u8]),
    before: Option<&[FileRef]>,
    named: &[FileRef],
    waiting: &[u32],
) -> Result<bool> {
    ensure!(
        waiting.is_empty() || before.is_none() && waiting.len() == named.len(),
        "each file of this message needs its number"
    );
    let before = before.unwrap_or_default();
    let same = |a: &FileRef, b: &FileRef| (a.hash, a.size) == (b.hash, b.size);
    let mut found = false;
    for (part, file) in (0..).zip(named) {
        let part: u32 = part;
        if (before.get(part as usize)).is_some_and(|b| same(b, file)) {
            continue;
        }
        let stored = is_stored(db, file.hash, file.size)?;
        let lies = lies_there(db, file.hash, file.size)?;
        if !stored && !lies {
            // One that only changes its place may have gone long ago.
            ensure!(
                before.iter().any(|b| same(b, file)),
                "a file of this message is not on this device"
            );
            continue;
        }
        found = true;
        let item = item.to_vec();
        let key = FileKey {
            chat,
            feature,
            item,
            part,
        };
        put(db, &key, file)?;
        if stored {
            hold(db, file.hash, file.size, Some(chat))?;
        } else {
            note_way(db, file.hash, file.size, chat)?;
        }
        if lies {
            // Whoever moves a film must not find it copied into Lalia.
            set_saved(db, &key, SAVED)?;
        }
        let Some(number) = waiting.get(part as usize) else {
            continue;
        };
        let gone = db.execute(
            "DELETE FROM files WHERE chat=?1 AND feature=?2 AND item=x'' AND part=?3
             AND hash=?4 AND size=?5",
            params![
                chat.as_bytes(),
                feature.to_tag(),
                number,
                file.hash.as_bytes(),
                i64::try_from(file.size)?
            ],
        )?;
        // Numbers begin again after a restart. A wrong one must take nothing.
        ensure!(gone == 1, "a file of this message does not wait any more");
    }
    Ok(found)
}

impl CoreStore {
    /// Every use of a file, the oldest first. At the end those that wait for a
    /// message, in the order in which they were chosen.
    pub fn files(&self) -> Result<Vec<FileRow>> {
        let mut stmt = self.conn.prepare(VISIBLE)?;
        let rows = stmt.query_map([], file_row)?;
        let mut rows = rows
            .map(|row| {
                let mut row = row?;
                row.original_known =
                    row.bytes == Bytes::Draft && self.originals.contains_key(&row.key.part);
                Ok(row)
            })
            .collect::<Result<Vec<_>>>()?;
        rows.sort_by_key(|row| (row.bytes == Bytes::Draft).then_some(row.key.part));
        Ok(rows)
    }

    /// This use of a file, if there is one. `may_be_read` says whether its
    /// bytes may be used.
    pub fn file(&self, key: &FileKey) -> Result<Option<FileRow>> {
        if !key.item.is_empty() && crate::sync::erasing(&self.conn, key.chat)? {
            return Ok(None);
        }
        get(&self.conn, key)
    }

    /// Every use of this content.
    pub fn uses_of_file(&self, hash: BlobHash) -> Result<Vec<FileRow>> {
        let mut stmt = self.conn.prepare(VISIBLE_OF)?;
        Ok(stmt
            .query_map([hash.as_bytes()], file_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Grows with changes to files and shared folders, including choices
    /// such as which list the person has seen.
    pub fn watch_files(&self) -> tokio::sync::watch::Receiver<u64> {
        self.wakes.files.subscribe()
    }

    /// What writes nothing is not committed. The disk could refuse that
    /// although there is nothing to save, or it would look as if it worked.
    pub(crate) fn files_tx<T>(
        &mut self,
        run: impl FnOnce(&Connection) -> Result<(T, bool)>,
    ) -> Result<T> {
        let tx = self.conn.transaction()?;
        let (result, changed) = run(&tx)?;
        if tx.wrote() {
            self.wakes.commit(tx)?;
            if changed {
                self.wakes.files_changed();
            }
        }
        Ok(result)
    }

    /// The number of a file that a person has just chosen. They wait in this
    /// order, however long each takes to read. The person removes it by its
    /// number, so none is given out twice while the app runs.
    pub fn next_draft_file(&mut self) -> Result<u32> {
        let free: u32 = self.conn.query_row(
            "SELECT coalesce(max(part)+1,0) FROM files WHERE item=x''",
            [],
            |r| r.get(0),
        )?;
        let number = free.max(self.next_draft_file);
        self.next_draft_file = number.checked_add(1).context("too many files")?;
        self.chosen_files.insert(number);
        Ok(number)
    }

    /// A chosen file waits for its message, at its own place or in the store.
    /// Call this once its bytes, or the check values for them, are durable.
    /// False if the person has left it out meanwhile.
    pub fn add_draft_file(
        &mut self,
        part: u32,
        chat: AudienceId,
        feature: FeatureLabel,
        file: &FileRef,
        chosen: Chosen,
    ) -> Result<bool> {
        if !self.chosen_files.remove(&part) {
            return Ok(false);
        }
        let Chosen {
            place,
            original,
            at,
        } = chosen;
        let sent = self.sent_uses(file.hash)?;
        let waits = self.files_tx(|db| {
            let mut stmt = db.prepare("SELECT part FROM files WHERE item=x''")?;
            let waits = stmt.query_map([], |r| r.get(0))?;
            let waits: BTreeSet<u32> = waits.collect::<rusqlite::Result<_>>()?;
            let key = FileKey {
                chat,
                feature,
                item: Vec::new(),
                part,
            };
            put(db, &key, file)?;
            take(db, file, at.as_ref(), &sent)?;
            if let Some(place) = place {
                db.execute(
                    "UPDATE files SET place=?2 WHERE item=x'' AND part=?1",
                    params![part, place.tag()],
                )?;
            }
            Ok((waits, true))
        })?;
        self.originals.retain(|number, _| waits.contains(number));
        if let Some(original) = original {
            self.originals.insert(part, original);
        }
        Ok(true)
    }

    /// The uses of this content in which this device named it itself. Only
    /// there may it be given: anybody can name a hash.
    fn sent_uses(&self, hash: BlobHash) -> Result<Vec<FileKey>> {
        let id = self
            .conn
            .query_row("SELECT id FROM this_device", [], |r| r.get(0));
        let Some(local) = id.optional()?.map(DeviceId::from_bytes) else {
            return Ok(Vec::new());
        };
        let mut reader = crate::effective::Statements::new(&self.conn);
        let mut sent = Vec::new();
        for FileRow { key, .. } in self.uses_of_file(hash)? {
            if key.item.is_empty() {
                continue;
            }
            let history = reader.load(&self.registry, key.chat, key.feature, &key.item, None)?;
            let shown =
                history.project(&self.registry, key.feature, &key.item, self.local_author());
            let shown = shown.ok().flatten();
            if shown
                .and_then(|shown| shown.named_by.get(&hash).copied())
                .is_some_and(|by| by.device == local)
            {
                sent.push(key);
            }
        }
        Ok(sent)
    }

    /// A waiting file and what is remembered of its original.
    pub fn draft_original(&self, number: u32) -> Result<Option<(FileRef, Original)>> {
        let row = self.files()?.into_iter();
        let mut row = row.filter(|r| r.bytes == Bytes::Draft && r.key.part == number);
        let known = self.originals.get(&number).cloned();
        Ok(row.next().map(|row| row.file).zip(known))
    }

    /// It cannot be sent any more.
    pub fn forget_original(&mut self, number: u32) {
        if self.originals.remove(&number).is_some() {
            self.wakes.files_changed();
        }
    }

    /// `file` waits instead of the one with the content `old`, under the same
    /// number and at the same place. False if that one is gone. Call this once
    /// the bytes are durable.
    pub fn exchange_draft_file(
        &mut self,
        number: u32,
        old: BlobHash,
        file: &FileRef,
        place: PlaceData,
        at: Option<&OwnPath>,
    ) -> Result<bool> {
        let sent = self.sent_uses(file.hash)?;
        self.files_tx(|db| {
            let changed = db.execute(
                "UPDATE files SET hash=?3,size=?4,width=?5,height=?6,place=?7
                 WHERE item=x'' AND part=?1 AND hash=?2",
                params![
                    number,
                    old.as_bytes(),
                    file.hash.as_bytes(),
                    i64::try_from(file.size)?,
                    file.shape.map(|s| s.0),
                    file.shape.map(|s| s.1),
                    place.tag()
                ],
            )? > 0;
            if changed {
                take(db, file, at, &sent)?;
            }
            Ok((changed, changed))
        })
    }

    /// Also one that is still being read.
    pub fn remove_draft_file(&mut self, number: u32) -> Result<()> {
        self.chosen_files.remove(&number);
        self.files_tx(|db| {
            let removed = db.execute("DELETE FROM files WHERE item=x'' AND part=?1", [number])?;
            Ok(((), removed > 0))
        })?;
        self.originals.remove(&number);
        Ok(())
    }

    /// The person wants to see this file, or to save it. `disk` is where the
    /// disk of a chosen folder begins now, or None if nothing is there.
    pub fn want_file(
        &mut self,
        key: &FileKey,
        to: Option<&SaveTo>,
        disk: Option<&str>,
    ) -> Result<Asked> {
        let Some(file) = self.named_file(key)? else {
            return Ok(Asked::NotFound);
        };
        self.files_tx(|db| Ok((Asked::Done, want(db, key, &file, to, disk)?)))
    }

    /// The person plays this. Until `stop_watching` it is wanted like any other
    /// file. If they want it for more, that stays so.
    pub fn watch_file(&mut self, key: &FileKey) -> Result<Asked> {
        let Some(file) = self.named_file(key)? else {
            return Ok(Asked::NotFound);
        };
        self.files_tx(|db| Ok((Asked::Done, watch(db, key, &file)?)))
    }

    /// Only these films are open now. What was wanted for watching another one
    /// is wanted no more, unless all of it is here. The answer names those files.
    pub fn stop_watching(&mut self, open: &[FileKey]) -> Result<Vec<(FileKey, BlobHash)>> {
        Ok(self
            .stop_watching_with_sizes(open)?
            .into_iter()
            .map(|(key, hash, _)| (key, hash))
            .collect())
    }

    /// Return the size from the same row before it goes. A replacement
    /// folder list may not yet have reached this device.
    pub fn stop_watching_with_sizes(
        &mut self,
        open: &[FileKey],
    ) -> Result<Vec<(FileKey, BlobHash, u64)>> {
        let mut rows = only_watched(&self.conn)?;
        // A complete film that only lies in place can still move. Keep
        // its mark so that the move cannot turn Play into a Download.
        rows.retain(|row| row.stored || row.lies != Some(PathState::There) || unfinished(row));
        // A folder film keeps its name long after it was last watched.
        // Only unfinished ones need that name to tell us to stop loading.
        for film in self.folder_films()? {
            rows.extend(get(&self.conn, &film)?.filter(unfinished));
        }
        rows.retain(|row| !open.contains(&row.key));
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        self.files_tx(|db| {
            let mut changed = false;
            for row in &rows {
                if unfinished(row) {
                    changed |= end_watch(db, &row.key)?;
                } else {
                    unmark(db, &row.key)?;
                    if row.stored {
                        // So a small limit does not take it before older ones.
                        touch(db, row.file.hash)?;
                    }
                }
            }
            Ok(((), changed))
        })?;
        rows.retain(unfinished);
        Ok(rows
            .into_iter()
            .map(|row| (row.key, row.file.hash, row.file.size))
            .collect())
    }

    /// Where Lalia saves files by itself, now or earlier. Nothing in there is
    /// ever shared.
    pub fn download_folders(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT path FROM download_folders")?;
        let paths = stmt.query_map([], |r| r.get(0))?;
        Ok(paths.collect::<rusqlite::Result<_>>()?)
    }

    /// Where the disk of a folder began when the person chose it.
    pub fn chosen_disk(&self, path: &str) -> Result<Option<String>> {
        let sql = "SELECT disk FROM chosen_folders WHERE path=?1";
        let disk = self.conn.query_row(sql, [path], |r| r.get(0)).optional()?;
        Ok(disk.flatten())
    }

    pub fn add_download_folder(&mut self, path: &str) -> Result<()> {
        self.files_tx(|db| Ok((add_download_folder(db, path)?, false)))
    }

    /// The person has just seen this content.
    pub fn file_shown(&mut self, hash: BlobHash) -> Result<()> {
        self.files_tx(|db| Ok((touch(db, hash)?, false)))
    }

    /// How much room files may take on this device. None: as much as there is.
    pub fn file_limit(&self) -> Result<Option<u64>> {
        if self.conn.house {
            return Ok(None);
        }
        let Some(saved) = crate::meta::read(&self.conn, FILE_LIMIT_KEY)? else {
            return Ok(Some(FILE_LIMIT));
        };
        Ok(Some(u64::from_be_bytes(saved)).filter(|&n| n != u64::MAX))
    }

    pub fn set_file_limit(&mut self, limit: Option<u64>) -> Result<()> {
        let limit = limit.unwrap_or(u64::MAX).to_be_bytes();
        self.files_tx(|db| Ok((crate::meta::save(db, FILE_LIMIT_KEY, &limit)?, true)))
    }

    /// What this device keeps because it sent or chose it. The limit does not
    /// count it.
    pub fn own_files(&self) -> Result<u64> {
        let contents = contents(&self.conn, &BTreeSet::new())?;
        let own = contents.values().filter(|c| c.own);
        Ok(own.filter_map(|c| c.held).sum())
    }

    /// Contents that were unknown when first found in the store. Until every
    /// chat has caught up, a message may come that shows one to be an own file.
    pub fn strays(&self) -> Result<BTreeSet<BlobHash>> {
        hashes(&self.conn, "SELECT hash FROM strays")
    }

    /// The room that `collect_files` could make.
    pub fn files_may_go(&self, in_use: &BTreeSet<BlobHash>) -> Result<u64> {
        self.files_may_go_with_parts(in_use, &[])
    }

    /// Include the stored pieces of recently closed films, as in collection.
    pub fn files_may_go_with_parts(
        &self,
        in_use: &BTreeSet<BlobHash>,
        parts: &[(BlobHash, u64)],
    ) -> Result<u64> {
        let limit = self.file_limit()?;
        if limit.is_none() && parts.is_empty() {
            return Ok(0);
        }
        let contents = contents(&self.conn, in_use)?;
        Ok(limit
            .map_or_else(Vec::new, |_| may_go(&contents))
            .into_iter()
            .chain(partials(&contents, in_use, parts))
            .map(|c| c.1)
            .sum())
    }

    /// What must stay for a person who watches or waits for these. A chat that
    /// this device may not read any more keeps nothing, whoever watches.
    pub fn watched_files(&self, keys: &[FileKey]) -> Result<BTreeSet<BlobHash>> {
        let rows = keys.iter().map(|key| get(&self.conn, key));
        let rows = rows.filter_map(Result::transpose);
        let kept = rows.filter(|row| !matches!(row, Ok(r) if r.bytes == Bytes::Barred));
        kept.map(|row| Ok(row?.file.hash)).collect()
    }

    /// Decide what the file store keeps. `limit` is for all contents together
    /// that may go; without one nothing that is here is given up. `missing` is the room that
    /// a wanted file still needs: if it cannot be made, nothing goes for it.
    /// What is `in_use` stays. A stray that is not is forgotten as one: from
    /// then on it stays only if a row names it. So only one place builds this
    /// set, and it names all strays until everything has caught up.
    ///
    /// The bytes of `given_up` may be deleted from now on. Call `files_deleted`
    /// when they are.
    pub fn collect_files(
        &mut self,
        limit: Option<u64>,
        missing: u64,
        in_use: &BTreeSet<BlobHash>,
    ) -> Result<Collected> {
        self.collect_files_with_parts(limit, missing, in_use, &[])
    }

    /// As `collect_files`, with the bytes actually held for unfinished
    /// films in close order. Give these up before any complete file. Even
    /// with no limit they can make room for something the person wants.
    pub fn collect_files_with_parts(
        &mut self,
        limit: Option<u64>,
        missing: u64,
        in_use: &BTreeSet<BlobHash>,
        parts: &[(BlobHash, u64)],
    ) -> Result<Collected> {
        let mut contents = contents(&self.conn, in_use)?;
        let mut parts = partials(&contents, in_use, parts);
        let may_go = limit.map_or_else(Vec::new, |_| may_go(&contents));
        let all: u64 = may_go.iter().chain(&parts).map(|&(_, size)| size).sum();
        // One that is larger than the limit would go while it is shown.
        let shown = contents.iter().max_by_key(|(_, c)| c.asked);
        let shown = shown.filter(|(_, c)| c.asked > 0 && c.readable);
        let alone = shown.and_then(|(&hash, c)| {
            let size = c.held?;
            (!c.stays && size > limit?).then_some((hash, size))
        });
        let counted = all - alone.map_or(0, |(_, size)| size);
        let mut over = limit.map_or(0, |limit| counted.saturating_sub(limit));
        let mut room = if missing <= all { missing } else { 0 };
        // Only complete files go through `goes`: it also removes rows.
        parts.retain(|&(_, size)| {
            if room == 0 && over == 0 {
                return true;
            }
            room = room.saturating_sub(size);
            over = over.saturating_sub(size);
            false
        });
        let goes = may_go.into_iter().filter(|&content| {
            let counts = Some(content) != alone;
            let goes = room > 0 || over > 0 && counts;
            if goes {
                room = room.saturating_sub(content.1);
            }
            if goes && counts {
                over = over.saturating_sub(content.1);
            }
            goes
        });
        let goes: Vec<_> = goes.map(|(hash, _)| hash).collect();
        // The store need not keep anything for a mere note, and it stays.
        let notes = contents.iter().filter(|(_, c)| c.noted && c.held.is_none());
        let notes: BTreeSet<_> = notes.map(|(&hash, _)| hash).collect();
        contents.retain(|hash, c| c.named && !goes.contains(hash));
        let mut keep: BTreeSet<_> = contents.into_keys().collect();
        keep.extend(in_use);
        keep.extend(parts.into_iter().map(|(hash, _)| hash));
        // What lies elsewhere keeps its lines: it can come back there.
        let mut given_up = hashes(
            &self.conn,
            "SELECT DISTINCT hash FROM file_bytes b
             WHERE whole OR NOT EXISTS(SELECT 1 FROM own_paths p WHERE p.hash=b.hash)",
        )?;
        given_up.retain(|hash| !notes.contains(hash));
        let forgotten: Vec<_> = self.strays()?.difference(in_use).copied().collect();
        given_up.extend(&forgotten);
        given_up.retain(|hash| !keep.contains(hash));
        // Mostly there is nothing to write.
        if !given_up.is_empty() || !forgotten.is_empty() {
            self.files_tx(|db| {
                for hash in &goes {
                    let id = [hash.as_bytes()];
                    // A copy that waits for a right is made when that comes back.
                    if !has_path(db, *hash)? {
                        db.execute("DELETE FROM files WHERE hash=?1 AND folder IS NULL", id)?;
                    }
                    let sql =
                        "UPDATE files SET saved=1 WHERE hash=?1 AND (saved OR folder IS NULL)";
                    db.execute(sql, id)?;
                }
                for hash in &given_up {
                    // The lines say until the bytes are gone that this table
                    // has let them go.
                    let id = [hash.as_bytes()];
                    db.execute("UPDATE file_bytes SET whole=0 WHERE hash=?1", id)?;
                }
                for hash in &forgotten {
                    forget_stray(db, *hash)?;
                }
                Ok(((), !goes.is_empty()))
            })?;
        }
        Ok(Collected { keep, given_up })
    }

    /// The store has deleted these, so it is forgotten how they came, unless a
    /// row needs the note. An own message can have come back meanwhile.
    pub fn files_deleted(&mut self, gone: &BTreeSet<BlobHash>) -> Result<()> {
        if gone.is_empty() {
            return Ok(());
        }
        self.files_tx(|db| {
            for hash in gone {
                let id = [hash.as_bytes()];
                if has_path(db, *hash)? {
                    continue;
                }
                let sql = concat!(
                    "DELETE FROM file_bytes WHERE hash=?1 AND NOT whole
                        AND NOT EXISTS(SELECT 1 FROM files f WHERE f.hash=?1 AND ",
                    needs_note!(),
                    ")"
                );
                db.execute(sql, id)?;
            }
            Ok(((), false))
        })
    }

    /// Only the store says which bytes are here. A draft or a returning
    /// message may have written a full line since we found a stray. That
    /// does not end the wait for the other messages, even across a restart.
    pub fn set_stored_files(&mut self, stored: &[(BlobHash, u64)]) -> Result<bool> {
        self.files_tx(|db| {
            db.execute("DELETE FROM strays", [])?;
            let mut check = db.prepare(
                "INSERT OR IGNORE INTO strays(hash,size) SELECT ?1,?2
                 WHERE NOT EXISTS(SELECT 1 FROM file_bytes WHERE hash=?1 AND reached=?2)
                    OR EXISTS(SELECT 1 FROM pending_strays WHERE hash=?1 AND size=?2)",
            )?;
            for (hash, size) in stored {
                check.execute(params![hash.as_bytes(), i64::try_from(*size)?])?;
            }
            db.execute(
                "DELETE FROM pending_strays WHERE NOT EXISTS
                 (SELECT 1 FROM strays s WHERE s.hash=pending_strays.hash AND s.size=pending_strays.size)",
                [],
            )?;
            db.execute(
                "INSERT OR IGNORE INTO pending_strays(hash,size) SELECT hash,size FROM strays",
                [],
            )?;
            let any = db.prepare("SELECT 1 FROM strays")?.exists([])?;
            Ok((any, false))
        })
    }

    /// Look for items that name a stray, from `after` on. The answer is where
    /// the next page begins. Later items are looked at when they are saved.
    pub fn find_stray_files(&mut self, after: ItemPlace) -> Result<Option<ItemPlace>> {
        let local_author = self.local_author();
        let tx = self.conn.transaction()?;
        let (page, next) = crate::ordinary::all_items(&tx, after, STRAY_PAGE)?;
        let mut reader = crate::effective::Statements::new(&tx);
        let mut found = false;
        let (new, replaced) = (BTreeSet::new(), BTreeSet::new());
        for (chat, feature, item) in &page {
            let history = reader.load(&self.registry, *chat, *feature, item, None)?;
            let shown = history.project(&self.registry, *feature, item, local_author);
            if let Ok(Some(shown)) = shown {
                found |= find_strays(&tx, *chat, *feature, item, &shown, &new, &replaced)?;
            }
        }
        drop(reader);
        if tx.wrote() {
            self.wakes.commit(tx)?;
        }
        if found {
            self.wakes.files_changed();
        }
        Ok(next)
    }

    /// The file as its item names it, whether or not it was ever asked for.
    /// None if the item is not here, or this device may not read it.
    pub fn named_file(&self, key: &FileKey) -> Result<Option<FileRef>> {
        if crate::sync::erasing(&self.conn, key.chat)? {
            return Ok(None);
        }
        named(&self.conn, &self.registry, self.local_author(), key)
    }

    /// Stop fetching and saving. Bytes that are here stay.
    pub fn cancel_file(&mut self, key: &FileKey) -> Result<()> {
        self.files_tx(|db| {
            let Some(row) = get(db, key)? else {
                return Ok(((), false));
            };
            if let Some(file) = FolderUse::of(key) {
                if matches!(row.save, Save::Done { .. }) {
                    return Ok(((), false));
                }
                crate::folders::skip(db, &file)?;
                return Ok(((), remove(db, key)?));
            }
            let lies = has_path(db, row.file.hash)?;
            let changed = match (row.bytes, &row.save) {
                // The copy outside is not touched, so its place stays known.
                (Bytes::Wanted, Save::Done { .. }) => set_saved(db, key, SAVED)?,
                (Bytes::Wanted, _) if !lies => remove(db, key)?,
                (Bytes::Wanted, _) | (_, Save::Asked { .. }) => set_save(db, key, None, lies)?,
                _ => false,
            };
            Ok(((), changed))
        })
    }

    /// How many bytes from the start of a file have come through this chat, in
    /// this attempt or in earlier ones. Those from another chat prove nothing
    /// here.
    pub fn file_reached(&self, chat: AudienceId, hash: BlobHash) -> Result<u64> {
        let reached: Option<i64> = self
            .conn
            .query_row(
                "SELECT reached FROM file_bytes WHERE hash=?1 AND chat=?2",
                params![hash.as_bytes(), chat.as_bytes()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(reached.map(u64::try_from).transpose()?.unwrap_or_default())
    }

    pub fn set_file_reached(&mut self, chat: AudienceId, hash: BlobHash, to: u64) -> Result<()> {
        let mut fault = std::mem::take(&mut self.fault.reached);
        let noted = self.files_tx(|db| {
            db.execute(
                "INSERT INTO file_bytes(hash,chat,reached,whole) VALUES(?1,?2,?3,0)
                 ON CONFLICT(hash,chat) DO UPDATE SET reached=max(reached,excluded.reached)",
                params![hash.as_bytes(), chat.as_bytes(), i64::try_from(to)?],
            )?;
            fault.check()?;
            Ok(((), false))
        });
        self.fault.reached = fault;
        noted
    }

    /// The complete, durable bytes of a file came through this chat.
    pub fn file_arrived(&mut self, chat: AudienceId, hash: BlobHash, size: u64) -> Result<()> {
        let mut fault = std::mem::take(&mut self.fault.file);
        let noted = self.files_tx(|db| {
            hold(db, hash, size, Some(chat))?;
            crate::house::received(db, hash, size)?;
            fault.check()?;
            Ok(((), true))
        });
        self.fault.file = fault;
        noted
    }

    /// The store has all of these bytes. They count if it is known how they
    /// came: a chat gave them to the end, or they are from this disk. If not,
    /// the file stays wanted, and whoever gives it again shows the way.
    pub fn file_found(&mut self, hash: BlobHash, size: u64) -> Result<()> {
        self.files_tx(|db| {
            let known = db.execute(
                "UPDATE file_bytes SET whole=1 WHERE hash=?1 AND reached=?2",
                params![hash.as_bytes(), i64::try_from(size)?],
            )?;
            crate::house::received(db, hash, size)?;
            Ok(((), known > 0))
        })
    }

    /// The store does not have these bytes, whatever was noted. The chats that
    /// showed them to this device stay noted while a row still needs them: if
    /// the bytes come back, they are offered there again. Nobody can give a file
    /// that waited in the message field, so it goes.
    pub fn file_lost(&mut self, hash: BlobHash) -> Result<()> {
        self.files_tx(|db| {
            forget_stray(db, hash)?;
            crate::house::lost(db, hash)?;
            let hash = [hash.as_bytes()];
            db.execute("UPDATE file_bytes SET whole=0 WHERE hash=?1", hash)?;
            let sql = "DELETE FROM files WHERE hash=?1 AND item=x''
                 AND NOT EXISTS(SELECT 1 FROM own_paths p WHERE p.hash=files.hash AND p.size=files.size)";
            db.execute(sql, hash)?;
            Ok(((), true))
        })
    }

    /// Where files of the person with this content lie or lay, the best first.
    pub fn own_paths(&self, hash: BlobHash) -> Result<Vec<(OwnPath, PathState)>> {
        let mut stmt = self.conn.prepare(
            "SELECT path,disk,size,time,state FROM own_paths WHERE hash=?1 ORDER BY state,path",
        )?;
        let rows = stmt.query_map([hash.as_bytes()], |r| {
            let state = r.get(4)?;
            let at = OwnPath {
                path: r.get(0)?,
                disk: r.get(1)?,
                size: read_u64(r, 2)?,
                time: r.get(3)?,
            };
            let state = PathState::from_tag(state)
                .ok_or(rusqlite::Error::IntegralValueOutOfRange(4, state))?;
            Ok((at, state))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A file outside Lalia that a message of this device names next. Call
    /// this once its check values are durable.
    pub fn add_own_path(&mut self, file: &FileRef, at: &OwnPath) -> Result<()> {
        let sent = self.sent_uses(file.hash)?;
        self.files_tx(|db| Ok((take(db, file, Some(at), &sent)?, true)))
    }

    /// Forget where files lie that neither a message nor an own shared folder
    /// names any more. The others still need
    /// their check values.
    pub fn forget_paths(&mut self) -> Result<BTreeSet<BlobHash>> {
        let mut named = hashes(&self.conn, "SELECT DISTINCT hash FROM files")?;
        let shared = "SELECT DISTINCT hash FROM shared_files WHERE hash IS NOT NULL";
        named.extend(hashes(&self.conn, shared)?);
        let gone: Vec<_> = self
            .contents_with_paths()?
            .difference(&named)
            .copied()
            .collect();
        if !gone.is_empty() {
            self.files_tx(|db| {
                for hash in &gone {
                    db.execute("DELETE FROM own_paths WHERE hash=?1", [hash.as_bytes()])?;
                }
                Ok(((), false))
            })?;
        }
        self.contents_with_paths()
    }

    pub fn contents_with_paths(&self) -> Result<BTreeSet<BlobHash>> {
        hashes(&self.conn, "SELECT DISTINCT hash FROM own_paths")
    }

    /// Contents that lay on this disk and were not there at the last look.
    pub fn missing_on(&self, disk: &str) -> Result<BTreeSet<BlobHash>> {
        let sql = "SELECT DISTINCT hash FROM own_paths WHERE disk=?1 AND state<>1";
        let mut stmt = self.conn.prepare(sql)?;
        let found = stmt.query_map([disk], |r| Ok(BlobHash::from_bytes(r.get(0)?)))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// What a look has found. True if that is news.
    pub fn path_seen(
        &mut self,
        hash: BlobHash,
        path: &str,
        state: PathState,
        open: &[FileKey],
    ) -> Result<bool> {
        self.files_tx(|db| {
            let changed = set_path_state(db, hash, path, state)?;
            if changed && state != PathState::There {
                // End a closed Play before anybody can see a new wish.
                for row in uses_of_file(db, hash)?.into_iter().filter(unfinished) {
                    let key = &row.key;
                    if !open.contains(key)
                        && (crate::folders::film_of(key).is_some() || watch_marked(db, key)?)
                    {
                        end_watch(db, key)?;
                    }
                }
            }
            Ok((changed, changed))
        })
    }

    /// Other devices of these chats have got all of it from here.
    pub fn file_given(&mut self, hash: BlobHash, chats: &[AudienceId]) -> Result<()> {
        self.files_tx(|db| {
            let sql = "UPDATE file_bytes SET given=1 WHERE hash=?1 AND chat=?2 AND NOT given";
            let mut changed = 0;
            for chat in chats {
                changed += db.execute(sql, [hash.as_bytes().as_slice(), chat.as_bytes()])?;
            }
            Ok(((), changed > 0))
        })
    }

    /// Commit the name before the file gets it. False if the person has
    /// changed their mind, or may not read the chat any more. They asked for it
    /// in `asked`, and it goes to `folder`, which may lie deeper.
    pub fn name_saved_file(
        &mut self,
        key: &FileKey,
        asked: &str,
        folder: &str,
        name: &str,
    ) -> Result<bool> {
        self.save_step(key, asked, folder, name, false)
    }

    /// Lalia is about to write an unfinished copy there. Only what is noted
    /// here is ever removed from a folder of the person. `disk` is where the
    /// disk of its folder begins now.
    pub fn begin_copy(&mut self, path: &str, disk: Option<&str>) -> Result<()> {
        self.files_tx(|db| {
            let sql = "INSERT INTO copy_parts(path,disk) VALUES(?1,?2)
                 ON CONFLICT DO UPDATE SET disk=excluded.disk";
            db.execute(sql, params![path, disk])?;
            Ok(((), false))
        })
    }

    /// Nothing unfinished lies there any more.
    pub fn end_copy(&mut self, path: &str) -> Result<()> {
        self.files_tx(|db| {
            db.execute("DELETE FROM copy_parts WHERE path=?1", [path])?;
            Ok(((), false))
        })
    }

    /// Where unfinished copies may lie, each with its disk.
    pub fn begun_copies(&self) -> Result<Vec<(String, Option<String>)>> {
        let mut stmt = self.conn.prepare("SELECT path,disk FROM copy_parts")?;
        let parts = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(parts.collect::<rusqlite::Result<_>>()?)
    }

    /// The copy is durable under this name. False if the person has cancelled
    /// it since the name was committed, or wants it elsewhere. A message that
    /// went meanwhile takes no saved copy with it.
    pub fn file_saved(&mut self, key: &FileKey, folder: &str, name: &str) -> Result<bool> {
        if self.save_step(key, folder, folder, name, true)? {
            return Ok(true);
        }
        // A file of a shared folder loses its row here only by a click: what is
        // being saved keeps it when the folder ends (`leave_share`).
        Ok(self.file(key)?.is_none() && FolderUse::of(key).is_none())
    }

    fn save_step(
        &mut self,
        key: &FileKey,
        from: &str,
        folder: &str,
        name: &str,
        done: bool,
    ) -> Result<bool> {
        self.files_tx(|db| {
            let asked = get(db, key)?.is_some_and(|row| {
                (done || row.bytes.may_be_read())
                    && matches!(&row.save, Save::Asked { folder: f, name: n }
                        if f == from && (!done || n.as_deref() == Some(name)))
            });
            if asked {
                set_save(db, key, Some((folder, name)), done)?;
            }
            Ok((asked, asked))
        })
    }
}

fn add_download_folder(db: &Connection, path: &str) -> Result<()> {
    let sql = "INSERT OR IGNORE INTO download_folders(path) VALUES(?1)";
    db.execute(sql, [path])?;
    Ok(())
}

/// Whether this changes a row. An own folder is known from the same commit
/// on, so that its first save finds it, also after a restart.
fn want(
    db: &Connection,
    key: &FileKey,
    file: &FileRef,
    to: Option<&SaveTo>,
    disk: Option<&str>,
) -> Result<bool> {
    unmark(db, key)?;
    let new = get(db, key)?.is_none();
    if new {
        put(db, key, file)?;
    }
    let changed = match to {
        Some(SaveTo { folder, is_own }) => {
            if *is_own {
                add_download_folder(db, folder)?;
            } else {
                db.execute(
                    "INSERT INTO chosen_folders(path,disk) VALUES(?1,?2)
                     ON CONFLICT DO UPDATE SET disk=excluded.disk",
                    params![folder, disk],
                )?;
            }
            db.execute(
                "UPDATE files SET folder=?5,target=NULL,saved=0
                 WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4
                   AND (saved OR folder IS NOT ?5)",
                params![
                    key.chat.as_bytes(),
                    key.feature.to_tag(),
                    key.item,
                    key.part,
                    folder
                ],
            )? > 0
        }
        None => {
            get(db, key)?.is_some_and(|row| row.bytes == Bytes::Gone)
                && set_saved(db, key, SAVED_AND_ASKED)?
        }
    };
    touch(db, file.hash)?;
    Ok(new || changed)
}

/// The same as `want`, but only as long as somebody plays it, unless it was
/// wanted before.
fn watch(db: &Connection, key: &FileKey, file: &FileRef) -> Result<bool> {
    let marked = watch_marked(db, key)?;
    let before = get(db, key)?;
    let changed = want(db, key, file, None, None)?;
    if marked || before.is_none_or(|row| row.bytes == Bytes::Gone) {
        for sql in [
            "UPDATE files SET asked=0 WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4",
            "INSERT OR IGNORE INTO only_watched VALUES(?1,?2,?3,?4)",
        ] {
            db.execute(
                sql,
                params![
                    key.chat.as_bytes(),
                    key.feature.to_tag(),
                    key.item,
                    key.part
                ],
            )?;
        }
    }
    Ok(changed)
}

/// The person wants a copy in this folder.
pub(crate) fn ask_save(db: &Connection, key: &FileKey, folder: &str) -> Result<()> {
    db.execute(
        "UPDATE files SET folder=?5,target=NULL,saved=0
         WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4",
        params![
            key.chat.as_bytes(),
            key.feature.to_tag(),
            key.item,
            key.part,
            folder
        ],
    )?;
    Ok(())
}

fn set_saved(db: &Connection, key: &FileKey, saved: i64) -> Result<bool> {
    let changed = db.execute(
        "UPDATE files SET saved=?5 WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4",
        params![
            key.chat.as_bytes(),
            key.feature.to_tag(),
            key.item,
            key.part,
            saved
        ],
    )?;
    Ok(changed > 0)
}

fn set_save(
    db: &Connection,
    key: &FileKey,
    target: Option<(&str, &str)>,
    done: bool,
) -> Result<bool> {
    let changed = db.execute(
        "UPDATE files SET folder=?5,target=?6,saved=?7
         WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4",
        params![
            key.chat.as_bytes(),
            key.feature.to_tag(),
            key.item,
            key.part,
            target.map(|t| t.0),
            target.map(|t| t.1),
            done
        ],
    )?;
    Ok(changed > 0)
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
