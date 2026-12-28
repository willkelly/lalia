//! Saved rows are rebuilt only when a `VIEW_VERSION` differs from the saved one.
//! It is the digest of what fixed inputs become, so two branches that change a
//! view differ in that line, and what is merged from them has its own.
//!
//! If a rule can change a saved view of existing data, include an input that
//! shows it. No Lalia or bridge writer sent null for an empty optional map
//! field, so the stricter null check changes no such view. Keep those cases
//! in the wire, feature and peer tests, outside the digest.
//!
//! The digest is taken over Debug text. A new compiler or library, or a renamed
//! field, can change it with no rule changed: then too every store is rebuilt
//! once, which takes long with a large history.

use std::collections::{BTreeMap, BTreeSet};

use hegel::{Hegel, TestCase, generators as gs};
use lalia_contract::{AimOutcome, FeatureOps, RawEntryRow, Reduction, WriteWho, default_item_key};
use lalia_features::{builtin_features, chat_item_key, feature};
use lalia_proto::chat::{
    AttachmentRef, AuthorId, ChatPayload, Count, LinkPreview, MessageRef, Poll, PollChoice,
    ReactionState,
};
use lalia_proto::folders::FoldersPayload;
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, MemberId};
use lalia_proto::notes::{
    Change, Character, Create, Delete, NotePayload, Out, Place, Put, Restore, run_check,
};
use lalia_proto::origin::{Changing, Fixed, Origin, Reactions};
use lalia_proto::personal::{AlertLevel, PersonalPayload, Setting};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{encode, field};

const UNKNOWN_KIND: &[u8] = &[0x82, 0x18, 0x63, 0xa0];
const DAMAGED: &[u8] = &[0xff];

/// The author and payload of each entry, in arrival order.
fn fixture(label: FeatureLabel) -> Vec<(u8, Vec<u8>)> {
    match label {
        FeatureLabel::Chat => chat(),
        FeatureLabel::App => app(),
        FeatureLabel::Folders => folders(),
        FeatureLabel::Personal => personal(),
        FeatureLabel::Notes => notes(),
        FeatureLabel::Calendar
        | FeatureLabel::Bridge
        | FeatureLabel::Page
        | FeatureLabel::Unknown(_) => panic!("add fixed inputs for {label:?}"),
    }
}

fn app() -> Vec<(u8, Vec<u8>)> {
    // The same opaque package on a root and an operation by another member.
    let head = concat!(
        "001903e8025824",
        "1111111111111111111111111111111111111111111111111111111111111111",
        "6c6973740301040205"
    );
    let reference = concat!(
        "0684",
        "58200000000000000000000000000000000000000000000000000000000000000000",
        "58200101010101010101010101010101010101010101010101010101010101010101",
        "5000000000000000000000000000000000",
        "58204444444444444444444444444444444444444444444444444444444444444444"
    );
    let root = hex::decode(format!("a5{head}40")).unwrap();
    let child = hex::decode(format!("a6{head}42ff00{reference}")).unwrap();
    let body = |n| {
        let mut raw = hex::decode(format!("a5{head}59{n:04x}")).unwrap();
        raw.extend(vec![7; n]);
        raw
    };
    vec![
        (1, root),
        (2, child.clone()),
        (2, with_field(&child, 31)),
        (2, with_field(&child, 32)),
        (1, body(1024)),
        (1, body(1025)),
        (1, vec![0xa1, 0, 1]),
        (1, DAMAGED.to_vec()),
    ]
}

fn device(author: u8) -> DeviceId {
    DeviceId::from_bytes([author; 32])
}

fn event(index: usize) -> EventId {
    EventId::from_bytes([u8::try_from(index).unwrap(); 16])
}

const BRIDGE: u8 = 9;

fn author(by: u8) -> AuthorId {
    match by {
        BRIDGE => AuthorId::Device(device(by)),
        _ => AuthorId::Member(MemberId::from_bytes([by; 32])),
    }
}

/// Two messages from outside, one of them not readable at first, and what
/// changes them. A member who claims the same is not believed.
fn mirrored(first: usize) -> Vec<(u8, Vec<u8>)> {
    let fixed = |writer: Option<u64>| Fixed {
        id: 7,
        writer,
        name: writer.map(|_| "Ada".into()),
        notice: Some("words of the bridge".into()),
        ..Fixed::default()
    };
    let post = |writer| ChatPayload::Post {
        poll: None,
        posted_time_ms: 5_000,
        text: "outside".into(),
        reply_to: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: Some(Box::new(Origin {
            fixed: fixed(writer),
            now: Changing::default(),
        })),
        sent_ms: None,
        count: None,
    };
    let edit = |by: u8, index, now| ChatPayload::Edit {
        mentioned_member_ids: None,
        posted_time_ms: 5_001,
        target: MessageRef {
            device: device(by),
            event_id: event(first + index),
        },
        text: "outside".into(),
        link_preview: None,
        origin: Some(Box::new(now)),
    };
    let reactions = Changing {
        reactions: Some(vec![Reactions {
            emoji: None,
            name: "x".into(),
            count: 2,
        }]),
        ..Changing::default()
    };
    let edited = Changing {
        edited_ms: Some(5),
        fixed: Some(fixed(Some(10))),
        ..Changing::default()
    };
    let entries = [
        (BRIDGE, post(Some(8))),
        (BRIDGE, post(None)),
        (1, post(Some(8))),
        (BRIDGE, edit(BRIDGE, 0, reactions.clone())),
        (BRIDGE, edit(BRIDGE, 1, edited)),
        (1, edit(1, 2, reactions)),
    ];
    let encoded = |(by, payload)| (by, encode(&payload).unwrap());
    entries.map(encoded).to_vec()
}

fn chat() -> Vec<(u8, Vec<u8>)> {
    let message = |index| MessageRef {
        device: device(1),
        event_id: event(index),
    };
    let preview = LinkPreview {
        url: "https://example.com".into(),
        host: "example.com".into(),
        title: Some("Example".into()),
        summary: Some("Summary".into()),
    };
    let post = |reply_to| ChatPayload::Post {
        posted_time_ms: 1_000,
        text: "post".into(),
        reply_to,
        attachments: Some(vec![AttachmentRef {
            blob_hash: BlobHash::from_bytes([9; 32]),
            size: 12,
            name: "a.png".into(),
            mime: Some("image/png".into()),
            blind_ref: None,
            width: Some(3),
            height: Some(2),
        }]),
        link_preview: Some(preview.clone()),
        mentioned_member_ids: Some(vec![MemberId::from_bytes([2; 32])]),
        origin: None,
        sent_ms: Some(900),
        count: Some(Count { now: 1, prev: 0 }),
        poll: None,
    };
    let edit = |target, text: &str| ChatPayload::Edit {
        mentioned_member_ids: None,
        posted_time_ms: 2_000,
        target,
        text: text.into(),
        link_preview: Some(preview.clone()),
        origin: None,
    };
    let reaction = |posted_time_ms, target, desired, emoji: &str| ChatPayload::Reaction {
        posted_time_ms,
        target,
        emoji: emoji.into(),
        desired,
    };
    let react = |posted_time_ms, target, desired| reaction(posted_time_ms, target, desired, "🔥");
    let (longest, longer) = ("a".repeat(128), "a".repeat(129));
    let withdraw = ChatPayload::Withdraw {
        posted_time_ms: 3_000,
        target: message(1),
    };
    let mut poll = post(None);
    if let ChatPayload::Post { poll, .. } = &mut poll {
        *poll = Some(Poll {
            choices: ["a", "b", "c"]
                .map(|text| PollChoice { text: text.into() })
                .into(),
            most: Some(2),
        });
    }
    let vote = |posted_time_ms, choices| ChatPayload::Vote {
        posted_time_ms,
        target: message(13),
        choices,
    };
    let close = |posted_time_ms, closed| ChatPayload::Close {
        posted_time_ms,
        target: message(13),
        closed,
        seen: closed.then(|| vec![1, 0, 1]),
    };
    // Message 0 is edited, 1 is withdrawn and 2 stays as posted. Message 13
    // is a poll with a replaced, an impossible and a late vote.
    let mut entries: Vec<_> = [
        (1, post(None)),
        (1, post(Some(message(0)))),
        (1, post(None)),
        (1, edit(message(0), "edited")),
        (2, edit(message(0), "not the creator")),
        (2, react(2_000, message(0), ReactionState::Present)),
        (3, react(2_000, message(0), ReactionState::Present)),
        (3, react(2_001, message(0), ReactionState::Absent)),
        (2, react(2_000, message(1), ReactionState::Present)),
        (
            2,
            reaction(2_002, message(0), ReactionState::Present, &longest),
        ),
        (
            2,
            reaction(2_002, message(0), ReactionState::Present, &longer),
        ),
        (2, reaction(2_002, message(0), ReactionState::Present, " ")),
        (1, withdraw),
        (1, poll),
        (2, vote(2_000, 0b001)),
        (2, vote(2_001, 0b110)),
        (3, vote(2_000, 0b111)),
        (1, close(2_000, false)),
        (1, close(2_001, true)),
        (2, close(2_002, false)),
        (1, vote(2_002, 0b100)),
    ]
    .iter()
    .map(|(author, payload)| (*author, encode(payload).unwrap()))
    .collect();
    entries.extend([(1, UNKNOWN_KIND.to_vec()), (1, DAMAGED.to_vec())]);
    // The next free kind, as a message of its own and as a change of one.
    // Whoever takes the number puts the next one here.
    let free = 7u32;
    let own = (free, BTreeMap::from([(0u32, 4_000i64)]));
    let change = (free, UnknownChange(4_001, message(0)));
    let retired = (4u32, BTreeMap::from([(0u32, 4_002i64)]));
    entries.extend([
        (1, encode(&own).unwrap()),
        (2, encode(&change).unwrap()),
        (1, encode(&retired).unwrap()),
    ]);
    // A post with only text, then one with a field that may be ignored.
    let plain = encode(&ChatPayload::Post {
        sent_ms: None,
        posted_time_ms: 1_000,
        text: "plain".into(),
        reply_to: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        count: None,
        poll: None,
    })
    .unwrap();
    entries.extend([(1, plain.clone()), (1, with_field(&plain, 32))]);
    // Every kind once with its next free low key. Whoever takes the number
    // puts the next one here.
    for (free, payload) in [
        (11, plain),
        (5, encode(&edit(message(0), "later")).unwrap()),
        (2, entries[12].1.clone()),
        (4, entries[5].1.clone()),
        // On the poll, these replace what their writers sent before.
        (3, encode(&vote(2_003, 0b001)).unwrap()),
        (3, encode(&close(2_003, true)).unwrap()),
    ] {
        entries.push((1, with_field(&payload, free)));
    }
    entries.extend(mirrored(entries.len()));
    entries
}

#[derive(minicbor::Encode)]
#[cbor(map)]
struct UnknownChange(#[n(0)] i64, #[n(1)] MessageRef);

/// One more field at the end of the payload map.
fn with_field(payload: &[u8], key: u8) -> Vec<u8> {
    let mut later = payload.to_vec();
    let map = later.iter().position(|b| b & 0xe0 == 0xa0).unwrap();
    later[map] += 1;
    later.extend(encode(&key).unwrap());
    later.push(0xf5);
    later
}

fn personal_before_discord() -> Vec<(u8, Vec<u8>)> {
    let [chat, other] = [7, 8].map(|n| AudienceId::from_bytes([n; 32]));
    let mut entries: Vec<_> = [
        (1_000, Setting::Mute(chat, true)),
        (1_000, Setting::Mute(other, true)),
        (1_500, Setting::Mute(other, false)),
        (1_000, Setting::Dim(chat, true)),
        (1_000, Setting::Read(chat, device(2), 7)),
        (2_000, Setting::Alert(chat, Some(AlertLevel::Mentions))),
    ]
    .into_iter()
    .map(|(stamp_ms, setting)| (1, encode(&PersonalPayload { stamp_ms, setting }).unwrap()))
    .collect();
    let later = with_field(&entries[0].1, 2);
    entries.extend([(1, later), (1, DAMAGED.to_vec())]);
    entries
}

fn personal() -> Vec<(u8, Vec<u8>)> {
    let mut entries = personal_before_discord();
    for (stamp_ms, writer) in [(3_000, std::num::NonZeroU64::new(u64::MAX)), (4_000, None)] {
        let setting = Setting::DiscordMe(writer);
        entries.push((1, encode(&PersonalPayload { stamp_ms, setting }).unwrap()));
    }
    entries
}

fn notes() -> Vec<(u8, Vec<u8>)> {
    let entry = |author, index| MessageRef {
        device: device(author),
        event_id: event(index),
    };
    let sent_ms = 900;
    let create = |stamp_ms, text: &str| {
        NotePayload::Create(Create {
            stamp_ms,
            sent_ms,
            text: text.into(),
        })
    };
    let beside = |entry, text, number| Character {
        entry,
        check: run_check(text),
        number,
    };
    let change = |note, stamp_ms, place, text: &str, out| {
        NotePayload::Change(Change {
            stamp_ms,
            note,
            sent_ms,
            put: Some(Put {
                place,
                text: text.into(),
            }),
            out,
        })
    };
    let delete = |note| {
        NotePayload::Delete(Delete {
            stamp_ms: 3_000,
            note,
            sent_ms,
        })
    };
    let (first, second, gone) = (entry(1, 0), entry(1, 1), entry(2, 99));
    let after = |number| Place::After(beside(first, "ab\ncd", number));
    let before = |number| Place::Before(beside(first, "ab\ncd", number));
    let out = Out {
        entry: first,
        check: run_check("ab\ncd"),
        ranges: vec![(1, 1), (3, 9)],
    };
    let mut entries: Vec<_> = [
        (1, create(1_000, "ab\ncd")),
        (1, create(1_001, "deleted")),
        // Two at each place, against the order of their keys and times.
        (3, change(first, 2_000, after(4), "[3]", None)),
        (2, change(first, 2_001, after(4), "[2]", None)),
        (3, change(first, 2_000, before(1), "(3)", None)),
        (2, change(first, 2_001, before(1), "(2)", Some(vec![out]))),
        (2, change(first, 2_002, Place::Start, "start", None)),
        // Its character is not here.
        (2, change(first, 2_003, after(5), "piece", None)),
        // The beginning of this one is not here.
        (3, change(gone, 2_004, Place::Start, "part", None)),
        (1, delete(first)),
        (2, delete(first)),
        (1, delete(second)),
        (
            3,
            NotePayload::Restore(Restore {
                stamp_ms: 2_500,
                note: first,
                sent_ms,
                deletes: vec![entry(1, 9), entry(2, 10)],
            }),
        ),
    ]
    .iter()
    .map(|(author, payload)| (*author, encode(payload).unwrap()))
    .collect();
    // {0: time, 1: note} of the next free kind, and a deletion with its next
    // free key. Whoever takes one of them puts the next one here.
    let on = |kind, more: &[u8]| {
        let mut bytes = vec![0x82, kind, 0xa3, 0, 1, 1];
        bytes.extend(encode(&second).unwrap());
        bytes.extend(more);
        bytes
    };
    entries.extend([
        (1, on(4, &[2, 1])),
        (1, {
            let mut bytes = on(2, &[2, 1, 3, 1]);
            bytes[2] = 0xa4;
            bytes
        }),
        (1, UNKNOWN_KIND.to_vec()),
        (1, DAMAGED.to_vec()),
    ]);
    entries
}

fn folders() -> Vec<(u8, Vec<u8>)> {
    let share = |index| MessageRef {
        device: device(1),
        event_id: event(index),
    };
    let list = |by, stamp_ms, index, key| {
        let payload = FoldersPayload::List {
            stamp_ms,
            share: share(index),
            hash: BlobHash::from_bytes([by; 32]),
            size: 12,
            files: 3,
            bytes: 40,
            device: device(key),
        };
        (by, encode(&payload).unwrap())
    };
    let new = FoldersPayload::Share {
        stamp_ms: 1_000,
        name: "Films".into(),
    };
    let new = (1, encode(&new).unwrap());
    let stop = |by, index| {
        let payload = FoldersPayload::Stop {
            stamp_ms: 4_000,
            share: share(index),
        };
        (by, encode(&payload).unwrap())
    };
    // Share 0 stays and has a list, 1 is stopped, 2 has no list yet.
    let mut entries = vec![
        new.clone(),
        new.clone(),
        new.clone(),
        list(1, 2_000, 0, 1),
        list(2, 3_000, 0, 1),
        list(2, 3_000, 0, 2),
        list(1, 3_000, 0, 2),
        stop(2, 0),
        list(1, 2_000, 1, 1),
        stop(1, 1),
        (1, UNKNOWN_KIND.to_vec()),
        (1, DAMAGED.to_vec()),
        (1, vec![0x82, 0x03, 0xa0]),
        (1, with_field(&new.1, 32)),
    ];
    for (free, (by, payload)) in [(3, new), (7, list(1, 5_000, 0, 1)), (2, stop(1, 0))] {
        entries.push((by, with_field(&payload, free)));
    }
    entries
}

#[test]
fn the_version_is_the_digest_of_the_view() {
    let versions = |ops: FeatureOps| {
        let entries = fixture(ops.label);
        // A declaration needs its own fixed prior inputs. Use today's
        // reader twice, so changing an older rule breaks the declaration.
        let previous = (ops.label == FeatureLabel::Personal).then(personal_before_discord);
        assert_eq!(
            previous.is_some(),
            ops.extends_view.is_some(),
            "{:?}",
            ops.label
        );
        if let Some(old) = &previous {
            assert!(entries.starts_with(old) && entries.len() > old.len());
        }
        let current = (ops.view_version, entries);
        ops.extends_view
            .zip(previous)
            .into_iter()
            .chain([current])
            .map(move |(version, entries)| (ops, version, entries))
    };
    let mut wrong = Vec::new();
    for (ops, version, entries) in builtin_features().into_iter().flat_map(versions) {
        let mut text = format!("{:?}\n", ops.roles());
        let mut items = BTreeMap::<_, Vec<_>>::new();
        for (index, (author, payload)) in entries.iter().enumerate() {
            let (device, event_id) = (device(*author), event(index));
            let (aim, stamp_ms, rank) = (ops.aim)(device, event_id, payload);
            let rank = rank.map(|r| (r.role, r.group));
            text += &format!("{aim:?} {stamp_ms} {rank:?}\n");
            let key = match aim {
                AimOutcome::Item(key) => key,
                AimOutcome::Newer { .. } | AimOutcome::Damaged { .. } | AimOutcome::Nothing => {
                    default_item_key(device, event_id)
                }
                AimOutcome::Failed { .. } => unreachable!("only the core says so"),
            };
            items.entry(key).or_default().push(RawEntryRow {
                device,
                event_id,
                author: Some(self::author(*author)),
                stamp_ms,
                nr: i64::try_from(index).unwrap() + 1,
                mark: false,
                payload,
            });
        }
        for (key, rows) in &mut items {
            // Also when the last entry has left the item.
            for left in [false, true] {
                rows.last_mut().unwrap().mark = left;
                for viewer in [None, Some(self::author(1)), Some(self::author(2))] {
                    let row =
                        (ops.fold_row)(key, rows, viewer).map(|p| (p.view, p.primary, p.effect));
                    text += &format!("{row:?}\n");
                }
            }
        }
        let hash = blake3::hash(text.as_bytes());
        let digest = u32::from_be_bytes(*hash.as_bytes().first_chunk().unwrap());
        if version != digest {
            let label = ops.label;
            wrong.push(format!(
                "{label:?}: expected {version:#010x}, digest is {digest:#010x}, for\n{text}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// An older version finds the message that a new kind changes only by this
/// rule, so breaking it would hide the entry there without a word.
#[test]
fn key_1_names_an_item_if_and_only_if_the_entry_changes_it() {
    for ops in builtin_features() {
        let entries = fixture(ops.label);
        let ids = || {
            (0..)
                .zip(&entries)
                .map(|(i, (a, _))| (device(*a), event(i)))
        };
        // One entry is for a note that is not here.
        let gone = (device(2), event(99));
        let items = ids().chain([gone]).map(|(d, e)| default_item_key(d, e));
        let items: BTreeSet<_> = items.collect();
        for ((author, event_id), (_, payload)) in ids().zip(&entries) {
            let own = default_item_key(author, event_id);
            let aim = (ops.aim)(author, event_id, payload).0;
            // What cannot be read changes nothing in any version.
            let readable = !matches!(aim, AimOutcome::Damaged { .. });
            let changed = if let AimOutcome::Item(key) = aim
                && key != own
                && items.contains(&key)
            {
                Some(key)
            } else {
                None
            };
            // The map of `[tag, {...}]`, or the payload itself.
            let map = payload.iter().position(|b| b & 0xe0 == 0xa0);
            let map = map.filter(|_| readable);
            let named = map.and_then(|at| field::<MessageRef>(&payload[at..], 1));
            assert_eq!(
                changed,
                named.map(chat_item_key),
                "{:?} {payload:x?}",
                ops.label
            );
        }
    }
}

/// One entry of the fixed inputs, by a drawn author.
#[derive(Clone)]
struct Written {
    index: usize,
    role: usize,
    author: u8,
    payload: Vec<u8>,
}

/// The row of an item, without the number of its last arrival. That also
/// counts what is ignored, and it is meant to: a person sees nothing of it.
/// Order, unread, "edited" and the right to edit all come from elsewhere.
fn shown(ops: &FeatureOps, item: &[u8], entries: &[&Written], viewer: u8) -> String {
    let rows: Vec<_> = entries
        .iter()
        .map(|e| {
            // The device of the fixed input stays, because it names the item.
            let (device, event_id) = (device(fixture(ops.label)[e.index].0), event(e.index));
            RawEntryRow {
                device,
                event_id,
                author: Some(author(e.author)),
                stamp_ms: (ops.aim)(device, event_id, &e.payload).1,
                nr: i64::try_from(e.index).unwrap() + 1,
                mark: false,
                payload: &e.payload,
            }
        })
        .collect();
    let row = (ops.fold_row)(item, &rows, Some(author(viewer))).map(|mut p| {
        p.view.changed = 0;
        (p.view, p.primary, p.effect)
    });
    format!("{row:?}")
}

/// Some entries of the fixed inputs, each by anyone and in any order. The
/// row is the same without the changes whose author may not make them.
/// Returns the roles in which such a change would have shown, had the
/// creator made it.
fn others_change_nothing(tc: &TestCase, ops: &FeatureOps) -> BTreeSet<usize> {
    let person = || tc.draw(gs::integers::<u8>().min_value(1).max_value(3));
    let mut items = BTreeMap::<_, (Option<u8>, Vec<Written>)>::new();
    for (index, (by, payload)) in fixture(ops.label).into_iter().enumerate() {
        let (device, event_id) = (device(by), event(index));
        let (AimOutcome::Item(key), _, Some(rank)) = (ops.aim)(device, event_id, &payload) else {
            continue;
        };
        if tc.draw(gs::integers::<u8>().max_value(3)) == 0 {
            continue;
        }
        let written = Written {
            index,
            role: rank.role,
            author: person(),
            payload,
        };
        let first = ops.roles()[rank.role] == Reduction::Identity;
        assert!(!first || key == default_item_key(device, event_id));
        let (creator, entries) = items.entry(key).or_default();
        if first {
            *creator = Some(written.author);
        }
        let at = tc.draw(gs::integers::<usize>().max_value(entries.len()));
        entries.insert(at, written);
    }
    let viewer = person();
    let mut reached = BTreeSet::new();
    for (key, (creator, entries)) in items {
        let (ignored, counting): (Vec<_>, Vec<_>) = entries.iter().partition(|e| {
            ops.roles()[e.role].who() == WriteWho::Creator && creator != Some(e.author)
        });
        let without = shown(ops, &key, &counting, viewer);
        let all: Vec<_> = entries.iter().collect();
        assert_eq!(
            shown(ops, &key, &all, viewer),
            without,
            "{:?}: a change by someone who may not make it shows",
            ops.label
        );
        for e in ignored {
            let Some(author) = creator else { continue };
            let own = Written {
                author,
                ..e.clone()
            };
            let with: Vec<_> = counting.iter().copied().chain([&own]).collect();
            if shown(ops, &key, &with, viewer) != without {
                reached.insert(e.role);
            }
        }
    }
    reached
}

#[test]
fn a_change_by_someone_else_counts_for_nothing() {
    for ops in builtin_features() {
        let mut reached = BTreeSet::new();
        Hegel::new(|tc| reached.extend(others_change_nothing(&tc, &ops))).run();
        let roles = ops.roles().iter().enumerate();
        let only = roles.filter(|(_, rule)| rule.who() == WriteWho::Creator);
        let only: BTreeSet<_> = only.map(|(role, _)| role).collect();
        let label = ops.label;
        assert_eq!(reached, only, "{label:?}: add fixed inputs for each role");
    }
}

#[test]
fn each_label_registers_its_own_feature() {
    for &label in FeatureLabel::ALL_KNOWN {
        assert_eq!(FeatureLabel::from_tag(label.to_tag()), label);
        assert!(feature(label).is_none_or(|ops| ops.label == label));
    }
}
