//! Clean SQLite schema, `CoreConfig`, and startup outdated-chat rebuild scheduling (`S7`/`S9`).
//!
//! A change to the projection schema invalidates only the disposable views.

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::db::{Connection, Transaction};
use anyhow::{Context, Result};
use lalia_contract::FeatureOps;
use lalia_proto::ids::AudienceId;
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::rebuild::start_chat_rebuild_tx;

/// The core's own view tables and fold rules (`chats.version`), as a digest of
/// what fixed entries become. A test works it out (`view_version.rs`), so nobody
/// chooses it. A feature has its own `FeatureDef::VIEW_VERSION`.
pub const CURRENT_VIEW_VERSION: u32 = 0x22175c4d;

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
    /// Only after House has reserved its identity form under the writer lock.
    pub house: bool,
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
            house: false,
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
    "CREATE TABLE items (row INTEGER PRIMARY KEY, chat INTEGER NOT NULL, feature INTEGER NOT NULL, is_damage INTEGER NOT NULL DEFAULT 0, item INTEGER NOT NULL, status INTEGER NOT NULL, stamp INTEGER NOT NULL, place INTEGER NOT NULL, tie BLOB NOT NULL, time INTEGER NOT NULL, after BLOB, unread INTEGER NOT NULL, count INTEGER, changed INTEGER NOT NULL, data BLOB NOT NULL, primary_device INTEGER, primary_event BLOB, create_nr INTEGER, effect_chat BLOB, effect BLOB, generation INTEGER NOT NULL DEFAULT 0, UNIQUE (chat, feature, is_damage, item), CHECK ((unread>0) = (count IS NOT NULL)))",
    "CREATE TABLE item_texts (row INTEGER PRIMARY KEY, text TEXT NOT NULL)",
    "CREATE TABLE chats (chat BLOB PRIMARY KEY, version INTEGER NOT NULL, cap INTEGER NOT NULL DEFAULT 0, next INTEGER, done_rows INTEGER NOT NULL DEFAULT 0, total_rows INTEGER NOT NULL DEFAULT 0, entry_rows INTEGER NOT NULL DEFAULT 0, generation INTEGER NOT NULL DEFAULT 0, folding INTEGER NOT NULL DEFAULT 0, sweeping INTEGER NOT NULL DEFAULT 0, held INTEGER NOT NULL DEFAULT 0, retired INTEGER NOT NULL DEFAULT 0)",
    "CREATE TABLE refold_keys (chat BLOB NOT NULL, generation INTEGER NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, tail INTEGER NOT NULL, credits INTEGER NOT NULL, PRIMARY KEY(chat,generation,feature,item)) WITHOUT ROWID",
];

/// The form of all that a profile saves. It grows with every change that an
/// older version cannot read, or would lose (long-history.md, 7). It does not
/// grow for a new table if an older version may write to the store as if the
/// table were not there: its rows may be missing or out of date at any start,
/// nothing of the person is lost with them, and what this version then does by
/// them harms nothing. `copy_parts` only says what to clean up. It stands in
/// `identity.cbor` first and then in the database.
pub const STORE_FORM: u32 = FIRST_FORM + CHANGES.len() as u32;
/// The first form that changes by itself. A store before it is converted.
pub const FIRST_FORM: u32 = 2;
/// What makes the next form out of each one, from the first on. Whoever changes
/// a table adds the SQL at the end, and never changes what has landed. A step
/// that brings a new table holds its CREATE TABLE as of that form, though the
/// text below makes it too: a later step may alter it, and it runs before that
/// text. Both may share one constant until the table changes; then the step
/// keeps the old text as its own. A table that made no new form has no step.
/// The first step that changes it makes it before that, IF NOT EXISTS. No step
/// rewrites a message.
const CHANGES: [&str; 7] = [
    // 3: files of messages have tables of their own.
    FILES_AT_FIRST,
    // 4: a page holds many messages, and this says which one an entry is.
    "ALTER TABLE entries ADD COLUMN number INTEGER",
    // 5: files are given from where they lie, and who has got one is known.
    // What was sent before stays given from its copy.
    "ALTER TABLE file_bytes ADD COLUMN given INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE own_paths (hash BLOB, path TEXT, disk TEXT NOT NULL, size INTEGER NOT NULL,
        time INTEGER NOT NULL, state INTEGER NOT NULL, PRIMARY KEY(hash, path)) WITHOUT ROWID;",
    // 6: shared folders.
    crate::folders::TABLES,
    // 7: where the disk of a folder began when the person chose it.
    "CREATE TABLE chosen_folders (path TEXT PRIMARY KEY, disk TEXT) WITHOUT ROWID;",
    // 8 was reserved for House identities. Its tables were optional.
    "",
    // 9: permanent deletion. Compact originals cannot have key 12.
    // Whole originals are inspected in restartable pages before opening.
    "ALTER TABLE sync_records ADD COLUMN has_erase INTEGER;
     ALTER TABLE sync_records ADD COLUMN displaced INTEGER;
     DROP INDEX IF EXISTS sync_held;
     INSERT INTO meta(k,v) VALUES('inspect_erases',X'00');",
];

/// The tables of files as form 3 had them.
const FILES_AT_FIRST: &str = "CREATE TABLE IF NOT EXISTS files (row INTEGER PRIMARY KEY, chat BLOB NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, part INTEGER NOT NULL, hash BLOB NOT NULL, size INTEGER NOT NULL, name TEXT NOT NULL, folder TEXT, target TEXT, saved INTEGER NOT NULL DEFAULT 0, width INTEGER, height INTEGER, place INTEGER, asked INTEGER NOT NULL DEFAULT 0, UNIQUE(chat, feature, item, part));
         CREATE INDEX IF NOT EXISTS idx_files_hash ON files(hash);
         CREATE TABLE IF NOT EXISTS file_bytes (hash BLOB, chat BLOB, reached INTEGER NOT NULL,
            whole INTEGER NOT NULL, PRIMARY KEY(hash, chat)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS found_messages (chat BLOB, nr INTEGER, PRIMARY KEY(chat, nr)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS download_folders (path TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TEMP TABLE IF NOT EXISTS strays (hash BLOB PRIMARY KEY, size INTEGER NOT NULL) WITHOUT ROWID;
         CREATE TEMP TABLE IF NOT EXISTS this_device (id BLOB NOT NULL);";

/// All changes that a store of this form lacks, in their order. The caller's
/// one transaction also saves the number, so a crash leaves all or none.
fn change(db: &rusqlite::Connection, form: u32, changes: &[&str]) -> Result<()> {
    for sql in lacks(form, changes)? {
        db.execute_batch(sql)?;
    }
    Ok(())
}

fn lacks<'a>(form: u32, changes: &'a [&'a str]) -> Result<&'a [&'a str]> {
    let done = form.checked_sub(FIRST_FORM).context("an older form")?;
    let rest = changes.get(usize::try_from(done)?..);
    rest.context("a newer form")
}

/// The form that the header names, and each step from there on that SQLite
/// cannot run, with its reason: the store already has what the step adds, for
/// example. A start takes such a store for damaged. Nothing stays changed, but
/// this writes for a while, so only a copy may come here.
#[cfg(feature = "convert")]
pub fn unfit_steps(copy: &std::path::Path) -> Result<(u32, Vec<(u32, String)>)> {
    let mut db = rusqlite::Connection::open(copy)?;
    // A start after this has to find the same bytes.
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )?;
    let tx = db.transaction()?;
    let form = tx.pragma_query_value(Some("main"), "user_version", |r| r.get(0))?;
    let mut unfit = Vec::new();
    for (to, sql) in (form + 1..).zip(lacks(form, &CHANGES)?) {
        if let Err(error) = tx.execute_batch(sql) {
            let why = crate::unreadable::does_not_fit(&error).ok_or(error)?;
            unfit.push((to, why));
        }
    }
    Ok((form, unfit))
}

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
             DROP TABLE IF EXISTS unreadable;
             DROP TABLE IF EXISTS refold_keys;
             DROP TABLE IF EXISTS item_texts;
             DROP TABLE IF EXISTS items;
             DROP TABLE IF EXISTS chats;",
        )?;
        for ddl in VIEWS {
            tx.raw().execute(ddl, [])?;
        }
    }
    // `check_mode` lets no other form come here. A new store has the form 0.
    let form = tx
        .raw()
        .pragma_query_value(Some("main"), "user_version", |r| r.get(0))?;
    if form != 0 {
        // A step that does not fit finds tables of another form than the header
        // names. Every step ran on a kept store of its form (`upgrade.rs`).
        change(tx.raw(), form, &CHANGES).map_err(crate::Unreadable::at_first_look)?;
    }
    tx.raw()
        .pragma_update(Some("main"), "user_version", STORE_FORM)?;
    tx.raw().execute_batch(crate::names::TABLES)?;
    crate::refold::init(&tx)?;
    // Records that a walk could not open, until somebody has looked at them.
    // It goes with the view, but no view is made again because it is new.
    tx.raw().execute_batch(
        "CREATE TABLE IF NOT EXISTS unreadable (record INTEGER PRIMARY KEY, chat BLOB NOT NULL)",
    )?;
    tx.raw().execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v BLOB NOT NULL);
          CREATE TABLE IF NOT EXISTS chat_access (chat BLOB PRIMARY KEY);
          CREATE TABLE IF NOT EXISTS listed_chats (chat BLOB PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS entries (chat INTEGER NOT NULL, device INTEGER NOT NULL, event BLOB NOT NULL, feature INTEGER NOT NULL, item INTEGER, mark INTEGER NOT NULL DEFAULT 0, nr INTEGER NOT NULL, first INTEGER, author INTEGER NOT NULL, stamp INTEGER, count INTEGER, record INTEGER, number INTEGER, PRIMARY KEY (chat, nr)) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_entries_event ON entries(chat, device, substr(event,4,5));
         CREATE INDEX IF NOT EXISTS idx_entries_item ON entries(chat, feature, item, nr) WHERE item IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_entries_ordinary ON entries(chat, feature, stamp) WHERE item IS NULL AND nr>=1;
         CREATE INDEX IF NOT EXISTS idx_entries_unread ON entries(chat, device, ifnull(count,stamp)) WHERE item IS NULL AND nr>=1 AND ifnull(count,1)<>0;
         CREATE INDEX IF NOT EXISTS idx_entries_invalid_location ON entries(nr,chat) WHERE nr < 1;
         CREATE INDEX IF NOT EXISTS idx_items_window ON items(chat, feature, place, is_damage, tie);
          CREATE INDEX IF NOT EXISTS idx_items_count ON items(chat, primary_device, count) WHERE unread>0;
          CREATE INDEX IF NOT EXISTS idx_items_effect ON items(chat,effect_chat) WHERE effect_chat IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_items_generation ON items(chat,generation);
         CREATE INDEX IF NOT EXISTS idx_items_unshown ON items(chat) WHERE status IN (3,4,5);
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
    if tx.house {
        tx.raw().execute_batch(crate::house::TABLES)?;
    }
    tx.execute("DELETE FROM this_device", [])?;
    tx.execute(
        "INSERT INTO this_device(id) VALUES(?1)",
        [store.sync.local().as_bytes()],
    )?;
    tx.raw().execute_batch(crate::folders::TABLES)?;
    tx.raw().execute_batch(crate::folders::CLEAR)?;
    store.sync.init(&tx)?;
    store.sync.update_marks(&tx, false, None)?;
    let features = store.registry.view_versions();
    let saved = tx
        .query_row(
            "SELECT v FROM meta WHERE k='feature_views' AND typeof(v)='blob'",
            [],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .optional()?;
    let changed = changed_features(saved.as_deref(), &features);
    if changed.as_deref() != Some(&[]) {
        crate::meta::save(&tx, "feature_views", features.as_bytes())?;
    }
    for aud in outdated_chats(&tx, view_version, replace, changed.as_deref())? {
        #[cfg(any(test, feature = "test-support"))]
        let _scope = store.meter.start(aud);
        start_chat_rebuild_tx(&tx, aud, view_version)?;
        // Nobody here knows what they meant to the version that wrote them.
        tx.execute(
            "UPDATE items SET effect=NULL, effect_chat=NULL
             WHERE chat=(SELECT short FROM names WHERE id=?1) AND effect_chat IS NOT NULL",
            [aud.as_bytes()],
        )?;
    }
    store.wakes.commit(tx)
}

/// Consume the saved tags in order, allowing additions and any change of
/// digest. A removed tag or a different final `page:` record cannot match.
/// None means rebuild every chat.
fn changed_features(saved: Option<&[u8]>, current: &str) -> Option<Vec<u32>> {
    let mut old = std::str::from_utf8(saved?).ok()?.split(' ').peekable();
    let mut changed = Vec::new();
    for record in current.split(' ') {
        if old.next_if_eq(&record).is_some() {
            continue;
        }
        let tag = record.split_once(':')?.0;
        let (previous, digest) = old.peek()?.split_once(':')?;
        if previous == tag {
            if digest.parse::<u32>().ok()?.to_string() != digest {
                return None;
            }
            old.next();
        }
        changed.push(tag.parse().ok()?);
    }
    old.next().is_none().then_some(changed)
}

/// Identify missing projections and version mismatches.
fn outdated_chats(
    tx: &Transaction<'_>,
    view_version: u32,
    replace: bool,
    changed: Option<&[u32]>,
) -> Result<impl Iterator<Item = AudienceId> + use<>> {
    // Purge any disposable view/chat-status rows with invalid chat widths (`length != 32`)
    // in O(distinct chats) index seeks (NEVER a full table scan over 1M `items` rows!),
    // while keeping permanent `entries` rows visible in `store_damage_rows` (`T3`).
    let bad_item_chats: Vec<i64> = tx
        .prepare(
            "WITH RECURSIVE dc(c) AS (
                 SELECT MIN(chat) FROM items
                 UNION ALL
                 SELECT (SELECT MIN(chat) FROM items WHERE chat > c) FROM dc WHERE c IS NOT NULL
             )
             SELECT c FROM dc JOIN names ON short=c WHERE length(id) != 32",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for bad in &bad_item_chats {
        let _ = tx.execute(
            "DELETE FROM item_texts WHERE row IN (SELECT row FROM items WHERE chat=?1)",
            [bad],
        )?;
        let _ = tx.execute("DELETE FROM items WHERE chat=?1", [bad])?;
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
    let mut outdated: BTreeSet<AudienceId> = tx
        .prepare("SELECT chat FROM chats WHERE version != ?1 OR NOT ?2")?
        .query_map(params![ver, changed.is_some()], read_chat)?
        .collect::<rusqlite::Result<_>>()?;
    // Probe both entry indexes, even for features that produced no visible item.
    // Like the rebuild walk, leave nr < 1 to store_damage_rows.
    for tag in changed.unwrap_or_default() {
        let mut affected = tx.prepare(
            "SELECT chats.chat FROM chats CROSS JOIN names ON names.id=chats.chat
             WHERE EXISTS (SELECT 1 FROM entries INDEXED BY idx_entries_item
                           WHERE chat=names.short AND feature=?1 AND item IS NOT NULL AND nr>=1)
                OR EXISTS (SELECT 1 FROM entries INDEXED BY idx_entries_ordinary
                           WHERE chat=names.short AND feature=?1 AND item IS NULL AND nr>=1)",
        )?;
        for chat in affected.query_map([tag], read_chat)? {
            outdated.insert(chat?);
        }
    }
    let mut chats = tx.prepare(
        "WITH RECURSIVE dc(c) AS (
                 SELECT MIN(chat) FROM entries
                 UNION ALL
                 SELECT (SELECT MIN(chat) FROM entries WHERE chat > c) FROM dc WHERE c IS NOT NULL
             )
             SELECT id FROM dc JOIN names ON short=c WHERE length(id) = 32
               AND NOT EXISTS (SELECT 1 FROM chats WHERE chats.chat = id)",
    )?;
    for chat in chats.query_map([], read_chat)? {
        missing.insert(chat?);
    }

    for chat in &missing {
        tx.execute(
            "INSERT INTO chats(chat, version, entry_rows)
                SELECT ?1, ?2, count(*) FROM entries
                WHERE chat=(SELECT short FROM names WHERE id=?1) AND nr>=1",
            params![chat.as_bytes(), ver],
        )?;
    }

    Ok(outdated.into_iter().chain(missing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_features_require_every_saved_record_in_order() {
        let current = "1:7 2:8 3:9 page:1";
        let changed = |saved: &str| changed_features(Some(saved.as_bytes()), current);
        assert_eq!(changed(current), Some(vec![]));
        assert_eq!(changed("page:1"), Some(vec![1, 2, 3]));
        assert_eq!(changed("2:8 page:1"), Some(vec![1, 3]));
        assert_eq!(changed("1:7 3:9 page:1"), Some(vec![2]));
        assert_eq!(changed("2:6 page:1"), Some(vec![1, 2, 3]));
        assert_eq!(changed("1:7 2:6 3:9 page:1"), Some(vec![2]));
        assert_eq!(changed("1:0 2:8 3:4294967295 page:1"), Some(vec![1, 3]));
        assert_eq!(changed_features(None, current), None);
        assert_eq!(changed_features(Some(b"\xff"), current), None);
        for saved in [
            "",
            "1:7",
            "page:0",
            "2:+7 page:1",
            "2:4294967296 page:1",
            "2: page:1",
            "2:06 page:1",
            "2:6 2:8 page:1",
            "2:6 1:7 page:1",
            "4:9 page:1",
            "2:8 1:7 page:1",
            "1:7 1:7 page:1",
            "01:7 page:1",
            "1:7  page:1",
            "page:1 extra",
        ] {
            assert_eq!(changed(saved), None, "{saved:?}");
        }
    }

    /// A store from any form gets just what it lacks, in order.
    #[test]
    fn a_store_gets_the_changes_that_it_lacks() {
        const MADE_UP: [&str; 3] = [
            "CREATE TABLE steps (n INTEGER); INSERT INTO steps VALUES (3)",
            "ALTER TABLE steps ADD COLUMN more INTEGER",
            "INSERT INTO steps (n, more) VALUES (5, 1)",
        ];
        for landed in 0..=MADE_UP.len() {
            let db = rusqlite::Connection::open_in_memory().unwrap();
            change(&db, FIRST_FORM, &MADE_UP[..landed]).unwrap();
            let form = FIRST_FORM + u32::try_from(landed).unwrap();
            change(&db, form, &MADE_UP).unwrap();
            change(&db, form, &MADE_UP[..landed]).unwrap();
            assert!(change(&db, form + 1, &MADE_UP[..landed]).is_err());
            assert!(change(&db, FIRST_FORM - 1, &MADE_UP).is_err());
            let mut steps = db.prepare("SELECT n FROM steps ORDER BY rowid").unwrap();
            let steps = steps.query_map([], |r| r.get(0)).unwrap();
            let steps: Vec<i64> = steps.map(Result::unwrap).collect();
            assert_eq!(steps, [3, 5], "from form {form}");
        }
    }
}
