//! What this device wants and keeps of the files that items name
//! (`doc/design/files.md` 3). The bytes themselves live in the file store,
//! which never decides anything.
//!
//! `file_bytes` says which bytes this device holds, and through which chat it
//! got them. What a use may do with them follows from that alone, so it holds
//! for every use, whenever it was made.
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
use crate::db::Connection;
use crate::schema::read_u64;

pub(crate) const TABLE: &str = "CREATE TABLE IF NOT EXISTS files (row INTEGER PRIMARY KEY, chat BLOB NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, part INTEGER NOT NULL, hash BLOB NOT NULL, size INTEGER NOT NULL, name TEXT NOT NULL, folder TEXT, target TEXT, saved INTEGER NOT NULL DEFAULT 0, width INTEGER, height INTEGER, place INTEGER, asked INTEGER NOT NULL DEFAULT 0, UNIQUE(chat, feature, item, part));
         CREATE INDEX IF NOT EXISTS idx_files_hash ON files(hash);
         CREATE TABLE IF NOT EXISTS file_bytes (hash BLOB, chat BLOB, reached INTEGER NOT NULL,
            whole INTEGER NOT NULL, PRIMARY KEY(hash, chat)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS download_folders (path TEXT PRIMARY KEY) WITHOUT ROWID;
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
    pub is_own: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRow {
    pub key: FileKey,
    pub file: FileRef,
    pub bytes: Bytes,
    pub save: Save,
    /// Only while it waits. None if there is nothing to say.
    pub place: Option<PlaceData>,
    /// It waits, and it can still change places with its original.
    pub original_known: bool,
}

/// Where the original of a cleaned picture was, and what it contained. It is
/// kept in memory only and gets into no row, message or log.
#[derive(Clone)]
pub struct Original {
    pub path: std::path::PathBuf,
    pub hash: BlobHash,
    pub size: u64,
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

macro_rules! rows {
    ($which:literal) => {
        concat!(
            "SELECT chat,feature,item,part,hash,size,name,
                CASE WHEN item=x'' THEN 0
                    WHEN NOT EXISTS(SELECT 1 FROM chat_access a WHERE a.chat=files.chat) THEN 4 ELSE
                    (SELECT CASE max(b.whole) WHEN 1 THEN 3-max(b.chat=files.chat)
                        ELSE CASE saved WHEN 1 THEN 5 ELSE 1 END END
                     FROM file_bytes b WHERE b.hash=files.hash AND b.reached=files.size) END,
                folder,target,saved,width,height,place FROM files ",
            $which
        )
    };
}
// `whole` is a fact of the bytes: one line that has it is enough. `reached` is
// a fact of its chat: only a chat that reached the end is `Here`.
const ALL: &str = rows!("ORDER BY row");
const ONE: &str = rows!("WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4");
const OF: &str = rows!("WHERE hash=?1 ORDER BY row");

/// The start of the setting, 10 GB.
pub const FILE_LIMIT: u64 = 10_000_000_000;
const FILE_LIMIT_KEY: &str = "file_limit";

/// `saved`: the copy is there, and the person has asked for the bytes again.
const SAVED_AND_ASKED: i64 = 2;

/// The chat of bytes that came through no chat, but from this disk.
const NO_CHAT: &[u8] = b"";
/// The chat of bytes that an older table does not know the way of.
const UNKNOWN_CHAT: &[u8] = b"?";
/// So many items are read for strays while the database is held.
const STRAY_PAGE: usize = 200;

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
        save,
        place: r.get::<_, Option<i64>>(13)?.and_then(PlaceData::from_tag),
        original_known: false,
    })
}

fn get(db: &Connection, key: &FileKey) -> Result<Option<FileRow>> {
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

/// Replaces a row of the same use.
fn put(db: &Connection, key: &FileKey, file: &FileRef) -> Result<()> {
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

fn remove(db: &Connection, key: &FileKey) -> Result<bool> {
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

/// This device holds all of these bytes. `from` is the chat in which they were
/// received or sent.
fn hold(db: &Connection, hash: BlobHash, size: u64, from: Option<AudienceId>) -> Result<()> {
    let from = from.as_ref().map_or(NO_CHAT, |chat| chat.as_bytes());
    db.execute(
        "INSERT INTO file_bytes(hash,chat,reached,whole) VALUES(?1,?2,?3,1)
         ON CONFLICT(hash,chat) DO UPDATE SET reached=excluded.reached,whole=1",
        params![hash.as_bytes(), from, i64::try_from(size)?],
    )?;
    Ok(())
}

/// What all rows together say of one content.
#[derive(Default)]
struct Content {
    /// Some row needs its bytes, or the part of them that has come.
    named: bool,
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
    let mut stmt = db.prepare(
        "SELECT f.hash,max(f.asked),
            (SELECT max(b.reached) FROM file_bytes b WHERE b.hash=f.hash AND b.whole),
            EXISTS(SELECT 1 FROM file_bytes b WHERE b.hash=f.hash AND b.chat=?1)
         FROM files f GROUP BY f.hash",
    )?;
    let mut rows = stmt.query([NO_CHAT])?;
    while let Some(r) = rows.next()? {
        let hash = BlobHash::from_bytes(r.get(0)?);
        let content = contents.entry(hash).or_default();
        content.asked = r.get(1)?;
        content.held = r.get::<_, Option<i64>>(2)?.map(u64::try_from).transpose()?;
        content.named |= content.held.is_some();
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
         WHERE hash=?1 AND asked<=(SELECT last FROM others)",
        [hash.as_bytes()],
    )?;
    Ok(())
}

fn hashes(db: &Connection, sql: &'static str) -> Result<BTreeSet<BlobHash>> {
    let mut stmt = db.prepare(sql)?;
    let hashes = stmt.query_map([], |r| Ok(BlobHash::from_bytes(r.get(0)?)))?;
    Ok(hashes.collect::<rusqlite::Result<_>>()?)
}

fn is_held(db: &Connection, hash: BlobHash, size: u64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT count(*)>0 FROM file_bytes WHERE hash=?1 AND whole AND reached=?2",
        params![hash.as_bytes(), i64::try_from(size)?],
        |r| r.get(0),
    )?)
}

/// Drop the rows of files that this item no longer names.
pub(crate) fn correct(
    db: &Connection,
    chat: AudienceId,
    feature: FeatureLabel,
    item: &[u8],
    named: &[FileRef],
) -> Result<bool> {
    let mut stmt =
        db.prepare("SELECT part,hash,size FROM files WHERE chat=?1 AND feature=?2 AND item=?3")?;
    let mut rows = stmt.query(params![chat.as_bytes(), feature.to_tag(), item])?;
    let mut gone = Vec::new();
    while let Some(r) = rows.next()? {
        let (part, hash, size) = (r.get::<_, u32>(0)?, r.get(1)?, read_u64(r, 2)?);
        let same = usize::try_from(part)
            .ok()
            .and_then(|part| named.get(part))
            .is_some_and(|f| f.hash == BlobHash::from_bytes(hash) && f.size == size);
        if !same {
            gone.push(part);
        }
    }
    drop(rows);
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
    Ok(!gone.is_empty())
}

/// The store has bytes that this table does not know. An item that names them
/// gets them back. Only if this device named them there itself may it offer them
/// in this chat: anybody can name a hash. A file that this device named itself
/// always gets its row back. If the bytes are gone or leaving, it is wanted, as
/// after every loss. That holds only when the item is `new` here: later the
/// person may have stopped it.
pub(crate) fn find_strays(
    db: &Connection,
    chat: AudienceId,
    feature: FeatureLabel,
    item: &[u8],
    shown: &Projection,
    new: bool,
) -> Result<bool> {
    let mut found = false;
    for (part, file) in (0..).zip(&shown.files) {
        let size = i64::try_from(file.size)?;
        let by = shown.named_by.get(&file.hash);
        let by = by.map(DeviceId::as_bytes);
        let (own, stray): (bool, bool) = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM this_device WHERE id=?3),
                EXISTS(SELECT 1 FROM strays WHERE hash=?1 AND size=?2)",
            params![file.hash.as_bytes(), size, by],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if !stray && !(own && new) {
            continue;
        }
        // Nothing is noted in advance. An own file that is not here only has
        // the line that says whose it is, and that it never goes.
        let whole = stray || is_held(db, file.hash, file.size)?;
        let reached = if whole { size } else { 0 };
        let item = item.to_vec();
        let key = FileKey {
            chat,
            feature,
            item,
            part,
        };
        if get(db, &key)?.is_none() {
            put(db, &key, file)?;
            found = true;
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
                 WHERE excluded.whole AND (reached<>excluded.reached OR NOT whole)",
                params![file.hash.as_bytes(), way, reached, whole],
            )? > 0;
        }
    }
    Ok(found)
}

/// This device sends a new item. It must have what it names. Files that
/// waited in the message field for it stop waiting.
pub(crate) fn sent(
    db: &Connection,
    chat: AudienceId,
    feature: FeatureLabel,
    item: &[u8],
    named: &[FileRef],
) -> Result<bool> {
    for (part, file) in (0..).zip(named) {
        ensure!(
            is_held(db, file.hash, file.size)?,
            "a file of this message is not on this device"
        );
        let item = item.to_vec();
        put(
            db,
            &FileKey {
                chat,
                feature,
                item,
                part,
            },
            file,
        )?;
        hold(db, file.hash, file.size, Some(chat))?;
        db.execute(
            "DELETE FROM files WHERE row=(SELECT min(row) FROM files
             WHERE chat=?1 AND feature=?2 AND item=x'' AND hash=?3 AND size=?4)",
            params![
                chat.as_bytes(),
                feature.to_tag(),
                file.hash.as_bytes(),
                i64::try_from(file.size)?
            ],
        )?;
    }
    Ok(!named.is_empty())
}

impl CoreStore {
    /// Every use of a file, the oldest first.
    pub fn files(&self) -> Result<Vec<FileRow>> {
        let mut stmt = self.conn.prepare(ALL)?;
        let rows = stmt.query_map([], file_row)?;
        rows.map(|row| {
            let mut row = row?;
            row.original_known =
                row.bytes == Bytes::Draft && self.originals.contains_key(&row.key.part);
            Ok(row)
        })
        .collect()
    }

    /// This use of a file, if there is one. `may_be_read` says whether its
    /// bytes may be used.
    pub fn file(&self, key: &FileKey) -> Result<Option<FileRow>> {
        get(&self.conn, key)
    }

    /// Every use of this content.
    pub fn uses_of_file(&self, hash: BlobHash) -> Result<Vec<FileRow>> {
        let mut stmt = self.conn.prepare(OF)?;
        Ok(stmt
            .query_map([hash.as_bytes()], file_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Grows with every change of a row.
    pub fn watch_files(&self) -> tokio::sync::watch::Receiver<u64> {
        self.wakes.files.subscribe()
    }

    fn files_tx<T>(&mut self, run: impl FnOnce(&Connection) -> Result<(T, bool)>) -> Result<T> {
        let tx = self.conn.transaction()?;
        let (result, changed) = run(&tx)?;
        self.wakes.commit(tx)?;
        if changed {
            self.wakes.files_changed();
        }
        Ok(result)
    }

    /// A chosen file waits for its message. Call this once its bytes are durable.
    /// The person removes it by its number, so none is given out twice while
    /// the app runs.
    pub fn add_draft_file(
        &mut self,
        chat: AudienceId,
        feature: FeatureLabel,
        file: &FileRef,
        place: Option<PlaceData>,
        original: Option<Original>,
    ) -> Result<u32> {
        let free: u32 = self.conn.query_row(
            "SELECT coalesce(max(part)+1,0) FROM files WHERE item=x''",
            [],
            |r| r.get(0),
        )?;
        let part = free.max(self.next_draft_file);
        self.next_draft_file = part.checked_add(1).context("too many files")?;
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
            hold(db, file.hash, file.size, None)?;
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
        Ok(part)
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
    ) -> Result<bool> {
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
                hold(db, file.hash, file.size, None)?;
            }
            Ok((changed, changed))
        })
    }

    pub fn remove_draft_file(&mut self, number: u32) -> Result<()> {
        self.files_tx(|db| {
            let removed = db.execute("DELETE FROM files WHERE item=x'' AND part=?1", [number])?;
            Ok(((), removed > 0))
        })?;
        self.originals.remove(&number);
        Ok(())
    }

    /// The person wants to see this file, or to save it.
    pub fn want_file(&mut self, key: &FileKey, to: Option<&SaveTo>) -> Result<Asked> {
        let Some(file) = self.named_file(key)? else {
            return Ok(Asked::NotFound);
        };
        self.files_tx(|db| Ok((Asked::Done, want(db, key, &file, to)?)))
    }

    /// Where Lalia saves files by itself, now or earlier. Nothing in there is
    /// ever shared.
    pub fn download_folders(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT path FROM download_folders")?;
        let paths = stmt.query_map([], |r| r.get(0))?;
        Ok(paths.collect::<rusqlite::Result<_>>()?)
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

    /// Contents of the store that this table never knew in full. Until every
    /// chat has caught up, a message may come that shows one to be an own file.
    pub fn strays(&self) -> Result<BTreeSet<BlobHash>> {
        hashes(&self.conn, "SELECT hash FROM strays")
    }

    /// The room that `collect_files` could make.
    pub fn files_may_go(&self, in_use: &BTreeSet<BlobHash>) -> Result<u64> {
        if self.file_limit()?.is_none() {
            return Ok(0);
        }
        Ok(may_go(&contents(&self.conn, in_use)?)
            .iter()
            .map(|c| c.1)
            .sum())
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
        let mut contents = contents(&self.conn, in_use)?;
        let may_go = limit.map_or_else(Vec::new, |_| may_go(&contents));
        let all: u64 = may_go.iter().map(|&(_, size)| size).sum();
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
        contents.retain(|hash, c| c.named && !goes.contains(hash));
        let mut keep: BTreeSet<_> = contents.into_keys().collect();
        keep.extend(in_use);
        let mut given_up = hashes(&self.conn, "SELECT DISTINCT hash FROM file_bytes")?;
        let forgotten: Vec<_> = self.strays()?.difference(in_use).copied().collect();
        given_up.extend(&forgotten);
        given_up.retain(|hash| !keep.contains(hash));
        // Mostly there is nothing to write.
        if !given_up.is_empty() || !forgotten.is_empty() {
            self.files_tx(|db| {
                for hash in &goes {
                    let id = [hash.as_bytes()];
                    // A copy that waits for a right is made when that comes back.
                    db.execute("DELETE FROM files WHERE hash=?1 AND folder IS NULL", id)?;
                    db.execute("UPDATE files SET saved=1 WHERE hash=?1 AND saved", id)?;
                }
                for hash in &given_up {
                    // The lines say until the bytes are gone that this table
                    // has let them go.
                    let id = [hash.as_bytes()];
                    db.execute("UPDATE file_bytes SET whole=0 WHERE hash=?1", id)?;
                }
                for hash in &forgotten {
                    db.execute("DELETE FROM strays WHERE hash=?1", [hash.as_bytes()])?;
                }
                Ok(((), !goes.is_empty()))
            })?;
        }
        Ok(Collected { keep, given_up })
    }

    /// The store has deleted these, so it is forgotten how they came.
    pub fn files_deleted(&mut self, gone: &BTreeSet<BlobHash>) -> Result<()> {
        if gone.is_empty() {
            return Ok(());
        }
        self.files_tx(|db| {
            for hash in gone {
                let id = [hash.as_bytes()];
                db.execute("DELETE FROM file_bytes WHERE hash=?1 AND NOT whole", id)?;
            }
            Ok(((), false))
        })
    }

    /// The store has these in full. Those that this table never knew in full
    /// are strays until the app ends. True if there are any.
    pub fn set_stored_files(&mut self, stored: &[(BlobHash, u64)]) -> Result<bool> {
        self.files_tx(|db| {
            for (hash, size) in stored {
                db.execute(
                    "INSERT OR IGNORE INTO strays(hash,size) SELECT ?1,?2
                     WHERE NOT EXISTS(SELECT 1 FROM file_bytes WHERE hash=?1 AND reached=?2)",
                    params![hash.as_bytes(), i64::try_from(*size)?],
                )?;
            }
            let any = db.prepare("SELECT 1 FROM strays")?.exists([])?;
            Ok((any, false))
        })
    }

    /// Look for items that name a stray, from the item after `after` on. The
    /// answer is where the next page begins. Later items are looked at when
    /// they are saved.
    pub fn find_stray_files(&mut self, after: i64) -> Result<Option<i64>> {
        let local_author = self.local_author();
        let tx = self.conn.transaction()?;
        let mut stmt = tx.prepare(
            "SELECT row,chat,feature,item FROM items WHERE row>?1 AND is_damage=0
             ORDER BY row LIMIT ?2",
        )?;
        let page = stmt.query_map(params![after, i64::try_from(STRAY_PAGE)?], |r| {
            let chat = AudienceId::from_bytes(r.get(1)?);
            let feature = FeatureLabel::from_tag(r.get(2)?);
            Ok((r.get::<_, i64>(0)?, chat, feature, r.get::<_, Vec<u8>>(3)?))
        })?;
        let page: Vec<_> = page.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let mut reader = crate::effective::Statements::new(&tx);
        let mut found = false;
        for (_, chat, feature, item) in &page {
            let history = reader.load(&self.registry, *chat, *feature, item, None)?;
            let shown = history.project(&self.registry, *feature, item, local_author);
            if let Ok(Some(shown)) = shown {
                found |= find_strays(&tx, *chat, *feature, item, &shown, false)?;
            }
        }
        drop(reader);
        self.wakes.commit(tx)?;
        if found {
            self.wakes.files_changed();
        }
        let last = page.last().map(|item| item.0);
        Ok(last.filter(|_| page.len() == STRAY_PAGE))
    }

    fn named_file(&self, key: &FileKey) -> Result<Option<FileRef>> {
        if key.item.is_empty() || !self.is_readable(key.chat)? {
            return Ok(None);
        }
        let mut reader = crate::effective::Statements::new(&self.conn);
        let history = reader.load(&self.registry, key.chat, key.feature, &key.item, None)?;
        let shown = history.project(&self.registry, key.feature, &key.item, self.local_author());
        let Ok(shown) = shown else { return Ok(None) };
        let part = usize::try_from(key.part)?;
        Ok(shown.and_then(|shown| shown.files.into_iter().nth(part)))
    }

    /// Stop fetching and saving. Bytes that are here stay.
    pub fn cancel_file(&mut self, key: &FileKey) -> Result<()> {
        self.files_tx(|db| {
            let changed = match get(db, key)? {
                // The copy outside is not touched, so its place stays known.
                Some(FileRow {
                    bytes: Bytes::Wanted,
                    save: Save::Done { .. },
                    ..
                }) => set_saved(db, key, 1)?,
                Some(FileRow {
                    bytes: Bytes::Wanted,
                    ..
                }) => remove(db, key)?,
                Some(FileRow {
                    save: Save::Asked { .. },
                    ..
                }) => set_save(db, key, None, false)?,
                Some(_) | None => false,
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
        if !self.fault.file.waits() {
            self.fault.reached.check()?;
        } else if self.fault.notes {
            self.fault.reached.clone().check()?;
        }
        self.files_tx(|db| {
            db.execute(
                "INSERT INTO file_bytes(hash,chat,reached,whole) VALUES(?1,?2,?3,0)
                 ON CONFLICT(hash,chat) DO UPDATE SET reached=max(reached,excluded.reached)",
                params![hash.as_bytes(), chat.as_bytes(), i64::try_from(to)?],
            )?;
            Ok(((), false))
        })
    }

    /// The complete, durable bytes of a file came through this chat.
    pub fn file_arrived(&mut self, chat: AudienceId, hash: BlobHash, size: u64) -> Result<()> {
        let mut fault = std::mem::take(&mut self.fault.file);
        let noted = self.files_tx(|db| {
            hold(db, hash, size, Some(chat))?;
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
            Ok(((), known > 0))
        })
    }

    /// The store does not have these bytes, whatever was noted. The chats that
    /// showed them to this device stay noted while a row still needs them: if
    /// the bytes come back, they are offered there again. Nobody can give a file
    /// that waited in the message field, so it goes.
    pub fn file_lost(&mut self, hash: BlobHash) -> Result<()> {
        self.files_tx(|db| {
            let hash = [hash.as_bytes()];
            db.execute("UPDATE file_bytes SET whole=0 WHERE hash=?1", hash)?;
            db.execute("DELETE FROM strays WHERE hash=?1", hash)?;
            db.execute("DELETE FROM files WHERE hash=?1 AND item=x''", hash)?;
            Ok(((), true))
        })
    }

    /// Commit the name before the file gets it. False if the person has
    /// changed their mind, or may not read the chat any more.
    pub fn name_saved_file(&mut self, key: &FileKey, folder: &str, name: &str) -> Result<bool> {
        self.save_step(key, folder, name, false)
    }

    /// The copy is durable under this name.
    pub fn file_saved(&mut self, key: &FileKey, folder: &str, name: &str) -> Result<bool> {
        self.save_step(key, folder, name, true)
    }

    fn save_step(&mut self, key: &FileKey, folder: &str, name: &str, done: bool) -> Result<bool> {
        self.files_tx(|db| {
            let asked = get(db, key)?.is_some_and(|row| {
                (done || row.bytes.may_be_read())
                    && matches!(&row.save, Save::Asked { folder: f, name: n }
                        if f == folder && (!done || n.as_deref() == Some(name)))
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
fn want(db: &Connection, key: &FileKey, file: &FileRef, to: Option<&SaveTo>) -> Result<bool> {
    let new = get(db, key)?.is_none();
    if new {
        put(db, key, file)?;
    }
    let changed = match to {
        Some(SaveTo { folder, is_own }) => {
            if *is_own {
                add_download_folder(db, folder)?;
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
