//! Two members have no direct route. First the blind hub must learn an
//! unknown DM, then the other member must recover it from that hub alone.
use super::*;
use lalia_node::ItemRowView;
use lalia_node::sync::{Class, Observation as O};
use lalia_proto::sync::discovery::{AnswerFrame, Recovery, Reply};
use lalia_proto::sync::pair::{Binding, Event as PairEvent, Stage};
use lalia_proto::sync::{Head as Current, ListPage, Network, Outcome};
use lalia_proto::trust::Source;
use std::task::Poll;

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Select(Network),
    Witness(AudienceId, u64, EntryHash),
    Write(Network),
    Started(AudienceId, u64),
    Read(Network),
    Requested(AudienceId, u64),
    Sent(Network),
    Staged,
    Introduce(Box<Event>),
    Trigger(AudienceId, EntryHash),
}

#[derive(Default)]
struct Link {
    sent: Vec<ListPage>,
    received: Vec<ListPage>,
    steps: Vec<Step>,
}

impl Link {
    fn offered(page: &ListPage, a: AudienceId, g: u64) {
        assert_eq!(page.generation, g);
        assert!(page.audiences.contains(&a));
    }

    fn write(&mut self, frame: &Network, bytes: &[u8], result: &Poll<std::io::Result<usize>>) {
        assert_eq!(Network::decode(bytes).unwrap(), *frame);
        if result.is_pending() {
            // A blocked poll owns nothing. The next turn selects anew.
            if !matches!(frame, Network::List(_)) {
                assert!(matches!(
                    self.steps.pop(),
                    Some(Step::Select(_) | Step::Witness(..))
                ));
            }
            return;
        }
        // All network traffic here fits in the duplex buffer.
        assert!(matches!(result, Poll::Ready(Ok(n)) if *n == bytes.len()));
        if let Network::List(page) = frame {
            self.sent.push(page.clone());
        } else {
            self.steps.push(Step::Write(frame.clone()));
        }
    }
}

#[derive(Default)]
struct Log {
    links: BTreeMap<Handle, Link>,
    recovery: Vec<Recovery>,
}

impl Log {
    fn start(p: &Peer) -> Arc<Mutex<Self>> {
        let log = Arc::new(Mutex::new(Self::default()));
        let capture = log.clone();
        let asks = p.wiring.asks.clone();
        p.node.set_sync_observer(Some(Arc::new(move |o| {
            asks.record(&o);
            capture.try_lock().unwrap().record(o)
        })));
        log
    }

    fn link(&mut self, h: Handle) -> &mut Link {
        self.links.entry(h).or_default()
    }

    fn record(&mut self, o: O<'_>) {
        use Step::*;
        let (h, step) = match o {
            O::Request(h, Some(frame)) => {
                let Network::Request(a, g) = frame else {
                    panic!("wrong request")
                };
                Link::offered(self.link(h).received.last().unwrap(), *a, *g);
                (h, Select(frame.clone()))
            }
            O::StartedRequest(h, a, g, result) => {
                result.unwrap();
                (h, Started(a, g))
            }
            O::Input(h, Network::List(page)) => {
                self.link(h).received.push(page.clone());
                return;
            }
            O::ReceivePage(h, lists, result) => {
                result.unwrap();
                let page = self.link(h).received.last().unwrap();
                assert_eq!(lists.incoming(h.peer), Some((page.generation, h)));
                let ids = page.audiences.iter().copied().collect();
                assert_eq!(lists.offers(h.peer), Some((&ids, true, false)));
                return;
            }
            O::Input(h, frame @ Network::Request(a, g)) => {
                Link::offered(self.link(h).sent.last().unwrap(), *a, *g);
                (h, Read(frame.clone()))
            }
            O::Requested(h, a, g, result) => {
                result.unwrap();
                (h, Requested(a, g))
            }
            O::Answer(h, Some(AnswerFrame::Body(a, g, body))) => {
                (h, Select(Network::Body(*a, *g, body.to_bytes().unwrap())))
            }
            O::Answer(h, Some(AnswerFrame::Witness(a, g, hash))) => (h, Witness(*a, *g, *hash)),
            O::NetworkWrite(
                h,
                frame @ (Network::List(_)
                | Network::Request(..)
                | Network::Body(..)
                | Network::Witness(..)),
                bytes,
                result,
            ) => {
                self.link(h).write(frame, bytes, result);
                return;
            }
            O::SentAnswer(h, frame) => (h, Sent(frame.clone())),
            O::Input(h, frame @ (Network::Body(..) | Network::Witness(..))) => {
                (h, Read(frame.clone()))
            }
            O::Reply(h, Ok(Reply::Staged)) => (h, Staged),
            O::Reply(h, Ok(Reply::Introduce(event))) => (h, Introduce(event.clone())),
            O::Reply(h, other) => panic!("unexpected reply on {h:?}: {other:?}"),
            O::Rejected(h, g, a, why) => panic!("rejected {h:?} {g} {a:?}: {why:?}"),
            O::PairInput((peer, a), _, facts, PairEvent::Trigger) => {
                // First authority handoff to Pair under the committing lock.
                for (h, link) in &mut self.links {
                    if h.peer != peer {
                        continue;
                    }
                    assert!(
                        !matches!(link.steps.as_slice(), [.., Read(Network::Body(dm, ..)), Staged] if *dm == a),
                        "body alone triggered a pair"
                    );
                    if let Some(Introduce(event)) = link.steps.last()
                        && let Event::Introduce { audience, body, .. } = event.as_ref()
                        && *audience == a
                    {
                        assert!(facts.keeper.agreed(*h));
                        assert_eq!(facts.trust.body(a), Some(body));
                        assert_eq!(facts.trust.session(peer, a), SyncScope::Full);
                        link.steps.push(Trigger(a, facts.trust.witness(a).unwrap()));
                    }
                }
                return;
            }
            O::Recovery(r) => {
                self.recovery.push(r);
                return;
            }
            _ => return,
        };
        self.link(h).steps.push(step);
    }
}

// The signer's identity stays fixed as the source changes on the second
// hop. The generation and both local handles come from the agreed contact.
fn exchange(h: &History, expected: &mut [Log], from: usize, to: usize, r: Room, signer: u8) {
    use Step::*;
    let (offerer, learner) = (&h.peers[from], &h.peers[to]);
    let source = id(offerer.seed);
    let out = offerer.handle(id(learner.seed)).unwrap();
    let incoming = learner.handle(source).unwrap();
    let (g, writer) = offerer
        .node
        .inspect_sync(|_, _, lists, _| lists.outgoing(out.peer).unwrap());
    assert_eq!(writer, out);
    learner.node.inspect_sync(|_, _, lists, _| {
        assert_eq!(lists.incoming(source), Some((g, incoming)));
        assert_eq!(lists.pending_request(source), None);
        assert_eq!(lists.suppressed(source, r.a()), None);
    });
    let a = r.a();
    let attestation = trust::sign_attestation(&seed_sk(signer), a).unwrap();
    let hash = entry_envelope_hash(&attestation);
    for p in [offerer, learner] {
        let saved = p.node.record(a, hash).unwrap().unwrap();
        h.original(r, hash, &saved);
        assert_eq!(
            (saved.origin, saved.status, saved.damage),
            (None, Status::Control, None)
        );
        assert_eq!(p.node.trust().unwrap().body(a), Some(&r.body()));
    }
    let request = Network::Request(a, g);
    let body = Network::Body(a, g, r.body().to_bytes().unwrap());
    let witness = Network::Witness(a, g, attestation.as_bytes().to_vec());
    expected[from].link(out).steps.extend([
        Read(request.clone()),
        Requested(a, g),
        Select(body.clone()),
        Write(body.clone()),
        Sent(body.clone()),
        Witness(a, g, hash),
        Write(witness.clone()),
        Sent(witness.clone()),
    ]);
    expected[to].link(incoming).steps.extend([
        Select(request.clone()),
        Write(request),
        Started(a, g),
        Read(body),
        Staged,
        Read(witness),
        Introduce(Box::new(Event::Introduce {
            audience: a,
            body: r.body(),
            attestation,
            source: Source::Peer(source),
        })),
        Trigger(a, hash),
    ]);
}

fn check_logs(h: &History, logs: Vec<Arc<Mutex<Log>>>, expected: Vec<Log>, t: &mut Trace) {
    for p in &h.peers {
        p.node.set_sync_observer(None);
    }
    let actual: Vec<_> = logs
        .into_iter()
        .map(|log| std::mem::take(&mut *log.lock().unwrap()))
        .collect();
    for (i, want) in expected.into_iter().enumerate() {
        let p = &h.peers[i];
        let log = &actual[i];
        assert_eq!(log.recovery, want.recovery);
        for result in &log.recovery {
            t.wiring(
                "Lists",
                "Result",
                match result {
                    Recovery::NoHolder => "recovery.NoHolder",
                    Recovery::Incomplete => "recovery.Incomplete",
                    Recovery::Complete => "recovery.Complete",
                },
            );
        }
        assert_eq!(log.links.len(), want.links.len());
        for (handle, link) in want.links {
            let got = &log.links[&handle];
            assert_eq!(got.steps, link.steps, "local={} {handle:?}", p.seed);
            let j = h
                .peers
                .iter()
                .position(|q| id(q.seed) == handle.peer)
                .unwrap();
            let remote = h.peers[j].handle(id(p.seed)).unwrap();
            assert_eq!(got.sent, actual[j].links[&remote].received);
            let mut previous = 0;
            for page in &got.sent {
                assert_eq!(
                    page.head,
                    Current {
                        version: h.head.version,
                        hash: p.model.hash.unwrap()
                    }
                );
                assert!(
                    page.generation > previous
                        && page.previous.is_none()
                        && page.last
                        && !page.partial
                );
                previous = page.generation;
            }
        }
    }
    // Both ends of every exchange matched, including the committed
    // witness, its trigger and the actual bytes read on the other end.
    for link in actual.iter().flat_map(|log| log.links.values()) {
        for step in &link.steps {
            match step {
                Step::Started(..) => {
                    t.wiring("Lists", "Result", "request.Some");
                    t.wiring("Lists", "Input", "started_request");
                }
                Step::Requested(..) => t.wiring("Lists", "Input", "requested"),
                Step::Sent(frame) => {
                    t.wiring("Lists", "Input", "sent_answer");
                    t.wiring(
                        "Lists",
                        "Result",
                        if matches!(frame, Network::Body(..)) {
                            "answer.Body"
                        } else {
                            "answer.Witness"
                        },
                    );
                }
                Step::Staged => {
                    t.wiring("Lists", "Input", "reply");
                    t.wiring("Lists", "Result", "reply.Staged");
                }
                Step::Trigger(..) => {
                    t.wiring("Lists", "Input", "reply");
                    t.wiring("Lists", "Result", "reply.Introduce");
                }
                Step::Select(_)
                | Step::Witness(..)
                | Step::Read(_)
                | Step::Write(_)
                | Step::Introduce(_) => {}
            }
        }
    }
}

fn report(h: &History, expected: &mut [Log], i: usize, rooms: &[Room], result: Recovery) {
    let p = &h.peers[i];
    let holder = id(1);
    p.node.inspect_sync(|keeper, trust, lists, pairs| {
        let routes = keeper.routes();
        if i == 0 {
            assert_eq!(routes, BTreeMap::from([(id(2), true), (id(3), true)]));
            assert!(routes.keys().all(|&d| !trust.roster().is_blind_peer(d)));
            assert_eq!(result, Recovery::NoHolder);
            return;
        }
        assert_eq!(routes, BTreeMap::from([(holder, true)]));
        assert!(trust.roster().is_blind_peer(holder));
        let ids: BTreeSet<_> = rooms.iter().map(|r| r.a()).collect();
        assert_eq!(lists.earlier().get(&holder), Some(&ids));
        assert_eq!(lists.offers(holder), Some((&ids, true, false)));
        let (_, handle) = lists.incoming(holder).unwrap();
        assert!(keeper.agreed(handle));
        for &a in &ids {
            let pair = &pairs[&(holder, a)];
            let complete = result == Recovery::Complete;
            assert_eq!(pair.in_sync(keeper, trust), complete);
            if complete {
                let PairState::Open(
                    start,
                    Stage::Push {
                        scope: SyncScope::Full,
                        complete: true,
                    },
                ) = pair.state()
                else {
                    panic!("missing Full completion for {a:?}")
                };
                assert_eq!(start.binding.handle, handle);
                assert_eq!(
                    (start.binding.id.peer, start.binding.id.audience),
                    (holder, a)
                );
                assert_eq!(Some(start.head), Current::current(trust));
            }
        }
    });
    assert_eq!(p.node.recovery().unwrap(), result);
    expected[i].recovery.push(result);
}

async fn connect(h: &mut History, leaf: usize) -> CancellationToken {
    let (hub, member) = (&h.peers[0], &h.peers[leaf]);
    let release = CancellationToken::new();
    let (from, to, traffic) = if leaf == 1 {
        (hub, member, &h.traffic)
    } else {
        (member, hub, &h.secondary_traffic)
    };
    let cut = from
        .route
        .connect(&from.node, &to.node, traffic.clone(), release.clone());
    tokio::select! {
        _ = cut.cancelled() => panic!("lost link at Hello"),
        _ = async { tokio::join!(hub.agreed(id(member.seed), h.head.version), member.agreed(id(1), h.head.version)); } => {}
    }
    if leaf == 1 {
        h.connected = Some(cut);
    } else {
        h.secondary = Some(cut);
    }
    release
}

// Before releasing the audience streams require the fresh offer in both
// directions, including the learner's new generation after the commit.
async fn listed(h: &History, leaf: usize, rooms: &[Room]) {
    let cut = if leaf == 1 {
        &h.connected
    } else {
        &h.secondary
    };
    let ids: BTreeSet<_> = rooms.iter().map(|r| r.a()).collect();
    for (i, j) in [(0, leaf), (leaf, 0)] {
        let p = &h.peers[i];
        let peer = id(h.peers[j].seed);
        let mut progress = Moves::new([&p.node]);
        while !p.node.inspect_sync(|_, trust, lists, _| {
            lists.offers(peer) == Some((&ids, true, false))
                && lists.pending_request(peer).is_none()
                && rooms.iter().all(|r| trust.witness(r.a()).is_some())
        }) {
            tokio::select! {
                _ = cut.as_ref().unwrap().cancelled() => panic!("lost link during introduction"),
                () = progress.changed() => {}
            }
        }
    }
}

// An own post whose tick is off before the blind hub has answered for it.
fn unanswered(h: &History, i: usize, r: Room) -> Option<credit::Entry> {
    let entry = credit::Entry {
        writer: i,
        room: r,
        hash: h.last_post(i, r).0,
    };
    assert_eq!(h.tick(entry, false), Some(false));
    (!stored(h, entry)).then_some(entry)
}

fn stored(h: &History, entry: credit::Entry) -> bool {
    let traffic = if entry.writer == 1 {
        &h.traffic
    } else {
        &h.secondary_traffic
    };
    traffic.lock().unwrap().answers.iter().any(|answer| {
        (answer.session.peer, answer.session.audience) == (id(1), entry.room.a())
            && answer.written
            && answer.read
            && answer
                .acks
                .iter()
                .any(|ack| ack.id == entry.hash && ack.outcome == Outcome::Stored)
    })
}

// Only the blind hub answers a member here, and its answer is no receipt.
fn after_blind(h: &History, entries: &mut Vec<credit::Entry>, t: &mut Trace) {
    for entry in std::mem::take(entries) {
        let blind = &h.peers[0];
        let row = blind.node.record(entry.room.a(), entry.hash);
        let row = row.unwrap().unwrap();
        assert_eq!(row.status, Status::Blind);
        assert_eq!(h.tick(entry, false), Some(false));
        if stored(h, entry) {
            t.observed("N", "window", "pending", "blind", "pending");
        } else {
            // A Want can replace the session before its Ack is read. The next
            // walk finds the post on both sides and nobody answers again.
            let writer = id(h.peers[entry.writer].seed);
            let now = blind.reader(writer, entry.room).unwrap();
            assert_ne!(row.origin, Some(now.binding.id));
        }
    }
}

fn join(h: &mut History, i: usize, r: Room, signer: u8) {
    let p = &mut h.peers[i];
    let input = Join(r, signer);
    let event = input.event().unwrap();
    p.model.apply(&input, Some(&event), &[], p.now);
    if p.seed == signer {
        let Event::Introduce { attestation, .. } = event else {
            unreachable!()
        };
        let hash = entry_envelope_hash(&attestation);
        assert!(
            h.originals
                .insert((r, hash), share::Original::attestation(attestation))
                .is_none()
        );
    }
}

fn current(h: &History, i: usize, rooms: &[Room], active: &[usize]) -> bool {
    let p = &h.peers[i];
    let n = &p.node;
    assert!(n.stalled_work().is_empty());
    let trust = n.trust().unwrap();
    let synced = active.iter().filter(|&&j| (i == 0) != (j == 0)).all(|&j| {
        let other = &h.peers[j];
        ROOMS
            .into_iter()
            .filter(|r| !r.dm() || rooms.contains(r))
            .all(|r| {
                let member = if i == 0 { other.seed } else { p.seed };
                let shared = p.model.reads(r, member);
                assert_eq!(
                    trust.session(id(other.seed), r.a()),
                    if shared {
                        SyncScope::Full
                    } else {
                        SyncScope::None
                    }
                );
                !shared || p.settled(other, r.a())
            })
    });
    synced
        && h.originals
            .keys()
            .all(|&(r, hash)| n.record(r.a(), hash).unwrap().is_some())
        && n.live_streams().values().all(|&(_, dirty)| !dirty)
}

async fn settle(h: &mut History, rooms: &[Room], active: &[usize]) {
    let mut progress = Moves::new(h.peers.iter().map(|p| &p.node));
    loop {
        progress.seen();
        let mut advanced = false;
        for &i in active {
            advanced |= h.step(i).await;
        }
        if advanced {
            continue;
        }
        for cut in [&h.connected, &h.secondary].into_iter().flatten() {
            assert!(!cut.is_cancelled());
        }
        if active.iter().all(|&i| current(h, i, rooms, active)) && !progress.moved() {
            break;
        }
        for &i in active {
            for &r in rooms {
                h.check_transfer(i, r);
            }
        }
        progress.changed().await;
    }
    for &i in active {
        check_peer(h, &h.peers[i], rooms);
    }
}

fn check_peer(h: &History, p: &Peer, rooms: &[Room]) {
    let n = &p.node;
    let trust = n.trust().unwrap();
    assert!(n.jobs(0).unwrap().is_empty());
    assert_eq!(
        trust.dm_ids().collect::<BTreeSet<_>>(),
        rooms.iter().map(|r| r.a()).collect()
    );
    let snap = n.observe_snapshot().unwrap();
    let book = snap.key_book().unwrap();
    let keys = h.installed(&book);
    assert_eq!(
        book.confirmed_private_devices
            .unwrap()
            .into_iter()
            .collect::<BTreeSet<_>>(),
        p.model.confirmed()
    );
    let expected_keys = h
        .keys
        .keys()
        .filter(|(r, _)| p.model.reads(*r, p.seed))
        .map(|&(r, k)| ((r, k), k.0 == p.seed))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(keys, expected_keys);
    assert_eq!(keys, p.model.keys);
    for &r in rooms {
        let a = r.a();
        let reads = p.model.reads(r, p.seed);
        assert_eq!(trust.body(a), Some(&r.body()));
        assert!(!trust.needs_attestation(a));
        assert_eq!(n.readers(a).unwrap(), p.model.readers(r));
        assert!(h.owed(&h.view(p, r, i64::MAX), r).is_empty());
        for d in DEVICES {
            let rights = trust.rights(id(d), a);
            assert_eq!(
                (rights.reads, rights.writes),
                (p.model.reads(r, d), p.model.writes(r, d))
            );
        }
        let accepted: BTreeSet<_> = snap.accepted_ids(a, 1000).unwrap().into_iter().collect();
        let (high, ready, rows) = n.inclusion_page(a, 0, 1000).unwrap();
        h.check_inclusion(p, r, high, ready, rows.len(), &accepted);
        assert!(ready && n.waiting(a, None).unwrap().is_empty());
        let mut ids = h
            .originals
            .keys()
            .filter_map(|&(room, hash)| (room == r).then_some(hash))
            .collect::<BTreeSet<_>>();
        for row in rows {
            let hash = row.key.id();
            assert!(ids.remove(&hash));
            let saved = n.record(a, hash).unwrap().unwrap();
            h.original(r, hash, &saved);
            assert_eq!(
                (saved.sequence, saved.origin, saved.signer),
                (Some(row.sequence), row.origin, row.signer)
            );
            assert!(saved.damage.is_none() && !saved.unavailable && !saved.delivered);
            // Only creation, a membership job, and network Introduce have
            // no audience-stream origin. Track the exact introduced signer.
            let introduced = saved.kind == Kind::Attestation
                && p.model
                    .witnesses
                    .contains(&(r, share::device(saved.signer)));
            assert_eq!(
                saved.origin.is_none(),
                saved.signer == id(p.seed) || introduced
            );
            if let Some(origin) = saved.origin {
                assert_eq!(origin.audience, a);
                assert_eq!(origin.peer, if p.seed == 1 { saved.signer } else { id(1) });
                let traffic = if p.seed == 3 || origin.peer == id(3) {
                    &h.secondary_traffic
                } else {
                    &h.traffic
                };
                assert!(traffic.lock().unwrap().sent(origin, hash));
            }
            if saved.kind == Kind::Entry {
                assert_eq!(
                    saved.status,
                    if reads {
                        Status::Admitted
                    } else {
                        Status::Blind
                    }
                );
                let key = h.posts[&(r, saved.signer, saved.event.unwrap())].1;
                assert_eq!(saved.key_id, Some(h.keys[&(r, key)]));
            } else {
                assert_eq!(saved.status, Status::Control);
            }
        }
        assert!(ids.is_empty());
        let posts = h.expected(r);
        // Neither a blind Ack nor a relay to a reader credits the author.
        assert_eq!(
            n.unconfirmed(a).unwrap(),
            u64::try_from(posts.iter().filter(|(d, _)| *d == id(p.seed)).count()).unwrap()
        );
        let page = n.window::<ChatFeature>(a, None, 50).unwrap();
        assert!(!page.has_more && page.older_cursor.is_none());
        if !reads {
            assert!(accepted.is_empty() && page.rows.is_empty());
            assert_eq!(page.status, ChatStatus::Denied);
            continue;
        }
        assert_eq!(accepted, posts);
        assert!(matches!(page.status, ChatStatus::Ready { .. }));
        assert_eq!(page.rows.len(), posts.len());
        for row in &page.rows {
            assert!(matches!(
                row,
                WindowRow::Item {
                    view: ItemRowView {
                        status: ItemStatus::Shown,
                        ..
                    },
                    delivered: false,
                    ..
                }
            ));
        }
        h.features.check(p, Personal.a(), &[a], &BTreeSet::new());
    }
}

pub(super) async fn fresh(dir: &std::path::Path, clocks: [i64; 3]) -> History {
    let mut head = Head::new().with(1, Blind).with(3, Member(1));
    // Device 1 is the helper here, so person 1 signed in on 3 first.
    head.first.insert(1, vec![3]);
    let mut peers = Vec::new();
    for (seed, now) in (1..).zip(clocks) {
        let mut p = History::open(dir, seed, now).await;
        p.node.apply_roster(head.signed()).await.unwrap();
        p.see_head(&head);
        assert!(p.node.trust().unwrap().dm_ids().next().is_none());
        peers.push(p);
    }
    History {
        peers,
        head,
        dir: dir.to_owned(),
        early: false,
        bridge: false,
        only_files: false,
        unconfirmed: None,
        confirmed_by: None,
        before_joining: BTreeSet::new(),
        hold: false,
        connected: None,
        secondary: None,
        traffic: Default::default(),
        secondary_traffic: Default::default(),
        posts: Default::default(),
        order: Vec::new(),
        features: Default::default(),
        keys: Default::default(),
        originals: Default::default(),
        removed: Default::default(),
        before_relist: Default::default(),
        unsent: None,
        damaged: None,
        shared: 0,
        said: 0,
        into_nothing: BTreeMap::new(),
        moved: 0,
        contacts: Vec::new(),
        credit: Default::default(),
        restored: Default::default(),
        retired: Vec::new(),
        after: Vec::new(),
        call: Vec::new(),
        quiet: Default::default(),
        tight: None,
        limits: None,
        gone: None,
        late_page: Default::default(),
        run: Default::default(),
    }
}

fn bindings(h: &History, room: Room) -> Vec<Binding> {
    h.peers
        .iter()
        .flat_map(|p| {
            p.node
                .live_streams()
                .into_iter()
                .filter_map(move |((_, a), (binding, _))| (a == room.a()).then_some(binding))
        })
        .collect()
}

#[derive(Debug)]
struct Wave {
    creator: usize,
    new: Vec<Room>,
    before: Vec<Room>,
    after: Vec<(usize, Room)>,
    order: [usize; 3],
}

async fn run(h: &mut History, waves: &[Wave], t: &mut Trace) {
    let logs = h.peers.iter().map(Log::start).collect();
    let mut expected: Vec<_> = h.peers.iter().map(|_| Log::default()).collect();
    let mut rooms = Vec::new();
    let mut totals = Seen::default();
    for wave in waves {
        let first = rooms.is_empty();
        let prior = rooms.first().map(|&r| (r, bindings(h, r)));
        let creator = wave.creator;
        let reader = 3 - creator;
        let signer = h.peers[creator].seed;
        for &r in &wave.new {
            for p in &h.peers {
                assert!(p.node.trust().unwrap().body(r.a()).is_none());
                assert!(p.node.inclusion_page(r.a(), 0, 1).unwrap().2.is_empty());
            }
            h.peers[creator].node.create_dm(r.body()).await.unwrap();
            join(h, creator, r, signer);
            rooms.push(r);
        }
        let mut pending = Vec::new();
        for &r in &wave.before {
            h.post(creator, r, &mut totals).await;
            pending.extend(unanswered(h, creator, r));
        }
        let gate = if first {
            Some(connect(h, creator).await)
        } else {
            None
        };
        listed(h, creator, &rooms).await;
        let mut offers = wave.new.clone();
        offers.sort_by_key(|r| r.a());
        for &r in &offers {
            exchange(h, &mut expected, creator, 0, r, signer);
            join(h, 0, r, signer);
            assert!(!h.peers[0].node.trust().unwrap().needs_attestation(r.a()));
        }
        assert!(!h.peers[0].node.step_due(Some(Class::Attest)).await.unwrap());
        let gate = if let Some(gate) = gate {
            gate.cancel();
            settle(h, &rooms, &[0, creator]).await;
            after_blind(h, &mut pending, t);
            // The only path to the new member is now a holder with a
            // complete copy of the creator's still-unconfirmed history.
            Some(connect(h, reader).await)
        } else {
            None
        };
        listed(h, reader, &rooms).await;
        for &r in &offers {
            exchange(h, &mut expected, 0, reader, r, signer);
            join(h, reader, r, signer);
        }
        if let Some(gate) = gate {
            report(h, &mut expected, reader, &rooms, Recovery::Incomplete);
            for &r in &rooms {
                let n = &h.peers[reader].node;
                let (_, _, rows) = n.inclusion_page(r.a(), 0, 1000).unwrap();
                assert_eq!(rows.len(), 1, "only the introduced witness can be present");
                let book = n.observe_snapshot().unwrap().key_book().unwrap();
                assert!(book.keys.iter().all(|k| k.audience_id != r.a()));
            }
            gate.cancel();
        }
        for &r in &offers {
            let p = &h.peers[reader];
            assert!(p.node.trust().unwrap().needs_attestation(r.a()));
            assert!(p.node.step_due(Some(Class::Attest)).await.unwrap());
            assert!(!p.node.trust().unwrap().needs_attestation(r.a()));
            let seed = p.seed;
            join(h, reader, r, seed);
        }
        for &(i, r) in &wave.after {
            h.post(i, r, &mut totals).await;
            pending.extend(unanswered(h, i, r));
        }
        settle(h, &rooms, &wave.order).await;
        after_blind(h, &mut pending, t);
        if let Some((r, before)) = prior {
            assert_eq!(before.len(), 4);
            assert_eq!(bindings(h, r), before, "new list restarted {r:?}");
        }
        for i in 0..3 {
            let state = if i == 0 {
                Recovery::NoHolder
            } else {
                Recovery::Complete
            };
            report(h, &mut expected, i, &rooms, state);
        }
    }
    check_logs(h, logs, expected, t);
    for p in &h.peers {
        p.node.shutdown().await.unwrap();
    }
}

// The leaves have never met. Each can give only its own witness.
async fn return_chats(late: usize) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
    let (mut t, mut totals) = (Trace::default(), Seen::default());
    h.add_peer(1, 3_600_000).await;
    let lose = restore::Step::Lose(0, broken::Damage::Roster);
    h.restore(lose, &mut t, &mut totals).await;

    // Stop one answer after its first byte. The other leaf gives both
    // chats. Now the hub needs no second request to the late leaf.
    let first = 3 - late;
    let sender = id(h.peers[late].seed);
    let (wait, resume) = network_writer::gate(h.wire_of(late), sender, Some(0), |frame| {
        matches!(frame, Network::Witness(..))
    });
    let slow = connect(&mut h, late).await;
    let (Network::Witness(both, ..), 1) = wait.await.unwrap() else {
        panic!("expected the first byte of a witness from leaf {late}");
    };
    assert!(PRIVATE.map(Room::a).contains(&both));
    let fast = connect(&mut h, first).await;
    listed(&h, first, &PRIVATE).await;
    let hub = &h.peers[0];
    assert_eq!(hub.wiring.introductions().len(), 2, "first leaf {first}");
    resume.send(()).unwrap();
    listed(&h, late, &PRIVATE).await;

    // No audience stream has opened yet. Check the order, the witnesses
    // themselves, and which replies the history counted.
    let mut expected = BTreeMap::new();
    for r in PRIVATE {
        let a = r.a();
        let (_, _, rows) = hub.node.inclusion_page(a, 0, 1000).unwrap();
        let count = 1 + usize::from(a == both);
        assert_eq!(rows.len(), count, "{r:?}: leaf {first} before {late}");
        for (row, i) in rows.iter().zip([first, late]) {
            let seed = h.peers[i].seed;
            let env = trust::sign_attestation(&seed_sk(seed), a).unwrap();
            let hash = entry_envelope_hash(&env);
            assert_eq!((row.key.id(), row.origin), (hash, None), "{r:?}: leaf {i}");
            assert!(expected.insert((a, hash), Some(id(seed))).is_none());
        }
    }
    let given = hub.wiring.introductions();
    assert_eq!(given, expected, "leaf {first} before {late}");
    h.disconnect(&mut t).await;
    slow.cancel();
    fast.cancel();
    for p in &h.peers {
        live::close(p).await;
    }
}

#[test]
fn two_leaves_return_the_same_chat() {
    for late in [1, 2] {
        evidence::fixed(|| worker::run(return_chats(late)));
    }
}

#[test]
fn unknown_dm_via_blind_holder() {
    evidence::histories("peer-discovery", 100, |tc, t| {
        let side = || usize::from(tc.draw(gs::booleans()));
        let mut rooms = PRIVATE;
        rooms.swap(0, side());
        let mut waves = Vec::new();
        let chunk = 1 + side();
        for new in rooms.chunks(chunk) {
            let creator = 1 + side();
            let mut order = [0, 1, 2];
            order.swap(0, tc.draw(gs::integers::<usize>().max_value(2)));
            order.swap(1, 1 + side());
            let mut before = new.to_vec();
            let mut after = Vec::new();
            for _ in 0..tc.draw(gs::integers::<usize>().max_value(6)) {
                let r = new[side() % new.len()];
                if side() == 0 {
                    before.push(r);
                } else {
                    after.push((1 + side(), r));
                }
            }
            waves.push(Wave {
                creator,
                new: new.to_vec(),
                before,
                after,
                order,
            });
        }
        eprintln!("peer-discovery {waves:?}");
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = fresh(dir.path(), [3_600_001, 3_600_002, 3_600_003]).await;
            run(&mut h, &waves, t).await;
        });
    });
}
