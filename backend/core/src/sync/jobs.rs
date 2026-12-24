//! Single durable page protocol. The caller can only supply the expected
//! position and external crypto results. The saved row owns every accumulator.
use super::*;
use crate::schema::read_u64;
use lalia_proto::ids::KeyId;
use lalia_proto::sender_keys::{PersistedKeyBook, SymmetricKey};
use lalia_proto::trust::{Control, Eligibility, EntryFacts, Hold, SyncScope, VerifiedEntry};
use lalia_proto::wire::decode;

pub(super) const K: usize = 1000;
// Bound the memory of an opening batch even when every envelope is B bytes.
pub(super) const OPEN: usize = 16;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Cause {
    Membership,
    Roster,
    StartupDamage,
}

#[derive(Debug, Default)]
pub struct Work {
    pub open: Vec<(EntryHash, SignedEnvelope)>,
    pub wraps: Vec<SignedEnvelope>,
    pub seal: Vec<(EventId, EntryHash)>,
}

fn read_job(r: &rusqlite::Row<'_>) -> Result<Job> {
    let a = r.get_ref(1)?.as_blob()?;
    let s = r.get_ref(2)?.as_blob()?;
    Ok(Job {
        position: Position {
            kind: r.get(0)?,
            audience: if a.is_empty() {
                None
            } else {
                Some(AudienceId::from_bytes(a.try_into()?))
            },
            signer: if s.is_empty() {
                None
            } else {
                Some(DeviceId::from_bytes(s.try_into()?))
            },
            generation: r.get(3)?,
            cursor: r.get(4)?,
        },
        partial: Charge {
            records: read_u64(r, 5)?,
            bytes: read_u64(r, 6)?,
        },
        proof: r
            .get::<_, Option<Vec<u8>>>(7)?
            .as_deref()
            .map(decode)
            .transpose()?,
        next: r
            .get::<_, Option<Vec<u8>>>(8)?
            .as_deref()
            .map(decode)
            .transpose()?,
    })
}

impl Position {
    pub(super) fn audience(&self) -> Result<AudienceId> {
        self.audience.context("missing job audience")
    }
    fn signer(&self) -> Result<DeviceId> {
        self.signer.context("missing job signer")
    }
}

struct Candidate {
    entry: VerifiedEntry,
    envelope: SignedEnvelope,
    old: Status,
    status: Status,
    charge: i64,
    received: i64,
}

#[derive(Default)]
struct Page {
    work: Work,
    candidates: Vec<Candidate>,
    cursor: Option<Vec<u8>>,
}

impl Read<'_> {
    pub fn job(
        &self,
        kind: JobKind,
        a: Option<AudienceId>,
        s: Option<DeviceId>,
    ) -> Result<Option<Job>> {
        let mut stmt = self.db.prepare(
            "SELECT kind,a,signer,generation,cursor,n,bytes,proof,next_proof
            FROM sync_jobs WHERE kind=? AND a=? AND signer=?",
        )?;
        let mut rows = stmt.query(params![
            kind as u8,
            a.as_ref().map_or(&[][..], |v| v.as_bytes()),
            s.as_ref().map_or(&[][..], |v| v.as_bytes())
        ])?;
        rows.next()?.map(read_job).transpose()
    }

    pub fn next_job(&self, after: i64) -> Result<Option<Job>> {
        Ok(self.job_page(after, 1)?.pop())
    }

    pub(crate) fn job_page(&self, after: i64, limit: i64) -> Result<Vec<Job>> {
        let mut stmt = self.db.prepare(
            "SELECT kind,a,signer,generation,cursor,n,bytes,proof,next_proof
            FROM sync_jobs WHERE generation>? ORDER BY generation LIMIT ?",
        )?;
        let mut rows = stmt.query([after, limit])?;
        let mut jobs = Vec::new();
        while let Some(r) = rows.next()? {
            jobs.push(read_job(r)?);
        }
        Ok(jobs)
    }

    pub fn ready(&self, a: AudienceId) -> Result<bool> {
        if self
            .db
            .prepare(
                "SELECT 1 FROM sync_jobs WHERE kind=1 AND a=?1
                 UNION ALL SELECT 1 FROM sync_jobs WHERE kind=7 AND a=?1 AND n>0 LIMIT 1",
            )?
            .exists([a.as_bytes()])?
        {
            return Ok(false);
        }
        // The enumeration cursor and its child blocker change in the same
        // transaction. An unrelated changed signer must never block A.
        let mut signer = Vec::new();
        loop {
            let row = self.db.query_row("SELECT signer,cursor FROM sync_jobs WHERE kind=0 AND a=X'' AND signer>? ORDER BY signer LIMIT 1",
                [&signer],|r|Ok((r.get::<_,Vec<u8>>(0)?,r.get::<_,Vec<u8>>(1)?))).optional()?;
            let Some((s, cursor)) = row else {
                return Ok(true);
            };
            if cursor.as_slice() < a.as_bytes().as_slice()
                && self
                    .db
                    .prepare("SELECT 1 FROM sync_records WHERE signer=? AND a=? LIMIT 1")?
                    .exists(params![s, a.as_bytes()])?
            {
                return Ok(false);
            }
            signer = s;
        }
    }

    pub fn work(&self, position: &Position) -> Result<Work> {
        if !self
            .job(position.kind, position.audience, position.signer)?
            .is_some_and(|job| job.position == *position)
        {
            return Err(CommitError::Stale.into());
        }
        Ok(self.external(position)?.work)
    }

    fn external(&self, p: &Position) -> Result<Page> {
        let mut page = Page::default();
        let (sql, limit) = match p.kind {
            JobKind::Share => anyhow::bail!("stage share work with Read::share"),
            JobKind::Seals => (
                "SELECT id FROM sync_records WHERE a=? AND signer=? AND status=1 AND id>? ORDER BY id LIMIT ?",
                K,
            ),
            JobKind::Recheck => (
                "SELECT id FROM sync_records WHERE a=? AND signer=? AND status>1 AND id>? ORDER BY id LIMIT ?",
                OPEN,
            ),
            JobKind::Wraps => (
                "SELECT id FROM sync_records WHERE a=? AND sender=? AND kind=1 AND id>? ORDER BY id LIMIT ?",
                OPEN,
            ),
            JobKind::Enumerate | JobKind::Inclusion | JobKind::Proof | JobKind::Recount => {
                return Ok(page);
            }
        };
        let a = p.audience()?;
        let signer = p.signer()?;
        let local = self.state.config.local;
        if p.kind == JobKind::Seals
            && !(self.trust().rights(local, a).writes
                && self.trust().can_seal(local, a, signer)
                && self.trust().needs_seal(a, signer))
        {
            return Ok(page);
        }
        if p.kind == JobKind::Wraps && !self.trust().rights(local, a).reads {
            return Ok(page);
        }
        let ids = self
            .db
            .prepare(sql)?
            .query_map(
                params![
                    a.as_bytes(),
                    signer.as_bytes(),
                    p.cursor,
                    i64::try_from(limit)?
                ],
                |r| Ok(EntryHash::from_bytes(r.get(0)?)),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.len() == limit {
            page.cursor = ids.last().map(|id| id.as_bytes().to_vec());
        }
        for id in ids {
            let row = self.record(a, id)?.context("missing work record")?;
            if row.damage.is_some() {
                continue;
            }
            let (envelope, facts) = row.checked(self.trust(), a, id, self.trust().body(a))?;
            if p.kind == JobKind::Wraps {
                let records::Facts::Control(c) = facts else {
                    anyhow::bail!("missing wrap metadata");
                };
                if self.trust().effective(&c)
                    && !self.installed(a, signer, row.key_id.context("missing wrap key")?)?
                {
                    page.work.wraps.push(envelope);
                }
                continue;
            }
            let records::Facts::Entry(entry) = facts else {
                anyhow::bail!("missing entry metadata");
            };
            ensure!(
                entry.id() == id && entry.signer() == signer,
                "wrong job entry"
            );
            if p.kind == JobKind::Seals {
                if self.trust().classify(&entry, EntryFacts::default())
                    == Eligibility::Held(Hold::Seal)
                    && !self.covered(&entry)?
                {
                    page.work.seal.push((entry.event(), id));
                }
                continue;
            }
            let (status, _) = self.classify(&entry, Some(row.status))?;
            if status == Status::Admitted {
                page.work.open.push((id, envelope.clone()));
            }
            if status != row.status {
                page.candidates.push(Candidate {
                    entry,
                    envelope,
                    old: row.status,
                    status,
                    charge: row.charge,
                    received: row.received_ms,
                });
            }
        }
        Ok(page)
    }
}

impl Batch<'_, '_> {
    pub(super) fn queue(
        &mut self,
        kind: JobKind,
        a: Option<AudienceId>,
        signer: Option<DeviceId>,
    ) -> Result<i64> {
        let generation = self.advance()?;
        self.tx.execute("INSERT INTO sync_jobs(kind,a,signer,generation,cursor) VALUES(?,?,?,?,X'')
            ON CONFLICT(kind,a,signer) DO UPDATE SET generation=excluded.generation,cursor=X'',n=iif(kind=7,n,0),bytes=0,proof=NULL,next_proof=NULL",
            params![kind as u8,a.as_ref().map_or(&[][..],|v|v.as_bytes()),signer.as_ref().map_or(&[][..],|v|v.as_bytes()),generation])?;
        self.effects.work = true;
        Ok(generation)
    }

    pub(super) fn authority_jobs(
        &mut self,
        a: AudienceId,
        before: &Trust,
        cause: Cause,
    ) -> Result<()> {
        let roster = cause != Cause::Membership;
        let local = self.state.config.local;
        let after = self.state.trust.clone();
        let old = before.rights(local, a);
        let new = after.rights(local, a);
        self.sharing_authority(a, before, cause == Cause::StartupDamage)?;
        if new.reads != old.reads {
            self.pending.access.push((a, new.reads));
        }
        let mut cursor = Vec::new();
        loop {
            let signer=self.tx.query_row("SELECT signer FROM sync_records WHERE a=? AND signer>? ORDER BY signer LIMIT 1",
                params![a.as_bytes(),cursor],|r|Ok(DeviceId::from_bytes(r.get(0)?))).optional()?;
            let Some(s) = signer else {
                break;
            };
            cursor = s.as_bytes().to_vec();
            let changed = before.needs_seal(a, s) != after.needs_seal(a, s);
            // On damaged startup the prior rights cannot be reconstructed.
            if (changed || cause == Cause::StartupDamage) && self.tx.prepare("SELECT 1 FROM sync_records WHERE a=? AND kind IN (1,2) AND signer=? LIMIT 1")?
                .exists(params![a.as_bytes(),s.as_bytes()])? {
                self.queue(JobKind::Recount,Some(a),Some(s))?;
            }
            if roster || old != new {
                if self
                    .tx
                    .prepare(
                        "SELECT 1 FROM sync_records INDEXED BY sync_recheck WHERE a=? AND signer=? AND status>1 LIMIT 1",
                    )?
                    .exists(params![a.as_bytes(), s.as_bytes()])?
                {
                    self.queue(JobKind::Recheck, Some(a), Some(s))?;
                }
                if self
                    .tx
                    .prepare(
                        "SELECT 1 FROM sync_records WHERE a=? AND signer=? AND status=1 LIMIT 1",
                    )?
                    .exists(params![a.as_bytes(), s.as_bytes()])?
                {
                    self.queue(JobKind::Seals, Some(a), Some(s))?;
                }
            }
        }
        if roster || old != new {
            let mut sender = Vec::new();
            loop {
                let next=self.tx.query_row("SELECT sender FROM sync_records WHERE a=? AND kind=1 AND sender>? ORDER BY sender LIMIT 1",
                    params![a.as_bytes(),sender],|r|Ok(DeviceId::from_bytes(r.get(0)?))).optional()?;
                let Some(s) = next else {
                    break;
                };
                self.queue(JobKind::Wraps, Some(a), Some(s))?;
                sender = s.as_bytes().to_vec();
            }
        }
        // room wakes every peer of a signer. Remove all obsolete marks
        // first, including those on later pages for the same signer.
        let mut cursor = None;
        loop {
            let waiting = self.read().waiting(a, cursor)?;
            for w in &waiting {
                if after.session(w.peer, a) != SyncScope::Full {
                    self.tx.execute(
                        "DELETE FROM sync_wait WHERE a=? AND signer=? AND peer=?",
                        params![a.as_bytes(), w.signer.as_bytes(), w.peer.as_bytes()],
                    )?;
                }
                cursor = Some((w.signer, w.peer));
            }
            if waiting.len() < K {
                break;
            }
        }
        let mut cursor = None;
        loop {
            let waiting = self.read().waiting(a, cursor)?;
            for w in &waiting {
                if before.needs_seal(a, w.signer)
                    && !after.needs_seal(a, w.signer)
                    && cursor.is_none_or(|(s, _)| s != w.signer)
                {
                    self.room(a, w.signer)?;
                }
                cursor = Some((w.signer, w.peer));
            }
            if waiting.len() < K {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn install(&mut self, book: &PersistedKeyBook) -> Result<()> {
        let mut old = crate::store::key_book(self.tx)?
            .keys
            .into_iter()
            .map(|k| ((k.audience_id, k.sender_device, k.key_id), k.is_outbound))
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut changed = BTreeSet::new();
        let mut outbound = BTreeSet::new();
        for key in &book.keys {
            let (a, s, k) = (key.audience_id, key.sender_device, key.key_id);
            ensure!(
                SymmetricKey::from_bytes(*key.key_bytes).key_id() == k,
                "key id mismatch"
            );
            if key.is_outbound {
                ensure!(
                    s == self.state.config.local && outbound.insert(a),
                    "invalid outbound key"
                );
            }
            if let Some(was_outbound) = old.remove(&(a, s, k)) {
                ensure!(was_outbound || !key.is_outbound, "retired outbound key");
                continue;
            }
            ensure!(
                self.state.trust.rights(self.state.config.local, a).reads,
                "key without read access"
            );
            self.tx.execute(
                "INSERT INTO sync_installed(a,sender,key_id) VALUES(?,?,?)",
                params![a.as_bytes(), s.as_bytes(), k.as_bytes()],
            )?;
            self.pending.share.insert(a);
            if self.awaits(a, s, k)? {
                changed.insert((a, s));
            }
        }
        for (a, s, k) in old.into_keys() {
            self.pending.share.insert(a);
            self.tx.execute(
                "DELETE FROM sync_installed WHERE a=? AND sender=? AND key_id=?",
                params![a.as_bytes(), s.as_bytes(), k.as_bytes()],
            )?;
            // The wraps were read while this key was still here.
            if self.awaits(a, s, k)? {
                self.queue(JobKind::Wraps, Some(a), Some(s))?;
            }
        }
        for (a, s) in changed {
            self.queue(JobKind::Recheck, Some(a), Some(s))?;
        }
        Ok(())
    }

    fn awaits(&self, a: AudienceId, sender: DeviceId, key: KeyId) -> Result<bool> {
        Ok(self
            .tx
            .prepare(
                "SELECT 1 FROM sync_records WHERE a=? AND sender=? AND key_id=? AND status=3 LIMIT 1",
            )?
            .exists(params![a.as_bytes(), sender.as_bytes(), key.as_bytes()])?)
    }

    pub(super) fn page(
        &mut self,
        p: &Position,
        opened: &[Opened],
        seal: Option<&(SignedEnvelope, i64)>,
        plan: &TxPlan,
        changes: &mut Changes,
    ) -> Result<()> {
        let Some(mut job) = self
            .read()
            .job(p.kind, p.audience, p.signer)?
            .filter(|j| j.position == *p)
        else {
            self.pending.skip = true;
            return Ok(());
        };
        ensure!(
            opened.is_empty() || p.kind == JobKind::Recheck,
            "unexpected openings"
        );
        ensure!(
            seal.is_none() || p.kind == JobKind::Seals,
            "unexpected seal"
        );
        ensure!(
            plan.key_book.is_none() || p.kind == JobKind::Wraps,
            "unexpected key book"
        );
        let next = match p.kind {
            JobKind::Share => anyhow::bail!("commit share work with Action::Share"),
            JobKind::Enumerate => {
                let signer = p.signer()?;
                let next = self
                    .tx
                    .query_row(
                        "SELECT a FROM sync_records WHERE signer=? AND a>? ORDER BY a LIMIT 1",
                        params![signer.as_bytes(), p.cursor],
                        |r| Ok(AudienceId::from_bytes(r.get(0)?)),
                    )
                    .optional()?;
                if let Some(a) = next {
                    self.queue(JobKind::Inclusion, Some(a), Some(signer))?;
                }
                next.map(|a| a.as_bytes().to_vec())
            }
            JobKind::Inclusion | JobKind::Recount => self.metadata_page(p, &mut job.partial)?,
            JobKind::Proof => {
                let a = p.audience()?;
                let cut = job.proof.context("missing proof")?.cut;
                let after = if p.cursor.is_empty() {
                    0
                } else {
                    i64::from_be_bytes(p.cursor.as_slice().try_into()?)
                };
                let rows=self.tx.prepare("SELECT seq,id FROM sync_records WHERE a=? AND own=1 AND delivered=0 AND seq>? AND seq<=? ORDER BY seq LIMIT 1000")?
                    .query_map(params![a.as_bytes(),after,cut],|r|Ok((r.get::<_,i64>(0)?,EntryHash::from_bytes(r.get(1)?))))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                for &(_, id) in &rows {
                    self.credit(a, id, changes)?;
                }
                rows.get(K - 1).map(|(seq, _)| seq.to_be_bytes().to_vec())
            }
            JobKind::Recheck | JobKind::Seals | JobKind::Wraps => {
                let page = self.read().external(p)?;
                let a = p.audience()?;
                let s = p.signer()?;
                if !page.work.seal.is_empty() || seal.is_some() {
                    let (env, received) = seal.ok_or(CommitError::Stale)?;
                    let c = self.state.trust.control(a, env).map_err(invalid)?;
                    if !matches!(c.body(),Control::Seal(body) if c.signer()==self.state.config.local &&
                        body.revoked_device==s && body.sealed_entries==page.work.seal)
                    {
                        return Err(CommitError::Stale.into());
                    }
                    ensure!(
                        self.record(a, env, None, None, *received)? == Outcome::Stored,
                        "local seal refused"
                    );
                }
                let mut results = opened.iter();
                for candidate in page.candidates {
                    let Candidate {
                        entry,
                        envelope,
                        old,
                        status,
                        charge,
                        received,
                    } = candidate;
                    let id = entry.id();
                    let unavailable = if status == Status::Admitted {
                        let result = results.next().ok_or(CommitError::Stale)?;
                        if result.id != id
                            || blake3::hash(envelope.as_bytes()).as_bytes() != &result.raw_hash
                        {
                            return Err(CommitError::Stale.into());
                        }
                        records::validate_plain(&result.plaintext, true)?;
                        self.project(entry, &result.plaintext, received, None)?;
                        matches!(result.plaintext, Plaintext::Unavailable)
                    } else {
                        false
                    };
                    let new = if status == Status::HeldSeal {
                        i64::try_from(lalia_proto::seal::signed_content_len(&envelope))?
                    } else {
                        0
                    };
                    self.adjust(a, s, id, charge, new)?;
                    self.tx.execute("UPDATE sync_records SET status=?,unavailable=?,charge=? WHERE a=? AND id=?",
                        params![status as u8,unavailable,new,a.as_bytes(),id.as_bytes()])?;
                    if status == Status::Key && old != Status::Key {
                        self.check_wraps(a, s, entry.key_id())?;
                    }
                }
                if results.next().is_some() {
                    return Err(CommitError::Stale.into());
                }
                page.cursor
            }
        };
        self.finish(job, next)
    }

    pub(super) fn finish(&mut self, job: Job, next: Option<Vec<u8>>) -> Result<()> {
        let p = &job.position;
        if let Some(cursor) = next {
            self.tx.execute(
                "UPDATE sync_jobs SET cursor=?,n=?,bytes=? WHERE generation=?",
                params![
                    cursor,
                    i64::try_from(job.partial.records)?,
                    i64::try_from(job.partial.bytes)?,
                    p.generation
                ],
            )?;
            self.effects.work = true;
        } else {
            ensure!(
                self.tx
                    .execute("DELETE FROM sync_jobs WHERE generation=?", [p.generation])?
                    == 1,
                "stale completion"
            );
            match p.kind {
                JobKind::Share if job.partial.records == 0 => {}
                JobKind::Inclusion | JobKind::Share => {
                    let a = p.audience()?;
                    if self.read().ready(a)? {
                        self.effects.ready.insert(a);
                    }
                }
                JobKind::Recount => {
                    self.save_charge(p.audience()?, p.signer()?, job.partial)?;
                    self.room(p.audience()?, p.signer()?)?;
                }
                JobKind::Proof => {
                    if let Some(next) = job.next {
                        self.begin_proof(next)?;
                    }
                }
                JobKind::Enumerate | JobKind::Wraps | JobKind::Seals | JobKind::Recheck => {}
            }
        }
        Ok(())
    }

    fn metadata_page(&mut self, p: &Position, partial: &mut Charge) -> Result<Option<Vec<u8>>> {
        let a = p.audience()?;
        let s = p.signer()?;
        let listed = self.state.trust.roster().is_known_device(s);
        let charged = self.state.trust.needs_seal(a, s);
        let rows = self
            .tx
            .prepare(
                "SELECT id,kind,hour,damage IS NOT NULL,seq IS NOT NULL,charge,size
            FROM sync_records WHERE signer=? AND a=? AND id>? ORDER BY id LIMIT 1000",
            )?
            .query_map(params![s.as_bytes(), a.as_bytes(), p.cursor], |r| {
                Ok((
                    EntryHash::from_bytes(r.get(0)?),
                    r.get::<_, Kind>(1)?,
                    r.get(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, bool>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for &(id, kind, hour, damaged, included, old, size) in &rows {
            if p.kind == JobKind::Inclusion {
                let include = listed && !damaged;
                if include != included {
                    let (set, key) = kind.key(id, records::saved_hour(hour)?)?;
                    self.inclusion(a, set, key, include, None)?;
                }
            } else {
                let charge = match kind {
                    Kind::Entry => old,
                    Kind::Wrap | Kind::Seal => {
                        if charged {
                            size
                        } else {
                            0
                        }
                    }
                    Kind::Attestation | Kind::Left => 0,
                };
                if charge != old {
                    self.tx.execute(
                        "UPDATE sync_records SET charge=? WHERE a=? AND id=?",
                        params![charge, a.as_bytes(), id.as_bytes()],
                    )?;
                }
                if charge > 0 {
                    partial.records = partial.records.checked_add(1).context("recount overflow")?;
                    partial.bytes = partial
                        .bytes
                        .checked_add(u64::try_from(charge)?)
                        .context("recount overflow")?;
                }
            }
        }
        Ok(rows.get(K - 1).map(|row| row.0.as_bytes().to_vec()))
    }
}
