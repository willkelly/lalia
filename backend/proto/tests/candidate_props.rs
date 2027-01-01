//! Devices that connect before our roster lists them, against an independent
//! model. A run fails if a row of the state table never occurred.
#[path = "../../test_common.rs"]
mod test_common;

use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_proto::ids::NetworkId;
use lalia_proto::link::{Action, Failure, Frame, Handle, Keeper, State};
use lalia_proto::roster::{self, AudienceKind, Role, RosterEffect, RosterEvent, RosterState};
use lalia_proto::sync::{Head, ListPage, Network};
use lalia_proto::wire::SignedEnvelope;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, RandomState};
use test_common::{TestRosterBuilder, seed_aud, seed_dev};

#[test]
fn a_busy_path_stays_local_only_for_the_same_address_and_connection() {
    use lalia_proto::link::{LocalPath, same_house};
    use std::time::Duration;

    let ip = "192.168.1.2".parse().unwrap();
    let other = "192.168.1.3".parse().unwrap();
    let fast = same_house(ip, &[], Some(Duration::from_millis(2)));
    let busy = same_house(ip, &[], Some(Duration::from_millis(50)));
    let mut path = LocalPath::default();
    assert!(!path.observe(Some(ip), busy));
    assert!(path.observe(Some(ip), fast));
    assert!(path.observe(Some(ip), busy));
    assert!(!LocalPath::default().observe(Some(ip), busy));
    assert!(!path.observe(Some(other), busy));
    assert!(!path.observe(Some(ip), busy));
    assert!(path.observe(Some(ip), fast));
    assert!(!path.observe(None, false));
    assert!(!path.observe(Some(ip), busy));
}

#[test]
fn the_house_estimate_needs_both_address_and_round_trip() {
    use lalia_proto::link::same_house;
    use std::time::Duration;

    let own = ["10.2.3.4", "2600:1:2:3::456"].map(|s| s.parse().unwrap());
    let fast = Some(Duration::from_micros(9_999));
    for address in [
        "10.0.0.2",
        "172.31.1.2",
        "192.168.1.2",
        "169.254.1.2",
        "::ffff:192.168.1.2",
        "fd01::2",
        "fe80::2",
        "2600:1:2:3:ffff::1",
    ] {
        let ip = address.parse().unwrap();
        assert!(same_house(ip, &own, fast), "{ip}");
        assert!(!same_house(ip, &own, Some(Duration::from_millis(10))));
        assert!(!same_house(ip, &own, None));
    }
    for address in [
        "100.64.0.1",
        "100.127.255.254",
        "172.32.0.2",
        "8.8.8.8",
        "127.0.0.1",
        "::1",
        "2600:1:2:4::456",
        "ff02::1",
    ] {
        assert!(
            !same_house(address.parse().unwrap(), &own, fast),
            "{address}"
        );
    }
    assert!(!same_house("2600:1:2:3::1".parse().unwrap(), &[], fast));
}

const ROWS: [&str; 24] = [
    "candidate / head above by hash",
    "candidate / head above by version",
    "candidate / head equal",
    "candidate / head same version, higher hash",
    "candidate / head version lower",
    "candidate / listed by another path",
    "candidate / lost",
    "candidate / no roster of our own",
    "candidate / other frame",
    "candidate / other network",
    "candidate / stop",
    "candidate / time limit",
    "candidate / time limit seen by a frame",
    "none / a fifth device",
    "none / connects",
    "none / same device again",
    "replied / applied, active",
    "replied / applied, not active",
    "replied / listed by another path",
    "replied / lost",
    "replied / other frame",
    "replied / presence",
    "replied / roster refused",
    "replied / time limit",
];
const LOCAL: [u8; 16] = [11; 16];
const LIMIT: u64 = 15_000;
const OTHERS: std::ops::RangeInclusive<u8> = 2..=7;

fn network() -> NetworkId {
    NetworkId::from_bytes([4; 32])
}

#[derive(Clone)]
struct Signed {
    head: (u64, [u8; 32]),
    active: BTreeSet<u8>,
    envelope: SignedEnvelope,
}

/// Around our own version, so that every order of the two heads is common.
fn signed(tc: &TestCase, ours: u64) -> Signed {
    let version = (ours + tc.draw(gs::integers::<u64>().max_value(3)))
        .saturating_sub(1)
        .max(1);
    let mut roster = TestRosterBuilder::new(network(), 250)
        .version(version)
        .member(1, Role::Founder, true)
        .device(1, 1, true);
    let mut active = BTreeSet::new();
    for d in OTHERS {
        let listed = tc.draw(gs::integers::<u8>().max_value(3));
        if listed > 1 {
            continue;
        }
        roster = roster
            .member(d, Role::Member, true)
            .device(d, d, listed == 1);
        if listed == 1 {
            active.insert(d);
        }
    }
    let envelope = roster
        .audience(seed_aud(1), AudienceKind::Channel, &[1])
        .sign();
    Signed {
        head: (version, *blake3::hash(&envelope.payload).as_bytes()),
        active,
        envelope,
    }
}

struct Slot {
    handle: Handle,
    offered: Option<Signed>,
    until: u64,
}

struct World {
    keeper: Keeper,
    roster: RosterState,
    now: u64,
    ours: Option<Signed>,
    slots: BTreeMap<u8, Slot>,
    rows: Vec<&'static str>,
}

impl World {
    fn new() -> Self {
        Self {
            keeper: Keeper::new(seed_dev(1), network(), LOCAL),
            roster: RosterState::new(network(), seed_dev(250)),
            now: 0,
            ours: None,
            slots: BTreeMap::new(),
            rows: Vec::new(),
        }
    }

    fn listed(&self, d: u8) -> bool {
        self.ours.as_ref().is_some_and(|r| r.active.contains(&d))
    }

    fn row(&mut self, replied: bool, candidate: &'static str, after: &'static str) {
        self.rows.push(if replied { after } else { candidate });
    }

    /// Whether the roster took effect. Every candidate it lists is over.
    fn roster(&mut self, new: &Signed) -> bool {
        let wins = self.ours.as_ref().is_none_or(|old| {
            new.head.0 > old.head.0 || (new.head.0 == old.head.0 && new.head.1 < old.head.1)
        });
        let event = RosterEvent::IncomingRoster(new.envelope.clone());
        let applied = roster::step_mut(&mut self.roster, event)
            .iter()
            .any(|e| matches!(e, RosterEffect::Applied { .. }));
        assert_eq!(applied, wins);
        if wins {
            self.ours = Some(new.clone());
        }
        let over: BTreeSet<_> = OTHERS.filter(|&d| self.listed(d)).collect();
        let mut expected = BTreeSet::new();
        for d in over {
            if let Some(slot) = self.slots.remove(&d) {
                expected.insert(slot.handle);
                self.row(
                    slot.offered.is_some(),
                    "candidate / listed by another path",
                    "replied / listed by another path",
                );
            }
        }
        let closed = self.keeper.configure(&self.roster, |_| true);
        assert_eq!(closed.into_iter().collect::<BTreeSet<_>>(), expected);
        wins
    }

    fn connect(&mut self, d: u8) {
        let device = seed_dev(d);
        if self.listed(d) {
            assert_eq!(self.keeper.admit(device, self.now), None);
            return;
        }
        assert_eq!(self.keeper.incoming(device), None);
        let handle = self.keeper.admit(device, self.now);
        let free = !self.slots.contains_key(&d) && self.slots.len() < 4;
        assert_eq!(handle.is_some(), free);
        self.rows.push(if self.slots.contains_key(&d) {
            "none / same device again"
        } else if free {
            "none / connects"
        } else {
            "none / a fifth device"
        });
        if let Some(handle) = handle {
            let slot = Slot {
                handle,
                offered: None,
                until: self.now + LIMIT,
            };
            self.slots.insert(d, slot);
        }
    }

    fn frame(&mut self, handle: Handle, frame: Network) -> Result<Action, Failure> {
        self.keeper.candidate_frame(handle, frame, self.now)
    }

    fn hello(&mut self, d: u8, theirs: Signed, foreign: bool) {
        let Some(slot) = self.slots.remove(&d) else {
            return;
        };
        let hello = Network::Link(Frame::Hello {
            network: if foreign {
                NetworkId::from_bytes([5; 32])
            } else {
                network()
            },
            start: [d; 16],
            version: theirs.head.0,
            body_hash: theirs.head.1,
            capabilities: None,
        });
        let result = self.frame(slot.handle, hello);
        if slot.offered.is_some() {
            assert!(matches!(result, Err(Failure::Protocol)));
            self.rows.push("replied / other frame");
            return;
        }
        let (row, replies) = match &self.ours {
            _ if foreign => ("candidate / other network", false),
            None => ("candidate / no roster of our own", false),
            Some(ours) if theirs.head == ours.head => ("candidate / head equal", false),
            Some(ours) if theirs.head.0 < ours.head.0 => ("candidate / head version lower", false),
            Some(ours) if theirs.head.0 > ours.head.0 => {
                ("candidate / head above by version", true)
            }
            Some(ours) if theirs.head.1 < ours.head.1 => ("candidate / head above by hash", true),
            Some(_) => ("candidate / head same version, higher hash", false),
        };
        self.rows.push(row);
        if !replies {
            assert!(result.is_err());
            return;
        }
        let head = self.ours.as_ref().unwrap().head;
        let expected = Frame::Hello {
            network: network(),
            start: LOCAL,
            version: head.0,
            body_hash: head.1,
            capabilities: None,
        };
        assert!(matches!(result, Ok(Action::Reply(hello)) if hello == expected));
        self.slots.insert(
            d,
            Slot {
                offered: Some(theirs),
                ..slot
            },
        );
    }

    fn presence(&mut self, d: u8) {
        let Some(slot) = self.slots.get(&d) else {
            return;
        };
        let (handle, replied) = (slot.handle, slot.offered.is_some());
        let presence = Network::Link(Frame::Presence {
            start: [d; 16],
            number: 1,
            devices: BTreeSet::from([seed_dev(1), seed_dev(d)]),
            version: 9,
            body_hash: [9; 32],
        });
        let result = self.frame(handle, presence);
        self.row(replied, "candidate / other frame", "replied / presence");
        if replied {
            assert!(matches!(result, Ok(Action::Wait)));
        } else {
            assert!(matches!(result, Err(Failure::Protocol)));
            self.slots.remove(&d);
        }
    }

    fn send_roster(&mut self, d: u8, unasked: Signed) {
        let Some(slot) = self.slots.remove(&d) else {
            return;
        };
        let theirs = slot.offered.clone().unwrap_or(unasked);
        let result = self.frame(slot.handle, Network::Roster(theirs.envelope.clone()));
        if slot.offered.is_none() {
            assert!(matches!(result, Err(Failure::Protocol)));
            self.rows.push("candidate / other frame");
            return;
        }
        assert!(matches!(result, Ok(Action::Apply(env)) if env == theirs.envelope));
        // Over before the roster is judged, so the device is not among
        // those which the roster itself closes.
        let wins = self.roster(&theirs);
        self.rows.push(if !wins {
            "replied / roster refused"
        } else if self.listed(d) {
            assert_eq!(self.keeper.state(seed_dev(d), self.now), State::Ready);
            "replied / applied, active"
        } else {
            "replied / applied, not active"
        });
    }

    fn other(&mut self, d: u8, kind: u8) {
        let Some(slot) = self.slots.remove(&d) else {
            return;
        };
        let chat = seed_aud(1);
        let frame = match kind {
            0 => Network::List(ListPage {
                head: Head {
                    version: 1,
                    hash: [1; 32],
                },
                generation: 1,
                previous: None,
                audiences: vec![chat],
                last: true,
                partial: false,
            }),
            1 => Network::Request(chat, 1),
            2 => Network::Body(chat, 1, vec![1]),
            3 => Network::Witness(chat, 1, vec![1]),
            _ => Network::Want(chat, 1),
        };
        assert!(matches!(
            self.frame(slot.handle, frame),
            Err(Failure::Protocol)
        ));
        self.row(
            slot.offered.is_some(),
            "candidate / other frame",
            "replied / other frame",
        );
    }

    /// A frame can be read at the limit before the timer runs.
    fn advance(&mut self, by: u64, read: Option<u8>) {
        self.now += by;
        if let Some(d) = read
            && self.slots.get(&d).is_some_and(|s| s.until <= self.now)
        {
            let slot = self.slots.remove(&d).unwrap();
            let result = self.frame(slot.handle, Network::Want(seed_aud(1), 1));
            assert!(matches!(result, Err(Failure::HandshakeTimeout)));
            self.rows.push("candidate / time limit seen by a frame");
        }
        let mut expected = BTreeSet::new();
        for d in OTHERS {
            if self.slots.get(&d).is_some_and(|s| s.until <= self.now) {
                let slot = self.slots.remove(&d).unwrap();
                expected.insert(slot.handle);
                self.row(
                    slot.offered.is_some(),
                    "candidate / time limit",
                    "replied / time limit",
                );
            }
        }
        let expired = self.keeper.expire(self.now, || 0);
        assert_eq!(expired.into_iter().collect::<BTreeSet<_>>(), expected);
    }

    fn lost(&mut self, d: u8) {
        if let Some(slot) = self.slots.remove(&d) {
            self.keeper
                .ended(slot.handle, self.now, 0, Failure::Transport);
            self.row(slot.offered.is_some(), "candidate / lost", "replied / lost");
        }
    }

    fn check(&self, ended: &BTreeSet<Handle>) {
        let k = &self.keeper;
        assert!(k.routes().is_empty());
        let shown = k.presence();
        assert_eq!(shown.is_some(), self.ours.is_some());
        if let Some(Frame::Presence { devices, .. }) = shown {
            assert!(devices.is_empty());
        }
        for d in OTHERS {
            let listed = self.listed(d);
            assert_eq!(k.snapshot(seed_dev(d), self.now).is_some(), listed);
            let state = if listed { State::Ready } else { State::Absent };
            assert_eq!(k.state(seed_dev(d), self.now), state);
        }
        let dial = OTHERS.into_iter().any(|d| self.listed(d)).then_some(0);
        let limits = self.slots.values().map(|s| s.until);
        assert_eq!(k.next_due(), limits.chain(dial).min());
        for slot in self.slots.values() {
            assert!(k.is_candidate(slot.handle));
        }
        for &handle in ended {
            assert!(!k.is_candidate(handle));
        }
    }
}

fn history(tc: &TestCase) -> Vec<&'static str> {
    let mut w = World::new();
    // Hegel makes many histories out of an earlier one, so a start that is
    // rare is always the same few.
    if tc.draw(gs::integers::<u8>().max_value(2)) > 0 {
        let first = signed(tc, 1);
        w.roster(&first);
    }
    let mut seen = BTreeSet::new();
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(5).max_value(50)) {
        // Mostly carry on with a device which is already waiting.
        let waiting: Vec<_> = w.slots.keys().copied().collect();
        let d = if waiting.is_empty() || tc.draw(gs::integers::<u8>().max_value(3)) == 0 {
            tc.draw(gs::integers::<u8>().min_value(2).max_value(7))
        } else {
            waiting[tc.draw(gs::integers::<usize>().max_value(waiting.len() - 1))]
        };
        let replied = w.slots.get(&d).is_some_and(|s| s.offered.is_some());
        let version = w.ours.as_ref().map_or(1, |r| r.head.0);
        match tc.draw(gs::integers::<u8>().max_value(19)) {
            0..=4 => {
                for _ in 0..=tc.draw(gs::integers::<u8>().max_value(4)) {
                    let any = tc.draw(gs::integers::<u8>().min_value(2).max_value(7));
                    w.connect(any);
                }
            }
            // What the dialer sends next.
            5..=11 if !replied => {
                let equal = tc.draw(gs::integers::<u8>().max_value(7)) == 0;
                let theirs = match &w.ours {
                    Some(ours) if equal => ours.clone(),
                    Some(_) | None => signed(tc, version),
                };
                let foreign = tc.draw(gs::integers::<u8>().max_value(7)) == 0;
                w.hello(d, theirs, foreign);
            }
            5..=7 => w.presence(d),
            8..=11 => {
                let unasked = signed(tc, version);
                w.send_roster(d, unasked);
            }
            12 => match tc.draw(gs::integers::<u8>().max_value(7)) {
                5 => w.hello(d, signed(tc, version), false),
                6 => w.presence(d),
                7 => w.send_roster(d, signed(tc, version)),
                kind => w.other(d, kind),
            },
            13..=15 => {
                let new = signed(tc, version);
                w.roster(&new);
            }
            16..=18 => {
                // Often lands exactly on a limit, or one short of it.
                let part = LIMIT / 3 * tc.draw(gs::integers::<u64>().max_value(3));
                let by = part.saturating_sub(tc.draw(gs::integers::<u64>().max_value(1)));
                w.advance(by, tc.draw(gs::booleans()).then_some(d));
            }
            _ => w.lost(d),
        }
        seen.extend(w.slots.values().map(|s| s.handle));
        let live: BTreeSet<_> = w.slots.values().map(|s| s.handle).collect();
        let ended: BTreeSet<_> = seen.difference(&live).copied().collect();
        w.check(&ended);
        // A task reports its end after the candidate is gone. A frame it
        // had already read must not reach a later one of the same device.
        for &handle in &ended {
            let late = w.frame(handle, Network::Want(seed_aud(1), 1));
            assert!(matches!(late, Err(Failure::Inactive)));
            w.keeper.ended(handle, w.now, 0, Failure::Transport);
        }
        w.check(&ended);
    }
    let live: BTreeSet<_> = w.slots.values().map(|s| s.handle).collect();
    if !live.is_empty() {
        w.rows.push("candidate / stop");
    }
    assert_eq!(w.keeper.stop().into_iter().collect::<BTreeSet<_>>(), live);
    for d in OTHERS {
        assert_eq!(w.keeper.admit(seed_dev(d), w.now), None);
    }
    assert_eq!(w.keeper.next_due(), None);
    w.rows
}

#[test]
fn candidate_table() {
    // The rows are looked at after the draws, where Hegel says no seed.
    let seed = match std::env::var("HEGEL_SEED") {
        Ok(seed) => seed.parse().unwrap(),
        Err(_) => RandomState::new().hash_one(()),
    };
    eprintln!("HEGEL_SEED={seed}");
    let mut counts = BTreeMap::<_, u64>::new();
    Hegel::new(|tc| {
        for row in history(&tc) {
            *counts.entry(row).or_default() += 1;
        }
    })
    .settings(Settings::new().test_cases(300).seed(Some(seed)))
    .run();
    for (row, n) in &counts {
        eprintln!("candidate\t{n}\t{row}");
    }
    assert_eq!(counts.into_keys().collect::<Vec<_>>(), ROWS);
}
