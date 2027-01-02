//! Settle some Links of the hub while its other devices stay offline or
//! keep saved work back. `History::drain` needs every device on a Link.
use super::*;
use lalia_node::LinkClock;
use lalia_node::sync::{Class, WorkItem};
use lalia_proto::sync::pair::Reason;

// The scope both devices negotiate, from the model of one of them.
pub(super) fn scope(m: &Model, r: Room, pair: [u8; 2]) -> SyncScope {
    let own = |d: u8| {
        if !m.available(r) || !m.head.active(d) {
            SyncScope::None
        } else if m.reads(r, d) || m.head.kind(d) == Blind {
            SyncScope::Full
        } else if m.departed(r, d) {
            SyncScope::Controls
        } else {
            SyncScope::None
        }
    };
    own(pair[0]).min(own(pair[1]))
}

impl History {
    pub(super) fn helper(&self) -> bool {
        self.head.kind(1) == Blind
    }

    pub(super) fn wire_of(&self, leaf: usize) -> &Arc<Mutex<link::Traffic>> {
        if leaf == 1 {
            &self.traffic
        } else {
            &self.secondary_traffic
        }
    }

    pub(super) fn held(&self, i: usize, r: Room, hash: EntryHash) -> bool {
        let row = self.peers[i].node.record(r.a(), hash).unwrap();
        row.is_some_and(|row| row.damage.is_none())
    }

    // A learned DM asks this device for its own attestation. It is the one
    // job whose output `step` does not know.
    pub(super) async fn work(&mut self, i: usize) -> bool {
        let p = &self.peers[i];
        if p.auto {
            return self.step(i).await;
        }
        let needs = |r: &Room| p.node.trust().unwrap().needs_attestation(r.a());
        let needed: Vec<_> = PRIVATE.into_iter().filter(needs).collect();
        let mut failed = false;
        while needed.iter().any(needs) {
            // A peer can return a lost attestation before this runs. Then
            // it signs the one of the other chat.
            let before = p.mark();
            match p.attempt(before, p.node.step_due(Some(Class::Attest)).await) {
                Some(true) => {}
                // After a fault the timer brings it back.
                Some(false) => {
                    let blockers = p.blockers();
                    let stopped = |r: Room| {
                        let mut here = blockers.iter();
                        here.any(|b| b.kind == "attest" && b.room == Some(r))
                    };
                    let stay = |r: &Room| needs(r) && !stopped(*r);
                    assert!(!needed.iter().any(stay), "attestations stay due");
                    break;
                }
                None => {
                    failed = true;
                    break;
                }
            }
        }
        // Another chat can arrive during that turn. Its new attestation
        // can be byte for byte the one lost with the last store.
        let mut signed: BTreeSet<_> = needed.into_iter().filter(|r| !needs(r)).collect();
        signed.extend(self.restored.signed_again(p));
        if signed.is_empty() && !failed {
            return self.step(i).await;
        }
        for r in signed {
            self.attested(i, r);
        }
        true
    }

    pub(super) fn attested(&mut self, i: usize, r: Room) {
        // The chat can have arrived just before this turn. The others look
        // later: they can have it from this word, which has no name yet.
        self.learn_at(i);
        let p = &mut self.peers[i];
        let attestation = trust::sign_attestation(&seed_sk(p.seed), r.a()).unwrap();
        let hash = entry_envelope_hash(&attestation);
        let saved = p.node.record(r.a(), hash).unwrap().unwrap();
        assert_eq!((saved.kind, saved.damage), (Kind::Attestation, None));
        assert_eq!(saved.raw, attestation.as_bytes());
        self.restored.attested(r, hash);
        p.model.witnesses.insert((r, p.seed));
        self.originals
            .entry((r, hash))
            .or_insert_with(|| share::Original::attestation(attestation));
    }
}

/// Enough for every schedule here. Only sessions that start each other
/// again without a new cause pass it.
const LIVE: usize = 2000;
/// Longer than any turn that only wakes itself, as a scan does.
const QUIET: usize = 32;

/// What has to finish. An automatic device always runs its own jobs.
#[derive(Clone, Copy)]
pub(super) struct Goal<'a> {
    /// The devices whose jobs a test turn runs.
    pub(super) run: &'a [usize],
    /// The devices that must agree with the hub.
    pub(super) leaves: &'a [usize],
    /// Every reader must have shown and confirmed everything.
    pub(super) all: bool,
}

/// Something unfinished, and the devices that could hold it back.
#[derive(Debug)]
struct Open {
    at: Vec<usize>,
    room: Option<Room>,
    /// Only the preparing of a chat has a wait of its own.
    rebuild: bool,
    blocked: Option<&'static str>,
    // Only shown.
    _what: String,
}

fn open(at: &[usize], room: Option<Room>, what: impl std::fmt::Debug) -> Open {
    Open {
        at: at.to_vec(),
        room,
        rebuild: false,
        blocked: None,
        _what: format!("{what:?}"),
    }
}

impl History {
    /// The jobs and attestations that a device has yet to finish.
    fn due(&self, i: usize) -> Vec<Open> {
        let n = &self.peers[i].node;
        let trust = n.trust().unwrap();
        let named = |a| ROOMS.into_iter().find(|r| Some(r.a()) == a);
        let jobs = n.jobs(0).unwrap();
        let jobs = jobs.iter().map(|j| {
            let room = named(j.position.audience);
            open(&[i], room, ("job", j.position.kind))
        });
        let attest = trust.dm_ids().filter(|&a| trust.needs_attestation(a));
        let read = ROOMS.into_iter().filter(|r| {
            let status = n.chat_state(r.a()).unwrap().0;
            !matches!(status, ChatStatus::Ready { .. } | ChatStatus::Denied)
        });
        jobs.chain(attest.map(|a| open(&[i], named(Some(a)), "attestation")))
            .chain(read.map(|r| Open {
                rebuild: true,
                ..open(&[i], Some(r), "rebuild")
            }))
            .collect()
    }

    fn apart(&self, leaf: usize, r: Room, all: bool) -> Vec<Open> {
        let mut found = Vec::new();
        let seeds = [0, leaf].map(|i| self.peers[i].seed);
        let ends = |what: &'static str| open(&[0, leaf], Some(r), what);
        let [hub, other] = [0, leaf].map(|i| self.learned(&self.peers[i], r));
        if r.dm() && !bridge::private(id(seeds[0]), id(seeds[1])).contains(&r.a()) {
            assert!(!other, "a bridge learned of {r:?}");
            for (i, j) in [(0, 1), (1, 0)] {
                let trust = self.peers[[0, leaf][i]].node.trust().unwrap();
                let session = trust.session(id(seeds[j]), r.a());
                assert_eq!(session, SyncScope::None, "{r:?} with a bridge");
            }
            return found;
        }
        match [hub, other] {
            [true, true] => {}
            // Nobody here has started it.
            [false, false] => return found,
            _ => return vec![ends("unknown chat")],
        }
        let mut needed = SyncScope::None;
        for (i, j) in [(0, leaf), (leaf, 0)] {
            let (p, other) = (&self.peers[i], &self.peers[j]);
            let trust = p.node.trust().unwrap();
            needed = trust.session(id(other.seed), r.a());
            assert_eq!(
                needed,
                scope(&p.model, r, seeds),
                "{r:?} at {} with {}: head {} of {} in the model",
                p.seed,
                other.seed,
                trust.roster().version(),
                p.model.head.version
            );
            if needed != SyncScope::None && !p.settled(other, r.a()) {
                found.push(ends("not in sync"));
            }
        }
        if !found.is_empty() {
            // Only the history of the limits refuses, and it asks for less.
            return if !all && self.refusing(leaf, r) {
                Vec::new()
            } else {
                found
            };
        }
        if needed == SyncScope::Full
            && self
                .originals
                .keys()
                .any(|&(room, hash)| room == r && self.held(0, r, hash) != self.held(leaf, r, hash))
        {
            found.push(ends("different records"));
        }
        found
    }

    fn unfinished(&self, goal: Goal<'_>) -> Vec<Open> {
        let mut found = Vec::new();
        for (i, p) in self.peers.iter().enumerate() {
            if p.route.due().is_some_and(|due| due <= p.route.now()) {
                found.push(open(&[], None, "a timer on its way"));
            }
            if let Some(what) = p.node.files_move() {
                found.push(open(&[i], None, format!("file: {what}")));
            }
            let blockers = p.blockers();
            found.extend(blockers.iter().map(|b| Open {
                blocked: Some(b.kind),
                ..open(&[i], b.room, b)
            }));
            if p.auto || goal.run.contains(&i) {
                found.extend(self.due(i));
            }
            if goal.leaves.contains(&i) || (i == 0 && !goal.leaves.is_empty()) {
                for ((_, a), (_, dirty)) in p.node.live_streams() {
                    if dirty {
                        let room = ROOMS.into_iter().find(|r| r.a() == a);
                        found.push(open(&[i], room, "stream"));
                    }
                }
            }
        }
        for &leaf in goal.leaves {
            // An idle device opens no chat that still waits for one of its
            // jobs, Inclusion or Share.
            let shut = |r: Room| {
                [0, leaf].into_iter().any(|i| {
                    let p = &self.peers[i];
                    let idle = !p.auto && !goal.run.contains(&i);
                    idle && !p.node.inclusion_page(r.a(), 0, 1).unwrap().1
                })
            };
            let rooms = ROOMS.into_iter().filter(|&r| !shut(r));
            found.extend(rooms.flat_map(|r| self.apart(leaf, r, goal.all)));
        }
        if goal.all {
            let everyone: Vec<_> = (0..self.peers.len()).collect();
            for p in &self.peers {
                let snap = p.node.observe_snapshot().unwrap();
                for r in p.rooms() {
                    let shown = snap.accepted_ids(r.a(), 1000).unwrap().len();
                    let posts = self.expected(r).len();
                    if !self.confirmed(p, r) || posts != shown {
                        let waiting = p.node.unconfirmed(r.a()).unwrap();
                        let what = format!(
                            "device {} shows {shown} of {posts} posts, {waiting} unconfirmed",
                            p.seed
                        );
                        found.push(open(&everyone, Some(r), what));
                    }
                }
            }
        }
        found
    }

    pub(super) fn converged(&self) -> bool {
        let run = self.everyone();
        let goal = Goal {
            run: &run,
            leaves: &run[1..],
            all: true,
        };
        self.unfinished(goal).is_empty()
    }

    // Every open thing must have a fault of its own chat on a device that
    // could finish it. A lost trigger next to a real fault stays visible.
    fn explained(&self, found: &[Open]) -> bool {
        let blockers: Vec<_> = self.peers.iter().map(Peer::blockers).collect();
        found.iter().all(|o| {
            o.at.iter().any(|&i| {
                let mut here = blockers[i].iter();
                here.any(|b| b.room.is_none() || b.room == o.room)
                    || o.rebuild && o.room.is_some_and(|r| self.peers[i].rebuild_waits(r))
            })
        })
    }

    fn moves(&self) -> Moves {
        Moves::new(self.peers.iter().map(|p| &p.node))
    }

    /// Each barrier passes through the writer and the one executor that all
    /// nodes share. Clocks stand still, so nothing else can happen between.
    async fn calm(&self, moves: &Moves) -> bool {
        for _ in 0..QUIET {
            for p in &self.peers {
                p.node.barrier().await.unwrap();
            }
            if moves.moved() {
                return false;
            }
        }
        true
    }

    pub(super) async fn quiet(&self) {
        while !self.calm(&self.moves()).await {}
    }

    pub(super) fn work_done(&self) -> [usize; 2] {
        let sum = |f: fn(&Peer) -> usize| self.peers.iter().map(f).sum();
        [sum(Peer::commits), sum(|p| p.wiring.starts())]
    }

    /// Run until nothing can happen while the clocks stand still. True if
    /// all is done. Otherwise named faults hold back everything else.
    pub(super) async fn run_out(&mut self, goal: Goal<'_>) -> bool {
        let mut moves = self.moves();
        let before = self.work_done();
        loop {
            moves.seen();
            let [commits, starts] = self.work_done();
            let [commits, starts] = [commits - before[0], starts - before[1]];
            let busiest = commits.max(starts).max(self.run.busiest);
            self.run.busiest = busiest;
            assert!(
                busiest < LIVE,
                "live loop: {commits} commits and {starts} session starts without a new cause{}",
                self.state()
            );
            self.check_starts();
            let mut advanced = self.absorb();
            for &i in goal.run {
                advanced |= self.work(i).await;
            }
            if advanced {
                continue;
            }
            // Look only at a state that stays.
            if !self.calm(&moves).await {
                continue;
            }
            if goal.all && !self.autos() {
                self.check(false);
            }
            for i in 0..self.peers.len() {
                for r in ROOMS {
                    self.check_transfer(i, r);
                }
            }
            let found = self.unfinished(goal);
            if moves.moved() {
                continue;
            }
            if found.is_empty() {
                return true;
            }
            if self.explained(&found) {
                return false;
            }
            let missing = || format!("nothing can run: {found:?}{}", self.state());
            let _pending = first::waiting(|| {
                let open: Vec<_> = found
                    .iter()
                    .map(|o| {
                        // A blocker also has a disk error, which can name a path.
                        let reason = o.blocked.unwrap_or(&o._what);
                        format!("peers {:?} {:?}: {reason}", o.at, o.room)
                    })
                    .collect();
                format!("settle {}", open.join("; "))
            });
            worker::waits_or("a step of any device", missing, moves.changed()).await;
        }
    }

    /// Finish. Where a fault stopped something, only time passes.
    pub(super) async fn settle(&mut self, goal: Goal<'_>) {
        let mut since = BTreeMap::new();
        while !self.run_out(goal).await {
            self.peers.iter().for_each(Peer::check_timer);
            let mut prepares = false;
            for (i, p) in self.peers.iter().enumerate() {
                // Any other device gets no turn, so its chats just wait.
                let runs = p.auto || goal.run.contains(&i);
                if let Some(due) = p.rebuild_first().filter(|_| runs) {
                    // Whatever can run has run, so this moment is still to come.
                    assert!(
                        p.route.now() < due,
                        "the time of a chat came and it was not prepared{}",
                        self.state()
                    );
                    p.route.reach(due);
                    prepares = true;
                }
            }
            if prepares {
                continue;
            }
            let blocked = |p: &&Peer| !p.blockers().is_empty();
            let marks: Vec<_> = (self.peers.iter().filter(blocked))
                .map(|p| {
                    let due = p.route.due();
                    let folders = p.node.files_due() == due
                        && p.node.store_due().is_some_and(|s| Some(s) > due);
                    (p.seed, due, p.dials_at(due), folders, p.mark())
                })
                .collect();
            let at = |due: &Option<u64>| due.unwrap_or_else(|| panic!("no timer{}", self.state()));
            for (seed, due, ..) in &marks {
                self.peers[self.index(*seed)].route.advance(at(due));
            }
            self.run_out(goal).await;
            // A lost Link may have waited for less time than the store.
            for (seed, due, _, folders, mark) in
                marks.into_iter().filter(|(_, _, dials, ..)| !dials)
            {
                let p = &self.peers[self.index(seed)];
                // Or the time for a peer's disk or a file folder came first.
                // No other wait makes the own one longer.
                let first = *since.entry(seed).or_insert(due);
                if (p.wiring.peer_failed() || folders) && p.still_stopped(&mark) {
                    // The longest wait, WAIT_MS[1] in proto's retry.rs.
                    let soon = first.is_some_and(|at| p.route.now() - at < 900_000);
                    assert!(soon, "an own fault waits too long{}", self.state());
                    continue;
                }
                since.remove(&seed);
                p.released("timer", mark);
            }
        }
        if goal.all {
            self.still().await;
        }
    }

    /// Nothing is stopped and every Link is up. Then time alone changes
    /// nothing. Only a device that waited for a peer can still have a timer.
    /// It finds nothing to do and ends.
    async fn still(&self) {
        self.files_done().await;
        let before = self.work_done();
        for p in &self.peers {
            p.check_timer();
            if !p.wiring.peer_failed() {
                let folders = self.folder_due(p);
                assert_eq!(p.route.due(), folders, "a timer runs{}", self.state());
            }
            p.route.advance(p.route.now() + 3_600_000);
        }
        self.quiet().await;
        self.files_rest().await;
        for p in &self.peers {
            p.check_timer();
            let folders = self.folder_due(p);
            assert_eq!(p.route.due(), folders, "a timer runs{}", self.state());
        }
        assert_eq!(self.work_done(), before, "time alone started work");
    }

    /// Run the jobs of these devices, whatever the Links do.
    pub(super) async fn finish(&mut self, run: &[usize]) {
        self.settle(Goal {
            run,
            leaves: &[],
            all: false,
        })
        .await;
    }

    // Devices in `idle` keep their saved jobs but still answer their Links.
    pub(super) async fn settle_edges(&mut self, leaves: &[usize], idle: &[usize]) {
        let run: Vec<_> = std::iter::once(0)
            .chain(leaves.iter().copied())
            .filter(|i| !idle.contains(i))
            .collect();
        self.settle(Goal {
            run: &run,
            leaves,
            all: false,
        })
        .await;
    }

    /// A broken disk elsewhere must not keep the hub from its own work. That
    /// waits for the hub's own time, and the broken device for the other.
    async fn own_fault(
        &mut self,
        broken: usize,
        OwnFault { tries, room }: OwnFault,
        goal: Goal<'_>,
        totals: &mut Seen,
    ) {
        let route = self.peers[0].route.clone();
        let mut wait = 1000;
        for _ in 0..tries {
            if self.run_out(goal).await || !self.peers[0].waits_for_peer() {
                return; // The broken device had nothing to save from here.
            }
            let due = route.now() + wait;
            assert_eq!(
                self.peers[0].due_beside_folders(),
                Some(due),
                "wrong wait{}",
                self.state()
            );
            route.advance(due);
            wait = (2 * wait).min(900_000);
        }
        if self.run_out(goal).await || !self.peers[0].waits_for_peer() {
            return;
        }
        let theirs = route.now() + wait;
        assert_eq!(
            self.peers[0].due_beside_folders(),
            Some(theirs),
            "wrong wait{}",
            self.state()
        );
        self.peers[0].fail(0, disk::BROKEN);
        self.post(3 - broken, room, totals).await;
        self.run_out(goal).await;
        // A clean-up commit after repair would release work before the
        // hub's own timer. Only this device is about to be repaired.
        self.files_rest_at(&[&self.peers[0]]).await;
        let stopped = self.peers[0].blockers();
        self.peers[0].mend();
        if stopped.is_empty() {
            return; // The hub does not read this chat.
        }
        let own = route.now() + 1000;
        assert_eq!(
            self.peers[0].due_beside_folders(),
            Some(own),
            "an own fault waits for another's disk{}",
            self.state()
        );
        let mark = self.peers[0].mark();
        // The pairs that wait for the broken device must not start. Over one
        // that still stands the new post goes on, and its disk stops that.
        let waiting = self.peers[0].stopped_pairs(Reason::PeerFailed);
        let starts = self.peers[0].wiring.started();
        let there = self.peers[broken].stopped_pairs(Reason::Local);
        let tried = self.peers[broken].commits();
        route.advance(own);
        self.run_out(goal).await;
        self.peers[0].released("timer", mark);
        let now = self.peers[0].wiring.started();
        for key in &waiting {
            assert_eq!(now[key], starts[key], "an own fault tried another's disk");
        }
        let tried = self.peers[broken].commits() - tried;
        let mut stopped = self.peers[broken].stopped_pairs(Reason::Local);
        stopped.retain(|key| !there.contains(key));
        eprintln!("own-fault {room:?} waiting={waiting:?} tried={tried} stopped={stopped:?}");
        assert_eq!(tried, stopped.len(), "an own fault tried another's disk");
        assert!(stopped.iter().all(|&(_, a)| a == room.a()));
        if self.peers[0].waits_for_peer() {
            assert_eq!(
                self.peers[0].due_beside_folders(),
                Some(theirs),
                "an own fault moved the wait"
            );
            totals.count(OWN_FAULT);
        }
    }

    /// Every pair here has started before, so all of them have a limit.
    fn limit_starts(&mut self, causes: impl Fn(&Peer, (DeviceId, AudienceId)) -> usize) {
        let limits = self.peers.iter().map(|p| {
            let starts = p.wiring.started().into_iter();
            starts.map(|(key, n)| (key, n + causes(p, key))).collect()
        });
        self.run.limits = limits.collect();
    }

    fn check_starts(&self) {
        for (p, limits) in self.peers.iter().zip(&self.run.limits) {
            for (key, starts) in p.wiring.started() {
                let limit = limits.get(&key).copied().unwrap_or(0);
                assert!(
                    starts <= limit,
                    "a commit that wrote nothing started a stopped pair: \
                     {key:?} at {} has {starts} starts, not {limit}{}\n{}",
                    p.seed,
                    self.state(),
                    p.wiring.last(key)
                );
            }
        }
    }

    /// To meet, a device moves its clock on to its next dial. A wait for a
    /// store that ends before that would end during the contact, and start once
    /// more what has just stopped there. So it ends now, while all are apart.
    async fn end_waits_before_dials(&mut self) {
        for i in 0..self.peers.len() {
            let route = self.peers[i].route.clone();
            // Read once: a try of the store moves no dial.
            let Some(last) = self.peers[i].last_dial() else {
                continue;
            };
            while let Some(due) = route.due().filter(|&due| due <= last) {
                route.advance(due);
                self.quiet().await;
                while self.work(i).await {
                    self.quiet().await;
                }
            }
        }
    }

    /// The disks of the hub and a leaf stay full. SQLite asks the fault about
    /// every commit that locked the database for writing, also when it wrote
    /// nothing. The commit of a transaction that never did succeeds, and
    /// says nothing about the disk. If it started what a fault stopped, the
    /// two devices could start each other again without end.
    pub(super) async fn both_full(&mut self, plan: Full, t: &mut Trace, totals: &mut Seen) {
        let run = self.everyone();
        let goal = Goal {
            run: &run,
            leaves: &run[1..],
            all: true,
        };
        let failures = [0, 1].map(|i| self.peers[i].failures());
        let (saved, tries) = match plan {
            Full::After { saved, tries } => {
                self.disconnect(t).await;
                (saved, tries)
            }
            Full::LostAcks => {
                self.cross_posts(t, totals).await;
                ([0, 0], 2)
            }
        };
        for (p, saved) in self.peers.iter().zip(saved) {
            p.fail(saved, disk::BROKEN);
        }
        self.connect().await;
        self.run_out(goal).await;
        // From here on neither disk saves anything.
        if [0, 1]
            .iter()
            .all(|&i| self.peers[i].failures() > failures[i])
        {
            let before = [0, 1].map(|i| self.peers[i].wiring.sessions());
            self.disconnect(t).await;
            // Each end agrees on the new contact and then asks for a start.
            // The hub also meets the third device, and any new contact
            // resumes what a fault stopped.
            self.end_waits_before_dials().await;
            let contacts = self.peers.len();
            self.limit_starts(|_, _| contacts);
            self.connect().await;
            self.run_out(goal).await;
            for n in 0..tries {
                let p = &self.peers[n % 2];
                let (i, route) = (id(p.seed), p.route.clone());
                if let Some(due) = route.due() {
                    // The timer starts what stands still here, once.
                    let why = [Reason::Local, Reason::PeerFailed];
                    let stopped = why.map(|why| p.stopped_pairs(why)).concat();
                    self.limit_starts(|p, (peer, a)| {
                        let own = id(p.seed) == i;
                        let other = if own { peer } else { id(p.seed) };
                        usize::from((own || peer == i) && stopped.contains(&(other, a)))
                    });
                    route.advance(due);
                    self.run_out(goal).await;
                }
            }
            self.run.limits.clear();
            // The chats that one disk stopped and the other end completed.
            let ends = [0, 1].map(|i| self.peers[i].wiring.sessions());
            let stopped = [(0, 1), (1, 0)].map(|(i, j)| {
                let mut chats = BTreeSet::new();
                for &session in ends[i][0].difference(&before[i][0]) {
                    let other = Session {
                        peer: id(self.peers[i].seed),
                        ..session
                    };
                    if session.peer == id(self.peers[j].seed) && ends[j][1].contains(&other) {
                        chats.insert(session.audience);
                    }
                }
                chats
            });
            let [hub, leaf] = &stopped;
            if hub.iter().any(|a| leaf.iter().any(|b| a != b)) {
                totals.count(BOTH_FULL);
            }
            eprintln!("peer-full {plan:?} hub={} leaf={}", hub.len(), leaf.len());
        }
        self.peers[..2].iter().for_each(Peer::mend);
        self.settle(goal).await;
    }

    /// One disk stays broken. Its device may try again only when its own
    /// timer is due, later each time. The others wait for that device, and
    /// no commit of theirs moves their timer or makes them try.
    pub(super) async fn outage(&mut self, plan: Outage, t: &mut Trace, totals: &mut Seen) {
        let Outage {
            peer,
            relink,
            post,
            waits,
            meanwhile,
            stop,
        } = plan;
        eprintln!("peer-outage {plan:?}");
        let refused: Vec<_> = self.peers.iter().map(|p| p.node.files_refused()).collect();
        // A wait for a peer can have ended just now. Once that try has gone well
        // for the longest wait, the next fault is a new one.
        for p in &self.peers {
            assert_eq!(p.node.store_due(), None, "the move would be a try");
            p.route.advance(p.route.now() + 900_000);
        }
        self.peers[peer].fail(0, disk::BROKEN);
        if relink {
            self.disconnect(t).await;
            self.connect().await;
        }
        if let Some(room) = post {
            // Only the hub meets everyone.
            let from = usize::from(peer == 0);
            self.post(from, room, totals).await;
        }
        let run: Vec<_> = (0..self.peers.len()).collect();
        let leaves = run[1..].to_vec();
        let goal = Goal {
            run: &run,
            leaves: &leaves,
            all: true,
        };
        let mut wait = 1000;
        for _ in 0..waits {
            if self.run_out(goal).await {
                break; // Nothing had to be saved here.
            }
            for (i, p) in self.peers.iter().enumerate().filter(|(i, _)| *i != peer) {
                // Its clock stands still from here on, so this is the first wait.
                let due = p.due_beside_folders();
                let first = Some(p.route.now() + 1000);
                // The advance can finish a fetch and hit this device's
                // armed file fault. The final drain must clear it too.
                let blocked = p.blockers();
                if !blocked.is_empty() {
                    assert_eq!(blocked.len(), 1, "{blocked:?}");
                    assert_eq!(blocked[0].kind, "file");
                    let stalled = p.node.stalled_work();
                    assert_eq!(stalled[&WorkItem::Files], files::NO_ROOM);
                    assert!(p.node.files_refused() > refused[i]);
                    assert_eq!(p.node.files_due(), first);
                }
                assert!(
                    due == first || (due.is_none() && !p.waits_for_peer()),
                    "peer {i} waits until {due:?}, not {first:?}: {}",
                    p.node.waits()
                );
            }
            let route = self.peers[peer].route.clone();
            let stopped = self.peers[peer].blockers();
            let due = route.now() + wait;
            let waiting = |h: &Self| h.peers[peer].due_beside_folders();
            assert_eq!(waiting(self), Some(due), "wrong wait{}", self.state());
            // A full disk takes this, as it changes nothing. The broken one of
            // the kit refuses each commit, so it works for this one.
            self.peers[peer].mend();
            let node = &self.peers[peer].node;
            let saved = node.save_drafts::<ChatFeature>(Channel.a(), Vec::new());
            saved.await.unwrap();
            self.peers[peer].fail(0, disk::BROKEN);
            assert_eq!(waiting(self), Some(due), "saving nothing moved the wait");
            totals.count(SAVED_NOTHING);
            // A post can take a file away from the others, and their stores
            // note that in their own time.
            let others = self.peers.iter().enumerate();
            let others: Vec<_> = others.filter(|(i, _)| *i != peer).map(|(_, p)| p).collect();
            self.files_rest_at(&others).await;
            let before = self.work_done();
            route.advance(due - 1);
            assert!(!self.run_out(goal).await);
            assert_eq!(self.work_done(), before, "a try before its time");
            // The timer releases file work together. Each fetch can note
            // its progress once before that refusal stops it. StoreFault
            // hides Fetching, but each fetch needs a distinct wanted file
            // and Exchange runs at most one fetch from each linked device.
            let p = &self.peers[peer];
            let rows = p.node.files(&ROOMS.map(Room::a));
            let wanted: BTreeSet<_> = rows
                .iter()
                .filter(|(row, _)| row.bytes == lalia_core::Bytes::Wanted)
                .map(|(row, _)| (row.key.chat, row.file.hash))
                .collect();
            let linked = self
                .peers
                .iter()
                .filter(|q| q.seed != p.seed && p.handle(id(q.seed)).is_some())
                .count();
            let other = stopped.iter().filter(|b| b.kind != "file").count();
            let limit = stopped.len().max(other + wanted.len().min(linked));
            let commits = p.commits();
            route.advance(due);
            assert!(!self.run_out(goal).await);
            let tries = self.peers[peer].commits() - commits;
            let after = self.peers[peer].blockers();
            assert!(
                (1..=limit).contains(&tries),
                "{tries} tries for {stopped:?}, {linked} linked, wanted {wanted:?}, then {after:?}{}",
                self.state()
            );
            totals.count("outage tries");
            wait = (2 * wait).min(900_000);
        }
        if let Some(fault) = meanwhile {
            self.own_fault(peer, fault, goal, totals).await;
        }
        let p = &self.peers[peer];
        if let Some((late, due)) = stop.zip(p.route.due()) {
            // The shutdown meets the timer while it waits or as it fires.
            if late {
                p.route.advance(due);
            }
            totals.count(OUTAGE_STOPS[usize::from(late)]);
            self.restart(peer, t).await;
        } else {
            p.mend();
        }
    }
}

/// The hub's own disk fails for a moment, while the hub has long waited
/// for the broken one.
#[derive(Clone, Copy, Debug)]
pub(super) struct OwnFault {
    /// This often the hub has tried the broken device in vain.
    pub(super) tries: usize,
    /// The other device writes here, and the hub cannot save it.
    pub(super) room: Room,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Full {
    /// Each disk still saves a few commits of a contact.
    After { saved: [usize; 2], tries: usize },
    /// Both disks fill before either can save a proof.
    LostAcks,
}

impl Outage {
    /// The third device, which writes while that of the second is broken, is a
    /// bridge.
    pub(super) fn with_bridge(mut self) -> Self {
        if let Some(fault) = self.meanwhile.as_mut().filter(|_| self.peer == 1) {
            fault.room = Bridged;
        }
        self
    }
}

/// What happens while the disk of `peer` is broken.
#[derive(Clone, Copy, Debug)]
pub(super) struct Outage {
    pub(super) peer: usize,
    pub(super) relink: bool,
    pub(super) post: Option<Room>,
    pub(super) waits: usize,
    pub(super) meanwhile: Option<OwnFault>,
    /// End with a restart: true just after the timer is due, else before.
    pub(super) stop: Option<bool>,
}

fn reader(run: &[usize]) -> Goal<'_> {
    Goal {
        run,
        leaves: &[1],
        all: false,
    }
}

/// The reader has a saved draft, and a fault has stopped one of its jobs.
async fn stopped_job(dir: &std::path::Path) -> History {
    let mut h = History::new(dir, [3_600_000; 2], false).await;
    h.connect().await;
    h.drain(0).await;
    // The first post brings a key, which the reader takes in a job.
    let text = "one".to_owned();
    h.post_text(0, Channel, text, &mut Seen::default()).await;
    assert!(h.run_out(reader(&[])).await);
    let p = &h.peers[1];
    p.save_draft(Channel.a(), "two".into()).await.unwrap();
    h.files_done().await;
    h.peers[1].fail(0, 1);
    h.work(1).await;
    let stalled = h.peers[1].node.stalled_work();
    assert!(
        stalled.keys().any(|item| matches!(item, WorkItem::Job(_))),
        "{stalled:?}"
    );
    h.quiet().await;
    h
}

/// Programs that use a node have only this signal for its jobs. It must not
/// wake them for a saving that changes nothing there.
#[test]
fn progress_tells_when_a_saved_draft_lets_a_job_go_on() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = stopped_job(dir.path()).await;
            let node = h.peers[1].node.clone();
            let save = || node.save_drafts::<ChatFeature>(Channel.a(), Vec::new());
            let progress = node.watch_progress().unwrap();
            save().await.unwrap();
            assert!(node.stalled_work().is_empty());
            assert!(progress.has_changed().unwrap(), "the job goes on silently");
            assert!(h.run_out(reader(&[1])).await);
            h.quiet().await;
            let p = &h.peers[1];
            p.save_draft(Channel.a(), "three".into()).await.unwrap();
            h.quiet().await;
            let progress = node.watch_progress().unwrap();
            let commits = h.peers[1].commits();
            save().await.unwrap();
            assert!(h.peers[1].commits() > commits, "nothing was saved");
            assert!(!progress.has_changed().unwrap(), "nothing had stopped");
            drop(node);
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}
