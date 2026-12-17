//! Provisional state is local and bounded. Only a complete proof is
//! replicated; ordering, transport and wall clocks cannot create a seat.
use super::{
    membership::{Side, Tenure},
    records::*,
    *,
};
use crate::voice::TIMEOUT;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub struct Peer<'a> {
    pub access: Access<'a>,
    pub link: &'a Link,
    pub now: Duration,
}

struct Attempt {
    request: Record,
    deadline: Duration,
    tried: BTreeSet<Id>,
}

struct Reservation {
    proposal: Record,
    id: Id,
    request: Id,
    deadline: Duration,
    issuer: Id,
    release: Abandonment,
}

pub struct Abandonment {
    pub endpoint: Id,
    connection: Id,
    record: Record,
}

impl Abandonment {
    pub fn for_peer(self, room: &Room, peer: Peer<'_>) -> Option<Record> {
        (room.peer(peer).ok()?.endpoint() == self.endpoint
            && peer.link.contact(room.id()) == self.connection)
            .then_some(self.record)
    }
}

// Save the exact check performed when we issued a proposal. The peer
// cannot supply alternate detached heads to do unmetered history work.
struct Paid {
    offer: Id,
    claim: Claim,
    heads: Arc<[Id]>,
}

#[derive(Default)]
struct Penalty {
    until: Duration,
    gap: Duration,
    released: Duration,
}

impl Penalty {
    fn release(&mut self, now: Duration) {
        self.gap = (self.gap * 2).clamp(Duration::from_secs(15), Duration::from_secs(120));
        self.until = now.saturating_add(self.gap);
        self.released = now;
    }
}

#[derive(Default)]
pub(super) struct Pending {
    attempt: Option<Attempt>,
    reservations: BTreeMap<Id, Reservation>,
    penalties: BTreeMap<Id, Penalty>,
    paid: BTreeMap<Id, VecDeque<Paid>>,
    ordinal: u64,
}

impl Pending {
    pub(super) fn proofs(&self) -> impl Iterator<Item = Id> + '_ {
        self.reservations.values().map(|r| r.issuer).chain(
            self.paid
                .values()
                .flatten()
                .filter_map(|p| p.claim.departures.last().map(|m| m.terminal)),
        )
    }

    fn release(
        &mut self,
        now: Duration,
        matches: impl Fn(&Reservation) -> bool,
    ) -> impl Iterator<Item = Abandonment> {
        let penalties = &mut self.penalties;
        self.reservations
            .extract_if(.., move |_, r| matches(r))
            .map(move |(account, reservation)| {
                penalties.entry(account).or_default().release(now);
                reservation.release
            })
    }

    #[cfg(test)]
    pub(super) fn storage_counts(&self) -> (bool, usize, usize, usize, usize) {
        (
            self.attempt.is_some(),
            self.reservations.len(),
            self.penalties.len(),
            self.paid.len(),
            self.paid.values().map(VecDeque::len).sum(),
        )
    }

    pub(super) fn clear(&mut self) {
        self.attempt = None;
        self.reservations.clear();
    }
}

struct Proposal {
    id: Id,
    issuer: Id,
    epoch: u64,
    revision: u64,
    frontier: Value,
    connection: Id,
}

impl Room {
    pub fn deadline(&self) -> Option<Duration> {
        self.pending
            .reservations
            .values()
            .map(|r| r.deadline)
            .chain(self.pending.attempt.iter().map(|a| a.deadline))
            .min()
    }

    pub(super) fn next_ordinal(&mut self, seat: &Seat) -> Result<u64, Error> {
        let prior = self
            .tenures
            .values()
            .filter(|t| t.seat.grant().device == seat.grant().device)
            .map(|t| t.ordinal)
            .max()
            .unwrap_or(0);
        self.pending.ordinal = self
            .pending
            .ordinal
            .max(prior)
            .checked_add(1)
            .ok_or(Error::Invalid)?;
        Ok(self.pending.ordinal)
    }

    pub fn request(
        &mut self,
        roster: &Roster,
        key: &SigningKey,
        incarnation: Id,
        now: Duration,
    ) -> Result<Record, Error> {
        let seat = Seat::current(roster, self.local, incarnation).ok_or(Error::Ineligible)?;
        if !self.allowed(roster, &seat)
            || self
                .members(roster)
                .iter()
                .any(|m| m.seat.account() == seat.account())
        {
            return Err(Error::Ineligible);
        }
        if self
            .pending
            .attempt
            .as_ref()
            .is_some_and(|a| a.deadline > now)
        {
            return Err(Error::Busy);
        }
        let ordinal = self.next_ordinal(&seat)?;
        let request = Record::sign(
            self.id(),
            JOIN,
            &seat,
            key,
            vec![
                seat_fields(&seat, ordinal),
                bytes(&roster.tip()),
                departures::field(self.id(), &self.departures(&seat)),
            ],
        )?;
        self.pending.attempt = Some(Attempt {
            request: request.clone(),
            deadline: now.saturating_add(TIMEOUT),
            tried: BTreeSet::new(),
        });
        Ok(request)
    }

    pub fn next_issuer(
        &mut self,
        roster: &Roster,
        reachable: &BTreeSet<Id>,
        now: Duration,
    ) -> Option<Id> {
        let members = self.members(roster);
        let a = self.pending.attempt.as_mut()?;
        if now >= a.deadline {
            return None;
        }
        members
            .into_iter()
            .map(|m| m.seat.endpoint())
            .find(|endpoint| reachable.contains(endpoint) && a.tried.insert(*endpoint))
    }

    pub fn cancel(&mut self) {
        self.pending.attempt = None;
    }

    pub fn propose(
        &mut self,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        key: &SigningKey,
        request: &Record,
    ) -> Result<Record, Error> {
        let remote = self.peer(peer)?;
        let roster = peer.access.roster;
        let join = request.check(roster, self.id(), JOIN)?;
        join.by(&remote)?;
        let claim = join.requested_seat(self, roster, None)?;
        self.check_joiner(&claim.seat, claim.ordinal)?;
        let account = claim.seat.account();
        let own = self.own(roster)?;
        let members = self.members(roster);
        if members.iter().any(|m| m.seat.account() == account) {
            return Err(Error::Busy);
        }
        if let Some(r) = self.pending.reservations.get(&account) {
            return if peer.now < r.deadline
                && r.request == join.id
                && r.issuer == own.tenure
                && self.proposal(roster, &r.proposal, join.id)?.connection
                    == peer.link.contact(self.id())
            {
                Ok(r.proposal.clone())
            } else {
                Err(Error::Busy)
            };
        }
        if self
            .pending
            .penalties
            .get(&account)
            .is_some_and(|p| peer.now < p.until)
        {
            return Err(Error::Busy);
        }
        let size = members
            .iter()
            .filter(|m| m.bookkeeper == own.bookkeeper)
            .count();
        if size + self.pending.reservations.len() >= self.audience.limit() {
            return Err(Error::Full);
        }
        if key.verifying_key().to_bytes() != own.seat.grant().signing_key {
            return Err(Error::Ineligible);
        }
        verifier.budget(roster, account).charge(account, peer.now)?;
        self.refresh(roster);
        let position = self.tenure(own.tenure)?.position;
        let floor = if self.epoch == position.0 {
            position.1
        } else {
            0
        };
        let revision = self
            .revision
            .max(floor)
            .checked_add(1)
            .ok_or(Error::Invalid)?;
        let proposal = Record::sign(
            self.id(),
            PROPOSE,
            &own.seat,
            key,
            vec![
                bytes(&join.id),
                bytes(&own.tenure),
                Unsigned(self.epoch),
                Unsigned(revision),
                frontier_field(roster),
                bytes(&peer.link.contact(self.id())),
            ],
        )?;
        let id = proposal.check(roster, self.id(), PROPOSE)?.id;
        let release = Abandonment {
            endpoint: remote.endpoint(),
            connection: peer.link.contact(self.id()),
            record: Record::sign(self.id(), ABANDON, &own.seat, key, vec![bytes(&id)])?,
        };
        self.revision = revision;
        if self
            .pending
            .penalties
            .get(&account)
            .is_some_and(|p| peer.now.saturating_sub(p.released) >= Duration::from_secs(600))
        {
            self.pending.penalties.remove(&account);
        }
        let credits = self.pending.paid.entry(account).or_default();
        if credits.len() == usize::from(Budget::BURST) {
            credits.pop_front();
        }
        credits.push_back(Paid {
            offer: id,
            claim,
            heads: roster.history_frontier().into(),
        });
        self.pending.reservations.insert(
            account,
            Reservation {
                proposal: proposal.clone(),
                request: join.id,
                id,
                issuer: own.tenure,
                release,
                deadline: peer.now.saturating_add(TIMEOUT),
            },
        );
        Ok(proposal)
    }

    /// An issuer cancellation is bound to this exact proposal, never to
    /// whichever request the same account happens to have open now.
    pub fn abandon(&mut self, proposal: Id, now: Duration) -> Result<Abandonment, Error> {
        self.pending
            .release(now, |r| r.id == proposal)
            .next()
            .ok_or(Error::Expired)
    }

    pub fn abandoned(
        &self,
        peer: Peer<'_>,
        record: &Record,
        proposal: &Record,
    ) -> Result<(), Error> {
        let remote = self.peer(peer)?;
        let roster = peer.access.roster;
        let attempt = self
            .pending
            .attempt
            .as_ref()
            .filter(|a| peer.now < a.deadline)
            .ok_or(Error::Expired)?;
        let offer = self.proposal(roster, proposal, attempt.request.verified_id(roster)?)?;
        let cancellation = record.check(roster, self.id(), ABANDON)?;
        cancellation.by(&remote)?;
        if cancellation.reference()? != offer.id
            || self.tenure(offer.issuer)?.seat.endpoint() != remote.endpoint()
            || offer.connection != peer.link.contact(self.id())
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    pub fn expire(&mut self, now: Duration) -> Vec<Abandonment> {
        if self
            .pending
            .attempt
            .as_ref()
            .is_some_and(|a| now >= a.deadline)
        {
            self.cancel();
        }
        self.pending.release(now, |r| now >= r.deadline).collect()
    }

    fn proposal(&self, roster: &Roster, record: &Record, request: Id) -> Result<Proposal, Error> {
        let offer = record.check(roster, self.id(), PROPOSE)?;
        let [
            reference,
            issuer,
            Unsigned(epoch),
            Unsigned(revision),
            frontier,
            connection,
        ] = &offer.body[..]
        else {
            return Err(Error::Invalid);
        };
        if id(reference)? != request || *revision == 0 {
            return Err(Error::Invalid);
        }
        let issuer = id(issuer)?;
        let sponsor = self.tenure(issuer)?;
        offer.by(&sponsor.seat)?;
        if (*epoch, *revision) <= (sponsor.position.0, sponsor.position.1)
            || *epoch == u64::MAX
            || *revision == u64::MAX
        {
            return Err(Error::Invalid);
        }
        Ok(Proposal {
            id: offer.id,
            issuer,
            epoch: *epoch,
            revision: *revision,
            frontier: frontier.clone(),
            connection: id(connection)?,
        })
    }

    pub fn confirm(
        &mut self,
        peer: Peer<'_>,
        key: &SigningKey,
        proposal: &Record,
    ) -> Result<Update, Error> {
        let remote = self.peer(peer)?;
        let roster = peer.access.roster;
        let attempt = self
            .pending
            .attempt
            .as_ref()
            .filter(|a| a.deadline > peer.now)
            .ok_or(Error::Expired)?;
        let request = attempt.request.clone();
        let join = request.check(roster, self.id(), JOIN)?;
        let offer = self.proposal(roster, proposal, join.id)?;
        if offer.frontier != frontier_field(roster) {
            return Err(Error::Reconcile);
        }
        if offer.connection != peer.link.contact(self.id())
            || !self
                .members(roster)
                .iter()
                .any(|m| m.tenure == offer.issuer && m.seat.endpoint() == remote.endpoint())
        {
            return Err(Error::Ineligible);
        }
        let claim = self.validate(roster, &join, &offer, None)?;
        self.check_joiner(&claim.seat, claim.ordinal)?;
        let seat = &claim.seat;
        if seat.endpoint() != self.local
            || self
                .members(roster)
                .iter()
                .any(|m| m.seat.account() == seat.account())
        {
            return Err(Error::Busy);
        }
        let confirmation = Record::sign(self.id(), CONFIRM, seat, key, vec![bytes(&offer.id)])?;
        let id = confirmation.check(roster, self.id(), CONFIRM)?.id;
        let update = Update::Admission {
            request,
            proposal: proposal.clone(),
            confirmation,
        };
        self.cancel();
        self.install(
            id,
            claim,
            offer,
            roster.history_frontier().into(),
            update.clone(),
        );
        self.changed(roster);
        Ok(update)
    }

    pub(super) fn check_joiner(&self, seat: &Seat, ordinal: u64) -> Result<(), Error> {
        if self.tenures.values().any(|t| {
            t.seat.grant().device == seat.grant().device
                && (t.ordinal >= ordinal || t.seat.incarnation() == seat.incarnation())
        }) {
            return Err(Error::Ineligible);
        }
        Ok(())
    }

    fn validate(
        &self,
        past: &Roster,
        join: &Checked,
        offer: &Proposal,
        prefix: Option<Prefix>,
    ) -> Result<Claim, Error> {
        let issuer = self.tenure(offer.issuer)?;
        let claim = join.requested_seat(self, past, prefix)?;
        if !self.allowed(past, &issuer.seat)
            || !self.allowed(past, &claim.seat)
            || claim.seat.account() == issuer.seat.account()
            || issuer.heads.iter().any(|head| !past.has_control(head))
        {
            return Err(Error::Ineligible);
        }
        Ok(claim)
    }

    pub(super) fn admit(
        &mut self,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        update: &Update,
        heads: &[Id],
        prefix: Option<&[Id]>,
        supplier: Id,
    ) -> Result<bool, Error> {
        let roster = peer.access.roster;
        let Update::Admission {
            request,
            proposal,
            confirmation,
        } = update
        else {
            return Err(Error::Invalid);
        };
        let join = request.check(roster, self.id(), JOIN)?;
        let offer = self.proposal(roster, proposal, join.id)?;
        let confirmed = confirmation.check(roster, self.id(), CONFIRM)?;
        if confirmed.author != join.author || confirmed.reference()? != offer.id {
            return Err(Error::Invalid);
        }
        if self.tenures.contains_key(&confirmed.id) {
            return Ok(false);
        }
        let account = join.account;
        let (claim, frontier) = if let Some(paid) = self
            .pending
            .paid
            .get(&account)
            .and_then(|credits| credits.iter().find(|p| p.offer == offer.id))
        {
            if !heads.is_empty() && heads != paid.heads.as_ref() {
                return Err(Error::Invalid);
            }
            if paid.heads.iter().any(|id| !roster.has_control(id)) {
                return Err(Error::MissingControls);
            }
            (paid.claim.clone(), paid.heads.clone())
        } else {
            let prefix = self.cited(
                &join,
                prefix,
                roster.certified_device_count(&request.author.revision),
            )?;
            let past = verifier.view(
                roster,
                &offer.frontier,
                heads,
                Charge {
                    account,
                    supplier,
                    now: peer.now,
                },
            )?;
            let claim = self.validate(past, &join, &offer, prefix)?;
            (claim, past.history_frontier().into())
        };
        self.install(confirmed.id, claim, offer, frontier, update.clone());
        Ok(true)
    }

    fn install(&mut self, id: Id, claim: Claim, offer: Proposal, heads: Arc<[Id]>, proof: Update) {
        let Claim {
            seat,
            ordinal,
            departures,
        } = claim;
        let account = seat.account();
        if let Some(credits) = self.pending.paid.get_mut(&account) {
            credits.retain(|p| p.offer != offer.id);
        }
        self.epoch = self.epoch.max(offer.epoch);
        self.tenures.insert(
            id,
            Tenure {
                position: Tenure::position(&seat, offer.epoch, offer.revision),
                departures,
                seat,
                ordinal,
                heads,
                proof: Some(proof),
                replaces: None,
                issuer: Some(offer.issuer),
            },
        );
        // A compacted admission can be fetched again as an issuer proof.
        // A superseded claim cannot settle a newer reservation.
        let ended = self.ended(id) || !self.origins().any(|current| current == id);
        if !ended
            || self
                .pending
                .reservations
                .get(&account)
                .is_some_and(|r| r.id == offer.id)
        {
            self.pending.penalties.remove(&account);
            self.pending.reservations.remove(&account);
        }
        if !ended && !self.ended(offer.issuer) {
            for (from, to) in [(offer.issuer, id), (id, offer.issuer)] {
                self.sides.entry((from, to)).or_insert(Side {
                    counter: 0,
                    id,
                    connection: offer.connection,
                    up: true,
                    record: None,
                });
            }
        }
    }
}
