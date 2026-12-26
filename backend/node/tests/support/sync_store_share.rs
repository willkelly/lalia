//! §11 on the existing two channels and group DM. Leave Share out of the
//! ordinary job draws and their ledgers. Hold it across all the races, then
//! commit the independently expected answers without drawing further inputs.
use super::*;
use lalia_core::sync::{Job, JobKind, Kind, Need};
use lalia_proto::chat::derive_personal_replica_id;
use lalia_proto::trust::Readers;
use model::{DEVICES, device as id};

/// The Personal chat of a member. Nobody has a key for one in these fixtures.
pub(crate) fn home(member: u8) -> AudienceId {
    derive_personal_replica_id(network(), seed_member(member))
}

/// The Personal chats that this device reads.
pub(in crate::history) fn own_home(m: &Model) -> impl Iterator<Item = AudienceId> {
    [1, 2, 4]
        .map(home)
        .into_iter()
        .filter(|&a| m.writes(a, seed_dev(1)))
}

/// Every chat of the store.
pub(crate) fn scopes() -> impl Iterator<Item = AudienceId> {
    audiences().into_iter().chain([1, 2, 4].map(home))
}

pub(super) type Shares = BTreeMap<AudienceId, Position>;

#[path = "sync_fixed_share.rs"]
mod fixed;
pub(crate) use fixed::FixedShares;

impl History {
    pub(super) fn finish_sharing(&mut self, mut store: CoreStore) {
        finish(&mut store, &mut self.model, &mut self.attempted);
        let after = observe(&store, &self.model, &self.attempted, &self.all);
        assert!(after.shares.is_empty());
        if self.seen.jobs.is_empty() {
            assert!(after.jobs.is_empty());
        }
    }
}

impl Model {
    pub(super) fn sharing_policy(&mut self, before: &Self) {
        let mut spent: BTreeSet<_> = before
            .book
            .revoked_approvals
            .iter()
            .flatten()
            .copied()
            .collect();
        let mut confirmed: BTreeSet<_> = before
            .book
            .confirmed_private_devices
            .iter()
            .flatten()
            .copied()
            .collect();
        for d in DEVICES.map(id) {
            // What was confirmed ends when a removed device comes back.
            if self.active(d) && !before.active(d) && spent.contains(&d) {
                confirmed.retain(|&(_, target)| target != d);
            }
            if !self.active(d) && (before.listed(d) || self.listed(d)) {
                spent.insert(d);
            }
        }
        if self.body && !before.introduced {
            self.introduced = true;
            // No approvals in this fixture. A first device counts also when
            // it is removed by now, but not when it is back since.
            for d in DEVICES.map(id) {
                if self.first(d) && (!spent.contains(&d) || !self.active(d)) {
                    confirmed.insert((dm(), d));
                }
            }
        }
        self.book.revoked_approvals = Some(spent.into_iter().collect());
        self.book.refused_approvals = Some(Vec::new());
        self.book.confirmed_private_devices = Some(confirmed.into_iter().collect());
        // Of a version that was missed nothing is known.
        let missed = self.head > before.head + 1;
        for a in scopes() {
            let mut signers = before.wraps(a).map(|(c, _)| c.env.signer);
            if signers.any(|e| before.signs(a, e).1 && !self.signs(a, e).1) {
                self.uncovered.insert(a);
            }
        }
        for a in audiences() {
            if missed
                || DEVICES
                    .map(id)
                    .into_iter()
                    .any(|d| before.writes(a, d) && !self.writes(a, d))
            {
                for k in &mut self.book.keys {
                    if k.audience_id == a && k.sender_device == id(1) {
                        k.is_outbound = false;
                    }
                }
            }
        }
    }

    pub(super) fn role(
        &self,
        a: AudienceId,
        signer: DeviceId,
        sender: DeviceId,
        reader: DeviceId,
    ) -> bool {
        if a.is_group_dm_id() {
            // A departure changes read access, not historical membership.
            self.established() && [signer, sender, reader].into_iter().all(|d| self.member(d))
        } else {
            self.writes(a, signer) || self.listed(signer) && !self.active(signer)
        }
    }

    // Does a wrap by this signer reach its reader, and does it cover?
    fn signs(&self, a: AudienceId, e: DeviceId) -> (bool, bool) {
        let reaches = self.role(a, e, id(1), id(1));
        (reaches, reaches && !self.distrusted(a, e))
    }

    fn wraps(&self, a: AudienceId) -> impl Iterator<Item = (&Control, Need)> {
        self.controls.values().filter_map(move |c| match &c.fact {
            ControlFact::Wrap(k, d) if c.a == a => Some((c, (*d, k.sender_device, k.key_id))),
            _ => None,
        })
    }

    fn effective(&self, a: AudienceId) -> impl Iterator<Item = (&Control, Need)> {
        self.wraps(a)
            .filter(move |(c, (d, s, _))| !c.damaged && self.role(a, c.env.signer, *s, *d))
    }

    // A wrap that is charged now can be refused, so it covers nothing.
    pub(super) fn covering(&self, a: AudienceId) -> impl Iterator<Item = (&Control, Need)> {
        self.effective(a)
            .filter(move |(c, _)| !self.distrusted(a, c.env.signer))
    }

    fn readers(&self, a: AudienceId) -> Readers {
        let reading: BTreeSet<_> = DEVICES
            .into_iter()
            .filter(|&d| self.writes(a, id(d)))
            .collect();
        let roots = reading
            .iter()
            .copied()
            .filter(|&d| {
                a.is_channel_id()
                    || d == 1
                    || self
                        .book
                        .confirmed_private_devices
                        .iter()
                        .flatten()
                        .any(|&v| v == (a, id(d)))
            })
            .collect();
        let mut edges = Vec::new();
        if a.is_group_dm_id() {
            for (c, (to, _, _)) in self.effective(a) {
                if let Some(&e) = reading.iter().find(|&&d| id(d) == c.env.signer)
                    && let Some(&d) = reading.iter().find(|&&d| id(d) == to)
                    && !self
                        .book
                        .revoked_approvals
                        .iter()
                        .flatten()
                        .any(|&v| v == to)
                {
                    edges.push((e, d));
                }
            }
        }
        oracle::least(reading, roots, &edges, self.writes(a, id(1)), id)
    }

    fn owed(&self, a: AudienceId) -> BTreeMap<Need, (u8, &PersistedSenderKey)> {
        let eligible = self.readers(a).eligible;
        oracle::owed(
            self.writes(a, id(1)),
            DEVICES.into_iter().filter(|&d| eligible.contains(&id(d))),
            self.book.keys.iter().filter(|k| k.audience_id == a),
            |k| self.listed(k.sender_device),
            |k, d| self.role(a, id(1), k.sender_device, id(d)),
            |k, d| (id(d), k.sender_device, k.key_id),
            self.covering(a).map(|(_, need)| need),
        )
    }

    fn cause(&self, next: &Self, a: AudienceId) -> bool {
        // The old fixture can also explicitly withdraw an installed key.
        // Changing only outbound use does not change the installed set.
        let installed = |m: &Self| {
            m.book
                .keys
                .iter()
                .filter(|k| k.audience_id == a)
                .map(|k| (k.sender_device, k.key_id))
                .collect::<BTreeSet<_>>()
        };
        let keys = installed(self);
        // Who is reached matters only to a device that writes here: it signs
        // the wraps. Getting that right back is a cause of its own, below.
        let reached = next.writes(a, id(1)) && self.readers(a) != next.readers(a);
        if keys != installed(next) || reached {
            return true;
        }
        // Nobody can tell whom a wrap without its record had reached.
        let lost = |(c, _): (&Control, Need)| !next.controls.contains_key(&record_id(&c.env));
        if self.wraps(a).any(lost)
            || self
                .covering(a)
                .any(|(c, _)| next.controls[&record_id(&c.env)].damaged)
        {
            return true;
        }
        if a.is_group_dm_id() && !self.body && !next.body {
            return false;
        }
        let local = id(1);
        let sender = |s| self.role(a, local, s, local) != next.role(a, local, s, local);
        let wrapper = |e| self.signs(a, e) != next.signs(a, e);
        DEVICES.map(id).into_iter().any(|d| {
            self.writes(a, d) != next.writes(a, d)
                || next.writes(a, d) && self.owner(d) != next.owner(d)
        }) || keys
            .iter()
            .any(|&(s, _)| self.listed(s) != next.listed(s) || sender(s))
            || self
                .wraps(a)
                .any(|(c, (_, s, _))| sender(s) || wrapper(c.env.signer))
    }

    pub(super) fn rotate(&mut self, req: &Request) -> Option<(PersistedSenderKey, Vec<Control>)> {
        let a = req.a;
        if self
            .book
            .keys
            .iter()
            .any(|k| k.audience_id == a && k.is_outbound)
        {
            return None;
        }
        // A command following reader loss needs a fresh key. Use the
        // fixture action and audience so this costs no extra random draws.
        let mut seed = blake3::Hasher::new_derive_key("lalia/test/store-command-key");
        seed.update(a.as_bytes());
        seed.update(req.action.as_bytes());
        let bytes = *seed.finalize().as_bytes();
        let key = PersistedSenderKey {
            audience_id: a,
            sender_device: id(1),
            key_id: SymmetricKey::from_bytes(bytes).key_id(),
            key_bytes: bytes.into(),
            is_outbound: true,
        };
        self.book.keys.push(key.clone());
        let wraps = self
            .owed(a)
            .into_values()
            .filter(|&(_, k)| k == &key)
            .map(|(d, k)| output(d, k, req.stamp))
            .collect::<Vec<_>>();
        assert_eq!(wraps.len(), self.readers(a).eligible.len());
        Some((key, wraps))
    }
}

fn output(d: u8, k: &PersistedSenderKey, received: i64) -> Control {
    let a = k.audience_id;
    let mut salt = blake3::Hasher::new_derive_key("lalia/test/store-share");
    salt.update(a.as_bytes());
    salt.update(id(d).as_bytes());
    salt.update(k.sender_device.as_bytes());
    salt.update(k.key_id.as_bytes());
    salt.update(&received.to_be_bytes());
    let env = seal_key_wrap(
        &seed_sk(1),
        network(),
        a,
        k.sender_device,
        k.key_id,
        &SymmetricKey::from_bytes(*k.key_bytes),
        id(d),
        seed_enc_pub(d),
        *salt.finalize().as_bytes(),
    )
    .unwrap();
    Control {
        a,
        env,
        received,
        fact: ControlFact::Wrap(k.clone(), id(d)),
        inclusion: None,
        damaged: false,
        charge: 0,
    }
}

fn positions(store: &CoreStore, jobs: &[Job]) -> Shares {
    let db = store.sync().unwrap();
    assert!(jobs.len() < K);
    let mut shares = Shares::new();
    for j in jobs.iter().filter(|j| j.position.kind == JobKind::Share) {
        let p = &j.position;
        let a = p.audience.unwrap();
        assert!(p.signer.is_none() && p.cursor.is_empty());
        assert!((1..=db.generation().unwrap()).contains(&p.generation));
        // One mark for a lost wrap, and then the chat opens no session.
        let lost = j.partial.records == 1;
        assert!(j.partial == Charge::default() || lost && j.partial.bytes == 0);
        assert!(!lost || !db.ready(a).unwrap());
        assert!(j.proof.is_none() && j.next.is_none());
        assert!(shares.insert(a, p.clone()).is_none());
        assert_eq!(
            db.job(JobKind::Share, Some(a), None).unwrap().as_ref(),
            Some(j)
        );
    }
    shares
}

fn check_page(store: &CoreStore, position: &Position, owed: Vec<Need>) {
    let page = store.sync().unwrap().share(position).unwrap();
    assert_eq!(page.partial, None);
    assert!(page.examined <= K);
    assert_eq!(page.missing, owed, "{position:?}");
}

pub(super) fn check(store: &CoreStore, m: &Model, jobs: &[Job]) -> Shares {
    let db = store.sync().unwrap();
    let shares = positions(store, jobs);
    assert!(shares.keys().all(|&a| scopes().any(|s| s == a)));
    for a in scopes() {
        let owed = m.owed(a);
        assert_eq!(db.readers(a).unwrap(), m.readers(a));
        let job = db.job(JobKind::Share, Some(a), None).unwrap();
        assert_eq!(job.as_ref().map(|j| &j.position), shares.get(&a));
        if let Some(job) = job {
            // All reader/key pairs and even one probe per saved wrap fit.
            let keys = m.book.keys.iter().filter(|k| k.audience_id == a).count();
            assert!(4 * keys < 256 && 4 * (keys + 1) + m.wraps(a).count() < K - 1);
            check_page(store, &job.position, owed.into_keys().collect());
        } else {
            assert!(
                owed.is_empty(),
                "owed without Share: {a:?} {:?}",
                owed.keys()
            );
        }
    }
    shares
}

pub(super) fn transition(
    m: &Model,
    n: &Model,
    generation: i64,
    old: &Shares,
    new: &Shares,
) -> bool {
    let mut work = false;
    for a in scopes() {
        if m.cause(n, a) {
            assert!(
                new.get(&a)
                    .is_some_and(|p| p.generation > generation && p.cursor.is_empty()),
                "missing fresh Share({a:?}) after generation {generation}: {new:?}"
            );
            work = true;
        } else {
            assert_eq!(
                old.get(&a),
                new.get(&a),
                "unexpected Share change for {a:?}"
            );
        }
    }
    work
}

fn commit(
    store: &mut CoreStore,
    p: Position,
    owed: BTreeMap<Need, (u8, &PersistedSenderKey)>,
    high: i64,
    prior: impl Iterator<Item = (DeviceId, EntryHash)>,
) -> Vec<Control> {
    let a = p.audience.unwrap();
    let received_ms = 100_000 + high;
    let page = store.sync().unwrap().share(&p).unwrap();
    assert_eq!(page.missing, owed.keys().copied().collect::<Vec<_>>());
    let outputs: Vec<_> = owed
        .into_values()
        .map(|(d, k)| output(d, k, received_ms))
        .collect();
    let wraps = outputs.iter().map(|c| c.env.clone()).collect();
    let token = store.chat_token(a);
    let wakes = store.watch_state();
    let db = store.sync().unwrap();
    let count = db.unconfirmed(a).unwrap();
    let generation = db.generation().unwrap();
    let mut jobs = db.jobs(0).unwrap();
    let job = db.job(JobKind::Share, Some(a), None).unwrap().unwrap();
    let lost = job.partial.records == 1;
    let mut senders = BTreeMap::<DeviceId, BTreeSet<EntryHash>>::new();
    let result = store
        .commit_tx_plan(&action(Action::Share { page, wraps }))
        .unwrap();
    assert_eq!(result.sync.work, !outputs.is_empty());
    assert_eq!(
        result.sync.included,
        if outputs.is_empty() {
            BTreeSet::new()
        } else {
            BTreeSet::from([a])
        }
    );
    assert!(result.sync.outcomes.is_empty() && result.assigned_nrs.is_empty());
    assert!(result.visible_changed_chats.is_empty());
    assert!(result.sync.damaged.is_empty() && result.sync.restart.is_empty());
    assert!(result.sync.authority.is_none() && result.sync.leave_receipt.is_none());
    assert_eq!(result.sync.committed, Some(a));
    assert_eq!(store.chat_token(a), token);
    assert!(!wakes.has_changed().unwrap());
    let db = store.sync().unwrap();
    let opens = lost && db.ready(a).unwrap();
    assert_eq!(result.sync.ready.contains(&a), opens);
    assert_eq!(result.sync.ready.len(), usize::from(opens));
    assert_eq!(db.unconfirmed(a).unwrap(), count);
    assert!(db.job(JobKind::Share, Some(a), None).unwrap().is_none());
    let mut sequence = high;
    for c in &outputs {
        sequence += 1;
        let i = record_id(&c.env);
        let row = db.record(a, i).unwrap().unwrap();
        assert_eq!(row.raw, c.env.as_bytes());
        assert_eq!(db.verified(a, i).unwrap().unwrap().as_bytes(), row.raw);
        assert_eq!(
            (row.kind, row.signer, row.status),
            (Kind::Wrap, id(1), Status::Control)
        );
        assert_eq!((row.sequence, row.origin), (Some(sequence), None));
        let ControlFact::Wrap(k, d) = &c.fact else {
            unreachable!()
        };
        assert!(senders.entry(k.sender_device).or_default().insert(i));
        assert_eq!(
            (row.recipient, row.sender, row.key_id),
            (Some(*d), Some(k.sender_device), Some(k.key_id))
        );
        assert_eq!((row.charge, row.damage), (0, None));
    }
    assert_eq!(db.high_water(a).unwrap(), sequence);
    for (s, i) in prior {
        if let Some(ids) = senders.get_mut(&s) {
            assert!(ids.insert(i));
        }
    }
    jobs.retain(|j| {
        let q = &j.position;
        *q != p
            && !(q.kind == JobKind::Wraps
                && q.audience == Some(a)
                && q.signer.is_some_and(|s| senders.contains_key(&s)))
    });
    for (s, ids) in senders {
        settle_wraps(store, a, s, generation, ids);
    }
    assert_eq!(store.sync().unwrap().jobs(0).unwrap(), jobs);
    outputs
}

// Share stores ordinary wraps, one job per key sender. These fixtures
// already have every key from each such sender. Include damaged and
// ineffective originals in the page boundaries, just as in the old jobs.
fn settle_wraps(
    store: &mut CoreStore,
    a: AudienceId,
    sender: DeviceId,
    generation: i64,
    ids: BTreeSet<EntryHash>,
) {
    let lookup = |s: &CoreStore| {
        s.sync()
            .unwrap()
            .job(JobKind::Wraps, Some(a), Some(sender))
            .unwrap()
    };
    let mut job = lookup(store).expect("missing Wraps after Share");
    assert!(job.position.generation > generation && job.position.cursor.is_empty());
    let ids = ids.into_iter().collect::<Vec<_>>();
    for start in (0..=ids.len()).step_by(pages::OPEN) {
        let db = store.sync().unwrap();
        let work = db.work(&job.position).unwrap();
        assert!(work.open.is_empty() && work.wraps.is_empty() && work.seal.is_empty());
        let shares = positions(store, &db.jobs(0).unwrap());
        let result = store
            .commit_tx_plan(&action(Action::Page {
                position: job.position.clone(),
                opened: vec![],
                seal: None,
            }))
            .unwrap();
        assert!(result.assigned_nrs.is_empty() && result.visible_changed_chats.is_empty());
        assert!(result.sync.included.is_empty() && result.sync.outcomes.is_empty());
        assert_eq!(
            positions(store, &store.sync().unwrap().jobs(0).unwrap()),
            shares
        );
        let last = ids.get(start + pages::OPEN - 1);
        assert_eq!(result.sync.work, last.is_some());
        if let Some(id) = last {
            job.position.cursor = id.as_bytes().to_vec();
            assert_eq!(lookup(store).as_ref(), Some(&job));
        } else {
            assert!(lookup(store).is_none());
        }
    }
}

pub(super) fn finish(
    store: &mut CoreStore,
    m: &mut Model,
    attempted: &mut BTreeMap<EntryHash, AudienceId>,
) {
    let mut shares = check(store, m, &store.sync().unwrap().jobs(0).unwrap());
    while let Some((a, p)) = shares.pop_first() {
        let prior = m.wraps(a).map(|(c, (_, s, _))| (s, record_id(&c.env)));
        for c in commit(store, p, m.owed(a), m.high[&a], prior) {
            attempted.insert(record_id(&c.env), a);
            assert_eq!(m.control(c, None), Outcome::Stored);
        }
        m.uncovered.remove(&a);
        assert_eq!(store.sync().unwrap().high_water(a).unwrap(), m.high[&a]);
        assert_eq!(
            check(store, m, &store.sync().unwrap().jobs(0).unwrap()),
            shares
        );
    }
    // No chat may go on waiting for a Share job that is over.
    let db = store.sync().unwrap();
    let jobs = db.jobs(0).unwrap();
    for a in scopes() {
        assert!(m.owed(a).is_empty());
        let listing = jobs.iter().any(|j| {
            let p = &j.position;
            p.kind == JobKind::Enumerate || p.kind == JobKind::Inclusion && p.audience == Some(a)
        });
        assert!(listing || db.ready(a).unwrap());
    }
}
