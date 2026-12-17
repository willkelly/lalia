//! Exercise the keyset reader on the encrypted schema without pretending
//! that synthetic ordering rows are signed evidence.
use super::*;
use std::os::unix::fs::PermissionsExt;

fn key(n: u32) -> Key {
    let mut id = [0; 32];
    id[28..].copy_from_slice(&n.to_be_bytes());
    (if n > 1028 { u64::MAX } else { 1 }, id)
}

fn fixture() -> io::Result<(tempfile::TempDir, Candidate)> {
    let tmp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let lock = || ProfileLock::acquire(tmp.path());
    let secret = SigningKey::from_bytes(&[4; 32]);
    let scope = crate::network_log::database::tests::member(&secret);
    let id = Candidate::create(lock()?, &scope)?;
    let mut db = Candidate::open(lock()?, &scope, id)?;
    let tx = db.db.transaction().map_err(sql)?;
    {
        let mut input = tx
            .prepare("INSERT INTO input VALUES(?,0,x'ff')")
            .map_err(sql)?;
        let mut event = tx
            .prepare(
                "INSERT INTO general_event(event,first,received,device,sequence,record,depth)
             VALUES(?,?,0,zeroblob(32),zeroblob(8),x'ff',?)",
            )
            .map_err(sql)?;
        let mut doc = tx
            .prepare("INSERT INTO search_doc VALUES(?,?,?,?,?)")
            .map_err(sql)?;
        for n in 1..=1031 {
            let (depth, id) = key(n);
            let ordinal = 1031 - n;
            input.execute([ordinal]).map_err(sql)?;
            event
                .execute((id, ordinal, depth.to_be_bytes()))
                .map_err(sql)?;
            let chat = if n == 1029 {
                "#elsewhere"
            } else {
                GENERAL_CHAT
            };
            let text = if n <= 5 || n == 1029 || n == 1031 {
                "literal\0🦊"
            } else {
                "literal"
            };
            doc.execute((ordinal, id, chat, depth.to_be_bytes(), text))
                .map_err(sql)?;
        }
    }
    tx.execute_batch("INSERT INTO search_fts(search_fts) VALUES('rebuild')")
        .map_err(sql)?;
    tx.commit().map_err(sql)?;
    Ok((tmp, db))
}

#[test]
fn misses_resume_inside_a_tie_and_release_sql_before_demand() -> io::Result<()> {
    let (tmp, db) = fixture()?;
    let mut scan = Scan::new([1; 32], Some(key(1030)));
    let stop = AtomicBool::new(false);
    let next = |scan: &mut Scan<Key>| read(&db.db, scan, GENERAL_CHAT, "🦊", &stop, |_, _| Ok(()));
    let zero = next(&mut scan)?;
    // The worker can run a different read and truncate the WAL before
    // the consumer acknowledges even a zero-hit page.
    let latest: Id = db
        .db
        .query_row(
            "SELECT event FROM search_doc WHERE chat=? ORDER BY depth DESC,event DESC LIMIT 1",
            [GENERAL_CHAT],
            |row| row.get(0),
        )
        .map_err(sql)?;
    assert_eq!(latest, key(1031).1);
    connection::checkpoint(tmp.path(), &db.db)?;
    let progress = scan.consume(zero).unwrap();
    assert_eq!(progress.checked, 1024);
    assert!(progress.hits.is_empty());
    let first = next(&mut scan)?;
    let hit = scan.consume(first).unwrap();
    assert_eq!(hit.checked, 1025);
    assert_eq!(hit.hits, [key(5)]);
    let end = next(&mut scan)?;
    let rest = scan.consume(end).unwrap();
    assert_eq!(rest.checked, 1029);
    assert_eq!(rest.hits, [key(4), key(3), key(2), key(1)]);
    assert_eq!(rest.coverage, Coverage::Complete);
    Ok(())
}

#[test]
fn cancellation_inside_fts_releases_the_hook_and_read_transaction() -> io::Result<()> {
    let (tmp, mut db) = fixture()?;
    let count = |db: &Candidate| -> io::Result<i64> {
        let tx = db.db.unchecked_transaction().map_err(sql)?;
        tx.query_row(
            "SELECT count(*) FROM search_fts JOIN search_doc ON id=search_fts.rowid
                      WHERE search_fts MATCH ? AND instr(search_doc.body,?)>0",
            ("\"literal\"", "literal"),
            |row| row.get(0),
        )
        .map_err(sql)
    };
    let called = Arc::new(AtomicBool::new(false));
    let observed = called.clone();
    let stopped = db.with_progress(
        move || {
            observed.store(true, Ordering::Release);
            true
        },
        |db| count(db).map(drop),
    );
    assert!(called.load(Ordering::Acquire));
    assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(db.db.is_autocommit());
    assert_eq!(count(&db)?, 1031);
    connection::checkpoint(tmp.path(), &db.db)
}

#[test]
fn stopping_between_rows_cannot_publish_the_rest_of_a_slice() -> io::Result<()> {
    let (_tmp, db) = fixture()?;
    let mut scan = Scan::new([1; 32], Some(key(1030)));
    let stop = AtomicBool::new(false);
    let mut visits = 0;
    let result = read(&db.db, &mut scan, GENERAL_CHAT, "literal", &stop, |_, _| {
        visits += 1;
        stop.store(true, Ordering::Release);
        Ok(())
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(visits, 1);
    assert!(scan.offer().is_none());
    Ok(())
}
