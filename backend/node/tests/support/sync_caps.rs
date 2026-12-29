//! Exact limits. Use the ordinary transaction oracle even for inserts
//! that are going to be refused. A reclassification may exceed the limit.
use super::*;

#[derive(Clone, Copy)]
struct Usage {
    records: u64,
    bytes: u64,
    held: u64,
}

impl Usage {
    fn read(s: &Observed, a: AudienceId, d: DeviceId, event: Option<EventId>) -> Self {
        let mut u = Self {
            records: 0,
            bytes: 0,
            held: 0,
        };
        for r in s
            .rows
            .values()
            .filter(|r| (r.audience, r.signer) == (a, d) && r.charge > 0)
        {
            u.records += 1;
            u.bytes += u64::try_from(r.charge).unwrap();
            u.held += u64::from(event.is_some_and(|e| r.slot == Some((d, e))));
        }
        u
    }

    fn state(self, l: Limits) -> &'static str {
        if self.records > l.records || self.bytes > l.bytes || self.held > l.per_event {
            "over"
        } else if self.records == l.records || self.bytes == l.bytes || self.held == l.per_event {
            "full"
        } else {
            "below"
        }
    }
}

// Attribute only a singleton or a whole recheck page, away from a frozen
// total. In particular a rejected row in a batch does not reveal at what
// point the last available slot was used.
pub(super) fn record(t: &mut Trace, before: &Observed, after: &Observed, step: &Step, l: Limits) {
    let (a, d, post) = match step {
        Step::Dm(Operation::Introduce(c) | Operation::Left(c) | Operation::Leave(c)) => {
            let d = c.env.signer;
            let id = record_id(&c.env);
            if !before.rows.contains_key(&id)
                && let Some(row) = after.rows.get(&id)
                && !before.jobs.contains_key(&Due::Recount(c.a, d))
                && !after.jobs.contains_key(&Due::Recount(c.a, d))
            {
                assert_eq!((row.audience, row.signer, row.charge), (c.a, d, 0));
                let old = Usage::read(before, c.a, d, None);
                let new = Usage::read(after, c.a, d, None);
                assert_eq!((old.records, old.bytes), (new.records, new.bytes));
                if old.state(l) == "full" {
                    t.observed("S", "cap", old.state(l), "membership", new.state(l));
                }
            }
            return;
        }
        Step::Batch(s, ps, _) if ps.len() == 1 => (s.audience, ps[0].input.device, Some(&ps[0])),
        Step::Page(Due::Recheck(a, d)) => (*a, *d, None),
        _ => return,
    };
    if [before, after]
        .iter()
        .any(|s| s.jobs.contains_key(&Due::Recount(a, d)))
    {
        return;
    }
    let event = post.map(|p| p.input.event_id);
    let mut old = Usage::read(before, a, d, event);
    let mut new = Usage::read(after, a, d, event);
    if post.is_none() {
        // For a release at the per-event limit the same slot must have
        // been observed on both sides of this page.
        let mut slots = BTreeSet::new();
        for (id, r) in &before.rows {
            if (r.audience, r.signer) == (a, d) && r.charge != after.rows[id].charge {
                slots.insert(r.slot.unwrap().1);
            }
        }
        if let Some(&e) = slots.first().filter(|_| slots.len() == 1) {
            old = Usage::read(before, a, d, Some(e));
            new = Usage::read(after, a, d, Some(e));
        }
    }
    let (from, to) = (old.state(l), new.state(l));
    let label = if let Some(p) = post {
        let id = p.id();
        let env = &p.envelope;
        let bytes = u64::try_from(8 + env.domain.len() + 32 + 64 + 8 + env.payload.len()).unwrap();
        match (from, to, before.rows.get(&id), after.rows.get(&id)) {
            ("full", "full", Some(r), Some(n)) if r.charge > 0 && !n.damaged => {
                if r.damaged {
                    "exactRepair"
                } else {
                    "duplicate"
                }
            }
            ("over", "over", Some(r), Some(n)) if r.charge > 0 && r == n => "keepExisting",
            ("over", "over", None, None) => "rejectNew",
            ("full", "full", None, None) if old.held == 8 && l.per_event == 8 => "ninth",
            ("full", "full", None, None) if old.records == l.records => "overCount",
            ("full", "full", None, None) if old.bytes == l.bytes => "overBytes",
            ("below", "below", None, None) if old.bytes + bytes > l.bytes => "bytesTooLarge",
            ("below", "below", None, Some(n)) if n.charge > 0 => "smallFitsBelow",
            ("below", "full", None, Some(n))
                if n.charge > 0 && new.held == 8 && l.per_event == 8 =>
            {
                "eighth"
            }
            ("below", "full", None, Some(n)) if n.charge > 0 && new.records == l.records => {
                "countFitsExactly"
            }
            ("below", "full", None, Some(n)) if n.charge > 0 && new.bytes == l.bytes => {
                "bytesFitExactly"
            }
            _ => return,
        }
    } else {
        match (from, to, old.records.cmp(&new.records)) {
            ("below" | "full", "over", std::cmp::Ordering::Less) => "reclassifyOver",
            ("full", "below", std::cmp::Ordering::Greater) => "release",
            ("over", "below", std::cmp::Ordering::Greater) => "releaseEnough",
            ("over", "over", std::cmp::Ordering::Greater) => "releaseNotEnough",
            _ => return,
        }
    };
    t.observed("S", "cap", from, label, to);
}

struct Boundary {
    history: History,
    store: CoreStore,
    peer: Session,
}

impl Boundary {
    fn start(dir: &tempfile::TempDir, limits: Limits) -> Self {
        let core = CoreConfig::persistent(dir.path().join("caps.sqlite"), builtin_features());
        let (history, store) = History::start(core, limits);
        let peer = Session {
            peer: seed_dev(3),
            ..session(rooms()[1])
        };
        Self {
            history,
            store,
            peer,
        }
    }

    fn state(&self, event: Option<EventId>) -> &'static str {
        Usage::read(&self.history.seen, self.peer.audience, seed_dev(2), event)
            .state(self.history.model.limits)
    }

    fn apply(mut self, trace: &mut Trace, step: Step) -> Self {
        self.store = self.history.turn(self.store, step, Finish::Commit, trace);
        self
    }

    fn finish(mut self) {
        self.history.finish_sharing(self.store);
    }

    fn receive(self, t: &mut Trace, p: &Post, stored: bool) -> Self {
        let peer = self.peer;
        let s = self.apply(t, Step::Batch(peer, vec![p.clone()], 12));
        assert_eq!(s.history.seen.rows.contains_key(&p.id()), stored);
        if !stored {
            assert!(
                s.history
                    .seen
                    .waiting
                    .contains_key(&(peer.audience, seed_dev(2), peer.peer))
            );
        }
        s
    }

    fn release(self, t: &mut Trace, posts: &[Post]) -> Self {
        let peer = self.peer;
        let a = peer.audience;
        let pairs = posts.iter().map(|p| (p.input.event_id, p.id())).collect();
        let k = (a, seed_dev(2), peer.peer);
        let s = self.apply(t, Step::Controls(peer, vec![seal(a, 4, pairs, 14)]));
        assert!(s.history.seen.waiting[&k].restart.is_some());
        // Consume the seal notification before promotion. Only the
        // promotion itself can signal the newly freed room now.
        let s = s.apply(t, Step::Restart(a, peer.peer));
        assert!(s.history.seen.waiting[&k].restart.is_none());
        let s = s.apply(t, Step::Page(Due::Recheck(a, seed_dev(2))));
        assert!(s.history.seen.waiting[&k].restart.is_some());
        for p in posts {
            assert_eq!(s.history.seen.rows[&p.id()].status, Status::Key);
        }
        s
    }
}

fn fill(t: &mut Trace, limits: Limits, n: u64, count: bool) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let mut s = Boundary::start(&dir, limits);
    let a = s.peer.audience;
    let mut posts = Vec::new();
    for i in 1..=n {
        let p = s
            .history
            .fresh(a, 2, if count { i } else { 1 }, i, 0, false);
        s = s.receive(t, &p, true);
        posts.push(p);
    }
    let slot = Some(posts[0].input.event_id);
    assert_eq!(s.state(slot), "full");
    let next = s
        .history
        .fresh(a, 2, if count { n + 1 } else { 1 }, n + 1, 0, false);
    s = s.receive(t, &next, false);
    s = s.receive(t, &posts[0], true);
    s = s.apply(t, Step::Damage(posts[0].id()));
    assert!(s.history.seen.rows[&posts[0].id()].damaged);
    s = s.receive(t, &posts[0], true);
    assert!(!s.history.seen.rows[&posts[0].id()].damaged);
    let peer = s.peer;
    let cut = s.history.seen.high[&a];
    let through = s.history.seen.generation;
    s = s.release(t, &posts[..1]);
    assert_eq!(s.state(slot), "below");
    s = s.receive(t, &next, true);
    s = s.apply(t, Step::Reopen);

    // Room opened after the walk started. Once its proof is queued,
    // repeating the completion must leave the later restart alone and
    // must not report a commit to a writer waiting for disk space.
    let key = (a, seed_dev(2), peer.peer);
    let wait = s.history.seen.waiting[&key];
    assert!(wait.observed <= through && wait.restart.unwrap() > through);
    s = s.apply(t, Step::Complete(peer, cut, Some(through)));
    let counter = Arc::new(AtomicUsize::new(0));
    s.store.set_fault(StoreFault::CommitHook {
        fail_at: None,
        counter: counter.clone(),
    });
    s = s.apply(t, Step::Complete(peer, cut, Some(through)));
    assert_eq!(s.history.seen.waiting[&key], wait);
    assert_eq!(counter.load(Ordering::SeqCst), 0);
    s = s.apply(t, Step::Restart(a, peer.peer));
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    s = s.apply(t, Step::Restart(a, peer.peer));
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    let now = s.history.seen.generation;
    s = s.apply(t, Step::Complete(peer, cut, Some(now)));
    assert!(!s.history.seen.waiting.contains_key(&key));
    assert_eq!(counter.load(Ordering::SeqCst), 2);
    s.finish();
}

fn reclassify(t: &mut Trace, at_limit: bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Boundary::start(
        &dir,
        Limits {
            records: 2,
            ..Limits::default()
        },
    );
    let a = s.peer.audience;
    let authority = |granted| Step::Authority {
        roster: true,
        keys: false,
        roles: Roles {
            granted,
            ..Roles::default()
        },
    };
    s = s.apply(t, authority(true));
    let posts: Vec<_> = (1..=8)
        .map(|n| s.history.fresh(a, 2, n, n, 1, false))
        .collect();
    for p in &posts[..5] {
        s = s.receive(t, p, true);
        assert_eq!(s.history.seen.rows[&p.id()].status, Status::Key);
    }
    s = s.apply(t, authority(false));
    if at_limit {
        for p in &posts[5..7] {
            s = s.receive(t, p, true);
        }
    }
    assert_eq!(s.state(None), if at_limit { "full" } else { "below" });
    s = s.apply(t, Step::Page(Due::Recheck(a, seed_dev(2))));
    assert_eq!(s.state(None), "over");
    s = s.receive(t, &posts[0], true);
    s = s.receive(t, &posts[7], false);
    s = s.release(t, &posts[..1]);
    assert_eq!(s.state(None), "over");
    s = s.release(t, &posts[1..if at_limit { 7 } else { 5 }]);
    assert_eq!(s.state(None), "below");
    s.apply(t, Step::Reopen).finish();
}

// At one byte short, there is no saved copy of this id. Restore the
// signer's rights, then withdraw only the offering peer while the durable
// wake is pending. The signer and the peer have different identities.
fn lose_relay(t: &mut Trace, s: Boundary, refused: &Post) {
    use lalia_proto::trust::SyncScope;
    let roles = Roles {
        granted: true,
        ..Default::default()
    };
    let mut s = s.apply(
        t,
        Step::Authority {
            roster: true,
            keys: false,
            roles,
        },
    );
    let a = s.peer.audience;
    let key = (a, seed_dev(2), s.peer.peer);
    let wait = s.history.seen.waiting[&key];
    assert!(wait.restart.is_some_and(|n| n > wait.observed));
    let db = s.store.sync().unwrap();
    assert_eq!(db.trust().session(s.peer.peer, a), SyncScope::Full);
    assert!(db.record(a, refused.id()).unwrap().is_none());
    let version = s.history.model.head + 1;
    let mut builder = roster_builder(version, roles, 2);
    builder.devices.retain(|d| d.device_id != s.peer.peer);
    let loss = trust(&s.store, builder.sign());
    s.store
        .set_fault(StoreFault::FailNextCommit("drop relay".into()));
    assert!(
        matches!(s.store.commit_tx_plan(&loss), Err(CommitError::Storage(e)) if e.to_string().contains("drop relay"))
    );
    let db = s.store.sync().unwrap();
    assert_eq!(db.trust().session(s.peer.peer, a), SyncScope::Full);
    assert_eq!(db.waiting(a, None).unwrap(), [wait]);
    let m = &s.history.model;
    assert_eq!(
        sharing::check(&s.store, m, &db.jobs(0).unwrap()),
        s.history.seen.shares
    );
    let mut lost = m.clone();
    lost.absent = Some(s.peer.peer);
    lost.sharing_policy(m);
    let result = s.store.commit_tx_plan(&loss).unwrap();
    assert!(result.sync.restart.is_empty());
    let db = s.store.sync().unwrap();
    let shares = sharing::check(&s.store, &lost, &db.jobs(0).unwrap());
    assert!(sharing::transition(
        m,
        &lost,
        s.history.seen.generation,
        &s.history.seen.shares,
        &shares
    ));
    assert!(result.sync.work);
    assert_eq!(db.trust().session(s.peer.peer, a), SyncScope::None);
    assert!(db.trust().rights(seed_dev(2), a).writes);
    let remaining = db.waiting(a, None).unwrap();
    assert!(
        remaining.is_empty(),
        "lost Full scope but retained wait and restart: {remaining:?}"
    );
    t.observed("S", "wait", "waiting", "scopeLost", "clear");
    drop(s.store);
    s.store = open_at(&s.history.core, s.history.model.limits);
    assert!(s.store.sync().unwrap().waiting(a, None).unwrap().is_empty());
    let db = s.store.sync().unwrap();
    assert_eq!(
        sharing::check(&s.store, &lost, &db.jobs(0).unwrap()),
        shares
    );
    let generation = db.generation().unwrap();
    let mut restored = lost.clone();
    restored.absent = None;
    restored.sharing_policy(&lost);
    let back = trust(&s.store, head(version + 1, roles));
    assert!(s.store.commit_tx_plan(&back).unwrap().sync.work);
    let db = s.store.sync().unwrap();
    let current = sharing::check(&s.store, &restored, &db.jobs(0).unwrap());
    assert!(sharing::transition(
        &lost, &restored, generation, &shares, &current
    ));
    assert_eq!(db.trust().session(s.peer.peer, a), SyncScope::Full);
    assert!(db.ready(a).unwrap() && db.waiting(a, None).unwrap().is_empty());
    assert!(db.record(a, refused.id()).unwrap().is_none());
    let successor = Session {
        counter: s.peer.counter + 1,
        ..s.peer
    };
    let receive = action(Action::Record {
        audience: a,
        records: vec![Incoming {
            envelope: refused.envelope.clone(),
            plaintext: Some(refused.open_with(&s.history.model.book)),
        }],
        origin: Some(successor),
    });
    let result = s.store.commit_tx_plan(&receive).unwrap();
    assert_eq!(result.sync.outcomes, [Outcome::Stored]);
    let db = s.store.sync().unwrap();
    let row = db.record(a, refused.id()).unwrap().unwrap();
    assert_eq!(row.raw, refused.envelope.as_bytes());
    assert_eq!(
        (row.status, row.origin, row.charge),
        (Status::Key, Some(successor), 0)
    );
    assert!(db.waiting(a, None).unwrap().is_empty());
    assert_eq!(
        restored.store(refused, Some(successor), 24),
        Outcome::Stored
    );
    assert_eq!(
        sharing::check(&s.store, &restored, &db.jobs(0).unwrap()),
        current
    );
    sharing::finish(&mut s.store, &mut restored, &mut s.history.attempted);
}

#[test]
fn exact_charge_limits() {
    let mut t = Trace::default();
    fill(
        &mut t,
        Limits {
            records: 2,
            ..Limits::default()
        },
        2,
        true,
    );
    fill(&mut t, Limits::default(), 8, false);
    for full in [false, true] {
        reclassify(&mut t, full);
    }
    let a = rooms()[1];
    let (writers, _, _) = bulk::prepare(&rooms(), 2);
    let first = Post::new(&writers, a, 1, 1, 0);
    let second = Post::new(&writers, a, 2, 2, 0);
    let bytes = [&first, &second]
        .into_iter()
        .map(|p| {
            let e = &p.envelope;
            u64::try_from(8 + e.domain.len() + 32 + 64 + 8 + e.payload.len()).unwrap()
        })
        .sum::<u64>();
    for cap in [bytes - 1, bytes] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Boundary::start(
            &dir,
            Limits {
                bytes: cap,
                ..Limits::default()
            },
        );
        s = s.receive(&mut t, &first, true);
        if cap == bytes {
            s = s.receive(&mut t, &second, true);
            assert_eq!(
                s.store
                    .sync()
                    .unwrap()
                    .charge(a, seed_dev(2))
                    .unwrap()
                    .bytes,
                cap
            );
            let extra = s.history.fresh(a, 2, 3, 3, 0, false);
            s = s.receive(&mut t, &extra, false);
        } else {
            s = s.receive(&mut t, &second, false);
        }
        let reopened = s.apply(&mut t, Step::Reopen);
        if cap == bytes - 1 {
            lose_relay(&mut t, reopened, &second);
        } else {
            reopened.finish();
        }
    }
    t.emit("limits");
}
