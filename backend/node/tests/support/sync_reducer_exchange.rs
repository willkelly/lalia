//! A pass owns both ends of one audience stream. Each turn hands off a
//! frame (or a Select and its page); local reads finish under that turn.
//! The expected merge is built from the union at the page read. Later
//! inclusions remain in the independent sequence scan for push.
use super::*;

struct Driver {
    walk: Walk,
    work: Work,
}

impl Driver {
    fn step(&mut self, peer: &Peer, event: Input) {
        self.work = self.walk.step(&peer.trust, event).unwrap();
    }
}

struct Batch {
    from: usize,
    rows: Vec<Row>,
}

fn scan(p: &Peer, range: Range) -> Vec<(Key, i64)> {
    let mut keys: Vec<_> = p
        .saved
        .rows
        .iter()
        .filter(|r| {
            r.set == range.set()
                && range.lower().is_none_or(|lo| lo <= r.key)
                && range.upper().is_none_or(|hi| r.key < hi)
        })
        .map(|r| (r.key, r.seq))
        .collect();
    keys.sort_unstable_by(|a, b| b.cmp(a));
    // These histories fit a single page and frame per run. The separate
    // split and limit selectors exercise the larger boundary cases.
    assert!(keys.len() < 256);
    keys
}

fn names(rows: &[(Key, i64)]) -> Vec<Key> {
    rows.iter().map(|row| row.0).collect()
}

/// The keys which this end may send in the walk. Except for membership,
/// records after its cut are left to push.
fn due(p: &Peer, set: Set, rows: &[(Key, i64)]) -> Vec<Key> {
    let cut = p.start().cut;
    let due = |&&(_, seq): &&(Key, i64)| set == Set::Membership || seq <= cut;
    rows.iter().filter(due).map(|row| row.0).collect()
}

/// L compares all it has with the keys that H names.
fn plan(ends: &[Peer; 2], set: Set, low: &[(Key, i64)], ids: &[Key]) -> VecDeque<Batch> {
    let (held, due) = (names(low), due(&ends[0], set, low));
    let union: BTreeSet<_> = held.iter().chain(ids).copied().collect();
    let mut batches = VecDeque::<Batch>::new();
    for key in union.into_iter().rev() {
        let from = match [held.contains(&key), ids.contains(&key)] {
            [true, false] if due.contains(&key) => 0,
            [false, true] => 1,
            _ => continue,
        };
        let row = ends[from].saved.rows.iter().find(|r| r.key == key).unwrap();
        // These rows fit one frame per direction, however they interleave.
        // Membership moves one record at a time.
        let open = batches
            .iter_mut()
            .find(|b| b.from == from && row.set != Set::Membership);
        if let Some(b) = open {
            b.rows.push(row.clone());
        } else {
            let rows = vec![row.clone()];
            batches.push_back(Batch { from, rows });
        }
    }
    // L sends what only it has, then asks once for the rest of the page.
    if batches.iter().all(|b| b.rows[0].set != Set::Membership) {
        batches.make_contiguous().sort_by_key(|b| b.from);
    }
    batches
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Select,
    Request,
    Records,
    Ack,
    End,
    Scope,
    Done,
    Reply,
}

struct Comparison {
    drivers: [Driver; 2],
    set: Set,
    phase: Phase,
    batches: VecDeque<Batch>,
    complete: bool,
    // Only outcomes received by the sender in this pass.
    walked: [BTreeMap<Key, Outcome>; 2],
}

impl Comparison {
    // Observe the public heads of the two walks. While End is on its
    // way L has already popped its range, but H still has that range.
    fn stage(&self) -> &'static str {
        let [l, h] = &self.drivers;
        if let Some(r) = l.walk.ranges().last().or_else(|| h.walk.ranges().last()) {
            return match r.set() {
                Set::Membership => "membership",
                Set::Keys => "control",
                Set::Entries => "entries",
            };
        }
        match (&l.work, &h.work) {
            (Work::Send(Message::Scope(_)), Work::Read) => "membership",
            (Work::Send(Message::Done { .. }), Work::Read)
            | (Work::Read, Work::Send(Message::Done { .. })) => "done",
            other => panic!("no observable walk stage: {other:?}"),
        }
    }

    fn frame(&mut self, ends: &[Peer; 2], from: usize, expected: Message) {
        let to = 1 - from;
        let Work::Send(actual) = &self.drivers[from].work else {
            panic!("expected {expected:?}, got {:?}", self.drivers[from].work)
        };
        assert_eq!(actual, &expected);
        assert!(matches!(self.drivers[to].work, Work::Read));
        let decoded = Message::decode(&actual.encode().unwrap()).unwrap();
        assert_eq!(decoded, expected);
        self.drivers[from].step(&ends[from], Input::Sent);
        self.drivers[to].step(&ends[to], Input::Frame(decoded));
    }

    fn check(&self) -> &'static str {
        let [l, h] = &self.drivers;
        let range = Range::whole(self.set);
        let pending = [range];
        let empty = matches!(self.phase, Phase::Scope | Phase::Done | Phase::Reply);
        let stack: &[Range] = if empty { &[] } else { &pending };
        assert_eq!(
            l.walk.ranges(),
            if self.phase == Phase::End {
                &[][..]
            } else {
                stack
            }
        );
        assert_eq!(h.walk.ranges(), stack);
        match self.phase {
            Phase::Select => {
                assert!(matches!(l.work,Work::Fingerprint(r) if r == range));
                assert!(matches!(h.work, Work::Read));
            }
            Phase::Request => {
                let b = &self.batches[0];
                assert_eq!(b.from, 1);
                assert!(matches!(&l.work, Work::Send(Message::Request(keys))
                    if keys.iter().copied().eq(b.rows.iter().map(|r|r.key))));
                assert!(matches!(h.work, Work::Read));
            }
            Phase::Records => {
                let b = &self.batches[0];
                assert!(
                    matches!(self.drivers[b.from].work,Work::Original(k) if k == b.rows[0].key)
                );
                assert!(matches!(self.drivers[1 - b.from].work, Work::Read));
            }
            Phase::Ack => {
                let b = &self.batches[0];
                assert!(matches!(self.drivers[b.from].work, Work::Read));
                assert!(
                    matches!(&self.drivers[1-b.from].work,Work::Send(Message::Ack(a)) if a.len()==b.rows.len())
                );
            }
            Phase::End => {
                assert!(self.batches.is_empty());
                assert!(matches!(l.work,Work::Send(Message::End(r)) if r == range));
                assert!(matches!(h.work, Work::Read));
            }
            Phase::Scope => {
                assert!(matches!(
                    l.work,
                    Work::Send(Message::Scope(SyncScope::Full))
                ));
                assert!(matches!(h.work, Work::Read));
            }
            Phase::Done => {
                assert!(
                    matches!(l.work,Work::Send(Message::Done{complete}) if complete == self.complete)
                );
                assert!(matches!(h.work, Work::Read));
                assert_eq!(self.stage(), "done");
                return self.stage();
            }
            Phase::Reply => {
                assert!(matches!(l.work, Work::Read));
                assert!(
                    matches!(h.work,Work::Send(Message::Done{complete}) if complete == self.complete)
                );
                assert_eq!(self.stage(), "done");
                return self.stage();
            }
        }
        let expected = match self.set {
            Set::Membership => "membership",
            Set::Keys => "control",
            Set::Entries => "entries",
        };
        assert_eq!(self.stage(), expected);
        self.stage()
    }

    fn settled(&mut self, t: &mut Trace) {
        match self.set {
            Set::Membership => self.phase = Phase::Scope,
            Set::Keys => {
                self.set = Set::Entries;
                self.phase = Phase::Select;
                assert_eq!(self.check(), "entries");
                t.observed("R", "stage", "control", "settled", "entries");
            }
            Set::Entries => {
                self.phase = Phase::Done;
                assert_eq!(self.check(), "done");
                t.observed("R", "stage", "entries", "settled", "done");
            }
        }
        self.check();
    }

    fn next_batch(&mut self) {
        self.phase = match self.batches.front() {
            None => Phase::End,
            Some(b) if b.from == 1 => Phase::Request,
            Some(_) => Phase::Records,
        };
        self.check();
    }

    fn select(&mut self, ends: &[Peer; 2], t: &mut Trace) {
        let r = Range::whole(self.set);
        let rows = ends.each_ref().map(|p| scan(p, r));
        let keys = rows.each_ref().map(|v| names(v));
        let [local, remote] = keys.each_ref().map(|v| summary(v));
        self.drivers[0].step(&ends[0], Input::Fingerprint(local));
        self.frame(ends, 0, Message::Select(r, local));
        let high = &mut self.drivers[1];
        assert!(matches!(high.work, Work::Fingerprint(x) if x == r));
        high.step(&ends[1], Input::Fingerprint(remote));
        if keys[0] == keys[1] {
            self.frame(ends, 1, Message::Equal);
            self.settled(t);
            t.observed("R", "select", "pending", "equal", "settled");
            return;
        }
        assert!(matches!(high.work, Work::Keys(x,None) if x == r));
        let [low_rows, high_rows] = rows;
        let ids = due(&ends[1], self.set, &high_rows);
        high.step(&ends[1], Input::Keys(high_rows));
        if self.set == Set::Membership {
            for &key in &keys[1] {
                assert!(matches!(high.work,Work::Original(k) if k == key));
                let row = ends[1]
                    .saved
                    .witnesses()
                    .find(|row| row.key == key)
                    .unwrap();
                high.step(&ends[1], Input::Original(Some(row.env.clone())));
            }
        }
        self.frame(ends, 1, Message::Ids(ids.clone()));
        let low = &mut self.drivers[0];
        assert!(matches!(low.work, Work::Keys(x,None) if x == r));
        if ids.len() <= 1 {
            t.observed(
                "R",
                "select",
                "pending",
                if ids.is_empty() {
                    "unequalZero"
                } else {
                    "unequalOne"
                },
                "ids",
            );
        }
        self.batches = plan(ends, self.set, &low_rows, &ids);
        low.step(&ends[0], Input::Keys(low_rows));
        self.next_batch();
        if let Some(&common) = keys[0].first()
            && ids.first() == Some(&common)
            && let Some(batch) = self.batches.front()
        {
            // Unequal pages with a common maximum. The next load or
            // request must skip it and match the first difference.
            assert!(batch.rows[0].key < common);
            t.observed("R", "merge", "comparing", "common", "comparing");
        }
    }

    fn records(&mut self, ends: &mut [Peer; 2], t: &mut Trace) {
        let b = &self.batches[0];
        let from = b.from;
        let to = 1 - from;
        let sender = &mut self.drivers[from];
        for r in &b.rows {
            assert!(matches!(sender.work, Work::Original(k) if k == r.key));
            sender.step(&ends[from], Input::Original(Some(r.env.clone())));
        }
        let Work::Send(Message::Records(expected)) = &sender.work else {
            panic!("expected originals in one batch");
        };
        assert_eq!(expected.records().len(), b.rows.len());
        for (env, row) in expected.records().iter().zip(&b.rows) {
            assert_eq!(env.as_bytes(), row.env.as_bytes());
        }
        let expected = expected.clone();
        self.frame(ends, from, Message::Records(expected.clone()));
        let receiver = &mut self.drivers[to];
        let Work::Commit(incoming) = &receiver.work else {
            panic!("expected a commit")
        };
        assert_eq!(incoming.membership, self.set == Set::Membership);
        assert_eq!(incoming.batch, expected);
        let p = &mut ends[to];
        let rows = &mut self.batches[0].rows;
        // Resolve against the receiver's facts at commit, even if the
        // sender read the page before room became available.
        p.saved.outcomes(rows);
        let session = p.start().binding.id;
        p.saved.receive(&mut p.trust, rows, session);
        let outcomes: Vec<_> = rows.iter().map(|r| r.outcome).collect();
        self.complete &= !outcomes.contains(&Outcome::RefusedCap);
        receiver.step(p, Input::Committed(outcomes));
        self.phase = Phase::Ack;
        self.check();
        if from == 0 {
            t.observed("R", "merge", "comparing", "localOnly", "sending");
        }
    }

    fn ack(&mut self, ends: &[Peer; 2], t: &mut Trace) {
        let b = self.batches.pop_front().unwrap();
        let acks = b
            .rows
            .iter()
            .map(|r| Ack {
                id: record_id(&r.env),
                outcome: r.outcome,
            })
            .collect();
        let Work::Send(Message::Ack(observed)) = &self.drivers[1 - b.from].work else {
            panic!("missing outcomes");
        };
        let observed = observed.clone();
        self.frame(ends, 1 - b.from, Message::Ack(acks));
        if self.set == Set::Membership {
            // Only L adds a witness. If H's common witness is below it,
            // L must re-read that suffix after the outcome because the
            // register could have changed during the handoff.
            assert_eq!((b.from, b.rows.len()), (0, 1));
            let before = b.rows[0].key;
            let r = Range::whole(Set::Membership);
            let suffix: Vec<_> = scan(&ends[0], r)
                .into_iter()
                .filter(|&(k, _)| k < before)
                .collect();
            if !suffix.is_empty() {
                let l = &mut self.drivers[0];
                assert!(matches!(l.work, Work::Keys(range, Some(k)) if range == r && k == before));
                l.step(&ends[0], Input::Keys(suffix));
            }
        }
        self.next_batch();
        let mut stored = false;
        let mut refused = false;
        assert_eq!(observed.len(), b.rows.len());
        for (r, ack) in b.rows.into_iter().zip(observed) {
            assert_eq!((ack.id, ack.outcome), (r.key.id(), r.outcome));
            assert!(self.walked[b.from].insert(r.key, ack.outcome).is_none());
            match ack.outcome {
                Outcome::Stored => stored = true,
                Outcome::RefusedCap => refused = true,
                Outcome::Superseded => panic!("unexpected walk outcome"),
            }
        }
        if b.from == 0 {
            assert!(stored && !refused);
            t.observed("R", "merge", "sending", "stored", "comparing");
        } else {
            if stored {
                t.observed("R", "merge", "requesting", "record", "comparing");
            }
            if refused {
                t.observed("R", "merge", "requesting", "recordRefusedHere", "comparing");
            }
        }
    }

    fn advance(&mut self, ends: &mut [Peer; 2], t: &mut Trace) {
        self.check();
        match self.phase {
            Phase::Select => self.select(ends, t),
            Phase::Request => {
                let keys = self.batches[0].rows.iter().map(|r| r.key).collect();
                self.frame(ends, 0, Message::Request(keys));
                self.phase = Phase::Records;
                self.check();
                t.observed("R", "merge", "comparing", "remoteOnly", "requesting");
            }
            Phase::Records => self.records(ends, t),
            Phase::Ack => self.ack(ends, t),
            Phase::End => {
                self.frame(ends, 0, Message::End(Range::whole(self.set)));
                self.settled(t);
                t.observed("R", "select", "ids", "end", "settled");
                t.observed("R", "round", "waiting", "allSettled", "complete");
            }
            Phase::Scope => {
                for from in 0..2 {
                    self.frame(ends, from, Message::Scope(SyncScope::Full));
                }
                self.set = Set::Keys;
                self.phase = Phase::Select;
                assert_eq!(self.check(), "control");
                t.observed("R", "stage", "membership", "mutualFull", "control");
            }
            Phase::Done => {
                self.frame(
                    ends,
                    0,
                    Message::Done {
                        complete: self.complete,
                    },
                );
                self.phase = Phase::Reply;
                self.check();
                t.observed("R", "done", "waiting", "hReceived", "waiting");
            }
            Phase::Reply => self.frame(
                ends,
                1,
                Message::Done {
                    complete: self.complete,
                },
            ),
        }
    }
}

struct Live {
    senders: [End; 2],
    flights: [Option<Flight>; 2],
    acks: [Option<Vec<Ack>>; 2],
    complete: [bool; 2],
    walked: [BTreeMap<Key, Outcome>; 2],
}

impl Live {
    fn ready(&self, ends: &[Peer; 2], turns: &mut Vec<Turn>) {
        for (i, s) in self.senders.iter().enumerate() {
            if self.acks[i].is_some() {
                // The opposite direction may already have written a
                // Records frame before handing off this Ack.
                if self.flights[1 - i].is_none() || self.acks[1 - i].is_some() {
                    turns.push(Turn::Ack(i));
                }
            } else if self.flights[i].is_some() {
                turns.push(Turn::Answer(i));
            } else if self.acks[1 - i].is_none() && s.cursor < ends[i].saved.high() {
                // Don't overtake our answer on this direction of the stream.
                turns.push(Turn::Scan(i));
            }
        }
    }

    fn check(&self, ends: &[Peer; 2]) -> &'static str {
        for (i, s) in self.senders.iter().enumerate() {
            let p = &ends[i];
            let start = p.start();
            assert_eq!(s.session, start.binding.id);
            assert_eq!(
                p.pair().state(),
                State::Open(
                    start,
                    Stage::Push {
                        scope: SyncScope::Full,
                        complete: self.complete[i]
                    }
                )
            );
            assert_eq!(p.pair().in_sync(&p.k, &p.trust), self.complete[i]);
            assert_eq!(s.push.ready(), self.flights[i].is_none());
            assert_eq!(s.push.cursor(), s.cursor);
            assert!((start.cut..=p.saved.high()).contains(&s.cursor));
        }
        Self::stage(&ends[0])
    }

    fn stage(p: &Peer) -> &'static str {
        match p.pair().state() {
            State::Open(_, Stage::Push { complete: true, .. }) => "push",
            State::Open(
                _,
                Stage::Push {
                    complete: false, ..
                },
            ) => "incomplete",
            state => panic!("expected push, got {state:?}"),
        }
    }

    fn outcome(&mut self, p: &mut Peer, refused: bool, t: &mut Trace) {
        let i = p.local;
        let before = Self::stage(p);
        let start = p.start();
        if refused {
            assert!(p.step(Event::Refused(start.binding)).is_empty());
            self.complete[i] = false;
        }
        assert_eq!(
            p.pair().state(),
            State::Open(
                start,
                Stage::Push {
                    scope: SyncScope::Full,
                    complete: self.complete[i]
                }
            )
        );
        if refused {
            t.observed(
                "R",
                "stage",
                before,
                if before == "push" {
                    "capRefusal"
                } else {
                    "repeatRefusal"
                },
                Self::stage(p),
            );
        }
    }

    fn transfer(&mut self, ends: &mut [Peer; 2], turn: Turn, t: &mut Trace) {
        self.check(ends);
        match turn {
            Turn::Scan(i) => {
                let p = &ends[i];
                assert!(self.flights[i].is_none());
                let flight = self.senders[i].send(&p.saved.rows, p.saved.high(), t);
                if let Some(f) = &flight {
                    for row in &f.sent {
                        assert!(row.seq > p.start().cut);
                        if let Some(&outcome) = self.walked[i].get(&row.key) {
                            // Only the walk of the membership is live.
                            assert_eq!((row.set, outcome), (Set::Membership, Outcome::Stored));
                            t.observed("R", "push", "ready", "postCutWalkStored", "outstanding");
                        }
                    }
                }
                self.flights[i] = flight;
            }
            Turn::Answer(i) => {
                let j = 1 - i;
                let p = &mut ends[j];
                let busy = self.flights[j].is_some();
                let before = self.senders[j].push.cursor();
                if busy {
                    assert!(!self.senders[j].push.ready());
                }
                let flight = self.flights[i].as_mut().unwrap();
                p.saved.outcomes(&mut flight.sent);
                for row in &flight.sent {
                    if let Some(previous) = self.walked[i].get(&row.key) {
                        assert_eq!(*previous, row.outcome, "room must start a successor");
                    }
                }
                let session = p.start().binding.id;
                let mut staged = p.trust.clone();
                let acks = self.senders[j].answer(&p.trust, flight, |rows| {
                    p.saved.receive(&mut staged, rows, session);
                });
                p.trust = staged;
                let refused = acks.iter().any(|a| a.outcome == Outcome::RefusedCap);
                self.acks[i] = Some(acks);
                if busy {
                    assert!(!self.senders[j].push.ready());
                    assert_eq!(self.senders[j].push.cursor(), before);
                    t.observed("R", "push", "outstanding", "answerPriority", "outstanding");
                }
                self.outcome(p, refused, t);
            }
            Turn::Ack(i) => {
                let p = &mut ends[i];
                let f = self.flights[i].take().unwrap();
                let acks = self.acks[i].take().unwrap();
                let refused = acks.iter().any(|a| a.outcome == Outcome::RefusedCap);
                let before = Self::stage(p);
                let fresh = before == "incomplete"
                    && !refused
                    && f.sent.iter().all(|r| !self.walked[i].contains_key(&r.key));
                self.senders[i].settle(&p.k, &p.trust, f, &acks, t);
                self.outcome(p, refused, t);
                if fresh {
                    assert!(!p.pair().in_sync(&p.k, &p.trust));
                    t.observed("R", "stage", before, "freshStored", Self::stage(p));
                }
            }
            _ => unreachable!(),
        }
        self.check(ends);
    }
}

enum Mode {
    Walking(Box<Comparison>),
    Pushing(Box<Live>),
}

pub(super) struct Pass {
    starts: [Start; 2],
    mode: Mode,
}

impl Pass {
    pub(super) fn begin(ends: &[Peer; 2], t: &mut Trace) -> Self {
        let starts = ends.each_ref().map(Peer::start);
        let a = ends[0].a;
        assert_eq!(a, ends[1].a);
        let (audience, set) = if a.is_group_dm_id() {
            ("groupDM", Set::Membership)
        } else if a.is_direct_dm_id() {
            ("directDM", Set::Membership)
        } else if a.is_personal_id() {
            ("personal", Set::Keys)
        } else {
            assert!(a.is_channel_id());
            ("channel", Set::Keys)
        };
        let drivers = std::array::from_fn(|i| {
            let p = &ends[i];
            assert_eq!(p.pair().state(), State::Open(starts[i], Stage::Walking));
            let (walk, work) = Walk::begin(starts[i], &p.k, &p.trust).unwrap();
            assert_eq!(walk.ranges(), [Range::whole(set)]);
            Driver { walk, work }
        });
        let pass = Self {
            starts,
            mode: Mode::Walking(Box::new(Comparison {
                drivers,
                set,
                phase: Phase::Select,
                batches: VecDeque::new(),
                complete: true,
                walked: Default::default(),
            })),
        };
        let stage = pass.stage(ends);
        assert_eq!(
            stage,
            if set == Set::Membership {
                "membership"
            } else {
                "control"
            }
        );
        t.observed("R", "stage", "start", audience, stage);
        pass
    }

    pub(super) fn stage(&self, ends: &[Peer; 2]) -> &'static str {
        assert_eq!(self.starts, ends.each_ref().map(Peer::start));
        match &self.mode {
            Mode::Walking(w) => {
                for p in ends {
                    assert_eq!(
                        p.pair().state(),
                        State::Open(self.starts[p.local], Stage::Walking)
                    );
                    assert!(!p.pair().in_sync(&p.k, &p.trust));
                }
                w.check()
            }
            Mode::Pushing(live) => live.check(ends),
        }
    }

    pub(super) fn ready(&self, ends: &[Peer; 2], turns: &mut Vec<Turn>) {
        match &self.mode {
            Mode::Walking(_) => turns.push(Turn::Walk),
            Mode::Pushing(live) => live.ready(ends, turns),
        }
    }

    pub(super) fn caught_up(&self, i: usize, high: i64) -> bool {
        matches!(&self.mode, Mode::Pushing(live)
            if live.senders[i].push.ready() && live.senders[i].push.cursor()==high)
    }

    pub(super) fn check_commit(&self, i: usize, row: &Row) {
        let Mode::Pushing(live) = &self.mode else {
            unreachable!()
        };
        let s = &live.senders[i];
        assert_eq!(s.session, self.starts[i].binding.id);
        assert!(s.push.ready());
        assert_eq!(s.push.cursor() + 1, row.seq);
        assert!(s.push.due(row.origin, row.set));
    }

    pub(super) fn converged(&self, ends: &[Peer; 2]) {
        assert_eq!(self.stage(ends), "push");
        let Mode::Pushing(live) = &self.mode else {
            unreachable!()
        };
        for (i, s) in live.senders.iter().enumerate() {
            assert!(s.push.ready() && live.acks[i].is_none());
            assert_eq!(s.cursor, ends[i].saved.high());
            assert!(live.complete[i]);
        }
    }

    // L applies its Done through the ordinary start rule: a latched
    // restart can retire this very pass and open a successor.
    pub(super) fn deliver(
        &mut self,
        ends: &mut [Peer; 2],
        turn: Turn,
        t: &mut Trace,
    ) -> Option<Event> {
        self.stage(ends);
        let w = match &mut self.mode {
            Mode::Pushing(live) => {
                live.transfer(ends, turn, t);
                return None;
            }
            Mode::Walking(w) => w,
        };
        assert!(matches!(turn, Turn::Walk));
        let finishing = w.phase == Phase::Reply;
        w.advance(ends, t);
        if !finishing {
            return None;
        }
        let complete = w.complete;
        let senders = std::array::from_fn(|i| {
            let start = self.starts[i];
            let Work::Complete(c) = std::mem::replace(&mut w.drivers[i].work, Work::Read) else {
                panic!("missing Done completion")
            };
            assert_eq!(c.scope, SyncScope::Full);
            assert_eq!(c.complete, complete);
            assert_eq!(c.clean_through, complete.then_some(start.observed));
            // Only relayed records can be refused under this head.
            let reader = ends[i].remote != DEVICES[2];
            assert_eq!(
                ends[i].trust.rights(ends[i].remote, ends[i].a).reads,
                reader
            );
            assert_eq!(c.full_cut, reader.then_some(start.cut));
            assert!(c.push.ready());
            assert_eq!(c.push.cursor(), start.cut);
            if !complete && w.walked[i].values().any(|&o| o == Outcome::RefusedCap) {
                t.observed("R", "qualify", "undecided", "relayOnlyReader", "proof");
            }
            End {
                session: start.binding.id,
                push: c.push,
                cursor: start.cut,
                local: ends[i].device,
                full: true,
                reader,
            }
        });
        let walked = std::mem::take(&mut w.walked);
        self.mode = Mode::Pushing(Box::new(Live {
            senders,
            flights: Default::default(),
            acks: Default::default(),
            complete: [complete; 2],
            walked,
        }));
        if complete {
            ends[0].saved.waiting = false;
        }
        let events = self
            .starts
            .map(|s| Event::Done(s.binding, SyncScope::Full, complete));
        assert!(ends[1].step(events[1]).is_empty());
        assert_eq!(ends[1].pair().in_sync(&ends[1].k, &ends[1].trust), complete);
        Some(events[0])
    }
}
