//! An unreadable or misdated operation has its own notice. Its target
//! must retain exactly the state it would have without the operation.
use super::*;
use lalia_core::sync::{Job, JobKind};
use lalia_node::ChatStatus;
use lalia_proto::chat::{MessageRef, ReactionState};
use lalia_proto::sender_keys::CryptoError;

impl Post {
    pub(super) fn open_with(&self, book: &PersistedKeyBook) -> Plaintext {
        let mut keys = SenderKeyState::new_device(seed_sk(1), seed_enc(1));
        keys.restore_persisted_key_book(book.clone());
        let body: EncryptedEntryBody = decode(&self.envelope.payload).unwrap();
        let actual = match keys.decrypt_payload(
            network(),
            body.audience_id,
            self.envelope.signer,
            body.key_id,
            body.event_id,
            body.nonce,
            &body.ciphertext,
        ) {
            Ok(bytes) => Plaintext::Opened(bytes),
            Err(CryptoError::MissingKey) => Plaintext::KeyMissing,
            Err(CryptoError::DecryptFailed) => Plaintext::Unavailable,
            Err(error) => panic!("unexpected opening error: {error:?}"),
        };
        let installed = book.keys.iter().any(|key| {
            key.audience_id == self.input.chat
                && key.sender_device == self.input.device
                && key.key_id == body.key_id
        });
        assert_eq!(
            actual,
            if installed {
                self.opened()
            } else {
                Plaintext::KeyMissing
            }
        );
        actual
    }

    pub(super) fn notice(&self) -> Option<i64> {
        let hour = self.rank.0.unwrap();
        let stamp = self.input.signed_time_ms.unwrap();
        if self.unavailable {
            Some(hour.saturating_mul(3_600_000))
        } else {
            (stamp.div_euclid(3_600_000) != hour).then_some(stamp)
        }
    }
}

impl History {
    pub(super) fn rebuild(&self, store: &mut CoreStore, a: AudienceId, trace: &mut Trace) {
        let m = &self.model;
        let count = m
            .winners
            .keys()
            .chain(m.departures.keys())
            .filter(|slot| slot.0 == a)
            .count();
        let notices = m
            .winners
            .iter()
            .filter(|(slot, (id, _, _))| slot.0 == a && m.saved[id].post.notice().is_some())
            .count();
        let run = store
            .start_chat_rebuild_version(a, store.view_version())
            .unwrap();
        assert_eq!(
            run.cap,
            m.winners
                .iter()
                .filter(|(slot, _)| slot.0 == a)
                .map(|(_, (_, nr, _))| *nr)
                .max()
                .unwrap()
        );
        assert_eq!((run.next, run.done_rows), (Some(1), 0));
        assert_eq!(run.total_rows, u64::try_from(count * 2).unwrap());
        let mut worker = RebuildWorker::from_store(store).unwrap();
        let mut skipped = 0;
        let mut budget = 2 * count + 3;
        loop {
            let current = observation::during_rebuild(store, m, &self.attempted, &self.all, a);
            assert_eq!(current.snapshot.entries, self.seen.snapshot.entries);
            assert_eq!(current.rows, self.seen.rows);
            assert_eq!(current.jobs, self.seen.jobs);
            assert_eq!(current.shares, self.seen.shares);
            assert_eq!(current.waiting, self.seen.waiting);
            assert_eq!(current.generation, self.seen.generation);
            let path = self.core.path.as_deref().unwrap();
            observation::differs_while_prepared(store, path, a, trace);
            budget = budget.checked_sub(1).expect("rebuild did not settle");
            let (step, promoted) = worker.step_once(store, 0);
            assert!(promoted.is_empty());
            match step {
                StepWorkerOutcome::Progressed {
                    chat,
                    skipped_bad_entries,
                }
                | StepWorkerOutcome::Finished {
                    chat,
                    skipped_bad_entries,
                } => {
                    assert_eq!(chat, a);
                    skipped += skipped_bad_entries;
                    if matches!(step, StepWorkerOutcome::Finished { .. }) {
                        break;
                    }
                }
                other => panic!("unexpected rebuild step {other:?}"),
            }
        }
        assert_eq!(skipped, notices);
        assert!(store.pending_rebuild_chats().unwrap().is_empty());
        let state = store.chat_run_state(a).unwrap().unwrap();
        assert_eq!(state.done_rows, run.total_rows);
        assert_eq!(state.total_rows, run.total_rows);
    }

    pub(super) fn operation(&self, tc: &TestCase, post: Post, prior: bool) -> Post {
        let candidates: Vec<_> = self
            .model
            .winners
            .iter()
            .filter(|((a, d, e), (id, _, _))| {
                *a == post.input.chat
                    && *d == post.input.device
                    && *e != post.input.event_id
                    && !self.model.saved[id].damaged
                    && self.model.saved[id].post.notice().is_none()
            })
            .map(|((_, d, e), _)| MessageRef {
                device: *d,
                event_id: *e,
            })
            .collect();
        let choice = if !self.model.installed(&post) && tc.draw(gs::booleans()) {
            0
        } else {
            tc.draw(gs::integers::<u8>().max_value(7))
        };
        if choice >= 3 {
            return post;
        }
        let mut input = post.input;
        if !candidates.is_empty() {
            let target = candidates[pick(tc, &candidates)];
            let posted_time_ms = input.signed_time_ms.unwrap();
            let operation = if tc.draw(gs::booleans()) {
                ChatPayload::Edit {
                    mentioned_member_ids: None,
                    posted_time_ms,
                    target,
                    text: "must not replace the post".into(),
                    link_preview: None,
                    origin: None,
                }
            } else {
                ChatPayload::Reaction {
                    posted_time_ms,
                    target,
                    emoji: "👍".into(),
                    desired: ReactionState::Present,
                }
            };
            input.payload = encode(&operation).unwrap();
        }
        let writers = if prior { &self.prior } else { &self.writers };
        let mut p = Post::signed(writers, input, post.sequence);
        let w = &writers[&p.input.device];
        let mut body: EncryptedEntryBody = decode(&p.envelope.payload).unwrap();
        if choice == 0 {
            // A genuine sender signature over an unreadable body. Check
            // the opening result with the sender's actual installed key.
            let mut corrupted = body.ciphertext.to_vec();
            corrupted[0] ^= 1;
            body.ciphertext = corrupted.into();
            p.unavailable = true;
            if tc.draw(gs::booleans()) {
                body.hour = Some(i64::MIN.div_euclid(3_600_000));
            }
        } else {
            body.hour = Some(body.hour.unwrap() + if choice == 1 { -1 } else { 1 });
        }
        let opened = w.keys.decrypt_payload(
            network(),
            body.audience_id,
            p.input.device,
            body.key_id,
            body.event_id,
            body.nonce,
            &body.ciphertext,
        );
        if p.unavailable {
            assert!(matches!(
                opened,
                Err(lalia_proto::sender_keys::CryptoError::DecryptFailed)
            ));
        } else {
            assert_eq!(opened.unwrap(), p.input.payload);
        }
        p.envelope = sign_encrypted_entry(&w.signer, &body).unwrap();
        p.rank = (body.hour, *record_id(&p.envelope).as_bytes());
        p
    }
}

// The old registry has no Chat decoder. Use the same signed inputs, plans,
// winners and proof oracle, but no Chat projection until the upgrade. All
// entries here are own originals for one channel so the local device can
// itself leave and re-enter the roster while the proof worker is pending.
fn check_old(store: &CoreStore, m: &Model, a: AudienceId, listed: bool) -> CoreSnapshot {
    let db = store.sync().unwrap();
    let d = seed_dev(1);
    let roster = db.trust().roster();
    assert_eq!(roster.version(), m.head);
    assert_eq!(roster.body_hash(), Some(m.head_hash));
    assert_eq!(roster.is_known_device(d), listed);
    assert_eq!(db.trust().rights(d, a).reads, listed);
    assert_eq!(db.high_water(a).unwrap(), m.high[&a]);
    let active = db.job(JobKind::Proof, Some(a), None).unwrap();
    assert_eq!(
        active.map(|j| (j.proof.unwrap(), j.next)),
        m.proofs.get(&a).copied()
    );
    let mut unconfirmed = 0;
    let mut included = vec![];
    for (&id, saved) in &m.saved {
        let r = db.record(a, id).unwrap().unwrap();
        assert_eq!(r.raw, saved.post.envelope.as_bytes());
        assert_eq!(r.signer, d);
        assert_eq!(r.event, Some(saved.post.input.event_id));
        assert_eq!(r.author_seq, Some(saved.post.sequence));
        assert_eq!(r.status, Status::Admitted);
        assert_eq!(r.hour.map(|h| h.value()), saved.post.rank.0);
        assert!(!r.unavailable && r.damage.is_none());
        assert_eq!(r.delivered, saved.delivered);
        unconfirmed += u64::from(!saved.delivered);
        assert_eq!(r.sequence, saved.inclusion.map(|p| p.0));
        assert_eq!(r.origin, saved.inclusion.and_then(|p| p.1));
        if let Some((sequence, origin)) = saved.inclusion {
            included.push(lalia_core::sync::Inclusion {
                sequence,
                origin,
                signer: d,
                key: order::key(saved.post.rank),
                set: Set::Entries,
            });
        }
    }
    included.sort_by_key(|i| i.sequence);
    assert_eq!(db.inclusions(a, 0, K).unwrap(), included);
    assert_eq!(db.unconfirmed(a).unwrap(), unconfirmed);
    if db.ready(a).unwrap() {
        assert_eq!(included.len(), if listed { m.saved.len() } else { 0 });
    }
    let snap = small_snapshot(store);
    assert_eq!(snap.next_nr, m.nr);
    assert_eq!(snap.entries.len(), m.winners.len());
    assert_eq!(snap.accepted_entry_count, m.winners.len());
    assert!(snap.items.is_empty() && snap.store_damage.is_empty());
    for (&(_, _, event), &(id, nr, first)) in &m.winners {
        let e = snap.entries.iter().find(|r| r.nr == nr).unwrap();
        let saved = &m.saved[&id];
        assert_eq!(e.version, saved.post.version());
        assert_eq!(e.chat, a.as_bytes());
        assert_eq!(e.device, d.as_bytes());
        assert_eq!(e.event, event.as_bytes());
        assert_eq!(e.feature, i64::from(FeatureLabel::Chat.to_tag()));
        assert_eq!(e.payload, saved.post.input.payload);
        assert_eq!((e.first, e.mark), (first, 0));
        assert!(e.stamp.is_none() && e.item.is_empty());
    }
    let page = store.window::<ChatFeature>(a, None, 50).unwrap();
    assert!(page.rows.is_empty());
    assert_eq!(
        page.status,
        if listed {
            ChatStatus::Ready {
                version: store.view_version(),
            }
        } else {
            ChatStatus::Denied
        }
    );
    snap
}

fn upgrade(mut h: History, store: CoreStore, a: AudienceId, t: &mut Trace) {
    let old = check_old(&store, &h.model, a, true);
    drop(store);
    h.core.features = builtin_features();
    h.core.view_version += 1;
    let mut store = open_at(&h.core, h.model.limits);
    assert_eq!(
        sharing::check(&store, &h.model, &store.sync().unwrap().jobs(0).unwrap()),
        h.seen.shares
    );
    let run = store.chat_run_state(a).unwrap().unwrap();
    assert_eq!(run.next, Some(1));
    assert_eq!(
        run.total_rows,
        u64::try_from(old.entries.len() * 2).unwrap()
    );
    let before = small_snapshot(&store);
    assert_eq!(before.entries, old.entries);
    assert!(before.items.is_empty());
    let mut worker = RebuildWorker::from_store(&store).unwrap();
    let (step, promoted) = worker.step_once(&mut store, 0);
    assert!(promoted.is_empty());
    assert_eq!(
        step,
        StepWorkerOutcome::Finished {
            chat: a,
            skipped_bad_entries: old.entries.len()
        }
    );
    let after = small_snapshot(&store);
    assert_eq!(after.entries, before.entries);
    assert_eq!(after.items.len(), old.entries.len());
    assert!(after.store_damage.is_empty());
    let mut notices = BTreeMap::new();
    for e in &before.entries {
        let SnapshotVersion::Entry { entry_hash, .. } = e.version else {
            unreachable!()
        };
        let p = &h.model.saved[&entry_hash].post;
        let row = store
            .sync()
            .unwrap()
            .record(a, entry_hash)
            .unwrap()
            .unwrap();
        assert_eq!(row.raw, p.envelope.as_bytes());
        assert!(!row.unavailable && row.damage.is_none());
        assert_eq!(row.hour.map(|h| h.value()), p.rank.0);
        let stamp = if e.payload.is_empty() {
            // Successfully opened bytes with no readable Chat stamp: the notice
            // lies at the public hour, never at the receipt time.
            p.rank.0.unwrap().saturating_mul(3_600_000)
        } else {
            let stamp = p.input.signed_time_ms.unwrap();
            assert_ne!(row.hour.unwrap().value(), stamp.div_euclid(3_600_000));
            stamp
        };
        let item = after.items.iter().find(|r| r.changed == e.nr).unwrap();
        assert!(item.is_damage && item.text.is_none());
        assert_eq!((&item.chat, item.feature), (&e.chat, e.feature));
        assert_eq!(item.item, e.nr.to_be_bytes());
        assert_eq!((item.stamp, item.place, item.unread), (stamp, stamp, 0));
        notices.insert(
            (stamp, e.nr),
            WindowRow::NotShown {
                nr: e.nr,
                entry: Some((p.input.device, p.input.event_id)),
                item_key: Vec::new(),
                place: stamp,
                why: lalia_node::NotShown::Damaged,
                reason: "damaged payload".into(),
            },
        );
    }
    let page = store.window::<ChatFeature>(a, None, 50).unwrap();
    assert_eq!(
        page.status,
        ChatStatus::Ready {
            version: h.core.view_version
        }
    );
    assert_eq!(page.rows, notices.into_values().collect::<Vec<_>>());
    for _ in before.entries.iter().filter(|e| !e.payload.is_empty()) {
        t.observed(
            "S",
            "plaintext",
            "opaque",
            "stampDecodedAfterUpgrade",
            "mismatch",
        );
    }
    assert_eq!(
        sharing::check(&store, &h.model, &store.sync().unwrap().jobs(0).unwrap()),
        h.seen.shares
    );
    sharing::finish(&mut store, &mut h.model, &mut h.attempted);
}

fn opaque_post(h: &History, tc: &TestCase, a: AudienceId) -> Post {
    let seq = tc.draw(gs::integers::<u64>().min_value(1).max_value(8));
    let event = tc.draw(gs::integers::<u64>().max_value(4));
    let stamp = tc.draw(
        gs::integers::<i64>()
            .min_value(-7_200_000)
            .max_value(7_200_000),
    );
    let mut p = h.fresh(a, 1, event, seq, stamp, false);
    if event == 4 {
        p.input.payload.clear();
        p = Post::signed(&h.writers, p.input, seq);
    } else {
        let mut body: EncryptedEntryBody = decode(&p.envelope.payload).unwrap();
        body.hour = Some(body.hour.unwrap() + if tc.draw(gs::booleans()) { 1 } else { -1 });
        p.envelope = sign_encrypted_entry(&seed_sk(1), &body).unwrap();
        p.rank = (body.hour, *record_id(&p.envelope).as_bytes());
    }
    p
}

pub(super) fn old_reader(tc: &TestCase, t: &mut Trace) {
    let dir = tempfile::tempdir().unwrap();
    let mut core = CoreConfig::persistent(dir.path().join("old.sqlite"), builtin_features());
    core.features.retain(|f| f.label != FeatureLabel::Chat);
    let (mut h, mut store) = History::start(core, Limits::default());
    let a = rooms()[pick(tc, &rooms())];
    let d = seed_dev(1);
    let mut listed = true;
    let mut exclusions = Exclusions::default();
    let turns = tc.draw(gs::integers::<i64>().min_value(10).max_value(24));
    // Sometimes defer a frozen proof while index work is runnable. In
    // other histories any worker, including proof, can win that race.
    let defer = tc.draw(gs::booleans());
    let mut turn = 0;
    loop {
        turn += 1;
        let db = store.sync().unwrap();
        let jobs = db.jobs(0).unwrap();
        let generation = db.generation().unwrap();
        let mut work: Vec<_> = jobs
            .iter()
            .filter(|j| j.position.kind != JobKind::Share)
            .collect();
        let draining = turn > turns;
        if draining && work.is_empty() {
            break;
        }
        // One audience: enumerate twice, a prior and a new inclusion
        // page on reversal, one seals job and one proof.
        assert!(turn <= turns + 6, "old reader work did not settle");
        if defer && (!listed && !draining || !db.ready(a).unwrap()) {
            work.retain(|j| j.position.kind != JobKind::Proof);
        }
        let peer = Session {
            peer: seed_dev(3),
            counter: u64::try_from(turn).unwrap(),
            ..session(a)
        };
        let mut next = h.model.clone();
        next.assigned.clear();
        let mut outcomes = vec![];
        let mut page = None;
        let mut toggle = false;
        let choice = if draining {
            4
        } else {
            tc.draw(gs::integers::<u8>().max_value(11))
        };
        let plan = if choice == 0 {
            drop(store);
            store = open_at(&h.core, next.limits);
            assert_eq!(store.sync().unwrap().jobs(0).unwrap(), jobs);
            assert_eq!(sharing::check(&store, &next, &jobs), h.seen.shares);
            check_old(&store, &next, a, listed);
            continue;
        } else if !next.saved.is_empty() && (choice <= 2 || !listed && work.is_empty()) {
            toggle = true;
            listed = !listed;
            next.absent = (!listed).then_some(d);
            next.sharing_policy(&h.model);
            next.head += 1;
            let mut body: lalia_proto::roster::RosterBody =
                decode(&head(next.head, next.roles).payload).unwrap();
            if !listed {
                body.devices.retain(|r| r.device_id != d);
            }
            let env = lalia_proto::roster::sign_roster(&seed_sk(250), &body).unwrap();
            next.head_hash = *blake3::hash(&env.payload).as_bytes();
            trust(&store, env)
        } else if !work.is_empty() && (!listed || !db.ready(a).unwrap() || choice <= 6) {
            let job = work[pick(tc, &work)];
            page = Some(job);
            let position = job.position.clone();
            let work = db.work(&position).unwrap();
            assert!(work.open.is_empty() && work.wraps.is_empty() && work.seal.is_empty());
            action(Action::Page {
                position,
                opened: vec![],
                seal: None,
            })
        } else {
            assert!(listed && db.ready(a).unwrap());
            let step = if choice <= 8 && !next.proofs.contains_key(&a) && !next.saved.is_empty() {
                Step::Complete(peer, next.high[&a], None)
            } else {
                let p = opaque_post(&h, tc, a);
                Step::Batch(peer, vec![p], 10_000 + turn)
            };
            h.plan(&store, &step, &mut next, &mut outcomes, &mut vec![])
        };
        let result = store.commit_tx_plan(&plan).unwrap();
        assert_eq!(result.sync.outcomes, outcomes);
        assert_eq!(result.assigned_nrs, next.assigned);
        assert_eq!(result.sync.authority.is_some(), toggle);
        assert_eq!(
            result.visible_changed_chats,
            if toggle {
                // This device gains or loses all that it reads.
                rooms()
                    .into_iter()
                    .chain(own_home(&h.model))
                    .chain(own_home(&next))
                    .collect()
            } else {
                BTreeSet::new()
            }
        );
        if let Some(job) = page {
            update_page(&mut next, job, listed, a);
        }
        let included: BTreeSet<_> = (next.high[&a] > h.model.high[&a])
            .then_some(a)
            .into_iter()
            .collect();
        assert_eq!(result.sync.included, included);
        let shares = sharing::check(&store, &next, &store.sync().unwrap().jobs(0).unwrap());
        if sharing::transition(&h.model, &next, generation, &h.seen.shares, &shares) {
            assert!(result.sync.work);
        }
        h.seen.shares = shares;
        assert_eq!(store.load_key_book().unwrap(), next.book);
        check_old(&store, &next, a, listed);
        if let Some(job) = page {
            exclusions.record(t, &h.model, &next, job, a);
        }
        h.model = next;
    }
    assert!(h.model.proofs.is_empty());
    if listed && !h.model.saved.is_empty() {
        upgrade(h, store, a, t);
    } else {
        sharing::finish(&mut store, &mut h.model, &mut h.attempted);
    }
}

// Only one proof is live in this history. Remember both the actual
// withdrawal and the restoring page before checking its credit page.
#[derive(Default)]
struct Exclusions {
    withdrawn: BTreeMap<EntryHash, (i64, Option<Session>, Option<Proof>)>,
    relisted: BTreeSet<EntryHash>,
}

impl Exclusions {
    fn record(&mut self, t: &mut Trace, before: &Model, after: &Model, job: &Job, a: AudienceId) {
        if job.position.kind == JobKind::Proof {
            assert_eq!(job.proof, Some(before.proofs[&a].0));
            assert!(!after.proofs.contains_key(&a));
            for id in std::mem::take(&mut self.relisted) {
                let row = &before.saved[&id];
                assert!(row.inclusion.unwrap().0 > job.proof.unwrap().cut);
                assert_eq!(row.inclusion, after.saved[&id].inclusion);
                assert!(!row.delivered && !after.saved[&id].delivered);
                t.same("credit", "unconfirmed", "relistedBeyondCut");
            }
        } else if job.position.kind == JobKind::Inclusion {
            let active = before.proofs.get(&a).map(|p| p.0);
            assert_eq!(before.proofs, after.proofs);
            for (&id, r) in &after.saved {
                match (before.saved[&id].inclusion, r.inclusion) {
                    (Some((last, origin)), None) => {
                        self.withdrawn.insert(id, (last, origin, active));
                        self.relisted.remove(&id);
                    }
                    (None, Some((seq, None))) => {
                        let (last, origin, frozen) = self.withdrawn.remove(&id).unwrap();
                        assert!(seq > last);
                        if origin.is_some() {
                            t.observed("S", "origin", "peer", "relist", "local");
                        }
                        if frozen == active
                            && active.is_some_and(|p| last <= p.cut && p.cut < seq)
                            && !r.delivered
                        {
                            self.relisted.insert(id);
                        }
                    }
                    (old, current) => assert_eq!(old, current),
                }
            }
        }
    }
}

fn update_page(m: &mut Model, job: &Job, listed: bool, a: AudienceId) {
    let p = &job.position;
    assert_eq!(p.audience, (p.kind != JobKind::Enumerate).then_some(a));
    assert_eq!(p.signer, (p.kind != JobKind::Proof).then_some(seed_dev(1)));
    let due = match p.kind {
        JobKind::Enumerate | JobKind::Seals => return,
        JobKind::Inclusion if !listed => {
            // The ordinary history keeps its local signer listed. Here
            // one page withdraws all its (fewer than K) originals.
            for row in m.saved.values_mut() {
                row.inclusion = None;
            }
            return;
        }
        JobKind::Inclusion => Due::Inclusion(a, seed_dev(1)),
        JobKind::Proof => Due::Proof(a),
        _ => panic!("unexpected work: {job:?}"),
    };
    assert!(p.cursor.is_empty());
    assert!(m.page(due, &p.cursor, None).is_empty());
}
