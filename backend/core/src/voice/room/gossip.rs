//! One immutable outbound view and one inbound cursor per authenticated
//! link. Transport owns scheduling. The only way to apply a fetched proof
//! is through the ordinary room reducer, including its authority and meter.
use super::{records::*, *};
use crate::voice::TIMEOUT;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ops::Bound::{Excluded, Unbounded},
};

pub const RANGE: usize = 32;
pub const HEADS: usize = 64;
const OPAQUE_PER_ACCOUNT: usize = 64;

fn hash(root: Id) -> Sha256 {
    Sha256::new()
        .chain_update(b"lalia/voice/inventory\0")
        .chain_update(root)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub connection: Id,
    pub digest: Id,
    pub ask: Ask,
    pub sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Range(Option<Id>),
    Statement { key: Id, part: u8 },
    Frontier { key: Id, offset: usize },
    Departures { key: Id, offset: usize },
}

#[derive(Clone, Copy)]
pub struct Entry {
    pub key: Id,
    pub tenure: Option<(Id, u64)>,
}

pub enum Page {
    Range(Vec<Entry>, bool),
    Statement(Record),
    Frontier(Vec<Id>, bool),
    Departures(Vec<Id>),
    Absent,
    Gone,
}

struct Frozen {
    digest: Id,
    items: BTreeMap<Id, Update>,
    heads: BTreeMap<Id, (Id, u64, Arc<[Id]>)>,
    prefixes: BTreeMap<Id, Prefix>,
    served: Option<u64>,
}

impl Room {
    fn inventory_digest(&self, items: &BTreeMap<Id, Update>) -> Id {
        let mut hash = hash(self.id());
        for key in items.keys() {
            hash.update(key);
        }
        hash.finalize().into()
    }

    fn freeze(&self) -> Frozen {
        let items = self.inventory();
        let mut heads = BTreeMap::new();
        let mut prefixes = BTreeMap::new();
        for &key in items.keys() {
            if let Some(t) = self.tenures.get(&key) {
                heads.insert(key, (t.seat.grant().device, t.ordinal, t.heads.clone()));
                if t.replaces.is_none() && t.departures.len() > RANGE {
                    prefixes.insert(key, t.departures.clone());
                }
            }
        }
        Frozen {
            digest: self.inventory_digest(&items),
            items,
            heads,
            prefixes,
            served: None,
        }
    }

    pub fn digest(&self) -> Id {
        self.inventory_digest(&self.inventory())
    }

    fn publisher(&self, roster: &Roster, author: Author) -> Option<Id> {
        let seat = Seat::current(roster, roster.endpoint(&author.device)?, [0; 32])?;
        (Author::of(&seat) == author && self.allowed(roster, &seat)).then_some(seat.account())
    }

    pub(super) fn purge_opaque(&mut self, roster: &Roster) {
        let mut held = std::mem::take(&mut self.opaque);
        held.retain(|_, records| {
            records.retain(|_, record| self.publisher(roster, record.author).is_some());
            !records.is_empty()
        });
        self.opaque = held;
    }

    pub(super) fn remember_opaque(
        &mut self,
        verifier: &mut Verifier,
        roster: &Roster,
        record: &Record,
        now: Duration,
    ) -> Result<bool, Error> {
        let checked = record.authenticate(roster)?;
        if checked.fields().is_some()
            && matches!(
                checked.kind(),
                ROOT | JOIN
                    | PROPOSE
                    | CONFIRM
                    | LEAVE
                    | CONTACT
                    | MOVE
                    | RETIRE
                    | ACCEPT
                    | ABANDON
            )
        {
            return Err(Error::Invalid);
        }
        let Array(fields) = signed::decode(checked.field_bytes()).map_err(|_| Error::Invalid)?
        else {
            return Err(Error::Invalid);
        };
        if fields.first().map(id).transpose()? != Some(self.id()) {
            return Err(Error::Invalid);
        }
        let account = self
            .publisher(roster, record.author)
            .ok_or(Error::Ineligible)?;
        let held = self.opaque.entry(account).or_default();
        if held.contains_key(&checked.id())
            || held.len() == OPAQUE_PER_ACCOUNT
                && held
                    .keys()
                    .next_back()
                    .is_some_and(|&last| checked.id() > last)
        {
            return Ok(false);
        }
        verifier.budget(roster, account).charge(account, now)?;
        held.insert(checked.id(), record.clone());
        if held.len() > OPAQUE_PER_ACCOUNT {
            held.pop_last();
        }
        Ok(true)
    }
}

impl Update {
    fn part(&self, n: u8) -> Option<Record> {
        Some(
            match (self, n) {
                (Self::Admission { confirmation, .. }, 0) => confirmation,
                (Self::Admission { proposal, .. }, 1) => proposal,
                (Self::Admission { request, .. }, 2) => request,
                (Self::Replacement { acceptance, .. }, 0) => acceptance,
                (Self::Replacement { retirement, .. }, 1) => retirement,
                (
                    Self::Contact(r) | Self::Retirement(r) | Self::Withdrawal(r) | Self::Opaque(r),
                    0,
                ) => r,
                _ => return None,
            }
            .clone(),
        )
    }
}

#[derive(Default)]
pub struct Outgoing {
    view: Option<(Id, Frozen, Duration)>,
}

impl Outgoing {
    pub fn deadline(&self) -> Option<Duration> {
        self.view.as_ref().map(|(_, _, until)| *until)
    }

    pub fn expire(&mut self, now: Duration) {
        if self.deadline().is_some_and(|until| now >= until) {
            self.view = None;
        }
    }

    pub fn advertise(&mut self, room: &Room, peer: Peer<'_>) -> Result<Id, Error> {
        room.peer(peer)?;
        let view = room.freeze();
        let digest = view.digest;
        self.view = Some((
            peer.link.contact(room.id()),
            view,
            peer.now.saturating_add(TIMEOUT),
        ));
        Ok(digest)
    }

    pub fn answer(&mut self, room: &Room, peer: Peer<'_>, cursor: Cursor) -> Result<Page, Error> {
        room.peer(peer)?;
        self.expire(peer.now);
        let Some((link, view, until)) = &mut self.view else {
            return Ok(Page::Gone);
        };
        if *link != peer.link.contact(room.id()) {
            self.view = None;
            return Ok(Page::Gone);
        }
        if cursor.connection != *link || cursor.digest != view.digest {
            return Ok(Page::Gone);
        }
        let page = match cursor.ask {
            Ask::Range(after) => {
                let mut keys = view
                    .items
                    .range((after.map_or(Unbounded, Excluded), Unbounded));
                let entries = keys
                    .by_ref()
                    .take(RANGE)
                    .map(|(&key, update)| Entry {
                        key,
                        // An ended replacement may still determine the
                        // winning branch without any incoming reference.
                        tenure: match update {
                            Update::Admission { .. } => {
                                view.heads.get(&key).map(|(dev, n, _)| (*dev, *n))
                            }
                            _ => None,
                        },
                    })
                    .collect();
                Page::Range(entries, keys.next().is_none())
            }
            Ask::Statement { key, part } => view
                .items
                .get(&key)
                .and_then(|u| u.part(part))
                .map_or(Page::Absent, Page::Statement),
            Ask::Frontier { key, offset } => {
                let Some((_, _, heads)) = view.heads.get(&key) else {
                    return Ok(Page::Gone);
                };
                let rest = heads
                    .get(offset..)
                    .filter(|s| !s.is_empty())
                    .ok_or(Error::Invalid)?;
                Page::Frontier(rest[..HEADS.min(rest.len())].to_vec(), rest.len() <= HEADS)
            }
            Ask::Departures { key, offset } => {
                let Some(prefix) = view.prefixes.get(&key) else {
                    return Ok(Page::Gone);
                };
                if !offset.is_multiple_of(RANGE) || offset >= prefix.len() {
                    return Err(Error::Invalid);
                }
                Page::Departures(
                    prefix[offset..(offset + RANGE).min(prefix.len())]
                        .iter()
                        .map(|m| m.terminal)
                        .collect(),
                )
            }
        };
        if !matches!(page, Page::Gone) && view.served.is_none_or(|last| cursor.sequence > last) {
            view.served = Some(cursor.sequence);
            *until = peer.now.saturating_add(TIMEOUT);
        }
        Ok(page)
    }
}

/// Only one record bundle and one range in flight. Keep dependency IDs,
/// not a stack of unverified records or a recursive verifier.
struct Pass {
    cursor: Cursor,
    deadline: Duration,
    digest: Sha256,
    after: Option<Id>,
    end: bool,
    count: usize,
    // Non-proof records and work parked for this pass. Proofs are
    // dependencies: another link may install or compact one mid-pass.
    skip: BTreeSet<Id>,
    verified: BTreeSet<Id>,
    backpressured: bool,
    todo: VecDeque<Id>,
    chain: BTreeSet<Id>,
    parts: Vec<Record>,
    heads: Vec<Id>,
    expected: Option<(usize, Id)>,
    prefix: Vec<Id>,
}

// Only the verified part of this exact inventory survives a credit
// stop. Never carry a cursor, a partial bundle or a list of blocked IDs.
struct Parked {
    connection: Id,
    digest: Id,
    deadline: Duration,
    verified: BTreeSet<Id>,
}

#[derive(Default)]
pub struct Incoming {
    pass: Option<Pass>,
    newer: Option<Id>,
    refresh_at: Option<Duration>,
    parked: Option<Parked>,
}

impl Incoming {
    pub fn pins_proofs(&self) -> bool {
        self.verified().next().is_some()
    }

    pub(super) fn verified(&self) -> impl Iterator<Item = Id> + '_ {
        self.pass
            .iter()
            .flat_map(|p| &p.verified)
            .chain(self.parked.iter().flat_map(|p| &p.verified))
            .copied()
    }

    pub fn expire(&mut self, now: Duration) -> bool {
        if self.deadline().is_some_and(|at| now >= at) {
            let refresh = self.parked.is_none();
            self.cancel();
            return refresh;
        }
        false
    }

    pub fn deadline(&self) -> Option<Duration> {
        self.pass
            .as_ref()
            .map(|p| p.deadline)
            .or(self.refresh_at)
            .or_else(|| self.parked.as_ref().map(|p| p.deadline))
    }

    pub fn cancel(&mut self) {
        *self = Self::default();
    }

    pub fn advertised(
        &mut self,
        room: &Room,
        peer: Peer<'_>,
        digest: Id,
    ) -> Result<Option<Cursor>, Error> {
        if room.peer(peer).is_err() {
            self.cancel();
            return Err(Error::Ineligible);
        }
        let connection = peer.link.contact(room.id());
        if let Some(pass) = &self.pass {
            if pass.cursor.connection == connection && peer.now < pass.deadline {
                self.newer = (pass.cursor.digest != digest).then_some(digest);
                return Ok(None);
            }
            self.cancel();
        }
        self.refresh_at = None;
        let parked = self.parked.take();
        let items = room.inventory();
        if digest == room.inventory_digest(&items) {
            return Ok(None);
        }
        let cursor = Cursor {
            connection,
            digest,
            ask: Ask::Range(None),
            sequence: 0,
        };
        self.pass = Some(Pass {
            cursor,
            deadline: peer.now.saturating_add(TIMEOUT),
            digest: hash(room.id()),
            after: None,
            end: false,
            count: 0,
            verified: parked
                .filter(|p| {
                    p.connection == connection && p.digest == digest && peer.now < p.deadline
                })
                .map(|p| p.verified)
                .unwrap_or_default(),
            backpressured: false,
            skip: items.into_keys().filter(|id| !room.has_proof(id)).collect(),
            todo: VecDeque::new(),
            chain: BTreeSet::new(),
            parts: Vec::new(),
            heads: Vec::new(),
            expected: None,
            prefix: Vec::new(),
        });
        Ok(Some(cursor))
    }

    /// On a parked signer the caller schedules a future digest exchange
    /// and sends `next` immediately, so other accounts keep progressing.
    pub fn receive(
        &mut self,
        room: &mut Room,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        cursor: Cursor,
        page: Page,
    ) -> Result<Progress, Error> {
        let Some(pass) = self.pass.as_mut() else {
            return Ok(Progress::default());
        };
        if room.peer(peer).is_err() || peer.link.contact(room.id()) != pass.cursor.connection {
            self.cancel();
            return Err(Error::Ineligible);
        }
        if peer.now >= pass.deadline {
            self.cancel();
            return Err(Error::Expired);
        }
        if cursor != pass.cursor {
            return Ok(Progress::default());
        }
        let mut progress = Progress::default();
        match pass.advance(room, verifier, peer, page, &mut progress) {
            Ok(Some(ask)) => {
                pass.cursor.ask = ask;
                pass.cursor.sequence += 1;
                pass.deadline = peer.now.saturating_add(TIMEOUT);
                progress.next = Some(pass.cursor);
            }
            Ok(None) => {
                // The publisher may have expired its view while our
                // first request was in flight. Release all partial data
                // now, but never spin on an immediate Gone response.
                if progress.deferred == Some(Error::Expired) {
                    if self.newer.is_none() {
                        self.refresh_at = Some(pass.deadline);
                    }
                } else if pass.backpressured && !pass.verified.is_empty() {
                    self.parked = Some(Parked {
                        connection: cursor.connection,
                        digest: cursor.digest,
                        deadline: peer.now.saturating_add(TIMEOUT),
                        verified: std::mem::take(&mut pass.verified),
                    });
                }
                self.pass = None;
                progress.finished = true;
                if let Some(newer) = self.newer.take() {
                    progress.next = self.advertised(room, peer, newer)?;
                }
            }
            Err(e) => {
                self.cancel();
                return Err(e);
            }
        }
        Ok(progress)
    }
}

#[derive(Default)]
pub struct Progress {
    pub next: Option<Cursor>,
    pub finished: bool,
    pub changed: bool,
    pub deferred: Option<Error>,
}

impl Pass {
    fn advance(
        &mut self,
        room: &mut Room,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        page: Page,
        progress: &mut Progress,
    ) -> Result<Option<Ask>, Error> {
        match (self.cursor.ask, page) {
            (_, Page::Gone) => {
                progress.deferred = Some(Error::Expired);
                return Ok(None);
            }
            (Ask::Statement { key, part: 0 }, Page::Absent) if self.chain.contains(&key) => {
                let supplier = room.peer(peer)?.account();
                let result = verifier
                    .budget(peer.access.roster, supplier)
                    .charge(supplier, peer.now);
                self.defer(progress, result.err().unwrap_or(Error::MissingProof(key)));
            }
            (Ask::Range(_), Page::Range(entries, end)) => {
                if entries.len() > RANGE || !end && entries.len() != RANGE {
                    return Err(Error::Invalid);
                }
                self.count += entries.len();
                if self.count > MAX_SET_IDS {
                    return Err(Error::TooLarge);
                }
                for entry in entries {
                    let key = entry.key;
                    if self.after.is_some_and(|prior| key <= prior) {
                        return Err(Error::Invalid);
                    }
                    self.after = Some(key);
                    self.digest.update(key);
                    // Device and ordinal alone say nothing about the
                    // signed departure prefix of an unknown admission.
                    self.todo.push_back(key);
                }
                self.end = end;
            }
            (Ask::Statement { key, part }, Page::Statement(record)) => {
                let checked = match record.authenticate(peer.access.roster) {
                    Err(Error::MissingControls) => {
                        self.defer(progress, Error::MissingControls);
                        return self.next(room);
                    }
                    result => result?,
                };
                if part == 0 && checked.id() != key {
                    return Err(Error::Invalid);
                }
                if let Some(previous) = self.parts.last() {
                    let parent = previous.authenticate(peer.access.roster)?;
                    let [_, Array(body), _, _] = parent.fields().ok_or(Error::Unsupported)? else {
                        return Err(Error::Invalid);
                    };
                    let expected = match parent.kind() {
                        ACCEPT => RETIRE,
                        CONFIRM => PROPOSE,
                        PROPOSE => JOIN,
                        _ => return Err(Error::Invalid),
                    };
                    if checked.kind() != expected
                        || body.first().map(id).transpose()? != Some(checked.id())
                    {
                        return Err(Error::Invalid);
                    }
                }
                let more = checked.fields().is_some()
                    && matches!((part, checked.kind()), (0, CONFIRM | ACCEPT) | (1, PROPOSE));
                if part == 2
                    && let Some([_, Array(body), _, _]) = checked.fields()
                    && let [_, _, field] = body.as_slice()
                {
                    let limit = peer
                        .access
                        .roster
                        .certified_device_count(&record.author.revision);
                    self.expected = departures::detached(field, limit)?;
                }
                self.parts.push(record);
                if more {
                    return Ok(Some(Ask::Statement {
                        key,
                        part: part + 1,
                    }));
                }
                if self.expected.is_some() {
                    return Ok(Some(Ask::Departures { key, offset: 0 }));
                }
                if let Some(ask) = self.apply(room, verifier, peer, key, progress)? {
                    return Ok(Some(ask));
                }
            }
            (Ask::Departures { key, offset }, Page::Departures(page)) => {
                let (count, hash) = self.expected.ok_or(Error::Invalid)?;
                if offset != self.prefix.len() || page.len() != RANGE.min(count - offset) {
                    return Err(Error::Invalid);
                }
                self.prefix.extend(page);
                if self.prefix.len() < count {
                    return Ok(Some(Ask::Departures {
                        key,
                        offset: self.prefix.len(),
                    }));
                }
                if departures::digest(room.id(), self.prefix.iter().copied()) != hash {
                    // A substituted page is the relay's fault, not the
                    // signer's. Never spend the signer's replay budget.
                    let supplier = room.peer(peer)?.account();
                    verifier
                        .budget(peer.access.roster, supplier)
                        .charge(supplier, peer.now)?;
                    return Err(Error::Invalid);
                }
                if let Some(ask) = self.apply(room, verifier, peer, key, progress)? {
                    return Ok(Some(ask));
                }
            }
            (Ask::Frontier { key, .. }, Page::Frontier(heads, end)) => {
                if heads.is_empty()
                    || heads.len() > HEADS
                    || !end && heads.len() != HEADS
                    || self.heads.len() + heads.len()
                        > MAX_SET_IDS.min(peer.access.roster.controls().len() + 1)
                {
                    return Err(Error::Invalid);
                }
                self.heads.extend(heads);
                if !end {
                    return Ok(Some(Ask::Frontier {
                        key,
                        offset: self.heads.len(),
                    }));
                }
                if let Some(ask) = self.apply(room, verifier, peer, key, progress)? {
                    return Ok(Some(ask));
                }
            }
            _ => return Err(Error::Invalid),
        }
        self.next(room)
    }

    fn next(&mut self, room: &Room) -> Result<Option<Ask>, Error> {
        while let Some(&key) = self.todo.front() {
            if !room.has_proof(&key) && !self.skip.contains(&key) {
                return Ok(Some(Ask::Statement { key, part: 0 }));
            }
            self.chain.remove(&key);
            self.todo.pop_front();
        }
        if !self.end {
            return Ok(Some(Ask::Range(self.after)));
        }
        let actual: Id = self.digest.clone().finalize().into();
        if actual != self.cursor.digest {
            return Err(Error::Invalid);
        }
        Ok(None)
    }

    fn defer(&mut self, progress: &mut Progress, error: Error) {
        self.backpressured |= matches!(error, Error::Backpressure { .. });
        progress.deferred = Some(error);
        // Skip only the stalled dependency chain, never the next range.
        for _ in 0..=self.chain.len() {
            if let Some(key) = self.todo.pop_front() {
                self.skip.insert(key);
            }
        }
        self.chain.clear();
        self.clear_parts();
    }

    fn clear_parts(&mut self) {
        self.parts.clear();
        self.heads.clear();
        self.expected = None;
        self.prefix.clear();
    }

    fn apply(
        &mut self,
        room: &mut Room,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        key: Id,
        progress: &mut Progress,
    ) -> Result<Option<Ask>, Error> {
        let update = match &self.parts[..] {
            [confirmation, proposal, request] => Update::Admission {
                request: request.clone(),
                proposal: proposal.clone(),
                confirmation: confirmation.clone(),
            },
            [acceptance, retirement] => Update::Replacement {
                retirement: retirement.clone(),
                acceptance: acceptance.clone(),
            },
            [single] => {
                let tag = single.authenticate(peer.access.roster)?;
                match tag.fields().map(|_| tag.kind()) {
                    Some(CONTACT) => Update::Contact(single.clone()),
                    Some(LEAVE) => Update::Withdrawal(single.clone()),
                    Some(RETIRE) => Update::Retirement(single.clone()),
                    _ => Update::Opaque(single.clone()),
                }
            }
            _ => return Err(Error::Invalid),
        };
        let label = (room.epoch, room.revision);
        let result = room.receive_with_prefix(
            verifier,
            peer,
            &update,
            &self.heads,
            self.expected.map(|_| self.prefix.as_slice()),
        );
        // An old seat can be retired immediately even when the successor
        // cannot be projected until a later page or budget refill.
        progress.changed = label != (room.epoch, room.revision);
        match result {
            Err(Error::NeedFrontier(_)) if self.heads.is_empty() => {
                return Ok(Some(Ask::Frontier { key, offset: 0 }));
            }
            Err(Error::MissingProof(parent)) => {
                if room.has_proof(&parent) {
                    return Err(Error::Invalid);
                }
                if self.skip.contains(&parent) {
                    self.defer(progress, Error::MissingProof(parent));
                    return Ok(None);
                }
                if self.chain.len() >= MAX_SET_IDS || !self.chain.insert(parent) {
                    return Err(Error::Invalid);
                }
                self.todo.push_front(parent);
                self.clear_parts();
                return Ok(None);
            }
            Err(e @ (Error::Backpressure { .. } | Error::MissingControls)) => {
                self.defer(progress, e);
                return Ok(None);
            }
            Err(error) => return Err(error),
            Ok(changed) => {
                progress.changed |= changed;
                if room.has_proof(&key) {
                    if self.verified.insert(key) && self.verified.len() > MAX_SET_IDS {
                        return Err(Error::TooLarge);
                    }
                } else {
                    self.skip.insert(key);
                }
                self.chain.remove(&key);
            }
        }
        self.todo.pop_front();
        self.clear_parts();
        Ok(None)
    }
}
