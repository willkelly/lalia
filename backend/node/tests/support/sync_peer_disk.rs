//! Every running device has a disk that counts its commits and can let some
//! of them fail. What a person does meanwhile is repeated until it is saved.
//! A failure stops exact things, and exact causes must release them.
use super::*;
use lalia_core::StoreFault;
use lalia_node::LinkClock;
use lalia_node::sync::WorkItem;
use lalia_proto::sync::pair::Reason;
use lalia_proto::sync_gate::FeatureLabel;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

/// This many failures never end by themselves.
pub(super) const BROKEN: usize = usize::MAX / 2;

/// What was stopped, and the cause that released it. Only a rare history
/// meets the other pairs. They are checked but not counted.
pub(super) const ROWS: [[&str; 5]; 11] = [
    ["N", "resume", "attest", "commit", "runs"],
    ["N", "resume", "file", "commit", "runs"],
    ["N", "resume", "file", "timer", "runs"],
    ["N", "resume", "job", "commit", "runs"],
    ["N", "resume", "job", "contact", "runs"],
    ["N", "resume", "job", "timer", "runs"],
    ["N", "resume", "pair", "commit", "runs"],
    ["N", "resume", "pair", "roster", "runs"],
    ["N", "resume", "pair", "timer", "runs"],
    ["N", "resume", "window", "timer", "runs"],
    ["N", "resume", "drafts", "timer", "runs"],
];

/// Fill both disks while each writer needs a proof. Then aim to fail
/// an attestation and release it with a later saved commit.
pub(super) fn on_purpose(tc: hegel::TestCase, t: &mut Trace, totals: &mut Seen) {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    // The newcomer saves the first Hello, then usually two introductions
    // before its first attestation. Other work can get there first, so
    // the batch checks the row across all four histories.
    let fault = auto::Fault {
        peer: 2,
        after: 3,
        n: 1,
    };
    let mut changes = Vec::new();
    if evidence::history() == 0 {
        // Before a third reader can credit either post.
        changes.extend([Change::Full(edges::Full::LostAcks), Change::Link]);
    }
    changes.extend([
        Change::AddPeer(below(2), 3_600_000),
        Change::Fail(fault),
        Change::Link,
        Change::Drain,
    ]);
    let (first, plan) = (below(2), live::draw(&tc));
    eprintln!("peer-resume first={first} {changes:?}");
    eprintln!("peer-live {plan:?}");
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let run = auto::Run::learner();
        let mut history = History::with(dir.path(), [3_600_000; 2], false, run).await;
        history.features.draw(&tc);
        history.run(&changes, &plan, first, t, totals).await;
        totals.add(&history.features.seen);
    });
    let row = ROWS[0];
    if t.rows().any(|&seen| seen == row) {
        totals.count(row.join(" "));
    }
}

/// The counter of the commit hook wraps after the last failure, so exactly
/// `n` commits fail and no test turn has to repair the disk in between.
#[derive(Default)]
struct Fault {
    counter: Arc<AtomicUsize>,
    start: usize,
    after: usize,
    n: usize,
    // Before this fault.
    commits: usize,
    failures: usize,
}

impl Fault {
    fn passed(&self) -> usize {
        self.counter.load(SeqCst).wrapping_sub(self.start)
    }
    fn failed(&self, passed: usize) -> usize {
        passed.saturating_sub(self.after).min(self.n)
    }
}

pub(super) struct Disk(Mutex<Fault>);

impl Disk {
    pub(super) fn new(node: &Node) -> Self {
        let disk = Self(Mutex::default());
        disk.fail(node, 0, 0);
        disk
    }

    /// Let `n` commits fail after the next `after` ones. None repairs it.
    pub(super) fn fail(&self, node: &Node, after: usize, n: usize) {
        let first = (usize::MAX - n).wrapping_add(1);
        let start = first.wrapping_sub(after);
        let counter = Arc::new(AtomicUsize::new(start));
        node.set_store_fault(StoreFault::CommitHook {
            fail_at: (n > 0).then_some(first),
            counter: counter.clone(),
        });
        // The old hook is gone, so these are its last numbers.
        let mut fault = self.0.lock().unwrap();
        *fault = Fault {
            counter,
            start,
            after,
            n,
            commits: fault.commits + fault.passed(),
            failures: fault.failures + fault.failed(fault.passed()),
        };
    }

    /// From now on only a commit that adds a record fails.
    fn nearly_full(&self, node: &Node) {
        let counter = Arc::new(AtomicUsize::new(0));
        node.set_store_fault(StoreFault::NoRoomForRecords {
            refused: counter.clone(),
        });
        let mut fault = self.0.lock().unwrap();
        *fault = Fault {
            counter,
            start: 0,
            after: 0,
            n: BROKEN,
            commits: fault.commits + fault.passed(),
            failures: fault.failures + fault.failed(fault.passed()),
        };
    }

    /// Whether a commit still to come will fail.
    fn is_armed(&self) -> bool {
        let fault = self.0.lock().unwrap();
        fault.passed() < fault.after + fault.n
    }

    /// All commits, and how many of them failed.
    fn both(&self) -> (usize, usize) {
        let fault = self.0.lock().unwrap();
        // The hook goes on counting while this looks.
        let passed = fault.passed();
        (
            fault.commits + passed,
            fault.failures + fault.failed(passed),
        )
    }

    pub(super) fn commits(&self) -> usize {
        self.both().0
    }

    pub(super) fn failures(&self) -> usize {
        self.both().1
    }
}

/// One thing that this device's own fault stopped.
#[derive(Clone, Debug)]
pub(super) struct Blocker {
    pub(super) kind: &'static str,
    /// Without a chat it can hold anything back on this device.
    pub(super) room: Option<Room>,
    // Only shown.
    _what: String,
}

pub(super) struct Mark {
    /// Read before the commits, so a commit is never taken for a proof.
    noted: usize,
    commits: usize,
    failures: usize,
    files: u64,
    blockers: Vec<Blocker>,
}

/// Which cause released which kind, for the evidence.
pub(super) type Released = Arc<Mutex<Vec<[&'static str; 2]>>>;

impl Peer {
    fn disk(&self) -> &Disk {
        &self.wiring.disk
    }

    pub(super) fn fail(&self, after: usize, n: usize) {
        self.disk().fail(&self.node, after, n);
    }

    /// Let the next commit fail, unless a fault is still to come.
    pub(super) fn fail_next(&self) {
        if !self.disk().is_armed() {
            self.fail(0, 1);
        }
    }

    pub(super) fn nearly_full(&self) {
        self.disk().nearly_full(&self.node);
    }

    /// Commits work again. What a failure stopped still waits for a cause.
    pub(super) fn mend(&self) {
        self.fail(0, 0);
    }

    pub(super) fn commits(&self) -> usize {
        self.disk().commits()
    }

    pub(super) fn failures(&self) -> usize {
        self.disk().failures()
    }

    /// Whatever failed here waits in one timer, beside the one for dials and
    /// the one of the chats that are prepared.
    pub(super) fn check_timer(&self) {
        let mut dues = self.route.dues();
        let dials = self.node.inspect_sync(|keeper, _, _, _| keeper.next_due());
        let known = [self.node.retry_due(), self.node.rebuild_due(), dials];
        for known in known.into_iter().flatten() {
            if let Some(i) = dues.iter().position(|&due| due == known) {
                dues.swap_remove(i);
            }
        }
        assert!(
            dues.is_empty(),
            "peer {} has another timer: {dues:?}",
            self.seed
        );
    }

    /// The next moment for which it waits, but for a folder of the files.
    pub(super) fn due_beside_folders(&self) -> Option<u64> {
        let mut dues = self.route.dues();
        if let Some(i) = (dues.iter()).position(|&due| Some(due) == self.node.retry_due()) {
            dues.swap_remove(i);
        }
        dues.into_iter().chain(self.node.store_due()).min()
    }

    /// The moment for a chat whose preparation failed, unless the timer for
    /// faults has something to release until then. That is checked by itself.
    /// A device whose turns the test gives waits for neither.
    pub(super) fn rebuild_first(&self) -> Option<u64> {
        let earlier = |due: &u64| self.node.retry_due().is_none_or(|own| *due < own);
        let due = self.node.rebuild_due();
        due.filter(|due| self.blockers().is_empty() || earlier(due))
    }

    /// The disk refused a page of this chat while it was prepared.
    pub(super) fn rebuild_waits(&self, r: Room) -> bool {
        matches!(
            self.node.chat_state(r.a()).unwrap().0,
            ChatStatus::Stalled { .. }
        )
    }

    /// This moment belongs to a lost Link, not to the disk.
    pub(super) fn dials_at(&self, due: Option<u64>) -> bool {
        DEVICES.into_iter().any(|d| {
            matches!(self.node.contact(id(d)), Contact::Waiting { due_ms } if Some(due_ms) == due)
        })
    }

    /// The latest moment at which it dials a device that it has lost.
    pub(super) fn last_dial(&self) -> Option<u64> {
        let dials = DEVICES.into_iter().filter_map(|d| {
            let Contact::Waiting { due_ms } = self.node.contact(id(d)) else {
                return None;
            };
            Some(due_ms)
        });
        dials.max()
    }

    /// Without a contact nothing can start. The next one does.
    pub(super) fn stopped_pairs(&self, why: Reason) -> Vec<(DeviceId, AudienceId)> {
        self.node.inspect_sync(|keeper, _, _, pairs| {
            let linked = |peer| {
                let newest = keeper.snapshot(peer, 0).and_then(|s| s.generation);
                newest.is_some_and(|h| keeper.agreed(h))
            };
            let stopped = pairs
                .iter()
                .filter(|((peer, _), pair)| pair.state() == PairState::Idle(why) && linked(*peer));
            stopped.map(|(&key, _)| key).collect()
        })
    }

    /// A peer said that its store failed, and nothing has started since.
    pub(super) fn waits_for_peer(&self) -> bool {
        !self.stopped_pairs(Reason::PeerFailed).is_empty()
    }

    pub(super) fn blockers(&self) -> Vec<Blocker> {
        let n = &self.node;
        // A step of files can fail alone.
        if self.failures() == 0 && n.stalled_work().is_empty() {
            return Vec::new();
        }
        let named = |a: AudienceId| ROOMS.into_iter().find(|r| r.a() == a);
        let jobs = n.jobs(0).unwrap();
        let mut found = Vec::new();
        for (item, why) in n.stalled_work() {
            let (kind, a) = match item {
                WorkItem::Attest(a) => ("attest", Some(a)),
                WorkItem::Access(a) | WorkItem::Rebuild(a) => ("reader", Some(a)),
                WorkItem::Unreadable(_) => ("reader", None),
                WorkItem::SeekAfter(_) => ("job", None),
                WorkItem::Files => ("file", None),
                WorkItem::Job(g) => {
                    let job = jobs.iter().find(|j| j.position.generation == g);
                    ("job", job.and_then(|j| j.position.audience))
                }
            };
            found.push(Blocker {
                kind,
                room: a.and_then(named),
                _what: format!("{item:?}: {why}"),
            });
        }
        for (peer, a) in self.stopped_pairs(Reason::Local) {
            found.push(Blocker {
                kind: "pair",
                room: named(a),
                _what: format!("{peer:?} {a:?}"),
            });
        }
        n.inspect_sync(|_, _, lists, _| {
            for (peer, r) in DEVICES
                .into_iter()
                .flat_map(|d| PRIVATE.map(|r| (id(d), r)))
            {
                if lists.suppressed(peer, r.a()) == Some(Reason::Local) {
                    found.push(Blocker {
                        kind: "offer",
                        room: Some(r),
                        _what: format!("{peer:?}"),
                    });
                }
            }
        });
        found
    }

    pub(super) fn mark(&self) -> Mark {
        let noted = self.node.files_noted();
        // A commit that fails just now is in both or in none.
        let (commits, failures) = self.disk().both();
        Mark {
            noted,
            commits,
            failures,
            files: self.node.files_refused(),
            blockers: self.blockers(),
        }
    }

    /// The timer runs on, and nothing that a fault stopped has been tried.
    pub(super) fn still_stopped(&self, before: &Mark) -> bool {
        self.route.due().is_some()
            && self.failures() == before.failures
            && !self.blockers().is_empty()
    }

    /// One saved commit, a new contact or the timer releases everything at
    /// once, unless a commit failed again since.
    pub(super) fn released(&self, cause: &'static str, before: Mark) {
        if matches!(cause, "commit" | "roster") {
            // Files note their way in between, and a session that still compares
            // can save something. Neither proves anything.
            let commits = self.commits() - before.commits;
            if commits <= self.node.files_noted() - before.noted {
                return;
            }
        }
        let mut left = self.blockers();
        // The files go on at once, and the next step can fail before this look.
        if self.node.files_refused() != before.files {
            left.retain(|b| b.kind != "file");
        }
        if self.failures() != before.failures {
            return;
        }
        assert!(
            left.is_empty(),
            "a {cause} at peer {} left {left:?}",
            self.seed
        );
        let mut released = self.wiring.released.lock().unwrap();
        released.extend(before.blockers.iter().map(|b| [b.kind, cause]));
    }

    /// Everything that a person does on this device goes through here. They
    /// repeat what could not be saved.
    pub(super) async fn act<T, F>(&self, cause: &'static str, run: impl Fn() -> F) -> T
    where
        F: Future<Output = anyhow::Result<T>>,
    {
        loop {
            let before = self.mark();
            match run().await {
                Ok(value) => {
                    self.released(cause, before);
                    return value;
                }
                Err(error) => assert!(self.failures() > before.failures, "{error:#}"),
            }
        }
    }

    /// A failure is legal only on a disk that really failed.
    pub(super) fn attempt<T>(&self, before: Mark, result: anyhow::Result<T>) -> Option<T> {
        match result {
            Ok(value) => {
                self.released("commit", before);
                Some(value)
            }
            Err(error) => {
                assert!(self.failures() > before.failures, "{error:#}");
                None
            }
        }
    }
}

impl History {
    /// A person only looks at this chat, and `n` times the disk cannot save
    /// what the read needs, and once the drafts cannot be read. Nothing is
    /// typed and nothing arrives, so the timer alone must tell the app to look
    /// again, later each time.
    pub(super) async fn look_again(&self, i: usize, r: Room, n: usize) {
        // Or a file would use up the fault.
        self.files_done().await;
        let p = &self.peers[i];
        p.fail(0, n);
        let hide = |hidden| {
            let path = p.core.path.as_deref().unwrap();
            corrupt_open_store(path, DiskCorruption::HideDrafts(hidden)).unwrap();
        };
        let drafts = || p.node.load_drafts(FeatureLabel::Notes);
        for tries in 0..=n {
            let kind = if tries < n {
                let failures = p.failures();
                let read = p.node.window::<ChatFeature>(r.a(), None, 50);
                assert!(
                    matches!(read, Err(lalia_node::WindowReadError::Store(_))),
                    "{read:?}"
                );
                assert_eq!(p.failures(), failures + 1);
                "window"
            } else {
                hide(true);
                drafts().unwrap_err();
                hide(false);
                "drafts"
            };
            let woken = p.node.watch_state();
            let mut moves = Moves::new([&p.node]);
            let due = p.route.now() + (1000 << tries);
            p.route.advance(due - 1);
            self.quiet().await;
            assert!(!woken.has_changed().unwrap(), "woken before its time");
            assert_eq!(p.route.due(), Some(due), "nobody reads the {kind} again");
            p.route.advance(due);
            while !woken.has_changed().unwrap() {
                moves.changed().await;
            }
            p.wiring.released.lock().unwrap().push([kind, "timer"]);
        }
        drafts().unwrap();
    }

    /// Did a failed commit on either end stop this session?
    pub(super) fn broke(&self, i: usize, j: usize, session: Session) -> bool {
        [(i, j), (j, i)].into_iter().any(|(at, other)| {
            let seen = Session {
                peer: id(self.peers[other].seed),
                ..session
            };
            self.peers[at].wiring.broke(seen)
        })
    }

    pub(super) fn emit_released(&self, t: &mut Trace) {
        let processes = self.peers.iter().map(|p| &p.wiring).chain(&self.retired);
        for [kind, cause] in
            processes.flat_map(|p| std::mem::take(&mut *p.released.lock().unwrap()))
        {
            let row = ["N", "resume", kind, cause, "runs"];
            if ROWS.contains(&row) {
                t.observed(row[0], row[1], row[2], row[3], row[4]);
            }
        }
    }
}
