//! Typed store observations and paged snapshots from a pinned read transaction.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use crate::db::Connection;
use anyhow::{Context, Result, ensure};
use lalia_contract::{
    DraftRecord, FeatureDef, FeatureOps, StoreDamageRow, WindowCursor, WindowPage, WindowPart,
    WindowReadError,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId, NetworkId};
use lalia_proto::personal::AlertLevel;
use lalia_proto::sync_gate::FeatureLabel;
use rusqlite::{MAIN_DB, OpenFlags, Row, params_from_iter, types::Value, wal::CheckpointMode};

pub use crate::checkpoint::CHECKPOINT_PAGES;
use crate::rebuild::{ChatRunState, damage_from_row};
pub use crate::sqlite::{
    AutoVacuum, Encoding, JournalMode, LockingMode, SecureDelete, SqliteSettings, Synchronous,
    TempStore,
};
use crate::tx::stored_version;
pub use crate::work::LiveWork;
use crate::{CoreConfig, CoreStore, RebuildWorker};

mod clock;
mod measurement;
#[cfg(feature = "convert")]
pub mod old;
mod sync;
pub use crate::worker::observe::{ChatWorkerInfo, WorkerObservation};

/// The network that a store was made for.
fn network(db: &Connection) -> Result<NetworkId> {
    let saved = crate::meta::read::<Vec<u8>>(db, "store_mode")?.context("missing store mode")?;
    let id = saved.get(4..36).context("damaged store mode")?;
    Ok(NetworkId::from_bytes(id.try_into()?))
}

/// Runs one statement on a store behind the back of its node, open or not: a
/// full disk, a damaged entry, or a count. Returns the first number that it
/// finds, or 0.
pub fn run_sql(path: &Path, sql: &str) -> Result<i64> {
    let db = rusqlite::Connection::open(path)?;
    let mut statement = db.prepare(sql)?;
    let mut rows = statement.query([])?;
    Ok(rows.next()?.map_or(Ok(0), |row| row.get(0))?)
}
pub use clock::ManualClock;
pub(crate) use measurement::WalMeter;
pub use measurement::{WalCommit, WalMeasurement, WalState};
pub use rusqlite::version_number as sqlite_version_number;

/// The file behind the open connection. SQLite reports a memory store as "".
fn path(store: &CoreStore) -> Option<&Path> {
    store
        .conn
        .raw()
        .path()
        .filter(|path| !path.is_empty())
        .map(Path::new)
}

/// Read the current settings on the store's writer, including connection-local values.
pub fn sqlite_settings(store: &CoreStore) -> Result<SqliteSettings> {
    SqliteSettings::expected(path(store).is_some()).read(store.conn.raw())
}

/// Read (log frames, backfilled frames) without advancing the checkpoint.
pub fn wal(store: &CoreStore) -> Result<(i32, i32)> {
    ensure!(path(store).is_some(), "WAL requires a persistent store");
    crate::checkpoint::counts(
        store
            .conn
            .raw()
            .wal_checkpoint_v2(Some(MAIN_DB), CheckpointMode::NOOP),
    )
}

impl CoreConfig {
    pub fn memory(features: Vec<FeatureOps>) -> Self {
        Self {
            features,
            ..Self::default()
        }
    }
}

impl CoreStore {
    pub fn access_grants(&self) -> Result<BTreeSet<AudienceId>> {
        let mut stmt = self.conn.prepare("SELECT chat FROM chat_access")?;
        Ok(stmt
            .query_map([], |r| r.get(0).map(AudienceId::from_bytes))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn max_nr(&self) -> Result<i64> {
        crate::meta::ENTRY.read(&self.conn)
    }

    /// Load the current display position of a projected item.
    pub fn load_item_place(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        item_key: &[u8],
    ) -> Result<Option<i64>> {
        let found = crate::ordinary::find(&self.conn, chat, feature, item_key)?;
        Ok(found.first().map(|(at, _)| at.place))
    }

    /// The rows of `items` that the chat's present run, or a live write
    /// during it, has written, and the messages that need none.
    pub fn rows_of_run(&self, chat: AudienceId) -> Result<std::collections::BTreeSet<i64>> {
        Ok(self
            .conn
            .prepare("SELECT row FROM items WHERE chat=(SELECT short FROM names WHERE id=?1) AND generation=(SELECT generation FROM chats WHERE chat=?1)
                 UNION ALL SELECT -nr FROM entries WHERE chat=(SELECT short FROM names WHERE id=?1) AND item IS NULL AND nr>=1 AND mark=0")?
            .query_map([chat.as_bytes().as_slice()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// `rebuild_view`, measured.
    pub fn start_chat_rebuild_version(
        &mut self,
        aud: AudienceId,
        version: u32,
    ) -> Result<ChatRunState> {
        let _scope = self.meter.start(aud);
        self.rebuild_view(aud, version)
    }

    pub fn load_accepted_envelope(
        &self,
        aud: AudienceId,
        author: DeviceId,
        event_id: EventId,
    ) -> Result<Option<Vec<u8>>> {
        Ok(crate::tx::saved_original(&self.conn, aud, author, event_id)?.map(|r| r.raw))
    }

    /// Count all SQL result rows and VM steps until finish, including
    /// pre-command reads and every item touched by the transaction.
    pub fn start_live_measurement(&self) -> Result<()> {
        self.meter.start_live()
    }

    pub fn finish_live_measurement(&self) -> Result<LiveWork> {
        self.meter.finish_live()
    }

    /// Statement work for this chat's current or most recently completed run.
    pub fn rebuild_work(&self, chat: AudienceId) -> Result<crate::RebuildWork> {
        Ok(self.meter.get(chat))
    }

    /// Direct window for tests with no live worker or in-memory stalls.
    pub fn window<F: FeatureDef>(
        &self,
        chat: AudienceId,
        before: Option<&WindowCursor>,
        limit: usize,
    ) -> std::result::Result<WindowPage, WindowReadError> {
        let part = before.map_or(WindowPart::Newest, WindowPart::Before);
        self.window_with_worker::<F>(chat, &RebuildWorker::default(), None, part, limit, None)
    }
}

impl crate::search::SearchReader {
    /// What a search reads, counted as for a store.
    pub fn measured<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> Result<(T, LiveWork)> {
        let meter = crate::work::Meter::default();
        meter.install(&mut self.reader.db)?;
        meter.start_live()?;
        let answer = run(self);
        Ok((answer, meter.finish_live()?))
    }
}

pub const DEFAULT_SNAPSHOT_ROW_LIMIT: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveRows {
    pub nrs: Vec<i64>,
    pub changed: i64,
    pub chain: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRank {
    pub chat: AudienceId,
    pub nr: i64,
    pub generation: i64,
    pub current: bool,
    pub feature: u32,
    pub item: Vec<u8>,
    pub role: Option<usize>,
    pub bucket: Option<Vec<u8>>,
    pub stamp: Option<i64>,
    pub device: Option<DeviceId>,
    pub event: Option<EventId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotVersion {
    Entry {
        author_seq: Option<u64>,
        entry_hash: EntryHash,
    },
    Mark,
    Damaged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub chat: Vec<u8>,
    pub device: Vec<u8>,
    pub event: Vec<u8>,
    pub feature: i64,
    pub item: Vec<u8>,
    pub mark: i64,
    pub nr: i64,
    pub first: i64,
    pub author: Vec<u8>,
    pub stamp: Option<i64>,
    pub payload: Vec<u8>,
    pub version: SnapshotVersion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotItem {
    pub row: i64,
    pub chat: Vec<u8>,
    pub feature: i64,
    pub is_damage: bool,
    pub item: Vec<u8>,
    pub status: i64,
    pub stamp: i64,
    pub place: i64,
    pub time: i64,
    pub after: Option<Vec<u8>>,
    pub unread: i64,
    pub count: Option<i64>,
    pub changed: i64,
    pub data: Vec<u8>,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotSent {
    pub chat: Vec<u8>,
    pub operation: String,
    pub action_id: String,
    pub device: Vec<u8>,
    pub event: Vec<u8>,
    pub nr: i64,
    pub fingerprint: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotChatRun {
    pub chat: Vec<u8>,
    pub version: i64,
    pub cap: i64,
    pub next: Option<i64>,
    pub done_rows: i64,
    pub total_rows: i64,
    pub held: i64,
    pub post_count: u64,
}

/// One page. Counts describe the whole snapshot; collections contain only this page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreSnapshot {
    pub next_nr: i64,
    pub entry_count: usize,
    pub item_count: usize,
    pub entries_truncated: bool,
    pub items_truncated: bool,
    pub entries: Vec<SnapshotEntry>,
    pub items: Vec<SnapshotItem>,
    pub sent: Vec<SnapshotSent>,
    pub chats: Vec<SnapshotChatRun>,
    pub drafts: Vec<DraftRecord>,
    pub store_damage: Vec<StoreDamageRow>,
    pub read_marks: BTreeMap<(AudienceId, DeviceId), i64>,
    pub alerts: BTreeMap<AudienceId, AlertLevel>,
    pub dimmed: BTreeMap<AudienceId, bool>,
    pub next_author_seq: BTreeMap<(AudienceId, DeviceId), u64>,
    pub last_counts: BTreeMap<(AudienceId, DeviceId), i64>,
    pub accepted_entry_count: usize,
    pub worker: Option<WorkerObservation>,
}

/// Each section seeks strictly past the last returned key, including ties in
/// non-unique sort columns. The SQL and column names are private constants.
#[derive(Default)]
struct Section {
    /// Fixed SELECT parameter, before the changing keyset cursor.
    chat: Option<Value>,
    key: Vec<Value>,
    done: bool,
}

impl Section {
    fn page<T>(
        &mut self,
        db: &Connection,
        limit: usize,
        select: &'static str,
        order: &[&'static str],
        mut read: impl FnMut(&Row<'_>) -> Result<T>,
    ) -> Result<Vec<T>> {
        if self.done || limit == 0 {
            return Ok(Vec::new());
        }
        let columns = order.join(",");
        let seek = format!(
            " WHERE ({columns}) > ({})",
            vec!["?"; order.len()].join(",")
        );
        let mut page = Vec::new();
        // Callers choose the logical page length. Keep individual SQL runs
        // bounded, even at the exact end of a full page.
        while page.len() < limit {
            let clause = if self.key.is_empty() { "" } else { &seek };
            let sql = format!("SELECT * FROM ({select}){clause} ORDER BY {columns} LIMIT ?");
            let mut stmt = db.prepare_built(&sql)?;
            let take = (limit - page.len()).min(crate::REBUILD_CHUNK_SIZE);
            let max = Value::Integer(i64::try_from(take)?);
            let end = page.len() + take;
            let params = self.chat.iter().chain(&self.key).chain([&max]);
            let mut rows = stmt.query(params_from_iter(params))?;
            while let Some(row) = rows.next()? {
                page.push(read(row)?);
                if page.len() == end {
                    self.key = order
                        .iter()
                        .map(|&col| row.get(col))
                        .collect::<rusqlite::Result<_>>()?;
                }
            }
            if page.len() < end {
                self.done = true;
                return Ok(page);
            }
        }
        let more = format!("SELECT 1 FROM ({select}){seek} ORDER BY {columns} LIMIT 1");
        self.done = !db
            .prepare_built(&more)?
            .exists(params_from_iter(self.chat.iter().chain(&self.key)))?;
        Ok(page)
    }
}

// Summary pages omit the items section. Count from the same pinned view,
// paging the covering index even through long runs of damage rows.
fn post_count(db: &Connection, chat: &[u8]) -> Result<u64> {
    let mut items = Section {
        chat: Some(Value::Blob(chat.to_vec())),
        ..Section::default()
    };
    let mut count = 0;
    while !items.done {
        items.page(
            db,
            crate::REBUILD_CHUNK_SIZE,
            "SELECT feature,is_damage,item,is_damage=0 FROM items WHERE chat=(SELECT short FROM names WHERE id=?)",
            &["feature", "is_damage", "item"],
            |row| {
                count += u64::from(row.get::<_, bool>(3)?);
                Ok(())
            },
        )?;
    }
    let mut ordinary = Section {
        chat: Some(Value::Blob(chat.to_vec())),
        ..Section::default()
    };
    while !ordinary.done {
        ordinary.page(
            db,
            crate::REBUILD_CHUNK_SIZE,
            "SELECT feature,stamp,nr FROM entries INDEXED BY idx_entries_ordinary
             WHERE chat=(SELECT short FROM names WHERE id=?) AND item IS NULL AND nr>=1",
            &["feature", "stamp", "nr"],
            |_| {
                count += 1;
                Ok(())
            },
        )?;
    }
    Ok(count)
}

fn saved_item(db: &Connection, row: i64) -> Result<SnapshotItem> {
    Ok(db
        .prepare(
            "SELECT i.row,(SELECT id FROM names WHERE short=i.chat),i.feature,i.is_damage,(SELECT key FROM item_bytes WHERE key_no=i.item),i.status,i.stamp,i.place,i.time,i.after,
                    i.unread,i.changed,i.data,t.text,i.count FROM items i LEFT JOIN item_texts t ON t.row=i.row WHERE i.row=?1",
        )?
        .query_row([row], |r| {
            Ok(SnapshotItem {
                row: r.get(0)?,
                chat: r.get(1)?,
                feature: r.get(2)?,
                is_damage: r.get(3)?,
                item: r.get(4)?,
                status: r.get(5)?,
                stamp: r.get(6)?,
                place: r.get(7)?,
                time: r.get(8)?,
                after: r.get(9)?,
                unread: r.get(10)?,
                count: r.get(14)?,
                changed: r.get(11)?,
                data: r.get(12)?,
                text: r.get(13)?,
            })
        })?)
}

/// A message without a row, as every reader makes it. The count is the one
/// that the badge uses.
fn ordinary_item(
    db: &Connection,
    registry: &crate::FeatureRegistry,
    local_author: Option<AuthorId>,
    chat: AudienceId,
    label: FeatureLabel,
    (nr, stamp): (i64, i64),
) -> Result<SnapshotItem> {
    let Some(entry) = crate::ordinary::by_number(db, chat, nr)? else {
        // The notice that every reader makes until the walk writes it.
        return Ok(SnapshotItem {
            row: -nr,
            chat: chat.as_bytes().to_vec(),
            feature: i64::from(label.to_tag()),
            is_damage: true,
            item: nr.to_be_bytes().to_vec(),
            status: lalia_contract::ItemStatus::Damaged as i64,
            stamp,
            place: stamp,
            time: stamp,
            after: None,
            unread: 0,
            count: None,
            changed: nr,
            data: lalia_proto::wire::encode(&lalia_contract::DamageItemData {
                nr,
                reason: crate::ordinary::BAD_HEADER.to_owned(),
            })?,
            text: None,
        });
    };
    let item = lalia_contract::default_item_key(entry.device, entry.event_id);
    let view = match crate::ordinary::view(registry, label, &entry, local_author) {
        Some(p) => p.view,
        None => {
            crate::effective::failed_item(db, registry, chat, label, &item, true)?
                .ok_or_else(|| anyhow::anyhow!("no message {nr}"))?
                .view
        }
    };
    let (unread, count) = crate::ordinary::unread(nr, entry.count, entry.stamp_ms);
    Ok(SnapshotItem {
        row: -nr,
        chat: chat.as_bytes().to_vec(),
        feature: i64::from(label.to_tag()),
        is_damage: false,
        item,
        status: view.status as i64,
        stamp: view.stamp,
        place: entry.stamp_ms,
        time: view.time,
        after: view.after,
        unread,
        count,
        changed: view.changed,
        data: view.data,
        text: view.text,
    })
}

/// The connection of the last snapshot. The next one uses it again, because
/// opening one reads the whole schema and prepares every statement anew. It
/// holds no transaction here, so it sees each commit and blocks no checkpoint.
/// So a test must never write into the database file past SQLite while the store
/// is open: this connection could still show the old pages.
#[derive(Default)]
pub(crate) struct IdleReader(Arc<Mutex<Option<Connection>>>);

struct Reader {
    db: Option<Connection>,
    idle: Weak<Mutex<Option<Connection>>>,
}

impl std::ops::Deref for Reader {
    type Target = Connection;

    #[allow(clippy::expect_used, reason = "only drop takes the connection")]
    fn deref(&self) -> &Connection {
        self.db.as_ref().expect("held until drop")
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // After the store has closed, nobody would close this connection.
        if let (Some(idle), Some(db)) = (self.idle.upgrade(), self.db.take())
            && db.raw().execute_batch("ROLLBACK").is_ok()
        {
            *idle.lock().unwrap_or_else(|e| e.into_inner()) = Some(db);
        }
    }
}

/// Owns the reader until drop. No SQL or access to the connection escapes.
pub struct SnapshotCursor {
    db: Reader,
    registry: crate::FeatureRegistry,
    local_author: Option<AuthorId>,
    meter: crate::work::Meter,
    opening: LiveWork,
    _temporary: Option<tempfile::TempDir>,
    next_nr: i64,
    entry_count: usize,
    item_count: usize,
    accepted_entry_count: usize,
    worker: Option<WorkerObservation>,
    queue_pos: usize,
    integrity: std::vec::IntoIter<StoreDamageRow>,
    entries: Section,
    ranks: Section,
    items: Section,
    ordinary: Section,
    sent: Section,
    drafts: Section,
    chats: Section,
    damage: Section,
    thresholds: Section,
    sequences: Section,
    counts: Section,
    summary: Option<bool>,
    finished: bool,
}

pub fn snapshot(store: &CoreStore, worker: Option<WorkerObservation>) -> Result<SnapshotCursor> {
    let mut cursor = match path(store) {
        Some(path) => SnapshotCursor::open(store, path, None, &store.reader)?,
        None => {
            let temp = tempfile::tempdir()?;
            let path = temp.path().join("snapshot.sqlite3");
            store
                .conn
                .execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()])?;
            SnapshotCursor::open(store, &path, Some(temp), &IdleReader::default())?
        }
    };
    cursor.integrity = store
        .wakes
        .integrity
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect::<Vec<_>>()
        .into_iter();
    cursor.worker = worker;
    Ok(cursor)
}

impl SnapshotCursor {
    /// None means the feature has no reduction or this key still has
    /// unclassified memberships. An absent item has an empty selection.
    pub fn effective_rows<F: FeatureDef>(
        &self,
        chat: AudienceId,
        item: &[u8],
        limit: usize,
    ) -> Result<Option<EffectiveRows>> {
        let ops = lalia_contract::FeatureOps::of::<F>();
        Ok(crate::effective::Statements::new(&self.db)
            .selected(&ops, chat, item, None, limit)?
            .map(|history| EffectiveRows {
                nrs: history.rows.iter().map(|r| r.nr).collect(),
                changed: history.changed.unwrap_or_default(),
                chain: history.chain,
            }))
    }

    /// Independent cursor over all ranks, including obsolete generations
    /// and any ranks whose source membership is absent.
    pub fn next_rank_page(&mut self, limit: usize) -> Result<Option<Vec<SnapshotRank>>> {
        ensure!(
            limit > 0 && limit < i64::MAX as usize,
            "invalid rank page size"
        );
        if self.ranks.done {
            return Ok(None);
        }
        let page = self.ranks.page(
            &self.db,
            limit,
            "SELECT r.chat,r.nr,r.generation,coalesce(r.generation=c.generation,0),r.feature,r.item,
                    r.role,r.bucket,r.stamp,r.device,r.event FROM ranks r LEFT JOIN chats c ON c.chat=r.chat",
            &["chat", "nr"],
            |r| Ok(SnapshotRank {
                chat: AudienceId::from_bytes(r.get(0)?),
                nr: r.get(1)?,
                generation: r.get(2)?,
                current: r.get(3)?,
                feature: r.get(4)?,
                item: r.get(5)?,
                role: r.get::<_, Option<i64>>(6)?.map(usize::try_from).transpose()?,
                bucket: r.get(7)?,
                stamp: r.get(8)?,
                device: r.get::<_, Option<_>>(9)?.map(DeviceId::from_bytes),
                event: r.get::<_, Option<_>>(10)?.map(EventId::from_bytes),
            }),
        )?;
        Ok(Some(page))
    }

    pub fn key_book(&self) -> Result<lalia_proto::sender_keys::PersistedKeyBook> {
        crate::store::key_book(&self.db)
    }

    pub fn accepted_envelope(
        &self,
        chat: AudienceId,
        device: DeviceId,
        event: EventId,
    ) -> Result<Option<Vec<u8>>> {
        crate::tx::retry_entry(&self.db, chat, device, event)
    }

    /// Fail on overflow so a partial list can never appear complete.
    pub fn accepted_ids(&self, chat: AudienceId, limit: usize) -> Result<Vec<(DeviceId, EventId)>> {
        let mut stmt = self.db.prepare(
            "SELECT (SELECT id FROM names WHERE short=e.device) AS device, e.event FROM entries e JOIN sync_records r ON r.record_no=e.record
             WHERE e.chat=(SELECT short FROM names WHERE id=?1) AND e.mark=0 ORDER BY device, e.event",
        )?;
        let mut rows = stmt.query([chat.as_bytes()])?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next()? {
            ensure!(ids.len() < limit, "accepted ID limit exceeded");
            ids.push((
                DeviceId::from_bytes(row.get(0)?),
                EventId::from_bytes(row.get(1)?),
            ));
        }
        Ok(ids)
    }

    pub fn start_live_measurement(&self) -> Result<()> {
        self.meter.start_live()
    }

    pub fn finish_live_measurement(&self) -> Result<LiveWork> {
        self.meter.finish_live()
    }

    pub fn opening_work(&self) -> LiveWork {
        self.opening
    }

    fn open(
        store: &CoreStore,
        path: &Path,
        temporary: Option<tempfile::TempDir>,
        idle: &IdleReader,
    ) -> Result<Self> {
        let kept = idle.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        let mut db = match kept {
            Some(db) => db,
            None => Connection::new(rusqlite::Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?),
        };
        let meter = crate::work::Meter::default();
        meter.install(&mut db)?;
        meter.start_live()?;
        db.raw()
            .execute_batch("PRAGMA query_only = ON; BEGIN DEFERRED;")?;
        db.keys.unlock(network(&db)?, &crate::store::key_book(&db)?);
        // BEGIN alone does not pin a WAL snapshot. Read before releasing the node lock.
        let next_nr = crate::meta::ENTRY.read(&db)?;
        let (entry_count, item_count): (i64, i64) = db.query_row(
            "SELECT (SELECT count(*) FROM entries), (SELECT count(*) FROM items)
                  + (SELECT count(*) FROM entries e JOIN names c ON c.short=e.chat WHERE e.item IS NULL AND e.nr>=1 AND e.mark=0 AND length(c.id)=32)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let count: i64 = db.query_row(
            "SELECT count(*) FROM entries e JOIN sync_records r ON r.record_no=e.record WHERE e.mark=0",
            [],
            |r| r.get(0),
        )?;
        let accepted_entry_count = usize::try_from(count)?;
        Ok(Self {
            db: Reader {
                db: Some(db),
                idle: Arc::downgrade(&idle.0),
            },
            registry: store.registry.clone(),
            local_author: store.local_author(),
            opening: meter.finish_live()?,
            meter,
            _temporary: temporary,
            next_nr,
            entry_count: entry_count.try_into()?,
            item_count: item_count.try_into()?,
            accepted_entry_count,
            worker: None,
            queue_pos: 0,
            integrity: Vec::new().into_iter(),
            entries: Section::default(),
            ranks: Section::default(),
            items: Section::default(),
            ordinary: Section::default(),
            sent: Section::default(),
            drafts: Section::default(),
            chats: Section::default(),
            damage: Section::default(),
            thresholds: Section::default(),
            sequences: Section::default(),
            counts: Section::default(),
            summary: None,
            finished: false,
        })
    }

    /// Read at most `limit` rows per collection. Even an empty store has one page of totals.
    pub fn next_page(&mut self, limit: usize) -> Result<Option<CoreSnapshot>> {
        self.read(limit, limit, false)
    }

    /// Read counts and metadata only, without fetching entry or projection bodies.
    pub fn next_summary_page(&mut self, limit: usize) -> Result<Option<CoreSnapshot>> {
        self.read(limit, limit, true)
    }

    pub fn next_page_with_limits(
        &mut self,
        entry_limit: usize,
        item_limit: usize,
    ) -> Result<Option<CoreSnapshot>> {
        self.read(entry_limit, item_limit, false)
    }

    fn read(
        &mut self,
        limit: usize,
        item_limit: usize,
        summary: bool,
    ) -> Result<Option<CoreSnapshot>> {
        ensure!(
            limit > 0 && item_limit > 0 && limit.max(item_limit) < i64::MAX as usize,
            "invalid snapshot page size"
        );
        ensure!(
            *self.summary.get_or_insert(summary) == summary,
            "cannot change snapshot sections between pages"
        );
        if self.finished {
            return Ok(None);
        }
        // If any section fails the cursor cannot continue from a partial page.
        self.finished = true;
        let db = &self.db;
        if summary {
            self.entries.done = true;
            self.items.done = true;
            self.ordinary.done = true;
        }
        let entries = self.entries.page(db, limit,
            "SELECT chat,device,event,feature,item,mark,nr,ifnull(first,nr),author,stamp,record,number FROM entries",
            &["chat","nr"], |r| {
                let (chat_n, device_n): (crate::names::Short, crate::names::Short) = (r.get(0)?, r.get(1)?);
                let chat = crate::names::id(db, chat_n)?;
                let device = crate::names::id(db, device_n)?;
                let event: Vec<u8> = r.get(2)?;
                let mark = r.get(5)?;
                let record: Option<i64> = r.get(10)?;
                let saved = record.map(|n| crate::sync::Record::read(db, n)).transpose()?.flatten();
                let number: Option<i64> = r.get(11)?;
                let payload = db.prepare(concat!("SELECT ", crate::original::content_columns!(),
                    " FROM entries e LEFT JOIN sync_records r ON r.record_no=e.record WHERE e.chat=?1 AND e.nr=?2"))?
                    .query_row([chat_n, r.get(6)?], |r| crate::original::content(db, r, 0))?;
                let version = if mark == 1 {
                    SnapshotVersion::Mark
                } else if let (Some(saved), Some(number), Some(_)) = (&saved, number, &payload) {
                    let author_seq = if number > 0 { u64::try_from(number).ok() } else { saved.author_seq };
                    SnapshotVersion::Entry { author_seq, entry_hash: saved.id }
                } else if let Some(saved) = &saved
                    && let Some((author_seq, entry_hash)) = stored_version(&saved.raw, saved.id.as_bytes(), &chat, &device, &event) {
                    SnapshotVersion::Entry { author_seq, entry_hash }
                } else {
                    SnapshotVersion::Damaged
                };
                let item = crate::ordinary::key(db, r.get(4)?, &[device.as_slice(), &event].concat())?;
                Ok(SnapshotEntry { chat,device,event,feature:r.get(3)?,item,mark,nr:r.get(6)?,
                    first:r.get(7)?,author:crate::names::id(db, r.get(8)?)?,stamp:r.get(9)?,payload:payload.unwrap_or_default(),version })
            })?;
        let mut items = self.items.page(
            db,
            item_limit,
            "SELECT row,chat,feature,place,is_damage,tie FROM items",
            &["chat", "feature", "place", "is_damage", "tie"],
            |r| saved_item(db, r.get(0)?),
        )?;
        if self.items.done {
            items.extend(self.ordinary.page(
                db,
                item_limit - items.len(),
                "SELECT chat,feature,stamp,nr FROM entries INDEXED BY idx_entries_ordinary
                 WHERE item IS NULL AND nr>=1 AND mark=0 AND chat IN (SELECT short FROM names WHERE length(id)=32)",
                &["chat", "feature", "stamp", "nr"],
                |r| {
                    ordinary_item(
                        db,
                        &self.registry,
                        self.local_author,
                        AudienceId::from_bytes(crate::names::fixed(db, r.get(0)?)?),
                        FeatureLabel::from_tag(r.get(1)?),
                        (r.get(3)?, r.get(2)?),
                    )
                },
            )?);
        }
        let sent = self.sent.page(
            db,
            limit,
            "SELECT chat,operation,action_id,device,event,nr,fingerprint FROM sent",
            &["chat", "operation", "action_id"],
            |r| {
                Ok(SnapshotSent {
                    chat: r.get(0)?,
                    operation: r.get(1)?,
                    action_id: r.get(2)?,
                    device: r.get(3)?,
                    event: r.get(4)?,
                    nr: r.get(5)?,
                    fingerprint: r.get(6)?,
                })
            },
        )?;
        let chats = self.chats.page(
            db,
            limit,
            "SELECT chat,version,cap,next,done_rows,total_rows,held FROM chats",
            &["chat"],
            |r| {
                let chat: Vec<u8> = r.get(0)?;
                Ok(SnapshotChatRun {
                    post_count: post_count(db, &chat)?,
                    chat,
                    version: r.get(1)?,
                    cap: r.get(2)?,
                    next: r.get(3)?,
                    done_rows: r.get(4)?,
                    total_rows: r.get(5)?,
                    held: r.get(6)?,
                })
            },
        )?;
        let drafts = self.drafts.page(
            db,
            limit,
            "SELECT feature,chat,item,action_id,text,base_nr,base_fp FROM drafts",
            &["feature", "chat", "item", "action_id"],
            |r| {
                Ok(DraftRecord {
                    feature: FeatureLabel::from_tag(r.get(0)?),
                    chat: AudienceId::from_bytes(r.get(1)?),
                    item: r.get(2)?,
                    action_id: r.get(3)?,
                    text: r.get(4)?,
                    base_nr: r.get(5)?,
                    base_fp: r.get(6)?,
                })
            },
        )?;
        let mut store_damage = self.damage.page(
            db,
            limit,
            crate::rebuild::DAMAGE_ROWS,
            &["nr", "chat"],
            |r| Ok(damage_from_row(r)?),
        )?;
        store_damage.extend(self.integrity.by_ref().take(limit - store_damage.len()));
        let targets = self.thresholds.page(
            db,
            limit,
            "SELECT DISTINCT effect_chat AS chat FROM items
                 WHERE chat=(SELECT short FROM names JOIN meta ON id=v WHERE k='personal') AND effect_chat IS NOT NULL",
            &["chat"],
            |r| Ok(AudienceId::from_bytes(r.get(0)?)),
        )?;
        let mut read_marks = BTreeMap::new();
        let mut alerts = BTreeMap::new();
        let mut dimmed = BTreeMap::new();
        for chat in targets {
            let settings = crate::summary::Settings::read(db, chat)?;
            read_marks.extend(settings.seen.into_iter().map(|(d, n)| ((chat, d), n)));
            if let Some(value) = settings.alert {
                alerts.insert(chat, value);
            }
            if let Some(value) = settings.dimmed {
                dimmed.insert(chat, value);
            }
        }
        let next_author_seq = self
            .sequences
            .page(
                db,
                limit,
                "SELECT audience_id,author_device,entry_count FROM author_block_counters",
                &["audience_id", "author_device"],
                |r| {
                    Ok((
                        (
                            AudienceId::from_bytes(r.get(0)?),
                            DeviceId::from_bytes(r.get(1)?),
                        ),
                        u64::try_from(r.get::<_, i64>(2)?)? + 1,
                    ))
                },
            )?
            .into_iter()
            .collect();
        let last_counts = self
            .counts
            .page(
                db,
                limit,
                "SELECT chat,device,count FROM last_counts",
                &["chat", "device"],
                |r| {
                    let writer = (
                        AudienceId::from_bytes(r.get(0)?),
                        DeviceId::from_bytes(r.get(1)?),
                    );
                    Ok((writer, r.get(2)?))
                },
            )?
            .into_iter()
            .collect();
        self.finished = [
            &self.entries,
            &self.items,
            &self.ordinary,
            &self.sent,
            &self.chats,
            &self.drafts,
            &self.damage,
            &self.thresholds,
            &self.sequences,
            &self.counts,
        ]
        .iter()
        .all(|s| s.done)
            && self.integrity.len() == 0;
        let worker = self.worker.as_mut().map(|state| {
            let end = self.queue_pos.saturating_add(limit).min(state.queue.len());
            let queue = state.queue[self.queue_pos..end].to_vec();
            self.queue_pos = end;
            let chats = std::iter::from_fn(|| state.chats.pop_first())
                .take(limit)
                .collect();
            self.finished &= end == state.queue.len() && state.chats.is_empty();
            WorkerObservation {
                queue,
                chats,
                ..*state
            }
        });
        Ok(Some(CoreSnapshot {
            next_nr: self.next_nr,
            entry_count: self.entry_count,
            item_count: self.item_count,
            accepted_entry_count: self.accepted_entry_count,
            entries_truncated: !self.entries.done,
            items_truncated: !self.items.done || !self.ordinary.done,
            entries,
            items,
            sent,
            chats,
            drafts,
            store_damage,
            read_marks,
            alerts,
            dimmed,
            next_author_seq,
            last_counts,
            worker,
        }))
    }
}
