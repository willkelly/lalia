//! One outgoing attempt per wanted device. Attempts and links share a
//! handle: a late success, report or close cannot affect a replacement.
use std::collections::{BTreeMap, BTreeSet};

use super::Frame;
use super::candidate::Candidate;
use crate::ids::{DeviceId, NetworkId};
use crate::roster::RosterState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Handle {
    pub peer: DeviceId,
    serial: u64,
}

impl Handle {
    pub(super) fn fresh(next: &mut u64, peer: DeviceId) -> Self {
        *next += 1;
        Self {
            peer,
            serial: *next,
        }
    }
}

pub(super) const HANDSHAKE_MS: u64 = 15_000;

/// Roster order: the higher version, then the lower hash.
pub(super) fn above(a: (u64, [u8; 32]), b: (u64, [u8; 32])) -> bool {
    a.0 > b.0 || (a.0 == b.0 && a.1 < b.1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Absent,
    Ending,
    Linked,
    Dialling,
    Waiting { due_ms: u64 },
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    contact: u64,
    pub cancelled: bool,
    pub hello_due: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Transport,
    HandshakeTimeout,
    Protocol,
    InboundLimit,
    Cancelled,
    Draining,
    Inactive,
    NotConnected,
    StaleStart,
    /// This device was cut off, which says nothing about the peer.
    Offline,
}

#[derive(Debug)]
pub struct Snapshot<'a> {
    pub state: State,
    pub outgoing: Option<Handle>,
    pub attempts: &'a BTreeMap<Handle, Attempt>,
    pub closing: &'a BTreeSet<Handle>,
    pub links: &'a BTreeMap<Handle, (u64, [u8; 32])>,
    pub generation: Option<Handle>,
    pub start: Option<[u8; 16]>,
    pub report: Option<&'a (u64, BTreeSet<DeviceId>)>,
    pub last_failure: Option<Failure>,
}

/// A wait that doubles after each failure, between two limits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Backoff {
    failures: u8,
}

impl Backoff {
    /// When to try again. Jitter comes from the caller and shortens the
    /// wait by up to 10%.
    pub fn failed(&mut self, [first, last]: [u64; 2], now: u64, jitter: u8) -> u64 {
        let delay = first.saturating_mul(1 << self.failures).min(last);
        self.failures = (self.failures + 1).min(32);
        now.saturating_add(delay - delay * u64::from(jitter) / 2550)
    }
}

#[derive(Debug, Default)]
pub(super) struct Peer {
    wanted: bool,
    ending: bool,
    outgoing: Option<Handle>,
    attempts: BTreeMap<Handle, Attempt>,
    closing: BTreeSet<Handle>,
    news: bool,
    due: u64,
    wait: Backoff,
    last_failure: Option<Failure>,
    contact: u64,
    since: u64,
    start: Option<[u8; 16]>,
    /// Which of all the starts that this keeper has met.
    run: u64,
    links: BTreeMap<Handle, (u64, [u8; 32])>,
    generation: Option<Handle>,
    report: Option<(u64, BTreeSet<DeviceId>)>,
    reported_head: Option<(u64, [u8; 32])>,
}

impl Peer {
    fn handshake(&self, handle: Handle) -> Result<&Attempt, Failure> {
        let attempt = self.attempts.get(&handle).ok_or(Failure::Inactive)?;
        if attempt.cancelled || !self.wanted {
            return Err(Failure::Cancelled);
        }
        if attempt.hello_due.is_none() {
            return Err(Failure::NotConnected);
        }
        Ok(attempt)
    }

    fn news(&mut self) {
        self.wait = Backoff::default();
        self.due = 0;
        self.news = self.outgoing.is_some() && self.links.is_empty();
    }

    fn state(&self, now: u64) -> State {
        if self.ending {
            State::Ending
        } else if !self.links.is_empty() {
            State::Linked
        } else if self.outgoing.is_some() {
            State::Dialling
        } else if self.due > now {
            State::Waiting { due_ms: self.due }
        } else {
            State::Ready
        }
    }

    fn failed(&mut self, now: u64, jitter: u8) {
        if !self.wanted || !self.links.is_empty() || self.outgoing.is_some() {
            return;
        }
        if std::mem::take(&mut self.news) {
            self.due = now;
            return;
        }
        self.due = self.wait.failed([1000, 60_000], now, jitter);
    }

    fn forget_contact(&mut self) {
        self.report = None;
        self.reported_head = None;
        self.start = None;
        self.generation = None;
        self.contact += 1;
    }

    fn close_links(&mut self, close: &mut Vec<Handle>) {
        close.extend(self.links.keys().copied());
        self.closing.extend(self.links.keys().copied());
        self.links.clear();
        self.forget_contact();
    }

    fn drained(&self) -> bool {
        self.attempts.is_empty() && self.closing.is_empty() && self.links.is_empty()
    }
}

#[derive(Debug)]
pub struct Keeper {
    local: DeviceId,
    capabilities: Option<super::Capabilities>,
    pub(super) network: NetworkId,
    start: [u8; 16],
    roster: Option<RosterState>,
    pub(super) peers: BTreeMap<DeviceId, Peer>,
    pub(super) candidates: BTreeMap<Handle, Candidate>,
    pub(super) next: u64,
    number: u64,
    /// Starts of any peer that it has linked to.
    runs: u64,
    pub(super) stopped: bool,
}

impl Keeper {
    pub(crate) fn identity(&self) -> (DeviceId, [u8; 16]) {
        (self.local, self.start)
    }

    pub(crate) fn contact(
        &self,
        device: DeviceId,
    ) -> Option<([u8; 16], impl Iterator<Item = Handle> + '_)> {
        let peer = self.peers.get(&device)?;
        Some((
            peer.start?,
            peer.links.keys().copied().filter(move |&h| self.agreed(h)),
        ))
    }

    pub fn new(local: DeviceId, network: NetworkId, start: [u8; 16]) -> Self {
        Self {
            local,
            capabilities: None,
            network,
            start,
            roster: None,
            peers: BTreeMap::new(),
            candidates: BTreeMap::new(),
            next: 0,
            number: 0,
            runs: 0,
            stopped: false,
        }
    }

    pub fn declare(&mut self, capabilities: super::Capabilities) {
        self.capabilities = Some(capabilities);
    }

    pub(super) fn head(&self) -> Option<(u64, [u8; 32])> {
        let roster = self.roster.as_ref()?;
        Some((roster.version(), roster.body_hash()?))
    }

    /// Return the handles that must be cancelled or closed. Cancelled
    /// attempts occupy their slots until the transport reports completion.
    pub fn configure(
        &mut self,
        roster: &RosterState,
        usable: impl Fn(DeviceId) -> bool,
    ) -> Vec<Handle> {
        if self.stopped || roster.network_id() != self.network {
            return Vec::new();
        }
        // At version zero there is no roster head and no wanted Link peer.
        // The legacy transport handles public bootstrap.
        let head = roster.body_hash().map(|hash| (roster.version(), hash));
        if head == self.head() {
            return Vec::new();
        }
        let node = |id| {
            roster.is_device_active(id) && roster.pinned_fido2_reader(id).is_none() && usable(id)
        };
        let mut wanted = BTreeSet::new();
        if node(self.local) {
            wanted.extend(
                roster
                    .known_devices()
                    .into_iter()
                    .filter(|&id| id != self.local && node(id)),
            );
        }
        let mut lost = BTreeSet::new();
        if let Some(old) = &self.roster {
            for chat in old.audience_ids() {
                if !old.peer_allowed_for_audience(self.local, chat) {
                    continue;
                }
                let retained = roster.peer_allowed_for_audience(self.local, chat);
                for &id in self.peers.keys() {
                    if old.peer_allowed_for_audience(id, chat)
                        && !(retained && roster.peer_allowed_for_audience(id, chat))
                    {
                        lost.insert(id);
                    }
                }
            }
        }
        self.roster = Some(roster.clone());
        self.number += 1;
        self.reconcile(wanted, &lost)
    }

    pub fn stop(&mut self) -> Vec<Handle> {
        self.stopped = true;
        self.reconcile(BTreeSet::new(), &BTreeSet::new())
    }

    fn reconcile(
        &mut self,
        wanted: BTreeSet<DeviceId>,
        lost_rights: &BTreeSet<DeviceId>,
    ) -> Vec<Handle> {
        let mut close = Vec::new();
        for (&device, peer) in &mut self.peers {
            peer.wanted = wanted.contains(&device);
            if !peer.wanted || lost_rights.contains(&device) {
                peer.ending = !peer.drained();
                for (&handle, attempt) in &mut peer.attempts {
                    if !attempt.cancelled {
                        attempt.cancelled = true;
                        attempt.hello_due = None;
                        close.push(handle);
                    }
                }
                if !peer.links.is_empty() {
                    peer.close_links(&mut close);
                    self.number += 1;
                }
                peer.wait = Backoff::default();
                peer.due = 0;
                peer.news = false;
            } else if let Some((_, devices)) = &mut peer.report {
                devices.retain(|id| wanted.contains(id));
            }
        }
        self.peers.retain(|_, peer| peer.wanted || !peer.drained());
        for device in wanted {
            self.peers.entry(device).or_default().wanted = true;
        }
        self.candidates.retain(|handle, _| {
            let over = self.stopped || self.peers.contains_key(&handle.peer);
            if over {
                close.push(*handle);
            }
            !over
        });
        close
    }

    pub fn state(&self, device: DeviceId, now: u64) -> State {
        self.peers
            .get(&device)
            .map_or(State::Absent, |peer| peer.state(now))
    }

    pub fn news(&mut self, device: DeviceId) {
        if let Some(peer) = self.peers.get_mut(&device).filter(|peer| !peer.ending) {
            peer.news();
        }
    }

    pub fn news_for_all(&mut self) {
        for peer in self.peers.values_mut().filter(|peer| !peer.ending) {
            peer.news();
        }
    }

    /// This device can dial again. A peer that failed before keeps its wait
    /// for the next failure.
    pub fn online(&mut self) {
        for peer in self.peers.values_mut() {
            peer.due = 0;
        }
    }

    pub fn next_due(&self) -> Option<u64> {
        let dials = self
            .peers
            .values()
            .filter(|p| !p.ending && p.links.is_empty() && p.outgoing.is_none())
            .map(|p| p.due);
        let handshakes = self
            .peers
            .values()
            .flat_map(|p| p.attempts.values())
            .filter(|attempt| !attempt.cancelled)
            .filter_map(|attempt| attempt.hello_due);
        let candidates = self.candidates.values().map(|c| c.due);
        dials.chain(handshakes).chain(candidates).min()
    }

    pub fn quic_up(&mut self, handle: Handle, now: u64) -> Result<(), Failure> {
        let attempt = self
            .peers
            .get_mut(&handle.peer)
            .and_then(|p| p.attempts.get_mut(&handle))
            .ok_or(Failure::Inactive)?;
        if attempt.cancelled {
            return Err(Failure::Cancelled);
        }
        if attempt.hello_due.is_some() {
            return Err(Failure::Protocol);
        }
        attempt.hello_due = Some(now.saturating_add(HANDSHAKE_MS));
        Ok(())
    }

    pub fn expire(&mut self, now: u64, mut jitter: impl FnMut() -> u8) -> Vec<Handle> {
        let expired: Vec<_> = self
            .peers
            .values()
            .flat_map(|p| p.attempts.iter())
            .filter(|(_, a)| !a.cancelled && a.hello_due.is_some_and(|due| due <= now))
            .map(|(handle, _)| *handle)
            .chain(
                self.candidates
                    .iter()
                    .filter(|(_, c)| c.due <= now)
                    .map(|(handle, _)| *handle),
            )
            .collect();
        for &handle in &expired {
            self.ended(handle, now, jitter(), Failure::HandshakeTimeout);
        }
        expired
    }

    pub fn take_ready(&mut self, now: u64) -> Vec<Handle> {
        let mut ready = Vec::new();
        for (&device, peer) in &mut self.peers {
            if peer.state(now) == State::Ready {
                let handle = Self::begin(&mut self.next, device, peer);
                peer.outgoing = Some(handle);
                ready.push(handle);
            }
        }
        ready
    }

    pub fn incoming(&mut self, device: DeviceId) -> Option<Handle> {
        let peer = self.peers.get_mut(&device)?;
        if peer.ending {
            peer.last_failure = Some(Failure::Draining);
            return None;
        }
        if peer.attempts.len() - usize::from(peer.outgoing.is_some()) >= 2 {
            peer.last_failure = Some(Failure::InboundLimit);
            return None;
        }
        Some(Self::begin(&mut self.next, device, peer))
    }

    fn begin(next: &mut u64, peer: DeviceId, state: &mut Peer) -> Handle {
        let handle = Handle::fresh(next, peer);
        state.attempts.insert(
            handle,
            Attempt {
                contact: state.contact,
                cancelled: false,
                hello_due: None,
            },
        );
        handle
    }

    pub fn hello(&self, handle: Handle) -> Result<Frame, Failure> {
        let peer = self.peers.get(&handle.peer).ok_or(Failure::Inactive)?;
        peer.handshake(handle)?;
        self.local_hello()
    }

    pub(super) fn local_hello(&self) -> Result<Frame, Failure> {
        let (version, body_hash) = self.head().ok_or(Failure::Inactive)?;
        Ok(Frame::Hello {
            network: self.network,
            start: self.start,
            version,
            body_hash,
            capabilities: self.capabilities.clone(),
        })
    }

    /// Check before sending an inbound reply and again on completion:
    /// another contact or a deadline may win while the reply is in flight.
    fn validate_hello(
        &self,
        handle: Handle,
        hello: &Frame,
        now: u64,
    ) -> Result<([u8; 16], u64, [u8; 32]), Failure> {
        let peer = self.peers.get(&handle.peer).ok_or(Failure::Inactive)?;
        let attempt = peer.handshake(handle)?;
        if attempt.hello_due.is_some_and(|due| now >= due) {
            return Err(Failure::HandshakeTimeout);
        }
        let Frame::Hello {
            network,
            start,
            version,
            body_hash,
            ..
        } = hello
        else {
            return Err(Failure::Protocol);
        };
        if *network != self.network {
            return Err(Failure::Protocol);
        }
        // An older attempt must not replace the start we are linked to. With
        // no Link it is as good as a new one, and refusing it would also end
        // the peer's own dial, because the peer has already accepted ours.
        if attempt.contact != peer.contact && peer.start.is_some_and(|now| now != *start) {
            return Err(Failure::StaleStart);
        }
        Ok((*start, *version, *body_hash))
    }

    pub fn reply(&self, handle: Handle, hello: &Frame, now: u64) -> Result<Frame, Failure> {
        self.validate_hello(handle, hello, now)?;
        self.local_hello()
    }

    /// On rejection close this handle. On acceptance close only the
    /// handles superseded by a new remote start.
    pub fn connected(
        &mut self,
        handle: Handle,
        hello: &Frame,
        now: u64,
    ) -> Result<Vec<Handle>, Failure> {
        let (start, version, body_hash) = self.validate_hello(handle, hello, now)?;
        let peer = self.peers.get_mut(&handle.peer).ok_or(Failure::Inactive)?;
        peer.attempts.remove(&handle);
        if peer.outgoing == Some(handle) {
            peer.outgoing = None;
        }
        let mut close = Vec::new();
        if peer.start != Some(start) {
            if peer.links.is_empty() {
                self.number += 1;
            }
            peer.close_links(&mut close);
            peer.start = Some(start);
            self.runs += 1;
            peer.run = self.runs;
            peer.generation = Some(handle);
            peer.since = now;
        }
        peer.news = false;
        peer.last_failure = None;
        peer.links
            .insert(handle, peer.reported_head.unwrap_or((version, body_hash)));
        Ok(close)
    }

    /// Which run of the peer's app a standing Link reaches. A later run has a
    /// higher number, also if the peer was removed in between. One run gets a
    /// new number after all Links to it were lost.
    pub fn run(&self, handle: Handle) -> Option<u64> {
        let peer = self.peers.get(&handle.peer)?;
        peer.links.contains_key(&handle).then_some(peer.run)
    }

    pub fn agreed(&self, handle: Handle) -> bool {
        self.peers
            .get(&handle.peer)
            .and_then(|p| p.links.get(&handle))
            .is_some_and(|head| self.head() == Some(*head))
    }

    /// A peer report decides only which endpoint should send. The receiver
    /// still needs the ordinary signed roster transition and its warnings.
    pub fn offer_roster(&self, handle: Handle) -> bool {
        let Some(ours) = self.head() else {
            return false;
        };
        self.peers
            .get(&handle.peer)
            .and_then(|p| p.links.get(&handle))
            .is_some_and(|&theirs| above(ours, theirs))
    }

    /// The same completion settles a failed attempt, a cancelled attempt,
    /// or an established link. Stale and duplicate completions are inert.
    pub fn ended(&mut self, handle: Handle, now: u64, jitter: u8, failure: Failure) {
        self.candidates.remove(&handle);
        let Some(peer) = self.peers.get_mut(&handle.peer) else {
            return;
        };
        if let Some(attempt) = peer.attempts.remove(&handle) {
            if !attempt.cancelled {
                peer.last_failure = Some(if attempt.hello_due.is_some_and(|due| now >= due) {
                    Failure::HandshakeTimeout
                } else {
                    failure
                });
            }
            if peer.outgoing == Some(handle) {
                peer.outgoing = None;
                if !attempt.cancelled && failure != Failure::Offline {
                    peer.failed(now, jitter);
                }
            }
        } else if peer.links.remove(&handle).is_some() && peer.links.is_empty() {
            peer.last_failure = Some(failure);
            self.number += 1;
            if now.saturating_sub(peer.since) >= 60_000 {
                peer.wait = Backoff::default();
            }
            peer.forget_contact();
            if failure != Failure::Offline {
                peer.failed(now, jitter);
            }
        } else {
            peer.closing.remove(&handle);
        }
        if peer.ending && peer.drained() {
            if peer.wanted {
                peer.ending = false;
            } else {
                self.peers.remove(&handle.peer);
            }
        }
    }

    pub fn presence(&self) -> Option<Frame> {
        let (version, body_hash) = self.head()?;
        Some(Frame::Presence {
            version,
            body_hash,
            start: self.start,
            number: self.number,
            devices: self
                .peers
                .iter()
                .filter_map(|(&id, p)| (!p.links.is_empty()).then_some(id))
                .collect(),
        })
    }

    pub fn report(&mut self, handle: Handle, frame: &Frame) -> bool {
        let Frame::Presence {
            start,
            number,
            devices,
            version,
            body_hash,
        } = frame
        else {
            return false;
        };
        let Some(peer) = self.peers.get(&handle.peer) else {
            return false;
        };
        if !peer.links.contains_key(&handle)
            || peer.start != Some(*start)
            || peer.report.as_ref().is_some_and(|(last, _)| last >= number)
        {
            return false;
        }
        let devices: BTreeSet<_> = devices
            .iter()
            .copied()
            .filter(|id| *id != handle.peer && self.peers.get(id).is_some_and(|p| p.wanted))
            .collect();
        let news: Vec<_> = devices
            .iter()
            .copied()
            .filter(|id| {
                peer.report
                    .as_ref()
                    .is_none_or(|(_, old)| !old.contains(id))
            })
            .collect();
        let peer = self.peers.get_mut(&handle.peer).unwrap();
        peer.report = Some((*number, devices));
        peer.reported_head = Some((*version, *body_hash));
        for head in peer.links.values_mut() {
            *head = (*version, *body_hash);
        }
        for id in news {
            self.news(id);
        }
        true
    }

    pub fn presence_number(&self) -> u64 {
        self.number
    }

    /// Direct contacts only. True means all live links agree with the local
    /// roster. A second-hand report is dial news, never evidence of contact.
    pub fn routes(&self) -> BTreeMap<DeviceId, bool> {
        self.peers
            .iter()
            .filter(|(_, peer)| !peer.links.is_empty())
            .map(|(&id, peer)| (id, peer.links.keys().all(|&h| self.agreed(h))))
            .collect()
    }

    pub fn snapshot(&self, device: DeviceId, now: u64) -> Option<Snapshot<'_>> {
        let peer = self.peers.get(&device)?;
        Some(Snapshot {
            state: peer.state(now),
            outgoing: peer.outgoing,
            attempts: &peer.attempts,
            closing: &peer.closing,
            links: &peer.links,
            generation: peer.generation,
            start: peer.start,
            report: peer.report.as_ref(),
            last_failure: peer.last_failure,
        })
    }
}
