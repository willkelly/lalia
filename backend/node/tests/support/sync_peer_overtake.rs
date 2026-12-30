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
    /// The same, but it stays and signs the wraps again. If true, its disk is
    /// full for a while when it first wants to.
    DamagedAndShared(bool),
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
            _ => End::DamagedAndShared(coin()),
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

/// A short history that reaches this row for certain. In the long histories
/// chance alone brings some rows together, and often too late.
pub(super) fn on_purpose(
    row: [&'static str; 5],
    tc: &hegel::TestCase,
    t: &mut Trace,
    totals: &mut Seen,
) {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let coin = || tc.draw(gs::booleans());
    let low = usize::from(id(2) < id(1));
    let position = below(lalia_proto::link::MAX_SENT_FRAME_BYTES);
    let [_, _, who, what, end] = row;
    let mut changes = Vec::new();
    let writer = match who {
        "third" => {
            changes.push(Change::AddPeer(below(2), 3_600_000));
            2
        }
        "low" => low,
        _ => 1 - low,
    };
    for _ in 0..below(6) {
        changes.push(match below(4) {
            0 => Change::Link,
            1 => Change::Work(below(2)),
            _ => Change::Post(below(2), CHANNELS[below(2)]),
        });
    }
    changes.push(Change::Overtake(Overtake {
        writer,
        room: CHANNELS[below(2)],
        old: [coin(), coin(), coin()],
        lost: [4, 5][below(2)],
        sender: low,
        hold: Hold::Select(Set::Entries),
        end: match (what, end) {
            ("damaged", "back") => End::DamagedAndBack,
            ("damaged", _) => End::DamagedAndShared(coin()),
            (_, "whole") => End::Whole,
            (_, "cut") => End::Cut(position),
            _ => End::CutAndBack(position),
        },
    }));
    let (first, early, plan) = (below(2), coin(), live::draw(tc));
    eprintln!("peer-overtake {row:?} first={first} early={early} {changes:?}");
    eprintln!("peer-live {plan:?}");
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut history = History::new(dir.path(), [3_600_000; 2], early).await;
        history.features.draw(tc);
        history.run(&changes, &plan, first, t, totals).await;
        totals.add(&history.features.seen);
    });
    first::step("overtake", 0, None, format_args!("check {row:?}"));
    assert!(t.rows().any(|&seen| seen == row), "never reached {row:?}");
    totals.count(row.join(" "));
}

impl Overtake {
    pub(super) fn within(self, room: Room) -> Self {
        Self { room, ..self }
    }

    /// The writer whose jobs the test has to run one by one.
    pub(super) fn paged(self) -> Option<usize> {
        let damaged = matches!(self.end, End::DamagedAndBack | End::DamagedAndShared(_));
        damaged.then_some(self.writer)
    }

    // The third device writes every second time, if there is one.
    /// Without the third device one of the other two takes its place.
    pub(super) fn settle_writer(&mut self, third: bool) {
        self.writer = if third {
            self.writer.min(2)
        } else {
            self.writer % 2
        };
    }
}

impl History {
    /// A full device refuses the wraps of a revoked writer. Another writer has
    /// then given the key to whoever still reads, before the entry came.
    fn replaced(&self, p: &Peer, r: Room, w: Wrap) -> bool {
        let m = self.newest();
        let mut wraps = self
            .originals
            .iter()
            .filter_map(|(k, o)| Some((k, o.wrap?)));
        self.refuses(p, w.by)
            && (!m.readers(r).eligible.contains(&id(w.to))
                || wraps.any(|(&(room, hash), by)| {
                    (room, by.key, by.to) == (r, w.key, w.to)
                        && m.writes(r, by.by)
                        && p.node.record(r.a(), hash).unwrap().is_some()
                }))
    }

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
                                || self.replaced(p, r, w)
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
        totals: &mut Seen,
    ) {
        let up = self.connected.is_some();
        if !up {
            self.connect().await;
        }
        let r = plan.room;
        let w = plan.writer;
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
        self.finish(&self.everyone()).await;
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
        if matches!(plan.end, End::DamagedAndBack | End::DamagedAndShared(_)) {
            self.post(w, r, totals).await;
            assert_ne!(
                self.last_post(w, r).2,
                old,
                "the lost reader must end the key"
            );
            let full = plan.end == End::DamagedAndShared(true);
            self.damaged_wraps(w, r, back, full, totals).await;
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
    async fn damaged_wraps(
        &mut self,
        w: usize,
        r: Room,
        back: bool,
        mut full: bool,
        totals: &mut Seen,
    ) {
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
            if waits && std::mem::take(&mut full) {
                self.full_disk(w, r).await;
                totals.count(TIMED_SHARE);
                continue;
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

    /// The chat is closed, and the disk is full until nothing moves any more.
    /// Then there is room again, but nobody writes and every Link stays up.
    /// Only the timer is left to bring the work back.
    pub(super) async fn full_disk(&mut self, w: usize, r: Room) {
        self.peers[w].fail(0, disk::BROKEN);
        let goal = Goal {
            run: &[w],
            leaves: &[],
            all: false,
        };
        assert!(!self.run_out(goal).await, "the disk stopped nothing");
        // The store of files clears up in real time. What it saves on the
        // good disk would show that the disk works.
        self.peers[w].node.files_rest().await.unwrap();
        self.peers[w].mend();
        let before = self.work_done();
        assert!(!self.run_out(goal).await);
        assert_eq!(self.work_done(), before, "a try before its time");
        let p = &self.peers[w];
        assert!(!p.node.inclusion_page(r.a(), 0, 1).unwrap().1);
        assert!(self.shares(w, r));
        let mark = p.mark();
        let due = p.route.due();
        p.route
            .advance(due.unwrap_or_else(|| panic!("no timer{}", self.state())));
        self.quiet().await;
        self.peers[w].released("timer", mark);
    }

    pub(super) fn shares(&self, i: usize, r: Room) -> bool {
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
        totals: &mut Seen,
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
            End::CutAndBack(_) | End::DamagedAndBack | End::DamagedAndShared(_) => "back",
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
        self.absorb();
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
