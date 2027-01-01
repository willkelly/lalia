//! Proof order needs three readers whose walks end in any order. The shared
//! peer history has at most two readers for one writer. Relisting needs a
//! proof saved before the removal, but that history only removes a writer
//! whose last post nobody has seen. A refusal needs a reader with a very
//! small cap for held entries, which would refuse posts all over there.
use super::*;
use lalia_core::StoreFault;
use lalia_core::sync::{Job, Record};
use lalia_node::sync::Class;
use lalia_proto::sync::pair::{Stage, Start};
use lalia_proto::sync::{Outcome, Set};
use link::{Delay, Reply, Traffic};

pub(super) struct Star {
    pub(super) peers: Vec<Peer>,
    // One Link from the hub to each later peer.
    pub(super) links: Vec<(Arc<Mutex<Traffic>>, Option<CancellationToken>)>,
    head: Head,
    room: Room,
    posts: u64,
}

impl Star {
    pub(super) async fn new(dir: &std::path::Path, head: Head, seeds: &[u8], room: Room) -> Self {
        Self::limited(dir, head, seeds, room, Limits::default()).await
    }

    async fn limited(
        dir: &std::path::Path,
        head: Head,
        seeds: &[u8],
        room: Room,
        limits: Limits,
    ) -> Self {
        let mut peers = Vec::new();
        for &seed in seeds {
            let path = dir.join(format!("{seed}.sqlite"));
            let core = CoreConfig::persistent(path, features::ops());
            let mut p = Peer::open_with(seed, core, 3_600_000, limits, false).await;
            p.node.apply_roster(head.signed()).await.unwrap();
            p.see_head(&head);
            while p.node.step_due(None).await.unwrap() {}
            peers.push(p);
        }
        Self {
            links: peers.iter().map(|_| Default::default()).collect(),
            peers,
            head,
            room,
            posts: 0,
        }
    }

    pub(super) async fn connect(&mut self, leaf: usize) {
        let open = CancellationToken::new();
        open.cancel();
        self.connect_held(leaf, open).await;
    }

    /// Audience streams wait until `open` is cancelled.
    async fn connect_held(&mut self, leaf: usize, open: CancellationToken) {
        let (hub, other) = (&self.peers[0], &self.peers[leaf]);
        let (from, to) = if other.seed == 2 {
            (hub, other)
        } else {
            (other, hub)
        };
        let (traffic, link) = &mut self.links[leaf];
        let cut = from
            .route
            .connect(&from.node, &to.node, traffic.clone(), open);
        let version = self.head.version;
        tokio::select! {
            _ = cut.cancelled() => panic!("lost Link at Hello"),
            _ = async { tokio::join!(from.agreed(id(to.seed), version), to.agreed(id(from.seed), version)) } => {}
        }
        assert!(link.replace(cut).is_none());
    }

    pub(super) async fn disconnect(&mut self, leaf: usize) {
        self.links[leaf].1.take().unwrap().cancel();
        let (hub, other) = (&self.peers[0], &self.peers[leaf]);
        hub.unlinked(id(other.seed)).await;
        other.unlinked(id(hub.seed)).await;
    }

    async fn post(&mut self, i: usize) -> EntryHash {
        self.posts += 1;
        let (n, a) = (&self.peers[i].node, self.room.a());
        let event = seed_event(self.posts);
        let (before, _, _) = n.inclusion_page(a, 0, 1).unwrap();
        let request = CommandRequest {
            chat: a,
            action_id: hex::encode(event.as_bytes()),
            explicit_event_id: Some(event),
            base_nr: None,
            base_fingerprint: None,
            command: chat_command::post_body(format!("post {}", self.posts), None, n.now_ms()),
        };
        let answer = n.command::<ChatFeature>(request).await.unwrap();
        assert!(matches!(
            answer,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        let (_, _, rows) = n.inclusion_page(a, before, 1000).unwrap();
        let row = rows.iter().find(|r| r.set == Set::Entries).unwrap();
        row.key.id()
    }

    fn row(&self, i: usize, hash: EntryHash) -> Record {
        let record = self.peers[i].node.record(self.room.a(), hash).unwrap();
        record.unwrap()
    }

    fn proof(&self, i: usize) -> Option<Job> {
        proof::proof_job(&self.peers[i].node, self.room)
    }

    fn unconfirmed(&self, i: usize) -> usize {
        let n = self.peers[i].node.unconfirmed(self.room.a()).unwrap();
        n.try_into().unwrap()
    }

    /// Run the writer's jobs until this proof has had its last page.
    async fn page(&self, i: usize, job: &Job) {
        let generation = job.position.generation;
        while self
            .proof(i)
            .is_some_and(|j| j.position.generation == generation)
        {
            let ran = self.peers[i].node.step_due(Some(Class::Job)).await;
            assert!(ran.unwrap());
        }
    }

    async fn delivered(&self, i: usize) {
        let mut progress = Moves::new([&self.peers[i].node]);
        while self.unconfirmed(i) != 0 {
            progress.seen();
            if !self.peers[i].node.step_due(None).await.unwrap() && self.unconfirmed(i) != 0 {
                progress.changed().await;
            }
        }
    }

    pub(super) async fn shutdown(self) {
        for p in self.peers {
            p.node.shutdown().await.unwrap();
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Done(usize),
    Page,
}

struct Order {
    // Posts before each contact, then posts no walk has compared.
    posts: [usize; 4],
    positions: [usize; 3],
    ops: Vec<Op>,
}

async fn order(star: &mut Star, plan: Order, t: &mut Trace) {
    let a = star.room.a();
    let hub = star.peers[0].node.clone();
    let mut rows = Vec::new();
    let mut walks: Vec<(Start, Delay, Delay)> = Vec::new();
    for (k, position) in plan.positions.into_iter().enumerate() {
        for _ in 0..plan.posts[k] {
            rows.push(star.post(0).await);
        }
        // Hold this reader's Done, and later its Ack for a push. Then only
        // a proof page can credit anything.
        let hold = |reply| {
            let mut traffic = star.links[k + 1].0.lock().unwrap();
            traffic.delay(id(1), a, reply, position)
        };
        let (done, ack) = (hold(Reply::Done), hold(Reply::PushAck));
        // A Want that came later would replace the walk.
        let open = CancellationToken::new();
        star.connect_held(k + 1, open.clone()).await;
        star.peers[0].know_wants(&star.peers[k + 1]).await;
        open.cancel();
        done.arrived.cancelled().await;
        let peer = id(star.peers[k + 1].seed);
        let start = hub.inspect_sync(|_, _, _, pairs| match pairs[&(peer, a)].state() {
            PairState::Open(start, Stage::Walking) => start,
            other @ (PairState::Idle(_) | PairState::Open(..)) => panic!("no walk: {other:?}"),
        });
        assert!(walks.last().is_none_or(|(last, _, _)| last.cut < start.cut));
        walks.push((start, done, ack));
    }
    for _ in 0..plan.posts[3] {
        rows.push(star.post(0).await);
    }
    let rows: Vec<_> = rows
        .into_iter()
        .map(|hash| (hash, star.row(0, hash).sequence.unwrap()))
        .collect();
    let saved = |star: &Star| {
        star.proof(0).map(|job| {
            let active = job.proof.unwrap();
            (job.position.generation, active, job.next)
        })
    };
    let mut credited = 0;
    let pages = [Op::Page; 3];
    for op in plan.ops.into_iter().chain(pages) {
        let before = saved(star);
        match op {
            Op::Done(k) => {
                let (start, done, _) = &walks[k];
                let mut progress = Moves::new([&hub]);
                done.release.cancel();
                let peer = start.binding.id.peer;
                while star.peers[0].reader(peer, star.room) != Some(*start) {
                    progress.changed().await;
                }
                let covered = rows.iter().any(|&(_, s)| credited < s && s <= start.cut);
                match before {
                    None if !covered => assert_eq!(saved(star), None),
                    None => {
                        let (_, active, next) = saved(star).unwrap();
                        assert_eq!((active.session, active.cut), (start.binding.id, start.cut));
                        assert_eq!(next, None);
                    }
                    Some((old, first, waiting)) => {
                        let (generation, active, next) = saved(star).unwrap();
                        assert_eq!((generation, active), (old, first));
                        if start.cut > waiting.unwrap_or(first).cut {
                            let next = next.unwrap();
                            assert_eq!((next.session, next.cut), (start.binding.id, start.cut));
                            if waiting.is_none() {
                                t.observed("N", "proof", "active", "higherDone", "pending");
                            }
                        } else {
                            assert_eq!(next, waiting);
                            if waiting.is_some() {
                                t.observed("N", "proof", "pending", "laterLowerDone", "pending");
                            }
                        }
                    }
                }
            }
            Op::Page => {
                let Some((_, active, next)) = before else {
                    continue;
                };
                star.page(0, &star.proof(0).unwrap()).await;
                credited = active.cut.max(credited);
                let after = saved(star).map(|(_, active, next)| (active, next));
                assert_eq!(after, next.map(|next| (next, None)));
                if next.is_some() {
                    t.observed("N", "proof", "pending", "firstDrained", "active");
                } else {
                    t.observed("N", "proof", "active", "lastDrained", "empty");
                }
            }
        }
        // Every push Ack is still held, so the pages alone explain this.
        for &(hash, sequence) in &rows {
            assert_eq!(star.row(0, hash).delivered, sequence <= credited);
        }
        let missing = rows.iter().filter(|(_, s)| *s > credited).count();
        assert_eq!(star.unconfirmed(0), missing);
    }
    assert_eq!(star.proof(0), None);
    for (_, _, ack) in walks {
        ack.release.cancel();
    }
    star.delivered(0).await;
    for (hash, _) in rows {
        assert!(star.row(0, hash).delivered);
    }
}

#[test]
fn proofs_in_any_order() {
    evidence::histories("peer-proof-order", 100, |tc, t| {
        let count = |min| tc.draw(gs::integers::<usize>().min_value(min).max_value(3));
        let posts = [count(1), count(1), count(1), count(0)];
        let positions = [(); 3].map(|()| {
            tc.draw(gs::integers::<usize>().max_value(lalia_proto::link::MAX_SENT_FRAME_BYTES))
        });
        let mut waiting = vec![0, 1, 2];
        let mut ops = Vec::new();
        while !waiting.is_empty() {
            let last = waiting.len() - 1;
            let next = tc.draw(gs::integers::<usize>().max_value(last));
            ops.push(Op::Done(waiting.remove(next)));
            if tc.draw(gs::integers::<u8>().max_value(2)) == 2 {
                ops.push(Op::Page);
            }
        }
        let room = CHANNELS[usize::from(tc.draw(gs::booleans()))];
        eprintln!("peer-proof-order posts={posts:?} positions={positions:?} {ops:?} {room:?}");
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let head = Head::new().with(3, Approved(1, 1)).with(4, Approved(1, 1));
            let mut star = Star::new(dir.path(), head, &[1, 2, 3, 4], room).await;
            let plan = Order {
                posts,
                positions,
                ops,
            };
            order(&mut star, plan, t).await;
            star.shutdown().await;
        });
    });
}

impl Star {
    // Each side is offline and hears the new head from the service.
    async fn service(&mut self, head: Head) {
        for p in &mut self.peers {
            p.node.apply_roster(head.signed()).await.unwrap();
            p.see_head(&head);
        }
        self.head = head;
    }

    async fn hold_proof(&self, i: usize, last: &mut i64) {
        let held = self.proof(i).unwrap();
        hold(&self.peers[i].node, self.room.a(), &held.position, last).await;
        assert_eq!(self.proof(i).as_ref(), Some(&held));
    }

    async fn restart(&mut self, i: usize) {
        let p = &self.peers[i];
        p.node.shutdown().await.unwrap();
        let mut reopened = Peer::open_with(p.seed, p.core.clone(), p.now, p.limits, false).await;
        reopened.model = p.model.clone();
        self.peers[i] = reopened;
    }
}

/// Run every job except this one until the chat is open. The queue goes by
/// generation and wraps, so this job gets turns of its own. Its commit fails
/// each time, as on a full disk. `last` is the generation of the job that ran
/// last.
pub(super) async fn hold(n: &Node, a: AudienceId, held: &Position, last: &mut i64) {
    while !n.inclusion_page(a, 0, 1).unwrap().1 {
        let stalled = !n.stalled_work().is_empty();
        let due: Vec<_> = n
            .jobs(0)
            .unwrap()
            .iter()
            .map(|j| j.position.generation)
            .filter(|&g| !stalled || g != held.generation)
            .collect();
        let next = due.iter().find(|&g| g > last).or(due.first());
        *last = *next.unwrap();
        if *last == held.generation {
            n.set_store_fault(StoreFault::FailNextCommit("held page".into()));
            assert!(n.step_due(Some(Class::Job)).await.is_err());
            assert_eq!(n.stalled_work().len(), 1);
        } else {
            assert!(n.step_due(Some(Class::Job)).await.unwrap());
        }
        assert!(n.jobs(0).unwrap().iter().any(|j| j.position == *held));
    }
}

struct Relist {
    writer: usize,
    posts: usize,
    /// The page runs while the writer is missing.
    early: bool,
    restarts: [bool; 2],
}

async fn relist(star: &mut Star, plan: Relist, t: &mut Trace) {
    let i = plan.writer;
    let d = star.peers[i].seed;
    let mut posts = Vec::new();
    for _ in 0..plan.posts {
        posts.push(star.post(i).await);
    }
    let mut progress = Moves::new([&star.peers[i].node]);
    star.connect(1).await;
    while star.proof(i).is_none() {
        progress.changed().await;
    }
    star.disconnect(1).await;
    let job = star.proof(i).unwrap();
    let cut = job.proof.unwrap().cut;
    let check = |star: &Star, included: bool, old: bool| {
        for &hash in &posts {
            let row = star.row(i, hash);
            assert!(!row.delivered);
            assert_eq!(row.sequence.is_some(), included);
            assert!(row.sequence.is_none_or(|s| (s <= cut) == old));
            // The proof is right: the reader does hold this entry.
            assert_eq!(star.row(1 - i, hash).raw, row.raw);
        }
        assert_eq!(star.unconfirmed(i), posts.len());
    };
    check(star, true, true);
    let kind = star.head.claim(d);
    let mut last = 0;
    star.service(star.head.next().with(d, Missing)).await;
    if plan.restarts[0] {
        star.restart(i).await;
    }
    star.hold_proof(i, &mut last).await;
    check(star, false, false);
    if plan.early {
        star.page(i, &job).await;
        check(star, false, false);
        t.observed(
            "N",
            "proofId",
            "unconfirmed",
            "removedBeforePage",
            "unconfirmed",
        );
    }
    star.service(star.head.next().with(d, kind)).await;
    if plan.restarts[1] {
        star.restart(i).await;
        last = 0;
    }
    if plan.early {
        while star.peers[i].node.step_due(None).await.unwrap() {}
        check(star, true, false);
    } else {
        star.hold_proof(i, &mut last).await;
        check(star, true, false);
        star.page(i, &job).await;
        check(star, true, false);
        t.observed("N", "proofId", "unconfirmed", "relisted", "unconfirmed");
    }
    while star.peers[1 - i].node.step_due(None).await.unwrap() {}
    star.connect(1).await;
    star.delivered(i).await;
    for hash in posts {
        assert!(star.row(i, hash).delivered);
    }
}

#[test]
fn relisted_before_its_proof() {
    evidence::histories("peer-relist", 100, |tc, t| {
        let coin = || tc.draw(gs::booleans());
        let plan = Relist {
            writer: usize::from(coin()),
            posts: tc.draw(gs::integers::<usize>().min_value(1).max_value(4)),
            early: tc.draw(gs::integers::<u8>().max_value(3)) == 3,
            restarts: [coin(), coin()],
        };
        let room = CHANNELS[usize::from(coin())];
        eprintln!(
            "peer-relist writer={} posts={} early={} restarts={:?} {room:?}",
            plan.writer, plan.posts, plan.early, plan.restarts
        );
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let head = Head::new().with(3, Missing);
            let mut star = Star::new(dir.path(), head, &[1, 2], room).await;
            relist(&mut star, plan, t).await;
            star.shutdown().await;
        });
    });
}

fn tick(star: &Star, e: credit::Entry, on: bool, item: &Option<features::Key>) -> Option<bool> {
    let p = &star.peers[e.writer];
    e.tick(p, on, e.own(p).event.unwrap(), || item.clone())
}

/// The author posts offline and then becomes a blind holder. The reader
/// must hold such posts, and has room for only a few.
async fn refuse(star: &mut Star, i: usize, posts: usize, t: &mut Trace) {
    let (a, d, reader) = (star.room.a(), star.peers[i].seed, 1 - i);
    let mut entries = Vec::new();
    for _ in 0..posts {
        let hash = star.post(i).await;
        let entry = credit::Entry {
            writer: i,
            room: star.room,
            hash,
        };
        let event = star.row(i, hash).event.unwrap();
        let post = MessageRef {
            device: id(d),
            event_id: event,
        };
        let item = features::post((a, post), String::new()).item;
        assert_eq!(tick(star, entry, false, &item), Some(false));
        entries.push((entry, item));
    }
    let kind = star.head.claim(d);
    let idle = async |star: &Star| {
        for p in &star.peers {
            while p.node.step_due(None).await.unwrap() {}
        }
    };
    star.service(star.head.next().with(d, Blind)).await;
    idle(star).await;
    let other = star.peers[reader].node.clone();
    assert!(other.waiting(a, None).unwrap().is_empty());
    for (entry, item) in &entries {
        assert!(other.record(a, entry.hash).unwrap().is_none());
        assert_eq!(tick(star, *entry, false, item), None);
    }

    let traffic = star.links[1].0.clone();
    let mut reads = traffic.lock().unwrap().reads.subscribe();
    star.connect(1).await;
    // A driver takes its node's lock before this one. Never do the reverse.
    let from = id(star.peers[reader].seed);
    let answer = |hash| {
        let traffic = traffic.lock().unwrap();
        let mut acks = traffic
            .answers
            .iter()
            .filter(|x| (x.session.peer, x.session.audience) == (from, a) && x.read)
            .flat_map(|x| &x.acks);
        acks.find(|ack| ack.id == hash).map(|ack| ack.outcome)
    };
    while entries.iter().any(|(e, _)| answer(e.hash).is_none()) {
        reads.changed().await.unwrap();
    }
    star.disconnect(1).await;
    let refused: Vec<_> = entries
        .iter()
        .filter(|(e, _)| answer(e.hash) == Some(Outcome::RefusedCap))
        .cloned()
        .collect();
    assert!(!refused.is_empty());
    // It refuses only what it has no room for.
    let limit = usize::try_from(star.peers[reader].limits.records).unwrap();
    assert_eq!(limits::charged(&other, a, id(d)), limit);
    let waiting = other.waiting(a, None).unwrap();
    assert!(waiting.iter().any(|w| (w.signer, w.peer) == (id(d), id(d))));
    for (entry, _) in &refused {
        assert!(other.record(a, entry.hash).unwrap().is_none());
        assert!(!star.row(i, entry.hash).delivered);
        t.observed("N", "handoff", "awaiting", "committedWaiting", "refused");
    }

    // A blind holder cannot open the chat. Read its window again once it
    // is back, before any new contact could deliver the posts.
    star.service(star.head.next().with(d, kind)).await;
    idle(star).await;
    for (entry, item) in refused {
        assert_eq!(tick(star, entry, false, &item), Some(false));
        t.observed("N", "window", "pending", "refused", "pending");
    }
    star.connect(1).await;
    star.delivered(i).await;
    for (entry, item) in entries {
        assert_eq!(tick(star, entry, true, &item), Some(true));
        assert!(other.record(a, entry.hash).unwrap().is_some());
    }
}

#[test]
fn refused_former_author() {
    evidence::histories("peer-refused", 100, |tc, t| {
        let coin = || usize::from(tc.draw(gs::booleans()));
        let i = coin();
        let room = CHANNELS[coin()];
        let cap = tc.draw(gs::integers::<usize>().max_value(3));
        let posts = cap + tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
        eprintln!("peer-refused writer={i} cap={cap} posts={posts} {room:?}");
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let head = Head::new().with(3, Missing);
            let limits = Limits {
                records: cap.try_into().unwrap(),
                ..Default::default()
            };
            let mut star = Star::limited(dir.path(), head, &[1, 2], room, limits).await;
            refuse(&mut star, i, posts, t).await;
            star.shutdown().await;
        });
    });
}
