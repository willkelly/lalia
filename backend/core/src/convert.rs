//! Makes a store of today's form from one of the form before it, once, for the
//! two profiles that have one (long-history.md, 7). No app contains this, and
//! it goes away when both are converted.
use crate::db::{Connection, Transaction};
use crate::names;
use crate::original::{self, Kept};
use crate::sync::{Config, IncompatibleStore, Record};
use anyhow::{Context, Result, ensure};
use lalia_proto::wire::SignedEnvelope;
use rusqlite::params;
use std::path::Path;

/// Tables that keep their shape. They name chats, devices and records by their
/// whole ids.
pub(crate) const SAME: [&str; 19] = [
    "author_block_counters",
    "chat_access",
    "drafts",
    "last_counts",
    "listed_chats",
    "meta",
    "sender_keys_store",
    "sent",
    "sync_attestations",
    "sync_audiences",
    "sync_bodies",
    "sync_charges",
    "sync_dir",
    "sync_installed",
    "sync_jobs",
    "sync_leave",
    "sync_lefts",
    "sync_seals",
    "sync_wait",
];
/// The first start of the app makes these again.
const VIEWS: [&str; 6] = [
    "chats",
    "item_texts",
    "items",
    "ranks",
    "refold_keys",
    "unreadable",
];

const NAMES: &str = "INSERT OR IGNORE INTO names(id) SELECT id FROM (
    SELECT a AS id FROM old.sync_records UNION SELECT signer FROM old.sync_records
    UNION SELECT sender FROM old.sync_records UNION SELECT key_id FROM old.sync_records
    UNION SELECT recipient FROM old.sync_records UNION SELECT origin FROM old.sync_records
    UNION SELECT a FROM old.sync_keys
    UNION SELECT chat FROM old.entries UNION SELECT device FROM old.entries
    UNION SELECT author FROM old.entries) WHERE id IS NOT NULL";

/// A record of the old store in the shape of the new one, but for the bytes.
macro_rules! record {
    () => {
        "SELECT r.rowid,(SELECT short FROM names WHERE id=r.a),r.id,(SELECT short FROM names WHERE id=r.signer),
                r.kind,r.damage,r.event,r.author_seq,r.hour,(SELECT short FROM names WHERE id=r.sender),
                (SELECT short FROM names WHERE id=r.key_id),(SELECT short FROM names WHERE id=r.recipient),
                r.status,r.unavailable,r.size,r.charge,r.own,r.delivered,r.seq,
                (SELECT short FROM names WHERE id=r.origin)"
    };
}
macro_rules! record_columns {
    () => {
        "record_no,a,id,signer,kind,damage,event,author_seq,hour,sender,key_id,recipient,
         status,unavailable,size,charge,own,delivered,seq,origin"
    };
}

/// The same for an entry, but for its item.
macro_rules! entry {
    () => {
        "SELECT (SELECT short FROM names WHERE id=e.chat),(SELECT short FROM names WHERE id=e.device),e.event,
                e.feature,e.mark,e.nr,nullif(e.first,e.nr),(SELECT short FROM names WHERE id=e.author),e.stamp,
                CASE e.mark WHEN 0 THEN (SELECT r.rowid FROM old.sync_winners w JOIN old.sync_records r ON r.a=w.a AND r.id=w.id
                    WHERE w.a=e.chat AND w.signer=e.device AND w.event=e.event) END"
    };
}
macro_rules! entry_columns {
    () => {
        "chat,device,event,feature,mark,nr,first,author,stamp,record"
    };
}

/// Write all that is in the closed store `from` into the new store `to`, and
/// compare the two. `from` is only read. Return how many records there are.
/// `step` hears what comes next, and can end it there.
pub fn convert(
    from: &Path,
    to: &Path,
    config: Config,
    step: &mut dyn FnMut(&'static str) -> Result<()>,
) -> Result<i64> {
    let store = crate::CoreConfig::persistent(to, Vec::new());
    let mut store = crate::CoreStore::open(store, config)?;
    attach(&store.conn, from)?;
    let mode: Vec<u8> =
        store
            .conn
            .query_row("SELECT v FROM old.meta WHERE k='store_mode'", [], |r| {
                r.get(0)
            })?;
    ensure!(
        mode == crate::sync::mode(config),
        IncompatibleStore::ModeOrIdentity
    );
    let tx = store.conn.transaction()?;
    fill(&tx, step)?;
    step("Save the new store.")?;
    store.wakes.commit(tx)?;
    step("Compare it with the old one.")?;
    let records = compare(&store.conn)?;
    // The next ordinary open has the roster and the registered features.
    // Inspect the whole originals there, after comparing every old byte.
    store
        .conn
        .execute("INSERT INTO meta(k,v) VALUES('inspect_erases',X'00')", [])?;
    store.conn.raw().flush_prepared_statement_cache();
    store.conn.raw().execute_batch("DETACH old")?;
    store.release_writer()?;
    drop(store);
    let mut wal = to.as_os_str().to_owned();
    wal.push("-wal");
    ensure!(
        !Path::new(&wal).try_exists()?,
        "the new store is not closed"
    );
    std::fs::File::open(to)?.sync_all()?;
    Ok(records)
}

/// The form of the database that is there, 0 for all before the first number.
pub fn form(path: &Path) -> Result<u32> {
    let db = Connection::new(rusqlite::Connection::open_in_memory()?);
    attach(&db, path)?;
    Ok(db
        .raw()
        .query_row("PRAGMA old.user_version", [], |r| r.get(0))?)
}

/// Put into the database itself what is still in its WAL, as every app does
/// when it ends.
pub fn close(writer: &crate::Writer) -> Result<()> {
    let db = rusqlite::Connection::open(writer.path())?;
    let busy: bool = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    ensure!(!busy, "another program uses the store");
    db.close().map_err(|(_, e)| e)?;
    let mut wal = writer.path().as_os_str().to_owned();
    wal.push("-wal");
    ensure!(
        !Path::new(&wal).try_exists()?,
        "another program uses the store"
    );
    Ok(())
}

/// `immutable`: without any right to write, and without a file beside it.
fn attach(db: &Connection, path: &Path) -> Result<()> {
    let mut uri = String::from("file:");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"/._-".contains(&byte) {
            uri.push(byte.into());
        } else {
            uri.push_str(&format!("%{byte:02x}"));
        }
    }
    uri.push_str("?immutable=1");
    db.execute("ATTACH ? AS old", [uri])?;
    Ok(())
}

fn fill(tx: &Transaction<'_>, step: &mut dyn FnMut(&'static str) -> Result<()>) -> Result<()> {
    let mut tables = tx.prepare(
        "SELECT name FROM old.sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )?;
    let mut tables = tables.query([])?;
    while let Some(row) = tables.next()? {
        let table = row.get_ref(0)?.as_str()?;
        ensure!(
            SAME.contains(&table)
                || VIEWS.contains(&table)
                || ["entries", "sync_keys", "sync_records", "sync_winners"].contains(&table),
            "nothing is known about the table {table}"
        );
    }
    for table in SAME {
        copy(tx, table)?;
    }
    tx.execute("DELETE FROM meta WHERE k='feature_views'", [])?;
    // These went on after an id and now go on after a number.
    tx.execute(
        "UPDATE sync_jobs SET cursor=X'',n=0,bytes=0 WHERE kind IN (1,2,5)",
        [],
    )?;
    tx.keys.add(&crate::store::key_book(tx)?);
    tx.execute(NAMES, [])?;
    step("Copy the signed records.")?;
    records(tx)?;
    tx.execute(
        "INSERT INTO sync_keys(a,s,k) SELECT (SELECT short FROM names WHERE id=a),s,k FROM old.sync_keys ORDER BY 1,2,3",
        [],
    )?;
    step("Copy the messages.")?;
    entries(tx)?;
    // The app then finds no view and makes all of it, also for empty chats.
    tx.raw().execute_batch("DROP TABLE chats")?;
    Ok(())
}

/// Also what a new store writes by itself is the old one's.
fn copy(tx: &Transaction<'_>, table: &str) -> Result<()> {
    let columns = |schema: &str| -> Result<Vec<(String, String)>> {
        Ok(tx
            .raw()
            .prepare("SELECT name,type FROM pragma_table_info(?1,?2)")?
            .query_map([table, schema], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    };
    ensure!(
        columns("main")? == columns("old")?,
        "the table {table} has changed"
    );
    tx.raw().execute_batch(&format!(
        "DELETE FROM main.{table}; INSERT INTO main.{table} SELECT * FROM old.{table};"
    ))?;
    Ok(())
}

fn records(tx: &Transaction<'_>) -> Result<()> {
    let mut save = tx.prepare(concat!(
        "INSERT INTO sync_records(",
        record_columns!(),
        ",proof,body,raw) ",
        record!(),
        ",?2,?3,?4 FROM old.sync_records r WHERE r.rowid=?1"
    ))?;
    let mut old = tx.prepare(
        "SELECT rowid,raw,status=1 AND damage IS NULL AND unavailable=0,own=0 OR delivered=1
         FROM old.sync_records ORDER BY rowid",
    )?;
    let mut rows = old.query([])?;
    while let Some(row) = rows.next()? {
        let (n, raw): (i64, Vec<u8>) = (row.get(0)?, row.get(1)?);
        // Nothing that was shown may be lost, so all of it has to open.
        let payload = match row.get(2)? {
            true => Some(original::open(tx, &raw).with_context(|| format!("record {n}"))?),
            false => None,
        };
        let envelope = SignedEnvelope::from_bytes(&raw).ok();
        let kept = match (&envelope, &payload) {
            (Some(envelope), Some(payload)) if row.get(3)? => Kept::parts(tx, envelope, payload)?,
            _ => Kept {
                raw: Some(&raw),
                ..Kept::default()
            },
        };
        save.execute(params![n, kept.proof, kept.body, kept.raw])?;
    }
    Ok(())
}

/// A message that is alone in its item is taken for an ordinary one. The
/// rebuild finds the others, and the time of one that has none.
fn entries(tx: &Transaction<'_>) -> Result<()> {
    let mut save = tx.prepare(concat!(
        "INSERT INTO entries(",
        entry_columns!(),
        ",item) ",
        entry!(),
        ",?2 FROM old.entries e WHERE e.rowid=?1"
    ))?;
    let mut old = tx.prepare(
        "SELECT e.rowid,e.item,e.mark=0 AND e.nr>=1 AND e.stamp IS NOT NULL AND e.item=CAST(e.device||e.event AS BLOB) AND NOT EXISTS(
             SELECT 1 FROM old.entries o WHERE o.chat=e.chat AND o.feature=e.feature AND o.item=e.item AND o.nr<>e.nr)
         FROM old.entries e ORDER BY e.chat,e.nr",
    )?;
    let mut rows = old.query([])?;
    while let Some(row) = rows.next()? {
        let key: Vec<u8> = row.get(1)?;
        let item = match row.get(2)? {
            true => None,
            false => Some(names::item(tx, &key)?),
        };
        save.execute(params![row.get::<_, i64>(0)?, item])?;
    }
    Ok(())
}

/// Read the new store as the app does, and the old one beside it.
fn compare(db: &Connection) -> Result<i64> {
    for table in SAME {
        // Jobs begin again, and the versions of the features are not saved.
        let but = match table {
            "meta" => " WHERE k<>'feature_views'",
            "sync_jobs" => " WHERE kind NOT IN (1,2,5)",
            _ => "",
        };
        same(
            db,
            &format!("SELECT * FROM main.{table}{but}"),
            &format!("SELECT * FROM old.{table}{but}"),
        )
        .context(table)?;
    }
    same(
        db,
        concat!("SELECT ", record_columns!(), " FROM main.sync_records"),
        concat!(record!(), " FROM old.sync_records r"),
    )
    .context("sync_records")?;
    same(
        db,
        concat!("SELECT ", entry_columns!(), ",(SELECT key FROM item_bytes WHERE key_no=item) FROM main.entries WHERE item IS NOT NULL
                 UNION ALL SELECT ", entry_columns!(), ",CAST((SELECT id FROM names WHERE short=device)||event AS BLOB)
                     FROM main.entries WHERE item IS NULL"),
        concat!(entry!(), ",e.item FROM old.entries e"),
    )
    .context("entries")?;
    same(
        db,
        "SELECT a,s,k FROM main.sync_keys",
        "SELECT (SELECT short FROM names WHERE id=a),s,k FROM old.sync_keys",
    )
    .context("sync_keys")?;
    let mut old = db.prepare("SELECT rowid,raw FROM old.sync_records ORDER BY rowid")?;
    let mut rows = old.query([])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let n = row.get(0)?;
        let new = Record::read(db, n)?.with_context(|| format!("record {n} is missing"))?;
        ensure!(
            new.raw == row.get::<_, Vec<u8>>(1)?,
            "record {n} has other bytes"
        );
        count += 1;
    }
    shows(db)?;
    let sound: String = db.query_row("PRAGMA main.integrity_check", [], |r| r.get(0))?;
    ensure!(sound == "ok", "the new store is damaged: {sound}");
    Ok(count)
}

/// Every message says what it said. Above, both sides find the record of an
/// entry in the same way, so a wrong way would look right.
fn shows(db: &Connection) -> Result<()> {
    let found: bool = db.query_row(
        "SELECT (SELECT count(*) FROM old.sync_winners)=(SELECT count(*) FROM main.entries WHERE record IS NOT NULL)",
        [],
        |r| r.get(0),
    )?;
    ensure!(found, "an entry has lost its record");
    // A damaged record says nothing until a good copy is back. One that is
    // missing never will.
    let mut all = db.prepare(concat!(
        "SELECT o.nr,o.payload,",
        original::content_columns!(),
        " FROM old.entries o
         JOIN main.entries e ON e.chat=(SELECT short FROM names WHERE id=o.chat) AND e.nr=o.nr
         LEFT JOIN main.sync_records r ON r.record_no=e.record
         WHERE o.mark=0 AND length(o.payload)>0 AND r.damage IS NULL",
    ))?;
    let mut rows = all.query([])?;
    while let Some(row) = rows.next()? {
        let (nr, was): (i64, Vec<u8>) = (row.get(0)?, row.get(1)?);
        let now = original::content(db, row, 2)?;
        ensure!(now == Some(was), "entry {nr} says something else");
    }
    Ok(())
}

/// Whether the new store has as many records and entries as the old one, so
/// that no half one is taken.
pub fn complete(old: &Path, new: &Path) -> Result<bool> {
    let count = |path| -> Result<(i64, i64)> {
        let db = Connection::new(rusqlite::Connection::open_in_memory()?);
        attach(&db, path)?;
        Ok(db.raw().query_row(
            "SELECT (SELECT count(*) FROM old.sync_records),(SELECT count(*) FROM old.entries)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    };
    // One that cannot be read is not complete either.
    let there = count(old)?;
    Ok(count(new).is_ok_and(|new| new == there))
}

/// The same rows, in any order. No row is there twice, for each has its key.
fn same(db: &Connection, new: &str, old: &str) -> Result<()> {
    let differs: bool = db.raw().query_row(
        &format!(
            "SELECT (SELECT count(*) FROM ({new}))<>(SELECT count(*) FROM ({old}))
                 OR EXISTS(SELECT * FROM ({old}) EXCEPT SELECT * FROM ({new}))"
        ),
        [],
        |r| r.get(0),
    )?;
    ensure!(!differs, "the new store is not the same as the old one");
    Ok(())
}
