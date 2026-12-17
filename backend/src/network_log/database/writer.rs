//! One independent witness for selection and atomic batches.
//! No signing or DM effects.

use super::*;
use lalia_core::roster::MAX_SET_IDS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Boundary {
    Reserved,
    Written,
    Synced,
    Renamed,
    Durable,
    Applied,
    Committed,
}

struct Commitment(blake3::Hasher);

impl Commitment {
    fn new(selection: Id) -> Self {
        let mut hash = blake3::Hasher::new_derive_key("lalia profile database selection");
        hash.update(&selection);
        Self(hash)
    }

    fn control(&mut self, id: &Id, proof: &[u8]) {
        self.0.update(id);
        self.0.update(blake3::hash(proof).as_bytes());
    }

    fn finish(mut self, head: Option<input::Head>, db: &Connection) -> io::Result<Id> {
        if let Some(head) = head {
            self.0.update(&head.source);
            self.0.update(&head.next.to_be_bytes());
            self.0.update(&head.digest);
        }
        note::commit(db, &mut self.0)?;
        Ok(*self.0.finalize().as_bytes())
    }
}

pub(super) fn controls(
    db: &Connection,
    mut visit: impl FnMut(&Id, &[u8]) -> io::Result<()>,
) -> io::Result<usize> {
    let mut statement = db
        .prepare("SELECT id,proof FROM controls ORDER BY id")
        .map_err(sql)?;
    let mut rows = statement.query([]).map_err(sql)?;
    let mut count = 0;
    while let Some(row) = rows.next().map_err(sql)? {
        count += 1;
        if count > MAX_SET_IDS {
            return Err(invalid());
        }
        visit(
            &row.get(0).map_err(sql)?,
            row.get_ref(1)
                .map_err(sql)?
                .as_blob()
                .map_err(|_| invalid())?,
        )?;
    }
    Ok(count)
}

pub(super) fn commitment(db: &Connection) -> io::Result<Id> {
    let (selection, expected): (Id, Option<Id>) = db
        .query_row(
            "SELECT selection,expected FROM head WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(sql)?;
    let mut hash = Commitment::new(selection);
    let count = controls(db, |id, proof| {
        hash.control(id, proof);
        Ok(())
    })?;
    let head = input::Head::read(db)?;
    let actual = hash.finish(head, db)?;
    if expected != (count != 0 || head.is_some()).then_some(actual) {
        return Err(invalid());
    }
    Ok(actual)
}

impl Custody {
    pub(super) fn checkpoint(&self) -> io::Result<Id> {
        let mut bytes = Zeroizing::new(self.sealed.clone());
        let plain = self
            .witness
            .open(Aad::from(self.binding.clone()), &mut bytes)?;
        match plain.split_first_chunk::<32>() {
            Some((id, [])) => Ok(*id),
            // Earlier trials tagged the last live checkpoint on close.
            // It has no effect on verification or replay.
            Some((id, [1])) if self.selector.is_some() => Ok(*id),
            _ => Err(invalid()),
        }
    }

    pub(super) fn check(&self, expected: Id) -> io::Result<bool> {
        let sidecars = self.check_files()?;
        if blake3::hash(&read_seal(&self.lock.dir.join(ENVELOPE))?) != self.envelope
            || read_seal(&self.lock.dir.join(WITNESS))? != self.sealed
            || self.checkpoint()? != expected
        {
            return Err(invalid());
        }
        Ok(sidecars)
    }

    pub(super) fn replace(
        &mut self,
        expected: Id,
        next: Id,
        boundary: &mut impl FnMut(Boundary) -> io::Result<()>,
    ) -> io::Result<()> {
        let sealed = self.witness.seal(Aad::from(self.binding.clone()), &next)?;
        let mut file = closure::pending(&self.lock)?;
        file.write_all(&sealed)?;
        boundary(Boundary::Written)?;
        file.as_file().sync_all()?;
        boundary(Boundary::Synced)?;
        // Never recreate a missing anchor or replace a different selection.
        self.check(expected)?;
        file.persist(self.lock.dir.join(WITNESS))?;
        boundary(Boundary::Renamed)?;
        // Until the rename is durable, keep the old bytes. An interruption
        // leaves the handle unable to pass check() until a fresh reopen.
        self.lock.lock.sync_all()?;
        self.sealed = sealed;
        boundary(Boundary::Durable)
    }
}

impl Candidate {
    pub(super) fn selection(&self) -> io::Result<Id> {
        self.selected
            .ok_or_else(|| io::Error::other("reopen profile database before continuing"))
    }

    pub(super) fn ready(&self) -> io::Result<Id> {
        let current = self.selection()?;
        self.custody.check(current)?;
        if verify(&self.db, &self.custody.binding)? != current {
            return Err(invalid());
        }
        Ok(current)
    }

    pub(super) fn compare_proofs(&self, roster: &Roster) -> io::Result<usize> {
        if roster.pin().genesis != self.genesis {
            return Err(invalid());
        }
        controls(&self.db, |id, proof| {
            if roster.control(id).as_deref() != Some(proof) {
                return Err(invalid());
            }
            Ok(())
        })
    }

    fn compare(&self, roster: &Roster) -> io::Result<usize> {
        if roster.requires_update() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.compare_proofs(roster)
    }

    /// Match every original proof in both directions against an independently
    /// verified roster. A commitment is a rollback fence, not authority.
    pub fn verify_controls(&self, roster: &Roster) -> io::Result<()> {
        self.ready()?;
        if self.compare(roster)? != roster.controls().len() {
            return Err(invalid());
        }
        Ok(())
    }

    /// Stage a complete verified roster in the migration candidate. Never
    /// split a union across commits or silently discard a concurrent branch.
    pub fn stage_controls(&mut self, roster: &Roster) -> io::Result<()> {
        self.stage_roster(roster, |_| Ok(()))
    }

    pub(super) fn stage_roster(
        &mut self,
        roster: &Roster,
        boundary: impl FnMut(Boundary) -> io::Result<()>,
    ) -> io::Result<()> {
        let old = self.ready()?;
        if self.compare(roster)? == roster.controls().len() {
            return Ok(());
        }
        if input::Head::read(&self.db)?.is_some() {
            return Err(invalid());
        }
        self.extend_controls(old, roster, None, boundary)
    }

    pub(super) fn extend_controls(
        &mut self,
        old: Id,
        roster: &Roster,
        head: Option<input::Head>,
        boundary: impl FnMut(Boundary) -> io::Result<()>,
    ) -> io::Result<()> {
        self.commit(old, roster, head, boundary, |tx| {
            let mut insert = tx
                .prepare("INSERT INTO controls(id,proof) VALUES(?,?) ON CONFLICT(id) DO NOTHING")
                .map_err(sql)?;
            for id in roster.controls() {
                insert
                    .execute((id, roster.control(id).ok_or_else(invalid)?))
                    .map_err(sql)?;
            }
            Ok(())
        })
    }

    pub(super) fn commit(
        &mut self,
        old: Id,
        roster: &Roster,
        head: Option<input::Head>,
        boundary: impl FnMut(Boundary) -> io::Result<()>,
        apply: impl FnOnce(&Connection) -> io::Result<()>,
    ) -> io::Result<()> {
        self.write(old, roster, boundary, |tx| {
            apply(tx)?;
            Ok(head)
        })
    }

    pub(super) fn write(
        &mut self,
        old: Id,
        roster: &Roster,
        mut boundary: impl FnMut(Boundary) -> io::Result<()>,
        apply: impl FnOnce(&Connection) -> io::Result<Option<input::Head>>,
    ) -> io::Result<()> {
        let dir = &self.custody.lock.dir;
        if connection::wal_len(dir)? >= 16 << 20 {
            connection::checkpoint(dir, &self.db)?;
        }
        let mut selection = [0; 32];
        random(&mut selection)?;
        let mut hash = Commitment::new(selection);
        // Roster puts genesis first. The SQL primary key sorts all IDs.
        let mut ids = roster.controls().to_vec();
        ids.sort_unstable();
        for id in &ids {
            hash.control(id, &roster.control(id).ok_or_else(invalid)?);
        }
        // A busy writer must leave both the settled witness and this handle
        // usable. Recheck the planned base under the SQLite write lock.
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        if verify(&tx, &self.custody.binding)? != old {
            return Err(invalid());
        }
        // After this point every error requires a fresh, independent reopen.
        self.selected = None;
        self.custody.check(old)?;
        boundary(Boundary::Reserved)?;
        let new = hash.finish(apply(&tx)?, &tx)?;
        tx.execute(
            "UPDATE head SET selection=?,previous=?,expected=? WHERE singleton=1",
            (selection, old, new),
        )
        .map_err(sql)?;
        if commitment(&tx)? != new {
            return Err(invalid());
        }
        boundary(Boundary::Applied)?;
        tx.commit().map_err(sql)?;
        boundary(Boundary::Committed)?;
        self.custody.replace(old, new, &mut boundary)?;
        self.selected = Some(new);
        Ok(())
    }
}
