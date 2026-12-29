//! Typed preparation of disposable SQLite files between closing and reopening a store.
use anyhow::{Context, Result, ensure};
use lalia_proto::chat::MessageRef;
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use rusqlite::{Connection, OpenFlags, Params, params};
use std::collections::BTreeSet;
use std::fs::File;
use std::path::{Path, PathBuf};

fn lock(path: &Path) -> Result<(File, PathBuf)> {
    let path = path.canonicalize()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(path.metadata()?.nlink() == 1, "hard-linked SQLite database");
    }
    let mut sidecar = path.as_os_str().to_owned();
    sidecar.push(".writer");
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(sidecar)?;
    file.try_lock().context("fixture requires a closed store")?;
    Ok((file, path))
}

fn open(path: &Path) -> Result<(File, Connection)> {
    let (guard, path) = lock(path)?;
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    Ok((guard, db))
}

#[derive(Clone, Copy, Debug)]
pub enum IncompatibleSetting {
    AutoVacuumFull,
    AutoVacuumIncremental,
    PageSize8192,
    Utf16Le,
}

/// Create a new file with exactly one incompatible format setting.
pub fn incompatible_store(path: &Path, setting: IncompatibleSetting) -> Result<()> {
    use IncompatibleSetting::{AutoVacuumFull, AutoVacuumIncremental, PageSize8192, Utf16Le};
    let (vacuum, size, encoding) = match setting {
        AutoVacuumFull => (1, 4096, "UTF-8"),
        AutoVacuumIncremental => (2, 4096, "UTF-8"),
        PageSize8192 => (0, 8192, "UTF-8"),
        Utf16Le => (0, 4096, "UTF-16le"),
    };
    std::fs::File::create_new(path)?;
    let (_guard, db) = open(path)?;
    db.pragma_update(None, "page_size", size)?;
    db.pragma_update(None, "encoding", encoding)?;
    db.pragma_update(None, "auto_vacuum", vacuum)?;
    db.execute_batch(
        "CREATE TABLE original(value TEXT); INSERT INTO original VALUES('preserve');",
    )?;
    ensure!(
        db.pragma_query_one::<i32>(None, "page_size")? == size
            && db.pragma_query_one::<String>(None, "encoding")? == encoding
            && db.pragma_query_one::<i32>(None, "auto_vacuum")? == vacuum,
        "failed to create {setting:?} fixture"
    );
    Ok(())
}

/// The number of an id in the large tables, as the store gives it.
pub fn number(db: &Connection, id: &[u8]) -> Result<i64> {
    db.execute("INSERT OR IGNORE INTO names(id) VALUES(?)", [id])?;
    Ok(db.query_row("SELECT short FROM names WHERE id=?", [id], |r| r.get(0))?)
}

/// The number of an item, made of the first 32 bytes of its key and the rest.
pub fn item(db: &Connection, key: &[u8]) -> Result<i64> {
    let (head, rest) = key.split_at(key.len().min(32));
    let head = number(db, head)?;
    db.execute(
        "INSERT OR IGNORE INTO item_keys(rest,head) VALUES(?,?)",
        params![rest, head],
    )?;
    Ok(db.query_row(
        "SELECT key_no FROM item_keys WHERE rest=? AND head=?",
        params![rest, head],
        |r| r.get(0),
    )?)
}

/// A record for an entry that a test writes itself. It can be read, but it
/// has no signature.
pub fn saying(db: &Connection, chat: i64, device: i64, payload: &[u8]) -> Result<i64> {
    db.execute(
        "INSERT INTO sync_records(a,id,signer,kind,status,size,charge,own,proof,body)
         VALUES(?,randomblob(32),?,0,0,1,0,0,X'',?)",
        params![chat, device, payload],
    )?;
    Ok(db.last_insert_rowid())
}

fn set_count(
    db: &Connection,
    chat: AudienceId,
    device: &[u8],
    event: &[u8],
    count: &str,
) -> Result<usize> {
    Ok(db.execute(
        &format!(
            "UPDATE entries SET count={count} WHERE chat=(SELECT short FROM names WHERE id=?)
             AND device=(SELECT short FROM names WHERE id=?) AND event=? AND item IS NULL AND mark=0"
        ),
        params![chat.as_bytes(), device, event],
    )?)
}

fn count(db: &Connection, selection: &str, args: impl Params) -> Result<usize> {
    let n: i64 = db.query_row(&format!("SELECT count(*) FROM {selection}"), args, |r| {
        r.get(0)
    })?;
    Ok(n.try_into()?)
}

/// Inspect the originals themselves, including displaced versions that
/// wouldn't be visible through a window or the comparison set.
pub fn check_erased_bodies(path: &Path) -> Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    ensure!(
        !db.prepare(
            "SELECT 1 FROM sync_erased e CROSS JOIN sync_records r
         WHERE r.a=e.a AND r.signer=e.device AND r.event=e.event AND r.kind=0
         AND (r.has_erase=0 OR r.raw IS NULL)
         AND (r.body IS NOT NULL OR r.raw IS NOT NULL) LIMIT 1"
        )?
        .exists([])?,
        "a settled store kept a body named by an applied erase"
    );
    Ok(())
}

/// Read the saved count of a device's unconfirmed entries, and count them, in
/// one query for each chat. The store can be open and in use.
pub fn unconfirmed<const N: usize>(
    path: &Path,
    chats: [AudienceId; N],
    device: DeviceId,
) -> Result<[(u64, u64); N]> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut read = db.prepare(
        "SELECT coalesce((SELECT unconfirmed FROM sync_audiences WHERE a=?1),0),
                (SELECT count(*) FROM sync_records
                 WHERE a=(SELECT short FROM names WHERE id=?1) AND signer=(SELECT short FROM names WHERE id=?2) AND kind=0 AND delivered=0)",
    )?;
    let mut counts = [(0, 0); N];
    for (chat, count) in chats.iter().zip(&mut counts) {
        let (saved, rows): (i64, i64) = read
            .query_row([chat.as_bytes(), device.as_bytes()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        *count = (saved.try_into()?, rows.try_into()?);
    }
    Ok(counts)
}

/// Of a message without a row only the count is saved for the view. A lower one
/// never passes the last count of its writer, which no loss of a view changes.
fn damage_text(
    db: &Connection,
    chat: AudienceId,
    feature: FeatureLabel,
    key: &[u8],
    text: &str,
) -> Result<usize> {
    let texts = db.execute(
        "UPDATE item_texts SET text=?4
         WHERE row IN (SELECT row FROM items WHERE chat=(SELECT short FROM names WHERE id=?1) AND feature=?2 AND item=?3)",
        params![chat.as_bytes(), i64::from(feature.to_tag()), item(db, key)?, text],
    )?;
    match key.split_at_checked(32) {
        Some((device, event)) if texts == 0 => {
            set_count(db, chat, device, event, "ifnull(count,stamp)-1")
        }
        _ => Ok(texts),
    }
}

/// Change what is saved of the view of an item. The store can be open and in use.
pub fn damage_open_text(
    path: &Path,
    chat: AudienceId,
    feature: FeatureLabel,
    item: &[u8],
) -> Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let rows = damage_text(&db, chat, feature, item, "damaged")?;
    check_count(rows, 1, "damage an open text")
}

fn check_count(actual: usize, expected: usize, operation: &str) -> Result<()> {
    ensure!(
        actual == expected,
        "{operation}: expected {expected} rows, changed {actual}"
    );
    Ok(())
}

pub fn stale_item_data(path: &Path, expected: usize, reset_place: bool) -> Result<()> {
    let (_guard, db) = open(path)?;
    let sql = if reset_place {
        "UPDATE items SET place=stamp, data=X'a0'"
    } else {
        "UPDATE items SET data=X'a0'"
    };
    check_count(db.execute(sql, [])?, expected, "invalidate item data")?;
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    Ok(())
}

/// Unspecified columns keep their original values. `Some(None)` clears the stamp.
#[derive(Debug, Clone, Default)]
pub struct EntryChange {
    pub chat: Option<Vec<u8>>,
    pub device: Option<Vec<u8>>,
    pub event: Option<Vec<u8>>,
    pub author: Option<Vec<u8>>,
    pub payload: Option<Vec<u8>>,
    pub nr: Option<i64>,
    pub mark: Option<i64>,
    pub stamp: Option<Option<i64>>,
    pub count: Option<Option<i64>>,
}

fn require_rank_schema(db: &Connection) -> Result<()> {
    let current: bool = db.query_row(
        "SELECT (SELECT count(*) FROM sqlite_schema WHERE type='table' AND name IN
         ('chats','items','item_texts','refold_keys','ranks','chat_access'))=6
         AND NOT EXISTS(SELECT 1 FROM chats WHERE version!=9)",
        [],
        |r| r.get(0),
    )?;
    ensure!(current, "expected version 9 with ranks");
    Ok(())
}

/// Leave one incorrect derived rank for the ordinary upgrade walk to replace.
pub fn stale_rank(path: &Path, chat: AudienceId, nr: i64) -> Result<()> {
    let (_guard, mut db) = open(path)?;
    let tx = db.transaction()?;
    require_rank_schema(&tx)?;
    let n = tx.execute(
        "UPDATE ranks SET item=X'',role=NULL,bucket=NULL,stamp=NULL,device=NULL,event=NULL
         WHERE chat=?1 AND nr=?2",
        params![chat.as_bytes(), nr],
    )?;
    check_count(n, 1, "poison rank")?;
    let n = tx.execute(
        "UPDATE chats SET version=version-1 WHERE chat=?1",
        [chat.as_bytes()],
    )?;
    check_count(n, 1, "schedule rank rebuild")?;
    tx.commit()?;
    Ok(())
}

/// Reproduce the previous projection schema without changing any version.
pub fn without_ranks(path: &Path) -> Result<()> {
    let (_guard, db) = open(path)?;
    require_rank_schema(&db)?;
    db.execute("DROP TABLE ranks", [])?;
    Ok(())
}

/// Prepare an upgrade, preserving the old projection until the real rebuild runs.
pub fn old_view(path: &Path, chat: AudienceId, changes: &[(EntryChange, i64)]) -> Result<()> {
    let (_guard, mut db) = open(path)?;
    let tx = db.transaction()?;
    for (c, nr) in changes {
        let new = |id: &Option<Vec<u8>>| id.as_ref().map(|id| number(&tx, id)).transpose();
        if let Some(payload) = &c.payload {
            let (a, device) = tx.query_row(
                "SELECT chat,device FROM entries WHERE chat=(SELECT short FROM names WHERE id=?1) AND nr=?2",
                params![chat.as_bytes(), nr],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let record = saying(&tx, a, device, payload)?;
            tx.execute(
                "UPDATE sync_records SET hour=(SELECT r.hour FROM entries e JOIN sync_records r ON r.record_no=e.record
                 WHERE e.chat=?1 AND e.nr=?2) WHERE record_no=?3",
                params![a, nr, record],
            )?;
            tx.execute(
                "UPDATE entries SET record=?3 WHERE chat=(SELECT short FROM names WHERE id=?1) AND nr=?2",
                params![chat.as_bytes(), nr, record],
            )?;
        }
        let n = tx.execute(
            "UPDATE entries SET chat=coalesce(?3,chat), device=coalesce(?4,device),
             event=coalesce(?5,event), author=coalesce(?6,author),
             nr=coalesce(?7,nr), mark=coalesce(?8,mark),
             stamp=CASE WHEN ?9 THEN ?10 ELSE stamp END,
             count=CASE WHEN ?11 THEN ?12 ELSE count END
             WHERE chat=(SELECT short FROM names WHERE id=?1) AND nr=?2",
            params![
                chat.as_bytes(),
                nr,
                new(&c.chat)?,
                new(&c.device)?,
                c.event,
                new(&c.author)?,
                c.nr,
                c.mark,
                c.stamp.is_some(),
                c.stamp.flatten(),
                c.count.is_some(),
                c.count.flatten()
            ],
        )?;
        ensure!(n == 1, "expected one entry at {chat:?}/{nr}, found {n}");
    }
    let n = tx.execute(
        "UPDATE chats SET version=version-1, entry_rows=(SELECT count(*) FROM entries
         WHERE chat=(SELECT short FROM names WHERE id=?1) AND nr>=1) WHERE chat=?1",
        [chat.as_bytes()],
    )?;
    ensure!(n == 1, "expected one chat {chat:?}, found {n}");
    tx.commit()?;
    Ok(())
}

/// Keep the entries of a closed store, but not the answers to its commands.
/// A restored store is like this after its entries came back from a peer.
pub fn lose_answers(path: &Path) -> Result<()> {
    let (_guard, db) = open(path)?;
    db.execute("DELETE FROM sent", [])?;
    Ok(())
}

/// Continue a legacy history after receiving an erase before its target.
/// The old writer stored the whole signed record but learned no names.
pub fn forget_early_name(path: &Path) -> Result<()> {
    let (_guard, db) = open(path)?;
    ensure!(db.execute("DELETE FROM sync_erased WHERE pending IS NULL", [])? == 1);
    Ok(())
}

/// Recreate the last numbered layout that kept key 12 without interpreting
/// it. Use only histories in which no target has yet been removed.
pub fn before_erasure(path: &Path) -> Result<()> {
    let (_guard, mut db) = open(path)?;
    let tx = db.transaction()?;
    ensure!(
        !tx.prepare("SELECT 1 FROM sync_jobs WHERE kind IN (8,9,10)")?
            .exists([])?
    );
    tx.execute_batch(
        "DROP TABLE sync_erased;
         DROP INDEX sync_other_versions;
         ALTER TABLE sync_records DROP COLUMN displaced;
         ALTER TABLE sync_records DROP COLUMN has_erase;
         CREATE INDEX sync_held ON sync_records(a,signer,event,author_seq DESC,id) WHERE status=2;
         PRAGMA user_version=7;",
    )?;
    tx.commit()?;
    Ok(())
}

/// Recreate a closed version 5 store with stale reply positions.
pub fn old_reply_positions(path: &Path, positions: &[(AudienceId, i64)]) -> Result<()> {
    let (_guard, mut db) = open(path)?;
    let tx = db.transaction()?;
    for (chat, place) in positions {
        let n = tx.execute(
            "UPDATE items SET place=?1, time=?1 WHERE chat=(SELECT short FROM names WHERE id=?2) AND after IS NOT NULL",
            params![place, chat.as_bytes()],
        )?;
        ensure!(n == 1, "expected one reply in {chat:?}, found {n}");
    }
    tx.execute_batch(
        "DROP INDEX idx_items_generation;
         ALTER TABLE items DROP COLUMN generation;
         ALTER TABLE chats DROP COLUMN sweeping;
         ALTER TABLE chats DROP COLUMN generation;",
    )?;
    let n = tx.execute("UPDATE chats SET version=5", [])?;
    ensure!(n == positions.len(), "unexpected chat count {n}");
    tx.commit()?;
    Ok(())
}

/// What a record in parts can be damaged in.
#[derive(Debug, Clone)]
pub enum SyncPart {
    Body(Vec<u8>),
    Signature([u8; 64]),
    /// The signed number of the author, which has a column.
    Number(u64),
}

/// Typed adversarial on-disk corruption fixture for integration tests (`structure-gate.md` §4d/§5).
/// Allows `lalia-node` integration tests to simulate disk corruption with ZERO `rusqlite` dependency.
#[derive(Debug, Clone)]
pub enum DiskCorruption {
    /// Overwrite `item_texts.text` (optionally scoped by audience + feature + item key).
    /// An item without a row has no text here. The count that is saved with its entry goes wrong.
    CorruptItemText {
        audience_id: Option<AudienceId>,
        feature: Option<FeatureLabel>,
        item_key: Option<Vec<u8>>,
        text: String,
    },
    /// Overwrite the saved count of a message without a row, as `entries.count` keeps it.
    SetMessageCount {
        audience_id: AudienceId,
        id: MessageRef,
        count: Option<i64>,
    },
    /// Overwrite `items.data` for the given audiences (e.g. triggering real diff work in bench3).
    CorruptItemData {
        audiences: Vec<AudienceId>,
        data: Vec<u8>,
    },
    /// Overwrite one key in `meta`.
    CorruptMeta { key: String, bytes: Vec<u8> },
    /// Overwrite `sender_keys_store.payload`.
    CorruptSenderKeys { bytes: Vec<u8> },
    /// Delete disposable view rows (`items` + `item_texts`), optionally for one audience.
    WipeViews { audience_id: Option<AudienceId> },
    /// `DROP TABLE item_texts; DROP TABLE items;`.
    DropViewTables,
    /// Take the table of drafts away, so that reading it fails, or put it back.
    HideDrafts(bool),
    /// Fail a window read while it looks for the local action, or restore it.
    HideSent(bool),
    /// Set `chats.version` and `chats.next` (optionally for one audience).
    SetChatState {
        audience_id: Option<AudienceId>,
        version: Option<u32>,
        next: Option<Option<i64>>,
    },
    /// Set `author_block_counters.entry_count` for one `(audience_id, device)`.
    SetAuthorSeq {
        audience_id: AudienceId,
        device: DeviceId,
        count: u64,
    },
    /// Damage the saved original, leaving its id and indexes intact.
    CorruptSyncRecord {
        audience_id: AudienceId,
        id: EntryHash,
        bytes: Vec<u8>,
    },
    /// Change one part of a record that is kept in parts.
    CorruptSyncPart {
        audience_id: AudienceId,
        id: EntryHash,
        part: SyncPart,
    },
    /// Lose the hour of a held entry, leaving its signed original intact.
    LoseHeldHour {
        audience_id: AudienceId,
        id: EntryHash,
    },
    /// Change a held entry's saved hour without changing its signed original.
    SetHeldHour {
        audience_id: AudienceId,
        id: EntryHash,
        hour: i64,
    },
    /// Lose the inclusion sequence of a record, leaving its comparison key.
    LoseSyncSequence {
        audience_id: AudienceId,
        id: EntryHash,
    },
    /// Lose a saved record, leaving its comparison key.
    LoseSyncRecord {
        audience_id: AudienceId,
        id: EntryHash,
    },
    /// Damage a present DM body without changing any membership slots.
    CorruptDmBody {
        audience_id: AudienceId,
        bytes: Vec<u8>,
    },
    /// Point one attestation slot at another signer's intact winner in this DM.
    MisdirectAttestation {
        audience_id: AudienceId,
        signer: DeviceId,
        id: EntryHash,
        other: EntryHash,
    },
    /// Leave one entry for a whole page, as a version did that could not show it.
    HidePage {
        audience_id: AudienceId,
        id: EntryHash,
    },
    /// Lose what the entry names. Keep the entry and all candidates.
    DeleteSyncWinner {
        audience_id: AudienceId,
        device: DeviceId,
        event_id: EventId,
        id: EntryHash,
    },
    /// Keep both originals, but make one event point at the other's bytes.
    MisdirectSyncWinner {
        audience_id: AudienceId,
        id: EntryHash,
        other: EntryHash,
    },
}

/// Apply one typed `DiskCorruption` directly to a SQLite database file on disk.
pub fn apply_disk_corruption(db_path: &Path, fault: DiskCorruption) -> Result<usize> {
    let (_guard, db) = open(db_path)?;
    corrupt(db, fault)
}

/// The same while a store has the file open: opening it again would find
/// some of these faults before anybody reads the bytes.
pub fn corrupt_open_store(db_path: &Path, fault: DiskCorruption) -> Result<usize> {
    let db = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    corrupt(db, fault)
}

fn corrupt(mut db: Connection, fault: DiskCorruption) -> Result<usize> {
    let conn = db.transaction()?;
    let expected = match &fault {
        DiskCorruption::CorruptItemText { item_key: None, .. } => count(&conn, "item_texts", [])?,
        DiskCorruption::CorruptItemData { audiences, .. } => {
            let mut total = 0;
            for aud in audiences {
                let rows = count(
                    &conn,
                    "items WHERE chat=(SELECT short FROM names WHERE id=?1)",
                    [aud.as_bytes()],
                )?;
                ensure!(rows > 0, "empty audience {aud:?}");
                total += rows;
            }
            total
        }
        DiskCorruption::WipeViews { audience_id } => count(
            &conn,
            "items WHERE ?1 IS NULL OR chat=(SELECT short FROM names WHERE id=?1)",
            [audience_id.as_ref().map(AudienceId::as_bytes)],
        )?,
        DiskCorruption::SetChatState {
            audience_id: None, ..
        } => count(&conn, "chats", [])?,
        DiskCorruption::CorruptSyncRecord { .. }
        | DiskCorruption::LoseHeldHour { .. }
        | DiskCorruption::SetHeldHour { .. }
        | DiskCorruption::CorruptSyncPart { .. }
        | DiskCorruption::LoseSyncSequence { .. }
        | DiskCorruption::LoseSyncRecord { .. }
        | DiskCorruption::CorruptDmBody { .. }
        | DiskCorruption::MisdirectAttestation { .. }
        | DiskCorruption::HidePage { .. }
        | DiskCorruption::DeleteSyncWinner { .. }
        | DiskCorruption::MisdirectSyncWinner { .. }
        | DiskCorruption::CorruptItemText { .. }
        | DiskCorruption::SetMessageCount { .. }
        | DiskCorruption::CorruptMeta { .. }
        | DiskCorruption::CorruptSenderKeys { .. }
        | DiskCorruption::SetAuthorSeq { .. }
        | DiskCorruption::SetChatState { .. } => 1,
        DiskCorruption::DropViewTables => {
            conn.execute_batch("DROP TABLE item_texts; DROP TABLE items;")?;
            conn.commit()?;
            return Ok(0);
        }
        DiskCorruption::HideDrafts(hidden) | DiskCorruption::HideSent(hidden) => {
            let table = if matches!(fault, DiskCorruption::HideDrafts(_)) {
                "drafts"
            } else {
                "sent"
            };
            let (from, to) = if *hidden {
                (table, "away")
            } else {
                ("away", table)
            };
            conn.execute_batch(&format!("ALTER TABLE {from} RENAME TO {to}"))?;
            conn.commit()?;
            return Ok(0);
        }
    };
    // A chat of ordinary messages has no view to wipe.
    let empty = matches!(fault, DiskCorruption::WipeViews { .. });
    ensure!(expected > 0 || empty, "empty fixture selection");
    let changed = match fault {
        DiskCorruption::LoseHeldHour { audience_id, id } => conn.execute(
            "UPDATE sync_records SET hour=NULL WHERE a=(SELECT short FROM names WHERE id=?1) AND id=?2 AND status>1 AND hour IS NOT NULL",
            params![audience_id.as_bytes(), id.as_bytes()],
        )?,
        DiskCorruption::SetHeldHour { audience_id, id, hour } => conn.execute(
            "UPDATE sync_records SET hour=?3 WHERE a=(SELECT short FROM names WHERE id=?1) AND id=?2 AND status>1 AND hour IS NOT ?3",
            params![audience_id.as_bytes(), id.as_bytes(), hour],
        )?,
        DiskCorruption::CorruptSyncRecord { audience_id, id, bytes } => conn.execute(
            "UPDATE sync_records SET raw=?3,proof=NULL,body=NULL WHERE a=(SELECT short FROM names WHERE id=?1) AND id=?2 AND raw IS NOT ?3",
            params![audience_id.as_bytes(), id.as_bytes(), bytes],
        )?,
        DiskCorruption::CorruptSyncPart { audience_id, id, part } => {
            let row = "a=(SELECT short FROM names WHERE id=?1) AND id=?2 AND raw IS NULL";
            let at = params![audience_id.as_bytes(), id.as_bytes()];
            let (column, value): (_, rusqlite::types::Value) = match part {
                SyncPart::Body(body) => ("body", body.into()),
                SyncPart::Signature(signature) => {
                    let sql = format!("SELECT proof FROM sync_records WHERE {row}");
                    let mut proof: Vec<u8> = conn.query_row(&sql, at, |r| r.get(0))?;
                    // The first field of the array.
                    proof[3..67].copy_from_slice(&signature);
                    ("proof", proof.into())
                }
                SyncPart::Number(number) => ("author_seq", i64::try_from(number)?.into()),
            };
            conn.execute(
                &format!("UPDATE sync_records SET {column}=?3 WHERE {row} AND {column} IS NOT ?3"),
                params![audience_id.as_bytes(), id.as_bytes(), value],
            )?
        }
        DiskCorruption::LoseSyncSequence { audience_id, id } => conn.execute(
            "UPDATE sync_records SET seq=NULL,origin=NULL WHERE a=(SELECT short FROM names WHERE id=?) AND id=? AND seq IS NOT NULL",
            params![audience_id.as_bytes(), id.as_bytes()],
        )?,
        DiskCorruption::LoseSyncRecord { audience_id, id } => conn.execute(
            "DELETE FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?) AND id=?",
            params![audience_id.as_bytes(), id.as_bytes()],
        )?,
        DiskCorruption::CorruptDmBody { audience_id, bytes } => conn.execute(
            "UPDATE sync_bodies SET body=?2 WHERE a=?1 AND body<>?2",
            params![audience_id.as_bytes(), bytes],
        )?,
        DiskCorruption::MisdirectAttestation { audience_id, signer, id, other } => conn.execute(
            "UPDATE sync_attestations SET id=?4 WHERE a=?1 AND signer=?2 AND id=?3 AND id<>?4
             AND EXISTS (SELECT 1 FROM sync_attestations s JOIN names a ON a.id=s.a JOIN names d ON d.id=s.signer
                           JOIN sync_records r ON r.a=a.short AND r.signer=d.short AND r.id=s.id
                         WHERE s.a=?1 AND s.signer<>?2 AND s.id=?4 AND r.damage IS NULL)",
            params![audience_id.as_bytes(), signer.as_bytes(), id.as_bytes(), other.as_bytes()],
        )?,
        DiskCorruption::HidePage { audience_id, id } => {
            let page = "(SELECT record_no FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?1) AND id=?2)";
            let at = params![audience_id.as_bytes(), id.as_bytes()];
            conn.execute(&format!("DELETE FROM entries WHERE record={page} AND nr>(SELECT min(nr) FROM entries WHERE record={page})"), at)?;
            conn.execute(&format!("UPDATE entries SET number=0,count=NULL,event=(SELECT event FROM sync_records WHERE record_no=record) WHERE record={page}"), at)?
        }
        DiskCorruption::DeleteSyncWinner { audience_id, device, event_id, id } => conn.execute(
            "UPDATE entries SET record=NULL WHERE mark=0 AND record IN (SELECT record_no FROM sync_records
             WHERE a=(SELECT short FROM names WHERE id=?1) AND signer=(SELECT short FROM names WHERE id=?2) AND event=?3 AND id=?4)",
            params![audience_id.as_bytes(), device.as_bytes(), event_id.as_bytes(), id.as_bytes()],
        )?,
        DiskCorruption::MisdirectSyncWinner { audience_id, id, other } => conn.execute(
            "UPDATE entries SET record=(SELECT record_no FROM sync_records WHERE a=entries.chat AND id=?3)
             WHERE chat=(SELECT short FROM names WHERE id=?1) AND mark=0
             AND record=(SELECT record_no FROM sync_records WHERE a=entries.chat AND id=?2)
             AND EXISTS(SELECT 1 FROM sync_records WHERE a=entries.chat AND id=?3 AND id<>?2)",
            params![audience_id.as_bytes(), id.as_bytes(), other.as_bytes()],
        )?,
        DiskCorruption::CorruptItemText {
            audience_id,
            feature,
            item_key,
            text,
        } => {
            match (audience_id, feature, item_key) {
                (Some(a), Some(f), Some(k)) => {
                    damage_text(&conn, a, f, &k, &text)?
                }
                (None,None,None) => conn.execute("UPDATE item_texts SET text = ?1", params![text])?,
                _ => anyhow::bail!("incomplete item identity"),
            }
        }
        DiskCorruption::SetMessageCount { audience_id, id, count } => {
            let count = count.map_or("NULL".to_owned(), |n| n.to_string());
            set_count(&conn, audience_id, id.device.as_bytes(), id.event_id.as_bytes(), &count)?
        }
        DiskCorruption::CorruptItemData { audiences, data } => {
            let mut total = 0usize;
            for aud in audiences {
                let n = conn.execute(
                    "UPDATE items SET data = ?1 WHERE chat=(SELECT short FROM names WHERE id=?2)",
                    params![data.as_slice(), aud.as_bytes().as_slice()],
                )?;
                total += n;
            }
            total
        }
        DiskCorruption::CorruptMeta { key, bytes } => conn.execute(
            "UPDATE meta SET v = ?1 WHERE k = ?2",
            params![bytes, key],
        )?,
        DiskCorruption::CorruptSenderKeys { bytes } => {
            conn.execute("UPDATE sender_keys_store SET payload = ?1", params![bytes])?
        }
        DiskCorruption::WipeViews { audience_id } => {
            let arg=[audience_id.as_ref().map(AudienceId::as_bytes)];
            let texts = "item_texts WHERE ?1 IS NULL OR row IN (SELECT row FROM items WHERE chat=(SELECT short FROM names WHERE id=?1))";
            let text_count=count(&conn,texts,arg)?;
            check_count(conn.execute(&format!("DELETE FROM {texts}"),arg)?,text_count,"wipe item text")?;
            conn.execute("DELETE FROM items WHERE ?1 IS NULL OR chat=(SELECT short FROM names WHERE id=?1)",arg)?
        },
        DiskCorruption::DropViewTables
        | DiskCorruption::HideDrafts(_)
        | DiskCorruption::HideSent(_) => unreachable!(),
        DiskCorruption::SetChatState {
            audience_id,
            version,
            next,
        } => {
            ensure!(version.is_some() || next.is_some(), "no chat change");
            conn.execute("UPDATE chats SET version=coalesce(?1,version),
                next=CASE WHEN ?2 THEN ?3 ELSE next END WHERE ?4 IS NULL OR chat=?4",
                params![version, next.is_some(), next.flatten(), audience_id.as_ref().map(AudienceId::as_bytes)])?
        }
        DiskCorruption::SetAuthorSeq {
            audience_id,
            device,
            count,
        } => conn.execute(
            "INSERT INTO author_block_counters(audience_id, author_device, entry_count)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(audience_id, author_device) DO UPDATE SET entry_count = excluded.entry_count",
            params![
                audience_id.as_bytes().as_slice(),
                device.as_bytes().as_slice(),
                i64::try_from(count)?,
            ],
        )?,
    };
    check_count(changed, expected, "disk corruption")?;
    conn.commit()?;
    Ok(changed)
}

/// The hash of a file, and a second name with it: that of a chat or an item.
pub type Named = (Vec<u8>, Vec<u8>);

/// What the store knows of files: the first file of each chat message, the
/// ways to the bytes and whether they are here, and how many messages wait for
/// somebody to look at their files.
#[derive(Debug, PartialEq, Eq)]
pub struct FileTables {
    pub files: BTreeSet<Named>,
    pub bytes: BTreeSet<(Named, bool)>,
    pub found: i64,
}

/// An older version read another file in each of these messages, and no row
/// tells of anything else. It found the messages of `found` last.
pub fn other_files(
    path: &Path,
    items: &[(AudienceId, Vec<u8>)],
    found: &[(AudienceId, i64)],
) -> Result<()> {
    let (_guard, mut db) = open(path)?;
    let tx = db.transaction()?;
    tx.execute_batch("DELETE FROM files; DELETE FROM file_bytes; DELETE FROM found_messages;")?;
    for (chat, item) in items {
        tx.execute(
            "INSERT INTO files(chat,feature,item,part,hash,size,name) VALUES(?1,?2,?3,0,?4,1,'old')",
            params![chat.as_bytes(), FeatureLabel::Chat.to_tag(), item, [0xee_u8; 32]],
        )?;
    }
    for (chat, nr) in found {
        tx.execute(
            "INSERT INTO found_messages(chat,nr) VALUES(?1,?2)",
            params![chat.as_bytes(), nr],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn file_tables(path: &Path) -> Result<FileTables> {
    let (_guard, db) = open(path)?;
    let mut files = db.prepare("SELECT hash,item FROM files WHERE part=0")?;
    let files = files.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut bytes = db.prepare("SELECT hash,chat,whole FROM file_bytes")?;
    let bytes = bytes.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?;
    Ok(FileTables {
        files: files.collect::<rusqlite::Result<_>>()?,
        bytes: bytes.collect::<rusqlite::Result<_>>()?,
        found: db.query_row("SELECT count(*) FROM found_messages", [], |r| r.get(0))?,
    })
}
