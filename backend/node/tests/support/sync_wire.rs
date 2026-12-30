//! Capture each writer separately. Interpret observations only after
//! settlement, when all callbacks have been detached or the node closed.
use super::*;
use lalia_core::sync::Inclusion;
use lalia_node::sync::Observation as O;
use lalia_proto::sync::discovery::{Recovery, Reply};
use lalia_proto::sync::pair::{
    Binding, Demand, Effect, Event as Input, Reason, Stage, Start, State,
};
use lalia_proto::sync::{Head as Current, Message, Network, Open, walk};
use std::task::Poll;

pub(super) struct Process {
    pub(super) local: DeviceId,
    log: Arc<Mutex<Log>>,
    pub(super) asks: Asks,
    pub(super) tail: Option<wire_push::Tail>,
    /// The last rows of a store that an older copy replaced later.
    pub(super) replaced: Option<Arc<Pages>>,
    pub(super) disk: disk::Disk,
    pub(super) released: disk::Released,
    live: Arc<Mutex<Live>>,
}

/// What belongs to the store across restarts.
#[derive(Clone, Default)]
pub(super) struct Places {
    /// The last place of each chat when the writer saved each member list.
    lists: Vec<(u64, BTreeMap<Room, i64>)>,
    /// Who introduced this witness. None means it came with a restored copy.
    given: BTreeMap<(AudienceId, EntryHash), Option<DeviceId>>,
}

impl Places {
    pub(super) fn restored(&mut self) {
        self.given.values_mut().for_each(|giver| *giver = None);
    }
}

/// What a test reads while the node still runs.
struct Live {
    before: trust::Trust,
    offered: Option<(DeviceId, AudienceId, DeviceId, EntryHash)>,
    places: Places,
    starts: usize,
    started: Starts,
    // Ended by a fault of this device.
    broke: BTreeSet<Session>,
    done: BTreeSet<Session>,
    // At some time a fault of a peer stopped a pair here.
    peer_failed: bool,
}

pub(super) type Starts = BTreeMap<(DeviceId, AudienceId), usize>;
pub(super) type Pages = BTreeMap<AudienceId, (i64, bool, Vec<Inclusion>)>;

#[derive(Default)]
struct Log {
    pairs: Vec<Fact>,
    walk: wire_walk::Log,
    push: wire_push::Log,
    lists: wire_lists::Log,
    live: live::Log,
}

impl Process {
    pub(super) fn together(&self, first: EntryHash, second: EntryHash) -> bool {
        self.log.lock().unwrap().walk.together(first, second)
    }

    pub(super) fn start(node: &Node) -> Self {
        let local = node.device_id();
        let log = Arc::new(Mutex::new(Log::default()));
        let capture = log.clone();
        let live = Arc::new(Mutex::new(Live::new(node.trust().unwrap())));
        let count = live.clone();
        let asks = Asks::default();
        let last = asks.clone();
        node.set_sync_observer(Some(Arc::new(move |fact| {
            count.lock().unwrap().record(&fact);
            // Only the serialized writer can access this buffer until
            // detachment. Never acquire a node or transport lock here.
            last.record(&fact);
            let mut log = capture.lock().unwrap();
            log.walk.record(local, &fact);
            log.push.record(local, &fact);
            log.lists.record(local, &fact);
            log.live.record(&fact);
            if let Some(sample) = Fact::capture(fact) {
                log.pairs.push(sample);
            }
        })));
        Self {
            local,
            log,
            asks,
            tail: None,
            replaced: None,
            disk: disk::Disk::new(node),
            released: Default::default(),
            live,
        }
    }

    pub(super) fn places(&self) -> Places {
        self.live.lock().unwrap().places.clone()
    }

    pub(super) fn introductions(&self) -> BTreeMap<(AudienceId, EntryHash), Option<DeviceId>> {
        let given = self.live.lock().unwrap().places.given.clone();
        let mut seen = BTreeMap::new();
        for (&(a, hash), &giver) in &given {
            if let Some(peer) = giver {
                assert!(self.local == id(1) || peer == id(1));
                if let Some(other) = seen.insert((a, peer), hash) {
                    panic!(
                        "{peer:?} introduced {a:?} twice at {:?}: {other:?}, {hash:?}",
                        self.local
                    );
                }
            }
        }
        given
    }

    /// The table that this start opened has these places from before. Its last
    /// list must be the one that the device found now. After a loss there are
    /// none, and the device begins with the one that it found.
    pub(super) fn go_on(&self, before: Places) {
        let places = &mut self.live.lock().unwrap().places;
        let Some(&(last, _)) = before.lists.last() else {
            return;
        };
        assert_eq!(last, places.lists[0].0, "a member list that nobody noted");
        let now = std::mem::replace(&mut *places, before);
        assert!(now.given.is_empty(), "connected before reopening");
        places.lists.extend(now.lists.into_iter().skip(1));
    }

    /// The member list that the device had when it saved what stands here.
    pub(super) fn list_at(&self, r: Room, sequence: i64) -> u64 {
        let places = &self.live.lock().unwrap().places;
        let high = |highs: &BTreeMap<Room, i64>| highs.get(&r).copied().unwrap_or(0);
        let mut before = places.lists.iter().rev();
        before.find(|(_, highs)| high(highs) < sequence).unwrap().0
    }

    pub(super) fn starts(&self) -> usize {
        self.live.lock().unwrap().starts
    }

    /// Require the first call that `check_pairs` checks for zero effects.
    pub(super) fn check_first_trigger(&self, peer: DeviceId, chat: AudienceId) {
        let log = self.log.lock().unwrap();
        let first = log.pairs.iter().find_map(|fact| match fact {
            Fact::Before(b) if b.key == (peer, chat) => Some(b),
            _ => None,
        });
        let b = first.expect("the linked bridge was called for the recovered chat");
        assert_eq!(b.event, Input::Trigger);
        assert!(!b.agreed.is_empty());
        assert_eq!(b.scope, SyncScope::None);
    }

    pub(super) fn broke(&self, session: Session) -> bool {
        self.disk.failures() > 0 && self.live.lock().unwrap().broke.contains(&session)
    }

    /// Only such a device waits for a peer's disk. It forgets that wait when
    /// it restarts, as this does.
    pub(super) fn peer_failed(&self) -> bool {
        self.live.lock().unwrap().peer_failed
    }

    pub(super) fn started(&self) -> Starts {
        self.live.lock().unwrap().started.clone()
    }

    /// The last things that happened to this pair, for the message of a test.
    pub(super) fn last(&self, key: Key) -> String {
        let log = self.log.lock().unwrap();
        let said = log.pairs.iter().rev().filter_map(|fact| match fact {
            Fact::Before(b) if b.key == key => Some(format!("{:?}, {:?}", b.state, b.event)),
            Fact::After(k, state, _, effects) if *k == key => {
                Some(format!("    then {state:?} {effects:?}"))
            }
            _ => None,
        });
        let mut said: Vec<_> = said.take(24).collect();
        said.reverse();
        said.join("\n")
    }

    /// The sessions that a fault of this device ended, and those that it
    /// completed.
    pub(super) fn sessions(&self) -> [BTreeSet<Session>; 2] {
        let live = self.live.lock().unwrap();
        [live.broke.clone(), live.done.clone()]
    }

    pub(super) fn live<T>(&self, look: impl FnOnce(&live::Log) -> T) -> T {
        look(&self.log.lock().unwrap().live)
    }
}

impl Live {
    fn new(before: trust::Trust) -> Self {
        let first = before.roster().version();
        Self {
            before,
            offered: None,
            places: Places {
                lists: vec![(first, BTreeMap::new())],
                given: BTreeMap::new(),
            },
            starts: 0,
            started: Starts::new(),
            broke: BTreeSet::new(),
            done: BTreeSet::new(),
            peer_failed: false,
        }
    }

    fn record(&mut self, fact: &O<'_>) {
        // The writer commits immediately after Reply under the same lock.
        // Rejection or any intervening observation ends the offer.
        let offered = self.offered.take();
        if let O::Reply(h, Ok(Reply::Introduce(event))) = fact
            && let Event::Introduce {
                audience,
                attestation,
                ..
            } = event.as_ref()
        {
            let hash = entry_envelope_hash(attestation);
            self.offered = Some((h.peer, *audience, attestation.signer, hash));
        } else if let O::Authority(store) = fact {
            let read = store.sync().unwrap();
            let after = read.trust();
            if let Some((peer, a, signer, hash)) = offered
                && self.before.membership_winner(a, signer, None) != Some(hash)
                && after.membership_winner(a, signer, None) == Some(hash)
            {
                self.places.given.entry((a, hash)).or_insert(Some(peer));
            }
            self.before.clone_from(after);
            let highs = ROOMS.map(|r| (r, read.high_water(r.a()).unwrap()));
            let version = after.roster().version();
            self.places.lists.push((version, highs.into()));
        } else if let O::PairInput(_, pair, _, Input::Ended(b, Some(Reason::Local))) = fact
            && pair.current(*b)
        {
            self.broke.insert(b.id);
        } else if let O::PairInput(_, pair, _, Input::Done(b, ..)) = fact
            && pair.current(*b)
        {
            self.done.insert(b.id);
        } else if let O::PairResult(key, pair, effects) = fact {
            self.peer_failed |= pair.state() == State::Idle(Reason::PeerFailed);
            let start = |e: &&Effect| matches!(e, Effect::Open(..) | Effect::Accept(_));
            let starts = effects.iter().filter(start).count();
            self.starts += starts;
            *self.started.entry(*key).or_default() += starts;
        } else if let O::Retry(key, pair, why) = fact {
            let state = pair.state();
            assert_eq!(state, State::Idle(*why), "{key:?} started before its turn");
        }
    }
}

type Key = (DeviceId, AudienceId);

struct Before {
    key: Key,
    event: Input,
    state: State,
    head: Option<Current>,
    scope: SyncScope,
    agreed: Vec<Handle>,
    ready: bool,
    cut: i64,
    observed: i64,
}

enum Fact {
    Before(Before),
    After(Key, State, Demand, Vec<Effect>),
    Refresh(DeviceId, Option<Handle>),
    Incoming(Handle, AudienceId, u64),
    Written(Handle, AudienceId, u64, Vec<u8>),
    Begin(Start),
    First(Start, Vec<u8>),
    Failed(Binding, Option<Reason>),
    Complete(Binding, SyncScope, bool),
}

impl Fact {
    fn capture(fact: O<'_>) -> Option<Self> {
        Some(match fact {
            O::PairInput(key, pair, facts, event) => Self::Before(Before {
                key,
                event,
                state: pair.state(),
                head: Current::current(facts.trust),
                scope: facts.trust.session(key.0, key.1),
                agreed: facts
                    .keeper
                    .snapshot(key.0, 0)
                    .into_iter()
                    .flat_map(|s| s.links.keys().copied())
                    .filter(|&h| facts.keeper.agreed(h))
                    .collect(),
                ready: facts.ready == Ok(true),
                cut: facts.cut,
                observed: facts.observed,
            }),
            O::PairResult(key, pair, effects) => {
                Self::After(key, pair.state(), pair.demand().clone(), effects.to_vec())
            }
            O::Refresh(peer, lists, Ok(())) => {
                Self::Refresh(peer, lists.outgoing(peer).map(|(_, h)| h))
            }
            O::Input(h, Network::Want(a, g)) => Self::Incoming(h, *a, *g),
            O::NetworkWrite(h, Network::Want(a, g), bytes, Poll::Ready(Ok(n)))
                if *n == bytes.len() =>
            {
                Self::Written(h, *a, *g, bytes.to_vec())
            }
            O::Begin(s, Ok(_)) => Self::Begin(*s),
            O::Write(s, bytes, 0, Poll::Ready(Ok(n))) if n == bytes.len() => {
                Self::First(*s, bytes.to_vec())
            }
            O::Write(s, _, _, Poll::Ready(Err(reason))) => Self::Failed(s.binding, reason),
            O::WalkResult(s, _, Ok(walk::Effect::Complete(done))) => {
                Self::Complete(s.binding, done.scope, done.complete)
            }
            _ => return None,
        })
    }
}

// Match an outgoing Open to the other endpoint across independent process
// restarts. Handles are local; the opener's start and counter are on the wire.
type Opens = BTreeMap<Session, Open>;

pub(super) fn check(history: &History, t: &mut Trace) {
    for peer in &history.peers {
        assert_eq!(peer.node.recovery().unwrap(), Recovery::NoHolder);
    }
    let open = history.peers.iter().map(|p| &p.wiring);
    for p in history.retired.iter().chain(open) {
        let log = {
            let mut log = p.log.lock().unwrap();
            // The rest follows its pairs until the process ends.
            Log {
                pairs: Vec::new(),
                walk: std::mem::take(&mut log.walk),
                push: std::mem::take(&mut log.push),
                lists: std::mem::take(&mut log.lists),
                live: live::Log::default(),
            }
        };
        if let Some(tail) = &p.tail {
            log.push.check_tail(tail);
            t.observed("N", "queue", "draining", "skippedTail", "draining");
        }
        let replaced = p.replaced.as_deref();
        log.walk.check(p, replaced, history, t);
        log.push.check(p, replaced, history, t);
        // The discovery history checks the frames of an introduction. A
        // device that began again asks everybody for one.
        let introduces =
            history.discovering() && p.local != id(2) || history.restored.any_begun_again();
        if !introduces {
            log.lists.check(p.local, history, t);
        }
    }
}

/// Every process has ended. Follow the pairs of all of them, also of those
/// that ran after the first check.
pub(super) fn check_ended(history: &History, t: &mut Trace) {
    assert!(history.peers.is_empty());
    let mut opens = Opens::new();
    let mut processes = Vec::new();
    for p in &history.retired {
        let log = std::mem::take(&mut *p.log.lock().unwrap());
        log.live.check(p.local, history);
        let mut opening = BTreeMap::new();
        for fact in &log.pairs {
            match fact {
                Fact::After(_, _, _, effects) => {
                    for e in effects {
                        if let Effect::Open(start, open) = e {
                            assert!(opening.insert(start.binding.id, (*start, *open)).is_none());
                        }
                    }
                }
                Fact::First(start, bytes) => {
                    if let Some((expected, open)) = opening.remove(&start.binding.id) {
                        assert_eq!(expected, *start);
                        assert_eq!(Message::decode(bytes).unwrap(), Message::Open(open));
                        assert!(opens.insert(start.binding.id, open).is_none());
                        t.wiring("Pair", "Effect", "Open");
                    }
                }
                _ => {}
            }
        }
        processes.push((p.local, log.pairs));
    }
    for (local, facts) in processes {
        check_pairs(local, facts, &opens, history, t);
    }
}

impl History {
    /// Only a device whose limits a history has lowered may answer that it
    /// has no room.
    pub(super) fn has_room(&self, local: DeviceId) -> bool {
        let p = self.peers.iter().find(|p| id(p.seed) == local).unwrap();
        let of = |l: Limits| (l.records, l.bytes, l.per_event);
        of(p.limits) == of(Limits::default())
    }
}

fn check_pairs(local: DeviceId, facts: Vec<Fact>, opens: &Opens, history: &History, t: &mut Trace) {
    let mut before = None;
    let mut previous = BTreeMap::new();
    let mut fresh = BTreeMap::new();
    let mut accepted = BTreeMap::new();
    let mut newest = BTreeMap::new();
    let mut wake = BTreeMap::new();
    let mut sent = BTreeSet::new();
    let mut incoming = None;
    let mut completed = None;
    let mut failed = None;
    let mut closing = BTreeSet::new();
    for fact in facts {
        let (key, state, demand, effects) = match fact {
            Fact::Before(b) => {
                assert!(before.replace(b).is_none());
                continue;
            }
            Fact::After(key, state, demand, effects) => (key, state, demand, effects),
            Fact::Refresh(peer, h) => {
                fresh.insert(peer, h);
                continue;
            }
            Fact::Written(h, a, g, bytes) => {
                assert_eq!(Network::decode(&bytes).unwrap(), Network::Want(a, g));
                assert!(sent.insert((h, a, g)));
                if wake.remove(&(h.peer, a)) == Some(g) {
                    t.wiring("Pair", "Effect", "WakeNetwork");
                }
                continue;
            }
            Fact::Incoming(h, a, g) => {
                assert!(incoming.replace((h, a, g)).is_none());
                continue;
            }
            Fact::Begin(start) => {
                if local > start.binding.id.peer {
                    assert_eq!(accepted.remove(&start.binding.id), Some(start));
                    t.wiring("Pair", "Effect", "Accept");
                }
                continue;
            }
            Fact::Complete(b, scope, ok) => {
                completed = Some((b, scope, ok));
                continue;
            }
            Fact::Failed(b, reason) => {
                failed = Some((b, reason));
                continue;
            }
            Fact::First(..) => continue,
        };
        let b = before.take().unwrap();
        assert_eq!(b.key, key);
        let (peer, a) = key;
        // The answer to an Open follows from what this device knew then.
        if let Input::Open(h, o) = b.event {
            let at = (o.start, o.counter);
            let old = newest.insert(key, at);
            let newer = old.is_none_or(|(start, counter)| start != o.start || counter < o.counter);
            let accept = newer
                && b.agreed.contains(&h)
                && b.ready
                && b.head.is_some()
                && b.scope != SyncScope::None;
            let taken = effects.iter().any(|e| matches!(e, Effect::Accept(_)));
            assert_eq!(taken, accept, "{o:?} from {h:?}");
        }
        let prior = previous.insert(key, (state, b.agreed.clone()));
        if let Some((last, _)) = &prior {
            assert_eq!(*last, b.state);
        }
        if b.event == Input::Committed {
            assert_eq!(b.state, State::Idle(Reason::Local));
        }
        // Which event is allowed when: no kind may be missed here.
        #[warn(clippy::wildcard_enum_match_arm)]
        match b.event {
            Input::Trigger if prior.is_none() && !b.agreed.is_empty() => {
                assert!(fresh[&peer].is_some_and(|h| b.agreed.contains(&h)));
                assert!(b.head.is_some());
                if b.scope != SyncScope::None {
                    t.wiring("Pair", "Event", "Trigger");
                } else {
                    // A new chat, or one whose comparison is ready again,
                    // calls all linked devices, also those that may not have
                    // it. So does a private chat that comes back after a loss
                    // while a bridge is linked. Nothing may come of the call.
                    assert!(
                        effects.is_empty(),
                        "{peer:?} has no right in {a:?}: {effects:?}"
                    );
                    assert_eq!(state, State::Idle(Reason::Permission));
                }
            }
            Input::Lost(h) => {
                assert_eq!(h.peer, peer);
                assert!(!b.agreed.contains(&h));
                if prior.is_some_and(|(_, old)| old.contains(&h)) {
                    t.wiring("Pair", "Event", "Lost");
                    if closing.remove(&h) {
                        t.wiring("Pair", "Effect", "Close");
                    }
                }
            }
            Input::Sent(h, g) => {
                assert_eq!(h.peer, peer);
                if sent.remove(&(h, a, g)) {
                    t.wiring("Pair", "Event", "Sent");
                }
            }
            Input::Want(h, g) => {
                assert_eq!(h.peer, peer);
                assert_eq!(incoming.take(), Some((h, a, g)));
                t.wiring("Pair", "Event", "Want");
            }
            Input::Open(h, o) => {
                assert_eq!((h.peer, o.opener, o.audience), (peer, peer, a));
                let outbound = Session {
                    peer: local,
                    audience: a,
                    start: o.start,
                    counter: o.counter,
                };
                assert_eq!(opens.get(&outbound), Some(&o));
                t.wiring("Pair", "Event", "Open");
            }
            Input::Done(binding, scope, ok) => {
                assert_eq!(completed.take(), Some((binding, scope, ok)));
                assert!(matches!(b.state,State::Open(s,Stage::Walking) if s.binding==binding));
                t.wiring("Pair", "Event", "Done");
            }
            Input::Ended(binding, reason) if failed == Some((binding, reason)) => {
                assert!(matches!(b.state, State::Open(s,_) if s.binding==binding));
                failed = None;
                t.wiring("Pair", "Event", "Ended");
            }
            Input::Trigger
            | Input::Available
            | Input::Committed
            | Input::Room(_)
            | Input::Ended(..)
            | Input::Refused(_) => {}
        }
        for effect in effects {
            match effect {
                Effect::Open(s, _) | Effect::Accept(s) => {
                    assert_eq!(state, State::Open(s, Stage::Walking));
                    assert!(b.ready && b.agreed.contains(&s.binding.handle));
                    assert_ne!(b.scope, SyncScope::None, "{peer:?} in {a:?}");
                    assert_eq!((s.binding.id.peer, s.binding.id.audience), key);
                    assert_eq!(
                        (Some(s.head), s.cut, s.observed),
                        (b.head, b.cut, b.observed)
                    );
                    if matches!(effect, Effect::Accept(_)) {
                        assert!(accepted.insert(s.binding.id, s).is_none());
                    }
                }
                Effect::WakeNetwork => {
                    let Demand::High {
                        generation,
                        pending: true,
                        ..
                    } = demand
                    else {
                        panic!("no pending Want")
                    };
                    wake.insert(key, generation);
                }
                Effect::Cancel(binding, reason) => {
                    assert!(matches!(b.state,State::Open(s,_) if s.binding==binding));
                    let traffic = history.traffic_between(peer, local);
                    let stream = Session {
                        peer: local,
                        ..binding.id
                    };
                    let wire = traffic.lock().unwrap();
                    if let Some(actual) = wire.resets.get(&stream) {
                        assert_eq!(*actual, reason);
                        assert_eq!(wire.stops.get(&stream), Some(&reason));
                        t.wiring("Pair", "Effect", "Cancel");
                    }
                }
                Effect::Close(h) => {
                    closing.insert(h);
                }
                Effect::Exhausted => panic!("local counter exhausted"),
                Effect::ConsumeRoom(_) | Effect::Refuse(..) => {}
            }
        }
    }
    assert!(before.is_none() && incoming.is_none());
}
