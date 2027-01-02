//! Reach each way an own entry can keep or miss its delivery credit. The
//! schedule arranges the cause on purpose and reads the real saved flag on
//! both sides of it.
use super::*;
use credit::{Entry, Push};
use lalia_core::sync::{Job, Record};
use lalia_node::WindowRow;
use lalia_proto::sync::pair::{Reason, Start};
use link::{Delay, Reply, Traffic};

#[derive(Clone, Copy, Debug)]
pub(super) struct Edge {
    writer: usize,
    reader: usize,
    room: Room,
    position: usize,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Act {
    LostAck(Edge),
    /// Both readers store one hub post. This edge answers last.
    Duplicate(Edge),
    Rollback(Edge),
    /// These posts wait for one Ack and cannot share a frame.
    Large(Edge, [usize; 3]),
    /// Damage the older or the newer of two own posts that a saved proof
    /// covers. Optionally repair it before that proof gets its turn.
    Damage(Edge, bool, bool),
}

impl Act {
    /// The writer whose saved proof must wait for a test turn.
    pub(super) fn paged(self) -> Option<usize> {
        if let Self::Damage(edge, ..) = self {
            Some(edge.writer)
        } else {
            None
        }
    }
}

/// A fixed block of steps must stay whole. A returning writer also needs
/// every confirmation in that block before anything can drain.
pub(super) fn after_blocks(changes: &[Change]) -> usize {
    let last = changes.iter().rposition(|c| {
        matches!(
            c,
            Change::WrapCut(..)
                | Change::SkippedTail(_)
                | Change::Resume(..)
                | Change::RepairWrap(..)
        )
    });
    let mut from = last.map_or(0, |i| i + 1);
    // Voice can be inserted between the returning writer's confirmations.
    // Do not include a trailing call that has no more clicks behind it.
    let returning = last.is_some_and(|i| matches!(changes[i], Change::Resume(..)));
    for (i, change) in changes.iter().enumerate().skip(from) {
        if matches!(
            change,
            Change::Post(..) | Change::Confirm(..) | Change::Clock(..)
        ) {
            from = i + 1;
        } else if !returning || !matches!(change, Change::Voice(..)) {
            break;
        }
    }
    from
}

pub(super) fn draw(changes: &mut Vec<Change>, start: i64, tc: &hegel::TestCase) {
    let mut third = changes.iter().find_map(|c| {
        if let Change::AddPeer(_, now) = c {
            Some(*now)
        } else {
            None
        }
    });
    let coin = || usize::from(tc.draw(gs::booleans()));
    // Let the reader that goes missing confirm some posts first. The Link is
    // down before its last own post.
    let removal = changes
        .iter()
        .position(|c| matches!(c, Change::RemoveWriter(..)));
    if let Some(at) = removal.filter(|_| third.is_none()) {
        let post = || Change::Post(0, CHANNELS[coin()]);
        let steps = [Change::Link, post(), post(), Change::Drain, Change::Link];
        changes.splice(at - 1..at - 1, steps);
    }
    // Both readers of the hub take part from here on, if there are two.
    let joined = changes
        .iter()
        .position(|c| matches!(c, Change::AddPeer(..)));
    let mut from = after_blocks(changes).max(joined.map_or(0, |at| at + 1));
    if third.is_none() && tc.draw(gs::integers::<u8>().max_value(7)) == 7 {
        // Only a few histories get this late device: with a second reader
        // nothing tells who confirmed a post of the hub first, so the pages
        // and Acks of the hub are only matched while it has one.
        let gap = tc.draw(gs::integers::<i64>().max_value(600_000).min_value(0));
        let now = start + if coin() == 1 { gap } else { -gap };
        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(from)
                .max_value(changes.len()),
        );
        changes.insert(at, Change::AddPeer(coin(), now));
        from = at + 1;
        third = Some(now);
    }
    let mut damaged = false;
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(3)) {
        let position =
            tc.draw(gs::integers::<usize>().max_value(lalia_proto::link::MAX_SENT_FRAME_BYTES));
        // With two readers the hub's first credit has two possible causes.
        let leaf = if third.is_some() { 1 + coin() } else { 1 };
        let hub = third.is_none() && coin() == 0;
        let edge = Edge {
            writer: if hub { 0 } else { leaf },
            reader: if hub { leaf } else { 0 },
            room: CHANNELS[coin()],
            position,
        };
        let act = match tc.draw(gs::integers::<u8>().max_value(6)) {
            0 => Act::LostAck(edge),
            1 => Act::Rollback(edge),
            2 => {
                let size = || tc.draw(gs::integers::<usize>().min_value(90_000).max_value(180_000));
                Act::Large(edge, [size(), size(), size()])
            }
            3 | 4 if !damaged && edge.writer != 2 => {
                damaged = true;
                Act::Damage(edge, coin() == 0, coin() == 0)
            }
            _ if third.is_some() => Act::Duplicate(Edge {
                writer: 0,
                reader: leaf,
                ..edge
            }),
            _ => Act::LostAck(edge),
        };
        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(from)
                .max_value(changes.len()),
        );
        changes.insert(at, Change::Credit(act));
    }
}

pub(super) fn proof_job(node: &Node, r: Room) -> Option<Job> {
    let jobs = node.jobs(0).unwrap();
    jobs.into_iter()
        .find(|j| (j.position.kind, j.position.audience) == (JobKind::Proof, Some(r.a())))
}

impl Act {
    pub(super) fn within(mut self, r: Room) -> Self {
        let (Act::LostAck(edge)
        | Act::Duplicate(edge)
        | Act::Rollback(edge)
        | Act::Large(edge, _)
        | Act::Damage(edge, ..)) = &mut self;
        edge.room = r;
        self
    }
}

impl Edge {
    fn traffic(self, h: &History) -> &Arc<Mutex<Traffic>> {
        if self.writer.max(self.reader) == 2 {
            &h.secondary_traffic
        } else {
            &h.traffic
        }
    }

    /// Hold the reader's next Ack on its way back to the writer.
    fn delay_ack(self, h: &History) -> Delay {
        self.traffic(h).lock().unwrap().delay(
            id(h.peers[self.writer].seed),
            self.room.a(),
            Reply::PushAck,
            self.position,
        )
    }

    fn row(self, h: &History, i: usize, hash: EntryHash) -> Option<Record> {
        h.peers[i].node.record(self.room.a(), hash).unwrap()
    }
}

impl History {
    pub(super) async fn act(&mut self, act: Act, first: usize, t: &mut Trace, totals: &mut Seen) {
        let up = self.connected.is_some();
        if !up {
            self.connect().await;
        }
        self.drain(first).await;
        match act {
            Act::LostAck(e) => self.lose_acks([e], t, totals).await,
            Act::Duplicate(e) => self.duplicate(e, totals).await,
            Act::Rollback(e) => self.rollback(e, t, totals).await,
            Act::Large(e, sizes) => self.large(e, sizes, totals).await,
            Act::Damage(e, older, repair) => self.damaged_proof(e, older, repair, t, totals).await,
        }
        match (up, self.connected.is_some()) {
            (true, false) => self.connect().await,
            (false, true) => self.disconnect(t).await,
            _ => {}
        }
    }

    fn session(&self, e: Edge) -> Start {
        let reader = id(self.peers[e.reader].seed);
        self.peers[e.writer].reader(reader, e.room).unwrap()
    }

    /// The held Ack answers a push, so this session must still be the same.
    async fn arrived(&self, delay: &Delay, e: Edge, start: Start) {
        let mut moves = Moves::new([e.writer, e.reader].map(|i| &self.peers[i].node));
        loop {
            moves.seen();
            assert_eq!(self.session(e), start, "another session took over");
            tokio::select! {
                () = delay.arrived.cancelled() => return,
                () = moves.changed() => {}
            }
        }
    }

    // Each writer needs a proof in a different chat on the next contact.
    pub(super) async fn cross_posts(&mut self, t: &mut Trace, totals: &mut Seen) {
        let edges = [0, 1].map(|writer| Edge {
            writer,
            reader: 1 - writer,
            room: CHANNELS[writer],
            position: 0,
        });
        self.lose_acks(edges, t, totals).await;
    }

    // The ledger names the rows while it takes the Link down.
    async fn lose_acks(
        &mut self,
        edges: impl IntoIterator<Item = Edge>,
        t: &mut Trace,
        totals: &mut Seen,
    ) {
        let mut pending = Vec::new();
        for e in edges {
            let start = self.session(e);
            let delay = e.delay_ack(self);
            self.post(e.writer, e.room, totals).await;
            let (hash, _, _) = self.last_post(e.writer, e.room);
            self.arrived(&delay, e, start).await;
            assert!(e.row(self, e.reader, hash).is_some());
            assert!(!e.row(self, e.writer, hash).unwrap().delivered);
            pending.push((e, hash));
        }
        self.disconnect(t).await;
        for (e, hash) in pending {
            assert!(!e.row(self, e.writer, hash).unwrap().delivered);
        }
    }

    async fn duplicate(&mut self, e: Edge, totals: &mut Seen) {
        let a = e.room.a();
        let readers = self.push_readers(e.writer, e.room);
        assert_eq!(readers.len(), 2);
        let delay = e.delay_ack(self);
        self.post(e.writer, e.room, totals).await;
        let (hash, _, _) = self.last_post(e.writer, e.room);
        // Any reader and any way of delivery may bring the tick. A late Want
        // can move the post into a new walk, and then no push Ack comes. That
        // was shown with delayed Wants. A wait for the push Ack once stood
        // still here (seed 1093, batch 4), but that run was never caught.
        let mut moves = Moves::new([&self.peers[e.writer].node]);
        loop {
            moves.seen();
            if e.row(self, e.writer, hash).unwrap().delivered {
                break;
            }
            if !self.step(e.writer).await {
                moves.changed().await;
            }
        }
        assert_eq!(self.peers[e.writer].node.unconfirmed(a).unwrap(), 0);
        let &(reader, start) = readers.iter().find(|(j, _)| *j == e.reader).unwrap();
        self.arrived(&delay, e, start).await;
        let entry = Entry {
            writer: e.writer,
            room: e.room,
            hash,
        };
        let tick = self.tick(entry, true);
        self.credit
            .pushes
            .insert((e.writer, e.room), Push::again(entry, reader, start));
        let mut reads = e.traffic(self).lock().unwrap().reads.subscribe();
        delay.release.cancel();
        while self.credit.pushes.contains_key(&(e.writer, e.room)) {
            reads.changed().await.unwrap();
            self.check_acks();
        }
        assert_eq!(self.peers[e.writer].node.unconfirmed(a).unwrap(), 0);
        assert_eq!(self.tick(entry, true), tick);
    }

    // Jobs only run when stepped, so the receiver's next commit is the push.
    async fn rollback(&mut self, e: Edge, t: &mut Trace, totals: &mut Seen) {
        let (writer, reader) = (self.peers[e.writer].seed, self.peers[e.reader].seed);
        let mut reads = e.traffic(self).lock().unwrap().reads.subscribe();
        // The reader can still be fetching a file of another chat. Noting its
        // progress commits too, and would use up the failure.
        let files = self.peers[e.reader].node.hold_file_driver().await;
        self.peers[e.reader].fail(0, 1);
        let start = self.peers[e.writer].reader(id(reader), e.room).unwrap();
        self.post(e.writer, e.room, totals).await;
        let (hash, _, _) = self.last_post(e.writer, e.room);
        let answered = || {
            let traffic = e.traffic(self).lock().unwrap();
            traffic.answers.iter().any(|a| {
                a.session.audience == e.room.a() && a.acks.iter().any(|ack| ack.id == hash)
            })
        };
        while self.peers[e.writer].reader(id(reader), e.room).is_some() && !answered() {
            reads.changed().await.unwrap();
        }
        assert!(!answered(), "an answer followed a failed commit");
        self.peers[e.reader].node.inspect_sync(|_, _, _, pairs| {
            assert_eq!(
                pairs[&(id(writer), e.room.a())].state(),
                PairState::Idle(Reason::Local)
            );
        });
        assert!(e.row(self, e.reader, hash).is_none());
        assert!(!e.row(self, e.writer, hash).unwrap().delivered);
        let origin = Session {
            peer: id(writer),
            ..start.binding.id
        };
        assert!(e.traffic(self).lock().unwrap().sent(origin, hash));
        t.observed("N", "handoff", "awaiting", "rollback", "awaiting");
        // Nothing else is due to commit here. A new contact tries again.
        self.disconnect(t).await;
        drop(files);
    }

    async fn large(&mut self, e: Edge, sizes: [usize; 3], totals: &mut Seen) {
        let start = self.session(e);
        let delay = e.delay_ack(self);
        self.post(e.writer, e.room, totals).await;
        self.arrived(&delay, e, start).await;
        for size in sizes {
            let text = format!("{} {}", self.posts.len(), "x".repeat(size));
            self.post_text(e.writer, e.room, text, totals).await;
        }
        delay.release.cancel();
    }

    async fn damaged_proof(
        &mut self,
        e: Edge,
        older: bool,
        repair: bool,
        t: &mut Trace,
        totals: &mut Seen,
    ) {
        let (i, a) = (e.writer, e.room.a());
        self.disconnect(t).await;
        // A second walk of one contact would confirm a post that the first
        // one brought back.
        let early = std::mem::replace(&mut self.early, false);
        let mut posts = Vec::new();
        for n in 0..2 {
            self.post_text(i, e.room, format!("proof {n}"), totals)
                .await;
            let (hash, event, _) = self.last_post(i, e.room);
            let writer = id(self.peers[i].seed);
            posts.push((
                hash,
                [writer.as_bytes().as_slice(), event.as_bytes()].concat(),
            ));
        }
        // One session saves the proof. Its own job must not run yet.
        self.connected = Some(self.connect_edge(1, false).await);
        let end = e.row(self, i, posts[1].0).unwrap().sequence.unwrap();
        let mut progress = Moves::new([&self.peers[i].node]);
        let job = loop {
            if let Some(job) = proof_job(&self.peers[i].node, e.room) {
                break job;
            }
            progress.changed().await;
        };
        let cut = job.proof.unwrap().cut;
        assert!(cut >= end && job.next.is_none());
        self.disconnect(t).await;
        if !older {
            posts.reverse();
        }
        let [(lost, item), (kept, _)] = posts.try_into().unwrap();
        // The window reads the signed bytes of the posts that it shows. Posts
        // stamped more than a day ahead stay above a new one, so find its page.
        let mut above = None;
        loop {
            let n = &self.peers[i].node;
            let page = n.window::<ChatFeature>(a, above.as_ref(), 50).unwrap();
            let shows = |row: &WindowRow| matches!(row, WindowRow::Item { item_key, .. } if *item_key == item);
            if page.rows.iter().any(shows) {
                break;
            }
            above = Some(page.older_cursor.expect("the window shows every post"));
        }
        assert!(!e.row(self, i, lost).unwrap().delivered);

        let bytes = self.corrupt(i, a, lost).await;
        assert!(
            self.peers[i]
                .node
                .window::<ChatFeature>(a, above.as_ref(), 50)
                .is_err()
        );
        let row = e.row(self, i, lost).unwrap();
        assert_eq!((row.raw, row.sequence, row.delivered), (bytes, None, false));
        assert!(row.damage.is_some());
        assert!(
            self.credit
                .damaged
                .replace((self.peers[i].seed, e.room))
                .is_none()
        );
        if repair {
            self.repair(e, lost, cut).await;
        }
        assert_eq!(proof_job(&self.peers[i].node, e.room), Some(job));
        while proof_job(&self.peers[i].node, e.room).is_some() {
            assert!(self.step(i).await);
        }
        // The same page credits the entry that was never damaged.
        assert!(e.row(self, i, kept).unwrap().delivered);
        assert!(!e.row(self, i, lost).unwrap().delivered);
        let event = if repair {
            "repaired"
        } else {
            self.repair(e, lost, cut).await;
            "removedBeforePage"
        };
        t.observed("N", "proofId", "unconfirmed", event, "unconfirmed");
        // A repair came from this contact. Only a later one can confirm it.
        self.disconnect(t).await;
        self.early = early;
    }

    async fn repair(&mut self, e: Edge, lost: EntryHash, cut: i64) {
        self.connected = Some(self.connect_edge(1, false).await);
        let p = &self.peers[e.writer];
        let mut progress = Moves::new([&p.node]);
        let row = loop {
            let row = e.row(self, e.writer, lost).unwrap();
            if row.damage.is_none() {
                break row;
            }
            progress.changed().await;
        };
        self.original(e.room, lost, &row);
        assert!(row.sequence.unwrap() > cut && !row.delivered);
        // Wait for the whole walk. Its equal cut adds no later proof.
        while p.reader(id(self.peers[e.reader].seed), e.room).is_none() {
            progress.changed().await;
        }
        let start = p.reader(id(self.peers[e.reader].seed), e.room).unwrap();
        assert_eq!(start.binding.id.peer, id(self.peers[e.reader].seed));
        assert_eq!(row.origin, Some(start.binding.id));
        self.credit.repair = Some((lost, start.binding.id));
    }
}
