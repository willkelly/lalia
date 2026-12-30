//! Core-layer invariant tests (`lalia-core` + `lalia-contract` + `lalia-features`).
//!
//! Includes:
//! - Migrated pure-`CoreStore` invariant tests (`r1`, `r2`, `r4_*`, `r5`, `v4`, `v5`, `v8`, `v3_r8`,
//!   `part_b_7d`, `part_b_0705` Parts 1–2, `part_b_7f`, SQLite `items.row` trigger stability).
//! - Commit B targeted invariant proofs (`C12` 100k-edit item `< 3×` visit budget, `T2` `sent.nr` +
//!   `base_fingerprint`, `T3` `Some(0)` vs `NULL` signed time & invalid chat widths, `P3` marks in
//!   `reconstruct_item_at_base`, `S4` panicking feature isolation, `S5` priority & round-robin,
//!   `PINNED 16:40` live replacement `done_rows`, `S7` real `T2` & empty-finish `StoreFault`,
//!   and paged `observe::snapshot_paged`).

#[path = "../../test_common/store.rs"]
mod saved;
#[path = "../../test_common.rs"]
mod test_common;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use hegel::generators as gs;
use lalia_contract::{
    AcceptedInput, ChatStatus, CommandActor, CommandOutcome, CommandRefusal, CommandRequest,
    CommandTarget, DecideResult, DraftRecord, EventKey, FeatureDef, FeatureOps, ItemAim, ItemEntry,
    ItemRowView, ItemStatus, NotShown, UnreadCount, WindowCursor, WindowPart, WindowRow, WriteWho,
};
use lalia_core::tx::CommandSource;
use lalia_core::{
    AcceptedEntryWrite, CURRENT_VIEW_VERSION, CommitPlanResult, CoreConfig, CoreStore,
    DEFAULT_SNAPSHOT_ROW_LIMIT, REBUILD_CHUNK_SIZE, RebuildWorker, SentCommandWrite,
    StepWorkerOutcome, StoreFault, TxPlan,
};
use lalia_features::AppFeature;
use lalia_features::app::{AppAction, AppCommand, AppRefuse};
use lalia_features::{ChatCommand, ChatFeature, ChatItemData, builtin_features, chat_item_key};
use lalia_proto::app::{Cause, Root};
use lalia_proto::chat::{AuthorId, ChatPayload, MAX_ORDER_TIMESTAMP_MS, MessageRef};
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};
use tempfile::tempdir;
use test_common::{seed_aud, seed_dev, seed_event, seed_member};

fn open_mem_store() -> CoreStore {
    open_readable(CoreConfig::memory(builtin_features()))
}

fn open_readable(cfg: CoreConfig) -> CoreStore {
    let mut store = saved::open(cfg);
    let chats = [1, 2, 3, 9].map(seed_aud);
    if !chats.iter().all(|&chat| store.is_readable(chat).unwrap()) {
        saved::grant(&mut store, 1, &chats);
    }
    store
}

fn open_disk_store(path: &Path, chunk_size: usize) -> CoreStore {
    let mut cfg = CoreConfig::persistent(path, builtin_features());
    cfg.chunk_size = chunk_size;
    open_readable(cfg)
}

fn wipe_views(store: CoreStore, path: &Path, aud: AudienceId) -> CoreStore {
    let chunk = store.chunk_size();
    drop(store);
    lalia_test_fixtures::apply_disk_corruption(
        path,
        lalia_test_fixtures::DiskCorruption::WipeViews {
            audience_id: Some(aud),
        },
    )
    .unwrap();
    open_disk_store(path, chunk)
}

fn small_snapshot(store: &CoreStore) -> lalia_core::CoreSnapshot {
    let mut cursor = lalia_core::snapshot(store, None).unwrap();
    let page = cursor
        .next_page(DEFAULT_SNAPSHOT_ROW_LIMIT)
        .unwrap()
        .unwrap();
    assert!(
        cursor
            .next_page(DEFAULT_SNAPSHOT_ROW_LIMIT)
            .unwrap()
            .is_none()
    );
    page
}

fn snap_chat_item(
    store: &CoreStore,
    aud: AudienceId,
    msg: MessageRef,
) -> Option<lalia_core::observe::SnapshotItem> {
    let key = chat_item_key(msg);
    let mut cursor = lalia_core::snapshot(store, None).unwrap();
    while let Some(page) = cursor.next_page(DEFAULT_SNAPSHOT_ROW_LIMIT).unwrap() {
        if let Some(item) = page.items.into_iter().find(|i| {
            i.chat.as_slice() == aud.as_bytes()
                && i.feature == i64::from(FeatureLabel::Chat.to_tag())
                && i.item == key
                && !i.is_damage
        }) {
            return Some(item);
        }
        if !page.items_truncated {
            break;
        }
    }
    None
}

fn snap_chat_unread(store: &CoreStore, aud: AudienceId) -> UnreadCount {
    RebuildWorker::from_store(store)
        .unwrap()
        .chat_state(store, aud)
        .unwrap()
        .1
}

fn compute_reply_orders_model(
    items: &BTreeMap<MessageRef, (i64, Option<MessageRef>)>,
) -> BTreeMap<MessageRef, i64> {
    items.iter().map(|(&m, &(posted, _))| (m, posted)).collect()
}

fn r_message(n: u64) -> MessageRef {
    MessageRef {
        device: seed_dev(1),
        event_id: seed_event(n),
    }
}

fn r_post(n: u64, at: i64, parent: Option<u64>) -> AcceptedInput {
    let id = r_message(n);
    let bytes = encode(&ChatPayload::Post {
        label: Default::default(),
        posted_time_ms: at,
        text: format!("post {n}"),
        reply_to: parent.map(r_message),
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: Some(lalia_proto::chat::Count { now: 1, prev: 0 }),
        poll: None,
    })
    .unwrap();
    AcceptedInput {
        chat: seed_aud(1),
        device: id.device,
        event_id: id.event_id,
        author: AuthorId::Member(seed_member(1)),
        signed_time_ms: None,
        payload: bytes,
    }
}

fn r_accept(store: &mut CoreStore, event: AcceptedInput) {
    let seq = u64::try_from(store.max_nr().unwrap()).unwrap() + 1;
    let entry = saved::stage(
        event.chat,
        event.device,
        event.event_id,
        FeatureLabel::Chat,
        &event.payload,
        seq,
    )
    .unwrap();
    saved::receive(store, event, entry);
}

/// The same author, one number higher for every entry; the last result.
fn accept(store: &mut CoreStore, events: Vec<AcceptedInput>) -> CommitPlanResult {
    let results = events.into_iter().map(|input| {
        let entry = staged(&input);
        saved::receive(store, input, entry)
    });
    results.last().unwrap()
}

/// Numbered by the signed time, so that a repeated entry is the same again.
fn staged(input: &AcceptedInput) -> AcceptedEntryWrite {
    let at = match lalia_proto::wire::decode(&input.payload) {
        Ok(ChatPayload::Post { posted_time_ms, .. } | ChatPayload::Edit { posted_time_ms, .. }) => {
            posted_time_ms
        }
        _ => 1,
    };
    saved::stage(
        input.chat,
        input.device,
        input.event_id,
        FeatureLabel::Chat,
        &input.payload,
        u64::try_from(at).unwrap(),
    )
    .unwrap()
}

fn command(
    store: &mut CoreStore,
    req: &CommandRequest<ChatCommand>,
    actor: &CommandActor,
    now: i64,
) -> CommandOutcome<lalia_features::ChatRefuse> {
    store
        .execute_command_tx::<ChatFeature, ()>(
            req,
            CommandSource::Ordinary,
            &[],
            actor,
            now,
            |event, bytes, seq, erase| {
                assert!(!erase.present());
                Ok(lalia_core::StagedEnvelopeWrite {
                    key_book: None,
                    wraps: vec![],
                    extra: (),
                    entry: saved::stage(
                        req.chat,
                        actor.device,
                        event,
                        FeatureLabel::Chat,
                        bytes,
                        seq,
                    )?,
                })
            },
        )
        .0
}

fn app_request(id: &str, action: AppAction) -> CommandRequest<AppCommand> {
    CommandRequest {
        chat: seed_aud(1),
        action_id: id.into(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: AppCommand {
            package: [[7; 32].as_slice(), b"board"].concat(),
            format: 1,
            cause: Cause::Click,
            action,
        },
    }
}

fn app_actor(req: &CommandRequest<AppCommand>) -> CommandActor {
    CommandActor {
        author: AuthorId::Member(seed_member(1)),
        device: seed_dev(1),
        event_key: EventKey::of(&[1; 32]),
        action_id: req.action_id.clone(),
    }
}

fn click(
    store: &mut CoreStore,
    req: &CommandRequest<AppCommand>,
    sign: bool,
) -> CommandOutcome<AppRefuse> {
    let actor = app_actor(req);
    let source = CommandSource::Granted;
    store
        .execute_command_tx::<AppFeature, ()>(
            req,
            source,
            &[],
            &actor,
            1000,
            |event, bytes, seq, erase| {
                assert!(!erase.present());
                assert!(sign, "signed a refused click");
                Ok(lalia_core::StagedEnvelopeWrite {
                    key_book: None,
                    wraps: vec![],
                    extra: (),
                    entry: saved::stage(
                        req.chat,
                        actor.device,
                        event,
                        FeatureLabel::App,
                        bytes,
                        seq,
                    )?,
                })
            },
        )
        .0
}

fn write_app(store: &mut CoreStore, req: &CommandRequest<AppCommand>) -> Root {
    let outcome = click(store, req, true);
    let CommandOutcome::Done {
        device,
        event_id: event,
        replayed: false,
        ..
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    Root {
        audience: req.chat,
        device,
        event,
        hash: store
            .sync()
            .unwrap()
            .winner(req.chat, device, event)
            .unwrap()
            .unwrap(),
    }
}

fn original(id: &str) -> CommandRequest<AppCommand> {
    app_request(
        id,
        AppAction::Record {
            root: None,
            kind: 1,
            data: vec![],
            links: vec![],
        },
    )
}

fn change(id: &str, root: Root, links: Vec<Root>) -> CommandRequest<AppCommand> {
    app_request(
        id,
        AppAction::Record {
            root: Some(root),
            kind: 2,
            data: vec![42],
            links,
        },
    )
}

#[test]
fn app_receipt_precedes_authority_and_even_an_original_needs_ready() {
    let mut store = open_mem_store();
    let req = original("start");
    let ordinary = |store: &mut CoreStore, r: &CommandRequest<AppCommand>| {
        store
            .execute_command_tx::<AppFeature, ()>(
                r,
                CommandSource::Ordinary,
                &[1],
                &app_actor(r),
                1000,
                |_, _, _, _| panic!("ordinary App write"),
            )
            .0
    };
    let denied = CommandOutcome::Refused(CommandRefusal::NoAccess);
    assert_eq!(ordinary(&mut store, &req), denied);
    assert_eq!(
        store.imported::<AppFeature>(&app_actor(&req), seed_event(10), 1000, &req.command),
        Err(CommandRefusal::NoAccess)
    );
    let mut bad = req.clone();
    bad.explicit_event_id = Some(seed_event(7));
    assert_eq!(click(&mut store, &bad, false), denied);
    bad = req.clone();
    bad.base_nr = Some(1);
    assert_eq!(click(&mut store, &bad, false), denied);
    // A matching draft is a sentinel: the pane never puts text here.
    let draft = DraftRecord {
        feature: FeatureLabel::App,
        chat: req.chat,
        item: vec![],
        action_id: req.action_id.clone(),
        text: "unrelated".into(),
        base_nr: 0,
        base_fp: vec![],
    };
    store
        .save_drafts::<AppFeature>(req.chat, &[(draft, req.clone())])
        .unwrap();
    store.set_fault(StoreFault::FailNextCommit("rollback".into()));
    assert!(matches!(
        click(&mut store, &req, true),
        CommandOutcome::Refused(CommandRefusal::StoreError(_))
    ));
    assert!(small_snapshot(&store).sent.is_empty());
    let first = write_app(&mut store, &req);
    assert_eq!(store.load_drafts(FeatureLabel::App).unwrap().len(), 1);
    let replay = CommandOutcome::Done {
        device: first.device,
        event_id: first.event,
        nr: 1,
        replayed: true,
    };
    assert_eq!(ordinary(&mut store, &req), replay);
    bad = req.clone();
    bad.command.cause = Cause::Trigger;
    assert!(matches!(
        ordinary(&mut store, &bad),
        CommandOutcome::Refused(CommandRefusal::Conflict(_))
    ));
    store
        .start_chat_rebuild_version(req.chat, CURRENT_VIEW_VERSION)
        .unwrap();
    let fresh = original("another");
    assert!(matches!(
        click(&mut store, &fresh, false),
        CommandOutcome::Refused(CommandRefusal::NotOpenYet { .. })
    ));
    saved::grant(&mut store, 2, &[seed_aud(2)]);
    assert_eq!(click(&mut store, &fresh, false), denied);
    assert_eq!(click(&mut store, &req, false), replay);
}

#[test]
fn app_records_name_the_exact_winning_originals_and_leave_chat_counts_alone() {
    let mut store = open_mem_store();
    let start = original("start");
    let root = write_app(&mut store, &start);
    let mut another = original("other");
    another.command.format = 7;
    let other = write_app(&mut store, &another);
    let child = write_app(&mut store, &change("add", root, vec![]));
    let mut elsewhere = start.clone();
    elsewhere.chat = seed_aud(2);
    let foreign = write_app(&mut store, &elsewhere);
    let mut add = change("add", foreign, vec![]);
    add.chat = elsewhere.chat;
    let foreign_child = write_app(&mut store, &add);
    let stale = Root {
        hash: other.hash,
        ..root
    };
    let stale_link = Root {
        hash: root.hash,
        ..other
    };
    for bad in [
        change("wrong", stale, vec![]),
        change("wrong", stale, vec![other]),
        change("wrong", root, vec![stale_link]),
        change("wrong", root, vec![foreign]),
        change("wrong", root, vec![foreign_child]),
    ] {
        assert_eq!(
            click(&mut store, &bad, false),
            CommandOutcome::Refused(CommandRefusal::NotFound)
        );
    }
    assert!(store.store_damage_rows().unwrap().is_empty());
    for bad in [
        change("wrong", child, vec![]),
        change("wrong", root, vec![child]),
        change("wrong", root, vec![root]),
        change("wrong", other, vec![]),
    ] {
        assert_eq!(
            click(&mut store, &bad, false),
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
        );
    }
    // A different format is allowed for a link, but not for the group.
    write_app(&mut store, &change("link", root, vec![other]));
    let before = small_snapshot(&store);
    assert!(before.last_counts.is_empty());
    assert_eq!(before.sent.len(), 6);
    let mut control = open_mem_store();
    let post = CommandRequest {
        chat: start.chat,
        action_id: "post".into(),
        explicit_event_id: None,
        base_nr: None,
        base_fingerprint: None,
        command: ChatCommand::Post {
            label: Default::default(),
            requested_ms: None,
            text: "Hello".into(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            poll: None,
        },
    };
    let actor = CommandActor {
        action_id: post.action_id.clone(),
        ..app_actor(&start)
    };
    for s in [&mut store, &mut control] {
        assert!(matches!(
            command(s, &post, &actor, 1000),
            CommandOutcome::Done { .. }
        ));
    }
    let after = small_snapshot(&store);
    let plain = small_snapshot(&control);
    assert!(!plain.last_counts.is_empty());
    assert_eq!(after.last_counts, plain.last_counts);
    let chat = after
        .entries
        .iter()
        .find(|e| e.feature == i64::from(FeatureLabel::Chat.to_tag()))
        .unwrap();
    assert_eq!(chat.payload, plain.entries[0].payload);
}

fn r_order(store: &CoreStore, n: u64) -> i64 {
    let key = chat_item_key(r_message(n));
    store
        .load_item_place(seed_aud(1), FeatureLabel::Chat, &key)
        .unwrap()
        .unwrap()
}

// ============================================================================
// Migrated pure-CoreStore invariants
// ============================================================================

/// The number of an id in the large tables.
fn number(db: &rusqlite::Connection, id: &[u8]) -> i64 {
    lalia_test_fixtures::number(db, id).unwrap()
}

fn item_number(db: &rusqlite::Connection, key: &[u8]) -> i64 {
    lalia_test_fixtures::item(db, key).unwrap()
}

/// A record that says this, for an entry that a test writes itself.
fn saying(db: &rusqlite::Connection, chat: &[u8], device: DeviceId, payload: &[u8]) -> i64 {
    let (chat, device) = (number(db, chat), number(db, device.as_bytes()));
    lalia_test_fixtures::saying(db, chat, device, payload).unwrap()
}

#[test]
fn r1_rebuild_scales_linearly_not_quadratically() {
    let dir = tempdir().unwrap();
    let measure = |name: &str, n: u64| -> (usize, usize) {
        let path = dir.path().join(format!("{name}.sqlite3"));
        let mut store = open_disk_store(&path, 50);
        let events: Vec<_> = (1..=n).map(|i| r_post(i, 1_000 + i as i64, None)).collect();
        accept(&mut store, events);
        store = wipe_views(store, &path, seed_aud(1));
        store
            .start_chat_rebuild_version(seed_aud(1), CURRENT_VIEW_VERSION)
            .unwrap();
        let mut chunks = 0usize;
        let mut total = 0usize;
        let mut worker = RebuildWorker::from_store(&store).unwrap();
        loop {
            let (step, _) = worker.step_once(&mut store, 0);
            let processed_entries = worker
                .observation(&store)
                .unwrap()
                .last_chunk_processed_entries;
            assert!(processed_entries <= 50);
            chunks += 1;
            total += processed_entries;
            match step {
                StepWorkerOutcome::Progressed { .. } => {}
                StepWorkerOutcome::Finished { .. } => break,
                other @ (StepWorkerOutcome::Idle
                | StepWorkerOutcome::Stalled { .. }
                | StepWorkerOutcome::AlreadyDone { .. }) => panic!("{other:?}"),
            }
        }
        assert_eq!(total, n as usize);
        (chunks, total)
    };
    let (c200, _) = measure("r1_200", 200);
    let (c400, _) = measure("r1_400", 400);
    assert!(c200 >= 4 && c400 >= 8 && c400 <= c200 * 2 + 1);
}

#[test]
fn r2_upgrade_regroups_a_formerly_opaque_edit_with_its_post() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("r2.sqlite3");
    let aud = seed_aud(1);
    let id = r_message(2);
    let opaque_item_key = chat_item_key(id);
    {
        let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
        r_accept(&mut store, r_post(1, 100, None));
        let bytes = encode(&ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: 200,
            target: r_message(1),
            text: "edited".into(),
            link_preview: None,
            origin: None,
        })
        .unwrap();
        r_accept(
            &mut store,
            AcceptedInput {
                chat: aud,
                device: id.device,
                event_id: id.event_id,
                author: AuthorId::Member(seed_member(1)),
                signed_time_ms: None,
                payload: bytes,
            },
        );
    }
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE entries SET item=?1, stamp = NULL WHERE chat=(SELECT short FROM names WHERE id=?2) AND event = ?3",
            rusqlite::params![
                item_number(&conn, &opaque_item_key),
                aud.as_bytes().as_slice(),
                id.event_id.as_bytes().as_slice(),
            ],
        )
        .unwrap();
        conn.execute(
            "UPDATE chats SET version = 0, next = NULL WHERE chat = ?1",
            [aud.as_bytes().as_slice()],
        )
        .unwrap();
    }
    let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
    for a in store.pending_rebuild_chats().unwrap() {
        saved::rebuild(&mut store, a).unwrap();
    }
    let item1 = snap_chat_item(&store, aud, r_message(1)).unwrap();
    assert_eq!(item1.stamp, 100);
    assert_eq!(item1.text.as_deref(), Some("edited"));
    let data1: ChatItemData = decode(&item1.data).unwrap();
    assert!(data1.edited);
    assert!(snap_chat_item(&store, aud, id).is_none());

    let snap = small_snapshot(&store);
    let moved = snap
        .entries
        .iter()
        .find(|e| {
            e.chat.as_slice() == aud.as_bytes()
                && e.item == chat_item_key(r_message(1))
                && e.event.as_slice() == id.event_id.as_bytes()
                && e.mark == 0
        })
        .unwrap();
    assert_eq!(
        decode::<AuthorId>(&moved.author).unwrap(),
        AuthorId::Member(seed_member(1))
    );
    assert_eq!(moved.stamp, Some(200));
    assert_eq!(moved.nr, 4);
    assert_eq!(moved.first, 4);
    let mark = snap
        .entries
        .iter()
        .find(|e| e.chat.as_slice() == aud.as_bytes() && e.item == opaque_item_key && e.mark == 1)
        .unwrap();
    assert_eq!((mark.nr, mark.first), (3, 2));
}

#[test]
fn r4_late_and_replaced_parents_agree_across_arrival_orders() {
    let max = MAX_ORDER_TIMESTAMP_MS;
    for (original, parent, reply) in [
        (None, 200, 201),
        (None, 200, 50),
        (Some(100), 200, 101),
        (None, max, max),
    ] {
        let mut store = open_mem_store();
        let mut second = open_mem_store();
        if let Some(stamp) = original {
            r_accept(&mut store, r_post(2, stamp, None));
        }
        let child = r_post(1, reply, Some(2));
        let replacement = r_post(2, parent, None);
        r_accept(&mut second, replacement.clone());
        r_accept(&mut second, child.clone());
        r_accept(&mut store, child);
        r_accept(&mut store, replacement);
        let orders = |db: &CoreStore| [r_order(db, 2), r_order(db, 1)];
        let live = orders(&store);
        // The receipts at 210 and 110 do not matter.
        assert_eq!(live, [parent, reply]);
        saved::rebuild(&mut store, seed_aud(1)).unwrap();
        assert_eq!(live, orders(&store));
        assert_eq!(live, orders(&second));
    }
}

#[test]
fn r4_breaking_a_reply_cycle_updates_every_descendant() {
    let mut store = open_mem_store();
    let orders = |store: &CoreStore| [1, 2, 3].map(|n| r_order(store, n));
    r_accept(&mut store, r_post(1, 100, Some(3)));
    r_accept(&mut store, r_post(2, 50, Some(1)));
    r_accept(&mut store, r_post(3, 10, Some(2)));
    let mut second = open_mem_store();
    r_accept(&mut second, r_post(3, 10, Some(2)));
    r_accept(&mut second, r_post(2, 50, Some(1)));
    r_accept(&mut second, r_post(1, 100, Some(3)));
    assert_eq!(orders(&store), orders(&second));

    r_accept(&mut store, r_post(1, 100, None));
    let mut final_only = open_mem_store();
    r_accept(&mut final_only, r_post(3, 10, Some(2)));
    r_accept(&mut final_only, r_post(2, 50, Some(1)));
    r_accept(&mut final_only, r_post(1, 100, None));
    let live = orders(&store);
    saved::rebuild(&mut store, seed_aud(1)).unwrap();
    assert_eq!(orders(&store), orders(&final_only));
    assert_eq!(live, orders(&store));
}

#[test]
fn r4_random_parents_and_cycles_agree_across_orders_and_rebuild() {
    let dir = tempdir().unwrap();
    let mut rng: u64 = 0x5eed_cafe_1234_5678;
    let mut next_u64 = || -> u64 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    for trial in 0..40 {
        let count = 8u64;
        let mut specs = Vec::new();
        for n in 1..=count {
            let posted = match next_u64() % 6 {
                0 => MAX_ORDER_TIMESTAMP_MS,
                1 => MAX_ORDER_TIMESTAMP_MS - 1,
                _ => 100 + (next_u64() % 5) as i64 * 10,
            };
            let parent = match next_u64() % 10 {
                0 => None,
                9 => Some(99),
                _ => Some(1 + (next_u64() % count)),
            };
            let ev = r_post(n, posted, parent);
            specs.push((n, posted, parent, ev));
        }

        let proto_in: BTreeMap<MessageRef, (i64, Option<MessageRef>)> = specs
            .iter()
            .map(|&(n, p, par, _)| (r_message(n), (p, par.map(r_message))))
            .collect();
        let want = compute_reply_orders_model(&proto_in);

        let p1 = dir.path().join(format!("r4_{trial}.sqlite3"));
        let mut s1 = open_disk_store(&p1, REBUILD_CHUNK_SIZE);
        let mut s2 = open_mem_store();
        for (_, _, _, ev) in &specs {
            r_accept(&mut s1, ev.clone());
        }
        let mut order: Vec<usize> = (0..specs.len()).collect();
        for i in (1..order.len()).rev() {
            let j = (next_u64() as usize) % (i + 1);
            order.swap(i, j);
        }
        for idx in order {
            r_accept(&mut s2, specs[idx].3.clone());
        }
        let read_all = |db: &CoreStore| -> BTreeMap<MessageRef, i64> {
            (1..=count)
                .map(|n| (r_message(n), r_order(db, n)))
                .collect()
        };
        let live1 = read_all(&s1);
        let live2 = read_all(&s2);
        assert_eq!(live1, want);
        assert_eq!(live2, want);
        s1 = wipe_views(s1, &p1, seed_aud(1));
        saved::rebuild(&mut s1, seed_aud(1)).unwrap();
        assert_eq!(read_all(&s1), want);
    }
}

#[test]
fn r4_deep_reply_chain_folds_in_constant_time_per_reply() {
    let mut store = open_mem_store();
    for n in 1..=200u64 {
        let parent = (n > 1).then_some(n - 1);
        r_accept(&mut store, r_post(n, 1_000 + n as i64, parent));
        assert_eq!(r_order(&store, n), 1_000 + n as i64);
    }
    saved::rebuild(&mut store, seed_aud(1)).unwrap();
    for n in 1..=200u64 {
        assert_eq!(r_order(&store, n), 1_000 + n as i64);
    }
}

#[test]
fn r5_accepted_event_readers_and_local_tables_survive_view_drop() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("r5.sqlite3");
    let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
    let aud = seed_aud(1);
    let post_ev = AcceptedInput {
        signed_time_ms: Some(100),
        ..r_post(1, 100, None)
    };
    let edit_id = r_message(2);
    let edit_bytes = encode(&ChatPayload::Edit {
        mentioned_member_ids: None,
        posted_time_ms: 200,
        target: r_message(1),
        text: "edited".into(),
        link_preview: None,
        origin: None,
    })
    .unwrap();
    let edit_ev = AcceptedInput {
        chat: aud,
        device: edit_id.device,
        event_id: edit_id.event_id,
        author: AuthorId::Member(seed_member(1)),
        signed_time_ms: None,
        payload: edit_bytes,
    };
    let edit_item_key = chat_item_key(r_message(1));
    let entry = staged(&post_ev);
    store
        .commit_tx_plan(&TxPlan {
            accepted: vec![(FeatureLabel::Chat, post_ev, entry)],
            sent_command: Some(SentCommandWrite {
                chat: aud,
                operation: "post".to_owned(),
                action_id: "draft-keep-me".to_owned(),
                device: r_message(1).device,
                event: r_message(1).event_id,
                nr: 0,
                fingerprint: vec![1u8; 32],
            }),
            ..TxPlan::default()
        })
        .unwrap();
    accept(&mut store, vec![edit_ev]);

    let snap = small_snapshot(&store);
    let mut group: Vec<(Vec<u8>, Option<i64>)> = snap
        .entries
        .iter()
        .filter(|e| {
            e.chat.as_slice() == aud.as_bytes()
                && e.feature == i64::from(FeatureLabel::Chat.to_tag())
                && e.item == edit_item_key
                && e.mark == 0
        })
        .map(|e| (e.event.clone(), e.stamp))
        .collect();
    group.sort_by_key(|(_, st)| *st);
    assert_eq!(group.len(), 2);
    assert_eq!(group[0].0.as_slice(), seed_event(1).as_bytes());
    assert_eq!(group[1].0.as_slice(), seed_event(2).as_bytes());
    assert_eq!(group[1].1, Some(200));

    store = wipe_views(store, &db_path, aud);
    let snap_empty = small_snapshot(&store);
    assert_eq!(
        snap_empty
            .items
            .iter()
            .filter(|i| i.chat.as_slice() == aud.as_bytes())
            .count(),
        0
    );
    saved::rebuild(&mut store, aud).unwrap();
    let snap_after = small_snapshot(&store);
    let item1 = snap_after
        .items
        .iter()
        .find(|i| i.chat.as_slice() == aud.as_bytes() && i.item == edit_item_key && !i.is_damage)
        .unwrap();
    let kept_sent = snap_after.sent.iter().find(|s| {
        s.chat.as_slice() == aud.as_bytes()
            && s.operation == "post"
            && s.device.as_slice() == r_message(1).device.as_bytes()
            && s.event.as_slice() == r_message(1).event_id.as_bytes()
    });
    assert_eq!(item1.text.as_deref(), Some("edited"));
    assert_eq!(
        kept_sent.map(|s| (s.action_id.as_str(), s.nr)),
        Some(("draft-keep-me", 1))
    );
}

#[test]
fn v4_r11_damaged_parent_never_pushes_reply_down_and_repair_refolds() {
    let dir = tempdir().unwrap();
    let aud = seed_aud(1);
    let make_damaged_parent = || AcceptedInput {
        chat: aud,
        device: r_message(1).device,
        event_id: r_message(1).event_id,
        author: AuthorId::Member(seed_member(1)),
        signed_time_ms: None,
        payload: vec![0xff, 0xfe, 0xfd],
    };

    for parent_first in [true, false] {
        let p = dir.path().join(format!("v4_{parent_first}.sqlite3"));
        let mut store = open_disk_store(&p, REBUILD_CHUNK_SIZE);
        let child = r_post(2, 1, Some(1));
        if parent_first {
            r_accept(&mut store, make_damaged_parent());
            r_accept(&mut store, child);
        } else {
            r_accept(&mut store, child);
            r_accept(&mut store, make_damaged_parent());
        }
        assert_eq!(r_order(&store, 2), 1);
        assert!(snap_chat_item(&store, aud, r_message(1)).is_none());
        let win = store.window::<ChatFeature>(aud, None, 10).unwrap();
        assert!(
            win.rows
                .iter()
                .any(|r| matches!(r, WindowRow::NotShown { .. }))
        );
        store = wipe_views(store, &p, aud);
        saved::rebuild(&mut store, aud).unwrap();
        assert_eq!(r_order(&store, 2), 1);

        let repaired = r_post(1, 1, None);
        r_accept(&mut store, repaired);
        let item1 = snap_chat_item(&store, aud, r_message(1)).unwrap();
        assert_eq!(
            (ItemStatus::from_i64(item1.status), item1.stamp),
            (Some(ItemStatus::Shown), 1)
        );
        let live_2 = r_order(&store, 2);
        assert_eq!(live_2, 1);
        store = wipe_views(store, &p, aud);
        saved::rebuild(&mut store, aud).unwrap();
        assert_eq!(r_order(&store, 2), live_2);
    }
}

/// Also one that a later Lalia has written.
#[test]
fn v5_a_store_with_another_view_version_is_rebuilt_at_the_start() {
    let aud = seed_aud(1);
    for version in [CURRENT_VIEW_VERSION - 1, CURRENT_VIEW_VERSION + 1] {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("v5.sqlite3");
        {
            let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
            r_accept(&mut store, r_post(1, 200, None));
            r_accept(&mut store, r_post(2, 50, Some(1)));
            assert_eq!(r_order(&store, 2), 50);
        }
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE chats SET version = ?2, next = NULL WHERE chat = ?1",
                rusqlite::params![aud.as_bytes().as_slice(), version],
            )
            .unwrap();
            conn.execute(
                "UPDATE items SET place = 201 WHERE chat=(SELECT short FROM names WHERE id=?1) AND feature = ?2 AND item=?3",
                rusqlite::params![
                    aud.as_bytes().as_slice(),
                    i64::from(FeatureLabel::Chat.to_tag()),
                    item_number(&conn, &chat_item_key(r_message(2))),
                ],
            )
            .unwrap();
        }
        let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
        let mut rebuilt = 0usize;
        for a in store.pending_rebuild_chats().unwrap() {
            rebuilt += saved::rebuild(&mut store, a).unwrap();
        }
        assert!(rebuilt >= 2);
        assert_eq!(
            store.chat_run_state(aud).unwrap().unwrap().version,
            CURRENT_VIEW_VERSION
        );
        assert_eq!(r_order(&store, 2), 50);
    }
}

#[test]
fn v8_replaced_post_dependency_reversal_and_random_replacements_match_rebuild() {
    let dir = tempdir().unwrap();
    let aud = seed_aud(1);
    {
        let p = dir.path().join("v8_1.sqlite3");
        let mut store = open_disk_store(&p, REBUILD_CHUNK_SIZE);
        r_accept(&mut store, r_post(1, 0, None));
        r_accept(&mut store, r_post(2, 0, Some(1)));
        assert_eq!([r_order(&store, 1), r_order(&store, 2)], [0, 0]);

        let repl = r_post(1, 1, Some(2));
        r_accept(&mut store, repl);
        let live = [r_order(&store, 1), r_order(&store, 2)];
        store = wipe_views(store, &p, aud);
        saved::rebuild(&mut store, aud).unwrap();
        assert_eq!(live, [1, 0]);
        assert_eq!(live, [r_order(&store, 1), r_order(&store, 2)]);
    }
    {
        let p = dir.path().join("v8_2.sqlite3");
        let mut store = open_disk_store(&p, REBUILD_CHUNK_SIZE);
        let p1 = r_post(1, 0, None);
        let p2 = r_post(2, 1, Some(1));
        r_accept(&mut store, p1);
        r_accept(&mut store, p2);
        let p1_repl = r_post(1, 5, None);
        r_accept(&mut store, p1_repl);
        let live = [r_order(&store, 1), r_order(&store, 2)];
        store = wipe_views(store, &p, aud);
        saved::rebuild(&mut store, aud).unwrap();
        assert_eq!(live, [5, 1]);
        assert_eq!(live, [r_order(&store, 1), r_order(&store, 2)]);
    }

    let mut rng: u64 = 0x0000_0000_0000_0091;
    let mut next_u64 = || -> u64 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    for trial in 0..60 {
        let p = dir.path().join(format!("v8_rand_{trial}.sqlite3"));
        let mut store = open_disk_store(&p, REBUILD_CHUNK_SIZE);
        let mut model: BTreeMap<MessageRef, (i64, Option<MessageRef>)> = BTreeMap::new();
        let mut versions = BTreeMap::new();
        for step in 0..18u64 {
            let n = 1 + (next_u64() % 5);
            let posted = (next_u64() % 4) as i64;
            let parent = match next_u64() % 6 {
                0 => None,
                k => Some(k),
            };
            let ev = r_post(n, posted, parent);
            let same_payload = model
                .get(&r_message(n))
                .is_some_and(|&(op, opar)| op == posted && opar == parent.map(r_message));
            if !same_payload {
                versions.insert(n, step + 1);
                model.insert(r_message(n), (posted, parent.map(r_message)));
            }
            let entry = saved::stage(
                aud,
                ev.device,
                ev.event_id,
                FeatureLabel::Chat,
                &ev.payload,
                versions[&n],
            )
            .unwrap();
            saved::receive(&mut store, ev, entry);
            let want = compute_reply_orders_model(&model);
            for (&mref, &exp) in &want {
                let got = store
                    .load_item_place(aud, FeatureLabel::Chat, &chat_item_key(mref))
                    .unwrap()
                    .unwrap();
                assert_eq!(got, exp, "V8 live mismatch at step {step}");
            }
        }
        store = wipe_views(store, &p, aud);
        saved::rebuild(&mut store, aud).unwrap();
        let want = compute_reply_orders_model(&model);
        for (&mref, &exp) in &want {
            let got = store
                .load_item_place(aud, FeatureLabel::Chat, &chat_item_key(mref))
                .unwrap()
                .unwrap();
            assert_eq!(got, exp, "V8 rebuild mismatch");
        }
    }
}

#[test]
fn sqlite_triggers_prove_items_row_preserved_on_edit_and_withdraw() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("row_triggers.sqlite3");
    let aud = seed_aud(1);
    let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
    r_accept(&mut store, r_post(20, 5_000, None));
    let m20 = r_message(20);
    let m20_key = chat_item_key(m20);
    // Only a message with a second entry has a row.
    let mut reaction = r_post(19, 5_050, None);
    reaction.payload = encode(&ChatPayload::Reaction {
        posted_time_ms: 5_050,
        target: m20,
        emoji: "x".into(),
        desired: lalia_proto::chat::ReactionState::Present,
    })
    .unwrap();
    r_accept(&mut store, reaction);

    drop(store);
    let id_before: i64 = {
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE trig_log (op TEXT NOT NULL, row_id INTEGER NOT NULL);
             CREATE TRIGGER trg_cm_upd AFTER UPDATE ON items BEGIN
                 INSERT INTO trig_log(op, row_id) VALUES ('update', new.row);
             END;
             CREATE TRIGGER trg_cm_del AFTER DELETE ON items BEGIN
                 INSERT INTO trig_log(op, row_id) VALUES ('delete', old.row);
             END;",
        )
        .unwrap();
        db.query_row(
            "SELECT row FROM items WHERE chat=(SELECT short FROM names WHERE id=?1) AND feature = ?2 AND item=?3",
            rusqlite::params![
                aud.as_bytes().as_slice(),
                i64::from(FeatureLabel::Chat.to_tag()),
                item_number(&db, &m20_key),
            ],
            |r| r.get(0),
        )
        .unwrap()
    };

    let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
    let edit_bytes = encode(&ChatPayload::Edit {
        mentioned_member_ids: None,
        posted_time_ms: 5_100,
        target: m20,
        text: "v2".into(),
        link_preview: None,
        origin: None,
    })
    .unwrap();
    r_accept(
        &mut store,
        AcceptedInput {
            chat: aud,
            device: seed_dev(1),
            event_id: seed_event(21),
            author: AuthorId::Member(seed_member(1)),
            signed_time_ms: None,
            payload: edit_bytes,
        },
    );
    let withdraw_bytes = encode(&ChatPayload::Withdraw {
        posted_time_ms: 5_200,
        target: m20,
    })
    .unwrap();
    r_accept(
        &mut store,
        AcceptedInput {
            chat: aud,
            device: seed_dev(1),
            event_id: seed_event(22),
            author: AuthorId::Member(seed_member(1)),
            signed_time_ms: None,
            payload: withdraw_bytes,
        },
    );

    drop(store);
    let db = rusqlite::Connection::open(&db_path).unwrap();
    let id_after: i64 = db
        .query_row(
            "SELECT row FROM items WHERE chat=(SELECT short FROM names WHERE id=?1) AND feature = ?2 AND item=?3",
            rusqlite::params![
                aud.as_bytes().as_slice(),
                i64::from(FeatureLabel::Chat.to_tag()),
                item_number(&db, &m20_key),
            ],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        id_after, id_before,
        "edit & withdraw MUST preserve items.row"
    );
    let mut stmt = db
        .prepare("SELECT op, row_id FROM trig_log ORDER BY rowid ASC")
        .unwrap();
    let ops: Vec<(String, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(
        ops.iter()
            .all(|(op, rid)| op == "update" && *rid == id_before),
        "expected UPDATE-only trigger log preserving row {id_before}, got {ops:?}"
    );
    assert!(ops.len() >= 2);
}

#[test]
fn part_b_7d_nr_monotonic_marks_5step_return_upgrade_and_draft_base() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("part_b_7d.sqlite3");
    let aud = seed_aud(1);
    let m_a = r_message(1);
    let m_b = r_message(2);
    let key_a = chat_item_key(m_a);
    let key_b = chat_item_key(m_b);

    let mk_edit = |ev_n: u64, target: MessageRef, text: &str, ts: i64| -> AcceptedInput {
        let bytes = encode(&ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: ts,
            target,
            text: text.to_owned(),
            link_preview: None,
            origin: None,
        })
        .unwrap();
        AcceptedInput {
            chat: aud,
            device: seed_dev(1),
            event_id: seed_event(ev_n),
            author: AuthorId::Member(seed_member(1)),
            signed_time_ms: None,
            payload: bytes,
        }
    };

    {
        let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
        let r1 = accept(&mut store, vec![r_post(1, 100, None)]);
        assert_eq!(r1.assigned_nrs[0].3, 1);
        let r2 = accept(&mut store, vec![r_post(2, 110, None)]);
        assert_eq!(r2.assigned_nrs[0].3, 2);
        let r_dup = accept(&mut store, vec![r_post(1, 100, None)]);
        assert!(r_dup.assigned_nrs.is_empty());
        assert_eq!(store.max_nr().unwrap(), 2);
    }

    let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
    assert_eq!(store.max_nr().unwrap(), 2);
    let r3 = accept(&mut store, vec![mk_edit(10, m_a, "x-on-a", 120)]);
    assert_eq!(r3.assigned_nrs[0].3, 3);
    let r4 = accept(&mut store, vec![mk_edit(11, m_a, "y-on-a", 130)]);
    assert_eq!(r4.assigned_nrs[0].3, 4);
    let r5 = accept(&mut store, vec![mk_edit(10, m_b, "x-on-b", 140)]);
    assert_eq!(r5.assigned_nrs[0].3, 6);
    assert_eq!(store.max_nr().unwrap(), 6);

    let check_5step = |s: &CoreStore| {
        let snap = small_snapshot(s);
        let a_mark = snap
            .entries
            .iter()
            .find(|e| {
                e.chat.as_slice() == aud.as_bytes()
                    && e.event.as_slice() == seed_event(10).as_bytes()
                    && e.item == key_a
            })
            .unwrap();
        assert_eq!((a_mark.mark, a_mark.nr, a_mark.first), (1, 5, 3));
        let b_row = snap
            .entries
            .iter()
            .find(|e| {
                e.chat.as_slice() == aud.as_bytes()
                    && e.event.as_slice() == seed_event(10).as_bytes()
                    && e.item == key_b
            })
            .unwrap();
        assert_eq!((b_row.mark, b_row.nr, b_row.first), (0, 6, 6));
        assert_eq!(
            s.item_changed_nr(aud, FeatureLabel::Chat, &key_a).unwrap(),
            Some(5)
        );
        assert_eq!(
            s.item_changed_nr(aud, FeatureLabel::Chat, &key_b).unwrap(),
            Some(6)
        );
        assert!(
            !s.can_reconstruct_base(aud, FeatureLabel::Chat, &key_a, 4)
                .unwrap()
        );
        assert!(
            s.reconstruct_item_at_base(aud, FeatureLabel::Chat, &key_a, 4, None)
                .unwrap()
                .is_none()
        );
        let base_view = s
            .reconstruct_item_at_base(aud, FeatureLabel::Chat, &key_a, 5, None)
            .unwrap()
            .unwrap();
        assert_eq!(base_view.changed, 5);
        let fp_ok = <ChatFeature as FeatureDef>::view_fingerprint(&base_view);
        let mut fp_bad = fp_ok;
        fp_bad[0] ^= 0xff;
        assert!(
            s.can_reconstruct_base(aud, FeatureLabel::Chat, &key_a, 5)
                .unwrap()
        );
        assert_eq!(
            s.reconstruct_item_at_base(aud, FeatureLabel::Chat, &key_a, 5, Some(&fp_ok))
                .unwrap()
                .unwrap()
                .text
                .as_deref(),
            Some("y-on-a")
        );
        assert!(
            s.reconstruct_item_at_base(aud, FeatureLabel::Chat, &key_a, 5, Some(&fp_bad))
                .unwrap()
                .is_none()
        );
        assert!(
            !s.can_reconstruct_base(aud, FeatureLabel::Chat, &key_a, 99)
                .unwrap()
        );
    };

    check_5step(&store);
    saved::rebuild(&mut store, aud).unwrap();
    assert_eq!(store.max_nr().unwrap(), 6);
    check_5step(&store);

    let r_same_text = accept(&mut store, vec![mk_edit(12, m_a, "y-on-a", 150)]);
    assert_eq!(r_same_text.assigned_nrs[0].3, 7);
    assert_eq!(
        store
            .item_changed_nr(aud, FeatureLabel::Chat, &key_a)
            .unwrap(),
        Some(7)
    );

    let r_ret = accept(&mut store, vec![mk_edit(10, m_a, "x-back-on-a", 160)]);
    assert_eq!(r_ret.assigned_nrs[0].3, 9);
    let snap_ret = small_snapshot(&store);
    let a_returned = snap_ret
        .entries
        .iter()
        .find(|e| {
            e.chat.as_slice() == aud.as_bytes()
                && e.event.as_slice() == seed_event(10).as_bytes()
                && e.item == key_a
        })
        .unwrap();
    assert_eq!(
        (a_returned.mark, a_returned.nr, a_returned.first),
        (0, 9, 3)
    );

    drop(store);
    let upg_bytes = encode(&ChatPayload::Edit {
        mentioned_member_ids: None,
        posted_time_ms: 200,
        target: m_a,
        text: "upgraded-text".into(),
        link_preview: None,
        origin: None,
    })
    .unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let author_b = encode(&AuthorId::Member(seed_member(1))).unwrap();
        conn.execute(
            "INSERT INTO entries(chat, device, event, feature, item, mark, nr, first, author, stamp, record)
             VALUES (?1, ?2, ?3, ?4, ?7, 0, 10, 10, ?5, NULL, ?6)",
            rusqlite::params![
                number(&conn, aud.as_bytes()),
                number(&conn, seed_dev(1).as_bytes()),
                seed_event(20).as_bytes().as_slice(),
                i64::from(FeatureLabel::Chat.to_tag()),
                number(&conn, &author_b),
                saying(&conn, aud.as_bytes(), seed_dev(1), &upg_bytes),
                item_number(&conn, b""),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO meta(k, v) VALUES ('next_nr', ?1) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            [10i64.to_be_bytes().as_slice()],
        )
        .unwrap();
    }
    lalia_test_fixtures::old_view(&db_path, aud, &[]).unwrap();
    let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
    let base_before_upgrade = store.max_nr().unwrap();
    assert_eq!(base_before_upgrade, 10);
    saved::rebuild(&mut store, aud).unwrap();
    let changed_after = store
        .item_changed_nr(aud, FeatureLabel::Chat, &key_a)
        .unwrap()
        .unwrap();
    assert!(changed_after > base_before_upgrade);
    let fp_pre = *blake3::hash(b"x-back-on-a").as_bytes();
    assert!(
        store
            .reconstruct_item_at_base(
                aud,
                FeatureLabel::Chat,
                &key_a,
                changed_after,
                Some(&fp_pre)
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn part_b_0705_core_edge_cases() {
    // Part 1: `next = last_orig_nr + 1` (piece [1, 2], entry 3 waiting, entry 1 moves).
    {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("part_b_0705.sqlite3");
        let aud = seed_aud(1);
        let m1 = r_message(1);
        let m3 = r_message(3);
        let edit1_bytes = encode(&ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: 500,
            target: m3,
            text: "moved-onto-3".into(),
            link_preview: None,
            origin: None,
        })
        .unwrap();
        {
            let mut store = open_disk_store(&db_path, 2);
            accept(
                &mut store,
                vec![
                    AcceptedInput {
                        chat: aud,
                        device: seed_dev(1),
                        event_id: seed_event(1),
                        author: AuthorId::Member(seed_member(1)),
                        signed_time_ms: None,
                        payload: edit1_bytes,
                    },
                    r_post(2, 200, None),
                    r_post(3, 300, None),
                ],
            );
        }
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE entries SET item=?1, stamp = NULL WHERE chat=(SELECT short FROM names WHERE id=?2) AND event = ?3",
                rusqlite::params![
                    item_number(&conn, &chat_item_key(m1)),
                    aud.as_bytes().as_slice(),
                    seed_event(1).as_bytes().as_slice(),
                ],
            )
            .unwrap();
        }
        let mut store = open_disk_store(&db_path, 2);
        store
            .start_chat_rebuild_version(aud, CURRENT_VIEW_VERSION)
            .unwrap();
        let mut worker = RebuildWorker::from_store(&store).unwrap();
        let (out1, _) = worker.step_once(&mut store, 0);
        let run = store.chat_run_state(aud).unwrap().unwrap();
        assert_eq!((run.next, run.cap), (Some(3), 3));
        assert_eq!(
            worker
                .observation(&store)
                .unwrap()
                .last_chunk_processed_entries,
            2
        );
        assert!(matches!(
            out1,
            StepWorkerOutcome::Progressed {
                skipped_bad_entries: 0,
                ..
            }
        ));
        let (out2, _) = worker.step_once(&mut store, 0);
        assert!(matches!(out2, StepWorkerOutcome::Progressed { .. }));
        // After two arrival pages, fold the mark and singleton, then the target pair.
        let (out3, _) = worker.step_once(&mut store, 0);
        assert!(matches!(out3, StepWorkerOutcome::Progressed { .. }));
        let (out4, _) = worker.step_once(&mut store, 0);
        assert!(matches!(out4, StepWorkerOutcome::Finished { .. }));
        assert!(snap_chat_item(&store, aud, m1).is_none());
        let item_m3 = snap_chat_item(&store, aud, m3).unwrap();
        assert_eq!(item_m3.text.as_deref(), Some("moved-onto-3"));
    }

    // Part 2: Mark as newest row on an item with no live entries left deletes item & subtracts unread!
    {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("mark_only.sqlite3");
        let aud = seed_aud(1);
        {
            let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
            accept(&mut store, vec![r_post(1, 100, None)]);
            assert_eq!(snap_chat_unread(&store, aud), UnreadCount::Known(1));
        }
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE entries SET mark = 1, author = 0, record = NULL, item = ?2 WHERE chat=(SELECT short FROM names WHERE id=?1)",
                rusqlite::params![
                    aud.as_bytes().as_slice(),
                    item_number(&conn, &chat_item_key(r_message(1)))
                ],
            )
            .unwrap();
        }
        let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
        saved::rebuild(&mut store, aud).unwrap();
        assert!(snap_chat_item(&store, aud, r_message(1)).is_none());
        assert_eq!(snap_chat_unread(&store, aud), UnreadCount::Known(0));
    }
}

#[test]
fn part_b_7f_crash_at_every_chunk_write_across_multiple_chats() {
    let dir = tempdir().unwrap();
    let base_path = dir.path().join("base.sqlite3");
    let auds = [seed_aud(1), seed_aud(2), seed_aud(3)];
    let mut expected_rows: BTreeMap<AudienceId, Vec<(Vec<u8>, i64, String)>> = BTreeMap::new();
    let mut expected_unread: BTreeMap<AudienceId, i64> = BTreeMap::new();

    let read_rows = |s: &CoreStore, aud: AudienceId| -> Vec<(Vec<u8>, i64, String)> {
        let snap = small_snapshot(s);
        let mut rows: Vec<(Vec<u8>, i64, String)> = snap
            .items
            .into_iter()
            .filter(|i| i.chat.as_slice() == aud.as_bytes() && !i.is_damage)
            .map(|i| (i.item, i.place, i.text.unwrap_or_default()))
            .collect();
        rows.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        rows
    };

    {
        let mut store = open_disk_store(&base_path, REBUILD_CHUNK_SIZE);
        for (idx, &aud) in auds.iter().enumerate() {
            let mut events = Vec::new();
            for j in 1..=7u64 {
                let mut ev = r_post(
                    (idx as u64) * 100 + j,
                    1_000 + j as i64 * 10,
                    (j > 1).then_some((idx as u64) * 100 + j - 1),
                );
                ev.chat = aud;
                events.push(ev);
            }
            accept(&mut store, events);
            expected_unread.insert(
                aud,
                match snap_chat_unread(&store, aud) {
                    UnreadCount::Known(u) => u as i64,
                    other @ (UnreadCount::Unknown | UnreadCount::None) => {
                        panic!("expected Known unread, got {other:?}")
                    }
                },
            );
            let rows = read_rows(&store, aud);
            assert_eq!(rows.len(), 7);
            expected_rows.insert(aud, rows);
        }
    }
    {
        let c = rusqlite::Connection::open(&base_path).unwrap();
        c.execute_batch(
            "DELETE FROM item_texts; DELETE FROM items; UPDATE chats SET version = 2, next = NULL;",
        )
        .unwrap();
    }

    // Count the actual commit points on the same walk used for every crash.
    // The number of phases and cleanup turns can change independently of K.
    let walk = |trial_path: &Path, fail_at: Option<usize>| {
        std::fs::copy(&base_path, trial_path).unwrap();
        let commits = Arc::new(AtomicUsize::new(0));
        let mut store = open_disk_store(trial_path, 2);
        store.set_fault(StoreFault::CommitHook {
            fail_at,
            counter: Arc::clone(&commits),
        });
        let mut worker = RebuildWorker::from_store(&store).unwrap();
        let stalled = loop {
            match worker.step_once(&mut store, 0).0 {
                StepWorkerOutcome::Idle => break None,
                StepWorkerOutcome::Stalled { error, .. } => break Some(error),
                StepWorkerOutcome::Progressed { .. } | StepWorkerOutcome::Finished { .. } => {}
                other => panic!("{other:?}"),
            }
        };
        let count = commits.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(point) = fail_at {
            assert!(
                stalled.is_some(),
                "missed commit {point} after {count} commits"
            );
            assert_eq!(count, point + 1, "wrong failure point: {stalled:?}");
        } else {
            assert!(stalled.is_none(), "dry run stalled: {stalled:?}");
            assert!(store.pending_rebuild_chats().unwrap().is_empty());
        }
        count
    };
    let points = walk(&dir.path().join("dry.sqlite3"), None);
    eprintln!("7f: {points} rebuild commit points (previous fixed range: 20)");
    let mut tested_crashes = 0usize;
    for fail_at in 0..points {
        let trial_path = dir.path().join(format!("crash_{fail_at}.sqlite3"));
        walk(&trial_path, Some(fail_at));
        tested_crashes += 1;

        let mut recovered = open_disk_store(&trial_path, REBUILD_CHUNK_SIZE);
        let pending = recovered.pending_rebuild_chats().unwrap();
        assert!(!pending.is_empty());
        let mut worker = RebuildWorker::from_store(&recovered).unwrap();
        loop {
            match worker.step_once(&mut recovered, 0).0 {
                StepWorkerOutcome::Idle => break,
                StepWorkerOutcome::Progressed { .. } | StepWorkerOutcome::Finished { .. } => {}
                other @ (StepWorkerOutcome::Stalled { .. }
                | StepWorkerOutcome::AlreadyDone { .. }) => panic!("{other:?}"),
            }
        }
        assert!(recovered.pending_rebuild_chats().unwrap().is_empty());

        for &aud in &auds {
            assert_eq!(
                snap_chat_unread(&recovered, aud),
                UnreadCount::Known(expected_unread[&aud] as u64),
            );
            assert_eq!(read_rows(&recovered, aud), expected_rows[&aud]);
        }
    }
    assert_eq!(tested_crashes, points);
    assert!(tested_crashes >= 9);
}

// ============================================================================
// Commit B targeted invariant tests (C12, T2, T3, P3, S4, S5, PINNED 16:40, S7,
// paged observe)
// ============================================================================

/// C12 (`partb-structure.md`): Rebuilding 100,000 edits on ONE single item with `K = 1_000`
/// MUST visit at most three rows per member (including the root), and report
/// real SQLite `vm_steps` and `write_lock_us`.
#[test]
fn c12_single_item_100k_edits_linear_visits_under_3x_budget() {
    const N_EDITS: u64 = 100_000;
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("c12_100k.sqlite3");
    let aud = seed_aud(1);
    let root = r_message(1);
    let item_k = chat_item_key(root);

    // Seed 1 root post + 100,000 edits on the SAME item directly into `entries` in one fast tx.
    {
        let _ = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
        let mut conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA synchronous = OFF; PRAGMA journal_mode = WAL;")
            .unwrap();
        let tx = conn.transaction().unwrap();
        let author_b = encode(&AuthorId::Member(seed_member(1))).unwrap();
        let root_pl = encode(&ChatPayload::Post {
            label: Default::default(),
            posted_time_ms: 1_000,
            text: "root".into(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            origin: None,
            sent_ms: None,
            count: None,
            poll: None,
        })
        .unwrap();
        let edit_pl = encode(&ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: 2_000,
            target: root,
            text: "edited-latest".into(),
            link_preview: None,
            origin: None,
        })
        .unwrap();
        {
            let mut ins = tx
                .prepare(
                    "INSERT INTO entries(chat, device, event, feature, item, mark, nr, first, author, stamp, record, count)
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?6, ?7, ?8, ?9, 0)",
                )
                .unwrap();
            let ab = number(&tx, aud.as_bytes());
            let db = number(&tx, root.device.as_bytes());
            let author = number(&tx, &author_b);
            let item = item_number(&tx, &item_k);
            let ft = i64::from(FeatureLabel::Chat.to_tag());
            ins.execute(rusqlite::params![
                ab,
                db,
                root.event_id.as_bytes().as_slice(),
                ft,
                item,
                1i64,
                author,
                1_000i64,
                saying(&tx, aud.as_bytes(), root.device, &root_pl),
            ])
            .unwrap();
            for i in 1..=N_EDITS {
                let nr = (i + 1) as i64;
                ins.execute(rusqlite::params![
                    ab,
                    db,
                    seed_event(i + 1).as_bytes().as_slice(),
                    ft,
                    item,
                    nr,
                    author,
                    2_000i64,
                    saying(&tx, aud.as_bytes(), root.device, &edit_pl),
                ])
                .unwrap();
            }
        }
        tx.execute(
            "INSERT INTO meta(k, v) VALUES ('next_nr', ?1) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            [((N_EDITS + 1) as i64).to_be_bytes().as_slice()],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
    let mut worker = RebuildWorker::from_store(&store).unwrap();
    let now = 10_000;
    let mut chunks = 0usize;
    loop {
        let (out, _) = worker.step_once(&mut store, now);
        let cost = worker.observation(&store).unwrap().check_turn_cost();
        eprintln!("rebuild turn used {cost}% of its steps");
        match out {
            StepWorkerOutcome::Idle => break,
            StepWorkerOutcome::Progressed { .. } => chunks += 1,
            StepWorkerOutcome::Finished { .. } => {
                chunks += 1;
                break;
            }
            StepWorkerOutcome::AlreadyDone { .. } => break,
            StepWorkerOutcome::Stalled { error, .. } => panic!("unexpected stall: {error}"),
        }
    }
    let obs = worker.observation(&store).unwrap();
    let total_entries = N_EDITS + 1;
    let budget = total_entries * 3;
    eprintln!(
        "C12_100K_EDITS: chunks={chunks} total_entry_visits={} (ratio={:.3}x) total_vm_steps={} max_chunk_write_lock_us={}",
        obs.total_entry_visits,
        obs.total_entry_visits as f64 / total_entries as f64,
        obs.total_vm_steps,
        obs.max_chunk_write_lock_us
    );
    assert!(
        chunks >= 100,
        "expected >= 100 chunks of K=1000, got {chunks}"
    );
    assert_eq!(chunks, 101 + 201);
    assert_eq!(
        obs.total_visits,
        lalia_core::EntryVisits {
            arrivals: total_entries,
            probes: 0,
            history: total_entries,
            drained: N_EDITS,
        }
    );
    assert!(
        obs.total_entry_visits <= budget,
        "C12 VIOLATION: 100k-edit single-item rebuild visited {} entry rows (> 3x budget {budget})!",
        obs.total_entry_visits
    );
    assert!(
        obs.total_entry_visits >= total_entries * 2,
        "visit accounting must count both page scan and final item fold (got {})",
        obs.total_entry_visits
    );
    assert!(
        obs.total_vm_steps > 0,
        "progress_handler must record real SQLite VM steps"
    );
    let item = snap_chat_item(&store, aud, root).unwrap();
    assert_eq!(item.text.as_deref(), Some("edited-latest"));
    assert_eq!(item.changed, (N_EDITS + 1) as i64);
}

/// T2 (`core-tables.md`): `sent.nr` permanently stores the originally committed `nr` (retry NEVER
/// recomputes `MAX(nr)` from `entries`), AND `base_fingerprint` is hashed into `sent.fingerprint`
/// so retrying the same `action_id` with a different `base_fingerprint` returns `Conflict`!
#[test]
fn t2_sent_preserves_original_nr_and_checks_base_fingerprint_conflict() {
    let mut store = open_mem_store();
    let aud = seed_aud(1);
    let actor = CommandActor {
        author: AuthorId::Member(seed_member(1)),
        device: seed_dev(1),
        event_key: EventKey::of(&[1; 32]),
        action_id: "aid-post".to_owned(),
    };

    // Commit post at nr=1.
    let post_out = command(
        &mut store,
        &CommandRequest {
            chat: aud,
            action_id: "aid-post".to_owned(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: Some(seed_event(1)),
            command: ChatCommand::Post {
                label: Default::default(),
                requested_ms: Some(1_000),
                text: "v1".to_owned(),
                reply_to: None,
                attachments: None,
                link_preview: None,
                mentioned_member_ids: None,
                poll: None,
            },
        },
        &actor,
        1_000,
    );
    assert_eq!(
        post_out,
        CommandOutcome::Done {
            device: seed_dev(1),
            event_id: seed_event(1),
            nr: 1,
            replayed: false,
        }
    );

    let m1 = r_message(1);
    let key1 = chat_item_key(m1);
    let base_view = store
        .reconstruct_item_at_base(aud, FeatureLabel::Chat, &key1, 1, None)
        .unwrap()
        .unwrap();
    let fp1 = <ChatFeature as FeatureDef>::view_fingerprint(&base_view);
    let mut fp_other = fp1;
    fp_other[0] ^= 0x55;

    // Commit edit with `base_nr = Some(1)` and `base_fingerprint = Some(fp1)` -> nr = 2!
    let edit_actor = CommandActor {
        author: AuthorId::Member(seed_member(1)),
        device: seed_dev(1),
        event_key: EventKey::of(&[1; 32]),
        action_id: "aid-edit-1".to_owned(),
    };
    let edit_req = CommandRequest {
        chat: aud,
        action_id: "aid-edit-1".to_owned(),
        base_nr: Some(1),
        base_fingerprint: Some(fp1),
        explicit_event_id: Some(seed_event(2)),
        command: ChatCommand::Edit {
            mentioned_member_ids: None,
            target: m1,
            text: "v2".to_owned(),
            link_preview: None,
            origin: None,
            base: None,
        },
    };
    let edit_out = command(&mut store, &edit_req, &edit_actor, 1_100);
    assert_eq!(
        edit_out,
        CommandOutcome::Done {
            device: seed_dev(1),
            event_id: seed_event(2),
            nr: 2,
            replayed: false,
        }
    );

    // Move/replace event 2 so its `entries.nr` increases to 4 (simulating replacement/re-extraction)!
    let m2 = r_message(99);
    r_accept(&mut store, r_post(99, 1_150, None));
    let moved_bytes = encode(&ChatPayload::Edit {
        mentioned_member_ids: None,
        posted_time_ms: 1_200,
        target: m2,
        text: "moved".to_owned(),
        link_preview: None,
        origin: None,
    })
    .unwrap();
    r_accept(
        &mut store,
        AcceptedInput {
            chat: aud,
            device: seed_dev(1),
            event_id: seed_event(2),
            author: AuthorId::Member(seed_member(1)),
            signed_time_ms: None,
            payload: moved_bytes,
        },
    );

    // Exact retry MUST still return the ORIGINAL `sent.nr == 2` (NOT `5` from `entries`)!
    let retry_out = command(&mut store, &edit_req, &edit_actor, 1_300);
    assert_eq!(
        retry_out,
        CommandOutcome::Done {
            device: seed_dev(1),
            event_id: seed_event(2),
            nr: 2,
            replayed: true,
        }
    );

    // Retry with same `action_id` and DIFFERENT `base_fingerprint` MUST refuse with `Conflict`!
    let mut bad_fp_req = edit_req;
    bad_fp_req.base_fingerprint = Some(fp_other);
    let conflict_out = command(&mut store, &bad_fp_req, &edit_actor, 1_301);
    assert_eq!(
        conflict_out,
        CommandOutcome::Refused(CommandRefusal::Conflict(Some(chat_item_key(m2))))
    );
}

/// T2: an edit with a base is sent again after its device got an older store back. The number of
/// the base then means another entry, or none. The repeated request still finds its own entry.
#[test]
fn t2_repeated_edit_finds_its_entry_when_the_base_has_another_number() {
    let actor = CommandActor {
        author: AuthorId::Member(seed_member(1)),
        device: seed_dev(1),
        event_key: EventKey::of(&[1; 32]),
        action_id: "edit".to_owned(),
    };
    let edit = |text: &str, base_nr, base_fingerprint| CommandRequest {
        chat: seed_aud(1),
        action_id: text.to_owned(),
        base_nr,
        base_fingerprint,
        explicit_event_id: None,
        command: ChatCommand::Edit {
            mentioned_member_ids: None,
            target: r_message(1),
            text: text.to_owned(),
            link_preview: None,
            origin: None,
            base: None,
        },
    };
    let done = |out| match out {
        CommandOutcome::Done {
            event_id,
            nr,
            replayed,
            ..
        } => (event_id, nr, replayed),
        CommandOutcome::Refused(why) => panic!("{why:?}"),
    };
    for named in [false, true] {
        let mut store = open_mem_store();
        r_accept(&mut store, r_post(1, 1_000, None));
        let request = edit("first", None, None);
        let first = done(command(&mut store, &request, &actor, 1_100));
        let key = chat_item_key(r_message(1));
        let view = store
            .reconstruct_item_at_base(seed_aud(1), FeatureLabel::Chat, &key, 2, None)
            .unwrap()
            .unwrap();
        let named = named.then(|| <ChatFeature as FeatureDef>::view_fingerprint(&view));
        let second = edit("second", Some(2), named);
        let (event, nr, _) = done(command(&mut store, &second, &actor, 1_200));
        assert_eq!((first.1, nr), (2, 3));

        // The older store has only the post. The others return the second
        // edit first, or have lost the first one.
        for both in [false, true] {
            let mut old = open_mem_store();
            r_accept(&mut old, r_post(1, 1_000, None));
            let returned = |event_id, at, text: &str| AcceptedInput {
                event_id,
                payload: encode(&ChatPayload::Edit {
                    mentioned_member_ids: None,
                    posted_time_ms: at,
                    target: r_message(1),
                    text: text.to_owned(),
                    link_preview: None,
                    origin: None,
                })
                .unwrap(),
                ..r_post(1, at, None)
            };
            r_accept(&mut old, returned(event, 1_200, "second"));
            if both {
                r_accept(&mut old, returned(first.0, 1_100, "first"));
            }
            let entries = old.max_nr().unwrap();
            let again = done(command(&mut old, &second, &actor, 6_000));
            assert_eq!(again, (event, 2, true));
            assert_eq!(old.max_nr().unwrap(), entries, "written twice");
        }
    }
}

/// T3 (`core-tables.md`): Damaged entry with `signed_time_ms` MUST stay at that place across
/// rebuilds. Without a signed time or a public hour it stays at 0. The receipt never places it.
#[test]
fn t3_damage_place_ignores_the_receipt_and_survives_rebuild() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("t3_signed_zero.sqlite3");
    let aud = seed_aud(1);
    let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);

    let dmg_hour = AcceptedInput {
        chat: aud,
        device: seed_dev(1),
        event_id: seed_event(1),
        author: AuthorId::Member(seed_member(1)),
        signed_time_ms: Some(saved::DAMAGED_MS),
        payload: vec![0xff, 0xfe],
    };
    let dmg_none = AcceptedInput {
        chat: aud,
        device: seed_dev(1),
        event_id: seed_event(2),
        author: AuthorId::Member(seed_member(1)),
        signed_time_ms: None,
        payload: vec![0xff, 0xfd],
    };
    // Its key is there, but it does not open: only the signed hour is left.
    let entry = staged(&dmg_hour);
    saved::receive_as(
        &mut store,
        &dmg_hour,
        entry,
        lalia_core::sync::Plaintext::Unavailable,
    );
    let (device, event) = (dmg_none.device, dmg_none.event_id);
    let entry = saved::stage_at(
        aud,
        device,
        event,
        FeatureLabel::Chat,
        &dmg_none.payload,
        2,
        0,
    );
    saved::receive(&mut store, dmg_none, entry.unwrap());

    let check = |s: &CoreStore, phase: &str| {
        let win = s.window::<ChatFeature>(aud, None, 10).unwrap();
        let places: Vec<(i64, i64)> = win
            .rows
            .iter()
            .map(|r| match r {
                WindowRow::NotShown { nr, place, .. } => (*nr, *place),
                other => panic!("{phase}: expected Damaged row, got {other:?}"),
            })
            .collect();
        assert_eq!(
            places,
            vec![(2, 0), (1, saved::DAMAGED_MS)],
            "{phase}: the signed time places a notice, the receipt does not"
        );
    };
    check(&store, "live");
    store = wipe_views(store, &db_path, aud);
    saved::rebuild(&mut store, aud).unwrap();
    check(&store, "rebuilt");
}

/// P3 (`core-tables.md`): `reconstruct_item_at_base(..., base_nr, None)` includes valid departure
/// marks (`mark = 1`) at `nr <= base_nr` when computing `view.changed`, so a base right after a
/// departure mark (`nr = 5` in the 5-step case) reports `view.changed == 5` (NOT `4`).
#[test]
fn p3_history_at_base_includes_valid_departure_marks_in_changed() {
    let mut store = open_mem_store();
    let aud = seed_aud(1);
    let m_a = r_message(1);
    let m_b = r_message(2);
    let key_a = chat_item_key(m_a);
    let mk_edit = |ev: u64, target: MessageRef, text: &str, ts: i64| AcceptedInput {
        chat: aud,
        device: seed_dev(1),
        event_id: seed_event(ev),
        author: AuthorId::Member(seed_member(1)),
        signed_time_ms: None,
        payload: encode(&ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: ts,
            target,
            text: text.to_owned(),
            link_preview: None,
            origin: None,
        })
        .unwrap(),
    };
    r_accept(&mut store, r_post(1, 100, None)); // nr=1
    r_accept(&mut store, r_post(2, 110, None)); // nr=2
    r_accept(&mut store, mk_edit(10, m_a, "x", 120)); // nr=3
    r_accept(&mut store, mk_edit(11, m_a, "y", 130)); // nr=4
    r_accept(&mut store, mk_edit(10, m_b, "x-moved", 140)); // mark on A nr=5, row on B nr=6

    // Later edit on A (nr=7) pushes live `changed` to 7, while base 5 must still reconstruct with changed=5!
    r_accept(&mut store, mk_edit(12, m_a, "z", 150)); // nr=7
    assert_eq!(
        store
            .item_changed_nr(aud, FeatureLabel::Chat, &key_a)
            .unwrap(),
        Some(7)
    );
    let at_5 = store
        .reconstruct_item_at_base(aud, FeatureLabel::Chat, &key_a, 5, None)
        .unwrap()
        .expect("base 5 must be reconstructible");
    assert_eq!(at_5.text.as_deref(), Some("y"));
    assert_eq!(
        at_5.changed, 5,
        "departure mark at nr=5 MUST be included in reconstructed changed"
    );
}

/// Custom panicking feature for the `S4` isolation tests.
struct PanicFeature;
/// The length of an item's key: a device and an event.
const KEY: usize = 48;

impl FeatureDef for PanicFeature {
    type State = bool;
    type Command = ();
    type Refuse = String;
    const LABEL: FeatureLabel = FeatureLabel::from_tag(777);
    const VIEW_VERSION: u32 = 1;

    type Decoded = ();
    fn aim(payload: &[u8]) -> (ItemAim, i64, ()) {
        // Either a new item, or the key of one and what follows it.
        let on = payload.strip_prefix(b"ON").map(|rest| &rest[..KEY]);
        let aim = on.map_or(ItemAim::Create, |key| ItemAim::On(key.to_vec()));
        (aim, 100, ())
    }

    fn who(_: &ItemEntry<'_>) -> WriteWho {
        WriteWho::Anyone
    }

    fn start(create: Option<&ItemEntry<'_>>) -> Option<Self::State> {
        let c = create?;
        if c.payload == b"BOOM" {
            panic!("intentional test panic inside PanicFeature::start");
        }
        Some(true)
    }

    fn add(_: &mut Self::State, entry: &ItemEntry<'_>) {
        if entry.payload.ends_with(b"BOOM") {
            panic!("intentional test panic inside PanicFeature::add");
        }
    }

    fn show(_: &Self::State, _: Option<AuthorId>) -> ItemRowView {
        ItemRowView {
            status: ItemStatus::Shown,
            stamp: 100,
            time: 100,
            after: None,
            unread: 0,
            count: None,
            changed: 0,
            data: vec![0xa0],
            text: Some("ok".to_owned()),
        }
    }

    fn command_op(_: &Self::Command) -> &'static str {
        "noop"
    }

    fn command_target(_: &Self::Command) -> CommandTarget {
        CommandTarget::New {
            draft_scope: Vec::new(),
        }
    }

    fn command_fingerprint(_: &Self::Command) -> std::result::Result<Vec<u8>, Self::Refuse> {
        Ok(Vec::new())
    }

    fn decide(
        _: Option<&Self::State>,
        _: Option<&Self::State>,
        _: &lalia_contract::CommandContext<'_>,
        _: &Self::Command,
    ) -> DecideResult<Self::Refuse> {
        DecideResult::Refuse("unsupported".to_owned())
    }
}

/// S4 (`core-tables.md`, PINNED 2026-12-23): a feature that panics while it folds costs the one
/// item. Its chat and every other chat finish, and the worker goes on. A store error still stalls
/// a chat (`FailNextRebuildChunk`).
#[test]
fn s4_panicking_feature_costs_one_item_and_serves_sibling() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("s4_panic.sqlite3");
    let bad_chat = seed_aud(1);
    let good_chat = seed_aud(2);
    let mut store = open_disk_store(&db_path, 2);

    // Seed good_chat with one Chat post, and bad_chat with one PanicFeature BOOM row.
    // The post has a reaction, because a message that is alone owes no fold.
    let mut good_post = r_post(1, 100, None);
    good_post.chat = good_chat;
    r_accept(&mut store, good_post);
    let mut reaction = r_post(3, 110, None);
    reaction.chat = good_chat;
    reaction.payload = encode(&ChatPayload::Reaction {
        posted_time_ms: 110,
        target: r_message(1),
        emoji: "x".into(),
        desired: lalia_proto::chat::ReactionState::Present,
    })
    .unwrap();
    r_accept(&mut store, reaction);
    drop(store);
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let author_b = encode(&AuthorId::Member(seed_member(1))).unwrap();
        conn.execute(
            "INSERT INTO entries(chat, device, event, feature, item, mark, nr, first, author, stamp, record)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, 3, 3, ?6, 100, ?7)",
            rusqlite::params![
                number(&conn, bad_chat.as_bytes()),
                number(&conn, seed_dev(1).as_bytes()),
                seed_event(2).as_bytes().as_slice(),
                i64::from(PanicFeature::LABEL.to_tag()),
                item_number(&conn, seed_event(2).as_bytes()),
                number(&conn, &author_b),
                saying(&conn, bad_chat.as_bytes(), seed_dev(1), b"BOOM"),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO meta(k, v) VALUES ('next_nr', ?1) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            [3i64.to_be_bytes().as_slice()],
        )
        .unwrap();
    }
    let mut ops = builtin_features();
    ops.push(FeatureOps::of::<PanicFeature>());
    let mut cfg = CoreConfig::persistent(&db_path, ops);
    cfg.chunk_size = 3;
    let mut store = open_readable(cfg);
    store
        .start_chat_rebuild_version(bad_chat, CURRENT_VIEW_VERSION)
        .unwrap();
    store
        .start_chat_rebuild_version(good_chat, CURRENT_VIEW_VERSION)
        .unwrap();

    let mut worker = RebuildWorker::from_store(&store).unwrap();
    let now = 10_000;

    // Both chats finish classification before either feature starts folding.
    for expected in [bad_chat, good_chat] {
        let (step, _) = worker.step_once(&mut store, now);
        assert!(matches!(step, StepWorkerOutcome::Progressed { chat, .. } if chat == expected));
    }
    for expected in [bad_chat, good_chat] {
        let (step, _) = worker.step_once(&mut store, now);
        assert!(
            matches!(step, StepWorkerOutcome::Finished { chat, .. } if chat == expected),
            "a panic must cost no chat, got {step:?}"
        );
        assert!(!worker.is_stalled(expected));
    }
    let (st_good, unread_good) = worker.chat_state(&store, good_chat).unwrap();
    assert_eq!(
        st_good,
        ChatStatus::Ready {
            version: CURRENT_VIEW_VERSION
        }
    );
    assert_eq!(unread_good, UnreadCount::Known(1));
    let (st_bad, unread_bad) = worker.chat_state(&store, bad_chat).unwrap();
    assert_eq!(
        st_bad,
        ChatStatus::Ready {
            version: CURRENT_VIEW_VERSION
        }
    );
    assert_eq!(unread_bad, UnreadCount::Known(0));
    let page = store
        .window::<PanicFeature>(bad_chat, None, 10)
        .unwrap()
        .rows;
    let id = (seed_dev(1), seed_event(2));
    assert!(
        matches!(page[..], [WindowRow::NotShown { place: 100, entry: Some(entry), why: NotShown::Failed, .. }] if entry == id),
        "the item itself must say that it cannot be shown, got {page:?}"
    );
}

/// S4: a long item that fails on a later page leaves room in its turn. The next
/// long item begins there and must not meet what the failed one had staged:
/// every try would end the same way, and the chat would never be ready.
#[hegel::test(test_cases = 200)]
fn s4_a_failed_long_item_costs_no_other_long_item(tc: hegel::TestCase) {
    let mut ops = builtin_features();
    ops.push(FeatureOps::of::<PanicFeature>());
    let mut cfg = CoreConfig::memory(ops);
    cfg.chunk_size = tc.draw(gs::integers::<usize>().min_value(1).max_value(4));
    let mut store = open_readable(cfg);
    let chat = seed_aud(1);
    let mut event = 0;
    let mut write = |store: &mut CoreStore, payload: Vec<u8>| {
        event += 1;
        let at = r_message(event);
        let input = AcceptedInput {
            chat,
            device: at.device,
            event_id: at.event_id,
            author: AuthorId::Member(seed_member(1)),
            signed_time_ms: None,
            payload,
        };
        let entry = saved::stage(
            chat,
            input.device,
            input.event_id,
            PanicFeature::LABEL,
            &input.payload,
            event,
        );
        saved::receive(store, input, entry.unwrap());
        at
    };
    let mut good = std::collections::BTreeSet::new();
    let items = tc.draw(gs::integers::<usize>().min_value(2).max_value(4));
    for _ in 0..items {
        let key = chat_item_key(write(&mut store, b"new".to_vec()));
        assert_eq!(key.len(), KEY);
        let more = tc.draw(gs::integers::<usize>().max_value(8));
        // One past the end leaves the item whole.
        let bad = tc.draw(gs::integers::<usize>().max_value(more));
        for n in 0..more {
            let end: &[u8] = if n == bad { b"BOOM" } else { b"" };
            write(&mut store, [b"ON", &key[..], end].concat());
        }
        if bad == more {
            good.insert(key);
        }
    }
    let check = |store: &CoreStore| {
        let rows = store.window::<PanicFeature>(chat, None, 10).unwrap().rows;
        assert_eq!(rows.len(), items);
        let mut shown = std::collections::BTreeSet::new();
        for row in rows {
            match row {
                WindowRow::Item { item_key, .. } => assert!(shown.insert(item_key)),
                WindowRow::NotShown { why, .. } => assert_eq!(why, NotShown::Failed),
            }
        }
        assert_eq!(shown, good);
    };
    check(&store);

    store
        .start_chat_rebuild_version(chat, CURRENT_VIEW_VERSION)
        .unwrap();
    let mut worker = RebuildWorker::from_store(&store).unwrap();
    // At most 36 entries, and a turn takes at least one of them.
    for turn in 0.. {
        assert!(turn < 200, "the rebuild goes on for ever");
        match worker.step_once(&mut store, 10_000).0 {
            StepWorkerOutcome::Progressed { .. } => {}
            StepWorkerOutcome::Finished { .. } => break,
            other @ (StepWorkerOutcome::Idle
            | StepWorkerOutcome::Stalled { .. }
            | StepWorkerOutcome::AlreadyDone { .. }) => {
                panic!("a failed item stopped the chat: {other:?}")
            }
        }
    }
    check(&store);
}

/// S5 (`partb-structure.md`): Setting priority chat runs that chat FIRST; clearing priority
/// (`set_priority(vec![])`) resumes strict fair round-robin (1 chunk per chat per turn).
#[test]
fn s5_priority_chat_goes_first_and_deselect_resumes_round_robin() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("s5_prio.sqlite3");
    let chat_a = seed_aud(1);
    let chat_b = seed_aud(2);
    let mut store = open_disk_store(&db_path, 1);

    for (idx, &aud) in [chat_a, chat_b].iter().enumerate() {
        for j in 1..=4u64 {
            let mut ev = r_post((idx as u64) * 10 + j, 100 + j as i64, None);
            ev.chat = aud;
            r_accept(&mut store, ev);
        }
        store
            .start_chat_rebuild_version(aud, CURRENT_VIEW_VERSION)
            .unwrap();
    }

    let mut worker = RebuildWorker::from_store(&store).unwrap();
    let now = 10_000;

    // Prioritize chat_b -> first two chunks MUST both run chat_b!
    worker.set_priority(vec![chat_b]);
    let mut order = Vec::new();
    for _ in 0..2 {
        let (out, _) = worker.step_once(&mut store, now);
        match out {
            StepWorkerOutcome::Progressed { chat, .. }
            | StepWorkerOutcome::Finished { chat, .. } => order.push(chat),
            other @ (StepWorkerOutcome::Idle
            | StepWorkerOutcome::Stalled { .. }
            | StepWorkerOutcome::AlreadyDone { .. }) => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(order, vec![chat_b, chat_b]);

    // Clear priority -> MUST alternate fairly between chat_a and chat_b!
    worker.set_priority(vec![]);
    let mut rr = Vec::new();
    for _ in 0..4 {
        let (out, _) = worker.step_once(&mut store, now);
        match out {
            StepWorkerOutcome::Progressed { chat, .. }
            | StepWorkerOutcome::Finished { chat, .. } => rr.push(chat),
            other @ (StepWorkerOutcome::Idle
            | StepWorkerOutcome::Stalled { .. }
            | StepWorkerOutcome::AlreadyDone { .. }) => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(
        rr,
        vec![chat_a, chat_b, chat_a, chat_b],
        "clearing priority must resume fair 1-chunk round-robin"
    );
}

/// PINNED 16:40: While a chat rebuild walk is pending (`next <= old_nr <= cap`), a live replacement
/// moving `old_nr` past the cap retires its classification and projection credits.
#[test]
fn pinned_1640_live_replacement_advances_done_rows_inside_pending_walk() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("pinned_1640.sqlite3");
    let aud = seed_aud(1);
    let mut store = open_disk_store(&db_path, 1);

    for i in 1..=3u64 {
        r_accept(&mut store, r_post(i, 100 + i as i64, None));
    }
    store
        .start_chat_rebuild_version(aud, CURRENT_VIEW_VERSION)
        .unwrap();
    // Reading nr=1 earns both of its credits, because nothing else is in its item.
    RebuildWorker::from_store(&store)
        .unwrap()
        .step_once(&mut store, 0);
    let rs_before = store.chat_run_state(aud).unwrap().unwrap();
    assert_eq!(
        (
            rs_before.next,
            rs_before.cap,
            rs_before.done_rows,
            rs_before.total_rows
        ),
        (Some(2), 3, 2, 6)
    );

    // Live replacement of entry 2 (which sits inside [next=2 ..= cap=3]!) moves its nr past cap.
    let repl = r_post(2, 999, None);
    r_accept(&mut store, repl);
    let rs_after = store.chat_run_state(aud).unwrap().unwrap();
    assert_eq!(
        (rs_after.done_rows, rs_after.total_rows),
        (4, 6),
        "live replacement of unwalked nr=2 must release both credits"
    );
}

/// T3 (`core-tables.md`): Rows with invalid chat widths (`length(chat) != 32`, e.g. 0, 1, 31, 33
/// bytes) are purged from `items`/`item_texts`/`chats` on open/rebuild while staying preserved in
/// `entries` and reported by `store_damage_rows`, with valid 32-byte chats untouched.
#[test]
fn t3_invalid_chat_widths_purged_from_chats_and_items_stay_in_store_damage() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("t3_widths.sqlite3");
    let good_aud = seed_aud(1);
    {
        let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
        r_accept(&mut store, r_post(1, 100, None));
    }
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let author_b = encode(&AuthorId::Member(seed_member(1))).unwrap();
        let bad_chats: [&[u8]; 4] = [&[], &[0x01], &[0x02; 31], &[0x03; 33]];
        for (idx, bad) in bad_chats.iter().enumerate() {
            let nr = 10 + idx as i64;
            conn.execute(
                "INSERT INTO entries(chat, device, event, feature, item, mark, nr, first, author, stamp, record)
                 VALUES (?1, ?2, ?3, 1, ?6, 0, ?4, ?4, ?5, 100, ?7)",
                rusqlite::params![
                    number(&conn, bad),
                    number(&conn, seed_dev(1).as_bytes()),
                    seed_event(10 + idx as u64).as_bytes().as_slice(),
                    nr,
                    number(&conn, &author_b),
                    item_number(&conn, b"\x01"),
                    saying(&conn, bad, seed_dev(1), &[0]),
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO chats(chat, version, next, cap, done_rows, total_rows)
                 VALUES (?1, 5, NULL, 0, 0, 0)",
                [*bad],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO items(chat, feature, item, status, stamp, place, time, unread, count, changed, data, tie)
                 VALUES (?1, 1, ?3, 0, 100, 100, 100, 1, 1, ?2, X'a0', X'01')",
                rusqlite::params![number(&conn, bad), nr, item_number(&conn, b"\x01")],
            )
            .unwrap();
        }
    }

    let store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
    let snap = small_snapshot(&store);
    assert!(
        snap.chats.iter().all(|c| c.chat.len() == 32),
        "all invalid-width rows must be purged from chats"
    );
    assert!(
        snap.items.iter().all(|i| i.chat.len() == 32),
        "all invalid-width rows must be purged from items"
    );
    let damage = store.store_damage_rows().unwrap();
    assert_eq!(
        damage.len(),
        4,
        "all 4 invalid-width entries must remain in entries and appear in store_damage_rows"
    );
    assert!(snap_chat_item(&store, good_aud, r_message(1)).is_some());
}

/// The words for the person go by this answer (`refusal.rs` of the api).
#[test]
fn a_command_on_a_full_disk_says_so_and_saves_nothing() {
    let mut store = open_mem_store();
    let actor = CommandActor {
        author: AuthorId::Member(seed_member(1)),
        device: seed_dev(1),
        event_key: EventKey::of(&[1; 32]),
        action_id: "full".to_owned(),
    };
    let request = CommandRequest {
        chat: seed_aud(1),
        action_id: "full".to_owned(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: Some(seed_event(1)),
        command: ChatCommand::Post {
            label: Default::default(),
            requested_ms: Some(1_100),
            // More than the free part of any page.
            text: "x".repeat(20_000),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            poll: None,
        },
    };
    store.set_fault(StoreFault::DiskFull);
    let full = command(&mut store, &request, &actor, 1_100);
    assert_eq!(full, CommandOutcome::Refused(CommandRefusal::DiskFull));
    assert!(small_snapshot(&store).entries.is_empty());
    store.set_fault(StoreFault::None);
    let saved = command(&mut store, &request, &actor, 1_100);
    assert!(matches!(saved, CommandOutcome::Done { .. }), "{saved:?}");
}

/// S7 (`partb-structure.md`): `StoreFault::FailNextCommit` fails a REAL `T2` command transaction
/// right before commit (rolling back `entries`, `sent`, AND `drafts` atomically!), AND
/// `StoreFault::FailNextRebuildChunk` fails even an empty-finish rebuild chunk!
#[test]
fn s7_real_t2_store_fault_rolls_back_entry_sent_and_draft_and_empty_finish_chunk() {
    let mut store = open_mem_store();
    let aud = seed_aud(1);
    let actor = CommandActor {
        author: AuthorId::Member(seed_member(1)),
        device: seed_dev(1),
        event_key: EventKey::of(&[1; 32]),
        action_id: "aid-s7".to_owned(),
    };

    let req = CommandRequest {
        chat: aud,
        action_id: "aid-s7".to_owned(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: Some(seed_event(1)),
        command: ChatCommand::Post {
            label: Default::default(),
            requested_ms: Some(1_100),
            text: "should-roll-back".to_owned(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            poll: None,
        },
    };

    // The draft that this command would send.
    let draft = DraftRecord {
        feature: FeatureLabel::Chat,
        chat: aud,
        item: Vec::new(),
        action_id: "aid-s7".to_owned(),
        text: "unsent-draft".to_owned(),
        base_nr: 0,
        base_fp: Vec::new(),
    };
    store
        .save_drafts::<ChatFeature>(aud, &[(draft, req.clone())])
        .unwrap();
    assert!(store.load_drafts(FeatureLabel::Chat).unwrap().len() == 1);

    // Inject FailNextCommit on REAL `T2` command -> must refuse with StoreError AND roll back
    // entries, sent, AND draft deletion!
    store.set_fault(StoreFault::FailNextCommit("injected T2 failure".to_owned()));
    let out = command(&mut store, &req, &actor, 1_100);
    assert!(
        matches!(out, CommandOutcome::Refused(CommandRefusal::StoreError(ref s)) if s.contains("injected T2 failure")),
        "expected StoreError from FailNextCommit, got {out:?}"
    );
    let snap = small_snapshot(&store);
    assert!(
        snap.entries.is_empty(),
        "rolled-back T2 must insert 0 entries"
    );
    assert!(
        snap.sent.is_empty(),
        "rolled-back T2 must insert 0 sent rows"
    );
    assert!(
        store.load_drafts(FeatureLabel::Chat).unwrap().len() == 1,
        "rolled-back T2 must preserve draft!"
    );

    // Retry cleanly -> succeeds and clears draft!
    let ok = command(&mut store, &req, &actor, 1_101);
    assert!(matches!(
        ok,
        CommandOutcome::Done {
            replayed: false,
            ..
        }
    ));
    assert!(store.load_drafts(FeatureLabel::Chat).unwrap().is_empty());

    // Empty-finish rebuild chunk fault: chat with 0 entries starting rebuild MUST fail on FailNextRebuildChunk!
    let empty_aud = seed_aud(9);
    store
        .start_chat_rebuild_version(empty_aud, CURRENT_VIEW_VERSION)
        .unwrap();
    store.set_fault(StoreFault::FailNextRebuildChunk(
        "injected empty-finish".to_owned(),
    ));
    let mut worker = RebuildWorker::from_store(&store).unwrap();
    let now = 0;
    let StepWorkerOutcome::Stalled { error, .. } = worker.step_once(&mut store, now).0 else {
        panic!("FailNextRebuildChunk MUST fire on empty-finish path");
    };
    assert!(error.contains("injected empty-finish"));
    // Chat must still be pending and finish cleanly on next call!
    assert!(store.pending_rebuild_chats().unwrap().contains(&empty_aud));
    let now = worker.next_due_ms().unwrap();
    let (fin, _) = worker.step_once(&mut store, now);
    assert!(matches!(fin, StepWorkerOutcome::Finished { .. }));
}

/// The cursor bounds returned rows and reports exact totals + truncation flags.
#[test]
fn observe_snapshot_paged_bounds_rows_and_reports_exact_totals() {
    let mut store = open_mem_store();
    for i in 1..=25u64 {
        r_accept(&mut store, r_post(i, 1_000 + i as i64, None));
    }
    let paged = lalia_core::snapshot(&store, None)
        .unwrap()
        .next_page_with_limits(5, 7)
        .unwrap()
        .unwrap();
    assert_eq!(paged.entries.len(), 5);
    assert_eq!(paged.entry_count, 25);
    assert!(paged.entries_truncated);
    assert_eq!(paged.items.len(), 7);
    assert_eq!(paged.item_count, 25);
    assert!(paged.items_truncated);

    let full = small_snapshot(&store);
    assert_eq!(DEFAULT_SNAPSHOT_ROW_LIMIT, 10_000);
    assert_eq!(full.entries.len(), 25);
    assert_eq!(full.entry_count, 25);
    assert!(!full.entries_truncated);
    assert_eq!(full.items.len(), 25);
    assert_eq!(full.item_count, 25);
    assert!(!full.items_truncated);
}

/// Bounded window pagination uses SQLite row-value seek `(place, is_damage, tie) < (?3, ?4, ?5)`
/// on `idx_items_window` and paginates 120 equal-place items with zero drops or duplicates.
#[test]
fn window_row_value_seek_equal_place_uses_index_and_paginates_exact() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("row_value_seek.sqlite3");
    let aud = seed_aud(1);
    let mut store = open_disk_store(&db_path, REBUILD_CHUNK_SIZE);
    let events: Vec<_> = (1..=120u64).map(|i| r_post(i, 5_000, None)).collect();
    accept(&mut store, events);

    // Verify EXPLAIN QUERY PLAN uses `idx_items_window` with row-value seek (no TEMP B-TREE)!
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let plan: String = conn
        .query_row(
            "EXPLAIN QUERY PLAN
             SELECT i.is_damage, i.item FROM items i
             WHERE i.chat=(SELECT short FROM names WHERE id=?1) AND i.feature = ?2
               AND (i.place, i.is_damage, i.tie) < (?3, ?4, ?5)
             ORDER BY i.place DESC, i.is_damage DESC, i.tie DESC LIMIT 50",
            rusqlite::params![
                aud.as_bytes().as_slice(),
                i64::from(FeatureLabel::Chat.to_tag()),
                5_000i64,
                0i64,
                chat_item_key(r_message(60)).as_slice(),
            ],
            |r| r.get::<_, String>(3),
        )
        .unwrap();
    assert!(
        plan.contains("idx_items_window") && !plan.contains("TEMP B-TREE"),
        "expected indexed row-value seek on idx_items_window, got plan: {plan}"
    );

    // Walk all 120 equal-place items in pages of 50 -> exact 120 unique items!
    let mut cursor = None;
    let mut seen: Vec<Vec<u8>> = Vec::new();
    loop {
        let page = store
            .window::<ChatFeature>(aud, cursor.as_ref(), 50)
            .unwrap();
        for row in page.rows {
            match row {
                WindowRow::Item { item_key, .. } => seen.push(item_key),
                WindowRow::NotShown { .. } => panic!("unexpected damaged row"),
            }
        }
        if !page.has_more {
            break;
        }
        cursor = page.older_cursor;
        assert!(cursor.is_some());
    }
    assert_eq!(seen.len(), 120);
    let unique: std::collections::BTreeSet<_> = seen.iter().collect();
    assert_eq!(unique.len(), 120);
}

/// Reading far back costs what reading the newest rows costs, and a long chat
/// costs what a short one does. The app reads its window after each change.
#[test]
fn a_change_with_its_window_costs_the_same_everywhere() {
    let aud = seed_aud(1);
    let mut costs = Vec::new();
    // The directory for sync splits once in a thousand records, wherever they
    // stand. No split falls into these changes.
    for posts in [200u64, 1_900] {
        let mut store = open_mem_store();
        accept(
            &mut store,
            (1..=posts)
                .map(|n| r_post(n, n as i64 * 1_000, None))
                .collect(),
        );
        for middle in [posts / 10, posts / 2] {
            for (deleted, far_back) in [(middle, true), (middle + 1, false)] {
                let mut withdraw = r_post(posts + deleted, posts as i64 * 1_000 + 1, None);
                withdraw.payload = encode(&ChatPayload::Withdraw {
                    posted_time_ms: posts as i64 * 1_000 + 1,
                    target: r_message(deleted),
                })
                .unwrap();
                let at = WindowCursor {
                    place: middle as i64 * 1_000,
                    damage: false,
                    tie: Vec::new(),
                };
                let newest = store.window::<ChatFeature>(aud, None, 50).unwrap();
                let older = newest.older_cursor.unwrap();
                let parts = if far_back {
                    [WindowPart::Before(&at), WindowPart::From(&at)]
                } else {
                    [WindowPart::Newest, WindowPart::Before(&older)]
                };
                store.start_live_measurement().unwrap();
                accept(&mut store, vec![withdraw]);
                for part in parts {
                    let worker = RebuildWorker::default();
                    let page = store
                        .window_with_worker::<ChatFeature>(aud, &worker, None, part, 15, None)
                        .unwrap();
                    assert_eq!(page.rows.len(), 15);
                }
                let work = store.finish_live_measurement().unwrap();
                costs.push((work.total_vm_steps, work.rows));
            }
        }
    }
    let steps = costs.iter().map(|(steps, _)| *steps);
    let (least, most) = (steps.clone().min().unwrap(), steps.max().unwrap());
    assert!(most * 100 <= least * 105, "{costs:?}");
    // A page also reads the messages near it that were taken back, which are
    // more each time. So a place is compared with the same one of the long chat.
    let (short, long) = costs.split_at(costs.len() / 2);
    let rows = |costs: &[(u64, u64)]| costs.iter().map(|(_, rows)| *rows).collect::<Vec<_>>();
    assert_eq!(rows(short), rows(long), "{costs:?}");
}

/// `#367` Pin #1: ONE home for progress (`chats` table):
/// - `StalledRun` does NOT freeze `(done, total)`: `chat_state` reads live `(done_rows, total_rows)`
///   even while `STALLED`.
/// - Live `RECEIVE` replacing a pending unknown entry into an orphan `On` (0 visible item changes!)
///   advances `done_rows` (`0/2 -> 2/2`) AND inserts the chat into `visible_changed_chats` for wake!
#[test]
fn pin1_stalled_chat_reads_live_progress_and_emits_wake_on_done_rows_advance() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("pin1_stalled_progress.sqlite3");
    let aud = seed_aud(1);
    let mut store = open_disk_store(&db_path, 1);

    // One forward-unknown entry earns two credits when retired.
    let unknown_ev = AcceptedInput {
        chat: aud,
        device: seed_dev(1),
        event_id: seed_event(1),
        author: AuthorId::Member(seed_member(1)),
        signed_time_ms: None,
        payload: vec![0xa1, 0x00, 0x18, 0x63], // CBOR map {0: 99} -> ChatPayload::Unknown (forward-unknown)
    };
    r_accept(&mut store, unknown_ev);
    store
        .start_chat_rebuild_version(aud, CURRENT_VIEW_VERSION)
        .unwrap();

    // Stall the chat at `0 / 2` via `StoreFault::FailNextRebuildChunk`.
    let mut worker = RebuildWorker::from_store(&store).unwrap();
    let now = 10_000;
    store.set_fault(StoreFault::FailNextRebuildChunk("disk busy".to_owned()));
    let (st_out, _) = worker.step_once(&mut store, now);
    assert!(matches!(st_out, StepWorkerOutcome::Stalled { chat, .. } if chat == aud));
    let (st0, _) = worker.chat_state(&store, aud).unwrap();
    assert!(
        matches!(
            st0,
            ChatStatus::Stalled {
                done: 0,
                total: 2,
                ..
            }
        ),
        "expected Stalled 0/2, got {st0:?}"
    );

    // Live RECEIVE replaces ev 1 (`unknown X`) with an orphan `Edit` targeting missing item m99
    // (0 visible items created/modified!), advancing `chats.done_rows` from 0 -> 2!
    let orphan_edit = AcceptedInput {
        chat: aud,
        device: seed_dev(1),
        event_id: seed_event(1),
        author: AuthorId::Member(seed_member(1)),
        signed_time_ms: None,
        payload: encode(&ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: 200,
            target: r_message(99),
            text: "orphan-edit".to_owned(),
            link_preview: None,
            origin: None,
        })
        .unwrap(),
    };
    let commit = accept(&mut store, vec![orphan_edit]);
    assert!(
        commit.visible_changed_chats.contains(&aud),
        "live RECEIVE advancing done_rows during STALLED must emit wake even with 0 visible item changes"
    );

    // `worker.chat_state` must report both credits immediately while still stalled.
    let (st1, _) = worker.chat_state(&store, aud).unwrap();
    assert!(
        matches!(
            st1,
            ChatStatus::Stalled {
                done: 2,
                total: 2,
                ..
            }
        ),
        "Stalled chat_state MUST read live progress 2/2 from chats table, got {st1:?}"
    );
}

/// `#367` Pin #2 (`core-tables.md` PINNED 19:00): R9 read-time verification failure NEVER converts
/// saved items into `WindowRow::NotShown`; it returns `WindowReadError::StoreIntegrity` and records
/// the damaged row in global `store_damage_rows()`.
#[test]
fn pin2_window_r9_integrity_failure_returns_typed_error_and_records_store_damage() {
    use lalia_contract::WindowReadError;
    use lalia_core::WindowVerifyCtx;
    use lalia_proto::ids::NetworkId;
    use lalia_proto::wire::{EnvelopeFields, SignedEnvelope};

    let dir = tempdir().unwrap();
    let path = dir.path().join("pin2.sqlite3");
    let aud = seed_aud(1);
    let mut store = open_disk_store(&path, REBUILD_CHUNK_SIZE);
    r_accept(&mut store, r_post(1, 1_000, None));
    let read = |store: &CoreStore| {
        store.window_with_worker::<ChatFeature>(
            aud,
            &RebuildWorker::default(),
            None,
            WindowPart::Newest,
            10,
            Some(WindowVerifyCtx {
                network_id: NetworkId::from_bytes([7; 32]),
                show_damaged: false,
            }),
        )
    };
    let refused = |store: &CoreStore, reason: &str| {
        let err = read(store).expect_err(reason);
        assert!(
            matches!(err, WindowReadError::StoreIntegrity(ref rows) if rows.len() == 1),
            "expected StoreIntegrity(1 row), got {err:?}"
        );
        let global = store.store_damage_rows().unwrap();
        assert_eq!(global.len(), 1);
        assert_eq!(global[0].chat_raw.as_slice(), aud.as_bytes());
        assert_eq!(global[0].reason, reason);
    };
    assert_eq!(read(&store).unwrap().rows.len(), 1);

    // Another signature under the old id is noticed. Under an id that goes
    // with it, nothing notices: reading trusts what arrival has checked.
    let id = r_message(1);
    let saved = store.load_accepted_envelope(aud, id.device, id.event_id);
    let good: SignedEnvelope = decode(&saved.unwrap().unwrap()).unwrap();
    let mut signature = good.signature.to_vec();
    signature[0] ^= 1;
    let bad = SignedEnvelope::from_fields(EnvelopeFields {
        signer: good.signer,
        domain: good.domain.clone(),
        payload: good.payload.to_vec().into(),
        signature: <[u8; 64]>::try_from(signature).unwrap().into(),
    })
    .unwrap();
    let hash = lalia_proto::seal::entry_envelope_hash(&bad);
    let change = |sql, hash: &[u8], raw: &[u8]| {
        let conn = rusqlite::Connection::open(&path).unwrap();
        let place = (number(&conn, aud.as_bytes()), id.event_id.as_bytes());
        let rows = conn.execute(sql, rusqlite::params![hash, raw, place.0, place.1]);
        assert_eq!(rows.unwrap(), 1);
    };
    let old = lalia_proto::seal::entry_envelope_hash(&good);
    const RECORD: &str =
        "UPDATE sync_records SET id=?1, raw=?2, proof=NULL, body=NULL WHERE a=?3 AND event=?4";
    drop(store);
    change(RECORD, old.as_bytes(), bad.as_bytes());
    let store = open_disk_store(&path, REBUILD_CHUNK_SIZE);
    refused(&store, "missing or invalid signed envelope");
    drop(store);
    change(RECORD, hash.as_bytes(), bad.as_bytes());
    let store = open_disk_store(&path, REBUILD_CHUNK_SIZE);
    assert_eq!(read(&store).unwrap().rows.len(), 1);
}

/// Settings that the app cannot read stay when it saves others.
#[test]
fn unreadable_app_settings_are_kept() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.db");
    let mut store = open_disk_store(&path, 8);
    // Meeting the same peer updates local metadata at most daily unless
    // its declaration changes or the clock goes back. Keep unknown pairs.
    use lalia_proto::link::Capabilities;
    let peer = seed_dev(2);
    let list = Capabilities::decode(&[0x82, 0x82, 3, 1, 0x82, 0x18, 99, 2]).unwrap();
    assert_eq!(store.last_hello(peer).unwrap(), None);
    store.remember_hello(peer, 1, Some(&list)).unwrap();
    store.remember_hello(peer, 86_400_001, Some(&list)).unwrap();
    assert_eq!(
        store.last_hello(peer).unwrap(),
        Some((1, Some(list.clone())))
    );
    store.remember_hello(peer, 86_400_002, Some(&list)).unwrap();
    assert_eq!(store.load_app_settings().unwrap(), None);
    for (settings, keep_old) in [
        (&b"first"[..], false),
        (b"\xff", false),
        (b"\xfe", true),
        (b"last", true),
    ] {
        store.save_app_settings(settings, keep_old).unwrap();
    }
    drop(store);
    let mut store = open_disk_store(&path, 8);
    assert_eq!(store.load_app_settings().unwrap().unwrap(), b"last");
    assert_eq!(
        store.last_hello(peer).unwrap(),
        Some((86_400_002, Some(list.clone())))
    );
    store.remember_hello(peer, 86_400_001, Some(&list)).unwrap();
    assert_eq!(
        store.last_hello(peer).unwrap(),
        Some((86_400_001, Some(list)))
    );
    store.remember_hello(peer, 86_400_003, None).unwrap();
    drop(store);
    let store = open_disk_store(&path, 8);
    assert_eq!(store.last_hello(peer).unwrap(), Some((86_400_003, None)));
    drop(store);
    let db = rusqlite::Connection::open(&path).unwrap();
    let kept: Vec<Vec<u8>> = db
        .prepare("SELECT v FROM meta WHERE k GLOB 'app_settings_unread_*' ORDER BY k")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(kept, [b"\xff", b"\xfe"]);
}

/// Another feature can mark its items as unread as well. They count, but
/// whoever asks for the messages gets only those, whatever the others hold.
#[test]
fn unread_items_are_read_one_feature_at_a_time() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("unread.sqlite3");
    let chat = seed_aud(1);
    r_accept(&mut open_disk_store(&path, 1000), r_post(2, 100, None));
    let conn = rusqlite::Connection::open(&path).unwrap();
    let item = item_number(&conn, &chat_item_key(r_message(2)));
    let copied = conn.execute(
        "INSERT INTO items(chat, feature, item, status, stamp, place, time, unread, count,
                           changed, data, primary_device, primary_event, create_nr, tie)
         SELECT chat, ?1, ?2, 0, stamp, stamp, stamp, nr+1, ifnull(count,stamp),
                nr, X'ff', device, event, nr, X'01' FROM entries",
        rusqlite::params![FeatureLabel::Calendar.to_tag(), item],
    );
    assert_eq!(copied.unwrap(), 1);
    let entry = conn.execute(
        "INSERT INTO entries(chat, device, event, feature, item, nr, first, author, stamp, record)
         SELECT chat, device, event, ?1, ?2, nr+1, nr+1, author, stamp, record FROM entries",
        rusqlite::params![FeatureLabel::Calendar.to_tag(), item],
    );
    assert_eq!(entry.unwrap(), 1);
    drop(conn);

    let store = open_disk_store(&path, 1000);
    let read = |feature| {
        let mut data = Vec::new();
        let each = |row: lalia_core::UnreadRow<'_>| {
            data.push(row.data.to_vec());
            Ok(())
        };
        store.unread_above(chat, feature, 0, each).unwrap();
        data
    };
    assert_eq!(read(FeatureLabel::Calendar), [[0xff]]);
    let [post] = &read(FeatureLabel::Chat)[..] else {
        panic!("not only the message");
    };
    assert!(decode::<ChatItemData>(post).is_ok());
}
