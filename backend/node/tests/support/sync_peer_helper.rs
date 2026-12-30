//! The hub is an always-on helper which stores records but cannot read
//! them. The two people are never online together: every post, key and new
//! private chat crosses the helper, with cuts, loss and restarts between.
use super::*;
use lalia_proto::sync::Network;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, ReadBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Request,
    Body,
    Witness,
}

/// Lose the Link once the receiver has read this much of the frame. With
/// no position it reads the whole frame, so its commit can still land.
#[derive(Clone, Copy, Debug)]
pub struct Cut {
    part: Part,
    position: Option<usize>,
}

impl Part {
    fn of(frame: &Network) -> Option<Self> {
        Some(match frame {
            Network::Request(..) => Self::Request,
            Network::Body(..) => Self::Body,
            Network::Witness(..) => Self::Witness,
            Network::Link(_) | Network::Roster(_) | Network::List(_) | Network::Want(..) => {
                return None;
            }
        })
    }
}

/// Hand over whole frames until the selected one arrives.
pub struct Tap<R> {
    input: R,
    traffic: Arc<Mutex<link::Traffic>>,
    lost: CancellationToken,
    frame: Vec<u8>,
    // Bytes of a complete frame which the driver may still read.
    ready: std::ops::Range<usize>,
    last: bool,
}

impl<R> Tap<R> {
    pub fn new(input: R, traffic: Arc<Mutex<link::Traffic>>, lost: CancellationToken) -> Self {
        Self {
            input,
            traffic,
            lost,
            frame: Vec::new(),
            ready: 0..0,
            last: false,
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for Tap<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.as_mut().get_mut();
        while this.ready.is_empty() {
            let have = this.frame.len();
            let want = if have < 4 {
                4
            } else {
                let prefix = this.frame[..4].try_into().unwrap();
                4 + lalia_proto::link::Frame::body_length(prefix).unwrap()
            };
            if have < want {
                let mut bytes = vec![0; want - have];
                let mut part = ReadBuf::new(&mut bytes);
                ready!(Pin::new(&mut this.input).poll_read(cx, &mut part))?;
                if part.filled().is_empty() {
                    return Poll::Ready(Ok(()));
                }
                this.frame.extend_from_slice(part.filled());
                continue;
            }
            let kind = Part::of(&Network::decode(&this.frame).unwrap());
            let mut traffic = this.traffic.lock().unwrap();
            let cut = traffic.introduction.take_if(|cut| kind == Some(cut.part));
            this.last = cut.is_some();
            this.ready = 0..cut
                .and_then(|cut| cut.position)
                .map_or(want, |at| link::prefix_len(at, want));
        }
        let n = out.remaining().min(this.ready.len());
        out.put_slice(&this.frame[this.ready.start..this.ready.start + n]);
        this.ready.start += n;
        if this.ready.is_empty() {
            this.frame.clear();
            if this.last {
                this.lost.cancel();
            }
        }
        Poll::Ready(Ok(()))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Step {
    Post(usize, Room),
    Confirm(usize, Room, u8),
    Roster(usize, u8),
    Interrupt(usize, Room, usize, bool),
    Link(usize, Option<Cut>),
    Restart(usize),
    Work(usize),
    Fail(auto::Fault),
    Drain,
    Restore(restore::Step),
    /// The helper finds the wraps of a new post damaged: only the one for
    /// the other person, or all of them. The last flag asks for a page.
    Damage(usize, Room, bool, bool),
}

// Reuse the drawn schedule of the reading hub. Only the people can write.
pub(super) fn draw(base: &[Change], tc: &hegel::TestCase) -> Option<Vec<Step>> {
    if tc.draw(gs::integers::<u8>().max_value(3)) != 3 {
        return None;
    }
    let side = || usize::from(tc.draw(gs::booleans()));
    let any = || tc.draw(gs::integers::<usize>().max_value(2));
    let cut = || {
        let part = match tc.draw(gs::integers::<u8>().max_value(5)) {
            0 => Part::Request,
            1 => Part::Body,
            2 => Part::Witness,
            _ => return None,
        };
        let max = lalia_proto::link::MAX_SENT_FRAME_BYTES;
        let position = tc
            .draw(gs::booleans())
            .then(|| tc.draw(gs::integers::<usize>().max_value(max)));
        Some(Cut { part, position })
    };
    let mut steps = Vec::new();
    for &change in base {
        steps.push(match change {
            Change::Post(i, r) => Step::Post(1 + i, r),
            Change::Link => Step::Link(1 + side(), cut()),
            Change::Restart(_) => Step::Restart(any()),
            Change::Work(_) => Step::Work(any()),
            Change::Interrupt(i, r, at) => Step::Interrupt(1 + i, r, at, tc.draw(gs::booleans())),
            Change::WrapCut(_, r, _) => Step::Post(1 + side(), r),
            Change::SkippedTail(_)
            | Change::AddPeer(..)
            | Change::Roster(..)
            | Change::RemoveWriter(..)
            | Change::RestoreWriter(_)
            | Change::AwaitKey(..)
            | Change::Resume(..)
            | Change::RefreshRoster
            | Change::DamageWrap(..)
            | Change::RepairWrap(..)
            | Change::Private(..)
            | Change::Text(..)
            | Change::Confirm(..)
            | Change::Clock(..)
            | Change::Drain
            | Change::Fail(_)
            | Change::Outage(_)
            | Change::Full(_)
            | Change::Idle
            | Change::Credit(_)
            | Change::Restore(_)
            | Change::Only(_)
            | Change::Tie(_)
            | Change::File(..)
            | Change::Play(..)
            | Change::TakeFiles(..)
            | Change::FileFault(..)
            | Change::UnreadFile(_)
            | Change::FileLimit(..)
            | Change::FreeRoom(..)
            | Change::OwnFile(..)
            | Change::LoseFiles(_)
            | Change::Overtake(_)
            | Change::Later(_)
            | Change::Click(_)
            | Change::Closing(_)
            | Change::Voice(..) => Step::Drain,
        });
        let sibling = || [4, 5][side()];
        match tc.draw(gs::integers::<u8>().max_value(9)) {
            0..=2 => steps.push(Step::Post(1 + side(), PRIVATE[side()])),
            3 => steps.push(Step::Roster(any(), sibling())),
            4 => steps.push(Step::Confirm(1 + side(), PRIVATE[side()], sibling())),
            _ => {}
        }
        if tc.draw(gs::integers::<u8>().max_value(9)) == 0 {
            steps.push(Step::Fail(auto::fault(3, tc)));
        }
    }
    restore::draw(&mut steps, 0, 3, 1..=2, Step::Restore, tc);
    let coin = || tc.draw(gs::booleans());
    if coin() {
        let i = 1 + side();
        let mut round = vec![Step::Damage(i, SHARED[2 * side() + side()], coin(), coin())];
        if coin() {
            round.insert(0, Step::Restore(restore::Step::Copy(i)));
            round.push(Step::Restore(restore::Step::PutBack(i)));
        }
        let at = tc.draw(gs::integers::<usize>().max_value(steps.len()));
        steps.splice(at..at, round);
    }
    Some(steps)
}

struct Run<'a> {
    h: &'a mut History,
    // A device can miss heads while offline. Look up what it holds now.
    heads: Vec<Head>,
    linked: Option<usize>,
    totals: &'a mut Seen,
}

pub(super) async fn run(
    dir: &std::path::Path,
    clocks: [i64; 3],
    early: bool,
    steps: &[Step],
    kit: &mut features::Kit,
    t: &mut Trace,
    totals: &mut Seen,
) {
    let mut h = discovery::fresh(dir, clocks).await;
    h.early = early;
    std::mem::swap(&mut h.features, kit);
    let mut run = Run {
        heads: vec![h.head.clone()],
        h: &mut h,
        linked: None,
        totals,
    };
    let mut progress = Progress(steps, 0);
    run.h.check(false);
    for (index, &step) in steps.iter().enumerate() {
        progress.1 = index;
        let actor = match step {
            Step::Post(i, ..)
            | Step::Confirm(i, ..)
            | Step::Roster(i, ..)
            | Step::Interrupt(i, ..)
            | Step::Link(i, ..)
            | Step::Restart(i)
            | Step::Work(i)
            | Step::Damage(i, ..) => Some(i),
            Step::Fail(f) => Some(f.peer),
            Step::Restore(step) => step.actor(),
            Step::Drain => None,
        };
        first::step(
            "helper",
            index,
            actor,
            format_args!("{step:?} linked={:?}", run.linked),
        );
        run.step(step, t).await;
        if run.failures().iter().any(|&n| n > 0) {
            // A later commit can release an offer that a fault stopped.
            run.h.quiet().await;
            run.h.learn_chats();
        }
        run.h.check(false);
    }
    progress.1 = steps.len();
    first::step("helper", steps.len(), None, format_args!("finish"));
    run.finish(t).await;
    totals.count("helpers");
    h.count_pages(0, None, totals);
    totals.many("introduced", h.run.introduced);
    h.count_workers(totals);
    h.emit_released(t);
    for p in &h.peers {
        h.features.count(p, h.posts.values().map(|(w, _)| w));
    }
    std::mem::swap(&mut h.features, kit);
    for p in &h.peers {
        live::close(p).await;
    }
}

struct Progress<'a>(&'a [Step], usize);
impl Drop for Progress<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("helper step {}: {:?}", self.1, self.0);
        }
    }
}

pub(super) fn gone(p: &Peer, remote: DeviceId) -> bool {
    p.node.inspect_sync(|keeper, _, _, _| {
        keeper
            .snapshot(remote, 0)
            .is_none_or(|s| s.links.is_empty())
    })
}

impl Run<'_> {
    async fn step(&mut self, step: Step, t: &mut Trace) {
        // These check exact states.
        if matches!(
            step,
            Step::Interrupt(..) | Step::Damage(..) | Step::Restore(_)
        ) {
            self.h.heal().await;
        }
        match step {
            Step::Post(i, r) => self.post(i, r).await,
            Step::Confirm(i, r, d) => {
                self.h.confirm(i, r, d).await;
            }
            Step::Roster(i, d) => self.roster(i, d).await,
            Step::Interrupt(i, r, at, forward) => self.interrupt(i, r, at, forward, t).await,
            Step::Link(leaf, cut) => {
                let old = self.linked;
                self.unlink(t).await;
                if old != Some(leaf) {
                    self.link(leaf, cut).await;
                }
            }
            Step::Restart(i) => self.restart(i).await,
            Step::Work(i) => {
                self.h.work(i).await;
            }
            Step::Damage(i, r, all, page) => self.damage(i, r, (all, page), t).await,
            Step::Fail(f) => {
                self.h.peers[f.peer].fail(f.after, f.n);
                self.totals.count("faults");
            }
            Step::Restore(restore::Step::Apart) => self.unlink(t).await,
            Step::Restore(restore::Step::Meet(leaf)) => {
                self.unlink(t).await;
                self.link(leaf, None).await;
                self.h.settle_edges(&[leaf], &[]).await;
                self.check_edge(leaf);
            }
            Step::Restore(restore::Step::Late(i, changed, pick)) => {
                self.unlink(t).await;
                self.h.hold = true;
                self.link(i, None).await;
                self.h.late(i, i, changed, pick, self.totals).await;
                self.h.settle_edges(&[i], &[]).await;
                self.check_edge(i);
            }
            Step::Restore(step) => {
                if matches!(
                    step,
                    restore::Step::Copy(_) | restore::Step::PutBack(_) | restore::Step::Lose(..)
                ) {
                    self.unlink(t).await;
                }
                self.h.restore(step, t, self.totals).await;
                // A head that only this device had is gone too.
                let last = usize::try_from(self.h.head.version).unwrap();
                self.heads.truncate(last);
            }
            Step::Drain => {
                if let Some(leaf) = self.linked {
                    self.h.settle_edges(&[leaf], &[]).await;
                    self.check_edge(leaf);
                }
                self.h.finish(&[0, 1, 2]).await;
            }
        }
    }

    /// The helper cannot sign the wraps again. It still gives the post to the
    /// other person, whose copy waits until somebody returns the wrap.
    async fn damage(&mut self, i: usize, r: Room, (all, page): (bool, bool), t: &mut Trace) {
        self.unlink(t).await;
        // The first post begins a private chat.
        self.post(i, r).await;
        if page {
            self.h.page(i, r, usize::from(all), self.totals).await;
        }
        self.link(i, None).await;
        self.h.settle_edges(&[i], &[]).await;
        self.check_edge(i);
        self.unlink(t).await;
        let j = 3 - i;
        let seed = self.h.peers[j].seed;
        let (post, event, key) = self.h.last_post(i, r);
        let wraps = self.h.originals.iter().filter_map(|(&(room, hash), o)| {
            let to = o.wrap.filter(|w| room == r && w.key == key)?.to;
            (all || to == seed).then_some((to, hash))
        });
        let wraps: Vec<_> = wraps.filter(|&(_, w)| self.h.held(0, r, w)).collect();
        // A wrap that the other person already has is not read again.
        if !wraps.iter().any(|&(to, _)| to == seed)
            || wraps.iter().any(|&(_, w)| self.h.held(j, r, w))
        {
            return;
        }
        for &(_, hash) in &wraps {
            self.h.peers[0].node.shutdown().await.unwrap();
            let fault = DiskCorruption::CorruptSyncRecord {
                audience_id: r.a(),
                id: hash,
                bytes: vec![0xff],
            };
            self.h.reopen(0, Some(fault)).await;
            self.h.quiet.unread.insert((1, r, hash));
        }
        // With the wrap of the writer left, the key can always come back.
        if all {
            self.h.quiet.unsigned.insert((r, key));
        }
        self.link(j, None).await;
        while self.h.unread_at(1) > 0 {
            // A session closes the chat when it finds one or more of them.
            self.h.settle_edges(&[j], &[0]).await;
            let unread = &self.h.quiet.unread;
            let found = wraps.iter().map(|&(_, hash)| hash);
            let found = found.filter(|&w| unread.contains(&(1, r, w)) && !self.h.held(0, r, w));
            let found: Vec<_> = found.collect();
            assert!(!found.is_empty());
            for hash in found {
                self.h.quiet.unread.remove(&(1, r, hash));
                self.h.peers[0].model.saved.remove(&(r, hash));
                self.h.hole(1, r, hash);
            }
            while self.h.shares(0, r) {
                assert!(self.h.step(0).await);
            }
        }
        self.h.settle_edges(&[j], &[]).await;
        self.check_edge(j);
        let row = self.h.peers[j].node.record(r.a(), post).unwrap().unwrap();
        assert_eq!(row.status, Status::Key);
        self.totals.count(UNSIGNED);
        if page {
            self.totals.count(PAGE_KEYLESS);
            let nodes = [j, i].map(|p| &self.h.peers[p].node);
            let entry = (id(self.h.peers[i].seed), event);
            let late = search::Late::ask(nodes[0], nodes[1], r.a(), entry);
            self.h.late_page.set(late.map(|late| (seed, late)));
        }
    }

    // Each person starts a private chat when they first need it. Both can
    // do so before the helper has told either of them about the other.
    async fn post(&mut self, i: usize, r: Room) {
        if r.dm() && !self.h.peers[i].model.established(r) {
            let p = &mut self.h.peers[i];
            let join = Join(r, p.seed);
            p.act("commit", || p.node.create_dm(r.body())).await;
            p.learn(&join, join.event().as_ref());
            self.h.attested(i, r);
            self.totals.count("created");
            if self.linked == Some(i) {
                assert!(self.introduced(i).await);
                self.learn(i);
            }
        }
        self.h.post(i, r, self.totals).await;
    }

    async fn roster(&mut self, i: usize, d: u8) {
        let kind = if self.h.head.listed(d) {
            Missing
        } else if d == 4 {
            Approved(1, 3)
        } else {
            Approved(2, 2)
        };
        self.h.head = self.h.head.next().with(d, kind);
        self.heads.push(self.h.head.clone());
        let before = self.failures();
        self.h.peers[i].hear(&self.h.head).await;
        self.totals.count("rosters");
        if let Some(leaf) = self.linked
            && (i == 0 || i == leaf)
        {
            if self.introduced(leaf).await {
                self.learn(leaf);
            } else {
                // The other end could not save the head.
                assert!(self.failures()[leaf - i] > before[leaf - i]);
                self.lost(leaf, None).await;
            }
        }
    }

    fn failures(&self) -> Vec<usize> {
        self.h.peers.iter().map(Peer::failures).collect()
    }

    // Wait until both ends share one head and know the same private chats,
    // or until the Link is lost. One that a fault stopped comes later.
    async fn introduced(&self, leaf: usize) -> bool {
        let (hub, person) = (&self.h.peers[0], &self.h.peers[leaf]);
        let version = hub.model.head.version.max(person.model.head.version);
        let cut = if leaf == 1 {
            &self.h.connected
        } else {
            &self.h.secondary
        };
        let known = |p: &Peer, remote: DeviceId| {
            p.node.inspect_sync(|keeper, trust, _, _| {
                let agreed = trust.roster().version() == version
                    && keeper
                        .snapshot(remote, 0)
                        .and_then(|s| s.generation)
                        .is_some_and(|h| keeper.agreed(h));
                (agreed, PRIVATE.map(|r| trust.body(r.a()).is_some()))
            })
        };
        let stopped = |r: Room| {
            let blockers = [hub, person].into_iter().flat_map(Peer::blockers);
            blockers
                .into_iter()
                .any(|b| b.kind == "offer" && b.room == Some(r))
        };
        let mut progress = Moves::new([&hub.node, &person.node]);
        loop {
            progress.seen();
            if cut.as_ref().unwrap().is_cancelled() {
                return false;
            }
            let ours = known(hub, id(person.seed));
            let theirs = known(person, id(1));
            let mut rooms = PRIVATE.into_iter().zip(ours.1.into_iter().zip(theirs.1));
            if ours.0 && theirs.0 && rooms.all(|(r, (a, b))| a == b || stopped(r)) {
                return true;
            }
            tokio::select! {
                _ = cut.as_ref().unwrap().cancelled() => {}
                () = progress.changed() => {}
            }
        }
    }

    // Only an introduction or a Hello can teach these two facts.
    fn learn(&mut self, leaf: usize) {
        for i in [0, leaf] {
            let trust = self.h.peers[i].node.trust().unwrap();
            let version = usize::try_from(trust.roster().version()).unwrap();
            self.h.peers[i].see_head(&self.heads[version - 1]);
        }
        self.h.learn_chats();
    }

    async fn link(&mut self, leaf: usize, cut: Option<Cut>) {
        assert!(self.linked.is_none());
        let traffic = self.h.wire_of(leaf).clone();
        traffic.lock().unwrap().introduction = cut;
        let (hub, person) = (&self.h.peers[0], &self.h.peers[leaf]);
        assert!(gone(hub, id(person.seed)) && gone(person, id(1)));
        let (from, to) = if leaf == 1 {
            (hub, person)
        } else {
            (person, hub)
        };
        let release = CancellationToken::new();
        if self.h.early && !self.h.hold {
            release.cancel();
        }
        let marks = [hub, person].map(Peer::mark);
        let before = self.failures();
        let lost = from
            .route
            .connect(&from.node, &to.node, traffic.clone(), release.clone());
        if leaf == 1 {
            self.h.connected = Some(lost);
        } else {
            self.h.secondary = Some(lost);
        }
        self.linked = Some(leaf);
        let up = self.introduced(leaf).await;
        if let Some(cut) = cut
            && traffic.lock().unwrap().introduction.take().is_none()
        {
            self.totals
                .count(format!("introduction cut {:?}", cut.part));
        } else if up {
            for (i, mark) in [0, leaf].into_iter().zip(marks) {
                self.h.peers[i].released("contact", mark);
            }
            self.h.pass(release);
            self.learn(leaf);
            return;
        } else {
            // A record cut can beat this task when streams open early.
            // A newer head can also meet a disk that cannot save it.
            assert!(traffic.lock().unwrap().prefix.is_some() || self.failures() != before);
        }
        self.lost(leaf, None).await;
    }

    async fn up(&mut self, leaf: usize) {
        while self.linked.is_none() {
            self.link(leaf, None).await;
        }
    }

    // The transport is gone. Learn what reached either device before that.
    async fn lost(&mut self, leaf: usize, closed: Option<usize>) {
        let cut = if leaf == 1 {
            self.h.connected.take()
        } else {
            self.h.secondary.take()
        };
        cut.unwrap().cancelled().await;
        self.linked = None;
        for (i, remote) in [(0, leaf), (leaf, 0)] {
            let remote = id(self.h.peers[remote].seed);
            let p = &self.h.peers[i];
            let mut progress = Moves::new([&p.node]);
            while !gone(p, remote) {
                progress.changed().await;
            }
            // A closed node has nothing left in its queue.
            if closed != Some(i) {
                p.node.barrier().await.unwrap();
            }
        }
        self.learn(leaf);
    }

    async fn unlink(&mut self, t: &mut Trace) {
        match self.linked.take() {
            Some(1) => {
                let cut = self.h.connected.take().unwrap();
                self.h.disconnect_edge(1, cut, t).await;
            }
            Some(_) => self.h.disconnect_secondary(t).await,
            None => {}
        }
    }

    async fn restart(&mut self, i: usize) {
        self.h.peers[i].node.shutdown().await.unwrap();
        if let Some(leaf) = self.linked
            && (i == 0 || i == leaf)
        {
            self.lost(leaf, Some(i)).await;
            self.totals.count("linked restarts");
        }
        self.totals.count("restarts");
        self.h.reopen(i, None).await;
    }

    // Cut inside the Records frame of one fresh post: first on its way to
    // the helper, then also from the helper to the other person.
    async fn interrupt(&mut self, i: usize, r: Room, at: usize, forward: bool, t: &mut Trace) {
        self.unlink(t).await;
        self.h.finish(&[0, 1, 2]).await;
        self.post(i, r).await;
        let (hash, event, _) = self.h.last_post(i, r);
        for (leaf, receiver) in [(i, 0), (3 - i, 3 - i)] {
            if leaf != i {
                if !forward {
                    break;
                }
                self.up(i).await;
                self.h.settle_edges(&[i], &[]).await;
                self.check_edge(i);
                self.unlink(t).await;
            }
            let saved = |h: &History| h.peers[receiver].node.record(r.a(), hash).unwrap();
            let traffic = self.h.wire_of(leaf).clone();
            let target = link::Target::Post(id(self.h.peers[i].seed), event);
            traffic.lock().unwrap().arm(target, at);
            assert!(saved(self.h).is_none());
            self.link(leaf, None).await;
            if self.linked.is_some() {
                self.lost(leaf, None).await;
            }
            let prefix = traffic.lock().unwrap().prefix.take().unwrap();
            assert_eq!((prefix.hash, prefix.push), (hash, false));
            assert!(saved(self.h).is_none());
            let side = if leaf == i { "same" } else { "other" };
            self.totals.count(format!("helper cut {side}"));
        }
    }

    // After one settled Link its two ends hold the same originals.
    fn check_edge(&mut self, leaf: usize) {
        self.h.check(false);
        for &(r, hash) in self.h.originals.keys() {
            let held = [0, leaf].map(|i| self.h.held(i, r, hash));
            assert_eq!(held[0], held[1], "{r:?} {hash:?} leaf={leaf}");
        }
        for i in [0, leaf] {
            assert!(self.h.peers[i].node.jobs(0).unwrap().is_empty());
        }
    }

    // Both people need the last words of the other, and each answer can be
    // new again. They finish without ever being online together.
    async fn finish(&mut self, t: &mut Trace) {
        let mut leaf = self.linked.unwrap_or(1);
        for turn in 0.. {
            assert!(turn < 6, "the helper keeps finding new work");
            if self.linked != Some(leaf) {
                self.unlink(t).await;
                self.up(leaf).await;
            }
            self.h.settle_edges(&[leaf], &[]).await;
            self.check_edge(leaf);
            let h = &*self.h;
            if h.peers.iter().enumerate().all(|(i, p)| {
                p.model.head.version == h.head.version
                    && p.node.jobs(0).unwrap().is_empty()
                    && h.originals.keys().all(|&(r, hash)| h.held(i, r, hash))
            }) {
                break;
            }
            leaf = 3 - leaf;
        }
        for p in &self.h.peers {
            p.node.barrier().await.unwrap();
        }
        self.h.look_anew();
        self.h.check(true);
        self.check_origins();
        // The helper is linked and knows every record, but it may not read
        // any chat. So no person gives it a file.
        for leaf in 1..=2 {
            self.h.take_files(0, leaf).await;
        }
    }

    // Everything a person did not sign came from the helper, and a copy
    // there is no delivery to a reader.
    fn check_origins(&self) {
        for p in &self.h.peers {
            for &(r, hash) in self.h.originals.keys() {
                let row = p.node.record(r.a(), hash).unwrap().unwrap();
                assert!(!row.delivered);
                let Some(origin) = row.origin else {
                    // Introduce carries the first attestation of a chat.
                    assert!(row.signer == id(p.seed) || row.kind == Kind::Attestation);
                    continue;
                };
                // Either person can return what the helper forgot.
                let returned = p.seed == 1 && self.h.restored.lost(1, r, hash);
                let source = if p.seed == 1 { row.signer } else { id(1) };
                assert!(
                    origin.peer == source || returned,
                    "peer {}: {r:?} {hash:?} {:?} of {:?} came from {:?}",
                    p.seed,
                    row.kind,
                    row.signer,
                    origin.peer
                );
                assert_eq!(origin.audience, r.a());
                let leaf = if p.seed == 3 || origin.peer == id(3) {
                    2
                } else {
                    1
                };
                assert!(self.h.wire_of(leaf).lock().unwrap().sent(origin, hash));
            }
        }
    }
}
