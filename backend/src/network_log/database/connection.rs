//! Keep SQL text, parameter values and provider diagnostics inside the store.
use super::{DATABASE, Key, WAL, invalid, regular};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Connection, ErrorCode, OpenFlags, config::DbConfig};
use std::{fs, io, path::Path, sync::OnceLock};
use zeroize::Zeroizing;

pub(super) fn sql(error: rusqlite::Error) -> io::Error {
    use io::ErrorKind;
    let kind = match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => ErrorKind::WouldBlock,
        Some(ErrorCode::DiskFull) => ErrorKind::StorageFull,
        Some(ErrorCode::ReadOnly | ErrorCode::PermissionDenied) => ErrorKind::PermissionDenied,
        Some(ErrorCode::OperationInterrupted) => ErrorKind::Interrupted,
        Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => ErrorKind::InvalidData,
        _ => ErrorKind::Other,
    };
    io::Error::new(kind, "profile database operation failed")
}

fn expect(db: &Connection, statement: &str, expected: &str) -> io::Result<()> {
    let actual: String = db.query_row(statement, [], |row| row.get(0)).map_err(sql)?;
    if actual != expected {
        return Err(invalid());
    }
    Ok(())
}

fn initialize() -> io::Result<()> {
    // SQLCipher's allocator switch is process-wide and can only be enabled.
    // Complete initialization before even supplying the first profile key.
    static READY: OnceLock<bool> = OnceLock::new();
    if !READY.get_or_init(|| {
        let Ok(db) = Connection::open_in_memory() else {
            return false;
        };
        db.execute_batch("PRAGMA cipher_memory_security=ON").is_ok()
            && expect(&db, "PRAGMA cipher_memory_security", "1").is_ok()
            && expect(&db, "PRAGMA cipher_version", "4.22.0 community").is_ok()
            && expect(&db, "SELECT sqlite_version()", "3.55.0").is_ok()
            && expect(&db,
                "SELECT CASE WHEN sqlite_compileoption_used('HAS_CODEC')
                 AND sqlite_compileoption_used('OMIT_LOAD_EXTENSION')
                 AND sqlite_compileoption_used('ENABLE_FTS5')
                 AND sqlite_compileoption_used('TEMP_STORE=3') THEN 'yes' END",
                "yes").is_ok()
            // SQLCIPHER_OMIT_LOG is absent from SQLite's compile option list.
            // On this pinned provider setting 'off' returns SQLITE_ERROR
            // only when logging was compiled out.
            && expect(&db, "PRAGMA cipher_log='off'", "1").is_ok()
    }) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "required SQLCipher provider unavailable",
        ));
    }
    Ok(())
}

// Only a separately constructed, sanitized database may bulk-export.
// Never enable rusqlite::backup here: sqlite3_backup bypasses the SQL
// authorizer and would copy installation-only data and FTS shadow tables.
// VACUUM INTO also requests SQLITE_ATTACH. A bound filename can be
// absent at prepare time, which rusqlite reports as Unknown.
fn profile_access(context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Attach { .. }
        | AuthAction::Unknown {
            code: rusqlite::ffi::SQLITE_ATTACH,
            ..
        } => Authorization::Deny,
        AuthAction::Function { function_name }
            if function_name.eq_ignore_ascii_case("sqlcipher_export") =>
        {
            Authorization::Deny
        }
        _ => Authorization::Allow,
    }
}

pub(super) fn connect(dir: &Path, key: &Key, fresh: bool) -> io::Result<Connection> {
    initialize()?;
    // Even at creation the file already exists, privately and exclusively
    // reserved under the directory lock. Never interpret the path as a URI.
    let mut db = Connection::open_with_flags(
        dir.join(DATABASE),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sql)?;
    db.authorizer(Some(profile_access)).map_err(sql)?;
    {
        let mut raw = Zeroizing::new([0; 67]);
        raw[..2].copy_from_slice(b"x'");
        hex::encode_to_slice(&key.0[..], &mut raw[2..66]).map_err(|_| invalid())?;
        raw[66] = b'\'';
        db.key(Some("main"), &raw[..], false).map_err(sql)?;
    }
    db.busy_timeout(std::time::Duration::ZERO).map_err(sql)?;
    // Do not checkpoint or unlink a WAL as a side effect of rejecting a
    // selection. Successful checkpoints are explicit and checked below.
    for (option, value) in [
        (DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true),
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false),
    ] {
        if db.set_db_config(option, value).map_err(sql)? != value {
            return Err(invalid());
        }
    }
    expect(&db, "PRAGMA cipher_memory_security", "1")?;
    expect(&db, "PRAGMA cipher_provider", "openssl")?;
    expect(&db, "PRAGMA cipher", "AES-256-CBC")?;
    expect(&db, "PRAGMA cipher_use_hmac", "1")?;
    expect(&db, "PRAGMA cipher_hmac_algorithm", "HMAC_SHA512")?;
    // Authenticate a page and refuse staging from the retired experiment
    // that mixed third-party custody into personal history.
    if db
        .prepare("SELECT 1 FROM sqlite_schema WHERE name GLOB 'spool_*'")
        .map_err(sql)?
        .exists([])
        .map_err(sql)?
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            crate::network_log::RETIRED,
        ));
    }
    expect(&db, "PRAGMA cipher_status", "1")?;
    if db.is_readonly("main").map_err(sql)? {
        return Err(invalid());
    }
    expect(
        &db,
        if fresh {
            "PRAGMA journal_mode=WAL"
        } else {
            "PRAGMA journal_mode"
        },
        "wal",
    )?;
    db.execute_batch(
        "PRAGMA synchronous=FULL;
         PRAGMA foreign_keys=ON;
         PRAGMA temp_store=MEMORY;
         PRAGMA secure_delete=ON;
         PRAGMA wal_autocheckpoint=1000;
         PRAGMA journal_size_limit=16777216;",
    )
    .map_err(sql)?;
    for (statement, value) in [
        ("PRAGMA synchronous", 2),
        ("PRAGMA foreign_keys", 1),
        ("PRAGMA temp_store", 2),
        ("PRAGMA secure_delete", 1),
        ("PRAGMA wal_autocheckpoint", 1000),
        ("PRAGMA journal_size_limit", 16 << 20),
    ] {
        if db
            .query_row(statement, [], |row| row.get::<_, i64>(0))
            .map_err(sql)?
            != value
        {
            return Err(invalid());
        }
    }
    Ok(db)
}

pub(super) fn checkpoint(dir: &Path, db: &Connection) -> io::Result<()> {
    let status: (i64, i64, i64) = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(sql)?;
    if status.0 != 0 {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    if status != (0, 0, 0) || wal_len(dir)? != 0 {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn wal_len(dir: &Path) -> io::Result<u64> {
    let meta = fs::symlink_metadata(dir.join(WAL))?;
    regular(&meta)?;
    Ok(meta.len())
}

pub(super) fn close(dir: &Path, db: Connection) -> io::Result<()> {
    checkpoint(dir, &db)?;
    if db
        .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)
        .map_err(sql)?
    {
        return Err(invalid());
    }
    db.close().map_err(|(_, e)| sql(e))
}
