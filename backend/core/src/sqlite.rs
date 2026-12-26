//! Establish the writer's storage policy before installing its WAL hook or
//! changing the schema. SQLite accepts unknown and ineffective PRAGMAs.
use std::fmt;

use anyhow::{Context, Result};
use rusqlite::{Connection, types::FromSql};

#[derive(Debug, PartialEq, Eq)]
pub struct IncompatibleSqlite {
    pub setting: &'static str,
    pub expected: String,
    pub actual: String,
}

impl fmt::Display for IncompatibleSqlite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "incompatible SQLite {}: expected {}, got {}",
            self.setting, self.expected, self.actual
        )
    }
}

impl std::error::Error for IncompatibleSqlite {}

pub(crate) fn check_version() -> Result<()> {
    // NOOP checkpoints are required to measure outstanding backfill work.
    let actual = rusqlite::version_number();
    if actual < 3_051_000 {
        return Err(IncompatibleSqlite {
            setting: "version_number",
            expected: ">=3051000".into(),
            actual: actual.to_string(),
        }
        .into());
    }
    Ok(())
}

// The same mapping drives assignment, readback and mismatch diagnostics.
macro_rules! mode {
    ($name:ident, $read:ty, $raw:ty, $($variant:ident = $value:literal),+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant),+ }

        impl $name {
            fn sql(self) -> $raw {
                match self { $(Self::$variant => $value),+ }
            }

            fn read(self, db: &Connection, name: &'static str) -> Result<Self> {
                let raw = query::<$read>(db, name)?;
                $(if raw == $value { return Ok(Self::$variant); })+
                Err(mismatch(name, self.sql(), raw))
            }
        }
    };
}

mode!(
    JournalMode,
    String,
    &'static str,
    Wal = "wal",
    Memory = "memory"
);
mode!(
    LockingMode,
    String,
    &'static str,
    Normal = "normal",
    Exclusive = "exclusive"
);
mode!(
    Encoding,
    String,
    &'static str,
    Utf8 = "UTF-8",
    Utf16Le = "UTF-16le",
    Utf16Be = "UTF-16be"
);
mode!(AutoVacuum, i64, i64, None = 0, Full = 1, Incremental = 2);
mode!(
    Synchronous,
    i64,
    i64,
    Off = 0,
    Normal = 1,
    Full = 2,
    Extra = 3
);
mode!(TempStore, i64, i64, Default = 0, File = 1, Memory = 2);
mode!(SecureDelete, i64, i64, Off = 0, On = 1, Fast = 2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqliteSettings {
    pub page_size: i64,
    pub encoding: Encoding,
    pub auto_vacuum: AutoVacuum,
    pub locking_mode: LockingMode,
    pub journal_mode: JournalMode,
    pub synchronous: Synchronous,
    pub foreign_keys: bool,
    pub cache_size: i64,
    pub cache_spill: bool,
    pub wal_autocheckpoint: i64,
    pub temp_store: TempStore,
    pub secure_delete: SecureDelete,
    pub journal_size_limit: i64,
    pub mmap_size: Option<i64>,
    pub fullfsync: bool,
    pub checkpoint_fullfsync: bool,
    pub recursive_triggers: bool,
    pub threads: i64,
}

const DISK: SqliteSettings = SqliteSettings {
    page_size: 4096,
    encoding: Encoding::Utf8,
    auto_vacuum: AutoVacuum::None,
    locking_mode: LockingMode::Normal,
    journal_mode: JournalMode::Wal,
    synchronous: Synchronous::Full,
    foreign_keys: true,
    cache_size: -8192,
    cache_spill: true,
    wal_autocheckpoint: 0,
    temp_store: TempStore::File,
    secure_delete: SecureDelete::On,
    journal_size_limit: -1,
    mmap_size: Some(0),
    fullfsync: false,
    checkpoint_fullfsync: false,
    recursive_triggers: false,
    threads: 0,
};

const MEMORY: SqliteSettings = SqliteSettings {
    journal_mode: JournalMode::Memory,
    locking_mode: LockingMode::Exclusive,
    mmap_size: None,
    ..DISK
};

impl SqliteSettings {
    pub(crate) fn expected(persistent: bool) -> Self {
        if persistent { DISK } else { MEMORY }
    }

    /// Check the file before querying any application table. Return whether
    /// the format needs initialization once the store mode is accepted.
    pub(crate) fn check_format(self, db: &Connection) -> Result<bool> {
        let empty = db.pragma_query_one::<i64>(None, "page_count")? == 0;
        if !empty {
            verify("page_size", self.page_size, query::<i64>(db, "page_size")?)?;
            verify(
                "encoding",
                self.encoding.sql(),
                query::<String>(db, "encoding")?,
            )?;
            verify(
                "auto_vacuum",
                self.auto_vacuum.sql(),
                query::<i64>(db, "auto_vacuum")?,
            )?;
        }
        Ok(empty)
    }

    pub(crate) fn configure(self, db: &Connection, empty: bool) -> Result<()> {
        if empty {
            db.pragma_update(None, "page_size", self.page_size)?;
            db.pragma_update(None, "encoding", self.encoding.sql())?;
            db.pragma_update(None, "auto_vacuum", self.auto_vacuum.sql())?;
        }
        // TEMP_STORE=3 overrides even an explicit FILE setting, while the
        // pragma continues to report the requested value.
        if db.query_row(
            "SELECT sqlite_compileoption_used('TEMP_STORE=3')",
            [],
            |r| r.get(0),
        )? {
            return Err(IncompatibleSqlite {
                setting: "temp_store",
                expected: "file".into(),
                actual: "forced memory".into(),
            }
            .into());
        }
        db.pragma_update(None, "locking_mode", self.locking_mode.sql())?;
        db.pragma_update(None, "journal_mode", self.journal_mode.sql())?;
        db.pragma_update(None, "synchronous", self.synchronous.sql())?;
        db.pragma_update(None, "foreign_keys", self.foreign_keys)?;
        db.pragma_update(None, "cache_size", self.cache_size)?;
        db.pragma_update(None, "cache_spill", self.cache_spill)?;
        db.pragma_update(None, "wal_autocheckpoint", self.wal_autocheckpoint)?;
        db.pragma_update(None, "temp_store", self.temp_store.sql())?;
        db.pragma_update(None, "secure_delete", self.secure_delete.sql())?;
        db.pragma_update(None, "journal_size_limit", self.journal_size_limit)?;
        if let Some(size) = self.mmap_size {
            db.pragma_update(None, "mmap_size", size)?;
        }
        db.pragma_update(None, "fullfsync", self.fullfsync)?;
        db.pragma_update(None, "checkpoint_fullfsync", self.checkpoint_fullfsync)?;
        db.pragma_update(None, "recursive_triggers", self.recursive_triggers)?;
        db.pragma_update(None, "threads", self.threads)?;
        let actual = self.read(db)?;
        if actual != self {
            return Err(mismatch(
                "writer settings",
                format!("{self:?}"),
                format!("{actual:?}"),
            ));
        }
        Ok(())
    }

    pub(crate) fn read(self, db: &Connection) -> Result<Self> {
        Ok(Self {
            page_size: query(db, "page_size")?,
            encoding: self.encoding.read(db, "encoding")?,
            auto_vacuum: self.auto_vacuum.read(db, "auto_vacuum")?,
            locking_mode: self.locking_mode.read(db, "locking_mode")?,
            journal_mode: self.journal_mode.read(db, "journal_mode")?,
            synchronous: self.synchronous.read(db, "synchronous")?,
            foreign_keys: query(db, "foreign_keys")?,
            cache_size: query(db, "cache_size")?,
            // SQLite reports the effective threshold in pages, or zero if off.
            cache_spill: query::<i64>(db, "cache_spill")? > 0,
            wal_autocheckpoint: query(db, "wal_autocheckpoint")?,
            temp_store: self.temp_store.read(db, "temp_store")?,
            secure_delete: self.secure_delete.read(db, "secure_delete")?,
            journal_size_limit: query(db, "journal_size_limit")?,
            mmap_size: self.mmap_size.map(|_| query(db, "mmap_size")).transpose()?,
            fullfsync: query(db, "fullfsync")?,
            checkpoint_fullfsync: query(db, "checkpoint_fullfsync")?,
            recursive_triggers: query(db, "recursive_triggers")?,
            threads: query(db, "threads")?,
        })
    }
}

fn query<T: FromSql>(db: &Connection, setting: &'static str) -> Result<T> {
    // Unqualified locking_mode reads the default for future attachments.
    db.pragma_query_one(Some("main"), setting)
        .with_context(|| format!("read SQLite {setting}"))
}

fn verify<T: ToString>(
    name: &'static str,
    expected: T,
    actual: impl PartialEq<T> + ToString,
) -> Result<()> {
    if actual != expected {
        return Err(mismatch(name, expected, actual));
    }
    Ok(())
}

fn mismatch(
    setting: &'static str,
    expected: impl ToString,
    actual: impl ToString,
) -> anyhow::Error {
    IncompatibleSqlite {
        setting,
        expected: expected.to_string(),
        actual: actual.to_string(),
    }
    .into()
}

/// Nothing was written because the disk has no room. SQLite calls it an I/O
/// error if it finds none for the memory that its programs share.
pub fn is_disk_full(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |&cause| cause.source()).any(|cause| {
        if let Some(rusqlite::Error::SqliteFailure(why, _)) = cause.downcast_ref() {
            return why.code == rusqlite::ErrorCode::DiskFull
                || why.extended_code.get() == rusqlite::ffi::SQLITE_IOERR_SHMSIZE;
        }
        let why = cause.downcast_ref::<std::io::Error>();
        why.is_some_and(|why| why.kind() == std::io::ErrorKind::StorageFull)
    })
}
