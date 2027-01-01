//! Signed originals through the ordinary commit and page protocol.
use super::*;
use lalia_core::sync::JobKind;
use lalia_proto::ids::{DeviceId, EventId};
use lalia_proto::sync_gate::Erase;

fn erase(writers: &bulk::Writers, mut post: Post, names: &[(DeviceId, EventId)]) -> Post {
    let mut body: EncryptedEntryBody = decode(&post.envelope.payload).unwrap();
    body.erase = Erase::new(names.iter().copied()).unwrap();
    post.envelope = sign_encrypted_entry(&writers[&post.input.device].signer, &body).unwrap();
    post.rank.1 = *record_id(&post.envelope).as_bytes();
    post
}

fn batch(posts: &[&Post], installed: bool) -> TxPlan {
    let a = posts[0].input.chat;
    action(Action::Record {
        audience: a,
        records: posts
            .iter()
            .map(|post| Incoming {
                envelope: post.envelope.clone(),
                plaintext: Some(if installed {
                    post.opened()
                } else {
                    Plaintext::KeyMissing
                }),
            })
            .collect(),
        origin: Some(session(a)),
    })
}

fn sibling(writers: &bulk::Writers, a: AudienceId, device: u8, event: u64, sequence: u64) -> Post {
    let mut input = Post::new(writers, a, event, sequence, 100).input;
    input.device = seed_dev(device);
    input.author = AuthorId::Member(seed_member(1));
    Post::signed(writers, input, sequence)
}

fn with_file(writers: &bulk::Writers, post: Post, hash: lalia_proto::ids::BlobHash) -> Post {
    let mut input = post.input;
    let mut payload: ChatPayload = decode(&input.payload).unwrap();
    let ChatPayload::Post { attachments, .. } = &mut payload else {
        unreachable!()
    };
    *attachments = Some(vec![lalia_proto::chat::AttachmentRef {
        blob_hash: hash,
        size: 11,
        name: "tea.txt".into(),
        mime: None,
        blind_ref: None,
        width: None,
        height: None,
    }]);
    input.payload = encode(&payload).unwrap();
    Post::signed(writers, input, post.sequence)
}

#[test]
fn erased_message_leaves_search_unread_and_files_but_house_keeps_received_bytes() {
    use lalia_core::house::Decision;
    use lalia_proto::chat::MessageRef;
    use lalia_proto::ids::BlobHash;
    use std::collections::BTreeSet;

    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let d = seed_dev(2);
    let hash = BlobHash::from_bytes([27; 32]);
    let mut core = CoreConfig::persistent(dir.path().join("files.sqlite"), builtin_features());
    core.house = true;
    let mut store = open(core.clone());
    let (writers, shares) = prepare(&mut store, &[a], true);
    store
        .commit_tx_plan(&TxPlan {
            listed: Some(vec![a]),
            ..Default::default()
        })
        .unwrap();
    store.watch_edits();
    store
        .inventory_house(Default::default(), Vec::new(), true)
        .unwrap();
    let post = with_file(&writers, Post::new(&writers, a, 1, 1, 1), hash);
    let target = MessageRef {
        device: d,
        event_id: seed_event(1),
    };
    let edit = ChatPayload::Edit {
        target,
        text: "peppermint".into(),
        posted_time_ms: 2,
        mentioned_member_ids: Some(vec![seed_member(1)]),
        link_preview: None,
        origin: None,
    };
    let edit = Post::signed(
        &writers,
        AcceptedInput {
            event_id: seed_event(2),
            signed_time_ms: Some(2),
            payload: encode(&edit).unwrap(),
            ..post.input.clone()
        },
        2,
    );
    store.commit_tx_plan(&post.receive(true)).unwrap();
    store.commit_tx_plan(&edit.receive(true)).unwrap();
    shares.finish(&mut store);
    while store.scan_house().unwrap() {}
    store.begin_house().unwrap();
    assert_eq!(
        store.next_house(None, 11).unwrap(),
        [(a, Decision::Reserved)]
    );
    store.file_arrived(a, hash, 11).unwrap();
    let check = |store: &CoreStore, expected: usize| {
        let mut search = Search::new(Words::new("peppermint"), Place::Both, [a]);
        let mut reader = store.search_source(network()).unwrap().open().unwrap();
        let (hits, end) = reader.answer::<ChatFeature>(&mut search, Pace::default(), || true);
        assert!(matches!(end, End::Done), "{end:?}");
        assert_eq!(hits.len(), expected);
        assert_eq!(search.unreadable, 0);
        let mut unread = 0;
        store
            .unread_above(a, FeatureLabel::Chat, 0, |_| {
                unread += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(unread, expected);
        let mut calls = 0;
        store
            .recent_edits(a, 0, &BTreeSet::new(), |_, _| {
                calls += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(calls, expected);
        assert_eq!(store.pending_edits(a).count(), expected);
        assert_eq!(store.uses_of_file(hash).unwrap().len(), expected);
        assert_eq!(store.house_pins().unwrap(), [hash].into());
        assert_eq!(store.house_progress().unwrap().bytes, 11);
        assert!(store.store_damage_rows().unwrap().is_empty());
    };
    check(&store, 1);
    let mut input = Post::new(&writers, a, 3, 3, 3).input;
    input.payload = encode(&ChatPayload::Withdraw {
        target,
        posted_time_ms: 3,
    })
    .unwrap();
    let signed = erase(
        &writers,
        Post::signed(&writers, input, 3),
        &[(d, seed_event(1)), (d, seed_event(2))],
    );
    store.commit_tx_plan(&signed.receive(true)).unwrap();
    check(&store, 0);
    drop(store);
    let mut store = open(core);
    lalia_core::observe::old::rebuild(&mut store).unwrap();
    check(&store, 0);
    let pins = store.house_pins().unwrap();
    assert_eq!(
        store.collect_files(None, 0, &pins).unwrap().keep,
        [hash].into()
    );
}

#[test]
fn bridge_records_keep_their_sequence_even_when_the_bridge_names_them() {
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let core = CoreConfig::persistent(dir.path().join("bridge.sqlite"), builtin_features());
    let (mut store, writers) = writer_names::reader(1, core.clone());
    // As on reopen, the sibling writes for the local member.
    let me = AuthorId::Member(seed_member(1));
    store.set_local_author(Some(me));
    let bridge = seed_dev(2);
    let old = Post::new(&writers, a, 1, 1, 100);
    let other = sibling(&writers, a, 3, 3, 1);
    let signed = erase(
        &writers,
        Post::new(&writers, a, 2, 2, 100),
        &[(bridge, seed_event(1)), (seed_dev(3), seed_event(3))],
    );
    let claim = erase(
        &writers,
        sibling(&writers, a, 3, 4, 2),
        &[(bridge, seed_event(1))],
    );
    store
        .commit_tx_plan(&batch(&[&old, &other, &signed, &claim], true))
        .unwrap();
    drop(store);
    let store = open(core);
    let read = store.sync().unwrap();
    assert_eq!(read.last_without_hole(a, bridge).unwrap(), Some(2));
    let page = store
        .window_with_worker::<ChatFeature>(
            a,
            &RebuildWorker::default(),
            None,
            WindowPart::Newest,
            20,
            Some(WindowVerifyCtx {
                network_id: network(),
                show_damaged: false,
            }),
        )
        .unwrap();
    assert_eq!(page.rows.len(), 4);
    let outside = AuthorId::Device(bridge);
    for (p, author, eligible) in [
        (&old, outside, false),
        (&other, me, true),
        (&signed, outside, false),
        (&claim, me, false),
    ] {
        let key = (p.input.device, p.input.event_id);
        assert!(page.rows.iter().any(
            |row| matches!(row, WindowRow::Item {entry: Some(id), author: Some(by), can_erase, ..}
            if *id == key && *by == author && *can_erase == eligible)
        ));
        assert_eq!(
            read.verified(a, p.id()).unwrap().unwrap().as_bytes(),
            p.envelope.as_bytes()
        );
    }
}

#[test]
fn permanent_delete_refuses_a_page_child_and_a_protected_winner_before_signing() {
    use lalia_node::{
        ChatCommand, CommandActor, CommandOutcome, CommandRefusal, CommandRequest, EventKey,
    };
    use lalia_proto::chat::MessageRef;
    use lalia_proto::page::{Message, pack};

    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let d = seed_dev(3);
    let mut store = open(CoreConfig::persistent(
        dir.path().join("own.sqlite"),
        builtin_features(),
    ));
    let (writers, _) = prepare(&mut store, &[a], true);
    let own = |n| sibling(&writers, a, 3, n, n);
    let ordinary = own(1);
    let protected = erase(&writers, own(2), &[(d, seed_event(99))]);
    let mut page = own(4);
    page.input.payload = pack(&[Message {
        event: seed_event(3),
        sequence: 3,
        feature: FeatureLabel::Chat,
        payload: own(3).input.payload,
    }])
    .unwrap();
    let writer = &writers[&d];
    let entry = writer.entry(FeatureLabel::Page, &page.input, 4);
    let mut body: EncryptedEntryBody = decode(&entry.envelope.payload).unwrap();
    body.hour = Some(0);
    page.envelope = sign_encrypted_entry(&writer.signer, &body).unwrap();
    page.rank = (body.hour, *record_id(&page.envelope).as_bytes());
    store
        .commit_tx_plan(&batch(&[&ordinary, &protected, &page], true))
        .unwrap();
    let rows = store
        .window_with_worker::<ChatFeature>(
            a,
            &RebuildWorker::default(),
            None,
            WindowPart::Newest,
            20,
            Some(WindowVerifyCtx {
                network_id: network(),
                show_damaged: false,
            }),
        )
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 3);
    for n in [2, 3, 1] {
        let event_id = seed_event(n);
        assert!(rows.iter().any(
            |row| matches!(row, WindowRow::Item {entry: Some(key), can_erase, ..}
            if *key == (d, event_id) && *can_erase == (n == 1))
        ));
        if n == 1 {
            // The menu was right, but the original was damaged before T2.
            store.commit_tx_plan(&ordinary.damage()).unwrap();
        }
        let actor = CommandActor {
            author: AuthorId::Member(seed_member(1)),
            device: seed_dev(1),
            event_key: EventKey::of(seed_sk(1).as_bytes()),
            action_id: format!("delete-{n}"),
        };
        let req = CommandRequest {
            chat: a,
            action_id: actor.action_id.clone(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: ChatCommand::Delete {
                target: MessageRef {
                    device: d,
                    event_id,
                },
                for_good: true,
            },
        };
        let (answer, staged, result) = store.execute_command_tx::<ChatFeature, ()>(
            &req,
            lalia_core::tx::CommandSource::Ordinary,
            &[],
            &actor,
            101,
            |_, _, _, _| panic!("signed an ineffective deletion"),
        );
        assert_eq!(answer, CommandOutcome::Refused(CommandRefusal::NotFound));
        assert!(staged.is_none() && !result.applied);
    }
    assert!(small_snapshot(&store).sent.is_empty());
}

#[test]
fn permanent_delete_answers_after_255_edits_and_finishes_after_restart() {
    use lalia_core::{AcceptedEntryWrite, StagedEnvelopeWrite};
    use lalia_node::{ChatCommand, CommandActor, CommandOutcome, CommandRequest, EventKey};
    use lalia_proto::chat::MessageRef;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long-edit.sqlite");
    let core = CoreConfig::persistent(&path, builtin_features());
    let mut store = open(core.clone());
    let a = seed_aud(1);
    let (writers, _) = prepare(&mut store, &[a], true);
    let target = MessageRef {
        device: seed_dev(3),
        event_id: seed_event(1),
    };
    let original = sibling(&writers, a, 3, 1, 1);
    store.commit_tx_plan(&original.receive(true)).unwrap();
    let edits: Vec<_> = (2..=258)
        .map(|n| {
            let mut input = sibling(&writers, a, 3, n, n).input;
            input.payload = encode(&ChatPayload::Edit {
                target,
                text: format!("edit {n}"),
                posted_time_ms: 100,
                mentioned_member_ids: None,
                link_preview: None,
                origin: None,
            })
            .unwrap();
            Post::signed(&writers, input, n)
        })
        .collect();
    for chunk in edits.chunks(16) {
        store
            .commit_tx_plan(&batch(&chunk.iter().collect::<Vec<_>>(), true))
            .unwrap();
    }
    let actor = CommandActor {
        author: AuthorId::Member(seed_member(1)),
        device: seed_dev(1),
        event_key: EventKey::of(seed_sk(1).as_bytes()),
        action_id: "erase".into(),
    };
    let req = CommandRequest {
        chat: a,
        action_id: actor.action_id.clone(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: ChatCommand::Delete {
            target,
            for_good: true,
        },
    };
    let remove = |event_id, payload: &[u8], seq, names: &Erase| {
        let input = AcceptedInput {
            chat: a,
            device: actor.device,
            author: actor.author,
            event_id,
            signed_time_ms: Some(101),
            payload: payload.to_vec(),
        };
        erase(
            &writers,
            Post::signed(&writers, input, seq),
            &names.names().unwrap(),
        )
    };
    let names = |range: std::ops::RangeInclusive<u64>| {
        let mut out = range
            .map(|n| (target.device, seed_event(n)))
            .collect::<Vec<_>>();
        out.sort();
        out
    };
    let (answer, first, result) = store.execute_command_tx::<ChatFeature, _>(
        &req,
        lalia_core::tx::CommandSource::Ordinary,
        &[],
        &actor,
        101,
        |event, payload, seq, erase| {
            assert_eq!(erase.names().unwrap(), names(1..=256));
            let post = remove(event, payload, seq, erase);
            Ok(StagedEnvelopeWrite {
                key_book: None,
                wraps: vec![],
                entry: AcceptedEntryWrite {
                    envelope: post.envelope.clone(),
                },
                extra: post,
            })
        },
    );
    assert!(
        matches!(
            answer,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ),
        "{answer:?}"
    );
    assert!(result.applied);
    let first = first.unwrap();
    let read = store.sync().unwrap();
    assert!(read.record(a, original.id()).unwrap().is_none());
    for (i, post) in edits.iter().enumerate() {
        assert_eq!(read.record(a, post.id()).unwrap().is_some(), i >= 255);
    }
    drop(store);
    let mut store = open(core);
    let read = store.sync().unwrap();
    let position = read
        .job(JobKind::Leftovers, Some(a), None)
        .unwrap()
        .unwrap()
        .position;
    let todo = read.work(&position).unwrap().leftover.unwrap();
    assert_eq!(todo.target, target);
    assert_eq!(todo.erase.names().unwrap(), names(257..=258));
    let last = remove(
        seed_event(300),
        &first.input.payload,
        todo.sequence,
        &todo.erase,
    );
    let mut plan = action(Action::Page {
        position,
        opened: vec![],
        seal: None,
    });
    plan.accepted.push((
        FeatureLabel::Chat,
        last.input,
        AcceptedEntryWrite {
            envelope: last.envelope,
        },
    ));
    assert!(store.commit_tx_plan(&plan).unwrap().applied);
    let read = store.sync().unwrap();
    assert!(
        read.job(JobKind::Leftovers, Some(a), None)
            .unwrap()
            .is_none()
    );
    assert!(read.record(a, first.id()).unwrap().is_some());
    for edit in edits {
        assert!(read.record(a, edit.id()).unwrap().is_none());
    }
    lalia_test_fixtures::check_erased_bodies(&path).unwrap();
}

#[test]
fn an_erased_action_replays_only_with_its_own_receipt() {
    use lalia_node::{CommandActor, CommandOutcome, CommandRefusal, CommandRequest, EventKey};

    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let path = dir.path().join("receipt.sqlite");
    let core = CoreConfig::persistent(&path, builtin_features());
    let mut store = open(core.clone());
    let (writers, _) = prepare(&mut store, &[a], true);
    let request = commands::Request {
        a,
        action: "saved-once".into(),
        stamp: 100,
        changed: false,
    };
    let post = request
        .submit(&mut store, &writers, None, None, 1, 1, false)
        .unwrap();
    let event = post.input.event_id;
    let sent = small_snapshot(&store).sent;
    assert_eq!(sent.len(), 1);
    let signed = erase(
        &writers,
        sibling(&writers, a, 3, 9, 1),
        &[(seed_dev(1), event)],
    );
    store.commit_tx_plan(&signed.receive(true)).unwrap();
    drop(store);
    let mut store = open(core.clone());
    assert!(
        request
            .submit(&mut store, &writers, None, Some((event, 1)), 2, 3, false)
            .is_none()
    );
    let after = small_snapshot(&store);
    assert_eq!(after.sent, sent);
    assert!(after.store_damage.is_empty());
    assert!(store.store_damage_rows().unwrap().is_empty());
    assert!(
        store
            .sync()
            .unwrap()
            .record(a, post.id())
            .unwrap()
            .is_none()
    );
    drop(store);

    lalia_test_fixtures::lose_answers(&path).unwrap();
    let mut store = open(core);
    let actor = CommandActor {
        author: AuthorId::Member(seed_member(1)),
        device: seed_dev(1),
        event_key: EventKey::of(seed_sk(1).as_bytes()),
        action_id: request.action.clone(),
    };
    let again = CommandRequest {
        chat: a,
        action_id: request.action,
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: chat_command::post_body("saved".into(), None, request.stamp),
    };
    let (answer, staged, result) = store.execute_command_tx::<ChatFeature, ()>(
        &again,
        lalia_core::tx::CommandSource::Ordinary,
        &[],
        &actor,
        101,
        |_, _, _, _| panic!("signed an erased event"),
    );
    assert_eq!(answer, CommandOutcome::Refused(CommandRefusal::Deleted));
    assert!(staged.is_none() && !result.applied);
    assert!(small_snapshot(&store).sent.is_empty());
    assert!(store.store_damage_rows().unwrap().is_empty());
}

#[test]
fn upgrade_sees_a_late_protected_loser_before_removing_the_winner() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("early.sqlite");
    let a = seed_aud(1);
    let d = seed_dev(2);
    let core = CoreConfig::persistent(&path, builtin_features());
    let mut store = open(core.clone());
    let (writers, _) = prepare(&mut store, &[a], true);
    let post = |e, seq| Post::new(&writers, a, e, seq, 100);
    let signed = erase(&writers, post(2, 3), &[(d, seed_event(1))]);
    store.commit_tx_plan(&signed.receive(true)).unwrap();
    drop(store);
    lalia_test_fixtures::forget_early_name(&path).unwrap();
    let mut store = open(core.clone());
    let winner = post(1, 2);
    store.commit_tx_plan(&winner.receive(true)).unwrap();
    // Undelivered local originals fill at least one whole inspection page.
    for n in 1..=256 {
        let own = sibling(&writers, a, 1, n, n);
        store.commit_tx_plan(&own.receive(true)).unwrap();
    }
    let protected = erase(&writers, post(1, 1), &[(d, seed_event(4))]);
    store.commit_tx_plan(&protected.receive(true)).unwrap();
    let winning = |s: &CoreStore| s.sync().unwrap().winner(a, d, seed_event(1)).unwrap();
    assert_eq!(winning(&store), Some(winner.id()));
    drop(store);
    lalia_test_fixtures::before_erasure(&path).unwrap();
    let mut store = open(core.clone());
    assert_eq!(winning(&store), Some(protected.id()));
    let later = post(4, 4);
    store
        .commit_tx_plan(&batch(&[&later, &winner], true))
        .unwrap();
    drop(store);
    let store = open(core);
    assert_eq!(winning(&store), Some(protected.id()));
    let read = store.sync().unwrap();
    for gone in [&later, &winner] {
        assert!(read.record(a, gone.id()).unwrap().is_none());
    }
    for kept in [&signed, &protected] {
        assert_eq!(
            read.verified(a, kept.id()).unwrap().unwrap().as_bytes(),
            kept.envelope.as_bytes()
        );
    }
    assert_eq!(read.unconfirmed(a).unwrap(), 256);
    assert_eq!(
        read.fingerprint(a, Range::whole(Set::Entries))
            .unwrap()
            .count,
        258
    );
    assert!(store.store_damage_rows().unwrap().is_empty());
}

#[test]
fn whole_originals_recover_names_after_upgrade_and_conversion() {
    use lalia_core::observe::old;

    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    for numbered in [false, true] {
        let path = dir.path().join(format!("upgrade-{numbered}.sqlite"));
        let core = CoreConfig::persistent(&path, builtin_features());
        let mut store = open(core.clone());
        let (writers, _) = prepare(&mut store, &[a], true);
        let post = |e, seq| Post::new(&writers, a, e, seq, 100);
        let name = |e| (seed_dev(2), seed_event(e));
        let protected = erase(&writers, post(1, 1), &[name(10)]);
        let winner = post(1, 2);
        let signed = erase(&writers, post(2, 3), &[name(11)]);
        store
            .commit_tx_plan(&batch(&[&protected, &winner, &signed], true))
            .unwrap();
        if numbered {
            drop(store);
            lalia_test_fixtures::before_erasure(&path).unwrap();
        } else {
            old::there_and_back(store, &path, config()).unwrap();
        }
        let mut store = open(core.clone());
        old::rebuild(&mut store).unwrap();
        assert!(
            store
                .sync()
                .unwrap()
                .job(JobKind::InspectErases, None, None)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .sync()
                .unwrap()
                .winner(a, seed_dev(2), seed_event(1))
                .unwrap(),
            Some(winner.id())
        );
        for p in [&protected, &signed] {
            assert_eq!(
                store
                    .sync()
                    .unwrap()
                    .verified(a, p.id())
                    .unwrap()
                    .unwrap()
                    .as_bytes(),
                p.envelope.as_bytes()
            );
        }
        let later = erase(&writers, post(3, 4), &[name(1)]);
        store.commit_tx_plan(&later.receive(true)).unwrap();
        drop(store);
        let mut store = open(core);
        for e in [10, 11] {
            let gone = post(e, e);
            assert_eq!(
                store
                    .commit_tx_plan(&gone.receive(true))
                    .unwrap()
                    .sync
                    .outcomes,
                [Outcome::Stored]
            );
            assert!(
                store
                    .sync()
                    .unwrap()
                    .record(a, gone.id())
                    .unwrap()
                    .is_none()
            );
        }
        let read = store.sync().unwrap();
        assert_eq!(
            read.winner(a, seed_dev(2), seed_event(1)).unwrap(),
            Some(protected.id())
        );
        assert!(read.record(a, winner.id()).unwrap().is_none());
        assert_eq!(
            read.fingerprint(a, Range::whole(Set::Entries))
                .unwrap()
                .count,
            3
        );
    }
}

#[test]
fn only_an_intact_copy_decides_a_damaged_whole_original_on_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    for protected in [false, true] {
        let path = dir.path().join(format!("damaged-{protected}.sqlite"));
        let core = CoreConfig::persistent(&path, builtin_features());
        let mut store = open(core.clone());
        let (writers, _) = prepare(&mut store, &[a], true);
        // Undelivered own entries are always whole.
        let me = seed_dev(1);
        let mut target = sibling(&writers, a, 1, 7, 1);
        if protected {
            target = erase(&writers, target, &[(me, seed_event(8))]);
        }
        store.commit_tx_plan(&target.receive(true)).unwrap();
        store.commit_tx_plan(&target.damage()).unwrap();
        drop(store);
        lalia_test_fixtures::before_erasure(&path).unwrap();
        let mut store = open(core.clone());
        let signed = erase(
            &writers,
            sibling(&writers, a, 3, 9, 1),
            &[(me, seed_event(7))],
        );
        store.commit_tx_plan(&signed.receive(true)).unwrap();
        drop(store);
        let mut store = open(core);
        let read = store.sync().unwrap();
        assert!(
            read.record(a, target.id())
                .unwrap()
                .unwrap()
                .damage
                .is_some()
        );
        assert!(read.winner(a, me, seed_event(7)).unwrap().is_none());
        // It can still turn out to be protected, so nobody may call it erased.
        assert!(!read.erased(a, me, seed_event(7)).unwrap());
        assert_eq!(read.unconfirmed(a).unwrap(), 1);
        assert_eq!(
            store
                .commit_tx_plan(&target.receive(true))
                .unwrap()
                .sync
                .outcomes,
            [Outcome::Stored]
        );
        let read = store.sync().unwrap();
        assert_eq!(
            read.winner(a, me, seed_event(7)).unwrap(),
            protected.then_some(target.id())
        );
        assert_eq!(read.record(a, target.id()).unwrap().is_some(), protected);
        assert_eq!(read.erased(a, me, seed_event(7)).unwrap(), !protected);
        assert_eq!(read.unconfirmed(a).unwrap(), u64::from(protected));
        let other = sibling(&writers, a, 1, 8, 2);
        store.commit_tx_plan(&other.receive(true)).unwrap();
        assert_eq!(
            store
                .sync()
                .unwrap()
                .record(a, other.id())
                .unwrap()
                .is_none(),
            protected
        );
    }
}

#[test]
fn a_siblings_erase_frees_unconfirmed_once_and_preserves_the_next_number() {
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let me = seed_dev(1);
    for delivered in [false, true] {
        let core = CoreConfig::persistent(
            dir.path().join(format!("{delivered}.sqlite")),
            builtin_features(),
        );
        let mut store = open(core.clone());
        let (writers, _) = prepare(&mut store, &[a], true);
        let post = sibling(&writers, a, 1, 7, 90);
        let keep = sibling(&writers, a, 1, 8, 89);
        let signed = erase(
            &writers,
            sibling(&writers, a, 3, 9, 1),
            &[(me, seed_event(7))],
        );
        let credit = action(Action::Credit {
            session: session(a),
            ids: vec![post.id()],
        });
        store.commit_tx_plan(&batch(&[&post, &keep], true)).unwrap();
        if delivered {
            store.commit_tx_plan(&credit).unwrap();
        }
        store.set_fault(StoreFault::FailNextCommit("erase rollback".into()));
        let err = store.commit_tx_plan(&signed.receive(true)).unwrap_err();
        assert!(
            matches!(&err,CommitError::Storage(e) if e.to_string().contains("erase rollback")),
            "{err:?}"
        );
        drop(store);
        let mut store = open(core.clone());
        let read = store.sync().unwrap();
        assert_eq!(read.unconfirmed(a).unwrap(), if delivered { 1 } else { 2 });
        assert_eq!(read.winner(a, me, seed_event(7)).unwrap(), Some(post.id()));
        assert!(read.record(a, signed.id()).unwrap().is_none());
        store.commit_tx_plan(&signed.receive(true)).unwrap();
        store.commit_tx_plan(&credit).unwrap();
        store.commit_tx_plan(&post.damage()).unwrap();
        drop(store);
        let store = open(core);
        let read = store.sync().unwrap();
        assert_eq!(read.unconfirmed(a).unwrap(), 1);
        assert!(read.record(a, post.id()).unwrap().is_none());
        assert_eq!(read.winner(a, me, seed_event(8)).unwrap(), Some(keep.id()));
        assert_eq!(small_snapshot(&store).next_author_seq[&(a, me)], 91);
        let mut store = store;
        let late = sibling(&writers, a, 1, 7, 95);
        store.commit_tx_plan(&late.receive(true)).unwrap();
        assert_eq!(small_snapshot(&store).next_author_seq[&(a, me)], 96);
        assert!(
            store
                .sync()
                .unwrap()
                .record(a, late.id())
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn cleanup_checks_every_version_and_credits_only_the_local_winner() {
    use lalia_core::sync::EraseRefusal::{Changed, NotYours, OtherVersion};
    use lalia_proto::app::{Cause, Operation, Root};
    use lalia_proto::seal::signed_content_len;
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let core = CoreConfig::persistent(dir.path().join("cleanup.sqlite"), builtin_features());
    let package = [[7; 32].as_slice(), b"notes"].concat();
    let other = [[7; 32].as_slice(), b"list"].concat();
    let mut store = open(core.clone());
    let (writers, _) = prepare(&mut store, &[a], true);
    let app = |device, event, sequence, package: &[u8]| {
        let mut post = sibling(&writers, a, device, event, sequence);
        let writer = &writers[&post.input.device];
        post.input.payload = encode(&Operation {
            stamp_ms: 100,
            package,
            format: 7,
            kind: 1,
            body: b"contents",
            root: None,
            cause: Some(Cause::Trigger),
        })
        .unwrap();
        let entry = writer.entry(FeatureLabel::App, &post.input, sequence);
        let mut body: EncryptedEntryBody = decode(&entry.envelope.payload).unwrap();
        body.hour = Some(0);
        post.envelope = sign_encrypted_entry(&writer.signer, &body).unwrap();
        post.rank = (body.hour, *record_id(&post.envelope).as_bytes());
        post
    };
    let reference = |p: &Post| Root {
        audience: a,
        device: p.input.device,
        event: p.input.event_id,
        hash: p.id(),
    };
    let target = |s: &CoreStore, p: &Post| {
        s.sync()
            .unwrap()
            .app_erase_target(a, &package, reference(p))
            .unwrap()
    };
    let local = app(1, 1, 5, &package);
    let old = app(1, 1, 4, &package);
    let sister = app(3, 2, 1, &package);
    let chat = sibling(&writers, a, 1, 3, 6);
    let another = app(1, 4, 7, &other);
    let protected = erase(
        &writers,
        app(1, 5, 8, &package),
        &[(seed_dev(1), seed_event(90))],
    );
    let mine = [
        app(1, 3, 9, &package),
        app(1, 4, 10, &package),
        app(1, 5, 11, &package),
    ];
    for post in [&old, &local, &sister, &chat, &another, &protected] {
        store.commit_tx_plan(&post.receive(true)).unwrap();
    }
    let size = u64::try_from(signed_content_len(&local.envelope)).unwrap();
    assert_eq!(target(&store, &local), Ok(size));
    assert_eq!(target(&store, &old), Err(Changed));
    assert_eq!(target(&store, &sister), Ok(0));
    for p in [&chat, &another, &protected] {
        assert_eq!(target(&store, p), Err(NotYours));
    }
    for p in &mine {
        store.commit_tx_plan(&p.receive(true)).unwrap();
    }
    store.commit_tx_plan(&old.damage()).unwrap();
    drop(store);
    let mut store = open(core);
    for p in mine.iter().chain([&local]) {
        assert_eq!(target(&store, p), Err(OtherVersion));
    }
    store.commit_tx_plan(&old.receive(true)).unwrap();
    assert_eq!(target(&store, &local), Ok(size));
    assert_eq!(target(&store, &sister), Ok(0));
    store.commit_tx_plan(&local.damage()).unwrap();
    assert!(target(&store, &local).is_err());
}

#[test]
fn two_people_name_an_unlisted_device_only_its_owner_counts() {
    use lalia_core::sync::windows::{WindowSource, Windows};
    use lalia_proto::roster::{AudienceKind, Role};
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let core = CoreConfig::persistent(dir.path().join("later.sqlite"), builtin_features());
    let mut store = open(core.clone());
    let initial = TestRosterBuilder::new(network(), 250)
        .version(1)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, 2, true)
        .audience(a, AudienceKind::Channel, &[1, 2])
        .sign();
    store.commit_tx_plan(&trust(&store, initial)).unwrap();
    let (writers, _, _) = bulk::prepare(&[a], 2);
    let name = |event| (seed_dev(3), seed_event(event));
    let foreign = erase(
        &writers,
        Post::new(&writers, a, 10, 1, 100),
        &[name(1), name(2)],
    );
    let own = erase(
        &writers,
        sibling(&writers, a, 1, 11, 1),
        &[name(1), name(3)],
    );
    store
        .commit_tx_plan(&batch(&[&foreign, &own], false))
        .unwrap();
    drop(store);
    let mut store = open(core);
    let check = |source: WindowSource, known| {
        source
            .read(a, |window| {
                let Windows::Ready(mut snapshot) = window else {
                    panic!("channel not ready")
                };
                for event in 1..=4 {
                    let (device, event_id) = name(event);
                    let id = lalia_proto::app::Root {
                        audience: a,
                        device,
                        event: event_id,
                        hash: own.id(),
                    };
                    assert_eq!(snapshot.erased(id)?, known && matches!(event, 1 | 3));
                }
                Ok(())
            })
            .unwrap();
    };
    check(store.window_source().unwrap(), false);
    let before = store.window_source().unwrap();
    let revision = store.history_token(a);
    store
        .commit_tx_plan(&trust(&store, roster(&[a], 2, |_| false)))
        .unwrap();
    assert_ne!(store.history_token(a), revision);
    check(before, true);
    for event in 1..=4 {
        let post = sibling(&writers, a, 3, event, event);
        assert_eq!(
            store
                .commit_tx_plan(&post.receive(false))
                .unwrap()
                .sync
                .outcomes,
            [Outcome::Stored]
        );
        assert_eq!(
            store
                .sync()
                .unwrap()
                .record(a, post.id())
                .unwrap()
                .is_some(),
            matches!(event, 2 | 4)
        );
    }
}

#[test]
fn a_seal_releases_the_charge_and_enforces_the_erase_without_a_key() {
    use lalia_proto::roster::{AudienceKind, DeviceKind, Role};
    use lalia_proto::seal::{HistorySealBody, sign_history_seal};
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let d = seed_dev(2);
    let (writers, _, _) = bulk::prepare(&[a], 2);
    let old = Post::new(&writers, a, 1, 1, 100);
    let signed = erase(
        &writers,
        Post::new(&writers, a, 2, 2, 100),
        &[(d, seed_event(1))],
    );
    let seal = sign_history_seal(
        &seed_sk(4),
        &HistorySealBody {
            network_id: network(),
            audience_id: a,
            revoked_device: d,
            chunk_index: Some(0),
            sealed_entries: vec![(seed_event(2), signed.id())],
        },
    )
    .unwrap();
    let offer = |env: &SignedEnvelope| {
        action(Action::Record {
            audience: a,
            origin: Some(Session {
                peer: seed_dev(4),
                ..session(a)
            }),
            records: vec![Incoming {
                envelope: env.clone(),
                plaintext: (env.signer == d).then_some(Plaintext::KeyMissing),
            }],
        })
    };
    for blind in [false, true] {
        let core = CoreConfig::persistent(
            dir.path().join(format!("seal-{blind}.sqlite")),
            builtin_features(),
        );
        let limits = Limits {
            records: 2,
            ..Limits::default()
        };
        let mut store = CoreStore::open(core, Config { limits, ..config() }).unwrap();
        let mut roster = TestRosterBuilder::new(network(), 250)
            .version(1)
            .member(1, Role::Founder, true)
            .device(1, 1, true)
            .member(2, Role::Member, true)
            .device(2, 2, false)
            .member(4, Role::Admin, true)
            .device(4, 4, true)
            .audience(a, AudienceKind::Channel, &[1, 2, 4]);
        if blind {
            roster.devices[0].kind = DeviceKind::BlindPeer;
        }
        store.commit_tx_plan(&trust(&store, roster.sign())).unwrap();
        let charge = |store: &CoreStore| store.sync().unwrap().charge(a, d).unwrap().records;
        for post in [&old, &signed] {
            assert_eq!(
                store
                    .commit_tx_plan(&offer(&post.envelope))
                    .unwrap()
                    .sync
                    .outcomes,
                [Outcome::Stored]
            );
        }
        assert_eq!(charge(&store), 2);
        let spare = Post::new(&writers, a, 3, 3, 100);
        assert_eq!(
            store
                .commit_tx_plan(&offer(&spare.envelope))
                .unwrap()
                .sync
                .outcomes,
            [Outcome::RefusedCap]
        );
        store.commit_tx_plan(&offer(&seal)).unwrap();
        let read = store.sync().unwrap();
        assert!(read.record(a, old.id()).unwrap().is_some());
        let job = read
            .job(JobKind::Recheck, Some(a), Some(d))
            .unwrap()
            .unwrap();
        let result = store
            .commit_tx_plan(&action(Action::Page {
                position: job.position,
                opened: vec![],
                seal: None,
            }))
            .unwrap();
        assert!(result.sync.restart.contains(&a));
        assert_eq!(charge(&store), 0);
        let read = store.sync().unwrap();
        assert!(read.record(a, old.id()).unwrap().is_none());
        assert_eq!(
            read.record(a, signed.id()).unwrap().unwrap().status,
            if blind { Status::Blind } else { Status::Key }
        );
        assert_eq!(
            read.verified(a, record_id(&seal))
                .unwrap()
                .unwrap()
                .as_bytes(),
            seal.as_bytes()
        );
        for post in [spare, Post::new(&writers, a, 4, 4, 100)] {
            assert_eq!(
                store
                    .commit_tx_plan(&offer(&post.envelope))
                    .unwrap()
                    .sync
                    .outcomes,
                [Outcome::Stored]
            );
        }
        assert_eq!(charge(&store), 2);
        assert_eq!(
            store
                .commit_tx_plan(&offer(&old.envelope))
                .unwrap()
                .sync
                .outcomes,
            [Outcome::Stored]
        );
        assert!(store.sync().unwrap().record(a, old.id()).unwrap().is_none());
        assert_eq!(charge(&store), 2);
    }
}

#[test]
fn signed_names_remove_only_the_authors_plain_versions_in_this_chat() {
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let b = seed_aud(2);
    for installed in [false, true] {
        for order in 0..4 {
            let core = CoreConfig::persistent(
                dir.path().join(format!("{installed}-{order}.sqlite")),
                builtin_features(),
            );
            let mut store = open(core.clone());
            let (writers, _) = prepare(&mut store, &[a, b], installed);
            let post = |e, n| Post::new(&writers, a, e, n, 100);
            let old = post(1, 10);
            let new = post(1, 11);
            let other = Post::new(&writers, b, 1, 1, 100);
            let mut own = post(1, 2).input;
            own.device = seed_dev(1);
            own.author = AuthorId::Member(seed_member(1));
            let own = Post::signed(&writers, own, 2);
            let signed = erase(
                &writers,
                post(2, 12),
                &[(seed_dev(2), seed_event(1)), (seed_dev(1), seed_event(1))],
            );
            store.commit_tx_plan(&other.receive(installed)).unwrap();
            store.commit_tx_plan(&own.receive(installed)).unwrap();
            match order {
                0 => {
                    store
                        .commit_tx_plan(&batch(&[&new, &old], installed))
                        .unwrap();
                    store.commit_tx_plan(&signed.receive(installed)).unwrap();
                }
                1 => {
                    store
                        .commit_tx_plan(&batch(&[&old, &signed, &new], installed))
                        .unwrap();
                }
                2 => {
                    store
                        .commit_tx_plan(&batch(&[&signed, &old, &new], installed))
                        .unwrap();
                }
                _ => {
                    store
                        .commit_tx_plan(&batch(&[&old, &new], installed))
                        .unwrap();
                    store.commit_tx_plan(&new.damage()).unwrap();
                    store.commit_tx_plan(&signed.receive(installed)).unwrap();
                }
            }
            drop(store);
            let mut store = open(core);
            let all = Range::whole(Set::Entries);
            let count = |s: &CoreStore| s.sync().unwrap().fingerprint(a, all).unwrap().count;
            assert_eq!(count(&store), 2);
            for kept in [&signed, &own, &other] {
                let saved = store
                    .sync()
                    .unwrap()
                    .verified(kept.input.chat, kept.id())
                    .unwrap()
                    .unwrap();
                assert_eq!(saved.as_bytes(), kept.envelope.as_bytes());
            }
            assert_eq!(
                store
                    .sync()
                    .unwrap()
                    .winner(a, seed_dev(2), seed_event(1))
                    .unwrap(),
                None
            );
            let before = store.sync().unwrap().high_water(a).unwrap();
            for gone in [old, new, post(1, 13)] {
                let done = store.commit_tx_plan(&gone.receive(installed)).unwrap();
                assert_eq!(done.sync.outcomes, [Outcome::Stored]);
                assert!(
                    store
                        .sync()
                        .unwrap()
                        .record(a, gone.id())
                        .unwrap()
                        .is_none()
                );
            }
            assert_eq!(store.sync().unwrap().high_water(a).unwrap(), before);
            assert_eq!(count(&store), 2);
            if installed {
                let snapshot = small_snapshot(&store);
                assert_eq!(snapshot.entry_count, 3);
                assert_eq!(snapshot.item_count, 3);
            }
            store.commit_tx_plan(&signed.damage()).unwrap();
            store
                .commit_tx_plan(&post(1, 14).receive(installed))
                .unwrap();
            assert_eq!(count(&store), 1);
        }
    }
}

#[test]
fn only_the_outer_event_erases_a_page_and_each_child_gets_its_surviving_winner() {
    use lalia_proto::page::{Message, pack};
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    for (upgrade, own) in [(false, false), (true, false), (true, true)] {
        let d = seed_dev(if own { 1 } else { 2 });
        let path = dir.path().join(format!("pages-{upgrade}-{own}.sqlite"));
        let core = CoreConfig::persistent(&path, builtin_features());
        let mut store = open(core.clone());
        let (writers, _) = prepare(&mut store, &[a], true);
        let post = |event, sequence| {
            if own {
                sibling(&writers, a, 1, event, sequence)
            } else {
                Post::new(&writers, a, event, sequence, 100)
            }
        };
        let page = |outer, contents: &[(u64, u64)]| {
            let mut page = post(outer, outer);
            let messages = contents
                .iter()
                .map(|&(event, sequence)| Message {
                    event: seed_event(event),
                    sequence,
                    feature: FeatureLabel::Chat,
                    payload: post(event, sequence).input.payload,
                })
                .collect::<Vec<_>>();
            page.input.payload = pack(&messages).unwrap();
            let writer = &writers[&d];
            let entry = writer.entry(FeatureLabel::Page, &page.input, outer);
            let mut body: EncryptedEntryBody = decode(&entry.envelope.payload).unwrap();
            body.hour = Some(0);
            page.envelope = sign_encrypted_entry(&writer.signer, &body).unwrap();
            page.rank = (body.hour, *record_id(&page.envelope).as_bytes());
            page
        };
        let single = post(1, 1);
        let prior = page(3, &[(2, 2)]);
        let newer = page(7, &[(1, 4), (2, 5), (6, 6)]);
        store
            .commit_tx_plan(&batch(&[&single, &prior, &newer], true))
            .unwrap();
        // An undelivered local page is kept whole. Damage it before
        // the upgrade can inspect its signed fields.
        if own {
            store.commit_tx_plan(&newer.damage()).unwrap();
        }
        drop(store);
        if upgrade {
            lalia_test_fixtures::before_erasure(&path).unwrap();
        }
        let mut store = open(core.clone());
        let child = erase(&writers, post(8, 8), &[(d, seed_event(6))]);
        store.commit_tx_plan(&child.receive(true)).unwrap();
        let winner = |s: &CoreStore, e| s.sync().unwrap().winner(a, d, seed_event(e)).unwrap();
        for e in [1, 2, 6] {
            assert_eq!(winner(&store, e), Some(newer.id()));
        }
        if !upgrade {
            store.commit_tx_plan(&newer.damage()).unwrap();
        }
        let outer = erase(&writers, post(9, 9), &[(d, seed_event(7))]);
        store.commit_tx_plan(&outer.receive(true)).unwrap();
        if own {
            // Only repair can tell whether the old page itself erases
            // anything. Until then keep the page but hide its children.
            let saved = store.sync().unwrap().record(a, newer.id()).unwrap();
            assert!(saved.unwrap().damage.is_some());
            assert_eq!(winner(&store, 1), Some(single.id()));
            assert_eq!(winner(&store, 2), Some(prior.id()));
            assert_eq!(winner(&store, 6), None);
        }
        drop(store);
        let mut store = open(core);
        store.commit_tx_plan(&newer.receive(true)).unwrap();
        assert_eq!(winner(&store, 1), Some(single.id()));
        assert_eq!(winner(&store, 2), Some(prior.id()));
        assert_eq!(winner(&store, 6), None);
        assert!(
            store
                .sync()
                .unwrap()
                .record(a, newer.id())
                .unwrap()
                .is_none()
        );
        assert_eq!(small_snapshot(&store).entry_count, 4);
        assert!(store.store_damage_rows().unwrap().is_empty());
        if own {
            continue;
        }

        // A later name in the same batch also removes the best single.
        // The lower protected version must win in either arrival order.
        let protected = erase(&writers, post(10, 10), &[(d, seed_event(30))]);
        let middle = post(10, 11);
        let top = page(13, &[(10, 12)]);
        let remove_page = erase(&writers, post(14, 14), &[(d, seed_event(13))]);
        let remove_single = erase(&writers, post(15, 15), &[(d, seed_event(10))]);
        store
            .commit_tx_plan(&batch(&[&protected, &middle, &top], true))
            .unwrap();
        assert_eq!(winner(&store, 10), Some(top.id()));
        let order = if upgrade {
            [&remove_single, &remove_page]
        } else {
            [&remove_page, &remove_single]
        };
        store.commit_tx_plan(&batch(&order, true)).unwrap();
        assert_eq!(winner(&store, 10), Some(protected.id()));
        for gone in [middle, top] {
            assert!(
                store
                    .sync()
                    .unwrap()
                    .record(a, gone.id())
                    .unwrap()
                    .is_none()
            );
        }
        // A page which never reached placement must leave no children.
        let arriving = page(20, &[(10, 16), (17, 17)]);
        let remove = erase(&writers, post(21, 21), &[(d, seed_event(20))]);
        store
            .commit_tx_plan(&batch(&[&arriving, &remove], true))
            .unwrap();
        assert_eq!(winner(&store, 10), Some(protected.id()));
        assert_eq!(winner(&store, 17), None);
        assert!(
            store
                .sync()
                .unwrap()
                .record(a, arriving.id())
                .unwrap()
                .is_none()
        );
        // A plain single that lost to a child can become the best version
        // while damaged. Removing the outer Page does not erase that child ID.
        let low = post(22, 22);
        let high = post(22, 23);
        let top = page(25, &[(22, 24)]);
        let remove = erase(&writers, post(26, 26), &[(d, seed_event(25))]);
        store
            .commit_tx_plan(&batch(&[&low, &high, &top], true))
            .unwrap();
        assert_eq!(winner(&store, 22), Some(top.id()));
        if !upgrade {
            store.commit_tx_plan(&high.damage()).unwrap();
        }
        store.commit_tx_plan(&remove.receive(true)).unwrap();
        if !upgrade {
            assert_eq!(winner(&store, 22), Some(low.id()));
            drop(store);
            store = open(CoreConfig::persistent(&path, builtin_features()));
            store.commit_tx_plan(&high.receive(true)).unwrap();
        }
        assert_eq!(winner(&store, 22), Some(high.id()));
        store.commit_tx_plan(&low.damage()).unwrap();
        store.commit_tx_plan(&low.receive(true)).unwrap();
        assert_eq!(winner(&store, 22), Some(high.id()));
        assert!(store.store_damage_rows().unwrap().is_empty());
    }
}

#[test]
fn repair_reconsiders_a_protected_version_after_the_winner_was_erased() {
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let core = CoreConfig::persistent(dir.path().join("repair.sqlite"), builtin_features());
    let mut store = open(core.clone());
    let (writers, _) = prepare(&mut store, &[a], true);
    let post = |e, seq| Post::new(&writers, a, e, seq, 100);
    let name = |e| (seed_dev(2), seed_event(e));
    let low = erase(&writers, post(1, 7), &[name(3)]);
    let high = erase(&writers, post(1, 8), &[name(4)]);
    let plain = post(1, 9);
    let signed = erase(&writers, post(2, 10), &[name(1)]);
    let winner = |s: &CoreStore| {
        s.sync()
            .unwrap()
            .winner(a, seed_dev(2), seed_event(1))
            .unwrap()
    };
    store
        .commit_tx_plan(&batch(&[&high, &low, &plain], true))
        .unwrap();
    store.commit_tx_plan(&high.damage()).unwrap();
    assert_eq!(winner(&store), Some(plain.id()));
    store.commit_tx_plan(&signed.receive(true)).unwrap();
    assert_eq!(winner(&store), Some(low.id()));
    drop(store);
    let mut store = open(core);
    store.commit_tx_plan(&high.receive(true)).unwrap();
    assert_eq!(winner(&store), Some(high.id()));
    store.commit_tx_plan(&low.damage()).unwrap();
    store.commit_tx_plan(&low.receive(true)).unwrap();
    assert_eq!(winner(&store), Some(high.id()));
    assert!(
        store
            .sync()
            .unwrap()
            .record(a, plain.id())
            .unwrap()
            .is_none()
    );
    assert_eq!(small_snapshot(&store).entry_count, 2);
}

#[test]
fn lower_protected_version_returns_after_erasing_the_winner() {
    use lalia_proto::chat::MessageRef;
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    for first in [false, true] {
        let core = CoreConfig::persistent(
            dir.path().join(format!("{first}.sqlite")),
            builtin_features(),
        );
        let mut store = open(core);
        let (writers, _) = prepare(&mut store, &[a], true);
        let post = |e, n| Post::new(&writers, a, e, n, 100);
        let target = post(1, 10);
        let protected = erase(&writers, post(1, 8), &[(seed_dev(2), seed_event(3))]);
        let d = seed_dev(2);
        let signed = erase(
            &writers,
            post(2, 12),
            &[(d, seed_event(1)), (d, seed_event(4))],
        );
        let posts = if first {
            [&target, &protected]
        } else {
            [&protected, &target]
        };
        store.commit_tx_plan(&batch(&posts, true)).unwrap();
        let winner = |s: &CoreStore| {
            s.sync()
                .unwrap()
                .winner(a, seed_dev(2), seed_event(1))
                .unwrap()
        };
        assert_eq!(winner(&store), Some(target.id()));
        store
            .commit_tx_plan(&TxPlan {
                listed: Some(vec![a]),
                ..Default::default()
            })
            .unwrap();
        store.watch_edits();
        let mut input = post(4, 11).input;
        input.payload = encode(&ChatPayload::Edit {
            target: MessageRef {
                device: d,
                event_id: seed_event(1),
            },
            text: "peppermint".into(),
            posted_time_ms: 101,
            mentioned_member_ids: Some(vec![seed_member(1)]),
            link_preview: None,
            origin: None,
        })
        .unwrap();
        let edit = Post::signed(&writers, input, 11);
        store.commit_tx_plan(&edit.receive(true)).unwrap();
        let hits = |store: &CoreStore, word| {
            let mut search = Search::new(Words::new(word), Place::Both, [a]);
            let mut reader = store.search_source(network()).unwrap().open().unwrap();
            let (hits, end) = reader.answer::<ChatFeature>(&mut search, Pace::default(), || true);
            assert!(matches!(end, End::Done), "{end:?}");
            assert_eq!(search.unreadable, 0);
            hits.len()
        };
        assert_eq!(store.pending_edits(a).count(), 1);
        assert_eq!(hits(&store, "peppermint"), 1);
        store.commit_tx_plan(&signed.receive(true)).unwrap();
        assert_eq!(winner(&store), Some(protected.id()));
        // Only the edit is gone. Its post has the name of an erase and stays.
        let erased = |device, n| store.sync().unwrap().erased(a, device, seed_event(n));
        assert!(!erased(d, 1).unwrap() && erased(d, 4).unwrap());
        assert_eq!(store.pending_edits(a).count(), 0);
        assert_eq!(hits(&store, "peppermint"), 0);
        assert_eq!(hits(&store, "post"), 2);
        store.commit_tx_plan(&post(3, 12).receive(true)).unwrap();
        assert_eq!(small_snapshot(&store).entry_count, 2);
        assert_eq!(
            store
                .sync()
                .unwrap()
                .verified(a, protected.id())
                .unwrap()
                .unwrap()
                .as_bytes(),
            protected.envelope.as_bytes()
        );
    }
}

#[test]
fn leftover_edits_need_the_exact_effective_name_and_the_same_member_at_commit() {
    use lalia_core::AcceptedEntryWrite;
    use lalia_proto::chat::MessageRef;
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let me = seed_dev(1);
    let target = MessageRef {
        device: me,
        event_id: seed_event(1),
    };
    let name = (me, target.event_id);
    for case in [
        "edit first",
        "erase first",
        "together",
        "key missing",
        "edit locked",
        "seal missing",
        "foreign erase",
        "other target",
        "no field",
        "protected post",
        "protected edit",
        "already gone",
        "lost access",
        "repair",
    ] {
        let path = dir.path().join(format!("{case}.sqlite"));
        let core = CoreConfig::persistent(path, builtin_features());
        let mut store = open(core.clone());
        let (writers, _, mut setup) = bulk::prepare(&[a], 1);
        let signed = if case == "seal missing" {
            use lalia_proto::roster::{AudienceKind, Role};
            TestRosterBuilder::new(network(), 250)
                .version(1)
                .member(1, Role::Founder, true)
                .device(1, 1, true)
                .device(3, 1, false)
                .member(2, Role::Member, true)
                .device(2, 2, true)
                .audience(a, AudienceKind::Channel, &[1, 2])
                .sign()
        } else {
            roster(&[a], 1, |_| false)
        };
        setup.sync = trust(&store, signed).sync;
        setup.key_base = Some(store.sync().unwrap().key_base());
        let missing = case == "key missing";
        let locked = case == "edit locked";
        let complete = setup.key_book.clone();
        if missing || locked {
            setup
                .key_book
                .as_mut()
                .unwrap()
                .keys
                .retain(|k| k.sender_device != seed_dev(3));
        }
        store.commit_tx_plan(&setup).unwrap();
        let own = |event| sibling(&writers, a, 1, event, event);
        let edit = |mut proposal: Post| {
            proposal.input.payload = encode(&ChatPayload::Edit {
                target,
                text: "lime".into(),
                posted_time_ms: 100,
                mentioned_member_ids: None,
                link_preview: None,
                origin: None,
            })
            .unwrap();
            Post::signed(&writers, proposal.input, proposal.sequence)
        };
        let mut mine = edit(if locked {
            sibling(&writers, a, 3, 2, 2)
        } else {
            own(2)
        });
        let edit_name = (mine.input.device, mine.input.event_id);
        let theirs = edit(Post::new(&writers, a, 3, 3, 100));
        let other = (me, seed_event(90));
        if case == "protected edit" {
            mine = erase(&writers, mine, &[other]);
        }
        let withdraw = |mut p: Post| {
            p.input.payload = encode(&ChatPayload::Withdraw {
                target,
                posted_time_ms: 100,
            })
            .unwrap();
            Post::signed(&writers, p.input, p.sequence)
        };
        let del = match case {
            "foreign erase" => withdraw(Post::new(&writers, a, 4, 4, 100)),
            "edit locked" => withdraw(own(4)),
            _ => withdraw(sibling(&writers, a, 3, 4, 4)),
        };
        let del = match case {
            "no field" => del,
            "other target" => erase(&writers, del, &[other]),
            "already gone" => erase(&writers, del, &[name, (me, seed_event(2))]),
            _ => erase(&writers, del, &[name]),
        };
        store.commit_tx_plan(&theirs.receive(true)).unwrap();
        if case == "together" {
            store.commit_tx_plan(&batch(&[&mine, &del], true)).unwrap();
        } else {
            if case != "erase first" {
                store.commit_tx_plan(&mine.receive(!locked)).unwrap();
            }
            if case == "repair" {
                store.commit_tx_plan(&mine.damage()).unwrap();
            }
            store.commit_tx_plan(&del.receive(!missing)).unwrap();
            if case == "erase first" {
                store.commit_tx_plan(&mine.receive(true)).unwrap();
            }
        }
        if case == "seal missing" || missing {
            assert_eq!(
                store
                    .sync()
                    .unwrap()
                    .record(a, del.id())
                    .unwrap()
                    .unwrap()
                    .status,
                if missing {
                    Status::Key
                } else {
                    Status::HeldSeal
                }
            );
        }
        let job = |s: &CoreStore| {
            s.sync()
                .unwrap()
                .job(JobKind::Leftovers, Some(a), None)
                .unwrap()
        };
        if case == "protected post" || case == "lost access" {
            let p = job(&store).unwrap().position;
            assert!(store.sync().unwrap().work(&p).unwrap().leftover.is_some());
            if case == "protected post" {
                store
                    .commit_tx_plan(&erase(&writers, own(1), &[other]).receive(true))
                    .unwrap();
            } else {
                store
                    .commit_tx_plan(&trust(&store, roster(&[a], 2, |_| true)))
                    .unwrap();
            }
        }
        drop(store);
        let mut store = open(core.clone());
        if locked {
            let read = store.sync().unwrap();
            assert_eq!(
                read.record(a, mine.id()).unwrap().unwrap().status,
                Status::Key
            );
            if let Some(queued) = job(&store) {
                assert!(read.work(&queued.position).unwrap().leftover.is_none());
                store
                    .commit_tx_plan(&action(Action::Page {
                        position: queued.position,
                        opened: vec![],
                        seal: None,
                    }))
                    .unwrap();
            }
            assert!(job(&store).is_none());
            store
                .commit_tx_plan(&TxPlan {
                    key_base: Some(store.sync().unwrap().key_base()),
                    key_book: complete,
                    ..Default::default()
                })
                .unwrap();
            let read = store.sync().unwrap();
            let position = read
                .job(JobKind::Recheck, Some(a), Some(edit_name.0))
                .unwrap()
                .unwrap()
                .position;
            let opened = read
                .work(&position)
                .unwrap()
                .open
                .into_iter()
                .map(|(id, env)| {
                    assert_eq!(id, mine.id());
                    lalia_core::sync::Opened {
                        id,
                        raw_hash: *blake3::hash(env.as_bytes()).as_bytes(),
                        plaintext: mine.opened(),
                    }
                })
                .collect();
            store
                .commit_tx_plan(&action(Action::Page {
                    position,
                    opened,
                    seal: None,
                }))
                .unwrap();
            assert_eq!(
                store
                    .sync()
                    .unwrap()
                    .record(a, mine.id())
                    .unwrap()
                    .unwrap()
                    .status,
                Status::Admitted
            );
        }
        let expected = matches!(
            case,
            "edit first" | "erase first" | "together" | "key missing" | "edit locked"
        );
        let mut signed = 0;
        while let Some(job) = job(&store) {
            let position = job.position;
            let work = store.sync().unwrap().work(&position).unwrap();
            let mut plan = action(Action::Page {
                position,
                opened: vec![],
                seal: None,
            });
            if let Some(todo) = work.leftover {
                assert!(expected, "{case}");
                assert_eq!(todo.target, target);
                assert_eq!(todo.sequence, if locked { 5 } else { 3 });
                assert_eq!(todo.erase.names().unwrap(), [edit_name]);
                let posted = withdraw(own(todo.sequence));
                let make = |names: &[(DeviceId, EventId)]| {
                    let post = erase(&writers, posted.clone(), names);
                    (
                        FeatureLabel::Chat,
                        post.input,
                        AcceptedEntryWrite {
                            envelope: post.envelope,
                        },
                    )
                };
                plan.accepted.push(make(&[name]));
                assert!(matches!(
                    store.commit_tx_plan(&plan),
                    Err(CommitError::Stale)
                ));
                plan.accepted[0] = make(&[edit_name]);
                store.set_fault(StoreFault::FailNextCommit("edit rollback".into()));
                assert!(
                    matches!(store.commit_tx_plan(&plan),Err(CommitError::Storage(e)) if e.to_string().contains("edit rollback"))
                );
                drop(store);
                store = open(core.clone());
                assert!(
                    store
                        .sync()
                        .unwrap()
                        .record(a, mine.id())
                        .unwrap()
                        .is_some()
                );
                signed += 1;
            }
            assert!(store.commit_tx_plan(&plan).unwrap().applied, "{case}");
            assert!(!store.commit_tx_plan(&plan).unwrap().applied, "{case}");
        }
        assert_eq!(signed, usize::from(expected), "{case}");
        if case == "repair" {
            store.commit_tx_plan(&mine.receive(true)).unwrap();
        }
        if case != "lost access" {
            lalia_core::observe::old::rebuild(&mut store).unwrap();
        }
        assert!(job(&store).is_none(), "{case}");
        let read = store.sync().unwrap();
        assert!(read.record(a, theirs.id()).unwrap().is_some(), "{case}");
        assert!(read.record(a, del.id()).unwrap().is_some(), "{case}");
        assert_eq!(
            read.record(a, mine.id()).unwrap().is_none(),
            expected || case == "already gone",
            "{case}"
        );
    }
}

#[test]
fn a_long_foreign_erase_survives_a_failed_page_and_more_names() {
    use lalia_core::{Asked, FileKey};
    use lalia_proto::ids::BlobHash;
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let d = seed_dev(2);
    let core = CoreConfig::persistent(dir.path().join("many-names.sqlite"), builtin_features());
    let mut store = open(core.clone());
    let (writers, _) = prepare(&mut store, &[a], true);
    let post = |n| Post::new(&writers, a, n, n, 100);
    for n in 1..=258 {
        store.commit_tx_plan(&post(n).receive(true)).unwrap();
    }
    let hash = BlobHash::from_bytes([27; 32]);
    let spare = with_file(&writers, post(259), hash);
    store.commit_tx_plan(&spare.receive(true)).unwrap();
    let key = FileKey {
        chat: a,
        feature: FeatureLabel::Chat,
        item: lalia_contract::default_item_key(d, seed_event(259)),
        part: 0,
    };
    assert_eq!(store.want_file(&key, None, None).unwrap(), Asked::Done);
    let visible = |store: &CoreStore, expected: bool| {
        assert_eq!(store.file(&key).unwrap().is_some(), expected);
        assert_eq!(store.named_file(&key).unwrap().is_some(), expected);
        assert_eq!(store.files().unwrap().len(), usize::from(expected));
        assert_eq!(
            store.uses_of_file(hash).unwrap().len(),
            usize::from(expected)
        );
    };
    visible(&store, true);
    // Encode the foreign value independently of the local 256-name limit.
    let bytes = (1..=257)
        .flat_map(|n| *seed_event(n).as_bytes())
        .collect::<Vec<_>>();
    let mut field = minicbor::Encoder::new(Vec::new());
    field
        .map(1)
        .unwrap()
        .bytes(d.as_bytes())
        .unwrap()
        .bytes(&bytes)
        .unwrap();
    let mut signed = post(260);
    let mut body: EncryptedEntryBody = decode(&signed.envelope.payload).unwrap();
    body.erase = decode(&field.into_writer()).unwrap();
    signed.envelope = sign_encrypted_entry(&writers[&d].signer, &body).unwrap();
    signed.rank.1 = *record_id(&signed.envelope).as_bytes();
    let page = |store: &CoreStore| {
        let job = store
            .sync()
            .unwrap()
            .job(JobKind::Erase, Some(a), None)
            .unwrap()
            .unwrap();
        action(Action::Page {
            position: job.position,
            opened: vec![],
            seal: None,
        })
    };
    let files = store.watch_files();
    store.commit_tx_plan(&signed.receive(true)).unwrap();
    assert!(files.has_changed().unwrap());
    visible(&store, false);
    let first = page(&store);
    store.set_fault(StoreFault::FailNextCommit("interrupted erase page".into()));
    assert!(matches!(store.commit_tx_plan(&first),
        Err(CommitError::Storage(e)) if e.to_string().contains("interrupted erase page")));
    drop(store);
    let mut store = open(core.clone());
    assert!(!store.sync().unwrap().ready(a).unwrap());
    assert!(store.commit_tx_plan(&first).unwrap().applied);
    let stale = page(&store);
    let more = erase(&writers, post(261), &[(d, seed_event(258))]);
    store.commit_tx_plan(&more.receive(true)).unwrap();
    assert!(!store.commit_tx_plan(&stale).unwrap().applied);
    drop(store);
    let mut store = open(core);
    assert!(!store.sync().unwrap().ready(a).unwrap());
    visible(&store, false);
    let files = store.watch_files();
    let last = page(&store);
    assert!(store.commit_tx_plan(&last).unwrap().applied);
    assert!(files.has_changed().unwrap());
    visible(&store, true);
    for n in 1..=258 {
        let late = Post::new(&writers, a, n, n + 300, 101);
        assert_eq!(
            store
                .commit_tx_plan(&late.receive(true))
                .unwrap()
                .sync
                .outcomes,
            [Outcome::Stored]
        );
        assert_eq!(
            store.sync().unwrap().winner(a, d, seed_event(n)).unwrap(),
            None
        );
    }
    let read = store.sync().unwrap();
    assert!(read.ready(a).unwrap());
    assert_eq!(
        read.fingerprint(a, Range::whole(Set::Entries))
            .unwrap()
            .count,
        3
    );
    for kept in [spare, signed, more] {
        assert_eq!(
            read.verified(a, kept.id()).unwrap().unwrap().as_bytes(),
            kept.envelope.as_bytes()
        );
    }
    assert!(store.store_damage_rows().unwrap().is_empty());
}

#[test]
fn many_versions_close_the_chat_across_restart_until_the_last_page() {
    use lalia_contract::{ChatStatus, UnreadCount, default_item_key};
    let dir = tempfile::tempdir().unwrap();
    let a = seed_aud(1);
    let core = CoreConfig::persistent(dir.path().join("many.sqlite"), builtin_features());
    let mut store = open(core.clone());
    let (writers, _) = prepare(&mut store, &[a], true);
    for n in 1..=513 {
        store
            .commit_tx_plan(&Post::new(&writers, a, 1, n, 100).receive(true))
            .unwrap();
    }
    let signed = erase(
        &writers,
        Post::new(&writers, a, 2, 514, 101),
        &[(seed_dev(2), seed_event(1))],
    );
    let worker = RebuildWorker::default();
    let item = default_item_key(seed_dev(2), seed_event(1));
    let feature = FeatureLabel::Chat;
    let search = |store: &CoreStore| {
        let mut search = Search::new(Words::new("post"), Place::Both, [a]);
        let mut reader = store.search_source(network()).unwrap().open().unwrap();
        let (hits, end) = reader.answer::<ChatFeature>(&mut search, Pace::default(), || true);
        assert!(matches!(end, End::Done), "{end:?}");
        (hits.len(), search.preparing)
    };
    let nr = store.item_changed_nr(a, feature, &item).unwrap().unwrap();
    let at = lalia_contract::WindowCursor {
        place: 200,
        tie: vec![],
        damage: false,
    };
    let visible = |s: &CoreStore, n| {
        s.entry_content(a, feature, (seed_dev(2), seed_event(n)))
            .unwrap()
            .is_some()
    };
    assert!(visible(&store, 1));
    assert_eq!(store.seen(a, &at, i64::MAX).unwrap(), [(seed_dev(2), 1)]);
    assert!(store.can_reconstruct_base(a, feature, &item, nr).unwrap());
    assert_eq!(search(&store), (1, 0));
    store.commit_tx_plan(&signed.receive(true)).unwrap();
    let all = Range::whole(Set::Entries);
    for _ in 0..2 {
        drop(store);
        store = open(core.clone());
        let read = store.sync().unwrap();
        assert!(!read.ready(a).unwrap());
        assert!(read.fingerprint(a, all).is_err());
        assert!(read.inclusions(a, 0, 1).is_err());
        assert!(read.record(a, signed.id()).is_err());
        assert_eq!(read.winner(a, seed_dev(2), seed_event(2)).unwrap(), None);
        assert!(read.verified(a, signed.id()).unwrap().is_none());
        let (status, summary) = worker.chat_summary(&store, a).unwrap();
        assert!(matches!(status, ChatStatus::Preparing { .. }));
        assert_eq!(summary.unread, UnreadCount::Unknown);
        assert_eq!(search(&store), (0, 1));
        assert_eq!(store.item_changed_nr(a, feature, &item).unwrap(), None);
        assert!(!visible(&store, 1));
        assert!(!visible(&store, 2));
        assert!(store.seen(a, &at, i64::MAX).unwrap().is_empty());
        assert!(!store.can_reconstruct_base(a, feature, &item, nr).unwrap());
        store
            .unread_above(a, feature, 0, |_| panic!("partial unread"))
            .unwrap();
        assert_eq!(
            store.first_counted(a, feature, seed_dev(2), 0).unwrap(),
            (None, None)
        );
        let page = store
            .window_with_worker::<ChatFeature>(
                a,
                &RebuildWorker::default(),
                None,
                WindowPart::Newest,
                20,
                None,
            )
            .unwrap();
        assert!(page.rows.is_empty());
        let job = read.job(JobKind::Erase, Some(a), None).unwrap().unwrap();
        let plan = action(Action::Page {
            position: job.position,
            opened: vec![],
            seal: None,
        });
        assert!(store.commit_tx_plan(&plan).unwrap().applied);
        assert!(!store.commit_tx_plan(&plan).unwrap().applied);
    }
    let read = store.sync().unwrap();
    assert!(read.ready(a).unwrap());
    assert_eq!(read.fingerprint(a, all).unwrap().count, 1);
    assert_eq!(small_snapshot(&store).entry_count, 1);
    assert_eq!(search(&store), (1, 0));
    assert!(!visible(&store, 1));
    assert!(visible(&store, 2));
    assert_eq!(store.seen(a, &at, i64::MAX).unwrap(), [(seed_dev(2), 1)]);
    assert_eq!(
        worker.chat_summary(&store, a).unwrap().1.unread,
        UnreadCount::Known(1)
    );
    assert_eq!(
        store.first_counted(a, feature, seed_dev(2), 0).unwrap(),
        (Some(101), None)
    );
}
