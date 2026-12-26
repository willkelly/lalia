//! The way back, so that every store of the kit can be converted.
use crate::convert::{SAME, convert};
use crate::original::{content, content_columns};
use crate::sync::{Config, Record};
use anyhow::{Context, Result};
use rusqlite::params;
use std::path::Path;

/// Write a store whose chats are ready as the version before it did.
pub fn write(store: &crate::CoreStore, to: &Path) -> Result<()> {
    let old = rusqlite::Connection::open(to)?;
    old.pragma_update(None, "journal_mode", "wal")?;
    old.execute_batch(include_str!("old.sql"))?;
    old.close().map_err(|(_, e)| e)?;
    let db = &store.conn;
    let name = to.to_str().context("path")?;
    db.execute("ATTACH ? AS old", [name])?;
    for table in SAME {
        db.raw().execute_batch(&format!(
            "INSERT INTO old.{table} SELECT * FROM main.{table}"
        ))?;
    }
    // These jobs went on after an id.
    db.raw().execute_batch(
        "UPDATE old.sync_jobs SET cursor=randomblob(32) WHERE kind IN (1,2,5);
         INSERT INTO old.sync_keys SELECT (SELECT id FROM names WHERE short=a),s,k FROM main.sync_keys;
         INSERT INTO old.entries
             SELECT (SELECT id FROM names WHERE short=chat),(SELECT id FROM names WHERE short=device),event,feature,
                 ifnull((SELECT key FROM item_bytes WHERE key_no=item),
                        CAST((SELECT id FROM names WHERE short=device)||event AS BLOB)),
                 mark,nr,ifnull(first,nr),(SELECT id FROM names WHERE short=author),stamp,0,X''
             FROM main.entries;
         INSERT INTO old.sync_winners
             SELECT (SELECT id FROM names WHERE short=e.chat),(SELECT id FROM names WHERE short=e.device),e.event,r.id
             FROM main.entries e JOIN main.sync_records r ON r.record_no=e.record WHERE e.mark=0;",
    )?;
    let mut all = db.prepare("SELECT record_no FROM main.sync_records")?;
    for n in all.query_map([], |r| r.get(0))? {
        let n: i64 = n?;
        let record = Record::read(db, n)?.context("record")?;
        db.execute(
            "INSERT INTO old.sync_records(rowid,a,id,signer,kind,received,damage,event,author_seq,hour,sender,key_id,
                 recipient,status,unavailable,size,charge,own,delivered,seq,origin,raw)
             SELECT record_no,(SELECT id FROM names WHERE short=a),id,(SELECT id FROM names WHERE short=signer),kind,0,
                 damage,event,author_seq,hour,(SELECT id FROM names WHERE short=sender),
                 (SELECT id FROM names WHERE short=key_id),(SELECT id FROM names WHERE short=recipient),
                 status,unavailable,size,charge,own,delivered,seq,(SELECT id FROM names WHERE short=origin),?2
             FROM main.sync_records WHERE record_no=?1",
            params![n, record.raw],
        )?;
    }
    drop(all);
    let mut all = db.prepare(concat!(
        "SELECT (SELECT id FROM names WHERE short=e.chat),e.nr,",
        content_columns!(),
        " FROM main.entries e JOIN main.sync_records r ON r.record_no=e.record WHERE e.mark=0",
    ))?;
    let mut rows = all.query([])?;
    while let Some(row) = rows.next()? {
        let said = content(db, row, 2)?;
        db.execute(
            "UPDATE old.entries SET payload=?3 WHERE chat=?1 AND nr=?2",
            params![
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, i64>(1)?,
                said.unwrap_or_default()
            ],
        )?;
    }
    drop(rows);
    drop(all);
    db.raw().flush_prepared_statement_cache();
    db.raw().execute_batch("DETACH old")?;
    Ok(())
}

/// Put in the place of a store what comes back out of its older form.
pub fn there_and_back(store: crate::CoreStore, path: &Path, config: Config) -> Result<()> {
    let [old, new] = ["old", "new"].map(|name| path.with_extension(name));
    write(&store, &old)?;
    drop(store);
    convert(&old, &new, config, &mut |_| Ok(()))?;
    std::fs::rename(&new, path)?;
    Ok(std::fs::remove_file(old)?)
}

/// Prepare every chat that waits for it.
pub fn rebuild(store: &mut crate::CoreStore) -> Result<()> {
    use crate::rebuild::RebuildChunkOutcome::Page;
    for chat in store.pending_rebuild_chats()? {
        let mut partial = None;
        while let Page { has_more: true, .. } =
            store.rebuild_chat_chunk(chat, store.view_version(), false, &mut partial)?
        {}
    }
    if let Some(&chat) = store.pending_rebuild_chats()?.first() {
        anyhow::bail!("{chat:?} is not ready: {:?}", store.chat_run_state(chat)?);
    }
    Ok(())
}
