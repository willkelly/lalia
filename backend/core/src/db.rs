//! The core's one way to run SQL. A connection keeps each statement prepared
//! between uses: compiling the text costs more than running a point lookup.
use std::ops::Deref;

use crate::names::Known;
use crate::original::Keys;
use crate::page::Last;
use crate::unreadable::Health;
use rusqlite::config::DbConfig;
use rusqlite::{CachedStatement, Params, Result, Row, TransactionBehavior};

/// More than the program has fixed texts, so nothing is evicted. Only fixed
/// texts are kept (`&'static str`), so stored data cannot add to them.
const STATEMENTS: usize = 512;

pub(crate) struct Connection {
    sql: rusqlite::Connection,
    /// This writer opened the House tables, including for live folds.
    pub(crate) house: bool,
    pub(crate) known: Known,
    pub(crate) keys: Keys,
    pub(crate) page: Last,
    pub(crate) health: Health,
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Closing would copy the WAL into the file and delete it. Damaged
        // files keep the bytes that they had.
        if self.health.is_bad()
            && let Err(error) = self
                .sql
                .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        {
            tracing::warn!(%error, "the damaged database may be changed when it closes");
        }
    }
}

impl Connection {
    pub(crate) fn new(db: rusqlite::Connection) -> Self {
        db.set_prepared_statement_cache_capacity(STATEMENTS);
        #[cfg(any(test, feature = "test-support"))]
        let db = crate::work::note_texts(db);
        Self {
            sql: db,
            house: false,
            known: Known::default(),
            keys: Keys::default(),
            page: Last::default(),
            health: Health::default(),
        }
    }

    /// For settings, hooks, checkpoints, schema batches and generated SQL.
    /// Nothing prepared here is kept.
    pub(crate) fn raw(&self) -> &rusqlite::Connection {
        &self.sql
    }

    pub(crate) fn raw_mut(&mut self) -> &mut rusqlite::Connection {
        &mut self.sql
    }

    pub(crate) fn prepare(&self, sql: &'static str) -> Result<Statement<'_>> {
        self.statement(sql)
    }

    fn statement(&self, sql: &str) -> Result<Statement<'_>> {
        Ok(Statement {
            stmt: self.health.note(self.sql.prepare_cached(sql))?,
            health: &self.health,
        })
    }

    /// For SQL that is put together from a few fixed texts.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn prepare_built(&self, sql: &str) -> Result<Statement<'_>> {
        self.statement(sql)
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
        let open = (db.health).note(rusqlite::Transaction::new_unchecked(&db.sql, behavior))?;
        Ok(Transaction {
            db,
            open,
            before: db.sql.total_changes(),
            _forget: Forget(&db.known),
        })
    }
}

/// A prepared statement whose answers the connection hears too.
pub(crate) struct Statement<'db> {
    stmt: CachedStatement<'db>,
    health: &'db Health,
}

impl Statement<'_> {
    pub(crate) fn execute(&mut self, params: impl Params) -> Result<usize> {
        self.health.note(self.stmt.execute(params))
    }

    pub(crate) fn exists(&mut self, params: impl Params) -> Result<bool> {
        self.health.note(self.stmt.exists(params))
    }

    pub(crate) fn query_row<T>(
        &mut self,
        params: impl Params,
        read: impl FnOnce(&Row<'_>) -> Result<T>,
    ) -> Result<T> {
        self.health.note(self.stmt.query_row(params, read))
    }

    pub(crate) fn query(&mut self, params: impl Params) -> Result<Rows<'_>> {
        Ok(Rows {
            rows: self.health.note(self.stmt.query(params))?,
            health: self.health,
        })
    }

    pub(crate) fn query_map<T, F: FnMut(&Row<'_>) -> Result<T>>(
        &mut self,
        params: impl Params,
        read: F,
    ) -> Result<Mapped<'_, F>> {
        let rows = self.query(params)?;
        Ok(Mapped { rows, read })
    }
}

/// Has a name because an `impl Iterator` would keep the parameters borrowed.
pub(crate) struct Mapped<'stmt, F> {
    rows: Rows<'stmt>,
    read: F,
}

impl<T, F: FnMut(&Row<'_>) -> Result<T>> Iterator for Mapped<'_, F> {
    type Item = Result<T>;

    fn next(&mut self) -> Option<Self::Item> {
        let row = self.rows.next().transpose()?;
        Some(row.and_then(&mut self.read))
    }
}

pub(crate) struct Rows<'stmt> {
    rows: rusqlite::Rows<'stmt>,
    health: &'stmt Health,
}

impl<'stmt> Rows<'stmt> {
    pub(crate) fn next(&mut self) -> Result<Option<&Row<'stmt>>> {
        self.health.note(self.rows.next())
    }
}

pub(crate) struct Transaction<'db> {
    db: &'db Connection,
    open: rusqlite::Transaction<'db>,
    before: u64,
    _forget: Forget<'db>,
}

/// Numbers that were given in a transaction are gone if it is rolled back, and
/// may then mean something else.
struct Forget<'db>(&'db Known);

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.0.clear();
    }
}

impl Transaction<'_> {
    /// Whether any row was written. SQLite does not count a new table.
    pub(crate) fn wrote(&self) -> bool {
        self.db.sql.total_changes() > self.before
    }

    pub(crate) fn commit(self) -> anyhow::Result<()> {
        let health = &self.db.health;
        anyhow::ensure!(!health.is_bad(), health.unreadable());
        Ok(health.note(self.open.commit())?)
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
        assert!(
            kept.stmt.get_status(StatementStatus::Run) > 1,
            "prepared again"
        );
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

    /// Not every reader passes its error on, so the connection remembers.
    #[test]
    fn nothing_is_committed_after_damage() {
        for damaged in [false, true] {
            let mut db = Connection::new(rusqlite::Connection::open_in_memory().unwrap());
            db.execute("CREATE TABLE t(n INTEGER PRIMARY KEY)", [])
                .unwrap();
            let tx = db.begin(TransactionBehavior::Immediate).unwrap();
            tx.execute("INSERT INTO t VALUES(1)", []).unwrap();
            let answer = if damaged {
                rusqlite::ffi::SQLITE_CORRUPT
            } else {
                rusqlite::ffi::SQLITE_FULL
            };
            let failed = Error::SqliteFailure(rusqlite::ffi::Error::new(answer), None);
            tx.query_row("SELECT n FROM t", [], |_| Err::<(), _>(failed))
                .ok();
            let saved = tx.commit();
            assert_eq!(saved.is_ok(), !damaged);
            assert!(saved.err().is_none_or(|e| crate::Unreadable::is_in(&e)));
            let rows = db.query_row("SELECT count(*) FROM t", [], |r| r.get(0));
            assert_eq!(rows, Ok(i64::from(!damaged)));
        }
    }
}
