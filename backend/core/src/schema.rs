//! Clean SQLite schema, `CoreConfig`, and startup outdated-chat rebuild scheduling (`S7`/`S9`).
//!
//! A change to the projection schema invalidates only the disposable views.

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::db::{Connection, Transaction};
use anyhow::Result;
use lalia_contract::FeatureOps;
use lalia_proto::ids::AudienceId;
use rusqlite::{TransactionBehavior, params};

use crate::rebuild::start_chat_rebuild_tx;

/// The core's own view tables and fold rules (`chats.version`), as a digest of
/// what fixed entries become. A test works it out (`view_version.rs`), so nobody
/// chooses it. A feature has its own `FeatureDef::VIEW_VERSION`.
pub const CURRENT_VIEW_VERSION: u32 = 0xd68fafaf;

/// Production default arrival-order rebuild chunk size (`core-tables.md` PINNED 14:50: `K = 1,000`).
pub const REBUILD_CHUNK_SIZE: usize = 1_000;

/// Pinned maximum window page size at the store (`core-tables.md` PINNED 14:50: `<= 50` items).
pub const MAX_WINDOW_PAGE_SIZE: usize = 50;

/// SQLite INTEGER is signed; reject negative counters at the column boundary.
pub(crate) fn read_u64(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<u64> {
    let n = row.get::<_, i64>(column)?;
    u64::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, n))
}

/// Explicit open configuration for `CoreStore` (`structure-gate.md` §2).
#[derive(Clone)]
pub struct CoreConfig {
    /// On-disk SQLite path, or `None` for an in-memory store.
    pub path: Option<PathBuf>,
    /// Target materialized view version checked at open (version bump schedules rebuilds).
    pub view_version: u32,
    /// Arrival-order rebuild chunk size (`REBUILD_CHUNK_SIZE = 1,000` by default).
    pub chunk_size: usize,
    /// Where the count of unread messages in a chat stops.
    pub unread_limit: u32,
    /// Features registered explicitly at open (including on every reopen!).
    pub features: Vec<FeatureOps>,
}

impl Default for CoreConfig {
    fn default() -> Self {
        Self {
            path: None,
            view_version: CURRENT_VIEW_VERSION,
            chunk_size: REBUILD_CHUNK_SIZE,
            unread_limit: crate::summary::UNREAD_LIMIT,
            features: Vec::new(),
        }
    }
}

impl CoreConfig {
    pub fn persistent(path: impl Into<PathBuf>, features: Vec<FeatureOps>) -> Self {
        Self {
            path: Some(path.into()),
            features,
            ..Self::default()
        }
    }
}

// Use SQLite's stored CREATE TABLE spelling (no IF NOT EXISTS or semicolon).
const VIEWS: [&str; 5] = [
    "CREATE TABLE ranks (chat BLOB NOT NULL, nr INTEGER NOT NULL, generation INTEGER NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, role INTEGER, bucket BLOB, stamp INTEGER, device BLOB, event BLOB, PRIMARY KEY(chat,nr)) WITHOUT ROWID",
    "CREATE TABLE items (row INTEGER PRIMARY KEY, chat BLOB NOT NULL, feature INTEGER NOT NULL, is_damage INTEGER NOT NULL DEFAULT 0, item BLOB NOT NULL, status INTEGER NOT NULL, stamp INTEGER NOT NULL, place INTEGER NOT NULL, time INTEGER NOT NULL, after BLOB, unread INTEGER NOT NULL, count INTEGER, changed INTEGER NOT NULL, data BLOB NOT NULL, primary_device BLOB, primary_event BLOB, create_nr INTEGER, effect_chat BLOB, effect BLOB, generation INTEGER NOT NULL DEFAULT 0, UNIQUE (chat, feature, is_damage, item), CHECK ((unread>0) = (count IS NOT NULL)))",
    "CREATE TABLE item_texts (row INTEGER PRIMARY KEY, text TEXT NOT NULL)",
    "CREATE TABLE chats (chat BLOB PRIMARY KEY, version INTEGER NOT NULL, cap INTEGER NOT NULL DEFAULT 0, next INTEGER, done_rows INTEGER NOT NULL DEFAULT 0, total_rows INTEGER NOT NULL DEFAULT 0, entry_rows INTEGER NOT NULL DEFAULT 0, generation INTEGER NOT NULL DEFAULT 0, folding INTEGER NOT NULL DEFAULT 0, sweeping INTEGER NOT NULL DEFAULT 0, held INTEGER NOT NULL DEFAULT 0, retired INTEGER NOT NULL DEFAULT 0)",
    "CREATE TABLE refold_keys (chat BLOB NOT NULL, generation INTEGER NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, tail INTEGER NOT NULL, credits INTEGER NOT NULL, PRIMARY KEY(chat,generation,feature,item)) WITHOUT ROWID",
];

pub(crate) fn current_views(conn: &Connection) -> Result<bool> {
    let mut tables = conn.prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND sql=?1")?;
    for ddl in VIEWS {
        if !tables.exists([ddl])? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Initialize the clean schema and schedule any outdated/missing-row chats for rebuild at `view_version`.
pub(crate) fn init_schema(store: &mut crate::CoreStore) -> Result<()> {
    let view_version = store.view_version();
    let conn = &mut store.conn;
    let tx = conn.begin(TransactionBehavior::Immediate)?;
    let replace = !current_views(&tx)?;
    if replace {
        tx.raw().execute_batch(
            "DROP TABLE IF EXISTS ranks;
             DROP TABLE IF EXISTS refold_keys;
             DROP TABLE IF EXISTS item_texts;
             DROP TABLE IF EXISTS items;
             DROP TABLE IF EXISTS chats;",
        )?;
        for ddl in VIEWS {
            tx.raw().execute(ddl, [])?;
        }
    }
    crate::refold::init(&tx)?;
    tx.raw().execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v BLOB NOT NULL);
          CREATE TABLE IF NOT EXISTS chat_access (chat BLOB PRIMARY KEY);
          CREATE TABLE IF NOT EXISTS listed_chats (chat BLOB PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS entries (chat BLOB NOT NULL, device BLOB NOT NULL, event BLOB NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, mark INTEGER NOT NULL DEFAULT 0, nr INTEGER NOT NULL, first INTEGER NOT NULL, author BLOB NOT NULL, stamp INTEGER, received INTEGER NOT NULL, payload BLOB NOT NULL, PRIMARY KEY (chat, device, event, feature, item));
         CREATE INDEX IF NOT EXISTS idx_entries_item ON entries(chat, feature, item, nr);
         CREATE UNIQUE INDEX IF NOT EXISTS idx_entries_chat_nr ON entries(chat, nr);
         CREATE INDEX IF NOT EXISTS idx_entries_invalid_location ON entries(nr,chat)
              WHERE length(chat) != 32 OR nr < 1;
         CREATE INDEX IF NOT EXISTS idx_items_window ON items(chat, feature, place, is_damage, item);
          CREATE INDEX IF NOT EXISTS idx_items_count ON items(chat, primary_device, count, place, item, unread) WHERE unread>0;
          CREATE INDEX IF NOT EXISTS idx_items_unread ON items(chat, unread) WHERE unread>0;
          CREATE INDEX IF NOT EXISTS idx_items_effect ON items(chat,effect_chat) WHERE effect_chat IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_items_generation ON items(chat,generation);
         CREATE INDEX IF NOT EXISTS idx_rank_changed ON ranks(chat,generation,feature,item,nr);
         CREATE INDEX IF NOT EXISTS idx_rank_order ON ranks(chat,generation,feature,item,role,bucket,stamp,device,event) WHERE role IS NOT NULL;
         CREATE TABLE IF NOT EXISTS sent (chat BLOB NOT NULL, operation TEXT NOT NULL, action_id TEXT NOT NULL, device BLOB NOT NULL, event BLOB NOT NULL, nr INTEGER NOT NULL DEFAULT 0, fingerprint BLOB NOT NULL, PRIMARY KEY (chat, operation, action_id));
         CREATE INDEX IF NOT EXISTS idx_sent_entry ON sent(chat, device, event);
         CREATE TABLE IF NOT EXISTS drafts (feature INTEGER NOT NULL, chat BLOB NOT NULL, item BLOB NOT NULL, action_id TEXT NOT NULL, text TEXT NOT NULL, base_nr INTEGER NOT NULL, base_fp BLOB NOT NULL, PRIMARY KEY (feature, chat, item, action_id));
         CREATE TABLE IF NOT EXISTS author_block_counters (audience_id BLOB NOT NULL, author_device BLOB NOT NULL, entry_count INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (audience_id, author_device));
         CREATE TABLE IF NOT EXISTS sender_keys_store (id INTEGER PRIMARY KEY CHECK (id = 1), payload BLOB NOT NULL);
          CREATE TABLE IF NOT EXISTS last_counts (chat BLOB NOT NULL, device BLOB NOT NULL, count INTEGER NOT NULL, PRIMARY KEY (chat, device)) WITHOUT ROWID;",
    )?;
    tx.raw().execute_batch(crate::files::TABLE)?;
    tx.execute("DELETE FROM this_device", [])?;
    tx.execute(
        "INSERT INTO this_device(id) VALUES(?1)",
        [store.sync.local().as_bytes()],
    )?;
    store.sync.init(&tx)?;
    let features = store.registry.view_versions();
    let same_features = crate::meta::read::<Vec<u8>>(&tx, "feature_views")?
        .is_some_and(|saved| saved == features.as_bytes());
    if !same_features {
        crate::meta::save(&tx, "feature_views", features.as_bytes())?;
    }
    for aud in outdated_chats(&tx, view_version, replace, same_features)? {
        #[cfg(any(test, feature = "test-support"))]
        let _scope = store.meter.start(aud);
        start_chat_rebuild_tx(&tx, aud, view_version)?;
        // Nobody here knows what they meant to the version that wrote them.
        tx.execute(
            "UPDATE items SET effect=NULL, effect_chat=NULL
             WHERE chat=?1 AND effect_chat IS NOT NULL",
            [aud.as_bytes()],
        )?;
    }
    store.wakes.commit(tx)
}

/// Identify missing projections and version mismatches. A new, changed or
/// removed feature can affect every chat.
fn outdated_chats(
    tx: &Transaction<'_>,
    view_version: u32,
    replace: bool,
    same_features: bool,
) -> Result<impl Iterator<Item = AudienceId> + use<>> {
    // Purge any disposable view/chat-status rows with invalid chat widths (`length != 32`)
    // in O(distinct chats) index seeks (NEVER a full table scan over 1M `items` rows!),
    // while keeping permanent `entries` rows visible in `store_damage_rows` (`T3`).
    let bad_item_chats: Vec<Vec<u8>> = tx
        .prepare(
            "WITH RECURSIVE dc(c) AS (
                 SELECT MIN(chat) FROM items
                 UNION ALL
                 SELECT (SELECT MIN(chat) FROM items WHERE chat > c) FROM dc WHERE c IS NOT NULL
             )
             SELECT c FROM dc WHERE c IS NOT NULL AND length(c) != 32",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for bad in &bad_item_chats {
        let _ = tx.execute(
            "DELETE FROM item_texts WHERE row IN (SELECT row FROM items WHERE chat = ?1)",
            params![bad.as_slice()],
        )?;
        let _ = tx.execute("DELETE FROM items WHERE chat = ?1", params![bad.as_slice()])?;
    }
    if tx
        .prepare("SELECT 1 FROM chats WHERE length(chat) != 32 LIMIT 1")?
        .exists([])?
    {
        tx.execute("DELETE FROM chats WHERE length(chat) != 32", [])?;
    }

    let ver = i64::from(view_version);
    let read_chat = |r: &rusqlite::Row<'_>| r.get(0).map(AudienceId::from_bytes);
    let mut missing = BTreeSet::new();
    if replace {
        // An empty chat can have access or preferences without entries.
        missing = tx
            .prepare("SELECT chat FROM chat_access")?
            .query_map([], read_chat)?
            .collect::<rusqlite::Result<_>>()?;
    }
    let outdated: Vec<AudienceId> = tx
        .prepare("SELECT chat FROM chats WHERE version != ?1 OR NOT ?2")?
        .query_map(params![ver, same_features], read_chat)?
        .collect::<rusqlite::Result<_>>()?;
    let mut chats = tx.prepare(
        "WITH RECURSIVE dc(c) AS (
                 SELECT MIN(chat) FROM entries
                 UNION ALL
                 SELECT (SELECT MIN(chat) FROM entries WHERE chat > c) FROM dc WHERE c IS NOT NULL
             )
             SELECT c FROM dc WHERE c IS NOT NULL AND length(c) = 32
               AND NOT EXISTS (SELECT 1 FROM chats WHERE chats.chat = c)",
    )?;
    for chat in chats.query_map([], read_chat)? {
        missing.insert(chat?);
    }

    for chat in &missing {
        tx.execute(
            "INSERT INTO chats(chat, version, entry_rows)
                SELECT ?1, ?2, count(*) FROM entries WHERE chat=?1 AND nr>=1",
            params![chat.as_bytes(), ver],
        )?;
    }

    Ok(outdated.into_iter().chain(missing))
}
