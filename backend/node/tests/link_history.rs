//! P-C. Compare the Link keeper to a history of transport operations.
//! The transport supplies opaque handles; the model never reads keeper
//! state to choose its next input, timer, or expected result.
#[path = "../../test_common.rs"]
mod test_common;

use hegel::{TestCase, generators as gs};
use lalia_proto::ids::{DeviceId, NetworkId};
use lalia_proto::link::{Failure, Frame, Handle, Keeper, State};
use lalia_proto::roster::{
    self, AudienceKind, DeviceKind, DeviceRecord, Role, RosterEffect, RosterEvent, RosterState,
};
use std::collections::{BTreeMap, BTreeSet};
use test_common::{TestRosterBuilder, seed_aud, seed_dev};

type Head = (u64, [u8; 32]);
const LOCAL: [u8; 16] = [11; 16];
fn network() -> NetworkId {
    NetworkId::from_bytes([4; 32])
}

struct Authority {
    roster: RosterState,
    wanted: BTreeSet<DeviceId>,
    shared: BTreeSet<DeviceId>,
    head: Head,
}

fn authority(version: u64, second: bool, shared: bool, blind: bool) -> Authority {
    let mut builder = TestRosterBuilder::new(network(), 250).version(version);
    for i in 1..=4 {
        if blind && i == 2 {
            builder.devices.push(DeviceRecord {
                device_id: seed_dev(i),
                kind: DeviceKind::BlindPeer,
                active: true,
            });
            continue;
        }
        builder = builder
            .member(i, if i == 1 { Role::Founder } else { Role::Member }, true)
            .device(i, i, i != 3 || second);
    }
    let members: &[u8] = if blind {
        // In 3a a blind node holds DM ciphertext. Losing our only shared
        // DM must close the link. Later grants are for the channel alone.
        builder = builder.group_dm([8; 32], &[1, 4], if version == 1 { &[1, 4] } else { &[4] });
        if version > 1 && shared { &[1, 4] } else { &[4] }
    } else if shared {
        &[1, 2, 4]
    } else {
        &[1, 4]
    };
    let envelope = builder
        .audience(seed_aud(1), AudienceKind::Channel, members)
        .sign();
    let head = (version, *blake3::hash(&envelope.payload).as_bytes());
    let mut roster = RosterState::new(network(), seed_dev(250));
    assert!(matches!(
        roster::step_mut(&mut roster, RosterEvent::IncomingRoster(envelope)).as_slice(),
        [RosterEffect::Applied { .. }]
    ));
    // Device 4 is active but has no usable transport identity.
    let mut wanted = BTreeSet::from([seed_dev(2)]);
    if second {
        wanted.insert(seed_dev(3));
    }
    Authority {
        roster,
        wanted,
        shared: if shared {
            BTreeSet::from([seed_dev(2)])
        } else {
            BTreeSet::new()
        },
        head,
    }
}

#[derive(Default)]
struct Retry {
    delay: u64,
    due: u64,
    expedited: bool,
    last: Option<Failure>,
}

impl Retry {
    fn failed(&mut self, now: u64, jitter: u8) {
        if std::mem::take(&mut self.expedited) {
            self.due = now;
        } else {
            self.delay = (self.delay * 2).clamp(1000, 60_000);
            let wait = (self.delay * (2550 - u64::from(jitter))).div_ceil(2550);
            assert!((self.delay * 9 / 10..=self.delay).contains(&wait));
            self.due = now + wait;
        }
    }
}

// An attempt which overlaps a change of contact can only join the
// current start, if there is one. A cancelled attempt still owns its
// transport resources.
#[derive(Default)]
struct Pending {
    outgoing: bool,
    cancelled: bool,
    crossed: bool,
    until: Option<u64>,
}
struct Contact {
    generation: Handle,
    start: [u8; 16],
    since: u64,
    heads: BTreeMap<Handle, Head>,
    report: Option<(u64, BTreeSet<DeviceId>)>,
    reported_head: Option<Head>,
}
struct Trace {
    keeper: Keeper,
    now: u64,
    local: Option<Head>,
    wanted: BTreeSet<DeviceId>,
    attempts: BTreeMap<Handle, Pending>,
    closing: BTreeSet<Handle>,
    // A superseded connection may finish after its replacement. A rights
    // loss instead fences every outstanding handle until it completes.
    retiring: BTreeSet<Handle>,
    shared: BTreeSet<DeviceId>,
    contacts: BTreeMap<DeviceId, Contact>,
    /// The last run of each device, by the first Link to it. Nothing resets
    /// this, also not the removal of the device.
    runs: BTreeMap<DeviceId, (Handle, u64)>,
    retry: BTreeMap<DeviceId, Retry>,
    seen: BTreeSet<Handle>,
    last_presence: Option<(Head, BTreeSet<DeviceId>, u64)>,
    stopped: bool,
    peers: [DeviceId; 4],
}

impl Trace {
    fn new() -> Self {
        let peers = [1, 2, 3, 4].map(seed_dev);
        Self {
            keeper: Keeper::new(peers[0], network(), LOCAL),
            peers,
            now: 0,
            local: None,
            wanted: BTreeSet::new(),
            attempts: BTreeMap::new(),
            closing: BTreeSet::new(),
            retiring: BTreeSet::new(),
            shared: BTreeSet::new(),
            contacts: BTreeMap::new(),
            runs: BTreeMap::new(),
            retry: BTreeMap::new(),
            seen: BTreeSet::new(),
            last_presence: None,
            stopped: false,
        }
    }
    fn dial(&self, id: DeviceId) -> Option<Handle> {
        let mut found = self
            .attempts
            .iter()
            .filter(|(h, a)| h.peer == id && a.outgoing);
        let dial = found.next().map(|(&h, _)| h);
        assert!(found.next().is_none());
        dial
    }
    fn ending(&self, id: DeviceId) -> bool {
        self.retiring.iter().any(|h| h.peer == id)
    }
    fn hello_deadline(&self, h: Handle) -> Result<u64, Failure> {
        let a = self.attempts.get(&h).ok_or(Failure::Inactive)?;
        if a.cancelled || !self.wanted.contains(&h.peer) {
            return Err(Failure::Cancelled);
        }
        a.until.ok_or(Failure::NotConnected)
    }
    fn check(&mut self) {
        let direct: BTreeSet<_> = self.contacts.keys().copied().collect();
        let mut routes = BTreeMap::new();
        let mut deadlines = Vec::new();
        for &id in &self.peers {
            let dial = self.dial(id);
            let pending: BTreeMap<_, _> = self
                .attempts
                .iter()
                .filter(|(h, _)| h.peer == id)
                .map(|(&h, a)| (h, (a.cancelled, a.until)))
                .collect();
            let contact = self.contacts.get(&id);
            let state = if self.ending(id) {
                assert!(contact.is_none());
                assert!(pending.values().all(|p| *p == (true, None)));
                State::Ending
            } else if !self.wanted.contains(&id) {
                assert!(pending.is_empty() && !self.closing.iter().any(|h| h.peer == id));
                State::Absent
            } else if contact.is_some() {
                State::Linked
            } else if dial.is_some() {
                State::Dialling
            } else {
                let due_ms = self.retry[&id].due;
                deadlines.push(due_ms);
                if due_ms > self.now {
                    State::Waiting { due_ms }
                } else {
                    State::Ready
                }
            };
            assert_eq!(
                self.keeper.state(id, self.now),
                state,
                "{id:?} t={}",
                self.now
            );
            let snapshot = self.keeper.snapshot(id, self.now);
            assert_eq!(snapshot.is_none(), state == State::Absent);
            let Some(s) = snapshot else { continue };
            assert_eq!(s.state, state);
            let closing: BTreeSet<_> = self
                .closing
                .iter()
                .copied()
                .filter(|h| h.peer == id)
                .collect();
            assert_eq!(s.closing, &closing);
            assert!(closing.iter().all(|&h| self.keeper.run(h).is_none()));
            assert_eq!(s.outgoing, dial);
            assert_eq!(s.last_failure, self.retry[&id].last);
            assert_eq!(
                pending,
                s.attempts
                    .iter()
                    .map(|(&h, a)| (h, (a.cancelled, a.hello_due)))
                    .collect()
            );
            let empty = BTreeMap::new();
            assert_eq!(s.links, contact.map_or(&empty, |c| &c.heads));
            assert_eq!(s.generation, contact.map(|c| c.generation));
            assert_eq!(s.start, contact.map(|c| c.start));
            assert_eq!(s.report, contact.and_then(|c| c.report.as_ref()));
            if let Some(c) = contact {
                assert!(!c.heads.is_empty());
                let run = c.heads.keys().find_map(|&h| self.keeper.run(h));
                let run = run.expect("no run of a standing Link");
                assert!(c.heads.keys().all(|&h| self.keeper.run(h) == Some(run)));
                match self.runs.insert(id, (c.generation, run)) {
                    Some((first, before)) if first == c.generation => assert_eq!(run, before),
                    Some((_, before)) => assert!(run > before, "a later run is not higher"),
                    None => {}
                }
                routes.insert(id, c.heads.values().all(|&head| Some(head) == self.local));
            }
        }
        assert_eq!(self.keeper.routes(), routes);
        // Compare the complete announcement. Several changes may coalesce
        // into a single send, so the receiver needs a strictly newer number
        // when the roster head or the set changes, even if only one does.
        let presence = self.keeper.presence();
        if let Some(head) = self.local {
            let Some(Frame::Presence {
                start,
                number,
                devices,
                version,
                body_hash,
            }) = presence
            else {
                panic!("no Presence for the current roster")
            };
            assert_eq!(start, LOCAL);
            assert_eq!((version, body_hash), head);
            assert_eq!(devices, direct);
            if let Some((old, peers, previous)) = self.last_presence.replace((head, direct, number))
            {
                if old == head && peers == devices {
                    assert_eq!(number, previous);
                } else {
                    assert!(number > previous);
                }
            }
        } else {
            assert!(presence.is_none());
        }
        for &h in &self.seen {
            let head = self.contacts.get(&h.peer).and_then(|c| c.heads.get(&h));
            assert_eq!(
                self.keeper.agreed(h),
                head.is_some_and(|v| Some(*v) == self.local)
            );
            let due = self
                .attempts
                .get(&h)
                .filter(|a| !a.cancelled)
                .and_then(|a| a.until);
            deadlines.extend(due);
            let expected = self.hello_deadline(h).and_then(|_| {
                let (version, body_hash) = self.local.ok_or(Failure::Inactive)?;
                Ok(Frame::Hello {
                    network: network(),
                    start: LOCAL,
                    version,
                    body_hash,
                    capabilities: None,
                })
            });
            assert_eq!(self.keeper.hello(h), expected);
        }
        assert_eq!(self.keeper.next_due(), deadlines.into_iter().min());
    }
    fn forget(&mut self, id: DeviceId) {
        for (_, a) in self.attempts.iter_mut().filter(|(h, _)| h.peer == id) {
            a.crossed = true;
        }
        self.contacts.remove(&id);
    }
    fn configure(&mut self, authority: Option<&Authority>) {
        let closed = if let Some(a) = authority {
            self.keeper.configure(&a.roster, |id| id != self.peers[3])
        } else {
            self.keeper.stop()
        };
        let mut expected = Vec::new();
        let head = authority.map(|a| a.head);
        if !self.stopped && (authority.is_none() || head != self.local) {
            let shared = authority.map(|a| a.shared.clone()).unwrap_or_default();
            let lost: BTreeSet<_> = self.shared.difference(&shared).copied().collect();
            self.shared = shared;
            self.stopped = authority.is_none();
            // Stop drains transports. The saved roster stays installed.
            if !self.stopped {
                self.local = head;
            }
            let next = authority.map(|a| a.wanted.clone()).unwrap_or_default();
            for id in self.peers {
                if !next.contains(&id) || lost.contains(&id) {
                    for (&h, a) in &mut self.attempts {
                        if h.peer == id && !a.cancelled {
                            expected.push(h);
                            a.cancelled = true;
                            a.until = None;
                        }
                    }
                    if let Some(c) = self.contacts.get(&id) {
                        expected.extend(c.heads.keys().copied());
                        self.closing.extend(c.heads.keys().copied());
                    }
                    self.forget(id);
                    self.retiring.extend(
                        self.attempts
                            .keys()
                            .chain(&self.closing)
                            .filter(|h| h.peer == id)
                            .copied(),
                    );
                    if !self.ending(id) && !next.contains(&id) {
                        self.retry.remove(&id);
                    }
                }
                if next.contains(&id) && (!self.wanted.contains(&id) || lost.contains(&id)) {
                    let last = self.retry.get(&id).and_then(|r| r.last);
                    self.retry.insert(
                        id,
                        Retry {
                            last,
                            ..Default::default()
                        },
                    );
                }
            }
            self.wanted = next;
            for c in self.contacts.values_mut() {
                if let Some((_, set)) = &mut c.report {
                    set.retain(|d| self.wanted.contains(d));
                }
            }
        }
        assert_eq!(closed.len(), expected.len());
        assert_eq!(BTreeSet::from_iter(closed), BTreeSet::from_iter(expected));
        self.check();
    }
    fn ready(&mut self) -> Vec<Handle> {
        let expect: Vec<_> = self
            .wanted
            .iter()
            .copied()
            .filter(|&d| {
                !self.ending(d)
                    && self.dial(d).is_none()
                    && !self.contacts.contains_key(&d)
                    && self.retry[&d].due <= self.now
            })
            .collect();
        let dials = self.keeper.take_ready(self.now);
        assert!(dials.iter().map(|h| h.peer).eq(expect));
        for &h in &dials {
            assert!(self.seen.insert(h));
            self.attempts.insert(
                h,
                Pending {
                    outgoing: true,
                    ..Default::default()
                },
            );
        }
        self.check();
        dials
    }
    fn incoming(&mut self, id: DeviceId) -> Option<Handle> {
        let full = self
            .attempts
            .iter()
            .filter(|(h, a)| h.peer == id && !a.outgoing)
            .count()
            >= 2;
        let allowed = self.wanted.contains(&id) && !self.ending(id);
        if self.ending(id) {
            self.retry.get_mut(&id).unwrap().last = Some(Failure::Draining);
        } else if full && allowed {
            self.retry.get_mut(&id).unwrap().last = Some(Failure::InboundLimit);
        }
        let handle = self.keeper.incoming(id);
        assert_eq!(handle.map(|h| h.peer), (allowed && !full).then_some(id));
        if let Some(h) = handle {
            assert!(self.seen.insert(h));
            self.attempts.insert(h, Pending::default());
        }
        self.check();
        handle
    }
    fn up(&mut self, h: Handle) {
        let expected = match self.attempts.get_mut(&h) {
            None => Err(Failure::Inactive),
            Some(a) if a.cancelled => Err(Failure::Cancelled),
            Some(a) if a.until.is_some() => Err(Failure::Protocol),
            Some(a) => {
                a.until = Some(self.now + 15_000);
                Ok(())
            }
        };
        assert_eq!(self.keeper.quic_up(h, self.now), expected);
        self.check();
    }
    fn hello(&mut self, h: Handle, start: [u8; 16], head: Head, j: u8) {
        self.receive_hello(h, network(), start, head, j);
    }
    fn receive_hello(&mut self, h: Handle, net: NetworkId, start: [u8; 16], head: Head, j: u8) {
        let id = h.peer;
        let frame = Frame::Hello {
            network: net,
            start,
            version: head.0,
            body_hash: head.1,
            capabilities: None,
        };
        let same = self.contacts.get(&id).is_some_and(|c| c.start == start);
        let expected = self.hello_deadline(h).and_then(|until| {
            if self.now >= until {
                Err(Failure::HandshakeTimeout)
            } else if net != network() {
                Err(Failure::Protocol)
            } else if self.attempts[&h].crossed && !same && self.contacts.contains_key(&id) {
                Err(Failure::StaleStart)
            } else {
                Ok(())
            }
        });
        let closed = self.keeper.connected(h, &frame, self.now);
        assert_eq!(closed.as_ref().err(), expected.as_ref().err());
        if expected.is_ok() {
            self.attempts.remove(&h);
            let mut expected = Vec::new();
            if !same {
                if let Some(old) = self.contacts.get(&id) {
                    expected.extend(old.heads.keys().copied());
                    self.closing.extend(old.heads.keys().copied());
                }
                self.forget(id);
                self.contacts.insert(
                    id,
                    Contact {
                        generation: h,
                        start,
                        since: self.now,
                        heads: BTreeMap::new(),
                        report: None,
                        reported_head: None,
                    },
                );
            }
            assert_eq!(closed.unwrap(), expected);
            let c = self.contacts.get_mut(&id).unwrap();
            c.heads.insert(h, c.reported_head.unwrap_or(head));
            let r = self.retry.get_mut(&id).unwrap();
            r.last = None;
            r.expedited = false;
        }
        self.check();
        if let Err(reason) = expected
            && self.attempts.contains_key(&h)
        {
            self.end(h, j, reason);
        }
    }
    fn settle(&mut self, h: Handle, j: u8, failure: Failure) {
        let id = h.peer;
        self.closing.remove(&h);
        self.retiring.remove(&h);
        if let Some(a) = self.attempts.remove(&h) {
            if !a.cancelled {
                let r = self.retry.get_mut(&id).unwrap();
                r.last = Some(if a.until.is_some_and(|t| t <= self.now) {
                    Failure::HandshakeTimeout
                } else {
                    failure
                });
                // What cuts this device off counts against nobody.
                let counts = failure != Failure::Offline;
                if counts && a.outgoing && !self.contacts.contains_key(&id) {
                    r.failed(self.now, j);
                }
            }
        } else if let Some(c) = self.contacts.get_mut(&id)
            && c.heads.remove(&h).is_some()
            && c.heads.is_empty()
        {
            let stable = self.now - c.since >= 60_000;
            self.forget(id);
            let free = self.dial(id).is_none();
            let r = self.retry.get_mut(&id).unwrap();
            r.last = Some(failure);
            if stable {
                r.delay = 0;
            }
            if free && failure != Failure::Offline {
                r.failed(self.now, j);
            }
        }
        if !self.wanted.contains(&id) && !self.ending(id) {
            self.retry.remove(&id);
        }
    }
    fn end(&mut self, h: Handle, j: u8, failure: Failure) {
        self.keeper.ended(h, self.now, j, failure);
        self.settle(h, j, failure);
        self.check();
    }
    fn advance(&mut self, delta: u64, j: u8) {
        self.now += delta;
        self.check();
        let expired: Vec<_> = self
            .attempts
            .iter()
            .filter(|(_, a)| !a.cancelled && a.until.is_some_and(|t| t <= self.now))
            .map(|(&h, _)| h)
            .collect();
        let mut draws = 0;
        let actual = self.keeper.expire(self.now, || {
            draws += 1;
            j
        });
        assert_eq!(actual, expired);
        assert_eq!(draws, expired.len());
        for h in expired {
            self.settle(h, j, Failure::HandshakeTimeout);
        }
        self.check();
    }
    fn expedite(&mut self, id: DeviceId) {
        if self.wanted.contains(&id) && !self.ending(id) {
            let expedited = self.dial(id).is_some() && !self.contacts.contains_key(&id);
            let r = self.retry.get_mut(&id).unwrap();
            r.delay = 0;
            r.due = 0;
            r.expedited = expedited;
        }
    }
    fn news(&mut self, id: DeviceId) {
        self.keeper.news(id);
        self.expedite(id);
        self.check();
    }
    fn report(&mut self, h: Handle, start: [u8; 16], number: u64, devices: BTreeSet<DeviceId>) {
        let (version, mut body_hash) = self.local.unwrap();
        if number.is_multiple_of(2) {
            body_hash[0] ^= 1;
        }
        let c = self.contacts.get_mut(&h.peer).filter(|c| {
            c.heads.contains_key(&h)
                && c.start == start
                && c.report.as_ref().is_none_or(|(n, _)| *n < number)
        });
        let frame = Frame::Presence {
            start,
            number,
            version,
            body_hash,
            devices: devices.clone(),
        };
        assert_eq!(self.keeper.report(h, &frame), c.is_some());
        if let Some(c) = c {
            c.reported_head = Some((version, body_hash));
            for head in c.heads.values_mut() {
                *head = (version, body_hash);
            }
            let mut filtered: BTreeSet<_> = devices.intersection(&self.wanted).copied().collect();
            filtered.remove(&h.peer);
            let (_, old) = c
                .report
                .replace((number, filtered.clone()))
                .unwrap_or_default();
            for &id in filtered.difference(&old) {
                self.expedite(id);
            }
        }
        self.check();
    }
}

#[hegel::test(test_cases = 100, show_statistics = true)]
fn link_history(tc: TestCase) {
    let mut t = Trace::new();
    let [local, a, b, unused] = t.peers;
    let blind = tc.draw(gs::booleans());
    let authority = |version, second, shared| authority(version, second, shared, blind);
    let both = authority(1, true, true);
    let one = authority(2, false, false);
    let j = tc.draw(gs::integers::<u8>());
    let old = [1; 16];
    let new = [2; 16];
    let mut other = both.head;
    other.1[31] ^= 1;
    t.check();
    t.ready();
    t.incoming(a);
    t.configure(Some(&both));
    t.incoming(local);
    t.incoming(unused);
    t.ready();
    let first = t.dial(a).unwrap();
    let silent = t.dial(b).unwrap();
    t.up(first);
    t.up(silent);
    let incoming = t.incoming(a).unwrap();
    t.up(incoming);
    t.configure(Some(&both));
    t.end(incoming, j, Failure::Transport);
    let wrong = t.incoming(a).unwrap();
    t.up(wrong);
    t.receive_hello(wrong, NetworkId::from_bytes([5; 32]), old, both.head, j);
    assert_eq!(t.retry[&a].last, Some(Failure::Protocol));
    t.ready();
    t.advance(14_999, j);
    t.hello(first, old, other, j);
    t.advance(1, j);
    assert_eq!(t.retry[&b].last, Some(Failure::HandshakeTimeout));
    assert!(t.dial(b).is_none());
    t.hello(silent, old, both.head, j);
    t.ready();
    tc.event("silent peer, inbound failure, same-version mismatch");

    // A changed report wakes B once. The same set under a new number
    // cannot undo backoff again. At every due time the transport is
    // available, without any extra notification.
    let all = BTreeSet::from(t.peers);
    t.report(first, old, 7, all.clone());
    t.ready();
    for n in 0..8 {
        let h = t.dial(b).unwrap();
        if n == 1 || n == 7 {
            t.up(h);
            t.hello(h, new, both.head, j);
            t.advance(if n == 1 { 59_999 } else { 60_000 }, j);
        }
        t.end(h, j, Failure::Transport);
        t.report(first, old, 8 + n, all.clone());
        let wait = t.retry[&b].due - t.now;
        t.advance(wait - 1, j);
        t.ready();
        t.advance(1, j);
        t.ready();
    }
    let b_dial = t.dial(b).unwrap();
    t.up(b_dial);
    t.hello(b_dial, new, both.head, j);
    t.advance(100_000, j);
    assert_eq!(t.contacts.len(), 2);
    tc.event("short and stable contact, backoff cap, eventual contact");

    let stale = t.incoming(a).unwrap();
    let fresh = t.incoming(a).unwrap();
    assert!(t.incoming(a).is_none());
    for h in [stale, fresh] {
        t.up(h);
    }
    t.hello(fresh, new, both.head, j);
    let concurrent = t.incoming(a).unwrap();
    t.up(concurrent);
    t.hello(stale, old, both.head, j);
    assert_eq!(t.retry[&a].last, Some(Failure::StaleStart));
    t.hello(concurrent, new, other, j);
    t.report(first, old, 99, all.clone());
    t.end(first, j, Failure::Transport);
    t.report(fresh, new, 1, all.clone());
    t.report(concurrent, new, 1, BTreeSet::new());
    let late = t.incoming(a).unwrap();
    t.up(late);
    t.report(concurrent, new, 2, all.clone());
    t.hello(late, new, both.head, j);
    t.report(late, new, 1, BTreeSet::new());
    t.report(late, new, 3, all.clone());
    t.end(late, j, Failure::Transport);
    tc.event("inbound limit, shared Presence head and late same-start Hello");
    t.end(fresh, j, Failure::Transport);
    t.end(concurrent, j, Failure::Transport);
    t.news(a);
    t.ready();
    let crossed = t.dial(a).unwrap();
    let live = t.incoming(a).unwrap();
    t.up(crossed);
    t.up(live);
    t.hello(live, old, both.head, j);
    t.end(live, j, Failure::Transport);
    t.ready();
    // The peer may already be linked over this dial.
    t.hello(crossed, old, both.head, j);
    assert!(t.contacts[&a].heads.contains_key(&crossed));
    t.end(crossed, j, Failure::Transport);
    tc.event("restart, late success, last close with dial outstanding");

    // Lose rights on a live link without removing the device from the
    // network. A simultaneous grant must not revive cancelled work.
    let regained = t.incoming(a).unwrap();
    t.up(regained);
    t.hello(regained, new, both.head, j);
    let pending = t.incoming(a).unwrap();
    t.up(pending);
    t.configure(Some(&one));
    // A refused inbound does not change our schedule. The dialler sees
    // a closed connection, so even repeated refusals must back off.
    let mut remote = Keeper::new(a, network(), new);
    assert!(
        remote
            .configure(&one.roster, |id| id == a || id == local)
            .is_empty()
    );
    let mut retry = Retry::default();
    let close_link_first = tc.draw(gs::booleans());
    for turn in 0..2 {
        let [dial] = remote.take_ready(t.now)[..] else {
            panic!("expected one remote dial")
        };
        assert_eq!(dial.peer, local);
        assert_eq!(remote.quic_up(dial, t.now), Ok(()));
        assert!(t.ready().is_empty());
        assert!(t.incoming(a).is_none());
        assert_eq!(t.retry[&a].last, Some(Failure::Draining));
        remote.ended(dial, t.now, j, Failure::Transport);
        retry.failed(t.now, j);
        assert_eq!(remote.next_due(), Some(retry.due));
        assert_eq!(
            remote.state(local, t.now),
            State::Waiting { due_ms: retry.due }
        );
        assert!(remote.take_ready(retry.due - 1).is_empty());
        t.advance(retry.due - t.now, j);
        if (turn == 0) == close_link_first {
            t.end(regained, j, Failure::Transport);
        } else {
            t.hello(pending, old, one.head, j);
        }
    }
    assert_eq!(t.keeper.state(a, t.now), State::Ready);
    assert!(t.incoming(b).is_none());
    t.end(b_dial, j, Failure::Transport);
    assert_eq!(t.keeper.state(b, t.now), State::Absent);
    tc.event(if close_link_first {
        "Ending: live link closes first, remote backs off"
    } else {
        "Ending: handshake finishes first, remote backs off"
    });
    let [dial] = remote.take_ready(t.now)[..] else {
        panic!("remote did not resume after drain")
    };
    assert_eq!(remote.quic_up(dial, t.now), Ok(()));
    let kept = t.incoming(a).unwrap();
    t.up(kept);
    let reply = t.keeper.hello(kept).unwrap();
    assert_eq!(remote.connected(dial, &reply, t.now), Ok(vec![]));
    t.hello(kept, new, one.head, j);
    let replacement = t.incoming(a).unwrap();
    t.up(replacement);
    t.configure(Some(&authority(3, true, true)));
    assert!(t.contacts[&a].heads.contains_key(&kept));
    t.report(kept, new, 1, BTreeSet::new());
    // The pending handshake survived the gain. Replace the live start
    // and close its replacement, leaving only a superseded connection.
    t.hello(replacement, old, one.head, j);
    t.end(replacement, j, Failure::Transport);
    t.ready();
    let cancelled = t.dial(b).unwrap();
    assert!(t.closing.contains(&kept) && !t.contacts.contains_key(&a));
    t.configure(Some(&authority(4, false, false)));
    t.configure(Some(&authority(5, true, true)));
    t.news(a);
    t.news(b);
    assert!(t.ready().is_empty());
    assert!(t.incoming(a).is_none());
    assert!(t.incoming(b).is_none());
    t.end(kept, j, Failure::Transport);
    assert_eq!(t.ready().iter().map(|h| h.peer).collect::<Vec<_>>(), [a]);
    t.end(cancelled, j, Failure::Transport);
    assert_eq!(t.ready().iter().map(|h| h.peer).collect::<Vec<_>>(), [b]);
    tc.event("rights loss with superseded link, removal with pre-QUIC dial, regrant before drain");
    tc.event(if blind {
        "blind peer, local DM departure"
    } else {
        "member, remote channel removal"
    });

    // Multiple distinct updates during a dial authorize just one
    // immediate follow-up. Another failure must use ordinary backoff.
    t.news(b);
    t.news(b);
    t.end(t.dial(b).unwrap(), j, Failure::Transport);
    t.ready();
    t.end(t.dial(b).unwrap(), j, Failure::Transport);
    t.ready();
    tc.event("coalesced news during dial");

    // Mix callbacks from any previously issued handle with current work.
    // An expired or cancelled handle can still produce a late callback.
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(12).max_value(64)) {
        let id = if tc.draw(gs::booleans()) { a } else { b };
        let j = tc.draw(gs::integers::<u8>());
        let start = if tc.draw(gs::booleans()) { old } else { new };
        let picked = tc.draw(gs::integers::<usize>().max_value(t.seen.len() - 1));
        let past = *t.seen.iter().nth(picked).unwrap();
        let current = t
            .attempts
            .keys()
            .find(|h| h.peer == id)
            .or_else(|| t.contacts.get(&id)?.heads.keys().next())
            .copied();
        let h = if tc.draw(gs::booleans()) {
            current.unwrap_or(past)
        } else {
            past
        };
        let step = tc.draw(gs::integers::<usize>().max_value(12));
        match step {
            0 => {
                t.ready();
            }
            1 => {
                t.incoming(id);
            }
            2 => t.up(h),
            3 => t.hello(h, start, both.head, j),
            4 => t.end(h, j, Failure::Transport),
            5 => t.news(id),
            6 => t.advance(tc.draw(gs::integers::<u64>().max_value(65_000)), j),
            7 => t.report(h, start, u64::from(j), all.clone()),
            8 | 9 => {
                let next = authority(t.local.unwrap().0 + 1, step == 9, tc.draw(gs::booleans()));
                t.configure(Some(&next));
            }
            10 => {
                t.keeper.news_for_all();
                for peer in t.peers {
                    t.expedite(peer);
                }
                t.check();
            }
            11 => t.end(h, j, Failure::Offline),
            12 => {
                t.keeper.online();
                for retry in t.retry.values_mut() {
                    retry.due = 0;
                }
                t.check();
            }
            _ => unreachable!(),
        }
        tc.event(
            [
                "reserve ready",
                "inbound",
                "QUIC up",
                "Hello",
                "close",
                "address news",
                "deadline",
                "Presence",
                "remove",
                "grant",
                "local news",
                "own endpoint closed",
                "own endpoint open again",
            ][step],
        );
    }
    t.configure(None);
    t.news(a);
    t.incoming(a);
    t.configure(Some(&both));
    t.advance(100_000, j);
    for h in t.seen.clone() {
        t.hello(h, old, both.head, j);
        t.end(h, j, Failure::Transport);
    }
    t.ready();
    assert!(t.attempts.is_empty() && t.contacts.is_empty() && t.closing.is_empty());
    assert!(t.retiring.is_empty());
    tc.event("stop and drain with late callbacks");
}

/// What travels between the two devices on one connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leg {
    Dialled,
    /// The dialler's Hello is under way.
    Asked,
    /// The answer is under way, and its sender is linked.
    Answered,
    Up,
}

struct Wire {
    dialler: usize,
    /// None: this side has ended. The accepting side starts with its socket.
    ends: [Option<Handle>; 2],
    leg: Leg,
    /// The accepting process has answered this start.
    from: [u8; 16],
    /// One process ended without a word, so the other end stays up.
    silent: bool,
}

/// Two devices, seen from outside. Time moves only when the test says so. A
/// dial that has to wait for its next turn does not come before that.
struct Pair {
    now: u64,
    /// The answer of a process that has ended still arrives.
    late: bool,
    ids: [DeviceId; 2],
    keepers: [Keeper; 2],
    starts: [[u8; 16]; 2],
    wires: Vec<Wire>,
}

impl Pair {
    fn new(authority: &Authority) -> Self {
        let ids = [seed_dev(1), seed_dev(2)];
        let starts = [[1; 16], [2; 16]];
        let keepers = [0, 1].map(|i| Self::keeper(authority, ids[i], starts[i]));
        let mut pair = Self {
            now: 0,
            late: false,
            ids,
            keepers,
            starts,
            wires: Vec::new(),
        };
        pair.dial();
        pair
    }

    fn keeper(authority: &Authority, id: DeviceId, start: [u8; 16]) -> Keeper {
        let mut keeper = Keeper::new(id, network(), start);
        let two = [seed_dev(1), seed_dev(2)];
        keeper.configure(&authority.roster, |id| two.contains(&id));
        keeper
    }

    fn dial(&mut self) {
        for i in 0..2 {
            for h in self.keepers[i].take_ready(self.now) {
                let mut ends = [None; 2];
                ends[i] = Some(h);
                self.wires.push(Wire {
                    dialler: i,
                    ends,
                    leg: Leg::Dialled,
                    from: self.starts[1 - i],
                    silent: false,
                });
            }
        }
    }

    fn linked(&self, i: usize, h: Handle) -> bool {
        let peer = self.keepers[i].snapshot(self.ids[1 - i], self.now).unwrap();
        peer.links.contains_key(&h)
    }

    /// One side ends and closes its socket. The other hears of it later.
    fn end(&mut self, w: usize, side: usize, why: Failure) {
        if let Some(h) = self.wires[w].ends[side].take() {
            self.keepers[side].ended(h, self.now, 0, why);
        }
    }

    fn hello(&mut self, w: usize, side: usize, start: [u8; 16], head: Head) {
        let h = self.wires[w].ends[side].unwrap();
        let hello = Frame::Hello {
            network: network(),
            start,
            version: head.0,
            body_hash: head.1,
            capabilities: None,
        };
        match self.keepers[side].connected(h, &hello, self.now) {
            Ok(close) => {
                for old in close {
                    let w = self
                        .wires
                        .iter()
                        .position(|w| w.ends[side] == Some(old))
                        .unwrap();
                    self.end(w, side, Failure::Cancelled);
                }
            }
            Err(why) => self.end(w, side, why),
        }
    }

    fn busy(&self) -> Vec<usize> {
        let done = |w: &Wire| w.leg == Leg::Up && w.ends[0].is_some() == w.ends[1].is_some();
        let gone = |w: &Wire| w.ends == [None; 2] || (w.silent && w.leg == Leg::Up);
        (0..self.wires.len())
            .filter(|&w| !done(&self.wires[w]) && !gone(&self.wires[w]))
            .collect()
    }

    fn step(&mut self, w: usize, head: Head) {
        let Wire {
            dialler,
            ends,
            leg,
            from,
            ..
        } = self.wires[w];
        let other = 1 - dialler;
        match leg {
            Leg::Dialled => {
                self.wires[w].leg = Leg::Asked;
                self.wires[w].from = self.starts[other];
                let peer = self.ids[dialler];
                self.wires[w].ends[other] = self.keepers[other].incoming(peer);
                for side in [dialler, other] {
                    if let Some(h) = self.wires[w].ends[side]
                        && let Err(why) = self.keepers[side].quic_up(h, self.now)
                    {
                        self.end(w, side, why);
                    }
                }
            }
            Leg::Asked if ends[0].is_some() && ends[1].is_some() => {
                self.wires[w].leg = Leg::Answered;
                self.hello(w, other, self.starts[dialler], head);
            }
            // The answer arrives even if its sender has closed since.
            Leg::Answered
                if ends[dialler].is_some() && (self.late || self.starts[other] == from) =>
            {
                self.wires[w].leg = Leg::Up;
                self.hello(w, dialler, from, head);
            }
            Leg::Asked | Leg::Answered | Leg::Up => {
                let left = if ends[0].is_some() { 0 } else { 1 };
                self.end(w, left, Failure::Transport);
            }
        }
        self.dial();
    }
}

/// Both devices dial at once. One Link ends at any point, or one device
/// restarts. What is under way must still link them, without a next dial.
/// Only a process that has ended may cost one, by a late answer or by its
/// silence. Its own successor then replaces it, before any loss is noticed.
#[hegel::test(test_cases = 2000, show_statistics = true)]
fn one_lost_link_leaves_the_other_dial(tc: TestCase) {
    let authority = authority(1, false, true, false);
    let mut t = Pair::new(&authority);
    let restart = tc.draw(gs::booleans());
    t.late = restart && tc.draw(gs::booleans());
    let silent = restart && tc.draw(gs::booleans());
    let mut lost = false;
    loop {
        let up: Vec<_> = (0..t.wires.len())
            .filter(|&w| (0..2).any(|i| t.wires[w].ends[i].is_some_and(|h| t.linked(i, h))))
            .collect();
        if !lost && !up.is_empty() && tc.draw(gs::booleans()) {
            lost = true;
            if restart {
                let i = tc.draw(gs::integers::<usize>().max_value(1));
                t.starts[i] = [3; 16];
                t.keepers[i] = Pair::keeper(&authority, t.ids[i], t.starts[i]);
                t.wires.retain(|w| w.leg != Leg::Dialled || w.dialler != i);
                for w in &mut t.wires {
                    w.ends[i] = None;
                    w.silent = silent;
                }
                t.dial();
                tc.event("restart");
            } else {
                let w = up[tc.draw(gs::integers::<usize>().max_value(up.len() - 1))];
                let first = tc.draw(gs::integers::<usize>().max_value(1));
                let leg = t.wires.iter().map(|w| w.leg).min_by_key(|&leg| leg as u8);
                t.end(w, first, Failure::Transport);
                t.dial();
                tc.event(format!("one Link ends, the other dial is {:?}", leg.unwrap()).as_str());
            }
        }
        let busy = t.busy();
        if !busy.is_empty() {
            let w = busy[tc.draw(gs::integers::<usize>().max_value(busy.len() - 1))];
            t.step(w, authority.head);
            continue;
        }
        // Nothing is under way. The living processes are linked, or their
        // next dial has its time.
        if (0..2).all(|i| t.keepers[i].state(t.ids[1 - i], t.now) == State::Linked) {
            break;
        }
        assert!(t.late || silent, "both wait for a next dial");
        t.now = t.keepers.iter().filter_map(Keeper::next_due).min().unwrap();
        assert!(t.now <= 2000, "a second wait");
        t.dial();
        tc.event("an ended process cost one wait");
    }
    for i in 0..2 {
        let peer = t.keepers[i].snapshot(t.ids[1 - i], t.now).unwrap();
        assert_eq!(peer.start, Some(t.starts[1 - i]));
    }
}
