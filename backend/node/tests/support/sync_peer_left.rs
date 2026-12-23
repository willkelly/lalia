//! A person leaves a group with posts that nobody confirmed. A proof is still
//! waiting for its page then, and an Ack is lost or late.
//!
//! The main history (`commands_loss_and_restart`) cannot reach this yet: its
//! model has no departure, and it finishes every proof before the next change.
//! Delete this history once the main one draws a departure as a command, with
//! saved work left over and an Ack held or lost.
use super::*;
use lalia_core::sync::{Leave, Receipt};
use lalia_proto::sync::pair::{Binding, Stage};
use stream::{Gate, Hold, bound, delivered, gate, release, request, synced, until};

const ROOM: Room = Group;

#[derive(Clone, Copy, Debug)]
enum Act {
    Replay,
    /// One turn of the saved work of the device that left.
    Step,
    /// Finish that work, including the proof from before.
    Finish,
    Contact,
    Restart,
}

#[derive(Debug)]
struct Plan {
    leaver: usize,
    /// Own posts covered by a proof, confirmed by an Ack, or not confirmed.
    walked: usize,
    acked: usize,
    open: usize,
    /// The Link dies with the Ack, before the person leaves.
    lost: bool,
    acts: Vec<Act>,
}

struct Left<'a> {
    h: &'a mut History,
    i: usize,
    receipt: Receipt,
    count: u64,
    /// What the waiting proof will still confirm.
    covered: u64,
    /// The session of each device before the departure.
    before: [Option<Binding>; 2],
}

impl Left<'_> {
    fn node(&self) -> &Arc<Node> {
        &self.h.peers[self.i].node
    }

    fn proof(&self) -> bool {
        let jobs = self.node().jobs(0).unwrap();
        jobs.iter()
            .any(|j| j.position.kind == JobKind::Proof && j.position.audience == Some(ROOM.a()))
    }

    async fn check(&self) {
        // The receipt stays the same while the remaining count falls.
        assert_eq!(self.node().unconfirmed(ROOM.a()).unwrap(), self.count);
        assert_eq!(
            self.node().leave(ROOM.a(), request()).await.unwrap(),
            self.receipt
        );
        assert_eq!(self.node().unconfirmed(ROOM.a()).unwrap(), self.count);
        assert!(
            !self
                .node()
                .trust()
                .unwrap()
                .rights(id(self.h.peers[self.i].seed), ROOM.a())
                .reads
        );
    }

    async fn step(&mut self, t: &mut Trace) -> bool {
        let before = self.proof();
        assert_eq!(before, self.covered != 0);
        let ran = self.node().step_due(None).await.unwrap();
        if before && !self.proof() {
            self.count -= std::mem::take(&mut self.covered);
            self.check().await;
            t.observed("N", "left", "closed", "earlierProof", "lowerCount");
        }
        ran
    }

    async fn contact(&mut self, t: &mut Trace) {
        if self.h.connected.is_some() {
            gate(self.h, |g| g.opens.cancel());
        } else {
            self.h.traffic.lock().unwrap().audience = None;
            self.h.connect().await;
        }
        synced(self.h, ROOM).await;
        // The old session carried everything. The departure has to replace it
        // by one that settles the membership and nothing else.
        let controls = Stage::Push {
            scope: SyncScope::Controls,
            complete: true,
        };
        assert_eq!(self.h.walked(ROOM).await, [controls; 2]);
        for (k, before) in self.before.into_iter().enumerate() {
            let now = bound(self.h, k, ROOM);
            assert!(now.is_some() && now != before);
        }
        let leaver = self.h.peers[self.i].seed;
        for p in &self.h.peers {
            let other = if p.seed == 1 { 2 } else { 1 };
            let trust = p.node.trust().unwrap();
            assert_eq!(trust.session(id(other), ROOM.a()), SyncScope::Controls);
            assert!(p.node.record(ROOM.a(), self.receipt.id).unwrap().is_some());
            assert!(!trust.rights(id(leaver), ROOM.a()).reads);
        }
        self.check().await;
        t.observed("N", "left", "closed", "controlsDone", "closed");
    }

    async fn act(&mut self, act: Act, t: &mut Trace) {
        match act {
            Act::Replay => {
                self.check().await;
                let other = Leave {
                    fingerprint: [8; 32],
                    ..request()
                };
                assert!(self.node().leave(ROOM.a(), other).await.is_err());
                t.observed("N", "left", "closed", "replay", "closed");
            }
            Act::Step => {
                self.step(t).await;
            }
            Act::Finish => while self.step(t).await {},
            Act::Contact => self.contact(t).await,
            Act::Restart => self.h.restart(self.i, t).await,
        }
        self.check().await;
    }
}

async fn run(h: &mut History, plan: &Plan, t: &mut Trace) {
    let mut totals = Totals::default();
    let i = plan.leaver;
    let a = ROOM.a();
    for _ in 0..plan.walked {
        h.post(i, ROOM, &mut totals).await;
    }
    let sender = h.peers[i].node.device_id();
    let mut hold = Gate::new(a, sender, Hold::Ack, None);
    hold.released = true;
    h.traffic.lock().unwrap().audience = Some(hold);
    h.connect().await;
    release(h, &SHARED).await;
    synced(h, ROOM).await;
    for _ in 0..plan.acked {
        h.post(i, ROOM, &mut totals).await;
        let hash = h.last_post(i, ROOM).0;
        delivered(&h.peers[i].node, ROOM, hash).await;
    }
    gate(h, |g| g.released = false);
    let mut open = Vec::new();
    for _ in 0..plan.open {
        h.post(i, ROOM, &mut totals).await;
        open.push(h.last_post(i, ROOM));
    }
    until(h, |g| g.late).await;
    // The other device has the first of these. Only the answer is missing.
    let first = h.peers[1 - i].node.record(a, open[0].0).unwrap();
    assert!(first.is_some());
    let unconfirmed = u64::try_from(plan.walked + plan.open).unwrap();
    let n = h.peers[i].node.clone();
    assert_eq!(n.unconfirmed(a).unwrap(), unconfirmed);
    let before = [0, 1].map(|k| bound(h, k, ROOM));
    assert!(before.iter().all(Option::is_some));
    if plan.lost {
        h.disconnect(t).await;
        assert!(!n.record(a, open[0].0).unwrap().unwrap().delivered);
    } else {
        gate(h, |g| g.opens = CancellationToken::new());
    }
    assert!(n.trust().unwrap().rights(sender, a).writes);
    let receipt = n.leave(a, request()).await.unwrap();
    assert_eq!(receipt.unconfirmed, unconfirmed);
    assert_ne!(bound(h, i, ROOM), before[i], "the old session survived");
    let mut left = Left {
        h,
        i,
        receipt,
        count: unconfirmed,
        covered: u64::try_from(plan.walked).unwrap(),
        before,
    };
    left.check().await;
    if plan.lost {
        t.observed("N", "left", "open", "leaveAfterLostAck", "closed");
    } else {
        gate(left.h, |g| {
            g.released = true;
            g.resume();
        });
        n.barrier().await.unwrap();
        left.check().await;
        t.observed("N", "left", "closed", "lateAck", "closed");
    }
    drop(n);
    for &act in &plan.acts {
        left.act(act, t).await;
    }
    if left.h.connected.is_none() {
        left.contact(t).await;
    }
    stream::settle(left.h, |h| {
        h.peers.iter().all(|p| p.node.jobs(0).unwrap().is_empty())
    })
    .await;
    left.check().await;
    assert_eq!(left.count, u64::try_from(plan.open).unwrap());
    stream::left(h, i, ROOM);
    // Everything that arrived stays readable. What did not is still counted.
    let other = &h.peers[1 - i].node;
    let accepted = other
        .observe_snapshot()
        .unwrap()
        .accepted_ids(a, 1000)
        .unwrap();
    for (hash, event) in h
        .posts
        .keys()
        .filter(|p| p.0 == ROOM)
        .map(|p| (open.iter().find(|o| o.1 == p.2).map(|o| o.0), p.2))
    {
        let stored = hash.is_none_or(|hash| other.record(a, hash).unwrap().is_some());
        assert_eq!(accepted.contains(&(sender, event)), stored);
    }
    assert!(accepted.contains(&(sender, open[0].1)));
    for p in &h.peers {
        p.node.shutdown().await.unwrap();
    }
}

const OWNED: [[&str; 5]; 5] = [
    ["N", "left", "closed", "controlsDone", "closed"],
    ["N", "left", "closed", "earlierProof", "lowerCount"],
    ["N", "left", "closed", "lateAck", "closed"],
    ["N", "left", "closed", "replay", "closed"],
    ["N", "left", "open", "leaveAfterLostAck", "closed"],
];

#[test]
fn leave_with_unconfirmed_posts() {
    evidence::owning("peer-left", 80, &OWNED, |tc, t| {
        let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
        let mut acts = Vec::new();
        for act in [Act::Replay, Act::Finish, Act::Contact] {
            acts.insert(below(acts.len() + 1), act);
        }
        for _ in 0..below(5) {
            let act = [Act::Replay, Act::Step, Act::Step, Act::Restart][below(4)];
            acts.insert(below(acts.len() + 1), act);
        }
        let plan = Plan {
            leaver: below(2),
            walked: 1 + below(4),
            acked: below(3),
            open: 1 + below(3),
            lost: tc.draw(gs::booleans()),
            acts,
        };
        eprintln!("peer-left {plan:?}");
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            run(&mut h, &plan, t).await;
        });
    });
}
