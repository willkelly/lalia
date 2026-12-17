use super::{
    membership::{Side, Tenure},
    records::*,
    *,
};

/// Local consent is not reconstructed from a record received over the
/// network. The driver drops this value on cancellation or link loss.
pub struct MoveRequest {
    record: Record,
    deadline: Duration,
}

impl MoveRequest {
    pub fn record(&self) -> Record {
        self.record.clone()
    }
}

/// An authorized move borrows the exact projection until the caller
/// closes the old gates and signs. Dropping it leaves the seat intact.
pub struct Handover<'a> {
    room: &'a mut Room,
    roster: &'a Roster,
    predecessor: Member,
    successor: Value,
    request: Id,
}

impl Handover<'_> {
    pub fn retire(self, key: &SigningKey) -> Result<Record, Error> {
        let record = Record::sign(
            self.room.id(),
            RETIRE,
            &self.predecessor.seat,
            key,
            vec![
                bytes(&self.predecessor.tenure),
                self.successor,
                frontier_field(self.roster),
                bytes(&self.request),
            ],
        )?;
        self.room.retire(self.roster, &record)?;
        self.room.paid_move = Some(record.verified_id(self.roster)?);
        self.room.pending.clear();
        self.room.changed(self.roster);
        Ok(record)
    }
}

#[derive(Default)]
pub(super) struct ContactBudget {
    debt: Duration,
    clock: Duration,
}

impl ContactBudget {
    fn take(&mut self, now: Duration) -> Result<(), Duration> {
        const PERIOD: Duration = Duration::from_micros(31_250);
        self.debt = self.debt.saturating_sub(now.saturating_sub(self.clock));
        self.clock = self.clock.max(now);
        let next = self.debt + PERIOD;
        if next > PERIOD * 64 {
            return Err(self.clock.saturating_add(next - PERIOD * 64));
        }
        self.debt = next;
        Ok(())
    }
}

impl Room {
    /// Caller closes its pair on link loss even if publication is parked.
    /// Down refers to the old connection. A late notification about an
    /// already replaced connection must not take the new edge down.
    pub fn contact(
        &mut self,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        key: &SigningKey,
        up: bool,
    ) -> Result<Record, Error> {
        let roster = peer.access.roster;
        let own = self.own(roster)?;
        let remote = self.peer(peer)?;
        let other = self
            .members(roster)
            .into_iter()
            .find(|m| m.seat.endpoint() == remote.endpoint())
            .ok_or(Error::Ineligible)?;
        let pair = (own.tenure, other.tenure);
        let connection = peer.link.contact(self.id());
        let last = self.queued.get(&pair).or_else(|| self.sides.get(&pair));
        if !up && last.is_none_or(|s| s.connection != connection) {
            return Err(Error::Expired);
        }
        self.sign_contact(verifier, roster, key, (pair, connection, up), peer.now)
    }

    /// Reconcile the whole local side of the contact graph. In particular
    /// the allocator may have gone away before we learn of a disconnect.
    /// Only a current eligible peer can establish a new connection; down
    /// can refer only to our own last witnessed up for this tenure.
    pub fn sync_contacts<'a>(
        &mut self,
        verifier: &mut Verifier,
        roster: &Roster,
        key: &SigningKey,
        peers: impl Iterator<Item = Peer<'a>>,
        now: Duration,
    ) -> Result<Option<Duration>, Error> {
        let own = self.own(roster)?;
        let live: BTreeMap<_, _> = peers
            .filter_map(|peer| {
                let seat = self.peer(peer).ok()?;
                Some((seat.endpoint(), peer.link.contact(self.id())))
            })
            .collect();
        let mut due = None;
        for other in self.members(roster) {
            if other.tenure == own.tenure {
                continue;
            }
            let pair = (own.tenure, other.tenure);
            let last = self.queued.get(&pair).or_else(|| self.sides.get(&pair));
            let current = live.get(&other.seat.endpoint()).copied();
            let previous = last.filter(|s| s.up).map(|s| s.connection);
            if current == previous {
                continue;
            }
            let change = (pair, current.or(previous).unwrap(), current.is_some());
            match self.sign_contact(verifier, roster, key, change, now) {
                Ok(_) => {}
                Err(Error::Backpressure { resume, .. }) => due = Some(resume),
                Err(error) => return Err(error),
            }
        }
        Ok(due)
    }

    fn sign_contact(
        &mut self,
        verifier: &mut Verifier,
        roster: &Roster,
        key: &SigningKey,
        (pair, connection, up): ((Id, Id), Id, bool),
        now: Duration,
    ) -> Result<Record, Error> {
        let last = self.queued.get(&pair).or_else(|| self.sides.get(&pair));
        let next = last
            .map_or(0, |s| s.counter)
            .checked_add(1)
            .ok_or(Error::Invalid)?;
        let record = Record::sign(
            self.id(),
            CONTACT,
            &self.tenure(pair.0)?.seat,
            key,
            vec![
                bytes(&pair.0),
                bytes(&pair.1),
                bytes(&connection),
                Bool(up),
                Unsigned(next),
            ],
        )?;
        if self.receive_contact(verifier, roster, &record, now)? {
            self.changed(roster);
        }
        Ok(record)
    }

    pub(super) fn receive_contact(
        &mut self,
        verifier: &mut Verifier,
        roster: &Roster,
        record: &Record,
        now: Duration,
    ) -> Result<bool, Error> {
        let checked = record.check(roster, self.id(), CONTACT)?;
        let [from, to, connection, Bool(up), Unsigned(counter)] = &checked.body[..] else {
            return Err(Error::Invalid);
        };
        let pair = (id(from)?, id(to)?);
        let source = self.tenure(pair.0)?;
        let target = self.tenure(pair.1)?;
        checked.by(&source.seat)?;
        if *counter == 0 || source.seat.account() == target.seat.account() {
            return Err(Error::Invalid);
        }
        // Retain historical sides through roster removal regardless of
        // arrival order. Only currently eligible seats enter the graph.
        if self.ended(pair.0) || self.ended(pair.1) {
            return Ok(false);
        }
        let proposed = (*counter, checked.id);
        if self
            .sides
            .get(&pair)
            .is_some_and(|s| (s.counter, s.id) >= proposed)
            || self
                .queued
                .get(&pair)
                .is_some_and(|s| (s.counter, s.id) > proposed)
        {
            return Ok(false);
        }
        let side = Side {
            counter: *counter,
            id: checked.id,
            connection: id(connection)?,
            up: *up,
            record: Some(record.clone()),
        };
        let device = source.seat.grant().device;
        if let Err(resume) = verifier
            .contacts
            .entry((self.genesis, device))
            .or_default()
            .take(now)
        {
            self.queued.insert(pair, side);
            return Err(Error::Backpressure {
                account: checked.account,
                resume,
            });
        }
        self.queued.remove(&pair);
        self.sides.insert(pair, side);
        Ok(true)
    }

    /// The driver schedules the returned virtual instant, not a retry loop.
    pub fn resume_contacts(
        &mut self,
        verifier: &mut Verifier,
        roster: &Roster,
        now: Duration,
    ) -> Result<Option<Duration>, Error> {
        let mut earliest = None;
        if roster.requires_update() || roster.pin().genesis != self.genesis {
            return Err(Error::Ineligible);
        }
        let keys: Vec<_> = self.queued.keys().copied().collect();
        for pair in keys {
            let Some(record) = self.queued.get(&pair).and_then(|side| side.record.clone()) else {
                continue;
            };
            match self.receive_contact(verifier, roster, &record, now) {
                Ok(true) => self.changed(roster),
                Ok(false) => {
                    self.queued.remove(&pair);
                }
                Err(Error::Backpressure { resume, .. }) => {
                    earliest = Some(resume.min(earliest.unwrap_or(resume)))
                }
                Err(error) => return Err(error),
            }
        }
        Ok(earliest)
    }

    pub fn request_move(
        &mut self,
        peer: Peer<'_>,
        key: &SigningKey,
        predecessor: Id,
        incarnation: Id,
    ) -> Result<MoveRequest, Error> {
        let remote = self.peer(peer)?;
        let roster = peer.access.roster;
        let seat = Seat::current(roster, self.local, incarnation).ok_or(Error::Ineligible)?;
        if remote.endpoint() == self.local
            || remote.account() != seat.account()
            || !self
                .members(roster)
                .iter()
                .any(|m| m.tenure == predecessor && m.seat.endpoint() == remote.endpoint())
        {
            return Err(Error::Ineligible);
        }
        let ordinal = self.next_ordinal(&seat)?;
        self.check_joiner(&seat, ordinal)?;
        let record = Record::sign(
            self.id(),
            MOVE,
            &seat,
            key,
            vec![
                bytes(&predecessor),
                seat_fields(&seat, ordinal),
                bytes(&roster.tip()),
                bytes(&peer.link.contact(self.id())),
            ],
        )?;
        Ok(MoveRequest {
            record,
            deadline: peer.now.saturating_add(crate::voice::TIMEOUT),
        })
    }

    pub fn hand_over<'a>(
        &'a mut self,
        verifier: &mut Verifier,
        peer: Peer<'a>,
        request: &Record,
    ) -> Result<Handover<'a>, Error> {
        let remote = self.peer(peer)?;
        let roster = peer.access.roster;
        if remote.endpoint() == self.local
            || remote.account()
                != Seat::current(roster, self.local, [0; 32])
                    .ok_or(Error::Ineligible)?
                    .account()
            || request.author != Author::of(&remote)
        {
            return Err(Error::Ineligible);
        }
        let own = self.own(roster)?;
        let checked = request.check(roster, self.id(), MOVE)?;
        checked.by(&remote)?;
        let [old, raw, tip, connection] = &checked.body[..] else {
            return Err(Error::Invalid);
        };
        let (seat, ordinal) = parse_seat(roster, raw)?;
        checked.by(&seat)?;
        if id(old)? != own.tenure
            || seat.account() != own.seat.account()
            || seat.endpoint() != remote.endpoint()
            || id(tip)? != roster.tip()
            || id(connection)? != peer.link.contact(self.id())
        {
            return Err(Error::Ineligible);
        }
        self.check_joiner(&seat, ordinal)?;
        verifier
            .budget(roster, remote.account())
            .charge(remote.account(), peer.now)?;
        Ok(Handover {
            room: self,
            roster,
            predecessor: own,
            successor: raw.clone(),
            request: checked.id,
        })
    }

    pub(super) fn retire(&mut self, roster: &Roster, record: &Record) -> Result<bool, Error> {
        let checked = record.check(roster, self.id(), RETIRE)?;
        let [old, Array(seat), _, request] = &checked.body[..] else {
            return Err(Error::Invalid);
        };
        id(request)?;
        let tenure = id(old)?;
        let predecessor = &self.tenure(tenure)?.seat;
        checked.by(predecessor)?;
        let [account, endpoint, _, _, _, _, _, Unsigned(ordinal)] = &seat[..] else {
            return Err(Error::Invalid);
        };
        if *ordinal == 0
            || id(account)? != predecessor.account()
            || id(endpoint)? == predecessor.endpoint()
        {
            return Err(Error::Invalid);
        }
        self.mark(tenure, checked.id, Update::Retirement(record.clone()))
    }

    /// Direct calls can wait for the other account's acceptance, but
    /// silence, a removal or an explicit leave is not a move request.
    pub fn awaiting_successor(&self, roster: &Roster, tenure: Id) -> bool {
        self.retirements.contains_key(&tenure)
            && !self.withdrawals.contains_key(&tenure)
            && self
                .tenures
                .get(&tenure)
                .is_some_and(|old| self.allowed(roster, &old.seat))
            && !self
                .tenures
                .values()
                .any(|t| t.replaces.is_some_and(|(old, _)| old == tenure))
    }

    pub fn accept_move(
        &mut self,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        key: &SigningKey,
        request: &MoveRequest,
        retirement: &Record,
    ) -> Result<Update, Error> {
        if peer.now >= request.deadline {
            return Err(Error::Expired);
        }
        let remote = self.peer(peer)?;
        let roster = peer.access.roster;
        let intent = request.record.check(roster, self.id(), MOVE)?;
        let [old, raw, tip, connection] = &intent.body[..] else {
            return Err(Error::Invalid);
        };
        let checked = retirement.check(roster, self.id(), RETIRE)?;
        if checked.body.get(..2) != Some(&intent.body[..2])
            || checked.body.get(3) != Some(&bytes(&intent.id))
            || id(tip)? != roster.tip()
            || id(connection)? != peer.link.contact(self.id())
            || self.withdrawals.contains_key(&id(old)?)
        {
            return Err(Error::Ineligible);
        }
        intent.by(&parse_seat(roster, raw)?.0)?;
        checked.by(&remote)?;
        let [old, raw, frontier, _] = &checked.body[..] else {
            return Err(Error::Invalid);
        };
        let old = id(old)?;
        checked.by(&self.tenure(old)?.seat)?;
        let (seat, ordinal) = parse_seat(roster, raw)?;
        if seat.endpoint() != self.local
            || seat.account() != remote.account()
            || frontier != &frontier_field(roster)
            || !self.allowed(roster, &self.tenure(old)?.seat)
        {
            return Err(Error::Ineligible);
        }
        self.check_joiner(&seat, ordinal)?;
        verifier
            .budget(roster, remote.account())
            .charge(remote.account(), peer.now)?;
        let acceptance = Record::sign(self.id(), ACCEPT, &seat, key, vec![bytes(&checked.id)])?;
        let id = acceptance.check(roster, self.id(), ACCEPT)?.id;
        let update = Update::Replacement {
            retirement: retirement.clone(),
            acceptance,
        };
        self.retire(roster, retirement)?;
        self.tenures.insert(
            id,
            Tenure {
                seat,
                ordinal,
                position: self.tenures[&old].position,
                departures: self.tenures[&old].departures.clone(),
                heads: roster.history_frontier().into(),
                replaces: Some((old, checked.id)),
                issuer: None,
                proof: Some(update.clone()),
            },
        );
        self.changed(roster);
        Ok(update)
    }

    pub(super) fn replace(
        &mut self,
        verifier: &mut Verifier,
        roster: &Roster,
        update: &Update,
        heads: &[Id],
        now: Duration,
        supplier: Id,
    ) -> Result<bool, Error> {
        let Update::Replacement {
            retirement,
            acceptance,
        } = update
        else {
            return Err(Error::Invalid);
        };
        let retired = retirement.check(roster, self.id(), RETIRE)?;
        let accepted = acceptance.check(roster, self.id(), ACCEPT)?;
        let [old, raw, frontier, _] = &retired.body[..] else {
            return Err(Error::Invalid);
        };
        let old = id(old)?;
        let prior = self.tenure(old)?;
        retired.by(&prior.seat)?;
        if accepted.reference()? != retired.id || accepted.account != retired.account {
            return Err(Error::Invalid);
        }
        if self.tenures.contains_key(&accepted.id) {
            return Ok(false);
        }
        let position = prior.position;
        // The predecessor already paid for this exact move. Reuse the
        // verified current view only; a historical reconstruction still
        // goes through the normal signer and supplier meter.
        let paid = self.paid_move == Some(retired.id);
        let past = if paid && *frontier == frontier_field(roster) {
            if !heads.is_empty() && heads != roster.history_frontier() {
                return Err(Error::Invalid);
            }
            roster
        } else {
            verifier.view(
                roster,
                frontier,
                heads,
                Charge {
                    account: accepted.account,
                    supplier,
                    now,
                },
            )?
        };
        let (seat, ordinal) = parse_seat(past, raw)?;
        accepted.by(&seat)?;
        if seat.endpoint() == prior.seat.endpoint()
            || !self.allowed(past, &prior.seat)
            || !self.allowed(past, &seat)
            || prior.heads.iter().any(|head| !past.has_control(head))
        {
            return Err(Error::Ineligible);
        }
        self.tenures.insert(
            accepted.id,
            Tenure {
                seat,
                ordinal,
                position,
                departures: prior.departures.clone(),
                heads: past.history_frontier().into(),
                replaces: Some((old, retired.id)),
                issuer: None,
                proof: Some(update.clone()),
            },
        );
        if paid {
            self.paid_move = None;
        }
        Ok(true)
    }
}
