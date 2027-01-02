//! Credit belongs to an exact local id, even after a change of winner.
use super::*;
use crate::original::{self, Kept};
use crate::schema::read_u64;
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::trust::SyncScope;
use lalia_proto::wire::encode;

impl Read<'_> {
    pub fn unconfirmed(&self, a: AudienceId) -> Result<u64> {
        Ok(self
            .db
            .query_row(
                "SELECT unconfirmed FROM sync_audiences WHERE a=?",
                [a.as_bytes()],
                |r| read_u64(r, 0),
            )
            .optional()?
            .unwrap_or(0))
    }

    /// No entry ever came here, not even one that cannot be read.
    pub fn untouched(&self, a: AudienceId) -> Result<bool> {
        const { assert!(Kind::Entry as i64 == 0) }
        Ok(!self
            .db
            .prepare(
                "SELECT 1 FROM sync_records
                 WHERE a=(SELECT short FROM names WHERE id=?) AND kind=0 LIMIT 1",
            )?
            .exists([a.as_bytes()])?)
    }

    /// Private chats whose description was damaged here. They are not in the
    /// list of chats until a peer sends it again.
    pub fn damaged_chats(&self) -> Result<u64> {
        Ok(self.db.query_row(
            "SELECT count(*) FROM sync_bodies WHERE body IS NULL",
            [],
            |r| read_u64(r, 0),
        )?)
    }

    pub fn receipt(&self, a: AudienceId, request: &Leave) -> Result<Option<Receipt>> {
        let row = self.db.query_row("SELECT fingerprint,id,unconfirmed FROM sync_leave WHERE a=? AND operation=? AND action_id=?",
            params![a.as_bytes(),request.operation,request.action_id],|r| Ok((
                r.get::<_,[u8;32]>(0)?,Receipt{id:EntryHash::from_bytes(r.get(1)?),unconfirmed:read_u64(r,2)?}
            ))).optional()?;
        match row {
            Some((fp, _)) if fp != request.fingerprint => Err(CommitError::Conflict.into()),
            Some((_, receipt)) => Ok(Some(receipt)),
            None => Ok(None),
        }
    }
}

impl Batch<'_, '_> {
    pub(super) fn reader(&self, session: Session) -> bool {
        let trust = &self.state.trust;
        trust.session(session.peer, session.audience) == SyncScope::Full
            && trust.rights(session.peer, session.audience).reads
    }

    pub(super) fn complete(
        &mut self,
        session: Session,
        clean: Option<i64>,
        cut: Option<i64>,
    ) -> Result<()> {
        let a = session.audience;
        ensure!(
            session.counter > 0 && self.state.trust.session(session.peer, a) == SyncScope::Full,
            "not a Full pair"
        );
        if let Some(through) = clean {
            ensure!(
                (0..=self.read().generation()?).contains(&through),
                "invalid observation generation"
            );
            self.clear_wait(a, session.peer, through, true)?;
            self.compared(a)?;
        }
        let Some(cut) = cut.filter(|_| self.reader(session)) else {
            return Ok(());
        };
        let trust = &self.state.trust;
        ensure!(
            (0..=self.read().high_water(a)?).contains(&cut),
            "invalid proof cut"
        );
        let proof = Proof {
            session,
            cut,
            version: trust.roster().version(),
            body_hash: trust.roster().body_hash().context("missing roster head")?,
        };
        if let Some(job) = self.read().job(JobKind::Proof, Some(a), None)? {
            if job.next.or(job.proof).context("missing active proof")?.cut < cut {
                self.tx.execute(
                    "UPDATE sync_jobs SET next_proof=? WHERE generation=?",
                    params![encode(&proof)?, job.position.generation],
                )?;
            }
        } else if self
            .tx
            .prepare(
                "SELECT 1 FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?)
                 AND own=1 AND delivered=0 AND seq<=? LIMIT 1",
            )?
            .exists(params![a.as_bytes(), cut])?
        {
            // Later inclusions, even repairs, get a sequence above this cut.
            self.begin_proof(proof)?;
        }
        Ok(())
    }

    pub(super) fn begin_proof(&mut self, proof: Proof) -> Result<()> {
        let generation = self.queue(JobKind::Proof, Some(proof.session.audience), None)?;
        self.tx.execute(
            "UPDATE sync_jobs SET proof=? WHERE generation=?",
            params![encode(&proof)?, generation],
        )?;
        Ok(())
    }

    pub(super) fn credit(&self, a: AudienceId, id: EntryHash, changes: &mut Changes) -> Result<()> {
        let Some(n) = records::find(self.tx, a, id)? else {
            return Ok(());
        };
        if self.tx.execute(
            "UPDATE sync_records SET delivered=1 WHERE record_no=? AND own=1 AND delivered=0",
            [n],
        )? == 0
        {
            return Ok(());
        }
        self.take_apart(n)?;
        ensure!(
            self.tx.execute(
                "UPDATE sync_audiences SET unconfirmed=unconfirmed-1 WHERE a=? AND unconfirmed>0",
                [a.as_bytes()]
            )? == 1,
            "unconfirmed count underflow"
        );
        // An earlier proof may lower the live count after access closes.
        // This alone never invalidates a verified timeline page.
        if !a.is_personal_id() {
            changes.channels_changed();
        }
        if self.visible(a, id)? {
            changes.capture(self.tx, a)?;
            changes.removed_row(a);
        }
        Ok(())
    }

    /// Its content is needed only once from now on. What cannot be opened or
    /// made again stays whole: the credit has to go on.
    fn take_apart(&self, n: i64) -> Result<()> {
        let row = Record::read(self.tx, n)?.context("missing credited record")?;
        let Ok(envelope) = SignedEnvelope::from_bytes(&row.raw) else {
            return Ok(());
        };
        // A read has yet to find out that these bytes are damaged.
        if row.damage.is_some()
            || row.unavailable
            || row.status != Status::Admitted
            || entry_envelope_hash(&envelope) != row.id
        {
            return Ok(());
        }
        let Ok(payload) = original::open(self.tx, &row.raw) else {
            return Ok(());
        };
        self.keep(n, &Kept::parts(self.tx, &envelope, &payload)?)
    }

    pub(super) fn keep(&self, n: i64, kept: &Kept<'_>) -> Result<()> {
        self.tx.execute(
            "UPDATE sync_records SET proof=?,body=?,raw=? WHERE record_no=?",
            params![kept.proof, kept.body, kept.raw, n],
        )?;
        Ok(())
    }

    /// Whether a message on the screen stands for this very record.
    pub(super) fn visible(&self, a: AudienceId, id: EntryHash) -> Result<bool> {
        let Some(row) = self.read().saved_record(a, id)? else {
            return Ok(false);
        };
        let Some(event) = row.event else {
            return Ok(false);
        };
        Ok(match records::winner(self.tx, a, row.signer, event)? {
            Some(n) => {
                n == row.n && crate::effective::stands_for_item(self.tx, a, row.signer, event)?
            }
            // Only a page has no entry of its own. Its messages have.
            None => row.status == Status::Admitted,
        })
    }
}
