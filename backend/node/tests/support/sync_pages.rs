//! Fixed page boundaries, separate from the small generated histories.
//! Order original signed inputs before work starts. Use returned positions
//! as request tokens, never to slice a page or decide which effects are due.
use super::*;
use lalia_core::CommitPlanResult;
use lalia_core::sync::{Job, JobKind, Record};
use lalia_proto::sync::Hour;
use std::cmp::Reverse;

pub(super) const OPEN: usize = 16;

fn axis(k: JobKind) -> &'static str {
    match k {
        JobKind::Enumerate => "job.enumerate",
        JobKind::Inclusion => "job.inclusion",
        JobKind::Recount => "job.recount",
        JobKind::Recheck => "job.recheck",
        JobKind::Wraps => "job.wraps",
        JobKind::Seals => "job.seals",
        JobKind::Proof => "job.proof",
        JobKind::Erase => "job.erase",
        JobKind::Leftovers => "job.leftovers",
        JobKind::InspectErases => unreachable!("inspection ends before open returns"),
        JobKind::Share => unreachable!("Share has its own ledger"),
    }
}

fn key(p: &Position) -> (JobKind, Option<AudienceId>, Option<DeviceId>) {
    (p.kind, p.audience, p.signer)
}

#[derive(Default)]
struct External<'a> {
    open: &'a [Post],
    wraps: &'a [(SignedEnvelope, PersistedSenderKey)],
    seal: &'a [Post],
}

struct Pages {
    store: CoreStore,
    // Only the authority, keys and original wraps are needed for Share.
    // The page fixtures track the large entry sets separately.
    model: Model,
    core: CoreConfig,
    trace: Trace,
    sql: BTreeMap<&'static str, Measurements>,
    watched: BTreeSet<(AudienceId, EntryHash)>,
    _dir: tempfile::TempDir,
}

impl Pages {
    fn new() -> (Self, History) {
        let dir = tempfile::tempdir().unwrap();
        let core = CoreConfig::persistent(dir.path().join("pages.sqlite"), builtin_features());
        let (h, store) = History::start(core.clone(), Limits::default());
        (
            Self {
                store,
                model: h.model.clone(),
                core,
                trace: Trace::default(),
                sql: BTreeMap::new(),
                watched: BTreeSet::new(),
                _dir: dir,
            },
            h,
        )
    }

    // Run the Share jobs, and return where each room stands then.
    fn share(&mut self, high: [i64; 2]) -> [i64; 2] {
        self.model.high.extend(rooms().into_iter().zip(high));
        for a in rooms() {
            assert_eq!(
                self.store.sync().unwrap().high_water(a).unwrap(),
                self.model.high[&a]
            );
        }
        sharing::finish(&mut self.store, &mut self.model, &mut BTreeMap::new());
        rooms().map(|a| self.model.high[&a])
    }

    fn finish(mut self, name: &str, high: [i64; 2]) {
        self.share(high);
        for (kind, work) in self.sql {
            work.report(kind);
        }
        self.trace.emit(name);
    }

    fn row(&self, a: AudienceId, id: EntryHash) -> Record {
        self.store.sync().unwrap().record(a, id).unwrap().unwrap()
    }

    fn job(&self, due: Due) -> Option<Job> {
        use JobKind::*;
        let (k, a, s) = match due {
            Due::Enumerate(s) => (Enumerate, None, Some(s)),
            Due::Inclusion(a, s) => (Inclusion, Some(a), Some(s)),
            Due::Recount(a, s) => (Recount, Some(a), Some(s)),
            Due::Recheck(a, s) => (Recheck, Some(a), Some(s)),
            Due::Wraps(a, s) => (Wraps, Some(a), Some(s)),
            Due::Seals(a, s) => (Seals, Some(a), Some(s)),
            Due::Proof(a) => (Proof, Some(a), None),
        };
        let job = self.store.sync().unwrap().job(k, a, s).unwrap();
        if let Some(j) = &job {
            assert_eq!(key(&j.position), (k, a, s));
        }
        job
    }

    // Compare the entire small job table and all attempted ids (including
    // failed writes) at interruptions. Never take a snapshot per input row.
    fn state(&self) -> impl Eq + std::fmt::Debug + use<> {
        let db = self.store.sync().unwrap();
        let jobs = db.jobs(0).unwrap();
        sharing::check(&self.store, &self.model, &jobs);
        let rows = self
            .watched
            .iter()
            .map(|&(a, id)| {
                db.record(a, id).unwrap().map(|r| {
                    (
                        id,
                        blake3::hash(&r.raw),
                        r.status,
                        r.sequence,
                        r.origin,
                        r.charge,
                        r.delivered,
                        r.damage,
                    )
                })
            })
            .collect::<Vec<_>>();
        let signers = [seed_dev(1), seed_dev(2), seed_dev(3)];
        let chats = rooms().map(|a| {
            (
                db.ready(a).unwrap(),
                db.high_water(a).unwrap(),
                db.unconfirmed(a).unwrap(),
                db.waiting(a, None).unwrap(),
                signers.map(|s| db.charge(a, s).unwrap()),
            )
        });
        (
            db.generation().unwrap(),
            jobs,
            db.trust().roster().body_hash(),
            self.store.load_key_book().unwrap(),
            self.store.max_nr().unwrap(),
            chats,
            rows,
        )
    }

    fn reopen(mut self, due: Due) -> Self {
        let job = self.job(due).unwrap();
        assert!(!job.position.cursor.is_empty());
        let before = self.state();
        drop(self.store);
        self.store = open(self.core.clone());
        assert_eq!(self.state(), before);
        assert_eq!(self.job(due).as_ref(), Some(&job));
        self.trace
            .same(axis(job.position.kind), "partial", "reopen");
        self
    }

    fn measured(&mut self, plan: &TxPlan) -> Result<CommitPlanResult, CommitError> {
        let name = match &plan.sync {
            Some(Action::Page { position, .. }) => axis(position.kind),
            _ => "page-input",
        };
        self.store.start_live_measurement().unwrap();
        let result = self.store.commit_tx_plan(plan);
        self.sql
            .entry(name)
            .or_default()
            .record(self.store.finish_live_measurement().unwrap());
        result
    }

    fn commit(&mut self, plan: &TxPlan) -> CommitPlanResult {
        self.commit_with(plan, self.model.clone())
    }

    fn commit_with(&mut self, plan: &TxPlan, mut next: Model) -> CommitPlanResult {
        let db = self.store.sync().unwrap();
        let prior = db.jobs(0).unwrap();
        let generation = db.generation().unwrap();
        let old = sharing::check(&self.store, &self.model, &prior);
        if let Some(book) = &plan.key_book {
            next.book.clone_from(book);
        }
        next.sharing_policy(&self.model);
        let result = self.measured(plan).unwrap();
        let db = self.store.sync().unwrap();
        let jobs = db.jobs(0).unwrap();
        let shares = sharing::check(&self.store, &next, &jobs);
        if sharing::transition(&self.model, &next, generation, &old, &shares) {
            assert!(result.sync.work);
        }
        assert_eq!(self.store.load_key_book().unwrap(), next.book);
        self.model = next;
        // They run in this order. A chat can wait for Share, none for seals.
        let queued = jobs.iter().map(|j| &j.position);
        let mut queued = queued.filter(|p| p.generation > generation);
        if queued.any(|p| p.kind == JobKind::Seals) {
            let share = queued.find(|p| p.kind == JobKind::Share);
            assert!(share.is_none(), "seals queued before {share:?}");
        }
        for j in jobs {
            let p = &j.position;
            if !prior.iter().any(|old| key(&old.position) == key(p)) {
                assert!(p.cursor.is_empty());
                assert!(p.generation > generation && p.generation <= db.generation().unwrap());
                assert_eq!(j.partial, Charge::default());
                if p.kind != JobKind::Share {
                    self.trace
                        .observed("S", axis(p.kind), "idle", "schedule", "queued");
                }
            }
        }
        result
    }

    fn roster(&mut self, version: u64, roles: Roles) {
        let plan = trust(&self.store, head(version, roles));
        let mut next = self.model.clone();
        next.roles = roles;
        assert!(self.commit_with(&plan, next).sync.authority.is_some());
        assert_eq!(
            self.store.sync().unwrap().trust().roster().version(),
            version
        );
    }

    fn reduced_roster(&mut self, env: SignedEnvelope, listed: bool, active: bool) {
        let mut next = self.model.clone();
        next.absent = Some(seed_dev(3));
        next.roles.sealer = Sealer::Unlisted;
        next.roles.unlisted = !listed;
        next.roles.revoked = listed && !active;
        let plan = trust(&self.store, env);
        assert!(self.commit_with(&plan, next).sync.authority.is_some());
    }

    fn wraps(&mut self, a: AudienceId, wraps: &[(SignedEnvelope, PersistedSenderKey)]) {
        let mut next = self.model.clone();
        let records = wraps
            .iter()
            .map(|(env, k)| {
                let c = Control {
                    a,
                    env: env.clone(),
                    fact: ControlFact::Wrap(k.clone(), seed_dev(1)),
                    inclusion: None,
                    damaged: false,
                    charge: 0,
                    received: 42,
                };
                next.number(record_id(env));
                assert!(next.controls.insert(record_id(env), c).is_none());
                control(env)
            })
            .collect();
        self.records_with(a, records, Outcome::Stored, next);
    }

    fn records(
        &mut self,
        a: AudienceId,
        records: Vec<Incoming>,
        outcome: Outcome,
    ) -> CommitPlanResult {
        self.records_with(a, records, outcome, self.model.clone())
    }

    fn records_with(
        &mut self,
        a: AudienceId,
        records: Vec<Incoming>,
        outcome: Outcome,
        next: Model,
    ) -> CommitPlanResult {
        let n = records.len();
        self.watched
            .extend(records.iter().map(|r| (a, record_id(&r.envelope))));
        let result = self.commit_with(
            &action(Action::Record {
                audience: a,
                records,
                origin: Some(Session {
                    peer: seed_dev(3),
                    ..session(a)
                }),
            }),
            next,
        );
        assert_eq!(result.sync.outcomes, vec![outcome; n]);
        result
    }

    fn posts(&mut self, posts: &[Post], installed: bool) {
        for chunk in posts.chunks(256) {
            let records = chunk
                .iter()
                .map(|p| Incoming {
                    envelope: p.envelope.clone(),
                    plaintext: Some(if installed {
                        Plaintext::Opened(p.input.payload.clone())
                    } else {
                        Plaintext::KeyMissing
                    }),
                })
                .collect();
            self.records(chunk[0].input.chat, records, Outcome::Stored);
        }
    }

    /// Where a walk stands after this record.
    fn place(&self, a: AudienceId, id: EntryHash) -> [u8; 8] {
        self.row(a, id).n.to_be_bytes()
    }

    fn stage(&mut self, due: Due, expected: External<'_>) -> TxPlan {
        let position = self.job(due).unwrap().position;
        self.store.start_live_measurement().unwrap();
        let work = self.store.sync().unwrap().work(&position).unwrap();
        self.sql
            .entry(axis(position.kind))
            .or_default()
            .record(self.store.finish_live_measurement().unwrap());
        assert_eq!(work.open.len(), expected.open.len());
        let opened = expected
            .open
            .iter()
            .zip(work.open)
            .map(|(p, (id, env))| {
                assert_eq!(id, p.id());
                assert_eq!(env.as_bytes(), p.envelope.as_bytes());
                Opened {
                    id,
                    raw_hash: *blake3::hash(p.envelope.as_bytes()).as_bytes(),
                    plaintext: Plaintext::Opened(p.input.payload.clone()),
                }
            })
            .collect();
        assert_eq!(work.wraps.len(), expected.wraps.len());
        let mut plan = TxPlan::default();
        if !expected.wraps.is_empty() {
            let mut book = self.store.load_key_book().unwrap();
            for ((env, k), actual) in expected.wraps.iter().zip(work.wraps) {
                assert_eq!(actual.as_bytes(), env.as_bytes());
                let (_, secret) = open_key_wrap(&seed_enc(1), seed_dev(1), env).unwrap();
                assert_eq!(secret.key_id(), k.key_id);
                book.keys.push(k.clone());
            }
            plan = key_plan(&self.store, book);
        }
        let targets = expected
            .seal
            .iter()
            .map(|p| (p.input.event_id, p.id()))
            .collect::<Vec<_>>();
        assert_eq!(work.seal, targets);
        let signed = (!targets.is_empty()).then(|| {
            let a = position.audience.unwrap();
            let c = seal(a, 1, targets, 789);
            self.watched.insert((a, record_id(&c.env)));
            c.env
        });
        plan.sync = Some(Action::Page {
            position,
            opened,
            seal: signed,
        });
        plan
    }

    fn stale(&mut self, due: Due, plan: &TxPlan) {
        let Action::Page { position, .. } = plan.sync.as_ref().unwrap() else {
            unreachable!()
        };
        let current = self.job(due).unwrap().position;
        assert_eq!(key(position), key(&current));
        assert!(position.generation < current.generation && current.cursor.is_empty());
        let before = self.state();
        let err = self.store.sync().unwrap().work(position).unwrap_err();
        assert!(matches!(
            err.downcast_ref::<CommitError>(),
            Some(CommitError::Stale)
        ));
        let result = self.measured(plan).unwrap();
        let e = result.sync;
        assert!(result.visible_changed_chats.is_empty() && result.assigned_nrs.is_empty());
        assert!(
            e.ready.is_empty()
                && e.included.is_empty()
                && !e.work
                && e.restart.is_empty()
                && e.outcomes.is_empty()
                && e.damaged.is_empty()
                && e.authority.is_none()
                && e.leave_receipt.is_none()
        );
        assert_eq!(self.state(), before);
        self.trace
            .same(axis(current.kind), "queued", "staleCompletion");
    }

    fn page(
        &mut self,
        due: Due,
        expected: External<'_>,
        end: Option<&[u8]>,
        rollback: bool,
    ) -> CommitPlanResult {
        let mut job = self.job(due).unwrap();
        let first = job.position.cursor.is_empty();
        let name = axis(job.position.kind);
        let plan = self.stage(due, expected);
        if rollback {
            assert!(!first);
            let before = self.state();
            self.store
                .set_fault(StoreFault::FailNextCommit("page rollback".into()));
            let err = self.measured(&plan).unwrap_err();
            assert!(
                matches!(&err,CommitError::Storage(e) if e.to_string().contains("page rollback")),
                "{err:?}"
            );
            assert_eq!(self.state(), before);
            self.trace.same(name, "partial", "rollback");
            self.trace.same("cursor", "more", "rollbackWritePage");
        }
        let result = self.commit(&plan);
        let after = self.job(due);
        if let Some(cursor) = end {
            assert!(cursor > job.position.cursor.as_slice());
            job.position.cursor = cursor.to_vec();
            let actual = after.unwrap();
            assert_eq!(actual.position, job.position);
            assert_eq!((actual.proof, actual.next), (job.proof, job.next));
            if !matches!(due, Due::Recount(..)) {
                assert_eq!(actual.partial, Charge::default());
            }
            assert!(result.sync.work);
            let event = if first {
                "firstNonfinal"
            } else {
                "nextNonfinal"
            };
            self.trace.observed(
                "S",
                name,
                if first { "queued" } else { "partial" },
                event,
                "partial",
            );
            self.trace.observed(
                "S",
                "cursor",
                if first { "start" } else { "more" },
                event,
                "more",
            );
            if matches!(due, Due::Proof(_)) && job.next.is_none() {
                self.trace.same("proof", "active", "nonfinalPage");
            }
        } else {
            assert!(after.is_none(), "{after:?}");
            if first {
                self.trace
                    .observed("S", name, "queued", "singlePage", "idle");
            } else {
                self.trace
                    .observed("S", name, "partial", "lastPage", "idle");
                self.trace.observed("S", "cursor", "more", "final", "end");
            }
        }
        result
    }
}

fn wrap(k: &PersistedSenderKey, entropy: u8) -> SignedEnvelope {
    seal_key_wrap(
        &seed_sk(2),
        network(),
        k.audience_id,
        k.sender_device,
        k.key_id,
        &SymmetricKey::from_bytes(*k.key_bytes),
        seed_dev(1),
        seed_enc_pub(1),
        [entropy; 32],
    )
    .unwrap()
}

#[test]
fn wraps_and_openings_have_independent_id_cursors() {
    let (mut p, h) = Pages::new();
    let a = rooms()[0];
    let d = seed_dev(2);
    let mut posts = Vec::new();
    let mut wraps = Vec::new();
    for i in 1..=2 * OPEN + 1 {
        let (writers, _, setup) = bulk::prepare_named(&[a], 2, &format!("page-{i}"));
        let n = u64::try_from(i).unwrap();
        posts.push(Post::new(&writers, a, n, n, 1));
        let k = setup
            .key_book
            .unwrap()
            .keys
            .into_iter()
            .find(|k| k.sender_device == d)
            .unwrap();
        wraps.push((wrap(&k, u8::try_from(i).unwrap()), k));
    }
    posts.sort_by_key(|post| Reverse(post.id()));
    wraps.sort_by_key(|(env, _)| Reverse(record_id(env)));
    p.posts(&posts, false);
    p.wraps(a, &wraps);
    posts.reverse();
    wraps.reverse();
    let mut book = h.model.book;
    for due in [Due::Wraps(a, d), Due::Recheck(a, d)] {
        let installing = matches!(due, Due::Wraps(..));
        let inputs = |start, end| {
            if installing {
                External {
                    wraps: &wraps[start..end],
                    ..Default::default()
                }
            } else {
                External {
                    open: &posts[start..end],
                    ..Default::default()
                }
            }
        };
        let old = p.stage(due, inputs(0, OPEN));
        p.roster(if installing { 2 } else { 3 }, Roles::default());
        p.stale(due, &old);
        for start in (0..posts.len()).step_by(OPEN) {
            let end = (start + OPEN).min(posts.len());
            if start == OPEN {
                p = p.reopen(due);
            }
            let cursor = if installing {
                record_id(&wraps[end - 1].0)
            } else {
                posts[end - 1].id()
            };
            let result = p.page(
                due,
                inputs(start, end),
                (end - start == OPEN).then_some(cursor.as_bytes().as_slice()),
                start == OPEN,
            );
            if installing {
                book.keys
                    .extend(wraps[start..end].iter().map(|(_, k)| k.clone()));
                assert!(result.assigned_nrs.is_empty());
            } else {
                let assigned = (1i64..)
                    .zip(&posts)
                    .skip(start)
                    .take(end - start)
                    .map(|(nr, post)| (a, d, post.input.event_id, nr))
                    .collect::<Vec<_>>();
                assert_eq!(result.assigned_nrs, assigned);
            }
            assert_eq!(p.store.load_key_book().unwrap(), book);
            for (i, (_, k)) in wraps.iter().enumerate() {
                assert_eq!(
                    p.store.sync().unwrap().installed(a, d, k.key_id).unwrap(),
                    !installing || i < end
                );
                let r = p.row(a, posts[i].id());
                assert_eq!(
                    r.status,
                    if !installing && i < end {
                        Status::Admitted
                    } else {
                        Status::Key
                    }
                );
                assert_eq!(r.sequence, Some(i64::try_from(posts.len() - i).unwrap()));
            }
        }
    }
    p.finish(
        "opening-pages",
        [i64::try_from(posts.len() + wraps.len()).unwrap(), 0],
    );
}

fn openings(open: &[Post]) -> External<'_> {
    External {
        open,
        ..Default::default()
    }
}

fn held_for_recheck(mid_walk: bool) -> (Pages, Vec<Post>) {
    let (mut p, h) = Pages::new();
    let a = rooms()[1];
    let due = Due::Recheck(a, seed_dev(2));
    p.commit(&key_plan(&p.store, h.with_group_keys(&h.model)));
    let mut posts = (1..=33)
        .map(|n| Post::new(&h.writers, a, n, n, 0))
        .collect::<Vec<_>>();
    posts.sort_by_key(Post::id);
    if mid_walk {
        posts.extend((34..=289).map(|n| Post::new(&h.writers, a, n, n, Hour::MAX.placement())));
    }
    p.posts(&posts, true);
    let pairs = posts
        .iter()
        .map(|post| (post.input.event_id, post.id()))
        .collect();
    let signed = seal(a, 4, pairs, 42);
    p.records(a, vec![control(&signed.env)], Outcome::Stored);
    if mid_walk {
        // A full turn at the largest valid hour, including its last record.
        let mut newest = posts.split_off(33);
        newest.reverse();
        let last = newest.last().unwrap();
        let cursor = model::recent_key(last, p.row(a, last.id()).n);
        let result = p.page(due, openings(&newest), Some(&cursor), false);
        assert_eq!(result.assigned_nrs.len(), newest.len());
    }
    (p, posts)
}

#[test]
fn a_missing_hour_cannot_hide_a_held_entry() {
    let a = rooms()[1];
    let d = seed_dev(2);
    let due = Due::Recheck(a, d);
    for mid_walk in [false, true] {
        let (mut p, posts) = held_for_recheck(mid_walk);
        // The missing hour leaves the held set on the first id page. The
        // next page must continue by id even though all hours are present.
        let fault = DiskCorruption::LoseHeldHour {
            audience_id: a,
            id: posts[1].id(),
        };
        let path = p.core.path.as_ref().unwrap();
        assert_eq!(
            lalia_test_fixtures::corrupt_open_store(path, fault).unwrap(),
            1
        );
        if mid_walk {
            p = p.reopen(due);
        }
        let plan = p.stage(due, openings(&posts[..OPEN]));
        p.commit(&plan);
        assert_eq!(
            p.job(due).unwrap().position.cursor,
            posts[OPEN - 1].id().as_bytes().as_slice()
        );
        p = p.reopen(due);
        let end = posts[2 * OPEN - 1].id();
        p.page(
            due,
            openings(&posts[OPEN..2 * OPEN]),
            Some(end.as_bytes()),
            false,
        );
        p.page(due, openings(&posts[2 * OPEN..]), None, false);
        for post in &posts {
            let row = p.row(a, post.id());
            assert_eq!(row.status, Status::Admitted);
            assert_eq!(row.charge, 0);
            assert_eq!(row.raw, post.envelope.as_bytes());
        }
        assert_eq!(
            p.store.sync().unwrap().charge(a, d).unwrap(),
            Charge::default()
        );
    }
}

#[test]
fn an_invalid_hour_cannot_hide_a_held_entry() {
    let a = rooms()[1];
    let due = Due::Recheck(a, seed_dev(2));
    for mid_walk in [false, true] {
        let (p, posts) = held_for_recheck(mid_walk);
        let job = p.job(due).unwrap();
        for (hour, expected) in [
            (Hour::MAX.value() + 1, "bad saved hour"),
            (Hour::MIN.value() - 1, "bad saved hour"),
            (1, "inconsistent saved entry metadata"),
        ] {
            let fault = DiskCorruption::SetHeldHour {
                audience_id: a,
                id: posts[1].id(),
                hour,
            };
            let path = p.core.path.as_ref().unwrap();
            assert_eq!(
                lalia_test_fixtures::corrupt_open_store(path, fault).unwrap(),
                1
            );
            let Err(error) = p.store.sync().unwrap().work(&job.position) else {
                panic!("accepted saved hour {hour} with mid_walk={mid_walk}");
            };
            assert_eq!(error.to_string(), expected);
            assert_eq!(p.job(due).unwrap(), job);
        }
    }
}

// The small generated histories check the order of every opening, but do
// not fill a turn with held entries or put a packed page across its edge.
#[test]
fn newest_hours_first_after_removal() {
    use lalia_proto::page::{Message, pack};

    let (mut p, h) = Pages::new();
    let a = rooms()[1];
    let d = seed_dev(2);
    let due = Due::Recheck(a, d);
    assert!(p.store.sync().unwrap().trust().needs_seal(a, d));
    p.commit(&key_plan(&p.store, h.with_group_keys(&h.model)));

    // The newest hour arrives first. The middle hour crosses the cut,
    // with a still unsealed post exactly at the cursor.
    let mut posts = vec![Post::new(&h.writers, a, 1, 1, 3_600_000)];
    posts.extend((2..=258).map(|n| Post::new(&h.writers, a, n, n, 0)));
    let mut packed = Post::new(&h.writers, a, 261, 261, -1);
    let messages = [259, 260].map(|sequence| Message {
        event: seed_event(sequence),
        sequence,
        feature: FeatureLabel::Chat,
        payload: Post::new(&h.writers, a, sequence, sequence, -1)
            .input
            .payload,
    });
    packed.input.payload = pack(&messages).unwrap();
    let writer = &h.writers[&d];
    let entry = writer.entry(FeatureLabel::Page, &packed.input, packed.sequence);
    let mut body: EncryptedEntryBody = decode(&entry.envelope.payload).unwrap();
    body.hour = Some(-1);
    packed.envelope = sign_encrypted_entry(&writer.signer, &body).unwrap();
    packed.rank = (body.hour, *record_id(&packed.envelope).as_bytes());
    posts.push(packed);
    // Sixteen of the oldest posts fit in the byte budget, seventeen do not.
    for n in 262..=278 {
        let mut input = Post::new(&h.writers, a, n, n, -3_600_001).input;
        let mut payload: ChatPayload = decode(&input.payload).unwrap();
        let ChatPayload::Post { text, .. } = &mut payload else {
            unreachable!()
        };
        *text = "x".repeat(248 * 1024);
        input.payload = encode(&payload).unwrap();
        posts.push(Post::signed(&h.writers, input, n));
    }
    p.posts(&posts, true);
    for post in &posts {
        assert_eq!(p.row(a, post.id()).status, Status::HeldSeal);
    }
    // Reverse arrival order for ties, most recent signed hour first.
    posts.reverse();
    posts.sort_by_key(|post| Reverse(post.rank.0));
    let pair = |post: &Post| (post.input.event_id, post.id());
    let waiting = posts.remove(255);
    let covered = Post::new(&h.writers, a, 279, 279, 7_200_000);
    let late = Post::new(&h.writers, a, 280, 280, 10_800_000);
    let pairs = posts.iter().chain([&covered]).map(pair).collect();
    let first = seal(a, 4, pairs, 42);
    p.records(a, vec![control(&first.env)], Outcome::Stored);

    let cursor = |post: &Post, p: &Pages| model::recent_key(post, p.row(a, post.id()).n);
    let (newest, rest) = posts.split_at(255);
    let (singles, rest) = rest.split_at(2);
    let (packed, large) = rest.split_at(1);
    let position = p.job(due).unwrap().position;
    let work = p.store.sync().unwrap().work(&position).unwrap();
    assert_eq!(
        work.open.first().map(|(id, _)| *id),
        Some(newest[0].id()),
        "the newest sealed hour waited for an older one"
    );
    assert_eq!(work.open.len(), 255, "a turn stopped before its limit");
    let end = cursor(&waiting, &p);
    let first = p.page(due, openings(newest), Some(&end), false);
    assert_eq!(first.assigned_nrs.len(), 255);
    assert_eq!(p.row(a, newest[0].id()).status, Status::Admitted);
    let window = p.store.window::<ChatFeature>(a, None, 50).unwrap();
    assert!(matches!(
        window.rows.last(),
        Some(WindowRow::Item { view, .. }) if view.text.as_deref() == Some("post 1")
    ));
    assert_eq!(p.row(a, waiting.id()).status, Status::HeldSeal);
    assert_eq!(p.row(a, singles[0].id()).status, Status::HeldSeal);
    p = p.reopen(due);
    // Both arrive on the already visited side. Arrival itself classifies
    // them; only the later seal needs to restart the walk.
    let before = p.job(due);
    p.posts(&[covered.clone(), late.clone()], true);
    assert_eq!(p.row(a, covered.id()).status, Status::Admitted);
    assert_eq!(p.row(a, late.id()).status, Status::HeldSeal);
    assert_eq!(p.job(due), before);
    // Two singles before a packed page, then that page alone.
    let end = cursor(&singles[1], &p);
    p.page(due, openings(singles), Some(&end), true);
    let end = cursor(&packed[0], &p);
    let page = p.page(due, openings(packed), Some(&end), false);
    assert_eq!(page.assigned_nrs.len(), 2);

    let stale = p.stage(due, openings(&large[..16]));
    let last = seal(a, 4, vec![pair(&waiting), pair(&late)], 43);
    p.records(a, vec![control(&last.env)], Outcome::Stored);
    p.stale(due, &stale);
    let end = cursor(&large[15], &p);
    let mut remaining = posts.split_off(258);
    remaining.insert(0, waiting);
    remaining.insert(0, late);
    p.page(due, openings(&remaining[..18]), Some(&end), false);
    assert_eq!(p.row(a, remaining[0].id()).status, Status::Admitted);
    p.page(due, openings(&remaining[18..]), None, false);
    assert_eq!(
        p.store.sync().unwrap().charge(a, d).unwrap(),
        Charge::default()
    );
    p.finish("newest-after-removal", [0, 280]);
}

#[test]
fn proof_pages_credit_only_the_current_sequence_prefix() {
    let (mut p, h) = Pages::new();
    let a = rooms()[0];
    let due = Due::Proof(a);
    let mut posts = (1..=u64::try_from(2 * K + 2).unwrap())
        .map(|n| h.fresh(a, 1, n, n, 1, false))
        .collect::<Vec<_>>();
    posts.sort_by_key(|post| Reverse(post.id()));
    let done = |counter, cut| {
        action(Action::Complete {
            session: Session {
                counter,
                ..session(a)
            },
            clean_through: Some(0),
            full_cut: Some(cut),
        })
    };
    let high = i64::try_from(posts.len()).unwrap();
    // The first clean comparison can clear the initial fetch marker.
    p.commit(&done(1, 0));
    assert!(p.job(due).is_none(), "proof in an empty chat");
    p.posts(&posts[..2 * K + 1], true);
    assert_eq!(p.store.sync().unwrap().high_water(a).unwrap(), high - 1);
    p.commit(&done(2, high - 1));
    assert!(p.job(due).is_some(), "missing proof for covered posts");
    let old = p.stage(due, External::default());
    p.posts(&posts[2 * K + 1..], true);
    for end in [K, 2 * K, 2 * K + 1] {
        if end == 2 * K {
            p = p.reopen(due);
        }
        let cursor = i64::try_from(end).unwrap().to_be_bytes();
        let result = p.page(
            due,
            External::default(),
            (end <= 2 * K).then_some(cursor.as_slice()),
            end == 2 * K,
        );
        // Every page puts a tick on posts which the window shows.
        assert_eq!(result.visible_changed_chats, BTreeSet::from([a]));
        assert_eq!(
            p.store.sync().unwrap().unconfirmed(a).unwrap(),
            u64::try_from(posts.len() - end).unwrap()
        );
        for (i, post) in posts.iter().enumerate() {
            let r = p.row(a, post.id());
            assert_eq!(r.sequence, Some(i64::try_from(i + 1).unwrap()));
            assert_eq!(r.delivered, i < end);
        }
    }
    // The only unconfirmed post arrived after the first cut. A later
    // walk covers it, but an Ack can still empty the page before it runs.
    assert!(!p.commit(&done(3, high - 1)).wrote, "proof beyond the cut");
    p.commit(&done(4, high));
    p.stale(due, &old);
    p.commit(&action(Action::Credit {
        session: session(a),
        ids: vec![posts.last().unwrap().id()],
    }));
    p.page(due, External::default(), None, false);
    p.trace.observed("S", "cursor", "start", "empty", "end");
    assert!(!p.commit(&done(5, high)).wrote, "proof after credit");
    p.finish("proof-pages", [high, 0]);
}

fn total<'a>(envs: impl IntoIterator<Item = &'a SignedEnvelope>) -> Charge {
    let mut charge = Charge::default();
    for env in envs {
        charge.records += 1;
        charge.bytes +=
            u64::try_from(8 + env.domain.len() + 32 + 64 + 8 + env.payload.len()).unwrap();
    }
    charge
}

fn control(env: &SignedEnvelope) -> Incoming {
    Incoming {
        envelope: env.clone(),
        plaintext: None,
    }
}

fn partial(p: &Pages, due: Due, through: EntryHash, charge: Charge) -> Job {
    let Due::Recount(a, d) = due else {
        unreachable!()
    };
    let j = p.job(due).unwrap();
    assert_eq!(j.position.cursor, p.place(a, through));
    assert_eq!(j.partial, charge);
    assert_eq!(
        p.store.sync().unwrap().charge(a, d).unwrap(),
        Charge::default()
    );
    j
}

fn reverse(p: &mut Pages, due: Due, prior: Job) {
    let new = p.job(due).unwrap();
    assert_eq!(key(&prior.position), key(&new.position));
    assert!(!prior.position.cursor.is_empty() && new.position.cursor.is_empty());
    assert!(prior.position.generation < new.position.generation);
    assert_eq!(new.partial, Charge::default());
    p.trace
        .observed("S", axis(new.position.kind), "partial", "reverse", "queued");
}

fn seal_page(p: &mut Pages, a: AudienceId, rows: &[Post], covered: bool, rollback: bool) {
    let due = Due::Seals(a, seed_dev(2));
    let before = p.job(due).unwrap();
    let high = p.store.sync().unwrap().high_water(a).unwrap();
    let cursor = p.place(a, rows.last().unwrap().id());
    let targets = if covered { &[][..] } else { rows };
    let result = p.page(
        due,
        External {
            seal: targets,
            ..Default::default()
        },
        (rows.len() == K).then_some(cursor.as_slice()),
        rollback,
    );
    let db = p.store.sync().unwrap();
    assert_eq!(db.high_water(a).unwrap(), high + i64::from(!covered));
    assert_eq!(result.sync.included.contains(&a), !covered);
    if !covered {
        let expected = seal(
            a,
            1,
            targets.iter().map(|r| (r.input.event_id, r.id())).collect(),
            789,
        );
        let saved = p.row(a, record_id(&expected.env));
        assert_eq!(saved.raw, expected.env.as_bytes());
        assert_eq!(saved.sequence, Some(high + 1));
        assert_eq!(saved.origin, None);
        assert_eq!(saved.charge, 0);
    }
    if !before.position.cursor.is_empty() && p.job(due).is_some() {
        p.trace.same(
            "job.seals",
            "partial",
            if covered {
                "noTargets"
            } else {
                "oneSealForPage"
            },
        );
    }
}

#[test]
fn seals_recounts_and_listing_use_different_subsets_of_one_history() {
    let (mut p, h) = Pages::new();
    let [a, b] = rooms();
    let d = seed_dev(2);
    let granted = Roles {
        granted: true,
        ..Default::default()
    };
    p.roster(2, granted);
    let mut posts = (1..=u64::try_from(2 * K + 4).unwrap())
        .map(|n| Post::new(&h.writers, b, n, n, 1))
        .collect::<Vec<_>>();
    // One chargeable control in the first thousand; leave three precise
    // neighbours of the recount boundary waiting for the same sender key.
    let k = h
        .all
        .keys
        .iter()
        .find(|k| k.sender_device == d && k.audience_id == b)
        .unwrap();
    let env = wrap(k, 1);
    // They are signed with a key that comes only after them.
    let (later, _, more) = bulk::prepare_named(&rooms(), 2, "later");
    let waits = (K - 2..=K)
        .map(|n| Post::new(&later, b, n as u64, n as u64, 1))
        .collect::<Vec<_>>();
    posts.splice(K - 3..K, waits.iter().cloned());
    // In the order of their arrival, which is that of the walks.
    let ids = [record_id(&env)]
        .into_iter()
        .chain(posts.iter().map(Post::id))
        .collect::<Vec<_>>();
    posts.drain(K - 3..K);
    assert_eq!(
        waits.iter().map(Post::id).collect::<Vec<_>>(),
        ids[K - 2..=K]
    );
    let mut installed = h.with_group_keys(&h.model);
    p.commit(&key_plan(&p.store, installed.clone()));
    p.wraps(b, &[(env.clone(), k.clone())]);
    p.page(Due::Wraps(b, d), External::default(), None, false);
    p.posts(&posts[..K - 3], true);
    p.posts(&waits, false);
    let more = more.key_book.unwrap().keys.into_iter();
    installed
        .keys
        .extend(more.filter(|k| k.sender_device == d && k.audience_id == b));
    p.commit(&key_plan(&p.store, installed));
    p.posts(&posts[K - 3..], true);
    p.posts(&[Post::new(&h.writers, a, 1, 1, 1)], true);
    for row in &waits {
        assert_eq!(p.row(b, row.id()).status, Status::Key);
    }
    let recount = Due::Recount(b, d);
    let seals = Due::Seals(b, d);
    assert!(ready(&p, b) && p.store.sync().unwrap().trust().rights(d, b).writes);
    p.roster(3, Roles::default());
    // The wrap of this signer covers no more, so the chat waits for Share
    // and for nothing else.
    let share = p.store.sync().unwrap().job(JobKind::Share, Some(b), None);
    assert_eq!(share.unwrap().unwrap().partial.records, 1);
    assert!(!ready(&p, b) && p.job(Due::Inclusion(b, d)).is_none());
    assert!(p.job(Due::Enumerate(d)).is_none());
    assert!(!p.store.sync().unwrap().trust().rights(d, b).writes);
    let stale_count = p.stage(recount, External::default());
    let stale_seal = p.stage(
        seals,
        External {
            seal: &posts[..K],
            ..Default::default()
        },
    );
    let boundary = ids[K - 1];
    let place = p.place(b, boundary);
    p.page(recount, External::default(), Some(&place), false);
    seal_page(&mut p, b, &posts[..K], false, false);
    p = p.reopen(seals);
    seal_page(&mut p, b, &posts[K..2 * K], false, true);
    let count_job = partial(&p, recount, boundary, total([&env]));
    let seal_job = p.job(seals).unwrap();
    p.roster(4, granted);
    assert!(p.store.sync().unwrap().trust().rights(d, b).writes);
    reverse(&mut p, recount, count_job);
    reverse(&mut p, seals, seal_job);
    p.stale(recount, &stale_count);
    p.stale(seals, &stale_seal);
    let high = p.store.sync().unwrap().high_water(b).unwrap();
    p.page(seals, External::default(), None, false);
    assert_eq!(p.store.sync().unwrap().high_water(b).unwrap(), high);
    p.roster(5, Roles::default());
    // Lose just the ability to seal between two full pages. This
    // replaces the generation: the partial job never goes straight
    // to idle. Check both commits and the late predecessor separately.
    seal_page(&mut p, b, &posts[..K], true, false);
    let stale = p.stage(seals, External::default());
    let prior = p.job(seals).unwrap();
    let local = seed_dev(1);
    assert!(p.store.sync().unwrap().trust().can_seal(local, b, d));
    p.roster(
        6,
        Roles {
            blind: true,
            ..Default::default()
        },
    );
    assert!(!p.store.sync().unwrap().trust().can_seal(local, b, d));
    let successor = p.job(seals).unwrap();
    assert!(!prior.position.cursor.is_empty() && successor.position.cursor.is_empty());
    assert!(successor.position.generation > prior.position.generation);
    assert_eq!(key(&prior.position), key(&successor.position));
    p.trace
        .observed("S", "job.seals", "partial", "abilityLost", "queued");
    p.stale(seals, &stale);
    assert_eq!(p.job(seals).unwrap(), successor);
    let finished = p.page(seals, External::default(), None, false);
    assert!(finished.sync.included.is_empty() && finished.sync.outcomes.is_empty());
    assert_eq!(p.store.sync().unwrap().high_water(b).unwrap(), high);
    p.roster(7, Roles::default());
    seal_page(&mut p, b, &posts[..K], true, false);
    seal_page(&mut p, b, &posts[K..2 * K], true, false);
    seal_page(&mut p, b, &posts[2 * K..], false, false);

    p.page(recount, External::default(), Some(&place), false);
    let prior = partial(&p, recount, boundary, total([&env]));
    let recheck = Due::Recheck(b, d);
    for row in &waits {
        assert_eq!(p.row(b, row.id()).status, Status::Key);
    }
    p.page(recheck, External::default(), None, false);
    let after = partial(
        &p,
        recount,
        boundary,
        total([&env, &waits[0].envelope, &waits[1].envelope]),
    );
    assert_eq!(prior.position, after.position);
    for row in &waits {
        let r = p.row(b, row.id());
        assert_eq!(r.status, Status::HeldSeal);
        assert_eq!(
            u64::try_from(r.charge).unwrap(),
            total([&row.envelope]).bytes
        );
        p.trace.same(
            "recount",
            "partial",
            match p.row(b, row.id()).n.cmp(&p.row(b, boundary).n) {
                std::cmp::Ordering::Less => "beforeCursor",
                std::cmp::Ordering::Equal => "atCursor",
                std::cmp::Ordering::Greater => "afterCursor",
            },
        );
    }
    let duplicate = p.records(b, vec![control(&env)], Outcome::Stored);
    assert!(duplicate.sync.included.is_empty());
    assert_eq!(p.job(recount).unwrap(), after);
    p.trace.same("recount", "partial", "duplicate");
    let other = seal(b, 4, vec![(waits[0].input.event_id, waits[0].id())], 42);
    p.records(b, vec![control(&other.env)], Outcome::Stored);
    assert_eq!(p.row(b, record_id(&other.env)).signer, seed_dev(4));
    assert_eq!(p.job(recount).unwrap(), after);
    p.trace.same("recount", "partial", "unaffectedSigner");
    p.trace.same("job.recount", "partial", "otherSigner");
    p.page(
        recheck,
        External {
            open: &waits[..1],
            ..Default::default()
        },
        None,
        false,
    );
    let adjusted = partial(&p, recount, boundary, total([&env, &waits[1].envelope]));
    assert_eq!(adjusted.position, after.position);
    assert_eq!(p.row(b, waits[0].id()).charge, 0);
    p.trace.same("recount", "partial", "removeVisited");
    let refused = Post::new(&h.writers, b, 8000, 8000, 1);
    assert!(p.store.sync().unwrap().waiting(b, None).unwrap().is_empty());
    p.records(
        b,
        vec![Incoming {
            envelope: refused.envelope.clone(),
            plaintext: Some(Plaintext::Opened(refused.input.payload)),
        }],
        Outcome::RefusedCap,
    );
    let db = p.store.sync().unwrap();
    assert!(db.record(b, refused.rank.1.into()).unwrap().is_none());
    let waiting = db.waiting(b, None).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        (waiting[0].signer, waiting[0].peer, waiting[0].restart),
        (d, seed_dev(3), None)
    );
    assert_eq!(p.job(recount).unwrap(), adjusted);
    p.trace.same("recount", "partial", "newHeldRefusal");
    p = p.reopen(recount);
    let end = ids[2 * K - 1];
    let place = p.place(b, end);
    let final_total = total([&env, &waits[1].envelope, &waits[2].envelope]);
    let second = p.page(recount, External::default(), Some(&place), true);
    assert!(second.sync.restart.is_empty());
    partial(&p, recount, end, final_total);
    assert_eq!(p.store.sync().unwrap().waiting(b, None).unwrap(), waiting);
    let last = p.page(recount, External::default(), None, false);
    assert_eq!(last.sync.restart, BTreeSet::from([b]));
    let db = p.store.sync().unwrap();
    assert_eq!(db.charge(b, d).unwrap(), final_total);
    let restarted = db.waiting(b, None).unwrap();
    assert_eq!(restarted.len(), 1);
    assert_eq!(restarted[0].observed, waiting[0].observed);
    assert!(restarted[0].restart.unwrap() > waiting[0].observed);
    p.trace
        .observed("S", "latch", "clear", "recountFinished", "due");
    let mut initial = ids.iter().copied().zip(1i64..).collect::<BTreeMap<_, _>>();
    assert_eq!(initial.len(), ids.len());
    p.commit(&posts[0].damage());
    let damaged = posts[0].id();
    initial.remove(&damaged);
    listing(
        p,
        &ids,
        initial,
        damaged,
        record_id(&env),
        record_id(&other.env),
    );
}

fn ready(p: &Pages, a: AudienceId) -> bool {
    p.store.sync().unwrap().ready(a).unwrap()
}

fn listing(
    mut p: Pages,
    ids: &[EntryHash],
    mut live: BTreeMap<EntryHash, i64>,
    damaged: EntryHash,
    wrap: EntryHash,
    other: EntryHash,
) {
    let [a, b] = rooms();
    let d = seed_dev(2);
    let sibling = seed_dev(4);
    let enumerate = Due::Enumerate(d);
    let inclusion = Due::Inclusion(b, d);
    // Three local seals plus one from the other signer. A listing has to
    // block chats that wait for nothing else.
    let before = i64::try_from(ids.len()).unwrap() + 4;
    let [one, mut high] = p.share([1, before]);
    assert!(high > before);
    // The other signer has one record in A. The new wraps are this device's.
    let own = usize::try_from(one).unwrap() - 1;
    assert!(ready(&p, a) && ready(&p, b));
    p.roster(
        8,
        Roles {
            unlisted: true,
            ..Default::default()
        },
    );
    assert!(!ready(&p, a) && !ready(&p, b));
    assert!(p.job(enumerate).is_some() && p.job(inclusion).is_none());
    p.trace
        .observed("S", "block", "clear", "affectedSigner", "one");
    let old_enumeration = p.stage(enumerate, External::default());
    let mut stale_pages = Vec::new();
    for restore in [false, true] {
        let handed = p.page(enumerate, External::default(), Some(a.as_bytes()), false);
        assert!(handed.sync.ready.is_empty() && !ready(&p, a));
        let short = Due::Inclusion(a, d);
        assert!(p.job(short).is_some());
        p.trace.same("block", "one", "enumerateToJob");
        let result = p.page(short, External::default(), None, false);
        assert_eq!(result.sync.ready, BTreeSet::from([a]));
        assert!(ready(&p, a) && !ready(&p, b));
        assert_eq!(
            p.store.sync().unwrap().inclusions(a, 0, K).unwrap().len(),
            own + usize::from(restore)
        );
        p.trace.observed("S", "cursor", "start", "onePage", "end");
        if !restore {
            p = p.reopen(enumerate);
            assert!(!ready(&p, b));
            p.trace.same("block", "one", "reopen");
        }
        let prior = p.job(inclusion);
        let handed = p.page(enumerate, External::default(), Some(b.as_bytes()), !restore);
        assert!(handed.sync.ready.is_empty() && !ready(&p, b));
        if restore {
            // The roster queues enumeration. Its B handoff, a separate
            // commit, is what actually replaces the partial inclusion job.
            reverse(&mut p, inclusion, prior.unwrap());
            for plan in &stale_pages {
                assert!(!ready(&p, b));
                p.stale(inclusion, plan);
                assert!(!ready(&p, b));
            }
            p.trace.same("block", "one", "staleFinish");
        } else {
            assert!(prior.is_none());
            stale_pages.push(p.stage(inclusion, External::default()));
        }
        p.page(enumerate, External::default(), None, false);
        assert!(!ready(&p, b));
        for (i, chunk) in ids.chunks(K).enumerate() {
            if !restore && i == 2 {
                // Also retain the terminal request. The first request has
                // the successor's empty cursor and differs only by generation.
                stale_pages.push(p.stage(inclusion, External::default()));
                break;
            }
            if !restore && i == 1 {
                p = p.reopen(inclusion);
                assert!(!ready(&p, b));
            }
            let before = chunk.iter().map(|&id| p.row(b, id)).collect::<Vec<_>>();
            let end = (chunk.len() == K).then(|| p.place(b, *chunk.last().unwrap()));
            let result = p.page(
                inclusion,
                External::default(),
                end.as_ref().map(|n| &n[..]),
                !restore && i == 1,
            );
            let previous_high = high;
            for (&id, prior) in chunk.iter().zip(before) {
                let old = prior.sequence;
                assert_eq!(old, live.get(&id).copied());
                assert_eq!(prior.damage.is_some(), id == damaged);
                let row = p.row(b, id);
                assert_eq!((prior.signer, row.signer), (d, d));
                assert_eq!(prior.raw, row.raw);
                assert_eq!(prior.damage, row.damage);
                if !restore {
                    live.remove(&id);
                } else if old.is_none() && id != damaged {
                    high += 1;
                    live.insert(id, high);
                    assert!(row.origin.is_none());
                }
                assert_eq!(row.damage.is_some(), id == damaged);
                assert_eq!(row.sequence, live.get(&id).copied());
                if restore && old.is_none() {
                    if id == damaged {
                        p.trace.same("inclusion", "excluded", "relistDamaged");
                    } else {
                        p.trace
                            .observed("S", "inclusion", "excluded", "relistIntact", "included");
                    }
                }
                match (old, row.sequence) {
                    (Some(_), None) => {
                        p.trace
                            .observed("S", "index", "included", "unlistPage", "excluded")
                    }
                    (None, Some(_)) => {
                        p.trace
                            .observed("S", "index", "excluded", "restorePage", "included")
                    }
                    (None, None) => p.trace.same("index", "excluded", "alreadyCurrent"),
                    (Some(_), Some(_)) => p.trace.same("index", "included", "alreadyCurrent"),
                }
            }
            for &id in ids {
                assert_eq!(p.row(b, id).sequence, live.get(&id).copied());
            }
            let ranks = live
                .keys()
                .filter(|&&id| id != wrap)
                .map(|id| (Some(0), *id.as_bytes()))
                .collect::<Vec<_>>();
            check_range(&p.store, b, Set::Entries, &ranks, None, None, K);
            assert_eq!(p.store.sync().unwrap().high_water(b).unwrap(), high);
            assert_eq!(result.sync.included.contains(&b), high > previous_high);
            assert_eq!(ready(&p, b), end.is_none());
            assert_eq!(result.sync.ready.contains(&b), end.is_none());
            if end.is_none() {
                p.trace
                    .observed("S", "block", "one", "lastFinishes", "clear");
            }
        }
        if restore {
            break;
        }
        // Drop the second signer, then restore only the first. A has
        // no records from the second signer, so it stays ready at #9.
        let roster = TestRosterBuilder::new(network(), 250)
            .member(1, Role::Founder, true)
            .device(1, 1, true)
            .member(2, Role::Member, true)
            .audience(a, AudienceKind::Channel, &[1, 2])
            .audience(b, AudienceKind::Channel, &[1]);
        let held = p.job(inclusion).unwrap();
        let other_job = Due::Inclusion(b, sibling);
        assert!(p.job(Due::Enumerate(sibling)).is_none() && p.job(other_job).is_none());
        assert!(ready(&p, a) && !ready(&p, b));
        assert!(p.row(b, other).sequence.is_some());
        p.reduced_roster(roster.clone().version(9).sign(), false, false);
        assert!(ready(&p, a) && !ready(&p, b));
        assert!(p.job(Due::Enumerate(sibling)).is_some());
        assert_eq!(p.job(inclusion).unwrap(), held);
        p.trace.same("block", "clear", "unaffectedAudience");
        p.trace
            .observed("S", "block", "one", "secondSigner", "several");
        p.page(
            Due::Enumerate(sibling),
            External::default(),
            Some(b.as_bytes()),
            false,
        );
        p.page(Due::Enumerate(sibling), External::default(), None, false);
        p.page(Due::Recount(b, sibling), External::default(), None, false);
        assert!(!ready(&p, b) && p.job(other_job).is_some());
        assert_eq!(p.job(inclusion).unwrap(), held);
        let result = p.page(other_job, External::default(), None, false);
        assert!(p.row(b, other).sequence.is_none());
        assert!(result.sync.ready.is_empty() && !ready(&p, b));
        assert_eq!(p.job(inclusion).unwrap(), held);
        p.trace.same("job.inclusion", "partial", "otherSigner");
        p.trace
            .observed("S", "block", "several", "firstOfTwoFinishes", "one");
        assert!(!p.store.sync().unwrap().trust().roster().is_known_device(d));
        p.reduced_roster(roster.device(2, 2, true).version(10).sign(), true, true);
        assert!(p.store.sync().unwrap().trust().roster().is_known_device(d));
        assert!(!ready(&p, b) && !ready(&p, a));
        p.trace.same("block", "one", "reverse");
        p.stale(enumerate, &old_enumeration);
    }
    // Keep the listing and both audience memberships fixed. Only change
    // the member role, then only device activity.
    for (version, active, event) in [(11, true, "roleOnly"), (12, false, "activityOnly")] {
        let db = p.store.sync().unwrap();
        assert!(db.ready(a).unwrap() && db.trust().roster().is_device_active(d));
        assert_eq!(db.trust().roster().is_admin(seed_member(2)), version == 12);
        let roster = TestRosterBuilder::new(network(), 250)
            .version(version)
            .member(1, Role::Founder, true)
            .device(1, 1, true)
            .member(2, Role::Admin, true)
            .device(2, 2, active)
            .audience(a, AudienceKind::Channel, &[1, 2])
            .audience(b, AudienceKind::Channel, &[1]);
        p.reduced_roster(roster.sign(), true, active);
        let db = p.store.sync().unwrap();
        assert!(db.ready(a).unwrap() && db.trust().roster().is_known_device(d));
        assert_eq!(db.trust().roster().is_device_active(d), active);
        assert!(db.trust().roster().is_admin(seed_member(2)));
        assert!(p.job(enumerate).is_none() && p.job(Due::Inclusion(a, d)).is_none());
        p.trace.same("block", "clear", event);
    }
    group::empty_enumeration(&mut p.trace);
    p.finish("metadata-pages", [one + 1, high]);
}
