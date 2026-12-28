//! The registered features and their view versions decide whether saved
//! rows can be kept when a store opens.

#[path = "../../test_common/store.rs"]
mod saved;
#[path = "../../test_common.rs"]
mod test_common;

use std::path::Path;

use lalia_contract::{AcceptedInput, AimOutcome, FeatureOps};
use lalia_core::{
    CURRENT_VIEW_VERSION, CoreConfig, CoreStore, RebuildWorker, StepWorkerOutcome, TxPlan,
};
use lalia_features::{ChatFeature, NotesFeature, PersonalFeature, builtin_features};
use lalia_proto::chat::{AuthorId, ChatPayload, derive_personal_replica_id};
use lalia_proto::ids::{AudienceId, DeviceId, NetworkId};
use lalia_proto::personal::{PersonalPayload, Setting};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};
use rusqlite::{Connection, params};
use test_common::{seed_aud, seed_dev, seed_event, seed_member};

fn open(path: &Path, features: Vec<FeatureOps>) -> CoreStore {
    let device = DeviceId::from_bytes([2; 32]);
    let config = lalia_core::sync::Config {
        network: NetworkId::from_bytes([3; 32]),
        service: device,
        local: device,
        limits: Default::default(),
    };
    let mut core = CoreConfig::persistent(path, features);
    core.chunk_size = 1;
    CoreStore::open(core, config).unwrap()
}

fn pending(path: &Path, features: Vec<FeatureOps>) -> Vec<AudienceId> {
    open(path, features).pending_rebuild_chats().unwrap()
}

/// Whether opening schedules the empty chat for a rebuild.
fn rebuilds(path: &Path, features: Vec<FeatureOps>) -> bool {
    let chat = AudienceId::from_bytes([1; 32]);
    let pending = pending(path, features);
    // Leave a finished chat for the next open.
    Connection::open(path)
        .unwrap()
        .execute(
            "INSERT INTO chats(chat,version) VALUES(?1,?2)
             ON CONFLICT(chat) DO UPDATE SET next=NULL",
            params![chat.as_bytes(), CURRENT_VIEW_VERSION],
        )
        .unwrap();
    pending == [chat]
}

#[test]
fn empty_chats_rebuild_on_change_or_removal_but_not_addition() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lalia.sqlite3");
    let mut changed = builtin_features();
    changed[0].view_version += 1;
    let mut reordered = changed.clone();
    reordered.reverse();

    assert!(!rebuilds(&path, vec![FeatureOps::of::<ChatFeature>()]));
    assert!(!rebuilds(&path, vec![FeatureOps::of::<ChatFeature>()]));
    assert!(!rebuilds(&path, builtin_features()), "added");
    assert!(!rebuilds(&path, builtin_features()));
    assert!(rebuilds(&path, changed), "changed");
    assert!(!rebuilds(&path, reordered), "the order does not matter");
    assert!(rebuilds(&path, builtin_features()), "changed back");
    let mut extension = builtin_features();
    let original = extension[0].view_version;
    extension[0].extends_view = Some(original);
    extension[0].view_version = original.wrapping_add(1);
    assert!(!rebuilds(&path, extension.clone()), "declared");
    let mut skipped = extension;
    skipped[0].view_version = original.wrapping_add(2);
    assert!(rebuilds(&path, skipped), "not the declared digest");
    assert!(rebuilds(&path, vec![]), "removed");

    // With no registered features the saved record contains just the page rules.
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE meta SET v=?1 WHERE k='feature_views'",
            [b"page:0".as_slice()],
        )
        .unwrap();
    assert!(
        rebuilds(&path, builtin_features()),
        "page rules also changed"
    );
}

#[test]
fn missing_or_invalid_feature_views_rebuild_even_empty_chats() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lalia.sqlite3");
    assert!(!rebuilds(&path, builtin_features()));
    for sql in [
        "DELETE FROM meta WHERE k='feature_views'",
        "UPDATE meta SET v=x'ff' WHERE k='feature_views'",
        "UPDATE meta SET v=CAST(v AS TEXT) WHERE k='feature_views'",
    ] {
        Connection::open(&path).unwrap().execute(sql, []).unwrap();
        assert!(rebuilds(&path, builtin_features()), "{sql}");
        assert!(!rebuilds(&path, builtin_features()));
    }
}

#[test]
fn additions_rebuild_only_chats_with_matching_entries_or_other_reasons() {
    for extension in [false, true] {
        check_indexes(extension);
    }
    check_saved_views();
}

fn check_indexes(extension: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lalia.sqlite3");
    let chat = FeatureOps::of::<ChatFeature>();
    let mut notes = FeatureOps::of::<NotesFeature>();
    let personal = FeatureOps::of::<PersonalFeature>();
    let mut before = vec![chat];
    if extension {
        before.push(notes);
        notes.extends_view = Some(notes.view_version);
        notes.view_version = notes.view_version.wrapping_add(1);
    }
    assert!(pending(&path, before.clone()).is_empty());

    let id = |n| AudienceId::from_bytes([n; 32]);
    // Interrupt two walks after the first of two entries under the old registry.
    // Short event ids let the worker save damage notices without signed records.
    let restart = id(10);
    let resume = id(11);
    let db = Connection::open(&path).unwrap();
    for (aud, tag) in [
        (restart, notes.label.to_tag()),
        (resume, chat.label.to_tag()),
    ] {
        db.execute("INSERT INTO names(id) VALUES(?)", [aud.as_bytes()])
            .unwrap();
        db.execute("INSERT INTO chat_access(chat) VALUES(?)", [aud.as_bytes()])
            .unwrap();
        db.execute(
            "INSERT INTO entries(chat,device,event,feature,nr,author)
             SELECT short,0,x'01',?2,1,0 FROM names WHERE id=?1
             UNION ALL SELECT short,0,x'02',?3,2,0 FROM names WHERE id=?1",
            params![aud.as_bytes(), tag, chat.label.to_tag()],
        )
        .unwrap();
    }
    drop(db);
    let advance_both = |store: &mut CoreStore| {
        let mut worker = RebuildWorker::from_store(store).unwrap();
        for _ in 0..2 {
            let step = worker.step_once(store, 0).0;
            assert!(
                matches!(step, StepWorkerOutcome::Progressed { .. }),
                "{step:?}"
            );
        }
    };
    let mut store = open(&path, before);
    advance_both(&mut store);
    let halfway = store.chat_run_state(resume).unwrap().unwrap();
    assert_eq!((halfway.next, halfway.cap), (Some(2), 2));
    assert!(halfway.done_rows > 0);
    assert_eq!(store.chat_run_state(restart).unwrap(), Some(halfway));
    drop(store);

    // Only the entry index keys matter for these chats. No projected items exist.
    let db = Connection::open(&path).unwrap();
    for (n, tag, item, mark, nr) in [
        (1, notes.label.to_tag(), None, 0, 1),
        (2, personal.label.to_tag(), Some(1), 0, 1),
        (3, notes.label.to_tag(), Some(2), 1, 1), // withdrawn
        (4, chat.label.to_tag(), None, 0, 1),
        (5, u32::MAX, Some(3), 0, 1),         // remains unknown
        (6, chat.label.to_tag(), None, 0, 1), // old core version
        (7, chat.label.to_tag(), None, 0, 1), // missing projection
        // Neither index should schedule a chat for an invalid location.
        (8, notes.label.to_tag(), None, 0, 0),
        (9, notes.label.to_tag(), Some(4), 0, 0),
    ] {
        let aud = id(n);
        db.execute("INSERT INTO names(id) VALUES(?)", [aud.as_bytes()])
            .unwrap();
        db.execute(
            "INSERT INTO entries(chat,device,event,feature,item,mark,nr,author)
             VALUES((SELECT short FROM names WHERE id=?1),0,zeroblob(16),?2,?3,?4,?5,0)",
            params![aud.as_bytes(), tag, item, mark, nr],
        )
        .unwrap();
        if n != 7 {
            let version = if n == 6 { 0 } else { CURRENT_VIEW_VERSION };
            db.execute(
                "INSERT INTO chats(chat,version,entry_rows) VALUES(?1,?2,?3>=1)",
                params![aud.as_bytes(), version, nr],
            )
            .unwrap();
        }
    }
    drop(db);
    let features = vec![chat, notes, personal];
    let mut store = open(&path, features.clone());
    assert_eq!(
        store.pending_rebuild_chats().unwrap(),
        [id(1), id(2), id(3), id(6), id(7), restart, resume]
    );
    assert_eq!(store.chat_run_state(resume).unwrap(), Some(halfway));
    let fresh = store.chat_run_state(restart).unwrap().unwrap();
    assert_eq!((fresh.next, fresh.done_rows), (Some(1), 0));
    advance_both(&mut store);
    assert_eq!(store.chat_run_state(restart).unwrap(), Some(halfway));
    let resumed = store.chat_run_state(resume).unwrap().unwrap();
    assert_eq!(resumed.next, Some(3));
    assert!(resumed.done_rows > halfway.done_rows);
    drop(store);
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE chats SET next=NULL", [])
        .unwrap();
    assert!(pending(&path, features).is_empty());
}

/// Compare the same signed history with and without the declaration.
/// The older reader knows read marks and Dim but not the Discord writer.
fn check_saved_views() {
    let dir = tempfile::tempdir().unwrap();
    let paths = ["selective", "full"].map(|name| dir.path().join(name));
    let chat = seed_aud(1);
    let personal = derive_personal_replica_id(saved::config().network, seed_member(1));
    let mut both = [chat, personal];
    both.sort();
    let selective = FeatureOps::of::<PersonalFeature>();
    let mut old = selective;
    old.extends_view = None;
    old.view_version = selective.extends_view.unwrap();
    old.aim = |device, event, bytes| {
        let PersonalPayload { stamp_ms, setting } = decode(bytes).unwrap();
        if matches!(setting, Setting::DiscordMe(_)) {
            let signed_time_ms = Some(stamp_ms);
            (AimOutcome::Newer { signed_time_ms }, stamp_ms, None)
        } else {
            (FeatureOps::of::<PersonalFeature>().aim)(device, event, bytes)
        }
    };
    let open = |path: &Path, reader| {
        let mut config =
            CoreConfig::persistent(path, vec![FeatureOps::of::<ChatFeature>(), reader]);
        config.chunk_size = 1;
        saved::open(config)
    };
    let mut store = open(&paths[0], old);
    saved::grant(&mut store, 1, &both);
    store
        .commit_tx_plan(&TxPlan {
            personal: Some(personal),
            ..Default::default()
        })
        .unwrap();
    let post = ChatPayload::Post {
        posted_time_ms: 1,
        text: "read".into(),
        reply_to: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: None,
        poll: None,
    };
    let setting = |stamp_ms, setting| encode(&PersonalPayload { stamp_ms, setting }).unwrap();
    let dim = setting(3, Setting::Dim(chat, true));
    let writer = setting(4, Setting::DiscordMe(std::num::NonZeroU64::new(u64::MAX)));
    for (n, chat, label, payload) in [
        (1, chat, FeatureLabel::Chat, encode(&post).unwrap()),
        (
            2,
            personal,
            FeatureLabel::Personal,
            setting(2, Setting::Read(chat, seed_dev(2), 1)),
        ),
        (3, personal, FeatureLabel::Personal, dim),
        (4, personal, FeatureLabel::Personal, writer.clone()),
    ] {
        let device = seed_dev(1);
        let event_id = seed_event(n);
        let entry = saved::stage(chat, device, event_id, label, &payload, n).unwrap();
        let author = AuthorId::Member(seed_member(1));
        saved::receive(
            &mut store,
            AcceptedInput {
                chat,
                device,
                event_id,
                author,
                signed_time_ms: None,
                payload,
            },
            entry,
        );
    }
    for aud in both {
        saved::rebuild(&mut store, aud).unwrap();
    }
    let check = |store: &CoreStore, upgrade: bool| {
        let mut cursor = lalia_core::snapshot(store, None).unwrap();
        let page = cursor.next_page(32).unwrap().unwrap();
        assert!(cursor.next_page(32).unwrap().is_none());
        assert_eq!(page.read_marks.get(&(chat, seed_dev(2))), Some(&1));
        assert_eq!(page.dimmed.get(&chat), Some(&true));
        assert_eq!(page.items.iter().any(|item| item.data == writer), upgrade);
        let mut ranks = cursor.next_rank_page(32).unwrap().unwrap();
        assert!(cursor.next_rank_page(32).unwrap().is_none());
        for rank in &mut ranks {
            assert!(rank.current);
            // The untouched chat did not start a new generation.
            rank.generation = 0;
        }
        (page, ranks)
    };
    check(&store, false);
    drop(store);
    std::fs::copy(&paths[0], &paths[1]).unwrap();

    let mut full = selective;
    full.extends_view = None;
    for readers in [[selective, full], [old, old], [selective, full]] {
        let upgrade = readers[0].extends_view.is_some();
        let views = [0, 1].map(|i| {
            let mut store = open(&paths[i], readers[i]);
            let pending = store.pending_rebuild_chats().unwrap();
            if i == 0 && upgrade {
                assert_eq!(pending, [personal]);
                let mut worker = RebuildWorker::from_store(&store).unwrap();
                let step = worker.step_once(&mut store, 0).0;
                assert!(
                    matches!(step, StepWorkerOutcome::Progressed { .. }),
                    "{step:?}"
                );
                let state = store.chat_run_state(personal).unwrap().unwrap();
                assert!(state.done_rows > 0);
                drop(store);
                store = open(&paths[i], readers[i]);
                assert_eq!(store.chat_run_state(personal).unwrap(), Some(state));
            } else {
                assert_eq!(pending, both);
            }
            let mut worker = RebuildWorker::from_store(&store).unwrap();
            loop {
                match worker.step_once(&mut store, 0).0 {
                    StepWorkerOutcome::Idle => break,
                    StepWorkerOutcome::Progressed { .. } | StepWorkerOutcome::Finished { .. } => {}
                    step @ (StepWorkerOutcome::Stalled { .. }
                    | StepWorkerOutcome::AlreadyDone { .. }) => panic!("{step:?}"),
                }
            }
            check(&store, upgrade)
        });
        assert_eq!(views[0], views[1]);
    }
}
