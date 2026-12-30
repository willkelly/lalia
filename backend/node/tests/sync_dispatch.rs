//! §8: drive the node's real writer one turn at a time. Core prepares
//! closed stores; only the node dispatches the work under observation.
#[path = "support/saved_bulk.rs"]
pub mod bulk;
#[path = "support/chat_command.rs"]
mod chat_command;
#[path = "support/sync_evidence.rs"]
pub mod evidence;
#[path = "support/sync_harness.rs"]
pub mod harness;
#[path = "support/saved_profile.rs"]
pub mod profile;
#[path = "support/sync_dispatch_restage.rs"]
mod restage;
#[path = "support/worker.rs"]
#[allow(dead_code)]
mod worker;

use evidence::Trace;
use harness::{commits, contact, launch};
use hegel::generators as gs;
use lalia_core::sync::{
    Action, Config, Inclusion, Incoming, Job, JobKind, Kind, Plaintext, Status,
};
use lalia_core::{CoreConfig, CoreSnapshot, CoreStore, SnapshotVersion, StoreFault, TxPlan};
use lalia_node::sync::{Class, Node, WorkItem};
use lalia_node::{
    AcceptedInput, ChatCommand, ChatFeature, CommandOutcome, CommandRequest, builtin_features,
};
use lalia_proto::chat::{ChatPayload, derive_personal_replica_id};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sender_keys::SenderKeyState;
use lalia_proto::sync::{Outcome, Set};
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel, sign_encrypted_entry};
use lalia_proto::trust::{DmBody, Event, Source, Trust, sign_attestation};
use lalia_proto::wire::{SignedEnvelope, decode, encode};
use profile::{common::*, network};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

const K: usize = 1000;

#[test]
fn writer_names_wake_for_a_packed_page_and_a_live_rename() {
    use lalia_node::sync::WriterName::{Absent, Named, Pending};
    use lalia_proto::origin::{Changing, Fixed, Origin};
    use lalia_proto::roster::{DeviceKind, DeviceRecord};
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("names.sqlite"), builtin_features());
    let chat = seed_aud(1);
    let mut b = TestRosterBuilder::new(network(), 250)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .audience(chat, AudienceKind::Channel, &[1]);
    b.audiences[0].bridged = Some(true);
    b.devices.push(DeviceRecord {
        device_id: seed_dev(2),
        kind: DeviceKind::BridgeDevice {
            enc_key: seed_enc_pub(2),
        },
        active: true,
    });
    let page = |id: u64, name: &str| {
        let origin = Origin {
            fixed: Fixed {
                id,
                writer: Some(9),
                name: Some(name.into()),
                ..Default::default()
            },
            now: Changing::default(),
        };
        let command = ChatCommand::Mirror {
            text: "test".into(),
            origin: Box::new(origin),
            reply_to: None,
            requested_ms: id.try_into().unwrap(),
            quiet: true,
        };
        (seed_event(id), command)
    };
    worker::run(async {
        let node = harness::manual(2, &core, None).await;
        node.apply_roster(b.sign()).await.unwrap();
        let posts = vec![page(1, "one"), page(2, "two")];
        assert_eq!(
            node.import::<ChatFeature>(chat, posts)
                .await
                .unwrap()
                .unwrap(),
            2
        );
        node.shutdown().await.unwrap();
        let node = harness::manual(2, &core, None).await;
        let ids = &[9, 42, 9];
        let mut changed = node.watch_writer_names();
        let state = node.watch_state();
        assert_eq!(node.writer_names(ids).unwrap(), [Pending, Pending, Pending]);
        changed.changed().await.unwrap();
        let expected = |name: &str| [Named(name.into()), Absent, Named(name.into())];
        assert_eq!(node.writer_names(ids).unwrap(), expected("two"));
        assert!(!state.has_changed().unwrap());
        let posts = vec![page(3, "three"), page(4, "four")];
        assert_eq!(
            node.import::<ChatFeature>(chat, posts)
                .await
                .unwrap()
                .unwrap(),
            2
        );
        assert!(changed.has_changed().unwrap());
        assert_eq!(node.writer_names(ids).unwrap(), expected("four"));
        node.shutdown().await.unwrap();
    });
}

fn store(core: &CoreConfig) -> CoreStore {
    CoreStore::open(
        core.clone(),
        Config {
            local: seed_dev(1),
            service: seed_dev(250),
            network: network(),
            limits: Default::default(),
        },
    )
    .unwrap()
}

fn authority(db: &mut CoreStore, event: Event, chats: &[AudienceId]) {
    let staged = db.sync().unwrap().stage(event).unwrap();
    let result = db
        .commit_tx_plan(&TxPlan {
            listed: Some(chats.to_vec()),
            sync: Some(Action::Trust {
                staged,
                origin: None,
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(result.sync.authority.is_some());
}

fn save(db: &mut CoreStore, audience: AudienceId, records: Vec<Incoming>) {
    let count = records.len();
    let result = db
        .commit_tx_plan(&TxPlan {
            sync: Some(Action::Record {
                audience,
                records,
                origin: None,
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(result.sync.outcomes, vec![Outcome::Stored; count]);
    assert!(result.assigned_nrs.is_empty());
}

fn home(member: u8) -> AudienceId {
    derive_personal_replica_id(network(), seed_member(member))
}

fn shares(jobs: &[Job]) -> BTreeSet<AudienceId> {
    jobs.iter()
        .filter(|j| j.position.kind == JobKind::Share)
        .map(|j| j.position.audience.unwrap())
        .collect()
}

// Complete setup-only jobs by key, leaving the selected generations
// untouched. Each of these tiny audiences fits in a single Share page.
fn finish_setup(db: &mut CoreStore, keep: Option<AudienceId>) {
    let mut keys = SenderKeyState::new_device(seed_sk(1), seed_enc(1));
    keys.restore_persisted_key_book(db.load_key_book().unwrap());
    for kind in [JobKind::Share, JobKind::Wraps] {
        for job in db.sync().unwrap().jobs(0).unwrap() {
            let p = job.position;
            if p.kind != kind || p.audience == keep {
                continue;
            }
            let read = db.sync().unwrap();
            let action = if kind == JobKind::Share {
                let page = read.share(&p).unwrap();
                assert!(!p.audience.unwrap().is_personal_id() || page.missing.is_empty());
                let wraps = page
                    .missing
                    .iter()
                    .map(|&need| {
                        let entropy = *blake3::hash(&encode(&(p.audience.unwrap(), need)).unwrap())
                            .as_bytes();
                        keys.share_wrap(read.trust(), p.audience.unwrap(), need, entropy)
                            .unwrap()
                    })
                    .collect();
                Action::Share { page, wraps }
            } else {
                assert!(read.work(&p).unwrap().wraps.is_empty());
                Action::Page {
                    position: p,
                    opened: vec![],
                    seal: None,
                }
            };
            db.commit_tx_plan(&TxPlan {
                sync: Some(action),
                ..Default::default()
            })
            .unwrap();
        }
    }
}

fn snapshot(node: &Node) -> CoreSnapshot {
    let mut pages = node.observe_snapshot().unwrap();
    let saved = pages.next_page(K).unwrap().unwrap();
    assert!(pages.next_page(K).unwrap().is_none());
    saved
}

/// What the chat offers its peers, and whether a session of it may open now.
fn included(node: &Node, a: AudienceId, ready: bool) -> (i64, Vec<Inclusion>) {
    let (cut, now, rows) = node.inclusion_page(a, 0, K).unwrap();
    assert_eq!(now, ready, "is {a:?} open for sessions?");
    assert!(rows.len() < K);
    (cut, rows)
}

#[derive(Debug, PartialEq, Eq)]
struct Queues {
    jobs: Vec<Job>,
    stalled: BTreeMap<WorkItem, String>,
    attest: BTreeSet<AudienceId>,
}

fn queues(node: &Node) -> Queues {
    let jobs = node.jobs(0).unwrap();
    assert!(jobs.len() < K);
    // These histories have no agreed Link, even in the contact case.
    assert!(node.live_streams().is_empty());
    let trust = node.trust().unwrap();
    let attest = trust
        .dm_ids()
        .filter(|&a| trust.needs_attestation(a))
        .collect();
    Queues {
        jobs,
        stalled: node.stalled_work(),
        attest,
    }
}

type Inclusions = BTreeMap<AudienceId, (i64, Vec<Inclusion>)>;

fn saved(node: &Node) -> (Trust, CoreSnapshot, Inclusions) {
    saved_while(node, None)
}

/// `lost` has lost a wrap that is not signed again yet.
fn saved_while(node: &Node, lost: Option<AudienceId>) -> (Trust, CoreSnapshot, Inclusions) {
    let trust = node.trust().unwrap();
    let all = trust
        .roster()
        .audience_ids()
        .into_iter()
        .chain(trust.dm_ids())
        .map(|a| (a, included(node, a, lost != Some(a))))
        .collect();
    (trust, snapshot(node), all)
}

fn item(job: &Job) -> WorkItem {
    WorkItem::Job(job.position.generation)
}

async fn fail(node: &Node, target: WorkItem, trace: &mut Trace) {
    let mut expected = queues(node);
    let class = match target {
        WorkItem::Job(_) => {
            assert!(expected.jobs.iter().any(|j| item(j) == target));
            Class::Job
        }
        WorkItem::Attest(a) => {
            assert!(expected.attest.contains(&a));
            Class::Attest
        }
        WorkItem::SeekAfter(_)
        | WorkItem::Access(_)
        | WorkItem::Rebuild(_)
        | WorkItem::Files
        | WorkItem::Unreadable(_) => unreachable!(),
    };
    assert!(!expected.stalled.contains_key(&target));
    let before = saved(node);
    let why = format!("failed commit for {target:?}");
    node.set_store_fault(StoreFault::FailNextCommit(why.clone()));
    let error = node.step_due(Some(class)).await.unwrap_err();
    let reason = format!("{error:#}");
    assert!(reason.contains(&why), "{reason}");
    expected.stalled.insert(target, reason);
    assert_eq!(queues(node), expected);
    assert_eq!(saved(node), before);
    trace.observed("N", "dispatch", "due", "localFailure", "aside");
}

async fn quiet(node: &Node, a: AudienceId, trace: &mut Trace) {
    let before = queues(node);
    assert!(!before.stalled.is_empty());
    let state = saved(node);
    let count = commits(node, None);
    assert!(!node.step_due(None).await.unwrap());
    assert_eq!(queues(node), before);
    node.barrier().await.unwrap();
    node.chat_state(a).unwrap();
    assert_eq!(queues(node), before);
    assert!(!node.step_due(None).await.unwrap());
    assert_eq!(queues(node), before);
    assert_eq!(saved(node), state);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    trace.observed("N", "dispatch", "aside", "noCause", "aside");
}

struct Post {
    input: AcceptedInput,
    id: EntryHash,
    seq: u64,
}

// Queue actual Key -> Admitted transitions. The signer order in a batch
// need not match generation order, or the id order used by the page.
fn rechecks(core: &CoreConfig, keys: &[(AudienceId, DeviceId)], size: u64) -> Vec<Post> {
    let chats: Vec<_> = keys
        .iter()
        .map(|k| k.0)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let (writers, _, plan) = bulk::prepare(&chats, 2);
    let mut db = store(core);
    authority(
        &mut db,
        Event::Roster(profile::roster(&chats, 1, |_| false)),
        &chats,
    );
    let mut posts = Vec::new();
    for &(chat, device) in keys {
        let writer = &writers[&device];
        let mut records = Vec::new();
        for seq in 1..=size {
            let stamp = i64::try_from(posts.len()).unwrap() + 1;
            let input = AcceptedInput {
                chat,
                device,
                event_id: seed_event(seq),
                author: profile::fixture_author(device),
                signed_time_ms: Some(stamp),
                payload: encode(&ChatPayload::Post {
                    label: Default::default(),
                    posted_time_ms: stamp,
                    text: format!("queued {stamp}"),
                    reply_to: None,
                    attachments: None,
                    link_preview: None,
                    mentioned_member_ids: None,
                    origin: None,
                    sent_ms: None,
                    count: None,
                    poll: None,
                })
                .unwrap(),
            };
            let legacy = writer.entry(FeatureLabel::Chat, &input, seq);
            let mut body: EncryptedEntryBody = decode(&legacy.envelope.payload).unwrap();
            body.hour = Some(0);
            let envelope = sign_encrypted_entry(&writer.signer, &body).unwrap();
            posts.push(Post {
                input,
                seq,
                id: entry_envelope_hash(&envelope),
            });
            records.push(Incoming {
                envelope,
                plaintext: Some(Plaintext::KeyMissing),
            });
        }
        save(&mut db, chat, records);
    }
    let mut book = plan.key_book.unwrap();
    book.keys
        .retain(|k| keys.contains(&(k.audience_id, k.sender_device)));
    db.commit_tx_plan(&TxPlan {
        key_base: Some(db.sync().unwrap().key_base()),
        key_book: Some(book),
        ..Default::default()
    })
    .unwrap();
    finish_setup(&mut db, None);
    let jobs = db.sync().unwrap().jobs(0).unwrap();
    assert_eq!(jobs.len(), keys.len());
    for job in jobs {
        assert_eq!(job.position.kind, JobKind::Recheck);
        assert!(keys.contains(&job_key(&job)));
        assert!(job.position.cursor.is_empty());
    }
    posts.sort_by_key(|p| p.id);
    posts
}

fn job_key(j: &Job) -> (AudienceId, DeviceId) {
    (j.position.audience.unwrap(), j.position.signer.unwrap())
}

fn projections(node: &Node, posts: &[Post], admitted: &BTreeSet<EntryHash>) {
    let snap = snapshot(node);
    assert_eq!(snap.entry_count, admitted.len());
    assert_eq!(snap.item_count, admitted.len());
    for post in posts {
        let p = &post.input;
        let r = node.record(p.chat, post.id).unwrap().unwrap();
        assert_eq!(
            (r.signer, r.event, r.author_seq),
            (p.device, Some(p.event_id), Some(post.seq))
        );
        let version = SnapshotVersion::Entry {
            author_seq: Some(post.seq),
            entry_hash: post.id,
        };
        let visible = snap.entries.iter().find(|e| e.version == version);
        if admitted.contains(&post.id) {
            assert_eq!(r.status, Status::Admitted);
            assert!(!r.unavailable && r.damage.is_none());
            let e = visible.unwrap();
            assert_eq!(e.payload, p.payload);
            assert_eq!(e.chat, p.chat.as_bytes());
            assert_eq!(e.device, p.device.as_bytes());
            assert_eq!(e.event, p.event_id.as_bytes());
            let text = format!("queued {}", p.signed_time_ms.unwrap());
            assert!(snap.items.iter().any(|i| i.chat == e.chat
                && i.item == e.item
                && !i.is_damage
                && i.text.as_ref() == Some(&text)));
        } else {
            assert_eq!(r.status, Status::Key);
            assert!(visible.is_none());
        }
    }
}

#[test]
fn another_key_finishes_while_the_original_cursor_survives() {
    evidence::histories("dispatch-isolation", 4, |tc, trace| {
        let a = seed_aud(tc.draw(gs::integers::<u8>().max_value(99)));
        let b = seed_aud(tc.draw(gs::integers::<u8>().min_value(100)));
        let [x, y] = if tc.draw(gs::booleans()) {
            [2, 3]
        } else {
            [3, 2]
        }
        .map(seed_dev);
        for other in [(b, x), (a, y), (b, y)] {
            let mut keys = [(a, x), other];
            if tc.draw(gs::booleans()) {
                keys.reverse();
            }
            let size = tc.draw(gs::integers::<u64>().min_value(17).max_value(23));
            let dir = tempfile::tempdir().unwrap();
            let core =
                CoreConfig::persistent(dir.path().join("isolation.sqlite"), builtin_features());
            let posts = rechecks(&core, &keys, size);
            worker::run(async {
                let node = launch(&core).await;
                let mut q = queues(&node);
                assert!(q.attest.is_empty() && q.stalled.is_empty());
                let initial = saved(&node).2;
                let mut admitted = BTreeSet::new();
                projections(&node, &posts, &admitted);
                let ids = |job: &Job| {
                    posts
                        .iter()
                        .filter(|p| (p.input.chat, p.input.device) == job_key(job))
                        .map(|p| p.id)
                        .collect::<Vec<_>>()
                };
                // Cross a real page boundary on both keys before failing one.
                for index in 0..2 {
                    assert_eq!(queues(&node), q);
                    let page = ids(&q.jobs[index]);
                    assert!(node.step_due(None).await.unwrap());
                    q.jobs[index].position.cursor = page[15].as_bytes().to_vec();
                    admitted.extend(&page[..16]);
                    assert_eq!(queues(&node), q);
                    projections(&node, &posts, &admitted);
                }
                let blocked = item(&q.jobs[0]);
                fail(&node, blocked, trace).await;
                projections(&node, &posts, &admitted);
                let before = queues(&node);
                assert_eq!(before.jobs, q.jobs);
                assert_eq!(
                    before.stalled.keys().copied().collect::<Vec<_>>(),
                    [blocked]
                );
                let peer = q.jobs.remove(1);
                let (a0, s0) = job_key(&q.jobs[0]);
                let (a1, s1) = job_key(&peer);
                assert_eq!(peer.position.kind, q.jobs[0].position.kind);
                assert!(!before.stalled.contains_key(&item(&peer)));
                assert!(node.step_due(None).await.unwrap());
                assert_eq!(queues(&node), q);
                admitted.extend(ids(&peer));
                projections(&node, &posts, &admitted);
                assert_eq!(saved(&node).2, initial);
                // The successful commit re-enables the first page. Keep the
                // disk fault on that key for its new turn as well.
                fail(&node, blocked, trace).await;
                quiet(&node, a0, trace).await;
                projections(&node, &posts, &admitted);
                let event = match (a0 == a1, s0 == s1) {
                    (false, true) => "otherChat",
                    (true, false) => "otherSigner",
                    (false, false) => "sameKind",
                    (true, true) => unreachable!(),
                };
                trace.observed("N", "dispatch", "due", event, "finished");
                node.shutdown().await.unwrap();
                drop(node);
                // Only the failed key remains. Reopening must preserve
                // even a nonempty cursor and clear its process-local reason.
                let node = launch(&core).await;
                assert_eq!(queues(&node), q);
                projections(&node, &posts, &admitted);
                let count = commits(&node, None);
                assert!(node.step_due(None).await.unwrap());
                assert_eq!(count.load(Ordering::SeqCst), 1);
                admitted.extend(ids(&q.jobs.remove(0)));
                assert_eq!(queues(&node), q);
                assert_eq!(saved(&node).2, initial);
                projections(&node, &posts, &admitted);
                node.shutdown().await.unwrap();
                trace.observed("N", "dispatch", "aside", "restart", "finished");
            });
        }
    });
}

#[test]
fn a_second_failed_commit_cannot_resume_the_first_item() {
    let mut trace = Trace::default();
    for clean_first in [true, false] {
        cleanup_and_repair(clean_first, &mut trace);
    }
    trace.emit("dispatch-failed-attempts");
}

fn cleanup_and_repair(clean_first: bool, trace: &mut Trace) {
    eprintln!("clean-up before disk repair: {clean_first}");
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("failures.sqlite"), builtin_features());
    let a = group().id();
    let mut db = store(&core);
    authority(&mut db, Event::Roster(roster(&[], 1)), &[]);
    authority(&mut db, introduce(group(), 2), &[a]);
    let jobs = db.sync().unwrap().jobs(0).unwrap();
    assert_eq!(shares(&jobs), BTreeSet::from([home(1), home(2), a]));
    finish_setup(&mut db, Some(a));
    drop(db);
    worker::run(async {
        let node = launch(&core).await;
        // An unused path for the collector to forget. Leave it in place
        // so the blob store stays closed and no timed collection races us.
        node.set_files_stay(true);
        let path = dir.path().join("one.txt");
        std::fs::write(&path, b"one").unwrap();
        let left = node.leave_files(vec![path]).await.unwrap();
        assert!(left.files[0].is_some());
        drop(left);
        let due = queues(&node);
        assert_eq!(due.attest, BTreeSet::from([a]));
        assert_eq!(due.jobs.len(), 1);
        let p = &due.jobs[0].position;
        assert_eq!(
            (p.kind, p.audience, p.signer),
            (JobKind::Share, Some(a), None)
        );
        fail(&node, WorkItem::Attest(a), trace).await;
        fail(&node, item(&due.jobs[0]), trace).await;
        let mut stopped = queues(&node);
        assert_eq!(stopped.stalled.len(), 2);
        quiet(&node, a, trace).await;

        let deadline = node.store_due().expect("a retry for the failed commits");
        let broken = commits(&node, Some(0));
        if clean_first {
            let error = node.clear_check_values().await.unwrap_err();
            assert_eq!(broken.load(Ordering::SeqCst), 1);
            stopped
                .stalled
                .insert(WorkItem::Files, format!("{error:#}"));
            assert_eq!(queues(&node), stopped, "a refused clean-up resumed work");
        }
        // Repair alone tells the node nothing. Its clock is frozen.
        let repaired = commits(&node, None);
        assert_eq!(queues(&node), stopped, "repair alone resumed work");
        assert_eq!(node.store_due(), Some(deadline));
        assert!(!node.step_due(Some(Class::Job)).await.unwrap());
        assert_eq!(repaired.load(Ordering::SeqCst), 0);
        if !clean_first {
            node.clear_check_values().await.unwrap();
            assert_eq!(repaired.load(Ordering::SeqCst), 1);
            assert_eq!(queues(&node), due, "a saved clean-up left work stopped");
            assert_eq!(node.store_due(), None);
            assert!(node.step_due(Some(Class::Job)).await.unwrap());
        }
        node.shutdown().await.unwrap();
    });
}

fn request(chat: AudienceId) -> CommandRequest<ChatCommand> {
    CommandRequest {
        chat,
        action_id: "one-send".into(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: chat_command::native("one post".into(), None),
    }
}

fn roster(chats: &[AudienceId], version: u64) -> SignedEnvelope {
    let mut head = TestRosterBuilder::new(network(), 250)
        .version(version)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, 2, true);
    if version == 2 {
        head = head.member(4, Role::Member, true).device(4, 4, true);
    }
    for &a in chats {
        head = head.audience(a, AudienceKind::Channel, &[1, 2]);
    }
    head.sign()
}

fn group() -> DmBody {
    DmBody::group(network(), vec![seed_member(1), seed_member(2)], [41; 32]).unwrap()
}

fn introduce(body: DmBody, signer: u8) -> Event {
    let audience = body.id();
    Event::Introduce {
        audience,
        body,
        attestation: sign_attestation(&seed_sk(signer), audience).unwrap(),
        source: if signer == 1 {
            Source::Local
        } else {
            Source::Peer(seed_dev(signer))
        },
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Cause {
    Elsewhere,
    Contact,
    Authority,
    Restart,
}

async fn resume(cause: Cause, attest: bool, trace: &mut Trace) {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("resume.sqlite"), builtin_features());
    let b = seed_aud(20);
    let a = if attest { group().id() } else { seed_aud(10) };
    let mut channels = vec![];
    if !attest {
        channels.push(a);
    }
    if cause == Cause::Elsewhere {
        channels.push(b);
    }
    let mut db = store(&core);
    authority(&mut db, Event::Roster(roster(&channels, 1)), &channels);
    if attest {
        let mut listed = channels.clone();
        listed.push(a);
        authority(&mut db, introduce(group(), 2), &listed);
    }
    // Give B an existing outbound key so its command creates no job
    // ahead of the stalled generation in the scheduler's rotation.
    let mut key_id = None;
    if !channels.is_empty() {
        let mut book = bulk::prepare(&channels, 1).2.key_book.unwrap();
        book.keys.retain(|k| k.sender_device == seed_dev(1));
        key_id = book
            .keys
            .iter()
            .find(|k| k.audience_id == a)
            .map(|k| k.key_id);
        db.commit_tx_plan(&TxPlan {
            key_base: Some(db.sync().unwrap().key_base()),
            key_book: Some(book),
            ..Default::default()
        })
        .unwrap();
    }
    finish_setup(&mut db, (!attest).then_some(a));
    drop(db);
    let mut node = launch(&core).await;
    let mut due = queues(&node);
    assert!(due.stalled.is_empty());
    let target = if attest {
        assert!(due.jobs.is_empty());
        assert_eq!(due.attest, BTreeSet::from([a]));
        WorkItem::Attest(a)
    } else {
        assert!(due.attest.is_empty());
        assert_eq!(due.jobs.len(), 1);
        let p = &due.jobs[0].position;
        assert_eq!(
            (p.kind, p.audience, p.signer),
            (JobKind::Share, Some(a), None)
        );
        assert!(p.cursor.is_empty());
        item(&due.jobs[0])
    };
    let original = included(&node, a, true);
    assert_eq!(original.1.len(), usize::from(attest));
    let own = attest.then(|| sign_attestation(&seed_sk(1), a).unwrap());
    if let Some(env) = &own {
        assert!(node.record(a, entry_envelope_hash(env)).unwrap().is_none());
    }
    fail(&node, target, trace).await;
    quiet(&node, a, trace).await;
    let before = node.trust().unwrap();
    let counter = commits(&node, None);
    let mut peer = None;
    let event = match cause {
        Cause::Elsewhere => {
            let r = request(b);
            let outcome = node.command::<ChatFeature>(r.clone()).await.unwrap();
            assert_eq!(
                outcome,
                CommandOutcome::Done {
                    device: seed_dev(1),
                    event_id: lalia_node::command_identity::<ChatFeature>(
                        &lalia_node::EventKey::of(seed_sk(1).as_bytes()),
                        &r
                    )
                    .unwrap()
                    .0,
                    nr: 1,
                    replayed: false
                }
            );
            assert_eq!(node.trust().unwrap(), before);
            assert_eq!(node.unconfirmed(b).unwrap(), 1);
            "commitElsewhere"
        }
        Cause::Authority => {
            assert!(!before.roster().is_known_device(seed_dev(4)));
            node.apply_roster(roster(&channels, 2)).await.unwrap();
            let now = node.trust().unwrap();
            assert_eq!(now.roster().version(), 2);
            assert!(now.roster().is_device_active(seed_dev(4)));
            assert_eq!(before.rights(seed_dev(1), a), now.rights(seed_dev(1), a));
            "authority"
        }
        Cause::Contact => {
            peer = Some(contact(&node).await);
            assert_eq!(node.trust().unwrap(), before);
            "contact"
        }
        Cause::Restart => {
            node.shutdown().await.unwrap();
            drop(node);
            node = launch(&core).await;
            "restart"
        }
    };
    node.barrier().await.unwrap();
    // Contact saves the first accepted Hello from this peer.
    assert_eq!(
        counter.load(Ordering::SeqCst),
        match cause {
            Cause::Elsewhere | Cause::Authority | Cause::Contact => 1,
            Cause::Restart => 0,
        }
    );
    if cause == Cause::Authority {
        // The new member's Personal chat has a job, and it owes nothing.
        let jobs = node.jobs(0).unwrap();
        let (new, old) = jobs.split_last().unwrap();
        assert_eq!(old, due.jobs);
        assert_eq!(shares(std::slice::from_ref(new)), BTreeSet::from([home(4)]));
        assert!(new.position.signer.is_none() && new.position.cursor.is_empty());
        assert!(node.step_due(Some(Class::Job)).await.unwrap());
        assert_eq!(counter.load(Ordering::SeqCst), 2);
        assert_eq!(included(&node, home(4), true), (0, vec![]));
    }
    assert_eq!(queues(&node), due);
    assert_eq!(included(&node, a, true), original);
    let counter = commits(&node, None);
    let class = if attest { Class::Attest } else { Class::Job };
    assert!(node.step_due(Some(class)).await.unwrap());
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    let (cut, rows) = included(&node, a, true);
    assert_eq!(&rows[..original.1.len()], original.1);
    let new = &rows[original.1.len()..];
    assert_eq!(cut, original.0 + i64::try_from(new.len()).unwrap());
    if let Some(own) = own {
        let own_id = entry_envelope_hash(&own);
        assert!(due.attest.remove(&a));
        assert_eq!(new.len(), 1);
        assert_eq!(
            (new[0].key.id(), new[0].signer, new[0].set),
            (own_id, seed_dev(1), Set::Membership)
        );
        assert_eq!(node.record(a, own_id).unwrap().unwrap().raw, own.as_bytes());
    } else {
        assert_eq!(new.len(), 2);
        let recipients: BTreeSet<_> = new
            .iter()
            .map(|i| {
                let r = node.record(a, i.key.id()).unwrap().unwrap();
                assert_eq!(r.kind, Kind::Wrap);
                assert_eq!(
                    (r.signer, r.sender, r.key_id),
                    (seed_dev(1), Some(seed_dev(1)), key_id)
                );
                assert_eq!(r.damage, None);
                r.recipient.unwrap()
            })
            .collect();
        assert_eq!(recipients, BTreeSet::from([seed_dev(1), seed_dev(2)]));
        let jobs = node.jobs(0).unwrap();
        assert_eq!(jobs.len(), 1);
        let p = &jobs[0].position;
        assert_eq!(
            (p.kind, p.audience, p.signer),
            (JobKind::Wraps, Some(a), Some(seed_dev(1)))
        );
        assert!(p.generation > due.jobs[0].position.generation && p.cursor.is_empty());
        due.jobs = jobs;
    }
    assert_eq!(queues(&node), due);
    trace.observed("N", "dispatch", "aside", event, "finished");
    // When Share queued a Wraps page, fail that commit. With no live
    // stream there must be no delivery work that could resume it.
    if let [job] = due.jobs.as_slice() {
        fail(&node, item(job), trace).await;
        due.stalled = node.stalled_work();
    }
    assert_eq!(queues(&node), due);
    assert!(!node.step_due(None).await.unwrap());
    assert_eq!(queues(&node), due);
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    if !attest {
        quiet(&node, a, trace).await;
    }
    node.shutdown().await.unwrap();
    drop(peer);
}

#[test]
fn each_cause_alone_resumes_share_and_own_attestation() {
    let mut trace = Trace::default();
    worker::run(async {
        for cause in [
            Cause::Elsewhere,
            Cause::Contact,
            Cause::Authority,
            Cause::Restart,
        ] {
            for attest in [false, true] {
                resume(cause, attest, &mut trace).await;
            }
        }
    });
    trace.emit("dispatch-resume");
}
