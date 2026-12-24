//! A new key and its first post during a walk (sync-3c §12). The walk has
//! compared the keys and has yet to compare the posts. The session can end
//! right after it, and the writer can then go back to an older copy.
use super::*;
use lalia_proto::sync::{Message, Set};
use restore::Step;
use stream::{Gate, Hold, gate, stalled, until};

#[derive(Clone, Copy, Debug)]
pub(super) struct Overtake {
    writer: usize,
    room: Room,
    /// Whose old posts the two ends still have to exchange. The writer has
    /// one in any case.
    old: [bool; 3],
    lost: u8,
    sender: usize,
    hold: Hold,
    end: End,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum End {
    Whole,
    /// Cut the Link after the walk and before the first push. The number is
    /// a position in the Done frame.
    Cut(usize),
    CutAndBack(usize),
    /// The writer posts without a Link, and its disk then damages every wrap
    /// of the new key. It meets the others and goes back to an older copy.
    DamagedAndBack,
    /// The same, but it stays and signs the wraps again.
    DamagedAndShared,
}

/// Every device writes the new key, and every end follows.
pub(super) const OWNED: [[&str; 5]; 15] = [
    ["N", "overtake", "low", "entries", "whole"],
    ["N", "overtake", "low", "entries", "cut"],
    ["N", "overtake", "low", "entries", "back"],
    ["N", "overtake", "high", "entries", "whole"],
    ["N", "overtake", "high", "entries", "cut"],
    ["N", "overtake", "high", "entries", "back"],
    ["N", "overtake", "third", "entries", "whole"],
    ["N", "overtake", "third", "entries", "cut"],
    ["N", "overtake", "third", "entries", "back"],
    ["N", "overtake", "low", "damaged", "back"],
    ["N", "overtake", "low", "damaged", "shared"],
    ["N", "overtake", "high", "damaged", "back"],
    ["N", "overtake", "high", "damaged", "shared"],
    ["N", "overtake", "third", "damaged", "back"],
    ["N", "overtake", "third", "damaged", "shared"],
];

pub(super) fn draw(changes: &mut Vec<Change>, tc: &hegel::TestCase) {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let coin = || tc.draw(gs::booleans());
    let low = usize::from(id(2) < id(1));
    let position = below(lalia_proto::link::MAX_SENT_FRAME_BYTES);
    let (sender, hold) = match below(8) {
        0 | 1 => (below(2), Hold::Walk(below(8))),
        2 => (low, Hold::Select(Set::Keys)),
        _ => (low, Hold::Select(Set::Entries)),
    };
    let overtake = Overtake {
        writer: below(4),
        room: CHANNELS[below(2)],
        old: [coin(), coin(), coin()],
        lost: [4, 5][below(2)],
        sender,
        hold,
        end: match below(5) {
            0 => End::Whole,
            1 => End::Cut(position),
            2 => End::CutAndBack(position),
            3 => End::DamagedAndBack,
            _ => End::DamagedAndShared,
        },
    };
    let mut from = proof::after_blocks(changes);
    // A third writer has to be there already, or another one takes its place.
    if overtake.writer >= 2
        && let Some(joins) = changes
            .iter()
            .position(|c| matches!(c, Change::AddPeer(..)))
    {
        from = from.max(joins + 1);
    }
    let at = from + below(changes.len() - from + 1);
    changes.insert(at, Change::Overtake(overtake));
}

impl History {
    /// Whoever has an entry got every wrap of its key first that the sender
    /// had saved before that entry.
    pub(super) fn check_order(&self) {
        for (p, r) in self.peers.iter().flat_map(|p| ROOMS.map(|r| (p, r))) {
            let (_, _, rows) = p.node.inclusion_page(r.a(), 0, 1000).unwrap();
            for q in self.peers.iter().filter(|q| q.seed != p.seed) {
                let (_, _, sent) = q.node.inclusion_page(r.a(), 0, 1000).unwrap();
                let entries = rows.iter().filter(|row| {
                    row.set == Set::Entries && row.origin.is_some_and(|s| s.peer == id(q.seed))
                });
                for row in entries {
                    let hash = row.key.id();
                    let Some(there) = sent.iter().find(|s| s.key == row.key) else {
                        continue;
                    };
                    // It left the sender's log and got a new place there.
                    if there.origin.is_some_and(|s| s.peer == id(p.seed))
                        || self.restored.lost(q.seed, r, hash)
                        || self.removed.contains_key(&(q.seed, r, hash))
                        || self.credit.repaired(q.seed, r, hash).is_some()
                    {
                        continue;
                    }
                    let entry = p.node.record(r.a(), hash).unwrap().unwrap();
                    for before in sent.iter().take_while(|s| s.sequence < there.sequence) {
                        let wrap = before.key.id();
                        let Some(w) = self.originals.get(&(r, wrap)).and_then(|o| o.wrap) else {
                            continue;
                        };
                        let damaged = self
                            .damaged
                            .as_ref()
                            .is_some_and(|d| (d.local, d.room, d.wrap) == (p.seed, r, wrap));
                        assert!(
                            Some(self.keys[&(r, w.key)]) != entry.key_id
                                || damaged
                                || p.node.record(r.a(), wrap).unwrap().is_some(),
                            "entry before its key: at={} from={} room={r:?} {hash:?} needs {w:?}",
                            p.seed,
                            q.seed
                        );
                    }
                }
            }
        }
    }

    pub(super) async fn overtake(
        &mut self,
        plan: Overtake,
        first: usize,
        t: &mut Trace,
        totals: &mut Totals,
    ) {
        let up = self.connected.is_some();
        if !up {
            self.connect().await;
        }
        let r = plan.room;
        // The third device writes every second time, if there is one.
        let w = if self.peers.len() == 3 {
            plan.writer.min(2)
        } else {
            plan.writer % 2
        };
        if !self.head.listed(plan.lost) {
            self.roster(0, plan.lost).await;
        }
        self.drain(first).await;
        self.disconnect(t).await;
        // The old post is the last thing this writer saves before the walk.
        // A third writer has it on neither end, so the hub adds one.
        for i in (0..self.peers.len()).filter(|&i| i != w) {
            if plan.old[i] || (w == 2 && i == 0) {
                self.post(i, r, totals).await;
            }
        }
        self.post(w, r, totals).await;
        let old = self.last_post(w, r).2;
        // Every key that this reader could open is over.
        self.service(self.head.next().with(plan.lost, Missing))
            .await;
        for i in 0..self.peers.len() {
            while self.step(i).await {}
        }
        let back = matches!(plan.end, End::CutAndBack(_) | End::DamagedAndBack);
        if back {
            self.restore(Step::Copy(w), t, totals).await;
        }
        let low = usize::from(id(2) < id(1));
        let who = match w {
            2 => "third",
            _ if w == low => "low",
            _ => "high",
        };
        if matches!(plan.end, End::DamagedAndBack | End::DamagedAndShared) {
            self.post(w, r, totals).await;
            assert_ne!(
                self.last_post(w, r).2,
                old,
                "the lost reader must end the key"
            );
            self.damaged_wraps(w, r, back).await;
            let end = if back { "back" } else { "shared" };
            t.observed("N", "overtake", who, "damaged", end);
        } else {
            self.crossing(&plan, w, old, who, t, totals).await;
        }
        if back {
            self.restore(Step::PutBack(w), t, totals).await;
        }
        if up != self.connected.is_some() {
            if up {
                self.connect().await;
            } else {
                self.disconnect(t).await;
            }
        }
    }

    /// No device may get the post of a key whose wraps the writer has lost.
    /// Its chat waits until the writer has signed them again.
    async fn damaged_wraps(&mut self, w: usize, r: Room, back: bool) {
        let a = r.a();
        let (post, _, key) = self.last_post(w, r);
        let wraps: Vec<_> = self
            .originals
            .iter()
            .filter(|((room, _), o)| *room == r && o.wrap.is_some_and(|x| x.key == key))
            .map(|(&(_, hash), _)| hash)
            .collect();
        for &hash in &wraps {
            self.peers[w].node.shutdown().await.unwrap();
            let fault = DiskCorruption::CorruptSyncRecord {
                audience_id: a,
                id: hash,
                bytes: vec![0xff],
            };
            self.reopen(w, Some(fault)).await;
            self.quiet.unread.insert((self.peers[w].seed, r, hash));
        }
        self.connect().await;
        let mut progress = Moves::new(self.peers.iter().map(|p| &p.node));
        let mut lost = BTreeSet::new();
        loop {
            progress.seen();
            for p in self.peers.iter().filter(|p| usize::from(p.seed) != w + 1) {
                let opens = self.originals.iter().any(|((room, hash), o)| {
                    let own = o.wrap.is_some_and(|x| (x.key, x.to) == (key, p.seed));
                    *room == r && own && p.node.record(a, *hash).unwrap().is_some()
                });
                assert!(
                    opens || p.node.record(a, post).unwrap().is_none(),
                    "peer {} has {post:?} without its key",
                    p.seed
                );
            }
            let node = &self.peers[w].node;
            let waits = !node.inclusion_page(a, 0, 1).unwrap().1;
            if back && waits {
                self.quiet.unread.clear();
                return;
            }
            for &hash in &wraps {
                let p = &mut self.peers[w];
                let row = p.node.record(a, hash).unwrap().unwrap();
                assert_eq!(row.damage.is_some(), row.sequence.is_none());
                // The backup replaces the whole file, with all its gaps.
                if !back && row.damage.is_some() && lost.insert(hash) {
                    p.model.saved.remove(&(r, hash));
                    let seed = p.seed;
                    self.quiet.unread.remove(&(seed, r, hash));
                    self.hole(seed, r, hash);
                }
            }
            if waits {
                // Only this job can open the chat again.
                while self.shares(w, r) {
                    assert!(self.step(w).await);
                }
                continue;
            }
            // Without the wait the post goes out and fails the check above.
            if !back && lost.len() == wraps.len() && !self.shares(w, r) {
                break;
            }
            progress.changed().await;
        }
        for hash in lost {
            self.originals.remove(&(r, hash)).unwrap();
        }
    }

    fn shares(&self, i: usize, r: Room) -> bool {
        let jobs = self.peers[i].node.jobs(0).unwrap();
        jobs.iter()
            .any(|j| (j.position.kind, j.position.audience) == (JobKind::Share, Some(r.a())))
    }

    async fn crossing(
        &mut self,
        plan: &Overtake,
        w: usize,
        old: Key,
        who: &'static str,
        t: &mut Trace,
        totals: &mut Totals,
    ) {
        let r = plan.room;
        let sender = self.peers[plan.sender].node.device_id();
        self.traffic.lock().unwrap().audience = Some(Gate::new(r.a(), sender, plan.hold, None));
        self.connect().await;
        stream::release(self, &[r]).await;
        let held = stalled(self, plan.sender, r).await;
        self.post(w, r, totals).await;
        let (hash, _, key) = self.last_post(w, r);
        assert_ne!(key, old, "the lost reader must end the key");
        if w == 2 {
            let hub = &self.peers[0].node;
            let mut progress = Moves::new([hub]);
            while hub.record(r.a(), hash).unwrap().is_none() {
                progress.changed().await;
            }
        }
        let low = usize::from(id(2) < id(1));
        let frame = gate(self, |g| g.held.clone());
        let frame = frame.map(|(bytes, _)| Message::decode(&bytes).unwrap());
        // The answer to Done is the last frame of a walk.
        let over = !held || (plan.sender != low && matches!(frame, Some(Message::Done { .. })));
        let end = match plan.end {
            End::Whole => "whole",
            End::Cut(_) => "cut",
            _ => "back",
        };
        if let End::Cut(position) | End::CutAndBack(position) = plan.end {
            if !over {
                let reader = self.peers[1 - low].node.device_id();
                let done =
                    self.traffic
                        .lock()
                        .unwrap()
                        .delay(reader, r.a(), link::Reply::Done, position);
                self.resume_gate();
                done.arrived.cancelled().await;
            }
            self.disconnect(t).await;
        } else {
            self.resume_gate();
            until(self, |g| g.held.is_none()).await;
        }
        self.traffic.lock().unwrap().audience = None;
        self.check_order();
        if let Some(Message::Select(range, _)) = frame
            && range.set() == Set::Entries
        {
            t.observed("N", "overtake", who, "entries", end);
        }
    }

    fn resume_gate(&self) {
        gate(self, |g| {
            g.released = true;
            g.resume();
        });
    }
}
