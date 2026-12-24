//! P-B. Drive the actual transaction and restart path. The oracle knows
//! only the winning input facts, never the store's groups or arrival order.
#[path = "support/feature_model.rs"]
mod model;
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
use lalia_core::{CURRENT_VIEW_VERSION, CoreConfig, CoreStore, snapshot};
use lalia_node::{AcceptedInput, ChatFeature, ChatStatus, UnreadCount, builtin_features};
use lalia_proto::chat::{
    AuthorId, ChatPayload, MessageRef, ReactionState, derive_personal_replica_id,
};
use lalia_proto::ids::{AudienceId, NetworkId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};
use test_common::*;

use model::{Facts, Input, ScopedKey};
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
    }
    store
}

fn receive(store: &mut CoreStore, input: Delivery) {
    let entry = staging::delivery(store, input.0, &input.1);
    store::receive(store, input.1, entry);
}

#[derive(Default)]
struct Tape {
    facts: Facts,
    // Saved with the entry. No view may depend on it.
    received: BTreeMap<ScopedKey, i64>,
    // The public hour of an entry, if it was saved by an app that knew its
    // feature. Without a readable time it is the saved stamp.
    hours: BTreeMap<ScopedKey, Option<i64>>,
    history: saved::History<ScopedKey, Item, (FeatureLabel, AuthorId, Vec<u8>)>,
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
        let before = self.history.nr();
        self.history.accept(saved::Entry {
            id: key,
            item: (!item.is_empty()).then_some((key.0, feature, item)),
            value: (feature, write.author, write.payload.clone()),
        });
        if self.history.nr() == before {
            return; // Retransmission cannot move the original receipt time.
        }
        self.received.insert(key, write.received_ms);
        let hour = (!opaque).then_some(store::DAMAGED_MS);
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

fn fact(label: FeatureLabel, key: MessageRef, bytes: Vec<u8>, at: i64) -> Delivery {
    (
        label,
        AcceptedInput {
            chat: seed_aud(1),
            device: key.device,
            event_id: key.event_id,
            author: AuthorId::Member(seed_member(if key.device == seed_dev(1) { 1 } else { 2 })),
            signed_time_ms: None,
            received_ms: at,
            payload: bytes,
        },
    )
}

fn post(at: i64, text: String, reply_to: Option<MessageRef>) -> ChatPayload {
    ChatPayload::Post {
        posted_time_ms: at,
        text,
        reply_to,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        bridge_author: None,
        sent_ms: None,
        count: Some(lalia_proto::chat::Count { now: 1, prev: 0 }),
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

fn draw(tc: &TestCase, label: FeatureLabel, key: MessageRef, damage: bool) -> Delivery {
    tc.event(format!("feature {label:?}"));
    let posted_time_ms = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
    let received = tc.draw(gs::integers::<i64>().min_value(0).max_value(4));
    let bytes = match label {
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
                match tc.draw(gs::integers::<u8>().max_value(if damage { 7 } else { 6 })) {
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
                            posted_time_ms,
                            target,
                            text: text(),
                            link_preview: None,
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
                    _ => {
                        tc.event("damaged payload");
                        return fact(label, key, vec![0xff], received);
                    }
                };
            if let ChatPayload::Post { sent_ms: shown, .. } = &mut payload {
                *shown = sent_ms;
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
        FeatureLabel::Personal => unreachable!("Personal uses the mixed saved-history schedule"),
        FeatureLabel::Calendar
        | FeatureLabel::Folders
        | FeatureLabel::Notes
        | FeatureLabel::Bridge
        | FeatureLabel::Unknown(_) => encode(&posted_time_ms).unwrap(),
    };
    fact(label, key, bytes, received)
}

fn check_chat(
    saved: &sql::Saved,
    tape: &Tape,
    view: &model::View,
    runs: &Runs,
    phase: &str,
) -> BTreeMap<AudienceId, u64> {
    // T3: every unreadable payload has its own number-keyed notice.
    let mut damage = BTreeSet::new();
    for (key, msg) in view {
        if msg.is_none() {
            let f = &tape.facts[key];
            let place = tape.hours[key].unwrap_or(store::DAMAGED_MS);
            damage.insert((key.0, f.arrival, place));
        }
    }
    let mut unseen: BTreeSet<_> = view
        .iter()
        .filter_map(|(k, v)| v.as_ref().map(|_| *k))
        .collect();
    let mut counts = BTreeMap::<AudienceId, u64>::new();
    for row in &saved.items {
        if let Some((nr, place)) = row.damage() {
            assert_eq!(row.feature, FeatureLabel::Chat);
            assert!(
                damage.remove(&(row.chat, nr, place)),
                "{phase}: unexpected damage {nr} at {place}"
            );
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
    // Other handlers currently have no disposable view. Check exact facts,
    // including opaque payloads, and all re-extracted metadata for every label.
    let saved = sql::read(sql::collect(snapshot(store, None).unwrap()));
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
                (None, Some(None)) => tape.hours[&(chat, key)],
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
        assert_eq!(
            row.received,
            tape.received[&(chat, key)],
            "{phase}: received"
        );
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
        let counts = check_chat(&saved, tape, view, runs, phase);
        for &chat in facts.keys().map(|(chat, _)| chat).collect::<BTreeSet<_>>() {
            let bound = view.keys().filter(|(c, _)| *c == chat).count();
            let page = window::pages(bound, 2, |cursor, limit| {
                store.window::<ChatFeature>(chat, cursor, limit).unwrap()
            });
            let (status, unread) = lalia_core::RebuildWorker::default()
                .chat_state(store, chat)
                .unwrap();
            assert_eq!(status, page.status);
            assert!(!page.has_more, "{phase}: extra rows in {chat:?}");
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
                assert!(page.rows.is_empty());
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
                    target: key,
                    posted_time_ms: 0,
                    text: "new".into(),
                    link_preview: None,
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
            // Notices appear at classification. A previously opaque
            // item has no projection until the whole key settles.
            view = model::view(&interpreted);
            view.retain(|&(chat, id), message| {
                message.is_none() || !pending.contains(&(chat, FeatureLabel::Chat, model::item(id)))
            });
        }
        check(store, &tape, Some(&view), runs, "resumed rebuild");
    });
    if upgrade {
        assert_eq!(interpreted.len(), winners.len());
    }
    for chat in chats {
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
}

fn mixed(tc: &TestCase, damage: bool) -> Vec<Delivery> {
    let mut events = Vec::new();
    assert!(matches!(
        FeatureLabel::from_tag(4),
        FeatureLabel::Unknown(_)
    ));
    for label in [0, 1, 2, 3, 4, 5, 57].map(FeatureLabel::from_tag) {
        events.push(draw(
            tc,
            label,
            id(1, 100 + u64::from(label.to_tag())),
            damage,
        ));
    }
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
        for (key, payload, received) in [
            (id(1, 2), post(parent_at, "parent".into(), None), parent_at),
            (
                id(1, 1),
                post(parent_at + 1, "reply".into(), Some(id(1, 2))),
                at,
            ),
        ] {
            let mut write = fact(FeatureLabel::Chat, key, encode(&payload).unwrap(), received);
            write.1.chat = chat;
            tape.record(&write, false);
            receive(&mut store, write);
        }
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
            let mut write = fact(FeatureLabel::Chat, key, encode(&payload).unwrap(), at);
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
                    posted_time_ms: at,
                    target,
                    text: format!("edited in {chat}"),
                    link_preview: None,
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
    let chat = |key, payload| fact(FeatureLabel::Chat, key, encode(&payload).unwrap(), at);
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
        fact(FeatureLabel::Chat, key(9), vec![0x82, 0x18, 0x39, 0xa0], at),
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
                posted_time_ms: at,
                target: reply,
                text,
                link_preview: None,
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
            at,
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
        fact(FeatureLabel::Chat, id(1, i), encode(&payload).unwrap(), at)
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
    let event = |i, stamp, parent: Option<u64>, received| {
        let p = post(stamp, format!("item {i}"), parent.map(|j| id(1, j)));
        fact(FeatureLabel::Chat, id(1, i), encode(&p).unwrap(), received)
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
                    event(1, at, Some(3), at),
                    event(2, at, Some(1), at),
                    event(3, at, Some(2), at),
                    event(2, at + 1, Some(1), at),
                ],
                InOrder,
            )
        }
        9 => {
            tc.event("break backwards cycle");
            let at = tc.draw(gs::integers::<i64>().min_value(3).max_value(100));
            (
                vec![
                    event(1, at, Some(3), at),
                    event(2, at / 2, Some(1), at / 2),
                    event(3, 0, Some(2), 0),
                    event(1, at, None, at),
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
                    inputs.push(event(2, 100, None, 100));
                    (200, 101)
                }
                _ => {
                    tc.event("maximum stamp");
                    (253_402_300_799_999, 253_402_300_799_999)
                }
            };
            inputs.extend([event(1, reply, Some(2), 110), event(2, parent, None, 210)]);
            (inputs, InOrder)
        }
        _ => {
            tc.event("formerly unknown edit");
            (
                vec![event(1, 1, None, 1), steps::edit(seed_aud(1), 1, 2)],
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
            stamp,
        ));
    }
    let damaged = fact(FeatureLabel::Chat, parent, vec![0xff], stamp);
    let repaired = fact(
        FeatureLabel::Chat,
        parent,
        encode(&post(stamp, "root".into(), None)).unwrap(),
        stamp,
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
