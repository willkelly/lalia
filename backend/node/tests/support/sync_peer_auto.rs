//! The same history on nodes with their own worker. No test turn drives
//! such a worker, so read its output after the fact and check it against
//! the state that it saw. This also draws when which disk fails.
use super::*;
use edges::{Full, Goal, Outage, OwnFault};

/// A local Wrap by the worker, not yet matched with an obligation.
struct Output {
    seed: u8,
    room: Room,
    sequence: i64,
    need: Need,
    /// The keys of the first look after it was saved.
    book: Option<Book>,
}

type Book = BTreeMap<(Room, Key), bool>;

#[derive(Default)]
pub(super) struct Run {
    auto: [bool; 3],
    // The last step of a script that dispatches this peer page by page.
    scripted: [Option<usize>; 3],
    step: usize,
    /// The third device learns both DMs from its peer.
    pub(super) learner: bool,
    // One disk for each point of the last phases.
    late: Vec<Option<Fault>>,
    pub(super) introduced: usize,
    /// Wraps that a device made by a list that it no longer has.
    pub(super) earlier: usize,
    /// The most commits or session starts that one cause led to.
    pub(super) busiest: usize,
    /// The most starts that each pair of each device may have by now.
    pub(super) limits: Vec<wire::Starts>,
    cuts: BTreeMap<(usize, Room), i64>,
    outputs: Vec<Output>,
}

/// Which disk, and how many commits succeed before how many fail.
#[derive(Clone, Copy, Debug)]
pub(super) struct Fault {
    pub(super) peer: usize,
    pub(super) after: usize,
    pub(super) n: usize,
}

pub(super) fn fault(peers: usize, tc: &hegel::TestCase) -> Fault {
    Fault {
        peer: tc.draw(gs::integers::<usize>().max_value(peers - 1)),
        after: tc.draw(gs::integers::<usize>().max_value(4)),
        n: tc.draw(gs::integers::<usize>().min_value(1).max_value(6)),
    }
}

fn scripted(change: Change) -> bool {
    !matches!(
        change,
        Change::Post(..)
            | Change::Private(..)
            | Change::Text(..)
            | Change::Confirm(..)
            | Change::Work(_)
            | Change::Drain
            | Change::Link
            | Change::Restart(_)
            | Change::Roster(..)
            | Change::AddPeer(..)
            | Change::Fail(..)
            | Change::Idle
    )
}

pub(super) fn draw(changes: &mut Vec<Change>, tc: &hegel::TestCase) -> Run {
    let coin = || tc.draw(gs::booleans());
    // The writer script checks one exact state after another. A fault
    // belongs before or after it.
    let script = changes
        .iter()
        .position(|c| matches!(c, Change::RemoveWriter(..)));
    let after = proof::after_blocks(changes);
    let mut faults = Vec::new();
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(4)) {
        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(1)
                .max_value(changes.len()),
        );
        let third = changes[..at]
            .iter()
            .any(|c| matches!(c, Change::AddPeer(..)));
        let fault = fault(if third { 3 } else { 2 }, tc);
        if script.is_none_or(|start| at < start || at >= after) {
            faults.push((at, Change::Fail(fault)));
        }
    }
    if coin() {
        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(after)
                .max_value(changes.len()),
        );
        let third = changes[..at]
            .iter()
            .any(|c| matches!(c, Change::AddPeer(..)));
        let relink = coin();
        let post =
            (!relink || coin()).then(|| SHARED[tc.draw(gs::integers::<usize>().max_value(3))]);
        let mut outage = Outage {
            peer: tc.draw(gs::integers::<usize>().max_value(if third { 2 } else { 1 })),
            relink,
            post,
            // The longest wait comes after eleven.
            waits: tc.draw(gs::integers::<usize>().max_value(13)),
            meanwhile: None,
            stop: coin().then(coin),
        };
        // Only a hub can wait for one device and hear from another.
        if third && outage.peer > 0 {
            outage.meanwhile = Some(OwnFault {
                tries: tc.draw(gs::integers::<usize>().min_value(1).max_value(12)),
                room: SHARED[tc.draw(gs::integers::<usize>().max_value(3))],
            });
        }
        faults.push((at, Change::Outage(outage)));
    }
    // From the back, so that earlier positions stay valid.
    faults.sort_by_key(|&(at, _)| std::cmp::Reverse(at));
    for (at, fault) in faults {
        changes.insert(at, fault);
    }
    let after = || tc.draw(gs::integers::<usize>().max_value(3));
    let few = || tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
    let learner = coin() && script.is_none();
    let added = changes
        .iter()
        .position(|c| matches!(c, Change::AddPeer(..)));
    if let Some(at) = added.filter(|_| learner) {
        // At first contact the newcomer saves the Hello, then learns
        // the two DMs and attests them.
        let up = writer::connected(&changes[..at]);
        let early = Fault {
            peer: 2,
            after: 2 + usize::from(coin()),
            n: few(),
        };
        let mut first = vec![Change::Fail(early), Change::Link, Change::Drain];
        if !up {
            first.push(Change::Link);
        }
        changes.splice(at + 1..at + 1, first);
        if up {
            changes.insert(at, Change::Link);
        }
    }
    if coin() {
        // In a settled history only this one action can meet the fault, and
        // no other commit follows. Then one drawn cause releases it.
        let third = changes.iter().any(|c| matches!(c, Change::AddPeer(..)));
        let leaf = if third && coin() { 2 } else { 1 };
        let (from, to) = if coin() { (0, leaf) } else { (leaf, 0) };
        if !writer::connected(changes) {
            changes.push(Change::Link);
        }
        let device = if coin() { 4 } else { 5 };
        let dm = PRIVATE[usize::from(coin())];
        let any = || SHARED[tc.draw(gs::integers::<usize>().max_value(3))];
        let action = match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => Change::Post(from, any()),
            1 => Change::Private(from, dm),
            // These two save work first. The fault can stop that work.
            2 => Change::Confirm(to, dm, device),
            _ => Change::Roster(to, device),
        };
        let fault = Fault {
            peer: to,
            after: after(),
            n: few(),
        };
        changes.extend([Change::Drain, Change::Fail(fault), action, Change::Idle]);
        match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => changes.extend([Change::Link, Change::Link]),
            1 => changes.push(Change::Roster(to, device)),
            2 => changes.push(Change::Post(to, any())),
            _ => {} // Only the timer is left.
        }
        changes.push(Change::Drain);
        // The head is saved and the first job that it needs is not. A longer
        // fault would also stop what the new contact starts. Always drawn:
        // few of these endings leave the job to the contact alone.
        let job = Fault {
            peer: to,
            after: 1,
            n: 1,
        };
        changes.extend([Change::Fail(job), Change::Roster(to, device)]);
        changes.extend([Change::Idle, Change::Link, Change::Link, Change::Drain]);
    }
    // A third of the histories keep every exact check after each step.
    let auto = if tc.draw(gs::integers::<u8>().max_value(3)) == 0 {
        [false; 3]
    } else {
        [coin(), coin(), coin()]
    };
    let mut run = Run {
        auto,
        learner,
        late: (0..8).map(|_| coin().then(|| fault(3, tc))).collect(),
        ..Default::default()
    };
    let mut third = false;
    for (index, change) in changes.iter_mut().enumerate() {
        third |= matches!(change, Change::AddPeer(..));
        // From here on the plan names the writer.
        if let Change::Overtake(plan) = change {
            plan.settle_writer(third);
        }
        let i = if let Change::Credit(act) = *change {
            act.paged()
        } else if let Change::WrapCut(..) | Change::SkippedTail(_) = *change {
            Some(1)
        } else if let Change::Resume(i, _) | Change::DamageWrap(i, _) = *change {
            Some(i)
        } else if let Change::Overtake(plan) = *change {
            plan.paged()
        } else {
            None
        };
        let Some(i) = i else { continue };
        run.scripted[0] = Some(index);
        run.scripted[i] = Some(index);
    }
    if coin() {
        let few = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
        let many = tc.draw(gs::integers::<usize>().min_value(4).max_value(12));
        changes.push(Change::Full(Full::After {
            saved: if coin() { [few, many] } else { [many, few] },
            tries: tc.draw(gs::integers::<usize>().min_value(1).max_value(6)),
        }));
    }
    eprintln!("peer-workers auto={:?} learner={}", run.auto, run.learner);
    first::note(format_args!("auto={:?} learner={}", run.auto, run.learner));
    run
}

impl Run {
    /// The test runs all jobs, and a third device learns its private chats.
    pub(super) fn learner() -> Self {
        Self {
            learner: true,
            ..Default::default()
        }
    }

    /// A process gets its worker once. After its script is over a restart
    /// may still bring the automatic one.
    pub(super) fn auto(&self, i: usize) -> bool {
        self.auto[i] && self.scripted[i].is_none_or(|last| self.step > last)
    }

    /// Once all scripts are over, choose how this device opens next.
    pub(super) fn set_auto(&mut self, i: usize, auto: bool) {
        (self.auto[i], self.scripted[i]) = (auto, None);
    }
}

impl Peer {
    // This Link never agreed on a head, so it has no handle to ask for.
    pub(super) async fn closed(&self, remote: DeviceId) {
        let mut progress = Moves::new([&self.node]);
        while !helper::gone(self, remote) {
            progress.changed().await;
        }
    }
}

impl History {
    pub(super) fn autos(&self) -> bool {
        self.peers.iter().any(|p| p.auto)
    }

    /// Did the third device learn its chats from its peer?
    pub(super) fn learning(&self) -> bool {
        self.discovering() || self.restored.any_begun_again()
    }

    /// Does the third device begin without the chats?
    pub(super) fn discovering(&self) -> bool {
        self.run.learner && self.peers.len() == 3
    }

    /// Does this device know the chat? It can also have lost the body.
    pub(super) fn learned(&self, p: &Peer, r: Room) -> bool {
        !r.dm() || (p.model.established(r) && !p.model.dormant.contains(&r))
    }

    /// In a helper history a chat starts with its first post. In any
    /// history the last device that knows it can lose its store.
    pub(super) fn known_somewhere(&self, r: Room) -> bool {
        self.peers.iter().any(|p| p.model.established(r))
    }

    /// Whether a private chat is still to come to this device.
    pub(super) fn has_to_learn(&self, p: &Peer) -> bool {
        self.learning()
            && p.seed != profile::BRIDGE
            && PRIVATE
                .into_iter()
                .any(|r| !self.learned(p, r) && self.known_somewhere(r))
    }

    /// Settle everything before a script that checks exact states.
    pub(super) async fn begin(&mut self, step: usize, change: Change) -> bool {
        self.run.step = step;
        if scripted(change) {
            self.heal().await;
        }
        self.absorb();
        // A person cannot act in a DM that is still unknown here.
        !matches!(change, Change::Post(i, r) | Change::Private(i, r) | Change::Text(i, r)
            | Change::Confirm(i, r, _)
            if !self.learned(&self.peers[i], r))
    }

    /// The disks work again, and what they stopped has run.
    pub(super) async fn heal(&mut self) {
        self.peers.iter().for_each(Peer::mend);
        let waits = |p: &Peer| !p.blockers().is_empty() || p.node.rebuild_due().is_some();
        if self.peers.iter().any(waits) {
            let run = self.everyone();
            let leaves: Vec<_> = (run[1..].iter().copied())
                .filter(|&leaf| self.linked(leaf))
                .collect();
            self.settle(Goal {
                run: &run,
                leaves: &leaves,
                all: false,
            })
            .await;
        } else if self.autos() {
            self.quiet().await;
        }
    }

    /// Only a test turn can hold a chat half read. An automatic device reads
    /// everything before it writes.
    pub(super) async fn read_chats(&mut self, i: usize) {
        let p = &self.peers[i];
        let unread = |r: Room| !self.features.ready(p, r.a());
        if p.auto && p.rooms().into_iter().any(unread) {
            self.finish(&[i]).await;
        }
    }

    /// Set the next drawn fault of a later phase.
    pub(super) fn next_fault(&mut self) {
        if let Some(Some(f)) = self.run.late.pop() {
            first::note(format_args!(
                "late fault {f:?} at {}",
                f.peer.min(self.peers.len() - 1)
            ));
            eprintln!("peer-late {f:?}");
            self.peers[f.peer.min(self.peers.len() - 1)].fail(f.after, f.n);
        }
    }

    pub(super) async fn end(&mut self) {
        self.check_acks();
        if self.autos() && self.connected.is_some() {
            self.absorb();
            return;
        }
        if self.autos() {
            self.idle(&[]).await;
        }
        self.check(false);
    }

    /// Let everything run that does not wait for a cause.
    pub(super) async fn idle(&mut self, run: &[usize]) {
        let goal = Goal {
            run,
            leaves: &[],
            all: false,
        };
        self.run_out(goal).await;
    }

    pub(super) fn seen_through(&self, i: usize, r: Room) -> i64 {
        if self.autos() {
            self.run.cuts[&(i, r)]
        } else {
            i64::MAX
        }
    }

    pub(super) fn latest(&self, i: usize, r: Room) -> Model {
        self.view(&self.peers[i], r, self.seen_through(i, r))
    }

    pub(super) fn learn_chats(&mut self) -> bool {
        let mut learned = false;
        for i in 0..self.peers.len() {
            learned |= self.learn_at(i);
        }
        learned
    }

    /// Only an introduction can teach a private chat. The expected rights
    /// still come from the signed inputs.
    pub(super) fn learn_at(&mut self, i: usize) -> bool {
        let p = &mut self.peers[i];
        let mut learned = false;
        for r in PRIVATE {
            let lost = p.model.dormant.contains(&r);
            if p.model.established(r) && !lost {
                continue;
            }
            let trust = p.node.trust().unwrap();
            let Some(witness) = trust.witness(r.a()).filter(|_| trust.body(r.a()).is_some()) else {
                continue;
            };
            assert_eq!(trust.body(r.a()), Some(&r.body()));
            // A turn can learn the chat and sign for it at once.
            let named = self.originals.get(&(r, witness));
            let signer = named.map_or(p.seed, |o| share::device(o.env.signer));
            // Only a restored device can have forgotten its own word. A
            // learner adds its own at once.
            assert!(
                signer != p.seed
                    || named.is_none()
                    || lost
                    || self.run.learner
                    || self.restored.begun_again(p.seed)
                    || self.restored.lost(p.seed, r, witness)
            );
            let join = Join(r, signer);
            p.learn(&join, join.event().as_ref());
            learned = true;
            self.run.introduced += usize::from(!lost);
        }
        learned
    }

    /// Name every original of the automatic workers. True if any is new.
    pub(super) fn absorb(&mut self) -> bool {
        let learned = self.learn_chats();
        if !self.autos() {
            return learned;
        }
        let books = self.books();
        let fresh = self.outputs();
        self.justify();
        for (i, book) in books.into_iter().enumerate() {
            if self.peers[i].auto {
                self.install(i, book);
            }
            // A Wrap that waits for the next look can be owed by any of them.
            let p = &mut self.peers[i];
            if !self.run.outputs.iter().any(|o| o.seed == p.seed) {
                p.earlier.clear();
            }
        }
        fresh || learned
    }

    /// Only name the originals while a command is not recorded yet. The
    /// next look judges them.
    pub(super) fn absorb_records(&mut self) {
        if self.autos() {
            self.books();
            self.outputs();
        }
    }

    // Take every cut after its keys and before any original is named. An
    // original up to a cut was saved by its signer even earlier.
    fn books(&mut self) -> Vec<Book> {
        let mut books = Vec::new();
        for i in 0..self.peers.len() {
            if self.peers[i].auto {
                self.give_up(i, i64::MAX);
            }
            let p = &self.peers[i];
            books.push(self.book(p));
            for r in ROOMS {
                let high = p.node.inclusion_page(r.a(), 0, 1).unwrap().0;
                self.run.cuts.insert((i, r), high);
            }
        }
        books
    }

    fn book(&self, p: &Peer) -> Book {
        let book = p.node.observe_snapshot().unwrap().key_book().unwrap();
        let named = book.keys.iter().filter_map(|k| {
            let r = ROOMS.into_iter().find(|r| r.a() == k.audience_id).unwrap();
            // Only the command in progress can own an unnamed key.
            let symbol = self.bound(r, k.sender_device, k.key_id)?;
            Some(((r, symbol), k.is_outbound))
        });
        named.collect()
    }

    fn outputs(&mut self) -> bool {
        let (mut found, mut words) = (Vec::new(), Vec::new());
        for (i, p) in self.peers.iter().enumerate().filter(|(_, p)| p.auto) {
            for r in ROOMS {
                for row in p.node.inclusion_page(r.a(), 0, 1000).unwrap().2 {
                    let hash = row.key.id();
                    if row.signer != id(p.seed) || self.originals.contains_key(&(r, hash)) {
                        continue;
                    }
                    let saved = p.node.record(r.a(), hash).unwrap().unwrap();
                    if saved.kind == Kind::Attestation {
                        // Its store was lost, and nobody had its old word.
                        words.push((i, r, hash));
                        continue;
                    }
                    if saved.kind != Kind::Wrap {
                        assert_eq!(saved.kind, Kind::Entry);
                        continue;
                    }
                    let need = (
                        saved.recipient.unwrap(),
                        saved.sender.unwrap(),
                        saved.key_id.unwrap(),
                    );
                    let Some(symbol) = self.bound(r, need.1, need.2) else {
                        continue;
                    };
                    let original = share::Original::shared(r, hash, p, &saved, symbol);
                    let output = Output {
                        seed: p.seed,
                        room: r,
                        sequence: row.sequence,
                        need,
                        book: None,
                    };
                    found.push(((r, hash), original, output));
                }
            }
        }
        let fresh = !found.is_empty() || !words.is_empty();
        for (i, r, hash) in words {
            self.attested(i, r);
            assert!(self.originals.contains_key(&(r, hash)), "another word");
        }
        for (key, original, output) in found {
            assert!(self.originals.insert(key, original).is_none());
            self.run.outputs.push(output);
            self.shared += 1;
        }
        fresh
    }

    // One step can change the rights more than once. The Wrap must be due by
    // the member list that the device had when it saved it. So this gives that
    // list, and what each model under it owed. There is no model if the history
    // has yet to see the list. Under one list clicks, chats and keys were only
    // added: nobody leaves a chat before the workers have stopped. If somebody
    // did, this would not see a Wrap by the older members of that chat.
    fn owed_at(&self, i: usize, o: &Output, book: &Book) -> (u64, Vec<BTreeSet<Need>>) {
        let p = &self.peers[i];
        let list = p.wiring.list_at(o.room, o.sequence);
        let models = p.earlier.iter().chain([&p.model]);
        let models = models.filter(|m| m.head.version == list);
        let owed = models.map(|m| {
            let mut m = m.clone();
            m.keys.extend(book.iter().map(|(&k, &out)| (k, out)));
            let m = self.prefix(m, p, o.room, o.sequence - 1);
            self.owed(&m, o.room)
        });
        (list, owed.collect())
    }

    // That nothing due is missing is checked when the worker rests.
    fn justify(&mut self) {
        for mut o in std::mem::take(&mut self.run.outputs) {
            let i = self.index(o.seed);
            if o.sequence > self.run.cuts[&(i, o.room)] {
                self.run.outputs.push(o);
                continue;
            }
            // Read the keys after the cut. The Wrap cannot use a later one, also
            // when it has to wait for its list.
            let book = o.book.take();
            let book = book.unwrap_or_else(|| self.book(&self.peers[i]));
            let (list, owed) = self.owed_at(i, &o, &book);
            if owed.is_empty() {
                o.book = Some(book);
                self.run.outputs.push(o);
                continue;
            }
            assert!(
                owed.iter().any(|needs| needs.contains(&o.need)),
                "undue Wrap by {} in {:?} at {}, list {list}: {:?} owed={owed:?}{}",
                o.seed,
                o.room,
                o.sequence,
                o.need,
                self.state()
            );
            self.run.earlier += usize::from(list != self.peers[i].model.head.version);
        }
    }

    fn install(&mut self, i: usize, book: Book) {
        self.give_up_by(i, &book);
        let p = &self.peers[i];
        let mut additions = Vec::new();
        for (&(r, k), &out) in &book {
            if p.model.keys.contains_key(&(r, k)) {
                continue;
            }
            let returned = self.restored.lost_key(r, k);
            assert!(!out && (k.0 != p.seed || returned));
            let view = self.latest(i, r);
            assert!(
                view.wraps(r).any(|(_, w)| w.to == p.seed && w.key == k),
                "installed {k:?} without its Wrap"
            );
            additions.push((r, k, false));
        }
        if !additions.is_empty() {
            let p = &mut self.peers[i];
            p.learn(&Install(additions), None);
        }
        assert_eq!(self.peers[i].model.keys, book);
    }

    /// The later phases hold chosen work back. Only a test turn can do
    /// that, so every automatic peer opens again without its worker.
    pub(super) async fn stop_workers(&mut self, first: usize, t: &mut Trace) {
        self.peers.iter().for_each(Peer::mend);
        self.run.learner = false;
        self.run.auto = Default::default();
        if !self.autos() {
            return;
        }
        self.disconnect(t).await;
        for i in 0..self.peers.len() {
            if self.peers[i].auto {
                self.peers[i].node.shutdown().await.unwrap();
                self.reopen(i, None).await;
            }
        }
        self.connect().await;
        self.drain(first).await;
    }

    pub(super) fn state(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        for p in &self.peers {
            let n = &p.node;
            writeln!(
                out,
                "\npeer {} auto={} commits={} failures={} due={:?} blockers={:?}\n  jobs={:?}\n  dirty={:?}",
                p.seed,
                p.auto,
                p.commits(),
                p.failures(),
                p.route.due(),
                p.blockers(),
                n.jobs(0).unwrap(),
                n.live_streams(),
            )
            .unwrap();
            n.inspect_sync(|_, _, _, pairs| {
                for (key, pair) in pairs {
                    let state = (pair.state(), pair.demand());
                    writeln!(out, "  pair {key:?} {state:?}").unwrap();
                }
            });
        }
        out
    }

    pub(super) fn count_workers(&self, totals: &mut Seen) {
        let waiting = self
            .run
            .outputs
            .iter()
            .map(|o| (o.seed, o.room, o.sequence));
        assert_eq!(waiting.collect::<Vec<_>>(), [], "wraps that nobody judged");
        totals.many("automatic", self.peers.iter().filter(|p| p.auto).count());
        totals.many("learners", usize::from(self.discovering()));
        let failures = self.peers.iter().map(Peer::failures);
        totals.many("failures", failures.sum());
        totals.many("wraps by an earlier list", self.run.earlier);
        // A maximum, so it does not go into the sums.
        eprintln!("peer-busiest {}", self.run.busiest);
    }

    pub(super) fn everyone(&self) -> Vec<usize> {
        (0..self.peers.len()).collect()
    }

    pub(super) fn linked(&self, leaf: usize) -> bool {
        if leaf == 1 {
            self.connected.is_some()
        } else {
            self.secondary.is_some()
        }
    }
}

/// The random histories seldom remove a device that still lacks a key just
/// before another device would send it. So this puts the two lists next to each
/// other, with one Wrap before the removal and one after it.
#[test]
fn a_wrap_is_due_by_the_list_that_its_device_had() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let (room, removed) = (CHANNELS[0], 4);
            let mut totals = Seen::default();
            // The first post makes the key and gives it to all who read then. So
            // it is the device listed after it that still lacks the key, and the
            // second post does not give it either.
            h.post(0, room, &mut totals).await;
            h.roster(0, removed).await;
            h.post(0, room, &mut totals).await;
            let before = h.peers[0].model.clone();
            let needs = h.owed(&before, room);
            let need = needs.into_iter().find(|n| n.0 == id(removed)).unwrap();
            let high = h.peers[0].node.inclusion_page(room.a(), 0, 1).unwrap().0;
            h.roster(0, removed).await;
            let first = before.head.version;
            // The next look sees both lists, as after a step that changes them.
            h.peers[0].earlier.push(before);
            let book = h.book(&h.peers[0]);
            let judged = |sequence| {
                let wrap = Output {
                    seed: h.peers[0].seed,
                    room,
                    sequence,
                    need,
                    book: None,
                };
                let (list, owed) = h.owed_at(0, &wrap, &book);
                assert_eq!(owed.len(), 1, "models under list {list}");
                (list, owed[0].contains(&need))
            };
            assert_eq!(judged(high), (first, true));
            assert_eq!(judged(high + 1), (h.head.version, false));
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
        });
    });
}

/// A device loses its store before anybody has heard of it. Then its worker
/// learns the private chats and gives its word for them again
/// (HEGEL_SEED=467601075664, LALIA_BATCH=10).
#[test]
fn a_worker_gives_a_lost_word_again() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let run = Run {
                auto: [false, true, false],
                ..Default::default()
            };
            let mut h = History::with(dir.path(), [3_600_000; 2], false, run).await;
            let (mut t, mut totals) = (Trace::default(), Seen::default());
            let lose = restore::Step::Lose(1, broken::Damage::Missing);
            h.restore(lose, &mut t, &mut totals).await;
            let gone = |h: &History| {
                let words = h.originals.values();
                words.filter(|o| o.env.signer == id(2)).count()
            };
            assert_eq!(gone(&h), 0);
            h.connect().await;
            h.drain(0).await;
            assert_eq!(gone(&h), PRIVATE.len());
            h.disconnect(&mut t).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}
