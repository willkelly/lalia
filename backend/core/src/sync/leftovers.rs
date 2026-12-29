//! A concurrent edit can arrive on either side of the erase. Only an
//! arrival starts work. Neither a repair nor a rebuild can ask for a signature.
use super::*;
use crate::names;
use lalia_contract::default_item_key;
use lalia_proto::chat::{ChatPayload, MessageRef};
use lalia_proto::sync_gate::{EncryptedEntryBody, Erase};
use lalia_proto::trust::VerifiedEntry;
use lalia_proto::wire::decode;

#[derive(Debug)]
pub struct Leftover {
    pub target: MessageRef,
    pub sequence: u64,
    pub erase: Erase,
}

pub(super) struct Page {
    target: MessageRef,
    next: Option<i64>,
    pub(super) write: Option<Leftover>,
}

impl State {
    fn mine(&self, device: DeviceId) -> bool {
        let roster = self.trust.roster();
        roster.device_owner(self.local()).is_some_and(|member| {
            roster.device_owner(device) == Some(member) && !roster.is_bridge_device(device)
        })
    }
}

impl Batch<'_, '_> {
    pub(super) fn arriving_edit(&mut self, entry: &VerifiedEntry, plain: &Plaintext) {
        if entry.feature() == FeatureLabel::Chat
            && !entry.has_erase()
            && self.state.mine(entry.signer())
            && let Plaintext::Opened(bytes) = plain
            && let Ok(ChatPayload::Edit { target, .. }) = decode(bytes)
        {
            self.pending
                .check_edits
                .insert((entry.audience(), target.device, target.event_id), true);
        }
    }

    pub(super) fn queue_leftovers(&mut self) -> Result<()> {
        let mut queued = BTreeSet::new();
        for ((a, d, e), arriving) in std::mem::take(&mut self.pending.check_edits) {
            if !self.state.can_write(a, self.state.local())
                || !self.state.mine(d)
                || !self.state.erased(self.tx, a, d, e)?
            {
                continue;
            }
            // A lone post (and an App entry) has no item number. A new
            // edit in this batch can be the first to give it one.
            if !arriving && names::find_item(self.tx, &default_item_key(d, e))?.is_none() {
                continue;
            }
            self.tx.execute(
                "UPDATE sync_erased SET edits=0 WHERE a=? AND device=? AND event=?",
                params![
                    number(self.tx, a.as_bytes())?,
                    number(self.tx, d.as_bytes())?,
                    e.as_bytes()
                ],
            )?;
            if queued.insert(a) && !erasing(self.tx, a)? {
                self.queue(JobKind::Leftovers, Some(a), None)?;
            }
        }
        Ok(())
    }

    pub(super) fn resume_leftovers(&mut self, a: AudienceId) -> Result<()> {
        if self.read().edit_cursor(a)?.is_some() {
            self.queue(JobKind::Leftovers, Some(a), None)?;
        }
        Ok(())
    }

    pub(super) fn commit_leftovers(
        &mut self,
        p: &Position,
        plan: &TxPlan,
    ) -> Result<Option<Vec<u8>>> {
        let a = p.audience()?;
        let page = self.read().leftover_page(p)?;
        match (
            page.as_ref().and_then(|page| page.write.as_ref()),
            plan.accepted.as_slice(),
        ) {
            (None, []) if plan.key_book.is_none() && plan.shared_records.is_empty() => {}
            (Some(expected), [(FeatureLabel::Chat, input, write)]) => {
                let body: EncryptedEntryBody = decode(&write.envelope.payload)?;
                ensure!(
                    input.chat == a
                        && body.erase == expected.erase
                        && body.author_seq == Some(expected.sequence)
                        && matches!(decode(&input.payload), Ok(ChatPayload::Withdraw {target, ..}) if target == expected.target),
                    CommitError::Stale
                );
            }
            _ => return Err(CommitError::Stale.into()),
        }
        let Some(page) = page else { return Ok(None) };
        self.tx.execute(
            "UPDATE sync_erased SET edits=? WHERE a=? AND device=? AND event=?",
            params![
                page.next,
                number(self.tx, a.as_bytes())?,
                number(self.tx, page.target.device.as_bytes())?,
                page.target.event_id.as_bytes()
            ],
        )?;
        if self.read().edit_cursor(a)?.is_none() {
            return Ok(None);
        }
        let next = p.after()?.checked_add(1).context("edit cursor exhausted")?;
        Ok(Some(next.to_be_bytes().to_vec()))
    }
}

impl Read<'_> {
    fn edit_cursor(&self, a: AudienceId) -> Result<Option<(MessageRef, i64)>> {
        Ok(self.db.query_row(
            "SELECT device,event,edits FROM sync_erased INDEXED BY sync_leftovers
             WHERE a=(SELECT short FROM names WHERE id=?) AND edits IS NOT NULL ORDER BY device,event LIMIT 1",
            [a.as_bytes()], |r| Ok((MessageRef {
                device: names::device(self.db,r.get(0)?)?,
                event_id: EventId::from_bytes(r.get(1)?),
            },r.get(2)?))).optional()?)
    }

    pub(super) fn leftover_page(&self, p: &Position) -> Result<Option<Page>> {
        let a = p.audience()?;
        // The last removal page reschedules this work.
        if erasing(self.db, a)? {
            return Ok(None);
        }
        let Some((target, after)) = self.edit_cursor(a)? else {
            return Ok(None);
        };
        let mut page = Page {
            target,
            next: None,
            write: None,
        };
        let local = self.state.local();
        if !self.state.can_write(a, local)
            || !self.state.mine(target.device)
            || !self
                .state
                .erased(self.db, a, target.device, target.event_id)?
            || self.winner(a, target.device, target.event_id)?.is_some()
        {
            return Ok(Some(page));
        }
        let item = default_item_key(target.device, target.event_id);
        let mut query = self.db.prepare(
            "SELECT nr,record FROM entries INDEXED BY idx_entries_item
             WHERE chat=? AND feature=? AND item=? AND nr>? ORDER BY nr LIMIT ?",
        )?;
        let mut rows = query.query(params![
            names::find(self.db, a.as_bytes())?,
            FeatureLabel::Chat.to_tag(),
            names::find_item(self.db, &item)?,
            after,
            i64::try_from(jobs::OPEN)?
        ])?;
        let mut names = Vec::new();
        for _ in 0..jobs::OPEN {
            let Some(r) = rows.next()? else {
                page.next = None;
                break;
            };
            page.next = Some(r.get(0)?);
            let Some(n) = r.get::<_, Option<i64>>(1)? else {
                continue;
            };
            let Some(row) = Record::read(self.db, n)? else {
                continue;
            };
            if !self.state.mine(row.signer)
                || row.damage.is_some()
                || row.unavailable
                || row.status != Status::Admitted
            {
                continue;
            }
            let (_, records::Facts::Entry(entry)) =
                row.checked(self.trust(), a, row.id, self.trust().body(a))?
            else {
                continue;
            };
            let event = entry.event();
            if entry.feature() == FeatureLabel::Chat
                && !entry.has_erase()
                && !self.state.erased(self.db, a, row.signer, event)?
                && self.winner(a, row.signer, event)? == Some(row.id)
                && matches!(decode(&crate::original::open(self.db,&row.raw)?),
                    Ok(ChatPayload::Edit {target: edited, ..}) if edited == target)
            {
                names.push((row.signer, event));
            }
        }
        if let Some(erase) = Erase::new(names) {
            page.write = Some(Leftover {
                target,
                sequence: crate::tx::next_own(self.db, a, local)?,
                erase,
            });
        }
        Ok(Some(page))
    }
}
