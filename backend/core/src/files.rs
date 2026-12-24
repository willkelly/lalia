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

use anyhow::{Context, Result, ensure};
use lalia_contract::FileRef;
use lalia_proto::ids::{AudienceId, BlobHash};
use lalia_proto::sync_gate::FeatureLabel;
use rusqlite::{OptionalExtension, Row, params};

use crate::CoreStore;
use crate::db::Connection;
use crate::schema::read_u64;

pub(crate) const TABLE: &str = "CREATE TABLE IF NOT EXISTS files (row INTEGER PRIMARY KEY, chat BLOB NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, part INTEGER NOT NULL, hash BLOB NOT NULL, size INTEGER NOT NULL, name TEXT NOT NULL, folder TEXT, target TEXT, saved INTEGER NOT NULL DEFAULT 0, UNIQUE(chat, feature, item, part));
         CREATE INDEX IF NOT EXISTS idx_files_hash ON files(hash);
         CREATE TABLE IF NOT EXISTS file_bytes (hash BLOB, chat BLOB, reached INTEGER NOT NULL,
            whole INTEGER NOT NULL, PRIMARY KEY(hash, chat)) WITHOUT ROWID;";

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
}

impl Bytes {
    /// The one question of everything that reads the bytes for a person: a
    /// picture, a film, a copy to save. What waits in the message field is
    /// this person's own file.
    pub fn may_be_read(self) -> bool {
        matches!(self, Self::Draft | Self::Here | Self::Local)
    }

    fn from_tag(tag: i64) -> Option<Self> {
        Some(match tag {
            0 => Self::Draft,
            1 => Self::Wanted,
            2 => Self::Here,
            3 => Self::Local,
            4 => Self::Barred,
            _ => return None,
        })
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRow {
    pub key: FileKey,
    pub file: FileRef,
    pub bytes: Bytes,
    pub save: Save,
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
                    (SELECT CASE max(b.whole) WHEN 1 THEN 3-max(b.chat=files.chat) ELSE 1 END
                     FROM file_bytes b WHERE b.hash=files.hash AND b.reached=files.size) END,
                folder,target,saved FROM files ",
            $which
        )
    };
}
// `whole` is a fact of the bytes: one line that has it is enough. `reached` is
// a fact of its chat: only a chat that reached the end is `Here`.
const ALL: &str = rows!("ORDER BY row");
const ONE: &str = rows!("WHERE chat=?1 AND feature=?2 AND item=?3 AND part=?4");

/// The place of bytes that came through no chat, but from this disk.
const NO_CHAT: &[u8] = b"";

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
        },
        bytes: Bytes::from_tag(bytes).ok_or(rusqlite::Error::IntegralValueOutOfRange(7, bytes))?,
        save,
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
        "INSERT INTO files(chat,feature,item,part,hash,size,name) VALUES(?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(chat,feature,item,part) DO UPDATE SET
            hash=excluded.hash,size=excluded.size,name=excluded.name,
            folder=NULL,target=NULL,saved=0",
        params![
            key.chat.as_bytes(),
            key.feature.to_tag(),
            key.item,
            key.part,
            file.hash.as_bytes(),
            i64::try_from(file.size)?,
            file.name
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
        Ok(stmt
            .query_map([], file_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// This use of a file, if there is one. `may_be_read` says whether its
    /// bytes may be used.
    pub fn file(&self, key: &FileKey) -> Result<Option<FileRow>> {
        get(&self.conn, key)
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
    ) -> Result<u32> {
        let free: u32 = self.conn.query_row(
            "SELECT coalesce(max(part)+1,0) FROM files WHERE item=x''",
            [],
            |r| r.get(0),
        )?;
        let part = free.max(self.next_draft_file);
        self.next_draft_file = part.checked_add(1).context("too many files")?;
        self.files_tx(|db| {
            let key = FileKey {
                chat,
                feature,
                item: Vec::new(),
                part,
            };
            put(db, &key, file)?;
            hold(db, file.hash, file.size, None)?;
            Ok((part, true))
        })
    }

    pub fn remove_draft_file(&mut self, number: u32) -> Result<()> {
        self.files_tx(|db| {
            let removed = db.execute("DELETE FROM files WHERE item=x'' AND part=?1", [number])?;
            Ok(((), removed > 0))
        })
    }

    /// The person wants to see this file, or to save it in `folder`.
    pub fn want_file(&mut self, key: &FileKey, folder: Option<&str>) -> Result<Asked> {
        let Some(file) = self.named_file(key)? else {
            return Ok(Asked::NotFound);
        };
        self.files_tx(|db| {
            let new = get(db, key)?.is_none();
            if new {
                put(db, key, &file)?;
            }
            let asked = match folder {
                Some(folder) => db.execute(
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
                )?,
                None => 0,
            };
            Ok((Asked::Done, new || asked > 0))
        })
    }

    fn named_file(&self, key: &FileKey) -> Result<Option<FileRef>> {
        if key.item.is_empty() || !self.is_readable(key.chat)? {
            return Ok(None);
        }
        let mut reader = crate::effective::Statements::new(&self.conn);
        let history = reader.load(&self.registry, key.chat, key.feature, &key.item, None)?;
        let shown = history.project(&self.registry, key.feature, &key.item, self.local_author());
        let part = usize::try_from(key.part)?;
        Ok(shown.and_then(|shown| shown.files.into_iter().nth(part)))
    }

    /// Stop fetching and saving. Bytes that are here stay.
    pub fn cancel_file(&mut self, key: &FileKey) -> Result<()> {
        self.files_tx(|db| {
            let changed = match get(db, key)? {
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
    /// showed them to this device stay noted: if the bytes come back, they are
    /// offered there again. Nobody can give a file that waited in the message
    /// field, so it goes.
    pub fn file_lost(&mut self, hash: BlobHash) -> Result<()> {
        self.files_tx(|db| {
            let hash = [hash.as_bytes()];
            db.execute("UPDATE file_bytes SET whole=0 WHERE hash=?1", hash)?;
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
