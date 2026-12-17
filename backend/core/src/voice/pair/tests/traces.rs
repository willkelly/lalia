//! A network transcript oracle. It knows nothing about the reducer's
//! progress enum or index allocator. A sender needs both matching echoes
//! in the transcript, plus outstanding local mic consent.
use super::*;
use hegel::{TestCase, generators as gs};
use std::collections::VecDeque;

#[derive(Default)]
struct Ledger {
    lost: bool,
    issued: u64,
    observed: u64,
    sent: BTreeSet<(u64, u64)>,
    received: BTreeSet<(u64, u64)>,
    offered: Option<Duration>,
    interrupted: Option<Duration>,
    revoked: bool,
    deaf: bool,
    muted: bool,
}

impl Ledger {
    fn reciprocal(&self) -> bool {
        let tuple = (self.issued, self.observed);
        self.offered.is_some() && self.sent.contains(&tuple) && self.received.contains(&tuple)
    }

    fn note(&mut self, message: Ready, now: Duration) {
        assert!(!self.revoked);
        if message.receive != self.issued || self.offered.is_none() {
            assert!(message.receive > self.issued);
            self.issued = message.receive;
            self.offered = Some(now);
            self.interrupted = None;
        }
        if let Some(peer) = message.echo {
            assert_eq!(peer, self.observed);
            assert!(self.sent.insert((message.receive, peer)));
        }
    }
}

struct Side<'a> {
    roster: &'a Roster,
    blocked: BTreeSet<Id>,
    call: Call,
    mic: Request,
    pair: Pair,
    link: Link,
    ledger: Ledger,
    inbox: VecDeque<Ready>,
    delayed: Option<(u64, Vec<u8>)>,
}

impl<'a> Side<'a> {
    fn new(roster: &'a Roster, reverse: bool) -> Self {
        let (call, mic) = talking();
        let blocked = BTreeSet::new();
        let (pair, link) = setup(
            Access {
                call: &call,
                roster,
                blocked: &blocked,
                unrestricted: true,
            },
            reverse,
        );
        Self {
            roster,
            blocked,
            call,
            mic,
            pair,
            link,
            ledger: Ledger::default(),
            inbox: VecDeque::new(),
            delayed: None,
        }
    }

    fn input(&mut self, event: Event, now: Duration) -> Option<Ready> {
        let log = &mut self.ledger;
        if log
            .interrupted
            .is_some_and(|t| now - t >= Duration::from_secs(30))
        {
            log.interrupted = None;
        }
        let rotating = matches!(event, Event::Rebind) && log.reciprocal();
        if rotating {
            log.offered = None;
        }
        if !log.reciprocal()
            && log
                .offered
                .is_some_and(|start| now - start >= Duration::from_secs(30))
        {
            log.offered = None;
            log.lost = true;
        }
        if matches!(event, Event::Revoke) || !self.blocked.is_empty() {
            log.revoked = true;
            log.offered = None;
        }
        if let Event::Peer(message) = event {
            if log.offered.is_none() {
                log.lost = true;
            } else {
                log.observed = log.observed.max(message.receive);
                if let Some(ours) = message.echo {
                    log.received.insert((ours, message.receive));
                }
            }
        }
        let prior = self.pair.binding();
        let access = Access {
            call: &self.call,
            roster: self.roster,
            blocked: &self.blocked,
            unrestricted: true,
        };
        let effects = self.pair.step(access, Some(&mut self.link), event, now);
        if rotating {
            assert!(effects.send.is_some() && self.pair.binding().is_none());
        }
        assert!(!effects.reconcile && effects.disabled.is_none());
        if let Some(message) = effects.send {
            log.note(message, now);
        }
        if prior.is_some() && self.pair.binding() != prior {
            assert!(effects.flush == prior);
        }
        self.verify();
        effects.send
    }

    fn verify(&self) {
        let log = &self.ledger;
        let expected = if log.revoked {
            State::Revoked
        } else if log.reciprocal() {
            State::Ready
        } else if log.offered.is_some() {
            State::Offered
        } else if log.interrupted.is_some() {
            State::Paused
        } else {
            State::Absent
        };
        assert_eq!(self.pair.state(), expected);
        assert_eq!(
            self.pair.binding().map(|b| b.receive),
            log.reciprocal().then_some(log.issued)
        );
    }

    fn interrupt(&mut self, now: Duration) {
        let access = Access {
            call: &self.call,
            roster: self.roster,
            blocked: &self.blocked,
            unrestricted: true,
        };
        let prior = self.pair.binding();
        let effects = self.pair.step(access, None, Event::Check, now);
        if prior.is_some() {
            assert!(effects.flush == prior);
        }
        assert!(self.pair.binding().is_none());
        if self.ledger.offered.take().is_some() {
            self.ledger.interrupted = Some(now);
            self.ledger.lost = true;
        }
        self.verify();
    }

    fn replace(&mut self, exporter: Id, now: Duration) {
        self.interrupt(now);
        self.link = Link::new(exporter, self.link.local, self.link.remote, 1200);
        self.inbox.clear();
        self.delayed = None;
        self.ledger = Ledger {
            revoked: self.ledger.revoked,
            deaf: self.ledger.deaf,
            muted: self.ledger.muted,
            ..Ledger::default()
        };
    }

    fn try_audio(&mut self, peer: &mut Side<'_>, sequence: u32, now: Duration, hold: bool) {
        let log = &self.ledger;
        let binding = Binding {
            generation: self.call.generation(),
            link: self.link.id,
            receive: log.issued,
        };
        let access = Access {
            call: &self.call,
            roster: self.roster,
            blocked: &self.blocked,
            unrestricted: true,
        };
        let frame = Frame {
            sequence,
            opus: &[0xf8, 0xff, 0xfe],
        };
        let wire = self
            .pair
            .send(access, &self.link, binding, self.mic, frame, now);
        assert_eq!(wire.is_ok(), log.reciprocal() && !log.deaf && !log.muted);
        if let Ok(data) = wire {
            if hold {
                peer.delayed = Some((log.observed, data));
                return;
            }
            peer.hear(log.observed, &data, now);
        }
        if let Some((index, data)) = peer.delayed.take() {
            peer.hear(index, &data, now);
        }
    }

    fn hear(&mut self, index: u64, data: &[u8], now: Duration) {
        let other = &self.ledger;
        let access = Access {
            call: &self.call,
            roster: self.roster,
            blocked: &self.blocked,
            unrestricted: true,
        };
        let heard = self.pair.receive(access, &self.link, data, now);
        assert_eq!(
            heard.is_some(),
            other.reciprocal() && !other.deaf && index == other.issued
        );
        if let Some(audio) = heard {
            assert!(self.pair.permits_render(access, &self.link, audio.permit));
            assert_eq!(audio.frame.opus, [0xf8, 0xff, 0xfe]);
        }
    }
}

fn dispatch(side: &mut Side<'_>, peer: &mut Side<'_>, event: Event, now: Duration) {
    if let Some(message) = side.input(event, now) {
        peer.inbox.push_back(message);
    }
}

fn connect(a: &mut Side<'_>, b: &mut Side<'_>, id: u8, now: Duration) {
    a.replace([id; 32], now);
    b.replace([id; 32], now);
    dispatch(a, b, Event::Offer, now);
    dispatch(b, a, Event::Offer, now);
}

// Drain the two finite outboxes by flights rather than by elapsed time.
// Only offers, responses, and final acknowledgments can be in transit.
fn drain(a: &mut Side<'_>, b: &mut Side<'_>, now: Duration) {
    for _ in 0..4 {
        for _ in 0..a.inbox.len() {
            let msg = a.inbox.pop_front().unwrap();
            dispatch(a, b, Event::Peer(msg), now);
        }
        for _ in 0..b.inbox.len() {
            let msg = b.inbox.pop_front().unwrap();
            dispatch(b, a, Event::Peer(msg), now);
        }
    }
    assert!(a.inbox.is_empty() && b.inbox.is_empty());
    if !a.ledger.lost && !b.ledger.lost && !a.ledger.revoked && !b.ledger.revoked {
        assert!(a.ledger.reciprocal() && b.ledger.reciprocal());
        assert_eq!(
            (a.ledger.issued, b.ledger.issued),
            (b.ledger.observed, a.ledger.observed)
        );
    }
}

#[test]
fn a_fresh_offer_overtaking_the_previous_echo_converges_before_expiry() {
    let roster = roster();
    let mut a = Side::new(&roster, false);
    let mut b = Side::new(&roster, true);
    connect(&mut a, &mut b, 1, NOW);
    let offer = a.inbox.pop_front().unwrap();
    dispatch(&mut a, &mut b, Event::Peer(offer), NOW);
    for _ in 0..2 {
        let msg = b.inbox.pop_front().unwrap();
        dispatch(&mut b, &mut a, Event::Peer(msg), NOW);
    }
    assert!(b.ledger.reciprocal() && !a.ledger.reciprocal());
    dispatch(&mut b, &mut a, Event::Rebind, NOW);
    let newer = a.inbox.pop_back().unwrap();
    dispatch(&mut a, &mut b, Event::Peer(newer), NOW);
    assert!(!a.ledger.lost && !b.ledger.lost);
    drain(&mut a, &mut b, NOW);
}

#[hegel::test(test_cases = 128)]
fn reciprocal_consent_under_two_sided_interleavings(tc: TestCase) {
    let roster = roster();
    let mut a = Side::new(&roster, false);
    let mut b = Side::new(&roster, true);
    let mut now = NOW;
    let mut exporter = 0;
    connect(&mut a, &mut b, exporter, now);
    let events = tc.draw(
        gs::vecs(gs::integers::<u8>().max_value(63))
            .min_size(16)
            .max_size(96),
    );
    for (sequence, code) in events.into_iter().enumerate() {
        let (side, peer) = if code < 32 {
            (&mut a, &mut b)
        } else {
            (&mut b, &mut a)
        };
        let op = code % 32;
        now += if op == 25 {
            Duration::from_secs(30)
        } else {
            Duration::from_millis(20)
        };
        dispatch(side, peer, Event::Check, now);
        dispatch(peer, side, Event::Check, now);
        let mut event = Event::Check;
        match op {
            0..=11 => event = side.inbox.pop_front().map_or(Event::Check, Event::Peer),
            12..=14 => event = side.inbox.pop_back().map_or(Event::Check, Event::Peer),
            15 => {
                side.ledger.lost |= side.inbox.pop_front().is_some();
            }
            16 => {
                if let Some(&message) = side.inbox.front() {
                    side.inbox.push_back(message);
                }
            }
            17..=18 => event = Event::Offer,
            19 => event = Event::Rebind,
            20 => {
                side.ledger.muted = true;
                let _ = local(&mut side.call, Local::Mute);
            }
            21 if side.ledger.muted && !side.ledger.deaf => {
                let [Effect::PrepareMic(mic)] = local(&mut side.call, Local::Unmute)[..] else {
                    panic!()
                };
                let _ = local(&mut side.call, Local::MicReady(mic));
                side.mic = mic;
                side.ledger.muted = false;
            }
            22..=23 => {
                side.ledger.deaf = !side.ledger.deaf;
                side.ledger.muted = true;
                let _ = local(&mut side.call, Local::Deafen(side.ledger.deaf));
            }
            24 => {
                exporter += 1;
                connect(side, peer, exporter, now);
            }
            26 if sequence >= 12 && tc.draw(gs::booleans()) => event = Event::Revoke,
            27 if sequence >= 12 && tc.draw(gs::booleans()) => {
                side.blocked.insert(side.pair.remote.account);
            }
            28 => side.blocked.clear(),
            29 => side.interrupt(now),
            _ => {}
        }
        dispatch(side, peer, event, now);
        let sequence = u32::try_from(sequence).unwrap();
        side.try_audio(peer, sequence, now, op == 30);
        peer.try_audio(side, sequence, now, op == 31);
    }
    // Preserve the reached connection, high-water marks, queues and
    // any open bindings. Irretrievably dropped controls can require the
    // offer deadline and an explicit rejoin, never a background retry.
    let connected = !(a.ledger.revoked || b.ledger.revoked);
    drain(&mut a, &mut b, now);
    now += Duration::from_secs(30);
    dispatch(&mut a, &mut b, Event::Offer, now);
    dispatch(&mut b, &mut a, Event::Offer, now);
    drain(&mut a, &mut b, now);
    if connected {
        assert!(a.ledger.reciprocal() && b.ledger.reciprocal());
        assert_eq!(
            (a.ledger.issued, b.ledger.issued),
            (b.ledger.observed, a.ledger.observed)
        );
    }
    // One fresh link with reliable delivery must finish in two flights.
    // A revoked partner never answers; the survivor's offer then expires.
    connect(&mut a, &mut b, exporter + 1, now);
    for _ in 0..2 {
        if let Some(msg) = a.inbox.pop_front() {
            dispatch(&mut a, &mut b, Event::Peer(msg), now);
        }
        if let Some(msg) = b.inbox.pop_front() {
            dispatch(&mut b, &mut a, Event::Peer(msg), now);
        }
    }
    now += Duration::from_secs(30);
    for side in [&mut a, &mut b] {
        assert!(side.input(Event::Check, now).is_none());
        assert!(side.inbox.is_empty());
        assert_eq!(side.pair.binding().is_some(), connected);
        if !connected {
            assert!(matches!(side.pair.state(), State::Revoked | State::Absent));
        }
    }
}
