//! A name becomes permanent when its signed entry first counts here.
//! It can precede the target, its key, and even the device's first listing.
use super::*;
use crate::names;
use lalia_proto::ids::MemberId;
use lalia_proto::sync_gate::Erase;
use lalia_proto::trust::VerifiedEntry;

type Names = BTreeSet<(DeviceId, EventId)>;

impl CoreStore {
    /// Finish inspection before any observer or connection can use this
    /// store. Each page commits its cursor with the names it discovers.
    pub(crate) fn upgrade_erases(&mut self) -> Result<()> {
        while let Some(job) = self.sync()?.job(JobKind::InspectErases, None, None)? {
            let page = Action::Page {
                position: job.position,
                opened: Vec::new(),
                seal: None,
            };
            let result = self.commit_tx_plan(&TxPlan {
                sync: Some(page),
                ..TxPlan::default()
            })?;
            ensure!(result.applied, "lost upgrade cursor");
        }
        Ok(())
    }
}

pub(crate) fn erasing(db: &Connection, a: AudienceId) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sync_jobs WHERE kind=8 AND a=? AND signer=X''")?
        .exists([a.as_bytes()])?)
}

impl State {
    pub(crate) fn erased(
        &self,
        db: &Connection,
        a: AudienceId,
        d: DeviceId,
        e: EventId,
    ) -> Result<bool> {
        erased_by_owner(db, &self.trust, a, d, e)
    }
}

impl Read<'_> {
    /// An erased record is not only missing: its author's erase took effect
    /// here, and no version is left. One with key 12 stays and is shown, and
    /// a damaged one can still turn out to have it.
    pub fn erased(&self, a: AudienceId, d: DeviceId, e: EventId) -> Result<bool> {
        Ok(self.state.erased(self.db, a, d, e)?
            && !erasing(self.db, a)?
            && records::winner(self.db, a, d, e)?.is_none()
            && !self
                .db
                .prepare(
                    "SELECT 1 FROM sync_records INDEXED BY sync_other_versions
                     WHERE a=(SELECT short FROM names WHERE id=?)
                       AND signer=(SELECT short FROM names WHERE id=?) AND event=? AND kind=0
                       AND (status>1 OR damage IS NOT NULL OR displaced IS NOT NULL)",
                )?
                .exists(params![a.as_bytes(), d.as_bytes(), e.as_bytes()])?)
    }
}

pub(super) fn erased_by_owner(
    db: &Connection,
    trust: &Trust,
    a: AudienceId,
    d: DeviceId,
    e: EventId,
) -> Result<bool> {
    let roster = trust.roster();
    let Some(owner) = roster
        .device_owner(d)
        .filter(|_| !roster.is_bridge_device(d))
    else {
        return Ok(false);
    };
    Ok(db
        .prepare(
            "SELECT 1 FROM sync_erased WHERE a=(SELECT short FROM names WHERE id=?)
            AND device=(SELECT short FROM names WHERE id=?) AND event=?
            AND member=(SELECT short FROM names WHERE id=?)",
        )?
        .exists(params![
            a.as_bytes(),
            d.as_bytes(),
            e.as_bytes(),
            owner.as_bytes()
        ])?)
}

impl Batch<'_, '_> {
    pub(super) fn inspect_erases(
        &mut self,
        p: &Position,
        changes: &mut Changes,
    ) -> Result<Option<Vec<u8>>> {
        // A displaced protected version may be hundreds of originals
        // beyond the erase. Decide all the originals before removing any
        // winners. Negative cursors count removal pages after the scan.
        let after = p.after()?;
        if after < 0 {
            let chat = self
                .tx
                .query_row(
                    "SELECT a FROM sync_erased INDEXED BY sync_erasing WHERE pending=1 LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(chat) = chat else { return Ok(None) };
            self.remove_pending(
                AudienceId::from_bytes(names::fixed(self.tx, chat)?),
                changes,
            )?;
            return Ok(Some(
                after
                    .checked_sub(1)
                    .context("upgrade cursor exhausted")?
                    .to_be_bytes()
                    .to_vec(),
            ));
        }
        let rows = self
            .tx
            .prepare(
                "SELECT record_no,a FROM sync_records WHERE record_no>? AND kind=0
             AND (raw IS NOT NULL OR displaced=2) ORDER BY record_no LIMIT 256",
            )?
            .query_map([after], |r| Ok((r.get::<_, i64>(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for &(n, short) in &rows {
            let a = AudienceId::from_bytes(names::fixed(self.tx, short)?);
            let row = Record::read(self.tx, n)?.context("missing saved original")?;
            if row.damage.is_none() {
                let trust = &self.state.trust;
                match row.check_original(trust, a, row.id, trust.body(a), true) {
                    Ok((env, records::Facts::Entry(entry))) => {
                        self.tx.execute(
                            "UPDATE sync_records SET has_erase=?,
                             displaced=iif(displaced=2 AND NOT ?,1,displaced) WHERE record_no=?",
                            params![entry.has_erase(), entry.feature() == FeatureLabel::Page, n],
                        )?;
                        self.remember_names(&entry, &env, row.status, false)?;
                    }
                    Ok(_) => anyhow::bail!("expected saved entry"),
                    Err(error) => self.damage(error.downcast::<Damaged>()?, changes)?,
                }
            }
        }
        let next = rows.last().map_or(-1, |&(n, _)| n);
        Ok(Some(next.to_be_bytes().to_vec()))
    }

    pub(super) fn remember_names(
        &mut self,
        entry: &VerifiedEntry,
        env: &SignedEnvelope,
        status: Status,
        arrival: bool,
    ) -> Result<()> {
        if !entry.has_erase() || status == Status::HeldSeal {
            return Ok(());
        }
        let roster = self.state.trust.roster();
        let Some(owner) = roster
            .device_owner(entry.signer())
            .filter(|_| !roster.is_bridge_device(entry.signer()))
        else {
            return Ok(());
        };
        let a = entry.audience();
        let mut save = self
            .tx
            .prepare("INSERT OR IGNORE INTO sync_erased(a,device,event,member) VALUES(?,?,?,?)")?;
        for (d, e) in entry.erase_names(env) {
            let known = roster.is_known_device(d);
            if known && (roster.device_owner(d) != Some(owner) || roster.is_bridge_device(d)) {
                continue;
            }
            let fresh = save.execute(params![
                number(self.tx, a.as_bytes())?,
                number(self.tx, d.as_bytes())?,
                e.as_bytes(),
                number(self.tx, owner.as_bytes())?
            ])? != 0;
            if fresh && known {
                self.pending.names.entry(a).or_default().insert((d, e));
                if arrival && roster.device_owner(self.state.local()) == Some(owner) {
                    self.pending.check_edits.entry((a, d, e)).or_default();
                }
            }
        }
        Ok(())
    }

    pub(super) fn resolve_names(&mut self, added: &BTreeSet<DeviceId>) -> Result<()> {
        if added.is_empty() {
            return Ok(());
        }
        let roster = self.state.trust.roster();
        // No second permanent index for the rare first listing of a device.
        for &d in added {
            let Some(device) = names::find(self.tx, d.as_bytes())? else {
                continue;
            };
            let owner = roster
                .device_owner(d)
                .filter(|_| !roster.is_bridge_device(d))
                .map(|m: MemberId| number(self.tx, m.as_bytes()))
                .transpose()?;
            self.tx.execute(
                "DELETE FROM sync_erased WHERE device=? AND member IS NOT ?",
                params![device, owner],
            )?;
            let mut stmt = self
                .tx
                .prepare("SELECT a,event FROM sync_erased WHERE device=?")?;
            let mut rows = stmt.query([device])?;
            while let Some(row) = rows.next()? {
                let a = AudienceId::from_bytes(names::fixed(self.tx, row.get(0)?)?);
                let event = EventId::from_bytes(row.get(1)?);
                self.pending.check_edits.entry((a, d, event)).or_default();
                self.pending.names.entry(a).or_default().insert((d, event));
            }
        }
        Ok(())
    }

    pub(super) fn withdraw_erased(&mut self, changes: &mut Changes) -> Result<()> {
        for (a, mut names) in std::mem::take(&mut self.pending.names) {
            // A reference can arrive before the original. Even with no
            // row to remove, a reader must stop waiting for that original.
            changes.capture(self.tx, a)?;
            changes.removed_row(a);
            let upgrading = self
                .read()
                .job(JobKind::InspectErases, None, None)?
                .is_some();
            if !upgrading && names.len() <= Erase::LIMIT && !erasing(self.tx, a)? {
                self.remove_page(a, &mut names, changes)?;
            }
            if !names.is_empty() {
                changes.capture(self.tx, a)?;
                changes.capture_summary(self.tx, a)?;
                let mut mark = self.tx.prepare(
                    "UPDATE sync_erased SET pending=1 WHERE a=? AND device=? AND event=?",
                )?;
                let chat = number(self.tx, a.as_bytes())?;
                for (d, e) in names {
                    ensure!(
                        mark.execute(params![chat, number(self.tx, d.as_bytes())?, e.as_bytes()])?
                            == 1,
                        "missing erase name"
                    );
                }
                if !upgrading {
                    changes.files = true;
                    self.queue(JobKind::Erase, Some(a), None)?;
                    self.effects.damaged.insert(a);
                }
            }
        }
        Ok(())
    }

    pub(super) fn erase_page(
        &mut self,
        p: &Position,
        changes: &mut Changes,
    ) -> Result<Option<Vec<u8>>> {
        let a = p.audience()?;
        self.remove_pending(a, changes)?;
        // The same device and event may fill several pages. Advance even
        // then, so a repeated Page cannot take another turn.
        let more = self
            .tx
            .prepare("SELECT 1 FROM sync_erased WHERE a=? AND pending=1")?
            .exists([number(self.tx, a.as_bytes())?])?;
        if !more {
            changes.files = true;
            self.resume_leftovers(a)?;
        }
        Ok(more.then_some(
            p.after()?
                .checked_add(1)
                .context("erase cursor exhausted")?
                .to_be_bytes()
                .to_vec(),
        ))
    }

    fn remove_pending(&mut self, a: AudienceId, changes: &mut Changes) -> Result<()> {
        changes.capture(self.tx, a)?;
        changes.capture_summary(self.tx, a)?;
        let chat = number(self.tx, a.as_bytes())?;
        let mut names = self
            .tx
            .prepare(
                "SELECT n.id,e.event FROM sync_erased e INDEXED BY sync_erasing
             JOIN names n ON n.short=e.device WHERE e.a=? AND e.pending=1 LIMIT ?",
            )?
            .query_map(params![chat, i64::try_from(Erase::LIMIT)?], |r| {
                Ok((
                    DeviceId::from_bytes(r.get(0)?),
                    EventId::from_bytes(r.get(1)?),
                ))
            })?
            .collect::<rusqlite::Result<Names>>()?;
        let before = names.clone();
        self.remove_page(a, &mut names, changes)?;
        let mut clear = self
            .tx
            .prepare("UPDATE sync_erased SET pending=NULL WHERE a=? AND device=? AND event=?")?;
        for (d, e) in before.difference(&names) {
            clear.execute(params![chat, number(self.tx, d.as_bytes())?, e.as_bytes()])?;
        }
        Ok(())
    }

    fn remove_page(
        &mut self,
        a: AudienceId,
        names: &mut Names,
        changes: &mut Changes,
    ) -> Result<()> {
        while self.pending.erased_versions < Erase::LIMIT {
            let Some(&(d, e)) = names.first() else { break };
            ensure!(
                self.state.erased(self.tx, a, d, e)?,
                "unconfirmed erase name"
            );
            let room = Erase::LIMIT - self.pending.erased_versions;
            // An admitted record in this very batch has not reached `place`.
            let mut rows = BTreeSet::new();
            for version in &self.pending.entries {
                let input = &version.input;
                if (input.chat, input.device, input.event_id) == (a, d, e) {
                    let n =
                        records::find(self.tx, a, version.id)?.context("missing staged version")?;
                    if !self.tx.query_row(
                        "SELECT has_erase FROM sync_records WHERE record_no=?",
                        [n],
                        |r| r.get::<_, bool>(0),
                    )? {
                        rows.insert(n);
                    }
                }
            }
            let winner = records::winner(self.tx, a, d, e)?;
            // A message inside a page can have this event. Only the
            // signed outer event identifies a record for deletion.
            let mut other = self.tx.prepare("SELECT record_no FROM sync_records INDEXED BY sync_other_versions
                WHERE a=? AND signer=? AND event=? AND kind=0 AND (status>1 OR damage IS NOT NULL OR displaced IS NOT NULL)
                AND (has_erase=0 OR raw IS NULL) LIMIT ?")?;
            let chat = number(self.tx, a.as_bytes())?;
            let device = number(self.tx, d.as_bytes())?;
            for n in other.query_map(
                params![chat, device, e.as_bytes(), i64::try_from(room + 1)?],
                |r| r.get(0),
            )? {
                rows.insert(n?);
            }
            let mut hidden = false;
            if let Some(n) = winner {
                let (plain, unknown): (bool,bool) = self.tx.query_row(
                    "SELECT event=?1 AND ifnull(has_erase=0,raw IS NULL),
                       event=?1 AND has_erase IS NULL AND damage IS NOT NULL FROM sync_records WHERE record_no=?2",
                    params![e.as_bytes(), n], |r| Ok((r.get(0)?,r.get(1)?)))?;
                if plain {
                    rows.insert(n);
                }
                hidden = unknown;
            }
            let more = rows.len() > room;
            self.pending.erased_versions += rows.len().min(room).max(1);
            let mut lost = BTreeSet::new();
            // An undecided, damaged page stays for repair but none of its
            // children may be shown in the meantime.
            let mut pages = self.tx.prepare(
                "SELECT record_no FROM sync_records INDEXED BY sync_other_versions
                 WHERE a=? AND signer=? AND event=? AND kind=0 AND displaced IS NOT NULL
                 AND displaced=2 AND has_erase IS NULL AND damage IS NOT NULL AND raw IS NOT NULL",
            )?;
            for n in pages.query_map(params![chat, device, e.as_bytes()], |r| r.get(0))? {
                self.page_winners(a, d, n?, &mut lost)?;
            }
            for n in rows.into_iter().take(room) {
                hidden |= winner == Some(n);
                if self.tx.query_row(
                    "SELECT displaced IS 2 FROM sync_records WHERE record_no=?",
                    [n],
                    |r| r.get(0),
                )? {
                    self.page_winners(a, d, n, &mut lost)?;
                }
                self.remove_version(a, d, e, n)?;
            }
            if hidden {
                lost.insert(e);
            }
            if !lost.is_empty() {
                changes.capture(self.tx, a)?;
                changes.capture_summary(self.tx, a)?;
                self.pending
                    .removed
                    .extend(lost.into_iter().map(|event| (a, d, event)));
            }
            if more {
                break;
            }
            names.pop_first();
        }
        Ok(())
    }

    fn remove_version(&mut self, a: AudienceId, d: DeviceId, e: EventId, n: i64) -> Result<()> {
        let (id,hour,included,charge,own) = self.tx.query_row(
            "SELECT id,hour,seq IS NOT NULL,charge,own AND NOT delivered FROM sync_records
             WHERE record_no=? AND a=? AND signer=? AND event=? AND kind=0 AND (has_erase=0 OR raw IS NULL)",
            params![n,number(self.tx,a.as_bytes())?,number(self.tx,d.as_bytes())?,e.as_bytes()],
            |r| Ok((EntryHash::from_bytes(r.get(0)?), r.get(1)?, r.get::<_,bool>(2)?,r.get(3)?,r.get::<_,bool>(4)?)))?;
        if included {
            let (set, key) = Kind::Entry.key(id, records::saved_hour(hour)?)?;
            self.inclusion(a, n, set, key, false, None)?;
            self.effects.damaged.insert(a);
        }
        self.adjust(a, d, n, charge, 0)?;
        if own {
            ensure!(self.tx.execute("UPDATE sync_audiences SET unconfirmed=unconfirmed-1 WHERE a=? AND unconfirmed>0",
                [a.as_bytes()])? == 1,"unconfirmed count underflow");
            self.pending.channels_changed |= !a.is_personal_id();
        }
        self.pending.entries.retain(|p| p.id != id);
        self.tx
            .execute("DELETE FROM unreadable WHERE record=?", [n])?;
        self.tx
            .execute("DELETE FROM sync_records WHERE record_no=?", [n])?;
        Ok(())
    }

    fn page_winners(
        &self,
        a: AudienceId,
        d: DeviceId,
        n: i64,
        lost: &mut BTreeSet<EventId>,
    ) -> Result<()> {
        for event in crate::page::children(self.tx, a, d, n)? {
            if records::winner(self.tx, a, d, event)? == Some(n) {
                lost.insert(event);
            }
        }
        Ok(())
    }

    // A later erase in the batch can name the single that would have
    // replaced a page child. Choose once, after all removals.
    pub(super) fn restore_singles(&mut self) -> Result<()> {
        let removed = std::mem::take(&mut self.pending.removed);
        for &(a, d, e) in &removed {
            self.restore_single(a, d, e)?;
        }
        self.pending.removed = removed;
        Ok(())
    }

    fn restore_single(&mut self, a: AudienceId, d: DeviceId, e: EventId) -> Result<()> {
        let erased = self.state.erased(self.tx, a, d, e)?;
        let best = self.tx.query_row("SELECT record_no FROM sync_records INDEXED BY sync_other_versions
            WHERE a=? AND signer=? AND event=? AND kind=0 AND displaced IS NOT NULL
              AND displaced=1 AND (NOT ? OR has_erase=1) AND status=1 AND damage IS NULL ORDER BY author_seq DESC,id LIMIT 1",
            params![number(self.tx,a.as_bytes())?,number(self.tx,d.as_bytes())?,e.as_bytes(),erased], |r| r.get(0)).optional()?;
        if let Some(n) = best {
            let row = Record::read(self.tx, n)?.context("missing protected version")?;
            let trust = &self.state.trust;
            let (_, records::Facts::Entry(entry)) = row.checked(trust, a, row.id, trust.body(a))?
            else {
                anyhow::bail!("expected protected entry")
            };
            ensure!(!erased || entry.has_erase(), "missing signed field");
            let plain = if row.unavailable {
                Plaintext::Unavailable
            } else {
                Plaintext::Opened(crate::original::open(self.tx, &row.raw)?)
            };
            self.project(entry, &plain)?;
        }
        Ok(())
    }
}

impl Pending {
    /// A surviving page can also have lost to a removed version. Look
    /// through the signer's sparse records once for the entire commit.
    pub(crate) fn restore_pages(
        &mut self,
        tx: &Transaction<'_>,
        registry: &crate::FeatureRegistry,
    ) -> Result<()> {
        let mut previous = None;
        let mut best = BTreeMap::<_, Projection>::new();
        for &(a, d, _) in &self.removed {
            if previous == Some((a, d)) {
                continue;
            }
            previous = Some((a, d));
            let state = self.next.as_ref().context("missing authority")?;
            let author = lalia_proto::chat::author_of(state.trust.roster(), d);
            let mut pages = tx.prepare(
                "SELECT record_no FROM sync_records INDEXED BY sync_other_versions
                 WHERE a=? AND signer=? AND kind=0 AND displaced IS NOT NULL
                 AND displaced=2 AND status=1 AND damage IS NULL",
            )?;
            for n in pages.query_map(
                params![number(tx, a.as_bytes())?, number(tx, d.as_bytes())?],
                |r| r.get(0),
            )? {
                if let Some(messages) = crate::page::candidates(tx, registry, a, author, n?)? {
                    for message in messages {
                        let key = (a, d, message.input.event_id);
                        // A child can occur in arbitrarily many pages. Keep
                        // at most one replacement per removed winner.
                        let rank = |m: &Projection| (m.sequence, std::cmp::Reverse(m.id));
                        if self.removed.contains(&key)
                            && best.get(&key).is_none_or(|old| rank(old) < rank(&message))
                        {
                            best.insert(key, message);
                        }
                    }
                }
            }
        }
        self.entries.extend(best.into_values());
        Ok(())
    }
}
