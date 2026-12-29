//! Room and recounts share the same signed-content accounting. During a
//! recount only the part behind its cursor has a current running total.
use super::*;
use crate::schema::read_u64;

impl Read<'_> {
    fn waiting_from(&self, a: AudienceId, peer: DeviceId) -> Result<bool> {
        Ok(self
            .db
            .prepare("SELECT 1 FROM sync_wait WHERE a=? AND peer=? LIMIT 1")?
            .exists(params![a.as_bytes(), peer.as_bytes()])?)
    }

    pub fn charge(&self, a: AudienceId, signer: DeviceId) -> Result<Charge> {
        Ok(self
            .db
            .query_row(
                "SELECT n,bytes FROM sync_charges WHERE a=? AND signer=?",
                params![a.as_bytes(), signer.as_bytes()],
                |r| {
                    Ok(Charge {
                        records: read_u64(r, 0)?,
                        bytes: read_u64(r, 1)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    /// An entry is here that cannot be read yet, or not any more until a good
    /// copy comes.
    pub fn holds_unread(&self, a: AudienceId) -> Result<bool> {
        let mut stmt = self.db.prepare(
            "SELECT 1 FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?)
             AND status>1 AND status IN (?,?) LIMIT 1",
        )?;
        let (seal, key) = (Status::HeldSeal as u8, Status::Key as u8);
        Ok(stmt.exists(params![a.as_bytes(), seal, key])? || self.holds_damage(a)?)
    }

    /// A damaged original, independently of any wait for a key or a seal.
    pub fn holds_damage(&self, a: AudienceId) -> Result<bool> {
        Ok(self
            .db
            .prepare(
                "SELECT 1 FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?)
             AND damage IS NOT NULL LIMIT 1",
            )?
            .exists([a.as_bytes()])?)
    }

    pub fn waiting(
        &self,
        a: AudienceId,
        after: Option<(DeviceId, DeviceId)>,
    ) -> Result<Vec<Waiting>> {
        let cursor = after.map(|(s, p)| (*s.as_bytes(), *p.as_bytes()));
        let mut stmt = self.db.prepare(
            "SELECT signer,peer,observed,restart FROM sync_wait
             WHERE a=? AND (signer,peer)>(?,?) ORDER BY signer,peer LIMIT 1000",
        )?;
        Ok(stmt
            .query_map(
                params![
                    a.as_bytes(),
                    cursor.as_ref().map_or(&[][..], |v| &v.0),
                    cursor.as_ref().map_or(&[][..], |v| &v.1)
                ],
                |r| {
                    Ok(Waiting {
                        signer: DeviceId::from_bytes(r.get(0)?),
                        peer: DeviceId::from_bytes(r.get(1)?),
                        observed: r.get(2)?,
                        restart: r.get(3)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<_>>()?)
    }
}

impl Batch<'_, '_> {
    pub(super) fn permit(
        &mut self,
        a: AudienceId,
        signer: DeviceId,
        event: Option<EventId>,
        bytes: i64,
        origin: Option<Session>,
    ) -> Result<bool> {
        if bytes == 0 {
            return Ok(true);
        }
        let limits = self.state.config.limits;
        let total = self.read().charge(a, signer)?;
        let room = total.records < limits.records
            && total
                .bytes
                .checked_add(u64::try_from(bytes)?)
                .is_some_and(|n| n <= limits.bytes)
            && self
                .read()
                .job(JobKind::Recount, Some(a), Some(signer))?
                .is_none();
        if room {
            let held = if let Some(event) = event {
                self.tx.query_row(
                    "SELECT count(*) FROM (SELECT 1 FROM sync_records INDEXED BY sync_other_versions
                    WHERE a=(SELECT short FROM names WHERE id=?) AND signer=(SELECT short FROM names WHERE id=?) AND event=?
                    AND kind=0 AND (status>1 OR damage IS NOT NULL OR displaced IS NOT NULL) AND status=2 LIMIT ?)",
                    params![
                        a.as_bytes(),
                        signer.as_bytes(),
                        event.as_bytes(),
                        i64::try_from(limits.per_event)?
                    ],
                    |r| read_u64(r, 0),
                )?
            } else {
                return Ok(true);
            };
            if held < limits.per_event {
                return Ok(true);
            }
        }
        let peer = origin.context("local write has no room")?.peer;
        self.pending.channels_changed |= !self.read().waiting_from(a, peer)?;
        self.tx.execute(
            "INSERT INTO sync_wait(a,signer,peer,observed) VALUES(?,?,?,?)
            ON CONFLICT(a,signer,peer) DO UPDATE SET observed=excluded.observed",
            params![
                a.as_bytes(),
                signer.as_bytes(),
                peer.as_bytes(),
                self.advance()?
            ],
        )?;
        Ok(false)
    }

    pub(super) fn room(&mut self, a: AudienceId, signer: DeviceId) -> Result<()> {
        let mut generation = None;
        self.waiters(
            a,
            signer,
            None,
            "SELECT peer FROM sync_wait WHERE a=? AND signer=? AND peer>? ORDER BY peer LIMIT 1000",
            |peer| {
                let n = match generation {
                    Some(n) => n,
                    None => {
                        let n = self.advance()?;
                        generation = Some(n);
                        n
                    }
                };
                self.tx.execute(
                    "UPDATE sync_wait SET restart=? WHERE a=? AND signer=? AND peer=?",
                    params![n, a.as_bytes(), signer.as_bytes(), peer],
                )?;
                Ok(())
            },
        )?;
        if generation.is_some() {
            self.effects.restart.insert(a);
        }
        Ok(())
    }

    pub(super) fn clear_wait(
        &mut self,
        a: AudienceId,
        peer: DeviceId,
        through: i64,
        clean: bool,
    ) -> Result<()> {
        // A walk can finish after more room was announced. Filter those
        // waits before taking the write lock, even if none can be cleared.
        let (select, sql) = if clean {
            (
                "SELECT signer FROM sync_wait WHERE a=? AND peer=? AND signer>?
                 AND observed<=?4 AND (restart IS NULL OR restart<=?4) ORDER BY signer LIMIT 1000",
                "DELETE FROM sync_wait WHERE a=?1 AND signer=?2 AND peer=?3 AND observed<=?4 AND (restart IS NULL OR restart<=?4)",
            )
        } else {
            (
                "SELECT signer FROM sync_wait WHERE a=? AND peer=? AND signer>?
                 AND restart<=?4 ORDER BY signer LIMIT 1000",
                "UPDATE sync_wait SET restart=NULL WHERE a=?1 AND signer=?2 AND peer=?3 AND restart<=?4",
            )
        };
        let mut change = self.tx.prepare(sql)?;
        let mut removed = false;
        self.waiters(a, peer, Some(through), select, |signer| {
            removed |= change.execute(params![a.as_bytes(), signer, peer.as_bytes(), through])? > 0;
            Ok(())
        })?;
        if clean && removed {
            self.pending.channels_changed |= !self.read().waiting_from(a, peer)?;
        }
        Ok(())
    }

    fn waiters(
        &self,
        a: AudienceId,
        device: DeviceId,
        through: Option<i64>,
        sql: &'static str,
        mut change: impl FnMut(&[u8; 32]) -> Result<()>,
    ) -> Result<()> {
        let mut stmt = self.tx.prepare(sql)?;
        let mut after = Vec::new();
        loop {
            let id = |r: &rusqlite::Row<'_>| r.get::<_, [u8; 32]>(0);
            let rows = if let Some(n) = through {
                stmt.query_map(params![a.as_bytes(), device.as_bytes(), after, n], id)?
            } else {
                stmt.query_map(params![a.as_bytes(), device.as_bytes(), after], id)?
            }
            .collect::<rusqlite::Result<Vec<_>>>()?;
            let Some(last) = rows.last() else {
                return Ok(());
            };
            for row in &rows {
                change(row)?;
            }
            after = last.to_vec();
        }
    }

    pub(super) fn adjust(
        &mut self,
        a: AudienceId,
        signer: DeviceId,
        n: i64,
        old: i64,
        new: i64,
    ) -> Result<()> {
        if old == new {
            return Ok(());
        }
        let recount = self.read().job(JobKind::Recount, Some(a), Some(signer))?;
        let partial = if let Some(job) = recount {
            if n > job.position.after()? {
                return Ok(());
            }
            Some(job.partial)
        } else {
            None
        };
        let mut total = match partial {
            Some(t) => t,
            None => self.read().charge(a, signer)?,
        };
        total.records = total
            .records
            .checked_sub(u64::from(old > 0))
            .and_then(|n| n.checked_add(u64::from(new > 0)))
            .context("charge count")?;
        total.bytes = total
            .bytes
            .checked_sub(u64::try_from(old)?)
            .and_then(|n| n.checked_add_signed(new))
            .context("charge bytes")?;
        if partial.is_some() {
            self.tx.execute(
                "UPDATE sync_jobs SET n=?,bytes=? WHERE kind=2 AND a=? AND signer=?",
                params![
                    i64::try_from(total.records)?,
                    i64::try_from(total.bytes)?,
                    a.as_bytes(),
                    signer.as_bytes()
                ],
            )?;
        } else {
            self.save_charge(a, signer, total)?;
            if new < old {
                self.room(a, signer)?;
            }
        }
        Ok(())
    }

    pub(super) fn save_charge(&self, a: AudienceId, signer: DeviceId, total: Charge) -> Result<()> {
        self.tx.execute(
            "INSERT INTO sync_charges(a,signer,n,bytes) VALUES(?,?,?,?)
            ON CONFLICT(a,signer) DO UPDATE SET n=excluded.n,bytes=excluded.bytes",
            params![
                a.as_bytes(),
                signer.as_bytes(),
                i64::try_from(total.records)?,
                i64::try_from(total.bytes)?
            ],
        )?;
        Ok(())
    }
}
