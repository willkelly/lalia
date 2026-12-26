//! Membership is observed via rights, winners and retained originals.
//! In particular, a departure mark and an absent register are different.
use super::*;
use hegel::generators as gs;
use lalia_core::sync::{Charge, JobKind};
use lalia_proto::roster::Role;
use lalia_proto::seal::{HistorySealBody, sign_history_seal};
use lalia_proto::sender_keys::{SymmetricKey, seal_key_wrap};
use lalia_proto::trust::{DmBody, Source, SyncScope, Trust, TrustError, sign_attestation};

fn setup(store: &mut CoreStore) -> FixedShares {
    let a = seed_aud(1);
    let head = trust(store, roster(&[a], 1, |_| false));
    assert!(store.commit_tx_plan(&head).unwrap().sync.work);
    FixedShares::new(store, &[a], &[1, 2], None)
}

fn introduce(body: &DmBody, witness: &SignedEnvelope) -> Event {
    Event::Introduce {
        audience: body.id(),
        body: body.clone(),
        attestation: witness.clone(),
        source: Source::Local,
    }
}

fn membership(store: &CoreStore, event: Event) -> TxPlan {
    let origin = match &event {
        Event::DmControl { audience, .. } => Some(session(*audience)),
        Event::Introduce { .. } => None,
        _ => panic!("unexpected membership input"),
    };
    action(Action::Trust {
        staged: store.sync().unwrap().stage(event).unwrap(),
        origin,
    })
}

fn controls(a: AudienceId, nonce: [u8; 32]) -> [SignedEnvelope; 2] {
    let key = SymmetricKey::from_bytes(nonce);
    let wrap = seal_key_wrap(
        &seed_sk(1),
        network(),
        a,
        seed_dev(1),
        key.key_id(),
        &key,
        seed_dev(3),
        seed_enc_pub(3),
        [43; 32],
    )
    .unwrap();
    let seal = sign_history_seal(
        &seed_sk(1),
        &HistorySealBody {
            network_id: network(),
            audience_id: a,
            revoked_device: seed_dev(2),
            chunk_index: Some(0),
            sealed_entries: vec![(seed_event(13), EntryHash::from_bytes(nonce))],
        },
    )
    .unwrap();
    [wrap, seal]
}

fn check_charge(store: &CoreStore, a: AudienceId, controls: &[SignedEnvelope], charged: bool) {
    let db = store.sync().unwrap();
    let mut total = Charge::default();
    for env in controls {
        let row = db.record(a, record_id(env)).unwrap().unwrap();
        assert_eq!(row.raw, env.as_bytes());
        assert_eq!(row.damage, None);
        assert_eq!(row.status, Status::Control);
        let bytes = if charged {
            u64::try_from(8 + env.domain.len() + 32 + 64 + 8 + env.payload.len()).unwrap()
        } else {
            0
        };
        assert_eq!(row.charge, i64::try_from(bytes).unwrap());
        total.records += u64::from(charged);
        total.bytes += bytes;
    }
    assert_eq!(db.charge(a, seed_dev(1)).unwrap(), total);
    let mut keys: Vec<_> = controls
        .iter()
        .map(|env| (None, *record_id(env).as_bytes()))
        .collect();
    keys.sort();
    check_range(store, a, Set::Keys, &keys, None, None, 1);
}

fn recount(store: &mut CoreStore, a: AudienceId) {
    let lookup = |s: &CoreStore| {
        s.sync()
            .unwrap()
            .job(JobKind::Recount, Some(a), Some(seed_dev(1)))
            .unwrap()
    };
    let job = lookup(store).expect("lost writer change");
    assert!(job.position.cursor.is_empty());
    assert_eq!(job.partial, Charge::default());
    let page = action(Action::Page {
        position: job.position,
        opened: vec![],
        seal: None,
    });
    let result = store.commit_tx_plan(&page).unwrap();
    assert!(result.assigned_nrs.is_empty());
    assert!(lookup(store).is_none());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Loss {
    Witness,
    Body,
    Left,
}

fn startup(trace: &mut Trace, nonce: [u8; 32], unknown: u64, loss: Loss, reverse: bool) {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("dm.sqlite"), builtin_features());
    let mut store = open(core.clone());
    let mut shares = setup(&mut store);
    let body = DmBody::group(network(), vec![seed_member(1), seed_member(2)], nonce).unwrap();
    let a = body.id();
    let witness = sign_attestation(&seed_sk(1), a).unwrap();
    let left = signed_left(2, a, 2, Some(unknown));
    let join = introduce(&body, &witness);
    let leave = Event::DmControl {
        audience: a,
        envelope: left.clone(),
    };
    let generation = store.sync().unwrap().generation().unwrap();
    let mut plan = membership(&store, join.clone());
    plan.listed = Some(vec![a]);
    assert!(store.sync().unwrap().trust().body(a).is_none());
    let result = store.commit_tx_plan(&plan).unwrap();
    assert_eq!(result.sync.outcomes, [Outcome::Stored]);
    assert!(result.sync.work);
    shares.fresh(&store, a, generation);
    let mut pair = controls(a, nonce);
    if reverse {
        pair.reverse();
    }
    let first = store.sync().unwrap().high_water(a).unwrap();
    let plan = action(Action::Record {
        audience: a,
        records: pair
            .iter()
            .map(|env| Incoming {
                envelope: env.clone(),
                plaintext: None,
            })
            .collect(),
        origin: None,
    });
    let result = store.commit_tx_plan(&plan).unwrap();
    assert_eq!(result.sync.outcomes, [Outcome::Stored; 2]);
    // Device 3 was already reached through device 1's approval.
    shares.check(&store);
    let included = store.sync().unwrap().inclusions(a, first, K).unwrap();
    assert_eq!(included.len(), 2);
    for (row, env) in included.iter().zip(&pair) {
        assert_eq!(row.set, Set::Keys);
        assert_eq!(row.key, lalia_proto::sync::Key::Id(record_id(env)));
    }
    check_charge(&store, a, &pair, false);
    trace.observed("S", "batch", "pending", "controls", "committed");
    save_member(&mut store, leave.clone(), &mut shares, Some(a));
    let db = store.sync().unwrap();
    assert!(db.trust().rights(seed_dev(1), a).writes);
    assert!(!db.trust().rights(seed_dev(2), a).writes);
    assert_eq!(slot(db.trust(), a), Some(Some(record_id(&left))));
    assert!(!db.trust().needs_attestation(a));
    assert!(
        db.job(JobKind::Recount, Some(a), Some(seed_dev(1)))
            .unwrap()
            .is_none()
    );
    let high = db.high_water(a).unwrap();
    assert_eq!(high, 4);
    check_charge(&store, a, &pair, false);
    let id = record_id(&witness);
    let departure = record_id(&left);
    let state = |s: &CoreStore| {
        let db = s.sync().unwrap();
        match loss {
            Loss::Body if db.trust().body(a).is_none() => "damaged",
            Loss::Witness if db.record(a, id).unwrap().is_none() => "empty",
            Loss::Left
                if db.record(a, departure).unwrap().is_none()
                    && slot(db.trust(), a) == Some(None) =>
            {
                "mark"
            }
            _ => "intact",
        }
    };
    let before = state(&store);
    assert_eq!(before, "intact");
    let bad = vec![0xff, nonce[0]];
    let fault = match loss {
        Loss::Body => DiskCorruption::CorruptDmBody {
            audience_id: a,
            bytes: bad,
        },
        Loss::Witness | Loss::Left => DiskCorruption::CorruptSyncRecord {
            audience_id: a,
            id: if loss == Loss::Left { departure } else { id },
            bytes: bad,
        },
    };
    let generation = db.generation().unwrap();
    drop(store);
    corrupt(&core, fault);
    let mut store = open(core.clone());
    // Without its body a chat cannot be shown, so the list drops it.
    assert_eq!(store.listed_chats().contains(&a), loss != Loss::Body);
    shares.fresh(&store, a, generation);
    let after = state(&store);
    let lost_write = loss != Loss::Left;
    // Without the body nobody is known to be a member. A lost witness takes
    // the right to write, but leaves every signature as good as before.
    let charged = loss == Loss::Body;
    // Startup cannot know the prior rights, even if a left became a mark.
    recount(&mut store, a);
    shares.check(&store);
    let inspect = |store: &CoreStore| {
        let db = store.sync().unwrap();
        let trust = db.trust();
        assert_eq!(trust.body(a), (loss != Loss::Body).then_some(&body));
        assert_eq!(trust.needs_attestation(a), loss == Loss::Witness);
        assert_eq!(trust.rights(seed_dev(1), a).writes, !lost_write);
        assert!(!trust.rights(seed_dev(2), a).writes);
        assert_eq!(
            slot(trust, a),
            match loss {
                Loss::Body => None,
                Loss::Left => Some(None),
                Loss::Witness => Some(Some(departure)),
            }
        );
        let mut ranks = Vec::new();
        for (env, absent) in [
            (&witness, loss == Loss::Witness),
            (&left, loss == Loss::Left),
        ] {
            let id = record_id(env);
            let row = db.record(a, id).unwrap();
            if absent {
                assert!(row.is_none());
            } else {
                let row = row.unwrap();
                assert_eq!(row.raw, env.as_bytes());
                assert_eq!(row.charge, 0);
                ranks.push((None, *id.as_bytes()));
            }
        }
        ranks.sort();
        check_range(store, a, Set::Membership, &ranks, None, None, 1);
        assert_eq!(db.high_water(a).unwrap(), high);
        check_charge(store, a, &pair, charged);
    };
    inspect(&store);
    let generation = store.sync().unwrap().generation().unwrap();
    drop(store);
    let mut store = open(core);
    assert_eq!(store.sync().unwrap().generation().unwrap(), generation);
    shares.check(&store);
    inspect(&store);
    let event = if loss == Loss::Left { leave } else { join };
    let repair = membership(&store, event);
    inspect(&store);
    let answer = store.commit_tx_plan(&repair).unwrap();
    assert_eq!(answer.sync.outcomes, [Outcome::Stored]);
    if lost_write {
        assert!(answer.sync.work);
        shares.fresh(&store, a, generation);
    }
    if charged {
        recount(&mut store, a);
    }
    shares.check(&store);
    check_charge(&store, a, &pair, false);
    let db = store.sync().unwrap();
    assert_eq!(db.trust().body(a), Some(&body));
    assert!(db.trust().rights(seed_dev(1), a).writes);
    assert!(!db.trust().rights(seed_dev(2), a).writes);
    assert!(!db.trust().needs_attestation(a));
    assert_eq!(slot(db.trust(), a), Some(Some(departure)));
    assert_eq!(
        db.high_water(a).unwrap(),
        high + i64::from(loss != Loss::Body)
    );
    for env in [&witness, &left] {
        assert_eq!(
            db.verified(a, record_id(env)).unwrap().unwrap().as_bytes(),
            env.as_bytes()
        );
    }
    let (axis, event) = match loss {
        Loss::Witness => ("attest", "invalidSavedAttestation"),
        Loss::Body => ("body", "invalidSavedBody"),
        Loss::Left => ("left", "invalidSavedLeft"),
    };
    trace.observed("SD", axis, before, event, after);
    shares.finish(&mut store);
}

#[test]
fn startup_preserves_other_slots_and_reaccounts_controls() {
    evidence::histories("startup", 100, |tc, trace| {
        let nonce = [tc.draw(gs::integers::<u8>()); 32];
        let unknown = tc.draw(gs::integers::<u64>().min_value(1).max_value(1_000_000));
        let reverse = tc.draw(gs::booleans());
        let loss = match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => Loss::Witness,
            1 => Loss::Body,
            _ => Loss::Left,
        };
        startup(trace, nonce, unknown, loss, reverse);
    });
}

// Device 2's own left: none, a damaged mark, or the winning record. A mark
// has no id, so it shows only in the scope that is left to its person.
fn slot(trust: &Trust, a: AudienceId) -> Option<Option<EntryHash>> {
    let winner = trust.membership_winner(a, seed_dev(2), Some(seed_member(2)));
    let departed = trust.rights(seed_dev(2), a).syncs == SyncScope::Controls;
    (winner.is_some() || departed).then_some(winner)
}

fn save_member(
    store: &mut CoreStore,
    event: Event,
    shares: &mut FixedShares,
    changed: Option<AudienceId>,
) {
    let generation = store.sync().unwrap().generation().unwrap();
    let plan = membership(store, event);
    let result = store.commit_tx_plan(&plan).unwrap();
    assert_eq!(result.sync.outcomes, [Outcome::Stored]);
    assert!(result.sync.authority.is_some());
    if let Some(a) = changed {
        assert!(result.sync.work);
        shares.fresh(store, a, generation);
    } else {
        shares.check(store);
    }
}

#[test]
fn unreadable_register_refuses_open_without_changing_any_table() {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("register.sqlite"), builtin_features());
    let mut store = open(core.clone());
    let mut shares = setup(&mut store);
    let body = DmBody::group(network(), vec![seed_member(1), seed_member(2)], [52; 32]).unwrap();
    let a = body.id();
    let [first, second] = [1, 2].map(|s| sign_attestation(&seed_sk(s), a).unwrap());
    save_member(&mut store, introduce(&body, &first), &mut shares, Some(a));
    save_member(
        &mut store,
        Event::DmControl {
            audience: a,
            envelope: second.clone(),
        },
        &mut shares,
        None,
    );
    drop(store);
    let mut store = open(core.clone());
    shares.check(&store);
    let db = store.sync().unwrap();
    for env in [&first, &second] {
        assert_eq!(
            db.verified(a, record_id(env)).unwrap().unwrap().as_bytes(),
            env.as_bytes()
        );
    }
    let fault = DiskCorruption::MisdirectAttestation {
        audience_id: a,
        signer: first.signer,
        id: record_id(&first),
        other: record_id(&second),
    };
    assert!(apply_disk_corruption(core.path.as_deref().unwrap(), fault.clone()).is_err());
    shares.finish(&mut store);
    drop(store);
    let clean = closed_files(&core);
    corrupt(&core, fault);
    let before = closed_files(&core);
    assert!(clean != before);
    let Err(error) = CoreStore::open(core.clone(), config()) else {
        panic!("opened a register containing another signer's record")
    };
    assert!(
        error
            .chain()
            .any(|e| e.to_string() == "damaged register key"),
        "{error:?}"
    );
    assert!(
        closed_files(&core) == before,
        "failed restore changed the closed store"
    );
    let mut trace = Trace::default();
    trace.observed(
        "SD",
        "restore",
        "unchanged",
        "unreadableRegister",
        "unchanged",
    );
    trace.emit("register-key");
}

/// Without its roster or its keys, the store would let in the wrong people or
/// show nothing. It must refuse, and leave the files for a repair.
#[test]
fn damaged_roster_or_key_book_refuses_open_without_changing_any_table() {
    let head = roster(&[seed_aud(1)], 1, |_| false);
    let mut signature = head.as_bytes().to_vec();
    let at = signature
        .windows(head.signature.len())
        .position(|w| w == &head.signature[..])
        .unwrap();
    signature[at] ^= 1;
    let service = TestRosterBuilder::new(network(), 251)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .sign();
    let meta = |bytes: &[u8]| DiskCorruption::CorruptMeta {
        key: "latest_roster_env".into(),
        bytes: bytes.to_vec(),
    };
    // What was saved with a key can be neither read nor passed on without it.
    let mut store = open(CoreConfig::memory(builtin_features()));
    prepare(&mut store, &[seed_aud(1)], true);
    let mut fewer = store.load_key_book().unwrap();
    assert!(fewer.keys.pop().is_some());
    let fewer = encode(&fewer).unwrap();
    for (name, fault) in [
        ("roster bytes", meta(&[0xff])),
        ("roster signature", meta(&signature)),
        ("roster of another service", meta(service.as_bytes())),
        (
            "key book",
            DiskCorruption::CorruptSenderKeys { bytes: vec![0xff] },
        ),
        (
            "key book without a key",
            DiskCorruption::CorruptSenderKeys { bytes: fewer },
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let core = CoreConfig::persistent(dir.path().join("start.sqlite"), builtin_features());
        let mut store = open(core.clone());
        prepare(&mut store, &[seed_aud(1)], true);
        drop(store);
        drop(open(core.clone()));
        apply_disk_corruption(core.path.as_deref().unwrap(), fault).unwrap();
        let before = closed_files(&core);
        assert!(
            CoreStore::open(core.clone(), config()).is_err(),
            "opened with a damaged {name}"
        );
        assert!(closed_files(&core) == before, "{name}: open changed files");
    }
}

// Exercise the public restore boundary used by core. The SQL primary keys
// cannot represent two winners or both a winner and a mark in one slot.
#[test]
fn malformed_saved_slots_leave_restore_atomic() {
    evidence::histories("restore-slots", 100, |tc, trace| {
        let mut store = open(CoreConfig::memory(builtin_features()));
        let mut shares = setup(&mut store);
        let mut restored = store.sync().unwrap().trust().clone();
        let people = [seed_member(1), seed_member(2)];
        let nonce = [tc.draw(gs::integers::<u8>()); 32];
        let group = DmBody::group(network(), people.into(), nonce).unwrap();
        let direct = DmBody::direct(network(), people).unwrap();
        let mut rooms = [&group, &direct];
        if tc.draw(gs::booleans()) {
            rooms.reverse();
        }
        let unknown = tc.draw(gs::integers::<u64>().min_value(1).max_value(1_000_000));
        let person = (seed_dev(2), seed_member(2));
        let mut departed = None;
        let mut faults = Vec::new();
        let mut saved = std::collections::BTreeMap::new();
        for body in rooms {
            let a = body.id();
            let witness = sign_attestation(&seed_sk(1), a).unwrap();
            save_member(&mut store, introduce(body, &witness), &mut shares, Some(a));
            let mut originals = vec![witness];
            if body == &group {
                let left = signed_left(2, a, 2, Some(unknown));
                let competing = signed_left(2, a, 2, None);
                departed = Some(record_id(&left));
                assert_ne!(record_id(&left), record_id(&competing));
                save_member(
                    &mut store,
                    Event::DmControl {
                        audience: a,
                        envelope: left.clone(),
                    },
                    &mut shares,
                    Some(a),
                );
                originals.push(left);
                if tc.draw(gs::booleans()) {
                    originals.reverse();
                }
                let outside = tc.draw(gs::integers::<u8>().min_value(3));
                let stranger = seed_member(outside);
                assert!(!body.persons().contains(&stranger));
                faults.extend([
                    (body, "duplicateSlot", Some(competing), None),
                    (body, "overlap", None, Some(person)),
                    (body, "invalidPerson", None, Some((person.0, stranger))),
                ]);
            } else {
                faults.push((body, "directMark", None, Some(person)));
            }
            let db = store.sync().unwrap();
            let controls: Vec<_> = originals
                .iter()
                .map(|env| {
                    let copy = db.verified(a, record_id(env)).unwrap().unwrap();
                    assert_eq!(copy.as_bytes(), env.as_bytes());
                    copy
                })
                .collect();
            assert!(saved.insert(a, controls).is_none());
        }
        // Interleave both rooms. Restore each clean prefix as soon as its
        // last rejection has been observed, retaining it through later calls.
        while !faults.is_empty() {
            let index = tc.draw(gs::integers::<usize>().max_value(faults.len() - 1));
            let (body, event, extra, mark) = faults.swap_remove(index);
            let a = body.id();
            let before = restored.clone();
            assert_eq!(before.body(a), None);
            assert_eq!(slot(&before, a), None);
            let controls = saved[&a].iter().cloned().chain(extra);
            assert_eq!(
                restored.restore_dm(a, body.clone(), controls, mark),
                Err(TrustError::InvalidSavedMembership)
            );
            assert_eq!(restored, before);
            assert_eq!(restored.body(a), None);
            assert_eq!(slot(&restored, a), None);
            trace.observed("SD", "restore", "unchanged", event, "unchanged");
            if !faults.iter().any(|(room, ..)| *room == body) {
                restored
                    .restore_dm(a, body.clone(), saved.remove(&a).unwrap(), [])
                    .unwrap();
                assert_eq!(restored.body(a), Some(body));
                let expected = (body == &group).then_some(departed);
                assert_eq!(slot(&restored, a), expected);
            }
        }
        assert_eq!(&restored, store.sync().unwrap().trust());
        shares.finish(&mut store);
    });
}

#[test]
fn delayed_left_report_spares_repaired_and_replaced_winners() {
    evidence::histories("left-report", 100, |tc, trace| {
        let dir = tempfile::tempdir().unwrap();
        let core = CoreConfig::persistent(dir.path().join("left.sqlite"), builtin_features());
        let mut store = open(core.clone());
        let mut shares = setup(&mut store);
        let nonce = [tc.draw(gs::integers::<u8>()); 32];
        let body = DmBody::group(network(), vec![seed_member(1), seed_member(2)], nonce).unwrap();
        let a = body.id();
        let witness = sign_attestation(&seed_sk(1), a).unwrap();
        let join = introduce(&body, &witness);
        save_member(&mut store, join.clone(), &mut shares, Some(a));
        let unknown = tc.draw(gs::integers::<u64>().min_value(1).max_value(1_000_000));
        let mut lefts = [None, Some(unknown)].map(|n| signed_left(2, a, 2, n));
        lefts.sort_by_key(|env| std::cmp::Reverse(record_id(env)));
        let old = record_id(&lefts[0]);
        assert!(old > record_id(&lefts[1]));
        let offer = |env: &SignedEnvelope| Event::DmControl {
            audience: a,
            envelope: env.clone(),
        };
        save_member(&mut store, offer(&lefts[0]), &mut shares, Some(a));
        let db = store.sync().unwrap();
        assert_eq!(slot(db.trust(), a), Some(Some(old)));
        assert_eq!(
            db.verified(a, old).unwrap().unwrap().as_bytes(),
            lefts[0].as_bytes()
        );
        assert_eq!(db.high_water(a).unwrap(), 2);
        let generation = db.generation().unwrap();
        drop(store);

        // Losing the body defers the left check until the next Introduce.
        // Keep the actual report from that attempt across both subsequent writes.
        let bad = vec![0xff, nonce[0]];
        corrupt(
            &core,
            DiskCorruption::CorruptDmBody {
                audience_id: a,
                bytes: vec![0xff],
            },
        );
        corrupt(
            &core,
            DiskCorruption::CorruptSyncRecord {
                audience_id: a,
                id: old,
                bytes: bad.clone(),
            },
        );
        let mut store = open(core.clone());
        shares.fresh(&store, a, generation);
        let db = store.sync().unwrap();
        assert_eq!(db.trust().body(a), None);
        assert_eq!(db.record(a, old).unwrap().unwrap().raw, bad);
        let error = db.stage(join.clone()).unwrap_err();
        let report = error.downcast::<Damaged>().unwrap();
        assert_eq!(report.audience, a);
        assert_eq!(report.target, Target::Record(old));
        assert_eq!(report.raw_hash, *blake3::hash(&bad).as_bytes());
        assert_eq!(db.trust().body(a), None);
        let damage = action(Action::Damage(report));
        let removed = store.commit_tx_plan(&damage).unwrap();
        assert!(removed.sync.damaged.contains(&a));
        shares.check(&store);
        assert!(store.sync().unwrap().record(a, old).unwrap().is_none());
        save_member(&mut store, join, &mut shares, Some(a));
        assert_eq!(slot(store.sync().unwrap().trust(), a), Some(None));

        for (sequence, left) in (3i64..).zip(lefts) {
            save_member(&mut store, offer(&left), &mut shares, None);
            if tc.draw(gs::booleans()) {
                drop(store);
                store = open(core.clone());
            }
            let id = record_id(&left);
            let event = if id == old {
                assert_ne!(report.raw_hash, *blake3::hash(left.as_bytes()).as_bytes());
                "staleBytes"
            } else {
                assert!(id < old);
                "staleWinner"
            };
            let check = |store: &CoreStore| {
                shares.check(store);
                let db = store.sync().unwrap();
                assert_eq!(db.trust().body(a), Some(&body));
                assert_eq!(slot(db.trust(), a), Some(Some(id)));
                assert!(!db.trust().rights(seed_dev(2), a).writes);
                assert!(db.trust().rights(seed_dev(1), a).writes);
                assert_eq!(db.high_water(a).unwrap(), sequence);
                let mut ranks = Vec::new();
                for (env, seq, origin) in [(&witness, 1, None), (&left, sequence, Some(session(a)))]
                {
                    let key = record_id(env);
                    let row = db.record(a, key).unwrap().unwrap();
                    assert_eq!(row.raw, env.as_bytes());
                    assert_eq!(row.damage, None);
                    assert_eq!(row.sequence, Some(seq));
                    assert_eq!(row.origin, origin);
                    assert_eq!(
                        db.verified(a, key).unwrap().unwrap().as_bytes(),
                        env.as_bytes()
                    );
                    ranks.push((None, *key.as_bytes()));
                }
                if id != old {
                    assert!(db.record(a, old).unwrap().is_none());
                }
                ranks.sort();
                check_range(store, a, Set::Membership, &ranks, None, None, 1);
                (
                    db.trust().clone(),
                    store.chat_token(a),
                    db.generation().unwrap(),
                    db.jobs(0).unwrap(),
                    db.inclusions(a, 0, K).unwrap(),
                )
            };
            let before = check(&store);
            let watch = store.watch_state();
            let answer = store.commit_tx_plan(&damage).unwrap();
            assert!(answer.visible_changed_chats.is_empty());
            assert!(answer.assigned_nrs.is_empty());
            let effects = answer.sync;
            assert!(effects.damaged.is_empty() && effects.authority.is_none());
            assert!(
                effects.included.is_empty()
                    && effects.ready.is_empty()
                    && effects.restart.is_empty()
            );
            assert!(
                effects.outcomes.is_empty() && !effects.work && effects.leave_receipt.is_none()
            );
            assert!(!watch.has_changed().unwrap());
            assert_eq!(check(&store), before);
            trace.observed("SD", "location", "intact", event, "intact");
        }
        shares.finish(&mut store);
    });
}
