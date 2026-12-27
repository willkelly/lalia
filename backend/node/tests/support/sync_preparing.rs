//! Changes to the newest page before the walk earns any progress (T1b).
use super::*;
use lalia_contract::ChatStatus;
use lalia_proto::chat::{MessageRef, ReactionState};

fn rows(store: &CoreStore, worker: &RebuildWorker, chat: AudienceId) -> Vec<WindowRow> {
    let page = store
        .window_with_worker::<ChatFeature>(
            chat,
            worker,
            None,
            WindowPart::Newest,
            50,
            Some(WindowVerifyCtx {
                network_id: network(),
                show_damaged: false,
            }),
        )
        .unwrap();
    if let ChatStatus::Preparing { done, .. } = page.status {
        assert_eq!(done, 0);
        assert_eq!(page.arrival, 0);
        assert!(page.has_more);
    } else {
        assert!(matches!(page.status, ChatStatus::Ready { .. }));
    }
    page.rows
}

fn revisions(store: &CoreStore, [chat, other]: [AudienceId; 2]) -> [u64; 3] {
    [
        store.chat_token(chat),
        store.chat_token(other),
        store.state_rev(),
    ]
}

#[test]
fn a_repaired_post_opens_the_page_again_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("chat.sqlite"), builtin_features());
    let mut store = open(core.clone());
    let chats = [seed_aud(1), seed_aud(2)];
    let chat = chats[0];
    let (writers, _) = prepare(&mut store, &chats, true);
    let posts = [1_u32, 2, 3].map(|n| {
        Post::new(
            &writers,
            chat,
            u64::from(n),
            u64::from(n),
            time(120 + i64::from(n)),
        )
    });
    for post in &posts {
        store.commit_tx_plan(&post.receive(true)).unwrap();
    }
    let whole = rows(&store, &RebuildWorker::default(), chat);
    assert_eq!(whole.len(), 3);
    drop(store);

    let id = posts[1].id();
    corrupt(
        &core,
        DiskCorruption::CorruptSyncRecord {
            audience_id: chat,
            id,
            bytes: vec![0xff],
        },
    );
    let mut store = open(core.clone());
    let report = store
        .sync()
        .unwrap()
        .verified(chat, id)
        .unwrap_err()
        .downcast::<Damaged>()
        .unwrap();
    store
        .commit_tx_plan(&action(Action::Damage(report)))
        .unwrap();
    store.rebuild_view(chat, store.view_version()).unwrap();
    drop(store);

    // The pending walk survives the restart. The in-memory damage report does not.
    let mut store = open(core);
    let mut worker = RebuildWorker::from_store(&store).unwrap();
    assert_eq!(rows(&store, &worker, chat), whole[2..]);
    let [token, other, global] = revisions(&store, chats);
    let repair = posts[1].receive(true);
    let result = store.commit_tx_plan(&repair).unwrap();
    assert!(result.assigned_nrs.is_empty());
    assert_eq!(rows(&store, &worker, chat), whole);
    assert_eq!(revisions(&store, chats), [token + 1, other, global + 1]);
    store.commit_tx_plan(&repair).unwrap();
    assert_eq!(revisions(&store, chats), [token + 1, other, global + 1]);

    assert!(matches!(
        worker.step_once(&mut store, 0).0,
        StepWorkerOutcome::Finished { chat: a, .. } if a == chat
    ));
    assert_eq!(rows(&store, &worker, chat), whole);
    assert_eq!(revisions(&store, chats), [token + 2, other, global + 2]);
}

#[test]
fn a_shown_page_wakes_when_its_unchanged_item_is_ready() {
    let mut core = CoreConfig::memory(builtin_features());
    core.chunk_size = 1;
    let mut store = open(core);
    let chats = [seed_aud(1), seed_aud(2)];
    let chat = chats[0];
    let (writers, _) = prepare(&mut store, &chats, true);
    let post = Post::new(&writers, chat, 1, 1, time(120));
    store.commit_tx_plan(&post.receive(true)).unwrap();
    // A reaction gives the message a saved row and a history longer than one turn.
    let reaction = ChatPayload::Reaction {
        posted_time_ms: time(121),
        target: MessageRef {
            device: post.input.device,
            event_id: post.input.event_id,
        },
        emoji: "👍".into(),
        desired: ReactionState::Present,
    };
    let input = AcceptedInput {
        event_id: seed_event(2),
        signed_time_ms: Some(time(121)),
        payload: encode(&reaction).unwrap(),
        ..post.input
    };
    let second = Post::signed(&writers, input, 2);
    store.commit_tx_plan(&second.receive(true)).unwrap();
    let whole = rows(&store, &RebuildWorker::default(), chat);
    assert_eq!(whole.len(), 1);
    store.rebuild_view(chat, store.view_version()).unwrap();
    let mut worker = RebuildWorker::from_store(&store).unwrap();
    worker.show(vec![chat]);
    assert!(rows(&store, &worker, chat).is_empty());
    let before @ [token, other, global] = revisions(&store, chats);
    // At most two entries to read and two to drain.
    for turn in 1..=4 {
        assert!(matches!(
            worker.step_once(&mut store, 0).0,
            StepWorkerOutcome::Progressed { chat: a, .. } if a == chat
        ));
        let now = rows(&store, &worker, chat);
        if now.is_empty() {
            assert_eq!(revisions(&store, chats), before);
        } else {
            assert!(turn > 1);
            assert_eq!(now, whole);
            assert_eq!(revisions(&store, chats), [token + 1, other, global + 1]);
            return;
        }
    }
    panic!("the first page never stood");
}
