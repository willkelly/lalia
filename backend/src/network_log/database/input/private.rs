//! Authenticated locators, not private policy. The peer must separately
//! reduce every operation, including complete block imports and ACKs.
use super::*;
use crate::network_seal::direct;

mod blocks;
mod courier;
mod dispatch;
mod transcript;
pub use blocks::{AccountBlocks, BlockHistory, Restrictions};
pub use courier::Preferences as CourierPreferences;
pub use dispatch::DispatchFact;
pub use transcript::{DirectHistory, DirectRow};

fn integer(n: usize) -> io::Result<i64> {
    i64::try_from(n).map_err(|_| invalid())
}

fn compare<T: PartialEq>(
    db: &Connection,
    query: &str,
    read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    expected: impl IntoIterator<Item = T>,
) -> io::Result<()> {
    let mut statement = db.prepare(query).map_err(sql)?;
    let mut actual = statement.query_map([], read).map_err(sql)?;
    for expected in expected {
        if actual.next().transpose().map_err(sql)? != Some(expected) {
            return Err(invalid());
        }
    }
    if actual.next().transpose().map_err(sql)?.is_some() {
        return Err(invalid());
    }
    Ok(())
}

struct Chain {
    genesis: Id,
    frames: Archive,
    tip: Id,
}

impl Candidate {
    fn private_chain(&self, source: &Source, key: &SigningKey) -> io::Result<Chain> {
        let [_, _, _, signing] = self.member;
        if key.verifying_key().to_bytes() != signing {
            return Err(invalid());
        }
        let sealed = source.private.as_ref().ok_or_else(invalid)?;
        let saved = Archive::direct_head(key).open_direct(self.genesis, sealed)?;
        Ok(Chain {
            genesis: self.genesis,
            frames: Archive::direct(key),
            // Never settle pending first frames, imports or an append lag.
            tip: saved.as_slice().try_into().map_err(|_| invalid())?,
        })
    }

    /// Supply every type-12 packet in order from the locked peer's History.
    /// This custody check can run before the frame index exists.
    pub fn verify_private_floor<'a>(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        key: &SigningKey,
        originals: impl IntoIterator<Item = &'a [u8]>,
    ) -> io::Result<()> {
        let source = Source::read(log)?;
        let chain = self.private_chain(&source, key)?;
        self.with_audited_general(log, roster, archive, &source, |s| {
            chain.authenticate(s.db, originals, |_, _, _| Ok(()))
        })
    }

    /// Publish the complete locator set, never part of a private import.
    pub fn stage_private_frames<'a>(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        key: &SigningKey,
        originals: impl IntoIterator<Item = &'a [u8]>,
    ) -> io::Result<()> {
        self.copy_private(log, roster, archive, key, originals, |_| Ok(()))
    }

    pub(in crate::network_log::database) fn copy_private<'a>(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        key: &SigningKey,
        originals: impl IntoIterator<Item = &'a [u8]>,
        boundary: impl FnMut(Boundary) -> io::Result<()>,
    ) -> io::Result<()> {
        let old = self.ready()?;
        let source = Source::read(log)?;
        let chain = self.private_chain(&source, key)?;
        let (head, local) =
            self.with_audited_general(log, roster, archive, &source, |s| Ok((s.head, s.local)))?;
        self.commit(old, roster, Some(head), boundary, |tx| {
            // Derive from the locked journal, independently of the SQL
            // selector used to authenticate and compare the result.
            transcript::clear(tx)?;
            blocks::clear(tx)?;
            courier::clear(tx)?;
            tx.execute_batch("DELETE FROM private_frame; DELETE FROM private_head;")
                .map_err(sql)?;
            let mut insert = tx
                .prepare("INSERT INTO private_frame VALUES(?,?)")
                .map_err(sql)?;
            let mut tip = [0; 32];
            let count = log.import_prefix(local, roster.controls(), |n, frame| {
                if let Frame::Packet([direct::PRIVATE, ciphertext @ ..]) = frame {
                    insert.execute((ordinal(n)?, tip)).map_err(sql)?;
                    tip = direct::next(tip, ciphertext);
                }
                Ok(())
            })?;
            if ordinal(count)? != head.next || tip != chain.tip {
                return Err(invalid());
            }
            tx.execute("INSERT INTO private_head(singleton,tip) VALUES(1,?)", [tip])
                .map_err(sql)?;
            chain.compare(tx, originals, |_, _| Ok(()))?;
            source.recheck(log)
        })?;
        source.recheck(log)
    }

    /// Compare in the current audited snapshot. Return no plaintext.
    pub fn audit_private_frames<'a>(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        key: &SigningKey,
        originals: impl IntoIterator<Item = &'a [u8]>,
    ) -> io::Result<()> {
        let source = Source::read(log)?;
        let chain = self.private_chain(&source, key)?;
        self.with_audited_general(log, roster, archive, &source, |s| {
            chain.compare(s.db, originals, |_, _| Ok(()))
        })
    }
}

impl Chain {
    fn authenticate<'a>(
        &self,
        db: &Connection,
        originals: impl IntoIterator<Item = &'a [u8]>,
        mut visit: impl FnMut(i64, Id, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut originals = originals.into_iter();
        let mut tip = [0; 32];
        let mut packets = db.prepare(
            "SELECT ordinal,wire FROM input WHERE control=0 AND substr(wire,1,1)=? ORDER BY ordinal"
        ).map_err(sql)?;
        let mut rows = packets.query([[direct::PRIVATE]]).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            let wire = row
                .get_ref(1)
                .map_err(sql)?
                .as_blob()
                .map_err(|_| invalid())?;
            if originals.next() != Some(wire) {
                return Err(invalid());
            }
            let ciphertext = wire.strip_prefix(&[direct::PRIVATE]).ok_or_else(invalid)?;
            let clear = self
                .frames
                .open_local_frame(self.genesis, tip, ciphertext)?;
            visit(row.get(0).map_err(sql)?, tip, &clear)?;
            tip = direct::next(tip, ciphertext);
        }
        if originals.next().is_some() || self.tip != tip {
            return Err(invalid());
        }
        Ok(())
    }

    fn compare<'a>(
        &self,
        db: &Connection,
        originals: impl IntoIterator<Item = &'a [u8]>,
        mut visit: impl FnMut(i64, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        integrity(db, "private_head")?;
        integrity(db, "private_frame")?;
        let stored: Option<Id> = db
            .query_row("SELECT tip FROM private_head WHERE singleton=1", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(sql)?;
        if stored != Some(self.tip) {
            return Err(invalid());
        }
        let mut read = db
            .prepare("SELECT ordinal,previous FROM private_frame ORDER BY ordinal")
            .map_err(sql)?;
        let mut rows = read.query([]).map_err(sql)?;
        self.authenticate(db, originals, |ordinal, previous, clear| {
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            if row.get::<_, i64>(0).map_err(sql)? != ordinal
                || row.get::<_, Id>(1).map_err(sql)? != previous
            {
                return Err(invalid());
            }
            visit(ordinal, clear)
        })?;
        if rows.next().map_err(sql)?.is_some() {
            return Err(invalid());
        }
        Ok(())
    }
}
