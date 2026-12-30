//! Two readers of signed bridge records. The reference keeps every original
//! post, independently of arrival order, window cursors and the stored view.
use super::*;
use hegel::generators as gs;
use lalia_node::sync::WriterName::{self, Absent, Named, Pending};
use lalia_proto::chat::MessageRef;
use lalia_proto::origin::{Changing, Fixed, Origin, Program};
use lalia_proto::roster::{AudienceKind, DeviceKind, DeviceRecord, Role};

fn rooms() -> [AudienceId; 2] {
    [seed_aud(1), seed_aud(2)]
}

fn head(version: u64, denied: Option<AudienceId>) -> SignedEnvelope {
    let mut b = TestRosterBuilder::new(network(), 250)
        .version(version)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .approved_device(3, 1, 1, true)
        .member(2, Role::Member, true)
        .device(4, 2, true);
    b.devices.push(DeviceRecord {
        device_id: seed_dev(2),
        kind: DeviceKind::BridgeDevice {
            enc_key: seed_enc_pub(2),
        },
        active: true,
    });
    for chat in rooms() {
        let members = if Some(chat) == denied {
            &[2][..]
        } else {
            &[1, 2]
        };
        b = b.audience(chat, AudienceKind::Channel, members);
        b.audiences.last_mut().unwrap().bridged = Some(true);
    }
    b.sign()
}

pub(super) fn reader(local: u8, core: CoreConfig) -> (CoreStore, bulk::Writers) {
    let mut db = CoreStore::open(
        core,
        Config {
            local: seed_dev(local),
            ..config()
        },
    )
    .unwrap();
    let (writers, _, mut setup) = bulk::prepare(&rooms(), 2);
    // Keep just the incoming keys for the bridge and the other reader.
    setup.key_book.as_mut().unwrap().keys.retain(|k| {
        k.sender_device == seed_dev(2) || (local == 1 && k.sender_device == seed_dev(3))
    });
    setup.key_base = Some(db.sync().unwrap().key_base());
    setup.sync = trust(&db, head(1, None)).sync;
    db.commit_tx_plan(&setup).unwrap();
    (db, writers)
}

fn memory() -> CoreConfig {
    CoreConfig {
        features: builtin_features(),
        ..Default::default()
    }
}

fn fixed(writer: u64, name: &str) -> Fixed {
    Fixed {
        writer: Some(writer),
        name: Some(name.into()),
        ..Default::default()
    }
}

fn message(stamp: i64, fixed: Fixed) -> ChatPayload {
    ChatPayload::Post {
        label: Default::default(),
        posted_time_ms: stamp,
        text: "outside".into(),
        reply_to: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: Some(Box::new(Origin {
            fixed,
            now: Changing::default(),
        })),
        sent_ms: None,
        count: None,
        poll: None,
    }
}

fn target(id: u64) -> MessageRef {
    MessageRef {
        device: seed_dev(2),
        event_id: seed_event(id),
    }
}

fn edit(id: u64, now: Option<Fixed>) -> ChatPayload {
    ChatPayload::Edit {
        mentioned_member_ids: None,
        posted_time_ms: 200,
        target: target(id),
        text: "edited".into(),
        link_preview: None,
        origin: Some(Box::new(Changing {
            fixed: now,
            ..Default::default()
        })),
    }
}

fn withdraw(id: u64) -> ChatPayload {
    ChatPayload::Withdraw {
        posted_time_ms: 300,
        target: target(id),
    }
}

fn record(writers: &bulk::Writers, room: usize, event: u64, payload: ChatPayload) -> Post {
    Post::signed(
        writers,
        AcceptedInput {
            chat: rooms()[room],
            device: seed_dev(2),
            event_id: seed_event(event),
            author: AuthorId::Device(seed_dev(2)),
            signed_time_ms: Some(lalia_proto::chat::payload_posted_ms(&payload)),
            payload: encode(&payload).unwrap(),
        },
        event,
    )
}

fn save(db: &mut CoreStore, post: &Post) {
    let done = db.commit_tx_plan(&post.receive(true)).unwrap();
    assert_eq!(done.sync.outcomes, [Outcome::Stored]);
}

#[test]
fn mentions_finish_a_burst_of_backdated_imports_while_more_arrive() {
    use lalia_node::UnreadCount;
    use lalia_node::search::{Candidate, Filter, Tally};
    use std::ops::ControlFlow;
    use std::sync::Arc;

    // Match every post except a reply whose parent is missing.
    #[derive(Debug)]
    struct All;
    impl Filter for All {
        fn needs_parent(&self, _: &Candidate<'_>, _: &[u8]) -> bool {
            true
        }
        fn matches(&self, row: &Candidate<'_>, parent: Option<&[u8]>) -> Option<bool> {
            Some(row.after.is_none() || parent.is_some())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat.sqlite");
    let core = CoreConfig::persistent(path.clone(), builtin_features());
    let (mut db, writers) = reader(1, core);
    let chat = rooms()[0];
    let mut read = db.search_source(network()).unwrap().open().unwrap();
    let mut list = Search::matching(Arc::new(All), [chat]);
    let mut badge = Tally::new(chat, Arc::new(All));
    let pace = Pace {
        turn: 2,
        some: 4,
        none: 4,
        ..Pace::default()
    };
    let add = |db: &mut CoreStore, n: u64| {
        let stamp = if n == 29 {
            110
        } else {
            100 - i64::try_from(n).unwrap()
        };
        let mut post = message(stamp, fixed(1, "Ada"));
        if let ChatPayload::Post {
            count, reply_to, ..
        } = &mut post
        {
            *reply_to = match n {
                27 => Some(target(90)),
                28 => Some(target(29)),
                _ => None,
            };
            let prev = match n {
                1 => Some(0),
                7 => Some(1),
                27..=28 => Some(n - 25),
                30..=34 => Some(n - 26),
                _ => None,
            };
            if let Some(prev) = prev {
                let prev = i64::try_from(prev).unwrap();
                *count = Some(lalia_proto::chat::Count {
                    now: prev + 1,
                    prev,
                });
            }
        }
        let post = record(&writers, 0, n, post);
        save(db, &post);
        post.id()
    };
    let count = |badge: &mut Tally, read: &mut _, through| loop {
        let turn = badge.turn::<ChatFeature>(read, through, 2, 100).unwrap();
        if let ControlFlow::Break(value) = turn {
            break value;
        }
    };
    let first = add(&mut db, 1);
    let token = db.history_token(chat);
    let start = db.arrival().unwrap();
    list.follow(chat, start);
    let (hits, end) = read.answer::<ChatFeature>(&mut list, pace, || true);
    assert!(matches!(end, End::Done));
    assert_eq!(hits.len(), 1);
    assert_eq!(count(&mut badge, &mut read, start), UnreadCount::Known(1));
    for n in 2..=10 {
        add(&mut db, n);
    }
    let mut stamps = Vec::new();
    for batch in 0..5 {
        if batch > 0 {
            for n in 7..=10 {
                add(&mut db, n + batch * 4);
            }
        }
        let through = db.arrival().unwrap();
        assert_eq!(db.history_token(chat), token);
        list.follow(chat, through);
        let checked = list.checked;
        let (hits, end) = read.answer::<ChatFeature>(&mut list, pace, || true);
        assert!(matches!(end, End::More));
        assert!(list.checked - checked <= pace.none);
        stamps.extend(hits.iter().map(|h| h.page.places[0].place));
        assert_eq!(count(&mut badge, &mut read, through), UnreadCount::Known(2));
    }
    assert!(!stamps.is_empty(), "later arrivals held up the first burst");
    loop {
        let (hits, end) = read.answer::<ChatFeature>(&mut list, pace, || true);
        stamps.extend(hits.iter().map(|h| h.page.places[0].place));
        if matches!(end, End::Done) {
            break;
        }
        assert!(matches!(end, End::More));
    }
    assert_eq!(stamps, (74..=98).rev().collect::<Vec<_>>());
    assert_eq!(list.checked, 26);

    // Two missing parents, then a quiet one with a clock ahead of its
    // reply. Both readers must finish the frozen batch before revisiting
    // the reply. More arrivals meanwhile do not extend that batch.
    for n in 27..=28 {
        add(&mut db, n);
    }
    let before = db.arrival().unwrap();
    list.follow(chat, before);
    let (hits, end) = read.answer::<ChatFeature>(&mut list, pace, || true);
    assert!(hits.is_empty() && matches!(end, End::Done));
    assert_eq!(count(&mut badge, &mut read, before), UnreadCount::Known(2));
    let mut capped = Tally::new(chat, Arc::new(All));
    assert_eq!(count(&mut capped, &mut read, before), UnreadCount::Known(2));
    for n in 29..=34 {
        add(&mut db, n);
    }
    let batch = db.arrival().unwrap();
    list.follow(chat, batch);
    let (_, end) = read.answer::<ChatFeature>(&mut list, pace, || true);
    assert!(matches!(end, End::More));
    let early = list.repeat().next();
    let partial = |badge: &mut Tally, read: &mut _, through, cap| {
        badge.turn::<ChatFeature>(read, through, 2, cap).unwrap()
    };
    assert_eq!(
        partial(&mut badge, &mut read, batch, 100),
        ControlFlow::Continue(3)
    );
    let full = ControlFlow::Break(UnreadCount::Known(3));
    assert_eq!(partial(&mut capped, &mut read, batch, 3), full);
    add(&mut db, 35);
    let through = db.arrival().unwrap();
    list.follow(chat, through);
    let next = partial(&mut badge, &mut read, through, 100);
    let reused = partial(&mut capped, &mut read, through, 3);
    assert_eq!(
        (early, next, reused),
        (None, ControlFlow::Continue(5), full)
    );
    read.answer::<ChatFeature>(&mut list, pace, || true);
    assert_eq!(list.repeat().collect::<Vec<_>>(), [chat]);
    assert_eq!(count(&mut badge, &mut read, through), UnreadCount::Known(8));
    assert_eq!(
        count(&mut capped, &mut read, through),
        UnreadCount::Known(8)
    );
    list.reopen(Arc::new(All), |_| false, [chat]);
    list.follow(chat, through);
    let (hits, end) = read.answer::<ChatFeature>(&mut list, Pace::default(), || true);
    assert!(matches!(end, End::Done));
    assert_eq!(hits.len(), 34);
    assert_eq!(list.repeat().next(), None);
    assert_eq!(db.history_token(chat), token);

    // One counted original breaks while the badge is on screen. A window
    // discovers it without a commit. As in Mentions, reuse the tally only
    // while the history token holds.
    let fault = DiskCorruption::CorruptSyncRecord {
        audience_id: chat,
        id: first,
        bytes: vec![0xff, 0],
    };
    assert_eq!(
        lalia_test_fixtures::corrupt_open_store(&path, fault).unwrap(),
        1
    );
    let other = db.history_token(rooms()[1]);
    read_damage(&db);
    if db.history_token(chat) != token {
        badge = Tally::new(chat, Arc::new(All));
    }
    let through = db.arrival().unwrap();
    assert_eq!(count(&mut badge, &mut read, through), UnreadCount::Unknown);
    let token = db.history_token(chat);
    read_damage(&db);
    assert_eq!(db.history_token(chat), token);
    assert_eq!(db.history_token(rooms()[1]), other);
    save(&mut db, &record(&writers, 0, 36, edit(7, None)));
    assert_ne!(db.history_token(chat), token);
}

fn step(db: &mut CoreStore) -> bool {
    let worker = RebuildWorker::from_store(db).unwrap();
    db.step_writer_names::<ChatFeature>(&worker, network())
        .unwrap()
}

fn resolve(db: &mut CoreStore, ids: &[u64]) -> Vec<WriterName> {
    let mut answers = db.writer_names(ids);
    let mut signal = db.watch_writer_names();
    while answers.contains(&Pending) {
        let more = step(db);
        let after = db.writer_names(ids);
        assert_eq!(signal.has_changed().unwrap(), answers != after);
        signal.mark_unchanged();
        assert_eq!(more, after.contains(&Pending));
        answers = after;
    }
    answers
}

#[test]
fn live_names_follow_the_winner_through_edits_and_rollback() {
    let (mut db, writers) = reader(1, memory());
    let post = |id, payload| record(&writers, 0, id, payload);
    let ids = &[1, 2, 3];
    assert_eq!(resolve(&mut db, ids), [Absent, Absent, Absent]);
    let mut watch = db.watch_writer_names();
    let name = |n: &str| Named(n.into());
    let first = post(1, message(10, fixed(1, "first")));
    db.set_fault(StoreFault::FailNextCommit("not saved".into()));
    let error = db.commit_tx_plan(&first.receive(true)).unwrap_err();
    assert!(error.to_string().contains("not saved"));
    assert_eq!(db.writer_names(ids), [Absent, Absent, Absent]);
    assert!(!watch.has_changed().unwrap());
    save(&mut db, &first);
    assert_eq!(db.writer_names(ids), [name("first"), Absent, Absent]);
    assert!(watch.has_changed().unwrap());
    watch.mark_unchanged();
    save(&mut db, &post(2, message(30, fixed(1, "first"))));
    save(&mut db, &post(3, message(20, fixed(1, "middle"))));
    save(&mut db, &post(4, edit(2, Some(fixed(2, "forged")))));
    assert_eq!(db.writer_names(ids), [name("first"), Absent, Absent]);
    assert!(!watch.has_changed().unwrap());
    save(&mut db, &post(5, withdraw(2)));
    assert_eq!(db.writer_names(ids), [Pending, Pending, Pending]);
    assert!(watch.has_changed().unwrap());
    assert_eq!(resolve(&mut db, ids), [name("middle"), Absent, Absent]);
    save(&mut db, &post(6, message(40, fixed(1, ""))));
    save(&mut db, &post(7, message(50, Fixed::default())));
    save(&mut db, &post(8, edit(7, Some(fixed(2, "revealed")))));
    assert_eq!(db.writer_names(ids), [Absent, name("revealed"), Absent]);
    save(&mut db, &post(9, edit(7, None)));
    assert_eq!(resolve(&mut db, ids), [Absent, Absent, Absent]);
}

#[test]
fn a_webhook_is_not_a_bot() {
    let (mut db, writers) = reader(1, memory());
    for (id, webhook) in [(1, false), (2, true)] {
        let mut who = fixed(id, "program");
        who.program = Some(Program {
            webhook,
            picture: None,
        });
        save(&mut db, &record(&writers, 0, id, message(10, who)));
    }
    assert_eq!(resolve(&mut db, &[1, 2]), [Named("program".into()), Absent]);
}

fn read_damage(db: &CoreStore) {
    let worker = RebuildWorker::from_store(db).unwrap();
    let ctx = WindowVerifyCtx {
        network_id: network(),
        show_damaged: false,
    };
    let page = db.window_with_worker::<ChatFeature>(
        rooms()[0],
        &worker,
        None,
        WindowPart::Newest,
        10,
        Some(ctx),
    );
    assert!(matches!(
        page,
        Err(lalia_node::WindowReadError::StoreIntegrity(_))
    ));
}

#[test]
fn forged_and_damaged_origins_cannot_supply_a_name() {
    let (mut db, writers) = reader(1, memory());
    let post = |id, name: &str| {
        record(
            &writers,
            0,
            id,
            message(id.try_into().unwrap(), fixed(1, name)),
        )
    };
    let good = post(1, "good");
    let newest = post(2, "newest");
    let member = Post::signed(
        &writers,
        AcceptedInput {
            author: AuthorId::Member(seed_member(1)),
            device: seed_dev(3),
            ..post(3, "forged").input
        },
        1,
    );
    for row in [&good, &newest, &member] {
        save(&mut db, row);
    }
    let expected = [Named("newest".into())];
    assert_eq!(resolve(&mut db, &[1]), expected);
    db.commit_tx_plan(&newest.damage()).unwrap();
    assert_eq!(db.writer_names(&[1]), [Pending]);
    read_damage(&db);
    assert_eq!(resolve(&mut db, &[1]), [Named("good".into())]);
    let watch = db.watch_writer_names();
    read_damage(&db);
    assert_eq!(db.writer_names(&[1]), [Named("good".into())]);
    assert!(!watch.has_changed().unwrap());
    db.commit_tx_plan(&newest.receive(true)).unwrap();
    assert_eq!(db.writer_names(&[1]), expected);
}

#[test]
fn a_damaged_edit_withdraws_the_writer_it_revealed() {
    let (mut db, writers) = reader(1, memory());
    let unknown = record(&writers, 0, 1, message(1, Fixed::default()));
    let reveal = record(&writers, 0, 2, edit(1, Some(fixed(1, "revealed"))));
    save(&mut db, &unknown);
    save(&mut db, &reveal);
    let expected = [Named("revealed".into())];
    assert_eq!(resolve(&mut db, &[1]), expected);
    db.commit_tx_plan(&reveal.damage()).unwrap();
    assert_eq!(db.writer_names(&[1]), [Pending]);
    assert_eq!(resolve(&mut db, &[1]), [Absent]);
    db.commit_tx_plan(&reveal.receive(true)).unwrap();
    assert_eq!(resolve(&mut db, &[1]), expected);
}

#[test]
fn moving_an_ordinary_post_out_of_its_item_withdraws_its_name() {
    let (mut db, writers) = reader(1, memory());
    let before = record(&writers, 0, 1, message(1, fixed(1, "before")));
    let ordinary = record(&writers, 0, 2, message(2, fixed(1, "ordinary")));
    save(&mut db, &before);
    save(&mut db, &ordinary);
    assert_eq!(resolve(&mut db, &[1]), [Named("ordinary".into())]);
    let moved = Post::signed(&writers, record(&writers, 0, 2, edit(1, None)).input, 3);
    let watch = db.watch_writer_names();
    save(&mut db, &moved);
    assert!(watch.has_changed().unwrap());
    assert_eq!(db.writer_names(&[1]), [Pending]);
    assert_eq!(resolve(&mut db, &[1]), [Named("before".into())]);
}

#[test]
fn damage_on_the_second_page_keeps_the_first_pages_winners() {
    let (mut db, writers) = reader(1, memory());
    let post = |id, who| record(&writers, 0, id, message(id.try_into().unwrap(), who));
    save(&mut db, &post(1, fixed(1, "earlier")));
    let broken = post(2, fixed(1, "broken"));
    save(&mut db, &broken);
    db.commit_tx_plan(&broken.damage()).unwrap();
    for id in 3..53 {
        save(&mut db, &post(id, fixed(2, "recent")));
    }
    let recent = Named("recent".into());
    assert_eq!(resolve(&mut db, &[2]), std::slice::from_ref(&recent));
    assert_eq!(db.writer_names(&[1, 2]), [Pending, recent.clone()]);
    assert!(!step(&mut db));
    assert_eq!(db.writer_names(&[1, 2]), [Named("earlier".into()), recent]);
    assert_eq!(db.writer_names(&[3]), [Absent]);
}

#[test]
fn a_live_arrival_below_the_cursor_proves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("saved"), builtin_features());
    let (mut db, writers) = reader(1, core.clone());
    let post = |id, who| record(&writers, 0, id, message(id.try_into().unwrap(), who));
    save(&mut db, &post(2, fixed(1, "winner")));
    for id in 3..53 {
        save(&mut db, &post(id, fixed(2, "frequent")));
    }
    assert_eq!(db.writer_names(&[1]), [Pending]);
    assert!(step(&mut db));
    save(&mut db, &post(1, fixed(1, "too old")));
    assert_eq!(db.writer_names(&[1]), [Pending]);
    assert!(db.writer_names(&[]).is_empty());
    assert!(!step(&mut db));
    assert_eq!(resolve(&mut db, &[2]), [Named("frequent".into())]);
    assert_eq!(db.writer_names(&[1]), [Pending]);
    assert!(!step(&mut db));
    assert_eq!(db.writer_names(&[1]), [Named("winner".into())]);
    assert_eq!(db.writer_names(&[9]), [Absent]);
    drop(db);
    let mut db = open(core.clone());
    assert_eq!(db.writer_names(&[1]), [Pending]);
    assert!(step(&mut db));
    drop(db);
    let mut db = open(core.clone());
    save(&mut db, &post(55, fixed(1, "intervening")));
    drop(db);
    let mut db = open(core);
    assert_eq!(resolve(&mut db, &[1]), [Named("intervening".into())]);
    // There is a page still to walk in the chat that just supplied a name.
    assert_eq!(
        db.writer_names(&[1, 9]),
        [Named("intervening".into()), Pending]
    );
    let denied = trust(&db, head(2, Some(rooms()[0])));
    db.commit_tx_plan(&denied).unwrap();
    assert!(!step(&mut db));
    assert_eq!(db.writer_names(&[1, 9]), [Absent, Absent]);
}

#[test]
fn denial_and_rebuild_exclude_a_chat_immediately() {
    let (mut db, writers) = reader(1, memory());
    let [a, b] = rooms();
    for (room, name) in ["older", "newer"].into_iter().enumerate() {
        save(
            &mut db,
            &record(&writers, room, 1, message(10, fixed(1, name))),
        );
    }
    let newer = [Named("newer".into())];
    assert_eq!(resolve(&mut db, &[1]), newer);
    let mut watch = db.watch_writer_names();
    let denied = trust(&db, head(2, Some(b)));
    db.commit_tx_plan(&denied).unwrap();
    assert_eq!(db.writer_names(&[1]), [Named("older".into())]);
    assert!(watch.has_changed().unwrap());
    watch.mark_unchanged();
    let ready = db.history_token(a);
    db.rebuild_view(a, db.view_version()).unwrap();
    assert_ne!(db.history_token(a), ready);
    assert_eq!(db.writer_names(&[1]), [Absent]);
    assert!(watch.has_changed().unwrap());
    let mut worker = RebuildWorker::from_store(&db).unwrap();
    db.set_fault(StoreFault::FailNextRebuildChunk("stalled".into()));
    assert!(matches!(
        worker.step_once(&mut db, 0).0,
        StepWorkerOutcome::Stalled { .. }
    ));
    assert!(
        !db.step_writer_names::<ChatFeature>(&worker, network())
            .unwrap()
    );
    assert_eq!(db.writer_names(&[1]), [Absent]);
    let grant = trust(&db, head(3, None));
    db.commit_tx_plan(&grant).unwrap();
    assert_eq!(db.writer_names(&[1]), [Pending]);
    assert_eq!(resolve(&mut db, &[1]), newer);
    let preparing = db.history_token(a);
    lalia_core::observe::old::rebuild(&mut db).unwrap();
    assert_ne!(db.history_token(a), preparing);
    assert_eq!(db.writer_names(&[1]), [Pending]);
    assert_eq!(resolve(&mut db, &[1]), newer);
}

#[test]
fn two_readers_agree_with_all_the_surviving_posts() {
    evidence::histories("writer-names", 48, |tc, trace| {
        let (mut left, writers) = reader(1, memory());
        let (mut right, _) = reader(3, memory());
        let ids = [1, 2, 3, 4];
        let draw = |max| tc.draw(gs::integers::<u64>().min_value(1).max_value(max));
        let mut messages = Vec::new();
        let mut model = Vec::new();
        for id in 1..=12 {
            let room = usize::from(tc.draw(gs::booleans()));
            let writer = draw(3);
            let stamp = i64::try_from(draw(4)).unwrap();
            let name = format!("name {}", draw(5));
            let deleted = draw(4) == 1;
            let post = message(stamp, fixed(writer, &name));
            messages.push(record(&writers, room, id, post));
            if deleted {
                messages.push(record(&writers, room, id + 20, withdraw(id)));
            } else {
                model.push((writer, stamp, id, room, name));
                if tc.draw(gs::booleans()) {
                    let change = edit(id, Some(fixed(4, "wrong")));
                    messages.push(record(&writers, room, id + 40, change));
                }
            }
        }
        let expected = |excluded| {
            ids.map(|id| {
                model
                    .iter()
                    .filter(|(w, _, _, r, _)| *w == id && Some(*r) != excluded)
                    .max_by_key(|(_, stamp, event, room, _)| (*stamp, *event, *room))
                    .map_or(Absent, |p| Named(p.4.clone()))
            })
        };
        assert_eq!(resolve(&mut left, &ids), [Absent, Absent, Absent, Absent]);
        for (one, other) in messages.iter().zip(messages.iter().rev()) {
            save(&mut left, one);
            save(&mut right, other);
        }
        for db in [&mut left, &mut right] {
            assert_eq!(resolve(db, &ids), expected(None));
            trace.same("writer names", "two orders", "compared");
            let room = usize::from(tc.draw(gs::booleans()));
            let chat = rooms()[room];
            let denied = trust(db, head(2, Some(chat)));
            db.commit_tx_plan(&denied).unwrap();
            assert_eq!(resolve(db, &ids), expected(Some(room)));
            let grant = trust(db, head(3, None));
            db.commit_tx_plan(&grant).unwrap();
            assert_eq!(resolve(db, &ids), expected(None));
            db.rebuild_view(chat, db.view_version()).unwrap();
            assert_eq!(resolve(db, &ids), expected(Some(room)));
            lalia_core::observe::old::rebuild(db).unwrap();
            assert_eq!(resolve(db, &ids), expected(None));
            trace.same("writer names", "readable", "rebuilt");
        }
    });
}
