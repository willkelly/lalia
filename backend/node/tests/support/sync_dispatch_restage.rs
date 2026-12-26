//! A single dispatch owns the writer through restaging. Observe commit
//! order by cutting identical fixtures at each SQLite commit boundary,
//! then check the uninterrupted run and its durable result.
use super::*;
use lalia_node::{CommandRefusal, ItemRowView, WindowRow};
use lalia_proto::sender_keys::{SymmetricKey, seal_key_wrap};
use lalia_test_fixtures::{DiskCorruption, apply_disk_corruption};

fn damage(core: &CoreConfig, audience_id: AudienceId, id: EntryHash) {
    let fault = DiskCorruption::CorruptSyncRecord {
        audience_id,
        id,
        bytes: id.as_bytes().to_vec(),
    };
    assert_eq!(
        apply_disk_corruption(core.path.as_ref().unwrap(), fault).unwrap(),
        1
    );
}

fn check_original(
    node: &Node,
    a: AudienceId,
    id: EntryHash,
    seq: i64,
    withdrawn: bool,
    ready: bool,
) {
    let r = node.record(a, id).unwrap().unwrap();
    assert_eq!(r.raw, id.as_bytes());
    assert_eq!(
        r.damage,
        withdrawn.then(|| *blake3::hash(id.as_bytes()).as_bytes())
    );
    assert_eq!(r.sequence, (!withdrawn).then_some(seq));
    let (_, entries) = included(node, a, ready);
    assert_eq!(
        entries
            .iter()
            .find(|i| i.key.id() == id)
            .map(|i| i.sequence),
        r.sequence
    );
}

#[test]
fn two_withdrawals_then_the_same_recheck_commits() {
    let mut trace = Trace::default();
    worker::run(async {
        let a = seed_aud(31);
        let mut fixture = None;
        for stop in [Some(0), Some(1), Some(2), None] {
            let dir = tempfile::tempdir().unwrap();
            let core = CoreConfig::persistent(dir.path().join("page.sqlite"), builtin_features());
            let posts = rechecks(&core, &[(a, seed_dev(2))], 5);
            // Intact candidates surround both failures in page order.
            let broken = [posts[1].id, posts[3].id];
            let db = store(&core);
            let raw = |id| db.sync().unwrap().record(a, id).unwrap().unwrap().raw;
            let originals = BTreeMap::from(broken.map(|id| (id, raw(id))));
            drop(db);
            for id in broken {
                damage(&core, a, id);
            }
            let node = launch(&core).await;
            let mut q = queues(&node);
            assert_eq!(q.jobs.len(), 1);
            let job = q.jobs[0].clone();
            let (cut, original) = included(&node, a, true);
            let seq = |id| original.iter().find(|r| r.key.id() == id).unwrap().sequence;
            assert_eq!(
                fixture.get_or_insert((job.clone(), original.clone())),
                &(job.clone(), original.clone())
            );
            for id in broken {
                check_original(&node, a, id, seq(id), false, true);
            }
            projections(&node, &posts, &BTreeSet::new());
            let counter = commits(&node, stop);
            let result = node.step_due(Some(Class::Job)).await;
            assert_eq!(counter.load(Ordering::SeqCst), stop.unwrap_or(2) + 1);
            let mut admitted = BTreeSet::new();
            if stop.is_some() {
                let error = result.unwrap_err();
                assert!(q.stalled.insert(item(&job), format!("{error:#}")).is_none());
            } else {
                assert!(result.unwrap());
                q.jobs.clear();
                admitted.extend(posts.iter().map(|p| p.id).filter(|id| !broken.contains(id)));
            }
            assert_eq!(queues(&node), q);
            let withdrawn = &broken[..stop.unwrap_or(2)];
            let remaining: Vec<_> = original
                .iter()
                .copied()
                .filter(|i| !withdrawn.contains(&i.key.id()))
                .collect();
            let check = |node: &Node| {
                for id in broken {
                    check_original(node, a, id, seq(id), withdrawn.contains(&id), true);
                }
                assert_eq!(included(node, a, true), (cut, remaining.clone()));
                projections(node, &posts, &admitted);
                assert_eq!(node.jobs(0).unwrap(), q.jobs);
            };
            check(&node);
            node.shutdown().await.unwrap();
            drop(node);
            let reopened = launch(&core).await;
            check(&reopened);
            reopened.shutdown().await.unwrap();
            drop(reopened);
            if stop.is_some() {
                continue;
            }
            // The right originals come out again. The next start finds them.
            for id in broken {
                let fault = DiskCorruption::CorruptSyncRecord {
                    audience_id: a,
                    id,
                    bytes: originals[&id].clone(),
                };
                let path = core.path.as_ref().unwrap();
                assert_eq!(apply_disk_corruption(path, fault).unwrap(), 1);
            }
            let mended = launch(&core).await;
            projections(&mended, &posts, &posts.iter().map(|p| p.id).collect());
            let (_, entries) = included(&mended, a, true);
            let listed: BTreeSet<_> = entries.iter().map(|i| i.key.id()).collect();
            assert!(posts.iter().all(|p| listed.contains(&p.id)));
            mended.shutdown().await.unwrap();
        }
    });
    trace.observed("N", "restage", "pending", "pageDamage", "committed");
    trace.emit("dispatch-page-damage");
}

fn wrap_fixture(core: &CoreConfig, a: AudienceId) -> EntryHash {
    // Person 2 has no first device here. The one saved wrap is exactly the
    // edge the send must read to reach device 2.
    let mut head = TestRosterBuilder::new(network(), 250)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, 2, true)
        .device(3, 2, true);
    head.members[1].first.clear();
    let head = head.sign();
    let mut db = store(core);
    authority(&mut db, Event::Roster(head), &[]);
    authority(&mut db, introduce(group(), 1), &[a]);
    let readers = || BTreeSet::from([seed_dev(2), seed_dev(3)]);
    assert_eq!(db.sync().unwrap().readers(a).unwrap().waiting, readers());
    let key = SymmetricKey::from_bytes([51; 32]);
    let envelope = seal_key_wrap(
        &seed_sk(1),
        network(),
        a,
        seed_dev(1),
        key.key_id(),
        &key,
        seed_dev(2),
        seed_enc_pub(2),
        [52; 32],
    )
    .unwrap();
    let id = entry_envelope_hash(&envelope);
    save(
        &mut db,
        a,
        vec![Incoming {
            envelope,
            plaintext: None,
        }],
    );
    assert_eq!(
        db.sync().unwrap().readers(a).unwrap().waiting,
        BTreeSet::from([seed_dev(3)])
    );
    drop(db);
    damage(core, a, id);
    id
}

fn single_post(node: &Node, req: &CommandRequest<ChatCommand>, broken: EntryHash, ready: bool) {
    let a = req.chat;
    let device = seed_dev(1);
    let event = lalia_node::command_identity::<ChatFeature>(
        &lalia_node::EventKey::of(seed_sk(1).as_bytes()),
        req,
    )
    .unwrap()
    .0;
    check_original(node, a, broken, 2, true, ready);
    let (cut, rows) = included(node, a, ready);
    assert_eq!(cut, 4);
    assert_eq!(
        rows.iter().map(|r| (r.sequence, r.set)).collect::<Vec<_>>(),
        [(1, Set::Membership), (3, Set::Keys), (4, Set::Entries)]
    );
    let wrap = node.record(a, rows[1].key.id()).unwrap().unwrap();
    let entry = node.record(a, rows[2].key.id()).unwrap().unwrap();
    assert_eq!(
        (wrap.kind, wrap.sender, wrap.recipient),
        (Kind::Wrap, Some(device), Some(device))
    );
    assert_eq!(wrap.key_id, entry.key_id);
    assert!(entry.key_id.is_some());
    assert_eq!(
        (entry.signer, entry.event, entry.status),
        (device, Some(event), Status::Admitted)
    );
    assert_eq!(node.unconfirmed(a).unwrap(), 1);
    let saved = snapshot(node);
    assert_eq!(
        (saved.entry_count, saved.item_count, saved.sent.len()),
        (1, 1, 1)
    );
    let receipt = &saved.sent[0];
    assert_eq!(receipt.chat, a.as_bytes());
    assert_eq!(receipt.device, device.as_bytes());
    assert_eq!(receipt.event, event.as_bytes());
    assert_eq!(receipt.operation, "post");
    assert_eq!(receipt.action_id, req.action_id);
    assert_eq!(receipt.nr, 1);
    assert_eq!(
        saved.entries[0].version,
        SnapshotVersion::Entry {
            author_seq: Some(1),
            entry_hash: rows[2].key.id()
        }
    );
    let page = node.window::<ChatFeature>(a, None, 10).unwrap();
    assert!(!page.has_more);
    assert!(
        matches!(page.rows.as_slice(),[WindowRow::Item {view:ItemRowView {text:Some(text),..},..}] if text=="one post")
    );
    assert_eq!(
        node.readers(a).unwrap().waiting,
        BTreeSet::from([seed_dev(2), seed_dev(3)])
    );
}

/// The chat stays closed until the last page of its Share job.
async fn open_again(node: &Node, a: AudienceId) {
    assert!(shares(&node.jobs(0).unwrap()).contains(&a));
    while shares(&node.jobs(0).unwrap()).contains(&a) {
        let _ = included(node, a, false);
        assert!(node.step_due(Some(Class::Job)).await.unwrap());
    }
}

#[test]
fn send_withdraws_the_reader_edge_before_writing_the_only_receipt() {
    let mut trace = Trace::default();
    worker::run(async {
        let a = group().id();
        let req = request(a);
        let answer = |replayed| CommandOutcome::Done {
            device: seed_dev(1),
            event_id: lalia_node::command_identity::<ChatFeature>(
                &lalia_node::EventKey::of(seed_sk(1).as_bytes()),
                &req,
            )
            .unwrap()
            .0,
            nr: 1,
            replayed,
        };
        let mut fixture = None;
        for stop in [Some(0), Some(1), None] {
            let dir = tempfile::tempdir().unwrap();
            let core = CoreConfig::persistent(dir.path().join("send.sqlite"), builtin_features());
            let broken = wrap_fixture(&core, a);
            let node = launch(&core).await;
            check_original(&node, a, broken, 2, false, true);
            let before = included(&node, a, true);
            assert_eq!(before.0, 2);
            assert_eq!(fixture.get_or_insert(before.clone()), &before);
            let q = queues(&node);
            let empty = snapshot(&node);
            assert!(empty.entries.is_empty() && empty.items.is_empty() && empty.sent.is_empty());
            let counter = commits(&node, stop);
            let result = node.command::<ChatFeature>(req.clone()).await;
            assert_eq!(counter.load(Ordering::SeqCst), stop.unwrap_or(1) + 1);
            if let Some(limit) = stop {
                if limit == 0 {
                    assert!(result.is_err());
                    assert_eq!(queues(&node), q);
                    assert_eq!(included(&node, a, true), before);
                } else {
                    assert!(matches!(
                        result.unwrap(),
                        CommandOutcome::Refused(CommandRefusal::StoreError(_))
                    ));
                    // The lost wrap reached a reader. No session opens
                    // until its Share job has run.
                    assert_eq!(included(&node, a, false), (2, vec![before.1[0]]));
                    assert!(node.live_streams().is_empty());
                }
                check_original(&node, a, broken, 2, limit == 1, limit == 0);
                assert_eq!(snapshot(&node), empty);
                assert_eq!(node.unconfirmed(a).unwrap(), 0);
                node.shutdown().await.unwrap();
                drop(node);
                if limit == 1 {
                    // Nobody writes here again. The job alone opens the chat.
                    // It signs nothing: this device saved the lost wrap but
                    // never had its key.
                    let reopened = launch(&core).await;
                    open_again(&reopened, a).await;
                    assert_eq!(included(&reopened, a, true), (2, vec![before.1[0]]));
                    reopened.shutdown().await.unwrap();
                }
                continue;
            }
            assert_eq!(result.unwrap(), answer(false));
            single_post(&node, &req, broken, false);
            let committed = saved_while(&node, Some(a));
            let after = queues(&node);
            assert!(node.live_streams().is_empty());
            assert!(after.stalled.is_empty());
            assert_eq!(
                node.command::<ChatFeature>(req.clone()).await.unwrap(),
                answer(true)
            );
            assert_eq!(counter.load(Ordering::SeqCst), 2);
            assert_eq!(saved_while(&node, Some(a)), committed);
            assert_eq!(queues(&node), after);
            node.shutdown().await.unwrap();
            drop(node);
            let reopened = launch(&core).await;
            single_post(&reopened, &req, broken, false);
            assert_eq!(included(&reopened, a, false), committed.2[&a]);
            assert_eq!(snapshot(&reopened).sent, committed.1.sent);
            let counter = commits(&reopened, None);
            assert_eq!(
                reopened.command::<ChatFeature>(req.clone()).await.unwrap(),
                answer(true)
            );
            assert_eq!(counter.load(Ordering::SeqCst), 0);
            single_post(&reopened, &req, broken, false);
            // This adds nothing: the command has signed for every reader it
            // may sign for.
            open_again(&reopened, a).await;
            single_post(&reopened, &req, broken, true);
            reopened.shutdown().await.unwrap();
        }
    });
    trace.observed("N", "restage", "pending", "sendDamagedWrap", "committed");
    trace.emit("dispatch-send-damage");
}
