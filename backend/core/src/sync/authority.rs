//! Stage with 3b, persist the winning slots, publish only after SQLite commits.
use super::jobs::Cause;
use super::*;
use crate::meta;
use lalia_proto::ids::MemberId;
use lalia_proto::seal::{entry_envelope_hash, signed_content_len};
use lalia_proto::sender_keys::SymmetricKey;
use lalia_proto::trust::{Change, Control, DmBody, Event, SyncScope};

impl State {
    fn begin_inspection(tx: &Transaction<'_>) -> Result<()> {
        if tx.execute("DELETE FROM meta WHERE k='inspect_erases'", [])? != 0 {
            // Also runs on the first open after conversion from unnumbered
            // stores. Ordinary winners already have idx_entries_event.
            // Inspection distinguishes a lost contest from an expanded page,
            // even when every child has subsequently lost its own contest.
            tx.execute(
                "UPDATE sync_records AS r SET displaced=2 WHERE r.kind=0 AND r.status=1
                AND NOT EXISTS (SELECT 1 FROM entries e INDEXED BY idx_entries_event
                  WHERE e.chat=r.a AND e.device=r.signer AND substr(e.event,4,5)=substr(r.event,4,5)
                  AND e.event=r.event AND e.mark=0 AND e.record=r.record_no AND ifnull(e.number,0)=0)",
                [],
            )?;
            tx.execute(
                "INSERT INTO sync_jobs(kind,a,signer,generation,cursor) VALUES(?,X'',X'',?,X'')",
                params![JobKind::InspectErases as u8, meta::GENERATION.advance(tx)?],
            )?;
        }
        Ok(())
    }

    pub(crate) fn saved_roster(tx: &Transaction<'_>, config: Config) -> Result<Trust> {
        let mut trust = Trust::new(config.network, config.service, config.local);
        if let Some(raw) = meta::read::<Vec<u8>>(tx, "latest_roster_env")? {
            SignedEnvelope::from_bytes(&raw)
                .map_err(anyhow::Error::from)
                .and_then(|roster| {
                    trust::step_mut(&mut trust, Event::Roster(roster)).map_err(invalid)
                })
                .map_err(|error| tx.health.distrust(error))?;
        }
        Ok(trust)
    }

    pub(crate) fn init(&mut self, tx: &Transaction<'_>) -> Result<()> {
        tx.raw().execute_batch(include_str!("schema.sql"))?;
        Self::begin_inspection(tx)?;
        let book = crate::store::key_book(tx)?;
        self.keys = KeyBase::of(&book);
        tx.keys.unlock(self.config.network, &book);
        check_keys(tx, &book).map_err(|error| tx.health.distrust(error))?;
        self.policy = Arc::new(share::Policy::from(book));
        meta::save(tx, "store_mode", &mode(self.config))?;
        let mut trust = Self::saved_roster(tx, self.config)?;
        meta::forget_hellos(tx, trust.roster(), self.config.local)?;
        let mut startup = Vec::new();
        let mut after = Vec::new();
        loop {
            let next = tx
                .query_row(
                    "SELECT a,body FROM sync_bodies WHERE a>? ORDER BY a LIMIT 1",
                    [&after],
                    |r| {
                        Ok((
                            AudienceId::from_bytes(r.get(0)?),
                            r.get::<_, Option<Vec<u8>>>(1)?,
                        ))
                    },
                )
                .optional()?;
            let Some((a, raw)) = next else {
                break;
            };
            after = a.as_bytes().to_vec();
            let Some(raw) = raw else {
                continue;
            };
            let Some(body) = DmBody::from_bytes(&raw).ok().filter(|body| body.id() == a) else {
                startup.push(Damaged {
                    audience: a,
                    target: Target::Body,
                    raw_hash: *blake3::hash(&raw).as_bytes(),
                });
                continue;
            };
            restore(tx, &mut trust, a, body, |report| {
                startup.push(report);
                Ok(())
            })
            .map_err(|error| tx.health.distrust(error))?;
        }
        if startup.is_empty() {
            self.trust = Arc::new(trust);
            return self.first_channels(tx, false);
        }
        // No damaged original enters the restored snapshot. Remove it under
        // the usual guards, then derive jobs as on reacquiring a dormant DM.
        let mut pending = Pending::default();
        let mut effects = Effects::default();
        // Without features on both sides of the comparison: this runs before
        // anyone reads a summary.
        let mut changes = Changes::new(
            crate::CURRENT_VIEW_VERSION,
            &crate::FeatureRegistry::default(),
        );
        let mut batch = Batch {
            tx,
            state: self.clone(),
            pending: &mut pending,
            effects: &mut effects,
        };
        for report in startup {
            batch.damage(report, &mut changes)?;
        }
        batch.state.trust = Arc::new(trust);
        for a in batch.effects.damaged.clone() {
            batch.authority_jobs(a, &self.trust, Cause::StartupDamage)?;
            if !batch.state.trust.rights(self.config.local, a).reads {
                tx.execute("DELETE FROM chat_access WHERE chat=?", [a.as_bytes()])?;
                crate::refold::abandon(tx, a)?;
            }
            if batch.state.trust.body(a).is_none() {
                tx.execute("DELETE FROM listed_chats WHERE chat=?", [a.as_bytes()])?;
            }
        }
        batch.finish_sharing(self, None)?;
        *self = batch.state;
        self.first_channels(tx, false)
    }
}

/// Without its key a saved record can be neither read nor passed on. No commit
/// can write any of what is refused here.
fn check_keys(db: &Connection, book: &lalia_proto::sender_keys::PersistedKeyBook) -> Result<()> {
    let (mut held, mut sending) = (BTreeSet::new(), BTreeSet::new());
    for key in &book.keys {
        ensure!(
            SymmetricKey::from_bytes(*key.key_bytes).key_id() == key.key_id,
            "a saved key is damaged"
        );
        ensure!(
            held.insert((key.audience_id, key.sender_device, key.key_id)),
            "the key book has a key twice"
        );
        ensure!(
            !key.is_outbound || sending.insert(key.audience_id),
            "two saved keys of a chat send"
        );
    }
    let mut stmt = db.prepare("SELECT a,sender,key_id FROM sync_installed")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let key = (
            AudienceId::from_bytes(r.get(0)?),
            DeviceId::from_bytes(r.get(1)?),
            lalia_proto::ids::KeyId::from_bytes(r.get(2)?),
        );
        ensure!(held.contains(&key), "key book lost a key");
    }
    Ok(())
}

// Read one slot at a time: no SQL statement depends on the size of a
// register history. A mark keeps its signed person's identity indefinitely.
fn restore(
    db: &Connection,
    trust: &mut Trust,
    a: AudienceId,
    body: DmBody,
    mut report: impl FnMut(Damaged) -> Result<()>,
) -> Result<()> {
    let mut controls = Vec::new();
    let mut marks = Vec::new();
    for left in [false, true] {
        let mut signer_cursor = Vec::new();
        let mut person_cursor = Vec::new();
        let sql = if left {
            "SELECT signer,person,id FROM sync_lefts WHERE a=?1 AND (signer,person)>(?2,?3) ORDER BY signer,person LIMIT 1"
        } else {
            "SELECT signer,NULL,id FROM sync_attestations WHERE a=?1 AND signer>?2 AND ?3 IS NOT NULL ORDER BY signer LIMIT 1"
        };
        let mut stmt = db.prepare(sql)?;
        loop {
            let slot = stmt
                .query_row(params![a.as_bytes(), signer_cursor, person_cursor], |r| {
                    Ok((
                        DeviceId::from_bytes(r.get(0)?),
                        r.get::<_, Option<_>>(1)?.map(MemberId::from_bytes),
                        r.get::<_, Option<_>>(2)?.map(EntryHash::from_bytes),
                    ))
                })
                .optional()?;
            let Some((signer, person, id)) = slot else {
                break;
            };
            signer_cursor = signer.as_bytes().to_vec();
            if let Some(p) = person {
                person_cursor = p.as_bytes().to_vec();
            }
            let Some(id) = id else {
                marks.push((signer, person.context("missing attestation id")?));
                continue;
            };
            let row = Record::load(db, a, id)?.context("missing membership record")?;
            ensure!(
                row.signer == signer
                    && row.kind == if left { Kind::Left } else { Kind::Attestation },
                "damaged register key"
            );
            match row.checked(trust, a, id, Some(&body)) {
                Ok((env, records::Facts::Control(c))) => {
                    let signed = match c.body() {
                        Control::Attestation => None,
                        Control::Left(l) => Some(l.person),
                        Control::Wrap(_) | Control::Seal(_) => {
                            anyhow::bail!("invalid membership kind")
                        }
                    };
                    ensure!(signed == person, "damaged register person");
                    controls.push(env);
                }
                Ok((_, records::Facts::Entry(_))) => anyhow::bail!("entry in membership register"),
                Err(error) => {
                    report(error.downcast::<Damaged>()?)?;
                    if let Some(p) = person {
                        marks.push((signer, p));
                    }
                }
            }
        }
    }
    trust.restore_dm(a, body, controls, marks).map_err(invalid)
}

fn remove_slot(
    tx: &Transaction<'_>,
    a: AudienceId,
    signer: DeviceId,
    person: Option<MemberId>,
    id: EntryHash,
    raw: &[u8],
) -> Result<()> {
    let n = if let Some(p) = person {
        tx.execute(
            "UPDATE sync_lefts SET id=NULL WHERE a=? AND signer=? AND person=? AND id=?",
            params![a.as_bytes(), signer.as_bytes(), p.as_bytes(), id.as_bytes()],
        )?
    } else {
        tx.execute(
            "DELETE FROM sync_attestations WHERE a=? AND signer=? AND id=?",
            params![a.as_bytes(), signer.as_bytes(), id.as_bytes()],
        )?
    };
    ensure!(
        n == 1
            && tx.execute(
                "DELETE FROM sync_records WHERE record_no=? AND raw=?",
                params![records::find(tx, a, id)?, raw]
            )? == 1,
        "membership damage guard"
    );
    Ok(())
}

impl Read<'_> {
    pub fn stage(&self, event: Event) -> Result<Staged> {
        ensure!(
            !matches!(event, Event::Damage { .. }),
            "damage requires a raw hash"
        );
        let mut after = self.trust().clone();
        if let Event::Introduce { audience, body, .. } = &event
            && after.body(*audience).is_none()
            && body.id() == *audience
            && self
                .db
                .prepare("SELECT 1 FROM sync_bodies WHERE a=? AND body IS NULL")?
                .exists([audience.as_bytes()])?
        {
            restore(self.db, &mut after, *audience, body.clone(), |damage| {
                Err(damage.into())
            })?;
        }
        let change = trust::step_mut(&mut after, event.clone()).map_err(invalid)?;
        Ok(Staged {
            before: self.state.trust.clone(),
            after: Arc::new(after),
            event,
            change,
        })
    }
}

impl Staged {
    pub(super) fn leave_audience(&self) -> Result<AudienceId> {
        let Event::DmControl { audience, envelope } = &self.event else {
            anyhow::bail!("expected departure");
        };
        ensure!(envelope.domain == trust::DOMAIN_LEFT, "expected left");
        Ok(*audience)
    }
}

impl Batch<'_, '_> {
    pub(super) fn authority(
        &mut self,
        staged: &Staged,
        origin: Option<Session>,
        leave: Option<&Leave>,
    ) -> Result<()> {
        if !Arc::ptr_eq(&self.state.trust, &staged.before) {
            return Err(CommitError::Stale.into());
        }
        let before = &staged.before;
        let after = &staged.after;
        let local = self.state.config.local;
        let (a, env) = match &staged.event {
            Event::Roster(env) => {
                ensure!(origin.is_none(), "roster on audience stream");
                let Change::Roster { dropped, added, .. } = &staged.change else {
                    anyhow::bail!("missing roster change");
                };
                if before.roster().body_hash() == after.roster().body_hash() {
                    self.pending.skip = true;
                    return Ok(());
                }
                meta::save(self.tx, "latest_roster_env", env.as_bytes())?;
                meta::forget_hellos(self.tx, after.roster(), local)?;
                for &signer in dropped.union(added) {
                    if self.read().next_chat(signer, &[])?.is_some() {
                        self.queue(JobKind::Enumerate, None, Some(signer))?;
                    }
                }
                self.state.trust = after.clone();
                self.resolve_names(added)?;
                self.witness(before);
                let audiences: BTreeSet<_> = before
                    .roster()
                    .audience_ids()
                    .into_iter()
                    .chain(after.roster().audience_ids())
                    .chain(after.dm_ids())
                    .collect();
                // In a roster that never came here, somebody can have been let
                // in, got a key that still sends and lost the right again.
                let held = before.roster().version();
                self.state.first_channels(self.tx, held == 0)?;
                if held > 0 && after.roster().version() > held + 1 {
                    self.pending.retire.extend(&audiences);
                }
                for a in audiences {
                    self.authority_jobs(a, before, Cause::Roster)?;
                }
                self.effects.authority = Some(staged.change.clone());
                self.effects.authority_changed = true;
                return Ok(());
            }
            Event::Introduce {
                audience,
                body,
                attestation,
                ..
            } => {
                ensure!(origin.is_none(), "Introduce on audience stream");
                let bytes = body.to_bytes().map_err(invalid)?;
                if self.tx.execute(
                    "INSERT OR IGNORE INTO sync_bodies(a,body) VALUES(?,?)",
                    params![audience.as_bytes(), bytes],
                )? == 1
                {
                    self.seed(after, *audience);
                } else {
                    self.tx.execute(
                        "UPDATE sync_bodies SET body=? WHERE a=? AND body IS NULL",
                        params![bytes, audience.as_bytes()],
                    )?;
                }
                (*audience, attestation)
            }
            Event::DmControl { audience, envelope } => {
                if let Some(s) = origin {
                    ensure!(
                        s.audience == *audience
                            && s.counter > 0
                            && before.session(s.peer, *audience) != SyncScope::None,
                        "membership permission"
                    );
                } else {
                    ensure!(
                        envelope.signer == local
                            && (before.rights(local, *audience).syncs != SyncScope::None
                                || (before.needs_attestation(*audience)
                                    && envelope.domain == trust::DOMAIN_ATTESTATION)),
                        "local membership permission"
                    );
                }
                (*audience, envelope)
            }
            Event::Damage { .. } => anyhow::bail!("unguarded damage"),
        };
        let mut recheck = before.body(a).is_none();
        self.state.trust = after.clone();
        let saved = match staged.change {
            Change::Unchanged => Some(entry_envelope_hash(env)),
            Change::Superseded { winner } => Some(winner),
            Change::Dm { .. } | Change::Roster { .. } => None,
        };
        if let Some(id) = saved {
            self.read()
                .saved_envelope(a, id)?
                .context("missing membership winner")?;
        }
        if let Change::Dm {
            record: Some(id),
            replaced,
            availability_changed,
            departure_changed,
            ..
        } = &staged.change
        {
            let signer = env.signer;
            if let Some(old) = replaced
                && let Some(row) = self.read().saved_record(a, *old)?
            {
                if row.sequence.is_some() {
                    self.inclusion(a, row.n, Set::Membership, Key::Id(*old), false, None)?;
                }
                self.tx
                    .execute("DELETE FROM sync_records WHERE record_no=?", [row.n])?;
            }
            let verified = after.control(a, env).map_err(invalid)?;
            let kind = match verified.body() {
                Control::Attestation => {
                    self.tx.execute(
                        "INSERT INTO sync_attestations(a,signer,id) VALUES(?,?,?)
                        ON CONFLICT(a,signer) DO UPDATE SET id=excluded.id",
                        params![a.as_bytes(), signer.as_bytes(), id.as_bytes()],
                    )?;
                    Kind::Attestation
                }
                Control::Left(left) => {
                    self.tx.execute(
                        "INSERT INTO sync_lefts(a,signer,person,id) VALUES(?,?,?,?)
                        ON CONFLICT(a,signer,person) DO UPDATE SET id=excluded.id",
                        params![
                            a.as_bytes(),
                            signer.as_bytes(),
                            left.person.as_bytes(),
                            id.as_bytes()
                        ],
                    )?;
                    Kind::Left
                }
                Control::Seal(_) | Control::Wrap(_) => anyhow::bail!("invalid membership"),
            };
            ensure!(
                records::find(self.tx, a, *id)?.is_none(),
                "membership record twice"
            );
            let n = self.tx.query_row(
                "INSERT INTO sync_records(a,id,signer,kind,status,size,charge,own,raw)
                VALUES(?,?,?,?,0,?,0,0,?) RETURNING record_no",
                params![
                    number(self.tx, a.as_bytes())?,
                    id.as_bytes(),
                    number(self.tx, signer.as_bytes())?,
                    kind as u8,
                    i64::try_from(signed_content_len(env))?,
                    env.as_bytes()
                ],
                |r| r.get(0),
            )?;
            self.inclusion(a, n, Set::Membership, Key::Id(*id), true, origin)?;
            recheck |= *availability_changed || *departure_changed;
        }
        if let Some(request) = leave {
            ensure!(
                before.rights(local, a).writes
                    && !after.rights(local, a).writes
                    && env.signer == local,
                "leave denied"
            );
            let receipt = Receipt {
                id: entry_envelope_hash(env),
                unconfirmed: self.read().unconfirmed(a)?,
            };
            self.tx.execute("INSERT INTO sync_leave(a,operation,action_id,fingerprint,id,unconfirmed) VALUES(?,?,?,?,?,?)",
                params![a.as_bytes(),request.operation,request.action_id,request.fingerprint,receipt.id.as_bytes(),i64::try_from(receipt.unconfirmed)?])?;
            self.effects.leave_receipt = Some(receipt);
        }
        if recheck {
            self.authority_jobs(a, before, Cause::Membership)?;
        }
        self.effects
            .outcomes
            .push(if matches!(staged.change, Change::Superseded { .. }) {
                Outcome::Superseded
            } else {
                Outcome::Stored
            });
        self.effects.authority = Some(staged.change.clone());
        self.effects.authority_changed = before != after;
        self.pending.skip = !self.effects.authority_changed;
        Ok(())
    }

    pub(super) fn damage(&mut self, report: Damaged, changes: &mut Changes) -> Result<()> {
        let Damaged {
            audience: a,
            target,
            raw_hash: hash,
        } = report;
        let was_ready = self.read().ready(a)?;
        let before = self.state.trust.clone();
        match target {
            Target::Body => {
                let raw = self
                    .tx
                    .query_row(
                        "SELECT body FROM sync_bodies WHERE a=?",
                        [a.as_bytes()],
                        |r| r.get::<_, Option<Vec<u8>>>(0),
                    )
                    .optional()?
                    .flatten();
                if !raw.is_some_and(|b| blake3::hash(&b).as_bytes() == &hash) {
                    self.pending.skip = true;
                    return Ok(());
                }
                self.tx
                    .execute("UPDATE sync_bodies SET body=NULL WHERE a=?", [a.as_bytes()])?;
                Arc::make_mut(&mut self.state.trust).lose_body(a);
                self.authority_jobs(a, &before, Cause::Membership)?;
            }
            Target::Key(set, key) => {
                let row = self.read().saved_record(a, key.id())?;
                if row.as_ref().is_some_and(|r| r.sequence.is_some())
                    || !directory::holds(self.tx, a, set, key)?
                {
                    self.pending.skip = true;
                    return Ok(());
                }
                directory::change(self.tx, a, set, key, false)?;
                // An intact record is listed again from here, and a peer
                // sends one that is gone.
                if let Some(row) = row {
                    self.queue(JobKind::Inclusion, Some(a), Some(row.signer))?;
                } else {
                    // Its charge still counts, and nobody can tell for whom.
                    let charged = self
                        .tx
                        .prepare("SELECT signer FROM sync_charges WHERE a=? AND n>0")?
                        .query_map([a.as_bytes()], |r| r.get(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    for signer in charged {
                        let signer = DeviceId::from_bytes(signer);
                        self.queue(JobKind::Recount, Some(a), Some(signer))?;
                    }
                    if set == Set::Keys {
                        // Perhaps it was a wrap that reached a reader.
                        self.pending.channels_changed |= a.is_dm_or_personal();
                        self.pending.share.insert(a);
                        self.pending.lost.insert(a);
                    }
                }
            }
            Target::Record(id) => {
                let Some(row) = self
                    .read()
                    .saved_record(a, id)?
                    .filter(|r| r.damage.is_none() && blake3::hash(&r.raw).as_bytes() == &hash)
                else {
                    self.pending.skip = true;
                    return Ok(());
                };
                if row.sequence.is_some() {
                    let (set, key) = row.kind.key(id, row.hour)?;
                    if directory::holds(self.tx, a, set, key)? {
                        self.inclusion(a, row.n, set, key, false, None)?;
                    } else {
                        // Its hour is what was damaged. Whoever compares next
                        // finds the key without a record and takes it out.
                        self.tx.execute(
                            "UPDATE sync_records SET seq=NULL,origin=NULL WHERE record_no=?",
                            [row.n],
                        )?;
                    }
                }
                match row.kind {
                    Kind::Left | Kind::Attestation => {
                        let person = if row.kind == Kind::Left {
                            Some(self.tx.query_row(
                                "SELECT person FROM sync_lefts WHERE a=? AND id=?",
                                params![a.as_bytes(), id.as_bytes()],
                                |r| Ok(MemberId::from_bytes(r.get(0)?)),
                            )?)
                        } else {
                            None
                        };
                        remove_slot(self.tx, a, row.signer, person, id, &row.raw)?;
                        if before.body(a).is_some() {
                            let event = Event::Damage {
                                audience: a,
                                signer: row.signer,
                                person,
                                record: id,
                            };
                            self.effects.authority = Some(
                                trust::step_mut(Arc::make_mut(&mut self.state.trust), event)
                                    .map_err(invalid)?,
                            );
                            self.authority_jobs(a, &before, Cause::Membership)?;
                        } else {
                            self.state.trust = Arc::new((*before).clone());
                        }
                    }
                    Kind::Entry | Kind::Wrap | Kind::Seal => {
                        self.tx.execute(
                            "UPDATE sync_records SET damage=? WHERE record_no=?",
                            params![hash, row.n],
                        )?;
                        self.tx
                            .execute("DELETE FROM unreadable WHERE record=?", [row.n])?;
                        if row.kind == Kind::Wrap {
                            let sender = row.sender.context("missing wrap sender")?;
                            let reader = row.recipient.context("missing wrap recipient")?;
                            // A loss reaches nobody new. Queue the lost
                            // coverage directly without comparing waiting sets.
                            if before.covers(a, row.signer, sender, reader) {
                                self.pending.channels_changed |= a.is_dm_or_personal();
                                self.pending.share.insert(a);
                                self.pending.lost.insert(a);
                            }
                            self.queue(JobKind::Wraps, Some(a), Some(sender))?;
                        }
                        if row.kind == Kind::Seal {
                            let target = self.tx.query_row(
                                "SELECT target FROM sync_seals WHERE a=? AND seal_id=? LIMIT 1",
                                params![a.as_bytes(), id.as_bytes()],
                                |r| Ok(DeviceId::from_bytes(r.get(0)?)),
                            )?;
                            // A single signed seal may contain more than K targets.
                            let mut remove = self.tx.prepare(
                                "DELETE FROM sync_seals WHERE a=?1 AND seal_id=?2 AND (event,id) IN
                                 (SELECT event,id FROM sync_seals WHERE a=?1 AND seal_id=?2 ORDER BY event,id LIMIT 500)")?;
                            while remove.execute(params![a.as_bytes(), id.as_bytes()])? == 500 {}
                            drop(remove);
                            self.queue(JobKind::Recheck, Some(a), Some(target))?;
                            self.queue(JobKind::Seals, Some(a), Some(target))?;
                        }
                        if row.kind == Kind::Entry {
                            changes.app_history.insert(a);
                            if changes.watch_edits
                                && let Some((key, nr)) = records::damaged_message(self.tx, a, &row)?
                            {
                                changes.damaged_message = Some((a, key, nr));
                            }
                            if self.visible(a, id)? {
                                changes.capture(self.tx, a)?;
                                changes.removed_row(a);
                            }
                            // Even an edit that is not the primary can give
                            // a message its writer for the first time.
                            changes.writers.damaged.insert(a);
                        }
                    }
                }
            }
        }
        self.effects.authority_changed = before != self.state.trust;
        self.effects.damaged.insert(a);
        if !was_ready && !self.pending.lost.contains(&a) && self.read().ready(a)? {
            self.effects.ready.insert(a);
        }
        Ok(())
    }
}
