//! Test the Guix shared library, not SQLCipher's instrumented testfixture.
#![cfg(target_os = "linux")]

use rusqlite::{Connection, ErrorCode, OpenFlags, Result};
use std::{env, fs, path::Path};
use zeroize::Zeroizing;

fn key() -> Zeroizing<[u8; 67]> {
    let bytes = Zeroizing::new(rand::random::<[u8; 32]>());
    let mut raw = Zeroizing::new([0; 67]);
    raw[..2].copy_from_slice(b"x'");
    hex::encode_to_slice(&bytes[..], &mut raw[2..66]).unwrap();
    raw[66] = b'\'';
    raw
}

fn open(path: &Path, key: &[u8], create: bool) -> Result<Connection> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let db = Connection::open_with_flags(path, flags)?;
    db.key(Some("main"), key, false)?;
    db.execute_batch("PRAGMA cipher_memory_security=ON;")?;
    // Setting a key alone does not try to authenticate page one.
    db.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
    Ok(db)
}

fn matches(db: &Connection, term: &str) -> Result<i64> {
    db.query_row(
        "SELECT count(*) FROM idx WHERE idx MATCH ?",
        [format!("\"{}\"", term.replace('"', "\"\""))],
        |row| row.get(0),
    )
}

#[test]
#[ignore = "Linux release gate with only the built-in OpenSSL provider"]
fn packaged_sqlcipher() -> Result<(), Box<dyn std::error::Error>> {
    for name in ["OPENSSL_CONF", "OPENSSL_MODULES", "OPENSSL_ENGINES"] {
        assert_eq!(env::var(name)?, "/dev/null");
    }
    let expected = Path::new(&env::var_os("GUIX_ENVIRONMENT").unwrap())
        .join("lib/libsqlcipher.so.4")
        .canonicalize()?;
    let dir = tempfile::tempdir()?;
    let live = dir.path().join("live.db");
    let backup = dir.path().join("backup.db");
    let compact = dir.path().join("compact.db");
    let live_key = key();
    let backup_key = key();
    let db = open(&live, &live_key[..], true)?;
    for (pragma, value) in [
        ("PRAGMA cipher_version", "4.22.0 community"),
        ("PRAGMA cipher_provider", "openssl"),
        ("PRAGMA cipher", "AES-256-CBC"),
        ("PRAGMA cipher_use_hmac", "1"),
        ("PRAGMA cipher_hmac_algorithm", "HMAC_SHA512"),
        ("PRAGMA cipher_status", "1"),
        ("PRAGMA cipher_memory_security", "1"),
        // SQLITE_ERROR: even changing the log destination is compiled out.
        ("PRAGMA cipher_log='off'", "1"),
        ("PRAGMA journal_mode=WAL", "wal"),
    ] {
        assert_eq!(
            db.query_row(pragma, [], |r| r.get::<_, String>(0))?,
            value,
            "{pragma}"
        );
    }
    assert_eq!(
        db.query_row("PRAGMA secure_delete=ON", [], |r| r.get::<_, i64>(0))?,
        1
    );
    db.execute_batch(
        "PRAGMA synchronous=FULL;
         CREATE TABLE doc(id INTEGER PRIMARY KEY, body TEXT NOT NULL) STRICT;
         CREATE VIRTUAL TABLE idx USING fts5(body, content='doc', content_rowid='id',
                                            tokenize='trigram case_sensitive 1');
         INSERT INTO idx(idx,rank) VALUES('secure-delete',1);
         INSERT INTO doc VALUES(1,'é🦊x \"中文\" river'), (2,'deleted-marker');
         INSERT INTO idx(idx) VALUES('rebuild');",
    )?;
    assert_eq!(matches(&db, "é🦊x")?, 1);
    assert_eq!(matches(&db, "\"中文\"")?, 1);
    assert_eq!(matches(&db, "River")?, 0);
    assert_eq!(matches(&db, "marker")?, 1);
    let wal = dir.path().join("live.db-wal");
    let bytes = fs::read(&wal)?;
    assert!(bytes.len() > 4096);
    assert!(!bytes.windows(14).any(|part| part == b"deleted-marker"));
    db.execute_batch(
        "BEGIN IMMEDIATE;
         INSERT INTO idx(idx,rowid,body) SELECT 'delete',id,body FROM doc WHERE id=2;
         DELETE FROM doc WHERE id=2;
         COMMIT;",
    )?;
    assert_eq!(matches(&db, "marker")?, 0);
    db.execute_batch(
        "INSERT INTO idx(idx) VALUES('rebuild'),('optimize');
         INSERT INTO idx(idx,rank) VALUES('integrity-check',1);",
    )?;
    assert_eq!(
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    assert_eq!(fs::metadata(wal)?.len(), 0);
    db.execute(
        "ATTACH DATABASE ? AS backup KEY ?",
        (backup.to_str().unwrap(), &backup_key[..]),
    )?;
    db.query_row("SELECT sqlcipher_export('backup')", [], |_| Ok(()))?;
    db.execute_batch("DETACH DATABASE backup")?;
    db.execute("VACUUM INTO ?", [compact.to_str().unwrap()])?;
    db.close().unwrap();

    for (path, good, wrong) in [
        (&live, &live_key, &backup_key),
        (&backup, &backup_key, &live_key),
        (&compact, &live_key, &backup_key),
    ] {
        let db = open(path, &good[..], false)?;
        assert_eq!(matches(&db, "river")?, 1);
        assert_eq!(matches(&db, "marker")?, 0);
        assert_eq!(
            db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
            "ok"
        );
        assert!(!db.prepare("PRAGMA cipher_integrity_check")?.exists([])?);
        db.close().unwrap();
        assert_eq!(
            open(path, &wrong[..], false)
                .unwrap_err()
                .sqlite_error_code(),
            Some(ErrorCode::NotADatabase)
        );
    }
    // A one-byte tag change must be detected even with the correct key.
    let mut bytes = fs::read(&backup)?;
    bytes[4095] ^= 1;
    fs::write(&backup, bytes)?;
    assert_eq!(
        open(&backup, &backup_key[..], false)
            .unwrap_err()
            .sqlite_error_code(),
        Some(ErrorCode::NotADatabase)
    );

    let maps = fs::read_to_string("/proc/self/maps")?;
    let loaded = |name: &str| {
        maps.lines()
            .filter_map(|line| line.split_whitespace().last())
            .find(|path| path.ends_with(name))
            .unwrap()
    };
    assert_eq!(Path::new(loaded("/libsqlcipher.so.4")), expected);
    assert!(loaded("/libcrypto.so.3").contains("-crypto3-"));
    assert!(!maps.contains("/ossl-modules/") && !maps.contains("/engines-3/"));
    Ok(())
}
