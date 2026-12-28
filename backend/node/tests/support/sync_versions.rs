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
    (version, payload): (SnapshotVersion, &[u8]),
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
    for (row, post, version, payload) in [
        (first, parent, parent.version(), &*parent.input.payload),
        (last, moved, version, payload),
    ] {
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
        // What it says stands only in its record. A snapshot shows what is
        // saved, also a wrong text. The window must not.
        assert_eq!(row.payload, payload);
        assert_eq!(row.stamp, post.input.signed_time_ms);
    }
}

fn repair_between_waits(store: &mut CoreStore, moved: &Post, bad: &[u8], shares: &FixedShares) {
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
    let forget = TxPlan {
        key_base: Some(store.sync().unwrap().key_base()),
        key_book: Some(book),
        ..Default::default()
    };
    // Saved records are opened and made again with their keys.
    let failure = store.commit_tx_plan(&forget).unwrap_err();
    assert!(
        format!("{failure:?}").contains("key book lost a key"),
        "{failure:?}"
    );
    shares.check(store);
    assert_eq!(small_snapshot(store), before);
    let key = read(store).key_id.unwrap();
    assert!(
        store
            .sync()
            .unwrap()
            .installed(a, moved.input.device, key)
            .unwrap()
    );
    // Both sides of the bad repeat are new, genuinely signed key waits.
    let (writers, ..) = bulk::prepare_named(&[a], 2, "not installed");
    // Order by hour so that the damaged id is strictly in the middle.
    let stamp = moved.input.signed_time_ms.unwrap();
    let side = |offset| Post::new(&writers, a, 42, 4, stamp + offset);
    let prefix = side(3_600_000);
    let suffix = side(-3_600_000);
    let repair = action(Action::Record {
        audience: a,
        origin: Some(session(a)),
        records: [
            (&prefix, Plaintext::KeyMissing),
            (moved, moved.opened()),
            (&suffix, Plaintext::KeyMissing),
        ]
        .into_iter()
        .map(|(p, plaintext)| Incoming {
            envelope: p.envelope.clone(),
            plaintext: Some(plaintext),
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

#[derive(Clone, Copy)]
enum Damage {
    Text,
    Signature,
    Number,
}

fn versions(trace: &mut Trace, index: u64, stamp: i64, limit: usize, part: Option<Damage>) {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("versions.sqlite"), builtin_features());
    let a = seed_aud(1);
    let mut store = open(core.clone());
    let (writers, shares) = prepare(&mut store, &[a], true);
    let parent = Post::new(&writers, a, index, 1, stamp);
    let other = Post::new(&writers, a, index + 1, 2, stamp + 1);
    let moved = Post::signed(
        &writers,
        AcceptedInput {
            payload: encode(&ChatPayload::Edit {
                posted_time_ms: stamp + 2,
                text: "edited".into(),
                mentioned_member_ids: Some(vec![seed_member(1)]),
                link_preview: None,
                origin: None,
                target: MessageRef {
                    device: parent.input.device,
                    event_id: parent.input.event_id,
                },
            })
            .unwrap(),
            signed_time_ms: Some(stamp + 2),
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
    let intact = || (moved.version(), &*moved.input.payload);
    check_pages(&store, &parent, &moved, 2, intact(), limit, trace);
    let initial = small_snapshot(&store);
    drop(store);
    let store = open(core.clone());
    shares.check(&store);
    assert_eq!(small_snapshot(&store), initial);
    drop(store);
    let bytes = vec![0xff, 0];
    let (audience_id, id) = (a, moved.id());
    let wrong = chat_command::other_text(moved.input.payload.clone());
    let saved = match &part {
        None => [].as_slice(),
        Some(Damage::Text) => &wrong,
        Some(_) => &moved.input.payload,
    };
    let fault = match &part {
        None => DiskCorruption::CorruptSyncRecord {
            audience_id,
            id,
            bytes: bytes.clone(),
        },
        // The signed bytes are made of parts, and one of them is another now.
        Some(part) => DiskCorruption::CorruptSyncPart {
            audience_id,
            id,
            part: match part {
                Damage::Text => SyncPart::Body(wrong.clone()),
                Damage::Signature => {
                    SyncPart::Signature(chat_command::other_signature(moved.envelope.as_bytes()))
                }
                Damage::Number => SyncPart::Number(moved.sequence + 1),
            },
        },
    };
    corrupt(&core, fault);
    let mut store = open(core.clone());
    let bad = store.sync().unwrap().record(a, id).unwrap().unwrap().raw;
    assert_eq!(bad == bytes, part.is_none());
    assert_ne!(bad, moved.envelope.as_bytes());
    check_pages(
        &store,
        &parent,
        &moved,
        2,
        (SnapshotVersion::Damaged, saved),
        limit,
        trace,
    );
    shares.check(&store);
    repair_between_waits(&mut store, &moved, &bad, &shares);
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
        (SnapshotVersion::Damaged, &[]),
        limit,
        trace,
    );
    // The edit cannot be read, so nobody knows what the message says. Neither
    // a rebuild nor what comes after it may show it without the edit.
    let hidden = |store: &CoreStore| {
        let items = small_snapshot(store).items;
        let failed = lalia_node::ItemStatus::Failed as i64;
        assert!(!items.is_empty() && items.iter().all(|i| i.status == failed));
    };
    store.rebuild_view(a, store.view_version()).unwrap();
    lalia_core::observe::old::rebuild(&mut store).unwrap();
    hidden(&store);
    let reaction = Post::signed(
        &writers,
        AcceptedInput {
            payload: encode(&ChatPayload::Reaction {
                posted_time_ms: stamp + 3,
                target: MessageRef {
                    device: parent.input.device,
                    event_id: parent.input.event_id,
                },
                emoji: "👍".into(),
                desired: lalia_proto::chat::ReactionState::Present,
            })
            .unwrap(),
            event_id: seed_event(index.wrapping_add(2)),
            signed_time_ms: Some(stamp + 3),
            ..other.input.clone()
        },
        4,
    );
    store.commit_tx_plan(&reaction.receive(true)).unwrap();
    hidden(&store);
    shares.finish(&mut store);
}

/// A message that is alone in its item is damaged, and then its edit comes. A
/// good copy of the message has to find the edit.
fn edited_while_damaged(index: u64, stamp: i64) {
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let stores = [false, true].map(|damaged| {
        let path = dir.path().join(format!("{damaged}.sqlite"));
        let core = CoreConfig::persistent(path, builtin_features());
        let mut store = open(core.clone());
        let (writers, shares) = prepare(&mut store, &[a], true);
        let message = Post::new(&writers, a, index, 1, stamp);
        let edit = Post::signed(
            &writers,
            AcceptedInput {
                payload: encode(&ChatPayload::Edit {
                    posted_time_ms: stamp + 1,
                    text: "edited".into(),
                    mentioned_member_ids: None,
                    link_preview: None,
                    origin: None,
                    target: MessageRef {
                        device: message.input.device,
                        event_id: message.input.event_id,
                    },
                })
                .unwrap(),
                event_id: seed_event(index + 1),
                signed_time_ms: Some(stamp + 1),
                ..message.input.clone()
            },
            2,
        );
        store.commit_tx_plan(&message.receive(true)).unwrap();
        if damaged {
            drop(store);
            let bytes = vec![0xff, 0];
            let report = Damaged {
                audience: a,
                target: Target::Record(message.id()),
                raw_hash: *blake3::hash(&bytes).as_bytes(),
            };
            corrupt(
                &core,
                DiskCorruption::CorruptSyncRecord {
                    audience_id: a,
                    id: message.id(),
                    bytes,
                },
            );
            store = open(core);
            store
                .commit_tx_plan(&action(Action::Damage(report)))
                .unwrap();
        }
        store.commit_tx_plan(&edit.receive(true)).unwrap();
        // One message and not two, also before the good copy comes.
        let items = small_snapshot(&store).items;
        assert_eq!(items.len(), 1);
        // An ordinary message has a number below zero here.
        assert!(items[0].row > 0, "it has an edit: {:?}", items[0]);
        let counted = (items[0].unread, items[0].count);
        if damaged {
            store.commit_tx_plan(&message.receive(true)).unwrap();
        }
        let shown = small_snapshot(&store).items;
        shares.finish(&mut store);
        let shown = shown
            .into_iter()
            .map(|i| (i.status, i.stamp, i.unread, i.count, i.data, i.text))
            .collect::<Vec<_>>();
        (counted, shown)
    });
    assert_eq!(stores[0].1.len(), 1);
    assert_eq!(stores[1], stores[0]);
}

// The winning text arrives before both the text it replaces and its creator.
// The spelling in the text is deliberately unrelated to the signed IDs.
fn edits_before_original() {
    let a = seed_aud(1);
    for (edits, names, losing, move_winner) in [
        (2, false, true, false),
        (2, true, false, false),
        (2, true, true, false),
        (256, true, false, false),
        (257, true, false, false),
        (2, true, false, true),
        (2, true, true, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let core = CoreConfig::persistent(dir.path().join("reverse.sqlite"), builtin_features());
        let mut db = open(core.clone());
        let (writers, shares) = prepare(&mut db, &[a], true);
        let post = Post::new(&writers, a, 1, 1, 1);
        let last = edits + 1;
        db.commit_tx_plan(&TxPlan {
            listed: Some(vec![a]),
            ..Default::default()
        })
        .unwrap();
        let app = edits == 2;
        if app {
            db.watch_edits();
        }
        let mut versions = Vec::new();
        for n in (2..=last).rev() {
            let include = if n == last { names } else { n == 2 && losing };
            let edit = ChatPayload::Edit {
                target: MessageRef {
                    device: post.input.device,
                    event_id: post.input.event_id,
                },
                text: format!("version {n}"),
                posted_time_ms: n,
                mentioned_member_ids: (n == last || n % 2 == 0)
                    .then(|| include.then(|| seed_member(1)).into_iter().collect()),
                link_preview: None,
                origin: None,
            };
            let sequence = u64::try_from(n).unwrap();
            let input = AcceptedInput {
                event_id: seed_event(sequence),
                payload: encode(&edit).unwrap(),
                signed_time_ms: Some(n),
                ..post.input.clone()
            };
            let edit = Post::signed(&writers, input, sequence);
            db.commit_tx_plan(&edit.receive(true)).unwrap();
            if app {
                versions.push(edit);
            }
        }
        assert!(small_snapshot(&db).items.is_empty());
        db.commit_tx_plan(&post.receive(true)).unwrap();
        shares.finish(&mut db);
        let calls = |db: &CoreStore| {
            let mut kept = 0;
            db.recent_edits(a, 0, &BTreeSet::new(), |_, _| {
                kept += 1;
                Ok(())
            })
            .unwrap();
            assert_eq!(db.pending_edits(a).count(), kept);
            kept
        };
        assert_eq!(calls(&db), usize::from(app && names));
        let check = |db: &CoreStore| {
            let rows = small_snapshot(db).items;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].text, Some(format!("version {last}")));
            let data: lalia_node::ChatItemData = decode(&rows[0].data).unwrap();
            assert!(!data.mentions_me);
            let ctx = WindowVerifyCtx {
                network_id: network(),
                show_damaged: false,
            };
            let worker = RebuildWorker::default();
            let page = db
                .window_with_worker::<ChatFeature>(
                    a,
                    &worker,
                    None,
                    WindowPart::Newest,
                    1,
                    Some(ctx),
                )
                .unwrap();
            let [
                WindowRow::Item {
                    recipients,
                    view,
                    item_key,
                    ..
                },
            ] = page.rows.as_slice()
            else {
                panic!("no verified edit")
            };
            assert_eq!(view.data, rows[0].data);
            assert_eq!(*recipients, Some((1, names)));
            let first = db
                .first_addition::<ChatFeature>(
                    a,
                    item_key,
                    (ChatFeature::EDIT, post.input.author),
                    1,
                    |bytes| Ok(ChatFeature::edit_names(bytes, seed_member(1))?),
                )
                .unwrap();
            assert_eq!(first, names && !losing && edits <= 256);
            item_key.clone()
        };
        let key = check(&db);
        if move_winner {
            // The entry for version 3 becomes a separate post. Version 2
            // (arrival 2) now wins, even though it did not just arrive.
            let moved = Post::new(&writers, a, 3, 4, 4);
            db.commit_tx_plan(&moved.receive(true)).unwrap();
            db.seen_edits(vec![(a, key.clone(), 1)]);
            assert_eq!(db.pending_edits(a).count(), usize::from(losing));
            db.seen_edits(vec![(a, key, 2)]);
            assert_eq!(db.pending_edits(a).count(), 0);
            continue;
        }
        if app {
            // Losing text does not supply the name. Losing the post or
            // the winning text withdraws the call. Repair stays silent.
            let needed = if losing && names { &post } else { &versions[0] };
            let tokens = |db: &CoreStore| (db.chat_token(a), db.history_token(a));
            for (entry, expected) in [(&versions[1], usize::from(names)), (needed, 0)] {
                let before = tokens(&db);
                let saved = small_snapshot(&db).items;
                let result = db.commit_tx_plan(&entry.damage()).unwrap();
                assert_eq!(
                    result.visible_changed_chats.contains(&a),
                    entry.id() == post.id()
                );
                assert_eq!(small_snapshot(&db).items, saved);
                assert_eq!(calls(&db), expected);
                let damaged = tokens(&db);
                assert_ne!(damaged.0, before.0);
                assert_ne!(damaged.1, before.1);
                db.commit_tx_plan(&entry.receive(true)).unwrap();
                assert_eq!(calls(&db), expected);
                assert_ne!(db.chat_token(a), damaged.0);
                assert_ne!(db.history_token(a), damaged.1);
                check(&db);
            }
        }
        drop(db);
        let mut db = open(core);
        assert_eq!(db.pending_edits(a).count(), 0);
        check(&db);
        db.rebuild_view(a, db.view_version()).unwrap();
        lalia_core::observe::old::rebuild(&mut db).unwrap();
        check(&db);
    }
}

#[test]
fn saved_versions_survive_departures_and_missing_originals() {
    edits_before_original();
    evidence::histories("versions", 100, |tc, trace| {
        let id = tc.draw(gs::integers::<u64>().max_value(u64::MAX - 1));
        let stamp = tc.draw(
            gs::integers::<i64>()
                .min_value(-7_200_000)
                .max_value(7_200_000),
        );
        let limit = if tc.draw(gs::booleans()) { 1 } else { 2 };
        let part = match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => None,
            1 => Some(Damage::Text),
            2 => Some(Damage::Signature),
            _ => Some(Damage::Number),
        };
        versions(trace, id, stamp, limit, part);
        edited_while_damaged(id, stamp);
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
        projected.payload.clear();
        // It keeps its place and its count.
        let mut items = expected.items.iter_mut();
        let shown = items.find(|i| i.chat == a.as_bytes()).unwrap();
        shown.status = lalia_node::ItemStatus::Failed as i64;
        shown.data.clear();
        shown.text = None;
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
        let mut repaired = small_snapshot(&store);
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
        drop(store);

        // The version that counts is lost, and a later one that says the same
        // comes first. It takes over the place, and the lost one stays older.
        let id = winner.id();
        corrupt(&core, DiskCorruption::LoseSyncRecord { audience_id, id });
        let mut store = open(core.clone());
        let later = Post::signed(&writers, winner.input.clone(), seq + 1);
        let next = (a, later.input.device);
        repaired.next_author_seq.insert(next, seq + 2);
        for post in [&later, &winner] {
            let result = store.commit_tx_plan(&post.receive(true)).unwrap();
            assert_eq!(result.sync.outcomes, [Outcome::Stored]);
            assert!(result.assigned_nrs.is_empty());
            for e in &mut repaired.entries {
                if e.chat == a.as_bytes() {
                    e.version = later.version();
                }
            }
            assert_eq!(small_snapshot(&store), repaired);
        }
        drop(store);

        // One with another time is not the lost one. It comes as a new entry.
        let id = later.id();
        corrupt(&core, DiskCorruption::LoseSyncRecord { audience_id, id });
        let mut store = open(core.clone());
        let moved = Post::new(&writers, a, event, seq + 2, 3_600_000);
        let result = store.commit_tx_plan(&moved.receive(true)).unwrap();
        let place = (a, moved.input.device, moved.input.event_id);
        let nr = repaired.next_nr + 1;
        assert_eq!(result.assigned_nrs, [(place.0, place.1, place.2, nr)]);
        drop(store);

        // An app that does not know the feature saves no time. For one that
        // knows it and cannot read the entry, any version is the lost one. One
        // that it can read comes as a new entry.
        let mut next = nr + 1;
        for (n, reads) in [(3, false), (4, true)] {
            let lost = Post::new(&writers, a, event ^ n, seq + n, stamp);
            let mut input = lost.input.clone();
            if !reads {
                input.payload = vec![0xff];
            }
            input.signed_time_ms = Some(stamp + 1);
            let came = Post::signed(&writers, input, seq + n + 2);
            let mut older = core.clone();
            older.features.clear();
            let mut store = open(older);
            let place = (a, lost.input.device, lost.input.event_id);
            let result = store.commit_tx_plan(&lost.receive(true)).unwrap();
            assert_eq!(result.assigned_nrs, [(place.0, place.1, place.2, next)]);
            drop(store);
            let id = lost.id();
            corrupt(&core, DiskCorruption::LoseSyncRecord { audience_id, id });
            let mut store = open(core.clone());
            let result = store.commit_tx_plan(&came.receive(true)).unwrap();
            assert_eq!(result.sync.outcomes, [Outcome::Stored]);
            next += i64::from(reads);
            let new = reads.then_some((place.0, place.1, place.2, next));
            assert_eq!(result.assigned_nrs, Vec::from_iter(new));
            let entries = small_snapshot(&store).entries;
            let entry = entries.iter().find(|e| e.version == came.version());
            let entry = entry.unwrap();
            assert_eq!(entry.nr, next);
            // Now it has a time: the one that its content says, which is still
            // the first. One that cannot be read stands where its public hour
            // begins.
            let hour = lalia_proto::sync::Hour::from_stamp(stamp + 1).unwrap();
            let time = if reads { stamp } else { hour.placement() };
            assert_eq!(entry.stamp, Some(time));
            next += 1;
        }
        let mut store = open(core.clone());
        shares.finish(&mut store);
    });
}
