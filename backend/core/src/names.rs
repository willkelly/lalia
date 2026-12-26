//! Every long id stands once in `names` and has a small number there. The
//! large tables hold the number. It never leaves the store: two devices
//! number differently, so no order that they compare may use one.
use crate::db::{Connection, Transaction};
use lalia_proto::ids::DeviceId;
use minicbor::{Decode, Encode};
use rusqlite::types::{Assign, FromSql, FromSqlResult, ToSql, ValueRef};
use rusqlite::{OptionalExtension, Result, params};
use std::cell::RefCell;
use std::collections::BTreeMap;

/// The empty id is 0, so a page can begin after it. The key of an item stands in two parts, because its first 32 bytes are
/// nearly always a device.
pub(crate) const TABLES: &str =
    "CREATE TABLE IF NOT EXISTS names (short INTEGER PRIMARY KEY, id BLOB NOT NULL UNIQUE);
     INSERT OR IGNORE INTO names(short,id) VALUES(0,X'');
     CREATE TABLE IF NOT EXISTS item_keys (key_no INTEGER PRIMARY KEY, rest BLOB NOT NULL, head INTEGER NOT NULL, UNIQUE(rest, head));
     CREATE VIEW IF NOT EXISTS item_bytes AS
         SELECT k.key_no, CAST(h.id||k.rest AS BLOB) AS key FROM item_keys k JOIN names h ON h.short=k.head;";

macro_rules! number {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Encode, Decode)]
        #[cbor(transparent)]
        pub(crate) struct $name(#[n(0)] i64);

        impl ToSql for $name {
            fn to_sql(&self, to: Assign<'_>) -> Result<()> {
                self.0.to_sql(to)
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                i64::column_result(value).map(Self)
            }
        }
    };
}

number!(
    /// Stands for an id, in the tables that have no room for the id itself.
    Short
);
number!(
    /// Stands for the key of an item.
    ItemNo
);

/// What a connection has read of `names` since its last transaction ended.
#[derive(Default)]
pub(crate) struct Known {
    pub(crate) read: crate::fault::NameRead,
    numbers: RefCell<BTreeMap<Vec<u8>, Short>>,
    ids: RefCell<BTreeMap<Short, Vec<u8>>>,
    /// Saving one entry asks for its item many times.
    item: RefCell<Option<(Vec<u8>, ItemNo)>>,
}

impl Known {
    fn add(&self, n: Short, id: &[u8]) {
        self.numbers.borrow_mut().insert(id.to_vec(), n);
        self.ids.borrow_mut().insert(n, id.to_vec());
    }

    pub(crate) fn clear(&self) {
        self.numbers.take();
        self.ids.take();
        self.item.take();
    }
}

pub(crate) fn find(db: &Connection, id: &[u8]) -> Result<Option<Short>> {
    if let Some(&n) = db.known.numbers.borrow().get(id) {
        return Ok(Some(n));
    }
    let n = db
        .query_row("SELECT short FROM names WHERE id=?", [id], |r| r.get(0))
        .optional()?;
    if let Some(n) = n {
        db.known.add(n, id);
    }
    Ok(n)
}

pub(crate) fn id(db: &Connection, n: Short) -> Result<Vec<u8>> {
    if let Some(id) = db.known.ids.borrow().get(&n) {
        return Ok(id.clone());
    }
    db.known.read.check(n)?;
    let id: Vec<u8> = db.query_row("SELECT id FROM names WHERE short=?", [n], |r| r.get(0))?;
    db.known.add(n, &id);
    Ok(id)
}

/// An id of a fixed length.
pub(crate) fn fixed<const N: usize>(db: &Connection, n: Short) -> Result<[u8; N]> {
    <[u8; N]>::try_from(id(db, n)?).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, n.0))
}

pub(crate) fn device(db: &Connection, n: Short) -> Result<DeviceId> {
    fixed(db, n).map(DeviceId::from_bytes)
}

/// The number of an id, a new one if the store has not met it.
pub(crate) fn number(tx: &Transaction<'_>, id: &[u8]) -> Result<Short> {
    Ok(match find(tx, id)? {
        Some(n) => n,
        None => tx.query_row(
            "INSERT INTO names(id) VALUES(?) RETURNING short",
            [id],
            |r| r.get(0),
        )?,
    })
}

fn parts(item: &[u8]) -> (&[u8], &[u8]) {
    item.split_at(item.len().min(32))
}

pub(crate) fn find_item(db: &Connection, item: &[u8]) -> Result<Option<ItemNo>> {
    if let Some((key, n)) = &*db.known.item.borrow()
        && key == item
    {
        return Ok(Some(*n));
    }
    let (head, rest) = parts(item);
    let Some(head) = find(db, head)? else {
        return Ok(None);
    };
    let n = db
        .query_row(
            "SELECT key_no FROM item_keys WHERE rest=? AND head=?",
            params![rest, head],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(n) = n {
        db.known.item.replace(Some((item.to_vec(), n)));
    }
    Ok(n)
}

pub(crate) fn item(tx: &Transaction<'_>, item: &[u8]) -> Result<ItemNo> {
    if let Some(n) = find_item(tx, item)? {
        return Ok(n);
    }
    let (head, rest) = parts(item);
    tx.query_row(
        "INSERT INTO item_keys(rest,head) VALUES(?,?) RETURNING key_no",
        params![rest, number(tx, head)?],
        |r| r.get(0),
    )
}

pub(crate) fn item_key(db: &Connection, n: ItemNo) -> Result<Vec<u8>> {
    let (head, rest): (_, Vec<u8>) =
        db.query_row("SELECT head,rest FROM item_keys WHERE key_no=?", [n], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    Ok([id(db, head)?, rest].concat())
}

/// Orders the items of one place on every device alike: four bytes of the
/// device and the event, or the whole key if it is not made of these.
pub(crate) fn tie(item: &[u8]) -> Vec<u8> {
    match lalia_contract::decode_default_item_key(item) {
        Some((device, event)) => [&device.as_bytes()[..4], event.as_bytes()].concat(),
        None => item.to_vec(),
    }
}
