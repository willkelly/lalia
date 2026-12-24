//! One audience stream under backpressure while the others carry traffic.
//! The gate stops a drawn frame of one writer at a drawn byte, or keeps an
//! Ack that already arrived from its reader. It never invents a frame.
//!
//! The main history (`commands_loss_and_restart`) cannot reach this yet: its
//! transport takes every frame whole, so no writer stops midway, and nobody
//! leaves a group there. Delete this history once the main one draws this gate
//! on any of its Links, and a departure or a new head while it holds.
use super::*;
use lalia_core::sync::Leave;
use lalia_node::sync::Observation as O;
use lalia_proto::sync::pair::{Binding, Demand, Effect, Event as Input, Reason};
use lalia_proto::sync::{Message, Open, Set};
use std::collections::VecDeque;
use std::task::{Context, Poll, Waker};
use tokio::sync::watch;

pub(super) enum Write {
    Whole,
    Pending,
    Part(usize),
    // The suffix completes this frame.
    Last(Vec<u8>),
    Failed(Option<Reason>),
}

pub(super) enum Read {
    Ready,
    Pending,
    // A reset overtakes data the driver did not read yet.
    Reset,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Hold {
    /// Hold the frame after this many, or the first live Records if sooner.
    Frame(usize),
    /// Hold the frame of the walk after this many. A live frame passes.
    Walk(usize),
    /// Hold the first Select of this set.
    Select(Set),
    /// Deliver no Ack for a live push to the sender's driver.
    Ack,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Half {
    Reset,
    Stop,
}

/// All of this belongs to the first stream of one audience.
pub(super) struct Gate {
    audience: AudienceId,
    pub(super) sender: DeviceId,
    hold: Hold,
    open: Option<Open>,
    frames: usize,
    pub(super) held: Option<(Vec<u8>, usize)>,
    // A drawn position in the rest of the held frame.
    grant: Option<usize>,
    pub(super) released: bool,
    pub(super) polls: usize,
    pub(super) late: bool,
    /// Which half of the peer's end may reach the sender's driver first.
    pub(super) first: Half,
    stopped: Option<Reason>,
    lost: bool,
    /// The reasons given by each endpoint for its own two halves.
    ended: BTreeMap<DeviceId, [Option<Reason>; 2]>,
    wake: Vec<Waker>,
    changed: watch::Sender<()>,
    /// New streams on this Link wait here.
    pub(super) opens: CancellationToken,
}

impl Gate {
    pub(super) fn new(
        audience: AudienceId,
        sender: DeviceId,
        hold: Hold,
        grant: Option<usize>,
    ) -> Self {
        Self {
            audience,
            sender,
            hold,
            open: None,
            frames: 0,
            held: None,
            grant,
            released: false,
            polls: 0,
            late: false,
            first: Half::Reset,
            stopped: None,
            lost: false,
            ended: BTreeMap::new(),
            wake: Vec::new(),
            changed: watch::Sender::default(),
            opens: CancellationToken::new(),
        }
    }

    pub(super) fn bind(&mut self, open: Open) -> bool {
        open.audience == self.audience && *self.open.get_or_insert(open) == open
    }

    fn wait(&mut self, cx: &Context<'_>) {
        self.wake.push(cx.waker().clone());
        self.changed.send_replace(());
    }

    pub(super) fn resume(&mut self) {
        for wake in self.wake.drain(..) {
            wake.wake();
        }
        self.changed.send_replace(());
    }

    pub(super) fn write(&mut self, cx: &Context<'_>, live: bool, bytes: &[u8]) -> Write {
        if self.lost {
            return Write::Failed(None);
        }
        if let Some(reason) = self.stopped
            && self.first == Half::Stop
        {
            return Write::Failed(Some(reason));
        }
        let (frame, offset) = match &mut self.held {
            None if self.released => return Write::Whole,
            None => {
                let message = Message::decode(bytes);
                let holds = match self.hold {
                    Hold::Frame(after) => {
                        self.frames >= after || (live && matches!(message, Ok(Message::Records(_))))
                    }
                    Hold::Walk(after) => self.frames >= after && !live,
                    Hold::Select(set) => {
                        matches!(message, Ok(Message::Select(r, _)) if r.set() == set)
                    }
                    Hold::Ack => false,
                };
                if !holds {
                    self.frames += 1;
                    return Write::Whole;
                }
                self.held.insert((bytes.to_vec(), 0))
            }
            Some(held) => held,
        };
        if *offset == 0 && bytes != frame {
            // Only an answer may overtake an unsent frame.
            assert!(matches!(Message::decode(bytes), Ok(Message::Ack(_))));
            *frame = bytes.to_vec();
        }
        assert_eq!(bytes, &frame[*offset..], "changed a started frame");
        if self.released {
            let (frame, _) = self.held.take().unwrap();
            self.changed.send_replace(());
            return Write::Last(frame);
        }
        if let Some(position) = self.grant.take()
            && bytes.len() > 1
        {
            let n = link::prefix_len(position, bytes.len());
            *offset += n;
            return Write::Part(n);
        }
        self.polls += 1;
        self.wait(cx);
        Write::Pending
    }

    /// `answer` is None for the peer's reset, and tells whether an arrived
    /// frame is the Ack of a live push otherwise.
    pub(super) fn read(&mut self, cx: &Context<'_>, local: DeviceId, answer: Option<bool>) -> Read {
        if local != self.sender {
            return Read::Ready;
        }
        if self.lost {
            return Read::Failed;
        }
        let ack = self.hold == Hold::Ack && !self.released && answer == Some(true);
        self.late |= ack;
        if ack && self.stopped.is_some() {
            return Read::Reset;
        }
        if ack || (answer.is_none() && self.first == Half::Stop) {
            self.wait(cx);
            return Read::Pending;
        }
        Read::Ready
    }

    fn end(&mut self, local: DeviceId, half: Half, reason: Reason) {
        let ends = self.ended.entry(local).or_default();
        ends[half as usize].get_or_insert(reason);
        self.changed.send_replace(());
    }

    pub(super) fn reset(&mut self, local: DeviceId, reason: Reason) {
        self.end(local, Half::Reset, reason);
    }

    pub(super) fn stop(&mut self, local: DeviceId, reason: Reason) {
        self.end(local, Half::Stop, reason);
        if local != self.sender {
            self.stopped.get_or_insert(reason);
            if self.first == Half::Stop || self.hold == Hold::Ack {
                self.resume();
            }
        }
    }

    /// The reasons of an endpoint, once both of its halves are over.
    fn ends(&self, local: DeviceId) -> Option<[Reason; 2]> {
        let [reset, stop] = *self.ended.get(&local)?;
        Some([reset?, stop?])
    }

    fn state(&self) -> &'static str {
        match &self.held {
            Some((_, 0)) => "unsent",
            Some(_) => "prefix",
            None => "sent",
        }
    }
}

type Facts = Vec<(Binding, Fact)>;

#[derive(Debug)]
enum Fact {
    Begin,
    Write(Vec<u8>, usize, Poll<Result<usize, Option<Reason>>>),
    Ended(Option<Reason>),
    Cancel(Reason),
    Credited(Vec<EntryHash>),
}

fn observe(node: &Node, a: AudienceId) -> Arc<Mutex<Facts>> {
    let facts = Arc::new(Mutex::new(Facts::new()));
    let log = facts.clone();
    node.set_sync_observer(Some(Arc::new(move |fact| {
        let mut log = log.lock().unwrap();
        let mut add = |b: Binding, fact| {
            if b.id.audience == a {
                log.push((b, fact));
            }
        };
        match fact {
            O::Begin(s, Ok(_)) => add(s.binding, Fact::Begin),
            O::Write(s, bytes, offset, result) => {
                add(s.binding, Fact::Write(bytes.to_vec(), offset, result));
            }
            // The reducer ignores the end of a session it already replaced.
            O::PairInput(_, pair, _, Input::Ended(b, reason)) if pair.current(b) => {
                add(b, Fact::Ended(reason));
            }
            O::PairResult(_, _, effects) => {
                for effect in effects {
                    if let Effect::Cancel(b, reason) = effect {
                        add(*b, Fact::Cancel(*reason));
                    }
                }
            }
            O::Credited(s, ids) => add(s.binding, Fact::Credited(ids.to_vec())),
            _ => {}
        }
    })));
    facts
}

#[derive(Clone, Copy, Debug)]
enum Turn {
    /// One more post for the held writer, which also tries its frame again.
    Sender,
    Receiver,
    /// Accept a few more bytes of the held frame.
    Grant(usize),
    /// A post by this peer reaches the other in a different audience.
    Other(usize),
}

#[derive(Clone, Copy, Debug)]
enum End {
    Resume,
    Replace(usize),
    Depart(usize),
    Lose,
}

#[derive(Debug)]
struct Plan {
    sender: usize,
    room: Room,
    other: Room,
    hold: Hold,
    position: Option<usize>,
    turns: Vec<Turn>,
    end: End,
    first: Half,
    drain: usize,
}

pub(super) fn gate<T>(h: &History, read: impl FnOnce(&mut Gate) -> T) -> T {
    read(h.traffic.lock().unwrap().audience.as_mut().unwrap())
}

pub(super) async fn until(h: &History, ready: impl Fn(&Gate) -> bool) {
    let mut changed = gate(h, |g| g.changed.subscribe());
    while !gate(h, |g| ready(g)) {
        changed.changed().await.unwrap();
    }
}

/// The session whose stream a device drives now.
pub(super) fn bound(h: &History, i: usize, r: Room) -> Option<Binding> {
    let peer = h.peers[1 - i].node.device_id();
    let streams = h.peers[i].node.live_streams();
    streams.get(&(peer, r.a())).map(|&(b, _)| b)
}

/// Wait until the gate holds a frame of this device, or its walk is over.
pub(super) async fn stalled(h: &History, i: usize, r: Room) -> bool {
    let mut changed = gate(h, |g| g.changed.subscribe());
    let mut progress = Moves::new([&h.peers[i].node]);
    loop {
        if gate(h, |g| g.polls != 0) {
            return true;
        }
        if live(h, i, r).is_some() {
            return false;
        }
        tokio::select! {
            r = changed.changed() => r.unwrap(),
            () = progress.changed() => {}
        }
    }
}

/// The ends of one session after its walk completed.
fn live(h: &History, i: usize, r: Room) -> Option<Binding> {
    let peer = h.peers[1 - i].node.device_id();
    h.peers[i].node.inspect_sync(|keeper, trust, _, pairs| {
        let pair = pairs.get(&(peer, r.a()))?;
        let PairState::Open(start, _) = pair.state() else {
            return None;
        };
        pair.in_sync(keeper, trust).then_some(start.binding)
    })
}

pub(super) async fn synced(h: &History, r: Room) {
    for i in [0, 1] {
        let mut progress = Moves::new([&h.peers[i].node]);
        while live(h, i, r).is_none() {
            progress.changed().await;
        }
    }
}

pub(super) async fn delivered(n: &Arc<Node>, r: Room, hash: EntryHash) {
    let mut progress = Moves::new([n]);
    while !n.record(r.a(), hash).unwrap().unwrap().delivered {
        progress.changed().await;
    }
}

/// Wait until the initial demand crossed, so that no Want replaces the
/// first stream later on its own. The higher device drops its own demand
/// only when it reads that first stream, which still waits for this.
pub(super) async fn release(h: &History, rooms: &[Room]) {
    let low = usize::from(id(2) < id(1));
    let ends = [low, 1 - low].map(|i| &h.peers[i].node);
    let mut progress = Moves::new(ends);
    let crossed = |r: &Room| {
        let [low, high] = [0, 1].map(|i| {
            let peer = ends[1 - i].device_id();
            ends[i].inspect_sync(|_, _, _, pairs| {
                pairs.get(&(peer, r.a())).map(|p| p.demand().clone())
            })
        });
        matches!((low, high), (
            Some(Demand::Low { wanted, attempted, local_pending: false }),
            Some(Demand::High { generation, pending: true, .. }),
        ) if wanted > 0 && wanted == attempted && attempted == generation)
    };
    while !rooms.iter().all(crossed) {
        progress.changed().await;
    }
    gate(h, |g| g.opens.cancel());
}

type Posts = BTreeSet<(DeviceId, EventId)>;

struct Held<'a> {
    h: &'a mut History,
    plan: &'a Plan,
    totals: Totals,
    facts: [Arc<Mutex<Facts>>; 2],
    /// The post whose Ack is held.
    acked: Option<EntryHash>,
    /// The departure, and what each device showed before it.
    left: Option<(EntryHash, [Posts; 2])>,
}

impl Held<'_> {
    fn gate<T>(&self, read: impl FnOnce(&mut Gate) -> T) -> T {
        gate(self.h, read)
    }

    async fn until(&self, ready: impl Fn(&Gate) -> bool) {
        until(self.h, ready).await;
    }

    fn node(&self, i: usize) -> &Arc<Node> {
        &self.h.peers[i].node
    }

    async fn post(&mut self, i: usize, r: Room) -> EntryHash {
        self.h.post(i, r, &mut self.totals).await;
        self.h.last_post(i, r).0
    }

    fn live(&self, i: usize, r: Room) -> Option<Binding> {
        live(self.h, i, r)
    }

    async fn stall(&mut self) {
        let s = self.plan.sender;
        let a = self.plan.room;
        if self.plan.hold == Hold::Ack {
            synced(self.h, a).await;
            self.acked = Some(self.post(s, a).await);
            self.until(|g| g.late).await;
            return;
        }
        // A walk can end before the drawn frame. The next frame is then
        // the live push of a fresh post.
        if !stalled(self.h, s, a).await {
            self.post(s, a).await;
            self.until(|g| g.polls != 0).await;
        }
    }

    /// The post travels in both directions of the other stream: Records
    /// there, an Ack back. Neither may need a new session.
    async fn progress(&mut self, i: usize) {
        let r = self.plan.other;
        synced(self.h, r).await;
        let before = [0, 1].map(|i| self.live(i, r));
        let hash = self.post(i, r).await;
        delivered(self.node(i), r, hash).await;
        let row = self.node(1 - i).record(r.a(), hash).unwrap().unwrap();
        self.h.original(r, hash, &row);
        assert_eq!(row.origin, before[1 - i].map(|b| b.id));
        assert_eq!([0, 1].map(|i| self.live(i, r)), before);
    }

    async fn turn(&mut self, turn: Turn, t: &mut Trace) {
        let s = self.plan.sender;
        let frame = matches!(self.plan.hold, Hold::Frame(_));
        let state = self.gate(|g| g.state());
        match turn {
            Turn::Sender => {
                self.post(s, self.plan.room).await;
                if frame {
                    // Nothing obliges a commit to wake a blocked writer.
                    let polls = self.gate(|g| {
                        g.resume();
                        g.polls
                    });
                    self.until(|g| g.polls > polls).await;
                    assert_eq!(self.gate(|g| g.state()), state);
                }
            }
            Turn::Receiver => {
                self.post(1 - s, self.plan.room).await;
            }
            Turn::Grant(position) => {
                if frame {
                    // An arriving record can wake the writer just before this.
                    let polls = self.gate(|g| {
                        g.grant = Some(position);
                        g.resume();
                        g.polls
                    });
                    self.until(|g| g.polls > polls).await;
                    assert_eq!(self.gate(|g| g.state()), "prefix");
                }
            }
            Turn::Other(i) => {
                self.progress(i).await;
                assert_eq!(self.gate(|g| g.state()), state);
                // A held Ack stalls no writer.
                if frame {
                    t.observed("N", "otherAudience", "live", "progressDuringStall", "live");
                }
            }
        }
    }

    /// Nothing of an incomplete frame may be stored by its receiver.
    fn undelivered(&self) {
        let Some((frame, _)) = self.gate(|g| g.held.clone()) else {
            return;
        };
        if let Message::Records(batch) = Message::decode(&frame).unwrap() {
            for env in batch.records() {
                let id = entry_envelope_hash(env);
                let to = self.node(1 - self.plan.sender);
                assert!(to.record(self.plan.room.a(), id).unwrap().is_none());
            }
        }
    }

    /// Returns the cause named by the inventory.
    async fn cancel(&mut self, by: usize, t: &mut Trace) -> &'static str {
        let a = self.plan.room.a();
        self.gate(|g| {
            g.first = self.plan.first;
            g.opens = CancellationToken::new();
        });
        let unconfirmed = [0, 1].map(|i| self.node(i).unconfirmed(a).unwrap());
        let ids = [0, 1].map(|i| self.node(i).device_id());
        let bound = bound(self.h, by, self.plan.room).is_some();
        let cause = if let End::Depart(_) = self.plan.end {
            let before = [0, 1].map(|i| self.accepted(i));
            let receipt = self.node(by).leave(a, request()).await.unwrap();
            assert_eq!(receipt.unconfirmed, unconfirmed[by]);
            self.left = Some((receipt.id, before));
            "departure"
        } else {
            self.h.update(by, self.h.head.next()).await;
            "replacement"
        };
        // The commit itself ends the stream of its own device.
        assert!(!bound || self.gate(|g| g.ends(ids[by])).is_some());
        self.until(|g| ids.iter().all(|&d| g.ends(d).is_some()))
            .await;
        for d in ids {
            let ends = self.gate(|g| g.ends(d));
            assert_eq!(ends, Some([Reason::Restart; 2]), "device {d:?}");
        }
        self.undelivered();
        if cause == "departure" {
            for i in [0, 1] {
                self.progress(i).await;
            }
            let event = "progressDuringCancellation";
            t.observed("N", "otherAudience", "live", event, "live");
        }
        // The transport becomes writable, the held Ack and the second half
        // of the peer's end arrive. All of it is too late.
        self.gate(|g| {
            g.released = true;
            g.first = Half::Reset;
            g.resume();
        });
        for i in [0, 1] {
            self.node(i).barrier().await.unwrap();
            assert_eq!(self.node(i).unconfirmed(a).unwrap(), unconfirmed[i]);
        }
        self.undelivered();
        self.gate(|g| g.opens.cancel());
        cause
    }

    async fn lose(&mut self) {
        let handles = [0, 1].map(|i| self.h.peers[i].handle(self.node(1 - i).device_id()));
        let cut = self.h.connected.take().unwrap();
        self.gate(|g| {
            g.lost = true;
            g.resume();
        });
        // Only the stream failed. The driver itself must close the Link, in
        // the same turn that ends the stream.
        let sender = self.node(self.plan.sender).device_id();
        self.until(|g| g.ends(sender).is_some()).await;
        self.node(self.plan.sender).barrier().await.unwrap();
        assert!(cut.is_cancelled(), "a lost stream left its Link open");
        for i in [0, 1] {
            let remote = self.node(1 - i).device_id();
            self.h.peers[i].unlinked(remote).await;
        }
        self.undelivered();
        self.h.traffic.lock().unwrap().audience = None;
        self.h.connect().await;
        for (i, old) in handles.into_iter().enumerate() {
            let new = self.h.peers[i].handle(self.node(1 - i).device_id());
            assert!(old.is_some() && new.is_some() && new != old);
        }
    }

    async fn run(&mut self, t: &mut Trace) {
        let s = self.plan.sender;
        let a = self.plan.room;
        // The first walk always has Records to send.
        self.post(s, a).await;
        let sender = self.node(s).device_id();
        self.h.traffic.lock().unwrap().audience =
            Some(Gate::new(a.a(), sender, self.plan.hold, self.plan.position));
        self.h.connect().await;
        release(self.h, &SHARED).await;
        self.stall().await;
        for &turn in &self.plan.turns {
            self.turn(turn, t).await;
        }
        let (open, polls) = self.gate(|g| (g.open.unwrap(), g.polls));
        let mut cause = None;
        match self.plan.end {
            End::Resume => {
                assert!(!self.credited(&self.facts[s].lock().unwrap()));
                self.gate(|g| {
                    g.released = true;
                    g.resume();
                });
                self.h.drain(self.plan.drain).await;
                let now = [0, 1].map(|i| self.live(i, a).unwrap().id);
                assert!(now.iter().all(|s| s.counter == open.counter));
            }
            End::Replace(by) | End::Depart(by) => cause = Some(self.cancel(by, t).await),
            End::Lose => {
                self.lose().await;
                cause = Some("loss");
            }
        }
        if let End::Depart(by) = self.plan.end {
            self.departed(by).await;
        } else {
            self.h.drain(self.plan.drain).await;
        }
        let [x, y] = [0, 1].map(|i| {
            let mut facts = std::mem::take(&mut *self.facts[i].lock().unwrap());
            facts.retain(|(b, _)| (b.id.start, b.id.counter) == (open.start, open.counter));
            facts
        });
        let (sent, received) = if s == 0 { (x, y) } else { (y, x) };
        // What the gate did to the writer must show in the facts, and so must
        // the held Ack, but only after its release.
        let pending = |f: &&(_, Fact)| matches!(f.1, Fact::Write(.., Poll::Pending));
        assert!(sent.iter().filter(pending).count() >= polls);
        assert_eq!(
            self.credited(&sent),
            self.acked.is_some() && cause.is_none()
        );
        let [sent, received] = [sent, received].map(|f| f.into_iter().map(|f| f.1).collect());
        self.check(cause, sent, received, t);
        for p in &self.h.peers {
            p.node.set_sync_observer(None);
            p.node.shutdown().await.unwrap();
        }
    }

    /// Whether these facts confirm the post whose Ack was held.
    fn credited(&self, facts: &Facts) -> bool {
        facts.iter().any(|(_, fact)| match fact {
            Fact::Credited(ids) => self.acked.is_some_and(|hash| ids.contains(&hash)),
            _ => false,
        })
    }

    fn accepted(&self, i: usize) -> Posts {
        let snap = self.node(i).observe_snapshot().unwrap();
        let ids = snap.accepted_ids(self.plan.room.a(), 1000).unwrap();
        ids.into_iter().collect()
    }

    /// The two devices now share only the membership of this group. Posts
    /// that had not arrived by then stay where they are.
    async fn departed(&mut self, by: usize) {
        let a = self.plan.room.a();
        let (hash, before) = self.left.take().unwrap();
        self.h.departed(by, hash).await;
        let mut progress = Moves::new(self.h.peers.iter().map(|p| &p.node));
        loop {
            progress.seen();
            let first = self.plan.drain;
            if self.h.step(first).await | self.h.step(1 - first).await {
                continue;
            }
            let sent = [0, 1].into_iter().all(|i| {
                let mut others = SHARED.into_iter().filter(|r| r.a() != a);
                others.all(|r| self.node(i).unconfirmed(r.a()).unwrap() == 0)
            });
            if quiet(self.h) && sent {
                break;
            }
            progress.changed().await;
        }
        self.h.check(false);
        for (i, before) in before.iter().enumerate().filter(|(i, _)| *i != by) {
            assert!(
                before.is_subset(&self.accepted(i)),
                "device {i} lost a post"
            );
        }
        left(self.h, by, self.plan.room);
        for r in SHARED.into_iter().filter(|r| r.a() != a) {
            let [x, y] = [0, 1].map(|i| ids(self.node(i), r));
            assert_eq!(x, y);
        }
    }

    fn check(
        &self,
        cause: Option<&'static str>,
        sent: Vec<Fact>,
        received: Vec<Fact>,
        t: &mut Trace,
    ) {
        // The held frame, its offset, and whether it had to wait there.
        let mut at: Option<(Vec<u8>, usize, bool)> = None;
        let mut failed = None;
        let mut ended = None;
        let state = |offset| if offset == 0 { "unsent" } else { "prefix" };
        for fact in sent {
            assert!(ended.is_none(), "{fact:?} after the end");
            match fact {
                Fact::Write(bytes, offset, result) => {
                    assert!(failed.is_none());
                    if let Some((frame, old, waited)) = at.take() {
                        assert_eq!(offset, old);
                        if bytes != frame {
                            assert_eq!(offset, 0);
                            assert!(matches!(Message::decode(&bytes), Ok(Message::Ack(_))));
                        }
                        if waited {
                            t.observed("N", "audience", state(offset), "pending", state(offset));
                        }
                    } else {
                        assert_eq!(offset, 0);
                    }
                    match result {
                        Poll::Pending => at = Some((bytes, offset, true)),
                        Poll::Ready(Ok(n)) => {
                            assert!(n > 0);
                            let len = bytes.len();
                            if offset + n < len {
                                if offset == 0 {
                                    t.observed("N", "audience", "unsent", "firstByte", "prefix");
                                }
                                at = Some((bytes, offset + n, false));
                            } else if offset != 0 {
                                t.observed("N", "audience", "prefix", "allowedResume", "sent");
                            }
                        }
                        Poll::Ready(Err(reason)) => {
                            failed = Some(reason);
                            at = Some((bytes, offset, false));
                        }
                    }
                }
                Fact::Ended(reason) => ended = Some((true, reason)),
                Fact::Cancel(reason) => ended = Some((false, Some(reason))),
                Fact::Begin => {}
                Fact::Credited(ids) => assert!(!ids.is_empty()),
            }
        }
        let Some(cause) = cause else {
            assert!(ended.is_none() && at.is_none());
            return;
        };
        let (by_stream, reason) = ended.unwrap();
        if cause == "loss" {
            assert_eq!((by_stream, reason), (true, None));
            t.observed("N", "stream", "open", "unexplainedLoss", "linkLost");
            return;
        }
        assert_eq!(reason, Some(Reason::Restart));
        if let Some((_, offset, waited)) = at {
            if waited {
                t.observed("N", "audience", state(offset), "pending", state(offset));
            }
            t.observed("N", "audience", state(offset), cause, "cancelled");
            t.observed("N", "audience", "cancelled", "lateWritable", "cancelled");
        } else {
            assert_eq!(self.plan.hold, Hold::Ack);
        }
        // An Ack behind the peer's reset is lost, not late.
        if self.plan.hold == Hold::Ack && !by_stream {
            t.observed("N", "audience", "cancelled", "lateAck", "cancelled");
        }
        // A new head also reaches the other device by Presence, and the
        // departure of the higher device by its Want. Only the departure of
        // the lower one is announced by nothing but the end of the stream.
        let End::Depart(by) = self.plan.end else {
            return;
        };
        let sole = id(self.h.peers[by].seed) < id(self.h.peers[1 - by].seed);
        if by == self.plan.sender {
            assert!(!by_stream);
            let bound = received.iter().any(|f| matches!(f, Fact::Begin));
            let end = received.iter().find_map(|f| match f {
                Fact::Ended(reason) => Some((true, *reason)),
                Fact::Cancel(reason) => Some((false, Some(*reason))),
                _ => None,
            });
            assert_eq!(end.is_some(), bound);
            let Some((by_stream, reason)) = end else {
                return;
            };
            assert_eq!(reason, Some(Reason::Restart));
            assert!(by_stream || !sole);
            if by_stream {
                t.observed("N", "stream", "open", "peerEnd", "closed");
            }
        } else {
            assert!(by_stream || !sole);
            if !by_stream {
                return;
            }
            let event = match self.plan.first {
                Half::Stop => {
                    assert_eq!(failed, Some(Some(Reason::Restart)));
                    "stopThenReset"
                }
                Half::Reset => {
                    assert_eq!(failed, None);
                    "resetThenStop"
                }
            };
            t.observed("N", "stream", "open", event, "cancelled");
        }
    }
}

pub(super) fn request() -> Leave {
    Leave {
        operation: "leave".into(),
        action_id: "group".into(),
        fingerprint: [7; 32],
    }
}

pub(super) fn ids(node: &Node, r: Room) -> BTreeSet<EntryHash> {
    let (_, ready, rows) = node.inclusion_page(r.a(), 0, 1000).unwrap();
    assert!(ready);
    rows.iter().map(|row| row.key.id()).collect()
}

/// Run all local work and wait until both ends of every session finished
/// what they have. A departure leaves a session for the membership only.
pub(super) async fn settle(h: &History, done: impl Fn(&History) -> bool) {
    let mut progress = Moves::new(h.peers.iter().map(|p| &p.node));
    loop {
        progress.seen();
        let mut ran = false;
        for p in &h.peers {
            ran |= p.node.step_due(None).await.unwrap();
        }
        if ran {
            continue;
        }
        if quiet(h) && done(h) {
            return;
        }
        progress.changed().await;
    }
}

/// Both ends of every session finished what they have.
fn quiet(h: &History) -> bool {
    h.peers.iter().enumerate().all(|(i, p)| {
        assert!(p.node.stalled_work().is_empty());
        p.node.live_streams().values().all(|&(_, dirty)| !dirty)
            && p.node.inspect_sync(|keeper, trust, _, pairs| {
                // The first device is the hub of all Links.
                let others = h
                    .peers
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| (*j == 0) != (i == 0));
                others.into_iter().all(|(_, other)| {
                    SHARED.into_iter().all(|r| {
                        pairs
                            .get(&(id(other.seed), r.a()))
                            .is_some_and(|pair| pair.in_sync(keeper, trust))
                    })
                })
            })
    })
}

/// Both devices hold the same signed departure and agree on its effect.
pub(super) fn left(h: &History, by: usize, r: Room) {
    let [x, y] = [0, 1].map(|i| {
        let n = &h.peers[i].node;
        let trust = n.trust().unwrap();
        for (j, p) in h.peers.iter().enumerate() {
            let rights = trust.rights(id(p.seed), r.a());
            assert_eq!((rights.reads, rights.writes), (j != by, j != by));
        }
        let peer = h.peers[1 - i].node.device_id();
        assert_eq!(trust.session(peer, r.a()), SyncScope::Controls);
        ids(n, r)
            .into_iter()
            .map(|hash| n.record(r.a(), hash).unwrap().unwrap())
            .filter(|row| row.kind == Kind::Left)
            .map(|row| (row.signer, row.raw))
            .collect::<Vec<_>>()
    });
    assert_eq!(x, y);
    assert_eq!(
        x.iter().map(|(d, _)| *d).collect::<Vec<_>>(),
        [id(h.peers[by].seed)]
    );
}

fn draw(tc: &hegel::TestCase) -> Plan {
    let side = || usize::from(tc.draw(gs::booleans()));
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let position =
        || tc.draw(gs::integers::<usize>().max_value(lalia_proto::link::MAX_SENT_FRAME_BYTES));
    let sender = side();
    let end = match below(9) {
        0 | 8 => End::Resume,
        1 | 2 => End::Replace(side()),
        // See `check`: only the lower device leaves without other news.
        3..=6 => {
            let low = usize::from(id(2) < id(1));
            End::Depart(if below(4) == 0 { 1 - low } else { low })
        }
        _ => End::Lose,
    };
    // Only a group can be left.
    let room = if matches!(end, End::Depart(_)) {
        Group
    } else {
        SHARED[below(4)]
    };
    let others: Vec<_> = SHARED.into_iter().filter(|&r| r != room).collect();
    let other = others[below(3)];
    let hold = if below(4) == 0 {
        Hold::Ack
    } else {
        // Before the first whole frame of the opener the peer has no
        // stream to end.
        let bound = matches!(end, End::Depart(by) if by != sender);
        Hold::Frame(usize::from(bound) + below(10))
    };
    let mut turns = VecDeque::new();
    for _ in 0..below(4) {
        turns.push_back(match below(4) {
            0 => Turn::Sender,
            1 => Turn::Receiver,
            2 => Turn::Grant(position()),
            _ => Turn::Other(side()),
        });
    }
    if matches!(end, End::Resume) {
        turns.push_back(Turn::Grant(position()));
    }
    turns.insert(below(turns.len() + 1), Turn::Sender);
    turns.insert(below(turns.len() + 1), Turn::Other(side()));
    let position = tc.draw(gs::booleans()).then(position);
    // Every end has to find frames of which nothing was accepted yet.
    if position.is_none() && !matches!(end, End::Resume) {
        turns.retain(|turn| !matches!(turn, Turn::Grant(_)));
    }
    Plan {
        sender,
        room,
        other,
        hold,
        position,
        turns: turns.into(),
        end,
        // Without a waiting write nothing can notice the stop first.
        first: if hold != Hold::Ack && below(3) != 0 {
            Half::Stop
        } else {
            Half::Reset
        },
        drain: side(),
    }
}

const OWNED: [[&str; 5]; 16] = [
    ["N", "audience", "cancelled", "lateAck", "cancelled"],
    ["N", "audience", "cancelled", "lateWritable", "cancelled"],
    ["N", "audience", "prefix", "allowedResume", "sent"],
    ["N", "audience", "prefix", "departure", "cancelled"],
    ["N", "audience", "prefix", "pending", "prefix"],
    ["N", "audience", "prefix", "replacement", "cancelled"],
    ["N", "audience", "unsent", "departure", "cancelled"],
    ["N", "audience", "unsent", "firstByte", "prefix"],
    ["N", "audience", "unsent", "pending", "unsent"],
    ["N", "audience", "unsent", "replacement", "cancelled"],
    [
        "N",
        "otherAudience",
        "live",
        "progressDuringCancellation",
        "live",
    ],
    ["N", "otherAudience", "live", "progressDuringStall", "live"],
    ["N", "stream", "open", "peerEnd", "closed"],
    ["N", "stream", "open", "resetThenStop", "cancelled"],
    ["N", "stream", "open", "stopThenReset", "cancelled"],
    ["N", "stream", "open", "unexplainedLoss", "linkLost"],
];

#[test]
fn one_audience_under_backpressure() {
    evidence::owning("peer-stream", 150, &OWNED, |tc, t| {
        let plan = draw(&tc);
        eprintln!("peer-stream {plan:?}");
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let facts = [0, 1].map(|i| observe(&h.peers[i].node, plan.room.a()));
            Held {
                h: &mut h,
                plan: &plan,
                totals: Totals::default(),
                facts,
                acked: None,
                left: None,
            }
            .run(t)
            .await;
        });
    });
}
