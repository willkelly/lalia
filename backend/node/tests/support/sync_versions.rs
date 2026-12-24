//! Pages of saved entries through moves, damage and lost winners.
use super::*;
use hegel::generators as gs;
use lalia_proto::chat::MessageRef;
use std::collections::BTreeSet;

fn check_pages(
    store: &CoreStore,
    parent: &Post,
    moved: &Post,
    count: usize,
    expected: [SnapshotVersion; 2],
    limit: usize,
    trace: &mut Trace,
) {
    let mode = "sync";
    let mut cursor = snapshot(store, None).unwrap();
    let mut rows = Vec::new();
    for start in (0..3).step_by(limit) {
        let page = cursor.next_page(limit).unwrap().unwrap();
        assert_eq!(page.entries.len(), limit.min(3 - start));
        assert_eq!(page.entries_truncated, start + limit < 3);
        trace.same(
            "snapshot",
            mode,
            if rows.is_empty() {
                "firstPage"
            } else {
                "nextPage"
            },
        );
        assert_eq!(
            (page.entry_count, page.accepted_entry_count, page.next_nr),
            (3, count, 4)
        );
        rows.extend(page.entries);
    }
    let [first, mark, last] = rows.as_slice() else {
        panic!("membership count")
    };
    assert_eq!((first.nr, mark.nr, last.nr), (1, 3, 4));
    assert_eq!(mark.first, 2);
    assert_eq!(mark.mark, 1);
    assert_eq!(mark.event, moved.input.event_id.as_bytes());
    assert_eq!(mark.version, SnapshotVersion::Mark);
    trace.same("snapshot", mode, "mark");
    assert!(mark.payload.is_empty());
    assert_eq!(first.item, last.item);
    assert_ne!(mark.item, last.item);
    for ((row, post), version) in [(first, parent), (last, moved)].into_iter().zip(expected) {
        assert_eq!(row.version, version);
        if row.version == SnapshotVersion::Damaged {
            trace.same(
                "snapshot",
                mode,
                if count == 2 {
                    "damagedWinner"
                } else {
                    "missingWinner"
                },
            );
        }
        assert_eq!(row.mark, 0);
        assert_eq!(row.chat, post.input.chat.as_bytes());
        assert_eq!(row.device, post.input.device.as_bytes());
        assert_eq!(row.event, post.input.event_id.as_bytes());
        assert_eq!(row.payload, post.input.payload);
        assert_eq!(row.received, post.input.received_ms);
        assert_eq!(row.stamp, post.input.signed_time_ms);
    }
}

fn repair_without_key(
    store: &mut CoreStore,
    writers: &bulk::Writers,
    moved: &Post,
    bad: &[u8],
    shares: &mut FixedShares,
) {
    let a = moved.input.chat;
    let id = moved.id();
    let db = store.sync().unwrap();
    let report = Damaged {
        audience: a,
        target: Target::Record(id),
        raw_hash: *blake3::hash(bad).as_bytes(),
    };
    let before = small_snapshot(store);
    let high = db.high_water(a).unwrap();
    let failure = db.verified(a, id).unwrap_err();
    assert_eq!(failure.downcast_ref::<Damaged>(), Some(&report));
    let failure = store.commit_tx_plan(&moved.receive(true)).unwrap_err();
    shares.check(store);
    assert!(
        matches!(failure, CommitError::Damaged(d) if d == report),
        "{failure:?}"
    );
    assert_eq!(small_snapshot(store), before);
    let read = |s: &CoreStore| s.sync().unwrap().record(a, id).unwrap().unwrap();
    assert_eq!(read(store).damage, None);
    assert_eq!(read(store).sequence, Some(high));
    let mut book = store.load_key_book().unwrap();
    book.keys.retain(|k| k.sender_device != moved.input.device);
    let withdraw = TxPlan {
        key_base: Some(store.sync().unwrap().key_base()),
        key_book: Some(book),
        ..Default::default()
    };
    let generation = store.sync().unwrap().generation().unwrap();
    assert!(store.commit_tx_plan(&withdraw).unwrap().sync.work);
    shares.withdraw(store, a, moved.input.device, generation);
    let key = read(store).key_id.unwrap();
    assert!(
        !store
            .sync()
            .unwrap()
            .installed(a, moved.input.device, key)
            .unwrap()
    );
    // Both sides of the bad repeat are new, genuinely signed key waits.
    // Order by hour so that the damaged id is strictly in the middle.
    let stamp = moved.input.signed_time_ms.unwrap();
    let side = |offset| Post::new(writers, a, 42, 4, stamp + offset);
    let prefix = side(3_600_000);
    let suffix = side(-3_600_000);
    let repair = action(Action::Record {
        audience: a,
        origin: Some(session(a)),
        received_ms: moved.input.received_ms + 500,
        records: [&prefix, moved, &suffix]
            .into_iter()
            .map(|p| Incoming {
                envelope: p.envelope.clone(),
                plaintext: Some(Plaintext::KeyMissing),
            })
            .collect(),
    });
    let db = store.sync().unwrap();
    let jobs = db.jobs(0).unwrap();
    let generation = db.generation().unwrap();
    let inclusions = db.inclusions(a, 0, K).unwrap();
    assert!(matches!(store.commit_tx_plan(&repair),Err(CommitError::Damaged(d)) if d == report));
    shares.check(store);
    let db = store.sync().unwrap();
    assert_eq!(db.generation().unwrap(), generation);
    assert_eq!(db.jobs(0).unwrap(), jobs);
    assert_eq!(db.high_water(a).unwrap(), high);
    assert_eq!(db.inclusions(a, 0, K).unwrap(), inclusions);
    assert_eq!(small_snapshot(store), before);
    for p in [&prefix, &suffix] {
        assert!(db.record(a, p.id()).unwrap().is_none());
    }
    let damage = action(Action::Damage(report));
    let saved = store.commit_tx_plan(&damage).unwrap();
    shares.check(store);
    assert!(saved.sync.damaged.contains(&a));
    assert_eq!(read(store).sequence, None);
    assert_eq!(read(store).damage, Some(report.raw_hash));
    let result = store.commit_tx_plan(&repair).unwrap();
    shares.check(store);
    assert!(result.sync.included.contains(&a));
    assert_eq!(result.sync.outcomes, [Outcome::Stored; 3]);
    assert!(result.assigned_nrs.is_empty());
    for (p, seq) in [(&prefix, high + 1), (&suffix, high + 3)] {
        let row = store.sync().unwrap().record(a, p.id()).unwrap().unwrap();
        assert_eq!(row.raw, p.envelope.as_bytes());
        assert_eq!(row.status, Status::Key);
        assert_eq!(row.sequence, Some(seq));
    }
    let row = read(store);
    assert_eq!(row.status, Status::Admitted);
    assert_eq!(row.raw, moved.envelope.as_bytes());
    assert_eq!(row.received_ms, moved.input.received_ms);
    assert_eq!(row.sequence, Some(high + 2));
    assert_eq!(row.damage, None);
    assert!(!row.unavailable);
    assert_eq!(store.max_nr().unwrap(), 4);
    let stale = store.commit_tx_plan(&damage).unwrap();
    shares.check(store);
    assert!(stale.sync.damaged.is_empty());
    assert_eq!(read(store).damage, None);
    assert_eq!(read(store).sequence, Some(high + 2));
    assert_eq!(store.sync().unwrap().high_water(a).unwrap(), high + 3);
}

fn versions(trace: &mut Trace, index: u64, stamp: i64, limit: usize) {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("versions.sqlite"), builtin_features());
    let a = seed_aud(1);
    let mut store = open(core.clone());
    let (writers, mut shares) = prepare(&mut store, &[a], true);
    let parent = Post::new(&writers, a, index, 1, stamp);
    let other = Post::new(&writers, a, index + 1, 2, stamp + 1);
    let moved = Post::signed(
        &writers,
        AcceptedInput {
            payload: encode(&ChatPayload::Edit {
                posted_time_ms: stamp + 2,
                text: "edited".into(),
                link_preview: None,
                target: MessageRef {
                    device: parent.input.device,
                    event_id: parent.input.event_id,
                },
            })
            .unwrap(),
            signed_time_ms: Some(stamp + 2),
            received_ms: 50_003,
            ..other.input.clone()
        },
        3,
    );
    for (post, nr) in [(&parent, 1), (&other, 2), (&moved, 4)] {
        let result = store.commit_tx_plan(&post.receive(true)).unwrap();
        shares.check(&store);
        assert_eq!(
            result.assigned_nrs,
            [(a, post.input.device, post.input.event_id, nr)]
        );
    }
    let intact = || [parent.version(), moved.version()];
    check_pages(&store, &parent, &moved, 2, intact(), limit, trace);
    let initial = small_snapshot(&store);
    drop(store);
    let store = open(core.clone());
    shares.check(&store);
    assert_eq!(small_snapshot(&store), initial);
    drop(store);
    let bad = vec![0xff, 0];
    corrupt(
        &core,
        DiskCorruption::CorruptSyncRecord {
            audience_id: a,
            id: moved.id(),
            bytes: bad.clone(),
        },
    );
    let mut store = open(core.clone());
    check_pages(
        &store,
        &parent,
        &moved,
        2,
        [parent.version(), SnapshotVersion::Damaged],
        limit,
        trace,
    );
    shares.check(&store);
    repair_without_key(&mut store, &writers, &moved, &bad, &mut shares);
    check_pages(&store, &parent, &moved, 2, intact(), limit, trace);
    drop(store);
    corrupt(
        &core,
        DiskCorruption::DeleteSyncWinner {
            audience_id: a,
            device: moved.input.device,
            event_id: moved.input.event_id,
            id: moved.id(),
        },
    );
    let mut store = open(core);
    check_pages(
        &store,
        &parent,
        &moved,
        1,
        [parent.version(), SnapshotVersion::Damaged],
        limit,
        trace,
    );
    shares.finish(&mut store);
}

#[test]
fn saved_versions_survive_departures_and_missing_originals() {
    evidence::histories("versions", 100, |tc, trace| {
        let id = tc.draw(gs::integers::<u64>().max_value(u64::MAX - 1));
        let stamp = tc.draw(
            gs::integers::<i64>()
                .min_value(-7_200_000)
                .max_value(7_200_000),
        );
        let limit = if tc.draw(gs::booleans()) { 1 } else { 2 };
        versions(trace, id, stamp, limit);
    });
}

#[test]
fn repair_requires_the_saved_commitment_and_audience() {
    evidence::histories("repair-identity", 100, |tc, trace| {
        let dir = tempfile::tempdir().unwrap();
        let core = CoreConfig::persistent(dir.path().join("repair.sqlite"), builtin_features());
        let mut store = open(core.clone());
        let [a, b] = [seed_aud(1), seed_aud(2)];
        let (writers, shares) = prepare(&mut store, &[a, b], true);
        let event = tc.draw(gs::integers::<u64>());
        let seq = tc.draw(gs::integers::<u64>().min_value(1).max_value(1_000_000));
        let stamp = tc.draw(gs::integers::<i64>().min_value(1).max_value(3_599_998));
        let mut candidates = [stamp, stamp + 1].map(|s| Post::new(&writers, a, event, seq, s));
        candidates.sort_by_key(Post::id);
        let [winner, other] = candidates;
        assert!(winner.id() < other.id());
        let foreign = Post::new(&writers, b, event, seq, -stamp);
        let prefix = Post::new(&writers, b, event ^ 1, seq + 1, 3_600_000);
        let suffix = Post::new(&writers, b, event ^ 2, seq + 2, -3_600_001);
        let mut initial = [&winner, &foreign];
        if tc.draw(gs::booleans()) {
            initial.reverse();
        }
        for (nr, p) in (1i64..).zip(initial) {
            let result = store.commit_tx_plan(&p.receive(true)).unwrap();
            shares.check(&store);
            assert_eq!(result.sync.outcomes, [Outcome::Stored]);
            assert_eq!(
                result.assigned_nrs,
                [(p.input.chat, p.input.device, p.input.event_id, nr)]
            );
        }
        let mut expected = small_snapshot(&store);
        assert_eq!(expected.entries.len(), 2);
        let projected = expected
            .entries
            .iter_mut()
            .find(|e| e.chat == a.as_bytes())
            .unwrap();
        assert_eq!(projected.version, winner.version());
        assert_eq!(projected.payload, winner.input.payload);
        projected.version = SnapshotVersion::Damaged;
        drop(store);

        // A decodable original for the very same signer, event, author
        // sequence and hour. The saved winner commits to different bytes.
        let raw = other.envelope.as_bytes();
        corrupt(
            &core,
            DiskCorruption::CorruptSyncRecord {
                audience_id: a,
                id: winner.id(),
                bytes: raw.to_vec(),
            },
        );
        let mut store = open(core.clone());
        shares.check(&store);
        let db = store.sync().unwrap();
        let report = db
            .verified(a, winner.id())
            .unwrap_err()
            .downcast::<Damaged>()
            .unwrap();
        assert_eq!(report.audience, a);
        assert_eq!(report.target, Target::Record(winner.id()));
        assert_eq!(report.raw_hash, *blake3::hash(raw).as_bytes());
        let result = store
            .commit_tx_plan(&action(Action::Damage(report)))
            .unwrap();
        assert!(result.sync.damaged.contains(&a));

        let check = |store: &CoreStore, other_saved: bool| {
            shares.check(store);
            let db = store.sync().unwrap();
            let row = db.record(a, winner.id()).unwrap().unwrap();
            assert_eq!(row.raw, raw);
            assert_eq!(row.damage, Some(report.raw_hash));
            assert_eq!(row.status, Status::Admitted);
            assert_eq!(row.signer, winner.input.device);
            assert_eq!(row.event, Some(winner.input.event_id));
            assert_eq!(row.author_seq, Some(seq));
            assert_eq!(row.hour.map(|h| h.value()), winner.rank.0);
            assert_eq!(row.received_ms, winner.input.received_ms);
            assert_eq!((row.sequence, row.origin), (None, None));
            assert!(!row.delivered && !row.unavailable);
            assert_eq!(row.charge, 0);
            assert!(db.verified(a, winner.id()).unwrap().is_none());
            assert!(db.record(a, foreign.id()).unwrap().is_none());
            assert!(db.record(b, winner.id()).unwrap().is_none());
            for p in [&prefix, &suffix] {
                for room in [a, b] {
                    assert!(db.record(room, p.id()).unwrap().is_none());
                }
            }
            assert_eq!(db.high_water(b).unwrap(), 1);
            check_range(store, b, Set::Entries, &[foreign.rank], None, None, 1);
            assert_eq!(
                db.verified(b, foreign.id()).unwrap().unwrap().as_bytes(),
                foreign.envelope.as_bytes()
            );
            assert_eq!(db.high_water(a).unwrap(), 1 + i64::from(other_saved));
            let included = db.inclusions(a, 0, K).unwrap();
            assert_eq!(included.len(), usize::from(other_saved));
            let contender = db.record(a, other.id()).unwrap();
            if other_saved {
                let contender = contender.unwrap();
                assert_eq!(contender.status, Status::Admitted);
                assert_eq!(contender.raw, raw);
                assert_eq!(contender.damage, None);
                assert_eq!(contender.sequence, Some(2));
                assert_eq!(contender.origin, Some(session(a)));
                assert_eq!(included[0].key.id(), other.id());
                assert_eq!(included[0].sequence, 2);
            } else {
                assert!(contender.is_none());
            }
            let ranks = other_saved.then_some(other.rank);
            check_range(store, a, Set::Entries, ranks.as_slice(), None, None, 1);
            assert_eq!(small_snapshot(store), expected);
        };
        let mut other_saved = false;
        let binding_first = tc.draw(gs::booleans());
        for wrong_binding in [binding_first, !binding_first] {
            check(&store, other_saved);
            let db = store.sync().unwrap();
            let jobs = db.jobs(0).unwrap();
            let generation = db.generation().unwrap();
            let watch = store.watch_state();
            let tokens = [a, b].map(|chat| store.chat_token(chat));
            let event = if wrong_binding {
                // Both directions: roll back an exact repair on a foreign
                // tail, and refuse that original in B between two new posts.
                assert!(winner.rank > foreign.rank);
                assert!(prefix.rank > winner.rank && winner.rank > suffix.rank);
                let observe = |store: &CoreStore| {
                    let db = store.sync().unwrap();
                    [a, b].map(|room| {
                        (
                            db.inclusions(room, 0, K).unwrap(),
                            db.unconfirmed(room).unwrap(),
                            db.high_water(room).unwrap(),
                        )
                    })
                };
                let before = observe(&store);
                for (room, posts) in [
                    (a, vec![&winner, &foreign]),
                    (b, vec![&prefix, &winner, &suffix]),
                ] {
                    let batch = action(Action::Record {
                        audience: room,
                        records: posts
                            .into_iter()
                            .map(|p| Incoming {
                                envelope: p.envelope.clone(),
                                plaintext: Some(p.opened()),
                            })
                            .collect(),
                        origin: Some(session(room)),
                        received_ms: winner.input.received_ms + 1,
                    });
                    let failure = store.commit_tx_plan(&batch).unwrap_err();
                    assert!(
                        matches!(&failure, CommitError::Record(lalia_proto::wire::WireError::Decode(s))
                        if s.contains("WrongAudience")),
                        "{failure:?}"
                    );
                    assert_eq!(observe(&store), before);
                    assert_eq!(store.sync().unwrap().jobs(0).unwrap(), jobs);
                    assert_eq!(store.sync().unwrap().generation().unwrap(), generation);
                    assert!(!watch.has_changed().unwrap());
                    assert_eq!([a, b].map(|chat| store.chat_token(chat)), tokens);
                    check(&store, other_saved);
                }
                "wrongBinding"
            } else {
                // Record has no caller-supplied id. This exact copy of the
                // bytes at the damaged location must be stored separately.
                let result = store.commit_tx_plan(&other.receive(true)).unwrap();
                assert_eq!(result.sync.outcomes, [Outcome::Stored]);
                assert!(result.sync.included.contains(&a));
                assert!(result.sync.damaged.is_empty() && !result.sync.work);
                assert!(result.assigned_nrs.is_empty() && result.visible_changed_chats.is_empty());
                other_saved = true;
                "wrongCommitment"
            };
            assert!(!watch.has_changed().unwrap());
            assert_eq!([a, b].map(|chat| store.chat_token(chat)), tokens);
            let db = store.sync().unwrap();
            assert_eq!(db.jobs(0).unwrap(), jobs);
            assert_eq!(db.generation().unwrap(), generation);
            check(&store, other_saved);
            trace.observed("SD", "repair", "damaged", event, "damaged");
        }
        drop(store);
        let mut store = open(core.clone());
        check(&store, true);
        let result = store.commit_tx_plan(&winner.receive(true)).unwrap();
        assert_eq!(result.sync.outcomes, [Outcome::Stored]);
        assert!(result.assigned_nrs.is_empty());
        let db = store.sync().unwrap();
        let row = db.record(a, winner.id()).unwrap().unwrap();
        assert_eq!(row.damage, None);
        assert_eq!(row.raw, winner.envelope.as_bytes());
        assert_eq!(row.sequence, Some(3));
        assert_eq!(row.received_ms, winner.input.received_ms);
        assert_eq!(db.high_water(a).unwrap(), 3);
        check_range(
            &store,
            a,
            Set::Entries,
            &[winner.rank, other.rank],
            None,
            None,
            1,
        );
        let repaired = small_snapshot(&store);
        assert_eq!(repaired.next_nr, expected.next_nr);
        let row = repaired
            .entries
            .iter()
            .find(|e| e.chat == a.as_bytes())
            .unwrap();
        assert_eq!(row.version, winner.version());
        assert_eq!(row.payload, winner.input.payload);
        drop(store);

        // Both can lose their sequence, and one of them its whole record.
        // A peer sends that one again, and the view must not change.
        let which = tc.draw(gs::integers::<u8>().max_value(2));
        let gone = match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => None,
            1 => Some(&winner),
            _ => Some(&other),
        };
        let is_gone = |id| gone.is_some_and(|p| p.id() == id);
        let audience_id = a;
        let mut lost = BTreeSet::new();
        for (n, id) in [(0, winner.id()), (1, other.id())] {
            if is_gone(id) {
                corrupt(&core, DiskCorruption::LoseSyncRecord { audience_id, id });
                lost.insert(id);
            } else if which != n {
                corrupt(&core, DiskCorruption::LoseSyncSequence { audience_id, id });
                lost.insert(id);
            }
        }
        let mut store = open(core.clone());
        // The job lists every record of the signer without a sequence, also
        // one whose key was not read yet.
        let relist =
            |store: &mut CoreStore, lost: &mut BTreeSet<EntryHash>, places: &mut Vec<EntryHash>| {
                let jobs = store.sync().unwrap().jobs(0).unwrap();
                let kind = lalia_core::sync::JobKind::Inclusion;
                if let Some(job) = jobs.into_iter().find(|j| j.position.kind == kind) {
                    let page = Action::Page {
                        position: job.position,
                        opened: vec![],
                        seal: None,
                    };
                    store.commit_tx_plan(&action(page)).unwrap();
                    places.extend(lost.iter().filter(|&&id| !is_gone(id)));
                    lost.retain(|&id| is_gone(id));
                }
            };
        let mut read = BTreeSet::new();
        let mut places = Vec::new();
        // A peer can push the lost record before its key is read, or later.
        let mut early = tc.draw(gs::booleans());
        let whole = lalia_proto::sync::Range::whole(Set::Entries);
        loop {
            if let Some(p) = gone.filter(|_| std::mem::take(&mut early)) {
                let result = store.commit_tx_plan(&p.receive(true)).unwrap();
                assert_eq!(result.sync.outcomes, [Outcome::Stored]);
                assert!(result.assigned_nrs.is_empty());
                assert!(lost.remove(&p.id()));
                places.push(p.id());
            }
            let Err(error) = ({ store.sync().unwrap().keys(a, whole, None, K) }) else {
                if lost.is_empty() {
                    break;
                }
                relist(&mut store, &mut lost, &mut places);
                early = !lost.is_empty();
                continue;
            };
            let report = error.downcast::<Damaged>().unwrap();
            let Target::Key(Set::Entries, key) = report.target else {
                panic!("unexpected report {report:?}")
            };
            assert_eq!(report.audience, a);
            assert!(lost.contains(&key.id()) && read.insert(key.id()));
            let result = store
                .commit_tx_plan(&action(Action::Damage(report)))
                .unwrap();
            assert!(result.sync.damaged.contains(&a));
            // A second report finds nothing to do.
            let result = store
                .commit_tx_plan(&action(Action::Damage(report)))
                .unwrap();
            assert!(!result.applied && result.sync.damaged.is_empty());
            if lost.is_subset(&read) {
                let left = [&winner, &other].into_iter();
                let left = left.filter(|p| !lost.contains(&p.id()));
                let ranks: Vec<_> = left.map(|p| p.rank).collect();
                check_range(&store, a, Set::Entries, &ranks, None, None, 1);
            }
            assert!(is_gone(key.id()) || !store.sync().unwrap().ready(a).unwrap());
            if tc.draw(gs::booleans()) {
                relist(&mut store, &mut lost, &mut places);
            }
        }
        let db = store.sync().unwrap();
        assert!(db.ready(a).unwrap());
        let last = places.len();
        assert_eq!(db.high_water(a).unwrap(), 3 + i64::try_from(last).unwrap());
        for p in [&winner, &other] {
            let row = db.record(a, p.id()).unwrap().unwrap();
            assert_eq!(row.raw, p.envelope.as_bytes());
            if let Some(at) = places.iter().position(|&id| id == p.id()) {
                let sequence = 4 + i64::try_from(at).unwrap();
                let origin = is_gone(p.id()).then(|| session(a));
                assert_eq!((row.sequence, row.origin), (Some(sequence), origin));
            }
        }
        let ranks = [winner.rank, other.rank];
        check_range(&store, a, Set::Entries, &ranks, None, None, 1);
        assert_eq!(small_snapshot(&store), repaired);
        shares.finish(&mut store);
    });
}
