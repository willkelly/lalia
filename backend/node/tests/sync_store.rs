//! Step 3c, part 1. Drive only staged commits, ordinary reads and the
//! existing transaction fault seam. No direct database writes.
#[path = "support/saved_bulk.rs"]
pub mod bulk;
#[path = "support/chat_command.rs"]
mod chat_command;
#[path = "support/sync_commands.rs"]
mod commands;
#[path = "support/sync_directory.rs"]
mod directory;
#[path = "support/sync_erase.rs"]
mod erase;
#[path = "support/sync_evidence.rs"]
#[allow(dead_code)]
mod evidence;
#[path = "support/sync_history.rs"]
mod history;
#[path = "support/sync_membership.rs"]
mod membership;
#[path = "support/sync_order.rs"]
mod order;
#[path = "support/sync_page_twin.rs"]
mod page_twin;
#[path = "support/sync_preparing.rs"]
mod preparing;
#[path = "support/saved_profile.rs"]
pub mod profile;
#[path = "support/sync_reads.rs"]
mod reads;
#[path = "support/saved_walk.rs"]
pub mod rebuild;
#[path = "support/saved_timing.rs"]
pub mod timing;
#[path = "support/sync_versions.rs"]
mod versions;
#[path = "support/saved_window.rs"]
mod window;
#[path = "support/writer_names.rs"]
mod writer_names;

use evidence::Trace;
use history::FixedShares;
use std::collections::VecDeque;

use lalia_core::observe::LiveWork;
use lalia_core::sync::{Action, Config, Damaged, Incoming, Limits, Plaintext, Status, Target};
use lalia_core::{
    CommitError, CoreConfig, CoreSnapshot, CoreStore, RebuildWorker, SnapshotVersion,
    StepWorkerOutcome, StoreFault, TxPlan, WindowVerifyCtx, snapshot,
};
use lalia_node::search::{End, Pace, Place, Search, Words};
use lalia_node::{
    AcceptedInput, ChatFeature, ItemRowView, WindowPart, WindowRow, builtin_features,
};
use lalia_proto::chat::{AuthorId, ChatPayload};
use lalia_proto::ids::{AudienceId, EntryHash};
use lalia_proto::sender_keys::SenderKeyState;
use lalia_proto::sync::{Outcome, Range, Session, Set};
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel, sign_encrypted_entry};
use lalia_proto::trust::Event;
use lalia_proto::wire::{SignedEnvelope, decode, encode};
use lalia_test_fixtures::{DiskCorruption, SyncPart, apply_disk_corruption};
use order::{Rank, check_directory, check_range};
use profile::{common::*, network, roster};

const K: usize = 1000;
/// What was measured, and 5 percent. The text of these messages is short. What
/// a store takes without messages is not in it.
const MESSAGE_BYTES: usize = 414;
/// All that the first reaction to an old message reads.
const REACTION_ROWS: u64 = 30;

fn config() -> Config {
    Config {
        network: network(),
        service: seed_dev(250),
        local: seed_dev(1),
        limits: Limits::default(),
    }
}

fn session(chat: AudienceId) -> Session {
    Session {
        peer: seed_dev(2),
        audience: chat,
        start: [7; 16],
        counter: 1,
    }
}

fn open(core: CoreConfig) -> CoreStore {
    let mut store = CoreStore::open(core, config()).unwrap();
    store.set_local_author(Some(AuthorId::Member(seed_member(1))));
    store
}

fn small_snapshot(store: &CoreStore) -> CoreSnapshot {
    let mut cursor = snapshot(store, None).unwrap();
    let answer = cursor.next_page(K).unwrap().unwrap();
    assert!(cursor.next_page(K).unwrap().is_none());
    answer
}

fn action(action: Action) -> TxPlan {
    TxPlan {
        sync: Some(action),
        ..Default::default()
    }
}

fn corrupt(core: &CoreConfig, fault: DiskCorruption) {
    let path = core.path.as_deref().unwrap();
    assert_eq!(apply_disk_corruption(path, fault.clone()).unwrap(), 1);
    // SQLite counts matched UPDATE rows even if the value did not change.
    // Every new fixture must reject a second application.
    let error = apply_disk_corruption(path, fault).unwrap_err();
    assert!(
        error.to_string().contains("expected 1 rows, changed 0"),
        "{error:?}"
    );
}

// Compare the whole closed image, including the presence and contents of
// any journal. Each persistent test owns a separate temporary directory.
/// Whoever closes a damaged store leaves its WAL alone. If there was none, that
/// is an empty one with its index, which hold nothing.
fn closed_files(core: &CoreConfig) -> std::collections::BTreeMap<std::ffi::OsString, Vec<u8>> {
    let parent = core.path.as_ref().unwrap().parent().unwrap();
    std::fs::read_dir(parent)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), std::fs::read(entry.path()).unwrap())
        })
        .filter(|(name, bytes)| {
            let name = name.to_str().unwrap();
            !name.ends_with("-shm") && !(name.ends_with("-wal") && bytes.is_empty())
        })
        .collect()
}

fn trust(store: &CoreStore, roster: SignedEnvelope) -> TxPlan {
    let staged = store.sync().unwrap().stage(Event::Roster(roster)).unwrap();
    action(Action::Trust {
        staged,
        origin: None,
    })
}

fn prepare(
    store: &mut CoreStore,
    chats: &[AudienceId],
    install: bool,
) -> (bulk::Writers, FixedShares) {
    let (writers, _, mut plan) = bulk::prepare(chats, 2);
    let db = store.sync().unwrap();
    plan.sync = trust(store, roster(chats, 1, |_| false)).sync;
    if install {
        plan.key_base = Some(db.key_base());
    } else {
        plan.key_book = None;
    }
    let committed = store.commit_tx_plan(&plan).unwrap();
    assert!(committed.sync.authority.is_some());
    assert!(committed.sync.work);
    for &chat in chats {
        let sender = seed_dev(2);
        let key = writers[&sender].keys.current_outbound_key_id(chat).unwrap();
        assert_eq!(
            store.sync().unwrap().installed(chat, sender, key).unwrap(),
            install
        );
    }
    (
        writers,
        FixedShares::new(store, chats, &[1, 2], plan.key_book.as_ref()),
    )
}

fn record_id(env: &SignedEnvelope) -> EntryHash {
    let mut bytes = u64::try_from(env.domain.len())
        .unwrap()
        .to_be_bytes()
        .to_vec();
    bytes.extend_from_slice(env.domain.as_bytes());
    bytes.extend_from_slice(env.signer.as_bytes());
    bytes.extend_from_slice(env.signature.as_ref());
    bytes.extend(u64::try_from(env.payload.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&env.payload);
    blake3::derive_key("lalia/entry-envelope-hash/v1", &bytes).into()
}

#[derive(Clone)]
struct Post {
    input: AcceptedInput,
    envelope: SignedEnvelope,
    rank: Rank,
    sequence: u64,
    unavailable: bool,
}

impl Post {
    fn new(
        writers: &bulk::Writers,
        chat: AudienceId,
        event: u64,
        sequence: u64,
        stamp: i64,
    ) -> Self {
        let payload = ChatPayload::Post {
            label: Default::default(),
            posted_time_ms: stamp,
            text: format!("post {sequence}"),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            origin: None,
            sent_ms: None,
            count: Some(lalia_proto::chat::Count { now: 1, prev: 0 }),
            poll: None,
        };
        Self::signed(
            writers,
            AcceptedInput {
                chat,
                device: seed_dev(2),
                event_id: seed_event(event),
                author: AuthorId::Member(seed_member(2)),
                signed_time_ms: Some(stamp),
                payload: encode(&payload).unwrap(),
            },
            sequence,
        )
    }

    fn signed(writers: &bulk::Writers, input: AcceptedInput, sequence: u64) -> Self {
        let writer = &writers[&input.device];
        let legacy = writer.entry(FeatureLabel::Chat, &input, sequence);
        let mut body: EncryptedEntryBody = decode(&legacy.envelope.payload).unwrap();
        body.hour = Some(input.signed_time_ms.unwrap().div_euclid(3_600_000));
        let envelope = sign_encrypted_entry(&writer.signer, &body).unwrap();
        let rank = (body.hour, *record_id(&envelope).as_bytes());
        Self {
            input,
            envelope,
            rank,
            sequence,
            unavailable: false,
        }
    }

    fn id(&self) -> EntryHash {
        self.rank.1.into()
    }

    fn version(&self) -> SnapshotVersion {
        SnapshotVersion::Entry {
            author_seq: Some(self.sequence),
            entry_hash: self.id(),
        }
    }

    fn receive(&self, installed: bool) -> TxPlan {
        let plaintext = if installed {
            self.opened()
        } else {
            Plaintext::KeyMissing
        };
        TxPlan {
            sync: Some(Action::Record {
                audience: self.input.chat,
                records: vec![Incoming {
                    envelope: self.envelope.clone(),
                    plaintext: Some(plaintext),
                }],
                origin: Some(session(self.input.chat)),
            }),
            ..Default::default()
        }
    }

    fn opened(&self) -> Plaintext {
        if self.unavailable {
            Plaintext::Unavailable
        } else {
            Plaintext::Opened(self.input.payload.clone())
        }
    }

    fn damage(&self) -> TxPlan {
        TxPlan {
            sync: Some(Action::Damage(Damaged {
                audience: self.input.chat,
                target: Target::Record(self.rank.1.into()),
                raw_hash: *blake3::hash(self.envelope.as_bytes()).as_bytes(),
            })),
            ..Default::default()
        }
    }
}

#[derive(Default)]
struct Measurements {
    calls: u64,
    rows: u64,
    peak_rows: u64,
    steps: u64,
    max: u64,
}

impl Measurements {
    fn record(&mut self, work: LiveWork) {
        assert!(work.max_statement_rows <= 1000, "{work:?}");
        assert!(
            (1..=64_000).contains(&work.max_statement_vm_steps),
            "{work:?}"
        );
        self.calls += 1;
        self.rows += work.rows;
        self.peak_rows = self.peak_rows.max(work.max_statement_rows);
        self.steps += work.total_vm_steps;
        self.max = self.max.max(work.max_statement_vm_steps);
    }

    fn report(&self, operation: &str) {
        assert!(self.calls > 0);
        eprintln!(
            "3c-sql {operation} calls={} rows={} steps={} max_statement_steps={} max_statement_rows={}",
            self.calls, self.rows, self.steps, self.max, self.peak_rows
        );
    }
}

fn check_rows(store: &CoreStore, posts: &[Post], limit: usize) {
    let mut cursor = snapshot(store, None).unwrap();
    let mut opening = Measurements::default();
    opening.record(cursor.opening_work());
    opening.report("snapshot-open");
    let mut work = Measurements::default();
    let mut items = 0;
    for expected in posts.chunks(limit) {
        cursor.start_live_measurement().unwrap();
        let page = cursor.next_page(limit).unwrap().unwrap();
        work.record(cursor.finish_live_measurement().unwrap());
        assert_eq!(page.entry_count, posts.len());
        assert_eq!(page.accepted_entry_count, posts.len());
        assert_eq!(page.item_count, posts.len());
        assert_eq!(page.entries.len(), expected.len());
        assert_eq!(page.items.len(), expected.len());
        for (row, post) in page.entries.iter().zip(expected) {
            items += 1;
            assert_eq!(row.nr, items);
            assert_eq!(row.mark, 0);
            assert_eq!(row.event, post.input.event_id.as_bytes());
            assert_eq!(row.device, post.input.device.as_bytes());
            assert_eq!(row.chat, post.input.chat.as_bytes());
            assert_eq!(row.payload, post.input.payload);
            assert_eq!(row.stamp, post.input.signed_time_ms);
            assert_eq!(row.version, post.version());
        }
    }
    assert!(cursor.next_page(limit).unwrap().is_none());
    work.report("snapshot");
}

fn checked_signatures(store: &CoreStore) -> usize {
    let shown = format!("{:?}", store.sync().unwrap().trust().signatures());
    let count = shown.strip_prefix("Signatures(").unwrap();
    count.strip_suffix(')').unwrap().parse().unwrap()
}

/// The first messages are all of one millisecond, more than two pages of them.
fn time(n: i64) -> i64 {
    n.max(120)
}

fn check_windows(store: &CoreStore, chat: AudienceId, count: usize) {
    let mut work = Measurements::default();
    let page = window::pages(count, 50, |before, limit| {
        store.start_live_measurement().unwrap();
        let page = store
            .window_with_worker::<ChatFeature>(
                chat,
                &RebuildWorker::default(),
                None,
                before.map_or(WindowPart::Newest, WindowPart::Before),
                limit,
                Some(WindowVerifyCtx {
                    network_id: network(),
                    show_damaged: false,
                }),
            )
            .unwrap();
        work.record(store.finish_live_measurement().unwrap());
        page
    });
    assert!(!page.has_more);
    assert_eq!(page.rows.len(), count);
    for (i, row) in (1i64..).zip(page.rows) {
        let WindowRow::Item {
            view: ItemRowView { stamp, text, .. },
            delivered,
            can_erase,
            ..
        } = row
        else {
            panic!("unexpected damage")
        };
        assert_eq!(stamp, time(i));
        assert_eq!(text, Some(format!("post {i}")));
        assert!(!delivered);
        assert!(!can_erase);
    }
    work.report("verified-window");
}

/// What each frame asks about an open chat: the numbers beside it and its
/// newest page. And one step of a search.
fn frame_steps(store: &CoreStore, chat: AudienceId) -> [u64; 3] {
    let worker = RebuildWorker::default();
    let (_, summary) = order::measured(store, || worker.chat_summary(store, chat).unwrap());
    let (_, page) = order::measured(store, || {
        store.window::<ChatFeature>(chat, None, 50).unwrap()
    });
    let (newest, seek) = order::measured(store, || store.newest_message(chat).unwrap());
    assert!(newest.is_some());
    assert!(seek.total_vm_steps < 200, "{seek:?}");
    let pace = Pace {
        none: 256,
        ..Pace::default()
    };
    let mut search = Search::new(Words::new("nowhere"), Place::Both, [chat]);
    let mut reader = store.search_source(network()).unwrap().open().unwrap();
    let ((hits, end), step) = reader
        .measured(|reader| reader.answer::<ChatFeature>(&mut search, pace, || true))
        .unwrap();
    assert!(hits.is_empty() && matches!(end, End::More), "{end:?}");
    assert_eq!((search.checked, search.unreadable), (256, 0));
    [summary, page, step].map(|work| work.total_vm_steps)
}

/// Also if many were written in the same millisecond, as by a bridge.
#[test]
fn the_newest_message_is_one_seek_among_equals() {
    let mut store = open(CoreConfig::memory(builtin_features()));
    let chat = seed_aud(1);
    let (writers, _shares) = prepare(&mut store, &[chat], true);
    for n in 1..=300 {
        let post = Post::new(&writers, chat, n, n, time(1));
        store.commit_tx_plan(&post.receive(true)).unwrap();
    }
    let page = store.window::<ChatFeature>(chat, None, 1).unwrap();
    let Some(lalia_contract::WindowRow::Item { place, .. }) = page.rows.first() else {
        panic!("no message: {page:?}");
    };
    let (newest, seek) = order::measured(&store, || store.newest_message(chat).unwrap());
    assert_eq!(newest, Some(*place));
    assert!(seek.total_vm_steps < 200, "{seek:?}");
}

#[test]
fn populated_view_preserves_pages_and_bounded_work_through_rebuild() {
    let mut trace = Trace::default();
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("chat.sqlite"), builtin_features());
    let mut store = open(core.clone());
    let chat = seed_aud(1);
    let (writers, shares) = prepare(&mut store, &[chat], true);
    let posts: Vec<_> = (1..=2_001)
        .map(|n| Post::new(&writers, chat, n, n, time(i64::try_from(n).unwrap())))
        .collect();
    let mut work = Measurements::default();
    // The dearest of the last messages, and what a frame asks for.
    let mut recent = VecDeque::new();
    let mut costs = Vec::new();
    for (nr, post) in (1i64..).zip(&posts) {
        let plan = post.receive(true);
        store.start_live_measurement().unwrap();
        let result = store.commit_tx_plan(&plan).unwrap();
        let steps = store.finish_live_measurement().unwrap();
        recent.push_back(steps.total_vm_steps);
        if recent.len() > 50 {
            recent.pop_front();
        }
        work.record(steps);
        if nr == 1_000 || nr == 2_000 {
            costs.push((*recent.iter().max().unwrap(), frame_steps(&store, chat)));
        }
        shares.check(&store);
        assert_eq!(result.sync.outcomes, [Outcome::Stored]);
        assert_eq!(
            result.assigned_nrs,
            [(chat, post.input.device, post.input.event_id, nr)]
        );
    }
    work.report("admit");
    // Twice the messages, and no list is walked further (long-history.md, 5b).
    let [(message, frame), (later, longer)] = costs[..] else {
        panic!("two lengths")
    };
    assert_eq!(
        frame, longer,
        "the number, a page and a step of a search in a longer chat"
    );
    assert!(
        later <= message + message / 5,
        "{message} steps, then {later}"
    );
    let populated = |store: &CoreStore| {
        shares.check(store);
        let (max_nr, work) = order::measured(store, || store.max_nr().unwrap());
        assert_eq!(max_nr, i64::try_from(posts.len()).unwrap());
        assert_eq!(work.rows, 1);
    };
    populated(&store);
    check_rows(&store, &posts, K);
    populated(&store);
    trace.same("view", "populated", "boundedSnapshot");
    check_windows(&store, chat, posts.len());
    populated(&store);
    trace.same("view", "populated", "boundedWindow");
    let version = store.view_version();
    store.start_live_measurement().unwrap();
    let run = store.start_chat_rebuild_version(chat, version).unwrap();
    let mut begin = Measurements::default();
    begin.record(store.finish_live_measurement().unwrap());
    shares.check(&store);
    begin.report("start-rebuild");
    assert_eq!(run.total_rows, 4_002);
    drop(store);
    // A million messages are a normal history, so every byte of a row counts.
    // Each table and index has a page of its own also without a message.
    let size = |dir: &tempfile::TempDir| {
        let file = std::fs::metadata(dir.path().join("chat.sqlite")).unwrap();
        usize::try_from(file.len()).unwrap()
    };
    let fresh = tempfile::tempdir().unwrap();
    let path = fresh.path().join("chat.sqlite");
    let mut without = open(CoreConfig::persistent(path, builtin_features()));
    prepare(&mut without, &[chat], true);
    drop(without);
    let without = size(&fresh);
    println!("bytes in a store without messages: {without}");
    let bytes = (size(&dir) - without) / posts.len();
    println!("bytes in the store per message: {bytes}");
    assert!(bytes <= MESSAGE_BYTES, "{bytes} bytes per message");
    let mut store = open(core);
    let mut worker = RebuildWorker::from_store(&store).unwrap();
    let now = 0;
    let mut chunks = Measurements::default();
    let n = posts.len();
    let plan = (0..=n / K)
        .map(|i| rebuild::classify(K.min(n - i * K), 0))
        .collect::<Vec<_>>();
    let mut classified = 0;
    let written = store.changes();
    for (index, turn) in plan.iter().enumerate() {
        populated(&store);
        store.start_live_measurement().unwrap();
        let (step, promoted) = worker.step_once(&mut store, now);
        chunks.record(store.finish_live_measurement().unwrap());
        assert!(promoted.is_empty());
        let last = index + 1 == plan.len();
        let expected = if last {
            StepWorkerOutcome::Finished {
                chat,
                skipped_bad_entries: 0,
            }
        } else {
            StepWorkerOutcome::Progressed {
                chat,
                skipped_bad_entries: 0,
            }
        };
        assert_eq!(step, expected);
        turn.check(&worker.observation(&store).unwrap(), chat, K);
        classified += turn.arrivals;
        let state = store.chat_run_state(chat).unwrap().unwrap();
        assert_eq!(state.next.is_none(), last);
        assert_eq!(state.total_rows, run.total_rows);
        assert_eq!(
            state.done_rows,
            u64::try_from(2 * classified - turn.held).unwrap()
        );
        populated(&store);
        trace.same("view", "populated", "boundedRebuild");
    }
    assert_eq!(classified, n);
    // The progress, and the last count of each writer. Nothing for a
    // message, or a new version writes as much as the whole history is long.
    let written = store.changes() - written;
    let limit = 3 * plan.len();
    println!("rows written by the rebuild: {written}");
    assert!(written <= u64::try_from(limit).unwrap(), "{written} rows");
    assert!(store.pending_rebuild_chats().unwrap().is_empty());
    chunks.report("rebuild");
    populated(&store);
    check_rows(&store, &posts, 10_000);
    populated(&store);
    trace.same("view", "populated", "boundedSnapshot");
    // Pages read what is saved, so they check no signature.
    let change = trust(&store, roster(&[chat], 2, |_| false));
    let before = checked_signatures(&store);
    check_windows(&store, chat, posts.len());
    assert_eq!(checked_signatures(&store), before);
    populated(&store);
    trace.same("view", "populated", "boundedWindow");
    shares.finish(&mut store);
    let before = checked_signatures(&store);
    let changed = store.commit_tx_plan(&change).unwrap();
    assert!(changed.sync.authority.is_some());
    assert_eq!(checked_signatures(&store), before);
    // What a chat of any length costs (long-history.md, 5b).
    let unread = || RebuildWorker::default().chat_summary(&store, chat).unwrap();
    let (_, work) = order::measured(&store, unread);
    assert!(work.rows <= 999, "{work:?}");
    let old = &posts[0];
    let reaction = Post::signed(
        &writers,
        AcceptedInput {
            payload: encode(&ChatPayload::Reaction {
                posted_time_ms: time(3_000),
                target: lalia_proto::chat::MessageRef {
                    device: old.input.device,
                    event_id: old.input.event_id,
                },
                emoji: "👍".into(),
                desired: lalia_proto::chat::ReactionState::Present,
            })
            .unwrap(),
            event_id: seed_event(3_000),
            signed_time_ms: Some(time(3_000)),
            ..old.input.clone()
        },
        3_000,
    );
    store.start_live_measurement().unwrap();
    store.commit_tx_plan(&reaction.receive(true)).unwrap();
    let work = store.finish_live_measurement().unwrap();
    assert!(work.rows <= REACTION_ROWS, "{work:?}");
    trace.emit("populated-view");
}

/// Whoever looks at them marks the damaged ones, so none may be left out.
#[test]
fn a_rebuild_names_each_record_that_it_could_not_open() {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("chat.sqlite"), builtin_features());
    let mut store = open(core.clone());
    let chat = seed_aud(1);
    let (writers, _) = prepare(&mut store, &[chat], true);
    let posts = [1, 2, 3].map(|n| Post::new(&writers, chat, n, n, time(1)));
    for post in &posts {
        store.commit_tx_plan(&post.receive(true)).unwrap();
    }
    drop(store);
    let damaged = [posts[0].id(), posts[2].id()];
    for id in damaged {
        let fault = DiskCorruption::CorruptSyncRecord {
            audience_id: chat,
            id,
            bytes: vec![0xff, 0],
        };
        corrupt(&core, fault);
    }
    let mut store = open(core);
    assert_eq!(store.next_unreadable(0).unwrap(), None);
    store.rebuild_view(chat, store.view_version()).unwrap();
    lalia_core::observe::old::rebuild(&mut store).unwrap();
    let mut after = 0;
    for id in damaged {
        let found = store.next_unreadable(after).unwrap().unwrap();
        assert_eq!((found.chat, found.id), (chat, Some(id)));
        after = found.record;
    }
    assert_eq!(store.next_unreadable(after).unwrap(), None);
    store.looked_at(after).unwrap();
    let left = store.next_unreadable(0).unwrap().unwrap();
    assert_eq!(left.id, Some(damaged[0]));
    assert_eq!(store.next_unreadable(left.record).unwrap(), None);
}

/// What a lost bridge asks before it writes again, and a second one at once.
#[test]
fn a_device_knows_which_of_its_entries_are_missing_and_which_are_new() {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("chat.sqlite"), builtin_features());
    let mut store = open(core);
    let chat = seed_aud(1);
    let (writers, _shares) = prepare(&mut store, &[chat], true);
    let [one, two, three, same, four] =
        [(1, 1), (2, 2), (3, 3), (4, 3), (5, 4)].map(|(event, sequence)| {
            Post::new(
                &writers,
                chat,
                event,
                sequence,
                i64::try_from(event).unwrap(),
            )
        });
    let me = one.input.device;
    let last = |store: &CoreStore| {
        let read = store.sync().unwrap();
        read.last_without_hole(chat, me).unwrap()
    };
    // What it says may still change, so its files must not go.
    let unread = |store: &CoreStore| store.sync().unwrap().holds_unread(chat).unwrap();
    let new = |store: &CoreStore, post: &Post| {
        let read = store.sync().unwrap();
        read.is_new(chat, me, post.id(), post.sequence).unwrap()
    };
    assert_eq!(last(&store), Some(0));
    let receive = |store: &mut CoreStore, post: &Post, opened| {
        let done = store.commit_tx_plan(&post.receive(opened)).unwrap();
        assert_eq!(done.sync.outcomes, [Outcome::Stored]);
    };
    // The newest come first, as when two devices compare.
    receive(&mut store, &three, true);
    assert_eq!(last(&store), None);
    receive(&mut store, &one, true);
    assert_eq!(last(&store), None);
    // An older one is no news, and a known one never.
    assert!(!new(&store, &two) && !new(&store, &three));
    // Another copy wrote as many, or more.
    assert!(new(&store, &same) && new(&store, &four));
    receive(&mut store, &two, true);
    assert_eq!(last(&store), Some(3));
    // Two with one number leave no hole.
    receive(&mut store, &same, true);
    assert_eq!(last(&store), Some(3));
    assert!(!unread(&store));
    store.commit_tx_plan(&three.damage()).unwrap();
    assert_eq!(last(&store), None);
    assert!(unread(&store));
    // It comes back whole from another device: known, though it was damaged.
    assert!(!new(&store, &three));
    receive(&mut store, &three, true);
    assert_eq!(last(&store), Some(3));
    assert!(!unread(&store));

    // One whose key is not here yet counts as missing.
    let core = CoreConfig::persistent(dir.path().join("other.sqlite"), builtin_features());
    let mut store = open(core);
    let (writers, _shares) = prepare(&mut store, &[chat], false);
    receive(&mut store, &Post::new(&writers, chat, 1, 1, 1), false);
    assert_eq!(last(&store), None);
    assert!(unread(&store));
}

/// A lost bridge that went on too early signs a message again under its old
/// number. Whatever comes first, both devices then have both records and the
/// same comparison number, so they are done, and show the same one.
#[test]
fn two_records_with_one_number_and_one_event_end_the_same_in_any_order() {
    let dir = tempfile::tempdir().unwrap();
    let chat = seed_aud(1);
    let ends = [false, true].map(|turned| {
        let core = CoreConfig::persistent(
            dir.path().join(format!("{turned}.sqlite")),
            builtin_features(),
        );
        let mut store = open(core);
        let (writers, _shares) = prepare(&mut store, &[chat], true);
        // The same message, stamped again. And another one under a used number.
        let mut posts =
            [(1, 1, 1), (1, 1, 2), (2, 1, 3)].map(|(e, n, ms)| Post::new(&writers, chat, e, n, ms));
        let me = posts[0].input.device;
        let first = std::cmp::min_by_key(&posts[0], &posts[1], |post| post.rank.1).id();
        assert_ne!(posts[0].id(), posts[1].id());
        let work = store.sync().unwrap().jobs(0).unwrap();
        if turned {
            posts.reverse();
        }
        for post in &posts {
            let done = store.commit_tx_plan(&post.receive(true)).unwrap();
            assert_eq!(done.sync.outcomes, [Outcome::Stored]);
        }
        let read = store.sync().unwrap();
        let all = Range::whole(Set::Entries);
        let winner = read.winner(chat, me, seed_event(1)).unwrap();
        assert_eq!(winner, Some(first));
        assert_eq!(read.last_without_hole(chat, me).unwrap(), Some(1));
        // They leave nothing to do.
        assert_eq!(read.jobs(0).unwrap(), work);
        let fingerprint = read.fingerprint(chat, all).unwrap();
        // The entry says what this winner says.
        let mut entries = small_snapshot(&store).entries;
        entries.retain(|e| e.event == seed_event(1).as_bytes() && e.mark == 0);
        let [shown] = &entries[..] else {
            panic!("{entries:?}")
        };
        (
            fingerprint,
            winner,
            shown.author.clone(),
            shown.payload.clone(),
        )
    });
    assert_eq!(ends[0], ends[1]);
    assert_eq!(ends[0].0.count, 3);
}

/// All five thousand ids share one hour. Sort the signed inputs before
/// submitting any of them so SQL row order cannot define an expectation.
struct DirectoryHistory {
    chat: AudienceId,
    store: CoreStore,
    shares: FixedShares,
    posts: Vec<Post>,
    included: Vec<Option<i64>>,
    high: i64,
    writes: Measurements,
    trace: Trace,
}

impl DirectoryHistory {
    fn new() -> Self {
        let chat = seed_aud(1);
        let mut store = open(CoreConfig::memory(builtin_features()));
        let (writers, shares) = prepare(&mut store, &[chat], false);
        let mut posts: Vec<_> = (1..=5000)
            .map(|n| Post::new(&writers, chat, n, n, -1))
            .collect();
        posts.sort_by_key(|p| p.rank);
        assert!(posts.windows(2).all(|w| w[0].rank < w[1].rank));
        Self {
            chat,
            store,
            shares,
            included: vec![None; posts.len()],
            posts,
            high: 0,
            writes: Measurements::default(),
            trace: Trace::default(),
        }
    }

    fn change(&mut self, indices: std::ops::Range<usize>, insert: bool) {
        let mut before = order::directory(&self.store, self.chat, Set::Entries);
        for i in indices {
            let post = &self.posts[i];
            assert_eq!(self.included[i].is_none(), insert);
            assert_ne!(self.contains(i), insert);
            let plan = if insert {
                post.receive(false)
            } else {
                post.damage()
            };
            self.store.start_live_measurement().unwrap();
            let result = self.store.commit_tx_plan(&plan).unwrap();
            self.writes
                .record(self.store.finish_live_measurement().unwrap());
            self.shares.check(&self.store);
            assert!(result.assigned_nrs.is_empty());
            if insert {
                assert_eq!(result.sync.outcomes, [Outcome::Stored]);
                assert!(result.sync.included.contains(&self.chat));
                self.high += 1;
                self.included[i] = Some(self.high);
            } else {
                assert!(result.sync.damaged.contains(&self.chat));
                self.included[i] = None;
            }
            let read = || {
                let db = self.store.sync().unwrap();
                db.record(self.chat, post.id()).unwrap().unwrap()
            };
            // The first read meets the ids of chat, signer, sender and key. The
            // second one takes its number and its row.
            read();
            let (row, work) = order::measured(&self.store, read);
            assert_eq!(work.rows, 2, "{work:?}");
            assert_eq!(row.status, Status::Key);
            assert_eq!(row.raw, post.envelope.as_bytes());
            assert_eq!(row.damage.is_none(), insert);
            assert_eq!(row.sequence, self.included[i]);
            assert_eq!(row.hour.map(|h| h.value()), post.rank.0);
            assert_eq!(row.author_seq, Some(post.sequence));
            assert_eq!(row.event, Some(post.input.event_id));
            let after = order::directory(&self.store, self.chat, Set::Entries);
            self.transition(&before, &after, i);
            before = after;
        }
    }

    fn live(&self) -> Vec<Rank> {
        self.posts
            .iter()
            .zip(&self.included)
            .filter_map(|(p, seq)| seq.map(|_| p.rank))
            .collect()
    }

    fn check(&mut self, sizes: &[usize], fences: &[usize]) {
        let separators: Vec<_> = fences.iter().map(|&i| self.posts[i].rank).collect();
        let ranks = self.live();
        let rows = order::directory(&self.store, self.chat, Set::Entries);
        let whole = check_directory(
            &self.store,
            self.chat,
            Set::Entries,
            &ranks,
            sizes,
            &separators,
        );
        assert_eq!(rows, order::directory(&self.store, self.chat, Set::Entries));
        whole.observe(&mut self.trace, &rows, &ranks);
        let db = self.store.sync().unwrap();
        let (high, work) = order::measured(&self.store, || db.high_water(self.chat).unwrap());
        assert!(work.max_statement_vm_steps > 0);
        assert_eq!(high, self.high);
        let mut by_sequence: Vec<_> = self
            .posts
            .iter()
            .zip(&self.included)
            .filter_map(|(p, seq)| seq.map(|s| (s, p.rank)))
            .collect();
        by_sequence.sort();
        let mut after = 0;
        let origin = session(self.chat);
        let mut first_steps = None;
        for expected in by_sequence.chunks(K).chain([&[][..]]) {
            self.store.start_live_measurement().unwrap();
            let page = db.inclusions(self.chat, after, K).unwrap();
            let work = self.store.finish_live_measurement().unwrap();
            assert!(
                (1..=64_000).contains(&work.max_statement_vm_steps),
                "{work:?}"
            );
            assert_eq!(
                work.max_statement_rows,
                u64::try_from(expected.len()).unwrap()
            );
            assert_eq!(page.len(), expected.len());
            assert_eq!(work.rows, u64::try_from(page.len()).unwrap());
            if page.is_empty() && by_sequence.len() > 2 * K {
                assert!(work.total_vm_steps < first_steps.unwrap(), "{work:?}");
            }
            first_steps.get_or_insert(work.total_vm_steps);
            for (item, &(sequence, rank)) in page.iter().zip(expected) {
                assert_eq!(item.sequence, sequence);
                assert_eq!(item.origin, Some(origin));
                assert_eq!(item.set, Set::Entries);
                assert_eq!(item.signer, origin.peer);
                assert_eq!(item.key.id().as_bytes(), &rank.1);
                assert_eq!(item.key, order::key(rank));
                after = sequence;
            }
        }
    }

    fn range(&mut self, from: usize, to: usize) {
        let ranks = self.live();
        let rows = order::directory(&self.store, self.chat, Set::Entries);
        let read = check_range(
            &self.store,
            self.chat,
            Set::Entries,
            &ranks,
            Some(self.posts[from].rank),
            Some(self.posts[to].rank),
            257,
        );
        assert_eq!(rows, order::directory(&self.store, self.chat, Set::Entries));
        read.observe(&mut self.trace, &rows, &ranks);
    }
}

#[test]
fn equal_hour_splits_merges_and_redistributions_preserve_exact_ranges() {
    let mut h = DirectoryHistory::new();
    h.check(&[], &[]);
    h.change(0..1, true);
    h.check(&[1], &[]);
    h.change(0..1, false);
    h.check(&[], &[]);
    h.change(0..2000, true);
    h.check(&[2000], &[]);
    h.range(1, 1999);
    h.range(999, 999);
    h.change(999..1000, false);
    h.check(&[1999], &[]);
    h.change(999..1000, true);
    h.check(&[2000], &[]);
    h.change(2000..2001, true);
    h.check(&[1000, 1001], &[1000]);
    h.change(2001..3000, true);
    h.check(&[1000, 2000], &[1000]);
    h.rollback(3000);
    h.check(&[1000, 2000], &[1000]);
    h.change(3000..5000, true);
    h.check(&[1000, 1000, 1000, 2000], &[1000, 2000, 3000]);
    h.range(1, 4999);
    h.range(3001, 4999);
    h.range(999, 1001);
    h.range(1000, 3000);
    h.range(3000, 3000);
    h.change(2000..2500, false);
    // The third separator still denotes the same boundary even though
    // the first 500 keys it used to cover have been withdrawn.
    h.check(&[1000, 1000, 500, 2000], &[1000, 2000, 3000]);
    h.range(2000, 2500);
    h.range(2017, 3001);
    h.rollback(2500);
    h.check(&[1000, 1000, 500, 2000], &[1000, 2000, 3000]);
    h.change(2500..2501, false);
    h.check(&[1000, 1000, 1249, 1250], &[1000, 2000, 3750]);
    h.change(4249..5000, false);
    h.check(&[1000, 1000, 1748], &[1000, 2000]);
    h.change(0..501, false);
    h.check(&[1499, 1748], &[2000]);
    h.change(0..501, true);
    h.check(&[2000, 1748], &[2000]);
    h.range(1, 4248);
    h.change(3000..4249, false);
    h.check(&[1249, 1250], &[1249]);
    h.change(0..750, false);
    h.check(&[1749], &[]);
    assert_eq!(h.store.max_nr().unwrap(), 0);
    h.exact_thresholds();
    assert_eq!(h.store.max_nr().unwrap(), 0);
    h.writes.report("directory-writes");
    h.shares.finish(&mut h.store);
    h.trace.emit("directory");
}
