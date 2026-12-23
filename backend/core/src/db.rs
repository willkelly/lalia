//! The core's one way to run SQL. A connection keeps each statement prepared
//! between uses: compiling the text costs more than running a point lookup.
use std::ops::Deref;

use rusqlite::{CachedStatement, Params, Result, Row, TransactionBehavior};

/// More than the program has fixed texts, so nothing is evicted. Only fixed
/// texts are kept (`&'static str`), so stored data cannot add to them.
const STATEMENTS: usize = 512;

pub(crate) struct Connection(rusqlite::Connection);

impl Connection {
    pub(crate) fn new(db: rusqlite::Connection) -> Self {
        db.set_prepared_statement_cache_capacity(STATEMENTS);
        Self(db)
    }

    /// For settings, hooks, checkpoints, schema batches and generated SQL.
    /// Nothing prepared here is kept.
    pub(crate) fn raw(&self) -> &rusqlite::Connection {
        &self.0
    }

    pub(crate) fn raw_mut(&mut self) -> &mut rusqlite::Connection {
        &mut self.0
    }

    pub(crate) fn prepare(&self, sql: &'static str) -> Result<CachedStatement<'_>> {
        self.0.prepare_cached(sql)
    }

    pub(crate) fn execute(&self, sql: &'static str, params: impl Params) -> Result<usize> {
        self.prepare(sql)?.execute(params)
    }

    pub(crate) fn query_row<T>(
        &self,
        sql: &'static str,
        params: impl Params,
        read: impl FnOnce(&Row<'_>) -> Result<T>,
    ) -> Result<T> {
        self.prepare(sql)?.query_row(params, read)
    }

    pub(crate) fn transaction(&mut self) -> Result<Transaction<'_>> {
        self.begin(TransactionBehavior::Deferred)
    }

    pub(crate) fn begin(&mut self, behavior: TransactionBehavior) -> Result<Transaction<'_>> {
        // The exclusive borrow of self rules out a nested transaction.
        let db = &*self;
        let open = rusqlite::Transaction::new_unchecked(&db.0, behavior)?;
        Ok(Transaction { db, open })
    }
}

pub(crate) struct Transaction<'db> {
    db: &'db Connection,
    open: rusqlite::Transaction<'db>,
}

impl Transaction<'_> {
    pub(crate) fn commit(self) -> Result<()> {
        self.open.commit()
    }
}

impl Deref for Transaction<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.db
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use rusqlite::{Error, StatementStatus};

    use super::*;

    const READ: &str = "SELECT * FROM t WHERE n>=? ORDER BY n";

    // A TRUNCATE checkpoint is refused while any statement still reads.
    fn no_reader(db: &Connection) {
        db.execute("INSERT INTO t(n) SELECT max(n)+1 FROM t", [])
            .unwrap();
        let busy: i64 = db
            .raw()
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
            .unwrap();
        assert_eq!(busy, 0);
    }

    #[test]
    fn kept_statements_release_their_reads_and_follow_the_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let mut db = Connection::new(rusqlite::Connection::open(&path).unwrap());
        db.raw()
            .execute_batch(
                "PRAGMA journal_mode=WAL; PRAGMA busy_timeout=0;
                 CREATE TABLE t(n INTEGER PRIMARY KEY); INSERT INTO t VALUES(1),(2),(3);",
            )
            .unwrap();
        let first = |db: &Connection| db.query_row(READ, [2], |r| r.get::<_, i64>(0));

        assert_eq!(first(&db), Ok(2));
        no_reader(&db);
        let error = db.query_row(READ, [2], |_| Err::<(), _>(Error::InvalidQuery));
        assert_eq!(error, Err(Error::InvalidQuery));
        no_reader(&db);
        catch_unwind(AssertUnwindSafe(|| {
            db.query_row(READ, [2], |_| -> Result<()> { panic!("planned") })
        }))
        .unwrap_err();
        no_reader(&db);
        {
            let mut stmt = db.prepare(READ).unwrap();
            let mut rows = stmt.query([1]).unwrap();
            rows.next().unwrap().unwrap();
            // The same text again while the first use is still reading.
            assert_eq!(first(&db), Ok(2));
            assert_eq!(rows.next().unwrap().unwrap().get(0), Ok(2));
        }
        no_reader(&db);
        let kept = db.prepare(READ).unwrap();
        assert!(kept.get_status(StatementStatus::Run) > 1, "prepared again");
        drop(kept);

        // Rolled back, then kept: the text means the new table each time.
        for keep in [false, true] {
            let tx = db.begin(TransactionBehavior::Immediate).unwrap();
            tx.raw()
                .execute_batch("DROP TABLE t; CREATE TABLE t(x, n); INSERT INTO t VALUES('x',7);")
                .unwrap();
            let row = tx.query_row(READ, [2], |r| Ok((r.get(0)?, r.get(1)?)));
            assert_eq!(row, Ok(("x".to_owned(), 7)));
            if keep {
                tx.commit().unwrap();
            } else {
                drop(tx);
                assert_eq!(first(&db), Ok(2));
            }
        }
        no_reader(&db);
        let row = db.query_row(READ, [2], |r| r.get::<_, String>(0));
        assert_eq!(row, Ok("x".to_owned()));

        // Closing with kept statements lets go of the file.
        drop(db);
        assert!(!dir.path().join("db-wal").exists());
    }
}
