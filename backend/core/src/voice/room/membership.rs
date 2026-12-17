//! Evidence grows independently of the local election. A seat never
//! depends on its sponsor remaining in the current component.
use super::{records::*, *};
use std::collections::BTreeSet;

pub(super) type Position = (u64, u64, Id, Id, Id);

pub(super) struct Tenure {
    pub seat: Seat,
    pub ordinal: u64,
    pub position: Position,
    pub departures: Prefix,
    pub heads: Arc<[Id]>,
    pub replaces: Option<(Id, Id)>,
    pub issuer: Option<Id>,
    pub proof: Option<Update>,
}

impl Tenure {
    pub fn position(seat: &Seat, epoch: u64, revision: u64) -> Position {
        (
            epoch,
            revision,
            seat.account(),
            seat.endpoint(),
            seat.incarnation(),
        )
    }
}

pub(super) struct Side {
    pub counter: u64,
    pub id: Id,
    pub connection: Id,
    pub up: bool,
    pub record: Option<Record>,
}

// The signer of a withdrawal may be the last of several successors.
// This maximum is indexed by the original claim, not the last signer.
struct Departure {
    mark: Watermark,
    origin: Id,
    tenure: Id,
    update: Update,
}

#[derive(Clone)]
pub struct Member {
    pub tenure: Id,
    pub seat: Seat,
    /// Tenure ID of the first eligible seat in this connected component.
    pub bookkeeper: Id,
}

pub struct Room {
    pub(super) root: Arc<Evidence>,
    pub(super) local: Id,
    pub(super) genesis: Id,
    pub(super) audience: Audience,
    pub(super) tenures: BTreeMap<Id, Tenure>,
    departures: BTreeMap<(Id, Id, (bool, Id)), Id>,
    terminals: BTreeMap<Id, Departure>,
    pub(super) withdrawals: BTreeMap<Id, Id>,
    pub(super) retirements: BTreeMap<Id, Id>,
    pub(super) sides: BTreeMap<(Id, Id), Side>,
    pub(super) queued: BTreeMap<(Id, Id), Side>,
    pub(super) opaque: BTreeMap<Id, BTreeMap<Id, Record>>,
    pub(super) pending: Pending,
    pub(super) paid_move: Option<Id>,
    pub(super) epoch: u64,
    pub(super) revision: u64,
    previous: Option<Id>,
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StorageCounts {
    pub tenures: usize,
    pub withdrawals: usize,
    pub retirements: usize,
    pub departures: usize,
    pub sides: usize,
    pub queued: usize,
    pub opaque_accounts: usize,
    pub opaque_records: usize,
    pub pending_attempt: bool,
    pub paid_move: bool,
    pub reservations: usize,
    pub penalties: usize,
    pub paid_accounts: usize,
    pub paid_credits: usize,
}

impl Room {
    pub fn new(root: Arc<Evidence>, local: Id) -> Result<Self, Error> {
        let initial = root.root().ok_or(Error::Unsupported)?;
        let first = Tenure {
            seat: initial.initial.clone(),
            ordinal: 1,
            position: Tenure::position(&initial.initial, 0, 0),
            departures: Prefix::default(),
            heads: initial.frontier().into(),
            replaces: None,
            issuer: None,
            proof: None,
        };
        Ok(Self {
            local,
            genesis: initial.genesis,
            audience: initial.audience,
            tenures: BTreeMap::from([(root.id(), first)]),
            previous: (initial.initial.endpoint() == local).then_some(root.id()),
            root,
            departures: BTreeMap::new(),
            terminals: BTreeMap::new(),
            withdrawals: BTreeMap::new(),
            retirements: BTreeMap::new(),
            sides: BTreeMap::new(),
            queued: BTreeMap::new(),
            opaque: BTreeMap::new(),
            pending: Pending::default(),
            paid_move: None,
            epoch: 0,
            revision: 0,
        })
    }

    pub fn id(&self) -> Id {
        self.root.id()
    }

    pub fn root_record(&self) -> Record {
        Record {
            author: self.root.author(),
            wire: self.root.wire().into(),
        }
    }

    pub fn root(&self) -> &Root {
        self.root
            .root()
            .expect("only understood roots create rooms")
    }

    pub(super) fn tenure(&self, id: Id) -> Result<&Tenure, Error> {
        self.tenures.get(&id).ok_or(Error::MissingProof(id))
    }

    pub(super) fn has_proof(&self, id: &Id) -> bool {
        self.tenures.contains_key(id) || self.terminals.contains_key(id)
    }

    pub(super) fn terminal(&self, id: Id) -> Result<(&Tenure, Watermark), Error> {
        let end = self.terminals.get(&id).ok_or(Error::MissingProof(id))?;
        Ok((self.tenure(end.origin)?, end.mark))
    }

    pub(super) fn allowed(&self, roster: &Roster, seat: &Seat) -> bool {
        if roster.pin().genesis != self.genesis
            || roster.requires_update()
            || !seat.eligible(roster)
        {
            return false;
        }
        match self.audience {
            Audience::General => roster.general_conversation().is_some(),
            Audience::Direct { .. } => self.root().direct_peer(seat.account()).is_some(),
        }
    }

    /// Authenticate the link's current audience before sharing room state.
    /// This checks a roster grant, not a seated tenure or media permission.
    pub fn peer(&self, peer: Peer<'_>) -> Result<Seat, Error> {
        let (local, remote) = peer.link.endpoints().ok_or(Error::Ineligible)?;
        let access = peer.access;
        let seat = Seat::current(access.roster, remote, [0; 32]).ok_or(Error::Ineligible)?;
        let reader = Seat::current(access.roster, local, [0; 32]).ok_or(Error::Ineligible)?;
        if local != self.local
            || !access.unrestricted
            || access.blocked.contains(&seat.account())
            || !self.allowed(access.roster, &seat)
            || !self.allowed(access.roster, &reader)
        {
            return Err(Error::Ineligible);
        }
        Ok(seat)
    }

    pub(super) fn ended(&self, id: Id) -> bool {
        if self.withdrawals.contains_key(&id) || self.retirements.contains_key(&id) {
            return true;
        }
        // A duplicate independent claim at the same ordinal cannot undo
        // a departure. A device-wide ordinal check here would also retire
        // a fresh branch because of a late leave with an older prefix.
        let t = &self.tenures[&id];
        let seat = &t.seat;
        let slot = (
            seat.account(),
            seat.term(),
            self.priority(seat.grant().device),
        );
        t.replaces.is_none()
            && self.departures.get(&slot).is_some_and(|key| {
                let end = &self.terminals[key];
                self.tenures[&end.origin].departures == t.departures
                    && end.mark.ordinal >= t.ordinal
            })
    }

    /// Select independent claims *before* following handovers. Neither
    /// returning to a former device nor a delayed successor on an older
    /// branch can advance an origin's claim.
    pub(super) fn origins(&self) -> impl Iterator<Item = Id> {
        let mut latest = BTreeMap::new();
        for (&id, t) in &self.tenures {
            if t.replaces.is_some() {
                continue;
            }
            let slot = (t.seat.account(), t.seat.term(), t.seat.grant().device);
            let prior = latest.entry(slot).or_insert(id);
            let old = &self.tenures[prior];
            if self
                .compare(&t.departures, &old.departures)
                .then_with(|| (t.ordinal, id).cmp(&(old.ordinal, *prior)))
                .is_gt()
            {
                *prior = id;
            }
        }
        latest.into_values()
    }

    fn winners(&self) -> BTreeMap<Id, (Id, Id)> {
        // Choose completed replacements before account-level duplicates.
        // A losing replacement cannot reappear via one of its successors.
        let mut winners = BTreeMap::new();
        for (&id, t) in &self.tenures {
            if let Some((old, retirement)) = t.replaces {
                let candidate = (retirement, id);
                let winner = winners.entry(old).or_insert(candidate);
                *winner = candidate.min(*winner);
            }
        }
        winners
    }

    pub(super) fn priority(&self, device: Id) -> (bool, Id) {
        (device != self.root().initial.grant().device, device)
    }

    pub(super) fn departures(&self, seat: &Seat) -> Prefix {
        let rank = self.priority(seat.grant().device);
        let mut prefix = Vec::new();
        let key = |priority| (seat.account(), seat.term(), priority);
        for (_, &terminal) in self.departures.range(key((false, [0; 32]))..key(rank)) {
            let end = &self.terminals[&terminal];
            // Every cited predecessor was already verified. A different
            // prefix can only be stale, never ahead of this fold.
            let prior = &self.tenures[&end.origin].departures;
            debug_assert!(!self.compare(prior, &prefix).is_gt());
            if prior.as_ref() == prefix {
                prefix.push(end.mark);
            }
        }
        prefix.into()
    }

    pub fn members(&self, roster: &Roster) -> Vec<Member> {
        let winners = self.winners();
        let mut claims = BTreeMap::new();
        for id in self.origins() {
            let t = &self.tenures[&id];
            let mut current = id;
            while let Some(&(_, next)) = winners.get(&current) {
                if self.withdrawals.contains_key(&current) {
                    break;
                }
                current = next;
            }
            let candidate = &self.tenures[&current];
            if !self.ended(current)
                && self.allowed(roster, &candidate.seat)
                && self.departures(&t.seat) == t.departures
            {
                let rank = (
                    self.priority(t.seat.grant().device),
                    candidate.position,
                    current,
                );
                let winner = claims.entry(t.seat.account()).or_insert(rank);
                *winner = rank.min(*winner);
            }
        }
        let mut sorted: Vec<_> = claims
            .into_values()
            .map(|(_, position, id)| (position, id))
            .collect();
        sorted.sort_unstable();
        let mut adjacent: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
        for (&(a, b), side) in &self.sides {
            if side.up
                && self
                    .sides
                    .get(&(b, a))
                    .is_some_and(|other| other.up && other.connection == side.connection)
            {
                adjacent.entry(a).or_default().push(b);
            }
        }
        let mut unseen: BTreeSet<_> = sorted.iter().map(|&(_, id)| id).collect();
        let mut elected = BTreeMap::new();
        for &(_, leader) in &sorted {
            if !unseen.remove(&leader) {
                continue;
            }
            let mut pending = vec![leader];
            while let Some(node) = pending.pop() {
                elected.insert(node, leader);
                for &neighbor in adjacent.get(&node).into_iter().flatten() {
                    if unseen.remove(&neighbor) {
                        pending.push(neighbor);
                    }
                }
            }
        }
        sorted
            .into_iter()
            .map(|(_, id)| Member {
                tenure: id,
                seat: self.tenures[&id].seat.clone(),
                bookkeeper: elected[&id],
            })
            .collect()
    }

    pub(super) fn own(&self, roster: &Roster) -> Result<Member, Error> {
        self.members(roster)
            .into_iter()
            .find(|m| m.seat.endpoint() == self.local)
            .ok_or(Error::Ineligible)
    }

    /// Pin this once at local confirmation. A later projection, even of
    /// another tenure on this endpoint, is not renewed consent.
    pub fn local_tenure(&self, roster: &Roster) -> Option<Id> {
        self.own(roster).ok().map(|m| m.tenure)
    }

    pub fn loss(&self, roster: &Roster, tenure: Id) -> Option<crate::voice::EndReason> {
        use crate::voice::EndReason;
        let Some(local) = self
            .tenures
            .get(&tenure)
            .filter(|t| t.seat.endpoint() == self.local && self.allowed(roster, &t.seat))
        else {
            return Some(EndReason::AuthorityLost);
        };
        match self
            .members(roster)
            .iter()
            .find(|m| m.seat.account() == local.seat.account())
        {
            Some(m) if m.tenure == tenure => None,
            Some(_) => Some(EndReason::Replaced),
            None if self.ended(tenure) => Some(EndReason::AuthorityLost),
            None => Some(EndReason::Replaced),
        }
    }

    /// Called also on roster-only transitions. The label never determines
    /// the election, authorizes a tenure, or replaces another signed set.
    pub fn refresh(&mut self, roster: &Roster) {
        if roster.requires_update() || roster.pin().genesis != self.genesis {
            return;
        }
        self.purge_opaque(roster);
        let leader = self.own(roster).ok().map(|m| m.bookkeeper);
        if leader != self.previous {
            if leader.is_some() && self.previous.is_some() {
                self.epoch = self.epoch.saturating_add(1);
                self.revision = 0;
            }
            self.previous = leader;
        }
    }

    pub(super) fn changed(&mut self, roster: &Roster) {
        self.revision = self.revision.saturating_add(1);
        self.refresh(roster);
    }

    pub fn receive(
        &mut self,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        update: &Update,
        heads: &[Id],
    ) -> Result<bool, Error> {
        self.receive_with_prefix(verifier, peer, update, heads, None)
    }

    pub(super) fn receive_with_prefix(
        &mut self,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        update: &Update,
        heads: &[Id],
        prefix: Option<&[Id]>,
    ) -> Result<bool, Error> {
        let supplier = self.peer(peer)?.account();
        let roster = peer.access.roster;
        let changed = match update {
            Update::Opaque(record) => self.remember_opaque(verifier, roster, record, peer.now)?,
            Update::Admission { .. } => {
                self.admit(verifier, peer, update, heads, prefix, supplier)?
            }
            Update::Withdrawal(record) => self.withdraw(roster, record)?,
            Update::Contact(record) => self.receive_contact(verifier, roster, record, peer.now)?,
            Update::Retirement(record) => self.retire(roster, record)?,
            Update::Replacement { retirement, .. } => {
                // The two signatures are independent transitions. Even
                // malformed or parked acceptance cannot keep the old gate
                // open. Refresh the projection before reporting the error.
                if self.retire(roster, retirement)? {
                    self.changed(roster);
                }
                self.replace(verifier, roster, update, heads, peer.now, supplier)?
            }
        };
        if changed {
            self.changed(roster);
        }
        Ok(changed)
    }

    pub(super) fn mark(&mut self, tenure: Id, record: Id, update: Update) -> Result<bool, Error> {
        if self.terminals.contains_key(&record) {
            return Ok(false);
        }
        let mut first = tenure;
        let mut origin = self.tenure(first)?;
        let mut depth = 0;
        while let Some((parent, _)) = origin.replaces {
            depth += 1;
            first = parent;
            origin = self.tenure(parent)?;
        }
        let slot = (
            origin.seat.account(),
            origin.seat.term(),
            self.priority(origin.seat.grant().device),
        );
        let mark = Watermark {
            origin: origin.seat.grant().device,
            ordinal: origin.ordinal,
            depth,
            terminal: record,
        };
        let advanced = self.departures.get(&slot).is_none_or(|key| {
            let d = &self.terminals[key];
            self.compare(&origin.departures, &self.tenures[&d.origin].departures)
                .then_with(|| mark.order().cmp(&d.mark.order()))
                .is_gt()
        });
        let ends = match &update {
            Update::Withdrawal(_) => &mut self.withdrawals,
            Update::Retirement(_) => &mut self.retirements,
            _ => unreachable!(),
        };
        let fresh = ends.get(&tenure).is_none_or(|id| *id < record);
        if fresh {
            ends.insert(tenure, record);
        }
        // A smaller signed variant can still be cited by a historical
        // admission. Keep its exact bytes until the next compaction.
        self.terminals.insert(
            record,
            Departure {
                mark,
                origin: first,
                tenure,
                update,
            },
        );
        if advanced {
            self.departures.insert(slot, record);
        }
        for sides in [&mut self.sides, &mut self.queued] {
            sides.retain(|&(a, b), _| a != tenure && b != tenure);
        }
        Ok(advanced || fresh)
    }

    /// Only current branches can still be projected. Historical parents
    /// establish signed authority, but cannot revive a superseded branch
    /// even if fetched again without its exact tombstones.
    fn retained(&self, extra: impl Iterator<Item = Id>) -> (BTreeSet<Id>, BTreeSet<Id>) {
        let winners = self.winners();
        let mut current = BTreeSet::new();
        for mut id in self.origins() {
            current.insert(id);
            while let Some(&(_, next)) = winners.get(&id) {
                current.insert(next);
                id = next;
            }
        }
        let mut frontier: Vec<_> = current.iter().copied().collect();
        frontier.push(self.id());
        frontier.extend(self.departures.values().copied());
        for id in &current {
            frontier.extend(self.withdrawals.get(id));
            frontier.extend(self.retirements.get(id));
        }
        frontier.extend(extra.filter(|id| self.has_proof(id)));
        let mut keep = BTreeSet::new();
        while let Some(id) = frontier.pop() {
            if !keep.insert(id) {
                continue;
            }
            if let Some(end) = self.terminals.get(&id) {
                frontier.push(end.tenure);
                continue;
            }
            let t = &self.tenures[&id];
            frontier.extend(t.issuer);
            frontier.extend(t.replaces.map(|(prior, _)| prior));
            // Each terminal proves the entire preceding prefix.
            frontier.extend(t.departures.last().map(|m| m.terminal));
        }
        (current, keep)
    }

    pub fn compact(&mut self) {
        self.compact_with(std::iter::empty());
    }

    /// Extra proofs beyond the newest withdrawal and retirement per tenure.
    /// A direct delivery can add one even when it loses the election. Some
    /// are pinned by readers, so only growth calls for another compaction.
    pub fn extra_terminals(&self) -> usize {
        self.terminals.len() - self.withdrawals.len() - self.retirements.len()
    }

    /// Readers can still need superseded issuers for an unverified child.
    /// They do not change the current branches or the public inventory.
    pub fn compact_with<'a>(&mut self, readers: impl Iterator<Item = &'a gossip::Incoming>) {
        let (mut current, keep) = self.retained(
            readers
                .flat_map(gossip::Incoming::verified)
                .chain(self.pending.proofs()),
        );
        self.tenures.retain(|id, _| keep.contains(id));
        self.terminals.retain(|id, _| keep.contains(id));
        self.withdrawals.retain(|id, _| current.contains(id));
        self.retirements.retain(|id, _| current.contains(id));
        current.retain(|id| !self.ended(*id));
        for sides in [&mut self.sides, &mut self.queued] {
            sides.retain(|(a, b), _| current.contains(a) && current.contains(b));
        }
    }

    #[cfg(test)]
    pub(super) fn terminal_counts(&self) -> (usize, usize, usize) {
        (
            self.withdrawals.len(),
            self.retirements.len(),
            self.departures.len(),
        )
    }

    #[cfg(test)]
    pub(super) fn storage_counts(&self) -> StorageCounts {
        let (pending_attempt, reservations, penalties, paid_accounts, paid_credits) =
            self.pending.storage_counts();
        StorageCounts {
            tenures: self.tenures.len(),
            withdrawals: self.withdrawals.len(),
            retirements: self.retirements.len(),
            departures: self.departures.len(),
            sides: self.sides.len(),
            queued: self.queued.len(),
            opaque_accounts: self.opaque.len(),
            opaque_records: self.opaque.values().map(BTreeMap::len).sum(),
            pending_attempt,
            paid_move: self.paid_move.is_some(),
            reservations,
            penalties,
            paid_accounts,
            paid_credits,
        }
    }

    /// A stable, deterministic inventory. An item can depend on a
    /// preceding tenure which must be requested first on MissingProof.
    pub fn inventory(&self) -> BTreeMap<Id, Update> {
        let mut items = BTreeMap::new();
        for (&id, record) in self.opaque.values().flatten() {
            items.insert(id, Update::Opaque(record.clone()));
        }
        let (current, keep) = self.retained(std::iter::empty());
        for id in keep {
            if let Some(end) = self.terminals.get(&id) {
                items.insert(id, end.update.clone());
            } else if let Some(proof) = &self.tenures[&id].proof {
                items.insert(id, proof.clone());
            }
        }
        for ((a, b), side) in &self.sides {
            if let Some(record) = &side.record
                && current.contains(a)
                && current.contains(b)
                && !self.ended(*a)
                && !self.ended(*b)
            {
                items.insert(side.id, Update::Contact(record.clone()));
            }
        }
        items
    }

    pub fn frontier(&self, id: Id) -> Option<&[Id]> {
        Some(&self.tenures.get(&id)?.heads)
    }

    fn withdraw(&mut self, roster: &Roster, record: &Record) -> Result<bool, Error> {
        let checked = record.check(roster, self.id(), LEAVE)?;
        let tenure = checked.reference()?;
        checked.by(&self.tenure(tenure)?.seat)?;
        self.mark(tenure, checked.id, Update::Withdrawal(record.clone()))
    }

    pub fn leave(&mut self, roster: &Roster, key: &SigningKey) -> Result<Update, Error> {
        let own = self.own(roster)?;
        self.leave_tenure(roster, key, own.tenure)
    }

    /// A hidden rival may still be live elsewhere. Never withdraw an
    /// already retired tenure: that would cancel its accepted successor.
    pub fn leave_tenure(
        &mut self,
        roster: &Roster,
        key: &SigningKey,
        tenure: Id,
    ) -> Result<Update, Error> {
        let local = self.tenure(tenure)?;
        if self.ended(tenure)
            || local.seat.endpoint() != self.local
            || !self.allowed(roster, &local.seat)
        {
            return Err(Error::Ineligible);
        }
        let record = Record::sign(self.id(), LEAVE, &local.seat, key, vec![bytes(&tenure)])?;
        self.withdraw(roster, &record)?;
        self.pending.clear();
        self.changed(roster);
        Ok(Update::Withdrawal(record))
    }
}
