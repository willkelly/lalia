//! House keeps these rows across a rebuild. Only a live use and a receipt
//! in `files` and `file_bytes` can authorize an offer.

use std::collections::BTreeSet;

use anyhow::{Context, Result, bail, ensure};
use lalia_contract::Projection;
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, BlobHash};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::decode;
use rusqlite::{OptionalExtension, params};

use crate::db::Connection;
use crate::ordinary::ItemPlace;
use crate::schema::read_u64;
use crate::{CoreStore, FileKey, changes, effective, files, folders, names, ordinary};

mod offline;
pub use offline::{ChannelFile, CopyState};

pub(crate) const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS house_sources (
        chat BLOB NOT NULL, item BLOB NOT NULL, part INTEGER NOT NULL,
        hash BLOB NOT NULL, size INTEGER NOT NULL CHECK(size>=0),
        name TEXT NOT NULL, first_seen INTEGER NOT NULL, origin INTEGER NOT NULL,
        due INTEGER DEFAULT 0,
        PRIMARY KEY(chat,item,part,hash,size)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS house_aliases ON house_sources(hash,size);
    CREATE INDEX IF NOT EXISTS house_waiting ON house_sources(due,chat,first_seen)
        WHERE due IS NOT NULL;
    CREATE TABLE IF NOT EXISTS house_pins (
        hash BLOB PRIMARY KEY, size INTEGER NOT NULL CHECK(size>=0),
        state INTEGER NOT NULL, kept_at INTEGER, prior INTEGER NOT NULL DEFAULT 0
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS house_pending ON house_pins(hash) WHERE state=1;
    CREATE TABLE IF NOT EXISTS house_scan (
        id INTEGER PRIMARY KEY CHECK(id=1), phase INTEGER NOT NULL,
        row_or_chat INTEGER NOT NULL, nr INTEGER NOT NULL, pass INTEGER NOT NULL DEFAULT 0,
        inventoried INTEGER NOT NULL DEFAULT 0
    );
    INSERT OR IGNORE INTO house_scan(id,phase,row_or_chat,nr) VALUES(1,0,0,0);";

/// Bytes found before any downloads start. A partial can have holes.
pub enum Stored {
    Missing,
    Complete(u64),
    Partial(u64),
    Damaged(u64),
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Total {
    pub files: usize,
    pub bytes: u64,
}

impl Total {
    fn add(&mut self, bytes: u64) -> Result<()> {
        self.files += 1;
        self.bytes = self.bytes.checked_add(bytes).context("too many bytes")?;
        Ok(())
    }
}

/// One count per hash. Lists include their partially loaded bytes.
#[derive(Default, Clone, Copy)]
pub struct Inventory {
    pub complete: Total,
    pub partial: Total,
    pub lists: Total,
    pub damaged: usize,
}

/// -1 protects unexplained pieces (a lower bound), 0 protects a known
/// size without a receipt. 1 reserves a whole file. 2 marks a
/// durable copy. On loss it returns to 1 with its original date intact.
pub(crate) fn received(db: &Connection, hash: BlobHash, size: u64) -> Result<()> {
    if db.house {
        db.execute(
            "UPDATE house_pins SET state=2,kept_at=coalesce(kept_at,?3)
             WHERE hash=?1 AND size=?2 AND state=1 AND EXISTS
             (SELECT 1 FROM file_bytes b WHERE b.hash=?1 AND b.reached=?2 AND b.whole)",
            params![hash.as_bytes(), i64::try_from(size)?, crate::unix_now_ms()],
        )?;
    }
    Ok(())
}

pub(crate) fn lost(db: &Connection, hash: BlobHash) -> Result<()> {
    if db.house {
        db.execute(
            "UPDATE house_pins SET state=1 WHERE hash=?1 AND state=2",
            [hash.as_bytes()],
        )?;
        db.execute(
            "UPDATE file_bytes SET whole=0 WHERE hash=?1 AND whole",
            [hash.as_bytes()],
        )?;
    }
    Ok(())
}

/// Decide from the current use, independently of which old source led here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Withdrawn,
    Bridge,
    Mount,
    Conflict,
    Full,
    Reserved,
    Kept,
}

/// The kept count includes files whose last message was withdrawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub files: u64,
    pub bytes: u64,
    pub waiting: u64,
    pub remaining: u64,
    pub damaged: Total,
    pub bridge: Total,
    pub mounts: Total,
    pub full: Total,
    pub withdrawn: Total,
    pub conflicts: Total,
}

// A list, a barred row and a private conversation cannot keep a
// reservation alive. A readable alias in a different channel can.
// Both the first look and the commit after syncing must ask this.
macro_rules! eligible {
    () => {
        "f.hash=p.hash AND f.size=p.size AND f.feature=?1
         AND EXISTS(SELECT 1 FROM chat_access a WHERE a.chat=f.chat)
         AND EXISTS(SELECT 1 FROM house_sources s WHERE s.chat=f.chat AND s.item=f.item
                    AND s.part=f.part AND s.hash=f.hash AND s.size=f.size)
         AND NOT EXISTS(SELECT 1 FROM house_sources s WHERE s.hash=p.hash AND s.size=p.size
                        AND s.chat=f.chat AND s.origin=1)
         AND NOT EXISTS(SELECT 1 FROM shared_files m JOIN shares h ON h.share=m.share
                        WHERE m.hash=p.hash AND m.size=p.size AND h.chat=f.chat)"
    };
}

impl CoreStore {
    /// The driver excludes active transfers before deciding what reached
    /// disk. Only the file driver starts a transfer, and it runs collection
    /// and starts in separate turns.
    pub fn abandoned_house(&self) -> Result<Vec<BlobHash>> {
        ensure!(self.conn.house, "not a House store");
        let mut stmt = self.conn.prepare(concat!(
            "SELECT hash FROM house_pins p WHERE state=1 AND kept_at IS NULL
             AND NOT EXISTS(SELECT 1 FROM files f WHERE ",
            eligible!(),
            ") LIMIT 200"
        ))?;
        let rows = stmt.query_map([FeatureLabel::Chat.to_tag()], |r| {
            Ok(BlobHash::from_bytes(r.get(0)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A new use or completion may have won since the driver looked.
    /// Only give up an incomplete transfer we started from scratch.
    pub fn settle_house(&mut self, checked: Vec<(BlobHash, Stored)>) -> Result<()> {
        ensure!(self.conn.house, "not a House store");
        self.files_tx(|db| {
            let mut changed = false;
            let mut released = false;
            for (hash, content) in checked {
                let id = [hash.as_bytes()];
                if let Stored::Complete(size) = content {
                    recover(db, hash, size)?;
                    changed = true;
                }
                let chat = FeatureLabel::Chat.to_tag();
                let Some((size,prior)) = db.query_row(concat!(
                    "SELECT size,prior FROM house_pins p WHERE hash=?2 AND state=1 AND kept_at IS NULL
                     AND NOT EXISTS(SELECT 1 FROM files f WHERE ",
                    eligible!(), ")"),
                    params![chat,hash.as_bytes()], |r| Ok((read_u64(r,0)?,r.get::<_, bool>(1)?)),
                ).optional()? else { continue };
                // Otherwise collection would protect a partial by its row
                // even after releasing its reservation. Reconsider these
                // sources on restored access or a change to the mounts.
                for row in files::uses_of_file(db,hash)? {
                    let key = row.key;
                    if key.feature == FeatureLabel::Chat && row.file.size == size && db.execute(
                        "UPDATE house_sources SET due=0 WHERE chat=?1 AND item=?2 AND part=?3 AND hash=?4 AND size=?5",
                        params![key.chat.as_bytes(),key.item,key.part,hash.as_bytes(),i64::try_from(size)?],
                    )? > 0 {
                        files::remove(db,&key)?;
                    }
                }
                if prior || matches!(content, Stored::Complete(_)) {
                    let (state, bytes) = match content {
                        Stored::Partial(n) => (-1, n),
                        Stored::Complete(n) | Stored::Damaged(n) => (0, n),
                        Stored::Missing => (-1, 0),
                    };
                    db.execute(
                        "UPDATE house_pins SET state=?2,size=?3 WHERE hash=?1",
                        params![hash.as_bytes(),state,i64::try_from(bytes)?],
                    )?;
                    released |= bytes < size;
                } else {
                    db.execute("DELETE FROM house_pins WHERE hash=?1", id)?;
                    released = true;
                }
                changed = true;
            }
            if released {
                reconsider(db)?;
            }
            Ok(((),changed))
        })
    }

    pub fn house_progress(&self) -> Result<Progress> {
        ensure!(self.conn.house, "not a House store");
        let mut progress = Progress::default();
        let mut pins = self.conn.prepare(concat!(
            "SELECT state,size,kept_at IS NOT NULL,
             (SELECT count(DISTINCT f.chat) FROM files f WHERE ",
            eligible!(),
            " AND (p.state=1 OR NOT EXISTS(SELECT 1 FROM file_bytes b
               WHERE b.hash=p.hash AND b.chat=f.chat AND b.reached=p.size)))
             FROM house_pins p WHERE state IN (1,2)"
        ))?;
        let mut rows = pins.query([FeatureLabel::Chat.to_tag()])?;
        while let Some(row) = rows.next()? {
            let size = read_u64(row, 1)?;
            let waiting = read_u64(row, 3)?;
            if read_u64(row, 0)? == 2 {
                progress.files += 1;
                progress.bytes += size;
            } else if waiting == 0 && row.get(2)? {
                progress.damaged.add(size)?;
            }
            progress.waiting += waiting;
            progress.remaining = progress
                .remaining
                .saturating_add(size.saturating_mul(waiting));
        }
        // Count each distinct claim once, even after a restart or another
        // pass over a full queue. No running total to reconcile.
        let mut skips = self.conn.prepare(
            "SELECT s.size, max(s.origin)=1,
                    EXISTS(SELECT 1 FROM shared_files f JOIN shares h ON h.share=f.share
                           WHERE f.hash=s.hash AND f.size=s.size AND h.chat=s.chat),
                    coalesce(p.size>s.size OR (p.state>=0 AND p.size<>s.size),0),
                    max(s.due) IS NOT NULL
             FROM house_sources s LEFT JOIN house_pins p ON p.hash=s.hash
             WHERE (s.due IS NULL OR s.due>0)
             GROUP BY s.hash,s.size,s.chat
             HAVING max(s.origin)=1 OR max(s.due)>0 OR p.size IS NULL OR p.state<=0 OR p.size<>s.size",
        )?;
        let mut rows = skips.query([])?;
        while let Some(row) = rows.next()? {
            let total = if row.get(1)? {
                &mut progress.bridge
            } else if !row.get::<_, bool>(4)? {
                &mut progress.withdrawn
            } else if row.get(2)? {
                &mut progress.mounts
            } else if row.get(3)? {
                &mut progress.conflicts
            } else {
                &mut progress.full
            };
            total.files += 1;
            // These sizes are unverified claims. An implausible total
            // must not stop the operator from keeping other files.
            total.bytes = total.bytes.saturating_add(read_u64(row, 0)?);
        }
        Ok(progress)
    }

    /// A new config or a newly read mount can let a previously skipped
    /// file fit. Never make a pass just because another download ended.
    pub fn begin_house(&mut self) -> Result<()> {
        ensure!(self.conn.house, "not a House store");
        self.files_tx(|db| {
            reconsider(db)?;
            Ok(((), true))
        })
    }

    /// Commit at most one page of names and their uses. Take turns across
    /// channels, continuing from the previous page. Charge each hash once.
    pub fn next_house(
        &mut self,
        mut after: Option<AudienceId>,
        limit: u64,
    ) -> Result<Vec<(AudienceId, Decision)>> {
        ensure!(self.conn.house, "not a House store");
        let local = self.local_author();
        let tx = self.conn.transaction()?;
        let mut next = tx.prepare(
            "SELECT chat,item,part FROM house_sources
             WHERE due=(SELECT min(due) FROM house_sources WHERE due IS NOT NULL)
               AND due<=(SELECT pass FROM house_scan WHERE inventoried AND phase=3 AND id=1)
               AND chat>?1 ORDER BY chat,first_seen LIMIT 1",
        )?;
        let mut pick = |chat: &[u8]| {
            next.query_row([chat], |r| {
                Ok(FileKey {
                    chat: AudienceId::from_bytes(r.get(0)?),
                    feature: FeatureLabel::Chat,
                    item: r.get(1)?,
                    part: r.get(2)?,
                })
            })
            .optional()
        };
        let mut page = Vec::new();
        let mut changed = false;
        let mut used = 0;
        while page.len() < files::STRAY_PAGE {
            let first = after
                .as_ref()
                .map_or(&[][..], |chat| chat.as_bytes().as_slice());
            let key = match pick(first)? {
                Some(key) => key,
                None if after.is_some() => match pick(&[])? {
                    Some(key) => key,
                    None => break,
                },
                None => break,
            };
            if page.is_empty() {
                used = tx.query_row("SELECT coalesce(sum(size),0) FROM house_pins", [], |r| {
                    read_u64(r, 0)
                })?;
            }
            let file = files::named(&tx, &self.registry, local, &key)?;
            let (decision, wrote) = match file {
                Some(file) if key.chat.is_channel_id() => {
                    reserve(&tx, &key, &file, limit, &mut used)?
                }
                _ => (Decision::Withdrawn, false),
            };
            changed |= wrote;
            let defer = matches!(
                decision,
                Decision::Full | Decision::Mount | Decision::Conflict
            );
            tx.execute(
                "UPDATE house_sources SET due=CASE WHEN ?4 THEN (SELECT pass+1 FROM house_scan WHERE id=1) END
                 WHERE chat=?1 AND item=?2 AND part=?3 AND due IS NOT NULL",
                params![key.chat.as_bytes(), key.item, key.part, defer],
            )?;
            after = Some(key.chat);
            page.push((key.chat, decision));
        }
        drop(next);
        if !page.is_empty() {
            self.wakes.commit(tx)?;
            if changed {
                self.wakes.files_changed();
            }
        }
        Ok(page)
    }

    /// Reservations survive a restart. A fresh bridge source, a newly
    /// indexed mount or an unfinished scan can suspend an existing one.
    pub fn house_downloads(&self) -> Result<BTreeSet<(AudienceId, BlobHash, u64)>> {
        ensure!(self.conn.house, "not a House store");
        let mut stmt = self.conn.prepare(concat!(
            "SELECT f.chat,p.hash,p.size FROM house_pins p JOIN files f
              WHERE p.state IN (1,2) AND (p.state=1 OR NOT EXISTS(
                SELECT 1 FROM file_bytes b WHERE b.hash=p.hash AND b.chat=f.chat AND b.reached=p.size))
              AND (SELECT phase FROM house_scan WHERE inventoried AND id=1)=3 AND ",
            eligible!()
        ))?;
        let rows = stmt.query_map([FeatureLabel::Chat.to_tag()], |r| {
            Ok((
                AudienceId::from_bytes(r.get(0)?),
                BlobHash::from_bytes(r.get(1)?),
                read_u64(r, 2)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

/// The receipt remains specific to the channel even when another use
/// shares this pin.
fn reserve(
    db: &Connection,
    key: &FileKey,
    file: &lalia_contract::FileRef,
    limit: u64,
    used: &mut u64,
) -> Result<(Decision, bool)> {
    let hash = file.hash.as_bytes();
    let size = i64::try_from(file.size)?;
    let indexed = db.prepare(
                "SELECT 1 FROM house_sources WHERE chat=?1 AND item=?2 AND part=?3 AND hash=?4 AND size=?5
                 AND (SELECT phase FROM house_scan WHERE id=1)=3",
            )?.exists(params![key.chat.as_bytes(), key.item, key.part, hash, size])?;
    if !indexed {
        return Ok((Decision::Withdrawn, false));
    }
    let pin = db
        .query_row(
            "SELECT size,state FROM house_pins WHERE hash=?1",
            [hash],
            |r| Ok((crate::schema::read_u64(r, 0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?;
    if pin.is_some_and(|(bytes, state)| bytes > file.size || state >= 0 && bytes != file.size) {
        return Ok((Decision::Conflict, false));
    }
    let kept = pin.is_some_and(|(_, state)| state == 2);
    let here = kept
        && db
            .prepare("SELECT 1 FROM file_bytes WHERE hash=?1 AND chat=?2 AND reached=?3")?
            .exists(params![hash, key.chat.as_bytes(), size])?;
    if !here {
        if db
            .prepare(
                "SELECT 1 FROM house_sources WHERE hash=?1 AND size=?2 AND origin=1 AND chat=?3",
            )?
            .exists(params![hash, size, key.chat.as_bytes()])?
        {
            return Ok((Decision::Bridge, false));
        }
        if db
            .prepare(
                "SELECT 1 FROM shared_files m JOIN shares h ON h.share=m.share
                      WHERE m.hash=?1 AND m.size=?2 AND h.chat=?3",
            )?
            .exists(params![hash, size, key.chat.as_bytes()])?
        {
            return Ok((Decision::Mount, false));
        }
        if limit == 0 {
            return Ok((Decision::Full, false));
        }
        if pin.is_none_or(|(_, state)| state <= 0) {
            let other = used
                .checked_sub(pin.map_or(0, |(bytes, _)| bytes))
                .context("bad House quota")?;
            let Some(total) = other
                .checked_add(file.size)
                .filter(|&n| n <= limit && i64::try_from(n).is_ok())
            else {
                return Ok((Decision::Full, false));
            };
            *used = total;
            db.execute(
                        "INSERT INTO house_pins(hash,size,state) VALUES(?1,?2,1)
                         ON CONFLICT(hash) DO UPDATE SET size=excluded.size,state=1,prior=1 WHERE state<=0",
                        params![hash, size],
                    )?;
            // A previous transfer can have supplied a receipt
            // before this attachment was discovered.
            received(db, file.hash, file.size)?;
        }
    }
    let changed = files::get(db, key)?.is_none();
    if changed {
        files::put(db, key, file)?;
    }
    // The canonical empty file needs no transfer.
    if size == 0 && hash == blake3::hash(b"").as_bytes() {
        files::hold(db, file.hash, 0, Some(key.chat))?;
        received(db, file.hash, 0)?;
        return Ok((Decision::Kept, changed));
    }
    Ok((
        if here || files::get(db, key)?.is_some_and(|row| row.bytes == files::Bytes::Here) {
            Decision::Kept
        } else {
            Decision::Reserved
        },
        changed,
    ))
}

impl CoreStore {
    /// Protect anything unexplained before the first collection. Such a
    /// reservation records only the bytes found. It neither starts
    /// a transfer nor says that any chat gave us the file.
    pub fn inventory_house(
        &mut self,
        mut inventory: Inventory,
        stored: Vec<(BlobHash, Stored)>,
        last: bool,
    ) -> Result<Inventory> {
        ensure!(self.conn.house, "not a House store");
        self.files_tx(|db| {
            let first: bool = db.query_row(
                "SELECT NOT inventoried FROM house_scan WHERE id=1",
                [],
                |r| r.get(0),
            )?;
            let mut pinned = db.prepare("SELECT 1 FROM house_pins WHERE hash=?1")?;
            let mut reserve =
                db.prepare("INSERT OR IGNORE INTO house_pins(hash,size,state) VALUES(?1,?2,?3)")?;
            for (hash, content) in stored {
                let complete = matches!(content, Stored::Complete(_));
                let uses = files::uses_of_file(db, hash)?;
                let list = !uses.is_empty()
                    && uses.iter().all(|r| folders::is_list(&r.key))
                    && !pinned.exists([hash.as_bytes()])?;
                if first && !list {
                    let bytes = match content {
                        Stored::Missing => continue,
                        Stored::Complete(n) | Stored::Partial(n) | Stored::Damaged(n) => n,
                    };
                    let state = if matches!(content, Stored::Partial(_)) {
                        -1
                    } else {
                        0
                    };
                    reserve.execute(params![hash.as_bytes(), i64::try_from(bytes)?, state])?;
                }
                let (total, bytes) = match content {
                    Stored::Missing => {
                        if db
                            .prepare("SELECT 1 FROM house_pins WHERE hash=?1 AND state=2")?
                            .exists([hash.as_bytes()])?
                        {
                            inventory.damaged += 1;
                            lost(db, hash)?;
                        }
                        continue;
                    }
                    Stored::Complete(size) => (&mut inventory.complete, size),
                    Stored::Partial(bytes) => (&mut inventory.partial, bytes),
                    Stored::Damaged(_) => {
                        inventory.damaged += 1;
                        lost(db, hash)?;
                        continue;
                    }
                };
                if list {
                    inventory.lists.add(bytes)?;
                } else {
                    total.add(bytes)?;
                    if complete {
                        // A transfer may have synced before the process died,
                        // even if withdrawal already removed its last use.
                        recover(db, hash, bytes)?;
                    } else {
                        lost(db, hash)?;
                    }
                }
            }
            if first && last {
                db.execute("UPDATE house_scan SET inventoried=1 WHERE id=1", [])?;
            }
            Ok((inventory, false))
        })
    }

    /// The last live use can disappear while the bytes are being saved.
    pub fn house_pins(&self) -> Result<BTreeSet<BlobHash>> {
        if !self.conn.house {
            return Ok(BTreeSet::new());
        }
        let mut stmt = self.conn.prepare("SELECT hash FROM house_pins")?;
        let pins = stmt.query_map([], |r| Ok(BlobHash::from_bytes(r.get(0)?)))?;
        Ok(pins.collect::<rusqlite::Result<_>>()?)
    }

    /// Read one page of old attachments. The fold takes care of messages
    /// arriving or moving behind the cursor. True if another page is due.
    pub fn scan_house(&mut self) -> Result<bool> {
        ensure!(self.conn.house, "not a House store");
        let local = self.local_author();
        let tx = self.conn.transaction()?;
        let place = tx.query_row(
            "SELECT phase,row_or_chat,nr FROM house_scan WHERE id=1",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let after = match place {
            (0, 0, 0) => ItemPlace::Start,
            (1, row, 0) => ItemPlace::AfterRow(row),
            (2, chat, nr) => ItemPlace::AfterEntry(chat, nr),
            (3, 0, 0) => return Ok(false),
            _ => bail!("bad House scan position"),
        };
        let (page, next) = ordinary::all_items(&tx, after, files::STRAY_PAGE)?;
        let mut reader = effective::Statements::new(&tx);
        for (chat, feature, item) in page {
            if feature != FeatureLabel::Chat
                || !chat.is_channel_id()
                || !changes::is_readable(&tx, chat)?
            {
                continue;
            }
            let history = reader.load(&self.registry, chat, feature, &item, None)?;
            if let Ok(Some(shown)) = history.project(&self.registry, feature, &item, local) {
                sources(&tx, chat, &item, &shown)?;
            }
        }
        drop(reader);
        let position = match next {
            Some(ItemPlace::Start) => (0, 0, 0),
            Some(ItemPlace::AfterRow(row)) => (1, row, 0),
            Some(ItemPlace::AfterEntry(chat, nr)) => (2, chat, nr),
            None => (3, 0, 0),
        };
        tx.execute(
            "UPDATE house_scan SET phase=?1,row_or_chat=?2,nr=?3 WHERE id=1",
            position,
        )?;
        self.wakes.commit(tx)?;
        if next.is_none() {
            self.wakes.files_changed();
        }
        Ok(next.is_some())
    }
}

/// A whole look can change thousands of paths. Release deferred sources
/// for the next bounded turns with one write in the same transaction.
pub(crate) fn reconsider(db: &Connection) -> Result<()> {
    if db.house {
        db.execute("UPDATE house_scan SET pass=pass+1 WHERE id=1", [])?;
    }
    Ok(())
}

fn recover(db: &Connection, hash: BlobHash, size: u64) -> Result<()> {
    db.execute(
        "UPDATE file_bytes SET whole=1 WHERE hash=?1 AND reached=?2 AND NOT whole
         AND EXISTS(SELECT 1 FROM house_pins WHERE hash=?1 AND size=?2 AND state=1)",
        params![hash.as_bytes(), i64::try_from(size)?],
    )?;
    received(db, hash, size)
}

/// A restored channel may have been passed over while it was unreadable.
pub(crate) fn rescan(db: &Connection, chat: AudienceId) -> Result<bool> {
    if !db.house || !chat.is_channel_id() {
        return Ok(false);
    }
    Ok(db.execute(
        "UPDATE house_scan SET phase=0,row_or_chat=0,nr=0 WHERE phase<>0",
        [],
    )? != 0)
}

/// Retire this reason to fetch the file. A completed pin survives both
/// an ordinary withdrawal and the permanent loss of the message.
pub(crate) fn withdraw(db: &Connection, chat: AudienceId, item: &[u8]) -> Result<bool> {
    // A withdrawn bridge attachment no longer supplies native reposts
    // in its channel. Revisit just those aliases, preserving the name.
    db.execute(
        "UPDATE house_sources SET due=0 WHERE chat=?1 AND origin=0 AND (hash,size) IN
         (SELECT hash,size FROM house_sources WHERE chat=?1 AND item=?2 AND origin=1)",
        params![chat.as_bytes(), item],
    )?;
    Ok(db.execute(
        "UPDATE house_sources SET due=NULL,origin=-1 WHERE chat=?1 AND item=?2 AND origin>=0",
        params![chat.as_bytes(), item],
    )? > 0)
}

/// A source is evidence of a name, never of receipt. Only the creator
/// may replace a Chat attachment. Read the author's kind as admitted,
/// even if that device has since left or changed roles.
pub(crate) fn sources(
    db: &Connection,
    chat: AudienceId,
    item: &[u8],
    shown: &Projection,
) -> Result<bool> {
    if shown.files.is_empty() {
        if shown.view.status == lalia_contract::ItemStatus::Deleted {
            return withdraw(db, chat, item);
        }
        return Ok(false);
    }
    let Some(nr) = shown.primary.create_nr else {
        return Ok(false);
    };
    let short = names::find(db, chat.as_bytes())?;
    let author = db.query_row(
        "SELECT author FROM entries WHERE chat=?1 AND nr=?2",
        params![short, nr],
        |r| names::id(db, r.get(0)?),
    )?;
    let bridge = matches!(decode::<AuthorId>(&author)?, AuthorId::Device(_));
    let seen = crate::unix_now_ms();
    let mut write = db.prepare(
        "INSERT INTO house_sources(chat,item,part,hash,size,name,first_seen,origin)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT DO UPDATE SET name=excluded.name, origin=max(origin,excluded.origin), due=0
         WHERE name<>excluded.name OR origin<excluded.origin
            OR (due IS NULL AND origin=0 AND NOT EXISTS
                (SELECT 1 FROM files WHERE chat=?1 AND feature=?9 AND item=?2 AND part=?3
                   AND hash=?4 AND size=?5))",
    )?;
    let mut changed = false;
    for (part, file) in (0_u32..).zip(&shown.files) {
        changed |= write.execute(params![
            chat.as_bytes(),
            item,
            part,
            file.hash.as_bytes(),
            i64::try_from(file.size)?,
            file.name,
            seen,
            bridge,
            FeatureLabel::Chat.to_tag()
        ])? != 0;
    }
    Ok(changed)
}
