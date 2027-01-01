//! Small history oracle. Keep original inputs, rescan them for derived
//! answers, and retain only facts whose order matters across commits.
use super::*;
use std::cmp::Reverse;
use std::sync::LazyLock;

// Rescanning the reader × key product should not need a signing key
// derivation at every listing, membership and ownership comparison.
pub(super) const DEVICES: [u8; 4] = [1, 2, 3, 4];
pub(super) fn device(d: u8) -> DeviceId {
    static IDS: LazyLock<[DeviceId; 4]> = LazyLock::new(|| DEVICES.map(seed_dev));
    IDS[usize::from(d - 1)]
}

pub(super) type Slot = (AudienceId, DeviceId, EventId);

pub(super) fn recent_key(post: &Post, n: i64) -> Vec<u8> {
    let distance = lalia_proto::sync::Hour::MAX.value() - post.rank.0.unwrap();
    [distance.to_be_bytes(), (i64::MAX - n).to_be_bytes()].concat()
}

#[derive(Clone)]
pub(super) struct Saved {
    pub post: Post,
    // The author is resolved once, even when the eventual repair is
    // offered under a head that no longer identifies an author.
    pub author: Option<AuthorId>,
    pub received: i64,
    pub status: Status,
    pub inclusion: Option<(i64, Option<Session>)>,
    pub delivered: bool,
    pub damaged: bool,
}

impl Saved {
    pub fn slot(&self) -> Slot {
        let p = &self.post.input;
        (p.chat, p.device, p.event_id)
    }

    pub fn charge(&self) -> u64 {
        let e = &self.post.envelope;
        if self.status == Status::HeldSeal {
            charge_bytes(e)
        } else {
            0
        }
    }
}

pub(super) fn charge_bytes(e: &SignedEnvelope) -> u64 {
    u64::try_from(8 + e.domain.len() + 32 + 64 + 8 + e.payload.len()).unwrap()
}

#[derive(Clone)]
pub(super) struct Control {
    pub a: AudienceId,
    pub env: SignedEnvelope,
    pub fact: ControlFact,
    pub inclusion: Option<(i64, Option<Session>)>,
    pub damaged: bool,
    pub charge: u64,
    pub received: i64,
}

#[derive(Clone)]
pub(super) enum ControlFact {
    Wrap(PersistedSenderKey, DeviceId),
    Seal(Vec<(EventId, EntryHash)>),
    Witness,
    Left(MemberId),
}

impl ControlFact {
    pub fn membership(&self) -> bool {
        matches!(self, Self::Witness | Self::Left(_))
    }

    pub fn person(&self) -> Option<MemberId> {
        match self {
            Self::Left(person) => Some(*person),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Roles {
    pub closed: bool,
    pub granted: bool,
    pub blind: bool,
    pub unlisted: bool,
    // Device 2 stays in the roster, but no longer active.
    pub revoked: bool,
    pub sealer: Sealer,
    pub founder: First,
}

/// Which devices of the founder are confirmed: device 1, which is the local
/// one, device 3, both or none. Any other is a login that nobody confirmed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum First {
    #[default]
    Local,
    Both,
    Other,
    Neither,
}

// The device of a third person: a channel administrator, and a member of
// the group DM. Losing this source need not change either the local
// device's ability to seal or the target's listing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Sealer {
    #[default]
    Active,
    /// It writes and reads as before, but nobody has confirmed it.
    Login,
    Inactive,
    Unlisted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Due {
    Enumerate(DeviceId),
    Inclusion(AudienceId, DeviceId),
    Recount(AudienceId, DeviceId),
    Wraps(AudienceId, DeviceId),
    Recheck(AudienceId, DeviceId),
    Seals(AudienceId, DeviceId),
    Proof(AudienceId),
}

#[derive(Clone)]
pub(super) struct Model {
    pub head: u64,
    pub head_hash: [u8; 32],
    pub roles: Roles,
    // The old-reader, relay and final re-enrollment branches change
    // devices outside the ordinary roster draw.
    pub absent: Option<DeviceId>,
    pub second_owner: u8,
    pub body: bool,
    pub introduced: bool,
    pub marks: BTreeSet<(DeviceId, MemberId)>,
    pub leave: Option<Receipt>,
    pub book: PersistedKeyBook,
    pub limits: Limits,
    pub saved: BTreeMap<EntryHash, Saved>,
    pub controls: BTreeMap<EntryHash, Control>,
    /// The order in which the records came: the number of their rows.
    pub rows: BTreeMap<EntryHash, i64>,
    /// No number is given out twice, also not that of a record that is gone.
    last_row: i64,
    // Published totals remain at the last completed recount while the
    // signer is blocked. No page cursor or work queue is predicted.
    pub frozen: BTreeMap<(AudienceId, DeviceId), Charge>,
    pub high: BTreeMap<AudienceId, i64>,
    pub nr: i64,
    pub winners: BTreeMap<Slot, (EntryHash, i64, i64)>,
    // A post that moved to its own notice leaves a mark at the old
    // item. Returning to that item reuses its first arrival.
    pub departures: BTreeMap<Slot, (i64, i64)>,
    pub assigned: Vec<(AudienceId, DeviceId, EventId, i64)>,
    pub receipts: BTreeMap<(AudienceId, String), (EventId, i64)>,
    pub proofs: BTreeMap<AudienceId, (Proof, Option<Proof>)>,
    pub waiting: BTreeMap<(AudienceId, DeviceId, DeviceId), bool>,
    /// A covering wrap was lost here, and Share has not replaced it yet.
    pub uncovered: BTreeSet<AudienceId>,
    /// A store without views gets one for every chat with a right in it, also
    /// for those without a message.
    pub viewed: BTreeSet<AudienceId>,
}

impl Model {
    pub fn new(book: PersistedKeyBook, limits: Limits, head_hash: [u8; 32]) -> Self {
        Self {
            head: 1,
            head_hash,
            roles: Roles::default(),
            absent: None,
            second_owner: 2,
            body: false,
            introduced: false,
            marks: BTreeSet::new(),
            leave: None,
            book,
            limits,
            saved: BTreeMap::new(),
            controls: BTreeMap::new(),
            rows: BTreeMap::new(),
            last_row: 0,
            frozen: BTreeMap::new(),
            high: scopes().map(|a| (a, 0)).collect(),
            nr: 0,
            winners: BTreeMap::new(),
            departures: BTreeMap::new(),
            assigned: Vec::new(),
            receipts: BTreeMap::new(),
            proofs: BTreeMap::new(),
            waiting: BTreeMap::new(),
            uncovered: BTreeSet::new(),
            viewed: BTreeSet::new(),
        }
    }

    pub fn writes(&self, a: AudienceId, d: DeviceId) -> bool {
        if !self.active(d) {
            return false;
        }
        if a.is_personal_id() {
            return [1, 2, 4]
                .into_iter()
                .any(|p| a == home(p) && self.owner(d) == Some(seed_member(p)));
        }
        if a.is_group_dm_id() {
            return self.established() && self.member(d) && !self.departed(d);
        }
        if d == device(4) {
            true
        } else if d == device(2) && self.second_owner == 2 {
            a == rooms()[0] || self.roles.granted
        } else {
            (d != device(1) || !self.roles.blind) && (a == rooms()[1] || !self.roles.closed)
        }
    }

    pub fn listed(&self, d: DeviceId) -> bool {
        self.absent != Some(d)
            && (d != device(2) || !self.roles.unlisted)
            && (d != device(4) || self.roles.sealer != Sealer::Unlisted)
    }

    pub fn active(&self, d: DeviceId) -> bool {
        self.listed(d)
            && (d != device(2) || !self.roles.revoked)
            && (d != device(4) || self.roles.sealer != Sealer::Inactive)
    }

    /// Whether the roster names this device as one that nobody had to confirm.
    pub fn first(&self, d: DeviceId) -> bool {
        self.owner(d).is_some()
            && if d == device(1) {
                matches!(self.roles.founder, First::Local | First::Both)
            } else if d == device(3) {
                matches!(self.roles.founder, First::Other | First::Both)
            } else if d == device(4) {
                self.roles.sealer != Sealer::Login
            } else {
                self.second_owner == 2
            }
    }

    // Whether a record signed by this device needs another signature to
    // count. In the DM that depends on the device, never on a departure.
    pub fn distrusted(&self, a: AudienceId, d: DeviceId) -> bool {
        if a.is_group_dm_id() {
            !(self.body && self.active(d) && self.member(d))
        } else {
            !self.writes(a, d)
        }
    }

    pub fn member(&self, d: DeviceId) -> bool {
        self.listed(d) && (d != device(1) || !self.roles.blind)
    }

    pub fn owner(&self, d: DeviceId) -> Option<MemberId> {
        self.member(d).then(|| {
            seed_member(if d == device(2) {
                self.second_owner
            } else if d == device(4) {
                4
            } else {
                1
            })
        })
    }

    pub fn witnessed(&self) -> bool {
        self.controls
            .values()
            .any(|c| matches!(c.fact, ControlFact::Witness) && self.member(c.env.signer))
    }

    pub fn established(&self) -> bool {
        self.body && self.witnessed()
    }

    pub fn departed(&self, d: DeviceId) -> bool {
        self.body
            && self.owner(d).is_some_and(|person| {
                self.controls
                    .values()
                    .filter_map(|c| Some((c.env.signer, c.fact.person()?)))
                    .chain(self.marks.iter().copied())
                    .any(|(signer, p)| p == person && self.owner(signer) == Some(person))
            })
    }

    pub fn incumbent(&self, c: &Control) -> Option<EntryHash> {
        self.controls
            .iter()
            .find(|(_, v)| {
                v.a == c.a
                    && v.env.signer == c.env.signer
                    && v.fact.membership()
                    && v.fact.person() == c.fact.person()
            })
            .map(|(&id, _)| id)
    }

    pub fn changes_slot(&self, c: &Control) -> bool {
        !self.body || self.incumbent(c).is_none_or(|id| record_id(&c.env) < id)
    }

    pub fn membership(&mut self, mut c: Control, origin: Option<Session>) -> Outcome {
        let before = self.clone();
        let a = c.a;
        let d = c.env.signer;
        let id = record_id(&c.env);
        self.body = true;
        let old = self.incumbent(&c);
        if old.is_none_or(|prior| id < prior) {
            if let Some(prior) = old {
                self.controls.remove(&prior);
                self.rows.remove(&prior);
            }
            if let Some(person) = c.fact.person() {
                self.marks.remove(&(d, person));
            }
            c.inclusion = self.include(a, origin);
            self.number(id);
            self.controls.insert(id, c);
        }
        self.changed_rights(&before, a);
        if old.is_some_and(|prior| prior < id) {
            Outcome::Superseded
        } else {
            Outcome::Stored
        }
    }

    pub fn damage_membership(&mut self, id: Option<EntryHash>) {
        let before = self.clone();
        if let Some(id) = id {
            let c = self.controls.remove(&id).unwrap();
            self.rows.remove(&id);
            if let Some(person) = c.fact.person() {
                self.marks.insert((c.env.signer, person));
            }
        } else {
            self.body = false;
        }
        self.changed_rights(&before, dm());
    }

    pub fn full_pair(&self, a: AudienceId, peer: DeviceId) -> bool {
        let local = seed_dev(1);
        peer != local
            && self.writes(a, peer)
            && (self.writes(a, local)
                || self.roles.blind && (!a.is_group_dm_id() || self.established()))
    }

    fn changed_rights(&mut self, before: &Self, a: AudienceId) {
        // The offer is scoped to the peer, even when it relays somebody
        // else's record. A signer losing authority does not by itself
        // retire a wait for that record.
        self.waiting = std::mem::take(&mut self.waiting)
            .into_iter()
            .filter(|&((chat, _, peer), _)| chat != a || self.full_pair(a, peer))
            .collect();
        for d in [seed_dev(1), seed_dev(2), seed_dev(3), seed_dev(4)] {
            let changed = self.distrusted(a, d) != before.distrusted(a, d);
            if changed && !self.distrusted(a, d) {
                self.room(a, d);
            }
            if changed
                && self
                    .controls
                    .values()
                    .any(|c| c.a == a && c.env.signer == d && !c.fact.membership())
            {
                self.frozen.insert((a, d), before.charge(a, d));
            }
        }
    }

    // All seals in this history name device 2. In a channel an active
    // administrator can attest even outside the audience, if the device is
    // confirmed. This does not confer access to classify an entry or exempt
    // a control from charge. A login can seal for its own person while nobody
    // of them is confirmed.
    pub fn sealer(&self, a: AudienceId, d: DeviceId) -> bool {
        if a.is_group_dm_id() {
            return self.established()
                && self.listed(device(2))
                && d != device(2)
                && !self.distrusted(a, d)
                && self.vouches(d);
        }
        self.listed(device(2))
            && d != device(2)
            && self.active(d)
            && (self.first(d) || self.vouches(d) && self.writes(a, d))
    }

    fn vouches(&self, d: DeviceId) -> bool {
        let sure = |e: DeviceId| self.active(e) && self.first(e);
        let own = |e: DeviceId| self.owner(e).is_some() && self.owner(e) == self.owner(device(2));
        sure(d)
            || own(d)
                && ![1, 2, 3, 4]
                    .map(device)
                    .into_iter()
                    .any(|e| own(e) && sure(e))
    }

    pub fn sources(&self, post: &Post) -> BTreeSet<EntryHash> {
        let p = &post.input;
        if p.device != seed_dev(2) {
            return BTreeSet::new();
        }
        let pair = (p.event_id, post.id());
        self.controls
            .iter()
            .filter_map(|(&id, c)| {
                (c.a == p.chat
                    && !c.damaged
                    && matches!(&c.fact, ControlFact::Seal(pairs) if pairs.contains(&pair))
                    && self.sealer(c.a, c.env.signer))
                .then_some(id)
            })
            .collect()
    }

    pub fn needs_seal(&self, id: EntryHash) -> bool {
        let r = &self.saved[&id];
        let (a, d, _) = r.slot();
        let local = seed_dev(1);
        !r.damaged
            && r.status == Status::Admitted
            && d == seed_dev(2)
            && self.uncovered(&r.post) == Some(Status::HeldSeal)
            && self.writes(a, local)
            && self.sealer(a, local)
            && self.sources(&r.post).is_empty()
    }

    pub fn number(&mut self, id: EntryHash) {
        self.rows.entry(id).or_insert_with(|| {
            self.last_row += 1;
            self.last_row
        });
    }

    /// A converted store counts on from the highest number that is left. No
    /// entry and no job in it knows a number whose record has gone.
    pub fn converted(&mut self) {
        self.last_row = self.rows.values().copied().max().unwrap_or(0);
    }

    /// Is this record in the part of a walk by number that a page covers?
    fn walked(&self, id: &EntryHash, cursor: &[u8], through: Option<&[u8]>) -> bool {
        let n = &self.rows[id].to_be_bytes()[..];
        n > cursor && through.is_none_or(|end| n <= end)
    }

    pub fn recheck_key(&self, id: EntryHash) -> Vec<u8> {
        let post = &self.saved[&id].post;
        if self.distrusted(post.input.chat, post.input.device) {
            recent_key(post, self.rows[&id])
        } else {
            id.as_bytes().to_vec()
        }
    }

    pub fn seal_page(
        &self,
        a: AudienceId,
        d: DeviceId,
        cursor: &[u8],
    ) -> Vec<(EventId, EntryHash)> {
        // Covered and damaged admitted rows consume page space too.
        let mut rows: Vec<_> = self
            .saved
            .iter()
            .filter(|(id, r)| {
                (r.slot().0, r.slot().1) == (a, d)
                    && r.status == Status::Admitted
                    && self.walked(id, cursor, None)
            })
            .collect();
        rows.sort_by_key(|(id, _)| self.rows[id]);
        rows.into_iter()
            .take(K)
            .filter(|(id, _)| self.needs_seal(**id))
            .map(|(&id, r)| (r.slot().2, id))
            .collect()
    }

    pub fn usable_wrap(&self, c: &Control) -> bool {
        let ControlFact::Wrap(k, _) = &c.fact else {
            return false;
        };
        !c.damaged
            && self.writes(c.a, seed_dev(1))
            && self.role(c.a, c.env.signer, k.sender_device, seed_dev(1))
            && !self.book.keys.iter().any(|key| {
                key.audience_id == c.a
                    && key.sender_device == k.sender_device
                    && key.key_id == k.key_id
            })
    }

    pub fn installed(&self, post: &Post) -> bool {
        let body: EncryptedEntryBody = decode(&post.envelope.payload).unwrap();
        self.book.keys.iter().any(|k| {
            k.audience_id == post.input.chat
                && k.sender_device == post.input.device
                && k.key_id == body.key_id
        })
    }

    // Ignore prior admission and all seal evidence. NoAccess and an
    // unlisted signer yield no new classification. A departure is no
    // input here: only the author's own device and person count.
    fn uncovered(&self, post: &Post) -> Option<Status> {
        let a = post.input.chat;
        if (a.is_group_dm_id() && !self.established())
            || (!self.roles.blind && !self.writes(a, seed_dev(1)))
            || !self.listed(post.input.device)
        {
            return None;
        }
        Some(if self.distrusted(a, post.input.device) {
            Status::HeldSeal
        } else {
            self.eligible(post)
        })
    }

    fn eligible(&self, post: &Post) -> Status {
        if self.roles.blind {
            Status::Blind
        } else if self.installed(post) {
            Status::Admitted
        } else {
            Status::Key
        }
    }

    pub fn status(&self, post: &Post) -> Status {
        let prior = self.saved.get(&post.id()).map(|r| r.status);
        if prior == Some(Status::Admitted) {
            return Status::Admitted;
        }
        match self.uncovered(post) {
            None => prior.expect("new record without access"),
            Some(Status::HeldSeal) if !self.sources(post).is_empty() => self.eligible(post),
            Some(status) => status,
        }
    }

    pub fn next(&self, a: AudienceId, d: DeviceId) -> u64 {
        self.saved
            .values()
            .filter(|r| r.slot().0 == a && r.slot().1 == d)
            .map(|r| r.post.sequence)
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn charge(&self, a: AudienceId, d: DeviceId) -> Charge {
        if let Some(&prior) = self.frozen.get(&(a, d)) {
            return prior;
        }
        let mut total = Charge::default();
        for c in self
            .controls
            .values()
            .filter(|c| c.a == a && c.env.signer == d)
        {
            total.records += u64::from(c.charge > 0);
            total.bytes += c.charge;
        }
        for r in self
            .saved
            .values()
            .filter(|r| r.slot().0 == a && r.slot().1 == d)
        {
            total.records += u64::from(r.charge() > 0);
            total.bytes += r.charge();
        }
        total
    }

    fn refuse(
        &mut self,
        a: AudienceId,
        d: DeviceId,
        origin: Option<Session>,
        bytes: u64,
        at_event_cap: bool,
    ) -> bool {
        if bytes == 0 {
            return false;
        }
        let total = self.charge(a, d);
        if self.frozen.contains_key(&(a, d))
            || total.records >= self.limits.records
            || total.bytes + bytes > self.limits.bytes
            || at_event_cap
        {
            self.waiting
                .entry((a, d, origin.unwrap().peer))
                .or_insert(false);
            return true;
        }
        false
    }

    fn include(
        &mut self,
        a: AudienceId,
        origin: Option<Session>,
    ) -> Option<(i64, Option<Session>)> {
        let high = self.high.get_mut(&a).unwrap();
        *high += 1;
        Some((*high, origin))
    }

    pub fn control(&mut self, mut c: Control, origin: Option<Session>) -> Outcome {
        let id = record_id(&c.env);
        let a = c.a;
        let d = c.env.signer;
        c.charge = if self.distrusted(a, d) {
            charge_bytes(&c.env)
        } else {
            0
        };
        if let Some(old) = self.controls.get(&id) {
            if !old.damaged {
                return Outcome::Stored;
            }
            c.received = old.received;
            if old.charge > c.charge && !self.frozen.contains_key(&(a, d)) {
                self.room(a, d);
            }
        } else if self.refuse(a, d, origin, c.charge, false) {
            return Outcome::RefusedCap;
        }
        c.damaged = false;
        c.inclusion = self.include(a, origin);
        if matches!(c.fact, ControlFact::Seal(_)) && self.sealer(a, d) {
            self.room(a, seed_dev(2));
        }
        self.number(id);
        self.controls.insert(id, c);
        Outcome::Stored
    }

    fn room(&mut self, a: AudienceId, d: DeviceId) {
        for (&(chat, signer, _), due) in &mut self.waiting {
            if (chat, signer) == (a, d) {
                *due = true;
            }
        }
    }

    fn admit(&mut self, id: EntryHash) {
        let row = &self.saved[&id];
        if row.status != Status::Admitted {
            return;
        }
        let slot = row.slot();
        let notice = row.post.notice().is_some();
        if row.author.is_none() {
            let author = self.owner(slot.1).expect("admission needs a listed author");
            self.saved.get_mut(&id).unwrap().author = Some(AuthorId::Member(author));
        }
        let winner = self
            .saved
            .iter()
            .filter(|(_, r)| r.slot() == slot && r.status == Status::Admitted)
            .max_by_key(|(hash, r)| (r.post.sequence, Reverse(**hash)))
            .unwrap()
            .0;
        let prior = self.winners.get(&slot).copied();
        if *winner != id || prior.is_some_and(|p| p.0 == id) {
            return;
        }
        let mut first = None;
        if let Some((old, _, arrival)) = prior {
            let was_notice = self.saved[&old].post.notice().is_some();
            if was_notice == notice {
                first = Some(arrival);
            } else if notice {
                self.nr += 1;
                assert!(self.departures.insert(slot, (self.nr, arrival)).is_none());
            } else {
                first = self.departures.remove(&slot).map(|p| p.1);
            }
        }
        self.nr += 1;
        self.assigned.push((slot.0, slot.1, slot.2, self.nr));
        self.winners
            .insert(slot, (id, self.nr, first.unwrap_or(self.nr)));
    }

    pub fn store(&mut self, post: &Post, origin: Option<Session>, received: i64) -> Outcome {
        let id = post.id();
        let prior = self.saved.get(&id);
        if prior.is_some_and(|p| !p.damaged) {
            return Outcome::Stored;
        }
        let row = Saved {
            post: post.clone(),
            author: prior.and_then(|p| p.author),
            status: self.status(post),
            received: prior.map_or(received, |p| p.received),
            delivered: prior.is_some_and(|p| p.delivered),
            damaged: false,
            inclusion: None,
        };
        let (a, d, _) = row.slot();
        let old_charge = prior.map(Saved::charge);
        if old_charge.is_none() && row.charge() > 0 {
            let count = self
                .saved
                .values()
                .filter(|r| r.slot() == row.slot() && r.charge() > 0)
                .count();
            if self.refuse(
                a,
                d,
                origin,
                row.charge(),
                u64::try_from(count).unwrap() >= self.limits.per_event,
            ) {
                return Outcome::RefusedCap;
            }
        }
        if old_charge.is_some_and(|n| n > row.charge()) && !self.frozen.contains_key(&(a, d)) {
            self.room(a, d);
        }
        let inclusion = if self.listed(d) {
            self.include(a, origin)
        } else {
            None
        };
        self.number(id);
        self.saved.insert(id, Saved { inclusion, ..row });
        self.admit(id);
        Outcome::Stored
    }

    pub fn authority(
        &mut self,
        head: Option<(u64, [u8; 32], Roles)>,
        book: Option<PersistedKeyBook>,
    ) {
        if let Some((n, hash, roles)) = head {
            self.head = n;
            self.head_hash = hash;
            let before = self.clone();
            self.roles = roles;
            for a in audiences() {
                self.changed_rights(&before, a);
            }
        }
        if let Some(next) = book {
            self.book = next;
        }
    }

    pub fn complete(&mut self, s: Session, cut: i64) {
        let a = s.audience;
        let p = Proof {
            session: s,
            cut,
            version: self.head,
            body_hash: self.head_hash,
        };
        if let Some((active, next)) = self.proofs.get_mut(&a) {
            if cut > next.unwrap_or(*active).cut {
                *next = Some(p);
            }
        } else if self.saved.values().any(|r| {
            r.slot().0 == a
                && r.slot().1 == seed_dev(1)
                && !r.delivered
                && r.inclusion.is_some_and(|(seq, _)| seq <= cut)
        }) {
            self.proofs.insert(a, (p, None));
        }
    }

    /// Rescan the interval the store claims to have finished. The job
    /// scheduler, its generation numbers and page sizing are not model inputs.
    pub fn page(&mut self, job: Due, cursor: &[u8], through: Option<&[u8]>) -> Vec<EntryHash> {
        let mut open = Vec::new();
        match job {
            Due::Proof(a) => {
                let (proof, next) = self.proofs.remove(&a).unwrap();
                for r in self.saved.values_mut() {
                    if r.slot().0 == a
                        && r.slot().1 == seed_dev(1)
                        && r.inclusion.is_some_and(|(seq, _)| seq <= proof.cut)
                    {
                        r.delivered = true;
                    }
                }
                if let Some(p) = next {
                    self.proofs.insert(a, (p, None));
                }
            }
            Due::Recheck(a, d) => {
                let mut ids: Vec<_> = self
                    .saved
                    .iter()
                    .filter(|(_, r)| {
                        r.slot().0 == a && r.slot().1 == d && r.status != Status::Admitted
                    })
                    .map(|(&id, _)| (self.recheck_key(id), id))
                    .filter(|(key, _)| {
                        key.as_slice() > cursor && through.is_none_or(|end| key.as_slice() <= end)
                    })
                    .collect();
                ids.sort_unstable();
                for (_, id) in ids {
                    let r = &self.saved[&id];
                    if r.damaged {
                        continue;
                    }
                    let status = self.status(&r.post);
                    if status == Status::Admitted {
                        open.push(id);
                    }
                    if r.charge() > 0
                        && status != Status::HeldSeal
                        && !self.frozen.contains_key(&(a, d))
                    {
                        self.room(a, d);
                    }
                    self.saved.get_mut(&id).unwrap().status = status;
                    self.admit(id);
                }
            }
            Due::Inclusion(a, d) => {
                let mut ids: Vec<_> = self
                    .saved
                    .iter()
                    .filter(|(_, r)| r.slot().0 == a && r.slot().1 == d)
                    .map(|(&id, r)| (id, r.damaged, r.inclusion.is_some()))
                    .chain(
                        self.controls
                            .iter()
                            .filter(|(_, c)| c.a == a && c.env.signer == d)
                            .map(|(&id, c)| (id, c.damaged, c.inclusion.is_some())),
                    )
                    .collect();
                ids.sort_by_key(|(id, ..)| self.rows[id]);
                for (id, damaged, included) in ids {
                    if !self.walked(&id, cursor, through) {
                        continue;
                    }
                    let wanted = self.listed(d) && !damaged;
                    if included == wanted {
                        continue;
                    }
                    let value = if wanted { self.include(a, None) } else { None };
                    if let Some(r) = self.saved.get_mut(&id) {
                        r.inclusion = value;
                    } else {
                        self.controls.get_mut(&id).unwrap().inclusion = value;
                    }
                }
            }
            Due::Recount(a, d) => {
                let charged = self.distrusted(a, d);
                let ids: Vec<_> = self
                    .controls
                    .keys()
                    .copied()
                    .filter(|id| self.walked(id, cursor, through))
                    .collect();
                for id in ids {
                    let c = self.controls.get_mut(&id).unwrap();
                    if !c.fact.membership() && c.a == a && c.env.signer == d {
                        c.charge = if charged { charge_bytes(&c.env) } else { 0 };
                    }
                }
                if through.is_none() {
                    self.frozen.remove(&(a, d)).expect("unsolicited recount");
                    self.room(a, d);
                }
            }
            Due::Seals(..) | Due::Wraps(..) | Due::Enumerate(_) => {}
        }
        open
    }
}
