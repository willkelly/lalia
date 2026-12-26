//! Saved work that keeps an audience from its peers, and a waiting mark that
//! a membership session must not clear.
//!
//! The main history (`commands_loss_and_restart`) cannot reach either yet:
//! - `inclusion_work_blocks_an_audience`: the main one removes one writer at a
//!   time and finishes its work before the next change. Here two signers
//!   change together, on three devices, with any amount of work left over.
//!   Delete it once the main one draws such changes and single steps of work,
//!   and compares the readiness of every room with this model.
//! - `membership_session_keeps_waiting`: the main one has no record limit that
//!   a receiver exceeds, and nobody leaves. Delete it once the main one draws a
//!   limit, a departure and the damage of that saved departure.
use super::*;
use lalia_core::sync::{Inclusion, Limits, Waiting};
use lalia_node::sync::Class;
use lalia_proto::sync::pair::{Demand, Stage};
use lalia_test_fixtures::{DiskCorruption, apply_disk_corruption};

const LEAVES: [u8; 2] = [2, 3];

#[derive(Clone, Copy, Debug)]
enum Act {
    /// Remove or restore these devices everywhere.
    Flip([bool; 2]),
    /// The same, once this device has a queued Inclusion job of the last change.
    Reverse(usize, [bool; 2]),
    Step(usize),
    Finish(usize),
    Post(usize, Room),
    Restart(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Due {
    /// The enumeration of the current change did not reach this room.
    Unseen,
    Queued,
}

type Blocked = BTreeMap<(Room, u8), Due>;

struct Jobs<'a> {
    h: &'a mut History,
    /// Who signed anything saved in a room, by device.
    signers: Vec<BTreeSet<(Room, u8)>>,
    /// Who signed a wrap that is saved in a room, by device. It stays saved
    /// while its signer is removed, also when it is no longer compared.
    wraps: Vec<BTreeSet<(Room, u8)>>,
    blocked: Vec<Blocked>,
    /// Rooms that wait for Share. The change of a signer ended the cover of
    /// its saved wraps there.
    uncovered: Vec<BTreeSet<Room>>,
    /// How far the enumeration of a changed signer came.
    cursors: Vec<BTreeMap<u8, Vec<u8>>>,
    /// Blocked by a first record of a signer after a session could start.
    late: BTreeSet<(usize, Room)>,
    posts: BTreeSet<(Room, DeviceId, EventId)>,
    next: u64,
}

fn room(a: AudienceId) -> Room {
    ROOMS.into_iter().find(|r| r.a() == a).unwrap()
}

impl Jobs<'_> {
    fn node(&self, i: usize) -> &Arc<Node> {
        &self.h.peers[i].node
    }

    fn ready(&self, i: usize, r: Room) -> bool {
        self.counted(i, r) && !self.uncovered[i].contains(&r)
    }

    /// No signer blocks this room.
    fn counted(&self, i: usize, r: Room) -> bool {
        self.blocked[i].keys().all(|&(room, _)| room != r)
    }

    /// The rooms and signers of the wraps that are compared with peers now.
    fn compared(&self, i: usize) -> BTreeSet<(Room, u8)> {
        let n = self.node(i);
        let rows = |r: Room| n.inclusion_page(r.a(), 0, 1000).unwrap().2;
        let all = SHARED
            .into_iter()
            .flat_map(|r| rows(r).into_iter().map(move |row| (r, row)));
        all.filter(|(r, row)| n.record(r.a(), row.key.id()).unwrap().unwrap().kind == Kind::Wrap)
            .map(|(r, row)| (r, share::device(row.signer)))
            .collect()
    }

    /// The rooms and signers of the saved wraps that a full peer accepts from
    /// this device, by the rules of the share model.
    fn covering(&self, i: usize) -> BTreeSet<(Room, u8)> {
        let p = &self.h.peers[i];
        let covers = |&(r, by): &(Room, u8)| {
            // This judges the signer, with this device at the other ends.
            let wrap = Wrap::new(by, p.seed, Key(p.seed, 0), 0);
            p.model.covers(r, wrap)
        };
        self.wraps[i].iter().copied().filter(covers).collect()
    }

    /// A received record can bring a new signer to a room at any time. Take
    /// it from the same snapshot as the readiness. If the enumeration of that
    /// signer is still on its way here, the room has to wait for it as well.
    fn page(&mut self, i: usize, r: Room) -> Vec<Inclusion> {
        let (actual, rows) = self.absorb(i, r);
        assert_eq!(
            actual,
            self.ready(i, r),
            "device {} {r:?} {:?}",
            i + 1,
            self.blocked[i]
        );
        rows
    }

    fn absorb(&mut self, i: usize, r: Room) -> (bool, Vec<Inclusion>) {
        let (_, actual, rows) = self.node(i).inclusion_page(r.a(), 0, 1000).unwrap();
        for row in &rows {
            let d = share::device(row.signer);
            if !self.signers[i].insert((r, d)) {
                continue;
            }
            let ahead = self.cursors[i].get(&d);
            if ahead.is_some_and(|c| c.as_slice() < r.a().as_bytes().as_slice()) {
                if self.ready(i, r) {
                    self.late.insert((i, r));
                }
                self.blocked[i].insert((r, d), Due::Unseen);
            }
        }
        (actual, rows)
    }

    fn check(&mut self) {
        for i in 0..self.h.peers.len() {
            assert!(self.node(i).stalled_work().is_empty());
            for r in SHARED {
                self.page(i, r);
                if self.ready(i, r) {
                    self.late.remove(&(i, r));
                } else if !self.late.contains(&(i, r)) {
                    self.node(i).inspect_sync(|_, _, _, pairs| {
                        let open = pairs.iter().any(|(&(_, a), pair)| {
                            a == r.a() && matches!(pair.state(), PairState::Open(..))
                        });
                        assert!(!open, "session in a blocked room");
                    });
                }
            }
        }
    }

    fn next(&self, i: usize, d: u8) -> Option<AudienceId> {
        let rooms = self.signers[i].iter().filter(|&&(_, by)| by == d);
        rooms
            .map(|(r, _)| r.a())
            .filter(|a| a.as_bytes().as_slice() > self.cursors[i][&d].as_slice())
            .min()
    }

    async fn flip(&mut self, which: [bool; 2], t: &mut Trace) {
        let mut head = self.h.head.next();
        let mut changed = Vec::new();
        for (d, _) in LEAVES.into_iter().zip(which).filter(|(_, on)| *on) {
            let kind = match (head.listed(d), d) {
                (true, _) => Missing,
                (false, 2) => Member(2),
                (false, _) => Approved(1, 1),
            };
            head = head.with(d, kind);
            changed.push((d, kind == Missing));
        }
        let mut before = Vec::new();
        for i in 0..self.h.peers.len() {
            let compared = self.compared(i);
            self.wraps[i].extend(&compared);
            before.push((self.covering(i), compared));
        }
        self.h.service(head).await;
        for (i, (before, compared)) in before.into_iter().enumerate() {
            let after = self.covering(i);
            let ended: BTreeSet<_> = before.difference(&after).copied().collect();
            if !ended.is_subset(&compared) {
                t.observed("N", "job", "blocked", "removedAgain", "blocked");
            }
            self.uncovered[i].extend(ended.into_iter().map(|(r, _)| r));
            for &(d, _) in &changed {
                self.cursors[i].insert(d, Vec::new());
            }
            for r in SHARED {
                let ready = self.ready(i, r);
                let mut here = changed.clone();
                here.retain(|&(d, _)| self.signers[i].contains(&(r, d)));
                for &(d, _) in &here {
                    self.blocked[i].insert((r, d), Due::Unseen);
                }
                // A removal in the same change would block the room anyway.
                if ready && !here.is_empty() && here.iter().all(|&(_, removed)| !removed) {
                    assert!(!self.node(i).inclusion_page(r.a(), 0, 1).unwrap().1);
                    t.observed("N", "job", "ready", "reversal", "blocked");
                }
            }
        }
    }

    async fn step(&mut self, i: usize, t: &mut Trace) -> bool {
        self.check();
        let before = self.node(i).jobs(0).unwrap();
        let expected = LEAVES.map(|d| self.cursors[i].contains_key(&d).then(|| self.next(i, d)));
        let ran = self.node(i).step_due(Some(Class::Job)).await.unwrap();
        let after = self.node(i).jobs(0).unwrap();
        for job in before {
            let old = job.position;
            let new = after
                .iter()
                .find(|j| j.position.generation == old.generation);
            if new.is_some_and(|j| j.position == old) {
                continue;
            }
            assert!(ran);
            if old.kind == JobKind::Share {
                let next = after
                    .iter()
                    .find(|j| (j.position.kind, j.position.audience) == (old.kind, old.audience));
                // A new cause during the last page keeps the wait only if it
                // came first. Just its mark tells.
                let over = next.is_none_or(|j| {
                    j.position.generation != old.generation && j.partial.records == 0
                });
                if over {
                    self.uncovered[i].retain(|r| Some(r.a()) != old.audience);
                }
            }
            let Some(d) = old.signer.map(share::device) else {
                continue;
            };
            if old.kind == JobKind::Enumerate {
                // One page moves one room into its own job. A last page
                // finds nothing more.
                assert_eq!(self.cursors[i][&d], old.cursor);
                let reached = new.map(|j| {
                    AudienceId::from_bytes(j.position.cursor.as_slice().try_into().unwrap())
                });
                if reached != expected[usize::from(d - 2)].unwrap() {
                    // The first record of this signer arrived just before.
                    self.absorb(i, room(reached.unwrap()));
                    assert_eq!(reached, self.next(i, d));
                }
                if let Some(a) = reached {
                    self.cursors[i].insert(d, a.as_bytes().to_vec());
                    let due = self.blocked[i].insert((room(a), d), Due::Queued);
                    assert_eq!(due, Some(Due::Unseen));
                } else {
                    self.cursors[i].remove(&d);
                }
            } else if old.kind == JobKind::Inclusion && new.is_none() {
                self.finished(i, room(old.audience.unwrap()), d, t);
            }
        }
        self.check();
        ran
    }

    fn finished(&mut self, i: usize, r: Room, d: u8, t: &mut Trace) {
        let event = match self.blocked[i][&(r, d)] {
            Due::Unseen => "staleGeneration",
            Due::Queued => {
                self.blocked[i].remove(&(r, d));
                if self.ready(i, r) {
                    let rows = self.page(i, r);
                    if !self.ready(i, r) {
                        // The first record of the other changed signer came
                        // in right after the job. It blocks the room anew.
                        return;
                    }
                    // Only listed signers are compared with peers again.
                    let head = &self.h.head;
                    assert!(
                        rows.iter()
                            .all(|row| head.listed(share::device(row.signer)))
                    );
                    t.observed("N", "job", "blocked", "lastCurrentFinishes", "ready");
                    return;
                }
                if self.counted(i, r) {
                    let open = self.node(i).inclusion_page(r.a(), 0, 1).unwrap().1;
                    assert!(!open, "{r:?} opened before Share has run");
                    return;
                }
                "otherSignerCompletes"
            }
        };
        assert!(!self.node(i).inclusion_page(r.a(), 0, 1).unwrap().1);
        t.observed("N", "job", "blocked", event, "blocked");
    }

    async fn post(&mut self, i: usize, r: Room, t: &mut Trace) {
        let n = self.node(i).clone();
        let d = self.h.peers[i].seed;
        if !self.h.head.listed(d) {
            return;
        }
        self.next += 1;
        let event = seed_event(self.next);
        self.page(i, r);
        let blocked = self.blocked[i]
            .keys()
            .filter(|(room, _)| *room == r)
            .count();
        let request = CommandRequest {
            chat: r.a(),
            action_id: hex::encode(event.as_bytes()),
            explicit_event_id: Some(event),
            base_nr: None,
            base_fingerprint: None,
            command: chat_command::post_body(format!("work {}", self.next), None, n.now_ms()),
        };
        let done = n.command::<ChatFeature>(request).await.unwrap();
        assert!(
            matches!(
                done,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ),
            "{done:?}"
        );
        assert!(self.posts.insert((r, id(d), event)));
        // The write takes effect at once and does not finish any other work.
        let rows = self.page(i, r);
        let after = self.blocked[i]
            .keys()
            .filter(|(room, _)| *room == r)
            .count();
        assert!(after >= blocked);
        assert!(rows.iter().any(|row| {
            row.signer == id(d)
                && n.record(r.a(), row.key.id()).unwrap().unwrap().event == Some(event)
        }));
        if blocked != 0 {
            t.observed("N", "job", "blocked", "concurrentWrite", "blocked");
        }
    }

    async fn restart(&mut self, i: usize, t: &mut Trace) {
        let before = self.node(i).jobs(0).unwrap();
        self.h.restart(i, t).await;
        assert_eq!(self.node(i).jobs(0).unwrap(), before);
        self.check();
        for r in SHARED {
            if !self.ready(i, r) {
                t.observed("N", "job", "blocked", "reopen", "blocked");
            }
        }
    }

    async fn act(&mut self, act: Act, t: &mut Trace) {
        match act {
            Act::Flip(which) => self.flip(which, t).await,
            Act::Reverse(i, which) => {
                let queued = |s: &Self| s.blocked[i].values().any(|&due| due == Due::Queued);
                while !queued(self) && !self.blocked[i].is_empty() {
                    assert!(self.step(i, t).await);
                }
                self.flip(which, t).await;
            }
            Act::Step(i) => {
                self.step(i, t).await;
            }
            Act::Finish(i) => while self.step(i, t).await {},
            Act::Post(i, r) => self.post(i, r, t).await,
            Act::Restart(i) => self.restart(i, t).await,
        }
        self.check();
    }

    async fn converge(&mut self) {
        settle(self.h).await;
        // The rest of an enumeration can still find no room to block.
        self.cursors.iter_mut().for_each(BTreeMap::clear);
        self.check();
        for r in SHARED {
            let all = [0, 1, 2].map(|i| stream::ids(self.node(i), r));
            assert!(all.iter().all(|ids| *ids == all[0]));
        }
        for r in CHANNELS {
            for p in &self.h.peers {
                let snap = p.node.observe_snapshot().unwrap();
                let mut accepted = snap.accepted_ids(r.a(), 1000).unwrap();
                accepted.sort();
                let posts = self.posts.iter().filter(|(room, ..)| *room == r);
                let expected: Vec<_> = posts.map(|&(_, d, e)| (d, e)).collect();
                assert_eq!(accepted, expected);
            }
        }
    }
}

async fn settle(h: &History) {
    stream::settle(h, |h| {
        h.peers.iter().all(|p| p.node.jobs(0).unwrap().is_empty())
            && SHARED.into_iter().all(|r| {
                let first = stream::ids(&h.peers[0].node, r);
                h.peers.iter().all(|p| stream::ids(&p.node, r) == first)
            })
    })
    .await;
}

async fn run(h: &mut History, posts: &[(usize, Room)], acts: &[Act], tail: &[Act], t: &mut Trace) {
    let mut totals = Seen::default();
    h.connect().await;
    h.add_peer(0, 3_600_000).await;
    for &(i, r) in posts {
        h.post(i, r, &mut totals).await;
    }
    h.drain(0).await;
    h.disconnect(t).await;
    let signers = h
        .originals
        .iter()
        .map(|(&(r, _), o)| (r, share::device(o.env.signer)))
        .collect::<BTreeSet<_>>();
    let mut jobs = Jobs {
        signers: vec![signers; 3],
        wraps: vec![BTreeSet::new(); 3],
        blocked: vec![Blocked::new(); 3],
        uncovered: vec![BTreeSet::new(); 3],
        cursors: vec![BTreeMap::new(); 3],
        late: BTreeSet::new(),
        posts: h.posts.keys().copied().collect(),
        next: 1000,
        h,
    };
    jobs.check();
    for &act in acts {
        jobs.act(act, t).await;
    }
    let missing = LEAVES.map(|d| !jobs.h.head.listed(d));
    if missing != [false; 2] {
        jobs.flip(missing, t).await;
    }
    jobs.h.connect().await;
    jobs.check();
    for &act in tail {
        jobs.act(act, t).await;
    }
    for i in 0..3 {
        while !(jobs.blocked[i].is_empty() && jobs.uncovered[i].is_empty()) {
            assert!(jobs.step(i, t).await);
        }
    }
    // The last finished job is the only cause for the missing sessions.
    jobs.converge().await;
    for p in &jobs.h.peers {
        p.node.shutdown().await.unwrap();
    }
}

#[test]
fn inclusion_work_blocks_an_audience() {
    let owned = [
        ["N", "job", "blocked", "concurrentWrite", "blocked"],
        ["N", "job", "blocked", "lastCurrentFinishes", "ready"],
        ["N", "job", "blocked", "otherSignerCompletes", "blocked"],
        ["N", "job", "blocked", "removedAgain", "blocked"],
        ["N", "job", "blocked", "reopen", "blocked"],
        ["N", "job", "blocked", "staleGeneration", "blocked"],
        ["N", "job", "ready", "reversal", "blocked"],
    ];
    evidence::owning("peer-jobs", 60, &owned, |tc, t| {
        let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
        let which = || [[true, true], [true, false], [false, true]][below(3)];
        let post = || (below(3), CHANNELS[below(2)]);
        let posts: Vec<_> = (0..below(5)).map(|_| post()).collect();
        let work = || match below(6) {
            0 | 1 => {
                let (i, r) = post();
                Act::Post(i, r)
            }
            2 => Act::Finish(below(3)),
            _ => Act::Step(below(3)),
        };
        // Every history removes both signers, then returns them.
        let mut acts = vec![Act::Flip([true, true])];
        let mut posts = posts;
        // In some, the first one is back in between and gone again before two
        // devices compare its wraps anew. With Share queued last, only that
        // keeps the room shut.
        if below(4) == 0 {
            posts.insert(0, (1, Channel));
            let first = Act::Flip([true, false]);
            acts.extend([Act::Finish(0), Act::Finish(2), first, first]);
            for i in [0, 2] {
                acts.extend([Act::Reverse(i, [false, true]), Act::Finish(i)]);
            }
        }
        for _ in 0..8 + below(16) {
            acts.push(match below(10) {
                0 => Act::Flip(which()),
                1 | 2 => Act::Reverse(below(3), which()),
                3 => Act::Restart(below(3)),
                _ => work(),
            });
        }
        let tail: Vec<_> = (0..below(8)).map(|_| work()).collect();
        eprintln!("peer-jobs {posts:?} {acts:?} {tail:?}");
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            run(&mut h, &posts, &acts, &tail, t).await;
        });
    });
}

#[derive(Debug)]
struct Refusal {
    posts: usize,
    limit: u64,
    /// Whether the receiver already recounted the revoked signer.
    recounted: bool,
    /// Restart the receiver before each further contact.
    contacts: Vec<bool>,
}

impl History {
    async fn relimit(&mut self, i: usize, limits: Limits) {
        assert!(self.connected.is_none() && self.secondary.is_none());
        self.peers[i].node.shutdown().await.unwrap();
        self.peers[i].limits = limits;
        self.reopen(i, None).await;
    }

    /// The stages of both ends once the walk of the last session is over. The
    /// first Want on a Link can still replace a session that ran before it.
    pub(super) async fn walked(&self, r: Room) -> [Stage; 2] {
        let nodes = [0, 1].map(|i| &self.peers[i].node);
        let mut progress = Moves::new(nodes);
        loop {
            let stages = [0, 1].map(|i| {
                let peer = nodes[1 - i].device_id();
                nodes[i].inspect_sync(|_, _, _, pairs| {
                    let pair = pairs.get(&(peer, r.a()))?;
                    let settled = match pair.demand() {
                        Demand::Low {
                            wanted,
                            attempted,
                            local_pending,
                        } => *wanted > 0 && wanted == attempted && !local_pending,
                        Demand::High { pending, .. } => !pending,
                    };
                    match pair.state() {
                        PairState::Open(_, stage @ Stage::Push { .. }) if settled => Some(stage),
                        PairState::Open(..) | PairState::Idle(_) => None,
                    }
                })
            });
            if let [Some(a), Some(b)] = stages {
                return [a, b];
            }
            progress.changed().await;
        }
    }
}

/// Device 1 holds entries of a revoked sibling that device 2 has no room for.
/// Then its person leaves while apart and the saved departure is damaged: only
/// device 1 still knows of it, so just the membership is negotiated.
async fn refuse(h: &mut History, plan: &Refusal, t: &mut Trace) {
    let r = Group;
    let a = r.a();
    let mut totals = Seen::default();
    h.connect().await;
    h.add_peer(0, 3_600_000).await;
    h.post(2, r, &mut totals).await;
    h.drain(0).await;
    h.disconnect(t).await;
    h.secondary = Some(h.connect_edge(2, false).await);
    let mut offered = Vec::new();
    for _ in 0..plan.posts {
        h.post(2, r, &mut totals).await;
        offered.push(h.last_post(2, r).0);
    }
    let mut progress = Moves::new([&h.peers[0].node]);
    while !offered
        .iter()
        .all(|&id| h.peers[0].node.record(a, id).unwrap().is_some())
    {
        progress.changed().await;
    }
    h.disconnect_secondary(t).await;
    h.service(h.head.next().revoke(3)).await;
    let limits = Limits {
        records: plan.limit,
        ..Limits::default()
    };
    h.relimit(1, limits).await;
    // The wraps of the revoked device cover no more, so the chat is shut until
    // Share has run. The hub keeps its seals back.
    while h.shares(0, r) {
        assert!(h.peers[0].node.step_due(Some(Class::Job)).await.unwrap());
    }
    if plan.recounted {
        while h.peers[1].node.step_due(None).await.unwrap() {}
    } else {
        // A long count goes on after Share. A full disk holds back a short one.
        let n = &h.peers[1].node;
        let who = (JobKind::Recount, Some(a), Some(id(3)));
        let mut jobs = n.jobs(0).unwrap().into_iter().map(|j| j.position);
        let count = jobs
            .find(|p| (p.kind, p.audience, p.signer) == who)
            .unwrap();
        order::hold(n, a, &count, &mut 0).await;
    }
    let before = limits::charged(&h.peers[1].node, a, id(3));
    h.connected = Some(h.connect_edge(1, false).await);
    let full = h.walked(r).await;
    assert!(full.iter().all(|s| matches!(
        s,
        Stage::Push {
            scope: SyncScope::Full,
            complete: false
        }
    )));
    let missing = |h: &History| -> Vec<_> {
        let n = &h.peers[1].node;
        offered
            .iter()
            .filter(|&&id| n.record(a, id).unwrap().is_none())
            .copied()
            .collect()
    };
    let refused = missing(h);
    assert!(!refused.is_empty());
    // Without the recount it cannot know yet what it has room for.
    if plan.recounted {
        let held = limits::charged(&h.peers[1].node, a, id(3));
        let limit = usize::try_from(plan.limit).unwrap();
        assert_eq!(held, limit.max(before), "it refused more than it must");
    }
    let mark = h.peers[1].node.waiting(a, None).unwrap();
    assert!(
        matches!(mark[..], [Waiting { signer, peer, restart: None, .. }]
            if (signer, peer) == (id(3), id(1))),
        "{mark:?}"
    );
    let cut = h.connected.take().unwrap();
    h.disconnect_edge(1, cut, t).await;

    let receipt = h.peers[0].node.leave(a, stream::request()).await.unwrap();
    h.peers[0].node.shutdown().await.unwrap();
    let fault = DiskCorruption::CorruptSyncRecord {
        audience_id: a,
        id: receipt.id,
        bytes: vec![0xff],
    };
    let path = h.peers[0].core.path.clone().unwrap();
    assert_eq!(apply_disk_corruption(&path, fault).unwrap(), 1);
    h.relimit(0, Limits::default()).await;
    // Nothing is left to offer, but the departure itself is not forgotten.
    let n = &h.peers[0].node;
    assert!(n.record(a, receipt.id).unwrap().is_none());
    assert!(!n.trust().unwrap().rights(id(1), a).reads);

    for &restart in &plan.contacts {
        if restart {
            h.relimit(1, limits).await;
        }
        h.connected = Some(h.connect_edge(1, false).await);
        let controls = Stage::Push {
            scope: SyncScope::Controls,
            complete: true,
        };
        assert_eq!(h.walked(r).await, [controls; 2]);
        let scopes = [0, 1].map(|i| {
            let trust = h.peers[i].node.trust().unwrap();
            trust.session(id(h.peers[1 - i].seed), a)
        });
        assert_eq!(scopes, [SyncScope::Controls, SyncScope::Full]);
        let n = &h.peers[1].node;
        assert!(n.record(a, receipt.id).unwrap().is_none());
        assert_eq!(n.waiting(a, None).unwrap(), mark);
        assert_eq!(missing(h), refused);
        t.observed("N", "wait", "waiting", "controlsDone", "waiting");
        let cut = h.connected.take().unwrap();
        h.disconnect_edge(1, cut, t).await;
    }
    for p in &h.peers {
        p.node.shutdown().await.unwrap();
    }
}

#[test]
fn membership_session_keeps_waiting() {
    let owned = [["N", "wait", "waiting", "controlsDone", "waiting"]];
    evidence::owning("peer-refusal", 40, &owned, |tc, t| {
        let posts = tc.draw(gs::integers::<usize>().min_value(1).max_value(6));
        let plan = Refusal {
            posts,
            limit: tc.draw(gs::integers::<u64>().max_value(u64::try_from(posts).unwrap() - 1)),
            recounted: tc.draw(gs::booleans()),
            contacts: (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(3)))
                .map(|_| tc.draw(gs::booleans()))
                .collect(),
        };
        eprintln!("peer-refusal {plan:?}");
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            refuse(&mut h, &plan, t).await;
        });
    });
}
