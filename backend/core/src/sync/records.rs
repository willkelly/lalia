//! Originals, inclusion sequences and the transition into core's one
//! projection path. Admission is permanent; comparison is reversible.
use super::*;
use crate::schema::read_u64;
use lalia_proto::ids::KeyId;
use lalia_proto::seal::{entry_envelope_hash, signed_content_len};
use lalia_proto::sync_gate::DOMAIN_ENTRY;
use lalia_proto::trust::{
    Control, Eligibility, EntryFacts, Hold, Retain, SyncScope, VerifiedEntry,
};
use lalia_proto::wire::{decode, encode};

#[derive(Debug)]
pub struct Record {
    pub signer: DeviceId,
    pub kind: Kind,
    pub raw: Vec<u8>,
    pub received_ms: i64,
    pub damage: Option<[u8; 32]>,
    pub status: Status,
    pub delivered: bool,
    pub unavailable: bool,
    pub sequence: Option<i64>,
    pub charge: i64,
    pub hour: Option<Hour>,
    pub event: Option<EventId>,
    pub author_seq: Option<u64>,
    pub sender: Option<DeviceId>,
    pub key_id: Option<KeyId>,
    pub recipient: Option<DeviceId>,
    pub origin: Option<Session>,
}

pub(super) enum Facts {
    Entry(VerifiedEntry),
    Control(trust::VerifiedControl),
}

impl Record {
    fn report(&self, audience: AudienceId, id: EntryHash) -> Damaged {
        Damaged {
            audience,
            target: Target::Record(id),
            raw_hash: *blake3::hash(&self.raw).as_bytes(),
        }
    }

    /// Recheck the original against the saved commitment without imposing
    /// the current listing on historical data. Do not repair during a read.
    /// The commitment also covers the signature, which arrival has checked.
    pub(super) fn checked(
        &self,
        trust: &Trust,
        a: AudienceId,
        id: EntryHash,
        body: Option<&trust::DmBody>,
    ) -> Result<(SignedEnvelope, Facts)> {
        let env = SignedEnvelope::from_bytes(&self.raw).map_err(|_| self.report(a, id))?;
        if entry_envelope_hash(&env) != id {
            return Err(self.report(a, id).into());
        }
        // A peer can replace lost bytes. Once the commitment matches, a
        // disagreement is local store damage that another copy cannot fix.
        ensure!(env.signer == self.signer, "inconsistent saved signer");
        let facts = if self.kind == Kind::Entry {
            let e = trust
                .saved_entry(a, &env)
                .map_err(|e| anyhow::anyhow!("invalid saved entry: {e:?}"))?;
            ensure!(
                self.event == Some(e.event())
                    && self.hour == Some(e.hour())
                    && self.author_seq == Some(e.sequence())
                    && self.key_id == Some(e.key_id())
                    && self.sender == Some(e.signer()),
                "inconsistent saved entry metadata"
            );
            Facts::Entry(e)
        } else {
            let c = trust
                .saved_control(a, &env, body)
                .map_err(|e| anyhow::anyhow!("invalid saved control: {e:?}"))?;
            let valid = match c.body() {
                Control::Attestation => self.kind == Kind::Attestation,
                Control::Left(_) => self.kind == Kind::Left,
                Control::Wrap(w) => {
                    self.kind == Kind::Wrap
                        && self.recipient == Some(w.recipient_device)
                        && self.sender == Some(w.sender_device)
                        && self.key_id == Some(w.key_id)
                }
                Control::Seal(_) => self.kind == Kind::Seal,
            };
            ensure!(valid, "inconsistent saved control metadata");
            Facts::Control(c)
        };
        Ok((env, facts))
    }
}

impl Kind {
    pub(super) fn key(self, id: EntryHash, hour: Option<Hour>) -> Result<(Set, Key)> {
        Ok(match self {
            Self::Entry => (
                Set::Entries,
                Key::Entry(hour.context("missing saved hour")?, id),
            ),
            Self::Wrap | Self::Seal => (Set::Keys, Key::Id(id)),
            Self::Attestation | Self::Left => (Set::Membership, Key::Id(id)),
        })
    }
}

pub(super) fn saved_hour(value: Option<i64>) -> Result<Option<Hour>> {
    value
        .map(|h| Hour::new(h).context("bad saved hour"))
        .transpose()
}

impl Read<'_> {
    pub fn winner(
        &self,
        a: AudienceId,
        device: DeviceId,
        event: EventId,
    ) -> Result<Option<EntryHash>> {
        Ok(self
            .db
            .query_row(
                "SELECT id FROM sync_winners WHERE a=? AND signer=? AND event=?",
                params![a.as_bytes(), device.as_bytes(), event.as_bytes()],
                |r| Ok(EntryHash::from_bytes(r.get(0)?)),
            )
            .optional()?)
    }

    pub fn verified(&self, a: AudienceId, id: EntryHash) -> Result<Option<SignedEnvelope>> {
        let Some(row) = self.record(a, id)?.filter(|r| r.damage.is_none()) else {
            return Ok(None);
        };
        // Dormant membership must be checked against the next Introduce.
        if matches!(row.kind, Kind::Attestation | Kind::Left) && self.trust().body(a).is_none() {
            return Ok(None);
        }
        let (env, _) = row.checked(self.trust(), a, id, self.trust().body(a))?;
        Ok(Some(env))
    }

    /// What the view folds for this entry. Only the exact winner has it. Its
    /// author was fixed at admission, even if the signer changed roles.
    pub fn projected(
        &self,
        a: AudienceId,
        device: DeviceId,
        event: EventId,
        id: EntryHash,
    ) -> Result<Option<(lalia_proto::chat::AuthorId, Vec<u8>)>> {
        self.db
            .query_row(
                "SELECT e.author,e.payload FROM sync_winners w
                 LEFT JOIN entries e ON e.chat=w.a AND e.device=w.signer AND e.event=w.event AND e.mark=0
                 WHERE w.a=? AND w.signer=? AND w.event=? AND w.id=?",
                params![a.as_bytes(), device.as_bytes(), event.as_bytes(), id.as_bytes()],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?)),
            )
            .optional()?
            .map(|(author, payload)| Ok((decode(&author)?, payload)))
            .transpose()
    }

    pub fn record(&self, a: AudienceId, id: EntryHash) -> Result<Option<Record>> {
        Record::load(self.db, a, id)
    }
}

impl Record {
    pub(super) fn load(db: &Connection, a: AudienceId, id: EntryHash) -> Result<Option<Self>> {
        let row = db.query_row(
            "SELECT signer,kind,raw,received,damage,status,delivered,unavailable,seq,charge,hour,
                    event,author_seq,sender,key_id,origin,recipient FROM sync_records WHERE a=? AND id=?",
            params![a.as_bytes(),id.as_bytes()],
            |r| {
                let record = Record {
                    signer:DeviceId::from_bytes(r.get(0)?),
                    kind:r.get(1)?,
                    raw:r.get(2)?,
                    received_ms:r.get(3)?,
                    damage:r.get(4)?,
                    status:r.get(5)?,
                    delivered:r.get(6)?,
                    unavailable:r.get(7)?,
                    sequence:r.get(8)?,
                    charge:r.get(9)?,
                    hour:None,
                    event:r.get::<_,Option<_>>(11)?.map(EventId::from_bytes),
                    author_seq:r.get::<_,Option<i64>>(12)?.map(|_| read_u64(r,12)).transpose()?,
                    sender:r.get::<_,Option<_>>(13)?.map(DeviceId::from_bytes),
                    key_id:r.get::<_,Option<_>>(14)?.map(KeyId::from_bytes),
                    recipient:r.get::<_,Option<_>>(16)?.map(DeviceId::from_bytes),
                    origin:None,
                };
                Ok((record,r.get(10)?,r.get::<_,Option<Vec<u8>>>(15)?))
            }).optional()?;
        row.map(|(mut record, hour, origin)| {
            record.hour = saved_hour(hour)?;
            record.origin = origin.as_deref().map(decode).transpose()?;
            Ok(record)
        })
        .transpose()
    }
}

impl Read<'_> {
    pub fn high_water(&self, a: AudienceId) -> Result<i64> {
        Ok(self
            .db
            .query_row(
                "SELECT high FROM sync_audiences WHERE a=?",
                [a.as_bytes()],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0))
    }

    pub fn inclusions(&self, a: AudienceId, after: i64, limit: usize) -> Result<Vec<Inclusion>> {
        ensure!(
            after >= 0 && (1..=1000).contains(&limit),
            "invalid sequence page"
        );
        let mut stmt = self.db.prepare("SELECT seq,origin,kind,id,hour,signer FROM sync_records WHERE a=? AND seq>? ORDER BY seq LIMIT ?")?;
        let mut rows = stmt.query(params![a.as_bytes(), after, i64::try_from(limit)?])?;
        let mut page = Vec::new();
        while let Some(r) = rows.next()? {
            let (set, key) = r
                .get::<_, Kind>(2)?
                .key(EntryHash::from_bytes(r.get(3)?), saved_hour(r.get(4)?)?)?;
            page.push(Inclusion {
                sequence: r.get(0)?,
                origin: r
                    .get::<_, Option<Vec<u8>>>(1)?
                    .as_deref()
                    .map(decode)
                    .transpose()?,
                set,
                key,
                signer: DeviceId::from_bytes(r.get(5)?),
            });
        }
        Ok(page)
    }

    pub fn installed(&self, a: AudienceId, sender: DeviceId, key: KeyId) -> Result<bool> {
        Ok(self
            .db
            .prepare("SELECT 1 FROM sync_installed WHERE a=? AND sender=? AND key_id=?")?
            .exists(params![a.as_bytes(), sender.as_bytes(), key.as_bytes()])?)
    }

    pub(super) fn covered(&self, e: &VerifiedEntry) -> Result<bool> {
        let a = e.audience();
        let mut cursor = Vec::new();
        // Multiple independent seals by one sealer are legal. Seek straight
        // to the next signer once this signer's current role is known.
        loop {
            let next: Option<[u8; 32]> = self
                .db
                .query_row(
                    "SELECT sealer FROM sync_seals
                WHERE a=? AND target=? AND event=? AND id=? AND sealer>? ORDER BY sealer LIMIT 1",
                    params![
                        a.as_bytes(),
                        e.signer().as_bytes(),
                        e.event().as_bytes(),
                        e.id().as_bytes(),
                        cursor
                    ],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(sealer) = next else {
                return Ok(false);
            };
            if self
                .trust()
                .can_seal(DeviceId::from_bytes(sealer), a, e.signer())
            {
                return Ok(true);
            }
            cursor = sealer.to_vec();
        }
    }

    pub(super) fn classify(
        &self,
        e: &VerifiedEntry,
        prior: Option<Status>,
    ) -> Result<(Status, bool)> {
        let installed = self.installed(e.audience(), e.signer(), e.key_id())?;
        let facts = EntryFacts {
            admitted_here: prior == Some(Status::Admitted),
            key_available: installed,
            covered: self.covered(e)?,
        };
        let status = match self.trust().classify(e, facts) {
            Eligibility::Admitted => Status::Admitted,
            Eligibility::Held(Hold::Seal) => Status::HeldSeal,
            Eligibility::Retained(Retain::Blind) => Status::Blind,
            Eligibility::Retained(Retain::Key) => Status::Key,
            Eligibility::NoAccess | Eligibility::UnknownSigner => {
                prior.context("entry access or listing")?
            }
        };
        Ok((status, installed))
    }
}

impl Batch<'_, '_> {
    pub(super) fn inclusion(
        &mut self,
        a: AudienceId,
        set: Set,
        key: Key,
        include: bool,
        origin: Option<Session>,
    ) -> Result<()> {
        directory::change(self.tx, a, set, key, include)?;
        let id = key.id();
        if include {
            let sequence = self
                .read()
                .high_water(a)?
                .checked_add(1)
                .context("sync sequence exhausted")?;
            self.tx.execute("INSERT INTO sync_audiences(a,high) VALUES(?,?) ON CONFLICT(a) DO UPDATE SET high=excluded.high",
                params![a.as_bytes(),sequence])?;
            let raw = origin.as_ref().map(encode).transpose()?;
            ensure!(
                self.tx.execute(
                    "UPDATE sync_records SET seq=?,origin=? WHERE a=? AND id=? AND seq IS NULL",
                    params![sequence, raw, a.as_bytes(), id.as_bytes()]
                )? == 1,
                "inclusion mismatch"
            );
            self.effects.included.insert(a);
        } else {
            ensure!(self.tx.execute("UPDATE sync_records SET seq=NULL,origin=NULL WHERE a=? AND id=? AND seq IS NOT NULL",
                params![a.as_bytes(),id.as_bytes()])?==1,"withdrawal mismatch");
        }
        Ok(())
    }

    pub(super) fn record(
        &mut self,
        a: AudienceId,
        env: &SignedEnvelope,
        plain: Option<&Plaintext>,
        origin: Option<Session>,
        received: i64,
    ) -> Result<Outcome> {
        let trust = &self.state.trust;
        let local = self.state.config.local;
        ensure!(
            trust.rights(local, a).syncs == SyncScope::Full
                && origin.is_none_or(|s| s.audience == a
                    && s.counter > 0
                    && trust.session(s.peer, a) == SyncScope::Full),
            "record permission"
        );
        let signer = env.signer;
        let id = entry_envelope_hash(env);
        let old = self.read().record(a, id)?;
        let size = i64::try_from(signed_content_len(env))?;
        let mut sender = None;
        let mut key_id = None;
        let mut recipient = None;
        let mut entry = None;
        let mut seal = None;
        let (kind, status, charged) = if env.domain == DOMAIN_ENTRY {
            let e = trust.entry(a, env).map_err(invalid)?;
            let (status, installed) = self
                .read()
                .classify(&e, old.as_ref().map(|row| row.status))?;
            if !old.as_ref().is_some_and(|row| row.damage.is_none()) {
                validate_plain(plain.context("missing opening result")?, installed)?;
            }
            sender = Some(signer);
            key_id = Some(e.key_id());
            entry = Some(e);
            (Kind::Entry, status, status == Status::HeldSeal)
        } else {
            ensure!(plain.is_none(), "control plaintext");
            let control = trust.control(a, env).map_err(invalid)?;
            let kind = match control.body() {
                Control::Wrap(wrap) => {
                    recipient = Some(wrap.recipient_device);
                    sender = Some(wrap.sender_device);
                    key_id = Some(wrap.key_id);
                    Kind::Wrap
                }
                Control::Seal(body) => {
                    seal = Some(body.clone());
                    Kind::Seal
                }
                Control::Attestation | Control::Left(_) => {
                    anyhow::bail!("membership requires staged authority")
                }
            };
            (
                kind,
                Status::Control,
                trust.charge(&control).map_err(invalid)? == Some(trust::Charge::Held),
            )
        };
        if let Some(row) = &old
            && row.damage.is_none()
        {
            row.checked(trust, a, id, trust.body(a))?;
            // The payload was saved apart from its original, so it alone can
            // be wrong.
            if let (Some(e), Some(right @ Plaintext::Opened(bytes))) = (entry, plain)
                && row.status == Status::Admitted
                && let Some((author, payload)) = self.read().projected(a, signer, e.event(), id)?
                && payload != *bytes
            {
                self.project(e, right, row.received_ms, Some(author))?;
            }
            return Ok(Outcome::Stored);
        }
        let charge = if charged { size } else { 0 };
        let event = entry.map(|e| e.event());
        if old.is_none() && !self.permit(a, signer, event, charge, origin)? {
            return Ok(Outcome::RefusedCap);
        }
        let hour = entry.map(|e| e.hour());
        let own = entry.is_some() && signer == local;
        let preserve = status == Status::Admitted && matches!(plain, Some(Plaintext::KeyMissing));
        let unavailable = if preserve {
            old.as_ref()
                .context("missing admitted original")?
                .unavailable
        } else {
            status == Status::Admitted && matches!(plain, Some(Plaintext::Unavailable))
        };
        if let (Some(d), Some(s), Some(k)) = (recipient, sender, key_id)
            && self.state.trust.wrap_roles(a, signer, s, d)
        {
            self.wrap_added(a, signer, (d, s, k))?;
        }
        self.tx.execute("INSERT INTO sync_records(a,id,signer,kind,received,event,author_seq,hour,sender,key_id,recipient,status,unavailable,size,charge,own,raw)
            VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(a,id) DO UPDATE SET damage=NULL,raw=excluded.raw,
            status=excluded.status,charge=excluded.charge,unavailable=excluded.unavailable",
            params![a.as_bytes(),id.as_bytes(),signer.as_bytes(),kind as u8,received,event.as_ref().map(EventId::as_bytes),
                entry.map(|e| i64::try_from(e.sequence())).transpose()?,hour.map(Hour::value),
                sender.as_ref().map(DeviceId::as_bytes),key_id.as_ref().map(KeyId::as_bytes),recipient.as_ref().map(DeviceId::as_bytes),
                status as u8,unavailable,size,charge,own,env.as_bytes()])?;
        if old.is_some() && kind == Kind::Wrap {
            self.read()
                .verified(a, id)?
                .context("missing repaired wrap")?;
        }
        self.adjust(a, signer, id, old.as_ref().map_or(0, |r| r.charge), charge)?;
        if self.state.trust.roster().is_known_device(signer) {
            let (set, key) = kind.key(id, hour)?;
            self.inclusion(a, set, key, true, origin)?;
        }
        if own && old.is_none() {
            self.pending.channels_changed |= !a.is_personal_id();
            let n = self
                .read()
                .unconfirmed(a)?
                .checked_add(1)
                .context("unconfirmed overflow")?;
            self.tx.execute(
                "UPDATE sync_audiences SET unconfirmed=? WHERE a=?",
                params![i64::try_from(n)?, a.as_bytes()],
            )?;
        }
        if let Some(e) = entry {
            if old.is_none() {
                crate::tx::observe_sequence(self.tx, a, signer, e.sequence())?;
            }
            if status == Status::Admitted {
                let receipt = old.as_ref().map_or(received, |r| r.received_ms);
                let plain = plain.context("missing plaintext")?;
                if old.as_ref().is_some_and(|r| r.status == Status::Admitted) {
                    if let Some((author, payload)) =
                        self.read().projected(a, signer, e.event(), id)?
                    {
                        let prior = preserve.then_some({
                            if unavailable {
                                Plaintext::Unavailable
                            } else {
                                Plaintext::Opened(payload)
                            }
                        });
                        self.project(e, prior.as_ref().unwrap_or(plain), receipt, Some(author))?;
                    }
                } else {
                    self.project(e, plain, receipt, None)?;
                }
                if old.is_some() {
                    self.queue(JobKind::Seals, Some(a), Some(signer))?;
                }
            } else if status == Status::Key {
                self.check_wraps(a, signer, e.key_id())?;
            }
        } else if let Some(body) = seal {
            let target = body.revoked_device;
            let mut insert = self.tx.prepare("INSERT OR IGNORE INTO sync_seals(a,target,event,id,sealer,seal_id) VALUES(?,?,?,?,?,?)")?;
            for (event, target_id) in body.sealed_entries {
                insert.execute(params![
                    a.as_bytes(),
                    target.as_bytes(),
                    event.as_bytes(),
                    target_id.as_bytes(),
                    signer.as_bytes(),
                    id.as_bytes()
                ])?;
            }
            drop(insert);
            if self.state.trust.can_seal(signer, a, target) {
                self.queue(JobKind::Recheck, Some(a), Some(target))?;
                self.room(a, target)?;
            }
        } else {
            self.queue(JobKind::Wraps, Some(a), sender)?;
        }
        Ok(Outcome::Stored)
    }

    pub(super) fn check_wraps(
        &mut self,
        a: AudienceId,
        sender: DeviceId,
        key: KeyId,
    ) -> Result<()> {
        let waiting = self.tx.query_row(
            "SELECT count(*) FROM (SELECT 1 FROM sync_records WHERE a=? AND sender=? AND key_id=? AND status=3 LIMIT 2)",
            params![a.as_bytes(),sender.as_bytes(),key.as_bytes()],|r|read_u64(r,0))?;
        if waiting == 1 && self
            .tx
            .prepare(
                "SELECT 1 FROM sync_records WHERE a=? AND sender=? AND key_id=? AND kind=1 LIMIT 1",
            )?
            .exists(params![a.as_bytes(), sender.as_bytes(), key.as_bytes()])?
        {
            self.queue(JobKind::Wraps, Some(a), Some(sender))?;
        }
        Ok(())
    }

    pub(super) fn project(
        &mut self,
        e: VerifiedEntry,
        plain: &Plaintext,
        received_ms: i64,
        author: Option<lalia_proto::chat::AuthorId>,
    ) -> Result<()> {
        let payload = match plain {
            Plaintext::Opened(bytes) => bytes.clone(),
            Plaintext::Unavailable => Vec::new(),
            Plaintext::KeyMissing => return Err(CommitError::Stale.into()),
        };
        let input = lalia_contract::AcceptedInput {
            chat: e.audience(),
            device: e.signer(),
            event_id: e.event(),
            author: author.unwrap_or_else(|| {
                lalia_proto::chat::author_of(self.state.trust.roster(), e.signer())
            }),
            signed_time_ms: None,
            received_ms,
            payload,
        };
        self.pending.entries.push(Projection {
            input,
            feature: e.feature(),
            sequence: e.sequence(),
            id: e.id(),
            hour: e.hour(),
            unavailable: matches!(plain, Plaintext::Unavailable),
        });
        Ok(())
    }
}

pub(super) fn validate_plain(plain: &Plaintext, installed: bool) -> Result<()> {
    if matches!(plain, Plaintext::KeyMissing) == installed {
        return Err(CommitError::Stale.into());
    }
    Ok(())
}
