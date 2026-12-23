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
}

/// Every device writes the new key, and every end follows.
pub(super) const OWNED: [[&str; 5]; 9] = [
    ["N", "overtake", "low", "entries", "whole"],
    ["N", "overtake", "low", "entries", "cut"],
    ["N", "overtake", "low", "entries", "back"],
    ["N", "overtake", "high", "entries", "whole"],
    ["N", "overtake", "high", "entries", "cut"],
    ["N", "overtake", "high", "entries", "back"],
    ["N", "overtake", "third", "entries", "whole"],
    ["N", "overtake", "third", "entries", "cut"],
    ["N", "overtake", "third", "entries", "back"],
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
        end: match below(3) {
            0 => End::Whole,
            1 => End::Cut(position),
            _ => End::CutAndBack(position),
        },
    };
    let from = proof::after_blocks(changes);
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
        if matches!(plan.end, End::CutAndBack(_)) {
            self.restore(Step::Copy(w), t, totals).await;
        }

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
            End::CutAndBack(_) => "back",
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
            let who = match w {
                2 => "third",
                _ if w == low => "low",
                _ => "high",
            };
            t.observed("N", "overtake", who, "entries", end);
        }
        if matches!(plan.end, End::CutAndBack(_)) {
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

    fn resume_gate(&self) {
        gate(self, |g| {
            g.released = true;
            g.resume();
        });
    }
}
