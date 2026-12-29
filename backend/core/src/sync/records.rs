//! Originals, inclusion sequences and the transition into core's one
//! projection path. Admission is permanent; comparison is reversible.
use super::*;
use crate::names;
use crate::original::{self, Kept};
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
    /// The number of its row. It grows in the order of arrival.
    pub n: i64,
    pub id: EntryHash,
    pub signer: DeviceId,
    pub kind: Kind,
    /// The original as it came, or made again.
    pub raw: Vec<u8>,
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
        self.check_original(trust, a, id, body, false)
    }

    // Only the id recheck can proceed without a saved hour. The intact
    // original supplies it; a present hour must always agree.
    pub(super) fn check_original(
        &self,
        trust: &Trust,
        a: AudienceId,
        id: EntryHash,
        body: Option<&trust::DmBody>,
        allow_missing_hour: bool,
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
                    && (self.hour == Some(e.hour()) || allow_missing_hour && self.hour.is_none())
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

macro_rules! winning_entry {
    () => {
        " FROM entries e INDEXED BY idx_entries_event JOIN sync_records r ON r.record_no=e.record
          WHERE e.chat=(SELECT short FROM names WHERE id=?1) AND e.device=(SELECT short FROM names WHERE id=?2)
            AND substr(e.event,4,5)=substr(?3,4,5) AND e.event=?3 AND e.mark=0"
    };
}

/// The record that an entry names: the version of the event that counts.
pub(crate) fn winner(
    db: &Connection,
    a: AudienceId,
    device: DeviceId,
    event: EventId,
) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            concat!("SELECT r.record_no", winning_entry!()),
            params![a.as_bytes(), device.as_bytes(), event.as_bytes()],
            |r| r.get(0),
        )
        .optional()?)
}

/// A marked record can be either the post or an edit of it. An ordinary
/// post has no edits and a superseded record has no live entry.
pub(super) fn damaged_message(
    db: &Connection,
    chat: AudienceId,
    row: &Record,
) -> Result<Option<(Vec<u8>, i64)>> {
    let Some(event) = row.event else {
        return Ok(None);
    };
    Ok(db
        .query_row(
            concat!(
                "SELECT e.item,e.nr",
                winning_entry!(),
                " AND e.feature=?4 AND r.record_no=?5 AND e.item IS NOT NULL"
            ),
            params![
                chat.as_bytes(),
                row.signer.as_bytes(),
                event.as_bytes(),
                FeatureLabel::Chat.to_tag(),
                row.n
            ],
            |r| Ok((names::item_key(db, r.get(0)?)?, r.get(1)?)),
        )
        .optional()?)
}

pub(crate) fn winning_payload(
    db: &Connection,
    label: FeatureLabel,
    id: lalia_proto::ids::EntryRef,
) -> Result<Option<Vec<u8>>> {
    Ok(db
        .query_row(
            concat!(
                "SELECT ",
                original::content_columns!(),
                winning_entry!(),
                " AND e.feature=?4 AND r.id=?5"
            ),
            params![
                id.audience.as_bytes(),
                id.device.as_bytes(),
                id.event.as_bytes(),
                label.to_tag(),
                id.hash.as_bytes()
            ],
            |r| original::content(db, r, 0),
        )
        .optional()?
        .flatten())
}

pub(super) fn winner_id(
    db: &Connection,
    a: AudienceId,
    device: DeviceId,
    event: EventId,
) -> Result<Option<EntryHash>> {
    Ok(db
        .query_row(
            concat!("SELECT r.id", winning_entry!()),
            params![a.as_bytes(), device.as_bytes(), event.as_bytes()],
            |r| Ok(EntryHash::from_bytes(r.get(0)?)),
        )
        .optional()?)
}

impl Read<'_> {
    pub fn winner(
        &self,
        a: AudienceId,
        device: DeviceId,
        event: EventId,
    ) -> Result<Option<EntryHash>> {
        // A replay can recover its receipt even when the result cannot
        // yet be opened. No intermediate winner may escape with it.
        if erasing(self.db, a)? {
            return Ok(None);
        }
        winner_id(self.db, a, device, event)
    }

    pub fn verified(&self, a: AudienceId, id: EntryHash) -> Result<Option<SignedEnvelope>> {
        // The unreadable queue uses this same check. Report damage even
        // while no bytes may leave the store.
        let envelope = self.saved_envelope(a, id)?;
        if erasing(self.db, a)? {
            return Ok(None);
        }
        Ok(envelope)
    }

    // Membership and key work must continue while serving is suspended.
    pub(super) fn saved_envelope(
        &self,
        a: AudienceId,
        id: EntryHash,
    ) -> Result<Option<SignedEnvelope>> {
        let Some(row) = self.saved_record(a, id)?.filter(|r| r.damage.is_none()) else {
            return Ok(None);
        };
        // Dormant membership must be checked against the next Introduce.
        if matches!(row.kind, Kind::Attestation | Kind::Left) && self.trust().body(a).is_none() {
            return Ok(None);
        }
        let (env, _) = row.checked(self.trust(), a, id, self.trust().body(a))?;
        Ok(Some(env))
    }

    /// The number of the last entry of this device that is here. None if one
    /// before it is missing, damaged or cannot be opened yet. The messages of a
    /// page have the numbers before its own.
    pub fn last_without_hole(&self, a: AudienceId, signer: DeviceId) -> Result<Option<u64>> {
        let mut stmt = self.db.prepare(
            "SELECT record_no,author_seq,status=?3 OR damage IS NOT NULL,status
               FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?1)
                AND signer=(SELECT short FROM names WHERE id=?2) AND kind=?4 ORDER BY author_seq",
        )?;
        let mut rows = stmt.query(params![
            a.as_bytes(),
            signer.as_bytes(),
            Status::Key as u8,
            Kind::Entry as u8
        ])?;
        let (mut last, mut highest) = (0, 0);
        while let Some(r) = rows.next()? {
            let own = read_u64(r, 1)?;
            // Of two with one number, either may be the page that fills it.
            if r.get(2)? || (own > highest && last < highest) {
                return Ok(None);
            }
            highest = own;
            if own > last + 1 {
                // Nobody can open it without the key.
                if r.get::<_, Status>(3)? != Status::Admitted {
                    return Ok(None);
                }
                for number in crate::page::numbers(self.db, r.get(0)?)? {
                    last += u64::from(number == last + 1);
                }
            }
            last += u64::from(own == last + 1);
        }
        Ok((last == highest).then_some(last))
    }

    /// Whether this entry of a device is unknown here and not older than its
    /// last one. So of an own entry, whether this store did not write it.
    pub fn is_new(&self, a: AudienceId, signer: DeviceId, id: EntryHash, nr: u64) -> Result<bool> {
        let last = u64::try_from(crate::tx::author_count(self.db, a, signer)?)?;
        Ok(nr >= last && self.saved_record(a, id)?.is_none())
    }

    pub fn record(&self, a: AudienceId, id: EntryHash) -> Result<Option<Record>> {
        ensure!(!erasing(self.db, a)?, "preparing chat");
        self.saved_record(a, id)
    }

    // The writer needs the actual row even during cleanup, e.g. to
    // recognize a duplicate offer or apply a late delivery credit.
    pub(super) fn saved_record(&self, a: AudienceId, id: EntryHash) -> Result<Option<Record>> {
        Record::load(self.db, a, id)
    }
}

/// The row of a record by its id.
pub(crate) fn find(db: &Connection, a: AudienceId, id: EntryHash) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT record_no FROM sync_records INDEXED BY sync_ids WHERE a=?1
             AND substr(id,1,6)=substr(?2,1,6) AND id=?2",
            params![names::find(db, a.as_bytes())?, id.as_bytes()],
            |r| r.get(0),
        )
        .optional()?)
}

impl Record {
    pub(super) fn load(db: &Connection, a: AudienceId, id: EntryHash) -> Result<Option<Self>> {
        find(db, a, id)?.map_or(Ok(None), |n| Self::read(db, n))
    }

    pub(crate) fn read(db: &Connection, n: i64) -> Result<Option<Self>> {
        let mut stmt = db.prepare(
            "SELECT signer,kind,id,damage,status,delivered,unavailable,seq,charge,hour,
                    event,author_seq,sender,key_id,origin,recipient,a,proof,body,raw FROM sync_records WHERE record_no=?",
        )?;
        let mut rows = stmt.query([n])?;
        let Some(r) = rows.next()? else {
            return Ok(None);
        };
        let device = |n: Option<_>| n.map(|n| names::device(db, n)).transpose();
        let mut record = Record {
            n,
            id: EntryHash::from_bytes(r.get(2)?),
            signer: names::device(db, r.get(0)?)?,
            kind: r.get(1)?,
            raw: Vec::new(),
            damage: r.get(3)?,
            status: r.get(4)?,
            delivered: r.get(5)?,
            unavailable: r.get(6)?,
            sequence: r.get(7)?,
            charge: r.get(8)?,
            hour: saved_hour(r.get(9)?)?,
            event: r.get::<_, Option<_>>(10)?.map(EventId::from_bytes),
            author_seq: r
                .get::<_, Option<i64>>(11)?
                .map(|_| read_u64(r, 11))
                .transpose()?,
            sender: device(r.get(12)?)?,
            key_id: r
                .get::<_, Option<_>>(13)?
                .map(|n| names::fixed(db, n).map(KeyId::from_bytes))
                .transpose()?,
            recipient: device(r.get(15)?)?,
            origin: r
                .get::<_, Option<_>>(14)?
                .map(|n| names::id(db, n))
                .transpose()?
                .as_deref()
                .map(decode)
                .transpose()?,
        };
        record.raw = match (
            r.get::<_, Option<Vec<u8>>>(17)?,
            r.get::<_, Option<Vec<u8>>>(18)?,
        ) {
            (Some(proof), Some(body)) => {
                match record.made(db, r.get(16)?, &proof, &body) {
                    Ok(raw) => raw,
                    // A failed lookup of the audience or stream says
                    // nothing about the bytes that were saved.
                    Err(e)
                        if e.is::<crate::Unreadable>()
                            || crate::unreadable::failure(&e).is_some() =>
                    {
                        return Err(e);
                    }
                    // Nothing comes out of parts that are damaged. The report
                    // names these bytes, whose id is another one.
                    Err(_) => [proof, body].concat(),
                }
            }
            _ => r.get::<_, Option<_>>(19)?.unwrap_or_default(),
        };
        Ok(Some(record))
    }

    fn made(
        &self,
        db: &Connection,
        audience: names::Short,
        proof: &[u8],
        body: &[u8],
    ) -> Result<Vec<u8>> {
        let columns = original::Columns {
            audience: AudienceId::from_bytes(names::fixed(db, audience)?),
            signer: self.signer,
            event: self.event.context("missing saved event")?,
            key_id: self.key_id.context("missing saved key")?,
            hour: self.hour.context("missing saved hour")?,
            sequence: self.author_seq.context("missing saved number")?,
        };
        original::make(db, &columns, proof, body)
    }
}

/// Chat and row, the place in the list of damaged records.
#[derive(Default)]
pub struct Marked(i64, i64);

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
        ensure!(!erasing(self.db, a)?, "preparing chat");
        ensure!(
            after >= 0 && (1..=1000).contains(&limit),
            "invalid sequence page"
        );
        let mut stmt = self.db.prepare("SELECT seq,(SELECT id FROM names WHERE short=origin),kind,id,hour,(SELECT id FROM names WHERE short=signer) FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?) AND seq>? ORDER BY seq LIMIT ?")?;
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

    /// The next record after `at` that is marked as damaged and whose
    /// original comes out right after all.
    pub fn whole_again(&self, at: &mut Marked) -> Result<Option<(AudienceId, SignedEnvelope)>> {
        let mut stmt = self.db.prepare(
            "SELECT a,record_no FROM sync_records INDEXED BY sync_damaged
             WHERE damage IS NOT NULL AND kind IN (0,1,2) AND (a,record_no)>(?,?) ORDER BY a,record_no LIMIT 1",
        )?;
        while let Some((a, n)) = stmt
            .query_row([at.0, at.1], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
        {
            *at = Marked(a, n);
            let row = Record::read(self.db, n)?.context("missing marked record")?;
            if let Ok(envelope) = SignedEnvelope::from_bytes(&row.raw)
                && entry_envelope_hash(&envelope) == row.id
            {
                let id = self
                    .db
                    .query_row("SELECT id FROM names WHERE short=?", [a], |r| r.get(0))?;
                return Ok(Some((AudienceId::from_bytes(id), envelope)));
            }
        }
        Ok(None)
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
        n: i64,
        set: Set,
        key: Key,
        include: bool,
        origin: Option<Session>,
    ) -> Result<()> {
        directory::change(self.tx, a, set, key, include)?;
        if include {
            let sequence = self
                .read()
                .high_water(a)?
                .checked_add(1)
                .context("sync sequence exhausted")?;
            self.tx.execute("INSERT INTO sync_audiences(a,high) VALUES(?,?) ON CONFLICT(a) DO UPDATE SET high=excluded.high",
                params![a.as_bytes(),sequence])?;
            let origin = origin.map(|s| encode(&s)).transpose()?;
            let origin = origin.map(|s| number(self.tx, &s)).transpose()?;
            ensure!(
                self.tx.execute(
                    "UPDATE sync_records SET seq=?,origin=? WHERE record_no=? AND seq IS NULL",
                    params![sequence, origin, n]
                )? == 1,
                "inclusion mismatch"
            );
            self.effects.included.insert(a);
        } else {
            ensure!(
                self.tx.execute(
                    "UPDATE sync_records SET seq=NULL,origin=NULL WHERE record_no=? AND seq IS NOT NULL",
                    [n]
                )? == 1,
                "withdrawal mismatch"
            );
        }
        Ok(())
    }

    pub(super) fn record(
        &mut self,
        a: AudienceId,
        env: &SignedEnvelope,
        plain: Option<&Plaintext>,
        origin: Option<Session>,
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
        let old = self.read().saved_record(a, id)?;
        let size = i64::try_from(signed_content_len(env))?;
        let mut sender = None;
        let mut key_id = None;
        let mut recipient = None;
        let mut entry = None;
        let mut seal = None;
        let (kind, status, charged) = if env.domain == DOMAIN_ENTRY {
            let e = trust.entry(a, env).map_err(invalid)?;
            if !e.has_erase() && self.state.erased(self.tx, a, signer, e.event())? {
                // An older copy can arrive here for the first time after
                // the erase. Its signed sequence must never be reused.
                if e.sequence() > u64::try_from(crate::tx::author_count(self.tx, a, signer)?)? {
                    crate::tx::observe_sequence(self.tx, a, signer, e.sequence())?;
                }
                // A repair can decide a damaged pre-upgrade original.
                if let Some(row) = &old {
                    self.tx.execute(
                        "UPDATE sync_records SET has_erase=0 WHERE record_no=?",
                        [row.n],
                    )?;
                    self.pending
                        .names
                        .entry(a)
                        .or_default()
                        .insert((signer, e.event()));
                }
                return Ok(Outcome::Stored);
            }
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
            return Ok(Outcome::Stored);
        }
        let charge = if charged { size } else { 0 };
        let event = entry.map(|e| e.event());
        if old.is_none() && !self.permit(a, signer, event, charge, origin)? {
            return Ok(Outcome::RefusedCap);
        }
        let hour = entry.map(|e| e.hour());
        let own = entry.is_some() && signer == local;
        // Only a bug gets here. A record is admitted with its key installed, no
        // key is ever removed, and with an installed key "missing" is stale.
        ensure!(
            status != Status::Admitted || !matches!(plain, Some(Plaintext::KeyMissing)),
            "admitted entry without its key"
        );
        let unavailable =
            status == Status::Admitted && matches!(plain, Some(Plaintext::Unavailable));
        let kept = match plain {
            // Until another device has it, this is the only copy there is.
            Some(Plaintext::Opened(payload))
                if status == Status::Admitted
                    && (!own || old.as_ref().is_some_and(|r| r.delivered)) =>
            {
                Kept::parts(self.tx, env, payload)?
            }
            _ => Kept::whole(env),
        };
        if let (Some(d), Some(s), Some(k)) = (recipient, sender, key_id)
            && self.state.trust.wrap_roles(a, signer, s, d)
        {
            self.wrap_added(a, signer, (d, s, k))?;
        }
        let short = |id: &[u8]| number(self.tx, id);
        let sequence = entry.map(|e| i64::try_from(e.sequence())).transpose()?;
        let sender_no = sender.map(|d| short(d.as_bytes())).transpose()?;
        let key_no = key_id.map(|k| short(k.as_bytes())).transpose()?;
        let recipient_no = recipient.map(|d| short(d.as_bytes())).transpose()?;
        let event_id = event.as_ref().map(EventId::as_bytes);
        let hour_no = hour.map(Hour::value);
        let n = if let Some(row) = &old {
            // Any part can have been what was damaged.
            self.tx.execute(
                "UPDATE sync_records SET damage=NULL,signer=?,status=?,charge=?,unavailable=?,event=?,author_seq=?,hour=?,
                        sender=?,key_id=?,recipient=?,proof=?,body=?,raw=?,has_erase=?,
                        displaced=iif(displaced=2 AND NOT ?,1,displaced) WHERE record_no=?",
                params![short(signer.as_bytes())?, status as u8, charge, unavailable, event_id, sequence, hour_no,
                    sender_no, key_no, recipient_no, kept.proof, kept.body, kept.raw, entry.map(|e| e.has_erase()),
                    entry.is_some_and(|e| e.feature() == FeatureLabel::Page), row.n],
            )?;
            row.n
        } else {
            self.tx.query_row("INSERT INTO sync_records(a,id,signer,kind,event,author_seq,hour,sender,key_id,recipient,status,unavailable,size,charge,own,proof,body,raw,has_erase)
            VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) RETURNING record_no",
            params![short(a.as_bytes())?,id.as_bytes(),short(signer.as_bytes())?,kind as u8,event_id,
                sequence,hour_no,sender_no,key_no,recipient_no,
                status as u8,unavailable,size,charge,own,kept.proof,kept.body,kept.raw,entry.map(|e| e.has_erase())], |r| r.get(0))?
        };
        if old.is_some() && kind == Kind::Wrap {
            self.read()
                .saved_envelope(a, id)?
                .context("missing repaired wrap")?;
        }
        self.adjust(a, signer, n, old.as_ref().map_or(0, |r| r.charge), charge)?;
        if self.state.trust.roster().is_known_device(signer) {
            let (set, key) = kind.key(id, hour)?;
            self.inclusion(a, n, set, key, true, origin)?;
        }
        // Share makes own wraps for right readers only. One that comes back
        // shows an older copy of the store, which can have missed a removal.
        if old.is_none()
            && let (Some(d), Some(s)) = (recipient, sender)
            && s == local
            && (!self.state.trust.rights(d, a).reads || signer == local && origin.is_some())
        {
            self.pending.given.insert(a);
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
            self.remember_names(&e, env, status, old.is_none())?;
            if old.is_none() {
                crate::tx::observe_sequence(self.tx, a, signer, e.sequence())?;
            }
            if status == Status::Admitted {
                let plain = plain.context("missing plaintext")?;
                if old.is_none() {
                    self.arriving_edit(&e, plain);
                }
                // A winner can have been erased while this version was
                // damaged. Let placement compare it with today's winner.
                self.project(e, plain)?;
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
            "SELECT count(*) FROM (SELECT 1 FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?) AND sender=(SELECT short FROM names WHERE id=?) AND key_id=(SELECT short FROM names WHERE id=?) AND status=3 LIMIT 2)",
            params![a.as_bytes(),sender.as_bytes(),key.as_bytes()],|r|read_u64(r,0))?;
        if waiting == 1 && self
            .tx
            .prepare(
                "SELECT 1 FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?) AND sender=(SELECT short FROM names WHERE id=?) AND key_id=(SELECT short FROM names WHERE id=?) AND kind=1 LIMIT 1",
            )?
            .exists(params![a.as_bytes(), sender.as_bytes(), key.as_bytes()])?
        {
            self.queue(JobKind::Wraps, Some(a), Some(sender))?;
        }
        Ok(())
    }

    pub(super) fn project(&mut self, e: VerifiedEntry, plain: &Plaintext) -> Result<()> {
        // Earlier children may have been skipped because their absent
        // parent was erased. A protected version can still be that parent.
        if e.feature() == FeatureLabel::App
            && e.has_erase()
            && self
                .state
                .erased(self.tx, e.audience(), e.signer(), e.event())?
        {
            self.pending.protected_arrivals.insert(e.audience());
        }
        let payload = match plain {
            Plaintext::Opened(bytes) => bytes.clone(),
            Plaintext::Unavailable => Vec::new(),
            Plaintext::KeyMissing => return Err(CommitError::Stale.into()),
        };
        let input = lalia_contract::AcceptedInput {
            chat: e.audience(),
            device: e.signer(),
            event_id: e.event(),
            author: lalia_proto::chat::author_of(self.state.trust.roster(), e.signer()),
            signed_time_ms: None,
            payload,
        };
        self.pending.entries.push(Projection {
            input,
            feature: e.feature(),
            sequence: e.sequence(),
            number: None,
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
