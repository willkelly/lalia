//! Sharing policy and the durable reader × installed-key walk.
use super::*;
use lalia_proto::ids::KeyId;
use lalia_proto::sender_keys::PersistedKeyBook;
use lalia_proto::trust::{Control, Readers, Witnessed};
use lalia_proto::wire::{decode, encode};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Confirmation {
    Saved,
    AlreadyReached,
    Refused,
}

/// Keep just this part of the committed book in memory. Reading a page must
/// not decode the history of installed keys.
#[derive(Clone, Default, Eq, PartialEq)]
pub(super) struct Policy(Witnessed);

impl From<PersistedKeyBook> for Policy {
    fn from(book: PersistedKeyBook) -> Self {
        let devices = |saved: Option<Vec<_>>| saved.into_iter().flatten().collect();
        Self(Witnessed {
            confirmed: book
                .confirmed_private_devices
                .into_iter()
                .flatten()
                .collect(),
            removed: devices(book.revoked_approvals),
            refused: devices(book.refused_approvals),
        })
    }
}

impl Read<'_> {
    pub fn readers(&self, a: AudienceId) -> Result<Readers> {
        self.trust()
            .readers(a, &self.state.policy.0, |from, to| self.edge(a, from, to))
    }

    fn edge(&self, a: AudienceId, from: DeviceId, to: DeviceId) -> Result<bool> {
        let trust = self.trust();
        if !trust.wrap_roles(a, from, from, to) {
            return Ok(false);
        }
        let check = |id| -> Result<bool> {
            self.saved_envelope(a, id)?.context("missing wrap edge")?;
            Ok(true)
        };
        // Seek once for the common cases (no edge, or effective first
        // sender). In Personal even an unlisted sender can be effective;
        // each rejected sender is a listed device.
        let mut after = Vec::new();
        let mut stmt = self.db.prepare(
            "SELECT (SELECT id FROM names WHERE short=sender),id FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?) AND signer=(SELECT short FROM names WHERE id=?) AND recipient=(SELECT short FROM names WHERE id=?)
             AND sender>ifnull((SELECT short FROM names WHERE id=?),0) AND kind=1 AND damage IS NULL ORDER BY sender,id LIMIT 1",
        )?;
        while let Some((s, id)) = stmt
            .query_row(
                params![a.as_bytes(), from.as_bytes(), to.as_bytes(), after],
                signer_id,
            )
            .optional()?
        {
            if trust.wrap_roles(a, from, s, to) {
                return check(id);
            }
            if a.is_personal_id() {
                after = s.as_bytes().to_vec();
                continue;
            }
            // In a DM only listed member devices can supply the edge.
            // Skip arbitrarily many invented sender ids by exact seeks.
            let mut exact = self.db.prepare(
                "SELECT id FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?) AND signer=(SELECT short FROM names WHERE id=?) AND recipient=(SELECT short FROM names WHERE id=?)
                 AND sender=(SELECT short FROM names WHERE id=?) AND kind=1 AND damage IS NULL ORDER BY id LIMIT 1",
            )?;
            for sender in trust.roster().known_devices() {
                if sender != s
                    && trust.wrap_roles(a, from, sender, to)
                    && let Some(id) = exact
                        .query_row(
                            params![
                                a.as_bytes(),
                                from.as_bytes(),
                                to.as_bytes(),
                                sender.as_bytes()
                            ],
                            |r| Ok(EntryHash::from_bytes(r.get(0)?)),
                        )
                        .optional()?
                {
                    return check(id);
                }
            }
            break;
        }
        Ok(false)
    }
}

fn signer_id(r: &rusqlite::Row<'_>) -> rusqlite::Result<(DeviceId, EntryHash)> {
    Ok((
        DeviceId::from_bytes(r.get(0)?),
        EntryHash::from_bytes(r.get(1)?),
    ))
}

impl Batch<'_, '_> {
    pub(super) fn sharing_authority(
        &mut self,
        a: AudienceId,
        before: &Trust,
        startup: bool,
    ) -> Result<()> {
        let after = &self.state.trust;
        let local = self.state.config.local;
        let old = before.roster();
        let new = after.roster();
        let mut changed = startup;
        if startup && !after.rights(local, a).reads {
            self.pending.retire.insert(a);
        }
        for d in old.known_devices().into_iter().chain(
            new.known_devices()
                .into_iter()
                .filter(|&d| !old.is_known_device(d)),
        ) {
            let was = before.rights(d, a);
            let now = after.rights(d, a);
            if was.reads && !now.reads {
                self.pending.retire.insert(a);
                changed = true;
            }
            changed |= was.reads != now.reads
                || was.writes != now.writes
                || (now.reads
                    && (old.device_enc_key(d) != new.device_enc_key(d)
                        || old.device_owner(d) != new.device_owner(d)
                        || old.device_provenance(d) != new.device_provenance(d)));
            // A historical signer or key sender need not be a reader.
            // Test the two roles independently with the local writer as
            // the other endpoint; only saved facts can be affected.
            let exists = |sql: &'static str| {
                self.tx
                    .prepare(sql)?
                    .exists(params![a.as_bytes(), d.as_bytes()])
            };
            let signs = |t: &Trust| {
                (
                    t.wrap_roles(a, d, local, local),
                    t.covers(a, d, local, local),
                )
            };
            let signed = || {
                exists(
                    "SELECT 1 FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?) AND signer=(SELECT short FROM names WHERE id=?) AND kind=1 LIMIT 1",
                )
            };
            // A full peer refuses these wraps now. Nothing that they open
            // may go there before the wraps of this device.
            if signs(before).1 && !signs(after).1 && signed()? {
                self.pending.lost.insert(a);
                changed = true;
            }
            if changed {
                continue;
            }
            let sender_changed =
                before.wrap_roles(a, local, d, local) != after.wrap_roles(a, local, d, local);
            changed = ((sender_changed || old.is_known_device(d) != new.is_known_device(d))
                && exists("SELECT 1 FROM sync_installed WHERE a=? AND sender=? LIMIT 1")?)
                || (sender_changed
                    && exists(
                        "SELECT 1 FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?) AND sender=(SELECT short FROM names WHERE id=?) AND kind=1 LIMIT 1",
                    )?)
                || (signs(before) != signs(after) && signed()?);
        }
        if changed {
            self.pending.share.insert(a);
        }
        Ok(())
    }

    pub(super) fn witness(&mut self, before: &Trust) {
        let after = self.state.trust.roster();
        let policy = Arc::make_mut(&mut self.state.policy);
        policy.0.roster(before.roster(), after);
    }

    pub(super) fn seed(&mut self, trust: &Trust, a: AudienceId) {
        let Policy(seen) = Arc::make_mut(&mut self.state.policy);
        for d in trust.first_devices(a) {
            // One that was removed and is back needs a click.
            if !seen.removed.contains(&d) || !trust.roster().is_device_active(d) {
                seen.confirmed.insert((a, d));
            }
        }
    }

    pub(super) fn confirm(&mut self, a: AudienceId, d: DeviceId) -> Result<()> {
        let trust = &self.state.trust;
        let result = if !a.is_dm_or_personal()
            || !trust.rights(self.state.config.local, a).writes
            || !trust.rights(d, a).reads
        {
            Confirmation::Refused
        } else if !self.read().readers(a)?.waiting.contains(&d) {
            Confirmation::AlreadyReached
        } else {
            Arc::make_mut(&mut self.state.policy)
                .0
                .confirmed
                .insert((a, d));
            self.pending.share.insert(a);
            Confirmation::Saved
        };
        self.pending.skip = result != Confirmation::Saved;
        self.effects.confirmation = Some(result);
        Ok(())
    }

    pub(super) fn finish_sharing(
        &mut self,
        before: &State,
        staged: Option<&PersistedKeyBook>,
    ) -> Result<()> {
        if let Some((a, waiting)) = self.pending.waiting.take()
            && self.read().readers(a)?.waiting != waiting
        {
            self.pending.channels_changed = true;
            self.pending.share.insert(a);
        }
        for a in std::mem::take(&mut self.pending.share) {
            self.queue(JobKind::Share, Some(a), None)?;
        }
        // Until this job has signed the lost wraps again, a new session
        // could send a post without its key.
        for a in std::mem::take(&mut self.pending.lost) {
            self.tx.execute(
                "UPDATE sync_jobs SET n=1 WHERE kind=7 AND a=?",
                [a.as_bytes()],
            )?;
        }
        // A chat can wait for Share, but none waits for seals.
        for (a, s) in std::mem::take(&mut self.pending.seals) {
            self.queue(JobKind::Seals, Some(a), Some(s))?;
        }
        for a in std::mem::take(&mut self.pending.given) {
            if self.given_away(a)? {
                self.pending.retire.insert(a);
            }
        }
        let Policy(seen) = &*self.state.policy;
        if staged.is_none() && self.pending.retire.is_empty() && self.state.policy == before.policy
        {
            return Ok(());
        }
        // Stagers supply keys only. They cannot forget a removal or
        // turn a transient reachability decision into a permanent click.
        let mut book = match staged {
            Some(book) => book.clone(),
            None => crate::store::key_book(self.tx)?,
        };
        for key in &mut book.keys {
            if self.pending.retire.contains(&key.audience_id)
                && key.sender_device == self.state.config.local
            {
                key.is_outbound = false;
            }
        }
        book.confirmed_private_devices = Some(seen.confirmed.iter().copied().collect());
        book.revoked_approvals = Some(seen.removed.iter().copied().collect());
        book.refused_approvals = Some(seen.refused.iter().copied().collect());
        crate::tx::save_key_book(self.tx, &book)?;
        self.effects.key_book_changed = true;
        self.state.keys = KeyBase::of(&book);
        Ok(())
    }

    /// Whether somebody has the own sending key who may not read what comes
    /// next. Everybody's wraps count. In a private chat a friend may have
    /// confirmed a device that still waits here, so who is confirmed counts
    /// for own wraps only. A damaged wrap still tells.
    fn given_away(&self, a: AudienceId) -> Result<bool> {
        let local = self.state.config.local;
        let book = crate::store::key_book(self.tx)?;
        let mut keys = book.keys.iter();
        let Some(key) = keys.find(|k| k.audience_id == a && k.is_outbound) else {
            return Ok(false);
        };
        let eligible = self.read().readers(a)?.eligible;
        let mut stmt = self.tx.prepare(
            "SELECT s.id,d.id FROM sync_records r INDEXED BY sync_wraps
             JOIN names s ON s.short=r.signer JOIN names d ON d.short=r.recipient
             WHERE a=(SELECT short FROM names WHERE id=?) AND sender=(SELECT short FROM names WHERE id=?)
             AND key_id=(SELECT short FROM names WHERE id=?) AND kind=1",
        )?;
        let mut rows = stmt.query(params![
            a.as_bytes(),
            local.as_bytes(),
            key.key_id.as_bytes()
        ])?;
        while let Some(r) = rows.next()? {
            let by = DeviceId::from_bytes(r.get(0)?);
            let to = DeviceId::from_bytes(r.get(1)?);
            if !self.state.trust.rights(to, a).reads || (by == local && !eligible.contains(&to)) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Reader, key sender and key id, in page order.
pub type Need = (DeviceId, DeviceId, KeyId);

#[derive(Debug)]
pub struct SharePage {
    pub(super) position: Position,
    trust: Arc<Trust>,
    keys: KeyBase,
    pub missing: Vec<Need>,
    /// Reader visits, installed key rows and signer rows examined by this walk.
    pub examined: usize,
    /// Proposed pause inside a tuple, including the last signer examined.
    pub partial: Option<(Need, DeviceId)>,
}

/// No key: start this reader. Key alone: passed. Key and signer: continue
/// coverage of this exact key strictly after the signer.
#[derive(Encode, Decode)]
#[cbor(map)]
pub(crate) struct Cursor {
    #[n(0)]
    reader: DeviceId,
    #[n(1)]
    key: Option<(DeviceId, KeyId)>,
    #[n(2)]
    signer: Option<DeviceId>,
}

impl Cursor {
    fn start(reader: DeviceId) -> Self {
        Self {
            reader,
            key: None,
            signer: None,
        }
    }

    pub(crate) fn partial(&self) -> Option<(Need, DeviceId)> {
        let (s, k) = self.key?;
        Some(((self.reader, s, k), self.signer?))
    }
}

impl Position {
    /// None until the walk has saved a cursor. Only for Share jobs.
    pub(crate) fn share_cursor(&self) -> Result<Option<Cursor>> {
        if self.cursor.is_empty() {
            return Ok(None);
        }
        Ok(Some(decode(&self.cursor)?))
    }
}

struct Walk {
    job: Job,
    missing: Vec<Need>,
    next: Option<Cursor>,
    examined: usize,
}

impl Read<'_> {
    pub fn share(&self, p: &Position) -> Result<SharePage> {
        let walk = self.share_page(p)?;
        Ok(SharePage {
            position: p.clone(),
            trust: self.state.trust.clone(),
            keys: self.key_base(),
            missing: walk.missing,
            examined: walk.examined,
            partial: walk.next.as_ref().and_then(Cursor::partial),
        })
    }

    fn share_page(&self, p: &Position) -> Result<Walk> {
        let a = p.audience()?;
        let job = self
            .job(JobKind::Share, Some(a), None)?
            .filter(|j| j.position == *p)
            .ok_or(CommitError::Stale)?;
        let mut walk = Walk {
            job,
            missing: Vec::new(),
            next: None,
            examined: 0,
        };
        let local = self.state.config.local;
        if !self.trust().rights(local, a).writes {
            return Ok(walk);
        }
        let readers = self.readers(a)?;
        let mut cursor = p
            .share_cursor()?
            .unwrap_or_else(|| Cursor::start(DeviceId::from_bytes([0; DeviceId::LEN])));
        let mut keys = self.db.prepare(
            "SELECT sender,key_id FROM sync_installed WHERE a=? AND (sender,key_id)>(?,?)
             ORDER BY sender,key_id LIMIT 1",
        )?;
        let mut coverage = self.db.prepare(
            "SELECT s.id FROM sync_records r INDEXED BY sync_coverage CROSS JOIN names s ON s.short=r.signer
             WHERE a=(SELECT short FROM names WHERE id=?) AND recipient=(SELECT short FROM names WHERE id=?) AND sender=(SELECT short FROM names WHERE id=?) AND key_id=(SELECT short FROM names WHERE id=?)
             AND s.id>? AND kind=1 AND damage IS NULL ORDER BY s.id LIMIT 1",
        )?;
        // An empty seek ends a reader or tuple and consumes no row.
        for &d in readers.eligible.range(cursor.reader..) {
            walk.examined += 1;
            if cursor.reader != d {
                cursor = Cursor::start(d);
            }
            loop {
                // Reserve a probe to start coverage whenever we seek a key.
                if walk.examined >= jobs::K - 1 || walk.missing.len() == lalia_proto::sync::T {
                    walk.next = Some(cursor);
                    return Ok(walk);
                }
                if cursor.signer.is_none() {
                    let (s, k) = cursor
                        .key
                        .as_ref()
                        .map_or((&[][..], &[][..]), |(s, k)| (s.as_bytes(), k.as_bytes()));
                    cursor.key = keys
                        .query_row(params![a.as_bytes(), s, k], |r| {
                            Ok((
                                DeviceId::from_bytes(r.get(0)?),
                                KeyId::from_bytes(r.get(1)?),
                            ))
                        })
                        .optional()?;
                    walk.examined += usize::from(cursor.key.is_some());
                }
                let Some((s, k)) = cursor.key else { break };
                if self.trust().roster().is_known_device(s)
                    && self.trust().wrap_roles(a, local, s, d)
                {
                    self.coverage(&mut coverage, a, (d, s, k), &mut cursor.signer, &mut walk)?;
                } else {
                    cursor.signer = None;
                }
            }
        }
        Ok(walk)
    }

    fn coverage(
        &self,
        stmt: &mut crate::db::Statement<'_>,
        a: AudienceId,
        need: Need,
        signer: &mut Option<DeviceId>,
        walk: &mut Walk,
    ) -> Result<()> {
        let (d, s, k) = need;
        let (audience, reader, sender) = (a.as_bytes(), d.as_bytes(), s.as_bytes());
        while walk.examined < jobs::K {
            let after = signer.as_ref().map_or(&[][..], |v| v.as_bytes());
            let row = stmt
                .query_row(
                    params![audience, reader, sender, k.as_bytes(), after],
                    |r| Ok(DeviceId::from_bytes(r.get(0)?)),
                )
                .optional()?;
            let Some(wrapper) = row else {
                walk.missing.push(need);
                *signer = None;
                break;
            };
            walk.examined += 1;
            if self.trust().covers(a, wrapper, s, d) {
                *signer = None;
                break;
            }
            *signer = Some(wrapper);
        }
        Ok(())
    }
}

impl Batch<'_, '_> {
    /// This wrap can reach a new reader. It covers its tuple only if others
    /// need not sign it as well.
    pub(super) fn wrap_added(
        &mut self,
        a: AudienceId,
        signer: DeviceId,
        (d, s, k): Need,
    ) -> Result<()> {
        if a.is_dm_or_personal() && self.pending.waiting.is_none() {
            self.pending.waiting = Some((a, self.read().readers(a)?.waiting));
        }
        if self.state.trust.covers(a, signer, s, d)
            && let Some(job) = self.read().job(JobKind::Share, Some(a), None)?
            && let Some(mut cursor) = job.position.share_cursor()?
            && cursor.signer.is_some()
            && cursor.reader == d
            && cursor.key == Some((s, k))
        {
            cursor.signer = None;
            self.finish(job, Some(encode(&cursor)?))?;
        }
        Ok(())
    }

    fn signed_need(&self, a: AudienceId, env: &SignedEnvelope) -> Result<Need> {
        let control = self.state.trust.control(a, env).map_err(invalid)?;
        let Control::Wrap(w) = control.body() else {
            anyhow::bail!("expected wrap")
        };
        ensure!(
            control.signer() == self.state.config.local && self.state.trust.effective(&control),
            "unauthorized staged wrap"
        );
        Ok((w.recipient_device, w.sender_device, w.key_id))
    }

    pub(super) fn commit_share(
        &mut self,
        page: &SharePage,
        wraps: &[SignedEnvelope],
    ) -> Result<()> {
        if !Arc::ptr_eq(&self.state.trust, &page.trust)
            || !Arc::ptr_eq(&self.state.keys.0, &page.keys.0)
        {
            return Err(CommitError::Stale.into());
        }
        let Walk {
            job, missing, next, ..
        } = self.read().share_page(&page.position)?;
        if missing != page.missing || missing.len() != wraps.len() {
            return Err(CommitError::Stale.into());
        }
        let a = page.position.audience()?;
        for (need, env) in missing.into_iter().zip(wraps) {
            ensure!(self.signed_need(a, env)? == need, "wrong share wrap");
            ensure!(
                self.record(a, env, None, None)? == Outcome::Stored,
                "share refused"
            );
        }
        self.finish(job, next.as_ref().map(encode).transpose()?)
    }

    pub(super) fn command_wraps(
        &mut self,
        a: AudienceId,
        env: &SignedEnvelope,
        plan: &TxPlan,
    ) -> Result<()> {
        let sender = self.state.config.local;
        let key = self.state.trust.entry(a, env).map_err(invalid)?.key_id();
        let current;
        let book = if let Some(book) = &plan.key_book {
            book
        } else {
            current = crate::store::key_book(self.tx)?;
            &current
        };
        ensure!(
            book.keys.iter().any(|k| k.is_outbound
                && k.audience_id == a
                && k.sender_device == sender
                && k.key_id == key),
            "command requires the outbound key"
        );
        // Stage with Read::readers under the same writer lock, or restage
        // if the eligible set has changed by the time the command commits.
        let mut targets = if self.read().installed(a, sender, key)? {
            BTreeSet::new()
        } else {
            self.read().readers(a)?.eligible
        };
        for (audience, raw) in &plan.shared_records {
            let wrap = SignedEnvelope::from_bytes(raw)?;
            let (d, s, k) = self.signed_need(a, &wrap)?;
            ensure!(
                *audience == a && (s, k) == (sender, key),
                "wrong staged wrap"
            );
            if !targets.remove(&d) {
                return Err(CommitError::Stale.into());
            }
            ensure!(
                self.record(a, &wrap, None, None)? == Outcome::Stored,
                "command wrap refused"
            );
        }
        if !targets.is_empty() {
            return Err(CommitError::Stale.into());
        }
        Ok(())
    }
}
