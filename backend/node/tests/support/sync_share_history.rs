//! One transaction stream, two real consumers. R receives independently
//! supplied facts. S must recover the same answer from saved records.
use super::*;
use lalia_core::sync::{Action, Config, Damaged, Incoming, Job, Kind, Limits, Status, Target};
use lalia_core::{
    CommitError, CommitPlanResult, CoreConfig, CoreSnapshot, CoreStore, StoreFault, TxPlan,
    snapshot,
};
use lalia_node::builtin_features;
use lalia_proto::roster::{DeviceProvenance, RosterEffect, RosterError};
use lalia_proto::sync::{Outcome, Set};
use lalia_proto::trust::{Change, Control};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Debug, PartialEq, Eq)]
pub struct Seen {
    pub trust: Trust,
    pub pure: BTreeMap<Room, Readers>,
    pub stored: BTreeMap<Room, Readers>,
    pub roles: BTreeMap<EntryHash, bool>,
    pub signers: BTreeMap<EntryHash, DeviceId>,
    /// The effective wraps of each tuple, and those of them that cover it.
    pub reaches: BTreeMap<(Room, Need), BTreeSet<EntryHash>>,
    pub covers: BTreeMap<(Room, Need), BTreeSet<EntryHash>>,
    pub book: PersistedKeyBook,
    pub shares: BTreeMap<Room, Position>,
    pub missing: BTreeMap<Room, Vec<Need>>,
    pub pages: BTreeMap<Room, Prefix>,
    pub stage_rows: BTreeMap<Room, u64>,
    jobs: Vec<Job>,
    generation: i64,
    snapshot: CoreSnapshot,
}
impl Seen {
    pub fn spent(&self, d: u8) -> bool {
        self.book
            .revoked_approvals
            .iter()
            .flatten()
            .any(|&s| s == id(d))
    }
    pub fn saved(&self, r: Room, d: u8) -> bool {
        self.book
            .confirmed_private_devices
            .iter()
            .flatten()
            .any(|&s| s == (r.a(), id(d)))
    }
    pub fn reads(&self, r: Room, d: u8) -> bool {
        self.trust.rights(id(d), r.a()).reads
    }
    pub fn writes(&self, r: Room) -> bool {
        self.trust.rights(id(W), r.a()).writes
    }
    fn check(
        store: &CoreStore,
        pure: &Trust,
        m: &Model,
        starts: &BTreeMap<Room, Boundary>,
    ) -> Self {
        let db = store.sync().unwrap();
        let trust = db.trust();
        assert_eq!(trust, pure);
        let roster = pure.roster();
        assert_eq!(roster.body_hash(), m.hash);
        assert_eq!(roster.version(), m.head.version);
        let listed: BTreeSet<_> = DEVICES
            .into_iter()
            .filter(|&d| m.head.listed(d))
            .map(id)
            .collect();
        assert_eq!(
            roster.known_devices().into_iter().collect::<BTreeSet<_>>(),
            listed
        );
        for d in DEVICES {
            assert_eq!(roster.is_device_active(id(d)), m.head.active(d));
            assert_eq!(
                roster.device_owner(id(d)),
                m.head.kind(d).owner().map(seed_member)
            );
            match roster.device_provenance(id(d)) {
                Some(DeviceProvenance::PrincipalApproved { approver, .. }) => {
                    assert_eq!(Some(*approver), m.head.approver(d).map(id))
                }
                Some(DeviceProvenance::ServiceReadmitted) => {
                    assert!(m.head.kind(d).member().is_some() && m.head.approver(d).is_none())
                }
                None => assert!(m.head.kind(d).owner().is_none()),
                other => panic!("unexpected provenance {other:?}"),
            }
        }
        let book = store.load_key_book().unwrap();
        assert_eq!(book, m.book());
        let jobs = db.jobs(0).unwrap();
        assert!(jobs.len() < 1000);
        assert!(jobs.iter().all(|j| {
            j.position.kind != JobKind::Share
                || SCOPES.iter().any(|r| j.position.audience == Some(r.a()))
        }));
        let mut cursor = snapshot(store, None).unwrap();
        let snapshot = cursor.next_page(1000).unwrap().unwrap();
        assert!(cursor.next_page(1000).unwrap().is_none());
        drop(cursor);
        assert_eq!(snapshot.entry_count, 0);
        let mut seen = Self {
            trust: trust.clone(),
            pure: BTreeMap::new(),
            stored: BTreeMap::new(),
            roles: BTreeMap::new(),
            signers: BTreeMap::new(),
            reaches: BTreeMap::new(),
            covers: BTreeMap::new(),
            book,
            shares: BTreeMap::new(),
            missing: BTreeMap::new(),
            pages: BTreeMap::new(),
            stage_rows: BTreeMap::new(),
            jobs,
            generation: db.generation().unwrap(),
            snapshot,
        };
        for r in SCOPES {
            let a = r.a();
            let expected = m.readers(r);
            let owed = m.owed(r);
            let began = m.established(r) && !m.dormant.contains(&r);
            assert_eq!(pure.body(a), began.then(|| r.body()).as_ref());
            for d in DEVICES {
                let rights = pure.rights(id(d), a);
                assert_eq!(
                    (rights.reads, rights.writes),
                    (m.reads(r, d), m.writes(r, d)),
                    "{r:?} {d}"
                );
            }
            let first: BTreeSet<_> = DEVICES
                .into_iter()
                .filter(|&d| began && r.dm() && m.first(r, d))
                .map(id)
                .collect();
            assert_eq!(pure.first_devices(a), first);
            let edges: BTreeSet<_> = m.effective(r).map(|(_, w)| (id(w.by), id(w.to))).collect();
            let answer = pure
                .readers(a, &m.witnessed(), |e, d| {
                    Ok::<_, ()>(edges.contains(&(e, d)))
                })
                .unwrap();
            assert_eq!(answer, expected, "R {r:?}");
            seen.pure.insert(r, answer);
            let saved = db.readers(a).unwrap();
            assert_eq!(saved, expected, "S {r:?}");
            seen.stored.insert(r, saved);
            for &(room, k) in m.keys.keys() {
                assert_eq!(
                    db.installed(a, id(k.0), k.k()).unwrap(),
                    m.keys.contains_key(&(r, k))
                );
                if r == room {
                    for d in DEVICES {
                        assert_eq!(
                            pure.wrap_roles(a, id(W), id(k.0), id(d)),
                            m.role(r, W, k, d)
                        );
                    }
                }
            }
            let absent = Key(W, 99);
            assert!(!m.keys.contains_key(&(r, absent)));
            assert!(!db.installed(a, id(W), absent.k()).unwrap());
            let job = db.job(JobKind::Share, Some(a), None).unwrap();
            let matching: Vec<_> = seen
                .jobs
                .iter()
                .filter(|j| j.position.kind == JobKind::Share && j.position.audience == Some(a))
                .collect();
            assert_eq!(matching, job.iter().collect::<Vec<_>>());
            if let Some(j) = job {
                let p = j.position;
                let start = starts.get(&r).copied().unwrap_or_default();
                assert_eq!(p.cursor.is_empty(), start == Boundary::Start);
                assert_eq!(p.partial_share().unwrap(), start.partial());
                assert!(p.signer.is_none());
                assert!((1..=seen.generation).contains(&p.generation));
                let expected = Prefix::new(m, r, start, &owed);
                store.start_live_measurement().unwrap();
                let page = db.share(&p).unwrap();
                seen.stage_rows.insert(r, check_work(store));
                assert!(page.examined <= 1000 && page.missing.len() <= 256);
                assert_eq!(page.examined, expected.examined, "{r:?} {start:?}");
                assert_eq!(page.partial, expected.end.and_then(Boundary::partial));
                assert_eq!(page.missing, expected.missing, "{r:?}");
                if !starts.contains_key(&r) {
                    // The original small histories must still fit a single
                    // page, even visiting every device and saved record.
                    let keys = m.keys.keys().filter(|(b, _)| *b == r).count();
                    assert!(
                        DEVICES.len() * (keys + 1) + m.saved.len() < 1000
                            && DEVICES.len() * keys < 256
                    );
                    assert_eq!(page.partial, None);
                    assert_eq!(expected.end, None);
                    assert_eq!(
                        page.missing,
                        owed.keys().copied().collect::<Vec<_>>(),
                        "{r:?}"
                    );
                }
                seen.pages.insert(r, expected);
                seen.missing.insert(r, page.missing);
                seen.shares.insert(r, p);
            } else {
                assert!(owed.is_empty(), "unserved {r:?} {owed:?}");
            }
            assert_eq!(db.high_water(a).unwrap(), m.high[&r]);
            assert_eq!(db.unconfirmed(a).unwrap(), 0);
            for by in DEVICES {
                assert_eq!(
                    db.job(JobKind::Recount, Some(a), Some(id(by)))
                        .unwrap()
                        .is_some(),
                    m.recounts.contains(&(r, by)),
                    "recount of {by} in {r:?}"
                );
            }
            let waiting = db.waiting(a, None).unwrap();
            assert_eq!(
                waiting
                    .iter()
                    .map(|w| (w.signer, w.peer))
                    .collect::<BTreeSet<_>>(),
                m.refused
                    .iter()
                    .filter(|&&(room, ..)| room == r)
                    .map(|&(_, by, peer)| (id(by), id(peer)))
                    .collect()
            );
            let mut included = Vec::new();
            for (&(room, i), s) in &m.saved {
                if room != r {
                    continue;
                }
                let row = db.record(a, i).unwrap().unwrap();
                assert_eq!(row.signer, id(s.by));
                assert_eq!(row.raw, s.env.as_bytes());
                assert_eq!(
                    (row.sequence, row.origin, row.damage),
                    (s.seq, s.origin, s.damage)
                );
                assert_eq!(row.status, Status::Control);
                assert!(!row.delivered && row.event.is_none() && row.author_seq.is_none());
                let size = 8 + s.env.domain.len() + 32 + 64 + 8 + s.env.payload.len();
                assert_eq!(
                    row.charge,
                    if s.charged {
                        i64::try_from(size).unwrap()
                    } else {
                        0
                    }
                );
                if let Some(seq) = s.seq {
                    included.push((
                        seq,
                        i,
                        id(s.by),
                        s.origin,
                        if s.wrap.is_some() {
                            Set::Keys
                        } else {
                            Set::Membership
                        },
                    ));
                }
                let verified = db.verified(a, i).unwrap();
                assert_eq!(
                    verified.as_ref(),
                    (s.damage.is_none() && (s.wrap.is_some() || !m.dormant.contains(&r)))
                        .then_some(&s.env)
                );
                let Some(w) = s.wrap else { continue };
                assert_eq!(row.kind, Kind::Wrap);
                assert_eq!(
                    (row.recipient, row.sender, row.key_id),
                    (Some(id(w.to)), Some(id(w.key.0)), Some(w.key.k()))
                );
                assert_eq!(
                    db.installed(a, id(w.key.0), w.key.k()).unwrap(),
                    m.keys.contains_key(&(r, w.key))
                );
                let Some(env) = verified else { continue };
                let checked = pure.verify_control(a, &s.env, pure.body(a)).unwrap();
                assert_eq!((checked.id(), checked.signer()), (i, id(w.by)));
                let Control::Wrap(body) = checked.body() else {
                    unreachable!()
                };
                assert_eq!((body.network_id, body.audience_id), (network(), a));
                assert_eq!(
                    (body.recipient_device, body.sender_device, body.key_id),
                    w.key.need(w.to)
                );
                let role = m.role(r, w.by, w.key, w.to);
                assert_eq!(pure.wrap_roles(a, id(w.by), id(w.key.0), id(w.to)), role);
                let effective = pure.effective(&checked);
                assert_eq!(effective, role);
                seen.roles.insert(i, effective);
                seen.signers.insert(i, row.signer);
                let stored = trust.verify_control(a, &env, trust.body(a)).unwrap();
                assert_eq!(trust.effective(&stored), role);
                let tuple = (r, w.key.need(w.to));
                if role {
                    seen.reaches.entry(tuple).or_default().insert(i);
                }
                if m.covering(r).any(|(covering, _)| covering == i) {
                    seen.covers.entry(tuple).or_default().insert(i);
                }
            }
            included.sort_by_key(|item| item.0);
            let mut actual = db.inclusions(a, 0, 1000).unwrap();
            while actual.len() < included.len() {
                let after = actual.last().unwrap().sequence;
                let more = db.inclusions(a, after, 1000).unwrap();
                assert!(!more.is_empty());
                actual.extend(more);
            }
            assert_eq!(
                actual
                    .iter()
                    .map(|x| (x.sequence, x.key.id(), x.signer, x.origin, x.set))
                    .collect::<Vec<_>>(),
                included
            );
        }
        seen
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    Apply,
    Rollback,
    Stale,
    Rejected(&'static str),
}

pub struct History<'a> {
    store: Option<CoreStore>,
    dir: tempfile::TempDir,
    pure: Trust,
    pub m: Model,
    pub seen: Seen,
    trace: &'a mut Trace,
    now: i64,
    starts: BTreeMap<Room, Boundary>,
    /// The next Share here replaces a lost wrap. The room waits for it.
    lost: BTreeSet<Room>,
    /// What a peer offered in vain while a recount was pending.
    refused: Vec<(Room, Wrap, u8)>,
    pub commit_rows: u64,
}
fn open(dir: &tempfile::TempDir) -> CoreStore {
    let core = CoreConfig::persistent(dir.path().join("history.sqlite"), builtin_features());
    CoreStore::open(
        core,
        Config {
            network: network(),
            service: seed_dev(SERVICE),
            local: id(W),
            limits: Limits::default(),
        },
    )
    .unwrap()
}
impl<'a> History<'a> {
    pub fn new(trace: &'a mut Trace) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let pure = Trust::new(network(), seed_dev(SERVICE), id(W));
        let m = Model::empty();
        let starts = BTreeMap::new();
        let seen = Seen::check(&store, &pure, &m, &starts);
        Self {
            dir,
            store: Some(store),
            pure,
            m,
            seen,
            trace,
            now: 0,
            starts,
            lost: BTreeSet::new(),
            refused: vec![],
            commit_rows: 0,
        }
    }
    pub fn paged(trace: &'a mut Trace, r: Room) -> Self {
        let mut history = Self::new(trace);
        history.starts.insert(r, Boundary::Start);
        history
    }
    pub fn step(&mut self, input: Input) {
        self.turn(input, Finish::Apply, None);
    }
    /// A signed roster can contain a device the model expects to be skipped.
    pub fn signed_roster(&mut self, signed: SignedEnvelope, expected: Head) {
        self.now += 1;
        self.submit_event(
            Roster(expected),
            Some(Event::Roster(signed)),
            Finish::Apply,
            None,
        );
    }
    pub fn fail(&mut self, input: Input) {
        self.turn(input, Finish::Rollback, None);
    }
    pub fn stale_head(&mut self, old: Head, winning: Head) {
        let input = Roster(old);
        let plan = self.plan(&input, input.event(), &self.m, &[]);
        self.step(Roster(winning));
        self.turn(input, Finish::Stale, Some(plan));
    }
    fn outputs(&self, r: Room) -> Vec<Wrap> {
        let owed = self.m.owed(r);
        let start = self.starts.get(&r).copied().unwrap_or_default();
        let expected = Prefix::new(&self.m, r, start, &owed);
        expected
            .missing
            .into_iter()
            .map(|n| owed[&n])
            .map(|(d, k)| Wrap::new(W, d, k, u8::try_from(self.now).unwrap()))
            .collect()
    }
    pub fn stale_share(&mut self, r: Room, intervening: Input) {
        let input = Share(r);
        let wraps = self.outputs(r);
        assert!(!wraps.is_empty());
        let plan = self.plan(&input, None, &self.m, &wraps);
        let before = &self.seen;
        let base = (
            before.trust.clone(),
            before.book.clone(),
            before.shares[&r].clone(),
            before.missing[&r].clone(),
        );
        self.step(intervening);
        let after = &self.seen;
        let changed = (
            base.0 != after.trust,
            base.1 != after.book,
            base.2 != after.shares[&r],
            base.3 != after.missing[&r],
        );
        let event = match changed {
            (true, false, false, false) => "staleTrust",
            (false, true, false, false) => "staleBook",
            (false, false, true, _) if base.2.generation == after.shares[&r].generation => {
                assert_ne!(base.2.cursor, after.shares[&r].cursor);
                "movedCursor"
            }
            (false, false, true, _) => {
                assert!(after.shares[&r].generation > base.2.generation);
                assert!(after.shares[&r].cursor.is_empty());
                "replacedJob"
            }
            (false, false, false, true) => {
                let mid = base.3.len() / 2;
                assert!(mid > 0 && mid + 1 < base.3.len());
                let mut remaining = base.3;
                let covered = remaining.remove(mid);
                assert!(after.covers.contains_key(&(r, covered)));
                assert_eq!(after.missing[&r], remaining);
                "coverageChanged"
            }
            _ => panic!("expected an isolated change, got {changed:?}"),
        };
        // The pre-attempt snapshot is the one *after* the intervention.
        self.turn(input, Finish::Stale, Some(plan));
        self.trace.same("share.commit", "staged", event);
        if event == "replacedJob" {
            self.trace.same("share.job", "queued", "staleGeneration");
        }
    }
    pub fn wrong_outputs(&mut self) {
        // Keep the actual stage, clock and a nonempty correct prefix fixed
        // through every rejection and the successful control.
        self.now += 1;
        let r = Channel;
        let outputs = self.outputs(r);
        let mut plan = self.plan(&Share(r), None, &self.m, &outputs);
        let [prefix @ .., penultimate, last] = outputs.as_slice() else {
            unreachable!()
        };
        assert!(!prefix.is_empty());
        let other = if last.to == W { 2 } else { W };
        let changed = Wrap { salt: 201, ..*last };
        let x = penultimate.signed(r);
        let y = last.signed(r);
        let wrong_signer = Wrap { by: 2, ..changed };
        let wrong_reader = Wrap {
            to: other,
            ..changed
        };
        let wrong_sender = Wrap {
            key: Key(2, last.key.1),
            ..changed
        };
        let wrong_key = Wrap {
            key: Key(W, 88),
            ..changed
        };
        assert_eq!(last.key.0, W);
        assert_ne!(last.key, wrong_key.key);
        for (event, tail) in [
            ("wrongSigner", vec![x.clone(), wrong_signer.signed(r)]),
            ("wrongRecipient", vec![x.clone(), wrong_reader.signed(r)]),
            ("wrongSender", vec![x.clone(), wrong_sender.signed(r)]),
            ("wrongKey", vec![x.clone(), wrong_key.signed(r)]),
            ("wrongAudience", vec![x.clone(), changed.signed(Bridged)]),
            ("missingWrap", vec![x.clone()]),
            ("missingWrap", vec![y.clone()]),
            ("extraWrap", vec![x.clone(), y.clone(), changed.signed(r)]),
            ("wrongOrder", vec![y.clone(), x.clone()]),
        ] {
            let Some(Action::Share { wraps, .. }) = &mut plan.sync else {
                unreachable!()
            };
            wraps.truncate(prefix.len());
            wraps.extend(tail);
            let mut ids = BTreeSet::new();
            for (index, env) in wraps.iter().enumerate() {
                let room = if event == "wrongAudience" && index + 1 == wraps.len() {
                    Bridged
                } else {
                    r
                };
                let checked = self.pure.control(room.a(), env).unwrap();
                assert!(self.pure.effective(&checked));
                assert!(ids.insert(checked.id()));
            }
            self.submit(Share(r), Finish::Rejected(event), Some(&plan));
        }
        let Some(Action::Share { wraps, .. }) = &mut plan.sync else {
            unreachable!()
        };
        wraps.truncate(prefix.len());
        wraps.extend([x, y]);
        self.submit(Share(r), Finish::Apply, Some(&plan));
    }
    pub fn metadata(&mut self) {
        // Enumeration advances one audience at a time. A small inclusion
        // or recount always finishes, even with every saved id in one run.
        let mut budget = self.seen.jobs.len() * (SCOPES.len() * 2 + 1);
        while let Some(job) = self.seen.jobs.iter().find(|j| {
            matches!(
                j.position.kind,
                JobKind::Enumerate | JobKind::Inclusion | JobKind::Recount
            )
        }) {
            assert!(budget > 0);
            budget -= 1;
            self.step(Metadata(job.position.clone()));
        }
        let db = self.store.as_ref().unwrap().sync().unwrap();
        let mut charges = BTreeMap::new();
        for (&(r, _), s) in &self.m.saved {
            let total = charges
                .entry((r, s.by))
                .or_insert_with(lalia_core::sync::Charge::default);
            if s.charged {
                total.records += 1;
                total.bytes +=
                    u64::try_from(8 + s.env.domain.len() + 32 + 64 + 8 + s.env.payload.len())
                        .unwrap();
            }
            assert_eq!(
                s.seq.is_some(),
                s.damage.is_none() && self.m.head.listed(s.by)
            );
            assert_eq!(s.charged, s.wrap.is_some() && self.m.distrusted(r, s.by));
        }
        for ((r, by), total) in charges {
            assert_eq!(db.charge(r.a(), id(by)).unwrap(), total);
        }
    }
    /// After the recounts the peers offer what was refused meanwhile.
    pub fn offer_again(&mut self) {
        for (r, w, peer) in std::mem::take(&mut self.refused) {
            assert!(!self.m.refuses(r, w));
            self.step(Receive(r, vec![w], peer));
            let saved = (r, entry_envelope_hash(&w.signed(r)));
            assert!(self.m.saved.contains_key(&saved));
        }
    }
    pub fn drain(&mut self) {
        for r in SCOPES {
            while self.seen.shares.contains_key(&r) {
                self.step(Share(r));
            }
        }
        assert!(self.seen.shares.is_empty());
        for r in SCOPES {
            assert!(self.m.owed(r).is_empty());
        }
    }
    pub fn bound(&mut self, r: Room, total: usize) {
        assert!(self.seen.shares[&r].cursor.is_empty());
        assert_eq!(self.seen.pages[&r].total, total);
        let needed = self.m.owed(r);
        assert!(
            needed
                .keys()
                .all(|&n| !self.seen.covers.contains_key(&(r, n)))
        );
        assert!(
            self.seen.missing[&r]
                .iter()
                .copied()
                .eq(needed.keys().copied().take(256))
        );
        self.drain();
        assert!(needed.keys().all(|&n| {
            self.seen.covers[&(r, n)]
                .iter()
                .any(|i| self.seen.signers[i] == id(W))
        }));
        let event = match total {
            0 => "zero",
            1 => "one",
            255 => "belowT",
            256 => "atT",
            257 => "overT",
            _ => unreachable!(),
        };
        self.trace
            .observed("S", "share.bound", "queued", event, "staged");
    }
    fn plan(&self, input: &Input, event: Option<Event>, next: &Model, outputs: &[Wrap]) -> TxPlan {
        let db = self.store.as_ref().unwrap().sync().unwrap();
        let action = match *input {
            Roster(_) | Join(..) | Depart(_) => {
                let origin = if let Depart(by) = *input {
                    Some(Group.session(by))
                } else {
                    None
                };
                Action::Trust {
                    staged: db.stage(event.unwrap()).unwrap(),
                    origin,
                }
            }
            Click(r, d) => Action::Confirm {
                audience: r.a(),
                reader: id(d),
            },
            Install(_) => {
                return TxPlan {
                    key_book: Some(next.book()),
                    key_base: Some(db.key_base()),
                    ..Default::default()
                };
            }
            Receive(r, ref batch, peer) => Action::Record {
                audience: r.a(),
                records: batch
                    .iter()
                    .map(|w| Incoming {
                        envelope: w.signed(r),
                        plaintext: None,
                    })
                    .collect(),
                origin: Some(r.session(peer)),
            },
            LoseBody(r) => Action::Damage(Damaged {
                audience: r.a(),
                target: Target::Body,
                raw_hash: *blake3::hash(&r.body().to_bytes().unwrap()).as_bytes(),
            }),
            Damage(r, w) => {
                let env = w.signed(r);
                Action::Damage(Damaged {
                    audience: r.a(),
                    target: Target::Record(entry_envelope_hash(&env)),
                    raw_hash: *blake3::hash(env.as_bytes()).as_bytes(),
                })
            }
            Share(r) => {
                let page = db.share(&self.seen.shares[&r]).unwrap();
                assert_eq!(
                    page.missing,
                    outputs.iter().map(|w| w.key.need(w.to)).collect::<Vec<_>>()
                );
                let expected = &self.seen.pages[&r];
                assert_eq!(page.examined, expected.examined);
                assert_eq!(page.partial, expected.end.and_then(Boundary::partial));
                Action::Share {
                    page,
                    wraps: outputs.iter().map(|w| w.signed(r)).collect(),
                }
            }
            Metadata(ref p) => Action::Page {
                position: p.clone(),
                opened: vec![],
                seal: None,
            },
            Reopen => unreachable!(),
        };
        TxPlan {
            sync: Some(action),
            ..Default::default()
        }
    }
    fn turn(&mut self, input: Input, finish: Finish, held: Option<TxPlan>) {
        self.now += 1;
        self.submit(input, finish, held.as_ref());
    }
    fn submit(&mut self, input: Input, finish: Finish, held: Option<&TxPlan>) {
        let event = input.event();
        self.submit_event(input, event, finish, held);
    }
    fn submit_event(
        &mut self,
        input: Input,
        event: Option<Event>,
        finish: Finish,
        held: Option<&TxPlan>,
    ) {
        let outputs: Vec<_> = if let Share(r) = input {
            self.outputs(r)
        } else {
            vec![]
        };
        let mut next = self.m.clone();
        next.apply(&input, event.as_ref(), &outputs, self.now);
        let mut pure = self.pure.clone();
        if let LoseBody(r) = input {
            pure.lose_body(r.a());
        }
        if let Join(r, _) = input
            && self.m.dormant.contains(&r)
        {
            let controls = self
                .m
                .saved
                .iter()
                .filter(|((room, _), s)| *room == r && s.wrap.is_none())
                .map(|(_, s)| s.env.clone());
            pure.restore_dm(r.a(), r.body(), controls, []).unwrap();
        }
        let change = event
            .clone()
            .map(|e| trust::step_mut(&mut pure, e).unwrap());
        if let Reopen = input {
            drop(self.store.take());
            self.store = Some(open(&self.dir));
        } else {
            let current;
            let plan = if let Some(plan) = held {
                plan
            } else {
                current = self.plan(&input, event, &next, &outputs);
                &current
            };
            let store = self.store.as_mut().unwrap();
            // A rejected attempt cannot leave a record outside comparison
            // or a key outside the persisted book.
            let absent: Vec<_> = next
                .saved
                .keys()
                .filter(|&k| !self.m.saved.contains_key(k))
                .copied()
                .collect();
            let fresh: Vec<_> = next
                .keys
                .keys()
                .filter(|&k| !self.m.keys.contains_key(k))
                .copied()
                .collect();
            let counter = Arc::new(AtomicUsize::new(0));
            store.set_fault(StoreFault::CommitHook {
                fail_at: None,
                counter: counter.clone(),
            });
            if finish == Finish::Rollback {
                store.set_fault(StoreFault::FailNextCommit("share history".into()));
            }
            let tokens = SCOPES.map(|r| store.chat_token(r.a()));
            let wakes = store.watch_state();
            if matches!(input, Share(_)) && finish != Finish::Stale {
                store.start_live_measurement().unwrap();
            }
            let result = store.commit_tx_plan(plan);
            if matches!(input, Share(_)) && finish != Finish::Stale {
                self.commit_rows = check_work(store);
            }
            let count = counter.load(Ordering::SeqCst);
            if finish != Finish::Apply {
                let db = store.sync().unwrap();
                for (r, i) in absent {
                    assert!(db.record(r.a(), i).unwrap().is_none());
                }
                for (r, k) in fresh {
                    assert!(!db.installed(r.a(), id(k.0), k.k()).unwrap());
                }
                if let Some(Action::Share { wraps, .. }) = &plan.sync
                    && let Share(r) = input
                {
                    for env in wraps {
                        assert!(
                            db.record(r.a(), entry_envelope_hash(env))
                                .unwrap()
                                .is_none()
                        );
                        if let Finish::Rejected(_) = finish {
                            assert!(
                                db.record(Bridged.a(), entry_envelope_hash(env))
                                    .unwrap()
                                    .is_none()
                            );
                        }
                    }
                }
            }
            if finish != Finish::Apply || matches!(input, Click(..) | Share(_)) {
                assert_eq!(tokens, SCOPES.map(|r| store.chat_token(r.a())));
                // The channel list shows who waits for a confirmation.
                let saved = matches!(input, Click(r, d)
                    if self.m.confirmation(r, d) == Confirmation::Saved);
                assert_eq!(
                    wakes.has_changed().unwrap(),
                    finish == Finish::Apply && saved,
                    "{finish:?} {input:?}"
                );
            }
            match finish {
                Finish::Rejected(event) => {
                    let error = result.unwrap_err();
                    let expected = match event {
                        "missingWrap" | "extraWrap" => matches!(error, CommitError::Stale),
                        "wrongAudience" => matches!(error, CommitError::Record(_)),
                        "wrongSigner" => {
                            matches!(&error, CommitError::Storage(e) if e.to_string().contains("unauthorized staged wrap"))
                        }
                        _ => {
                            matches!(&error, CommitError::Storage(e) if e.to_string().contains("wrong share wrap"))
                        }
                    };
                    assert!(expected, "{event}: {error:?}");
                    assert_eq!(count, 0);
                }
                Finish::Rollback => {
                    let err = result.unwrap_err();
                    assert!(
                        matches!(&err,CommitError::Storage(e) if e.to_string().contains("share history")),
                        "{err:?}"
                    );
                    assert_eq!(count, 0);
                }
                Finish::Stale => {
                    assert!(matches!(result, Err(CommitError::Stale)));
                    assert_eq!(count, 0);
                }
                Finish::Apply => check_result(
                    &input,
                    &self.m,
                    &next,
                    result.unwrap(),
                    change,
                    count,
                    &self.seen,
                    // The last page of such a job opens the room again.
                    self.lost
                        .iter()
                        .filter(|&&r| matches!(input, Share(room) if room == r))
                        .filter(|r| self.seen.pages[r].end.is_none())
                        .map(|r| r.a())
                        .filter(|&a| {
                            self.store
                                .as_ref()
                                .unwrap()
                                .sync()
                                .unwrap()
                                .ready(a)
                                .unwrap()
                        })
                        .collect(),
                ),
            }
        }
        if finish != Finish::Apply {
            next = self.m.clone();
            pure = self.pure.clone();
        }
        if finish == Finish::Apply {
            if let Receive(r, ref batch, peer) = input {
                let refused = batch.iter().filter(|&&w| self.m.refuses(r, w));
                self.refused.extend(refused.map(|&w| (r, w, peer)));
            }
            if let Damage(r, _) = input
                && cause(&input, r, &self.m, &next)
            {
                self.lost.insert(r);
            }
            if matches!(input, Roster(_) | Join(..) | Depart(_) | LoseBody(_)) {
                let ended = SCOPES.into_iter().filter(|&r| uncovers(r, &self.m, &next));
                self.lost.extend(ended);
            }
            if let Share(r) = input
                && self.seen.pages[&r].end.is_none()
            {
                self.lost.remove(&r);
            }
            for (&r, start) in &mut self.starts {
                if matches!(input, Share(room) if room == r) {
                    // `end` was computed before staging, solely from the
                    // previous independent position and input history.
                    *start = self.seen.pages[&r].end.unwrap_or_default();
                } else if cause(&input, r, &self.m, &next) {
                    *start = Boundary::Start;
                } else if let Receive(room, ref batch, _) = input
                    && r == room
                    && let Boundary::Inside(need, _) = *start
                    && batch
                        .iter()
                        .any(|w| w.key.need(w.to) == need && next.covers(r, *w))
                {
                    *start = Boundary::Passed(need);
                }
            }
        }
        let seen = Seen::check(self.store.as_ref().unwrap(), &pure, &next, &self.starts);
        // The key book may only grow. A key that stops sending still reads.
        for old in &self.seen.book.keys {
            let same = |new: &PersistedSenderKey| {
                (
                    new.audience_id,
                    new.sender_device,
                    new.key_id,
                    &new.key_bytes,
                ) == (
                    old.audience_id,
                    old.sender_device,
                    old.key_id,
                    &old.key_bytes,
                )
            };
            let kept = seen.book.keys.iter().any(same);
            assert!(kept, "{finish:?} {input:?} took a key away");
        }
        if finish != Finish::Apply
            || matches!(input, Reopen)
            || matches!(input,Click(r,d) if self.m.confirmation(r,d)!=Confirmation::Saved)
        {
            assert_eq!(self.seen, seen, "{finish:?} {input:?}");
        }
        for r in SCOPES {
            let db = self.store.as_ref().unwrap().sync().unwrap();
            let job = db.job(JobKind::Share, Some(r.a()), None).unwrap();
            let lost = self.lost.contains(&r);
            assert_eq!(job.is_some_and(|j| j.partial.records == 1), lost);
            assert!(!lost || !db.ready(r.a()).unwrap());
            let old = self.seen.shares.get(&r);
            let new = seen.shares.get(&r);
            if finish == Finish::Apply && matches!(input,Share(a) if a==r) {
                let page = &self.seen.pages[&r];
                if let Some(end) = page.end {
                    assert_ne!(page.start, end);
                    assert_eq!(old.unwrap().generation, new.unwrap().generation);
                    assert_ne!(old.unwrap().cursor, new.unwrap().cursor);
                } else {
                    assert!(old.is_some() && new.is_none());
                }
            } else if finish == Finish::Apply && cause(&input, r, &self.m, &next) {
                assert!(
                    new.is_some_and(|p| p.generation > self.seen.generation && p.cursor.is_empty()),
                    "no fresh Share {r:?} {input:?}"
                );
            } else if let Some(Boundary::Passed(need)) = self.starts.get(&r)
                && let Some((inside, _)) = old.and_then(|p| p.partial_share().unwrap())
            {
                assert_eq!(*need, inside);
                assert_eq!(old.unwrap().generation, new.unwrap().generation);
                assert_ne!(old.unwrap().cursor, new.unwrap().cursor);
            } else {
                assert_eq!(old, new, "unexpected Share change {r:?} {input:?}");
            }
        }
        if let Finish::Rejected(event) = finish {
            self.trace
                .observed("SD", "share.page", "staged", event, "staged");
        } else {
            observe::transition(
                self.trace, &input, finish, &self.m, &next, &self.seen, &seen,
            );
        }
        self.m = next;
        self.pure = pure;
        self.seen = seen;
    }
}

fn check_work(store: &CoreStore) -> u64 {
    let work = store.finish_live_measurement().unwrap();
    assert!(work.max_statement_rows <= 1_000, "{work:?}");
    assert!(
        (1..=64_000).contains(&work.max_statement_vm_steps),
        "{work:?}"
    );
    work.rows
}

/// Does a wrap by this signer reach its reader, and does it cover?
fn signs(m: &Model, r: Room, by: u8) -> (bool, bool) {
    let own = Wrap {
        by,
        to: W,
        key: Key(W, 11),
        salt: 0,
    };
    (m.role(r, by, own.key, W), m.covers(r, own))
}

/// A full peer refuses the saved wraps of a signer from now on, and took them
/// before. The room then waits for the wraps of this device.
fn uncovers(r: Room, m: &Model, n: &Model) -> bool {
    let mut wraps = m.saved.iter().filter(|((room, _), _)| *room == r);
    wraps.any(|(_, s)| {
        s.wrap
            .is_some_and(|w| signs(m, r, w.by).1 && !signs(n, r, w.by).1)
    })
}

fn cause(input: &Input, r: Room, m: &Model, n: &Model) -> bool {
    match *input {
        Roster(_) | Join(..) | Depart(_) | LoseBody(_) => {
            let rights_changed = DEVICES.into_iter().any(|d| {
                m.reads(r, d) != n.reads(r, d)
                    || m.writes(r, d) != n.writes(r, d)
                    || (n.reads(r, d) && m.head.kind(d) != n.head.kind(d))
            });
            let installed_changed = m.keys.keys().any(|&(a, k)| {
                a == r
                    && (m.head.listed(k.0) != n.head.listed(k.0)
                        || m.role(r, W, k, W) != n.role(r, W, k, W))
            });
            // Compare sender and wrapper qualifications independently: a
            // different coordinate may already make a saved tuple useless.
            let roles_changed = m.saved.iter().any(|(&(room, _), s)| {
                room == r
                    && s.wrap.is_some_and(|w| {
                        m.role(r, W, w.key, W) != n.role(r, W, w.key, W)
                            || signs(m, r, w.by) != signs(n, r, w.by)
                    })
            });
            rights_changed || installed_changed || roles_changed || m.readers(r) != n.readers(r)
        }
        Click(a, d) => r == a && n.clicks.contains(&(r, d)) && !m.clicks.contains(&(r, d)),
        Install(_) => n
            .keys
            .keys()
            .any(|&(a, k)| r == a && !m.keys.contains_key(&(r, k))),
        Receive(a, ..) => r == a && m.readers(r) != n.readers(r),
        Damage(a, w) => r == a && m.covering(r).any(|(_, x)| x == w),
        Share(_) | Metadata(_) | Reopen => false,
    }
}

fn check_result(
    input: &Input,
    m: &Model,
    n: &Model,
    result: CommitPlanResult,
    change: Option<Change>,
    count: usize,
    before: &Seen,
    opened: BTreeSet<AudienceId>,
) {
    assert!(result.assigned_nrs.is_empty());
    let effects = result.sync;
    let expected = match *input {
        Click(r, d) => Some(m.confirmation(r, d)),
        _ => None,
    };
    assert_eq!(effects.confirmation, expected);
    let outcomes: Vec<_> = if let Receive(r, ref batch, _) = *input {
        batch
            .iter()
            .map(|&w| match m.refuses(r, w) {
                true => Outcome::RefusedCap,
                false => Outcome::Stored,
            })
            .collect()
    } else if matches!(input, Join(..) | Depart(_)) {
        vec![Outcome::Stored]
    } else {
        vec![]
    };
    assert_eq!(effects.outcomes, outcomes);
    let included = SCOPES
        .into_iter()
        .filter(|r| m.high[r] < n.high[r])
        .map(Room::a)
        .collect::<BTreeSet<_>>();
    assert_eq!(effects.included, included);
    assert!(effects.leave_receipt.is_none());
    assert_eq!(effects.restart, m.asks_again(input, n), "{input:?}");
    let damage = if let LoseBody(r) = *input {
        BTreeSet::from([r.a()])
    } else if let Damage(r, w) = *input
        && m.wraps(r).any(|(_, x)| x == w)
    {
        BTreeSet::from([r.a()])
    } else {
        BTreeSet::new()
    };
    assert_eq!(effects.damaged, damage);
    let ignored = matches!(input, Roster(_)) && m.hash == n.hash;
    if ignored {
        assert_eq!(count, 0);
        assert_eq!(effects.authority, None);
    } else {
        assert_eq!(effects.authority, change);
    }
    if let Some(Change::Roster {
        effects,
        dropped,
        added,
    }) = &effects.authority
    {
        assert_eq!(
            *dropped,
            DEVICES
                .into_iter()
                .filter(|&d| m.head.listed(d) && !n.head.listed(d))
                .map(id)
                .collect()
        );
        assert_eq!(
            *added,
            DEVICES
                .into_iter()
                .filter(|&d| !m.head.listed(d) && n.head.listed(d))
                .map(id)
                .collect()
        );
        for d in DEVICES {
            // Every approval that is claimed and does not hold is said.
            let warn = matches!(n.head.claim(d), Approved(..) | ApprovedLater | Reader(_))
                && n.head.approver(d).is_none()
                && !n.head.over(d);
            assert_eq!(
                effects.contains(&RosterEffect::Warning(
                    RosterError::InvalidPrincipalApproval(id(d))
                )),
                warn
            );
        }
    }
    // The book is saved again whether or not a key was sending.
    let missed = m.hash.is_some() && n.head.version > m.head.version + 1;
    let retirement = missed
        || SCOPES
            .into_iter()
            .any(|r| DEVICES.into_iter().any(|d| m.reads(r, d) && !n.reads(r, d)));
    assert_eq!(
        effects.key_book_changed,
        m.book() != n.book() || retirement || matches!(input, Install(_))
    );
    if let Some(c) = expected {
        assert_eq!(count, usize::from(c == Confirmation::Saved));
        assert_eq!(effects.work, c == Confirmation::Saved);
        assert!(result.visible_changed_chats.is_empty() && effects.ready.is_empty());
    }
    if let Share(r) = *input {
        assert_eq!(count, 1);
        let page = &before.pages[&r];
        assert_eq!(effects.work, page.end.is_some() || !page.missing.is_empty());
        assert!(result.visible_changed_chats.is_empty());
        assert_eq!(effects.ready, opened);
    }
    if SCOPES.into_iter().any(|r| cause(input, r, m, n)) {
        assert!(effects.work);
    }
}
