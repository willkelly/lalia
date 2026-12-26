//! What can be wrong with a closed store, or with one that is open elsewhere.
//! Each of these ends at the question (`sync-3h.md`, "A store that cannot be
//! trusted"). The change stays in the WAL, so a checkpoint shows as well.
use lalia_node::encode_cbor;
use lalia_proto::sender_keys::{PersistedKeyBook, SymmetricKey};
use rusqlite::{Connection, OptionalExtension, config::DbConfig};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Damage {
    /// The key book does not decode.
    Book,
    /// One byte of a key.
    Byte,
    /// A key is missing that the list names.
    Missing,
    Twice,
    /// Two own keys of one chat send.
    Sending,
    Roster,
    /// SQLite itself reports it, at the next read of anything.
    Pages,
}

impl Damage {
    pub const ALL: [Self; 7] = [
        Self::Book,
        Self::Byte,
        Self::Missing,
        Self::Twice,
        Self::Sending,
        Self::Roster,
        Self::Pages,
    ];

    /// False if this store has nothing that could be damaged like this.
    pub fn strike(self, path: &Path) -> bool {
        let db = Connection::open(path).unwrap();
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
            .unwrap();
        let sql = match self {
            Self::Roster => "UPDATE meta SET v=x'ff' WHERE k='latest_roster_env'",
            Self::Book if key_book(&db).is_none() => return false,
            Self::Book => "UPDATE sender_keys_store SET payload=x'ff'",
            Self::Pages => {
                db.execute_batch(
                    "PRAGMA writable_schema=ON;
                     UPDATE sqlite_schema SET rootpage=1000000 WHERE name='sender_keys_store';
                     PRAGMA schema_version=1000000;",
                )
                .unwrap();
                return true;
            }
            Self::Byte | Self::Missing | Self::Twice | Self::Sending => {
                let Some(mut book) = key_book(&db) else {
                    return false;
                };
                let listed = |k: &lalia_proto::sender_keys::PersistedSenderKey| {
                    db.query_row(
                        "SELECT count(*) FROM sync_installed WHERE key_id=?",
                        [k.key_id.as_bytes()],
                        |r| r.get::<_, i64>(0),
                    )
                    .unwrap()
                        > 0
                };
                let at = book.keys.iter().position(|k| match self {
                    Self::Missing => listed(k),
                    Self::Sending => k.is_outbound,
                    Self::Byte | Self::Twice | Self::Book | Self::Roster | Self::Pages => true,
                });
                let Some(at) = at else {
                    return false;
                };
                let mut key = book.keys[at].clone();
                match self {
                    Self::Byte => book.keys[at].key_bytes[7] ^= 1,
                    Self::Missing => drop(book.keys.remove(at)),
                    Self::Twice | Self::Sending | Self::Book | Self::Roster | Self::Pages => {
                        if self == Self::Sending {
                            key.key_bytes[7] ^= 1;
                            key.key_id = SymmetricKey::from_bytes(*key.key_bytes).key_id();
                        } else {
                            // Nothing but the second entry is wrong.
                            key.is_outbound = false;
                        }
                        book.keys.push(key);
                    }
                }
                save(&db, &book);
                return true;
            }
        };
        assert_eq!(db.execute(sql, []).unwrap(), 1);
        true
    }
}

/// None before the first key. A helper that cannot read never gets one.
pub fn key_book(db: &Connection) -> Option<PersistedKeyBook> {
    let raw = db.query_row("SELECT payload FROM sender_keys_store", [], |r| {
        r.get::<_, Vec<u8>>(0)
    });
    let Some(raw) = raw.optional().unwrap() else {
        let listed = "SELECT count(*) FROM sync_installed";
        let listed = db.query_row(listed, [], |r| r.get::<_, i64>(0));
        assert_eq!(listed.unwrap(), 0, "a store lost its key book");
        return None;
    };
    Some(lalia_node::decode_cbor(&raw).unwrap())
}

pub fn save(db: &Connection, book: &PersistedKeyBook) {
    let raw = encode_cbor(book).unwrap();
    let one = db.execute("UPDATE sender_keys_store SET payload=?", [raw]);
    assert_eq!(one.unwrap(), 1);
}

/// The database and what is not yet in it. The index of the WAL may change.
pub fn bytes(path: &Path) -> [Option<Vec<u8>>; 2] {
    ["", "-wal"].map(|end| std::fs::read(beside(path, end)).ok())
}

pub fn beside(path: &Path, end: &str) -> PathBuf {
    PathBuf::from(format!("{}{end}", path.display()))
}
