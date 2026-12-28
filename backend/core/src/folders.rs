//! Shared folders on this device (`doc/design/folders.md` 5): where its own
//! ones lie and what the last look found there, and the lists that it wants
//! or has of all of them.
//!
//! The files of the own ones are given from where they lie, and `own_paths`
//! says where that is, as for a sent file. The giver compares only with that
//! table. `shared_files` says what of it belongs to a folder.
//!
//! Whatever this device wants or has out of a share is an ordinary use of a
//! file. After the key of the share its key has a letter, and then the content
//! of a list, or the path of a file. So an old and a new list can lie beside
//! each other, and a file has one use, whoever asked for it.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use lalia_contract::{FileRef, Projection};
use lalia_proto::chat::AuthorId;
use lalia_proto::files::{FolderFile, ListedFile, MAX_LIST_BYTES};
use lalia_proto::folders::{FolderList, FolderState};
use lalia_proto::ids::{AudienceId, BlobHash};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::decode;
use rusqlite::{OptionalExtension, params};

use crate::CoreStore;
use crate::db::{Connection, Statement};
use crate::files::{self, Bytes, FileKey, FileRow, OwnPath, PathState};
use crate::registry::FeatureRegistry;
use crate::schema::read_u64;

/// `listed`: the list that went out has the file with this hash.
/// A row of `loaded_folders` stays after its share has ended: files may still
/// be on their way into it, and the person is told where theirs are.
/// `follow_skip` names what a follow leaves alone, by the path of the follow.
/// The use in `files` with the letter of `SEEN` says which list was seen last.
pub(crate) const TABLES: &str = "CREATE TABLE IF NOT EXISTS shares (chat BLOB NOT NULL, share BLOB PRIMARY KEY, root TEXT NOT NULL, looked INTEGER NOT NULL) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS share_volumes (share BLOB PRIMARY KEY, volume BLOB NOT NULL) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS shared_files (share BLOB NOT NULL, path TEXT NOT NULL, size INTEGER NOT NULL, time INTEGER NOT NULL, hash BLOB, listed INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(share,path)) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_shared_files_hash ON shared_files(hash) WHERE hash IS NOT NULL;
         CREATE TABLE IF NOT EXISTS loaded_folders (share BLOB PRIMARY KEY, folder TEXT NOT NULL) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS folder_seen (share BLOB PRIMARY KEY, first INTEGER NOT NULL) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS follows (chat BLOB NOT NULL, share BLOB NOT NULL, path TEXT NOT NULL, later INTEGER NOT NULL, PRIMARY KEY(share,path)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS follow_skip (share BLOB NOT NULL, follow TEXT NOT NULL, path TEXT NOT NULL, PRIMARY KEY(share,follow,path)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS folder_wishes (chat BLOB NOT NULL, share BLOB NOT NULL, path TEXT NOT NULL, PRIMARY KEY(share,path)) WITHOUT ROWID;";
/// The share x'' is a folder that the person has looked at and not shared
/// yet. It does not outlive the app.
pub(crate) const CLEAR: &str = "DELETE FROM shares WHERE share=x'';
    DELETE FROM share_volumes WHERE share=x'';
    DELETE FROM shared_files WHERE share=x'';";

/// The length of the key of a share.
const SHARE: usize = 48;

pub(crate) const OWN_FILE: &str = "SELECT s.root,s.looked,f.size,f.time,f.hash
    FROM shares s JOIN shared_files f ON f.share=s.share
    WHERE s.share=?1 AND s.chat=?2 AND f.path=?3 AND s.share<>x''";
const LIST: u8 = b'l';
/// The list that the person has seen last. `first` says that they have not
/// seen the folder itself.
const SEEN: u8 = b's';

/// A directory listing, including one already superseded or no longer readable.
pub(crate) fn is_list(key: &FileKey) -> bool {
    key.feature == FeatureLabel::Folders && matches!(key.item.get(SHARE), Some(&LIST | &SEEN))
}

/// A file that the person has chosen.
const CHOSEN: u8 = b'd';
/// One that came because its folder is followed.
const FOLLOWED: u8 = b'f';
/// A film that the person watches. By its content, not by its path.
const WATCHED: u8 = b'w';
/// A film that lies in an own folder and is not read yet.
const UNREAD: u8 = b'u';
/// So much is fetched of all lists together before anybody opens a folder.
pub const LISTS_BY_THEMSELVES: u64 = 64_000_000;

/// A file that comes once its owner has read it: the chat, the share and the
/// path.
pub type FolderWish = ((AudienceId, Vec<u8>), String);

/// A file out of a shared folder that this device wants or has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderUse {
    pub share: Vec<u8>,
    /// From the shared folder down.
    pub path: String,
    /// Nobody clicked on it.
    pub followed: bool,
}

impl FolderUse {
    /// None if this is no such file.
    pub fn of(key: &FileKey) -> Option<Self> {
        let (share, rest) = key.item.split_at_checked(SHARE)?;
        let (&kind, path) = rest.split_first()?;
        if key.feature != FeatureLabel::Folders || !matches!(kind, CHOSEN | FOLLOWED) {
            return None;
        }
        Some(Self {
            share: share.to_vec(),
            path: std::str::from_utf8(path).ok()?.to_owned(),
            followed: kind == FOLLOWED,
        })
    }

    pub fn name(&self) -> &str {
        name(&self.path)
    }
}

fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The use of a film out of a shared folder: wanted and never saved.
pub fn folder_film(chat: AudienceId, share: &[u8], hash: BlobHash) -> FileKey {
    FileKey {
        chat,
        feature: FeatureLabel::Folders,
        item: [share, &[WATCHED], hash.as_bytes()].concat(),
        part: 0,
    }
}

/// The share and the content of such a film. None if this is another use.
pub fn film_of(key: &FileKey) -> Option<(&[u8], BlobHash)> {
    let (share, rest) = key.item.split_at_checked(SHARE)?;
    let (&kind, hash) = rest.split_first()?;
    let known = key.feature == FeatureLabel::Folders && kind == WATCHED && key.part == 0;
    let hash = BlobHash::from_bytes(hash.try_into().ok()?);
    known.then_some((share, hash))
}

fn made_up(context: &str, share: &[u8], path: &str) -> BlobHash {
    let mut h = blake3::Hasher::new_derive_key(context);
    h.update(&(share.len() as u64).to_le_bytes());
    h.update(share).update(path.as_bytes());
    BlobHash::from_bytes(*h.finalize().as_bytes())
}

/// What a device asks for instead of a file that has no hash yet, as long as
/// somebody waits for it before the screen. Only who has the share can tell
/// which file it is (`doc/design/folders.md` 5.6).
pub fn waiting_hash(share: &[u8], path: &str) -> BlobHash {
    let context = "lalia 2026-12-26 somebody waits for a file of a share";
    made_up(context, share, path)
}

/// The same for a file that is to be saved some time.
pub fn wish_hash(share: &[u8], path: &str) -> BlobHash {
    made_up("lalia 2026-12-26 wish for a file of a share", share, path)
}

/// An own file that nobody has read yet, as a film. It has no hash, so it goes
/// by its path. No row and no other device ever has this name.
pub fn unread_film(chat: AudienceId, share: &[u8], path: &str) -> FileKey {
    FileKey {
        chat,
        feature: FeatureLabel::Folders,
        item: [share, &[UNREAD], path.as_bytes()].concat(),
        part: 0,
    }
}

/// The share and the path of such a film. None if this is another use.
pub fn unread_of(key: &FileKey) -> Option<(&[u8], &str)> {
    let (share, rest) = key.item.split_at_checked(SHARE)?;
    let (&kind, path) = rest.split_first()?;
    let known = key.feature == FeatureLabel::Folders && kind == UNREAD && key.part == 0;
    let path = std::str::from_utf8(path).ok()?;
    known.then_some((share, path))
}

/// Whether a path lies in this folder of the share. Everything lies in ``.
pub fn is_below(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// New files below `path` come by themselves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Follow {
    pub chat: AudienceId,
    pub share: Vec<u8>,
    pub path: String,
    /// Not what was there at the click.
    pub only_later: bool,
}

/// A folder of this device that is shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnShare {
    pub chat: AudienceId,
    /// The key of its item.
    pub share: Vec<u8>,
    pub root: String,
    /// When the last look ended, in milliseconds.
    pub looked_ms: i64,
}

impl OwnShare {
    /// Where a file of this folder lies.
    pub fn place(&self, path: &str) -> PathBuf {
        place(&self.root, path)
    }
}

/// The system may know no other separator than its own.
fn place(root: &str, path: &str) -> PathBuf {
    let mut place = Path::new(root).to_owned();
    place.extend(path.split('/'));
    place
}

/// A file of an own folder that was read to its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadFile {
    /// As it was when it was read, with its hash.
    pub file: SharedFile,
    /// None: it is empty, so it needs no place.
    pub at: Option<OwnPath>,
}

/// A content that a list of this device names, so others may ask for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedContent {
    pub chat: AudienceId,
    pub hash: BlobHash,
    pub size: u64,
    /// The best of its places. None: it is empty.
    pub lies: Option<PathState>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedFile {
    /// From the shared folder down, with `/`.
    pub path: String,
    pub size: u64,
    /// When it was changed, in nanoseconds.
    pub time: i64,
    /// None while it is not ready.
    pub hash: Option<BlobHash>,
}

fn list_key(chat: AudienceId, share: &[u8], hash: BlobHash) -> FileKey {
    FileKey {
        chat,
        feature: FeatureLabel::Folders,
        item: [share, &[LIST], hash.as_bytes()].concat(),
        part: 0,
    }
}

fn file_key(chat: AudienceId, share: &[u8], kind: u8, path: &str) -> FileKey {
    FileKey {
        chat,
        feature: FeatureLabel::Folders,
        item: [share, &[kind], path.as_bytes()].concat(),
        part: 0,
    }
}

/// The file at this path, whoever asked for it.
fn use_of(db: &Connection, chat: AudienceId, share: &[u8], path: &str) -> Result<Option<FileRow>> {
    for kind in [CHOSEN, FOLLOWED] {
        if let Some(row) = files::get(db, &file_key(chat, share, kind, path))? {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

/// Want this content for a path, and save it in `folder`, with the folders
/// that lead to it.
fn want(
    db: &Connection,
    key: &FileKey,
    path: &str,
    (hash, size): (BlobHash, u64),
    folder: &str,
) -> Result<()> {
    let file = FileRef {
        hash,
        size,
        name: name(path).to_owned(),
        shape: None,
    };
    files::put(db, key, &file)?;
    files::ask_save(db, key, folder)
}

/// Whoever cancels a file does not get it from the next list.
pub(crate) fn skip(db: &Connection, file: &FolderUse) -> Result<()> {
    for follow in follows(db)? {
        if follow.share == file.share && is_below(&file.path, &follow.path) {
            db.execute(
                "INSERT OR IGNORE INTO follow_skip(share,follow,path) VALUES(?1,?2,?3)",
                params![follow.share, follow.path, file.path],
            )?;
        }
    }
    Ok(())
}

fn follows(db: &Connection) -> Result<Vec<Follow>> {
    let mut stmt = db.prepare("SELECT chat,share,path,later FROM follows ORDER BY share,path")?;
    let follows = stmt.query_map([], |r| {
        Ok(Follow {
            chat: AudienceId::from_bytes(r.get(0)?),
            share: r.get(1)?,
            path: r.get(2)?,
            only_later: r.get(3)?,
        })
    })?;
    Ok(follows.collect::<rusqlite::Result<_>>()?)
}

fn follows_of(db: &Connection, share: &[u8]) -> Result<Vec<Follow>> {
    let mut all = follows(db)?;
    all.retain(|f| f.share == share);
    Ok(all)
}

const SKIPS: &str = "SELECT 1 FROM follow_skip WHERE share=?1 AND follow=?2 AND path=?3";

/// Two follows of the same share may skip different files.
fn followed(follows: &[Follow], skips: &mut Statement<'_>, path: &str) -> Result<bool> {
    for f in follows {
        if is_below(path, &f.path) && !skips.exists(params![f.share, f.path, path])? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn stop_follow(db: &Connection, follow: &Follow) -> Result<()> {
    let key = params![follow.share, follow.path];
    db.execute("DELETE FROM follows WHERE share=?1 AND path=?2", key)?;
    db.execute("DELETE FROM follow_skip WHERE share=?1 AND follow=?2", key)?;
    Ok(())
}

fn loaded_folder(db: &Connection, share: &[u8]) -> Result<Option<String>> {
    let sql = "SELECT folder FROM loaded_folders WHERE share=?1";
    Ok(db.query_row(sql, [share], |r| r.get(0)).optional()?)
}

fn list_file(list: &FolderList) -> FileRef {
    FileRef {
        hash: list.hash,
        size: list.size,
        name: String::new(),
        shape: None,
    }
}

fn lists(db: &Connection, chat: AudienceId, share: &[u8]) -> Result<Vec<FileRow>> {
    files::uses_of_item(db, chat, FeatureLabel::Folders, &[share, &[LIST]].concat())
}

fn folder(
    db: &Connection,
    registry: &FeatureRegistry,
    author: Option<AuthorId>,
    chat: AudienceId,
    share: &[u8],
) -> Result<Option<FolderState>> {
    if share.is_empty() || !crate::changes::is_readable(db, chat)? {
        return Ok(None);
    }
    let label = FeatureLabel::Folders;
    let mut reader = crate::effective::Statements::new(db);
    let history = reader.load(registry, chat, label, share, None)?;
    let shown = history.project(registry, label, share, author);
    let Ok(Some(shown)) = shown else {
        return Ok(None);
    };
    Ok(decode(&shown.view.data).ok())
}

/// Where the files lay is forgotten with the next clearing, unless something
/// else names them.
fn forget(db: &Connection, share: &[u8]) -> Result<bool> {
    let was = db.execute("DELETE FROM shares WHERE share=?1", [share])? > 0;
    db.execute("DELETE FROM share_volumes WHERE share=?1", [share])?;
    if db.execute("DELETE FROM shared_files WHERE share=?1", [share])? > 0 {
        crate::house::reconsider(db)?;
    }
    Ok(was)
}

/// This device has just made this share: the folder that was looked at is it.
pub(crate) fn shared(db: &Connection, share: &[u8]) -> Result<()> {
    db.execute("UPDATE shares SET share=?1 WHERE share=x''", [share])?;
    db.execute("UPDATE share_volumes SET share=?1 WHERE share=x''", [share])?;
    db.execute("UPDATE shared_files SET share=?1 WHERE share=x''", [share])?;
    Ok(())
}

/// A commit has changed the share.
pub(crate) fn correct(
    db: &Connection,
    chat: AudienceId,
    share: &[u8],
    shown: &Projection,
) -> Result<bool> {
    let Ok(state) = decode::<FolderState>(&shown.view.data) else {
        return Ok(false);
    };
    let mut changed = state.stopped && forget(db, share)?;
    let newest = state.list.map(|list| list.hash);
    let uses = lists(db, chat, share)?;
    let is_here = |row: &FileRow| Some(row.file.hash) == newest && row.bytes.may_be_read();
    let has_newest = uses.iter().any(is_here);
    for row in uses {
        // The last one that came is shown until the newest is here.
        let shown = !has_newest && !state.stopped && row.bytes != Bytes::Wanted;
        if Some(row.file.hash) != newest && !shown {
            changed |= files::remove(db, &row.key)?;
        }
    }
    if state.stopped {
        let films = [share, &[WATCHED]].concat();
        for film in files::uses_of_item(db, chat, FeatureLabel::Folders, &films)? {
            changed |= files::remove(db, &film.key)?;
        }
    }
    Ok(changed)
}

impl CoreStore {
    /// The folder is looked through and waits for the click of the person.
    /// Only one does.
    pub fn await_share(
        &mut self,
        chat: AudienceId,
        root: &str,
        volume: Option<&[u8]>,
        files: &[SharedFile],
        looked_ms: i64,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        forget(&tx, b"")?;
        tx.execute(
            "INSERT INTO shares(chat,share,root,looked) VALUES(?1,x'',?2,?3)",
            params![chat.as_bytes(), root, looked_ms],
        )?;
        if let Some(volume) = volume {
            tx.execute(
                "INSERT INTO share_volumes(share,volume) VALUES(x'',?1)",
                [volume],
            )?;
        }
        save(&tx, b"", root, files, &[])?;
        self.wakes.commit(tx)?;
        if self.conn.house {
            self.wakes.files_changed();
        }
        Ok(())
    }

    pub fn drop_awaited_share(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        let dropped = forget(&tx, b"")?;
        self.wakes.commit(tx)?;
        if self.conn.house && dropped {
            self.wakes.files_changed();
        }
        Ok(())
    }

    pub fn own_shares(&self) -> Result<Vec<OwnShare>> {
        let mut stmt = self.conn.prepare(
            "SELECT chat,share,root,looked FROM shares WHERE share<>x'' ORDER BY root,share",
        )?;
        let shares = stmt.query_map([], |r| {
            Ok(OwnShare {
                chat: AudienceId::from_bytes(r.get(0)?),
                share: r.get(1)?,
                root: r.get(2)?,
                looked_ms: r.get(3)?,
            })
        })?;
        Ok(shares.collect::<rusqlite::Result<_>>()?)
    }

    pub fn share_root(&self, share: &[u8]) -> Result<Option<String>> {
        let sql = "SELECT root FROM shares WHERE share=?1 AND share<>x''";
        Ok(self.conn.query_row(sql, [share], |r| r.get(0)).optional()?)
    }

    /// The first disk the system could identify, also for an older share.
    /// A look and a list can both have asked, and the share may have ended
    /// while the disk was answering.
    pub fn share_volume(&mut self, share: &[u8], found: Option<&[u8]>) -> Result<Option<Vec<u8>>> {
        let sql = "SELECT volume FROM share_volumes WHERE share=?1";
        let known = self.conn.query_row(sql, [share], |r| r.get(0)).optional()?;
        if known.is_none()
            && let Some(volume) = found
        {
            let saved = self.conn.execute(
                "INSERT INTO share_volumes(share,volume) SELECT share,?2 FROM shares WHERE share=?1",
                params![share, volume],
            )?;
            return Ok((saved > 0).then(|| volume.to_vec()));
        }
        Ok(known)
    }

    /// Everything in a folder, sorted by path.
    pub fn shared_files(&self, share: &[u8]) -> Result<Vec<SharedFile>> {
        Ok(read(&self.conn, share)?.into_values().collect())
    }

    /// An own file as the last look found it, with the folder of its share. None
    /// if this chat has no such share of this device any more.
    pub fn own_file(
        &self,
        chat: AudienceId,
        share: &[u8],
        path: &str,
    ) -> Result<Option<(OwnShare, SharedFile)>> {
        let args = params![share, chat.as_bytes(), path];
        let row = self.conn.query_row(OWN_FILE, args, |r| {
            let own = OwnShare {
                chat,
                share: share.to_vec(),
                root: r.get(0)?,
                looked_ms: r.get(1)?,
            };
            let file = SharedFile {
                path: path.to_owned(),
                size: read_u64(r, 2)?,
                time: r.get(3)?,
                hash: r.get::<_, Option<_>>(4)?.map(BlobHash::from_bytes),
            };
            Ok((own, file))
        });
        Ok(row.optional()?)
    }

    /// The files of an own folder that are to be read, the small ones first.
    pub fn unread_files(&self, share: &[u8]) -> Result<Vec<SharedFile>> {
        let files = read(&self.conn, share)?.into_values();
        let mut unread: Vec<_> = files.filter(|file| file.hash.is_none()).collect();
        unread.sort_by_key(|file| file.size);
        Ok(unread)
    }

    /// These files have this size and time now, and nobody has read them.
    pub fn mark_files(&mut self, share: &[u8], files: &[SharedFile]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for file in files {
            tx.execute(
                "UPDATE shared_files SET size=?3,time=?4
                 WHERE share=?1 AND path=?2 AND hash IS NULL",
                params![share, file.path, i64::try_from(file.size)?, file.time],
            )?;
        }
        self.wakes.commit(tx)
    }

    /// These files were read, and their check values are durable. One that a
    /// look has found different meanwhile is not ready.
    pub fn files_read(&mut self, share: &[u8], files: &[ReadFile]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for ReadFile { file, at } in files {
            let hash = file.hash.context("this file was not read")?;
            let ready = tx.execute(
                "UPDATE shared_files SET hash=?5 WHERE share=?1 AND path=?2 AND size=?3 AND time=?4",
                params![
                    share,
                    file.path,
                    i64::try_from(file.size)?,
                    file.time,
                    hash.as_bytes()
                ],
            )?;
            if ready > 0
                && let Some(at) = at
            {
                files::put_path(&tx, hash, at)?;
            }
        }
        self.wakes.commit(tx)?;
        if self.conn.house && !files.is_empty() {
            self.wakes.files_changed();
        }
        Ok(())
    }

    /// Readers need to hear of any write to the folder tables, even if
    /// the rows of files stay the same. `files_tx` ignores empty writes.
    fn folder_tx<T>(&mut self, run: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.files_tx(|db| Ok((run(db)?, true)))
    }

    /// The list with these files has gone out, so the ready ones are offered.
    pub fn list_sent(&mut self, share: &[u8], files: &[SharedFile]) -> Result<()> {
        self.folder_tx(|db| {
            let mut offer = db.prepare(
                "UPDATE shared_files SET listed=1
                 WHERE share=?1 AND path=?2 AND hash=?3 AND NOT listed",
            )?;
            for file in files {
                if let Some(hash) = &file.hash {
                    offer.execute(params![share, file.path, hash.as_bytes()])?;
                }
            }
            Ok(())
        })
    }

    /// Everything that the lists of this device offer.
    pub fn shared_contents(&self) -> Result<Vec<SharedContent>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.chat,f.hash,f.size,
                (SELECT min(state) FROM own_paths p WHERE p.hash=f.hash AND p.size=f.size)
             FROM shares s JOIN shared_files f ON f.share=s.share
             WHERE f.listed AND f.hash IS NOT NULL",
        )?;
        let contents = stmt.query_map([], |r| {
            Ok(SharedContent {
                chat: AudienceId::from_bytes(r.get(0)?),
                hash: BlobHash::from_bytes(r.get(1)?),
                size: read_u64(r, 2)?,
                lies: r.get::<_, Option<_>>(3)?.and_then(PathState::from_tag),
            })
        })?;
        Ok(contents.collect::<rusqlite::Result<_>>()?)
    }

    /// A look has ended. What it could not look at, `unread`, stays as it was,
    /// but is not ready. False if the folder is no longer shared.
    pub fn save_look(
        &mut self,
        share: &[u8],
        files: &[SharedFile],
        unread: &[String],
        looked_ms: i64,
    ) -> Result<bool> {
        self.folder_tx(|db| {
            let root = db
                .query_row(
                    "UPDATE shares SET looked=?2 WHERE share=?1 RETURNING root",
                    params![share, looked_ms],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            let Some(root) = root else {
                return Ok(false);
            };
            save(db, share, &root, files, unread)?;
            Ok(true)
        })
    }

    /// What this device knows of a share. None if it is not here or may not
    /// be read.
    pub fn folder(&self, chat: AudienceId, share: &[u8]) -> Result<Option<FolderState>> {
        folder(&self.conn, &self.registry, self.local_author(), chat, share)
    }

    /// Every share that is known in a chat that may be read, also a stopped one.
    pub fn shares(&self) -> Result<Vec<(AudienceId, Vec<u8>, FolderState)>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.chat,b.key FROM chat_access a JOIN names n ON n.id=a.chat
             JOIN items i ON i.chat=n.short AND i.feature=?1 AND i.is_damage=0
             JOIN item_bytes b ON b.key_no=i.item",
        )?;
        let label = FeatureLabel::Folders.to_tag();
        let keys = stmt.query_map([label], |r| {
            Ok((AudienceId::from_bytes(r.get(0)?), r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut shares = Vec::new();
        for key in keys {
            let (chat, share) = key?;
            if let Some(state) = self.folder(chat, &share)? {
                shares.push((chat, share, state));
            }
        }
        Ok(shares)
    }

    /// The lists of a share that are here or wanted.
    pub fn folder_lists(&self, chat: AudienceId, share: &[u8]) -> Result<Vec<FileRow>> {
        lists(&self.conn, chat, share)
    }

    /// The bytes of a list of this device are durable. It gives them to the
    /// others from now on, and keeps them for as long as they are its list.
    pub fn offer_list(
        &mut self,
        chat: AudienceId,
        share: &[u8],
        hash: BlobHash,
        size: u64,
    ) -> Result<()> {
        let key = list_key(chat, share, hash);
        self.folder_tx(|db| {
            files::hold(db, hash, size, None)?;
            files::hold(db, hash, size, Some(chat))?;
            files::put(
                db,
                &key,
                &FileRef {
                    hash,
                    size,
                    name: String::new(),
                    shape: None,
                },
            )
        })
    }

    /// These are the newest lists of all folders. They are wanted, the small
    /// ones first, up to a bound for all together. One that somebody needs now,
    /// `opened`, is wanted in any case.
    pub fn want_lists(
        &mut self,
        chat: AudienceId,
        mut lists: Vec<(Vec<u8>, FolderList)>,
        opened: &BTreeSet<Vec<u8>>,
    ) -> Result<()> {
        lists.retain(|(_, list)| list.size <= MAX_LIST_BYTES as u64);
        lists.sort_by_key(|(_, list)| list.size);
        let mut all = 0;
        let mut lacks = Vec::new();
        for (share, list) in lists {
            all += list.size;
            let key = list_key(chat, &share, list.hash);
            let wanted = all <= LISTS_BY_THEMSELVES || opened.contains(&share);
            if wanted && self.file(&key)?.is_none() {
                lacks.push((key, list_file(&list)));
            }
        }
        if lacks.is_empty() {
            return Ok(());
        }
        self.folder_tx(|db| {
            for (key, file) in &lacks {
                files::put(db, key, file)?;
            }
            Ok(())
        })
    }

    /// Every list that is needed now: the newest ones, those that are shown
    /// until these come, and those that the person has seen last.
    pub fn lists_in_use(&self) -> Result<BTreeSet<BlobHash>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT hash FROM files WHERE feature=?1
                AND substr(item,?2,1) IN (?3,?4)
                AND EXISTS(SELECT 1 FROM chat_access a WHERE a.chat=files.chat)",
        )?;
        let (label, letter) = (FeatureLabel::Folders.to_tag(), i64::try_from(SHARE)? + 1);
        let hashes = stmt.query_map(params![label, letter, &[LIST], &[SEEN]], |r| {
            Ok(BlobHash::from_bytes(r.get(0)?))
        })?;
        Ok(hashes.collect::<rusqlite::Result<_>>()?)
    }

    /// Where Lalia keeps what comes out of this share.
    pub fn loaded_folder(&self, share: &[u8]) -> Result<Option<String>> {
        loaded_folder(&self.conn, share)
    }

    /// Lalia has made this folder for it. What still waits for an earlier one
    /// goes into this one.
    pub fn set_loaded_folder(
        &mut self,
        chat: AudienceId,
        share: &[u8],
        folder: &str,
    ) -> Result<()> {
        let mut uses = Vec::new();
        for kind in [CHOSEN, FOLLOWED] {
            let of_kind = [share, &[kind]].concat();
            uses.extend(files::uses_of_item(
                &self.conn,
                chat,
                FeatureLabel::Folders,
                &of_kind,
            )?);
        }
        self.folder_tx(|db| {
            for row in uses {
                if matches!(row.save, files::Save::Asked { .. }) {
                    files::ask_save(db, &row.key, folder)?;
                }
            }
            db.execute(
                "INSERT INTO loaded_folders(share,folder) VALUES(?1,?2)
                 ON CONFLICT(share) DO UPDATE SET folder=excluded.folder",
                params![share, folder],
            )?;
            Ok(())
        })
    }

    /// The person has chosen these files of a share. Of one that is here with
    /// another content the new one comes too, and the old copy stays.
    pub fn get_folder_files(
        &mut self,
        chat: AudienceId,
        share: &[u8],
        chosen: &[FolderFile],
    ) -> Result<()> {
        self.folder_tx(|db| {
            let folder = loaded_folder(db, share)?.context("no folder for these files")?;
            for file in chosen {
                let hash = file.hash.context("its owner has not read this file")?;
                let key = file_key(chat, share, CHOSEN, &file.path);
                if let Some(old) = use_of(db, chat, share, &file.path)? {
                    if old.key == key && old.file.hash == hash && old.bytes != Bytes::Gone {
                        continue;
                    }
                    files::remove(db, &old.key)?;
                }
                want(db, &key, &file.path, (hash, file.size), &folder)?;
            }
            Ok(())
        })
    }

    /// The files of the newest list are known. What is wanted follows its path
    /// to another content and ends with it. What is here stays as it is. New
    /// files in a followed folder are wanted if the folder for them `is_there`.
    pub fn follow_list(
        &mut self,
        chat: AudienceId,
        share: &[u8],
        list: BlobHash,
        files: &[ListedFile],
        is_there: bool,
    ) -> Result<()> {
        let newest = self.folder(chat, share)?.and_then(|state| state.list);
        if newest.is_none_or(|newest| newest.hash != list) {
            return Ok(());
        }
        let listed: BTreeMap<_, _> = files.iter().map(|f| (f.file.path.as_str(), f)).collect();
        let mut uses = Vec::new();
        for kind in [CHOSEN, FOLLOWED] {
            let label = FeatureLabel::Folders;
            let of_kind = [share, &[kind]].concat();
            uses.extend(files::uses_of_item(&self.conn, chat, label, &of_kind)?);
        }
        let follows = follows_of(&self.conn, share)?;
        self.folder_tx(|db| {
            let mut known = BTreeSet::new();
            for row in uses {
                let Some(file) = FolderUse::of(&row.key) else {
                    continue;
                };
                let listed = listed.get(file.path.as_str());
                known.insert(file.path.clone());
                if row.bytes != Bytes::Wanted {
                    continue;
                }
                let Some(listed) = listed else {
                    files::remove(db, &row.key)?;
                    continue;
                };
                let content = listed.file.hash.map(|hash| (hash, listed.file.size));
                let (Some(content), files::Save::Asked { folder, .. }) = (content, &row.save)
                else {
                    continue;
                };
                if content != (row.file.hash, row.file.size) {
                    want(db, &row.key, &file.path, content, folder)?;
                }
            }
            let Some(folder) = loaded_folder(db, share)?.filter(|_| is_there) else {
                return Ok(());
            };
            let mut skips = db.prepare(SKIPS)?;
            for listed in files.iter().filter(|listed| !listed.newer) {
                let FolderFile {
                    path, size, hash, ..
                } = &listed.file;
                let Some(hash) = *hash else { continue };
                if !known.contains(path) && followed(&follows, &mut skips, path)? {
                    let key = file_key(chat, share, FOLLOWED, path);
                    want(db, &key, path, (hash, *size), &folder)?;
                }
            }
            Ok(())
        })
    }

    pub fn follows(&self) -> Result<Vec<Follow>> {
        follows(&self.conn)
    }

    /// A list that is here names this film, so it may be wanted.
    pub fn name_folder_film(&mut self, film: &FileKey, file: &FolderFile) -> Result<()> {
        let (_, hash) = film_of(film).context("not a film of a folder")?;
        if self.file(film)?.is_some() {
            return Ok(());
        }
        let file = FileRef {
            hash,
            size: file.size,
            name: name(&file.path).to_owned(),
            shape: None,
        };
        self.folder_tx(|db| {
            files::put(db, film, &file)?;
            if hash.as_bytes() == blake3::hash(b"").as_bytes() {
                // Nobody has to give it, also not this device to itself.
                files::hold(db, hash, 0, Some(film.chat))?;
            }
            Ok(())
        })
    }

    /// New files below this path come by themselves from the next
    /// `follow_list` on, and those that are there, unless `only_later` names
    /// them.
    pub fn follow(
        &mut self,
        chat: AudienceId,
        share: &[u8],
        path: &str,
        only_later: Option<&[ListedFile]>,
    ) -> Result<()> {
        self.folder_tx(|db| {
            let later = only_later.is_some();
            let new = db.execute(
                "INSERT INTO follows(chat,share,path,later) VALUES(?1,?2,?3,?4)
                 ON CONFLICT DO NOTHING",
                params![chat.as_bytes(), share, path, later],
            )?;
            if new == 0 {
                return Ok(());
            }
            let mut leave =
                db.prepare("INSERT INTO follow_skip(share,follow,path) VALUES(?1,?2,?3)")?;
            for listed in only_later.into_iter().flatten() {
                if is_below(&listed.file.path, path) {
                    leave.execute(params![share, path, listed.file.path])?;
                }
            }
            Ok(())
        })
    }

    /// What is saved stays. What only this follow wanted goes.
    pub fn stop_follow(&mut self, share: &[u8], path: &str) -> Result<()> {
        let mut follows = follows_of(&self.conn, share)?;
        let Some(at) = follows.iter().position(|f| f.path == path) else {
            return Ok(());
        };
        let gone = follows.swap_remove(at);
        let label = FeatureLabel::Folders;
        let prefix = [share, &[FOLLOWED]].concat();
        let uses = files::uses_of_item(&self.conn, gone.chat, label, &prefix)?;
        self.folder_tx(|db| {
            stop_follow(db, &gone)?;
            let mut skips = db.prepare(SKIPS)?;
            for row in uses {
                let Some(file) = FolderUse::of(&row.key) else {
                    continue;
                };
                let saved = matches!(row.save, files::Save::Done { .. });
                if saved || !is_below(&file.path, path) {
                    continue;
                }
                if !followed(&follows, &mut skips, &file.path)? {
                    files::remove(db, &row.key)?;
                }
            }
            Ok(())
        })
    }

    /// Nobody shares this folder any more. Files that are saved or are just
    /// being saved stay on the disk; whatever else belonged to it goes.
    pub fn leave_share(&mut self, chat: AudienceId, share: &[u8]) -> Result<()> {
        let uses = files::uses_of_item(&self.conn, chat, FeatureLabel::Folders, share)?;
        let follows = follows(&self.conn)?;
        self.folder_tx(|db| {
            for row in uses {
                let saves = matches!(row.save, files::Save::Asked { .. });
                if !saves || !row.bytes.may_be_read() {
                    files::remove(db, &row.key)?;
                }
            }
            for follow in follows.iter().filter(|f| f.share == share) {
                stop_follow(db, follow)?;
            }
            db.execute("DELETE FROM folder_seen WHERE share=?1", [share])?;
            db.execute("DELETE FROM folder_wishes WHERE share=?1", [share])?;
            Ok(())
        })
    }

    /// Get this file when its owner has read it, or no more.
    pub fn wish_folder_file(
        &mut self,
        chat: AudienceId,
        share: &[u8],
        path: &str,
        on: bool,
    ) -> Result<()> {
        if on {
            let sql = "INSERT OR IGNORE INTO folder_wishes(chat,share,path) VALUES(?1,?2,?3)";
            self.conn
                .execute(sql, params![chat.as_bytes(), share, path])?;
        } else {
            let sql = "DELETE FROM folder_wishes WHERE share=?1 AND path=?2";
            self.conn.execute(sql, params![share, path])?;
        }
        Ok(())
    }

    pub fn folder_wishes(&self) -> Result<Vec<FolderWish>> {
        let sql = "SELECT chat,share,path FROM folder_wishes";
        let mut stmt = self.conn.prepare(sql)?;
        let wishes = stmt.query_map([], |r| {
            let share = (AudienceId::from_bytes(r.get(0)?), r.get(1)?);
            Ok((share, r.get(2)?))
        })?;
        Ok(wishes.collect::<rusqlite::Result<_>>()?)
    }

    /// All shares out of which this device wants or has something.
    pub fn used_shares(&self) -> Result<BTreeSet<(AudienceId, Vec<u8>)>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT chat,substr(item,1,?2) FROM files WHERE feature=?1
             UNION SELECT chat,share FROM follows
             UNION SELECT chat,share FROM folder_wishes",
        )?;
        let label = FeatureLabel::Folders.to_tag();
        let shares = stmt.query_map(params![label, i64::try_from(SHARE)?], |r| {
            Ok((AudienceId::from_bytes(r.get(0)?), r.get(1)?))
        })?;
        Ok(shares.collect::<rusqlite::Result<_>>()?)
    }

    /// The list of each share that the person has seen last, and whether the
    /// folder itself is still new.
    pub fn seen_lists(&self) -> Result<BTreeMap<Vec<u8>, (BlobHash, bool)>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.share,f.hash,s.first FROM files f
             JOIN folder_seen s ON s.share=substr(f.item,1,?2)
             WHERE f.feature=?1 AND substr(f.item,?2+1,1)=?3",
        )?;
        let label = FeatureLabel::Folders.to_tag();
        let seen = stmt.query_map(params![label, i64::try_from(SHARE)?, [SEEN]], |r| {
            Ok((r.get(0)?, (BlobHash::from_bytes(r.get(1)?), r.get(2)?)))
        })?;
        Ok(seen.collect::<rusqlite::Result<_>>()?)
    }

    /// The person has seen this list. It is here and stays for as long as it
    /// is the last one.
    pub fn list_seen(
        &mut self,
        chat: AudienceId,
        share: &[u8],
        hash: BlobHash,
        first: bool,
    ) -> Result<()> {
        let shown = lists(&self.conn, chat, share)?;
        let Some(shown) = shown.into_iter().find(|row| row.file.hash == hash) else {
            return Ok(());
        };
        let label = FeatureLabel::Folders;
        let before = [share, &[SEEN]].concat();
        let before = files::uses_of_item(&self.conn, chat, label, &before)?;
        self.folder_tx(|db| {
            for row in &before {
                files::remove(db, &row.key)?;
            }
            let mut key = shown.key;
            if let Some(letter) = key.item.get_mut(SHARE) {
                *letter = SEEN;
            }
            files::put(db, &key, &shown.file)?;
            db.execute(
                "INSERT INTO folder_seen(share,first) VALUES(?1,?2)
                 ON CONFLICT(share) DO UPDATE SET first=excluded.first",
                params![share, first],
            )?;
            Ok(())
        })
    }

    /// The folder is shown for the first time. `before` is what
    /// [`Self::seen_lists`] said of it. If that is another by now, the person
    /// has seen the folder meanwhile, and that counts.
    pub fn first_seen(
        &mut self,
        chat: AudienceId,
        share: &[u8],
        hash: BlobHash,
        before: Option<(BlobHash, bool)>,
    ) -> Result<()> {
        if self.seen_lists()?.get(share).copied() != before {
            return Ok(());
        }
        self.list_seen(chat, share, hash, true)
    }

    /// The films out of shared folders that were asked for here.
    pub fn folder_films(&self) -> Result<Vec<FileKey>> {
        let mut stmt = self
            .conn
            .prepare("SELECT chat,item FROM files WHERE feature=?1 AND substr(item,?2,1)=?3")?;
        let feature = FeatureLabel::Folders;
        let letter = i64::try_from(SHARE)? + 1;
        let films = stmt.query_map(params![feature.to_tag(), letter, &[WATCHED]], |r| {
            Ok(FileKey {
                chat: AudienceId::from_bytes(r.get(0)?),
                feature,
                item: r.get(1)?,
                part: 0,
            })
        })?;
        Ok(films.collect::<rusqlite::Result<_>>()?)
    }

    /// Their folders have them no more, and nobody watches them here.
    pub fn drop_films(&mut self, films: &[FileKey]) -> Result<()> {
        if films.is_empty() {
            return Ok(());
        }
        self.folder_tx(|db| {
            for film in films {
                files::remove(db, film)?;
            }
            Ok(())
        })
    }

    /// The list `newest` is here and can be read, so the older ones go.
    pub fn drop_older_lists(
        &mut self,
        chat: AudienceId,
        share: &[u8],
        newest: BlobHash,
    ) -> Result<()> {
        let author = self.local_author();
        let tx = self.conn.transaction()?;
        let mut older = lists(&tx, chat, share)?;
        older.retain(|row| row.file.hash != newest);
        if older.is_empty() {
            return Ok(());
        }
        // The entry may have changed while the list was being read. On the
        // sharing device another list may even precede its entry: only
        // `correct` can tell which lists that entry replaces.
        let Some(state) = folder(&tx, &self.registry, author, chat, share)? else {
            return Ok(());
        };
        if state.device == self.sync.local() || state.list.map(|l| l.hash) != Some(newest) {
            return Ok(());
        }
        for row in older {
            files::remove(&tx, &row.key)?;
        }
        self.wakes.commit(tx)?;
        self.wakes.files_changed();
        Ok(())
    }

    /// The entry that names this list was refused.
    pub fn withdraw_list(&mut self, chat: AudienceId, share: &[u8], hash: BlobHash) -> Result<()> {
        let key = list_key(chat, share, hash);
        self.files_tx(|db| Ok(((), files::remove(db, &key)?)))
    }

    /// This device shares the folder already.
    pub fn is_shared(&self, root: &str) -> Result<bool> {
        let row = self.conn.query_row(
            "SELECT 1 FROM shares WHERE root=?1 AND share<>x''",
            [root],
            |_| Ok(()),
        );
        Ok(row.optional()?.is_some())
    }
}

fn read(db: &Connection, share: &[u8]) -> Result<BTreeMap<String, SharedFile>> {
    let mut stmt =
        db.prepare("SELECT path,size,time,hash FROM shared_files WHERE share=?1 ORDER BY path")?;
    let files = stmt.query_map([share], |r| {
        let path: String = r.get(0)?;
        let file = SharedFile {
            path: path.clone(),
            size: read_u64(r, 1)?,
            time: r.get(2)?,
            hash: r.get::<_, Option<_>>(3)?.map(BlobHash::from_bytes),
        };
        Ok((path, file))
    })?;
    Ok(files.collect::<rusqlite::Result<_>>()?)
}

/// Whether a file with the size and time of the last look need not be read
/// again. A proof can have failed although neither has changed.
fn is_ready(db: &Connection, at: &Path, hash: BlobHash, size: u64) -> Result<bool> {
    if size == 0 {
        return Ok(true);
    }
    let path = at.to_str().context("not a shared file")?;
    match files::path_state(db, hash, path)? {
        Some(PathState::There) => Ok(true),
        // The look has found it, so its disk is back.
        Some(PathState::Away) => files::set_path_state(db, hash, path, PathState::There),
        Some(PathState::Changed) | None => Ok(false),
    }
}

fn save(
    db: &Connection,
    share: &[u8],
    root: &str,
    found: &[SharedFile],
    unread: &[String],
) -> Result<()> {
    let mut old = read(db, share)?;
    let mut put = db.prepare(
        "INSERT INTO shared_files(share,path,size,time,hash) VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(share,path) DO UPDATE SET
            size=excluded.size,time=excluded.time,hash=excluded.hash,listed=0",
    )?;
    let mut write = |file: &SharedFile| {
        put.execute(params![
            share,
            file.path,
            i64::try_from(file.size)?,
            file.time,
            file.hash.as_ref().map(|hash| hash.as_bytes())
        ])?;
        anyhow::Ok(())
    };
    let mut removed = false;
    for file in found {
        let before = old.remove(&file.path);
        let previous = before.as_ref().and_then(|old| old.hash);
        let same = before.filter(|old| (old.size, old.time) == (file.size, file.time));
        let stays = match same.map(|same| same.hash) {
            None => false,
            Some(None) => true,
            Some(Some(hash)) => is_ready(db, &place(root, &file.path), hash, file.size)?,
        };
        if !stays {
            removed |= previous.is_some() && previous != file.hash;
            write(file)?;
        }
    }
    let mut remove = db.prepare("DELETE FROM shared_files WHERE share=?1 AND path=?2")?;
    for (path, mut file) in old {
        removed |= file.hash.is_some();
        let is_unread = unread.iter().any(|unread| {
            let below = path.strip_prefix(unread.as_str());
            below.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        });
        if !is_unread {
            remove.execute(params![share, path])?;
        } else if file.hash.take().is_some() {
            write(&file)?;
        }
    }
    if removed {
        crate::house::reconsider(db)?;
    }
    Ok(())
}
