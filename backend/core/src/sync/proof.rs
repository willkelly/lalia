//! Credit belongs to an exact local id, even after a change of winner.
use super::*;
use crate::schema::read_u64;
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
        } else {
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

    pub(super) fn credit(
        &self,
        a: AudienceId,
        id: EntryHash,
        clock_ok: bool,
        changes: &mut Changes,
    ) -> Result<()> {
        if self.tx.execute(
            "UPDATE sync_records SET delivered=1 WHERE a=? AND id=? AND own=1 AND delivered=0",
            params![a.as_bytes(), id.as_bytes()],
        )? == 0
        {
            return Ok(());
        }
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
        if clock_ok && self.visible(a, id)? {
            changes.capture(self.tx, a)?;
            changes.removed_row(a);
        }
        Ok(())
    }

    pub(super) fn visible(&self, a: AudienceId, id: EntryHash) -> Result<bool> {
        Ok(self
            .tx
            .prepare(
                "SELECT 1 FROM sync_records r
            JOIN sync_winners w ON w.a=r.a AND w.signer=r.signer AND w.event=r.event AND w.id=r.id
            JOIN items i ON i.chat=w.a AND i.primary_device=w.signer AND i.primary_event=w.event
            WHERE r.a=? AND r.id=? AND i.is_damage=0 LIMIT 1",
            )?
            .exists(params![a.as_bytes(), id.as_bytes()])?)
    }
}
