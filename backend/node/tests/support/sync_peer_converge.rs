//! Three devices in a line, on one channel whose members change. The shared
//! peer history fixes each channel to two people and default limits. Here a
//! person joins or leaves the channel between two batches of posts, and one
//! device has room for exactly the records it already holds.
use super::*;
use lalia_core::sync::{Inclusion, Limits, Record};
use lalia_core::{Clock, ManualClock};
use lalia_node::ItemRowView;
use lalia_node::link_io::{AudienceStream, IoFuture, SendHalf, Socket, Streams, Transport};
use lalia_node::sync::{Class, Observation};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::seal::signed_content_len;
use lalia_proto::sync::pair::{Demand, Reason, Stage, Start};
use lalia_proto::sync::{Message, Outcome, Set, T, walk};
use lalia_proto::sync_gate::DOMAIN_ENTRY;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::sync::watch;

const PEOPLE: [u8; 4] = [1, 2, 3, 4];
type Edge = Arc<Mutex<link::Traffic>>;

fn channel() -> AudienceId {
    seed_aud(94)
}

// Person n owns device n. Listed people outside the channel keep their
// device, so records signed by a former member stay comparable.
fn roster(version: u64, listed: &[u8], members: &[u8], admins: &[u8]) -> SignedEnvelope {
    let mut r = TestRosterBuilder::new(profile::network(), SERVICE).version(version);
    for &p in listed {
        let role = if admins.contains(&p) {
            Role::Admin
        } else {
            Role::Member
        };
        r = r.member(p, role, true).device(p, p, true);
    }
    r.audience(channel(), AudienceKind::Channel, members).sign()
}

#[derive(Clone, Copy, Debug)]
enum Stop {
    /// The first frame after Open. By then both ends have fixed their cut.
    Reply,
    Records(Set),
}

impl Stop {
    fn matches(self, frame: &Message) -> bool {
        match (self, frame) {
            (Stop::Reply, frame) => !matches!(frame, Message::Open(_)),
            (Stop::Records(set), Message::Records(batch)) => {
                (batch.records()[0].domain == DOMAIN_ENTRY) == (set == Set::Entries)
            }
            _ => false,
        }
    }
}

// Backpressure on the dialling end only. The driver's own frame waits
// unchanged until the test makes the stream writable.
#[derive(Clone)]
struct Gate {
    at: Stop,
    open: Arc<Mutex<CancellationToken>>,
}

impl Gate {
    fn new(at: Stop) -> Self {
        let open = CancellationToken::new();
        open.cancel();
        Self {
            at,
            open: Arc::new(Mutex::new(open)),
        }
    }

    fn close(&self) {
        *self.open.lock().unwrap() = CancellationToken::new();
    }

    fn release(&self) {
        self.open.lock().unwrap().cancel();
    }
}

type Routes = BTreeMap<DeviceId, Arc<link::Route>>;
struct Dial(Routes, Gate);
struct End(Arc<dyn Socket>, Gate);
struct Output {
    send: Box<dyn SendHalf>,
    at: Stop,
    open: CancellationToken,
    wait: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl Transport for Dial {
    fn dial(&self, h: Handle, addrs: Vec<iroh::TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        Box::pin(async move {
            let Some(route) = self.0.get(&h.peer) else {
                return std::future::pending().await;
            };
            let end: Arc<dyn Socket> = Arc::new(End(route.dial(h, addrs).await?, self.1.clone()));
            Ok(end)
        })
    }
}

impl Socket for End {
    fn remote(&self) -> DeviceId {
        self.0.remote()
    }
    fn network_stream(&self, outgoing: bool) -> IoFuture<'_, Streams> {
        self.0.network_stream(outgoing)
    }
    fn audience_stream(&self, outgoing: bool) -> IoFuture<'_, AudienceStream> {
        Box::pin(async move {
            let AudienceStream { send, recv } = self.0.audience_stream(outgoing).await?;
            let open = self.1.open.lock().unwrap().clone();
            let send = Box::new(Output {
                send,
                at: self.1.at,
                wait: Box::pin(open.clone().cancelled_owned()),
                open,
            });
            Ok(AudienceStream { send, recv })
        })
    }
    fn close(&self) {
        self.0.close();
    }
}

impl SendHalf for Output {
    fn poll_write(
        &mut self,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<Result<usize, Option<Reason>>> {
        if !self.open.is_cancelled() && self.at.matches(&Message::decode(bytes).unwrap()) {
            std::task::ready!(self.wait.as_mut().poll(cx));
        }
        self.send.poll_write(cx, bytes)
    }
    fn reset(&mut self, reason: Reason) {
        self.send.reset(reason);
    }
}

// Keyed by the local device and its own name for the session.
#[derive(Default)]
struct Log {
    ids: BTreeMap<(DeviceId, Session), BTreeSet<EntryHash>>,
    // Ids each device wrote, until a check has found their bytes there.
    offers: Vec<(DeviceId, EntryHash)>,
    blocked: BTreeMap<(DeviceId, Session), Message>,
}

struct Post {
    signer: DeviceId,
    event: EventId,
    text: String,
    hash: EntryHash,
}

struct World {
    dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    gap: i64,
    // Every observation of any device wakes the test. It then reads the
    // node under the same lock, so it sees the whole turn.
    log: watch::Sender<Log>,
    posts: Vec<Post>,
}

impl World {
    fn new(gap: i64) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            clock: Arc::new(ManualClock::new(3_600_000)),
            gap,
            log: watch::Sender::default(),
            posts: Vec::new(),
        }
    }

    async fn open(&self, seed: u8, peers: Vec<u8>, at: Stop, limits: Limits) -> Device {
        let path = self.dir.path().join(format!("{seed}.sqlite"));
        let core = CoreConfig::persistent(path, lalia_node::builtin_features());
        let routes: Routes = peers
            .into_iter()
            .map(|p| (id(p), link::Route::new(seed, p)))
            .collect();
        let gate = Gate::new(at);
        let dial = Arc::new(Dial(routes.clone(), gate.clone()));
        let mut setup = harness::configured(seed, &core, Some(dial)).await;
        setup.clock = self.clock.clone();
        setup.limits = limits;
        if let Some(route) = routes.values().next() {
            setup.deadlines = route.clone();
        }
        let node = Node::manual(setup).await.unwrap();
        worker::watch(&node);
        let (log, local) = (self.log.clone(), id(seed));
        node.set_sync_observer(Some(Arc::new(move |fact| {
            log.send_modify(|log| {
                if let Observation::WalkInput(start, _, walk::Event::Frame(Message::Ids(keys))) =
                    fact
                {
                    let ids = log.ids.entry((local, start.binding.id)).or_default();
                    ids.extend(keys.iter().map(|k| k.id()));
                } else if let Observation::Write(start, bytes, 0, result) = fact {
                    let frame = Message::decode(bytes).unwrap();
                    if result.is_pending() {
                        log.blocked.insert((local, start.binding.id), frame);
                    } else if let Message::Ids(keys) = frame {
                        log.offers.extend(keys.iter().map(|k| (local, k.id())));
                    }
                }
            });
        })));
        Device {
            id: local,
            node,
            routes,
            gate,
        }
    }

    async fn until<T>(&self, mut check: impl FnMut() -> Option<T>) -> T {
        let mut changes = self.log.subscribe();
        loop {
            changes.borrow_and_update();
            if let Some(found) = check() {
                return found;
            }
            changes.changed().await.unwrap();
        }
    }

    async fn post(&mut self, d: &Device) -> EntryHash {
        let n = self.posts.len() + 1;
        let event = seed_event(u64::try_from(n).unwrap());
        let text = format!("post {n:03}");
        let now = self.clock.now_ms() + self.gap;
        self.clock.set_ms(now);
        let request = CommandRequest {
            chat: channel(),
            action_id: hex::encode(event.as_bytes()),
            explicit_event_id: Some(event),
            base_nr: None,
            base_fingerprint: None,
            command: chat_command::native(text.clone(), None),
        };
        let signer = d.id;
        let answer = d.node.command::<ChatFeature>(request).await.unwrap();
        assert!(
            matches!(answer, CommandOutcome::Done { device, event_id, replayed: false, .. }
                if (device, event_id) == (signer, event)),
            "{answer:?}"
        );
        // A new entry comes after its wraps.
        let last = d.node.inclusion_page(channel(), 0, 1).unwrap().0;
        let (.., rows) = d.node.inclusion_page(channel(), last - 1, 1).unwrap();
        assert_eq!(rows[0].set, Set::Entries);
        let hash = rows[0].key.id();
        let saved = d.record(hash).unwrap();
        assert_eq!((saved.event, saved.origin), (Some(event), None));
        self.posts.push(Post {
            signer,
            event,
            text,
            hash,
        });
        hash
    }

    /// The session both ends have open, once no Want is on its way that
    /// could still replace it. Each start names the other device.
    fn common(&self, a: &Device, b: &Device) -> Option<[Start; 2]> {
        let (x, y) = (a.pair(b)?, b.pair(a)?);
        let quiet = match (&x.2, &y.2) {
            (
                Demand::High {
                    generation,
                    pending,
                    sent,
                },
                Demand::Low { attempted, .. },
            )
            | (
                Demand::Low { attempted, .. },
                Demand::High {
                    generation,
                    pending,
                    sent,
                },
            ) => !pending && (sent.is_empty() || attempted == generation),
            _ => false,
        };
        let named = Session {
            peer: a.id,
            ..x.0.binding.id
        };
        (quiet && x.0.head == y.0.head && y.0.binding.id == named).then_some([x.0, y.0])
    }

    /// A device offers only ids whose bytes it holds.
    fn honest(&self, devices: &[&Device]) {
        let mut offers = Vec::new();
        self.log.send_if_modified(|log| {
            offers = std::mem::take(&mut log.offers);
            false
        });
        for (from, h) in offers {
            if let Some(d) = devices.iter().find(|d| d.id == from) {
                assert!(d.record(h).is_some(), "offered without its bytes");
            }
        }
    }

    /// A complete walk leaves the peer with every record up to the cut. A
    /// clean stream has sent every later one, except those its own session
    /// delivered. Those never go back.
    fn pushed(&self, a: &Device, b: &Device, edge: &Edge) {
        for (d, other) in [(a, b), (b, a)] {
            let rows = d.rows();
            let Some((start, _, _)) = d.pair(other) else {
                continue;
            };
            if d.synced(other) {
                for r in rows.iter().filter(|r| r.sequence <= start.cut) {
                    let there = other.record(r.key.id());
                    assert!(there.is_some(), "a complete walk left out an old record");
                }
            }
            let live = d.node.live_streams();
            let clean = live.get(&(other.id, channel())) == Some(&(start.binding, false));
            let sending = Session {
                peer: d.id,
                ..start.binding.id
            };
            let sent: Vec<_> = {
                let edge = edge.lock().unwrap();
                rows.iter()
                    .map(|r| edge.sent(sending, r.key.id()))
                    .collect()
            };
            for (r, sent) in rows.into_iter().zip(sent) {
                if r.origin == Some(start.binding.id) {
                    assert!(!sent, "returned to its origin session");
                } else if clean && r.sequence > start.cut {
                    assert!(sent, "clean stream left a record unsent");
                }
            }
        }
    }

    /// Both ends have finished the walk and refused nothing.
    async fn walked(&self, a: &Device, b: &Device) -> [Start; 2] {
        self.until(|| {
            self.honest(&[a, b]);
            let ends = self.common(a, b)?;
            (a.synced(b) && b.synced(a)).then_some(ends)
        })
        .await
    }

    fn blocked(&self, d: &Device, start: Start) -> bool {
        let log = self.log.borrow();
        log.blocked.contains_key(&(d.id, start.binding.id))
    }

    /// The third device's session, walked to its end or held at the start.
    async fn third(&self, third: &Device, middle: &Device, held: bool) -> [Start; 2] {
        if held {
            self.stopped(third, middle).await.0
        } else {
            self.walked(third, middle).await
        }
    }

    async fn stopped(&self, a: &Device, b: &Device) -> ([Start; 2], Message) {
        self.until(|| {
            let ends = self.common(a, b)?;
            let frame = self
                .log
                .borrow()
                .blocked
                .get(&(a.id, ends[0].binding.id))?
                .clone();
            assert!(a.walking(b) && b.walking(a));
            Some((ends, frame))
        })
        .await
    }

    /// Run saved work in the given order until every device is idle and
    /// holds the same records. The test adds no other event.
    async fn settle(&self, devices: &[&Device], links: &[(&Device, &Device, &Edge)]) {
        let mut progress = Moves::new(devices.iter().map(|d| &d.node));
        loop {
            progress.seen();
            self.honest(devices);
            for &(a, b, edge) in links {
                self.pushed(a, b, edge);
            }
            let mut ran = false;
            for d in devices {
                ran |= d.step().await;
            }
            if ran {
                continue;
            }
            let keys = |d: &Device| d.rows().iter().map(|r| r.key).collect::<BTreeSet<_>>();
            let first = keys(devices[0]);
            let idle = devices.iter().all(|d| {
                keys(d) == first
                    && d.node.unconfirmed(channel()).unwrap() == 0
                    && d.node.jobs(0).unwrap().is_empty()
                    && d.node.live_streams().values().all(|&(_, dirty)| !dirty)
            });
            let synced = links
                .iter()
                .all(|&(a, b, _)| a.synced(b) && b.synced(a) && self.common(a, b).is_some());
            if idle && synced && !progress.moved() {
                return;
            }
            progress.changed().await;
        }
    }

    // The posts are the only expected content. Compare every other record
    // by its original bytes across the devices.
    fn check(&self, devices: &[&Device]) {
        let a = channel();
        let texts: Vec<_> = self.posts.iter().map(|p| p.text.clone()).collect();
        let raws = |d: &Device| {
            let rows = d.rows();
            rows.iter()
                .map(|r| (r.key, d.record(r.key.id()).unwrap().raw))
                .collect::<BTreeMap<_, _>>()
        };
        let first = raws(devices[0]);
        for d in devices {
            assert_eq!(raws(d), first);
            assert!(d.node.stalled_work().is_empty());
            assert!(d.node.waiting(a, None).unwrap().is_empty());
            for p in &self.posts {
                let row = d.record(p.hash).unwrap();
                assert_eq!(
                    (row.kind, row.signer, row.event, row.status),
                    (Kind::Entry, p.signer, Some(p.event), Status::Admitted)
                );
                assert!(row.damage.is_none() && !row.unavailable);
            }
            let ids = d
                .node
                .observe_snapshot()
                .unwrap()
                .accepted_ids(a, 1000)
                .unwrap();
            assert_eq!(ids.len(), self.posts.len());
            // Pages run from the newest back, each in reading order.
            let (mut shown, mut before) = (Vec::new(), None);
            loop {
                let page = d
                    .node
                    .window::<ChatFeature>(a, before.as_ref(), 50)
                    .unwrap();
                assert!(matches!(page.status, ChatStatus::Ready { .. }));
                shown.extend(page.rows.into_iter().rev().map(|row| {
                    let WindowRow::Item {
                        view:
                            ItemRowView {
                                text: Some(text),
                                status: ItemStatus::Shown,
                                ..
                            },
                        ..
                    } = row
                    else {
                        panic!("unexpected window row {row:?}")
                    };
                    text
                }));
                assert_eq!(page.has_more, page.older_cursor.is_some());
                before = page.older_cursor;
                if before.is_none() {
                    break;
                }
            }
            shown.reverse();
            assert_eq!(shown, texts);
        }
    }
}

struct Device {
    // Read without the node's lock, which its observer holds.
    id: DeviceId,
    node: Arc<Node>,
    routes: Routes,
    gate: Gate,
}

impl Device {
    fn connect(&self, to: &Self, edge: &Edge) -> CancellationToken {
        let streams = CancellationToken::new();
        streams.cancel();
        self.routes[&to.id].connect(&self.node, &to.node, edge.clone(), streams)
    }

    async fn apply(&self, head: &SignedEnvelope) {
        self.node.apply_roster(head.clone()).await.unwrap();
    }

    async fn apart(&self, other: &Self) {
        let mut progress = Moves::new([&self.node]);
        let peer = other.id;
        while self.node.inspect_sync(|keeper, _, _, _| {
            keeper
                .snapshot(peer, 0)
                .is_some_and(|s| !s.links.is_empty())
        }) {
            progress.changed().await;
        }
    }

    async fn step(&self) -> bool {
        self.node.step_due(None).await.unwrap()
    }

    async fn drain(&self) {
        while self.step().await {}
    }

    fn record(&self, h: EntryHash) -> Option<Record> {
        self.node.record(channel(), h).unwrap()
    }

    fn rows(&self) -> Vec<Inclusion> {
        let mut rows: Vec<Inclusion> = vec![];
        loop {
            let after = rows.last().map_or(0, |r| r.sequence);
            let (.., page) = self.node.inclusion_page(channel(), after, 1000).unwrap();
            if page.is_empty() {
                return rows;
            }
            rows.extend(page);
        }
    }

    fn job(&self, kind: JobKind, signer: Option<DeviceId>) -> bool {
        self.node.jobs(0).unwrap().iter().any(|j| {
            let p = &j.position;
            (p.kind, p.audience, p.signer) == (kind, Some(channel()), signer)
        })
    }

    /// Originals here signed by this device, in any set.
    fn signed(&self, by: DeviceId) -> Vec<Record> {
        self.rows()
            .iter()
            .filter(|r| r.signer == by)
            .map(|r| self.record(r.key.id()).unwrap())
            .collect()
    }

    fn pair(&self, other: &Self) -> Option<(Start, Stage, Demand)> {
        self.node.inspect_sync(|keeper, _, _, pairs| {
            let p = pairs.get(&(other.id, channel()))?;
            let PairState::Open(start, stage) = p.state() else {
                return None;
            };
            keeper
                .agreed(start.binding.handle)
                .then(|| (start, stage, p.demand().clone()))
        })
    }

    /// This end still has to be given a session by the other one.
    fn asks(&self, other: &Self) -> bool {
        self.node.inspect_sync(|_, _, _, pairs| {
            pairs
                .get(&(other.id, channel()))
                .is_some_and(|p| matches!(p.demand(), Demand::High { pending: true, .. }))
        })
    }

    fn walking(&self, other: &Self) -> bool {
        self.pair(other).is_some_and(|p| p.1 == Stage::Walking)
    }

    fn synced(&self, other: &Self) -> bool {
        self.node.inspect_sync(|keeper, trust, _, pairs| {
            pairs
                .get(&(other.id, channel()))
                .is_some_and(|p| p.in_sync(keeper, trust))
        })
    }
}

fn records(frame: &Message) -> BTreeSet<EntryHash> {
    let Message::Records(batch) = frame else {
        panic!("expected Records, stopped at {frame:?}")
    };
    batch.records().iter().map(entry_envelope_hash).collect()
}

#[derive(Debug)]
struct Join {
    // Writer, middle, and the person who joins between the batches.
    seeds: [u8; 3],
    first: Vec<usize>,
    second: Vec<usize>,
    at: Set,
    third_first: bool,
    steps: Vec<usize>,
    order: [usize; 3],
    gap: i64,
    // The writer and the middle are done with batch one when the person
    // joins. Otherwise that walk is still running.
    synced: bool,
    // The third device's walk stays open until the middle has it all.
    crossing: bool,
    // Posts by the writer while its walk is stopped.
    burst: usize,
}

async fn join(plan: &Join, t: &mut Trace) {
    let [w, m, c] = plan.seeds;
    let mut world = World::new(plan.gap);
    let open = |seed, peers, at| world.open(seed, peers, at, Limits::default());
    let nodes = [
        open(w, vec![m], Stop::Records(plan.at)).await,
        open(m, vec![], Stop::Reply).await,
        open(c, vec![m], Stop::Reply).await,
    ];
    let [writer, middle, third] = &nodes;
    let order = plan.order.map(|i| &nodes[i]);
    let head = roster(1, &[w, m], &[w, m], &[]);
    writer.apply(&head).await;
    middle.apply(&head).await;
    for &i in plan.first.iter().chain(&[0]) {
        world.post(&nodes[i]).await;
    }
    let (up, down) = (Edge::default(), Edge::default());
    let joined = world.posts.len();
    if !plan.synced {
        writer.gate.close();
    }
    let cut = writer.connect(middle, &up);
    let before = if plan.synced {
        let link = (writer, middle, &up);
        world.settle(&[writer, middle], &[link]).await;
        world.common(writer, middle).unwrap()
    } else {
        world.stopped(writer, middle).await.0
    };
    // The new head crosses that session. Both devices give it up and one
    // of them asks for the next without any other event.
    let head = roster(2, &[w, m, c], &[w, m, c], &[]);
    for d in order {
        d.apply(&head).await;
    }
    let current = |start: Start| start.head.version == 2;
    let after = world
        .until(|| {
            // Read the asking end first. Once its Want is spent, the other
            // end has a session under the new head and keeps it.
            let asks = writer.asks(middle);
            let open = middle.pair(writer).is_some_and(|p| current(p.0));
            assert!(asks || open, "no session follows the new head");
            let ends = world.common(writer, middle)?;
            let ready = if plan.synced {
                writer.synced(middle) && middle.synced(writer)
            } else {
                writer.walking(middle) && world.blocked(writer, ends[0])
            };
            (ready && ends.into_iter().all(current)).then_some(ends)
        })
        .await;
    assert_ne!(after[0].binding.id, before[0].binding.id);
    for p in &world.posts {
        assert!(third.record(p.hash).is_none());
        let there = p.signer == id(m) || plan.synced;
        assert_eq!(middle.record(p.hash).is_some(), there);
    }
    cut.cancel();
    writer.apart(middle).await;
    middle.apart(writer).await;

    for &i in plan.second.iter().chain(&[0]) {
        world.post(&nodes[i]).await;
    }
    for d in &nodes {
        d.drain().await;
    }
    writer.gate.close();
    if plan.crossing {
        third.gate.close();
    }
    let mut lower = None;
    if plan.third_first {
        third.connect(middle, &down);
        lower = Some(world.third(third, middle, plan.crossing).await);
    }
    writer.connect(middle, &up);
    let (upper, frame) = world.stopped(writer, middle).await;
    let learned = records(&frame);
    let offered = world.log.borrow().ids[&(middle.id, upper[1].binding.id)].clone();
    assert!(learned.is_subset(&offered));
    for _ in 0..plan.burst {
        world.post(writer).await;
    }
    let left = writer
        .rows()
        .iter()
        .filter(|r| r.sequence > upper[0].cut)
        .count();
    assert!(plan.burst == 0 || left > T);
    let missing = || {
        for &h in &learned {
            assert!(writer.record(h).is_some());
            assert!(middle.record(h).is_none() && third.record(h).is_none());
        }
        // Batch two never left the writer, nor batch one if it was cut off.
        let from = if plan.synced { joined } else { 0 };
        for p in world.posts[from..].iter().filter(|p| p.signer == id(w)) {
            assert!(middle.record(p.hash).is_none() && third.record(p.hash).is_none());
        }
        world.honest(&nodes.each_ref());
    };
    missing();
    for _ in &learned {
        t.observed("N", "converge", "missing", "middleLearnsId", "missing");
    }
    if !plan.third_first {
        third.connect(middle, &down);
        lower = Some(world.third(third, middle, plan.crossing).await);
    }
    let lower = lower.unwrap();
    missing();
    if !plan.crossing {
        for _ in &learned {
            t.observed("N", "converge", "missing", "thirdWalksFirst", "missing");
        }
    }
    for &i in &plan.steps {
        nodes[i].step().await;
    }
    missing();

    // Writable again. From here on only the devices' own work runs.
    writer.gate.release();
    if plan.crossing {
        assert_eq!(world.walked(writer, middle).await, upper);
        assert!(learned.iter().all(|&h| middle.record(h).is_some()));
        assert!(learned.iter().all(|&h| third.record(h).is_none()));
        assert_eq!(world.common(third, middle), Some(lower));
        assert!(third.walking(middle) && middle.walking(third));
        third.gate.release();
    }
    let links = [(writer, middle, &up), (third, middle, &down)];
    world.settle(&order, &links).await;
    world.check(&order);
    // One session on each Link carried everything.
    assert_eq!(world.common(writer, middle), Some(upper));
    assert_eq!(world.common(third, middle), Some(lower));
    for &h in &learned {
        assert_eq!(middle.record(h).unwrap().origin, Some(upper[1].binding.id));
        let origin = lower[0].binding.id;
        assert_eq!(third.record(h).unwrap().origin, Some(origin));
        // A crossing walk can carry the record itself.
        let pushed = down.lock().unwrap().pushed(origin, h);
        assert!(pushed || plan.crossing);
        if pushed {
            t.observed("N", "converge", "missing", "thirdPartyPush", "present");
        }
    }
    // The joiner reads posts from before and after it was added.
    for p in world.posts[..joined].iter().filter(|p| p.signer == id(w)) {
        assert!(third.record(p.hash).is_some());
        t.observed(
            "N",
            "converge",
            "missing",
            "memberAddedBetweenBatches",
            "present",
        );
    }
    let held = nodes.each_ref().map(|d| (d.rows(), d.node.live_streams()));
    for d in &nodes {
        d.node.barrier().await.unwrap();
        assert!(!d.step().await);
    }
    assert_eq!(
        nodes.each_ref().map(|d| (d.rows(), d.node.live_streams())),
        held
    );
    world.check(&order);
    for _ in &learned {
        t.observed("N", "converge", "present", "quiet", "present");
    }
    for d in &nodes {
        d.node.shutdown().await.unwrap();
    }
}

#[derive(Debug)]
struct Room {
    // A writer who leaves the channel, a relay, the device with the cap,
    // and a device which received the leaver's last post.
    seeds: [u8; 4],
    held: usize,
    bytes: bool,
    own: usize,
    relayed: usize,
    relay_first: bool,
    order: [usize; 3],
    gap: i64,
    // The leaver's last post reaches the relay only after its walk with the
    // small device. Then the refused push alone makes the session incomplete.
    live: bool,
    // The successor starts before the small device has rechecked its posts.
    early: bool,
}

async fn refused(plan: &Room, t: &mut Trace) {
    let [f, s, v, q] = plan.seeds;
    let mut world = World::new(plan.gap);
    let open = |seed, peers| world.open(seed, peers, Stop::Reply, Limits::default());
    let leaver = open(f, vec![s, q]).await;
    let relay = open(s, vec![v]).await;
    let source = open(q, vec![s]).await;
    // Only an admin can seal the posts of a former member.
    let admins = [s, q];
    let head = roster(1, &PEOPLE, &PEOPLE, &admins);
    for d in [&leaver, &relay, &source] {
        d.apply(&head).await;
    }
    for _ in 0..plan.held {
        world.post(&leaver).await;
    }
    let first = Edge::default();
    let cut = leaver.connect(&relay, &first);
    world
        .settle(&[&leaver, &relay], &[(&leaver, &relay, &first)])
        .await;
    cut.cancel();
    leaver.apart(&relay).await;
    relay.apart(&leaver).await;
    let late = world.post(&leaver).await;
    let last = Edge::default();
    leaver.connect(&source, &last);
    world
        .settle(&[&leaver, &source], &[(&leaver, &source, &last)])
        .await;
    leaver.node.shutdown().await.unwrap();

    // The relay and the source each admitted posts which now need a seal.
    // Hold back both seals. The relay first recounts, or it would itself
    // refuse the late post. The chat is shut until Share has run.
    let head = roster(2, &PEOPLE, &[s, v, q], &admins);
    for d in [&relay, &source] {
        d.apply(&head).await;
        while d.job(JobKind::Recount, Some(id(f))) || d.job(JobKind::Share, None) {
            assert!(d.node.step_due(Some(Class::Job)).await.unwrap());
        }
        assert!(d.job(JobKind::Seals, Some(id(f))));
    }

    let size = |r: &Record| {
        u64::try_from(signed_content_len(
            &SignedEnvelope::from_bytes(&r.raw).unwrap(),
        ))
        .unwrap()
    };
    let old = relay.signed(id(f));
    let total: u64 = old.iter().map(size).sum();
    let count = u64::try_from(old.len()).unwrap();
    let limits = if plan.bytes {
        // The seal gives back the room of the held posts only, and the late
        // post can be a little longer than the one that it replaces.
        let posts = old.iter().filter(|r| r.kind == Kind::Entry);
        let late = size(&source.record(late).unwrap());
        Limits {
            bytes: total + late.saturating_sub(posts.map(size).sum()),
            ..Limits::default()
        }
    } else {
        Limits {
            records: count,
            ..Limits::default()
        }
    };
    let small = world.open(v, vec![], Stop::Reply, limits).await;
    small.apply(&head).await;
    let edge = Edge::default();
    let cut = relay.connect(&small, &edge);
    world.walked(&relay, &small).await;
    let usage = || {
        let charged: Vec<_> = small
            .signed(id(f))
            .into_iter()
            .filter(|r| r.charge > 0)
            .collect();
        (
            u64::try_from(charged.len()).unwrap(),
            charged.iter().map(size).sum::<u64>(),
        )
    };
    assert_eq!(usage(), (count, total));
    cut.cancel();
    relay.apart(&small).await;
    small.apart(&relay).await;

    // The next session fixes its cut, then stops. Its walk leaves posts
    // included after the cut to the push that follows it.
    relay.gate.close();
    relay.connect(&small, &edge);
    let (ends, _) = world.stopped(&relay, &small).await;
    let [start, _] = ends;
    if plan.live {
        relay.gate.release();
        assert_eq!(world.walked(&relay, &small).await, ends);
    }
    for _ in 0..plan.relayed {
        world.post(&source).await;
    }
    let side = Edge::default();
    if plan.relay_first {
        source.connect(&relay, &side);
        world.walked(&source, &relay).await;
    }
    for _ in 0..plan.own {
        world.post(&relay).await;
    }
    if !plan.relay_first {
        source.connect(&relay, &side);
        world.walked(&source, &relay).await;
    }
    let fresh: Vec<_> = relay
        .rows()
        .into_iter()
        .filter(|r| r.sequence > start.cut && r.set == Set::Entries)
        .collect();
    assert_eq!(fresh.len(), plan.own + plan.relayed + 1);
    assert_eq!(relay.record(late).unwrap().status, Status::HeldSeal);
    if !plan.live {
        for row in &fresh {
            assert!(small.record(row.key.id()).is_none());
        }
    }

    relay.gate.release();
    let session = Session {
        peer: small.id,
        ..start.binding.id
    };
    let answers = |session: Session, h: EntryHash| -> Vec<_> {
        let edge = edge.lock().unwrap();
        edge.answers
            .iter()
            .filter(|a| a.session == session && a.written && a.read)
            .flat_map(|a| a.acks.iter().map(|ack| (a.push, ack)))
            .filter(|(_, ack)| ack.id == h)
            .map(|(push, ack)| (push, ack.outcome))
            .collect()
    };
    world
        .until(|| {
            fresh
                .iter()
                .all(|r| answers(session, r.key.id()).iter().any(|&(push, _)| push))
                .then_some(())
        })
        .await;
    for row in &fresh {
        let h = row.key.id();
        let expected = if h == late {
            Outcome::RefusedCap
        } else {
            Outcome::Stored
        };
        assert_eq!(answers(session, h), [(true, expected)]);
        if h == late {
            continue;
        }
        let sent = relay.record(h).unwrap();
        let got = small.record(h).unwrap();
        assert_eq!(
            (&got.raw, got.origin),
            (&sent.raw, Some(ends[1].binding.id))
        );
        assert_eq!(sent.delivered, row.signer == id(s));
        if !plan.live {
            t.observed("N", "cross", "savedInWalk", "pushStored", "confirmed");
        }
    }
    // Both ends stay connected in this session, but neither calls it complete.
    let incomplete = Stage::Push {
        scope: SyncScope::Full,
        complete: false,
    };
    assert_eq!(world.common(&relay, &small), Some(ends));
    for (d, other) in [(&relay, &small), (&small, &relay)] {
        assert_eq!(d.pair(other).unwrap().1, incomplete);
    }
    assert!(!relay.synced(&small) && !small.synced(&relay));
    assert!(small.record(late).is_none());
    assert_eq!(usage(), (count, total));
    let waiting = small.node.waiting(channel(), None).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!((waiting[0].signer, waiting[0].peer), (id(f), id(s)));
    assert_eq!(waiting[0].restart, None);
    if !plan.live {
        t.observed("N", "cross", "savedInWalk", "pushRefused", "incomplete");
    }

    // Newer room replaces the session at once, or when its walk ends. The
    // next session consumes the room known when it starts. Read the wait on
    // both sides of the session, which can only move on in between.
    let rooms = || {
        let marks = || {
            let waiting = small.node.waiting(channel(), None).unwrap();
            waiting.into_iter().filter_map(|w| w.restart)
        };
        let mut before = marks();
        let Some((start, stage, _)) = small.pair(&relay) else {
            return;
        };
        let mut now = marks();
        assert!(now.all(|n| n > start.observed), "room was not consumed");
        if stage != Stage::Walking {
            assert!(before.all(|n| n <= start.observed), "room was not used");
        }
    };
    if plan.early {
        relay.gate.close();
    }
    // The relay's seal covers only what it admitted itself. The late post
    // remains held, so it needs the room that the covered posts give back.
    while relay.job(JobKind::Seals, Some(id(f))) {
        assert!(relay.step().await);
    }
    world
        .until(|| {
            rooms();
            let sealed = |r: &Record| r.kind == Kind::Seal;
            small.signed(id(s)).iter().any(sealed).then_some(())
        })
        .await;
    rooms();
    assert!(small.record(late).is_none());
    assert_eq!(usage(), (count, total));
    // The seal itself announces room. The recheck announces it again, now
    // for real, and the session already running cannot have used that.
    let mark = || small.node.waiting(channel(), None).unwrap()[0].restart;
    let early = if plan.early {
        let (starts, _) = world.stopped(&relay, &small).await;
        assert_eq!(mark(), None);
        Some(starts[1])
    } else {
        None
    };
    while small.job(JobKind::Recheck, Some(id(f))) {
        assert!(small.step().await);
    }
    if let Some(start) = early {
        assert!(mark().unwrap() > start.observed);
        relay.gate.release();
    }
    let post = relay.record(late).unwrap();
    let origin = world
        .until(|| {
            rooms();
            small.record(late).map(|r| r.origin.unwrap())
        })
        .await;
    let row = small.record(late).unwrap();
    assert_eq!((row.status, &row.raw), (Status::HeldSeal, &post.raw));
    let (records, bytes) = usage();
    assert_eq!(u64::try_from(row.charge).unwrap(), size(&post));
    assert!(records <= limits.records && bytes <= limits.bytes);
    let refusal = ends[1].binding.id;
    assert!(origin.counter > refusal.counter);
    assert_eq!(
        origin,
        Session {
            counter: origin.counter,
            ..refusal
        }
    );
    if let Some(start) = early {
        assert_eq!(origin, start.binding.id);
    }
    if !plan.live {
        t.observed("N", "cross", "pushRefused", "sufficientRoom", "successor");
    }
    let successor = Session {
        counter: origin.counter,
        ..session
    };
    let stored = [(false, Outcome::Stored)];
    world
        .until(|| {
            rooms();
            (!answers(successor, late).is_empty()).then_some(())
        })
        .await;
    assert_eq!(answers(successor, late), stored);
    t.observed("N", "cross", "successor", "stored", "confirmed");

    // The source still has to seal the late post for the others.
    let nodes = [&relay, &small, &source];
    let order = plan.order.map(|i| nodes[i]);
    world
        .settle(&order, &[(&relay, &small, &edge), (&source, &relay, &side)])
        .await;
    world.check(&order);
    for d in order {
        d.node.shutdown().await.unwrap();
    }
}

#[derive(Debug)]
struct Late {
    // A writer who leaves the channel, the device that counts again, the one
    // that holds the writer's last records, and a person who joined last.
    seeds: [u8; 4],
    // Too many for one page of the count.
    held: usize,
    late: usize,
    // The count ends while the walk still waits to send the posts.
    walking: bool,
    order: [usize; 2],
    gap: i64,
}

/// While a device counts the charges of a former member again, it refuses
/// their new records. The end of the count alone has to bring them.
async fn recounted(plan: &Late, t: &mut Trace) {
    let [f, s, q, v] = plan.seeds;
    let mut world = World::new(plan.gap);
    let open = |seed, peers, at| world.open(seed, peers, at, Limits::default());
    let leaver = open(f, vec![s, q], Stop::Reply).await;
    let counter = open(s, vec![], Stop::Reply).await;
    let source = open(q, vec![s], Stop::Records(Set::Entries)).await;
    // Without an admin nobody seals the posts, so no seal can bring them.
    let head = |n, members: &[u8]| roster(n, &PEOPLE, members, &[]);
    let first = head(1, &[f, s, q]);
    leaver.apply(&first).await;
    counter.apply(&first).await;
    for _ in 0..plan.held {
        world.post(&leaver).await;
    }
    let edge = Edge::default();
    let cut = leaver.connect(&counter, &edge);
    world
        .settle(&[&leaver, &counter], &[(&leaver, &counter, &edge)])
        .await;
    cut.cancel();
    leaver.apart(&counter).await;
    counter.apart(&leaver).await;
    // The new person needs a wrap, and only the source gets it.
    let second = head(2, &PEOPLE);
    leaver.apply(&second).await;
    source.apply(&second).await;
    for _ in 0..plan.late {
        world.post(&leaver).await;
    }
    let edge = Edge::default();
    leaver.connect(&source, &edge);
    world
        .settle(&[&leaver, &source], &[(&leaver, &source, &edge)])
        .await;
    leaver.node.shutdown().await.unwrap();

    let last = head(3, &[s, q, v]);
    counter.apply(&last).await;
    source.apply(&last).await;
    let mut missing = source.signed(id(f));
    missing.retain(|r| counter.record(entry_hash(r)).is_none());
    let (wraps, posts): (Vec<_>, Vec<_>) = missing.iter().partition(|r| r.kind == Kind::Wrap);
    assert!(!wraps.is_empty());
    assert_eq!(posts.len(), plan.late);
    // Without the wraps of the leaver the chat stays shut until Share has
    // run (sync-3c §11). A count of two pages is still going on by then.
    while source.node.step_due(Some(Class::Job)).await.unwrap() {}
    while counter.job(JobKind::Share, None) {
        assert!(counter.node.step_due(Some(Class::Job)).await.unwrap());
    }
    assert!(counter.job(JobKind::Recount, Some(id(f))));

    if plan.walking {
        source.gate.close();
    }
    let edge = Edge::default();
    source.connect(&counter, &edge);
    let waiting = || counter.node.waiting(channel(), None).unwrap();
    let all_refused = || {
        for r in &missing {
            let got = counter.record(entry_hash(r));
            assert!(got.is_none(), "saved during the count");
        }
    };
    let ends = if plan.walking {
        let (ends, _) = world.stopped(&source, &counter).await;
        world
            .until(|| {
                all_refused();
                (!waiting().is_empty()).then_some(())
            })
            .await;
        ends
    } else {
        let refused = |d: &Device, other: &Device| {
            let push = Stage::Push {
                scope: SyncScope::Full,
                complete: false,
            };
            d.pair(other).is_some_and(|p| p.1 == push)
        };
        world
            .until(|| {
                all_refused();
                let ends = world.common(&source, &counter)?;
                (refused(&source, &counter) && refused(&counter, &source)).then_some(ends)
            })
            .await
    };
    // From here on nobody writes, connects or runs work at the source.
    while counter.job(JobKind::Recount, Some(id(f))) {
        let marks = waiting();
        assert_eq!(marks.len(), 1);
        assert_eq!((marks[0].signer, marks[0].peer), (id(f), id(q)));
        assert_eq!(marks[0].restart, None);
        all_refused();
        assert!(counter.node.step_due(Some(Class::Job)).await.unwrap());
    }
    let left = counter.pair(&source).is_none_or(|p| p.0 != ends[1]);
    if plan.walking {
        assert!(!left, "the walk goes on");
        assert!(waiting()[0].restart.is_some(), "the count asks nobody");
        source.gate.release();
    } else {
        assert!(left, "the count asks nobody");
    }
    world
        .until(|| {
            let here = |r: &Record| counter.record(entry_hash(r)).is_some();
            missing.iter().all(here).then_some(())
        })
        .await;
    for r in &missing {
        let got = counter.record(entry_hash(r)).unwrap();
        assert_eq!(got.raw, r.raw);
        assert!(got.charge > 0 && got.damage.is_none());
        let origin = got.origin.unwrap();
        assert_eq!(origin.peer, id(q));
        // A walk that goes on can still bring the posts itself.
        if r.kind == Kind::Wrap || !plan.walking {
            assert!(origin.counter > ends[1].binding.id.counter);
        }
    }
    let now = world.until(|| world.common(&source, &counter)).await;
    assert_eq!(now[1].binding.handle, ends[1].binding.handle);
    let nodes = [&counter, &source];
    let order = plan.order.map(|i| nodes[i]);
    world.settle(&order, &[(&source, &counter, &edge)]).await;
    assert!(waiting().is_empty());
    let state = if plan.walking {
        "walking"
    } else {
        "incomplete"
    };
    t.observed("N", "recount", state, "counted", "saved");
    for d in nodes {
        d.node.shutdown().await.unwrap();
    }
}

fn entry_hash(r: &Record) -> EntryHash {
    entry_envelope_hash(&SignedEnvelope::from_bytes(&r.raw).unwrap())
}

const COUNTS: [evidence::Observation; 2] = [
    ["N", "recount", "walking", "counted", "saved"],
    ["N", "recount", "incomplete", "counted", "saved"],
];

#[derive(Debug)]
struct Burst {
    // The writer, and its peer. Only the first one dials.
    seeds: [u8; 2],
    dials: bool,
    first: Vec<usize>,
    count: usize,
    order: [usize; 2],
    gap: i64,
}

async fn burst(plan: &Burst, t: &mut Trace) {
    let mut world = World::new(plan.gap);
    let [w, p] = plan.seeds;
    let peers = |seed, dials| if dials { vec![seed] } else { vec![] };
    let nodes = [
        world
            .open(w, peers(p, plan.dials), Stop::Reply, Limits::default())
            .await,
        world
            .open(p, peers(w, !plan.dials), Stop::Reply, Limits::default())
            .await,
    ];
    let [writer, peer] = &nodes;
    for d in &nodes {
        d.apply(&roster(1, &[w, p], &[w, p], &[])).await;
    }
    for &i in &plan.first {
        world.post(&nodes[i]).await;
    }
    let (from, to) = if plan.dials {
        (writer, peer)
    } else {
        (peer, writer)
    };
    from.gate.close();
    let edge = Edge::default();
    from.connect(to, &edge);
    // Both cuts are fixed and no key was compared yet.
    let (starts, _) = world.stopped(from, to).await;
    let mut new = Vec::new();
    for _ in 0..plan.count {
        new.push(world.post(writer).await);
    }
    from.gate.release();
    let order = plan.order.map(|i| &nodes[i]);
    world.settle(&order, &[(from, to, &edge)]).await;
    world.check(&order);
    assert_eq!(world.common(from, to), Some(starts));
    let start = starts[usize::from(!plan.dials)];
    let session = Session {
        peer: writer.id,
        ..start.binding.id
    };
    for h in new {
        assert!(edge.lock().unwrap().pushed(session, h), "sent in the walk");
    }
    let cut = start.cut;
    let old = |r: &&Inclusion| r.set == Set::Entries && r.sequence <= cut && r.origin.is_none();
    if writer.id < peer.id && writer.rows().iter().filter(old).count() > 0 {
        let event = match plan.count {
            1 => "newKey",
            n if n <= 2 * T => "newPage",
            _ => "newPages",
        };
        t.observed("N", "burst", "walking", event, "pushed");
    }
    for d in &nodes {
        d.node.shutdown().await.unwrap();
    }
}

const BURSTS: [evidence::Observation; 2] = [
    ["N", "burst", "walking", "newPage", "pushed"],
    ["N", "burst", "walking", "newPages", "pushed"],
];

fn permutation<const N: usize>(tc: &hegel::TestCase, mut from: [usize; N]) -> [usize; N] {
    for i in 1..N {
        from.swap(i, tc.draw(gs::integers::<usize>().max_value(i)));
    }
    from
}

// Small steps share an hour, large ones give each post its own.
fn gap(tc: &hegel::TestCase) -> i64 {
    [1, 60_000, 3_600_000][tc.draw(gs::integers::<usize>().max_value(2))]
}

#[test]
fn person_joins_between_batches() {
    evidence::histories("peer-join", 100, |tc, t| {
        let mut seeds = permutation(&tc, [1, 2, 3]).map(|n| u8::try_from(n).unwrap());
        // Only the lower end of a walk receives Ids before the records.
        if id(seeds[0]) < id(seeds[1]) {
            seeds.swap(0, 1);
        }
        let list = |max: usize, last: usize| -> Vec<usize> {
            (0..tc.draw(gs::integers::<usize>().max_value(max)))
                .map(|_| tc.draw(gs::integers::<usize>().max_value(last)))
                .collect()
        };
        let plan = Join {
            seeds,
            first: list(4, 1),
            second: list(4, 2),
            at: [Set::Keys, Set::Entries][usize::from(tc.draw(gs::booleans()))],
            third_first: tc.draw(gs::booleans()),
            steps: list(6, 2),
            order: permutation(&tc, [0, 1, 2]),
            gap: gap(&tc),
            synced: tc.draw(gs::booleans()),
            crossing: tc.draw(gs::booleans()),
            // A push page has T rows. One case in eight leaves more behind.
            burst: match tc.draw(gs::integers::<usize>().max_value(7)) {
                7 => T + tc.draw(gs::integers::<usize>().min_value(1).max_value(8)),
                _ => 0,
            },
        };
        eprintln!("peer-join {plan:?}");
        worker::run(join(&plan, t));
    });
}

#[test]
fn refused_post_waits_for_room() {
    evidence::histories("peer-room", 100, |tc, t| {
        let count = |min, max| tc.draw(gs::integers::<usize>().min_value(min).max_value(max));
        let plan = Room {
            seeds: permutation(&tc, [1, 2, 3, 4]).map(|n| u8::try_from(n).unwrap()),
            held: count(1, 6),
            bytes: tc.draw(gs::booleans()),
            own: count(1, 3),
            relayed: count(0, 3),
            relay_first: tc.draw(gs::booleans()),
            order: permutation(&tc, [0, 1, 2]),
            gap: gap(&tc),
            live: tc.draw(gs::booleans()),
            early: tc.draw(gs::booleans()),
        };
        eprintln!("peer-room {plan:?}");
        worker::run(refused(&plan, t));
    });
}

#[test]
fn refused_records_return_after_a_recount() {
    evidence::owning("peer-recount", 8, &COUNTS, |tc, t| {
        let count = |max| tc.draw(gs::integers::<usize>().min_value(1).max_value(max));
        let plan = Late {
            seeds: permutation(&tc, [1, 2, 3, 4]).map(|n| u8::try_from(n).unwrap()),
            held: 1000 + count(4),
            late: count(3),
            walking: tc.draw(gs::booleans()),
            order: permutation(&tc, [0, 1]),
            gap: gap(&tc),
        };
        eprintln!("peer-recount {plan:?}");
        worker::run(recounted(&plan, t));
    });
}

/// The lower device pages through its keys. A page can hold nothing that the
/// walk may send, and yet older posts follow below it. The third page needs
/// a wake of its own.
#[test]
fn posts_during_a_walk() {
    evidence::owning("peer-burst", 16, &BURSTS, |tc, t| {
        let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
        let plan = Burst {
            seeds: permutation(&tc, [1, 2]).map(|n| u8::try_from(n).unwrap()),
            dials: tc.draw(gs::booleans()),
            first: (0..below(4)).map(|_| below(2)).chain([1, 0]).collect(),
            count: [1, T + 1, 2 * T + 1][below(3)],
            order: permutation(&tc, [0, 1]),
            gap: gap(&tc),
        };
        eprintln!("peer-burst {plan:?}");
        worker::run(burst(&plan, t));
    });
}
