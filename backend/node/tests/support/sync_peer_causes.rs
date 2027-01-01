//! Ordinary causes that the peer history cannot draw. A held cap needs
//! its own limits and a writer retired before the others see its posts.
//! Two Links between the same nodes need both to dial, and a refused
//! Open needs a head that changes at one end only while it crosses.
//! A stream meets a local fault here with every job already done, so no
//! job can take the fault or find the damage first. An introduction needs
//! a DM that only one end knows.
//! Every history still ends in full convergence.
use super::*;
use lalia_core::StoreFault;
use lalia_core::sync::{Job, Limits, Waiting};
use lalia_node::ItemRowView;
use lalia_node::sync::Observation as O;
use lalia_proto::seal::HistorySealBody;
use lalia_proto::sync::discovery::Reply;
use lalia_proto::sync::pair::{Binding, Demand, Effect, Event as Input, Reason, Stage, Start};
use lalia_proto::sync::{Ack, Message, Network, Open, Outcome, walk};
use lalia_test_fixtures::{DiskCorruption, apply_disk_corruption};
use std::task::Poll;
use tokio::sync::{oneshot, watch};

type Key = (DeviceId, AudienceId);

const DAMAGE: [u8; 1] = [0xff];

struct Step {
    key: Key,
    event: Input,
    before: PairState,
    after: PairState,
    demand: Demand,
    effects: Vec<Effect>,
}

enum Fact {
    Pair(Box<Step>),
    Wrote(Handle, Network),
    Read(Network),
    Opened(Start, Open),
    Acknowledged(Binding, Vec<Ack>, bool),
    // A walk asked for this original.
    Original(Binding, EntryHash),
    Requested(Handle, AudienceId, u64),
    Replied(Handle, Told),
    Rejected(Handle, u64, AudienceId, Reason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Told {
    Ignored,
    Staged,
    Introduce(AudienceId),
}

#[derive(Default)]
struct Facts {
    input: Option<(Input, PairState)>,
    list: Vec<Fact>,
}

impl Facts {
    fn record(&mut self, fact: O<'_>) {
        self.list.push(match fact {
            O::PairInput(_, pair, _, event) => {
                assert!(self.input.replace((event, pair.state())).is_none());
                return;
            }
            O::PairResult(key, pair, effects) => {
                let (event, before) = self.input.take().unwrap();
                Fact::Pair(Box::new(Step {
                    key,
                    event,
                    before,
                    after: pair.state(),
                    demand: pair.demand().clone(),
                    effects: effects.to_vec(),
                }))
            }
            O::NetworkWrite(h, frame, bytes, Poll::Ready(Ok(n))) if *n == bytes.len() => {
                Fact::Wrote(h, frame.clone())
            }
            O::Input(_, frame) => Fact::Read(frame.clone()),
            O::Write(start, bytes, 0, Poll::Ready(Ok(n))) if n == bytes.len() => {
                let Message::Open(open) = Message::decode(bytes).unwrap() else {
                    return;
                };
                Fact::Opened(*start, open)
            }
            O::Acknowledge(start, _, acks, Ok(credit)) => {
                Fact::Acknowledged(start.binding, acks.to_vec(), credit.refused)
            }
            O::WalkResult(start, _, Ok(walk::Effect::Original(key))) => {
                Fact::Original(start.binding, key.id())
            }
            O::StartedRequest(h, a, g, result) => {
                result.unwrap();
                Fact::Requested(h, a, g)
            }
            O::Reply(h, reply) => Fact::Replied(
                h,
                match reply.as_ref().unwrap() {
                    Reply::Ignored => Told::Ignored,
                    Reply::Staged => Told::Staged,
                    Reply::Introduce(event) => {
                        let Event::Introduce { audience, .. } = **event else {
                            panic!("not an introduction");
                        };
                        Told::Introduce(audience)
                    }
                    Reply::Suppressed(a) => panic!("malformed offer of {a:?}"),
                },
            ),
            O::Rejected(h, g, a, why) => Fact::Rejected(h, g, a, why),
            _ => return,
        });
    }
}

struct Side {
    seed: u8,
    to: u8,
    limits: Limits,
    core: CoreConfig,
    route: Arc<link::Route>,
    node: Arc<Node>,
    facts: Arc<Mutex<Facts>>,
    asks: Asks,
}

impl Side {
    fn id(&self) -> DeviceId {
        id(self.seed)
    }

    fn ids(&self, r: Room) -> BTreeSet<EntryHash> {
        let (_, _, rows) = self.node.inclusion_page(r.a(), 0, 1000).unwrap();
        rows.iter().map(|row| row.key.id()).collect()
    }

    fn handles(&self, remote: DeviceId) -> BTreeSet<Handle> {
        self.node.inspect_sync(|keeper, _, _, _| {
            let links = keeper.snapshot(remote, 0).map(|s| s.links.keys().copied());
            links
                .into_iter()
                .flatten()
                .filter(|&h| keeper.agreed(h))
                .collect()
        })
    }

    fn state(&self, remote: DeviceId, r: Room) -> PairState {
        self.node
            .inspect_sync(|_, _, _, pairs| pairs[&(remote, r.a())].state())
    }

    // Every audience the two devices share, by this node's own authority.
    fn synced(&self, other: &Side) -> bool {
        let trust = self.node.trust().unwrap();
        ROOMS.into_iter().all(|r| {
            let a = r.a();
            trust.session(other.id(), a) == SyncScope::None || self.end().settled(other.end(), a)
        }) && self.clean()
    }

    // Both ends of this pair have heard all that the other one asked for.
    fn heard(&self, other: &Side, r: Room) -> bool {
        let (p, q) = (self.end(), other.end());
        p.heard(q, r.a()) && q.heard(p, r.a())
    }

    fn end(&self) -> End<'_> {
        End(&self.node, &self.asks)
    }

    fn clean(&self) -> bool {
        self.node.live_streams().values().all(|&(_, dirty)| !dirty)
    }

    fn mark(&self) -> usize {
        self.facts.lock().unwrap().list.len()
    }

    fn since<T>(&self, mark: usize, find: impl FnMut(&Fact) -> Option<T>) -> Vec<T> {
        let facts = self.facts.lock().unwrap();
        facts.list[mark..].iter().filter_map(find).collect()
    }

    // The steps of one pair, in the order the writer applied them.
    fn steps<T>(
        &self,
        mark: usize,
        remote: DeviceId,
        r: Room,
        mut find: impl FnMut(&Step) -> Option<T>,
    ) -> Vec<T> {
        self.since(mark, |fact| match fact {
            Fact::Pair(step) if step.key == (remote, r.a()) => find(step),
            _ => None,
        })
    }
}

struct Edge {
    ends: [usize; 2],
    cut: CancellationToken,
    traffic: Arc<Mutex<link::Traffic>>,
}

struct World {
    dir: tempfile::TempDir,
    now: i64,
    head: Head,
    // What every node here reads by the end of a round.
    rooms: Vec<Room>,
    sides: Vec<Side>,
    edges: Vec<Edge>,
    posts: BTreeMap<(Room, DeviceId, EventId), String>,
    // One notification per observation of any node, whatever it records.
    seen: Arc<watch::Sender<()>>,
}

impl World {
    fn new(head: Head) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            now: 3_600_000,
            head,
            rooms: CHANNELS.to_vec(),
            sides: Vec::new(),
            edges: Vec::new(),
            posts: BTreeMap::new(),
            seen: Arc::default(),
        }
    }

    async fn launch(&self, seed: u8, to: u8, limits: Limits, core: CoreConfig) -> Side {
        let route = link::Route::new(seed, to);
        let mut setup = harness::configured(seed, &core, Some(route.clone())).await;
        setup.network = network();
        setup.limits = limits;
        setup.clock = Arc::new(lalia_core::ManualClock::new(self.now));
        setup.deadlines = route.clone();
        let node = Node::manual(setup).await.unwrap();
        worker::watch(&node);
        let facts = Arc::new(Mutex::new(Facts::default()));
        let (capture, seen) = (facts.clone(), self.seen.clone());
        let asks = Asks::default();
        let wants = asks.clone();
        node.set_sync_observer(Some(Arc::new(move |fact| {
            wants.record(&fact);
            capture.lock().unwrap().record(fact);
            seen.send_replace(());
        })));
        Side {
            seed,
            to,
            limits,
            core,
            route,
            node,
            facts,
            asks,
        }
    }

    async fn open(&mut self, seed: u8, to: u8, limits: Limits) -> usize {
        let path = self.dir.path().join(format!("{seed}.sqlite"));
        let core = CoreConfig::persistent(path, lalia_node::builtin_features());
        let side = self.launch(seed, to, limits, core).await;
        side.node.apply_roster(self.head.signed()).await.unwrap();
        self.sides.push(side);
        self.sides.len() - 1
    }

    async fn reopen(&mut self, i: usize, damaged: &BTreeSet<(Room, EntryHash)>) {
        let p = &self.sides[i];
        p.node.shutdown().await.unwrap();
        for &(r, id) in damaged {
            let fault = DiskCorruption::CorruptSyncRecord {
                audience_id: r.a(),
                id,
                bytes: DAMAGE.to_vec(),
            };
            let path = p.core.path.as_deref().unwrap();
            assert_eq!(apply_disk_corruption(path, fault).unwrap(), 1);
        }
        self.sides[i] = self.launch(p.seed, p.to, p.limits, p.core.clone()).await;
    }

    async fn until(&self, mut done: impl FnMut() -> bool) {
        let mut seen = self.seen.subscribe();
        loop {
            seen.borrow_and_update();
            if done() {
                return;
            }
            for edge in &self.edges {
                assert!(!edge.cut.is_cancelled(), "lost Link {:?}", edge.ends);
            }
            seen.changed().await.unwrap();
        }
    }

    // `from` dials `to`. Both nodes must agree on this Link as well as on
    // any other one already between them.
    async fn connect(
        &mut self,
        from: usize,
        to: usize,
        traffic: Arc<Mutex<link::Traffic>>,
        release: CancellationToken,
    ) {
        let (a, b) = (&self.sides[from], &self.sides[to]);
        let cut = a.route.connect(&a.node, &b.node, traffic.clone(), release);
        self.edges.push(Edge {
            ends: [from, to],
            cut,
            traffic,
        });
        self.agreed(from, to).await;
    }

    async fn link(&mut self, from: usize, to: usize) {
        let release = CancellationToken::new();
        release.cancel();
        self.connect(from, to, Default::default(), release).await;
    }

    async fn agreed(&self, i: usize, j: usize) {
        let links = self
            .edges
            .iter()
            .filter(|e| e.ends.contains(&i) && e.ends.contains(&j))
            .count();
        let (a, b) = (&self.sides[i], &self.sides[j]);
        self.until(|| a.handles(b.id()).len() == links && b.handles(a.id()).len() == links)
            .await;
    }

    async fn cut(&mut self, edge: usize) {
        let Edge {
            ends: [i, j], cut, ..
        } = self.edges.remove(edge);
        cut.cancel();
        self.agreed(i, j).await;
    }

    async fn post(&mut self, i: usize, r: Room) -> EventId {
        let p = &self.sides[i];
        let event = seed_event(u64::try_from(self.posts.len()).unwrap() + 1);
        let text = format!("device {} post {}", p.seed, self.posts.len());
        let request = CommandRequest {
            chat: r.a(),
            action_id: hex::encode(event.as_bytes()),
            explicit_event_id: Some(event),
            base_nr: None,
            base_fingerprint: None,
            command: chat_command::post_body(text.clone(), None, p.node.now_ms()),
        };
        let answer = p.node.command::<ChatFeature>(request).await.unwrap();
        assert!(matches!(
            answer,
            CommandOutcome::Done { event_id, replayed: false, .. } if event_id == event
        ));
        let old = self.posts.insert((r, p.id(), event), text);
        assert!(old.is_none());
        event
    }

    // Run all jobs of these nodes, then wait until both ends of every Link
    // hold the same originals and claim it.
    async fn settle(&self, who: &[usize]) {
        let mut seen = self.seen.subscribe();
        loop {
            seen.borrow_and_update();
            let mut advanced = false;
            for &i in who {
                advanced |= self.sides[i].node.step_due(None).await.unwrap();
            }
            if advanced {
                continue;
            }
            for edge in &self.edges {
                assert!(!edge.cut.is_cancelled(), "lost Link {:?}", edge.ends);
            }
            let done = self.edges.iter().all(|e| {
                let [a, b] = e.ends.map(|i| &self.sides[i]);
                a.synced(b)
                    && b.synced(a)
                    && ROOMS.into_iter().all(|r| {
                        a.node.trust().unwrap().session(b.id(), r.a()) == SyncScope::None
                            || a.ids(r) == b.ids(r)
                    })
            });
            if done && !seen.has_changed().unwrap() {
                return;
            }
            seen.changed().await.unwrap();
        }
    }

    // Everyone here reads these rooms and every author has a reader.
    fn check(&self) {
        for p in &self.sides {
            assert!(p.node.stalled_work().is_empty());
            assert!(p.node.jobs(0).unwrap().is_empty());
            let snap = p.node.observe_snapshot().unwrap();
            for &r in &self.rooms {
                let a = r.a();
                let mine = || self.posts.iter().filter(|((room, ..), _)| *room == r);
                let accepted: BTreeSet<_> =
                    snap.accepted_ids(a, 1000).unwrap().into_iter().collect();
                assert_eq!(accepted, mine().map(|(&(_, d, e), _)| (d, e)).collect());
                let page = p.node.window::<ChatFeature>(a, None, 50).unwrap();
                assert!(matches!(page.status, ChatStatus::Ready { .. }) && !page.has_more);
                let shown: BTreeSet<_> = page
                    .rows
                    .into_iter()
                    .map(|row| match row {
                        WindowRow::Item {
                            view:
                                ItemRowView {
                                    text: Some(text),
                                    status: ItemStatus::Shown,
                                    ..
                                },
                            ..
                        } => text,
                        row => panic!("unexpected row {row:?}"),
                    })
                    .collect();
                assert_eq!(shown, mine().map(|(_, text)| text.clone()).collect());
                assert!(p.node.waiting(a, None).unwrap().is_empty());
                assert_eq!(p.node.unconfirmed(a).unwrap(), 0);
            }
        }
    }

    async fn close(&mut self) {
        self.edges.clear();
        for p in &self.sides {
            p.node.shutdown().await.unwrap();
        }
    }
}

// A writer is retired after one member saw its posts. The others hold
// those posts under the cap until that member's seal covers them.
struct Held {
    room: Room,
    // Entries that fit, and the entries of each retired writer.
    fits: usize,
    posts: [usize; 2],
    witness: usize,
    sealed: usize,
    relink: bool,
}

// Decode the seals this device signed. Each covers one retired writer.
fn seals(p: &Side, r: Room) -> BTreeMap<DeviceId, BTreeSet<EventId>> {
    p.ids(r)
        .into_iter()
        .filter_map(|hash| {
            let row = p.node.record(r.a(), hash).unwrap().unwrap();
            (row.kind == Kind::Seal && row.signer == p.id()).then(|| {
                let env = SignedEnvelope::from_bytes(&row.raw).unwrap();
                let body: HistorySealBody = lalia_proto::wire::decode(&env.payload).unwrap();
                let events = body.sealed_entries.into_iter().map(|(event, _)| event);
                (body.revoked_device, events.collect())
            })
        })
        .collect()
}

// Inclusion order is also the order in which a push offers the entries.
fn entries(p: &Side, r: Room, signer: DeviceId) -> Vec<EntryHash> {
    let (_, _, rows) = p.node.inclusion_page(r.a(), 0, 1000).unwrap();
    rows.iter()
        .filter(|row| row.signer == signer)
        .map(|row| row.key.id())
        .filter(|&hash| p.node.record(r.a(), hash).unwrap().unwrap().kind == Kind::Entry)
        .collect()
}

fn stage(p: &Side, remote: DeviceId, r: Room) -> Option<(Binding, bool)> {
    match p.state(remote, r) {
        PairState::Open(start, Stage::Push { complete, .. }) => Some((start.binding, complete)),
        _ => None,
    }
}

async fn seal_next(w: &World, i: usize, r: Room) -> DeviceId {
    let p = &w.sides[i];
    let before = seals(p, r);
    loop {
        assert!(p.node.step_due(None).await.unwrap(), "no seal left to sign");
        let mut after = seals(p, r);
        after.retain(|d, _| !before.contains_key(d));
        if let Some((d, events)) = after.pop_first() {
            assert!(after.is_empty());
            let posted = w.posts.keys().filter(|&&(_, by, _)| by == d);
            assert_eq!(events, posted.map(|&(_, _, e)| e).collect());
            return d;
        }
    }
}

async fn run_held(case: Held, t: &mut Trace) {
    let retired = [5, 6];
    let r = case.room;
    let mut head = Head::new();
    for d in [3, 5, 6] {
        head = head.with(d, Approved(2, 2));
    }
    let mut w = World::new(head);
    let witness = 2 + u8::try_from(case.witness).unwrap();
    w.open(witness, 1, Limits::default()).await;
    for (d, n) in retired.into_iter().zip(case.posts) {
        let i = w.open(d, witness, Limits::default()).await;
        for _ in 0..n {
            w.post(i, r).await;
        }
        w.link(i, 0).await;
        // Leave the writer's own jobs alone: if a first key overtakes its
        // wraps, sharing it would charge this writer for more wraps.
        w.settle(&[0]).await;
        w.cut(0).await;
        w.sides.pop().unwrap().node.shutdown().await.unwrap();
    }
    // Wraps of a retired writer also count against its cap.
    let mut controls = BTreeMap::<DeviceId, usize>::new();
    for hash in w.sides[0].ids(r) {
        let row = w.sides[0].node.record(r.a(), hash).unwrap().unwrap();
        if row.kind == Kind::Wrap {
            *controls.entry(row.signer).or_default() += 1;
        }
    }
    let controls = retired.map(|d| controls[&id(d)]);
    assert_eq!(controls[0], controls[1]);

    w.head = w.head.next().revoke(5).revoke(6);
    let signed = w.head.signed();
    let n = &w.sides[0].node;
    n.apply_roster(signed).await.unwrap();
    // Their wraps cover no more, so the chat is shut until Share has run. The
    // seals come after it.
    let share = |j: &Job| j.position.kind == JobKind::Share;
    while n.jobs(0).unwrap().iter().any(share) {
        assert!(n.step_due(None).await.unwrap());
    }
    assert!(seals(&w.sides[0], r).is_empty());
    let mut held: BTreeSet<_> = retired.map(id).into();
    for _ in 0..case.sealed {
        assert!(held.remove(&seal_next(&w, 0, r).await));
    }
    let hub = w.open(1, 2, Limits::default()).await;
    let limits = Limits {
        records: u64::try_from(controls[0] + case.fits).unwrap(),
        ..Limits::default()
    };
    let reader = w.open(5 - witness, 1, limits).await;
    w.link(reader, hub).await;
    w.settle(&[hub, reader]).await;
    let marks = [hub, reader].map(|i| w.sides[i].mark());
    let old = stage(&w.sides[reader], id(1), r).unwrap();
    let old_hub = stage(&w.sides[hub], w.sides[reader].id(), r).unwrap();

    w.link(0, hub).await;
    let incomplete = |w: &World, refused: &BTreeSet<EntryHash>| {
        let [s, x, p] = [0, hub, reader].map(|i| &w.sides[i]);
        let whole = x.ids(r);
        s.synced(x)
            && whole == s.ids(r)
            && x.heard(p, r)
            && p.ids(r).is_disjoint(refused)
            && p.ids(r).len() + refused.len() == whole.len()
            && [(x, p), (p, x)].into_iter().all(|(a, b)| {
                a.clean() && stage(a, b.id(), r).is_some_and(|(_, done)| done == refused.is_empty())
            })
    };
    // Which entries no longer fit follows from the order at the hub.
    let excess = |w: &World, held: &BTreeSet<DeviceId>| -> BTreeSet<EntryHash> {
        held.iter()
            .flat_map(|&d| entries(&w.sides[hub], r, d).into_iter().skip(case.fits))
            .collect()
    };
    w.until(|| w.sides[hub].ids(r) == w.sides[0].ids(r) && incomplete(&w, &excess(&w, &held)))
        .await;
    let refused = excess(&w, &held);
    let (x, p) = (&w.sides[hub], &w.sides[reader]);
    let now = [stage(p, x.id(), r), stage(x, p.id(), r)].map(Option::unwrap);
    // A refusal does not end the stream, it only retracts the claim.
    assert_eq!(now.map(|(b, _)| b), [old.0, old_hub.0]);
    let answers = x.since(marks[0], |fact| match fact {
        Fact::Acknowledged(b, acks, true) if *b == old_hub.0 => Some(acks.clone()),
        _ => None,
    });
    let named: BTreeSet<_> = answers
        .iter()
        .flatten()
        .filter_map(|ack| (ack.outcome == Outcome::RefusedCap).then_some(ack.id))
        .collect();
    assert_eq!(named, refused);
    for (side, mark, remote, binding, frames) in [
        (x, marks[0], p.id(), old_hub.0, answers.len()),
        (p, marks[1], x.id(), old.0, answers.len()),
    ] {
        let retracted = side.steps(mark, remote, r, |step| {
            (step.event == Input::Refused(binding)).then(|| {
                assert!(step.effects.is_empty());
                assert!(matches!(
                    step.after,
                    PairState::Open(s, Stage::Push { complete: false, .. }) if s.binding == binding
                ));
            })
        });
        assert_eq!(retracted.len(), frames);
        for () in retracted {
            t.wiring("Pair", "Event", "Refused");
        }
    }
    for _ in &answers {
        t.wiring("Push", "Result", "acknowledge.refused.true");
    }
    let waits = |w: &World| -> BTreeMap<DeviceId, Option<i64>> {
        let rows = w.sides[reader].node.waiting(r.a(), None).unwrap();
        rows.into_iter()
            .map(
                |Waiting {
                     signer,
                     peer,
                     restart,
                     ..
                 }| {
                    assert_eq!(peer, id(1));
                    (signer, restart)
                },
            )
            .collect()
    };
    let expected = |held: &BTreeSet<_>| held.iter().map(|&d| (d, None)).collect();
    assert_eq!(waits(&w), expected(&held));

    if case.relink {
        // A new contact offers the same entries again, now in a walk.
        w.cut(0).await;
        w.link(reader, hub).await;
        w.until(|| incomplete(&w, &refused)).await;
        assert_eq!(waits(&w), expected(&held));
    }

    while !held.is_empty() {
        let mark = w.sides[reader].mark();
        let from = [w.sides[hub].mark(), mark];
        let (before, _) = stage(&w.sides[reader], id(1), r).unwrap();
        let waited = held.clone();
        assert!(held.remove(&seal_next(&w, 0, r).await));
        w.until(|| w.sides[hub].ids(r) == w.sides[0].ids(r) && incomplete(&w, &excess(&w, &held)))
            .await;
        let p = &w.sides[reader];
        let (after, _) = stage(p, id(1), r).unwrap();
        assert_ne!(before, after);
        let rooms = p.steps(mark, id(1), r, |step| match step.event {
            Input::Room(n) => {
                assert!(matches!(step.before, PairState::Open(s, Stage::Push { .. })
                    if s.binding == before));
                assert!(
                    step.effects
                        .contains(&Effect::Cancel(before, Reason::Restart))
                );
                Some(n)
            }
            _ => None,
        });
        // A Want that comes during the next session replaces it once more.
        let wants = w.wants([hub, reader], from, r);
        let consumed = p.steps(mark, id(1), r, |step| {
            let n = step.effects.iter().find_map(|e| match e {
                Effect::ConsumeRoom(n) => Some(*n),
                _ => None,
            })?;
            assert!(matches!(step.after, PairState::Open(s, _)
                if s.binding == after || wants > 0 && s.binding != before));
            Some(n)
        });
        assert_eq!(rooms.len(), 1);
        assert_eq!(rooms, consumed);
        t.wiring("Pair", "Event", "Room");
        // While another writer is still held the successor is incomplete.
        // Then only the consumed generation can have cleared this mark.
        if held.is_empty() {
            assert!(waits(&w).is_empty());
        } else {
            assert_eq!(waits(&w), expected(&waited));
            t.wiring("Pair", "Effect", "ConsumeRoom");
        }
    }
    for i in [hub, reader, 0] {
        w.post(i, r).await;
    }
    w.settle(&[0, hub, reader]).await;
    w.check();
    w.close().await;
}

#[test]
fn held_room() {
    evidence::owning(
        "peer-room",
        100,
        &[
            ["wiring", "Pair", "Effect", "ConsumeRoom", ""],
            ["wiring", "Pair", "Event", "Refused", ""],
            ["wiring", "Pair", "Event", "Room", ""],
            ["wiring", "Push", "Result", "acknowledge.refused.true", ""],
        ],
        |tc, t| {
            let side = || usize::from(tc.draw(gs::booleans()));
            let up_to = |n| tc.draw(gs::integers::<usize>().max_value(n));
            let fits = up_to(3);
            let case = Held {
                room: CHANNELS[side()],
                fits,
                posts: [fits + 1 + up_to(3), fits + 1 + up_to(3)],
                witness: side(),
                // Two early seals leave nothing to refuse.
                sealed: up_to(2),
                relink: tc.draw(gs::booleans()),
            };
            eprintln!(
                "peer-room {:?} fits={fits} posts={:?} witness={} sealed={} relink={}",
                case.room, case.posts, case.witness, case.sealed, case.relink
            );
            worker::run(run_held(case, t));
        },
    );
}

#[derive(Clone, Copy, Debug)]
enum Contact {
    // Both nodes dial, and both dials succeed. The first Link is stalled
    // before it can carry a Want.
    Second {
        position: Option<usize>,
        early: bool,
        lost: Option<usize>,
    },
    // The head changes at the accepting end while the Opens cross.
    Crossed {
        position: Option<usize>,
        heads: usize,
        sibling: bool,
    },
}

fn list(frame: &Network) -> bool {
    matches!(frame, Network::List(_))
}

impl World {
    // Low is the end that opens. High can only ask for a session.
    fn ends(&self) -> (usize, usize) {
        let high = usize::from(self.sides[1].id() > self.sides[0].id());
        (1 - high, high)
    }

    async fn second(
        &mut self,
        first: usize,
        position: Option<usize>,
        early: bool,
        lost: Option<usize>,
        t: &mut Trace,
    ) -> Option<oneshot::Sender<()>> {
        let (low, high) = self.ends();
        let (l, h) = (self.sides[low].id(), self.sides[high].id());
        let traffic = Arc::default();
        let (blocked, resume) = network_writer::gate(&traffic, h, position, list);
        let hold = CancellationToken::new();
        // A node with a Link never dials. The second Link needs a dial that
        // was already in flight when the first Link arrived.
        let other = &self.sides[1 - first];
        other.route.dialled().await;
        let contact = other.node.contact(self.sides[first].id());
        assert_eq!(contact, super::Contact::Dialling);
        self.connect(first, 1 - first, traffic, hold.clone()).await;
        blocked.await.unwrap();
        let old = self.sides[high].handles(l);
        let marks = [low, high].map(|i| self.sides[i].mark());
        let pending = CHANNELS.map(|r| {
            self.sides[high].node.inspect_sync(|_, _, _, pairs| {
                let Demand::High {
                    generation,
                    pending: true,
                    sent,
                } = pairs[&(l, r.a())].demand()
                else {
                    panic!("no pending Want for {r:?}");
                };
                assert!(sent.is_empty());
                *generation
            })
        });
        let release = if early {
            CancellationToken::new()
        } else {
            hold.clone()
        };
        if early {
            release.cancel();
        }
        self.connect(1 - first, first, Default::default(), release)
            .await;
        let (x, y) = (&self.sides[low], &self.sides[high]);
        let read = |r: Room| {
            x.since(marks[0], |fact| match fact {
                Fact::Read(Network::Want(a, g)) if *a == r.a() => Some(*g),
                _ => None,
            })
        };
        self.until(|| CHANNELS.into_iter().all(|r| !read(r).is_empty()))
            .await;
        // A later generation also covers the demand that was pending.
        let wants = CHANNELS.map(|r| read(r)[0]);
        assert!(wants.iter().zip(&pending).all(|(got, old)| got >= old));
        let new: BTreeSet<_> = y.handles(l).difference(&old).copied().collect();
        assert_eq!((old.len(), new.len()), (1, 1));
        let carried = y.since(marks[1], |fact| match fact {
            Fact::Wrote(h, Network::Want(a, g)) => Some((*h, *a, *g)),
            _ => None,
        });
        for (r, wanted) in CHANNELS.into_iter().zip(&wants) {
            let available = y.steps(marks[1], l, r, |step| {
                (step.event == Input::Available).then(|| {
                    // The driver also wakes every writer on each change of
                    // contact, so the write below does not prove this wake.
                    assert_eq!(step.effects, [Effect::WakeNetwork]);
                    assert!(matches!(&step.demand,
                        Demand::High { generation, pending: true, .. } if generation <= wanted));
                })
            });
            assert_eq!(available.len(), 1);
            // The stalled Link carried nothing. The Want crossed once, on
            // the Link that just became available.
            let mut over = carried
                .iter()
                .filter(|(_, a, g)| (*a, g) == (r.a(), wanted));
            assert!(over.next().is_some_and(|(h, ..)| new.contains(h)));
            assert!(over.next().is_none());
            assert_eq!(read(r).iter().filter(|g| *g == wanted).count(), 1);
            t.wiring("Pair", "Event", "Available");
        }
        hold.cancel();
        // The first Link is lost while stalled, so its gate stays shut.
        let stalled = if lost == Some(0) {
            Some(resume)
        } else {
            resume.send(()).unwrap();
            None
        };
        if let Some(edge) = lost {
            self.cut(edge).await;
        }
        self.settle(&[0, 1]).await;
        for (r, wanted) in CHANNELS.into_iter().zip(&wants) {
            let covered = self.sides[high].steps(marks[1], l, r, |step| match step.event {
                Input::Open(_, open) if open.covers == *wanted => Some(()),
                _ => None,
            });
            // Losing a Link can replace the demand before it is covered.
            assert!(!covered.is_empty() || lost.is_some());
        }
        stalled
    }

    async fn crossed(
        &mut self,
        first: usize,
        position: Option<usize>,
        heads: usize,
        sibling: bool,
        t: &mut Trace,
    ) {
        let (low, high) = self.ends();
        let (l, h) = (self.sides[low].id(), self.sides[high].id());
        let accept = CancellationToken::new();
        let traffic = Arc::<Mutex<link::Traffic>>::default();
        traffic.lock().unwrap().accepts = Some((h, accept.clone()));
        // The same stall keeps the new roster from reaching the opener.
        let (blocked, resume) = network_writer::gate(&traffic, h, position, list);
        let release = CancellationToken::new();
        release.cancel();
        self.connect(first, 1 - first, traffic.clone(), release)
            .await;
        blocked.await.unwrap();
        let opened = || {
            self.sides[low].since(0, |fact| match fact {
                Fact::Opened(start, open) => Some((*start, *open)),
                _ => None,
            })
        };
        self.until(|| opened().len() == CHANNELS.len()).await;
        let opened = opened();
        let handles = [low, high].map(|i| self.sides[i].handles(id(3 - self.sides[i].seed)));
        let mark = self.sides[high].mark();
        for _ in 0..heads {
            self.head = self.head.next();
            if sibling {
                let kind = if self.head.listed(4) {
                    Missing
                } else {
                    Approved(1, 1)
                };
                self.head = self.head.clone().with(4, kind);
            }
            let signed = self.head.signed();
            self.sides[high].node.apply_roster(signed).await.unwrap();
        }
        assert!(self.sides[high].handles(l).is_empty());
        assert_eq!(self.sides[low].handles(h), handles[0]);
        accept.cancel();
        let (x, y) = (&self.sides[low], &self.sides[high]);
        let ended = |r| {
            x.steps(0, h, r, |step| match step.event {
                Input::Ended(b, why) => {
                    assert_eq!(why, Some(Reason::Restart));
                    assert_eq!(step.after, PairState::Idle(Reason::Restart));
                    Some(b)
                }
                _ => None,
            })
        };
        self.until(|| CHANNELS.into_iter().all(|r| !ended(r).is_empty()))
            .await;
        for (start, open) in opened {
            let r = CHANNELS
                .into_iter()
                .find(|r| r.a() == open.audience)
                .unwrap();
            let refused = y.steps(mark, l, r, |step| match step.event {
                Input::Open(h, o) => Some((h, o, step.effects.clone())),
                _ => None,
            });
            let handle = *handles[1].first().unwrap();
            let effect = Effect::Refuse(handle, open, Reason::Restart);
            assert_eq!(refused, [(handle, open, vec![effect])]);
            assert_eq!(ended(r), [start.binding]);
            // Both halves of the refused stream carry the reason.
            let stream = Session {
                peer: h,
                ..start.binding.id
            };
            let wire = traffic.lock().unwrap();
            for half in [&wire.resets, &wire.stops] {
                assert_eq!(half.get(&stream), Some(&Reason::Restart));
            }
            drop(wire);
            t.wiring("Pair", "Effect", "Refuse");
        }
        resume.send(()).unwrap();
        self.settle(&[0, 1]).await;
        // The refusals left the Link alone. New sessions run on it.
        for (i, old) in [low, high].into_iter().zip(handles) {
            let p = &self.sides[i];
            let remote = id(3 - p.seed);
            assert_eq!(p.handles(remote), old);
            for r in CHANNELS {
                let (b, _) = stage(p, remote, r).unwrap();
                assert!(old.contains(&b.handle));
            }
        }
        // One per refused stream, once both ends kept the Link.
        for _ in CHANNELS {
            t.wiring("Driver", "Error", "closeStream");
        }
    }
}

type Round = (Contact, usize, Vec<(usize, Room)>);

async fn run_contacts(rounds: Vec<Round>, t: &mut Trace) {
    let mut w = World::new(Head::new().with(3, Missing));
    for (seed, to) in [(1, 2), (2, 1)] {
        w.open(seed, to, Limits::default()).await;
    }
    for (contact, first, posts) in rounds {
        for (i, r) in posts {
            w.post(i, r).await;
        }
        let stalled = match contact {
            Contact::Second {
                position,
                early,
                lost,
            } => w.second(first, position, early, lost, t).await,
            Contact::Crossed {
                position,
                heads,
                sibling,
            } => {
                w.crossed(first, position, heads, sibling, t).await;
                None
            }
        };
        w.check();
        while !w.edges.is_empty() {
            w.cut(0).await;
        }
        // A dial that waited through the lost contact would be stale.
        for i in [0, 1] {
            w.reopen(i, &BTreeSet::new()).await;
        }
        // Only now have both nodes dropped the writer of a lost Link.
        drop(stalled);
    }
    w.close().await;
}

#[test]
fn second_link_and_crossed_open() {
    evidence::owning(
        "peer-contacts",
        100,
        &[
            ["wiring", "Driver", "Error", "closeStream", ""],
            ["wiring", "Pair", "Effect", "Refuse", ""],
            ["wiring", "Pair", "Event", "Available", ""],
        ],
        |tc, t| {
            let side = || usize::from(tc.draw(gs::booleans()));
            let up_to = |n| tc.draw(gs::integers::<usize>().max_value(n));
            let position = || {
                tc.draw(gs::booleans())
                    .then(|| up_to(lalia_proto::link::MAX_SENT_FRAME_BYTES))
            };
            let rounds: Vec<_> = (0..=up_to(3))
                .map(|_| {
                    let contact = if tc.draw(gs::booleans()) {
                        Contact::Second {
                            position: position(),
                            early: tc.draw(gs::booleans()),
                            lost: tc.draw(gs::booleans()).then(side),
                        }
                    } else {
                        Contact::Crossed {
                            position: position(),
                            heads: 1 + up_to(2),
                            sibling: tc.draw(gs::booleans()),
                        }
                    };
                    let posts = (0..up_to(4)).map(|_| (side(), CHANNELS[side()]));
                    (contact, side(), posts.collect())
                })
                .collect();
            eprintln!("peer-contacts {rounds:?}");
            worker::run(run_contacts(rounds, t));
        },
    );
}

#[derive(Clone, Copy, Debug)]
enum When {
    // The first commit of a push that arrives on a settled pair.
    Push,
    // A later commit of a fresh contact, counted from its first one.
    Contact(usize),
}

#[derive(Clone, Debug)]
enum Trouble {
    // Commits fail at one end of the Link between `other` and node 0.
    Commit {
        other: usize,
        faulty: bool,
        when: When,
        // Which end posts next in each room, and which room is first.
        cause: [bool; 2],
        swap: bool,
    },
    // The next node on the ring lost originals that a third one needs.
    Damage {
        holder: usize,
        picks: Vec<usize>,
    },
}

// The Links form a ring, so each node dials exactly one other.
const RING: usize = 3;

impl World {
    async fn ring(&mut self, i: usize, j: usize) {
        if (i + 1) % RING == j {
            self.link(i, j).await;
        } else {
            self.link(j, i).await;
        }
    }

    // The Wants that either end has read since these marks.
    fn wants(&self, [i, j]: [usize; 2], from: [usize; 2], r: Room) -> usize {
        let want = |s: &Step| matches!(s.event, Input::Want(..)).then_some(());
        [(i, j, from[0]), (j, i, from[1])]
            .map(|(p, q, mark)| self.sides[p].steps(mark, self.sides[q].id(), r, want).len())
            .into_iter()
            .sum()
    }

    // Each end knows whose store failed.
    fn apart(&self, faulty: usize, other: usize, r: Room) -> bool {
        let (a, b) = (&self.sides[faulty], &self.sides[other]);
        a.heard(b, r)
            && a.state(b.id(), r) == PairState::Idle(Reason::Local)
            && b.state(a.id(), r) == PairState::Idle(Reason::PeerFailed)
    }

    fn together(&self, i: usize, j: usize, r: Room) -> bool {
        let (a, b) = (&self.sides[i], &self.sides[j]);
        a.heard(b, r)
            && [(a, b), (b, a)].into_iter().all(|(p, q)| {
                p.clean() && stage(p, q.id(), r).is_some_and(|(_, complete)| complete)
            })
            && a.ids(r) == b.ids(r)
    }

    async fn commit_fault(
        &mut self,
        [x, y]: [usize; 2],
        when: When,
        posts: &[(usize, Room)],
        order: [(Room, usize); 2],
        t: &mut Trace,
    ) {
        // Dialling can advance the clock past a peer retry from an earlier
        // trial. Let it fire while disconnected, or it can reopen a room
        // between seeing both ends stop and checking the failed commits.
        for i in [x, y] {
            let side = &self.sides[i];
            if let Some(due) = side.node.store_due() {
                let mut moves = Moves::new([&side.node]);
                side.route.reach(due);
                while side.node.store_due() == Some(due) {
                    moves.changed().await;
                }
                assert_eq!(side.node.store_due(), None);
            }
        }
        let [xid, yid] = [x, y].map(|i| self.sides[i].id());
        let from = [x, y].map(|i| self.sides[i].mark());
        let (mark, commits);
        match when {
            When::Push => {
                self.ring(x, y).await;
                self.settle(&[x, y]).await;
                mark = self.sides[x].mark();
                commits = harness::commits(&self.sides[x].node, Some(0));
                for &(_, r) in posts {
                    self.post(y, r).await;
                }
            }
            When::Contact(k) => {
                for &(i, r) in posts {
                    self.post([x, y][i % 2], r).await;
                }
                mark = self.sides[x].mark();
                commits = harness::commits(&self.sides[x].node, Some(k));
                self.ring(x, y).await;
            }
        }
        self.until(|| {
            CHANNELS
                .into_iter()
                .all(|r| self.apart(x, y, r) || self.together(x, y, r))
        })
        .await;
        self.sides[x].node.set_store_fault(StoreFault::None);
        let handles = self.sides[x].handles(yid);
        let failed: Vec<_> = CHANNELS
            .into_iter()
            .filter(|&r| self.apart(x, y, r))
            .collect();
        let allowed = match when {
            When::Push => 0,
            When::Contact(k) => k,
        };
        let commits = commits.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(!failed.is_empty(), commits > allowed);
        if matches!(when, When::Push) {
            let posted: BTreeSet<_> = posts.iter().map(|&(_, r)| r).collect();
            assert_eq!(posted, failed.iter().copied().collect());
        }
        for &r in &failed {
            // Only a further post by the other end may try again.
            let ended = self.sides[x].steps(mark, yid, r, |step| {
                let Input::Ended(b, why) = step.event else {
                    return None;
                };
                // Newer demand from the other end can replace a stream.
                if why == Some(Reason::Restart) {
                    return None;
                }
                assert_eq!(why, Some(Reason::Local));
                assert!(matches!(step.before, PairState::Open(s, _) if s.binding == b));
                assert_eq!(step.after, PairState::Idle(Reason::Local));
                Some(b)
            });
            let causes = match when {
                When::Push => posts.iter().filter(|p| p.1 == r).count(),
                // The contact itself, and each Want that came during it.
                When::Contact(_) => 1 + self.wants([x, y], from, r),
            };
            assert!((1..=causes).contains(&ended.len()));
            let wire = self.edges[0].traffic.lock().unwrap();
            for b in ended {
                let stream = Session { peer: xid, ..b.id };
                assert_eq!(wire.resets.get(&stream), Some(&Reason::Local));
            }
        }
        let marks = [x, y].map(|i| self.sides[i].mark());
        // The store works again, but that alone starts nothing.
        for &r in &failed {
            assert!(self.apart(x, y, r));
            for (i, remote) in [(0, yid), (1, xid)] {
                let p = &self.sides[[x, y][i]];
                p.steps(marks[i], remote, r, |step| {
                    assert!(step.effects.is_empty() && step.after == step.before);
                    None::<()>
                });
                let opened = p.since(marks[i], |fact| {
                    if let Fact::Opened(_, open) = fact
                        && open.audience == r.a()
                    {
                        Some(*open)
                    } else {
                        None
                    }
                });
                assert_eq!(opened, []);
            }
            t.wiring("Driver", "Error", "stopLocally");
        }
        // The first commit at the faulty end releases every room, whatever
        // it is about. The other end cannot send it a post in a stopped
        // room, so there only the timer is left.
        let (posted, by) = order[0];
        self.post([x, y][by], posted).await;
        if by == 1 && failed.contains(&posted) {
            assert!(self.apart(x, y, posted));
            // The timer may just be setting its wait anew, but its moment stands.
            let (route, node) = (&self.sides[x].route, &self.sides[x].node);
            route.advance(node.retry_due().unwrap());
        }
        self.until(|| CHANNELS.into_iter().all(|r| self.together(x, y, r)))
            .await;
        for &r in &failed {
            let acted =
                |step: &Step| (!step.effects.is_empty()).then_some((step.event, step.before));
            let ours = self.sides[x].steps(marks[0], yid, r, acted);
            let theirs = self.sides[y].steps(marks[1], xid, r, acted);
            assert_eq!(ours[0], (Input::Committed, PairState::Idle(Reason::Local)));
            assert!(matches!(theirs[0].0, Input::Want(..) | Input::Open(..)));
            t.wiring("Pair", "Event", "Committed");
        }
        let (r, i) = order[1];
        self.post([x, y][i], r).await;
        self.until(|| self.together(x, y, r)).await;
        assert_eq!(self.sides[x].handles(yid), handles);
        self.settle(&[x, y]).await;
    }

    async fn damaged_original(
        &mut self,
        holder: usize,
        posts: &[(usize, Room)],
        picks: &[usize],
        t: &mut Trace,
    ) {
        let (x, p) = ((holder + 1) % RING, (holder + 2) % RING);
        self.ring(holder, x).await;
        let mut fresh = Vec::new();
        for &(i, r) in posts {
            let i = [holder, x][i % 2];
            let old = self.sides[i].ids(r);
            self.post(i, r).await;
            // The new event may bring its first key along.
            fresh.extend(
                entries(&self.sides[i], r, self.sides[i].id())
                    .into_iter()
                    .filter(|id| !old.contains(id))
                    .map(|id| (r, id)),
            );
        }
        self.settle(&[holder, x]).await;
        self.cut(0).await;
        let damaged: BTreeSet<_> = picks.iter().map(|i| fresh[i % fresh.len()]).collect();
        let high = CHANNELS.map(|r| self.sides[x].node.inclusion_page(r.a(), 0, 1).unwrap().0);
        self.reopen(x, &damaged).await;
        for &(r, id) in &damaged {
            let row = self.sides[x].node.record(r.a(), id).unwrap().unwrap();
            assert_eq!((&row.raw[..], row.damage), (&DAMAGE[..], None));
            assert!(row.sequence.is_some());
        }

        self.ring(x, p).await;
        let lost = |r| damaged.iter().filter(move |d| d.0 == r).map(|d| d.1);
        self.until(|| CHANNELS.into_iter().all(|r| self.together(x, p, r)))
            .await;
        let (side, reader) = (&self.sides[x], &self.sides[p]);
        for (r, high) in CHANNELS.into_iter().zip(high) {
            let wanted: BTreeSet<_> = lost(r).collect();
            let mut whole = self.sides[holder].ids(r);
            whole.retain(|id| !wanted.contains(id));
            assert_eq!(reader.ids(r), whole);
            assert_eq!(side.node.inclusion_page(r.a(), 0, 1).unwrap().0, high);
            let (last, _) = stage(side, reader.id(), r).unwrap();
            let mut seen = BTreeSet::new();
            let facts = side.facts.lock().unwrap();
            for (i, fact) in facts.list.iter().enumerate() {
                let Fact::Original(b, id) = fact else {
                    continue;
                };
                if b.id.audience != r.a() || !wanted.contains(id) {
                    continue;
                }
                // The read finds the bad bytes, so this stream must end.
                // Its successor never asks for the same original.
                let ended = facts.list[i..].iter().find_map(|fact| match fact {
                    Fact::Pair(step) if step.key == (reader.id(), r.a()) => {
                        step.effects.iter().find_map(|effect| match effect {
                            Effect::Cancel(old, why) if old == b => Some(*why),
                            _ => None,
                        })
                    }
                    _ => None,
                });
                assert_eq!(ended, Some(Reason::Restart));
                assert_ne!(*b, last);
                assert_eq!(b.handle, last.handle);
                assert!(seen.insert(*id));
                let stream = Session {
                    peer: side.id(),
                    ..b.id
                };
                let wire = self.edges[0].traffic.lock().unwrap();
                assert_eq!(wire.resets.get(&stream), Some(&Reason::Restart));
                t.wiring("Driver", "Error", "restart");
            }
            drop(facts);
            assert_eq!(seen, wanted);
            for id in wanted {
                let row = side.node.record(r.a(), id).unwrap().unwrap();
                assert_eq!(row.damage, Some(*blake3::hash(&DAMAGE).as_bytes()));
                assert_eq!((row.sequence, row.origin), (None, None));
            }
        }
        self.ring(holder, x).await;
        self.settle(&[holder, x, p]).await;
        for (r, id) in damaged {
            let row = self.sides[x].node.record(r.a(), id).unwrap().unwrap();
            assert!(row.damage.is_none() && row.sequence.is_some());
        }
    }
}

type Trial = (Trouble, Vec<(usize, Room)>);

async fn run_faults(trials: Vec<Trial>, t: &mut Trace) {
    let mut w = World::new(Head::new().with(3, Approved(2, 2)));
    for (seed, to) in [(1, 2), (2, 3), (3, 1)] {
        w.open(seed, to, Limits::default()).await;
    }
    for (trouble, posts) in trials {
        match trouble {
            Trouble::Commit {
                other,
                faulty,
                when,
                cause,
                swap,
            } => {
                let ends = if faulty { [other, 0] } else { [0, other] };
                let mut order = [
                    (CHANNELS[0], cause[0].into()),
                    (CHANNELS[1], cause[1].into()),
                ];
                if swap {
                    order.reverse();
                }
                w.commit_fault(ends, when, &posts, order, t).await;
            }
            Trouble::Damage { holder, picks } => {
                w.damaged_original(holder, &posts, &picks, t).await;
            }
        }
        while !w.edges.is_empty() {
            w.cut(0).await;
        }
        for (i, j) in [(0, 1), (1, 2), (2, 0)] {
            w.link(i, j).await;
        }
        w.settle(&[0, 1, 2]).await;
        w.check();
        while !w.edges.is_empty() {
            w.cut(0).await;
        }
    }
    w.close().await;
}

#[test]
fn faults_under_a_stream() {
    evidence::owning(
        "peer-faults",
        100,
        &[
            ["wiring", "Driver", "Error", "restart", ""],
            ["wiring", "Driver", "Error", "stopLocally", ""],
            ["wiring", "Pair", "Event", "Committed", ""],
        ],
        |tc, t| {
            let coin = || tc.draw(gs::booleans());
            let up_to = |n| tc.draw(gs::integers::<usize>().max_value(n));
            let trials: Vec<_> = (0..=up_to(2))
                .map(|_| {
                    let trouble = if coin() {
                        Trouble::Commit {
                            other: 1 + usize::from(coin()),
                            faulty: coin(),
                            when: if coin() {
                                When::Push
                            } else {
                                When::Contact(up_to(3))
                            },
                            cause: [coin(), coin()],
                            swap: coin(),
                        }
                    } else {
                        Trouble::Damage {
                            holder: up_to(RING - 1),
                            picks: (0..=up_to(3)).map(|_| up_to(7)).collect(),
                        }
                    };
                    let posts = (0..=up_to(4)).map(|_| (up_to(1), CHANNELS[usize::from(coin())]));
                    (trouble, posts.collect())
                })
                .collect();
            eprintln!("peer-faults {trials:?}");
            worker::run(run_faults(trials, t));
        },
    );
}

#[derive(Clone, Copy, Debug)]
enum Offer {
    // The learner's commits fail from this introduction on.
    Reject {
        after: usize,
        relink: bool,
    },
    // The learner's head changes while a started answer is on the way.
    Ignore {
        witness: bool,
        position: usize,
        heads: usize,
    },
}

fn body(frame: &Network) -> bool {
    matches!(frame, Network::Body(..))
}

fn witness(frame: &Network) -> bool {
    matches!(frame, Network::Witness(..))
}

impl World {
    async fn advance(&mut self, i: usize) {
        self.head = self.head.next();
        let signed = self.head.signed();
        self.sides[i].node.apply_roster(signed).await.unwrap();
    }

    fn knows(&self, i: usize, r: Room) -> bool {
        let trust = self.sides[i].node.trust().unwrap();
        trust.body(r.a()).is_some() && trust.witness(r.a()).is_some()
    }

    fn requests(&self, i: usize, mark: usize, a: AudienceId) -> Vec<(Handle, u64)> {
        self.sides[i].since(mark, |fact| match fact {
            Fact::Requested(h, b, g) if *b == a => Some((*h, *g)),
            _ => None,
        })
    }

    async fn reject(
        &mut self,
        [from, to]: [usize; 2],
        rooms: &[Room],
        (after, relink): (usize, bool),
        t: &mut Trace,
    ) {
        let offerer = self.sides[from].id();
        let mark = self.sides[to].mark();
        // An original already at the sender when they meet is brought
        // by the walk. Such a write cannot release a failed introduction.
        // With every introduction refused, none of them can leave a
        // new chat to compare or an attestation to save.
        let timer = !relink && after == 0;
        let after = after % rooms.len();
        if timer {
            self.post(from, Channel).await;
        }
        let sent = self.sides[from].mark();
        // With audience streams held, only introductions commit.
        let hold = CancellationToken::new();
        harness::commits(&self.sides[to].node, Some(after));
        self.connect(0, 1, Default::default(), hold.clone()).await;
        let introduced = || {
            self.sides[to].since(mark, |fact| match fact {
                Fact::Replied(_, Told::Introduce(a)) => Some(*a),
                _ => None,
            })
        };
        self.until(|| introduced().len() >= rooms.len()).await;
        self.sides[to].node.set_store_fault(StoreFault::None);
        let order = introduced();
        assert_eq!(order.len(), rooms.len());
        let failed: BTreeSet<_> = order.iter().skip(after).copied().collect();
        let rejected = self.sides[to].since(mark, |fact| match fact {
            Fact::Rejected(h, g, a, why) => {
                assert_eq!(*why, Reason::Local);
                Some((*a, (*h, *g)))
            }
            _ => None,
        });
        assert_eq!(
            rejected.iter().map(|r| r.0).collect::<BTreeSet<_>>(),
            failed
        );
        // The store works again, but nothing has told the device so.
        for &room in rooms {
            let a = room.a();
            assert_eq!(self.knows(to, room), !failed.contains(&a));
            if failed.contains(&a) {
                let p = &self.sides[to];
                let why = p
                    .node
                    .inspect_sync(|_, _, lists, _| lists.suppressed(offerer, a));
                assert_eq!(why, Some(Reason::Local));
                assert!(p.ids(room).is_empty());
            }
        }
        for &(a, request) in &rejected {
            assert_eq!(self.requests(to, mark, a), [request]);
        }
        let learner = &self.sides[to];
        let due = learner.route.time() + 1000;
        assert_eq!(learner.node.store_due(), Some(due));
        if relink {
            self.cut(0).await;
            self.link(0, 1).await;
        } else if timer {
            hold.cancel();
            let sender = &self.sides[from];
            self.until(|| self.rooms.iter().all(|&r| self.together(from, to, r)))
                .await;
            let post = *entries(sender, Channel, offerer).last().unwrap();
            let originals = sender.since(sent, |fact| match fact {
                Fact::Original(_, hash) => Some(*hash),
                _ => None,
            });
            assert!(originals.contains(&post));
            for &(a, request) in &rejected {
                assert_eq!(self.requests(to, mark, a), [request]);
            }
            // No new contact, job or local write. Only the timer can
            // release the request, on the same list.
            assert_eq!(learner.node.store_due(), Some(due));
            learner.route.advance(due);
        } else {
            self.post(to, Channel).await;
        }
        if !relink {
            // Observe the retry before stepping any jobs or letting a
            // later comparison take the place of the learner's command.
            self.until(|| {
                rejected
                    .iter()
                    .all(|(a, _)| self.requests(to, mark, *a).len() > 1)
            })
            .await;
            let cause = if timer { "timer" } else { "commit" };
            t.observed("N", "resume", "offer", cause, "runs");
            hold.cancel();
        }
        self.settle(&[0, 1]).await;
        for &room in rooms {
            assert!(self.knows(to, room));
        }
        for (a, request) in rejected {
            let requests = self.requests(to, mark, a);
            // The same list is still current unless the contact is new.
            assert_eq!(requests[1] == request, !relink);
            t.wiring("Lists", "Input", "rejected");
        }
    }

    async fn ignore(
        &mut self,
        [from, to]: [usize; 2],
        (second, position, heads): (bool, usize, usize),
        t: &mut Trace,
    ) {
        let traffic = Arc::default();
        let when = if second { witness } else { body };
        let sender = self.sides[from].id();
        // A started frame must finish, even once its list is stale.
        let (blocked, resume) = network_writer::gate(&traffic, sender, Some(position), when);
        let release = CancellationToken::new();
        release.cancel();
        let mark = self.sides[to].mark();
        self.connect(0, 1, traffic, release).await;
        let (frame, _) = blocked.await.unwrap();
        let (Network::Body(a, g, _) | Network::Witness(a, g, _)) = frame else {
            unreachable!()
        };
        let room = PRIVATE.into_iter().find(|r| r.a() == a).unwrap();
        let (handle, asked) = *self.requests(to, mark, a).last().unwrap();
        assert_eq!(asked, g);
        let pending = |w: &Self| {
            w.sides[to]
                .node
                .inspect_sync(|_, _, lists, _| lists.pending_request(sender).map(|(a, _)| a))
        };
        assert_eq!(pending(self), Some(a));
        for _ in 0..heads {
            self.advance(to).await;
        }
        assert_eq!(pending(self), None);
        let changed = self.sides[to].mark();
        resume.send(()).unwrap();
        self.settle(&[0, 1]).await;
        let replies = self.sides[to].since(changed, |fact| match fact {
            Fact::Requested(_, b, _) => Some((Some(*b), None)),
            Fact::Replied(h, told) => {
                assert_eq!(*h, handle);
                Some((None, Some(*told)))
            }
            _ => None,
        });
        // Nothing uses the late answer. A new request asks for both parts.
        assert_eq!(replies[0], (None, Some(Told::Ignored)));
        let again = replies.iter().position(|r| r.0 == Some(a)).unwrap();
        assert_eq!(
            replies[again + 1..][..2],
            [(None, Some(Told::Staged)), (None, Some(Told::Introduce(a)))]
        );
        assert!(self.knows(to, room));
        t.wiring("Lists", "Result", "reply.Ignored");
    }
}

type Wave = (usize, Vec<Room>, Offer, Vec<(usize, usize)>);

async fn run_offers(waves: Vec<Wave>, t: &mut Trace) {
    let mut w = World::new(Head::new().with(3, Missing));
    for (seed, to) in [(1, 2), (2, 1)] {
        w.open(seed, to, Limits::default()).await;
    }
    // Save the first Hello before counting introduction commits.
    w.link(0, 1).await;
    w.settle(&[0, 1]).await;
    w.cut(0).await;
    for (from, rooms, offer, posts) in waves {
        let ends = [from, 1 - from];
        for &r in &rooms {
            w.sides[from].node.create_dm(r.body()).await.unwrap();
            assert!(w.knows(from, r) && !w.knows(1 - from, r));
        }
        match offer {
            Offer::Reject { after, relink } => {
                w.reject(ends, &rooms, (after, relink), t).await;
            }
            Offer::Ignore {
                witness,
                position,
                heads,
            } => w.ignore(ends, (witness, position, heads), t).await,
        }
        w.rooms.extend(rooms);
        for (i, r) in posts {
            w.post(i, w.rooms[r % w.rooms.len()]).await;
        }
        w.settle(&[0, 1]).await;
        w.check();
        w.cut(0).await;
    }
    w.close().await;
}

#[test]
fn introduction_fails_or_comes_late() {
    evidence::owning(
        "peer-offers",
        100,
        &[
            ["wiring", "Lists", "Input", "rejected", ""],
            ["wiring", "Lists", "Result", "reply.Ignored", ""],
            ["N", "resume", "offer", "timer", "runs"],
            ["N", "resume", "offer", "commit", "runs"],
        ],
        |tc, t| {
            let coin = || tc.draw(gs::booleans());
            let up_to = |n| tc.draw(gs::integers::<usize>().max_value(n));
            // One wave with both DMs, or one each in either order.
            let mut rooms = PRIVATE.to_vec();
            if coin() {
                rooms.reverse();
            }
            let size = 1 + up_to(1);
            let waves: Vec<_> = rooms
                .chunks(size)
                .map(|rooms| {
                    let offer = if coin() {
                        Offer::Reject {
                            after: up_to(1),
                            relink: coin(),
                        }
                    } else {
                        Offer::Ignore {
                            witness: coin(),
                            position: up_to(lalia_proto::link::MAX_SENT_FRAME_BYTES),
                            heads: 1 + up_to(2),
                        }
                    };
                    let posts = (0..up_to(4)).map(|_| (up_to(1), up_to(3))).collect();
                    (up_to(1), rooms.to_vec(), offer, posts)
                })
                .collect();
            eprintln!("peer-offers {waves:?}");
            worker::run(run_offers(waves, t));
        },
    );
}
