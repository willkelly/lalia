//! P-B. Drive the actual transaction and restart path. The oracle knows
//! only the winning input facts, never the store's groups or arrival order.
#[path = "support/feature_model.rs"]
mod model;
#[path = "support/saved_opened.rs"]
mod opened;
#[path = "support/saved_model.rs"]
pub mod saved;
#[path = "support/saved_sql.rs"]
#[allow(dead_code)]
mod sql;
#[path = "support/saved_staging.rs"]
mod staging;
#[path = "support/saved_steps.rs"]
mod steps;
#[path = "../../test_common/store.rs"]
#[allow(dead_code)]
mod store;
#[path = "../../test_common.rs"]
mod test_common;
#[path = "support/saved_timing.rs"]
pub mod timing;
#[path = "support/saved_window.rs"]
mod window;

use std::collections::{BTreeMap, BTreeSet};

use hegel::{TestCase, generators as gs};
use lalia_core::observe::old::{rebuild, there_and_back};
use lalia_core::{CURRENT_VIEW_VERSION, CoreConfig, CoreStore, TxPlan, snapshot};
use lalia_node::{
    AcceptedInput, AppFeature, AppItem, ChatFeature, ChatStatus, NotShown, UnreadCount, WindowRow,
    builtin_features,
};
use lalia_proto::chat::{
    AttachmentRef, AuthorId, ChatPayload, MessageRef, ReactionState, derive_personal_replica_id,
};
use lalia_proto::ids::{AudienceId, BlobHash, EntryHash, NetworkId};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};
use test_common::*;

use model::{Facts, Input, ScopedKey, app};
type Item = (AudienceId, FeatureLabel, Vec<u8>);
type Runs = BTreeMap<AudienceId, saved::Run>;
type Delivery = (FeatureLabel, AcceptedInput);

fn granted() -> [AudienceId; 3] {
    [1, 2, 3].map(seed_aud)
}

fn open(path: &std::path::Path, chunk_size: usize, opaque: bool) -> CoreStore {
    let features = if opaque { vec![] } else { builtin_features() };
    let mut config = CoreConfig::persistent(path, features);
    config.chunk_size = chunk_size;
    let fresh = !path.exists();
    let mut store = store::open(config);
    if fresh {
        store::grant(&mut store, 1, &granted());
        let listed = Some(granted().to_vec());
        let plan = TxPlan {
            listed,
            ..TxPlan::default()
        };
        store.commit_tx_plan(&plan).unwrap();
    }
    store
}

fn receive(store: &mut CoreStore, input: Delivery) {
    let chat = input.1.chat;
    let list = |s: &CoreStore| {
        let summary = lalia_core::RebuildWorker::default().chat_summary(s, chat);
        (summary.unwrap().1, *s.watch_state().borrow())
    };
    let before = list(store);
    let entry = staging::delivery(store, input.0, &input.1);
    store::receive(store, input.1, entry);
    let after = list(store);
    assert!(
        after.0 == before.0 || after.1 > before.1,
        "the list of chats is not told: {before:?} {after:?}"
    );
}

#[derive(Default)]
struct Tape {
    facts: Facts,
    // Only winners reached by this reader. An opaque entry can acquire a
    // notice during the walk without changing its item or arrival number.
    app: BTreeMap<ScopedKey, Result<AppItem, app::Notice>>,
    // A count can survive replacement of the post that set it.
    chat_writers: BTreeSet<(AudienceId, lalia_proto::ids::DeviceId)>,
    // The public hour of an entry, if it was saved by an app that knew its
    // feature. Without a readable time it is the saved stamp.
    hours: BTreeMap<ScopedKey, Option<i64>>,
    history: saved::History<ScopedKey, Item, (FeatureLabel, AuthorId, Vec<u8>)>,
    // Items that an entry has left, or was in as something else than a post. It
    // may be back since, or a post now.
    left: BTreeSet<Item>,
}

fn is_post(f: &model::Input) -> bool {
    let payload = decode(&f.payload_cbor);
    f.feature == FeatureLabel::Chat && matches!(payload, Ok(ChatPayload::Post { .. }))
}

impl Tape {
    fn record(&mut self, &(feature, ref write): &Delivery, opaque: bool) {
        let key = (
            write.chat,
            MessageRef {
                device: write.device,
                event_id: write.event_id,
            },
        );
        let (item, stamp_ms) = if opaque {
            (vec![], 0)
        } else {
            let (item, stamp, _) = model::metadata(feature, key.1, &write.payload);
            (item, stamp)
        };
        if feature == FeatureLabel::Chat {
            self.chat_writers.insert((write.chat, write.device));
        }
        if !opaque && feature == FeatureLabel::App {
            let shown = app::operation(&write.payload).map(|op| op.shown(write.author));
            self.app.insert(key, shown);
        } else {
            self.app.remove(&key);
        }
        let before = self.history.nr();
        let item = (!item.is_empty()).then_some((key.0, feature, item));
        for ((id, old), m) in self.history.memberships() {
            let changed = self.facts.get(&key).is_some_and(|f| !is_post(f));
            if *id == key && m.present && (item.as_ref() != Some(old) || changed) {
                self.left.insert(old.clone());
            }
        }
        self.history.accept(saved::Entry {
            id: key,
            item,
            value: (feature, write.author, write.payload.clone()),
        });
        if self.history.nr() == before {
            return; // Retransmission cannot move the original receipt time.
        }
        let hour = (!opaque).then_some(if feature == FeatureLabel::App {
            0 // store::stage uses the first hour for every non-Chat entry.
        } else {
            store::DAMAGED_MS
        });
        self.hours.insert(key, hour);
        self.facts.insert(
            key,
            Input {
                feature,
                author: write.author,
                stamp_ms,
                payload_cbor: write.payload.clone(),
                arrival: self.history.nr(),
            },
        );
    }
}

fn id(device: u8, event: u64) -> MessageRef {
    MessageRef {
        device: seed_dev(device),
        event_id: seed_event(event),
    }
}

fn fact(label: FeatureLabel, key: MessageRef, bytes: Vec<u8>) -> Delivery {
    (
        label,
        AcceptedInput {
            chat: seed_aud(1),
            device: key.device,
            event_id: key.event_id,
            author: AuthorId::Member(seed_member(if key.device == seed_dev(1) { 1 } else { 2 })),
            signed_time_ms: None,
            payload: bytes,
        },
    )
}

fn post(at: i64, text: String, reply_to: Option<MessageRef>) -> ChatPayload {
    ChatPayload::Post {
        label: Default::default(),
        posted_time_ms: at,
        text,
        reply_to,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: Some(lalia_proto::chat::Count { now: 1, prev: 0 }),
        poll: None,
    }
}

// A command here refuses the last two, but any device can sign them.
fn emoji(tc: &TestCase) -> String {
    match tc.draw(gs::integers::<u8>().max_value(5)) {
        0 => "a".repeat(128),
        1 => "a".repeat(129),
        2 => " ".into(),
        _ => "🙂".into(),
    }
}

/// No other message names it.
fn file(message: MessageRef) -> AttachmentRef {
    let name = [&message.device.as_bytes()[..], message.event_id.as_bytes()].concat();
    AttachmentRef {
        blob_hash: BlobHash::from_bytes(*blake3::hash(&name).as_bytes()),
        size: 7,
        name: "a".into(),
        mime: None,
        blind_ref: None,
        width: None,
        height: None,
    }
}

fn draw(tc: &TestCase, label: FeatureLabel, key: MessageRef, damage: bool) -> Delivery {
    tc.event(format!("feature {label:?}"));
    let posted_time_ms = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
    let received = tc.draw(gs::integers::<i64>().min_value(0).max_value(4));
    let bytes = match label {
        FeatureLabel::App => {
            use app::Shape::*;
            let mut shapes = vec![
                Plain,
                Required,
                Ignorable,
                Reserved,
                UnknownKind,
                OtherFormat,
                OtherPublisher,
            ];
            if damage {
                shapes.extend([
                    Duplicate,
                    Trailing,
                    BrokenArray,
                    BrokenMap,
                    BadPackage,
                    NoStamp,
                ]);
            }
            let shape = tc.draw(gs::sampled_from(shapes));
            let size = [0, 1, 1023, 1024, 1025][usize::try_from(received).unwrap()];
            let root = tc
                .draw(gs::booleans())
                .then(|| (seed_aud(1), id(1, 108), EntryHash::from_bytes([5; 32])));
            tc.event(format!("App {shape:?}"));
            tc.event(format!("App body {size}"));
            app::payload(posted_time_ms, root, size, shape)
        }
        FeatureLabel::Chat => {
            let target = id(
                tc.draw(gs::integers::<u8>().min_value(1).max_value(2)),
                tc.draw(gs::integers::<u64>().min_value(1).max_value(4)),
            );
            let text = || match tc.draw(gs::integers::<u8>().max_value(10)) {
                0 => String::new(),
                10 => "λ".repeat(16_385),
                _ => format!("synthetic {posted_time_ms}"),
            };
            // The shown time and the receipt are unrelated to the stamp.
            let sent_ms = (received % 2 == 0).then_some(received);
            let mut payload =
                match tc.draw(gs::integers::<u8>().max_value(if damage { 11 } else { 10 })) {
                    0 | 1 => {
                        tc.event("post");
                        post(posted_time_ms, text(), None)
                    }
                    2 | 3 => {
                        tc.event("reply");
                        post(posted_time_ms, text(), Some(target))
                    }
                    4 => {
                        tc.event("edit");
                        ChatPayload::Edit {
                            mentioned_member_ids: None,
                            posted_time_ms,
                            target,
                            text: text(),
                            link_preview: None,
                            // A member claims what only a bridge may.
                            origin: (tc.draw(gs::integers::<u8>().max_value(3)) == 0)
                                .then(|| Box::new(model::outside_change(2))),
                        }
                    }
                    5 => {
                        tc.event("withdraw");
                        ChatPayload::Withdraw {
                            posted_time_ms,
                            target,
                        }
                    }
                    6 => {
                        tc.event("reaction");
                        let desired = if tc.draw(gs::booleans()) {
                            ReactionState::Present
                        } else {
                            ReactionState::Absent
                        };
                        ChatPayload::Reaction {
                            posted_time_ms,
                            target,
                            emoji: emoji(tc),
                            desired,
                        }
                    }
                    7 => {
                        tc.event("unknown kind");
                        return fact(label, key, model::unknown_kind(posted_time_ms, None));
                    }
                    8 => {
                        tc.event("unknown change");
                        let bytes = model::unknown_kind(posted_time_ms, Some(target));
                        return fact(label, key, bytes);
                    }
                    9 => {
                        tc.event("half understood withdraw");
                        let withdraw = ChatPayload::Withdraw {
                            posted_time_ms,
                            target,
                        };
                        let mut bytes = encode(&withdraw).unwrap();
                        bytes[2] += 1;
                        bytes.extend(model::MUST_KNOW);
                        return fact(label, key, bytes);
                    }
                    10 => {
                        tc.event("retired kind");
                        let retired = (4u32, BTreeMap::from([(0u32, posted_time_ms)]));
                        return fact(label, key, encode(&retired).unwrap());
                    }
                    _ => {
                        tc.event("damaged payload");
                        return fact(label, key, vec![0xff]);
                    }
                };
            if let ChatPayload::Post {
                sent_ms: shown,
                attachments,
                ..
            } = &mut payload
            {
                *shown = sent_ms;
                if received >= 2 {
                    tc.event("post with a file");
                    *attachments = Some(vec![file(key)]);
                }
            }
            encode(&payload).unwrap()
        }
        FeatureLabel::Unknown(_) if label.to_tag() == 4 => {
            // Retired combined record: {0: time, 1: target, 3: mute,
            // 8: mute time}. Preserve the literal bytes as opaque history.
            let mut body = vec![0xa4, 0];
            body.extend(encode(&posted_time_ms).unwrap());
            body.extend([1, 0x58, 32]);
            body.extend(seed_aud(2).as_bytes());
            body.extend([3, if tc.draw(gs::booleans()) { 0xf5 } else { 0xf4 }, 8]);
            body.extend(encode(&posted_time_ms).unwrap());
            body
        }
        FeatureLabel::Notes | FeatureLabel::Folders | FeatureLabel::Personal => {
            unreachable!("only the history over several devices has them")
        }
        FeatureLabel::Calendar
        | FeatureLabel::Bridge
        | FeatureLabel::Page
        | FeatureLabel::Unknown(_) => encode(&posted_time_ms).unwrap(),
    };
    fact(label, key, bytes)
}

fn check_app(saved: &sql::Saved, tape: &Tape, phase: &str) {
    let mut expected = BTreeMap::new();
    for (&(chat, id), result) in &tape.app {
        let signer = (chat, id.device);
        if !tape.chat_writers.contains(&signer) {
            assert!(
                !saved.last_counts.contains_key(&signer),
                "{phase}: App set a Chat count"
            );
        }
        let nr = tape.facts[&(chat, id)].arrival;
        let key = match result {
            Ok(_) => model::item(id),
            Err(_) => nr.to_be_bytes().to_vec(),
        };
        assert!(expected.insert((chat, key), (nr, result)).is_none());
    }
    for row in saved
        .items
        .iter()
        .filter(|r| r.feature == FeatureLabel::App)
    {
        let (nr, result) = expected
            .remove(&(row.chat, row.key.clone()))
            .unwrap_or_else(|| panic!("{phase}: unexpected App row {:?}", row.key));
        assert_eq!(row.changed, nr, "{phase}: App revision");
        assert_eq!(row.count, None, "{phase}: App count");
        match result {
            Ok(item) => assert_eq!(&app::row(row), item, "{phase}: App operation"),
            Err((why, at)) => {
                assert_eq!(row.own_row(), Some((*why, nr, *at)), "{phase}: App notice")
            }
        }
    }
    assert!(
        expected.is_empty(),
        "{phase}: missing App rows {:?}",
        expected.keys()
    );
}

fn check_chat(
    saved: &sql::Saved,
    tape: &Tape,
    view: &model::View,
    runs: &Runs,
    phase: &str,
) -> BTreeMap<AudienceId, u64> {
    // T3: every payload that cannot be shown has its own number-keyed notice.
    let mut damage = Vec::new();
    for (key, msg) in view {
        if msg.is_none() {
            let f = &tape.facts[key];
            let (why, place) = if let Some(at) = newer(f) {
                (NotShown::Newer, at)
            } else {
                let hour = tape.hours[key].unwrap_or(store::DAMAGED_MS);
                (NotShown::Damaged, hour)
            };
            damage.push((key.0, (why, f.arrival, place)));
        }
    }
    let mut unseen: BTreeSet<_> = view
        .iter()
        .filter_map(|(k, v)| v.as_ref().map(|_| *k))
        .collect();
    let mut counts = BTreeMap::<AudienceId, u64>::new();
    for row in &saved.items {
        if row.feature == FeatureLabel::App {
            continue;
        }
        if let Some(own) = row.own_row() {
            assert_eq!(row.feature, FeatureLabel::Chat);
            let found = damage.iter().position(|d| *d == (row.chat, own));
            let found = found.unwrap_or_else(|| panic!("{phase}: unexpected notice {own:?}"));
            damage.swap_remove(found);
            continue;
        }
        let (device, event) = row.key.split_at(32);
        let key = MessageRef {
            device: lalia_proto::ids::DeviceId::from_bytes(device.try_into().unwrap()),
            event_id: lalia_proto::ids::EventId::from_bytes(event.try_into().unwrap()),
        };
        let chat = row.chat;
        assert_eq!(row.feature, FeatureLabel::Chat);
        assert!(
            unseen.remove(&(chat, key)),
            "{phase}: unexpected or duplicate message {chat:?} {key:?}"
        );
        let state = view[&(chat, key)].as_ref().unwrap();
        let last = tape
            .history
            .changed(&(chat, FeatureLabel::Chat, model::item(key)))
            .unwrap();
        assert_eq!(row.changed, last, "{phase}: changed {key:?}");
        let visible = row.chat(state.arrival);
        assert_eq!(
            row.place,
            state.stamp,
            "{phase}: order {:?} event {:?}, stamp {}, parent {:?}",
            key.device,
            key.event_id.as_bytes(),
            state.stamp,
            state.parent
        );
        assert!(
            visible == state.into(),
            "{phase}: visible fields {chat:?} {key:?}"
        );
        assert_eq!(row.time, state.shown, "{phase}: shown time");
        assert_eq!(
            row.unread,
            if state.withdrawn { 0 } else { state.arrival },
            "{phase}: unread"
        );
        *counts.entry(chat).or_default() += u64::from(!state.withdrawn);
    }
    assert!(
        damage.is_empty(),
        "{phase}: missing damage notices {damage:?}"
    );
    assert!(unseen.is_empty(), "{phase}: missing rows {unseen:?}");
    for chat in tape
        .facts
        .keys()
        .map(|(chat, _)| chat)
        .collect::<BTreeSet<_>>()
    {
        let state = &saved.chats[chat];
        assert_eq!(state.version, CURRENT_VIEW_VERSION, "{phase}: view version");
        assert_eq!(
            state.next,
            runs.get(chat).map(|r| r.next),
            "{phase}: expected build state of {chat:?}"
        );
        if let Some(run) = runs.get(chat) {
            assert_eq!(state.held, run.held, "{phase}: held credits {chat:?}");
            assert_eq!(state.cap, run.cap, "{phase}: saved cap {chat:?}");
            assert_eq!(
                state.progress,
                run.progress(steps::numbers(tape, *chat)),
                "{phase}: saved progress {chat:?}"
            );
        }
    }
    counts
}

/// What the first page of a chat that is being prepared has to show.
fn prepared_rows(
    store: &CoreStore,
    chat: AudienceId,
    items: &[lalia_node::SnapshotItem],
    limit: usize,
) -> Vec<sql::Item> {
    prepared_feature(store, chat, FeatureLabel::Chat, items, limit)
}

fn prepared_feature(
    store: &CoreStore,
    chat: AudienceId,
    label: FeatureLabel,
    items: &[lalia_node::SnapshotItem],
    limit: usize,
) -> Vec<sql::Item> {
    let written = store.rows_of_run(chat).unwrap();
    let feature = i64::from(label.to_tag());
    let rows = items
        .iter()
        .filter(|r| r.chat == chat.as_bytes() && r.feature == feature);
    // A message without a row is ready where it stands, unless an older
    // version saved another time than today's code reads.
    let ready = |r: &lalia_node::SnapshotItem| {
        written.contains(&r.row) && (r.row > 0 || r.place == r.stamp)
    };
    let shown = window::prepared(rows, limit, |r| r.is_damage, |r| ready(r));
    sql::items(shown.into_iter().cloned().collect())
}

/// The place of an entry of a later version that has a row of its own. An
/// app that did not know its feature has saved no time for it.
fn newer(f: &model::Input) -> Option<i64> {
    match model::later(&f.payload_cbor)? {
        (model::Later::Row, at) => Some(at),
        (model::Later::Change(_) | model::Later::Retired, _) => None,
    }
}

fn check(store: &CoreStore, tape: &Tape, view: Option<&model::View>, runs: &Runs, phase: &str) {
    assert_eq!(
        store.pending_rebuild_chats().unwrap(),
        runs.keys().copied().collect::<Vec<_>>(),
        "{phase}: pending runs"
    );
    assert_eq!(
        u64::try_from(store.max_nr().unwrap()).unwrap(),
        tape.history.nr(),
        "{phase}: highest issued number"
    );
    let facts = &tape.facts;
    let mut members: BTreeMap<_, _> = tape
        .history
        .memberships()
        .into_iter()
        .map(|((id, item), membership)| ((*id, item.clone()), membership))
        .collect();
    let mut items = BTreeMap::<_, Vec<_>>::new();
    for ((_, id), item) in members.keys() {
        let own = model::item(*id) == item.2;
        items.entry(item.clone()).or_default().push(own);
    }
    // Check exact facts, including opaque payloads, and all re-extracted metadata.
    let mut snapshot = sql::collect(snapshot(store, None).unwrap());
    let raw_items = snapshot.items.clone();
    for row in raw_items.iter().filter(|r| !r.is_damage) {
        let chat = AudienceId::from_bytes(row.chat.as_slice().try_into().unwrap());
        let feature = FeatureLabel::from_tag(row.feature.try_into().unwrap());
        if feature == FeatureLabel::Chat && !runs.contains_key(&chat) {
            // A message has no row if it is all there is of its item. An
            // entry that has moved away leaves a mark, which counts.
            // One that had a reason for a row keeps it until the next rebuild.
            let item = (chat, feature, row.item.clone());
            let alone = items[&item] == [true];
            let kept = alone && row.row > 0 && tape.left.contains(&item);
            assert!(
                (row.row < 0) == alone || kept && !phase.ends_with("rebuild"),
                "{phase}: row of {item:?}"
            );
        }
    }
    // The walk has brought another entry to an ordinary message. Its new row
    // only keeps the place until it is folded, and no page shows it.
    for chat in runs.keys() {
        let written = store.rows_of_run(*chat).unwrap();
        snapshot.items.retain(|r| {
            r.chat != chat.as_bytes()
                || r.is_damage
                || !r.data.is_empty()
                || written.contains(&r.row)
        });
    }
    let saved = sql::read(snapshot);
    assert!(
        saved.settings.marks.is_empty(),
        "{phase}: RECEIVE advanced a read mark"
    );
    assert!(
        saved.sent.is_empty(),
        "{phase}: RECEIVE recorded a local action"
    );
    assert_eq!(saved.nr, tape.history.nr(), "{phase}: saved nr");
    for (&chat, run) in runs {
        assert_eq!(saved.chats[&chat].held, run.held, "{phase}: held {chat:?}");
        assert_eq!(
            store
                .chat_run_state(chat)
                .unwrap()
                .filter(|s| s.next.is_some())
                .map(|s| (s.done_rows, s.total_rows)),
            Some(run.progress(steps::numbers(tape, chat))),
            "{phase}: saved run progress {chat:?}"
        );
    }
    let mut unseen = tape.history.winners();
    for row in &saved.entries {
        let (chat, key, feature, mark) = (row.chat, row.id, row.feature, row.mark);
        let item = &row.item;
        if !item.is_empty() || mark {
            assert_eq!(
                members.remove(&((chat, key), (chat, feature, item.clone()))),
                Some(saved::Membership {
                    first: row.first,
                    nr: row.nr,
                    present: !mark
                }),
                "{phase}: membership {key:?}"
            );
        }
        if mark {
            continue;
        }
        let expected = unseen
            .remove(&(chat, key))
            .expect("duplicate or unexpected fact");
        let f = &facts[&(chat, key)];
        assert_eq!(feature, f.feature, "{phase}: feature");
        assert_eq!(
            item.as_slice(),
            expected.item.as_ref().map_or(&[][..], |k| k.2.as_slice()),
            "{phase}: {:?} grouping",
            f.feature
        );
        assert_eq!(
            row.stamp,
            match (&expected.item, view.and_then(|v| v.get(&(chat, key)))) {
                (Some(_), _) => Some(f.stamp_ms),
                (None, _) if feature == FeatureLabel::App => {
                    tape.hours[&(chat, key)].map(|_| f.stamp_ms)
                }
                (None, Some(None)) => {
                    let hour = tape.hours[&(chat, key)];
                    hour.map(|hour| newer(f).unwrap_or(hour))
                }
                (None, _) => None,
            },
            "{phase}: {:?} stamp",
            f.feature
        );
        assert_eq!(
            row.author,
            encode(&f.author).unwrap(),
            "{phase}: permanent author"
        );
        assert_eq!(row.nr, f.arrival, "{phase}: arrival");
        assert!(row.payload == f.payload_cbor, "{phase}: payload");
    }
    assert!(
        unseen.is_empty(),
        "{phase}: missing facts {:?}",
        unseen.keys()
    );
    assert!(
        members.is_empty(),
        "{phase}: missing memberships {members:?}"
    );
    if let Some(view) = view {
        check_app(&saved, tape, phase);
        let counts = check_chat(&saved, tape, view, runs, phase);
        for &chat in facts.keys().map(|(chat, _)| chat).collect::<BTreeSet<_>>() {
            let bound = view.keys().filter(|(c, _)| *c == chat).count();
            let page = window::pages(bound, 2, |cursor, limit| {
                store.window::<ChatFeature>(chat, cursor, limit).unwrap()
            });
            let (status, summary) = lalia_core::RebuildWorker::default()
                .chat_summary(store, chat)
                .unwrap();
            let unread = summary.unread;
            // A required payload field gives a notice within its feature.
            // Only an unregistered, non-retired label warns for the chat.
            let later = facts.iter().any(|((c, _), f)| {
                let here = matches!(
                    f.feature,
                    FeatureLabel::Chat | FeatureLabel::Personal | FeatureLabel::App
                );
                *c == chat && !here && f.feature.to_tag() != 4
            });
            assert_eq!(summary.needs_newer, later, "{phase}: later feature");
            // It may name files that nobody sees here.
            let hidden = view.iter().any(|((c, _), m)| *c == chat && m.is_none())
                || tape
                    .app
                    .iter()
                    .any(|((c, _), op)| *c == chat && op.is_err());
            let more = store.holds_unshown(chat).unwrap();
            assert_eq!(more, later || hidden, "{phase}: not all is shown");
            assert_eq!(status, page.status);
            assert!(!page.has_more, "{phase}: extra rows in {chat:?}");
            if facts
                .iter()
                .any(|((c, _), f)| *c == chat && f.feature == FeatureLabel::App)
            {
                let label = FeatureLabel::App;
                let n = tape.app.keys().filter(|(c, _)| *c == chat).count();
                let operations = window::pages(n, 2, |cursor, limit| {
                    store.window::<AppFeature>(chat, cursor, limit).unwrap()
                });
                assert_eq!(operations.status, status);
                assert!(!operations.has_more, "{phase}: extra App rows");
                for row in &operations.rows {
                    let entry = match row {
                        WindowRow::Item { entry, .. } | WindowRow::NotShown { entry, .. } => entry,
                    };
                    let (device, event_id) = entry.expect("App window row without a primary");
                    let id = MessageRef { device, event_id };
                    let f = &facts[&(chat, id)];
                    assert_eq!(f.feature, label);
                    match row {
                        WindowRow::Item {
                            item_key, author, ..
                        } => {
                            assert_eq!(*item_key, model::item(id));
                            assert_eq!(*author, Some(f.author));
                        }
                        WindowRow::NotShown { nr, item_key, .. } => {
                            assert!(item_key.is_empty());
                            assert_eq!(u64::try_from(*nr).unwrap(), f.arrival);
                        }
                    }
                }
                if runs.contains_key(&chat) {
                    let shown = prepared_feature(store, chat, label, &raw_items, 2);
                    sql::window_rows(chat, label, &shown, operations.rows, |_| None);
                } else {
                    assert_eq!(operations.rows.len(), n);
                    sql::window_rows(chat, label, &saved.items, operations.rows, |_| None);
                }
            }
            if let Some(run) = runs.get(&chat) {
                let (done, total) = run.progress(steps::numbers(tape, chat));
                assert_eq!(
                    page.status,
                    ChatStatus::Preparing {
                        version: CURRENT_VIEW_VERSION,
                        next_nr: run.next.try_into().unwrap(),
                        done,
                        total,
                    }
                );
                assert_eq!(unread, UnreadCount::Unknown);
                // `check_chat` has compared these rows with the plain fold.
                let shown = prepared_rows(store, chat, &raw_items, 2);
                sql::window_rows(chat, FeatureLabel::Chat, &shown, page.rows, |_| None);
            } else {
                assert_eq!(
                    page.status,
                    ChatStatus::Ready {
                        version: CURRENT_VIEW_VERSION
                    }
                );
                assert_eq!(
                    unread,
                    UnreadCount::Known(counts.get(&chat).copied().unwrap_or_default().min(1000)),
                    "{phase}: unread count {chat:?}"
                );
                assert_eq!(page.rows.len(), bound);
                let newest = store.newest_message(chat).unwrap();
                match page.rows.last() {
                    Some(WindowRow::Item { place, .. }) => {
                        assert_eq!(newest, Some(*place), "{phase}: newest message {chat:?}");
                    }
                    shown => assert_eq!(
                        newest.is_some(),
                        shown.is_some(),
                        "{phase}: newest message {chat:?}"
                    ),
                }
                // This device has received every entry and submitted none.
                sql::window_rows(chat, FeatureLabel::Chat, &saved.items, page.rows, |_| None);
            }
        }
        for (&(chat, key), state) in view {
            if let Some(message) = state {
                let item = model::item(key);
                let rows: Vec<_> = saved
                    .entries
                    .iter()
                    .filter(|e| e.chat == chat && e.feature == FeatureLabel::Chat && e.item == item)
                    .map(|e| lalia_contract::RawEntryRow {
                        device: e.id.device,
                        event_id: e.id.event_id,
                        author: decode(&e.author).ok(),
                        stamp_ms: e.stamp.unwrap_or_default(),
                        nr: e.nr.try_into().unwrap(),
                        mark: e.mark,
                        payload: &e.payload,
                    })
                    .collect();
                // What a new write has to beat: an edit all that only the
                // creator wrote, a reaction the author's own before it.
                let beat = |author, new: ChatPayload| {
                    let new = encode(&new).unwrap();
                    lalia_contract::stamp_to_beat::<ChatFeature>(&item, &rows, None, author, &new)
                };
                let edit = ChatPayload::Edit {
                    mentioned_member_ids: None,
                    target: key,
                    posted_time_ms: 0,
                    text: "new".into(),
                    link_preview: None,
                    origin: None,
                };
                let withdraw = ChatPayload::Withdraw {
                    target: key,
                    posted_time_ms: 0,
                };
                for new in [edit, withdraw] {
                    assert_eq!(
                        beat(message.author, new),
                        Some(message.chain),
                        "{phase}: chain {key:?}"
                    );
                }
                let react = |emoji: &str| ChatPayload::Reaction {
                    target: key,
                    posted_time_ms: 0,
                    emoji: emoji.into(),
                    desired: ReactionState::Present,
                };
                for ((author, emoji), stamp) in &message.reacted {
                    assert_eq!(beat(*author, react(emoji)), Some(*stamp));
                }
                assert_eq!(beat(message.author, react("never used")), None);
                let order = store
                    .load_item_place(chat, FeatureLabel::Chat, &item)
                    .unwrap()
                    .unwrap();
                assert_eq!(order, message.stamp, "{phase}: timeline {key:?}");
            }
        }
    }
}

// Classify the actual prefixes, independently of the order rule. Only a
// cycle through the changed key can be created or broken by this write.
fn on_circle(facts: &Facts, (chat, start): ScopedKey) -> bool {
    let mut key = start;
    for _ in 0..facts.len() {
        let Some(f) = facts
            .get(&(chat, key))
            .filter(|f| f.feature == FeatureLabel::Chat)
        else {
            return false;
        };
        let Ok(ChatPayload::Post {
            reply_to: Some(parent),
            ..
        }) = decode(&f.payload_cbor)
        else {
            return false;
        };
        if parent == start {
            return true;
        }
        key = parent;
    }
    false
}

fn classify_changes(tc: &TestCase, before: &model::View, after: &model::View) {
    for key in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        if before.get(key) == after.get(key) {
            continue;
        }
        if let Some(Some(m)) = after.get(key) {
            if m.parent.is_some() {
                if m.edited {
                    tc.event("edited reply");
                }
                if m.withdrawn {
                    tc.event("withdrawn reply");
                }
                if !m.reactions.is_empty() {
                    tc.event("reaction on reply");
                }
            }
            if matches!(before.get(key), Some(None)) {
                tc.event("damage repaired");
            }
        }
    }
}

enum History {
    Shuffled,
    OpaqueUpgrade,
    InOrder,
}

// check_chat validates every row against its own Create and membership
// history after each commit. A change to a parent therefore cannot alter
// any reply's identity, place, revision, unread number or displayed link.
fn exercise(tc: &TestCase, inputs: Vec<Delivery>, history: History) {
    exercise_with_pages(tc, inputs, history, 2, false);
}

fn exercise_with_pages(
    tc: &TestCase,
    mut inputs: Vec<Delivery>,
    history: History,
    k: usize,
    ordered: bool,
) {
    let upgrade = matches!(history, History::OpaqueUpgrade);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let mut store = open(&path, k, upgrade);
    let mut tape = Tape::default();
    let mut view = model::View::new();
    let inspect = |store: &CoreStore, facts: &Tape, view: Option<&model::View>, phase| {
        check(store, facts, view, &Runs::new(), phase);
    };
    inspect(&store, &tape, Some(&view), "empty");
    let mut had_circle = false;
    let mut steps = Vec::new();
    if ordered || matches!(history, History::InOrder) {
        inputs.reverse();
    }
    while !inputs.is_empty() {
        let last = inputs.len() - 1;
        let write = inputs.swap_remove(match history {
            _ if ordered => last,
            History::InOrder => last,
            History::Shuffled | History::OpaqueUpgrade => {
                tc.draw(gs::integers::<usize>().max_value(last))
            }
        });
        let key = MessageRef {
            device: write.1.device,
            event_id: write.1.event_id,
        };
        let key = (write.1.chat, key);
        let before = on_circle(&tape.facts, key);
        tape.record(&write, false);
        let after = on_circle(&tape.facts, key);
        had_circle |= after;
        if before && !after {
            tc.event("circle broken");
        }
        steps.push((key, write, tc.draw(gs::booleans()), tc.draw(gs::booleans())));
    }
    // Classify the entire generated history even when a prefix fails.
    tc.event(if had_circle { "circle" } else { "no circle" });
    tape = Tape::default();
    let mut winners = BTreeMap::new();
    for (key, write, duplicate, reopen) in steps {
        let prior_nr = tape.history.nr();
        tape.record(&write, upgrade);
        if prior_nr == tape.history.nr() {
            tc.event("duplicate");
        } else if winners.insert(key, write.clone()).is_some() {
            tc.event("replacement");
        }
        receive(&mut store, write.clone());
        let previous = view;
        view = model::view(&tape.facts);
        // Historical readers only stored opaque facts. Their disposable
        // projection is not the current reader's contract until upgrade.
        let current = (!upgrade).then_some(&view);
        inspect(&store, &tape, current, "live");
        if !upgrade {
            classify_changes(tc, &previous, &view);
        }
        if duplicate {
            tc.event("duplicate");
            receive(&mut store, write);
            inspect(&store, &tape, current, "duplicate");
        }
        if reopen {
            tc.event("reopen");
            drop(store);
            store = open(&path, k, upgrade);
            inspect(&store, &tape, current, "reopened");
        }
    }
    let chats: BTreeSet<_> = winners.keys().map(|(chat, _)| *chat).collect();
    for chat in &chats {
        store
            .start_chat_rebuild_version(*chat, CURRENT_VIEW_VERSION)
            .unwrap();
    }
    drop(store);
    let mut store = open(&path, k, false);
    // Resume the saved runs. The old extractor left only opaque entries.
    // Reveal exactly the original winners visited by each committed page.
    let mut interpreted = Facts::new();
    let by_nr: BTreeMap<_, _> = winners
        .keys()
        .map(|&key| (tape.facts[&key].arrival, key))
        .collect();
    let original = steps::workload(&tape, chats.iter().copied(), upgrade);
    if upgrade {
        view.clear();
    }
    steps::walk(&mut store, original, k, |store, runs, page, pending| {
        if upgrade {
            for nr in page {
                // Departure marks have no payload to re-extract.
                if let Some(&key) = by_nr.get(nr) {
                    tape.record(&winners[&key], false);
                    assert!(interpreted.insert(key, tape.facts[&key].clone()).is_none());
                }
            }
            // Notices appear at classification, and so does a message that
            // is alone in its item so far. A previously opaque item with
            // more has no projection until the whole key settles.
            view = model::view(&interpreted);
            let mut members = BTreeMap::new();
            for (_, item) in tape.history.memberships().into_keys() {
                *members.entry(item.clone()).or_insert(0) += 1;
            }
            view.retain(|&(chat, id), message| {
                let item = (chat, FeatureLabel::Chat, model::item(id));
                message.is_none() || !pending.contains(&item) || members[&item] == 1
            });
        }
        check(store, &tape, Some(&view), runs, "resumed rebuild");
    });
    if upgrade {
        assert_eq!(interpreted.len(), winners.len());
    }
    for chat in chats.iter().copied() {
        store
            .start_chat_rebuild_version(chat, CURRENT_VIEW_VERSION)
            .unwrap();
        steps::walk(
            &mut store,
            steps::workload(&tape, [chat], false),
            k,
            |store, runs, _, _| {
                check(store, &tape, Some(&view), runs, "scoped rebuild");
            },
        );
    }

    // A second store sees only the winners, in a different order. Keep
    // received times fixed. Local numbers are independent.
    let other = dir.path().join("second.sqlite");
    let mut second = open(&other, k, false);
    let mut seen = Tape::default();
    let mut prior = model::View::new();
    for event in winners.values().rev() {
        receive(&mut second, event.clone());
        seen.record(event, false);
        let prefix = model::view(&seen.facts);
        check(&second, &seen, Some(&prefix), &Runs::new(), "second store");
        classify_changes(tc, &prior, &prefix);
        prior = prefix;
    }
    there_and_back(store, &path, store::config()).unwrap();
    let mut store = open(&path, k, false);
    rebuild(&mut store).unwrap();
    check(&store, &tape, Some(&view), &Runs::new(), "converted");
    drop(store);
    follow_files(tc, &path, k, &tape, &view, &chats);
    let store = open(&path, k, false);
    check(&store, &tape, Some(&view), &Runs::new(), "files followed");
    opened::opened(tc, store, tape, &chats);
}

/// An older version read other files, and the store has some that no row knows.
/// A rebuild leaves what the messages say today, with and without a row.
fn follow_files(
    tc: &TestCase,
    path: &std::path::Path,
    k: usize,
    tape: &Tape,
    view: &model::View,
    chats: &BTreeSet<AudienceId>,
) {
    let shown = || view.iter().filter_map(|(key, m)| Some((key, m.as_ref()?)));
    let items: Vec<_> = shown()
        .map(|((chat, id), _)| (*chat, model::item(*id)))
        .collect();
    let members = tape.history.memberships();
    let own = |id: &MessageRef| id.device == seed_dev(1);
    let (mut waiting, mut stored) = (BTreeMap::new(), Vec::new());
    for ((chat, id), message) in shown() {
        let item = (*chat, FeatureLabel::Chat, model::item(*id));
        if own(id) && tc.draw(gs::booleans()) {
            let first = members[&(&(*chat, *id), &item)].first;
            waiting.insert((*chat, *id), i64::try_from(first).unwrap());
        }
        for f in &message.files {
            if tc.draw(gs::booleans()) {
                stored.push((f.blob_hash, f.size));
            }
        }
    }
    let found: Vec<_> = waiting.iter().map(|((chat, _), &nr)| (*chat, nr)).collect();
    // The same messages and bytes, first with no rows (a download may
    // have been cancelled), then with another file at part zero of each.
    for old in [false, true] {
        let rows = if old { items.as_slice() } else { &[] };
        lalia_test_fixtures::other_files(path, rows, &found).unwrap();
        let mut store = open(path, k, false);
        store.set_stored_files(&stored).unwrap();
        for &chat in chats {
            store::rebuild(&mut store, chat).unwrap();
        }
        drop(store);
        let mut expected = lalia_test_fixtures::FileTables {
            files: BTreeSet::new(),
            bytes: BTreeSet::new(),
            found: 0,
        };
        for ((chat, id), message) in shown() {
            for (part, f) in message.files.iter().enumerate() {
                let hash = f.blob_hash.as_bytes().to_vec();
                let here = stored.contains(&(f.blob_hash, f.size));
                if here {
                    tc.event("a file that no row knew");
                } else if !own(id) {
                    tc.event("another device's file stays unasked");
                    continue;
                } else if waiting.contains_key(&(*chat, *id)) {
                    tc.event("an own file that nobody has looked at");
                } else if old && part == 0 {
                    tc.event("an own file replaces another");
                } else {
                    tc.event("an own file stays cancelled");
                    continue;
                }
                expected.files.insert((hash.clone(), model::item(*id)));
                let ways: &[&[u8]] = if own(id) {
                    &[b"", chat.as_bytes()]
                } else {
                    &[b"?"]
                };
                let ways = ways.iter().map(|way| ((hash.clone(), way.to_vec()), here));
                expected.bytes.extend(ways);
            }
        }
        let actual = lalia_test_fixtures::file_tables(path).unwrap();
        assert_eq!(
            actual, expected,
            "the files after a rebuild, old rows: {old}"
        );
    }
}

fn mixed(tc: &TestCase, damage: bool) -> Vec<Delivery> {
    let mut events = Vec::new();
    assert!(matches!(
        FeatureLabel::from_tag(4),
        FeatureLabel::Unknown(_)
    ));
    for label in [0, 1, 4, 5, 8, 57].map(FeatureLabel::from_tag) {
        events.push(draw(
            tc,
            label,
            id(1, 100 + u64::from(label.to_tag())),
            damage,
        ));
    }
    if tc.draw(gs::booleans()) {
        events.push(draw(tc, FeatureLabel::App, id(1, 108), damage));
    }
    // Another chat has no unknown label to mask a spurious update warning.
    // Sign the root as the store will, even when the child is delivered first.
    let label = FeatureLabel::App;
    let chat = seed_aud(2);
    let root = id(1, 201);
    let stamp = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
    // The same stamp selects the same extension value on both sides of
    // the key boundary. Keep the required field in the first chat.
    events.push(fact(
        label,
        id(1, 109),
        app::payload(stamp, None, 0, app::Shape::Required),
    ));
    let mut start = fact(
        label,
        root,
        app::payload(stamp, None, 1024, app::Shape::Plain),
    );
    start.1.chat = chat;
    let hash = entry_envelope_hash(&staging::stage(label, &start.1, 1).envelope);
    events.push(start);
    let size = tc.draw(gs::integers::<usize>().min_value(1023).max_value(1025));
    let bytes = app::payload(stamp, Some((chat, root, hash)), size, app::Shape::Ignorable);
    let mut child = fact(label, id(2, 202), bytes);
    child.1.chat = chat;
    events.push(child);
    let mut other = draw(tc, label, id(2, 203), damage);
    other.1.chat = chat;
    events.push(other);
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(18)) {
        let key = id(
            tc.draw(gs::integers::<u8>().min_value(1).max_value(2)),
            tc.draw(gs::integers::<u64>().min_value(1).max_value(5)),
        );
        events.push(draw(tc, FeatureLabel::Chat, key, damage));
    }
    events
}

#[hegel::test(test_cases = 60, show_statistics = true)]
fn live_and_rebuilt_match_plain_fold(tc: TestCase) {
    exercise(&tc, mixed(&tc, true), History::Shuffled);
}

#[hegel::test(test_cases = 30, show_statistics = true)]
fn formerly_opaque_facts_match_current_fold(tc: TestCase) {
    exercise(&tc, mixed(&tc, true), History::OpaqueUpgrade);
}

// Exercise complete histories even if the damaged-row class fails early.
#[hegel::test(test_cases = 60, show_statistics = true)]
fn readable_and_forward_unknown_facts(tc: TestCase) {
    let history = if tc.draw(gs::booleans()) {
        tc.event("old extractor");
        History::OpaqueUpgrade
    } else {
        tc.event("current extractor");
        History::Shuffled
    };
    exercise(&tc, mixed(&tc, false), history);
}

#[hegel::test(test_cases = 20, show_statistics = true)]
fn upgrade_discards_parent_derived_positions(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("older.sqlite");
    let mut store = open(&path, 2, false);
    let mut tape = Tape::default();
    let mut positions = Vec::new();
    for chat in [seed_aud(1), seed_aud(2)] {
        let at = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
        let parent_at = at + tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
        tc.event(if parent_at == at {
            "receipt ties parent"
        } else {
            "receipt precedes parent"
        });
        // The parent clock is ahead or the receipt ties the parent.
        // The old view lifted the child above its own receipt time.
        for (key, payload) in [
            (id(1, 2), post(parent_at, "parent".into(), None)),
            (
                id(1, 1),
                post(parent_at + 1, "reply".into(), Some(id(1, 2))),
            ),
        ] {
            let mut write = fact(FeatureLabel::Chat, key, encode(&payload).unwrap());
            write.1.chat = chat;
            tape.record(&write, false);
            receive(&mut store, write);
        }
        // Only an item with a second entry has a row that can be stale.
        let edit = steps::edit(chat, 1, parent_at + 2);
        tape.record(&edit, false);
        receive(&mut store, edit);
        positions.push((chat, parent_at + 1));
    }
    drop(store);
    lalia_test_fixtures::old_reply_positions(&path, &positions).unwrap();
    let view = model::view(&tape.facts);
    for phase in ["upgrade", "second open"] {
        let mut store = open(&path, 2, false);
        if phase == "upgrade" {
            // Replacing the schema invalidates even the third, empty
            // chat: its durable grant survives without an entry row.
            // The device reads its own Personal chat as well.
            let own = derive_personal_replica_id(NetworkId::from_bytes([7; 32]), seed_member(1));
            let readable = [granted().as_slice(), &[own]].concat();
            assert_eq!(store.pending_rebuild_chats().unwrap(), readable);
            let original = steps::workload(&tape, readable, false);
            steps::walk(&mut store, original, 2, |_, _, _, _| {});
        }
        check(&store, &tape, Some(&view), &Runs::new(), phase);
    }
}

fn shared_ids(tc: &TestCase) -> Vec<Delivery> {
    let device = tc.draw(gs::integers::<u8>().min_value(1).max_value(2));
    let at = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
    let edited = tc.draw(gs::integers::<u8>().min_value(1).max_value(2));
    let target = id(device, 2);
    let parent = id(device, 1);
    let mut inputs = Vec::new();
    for chat in [1, 2] {
        let mut add = |key, payload: ChatPayload| {
            let mut write = fact(FeatureLabel::Chat, key, encode(&payload).unwrap());
            write.1.chat = seed_aud(chat);
            inputs.push(write);
        };
        // The parent only exists in one chat. Both replies name it.
        if chat == edited {
            add(parent, post(at, "parent".into(), None));
        }
        add(target, post(at, format!("chat {chat}"), Some(parent)));
        // Reuse even the mutation id across scopes, with different meanings.
        if chat == edited {
            tc.event(format!("edit in chat {chat}"));
            add(
                id(device, 3),
                ChatPayload::Edit {
                    mentioned_member_ids: None,
                    posted_time_ms: at,
                    target,
                    text: format!("edited in {chat}"),
                    link_preview: None,
                    origin: None,
                },
            );
            if tc.draw(gs::booleans()) {
                add(
                    id(device, 4),
                    ChatPayload::Withdraw {
                        posted_time_ms: at,
                        target,
                    },
                );
            }
        } else {
            tc.event(format!("reaction in chat {chat}"));
            add(
                id(device, 3),
                ChatPayload::Reaction {
                    posted_time_ms: at,
                    target,
                    emoji: "🙂".into(),
                    desired: ReactionState::Present,
                },
            );
        }
    }
    inputs
}

// Keep an entire group alive while delivering the mutations in arbitrary
// order. Sparse independent draws rarely put two edits on a real reply.
fn mutations(tc: &TestCase) -> Vec<Delivery> {
    let at = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
    let root = id(1, 1);
    let reply = id(2, 1);
    let chat = |key, payload| fact(FeatureLabel::Chat, key, encode(&payload).unwrap());
    // Sort by signed (stamp, device, event) even across devices.
    let (root, reply) = (root.min(reply), root.max(reply));
    let key = |n| MessageRef {
        device: reply.device,
        event_id: seed_event(n),
    };
    let emoji = emoji(tc);
    let mut inputs = vec![
        chat(root, post(at, "root".into(), None)),
        chat(reply, post(at, "reply".into(), Some(root))),
        // A future Chat kind must survive verbatim without a display row.
        fact(FeatureLabel::Chat, key(9), vec![0x82, 0x18, 0x39, 0xa0]),
    ];
    for n in 2..=3 {
        let text = if tc.draw(gs::booleans()) {
            "λ".repeat(16_385)
        } else {
            String::new()
        };
        inputs.push(chat(
            key(n),
            ChatPayload::Edit {
                mentioned_member_ids: None,
                posted_time_ms: at,
                target: reply,
                text,
                link_preview: None,
                // A member claims what only a bridge may.
                origin: tc
                    .draw(gs::booleans())
                    .then(|| Box::new(model::outside_change(2))),
            },
        ));
    }
    // Nothing takes back one that must not be shown, or it would be gone before
    // most of the comparisons.
    for (n, desired, emoji) in [
        (4, ReactionState::Present, emoji),
        (5, ReactionState::Absent, "🙂".into()),
    ] {
        inputs.push(chat(
            key(n),
            ChatPayload::Reaction {
                posted_time_ms: at,
                target: reply,
                desired,
                emoji,
            },
        ));
    }
    let withdrawal = if tc.draw(gs::booleans()) {
        tc.event("owner withdraw");
        key(6)
    } else {
        tc.event("other author withdraw");
        MessageRef {
            device: root.device,
            ..key(6)
        }
    };
    inputs.push(chat(
        withdrawal,
        ChatPayload::Withdraw {
            posted_time_ms: at,
            target: reply,
        },
    ));
    inputs
}

// Bias generation toward a dependency that appears or disappears after
// several replies. A uniform draw rarely puts all edges on the same cycle.
fn chain(tc: &TestCase, allow_circle: bool) -> Vec<Delivery> {
    let n = tc.draw(gs::integers::<u64>().min_value(3).max_value(7));
    let device = tc.draw(gs::integers::<u8>().min_value(1).max_value(2));
    let mut inputs = Vec::new();
    for i in 1..=n + 1 {
        let key = id(device, if i > n { 1 } else { i });
        let parent = match i {
            1 => allow_circle.then(|| id(device, n)),
            _ if i > n => None,
            _ => Some(id(device, i - 1)),
        };
        let at = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
        inputs.push(fact(
            FeatureLabel::Chat,
            key,
            encode(&post(at, format!("reply {i}"), parent)).unwrap(),
        ));
    }
    inputs
}

// The old root becomes a reply to its own descendant. Even self-links
// and cycles are ordinary display data; side branches stay put.
fn reversal(tc: &TestCase, n: u64) -> Vec<Delivery> {
    let branches = tc.draw(gs::integers::<u64>().max_value(3));
    let at = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
    tc.event(format!("reversed chain of {n}"));
    tc.event(format!("{branches} side branches"));
    let event = |i, stamp, parent| {
        let payload = post(stamp, format!("post {i}"), parent);
        fact(FeatureLabel::Chat, id(1, i), encode(&payload).unwrap())
    };
    let mut inputs = vec![event(1, at, None)];
    for i in 2..=n {
        inputs.push(event(i, at, Some(id(1, i - 1))));
    }
    for i in 1..=branches {
        inputs.push(event(n + i, at + 2, Some(id(1, 1))));
    }
    inputs.push(event(1, at + 1, Some(id(1, n))));
    inputs
}

// Generate dependencies, not just independent facts. Each shape goes
// through the same prefix, restart, duplicate, rebuild and peer checks.
#[hegel::test(test_cases = 240, show_statistics = true)]
fn related_histories_match_the_plain_fold(tc: TestCase) {
    use History::{InOrder, OpaqueUpgrade, Shuffled};
    let shape = tc.draw(gs::integers::<u8>().max_value(11));
    let event = |i, stamp, parent: Option<u64>| {
        let p = post(stamp, format!("item {i}"), parent.map(|j| id(1, j)));
        fact(FeatureLabel::Chat, id(1, i), encode(&p).unwrap())
    };
    let (inputs, history) = match shape {
        0 => {
            tc.event("shared ids");
            (shared_ids(&tc), Shuffled)
        }
        1 | 2 => {
            tc.event("reply mutations");
            (mutations(&tc), Shuffled)
        }
        3..=5 => {
            tc.event("chain");
            (chain(&tc, shape != 3), Shuffled)
        }
        6 | 7 => {
            let n = if shape == 6 {
                1
            } else {
                tc.draw(gs::integers::<u64>().min_value(2).max_value(7))
            };
            (reversal(&tc, n), InOrder)
        }
        8 => {
            // Only the middle post's signed time changes.
            tc.event("signed time only");
            let at = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
            (
                vec![
                    event(1, at, Some(3)),
                    event(2, at, Some(1)),
                    event(3, at, Some(2)),
                    event(2, at + 1, Some(1)),
                ],
                InOrder,
            )
        }
        9 => {
            tc.event("break backwards cycle");
            let at = tc.draw(gs::integers::<i64>().min_value(3).max_value(100));
            (
                vec![
                    event(1, at, Some(3)),
                    event(2, at / 2, Some(1)),
                    event(3, 0, Some(2)),
                    event(1, at, None),
                ],
                InOrder,
            )
        }
        10 => {
            tc.event("late or replaced parent");
            let mut inputs = vec![];
            let (parent, reply) = match tc.draw(gs::integers::<u8>().max_value(3)) {
                0 => (200, 201),
                1 => (200, 50),
                2 => {
                    inputs.push(event(2, 100, None));
                    (200, 101)
                }
                _ => {
                    tc.event("maximum stamp");
                    (253_402_300_799_999, 253_402_300_799_999)
                }
            };
            inputs.extend([event(1, reply, Some(2)), event(2, parent, None)]);
            (inputs, InOrder)
        }
        _ => {
            tc.event("formerly unknown edit");
            (
                vec![event(1, 1, None), steps::edit(seed_aud(1), 1, 2)],
                OpaqueUpgrade,
            )
        }
    };
    exercise(&tc, inputs, history);
}

// The same prefix checks also apply as a parent goes from absent to
// damaged to readable, including opposite delivery orders on another store.
#[hegel::test(test_cases = 30, show_statistics = true)]
fn repairing_a_parent_leaves_other_items_unchanged(tc: TestCase) {
    let stamp = tc.draw(gs::integers::<i64>().min_value(1).max_value(3));
    let parent = id(1, 1);
    let n = tc.draw(gs::integers::<u64>().min_value(1).max_value(5));
    tc.event(format!("{n} replies"));
    let mut replies = Vec::new();
    for i in 1..=n {
        let payload = post(stamp, format!("reply {i}"), Some(id(1, i)));
        replies.push(fact(
            FeatureLabel::Chat,
            id(1, i + 1),
            encode(&payload).unwrap(),
        ));
    }
    let damaged = fact(FeatureLabel::Chat, parent, vec![0xff]);
    let repaired = fact(
        FeatureLabel::Chat,
        parent,
        encode(&post(stamp, "root".into(), None)).unwrap(),
    );
    replies.push(damaged);
    for end in (1..replies.len()).rev() {
        let i = tc.draw(gs::integers::<usize>().max_value(end));
        replies.swap(i, end);
    }
    if tc.draw(gs::booleans()) {
        replies.push(repaired);
    }
    exercise(&tc, replies, History::InOrder);
}

#[test]
fn model_top_and_stamp_do_not_overflow_at_clock_bounds() {
    assert_eq!(
        saved::top(i64::MIN, [0, saved::CEILING, saved::MAX_STAMP]),
        None
    );
    assert_eq!(
        saved::top(
            i64::MIN,
            [i64::MIN, i64::MIN + saved::DAY - 1, i64::MIN + saved::DAY]
        ),
        Some(i64::MIN + saved::DAY - 1)
    );
    assert_eq!(
        saved::stamp(i64::MIN, saved::Rule::Follow(None)),
        Some(i64::MIN)
    );
    assert_eq!(
        saved::stamp(i64::MAX, saved::Rule::Follow(Some(i64::MAX))),
        Some(saved::MAX_STAMP)
    );
}
