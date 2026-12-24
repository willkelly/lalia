//! Saved rows are rebuilt only when a `VIEW_VERSION` differs from the saved one.
//! It is the digest of what fixed inputs become, so two branches that change a
//! view differ in that line, and what is merged from them has its own.
//!
//! A rule that no input here touches can change without the digest. Then add an
//! input that shows it: that changes the digest too.
//!
//! The digest is taken over Debug text. A new compiler or library, or a renamed
//! field, can change it with no rule changed: then too every store is rebuilt
//! once, which takes long with a large history.

use std::collections::{BTreeMap, BTreeSet};

use hegel::{Hegel, TestCase, generators as gs};
use lalia_contract::{AimOutcome, FeatureOps, RawEntryRow, Reduction, WriteWho, default_item_key};
use lalia_features::{builtin_features, feature};
use lalia_proto::chat::{
    AttachmentRef, AuthorId, ChatPayload, Count, LinkPreview, MessageRef, ReactionState,
};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, MemberId};
use lalia_proto::personal::{AlertLevel, PersonalPayload, Setting};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;

const UNKNOWN_KIND: &[u8] = &[0x82, 0x18, 0x63, 0xa0];
const DAMAGED: &[u8] = &[0xff];

/// The author and payload of each entry, in arrival order.
fn fixture(label: FeatureLabel) -> Vec<(u8, Vec<u8>)> {
    match label {
        FeatureLabel::Chat => chat(),
        FeatureLabel::Personal => personal(),
        FeatureLabel::Calendar
        | FeatureLabel::Folders
        | FeatureLabel::Notes
        | FeatureLabel::Bridge
        | FeatureLabel::Unknown(_) => panic!("add fixed inputs for {label:?}"),
    }
}

fn device(author: u8) -> DeviceId {
    DeviceId::from_bytes([author; 32])
}

fn event(index: usize) -> EventId {
    EventId::from_bytes([u8::try_from(index).unwrap(); 16])
}

fn member(author: u8) -> AuthorId {
    AuthorId::Member(MemberId::from_bytes([author; 32]))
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
        bridge_author: Some("Ada".into()),
        sent_ms: Some(900),
        count: Some(Count { now: 1, prev: 0 }),
    };
    let edit = |target, text: &str| ChatPayload::Edit {
        posted_time_ms: 2_000,
        target,
        text: text.into(),
        link_preview: Some(preview.clone()),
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
    // Message 0 is edited, 1 is withdrawn and 2 stays as posted.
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
    ]
    .iter()
    .map(|(author, payload)| (*author, encode(payload).unwrap()))
    .collect();
    entries.extend([(1, UNKNOWN_KIND.to_vec()), (1, DAMAGED.to_vec())]);
    // A post with only text, then one with a field that may be ignored.
    let plain = encode(&ChatPayload::Post {
        sent_ms: None,
        posted_time_ms: 1_000,
        text: "plain".into(),
        reply_to: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        bridge_author: None,
        count: None,
    })
    .unwrap();
    entries.extend([(1, plain.clone()), (1, with_field(&plain, 32))]);
    // Every kind once with its next free low key. Whoever takes the number
    // puts the next one here.
    for (free, payload) in [
        (9, plain),
        (4, encode(&edit(message(0), "later")).unwrap()),
        (2, entries[9].1.clone()),
        (4, entries[5].1.clone()),
    ] {
        entries.push((1, with_field(&payload, free)));
    }
    entries
}

/// One more field at the end of the payload map.
fn with_field(payload: &[u8], key: u8) -> Vec<u8> {
    let mut later = payload.to_vec();
    let map = later.iter().position(|b| b & 0xe0 == 0xa0).unwrap();
    later[map] += 1;
    later.extend(encode(&key).unwrap());
    later.push(0xf5);
    later
}

fn personal() -> Vec<(u8, Vec<u8>)> {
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

#[test]
fn the_version_is_the_digest_of_the_view() {
    let mut wrong = Vec::new();
    for ops in builtin_features() {
        let entries = fixture(ops.label);
        let mut text = format!("{:?}\n", ops.roles());
        let mut items = BTreeMap::<_, Vec<_>>::new();
        for (index, (author, payload)) in entries.iter().enumerate() {
            let (device, event_id) = (device(*author), event(index));
            let (aim, stamp_ms, rank) = (ops.aim)(device, event_id, payload);
            let rank = rank.map(|r| (r.role, r.group));
            text += &format!("{aim:?} {stamp_ms} {rank:?}\n");
            let key = match aim {
                AimOutcome::Item(key) => key,
                AimOutcome::ForwardUnknown { .. } | AimOutcome::Damaged { .. } => {
                    default_item_key(device, event_id)
                }
                AimOutcome::Failed { .. } => unreachable!("only the core says so"),
            };
            items.entry(key).or_default().push(RawEntryRow {
                device,
                event_id,
                author: Some(member(*author)),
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
                for viewer in [None, Some(member(1)), Some(member(2))] {
                    let row =
                        (ops.fold_row)(key, rows, viewer).map(|p| (p.view, p.primary, p.effect));
                    text += &format!("{row:?}\n");
                }
            }
        }
        let hash = blake3::hash(text.as_bytes());
        let digest = u32::from_be_bytes(*hash.as_bytes().first_chunk().unwrap());
        if ops.view_version != digest {
            let label = ops.label;
            wrong.push(format!(
                "{label:?}: VIEW_VERSION is {digest:#010x}, for\n{text}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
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
                author: Some(member(e.author)),
                stamp_ms: (ops.aim)(device, event_id, &e.payload).1,
                nr: i64::try_from(e.index).unwrap() + 1,
                mark: false,
                payload: &e.payload,
            }
        })
        .collect();
    let row = (ops.fold_row)(item, &rows, Some(member(viewer))).map(|mut p| {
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
