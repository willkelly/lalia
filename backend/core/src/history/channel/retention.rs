//! Retain General posts indefinitely. Safe expiry and replay protection
//! start at first local receipt, never a time asserted by a courier.

use super::*;
use std::collections::{BTreeSet, btree_map::Entry};

// Successive peers can each have a fresh local week for the same post.
// Measure the guard from first receipt too, never from a delayed sweep.
pub(super) const REPLAY_GUARD: i64 = 8 * WEEK;
pub(super) const OFFER_WINDOW: i64 = 4 * WEEK;

#[derive(Clone)]
pub(super) struct Packet {
    pub(super) grant: PostGrant,
    pub(super) kind: BodyKind,
    pub(super) created_ms: i64,
    pub(super) received_ms: i64,
    pub(super) wire: Wire,
    deadline: Option<i64>,
    pub(super) unsent: bool,
}

pub(super) enum PrivateBody {
    // A private proof can be pruned while its body is waiting for a
    // missing link. Remember the position for lookup, not admission.
    Until { end: i64, device: Id, sequence: u64 },
    Unsent { received_ms: i64 },
}

impl PrivateBody {
    fn deadline(&self) -> Option<i64> {
        match self {
            Self::Until { end, .. } => Some(*end),
            Self::Unsent { .. } => None,
        }
    }
}

pub(super) struct Witness {
    wire: Wire,
    deadline: Option<i64>,
}

impl Witness {
    pub(super) fn new(record: Vec<u8>, deadline: Option<i64>) -> Self {
        let wire = encode_frame(Profile::Safe, record, None).expect("subset of a stored frame");
        Self { wire, deadline }
    }
}

impl Packet {
    pub(super) fn body_deadline(&self) -> i64 {
        self.received_ms.saturating_add(WEEK)
    }

    pub(super) fn body_live(&self, now: i64) -> bool {
        // The scheduled sweep may already have run with a fast clock.
        // A refill always uses the original receipt, never the sweep time.
        self.unsent || now < self.body_deadline()
    }
}

pub(super) fn encode_frame(
    profile: Profile,
    record: Vec<u8>,
    body: Option<Value>,
) -> Result<Wire, Error> {
    let bytes = signed::encode(&Array(vec![
        Text(profile.tag().into()),
        Bytes(record),
        Array(body.into_iter().collect()),
    ]))?;
    Wire::wrap(&bytes).ok_or(Error::Record(signed::Error::Limit))
}

impl Channel {
    pub fn received_ms(&self, id: &Id) -> Option<i64> {
        self.packets.get(id).map(|packet| packet.received_ms)
    }

    /// Includes opaque and quarantined bodies; use `relay_at` for network reads.
    pub fn has_body(&self, id: &Id) -> bool {
        self.history.bodies.contains_key(id)
    }

    /// Keep delivery receipts alongside reversible withdrawals, too.
    pub fn has_withdrawn_body(&self, id: &Id) -> bool {
        self.withdrawn.contains_key(id)
    }

    /// Restore local sends before expiring the replayed journal. Acknowledging
    /// a send releases the hold without changing its first receipt.
    pub fn set_unsent(&mut self, id: &Id, unsent: bool) {
        if self.has_body(id) {
            self.packets.get_mut(id).unwrap().unsent = unsent;
        }
    }

    /// Request an offered copy of an unconfirmed local send. Only a
    /// verified full body, never a matching header, releases the hold.
    pub fn awaiting_echo(&self, id: &Id) -> bool {
        self.packets.get(id).is_some_and(|packet| packet.unsent)
    }

    pub fn next_expiry(&self) -> Option<i64> {
        self.packets
            .values()
            .filter(|p| !p.unsent)
            .filter_map(|p| p.deadline)
            .chain(self.witnesses.values().filter_map(|w| w.deadline))
            .chain(self.withdrawn.values().filter_map(PrivateBody::deadline))
            .min()
    }

    /// Persist separately from the active journal and the queue of
    /// withdrawn bodies. Never promote or serve these private proofs.
    pub fn witnesses(&self) -> impl Iterator<Item = &Wire> {
        self.witnesses.values().map(|w| &w.wire)
    }

    /// Replay a private proof before `expire`. A header alone cannot
    /// extend the lifetime of the reader's per-message display marks.
    pub fn remember_withdrawn(&mut self, wire: &Wire) -> Result<(), Error> {
        self.replay_withdrawal(wire, None, |_, _| false).map(drop)
    }

    /// Replay a reversible withdrawal with its original local receipt
    /// before `expire`, even if the display checkpoint is restored later.
    pub fn remember_withdrawn_at(&mut self, wire: &Wire, received_ms: i64) -> Result<(), Error> {
        self.restore_withdrawn(wire, received_ms, |_, _| false)
            .map(drop)
    }

    /// Restore a previously accepted journal body's private hold. The callback
    /// checks local delivery evidence for (device, event); neither this nor a
    /// hold authorizes display or relay.
    pub fn restore_withdrawn(
        &mut self,
        wire: &Wire,
        received_ms: i64,
        unsent: impl FnOnce(&Id, &Id) -> bool,
    ) -> Result<bool, Error> {
        self.replay_withdrawal(wire, Some(received_ms), unsent)
    }

    // The old grant may no longer exist. No key learned here is trusted:
    // the referring post commits to the exact statement by H("record", ...).
    // Its preimage suffices to disprove a claim, never to establish a position.
    fn replay_withdrawal(
        &mut self,
        wire: &Wire,
        received_ms: Option<i64>,
        unsent: impl FnOnce(&Id, &Id) -> bool,
    ) -> Result<bool, Error> {
        let packet = wire.bytes().map_err(|_| Error::Malformed)?;
        let Array(parts) = signed::decode(&packet)? else {
            return Err(Error::Malformed);
        };
        let [Text(tag), Bytes(record), Array(objects), ..] = parts.as_slice() else {
            return Err(Error::Malformed);
        };
        let Array(mut statement) = signed::decode(record)? else {
            return Err(Error::Malformed);
        };
        let [Text(_), Array(_), Text(kind), Bytes(payload), Array(_)] = statement.as_slice() else {
            return Err(Error::Malformed);
        };
        if tag != TAG || kind != KIND {
            return Err(Error::Unsupported);
        }
        let Array(fields) = signed::decode(payload)? else {
            return Err(Error::Malformed);
        };
        let [
            network,
            conversation,
            _,
            account,
            device,
            _,
            _,
            _,
            _,
            Bytes(created),
            digest,
            _,
            _,
        ] = fields.as_slice()
        else {
            return Err(Error::Malformed);
        };
        if id(network)? != self.history.network || id(conversation)? != self.history.conversation {
            return Err(Error::Unauthorized);
        }
        id(account)?;
        statement.pop();
        let event = signed::hash("record", &Array(statement))?;
        if created.len() != 8 {
            return Err(Error::Malformed);
        }
        let body = committed_body(objects, id(digest)?)?;
        let held = received_ms.is_some() && body.is_some() && unsent(&id(device)?, &event);
        let deadline = received_ms
            .filter(|_| !held)
            .map(|received| received.saturating_add(WEEK));
        if let Entry::Vacant(entry) = self.history.headers.entry(event) {
            let header = Self::position_header(event, &fields, true)?;
            let proof = Witness::new(record.clone(), deadline);
            entry.insert(header);
            self.witnesses.insert(event, proof);
            self.relayable.take();
        } else if let Some(proof) = self.witnesses.get_mut(&event)
            && let Some(end) = deadline
        {
            proof.deadline = Some(proof.deadline.map_or(end, |old| old.min(end)));
        }
        // A private proof or a bare header can precede the body in the
        // journal. Neither supplies its original receipt or renews it.
        if let (Some(received_ms), Some(_)) = (received_ms, body)
            && !self.history.bodies.contains_key(&event)
        {
            let old = self.withdrawn.get(&event);
            if !matches!(old, Some(PrivateBody::Unsent { .. })) {
                let private = if let Some(end) = deadline {
                    let head = self.history.headers[&event].head;
                    PrivateBody::Until {
                        end: old
                            .and_then(PrivateBody::deadline)
                            .map_or(end, |t| t.min(end)),
                        device: head.device,
                        sequence: head.sequence,
                    }
                } else {
                    PrivateBody::Unsent { received_ms }
                };
                self.withdrawn.insert(event, private);
            }
        }
        Ok(held)
    }

    fn retain_proofs(&self, keep: &mut BTreeSet<Id>) {
        keep.extend(
            self.withdrawn
                .iter()
                .filter_map(|(&id, body)| matches!(body, PrivateBody::Unsent { .. }).then_some(id)),
        );
        crate::history::projection::retain_quarantine(
            &self.history.headers,
            keep,
            self.history.bodies.keys().copied(),
            self.witnesses
                .iter()
                .filter_map(|(&id, w)| w.deadline.map(|_| id)),
        );
    }

    pub(super) fn prune_witnesses(&mut self) {
        let mut keep = self.ids().collect();
        self.retain_proofs(&mut keep);
        self.drop_unused(&keep);
    }

    fn drop_unused(&mut self, keep: &BTreeSet<Id>) -> bool {
        let before = self.witnesses.len();
        self.witnesses.retain(|id, _| {
            if keep.contains(id) {
                return true;
            }
            self.history.headers.remove(id);
            false
        });
        self.witnesses.len() != before
    }

    /// An empty object list supplies only order evidence. This is not a
    /// deletion request: a stripped frame can't replace an existing body
    /// or prevent a later delivery before the original local deadline.
    pub(super) fn prepare(
        &self,
        head: Head,
        grant: &PostGrant,
        record: &[u8],
        (body, kind): (Option<&[u8]>, BodyKind),
        created_ms: i64,
        now: i64,
    ) -> Result<(Packet, Option<Vec<u8>>, bool), Error> {
        let event = &head.event;
        let old = self.packets.get(event);
        let (received_ms, held) = match self.withdrawn.get(event) {
            Some(PrivateBody::Unsent { received_ms }) => (*received_ms, true),
            _ => (old.map_or(now, |p| p.received_ms), false),
        };
        if let Some(old) = old
            && (self.has_body(event) || body.is_none() || (!held && !old.body_live(now)))
        {
            return Ok((old.clone(), None, false));
        }
        let wire = encode_frame(
            self.profile,
            record.to_vec(),
            body.map(|data| Bytes(data.to_vec())),
        )?;
        let packet = Packet {
            grant: grant.clone(),
            kind,
            wire,
            created_ms,
            received_ms,
            deadline: (self.profile == Profile::Safe).then(|| received_ms.saturating_add(WEEK)),
            unsent: held && body.is_some(),
        };
        Ok((packet, body.map(<[u8]>::to_vec), true))
    }

    // Active devices need one continuation tip and direct citations.
    // After removal a live body also needs a path from a witnessed tip.
    fn positions(&self, events: impl Iterator<Item = Id>) -> BTreeSet<Id> {
        let mut keep = BTreeSet::new();
        let mut tips = BTreeMap::new();
        for event in events {
            let header = &self.history.headers[&event];
            let tip = tips.entry(header.head.device).or_default();
            *tip = position(&header.head).max(*tip);
            if self.has_body(&event) {
                keep.insert(event);
                keep.extend(
                    header
                        .delta
                        .iter()
                        .map(|leaf| leaf.event)
                        .filter(|id| self.packets.contains_key(id)),
                );
            }
        }
        keep.extend(tips.into_values().map(|(_, id)| id));
        let mut visited = BTreeSet::new();
        let mut proves_body = BTreeSet::new();
        for &parent in self.witnessed_parents.values().flatten() {
            let mut next = Some(parent);
            let mut path = Vec::new();
            while let Some(id) = next {
                if !self.packets.contains_key(&id) {
                    break;
                }
                if !visited.insert(id) {
                    // Another decision may authorize this shared prefix
                    // under a different snapshot. Preserve both routes.
                    if proves_body.contains(&id) {
                        proves_body.extend(path);
                    }
                    break;
                }
                path.push(id);
                if self.has_body(&id) {
                    proves_body.extend(path.drain(..));
                }
                next = self.history.headers[&id].previous;
            }
        }
        keep.extend(proves_body);
        keep
    }

    // A guard is local. Offering every bare header would let peers keep
    // starting new guards for one another even after all text is gone.
    pub(super) fn relay_set(&self) -> BTreeSet<Id> {
        let view = self
            .history
            .boundary
            .current(self.history.headers.values())
            .expect("Safe text has no cuts or frontier proofs");
        let mut offer = self.positions(self.ids().filter(|id| !view.invalid.contains(id)));
        if view.text_conflicts.iter().any(|id| self.has_body(id)) {
            // A live disputed text also needs a signed sibling as proof.
            crate::history::projection::retain_quarantine(
                &self.history.headers,
                &mut offer,
                self.history.bodies.keys().copied(),
                std::iter::empty(),
            );
        }
        offer.retain(|id| !view.invalid.contains(id));
        offer
    }

    /// Call after replaying stored packets with their original receipts.
    /// Strip Safe bodies after a week, retaining their headers locally.
    /// Only continuation and evidence can outlive that local guard.
    pub fn expire(&mut self, now_ms: i64) -> bool {
        let mut changed = false;
        self.withdrawn
            .retain(|_, body| body.deadline().is_none_or(|end| now_ms < end));
        for proof in self.witnesses.values_mut() {
            if proof.deadline.is_some_and(|end| now_ms >= end) {
                proof.deadline = None;
            }
        }
        let mut expired = BTreeMap::new();
        for (&event, packet) in &mut self.packets {
            // An earlier wall clock is not evidence of an earlier receipt.
            // Rewriting it here could expire the whole journal on correction.
            if !packet.unsent && packet.deadline.is_some_and(|end| now_ms >= end) {
                let guard_end = packet.received_ms.saturating_add(REPLAY_GUARD);
                packet.deadline = (guard_end > now_ms).then_some(guard_end);
                if self.history.bodies.remove(&event).is_some() {
                    self.history.opaque.remove(&event);
                    packet.wire =
                        encode_frame(self.profile, self.history.records[&event].clone(), None)
                            .expect("subset of a verified frame");
                    changed = true;
                }
            }
            // Keep one expired receipt per witnessed device while its
            // removal exists. The highest expired position is reachable
            // on replay: every link above it is still within its guard.
            let device = packet.grant.device;
            if packet.deadline.is_none()
                && self.witnessed_parents.contains_key(&device)
                && let Some(header) = self.history.headers.get(&event)
            {
                let tip = expired.entry(device).or_default();
                *tip = position(&header.head).max(*tip);
            }
        }
        let mut keep = self.positions(self.ids());
        keep.extend(expired.into_values().map(|(_, id)| id));
        keep.extend(
            self.packets
                .iter()
                .filter_map(|(&id, p)| p.deadline.map(|_| id)),
        );
        if self.history.headers.keys().any(|id| !keep.contains(id)) {
            self.retain_proofs(&mut keep);
            changed |= self.drop_unused(&keep);
        }
        self.packets.retain(|event, _| {
            if keep.contains(event) {
                return true;
            }
            self.history.headers.remove(event);
            self.history.records.remove(event);
            changed = true;
            false
        });
        if changed {
            self.relayable.take();
            self.runs.take();
        }
        self.replay_complete = true;
        self.trim_display();
        changed
    }
}

#[cfg(test)]
mod forks;
