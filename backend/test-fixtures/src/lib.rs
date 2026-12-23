//! Typed preparation of disposable SQLite files between closing and reopening a store.
use anyhow::{Context, Result, ensure};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use rusqlite::{Connection, OpenFlags, Params, params};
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

fn count(db: &Connection, selection: &str, args: impl Params) -> Result<usize> {
    let n: i64 = db.query_row(&format!("SELECT count(*) FROM {selection}"), args, |r| {
        r.get(0)
    })?;
    Ok(n.try_into()?)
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
                 WHERE a=?1 AND signer=?2 AND kind=0 AND delivered=0)",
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

/// Replace the envelope of an entry as an old store has it, without a saved
/// hash, so that only its signature guards it. The store can be open and in use.
pub fn replace_unhashed(
    path: &Path,
    chat: AudienceId,
    event: EventId,
    envelope: &[u8],
) -> Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let rows = db.execute(
        "UPDATE accepted_entries SET envelope_cbor=?1, entry_hash=X''
         WHERE audience_id=?2 AND event_id=?3",
        params![envelope, chat.as_bytes(), event.as_bytes()],
    )?;
    ensure!(rows == 1, "expected one entry, replaced {rows}");
    Ok(())
}

fn check_count(actual: usize, expected: usize, operation: &str) -> Result<()> {
    ensure!(
        actual == expected,
        "{operation}: expected {expected} rows, changed {actual}"
    );
    Ok(())
}

/// Convert the benchmark reader's old accepted_events table once, on its private copy.
pub fn import_legacy(path: &Path, expected: usize) -> Result<()> {
    let (_guard, mut db) = open(path)?;
    let tx = db.transaction()?;
    let legacy: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='accepted_events')",
        [],
        |r| r.get(0),
    )?;
    if legacy {
        check_count(count(&tx, "entries", [])?, 0, "before legacy import")?;
        check_count(count(&tx, "items", [])?, 0, "before legacy import")?;
        check_count(count(&tx, "item_texts", [])?, 0, "before legacy import")?;
        let n = tx.execute(
            "INSERT INTO entries(chat, device, event, feature, item, mark, nr, first, author, stamp, received, payload)
             SELECT audience_id, author_dev, event_id, feature_tag, item_key, 0,
                    ROW_NUMBER() OVER (ORDER BY arrival, rowid),
                    ROW_NUMBER() OVER (ORDER BY arrival, rowid),
                    author_cbor, stamp_ms, received_ms, payload_cbor FROM accepted_events",
            [],
        )?;
        check_count(n, expected, "import history")?;
        // The initial open may already have created empty runs for saved
        // namespaces. Reopen must derive their counts from the imported rows.
        tx.execute_batch(
            "DROP TABLE item_texts; DROP TABLE items; DROP TABLE chats;
             DROP TABLE IF EXISTS chat_reactions; DROP TABLE IF EXISTS chat_messages;
             DROP TABLE accepted_events; DROP TABLE IF EXISTS audience_meta;
             DROP TABLE IF EXISTS local_client_ids;",
        )?;
        let n = tx.execute(
            "INSERT INTO meta(k, v) VALUES('next_nr', ?1) ON CONFLICT(k) DO UPDATE SET v=excluded.v",
            [i64::try_from(expected)?.to_be_bytes()],
        )?;
        check_count(n, 1, "set legacy high water")?;
    }
    check_count(count(&tx, "entries", [])?, expected, "history size")?;
    tx.commit()?;
    Ok(())
}

pub struct PostChange {
    pub chat: AudienceId,
    pub device: DeviceId,
    pub event: EventId,
    pub stamp: i64,
    pub received: Option<i64>,
    pub payload: Vec<u8>,
}

/// Rewrite each post exactly once, streaming large workloads in a single transaction.
pub fn rewrite_posts(path: &Path, edits: impl IntoIterator<Item = PostChange>) -> Result<()> {
    let (_guard, mut db) = open(path)?;
    let tx = db.transaction()?;
    let mut update = tx.prepare(
        "UPDATE entries SET stamp=?1, received=coalesce(?2,received), payload=?3
         WHERE chat=?4 AND device=?5 AND event=?6 AND mark=0",
    )?;
    for edit in edits {
        let n = update.execute(params![
            edit.stamp,
            edit.received,
            edit.payload,
            edit.chat.as_bytes(),
            edit.device.as_bytes(),
            edit.event.as_bytes()
        ])?;
        ensure!(
            n == 1,
            "expected one post {:?}/{:?}, found {n}",
            edit.chat,
            edit.event
        );
    }
    drop(update);
    tx.commit()?;
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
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
    pub received: Option<i64>,
    pub stamp: Option<Option<i64>>,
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
        let n = tx.execute(
            "UPDATE entries SET chat=coalesce(?3,chat), device=coalesce(?4,device),
             event=coalesce(?5,event), author=coalesce(?6,author), payload=coalesce(?7,payload),
             nr=coalesce(?8,nr), mark=coalesce(?9,mark), received=coalesce(?10,received),
             stamp=CASE WHEN ?11 THEN ?12 ELSE stamp END WHERE chat=?1 AND nr=?2",
            params![
                chat.as_bytes(),
                nr,
                c.chat,
                c.device,
                c.event,
                c.author,
                c.payload,
                c.nr,
                c.mark,
                c.received,
                c.stamp.is_some(),
                c.stamp.flatten()
            ],
        )?;
        ensure!(n == 1, "expected one entry at {chat:?}/{nr}, found {n}");
    }
    let n = tx.execute(
        "UPDATE chats SET version=version-1, entry_rows=(SELECT count(*) FROM entries WHERE chat=?1 AND nr>=1) WHERE chat=?1",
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

/// Recreate a closed version 5 store with stale reply positions.
pub fn old_reply_positions(path: &Path, positions: &[(AudienceId, i64)]) -> Result<()> {
    let (_guard, mut db) = open(path)?;
    let tx = db.transaction()?;
    for (chat, place) in positions {
        let n = tx.execute(
            "UPDATE items SET place=?1, time=?1 WHERE chat=?2 AND after IS NOT NULL",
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

/// Copy history and selected namespaces only. The reader builds its own projections.
pub fn seed_reader(source: &Path, reader: &Path, namespace: Option<AudienceId>) -> Result<()> {
    let (_source_guard, source) = lock(source)?;
    let (_guard, mut db) = open(reader)?;
    db.execute(
        "ATTACH DATABASE ?1 AS fixture",
        [source.to_str().context("non-UTF8 source path")?],
    )?;
    let tx = db.transaction()?;
    let n = tx.execute(
        "INSERT INTO audience_namespaces SELECT * FROM fixture.audience_namespaces
         WHERE ?1 IS NULL OR audience_id=?1",
        [namespace.as_ref().map(AudienceId::as_bytes)],
    )?;
    let expected = match namespace {
        Some(_) => 1,
        None => count(&tx, "fixture.audience_namespaces", [])?,
    };
    ensure!(expected > 0, "empty namespace fixture");
    check_count(n, expected, "copy namespaces")?;
    for (table, selection) in [
        (
            "meta",
            "fixture.meta WHERE k IN ('latest_roster_env', 'latest_roster_doc_key', 'next_nr')",
        ),
        ("accepted_entries", "fixture.accepted_entries"),
        ("entries", "fixture.entries"),
        ("author_block_counters", "fixture.author_block_counters"),
    ] {
        let expected = count(&tx, selection, [])?;
        ensure!(expected > 0, "empty fixture: {table}");
        let actual = tx.execute(
            &format!("INSERT INTO {table} SELECT * FROM {selection}"),
            [],
        )?;
        check_count(actual, expected, table)?;
    }
    tx.commit()?;
    Ok(())
}

/// Typed adversarial on-disk corruption fixture for integration tests (`structure-gate.md` §4d/§5).
/// Allows `lalia-node` integration tests to simulate disk corruption with ZERO `rusqlite` dependency.
#[derive(Debug, Clone)]
pub enum DiskCorruption {
    /// Overwrite `accepted_entries.envelope_cbor` (optionally scoped by audience/event).
    CorruptEnvelope {
        audience_id: Option<AudienceId>,
        event_id: Option<EventId>,
        bytes: Vec<u8>,
    },
    /// Delete all rows in `accepted_entries`.
    DeleteAcceptedEntries,
    /// Overwrite `item_texts.text` (optionally scoped by audience + feature + item key).
    CorruptItemText {
        audience_id: Option<AudienceId>,
        feature: Option<FeatureLabel>,
        item_key: Option<Vec<u8>>,
        text: String,
    },
    /// Overwrite `items.data` for the given audiences (e.g. triggering real diff work in bench3).
    CorruptItemData {
        audiences: Vec<AudienceId>,
        data: Vec<u8>,
    },
    /// Overwrite `entries.payload` for one entry.
    CorruptEntryPayload {
        audience_id: AudienceId,
        device: DeviceId,
        event_id: EventId,
        payload: Vec<u8>,
    },
    /// Overwrite one key in `meta`.
    CorruptMeta { key: String, bytes: Vec<u8> },
    /// Overwrite `sender_keys_store.payload`.
    CorruptSenderKeys { bytes: Vec<u8> },
    /// Delete disposable view rows (`items` + `item_texts`), optionally for one audience.
    WipeViews { audience_id: Option<AudienceId> },
    /// `DROP TABLE item_texts; DROP TABLE items;`.
    DropViewTables,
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
    /// Bulk insert closed-file encrypted mailbox records with their original keys.
    BulkInsertAcceptedEntries(Vec<(lalia_proto::wire::SignedEnvelope, Vec<u8>, u64)>),
    /// Damage the saved original, leaving its id and indexes intact.
    CorruptSyncRecord {
        audience_id: AudienceId,
        id: EntryHash,
        bytes: Vec<u8>,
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
    /// Remove only the expected winner pointer. Keep the entry and all candidates.
    DeleteSyncWinner {
        audience_id: AudienceId,
        device: DeviceId,
        event_id: EventId,
        id: EntryHash,
    },
    /// Reproduce a legacy profile from before the store mode marker.
    DeleteLegacyMode,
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
        DiskCorruption::CorruptEnvelope {
            audience_id,
            event_id: None,
            ..
        } => count(
            &conn,
            "accepted_entries WHERE ?1 IS NULL OR audience_id=?1",
            [audience_id.as_ref().map(AudienceId::as_bytes)],
        )?,
        DiskCorruption::DeleteAcceptedEntries => count(&conn, "accepted_entries", [])?,
        DiskCorruption::CorruptItemText { item_key: None, .. } => count(&conn, "item_texts", [])?,
        DiskCorruption::CorruptItemData { audiences, .. } => {
            let mut total = 0;
            for aud in audiences {
                let rows = count(&conn, "items WHERE chat=?1", [aud.as_bytes()])?;
                ensure!(rows > 0, "empty audience {aud:?}");
                total += rows;
            }
            total
        }
        DiskCorruption::WipeViews { audience_id } => count(
            &conn,
            "items WHERE ?1 IS NULL OR chat=?1",
            [audience_id.as_ref().map(AudienceId::as_bytes)],
        )?,
        DiskCorruption::SetChatState {
            audience_id: None, ..
        } => count(&conn, "chats", [])?,
        DiskCorruption::BulkInsertAcceptedEntries(rows) => rows.len(),
        DiskCorruption::CorruptEnvelope { .. }
        | DiskCorruption::CorruptSyncRecord { .. }
        | DiskCorruption::LoseSyncSequence { .. }
        | DiskCorruption::LoseSyncRecord { .. }
        | DiskCorruption::CorruptDmBody { .. }
        | DiskCorruption::MisdirectAttestation { .. }
        | DiskCorruption::DeleteSyncWinner { .. }
        | DiskCorruption::DeleteLegacyMode
        | DiskCorruption::CorruptItemText { .. }
        | DiskCorruption::CorruptEntryPayload { .. }
        | DiskCorruption::CorruptMeta { .. }
        | DiskCorruption::CorruptSenderKeys { .. }
        | DiskCorruption::SetAuthorSeq { .. }
        | DiskCorruption::SetChatState { .. } => 1,
        DiskCorruption::DropViewTables => {
            conn.execute_batch("DROP TABLE item_texts; DROP TABLE items;")?;
            conn.commit()?;
            return Ok(0);
        }
    };
    ensure!(expected > 0, "empty fixture selection");
    let changed = match fault {
        DiskCorruption::CorruptSyncRecord { audience_id, id, bytes } => conn.execute(
            "UPDATE sync_records SET raw=?3 WHERE a=?1 AND id=?2 AND raw<>?3",
            params![audience_id.as_bytes(), id.as_bytes(), bytes],
        )?,
        DiskCorruption::LoseSyncSequence { audience_id, id } => conn.execute(
            "UPDATE sync_records SET seq=NULL,origin=NULL WHERE a=? AND id=? AND seq IS NOT NULL",
            params![audience_id.as_bytes(), id.as_bytes()],
        )?,
        DiskCorruption::LoseSyncRecord { audience_id, id } => conn.execute(
            "DELETE FROM sync_records WHERE a=? AND id=?",
            params![audience_id.as_bytes(), id.as_bytes()],
        )?,
        DiskCorruption::CorruptDmBody { audience_id, bytes } => conn.execute(
            "UPDATE sync_bodies SET body=?2 WHERE a=?1 AND body<>?2",
            params![audience_id.as_bytes(), bytes],
        )?,
        DiskCorruption::MisdirectAttestation { audience_id, signer, id, other } => conn.execute(
            "UPDATE sync_attestations SET id=?4 WHERE a=?1 AND signer=?2 AND id=?3 AND id<>?4
             AND EXISTS (SELECT 1 FROM sync_attestations s JOIN sync_records r USING(a,signer,id)
                         WHERE s.a=?1 AND s.signer<>?2 AND s.id=?4 AND r.damage IS NULL)",
            params![audience_id.as_bytes(), signer.as_bytes(), id.as_bytes(), other.as_bytes()],
        )?,
        DiskCorruption::DeleteSyncWinner { audience_id, device, event_id, id } => conn.execute(
            "DELETE FROM sync_winners WHERE a=?1 AND signer=?2 AND event=?3 AND id=?4",
            params![audience_id.as_bytes(), device.as_bytes(), event_id.as_bytes(), id.as_bytes()],
        )?,
        DiskCorruption::DeleteLegacyMode => conn.execute(
            "DELETE FROM meta WHERE k='store_mode' AND v=?1",
            [b"legacy"],
        )?,
        DiskCorruption::CorruptEnvelope {
            audience_id,
            event_id,
            bytes,
        } => match (audience_id, event_id) {
            (Some(a), Some(e)) => conn.execute(
                "UPDATE accepted_entries SET envelope_cbor = ?1 WHERE audience_id = ?2 AND event_id = ?3",
                params![bytes, a.as_bytes().as_slice(), e.as_bytes().as_slice()],
            )?,
            (None, Some(e)) => conn.execute(
                "UPDATE accepted_entries SET envelope_cbor = ?1 WHERE event_id = ?2",
                params![bytes, e.as_bytes().as_slice()],
            )?,
            (Some(a), None) => conn.execute(
                "UPDATE accepted_entries SET envelope_cbor = ?1 WHERE audience_id = ?2",
                params![bytes, a.as_bytes().as_slice()],
            )?,
            (None, None) => {
                conn.execute("UPDATE accepted_entries SET envelope_cbor = ?1", params![bytes])?
            }
        },
        DiskCorruption::DeleteAcceptedEntries => conn.execute("DELETE FROM accepted_entries", [])?,
        DiskCorruption::CorruptItemText {
            audience_id,
            feature,
            item_key,
            text,
        } => {
            match (audience_id, feature, item_key) {
                (Some(a), Some(f), Some(k)) => conn.execute(
                    "UPDATE item_texts SET text = ?1
                     WHERE row IN (SELECT row FROM items WHERE chat = ?2 AND feature = ?3 AND item = ?4)",
                    params![text, a.as_bytes().as_slice(), i64::from(f.to_tag()), k],
                )?,
                (None,None,None) => conn.execute("UPDATE item_texts SET text = ?1", params![text])?,
                _ => anyhow::bail!("incomplete item identity"),
            }
        }
        DiskCorruption::CorruptItemData { audiences, data } => {
            let mut total = 0usize;
            for aud in audiences {
                let n = conn.execute(
                    "UPDATE items SET data = ?1 WHERE chat = ?2",
                    params![data.as_slice(), aud.as_bytes().as_slice()],
                )?;
                total += n;
            }
            total
        }
        DiskCorruption::CorruptEntryPayload {
            audience_id,
            device,
            event_id,
            payload,
        } => conn.execute(
            "UPDATE entries SET payload = ?1 WHERE chat = ?2 AND device = ?3 AND event = ?4 AND mark=0",
            params![
                payload,
                audience_id.as_bytes().as_slice(),
                device.as_bytes().as_slice(),
                event_id.as_bytes().as_slice(),
            ],
        )?,
        DiskCorruption::CorruptMeta { key, bytes } => conn.execute(
            "UPDATE meta SET v = ?1 WHERE k = ?2",
            params![bytes, key],
        )?,
        DiskCorruption::CorruptSenderKeys { bytes } => {
            conn.execute("UPDATE sender_keys_store SET payload = ?1", params![bytes])?
        }
        DiskCorruption::WipeViews { audience_id } => {
            let arg=[audience_id.as_ref().map(AudienceId::as_bytes)];
            let texts = "item_texts WHERE ?1 IS NULL OR row IN (SELECT row FROM items WHERE chat=?1)";
            let text_count=count(&conn,texts,arg)?;
            check_count(conn.execute(&format!("DELETE FROM {texts}"),arg)?,text_count,"wipe item text")?;
            conn.execute("DELETE FROM items WHERE ?1 IS NULL OR chat=?1",arg)?
        },
        DiskCorruption::DropViewTables => unreachable!(),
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
        DiskCorruption::BulkInsertAcceptedEntries(rows) => {
            let mut total = 0usize;
            {
                let mut stmt = conn.prepare(
                    "INSERT INTO accepted_entries
                     (audience_id, author_device, event_id, envelope_cbor, entry_hash, doc_key, block_no)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?;
                for (envelope,key,block) in rows {
                    let body: lalia_proto::sync_gate::EncryptedEntryBody =
                        lalia_proto::wire::decode(envelope.payload.as_ref())?;
                    total += stmt.execute(params![
                        body.audience_id.as_bytes(),
                        envelope.signer.as_bytes(),
                        body.event_id.as_bytes(),
                        lalia_proto::wire::encode(&envelope)?,
                        lalia_proto::seal::entry_envelope_hash(&envelope).as_bytes(),
                        key,
                        i64::try_from(block)?,
                    ])?;
                }
            }
            total
        }
    };
    check_count(changed, expected, "disk corruption")?;
    conn.commit()?;
    Ok(changed)
}
