//! Saved rows are rebuilt only when a feature raises its `VIEW_VERSION`.
//! Fixed inputs detect a changed view, whichever feature it belongs to.

use std::collections::BTreeMap;

use lalia_contract::{AimOutcome, RawEntryRow, default_item_key};
use lalia_features::{builtin_features, chat_item_key, feature};
use lalia_proto::chat::{
    AttachmentRef, AuthorId, ChatPayload, LinkPreview, MessageRef, ReactionState,
};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, MemberId};
use lalia_proto::personal::{ItemRef, PersonalPayload, Setting};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;

const UNKNOWN_KIND: &[u8] = &[0x82, 0x18, 0x63, 0xa0];
const DAMAGED: &[u8] = &[0xff];

/// The author and payload of each entry, in arrival order, then the view
/// version and digest. A new digest needs a higher version.
fn fixture(label: FeatureLabel) -> (Vec<(u8, Vec<u8>)>, u32, &'static str) {
    match label {
        FeatureLabel::Chat => (
            chat(),
            1,
            "36b42d9fcdbb8ff950b786af3c25e5a77a25faf2dd08be7b67bd82e604c6f309",
        ),
        FeatureLabel::Personal => (
            personal(),
            1,
            "e9a82514a01cd594cb1c57c50553e3afe89ee9a89f4b627d54f8b0a8dc36af81",
        ),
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
        }]),
        link_preview: Some(preview.clone()),
        mentioned_member_ids: Some(vec![MemberId::from_bytes([2; 32])]),
        bridge_author: Some("Ada".into()),
    };
    let edit = |target, text: &str| ChatPayload::Edit {
        posted_time_ms: 2_000,
        target,
        text: text.into(),
        link_preview: Some(preview.clone()),
    };
    let react = |posted_time_ms, target, desired| ChatPayload::Reaction {
        posted_time_ms,
        target,
        emoji: "🔥".into(),
        desired,
    };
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
        (1, withdraw),
    ]
    .iter()
    .map(|(author, payload)| (*author, encode(payload).unwrap()))
    .collect();
    entries.extend([(1, UNKNOWN_KIND.to_vec()), (1, DAMAGED.to_vec())]);
    entries
}

fn personal() -> Vec<(u8, Vec<u8>)> {
    let chat = AudienceId::from_bytes([7; 32]);
    let read = ItemRef {
        feature: FeatureLabel::Chat,
        item: chat_item_key(MessageRef {
            device: device(2),
            event_id: event(0),
        }),
    };
    let mut entries: Vec<_> = [
        (1_000, Setting::Mute(chat, true)),
        (1_000, Setting::Dim(chat, true)),
        (1_000, Setting::Read(chat, read)),
        (2_000, Setting::Mute(chat, false)),
    ]
    .into_iter()
    .map(|(stamp_ms, setting)| (1, encode(&PersonalPayload { stamp_ms, setting }).unwrap()))
    .collect();
    entries.push((1, DAMAGED.to_vec()));
    entries
}

#[test]
fn changed_view_needs_a_higher_version() {
    for ops in builtin_features() {
        let (entries, version, pinned) = fixture(ops.label);
        let mut hash = blake3::Hasher::new();
        let mut items = BTreeMap::<_, Vec<_>>::new();
        for (index, (author, payload)) in entries.iter().enumerate() {
            let (device, event_id) = (device(*author), event(index));
            let (aim, stamp_ms, _) = (ops.aim)(device, event_id, payload);
            hash.update(format!("{aim:?} {stamp_ms}\n").as_bytes());
            let key = match aim {
                AimOutcome::Item(key) => key,
                AimOutcome::ForwardUnknown { .. } | AimOutcome::Damaged { .. } => {
                    default_item_key(device, event_id)
                }
            };
            items.entry(key).or_default().push(RawEntryRow {
                device,
                event_id,
                author: Some(member(*author)),
                stamp_ms,
                received_ms: 1_500,
                nr: i64::try_from(index).unwrap() + 1,
                mark: false,
                payload,
            });
        }
        for (key, rows) in &items {
            for viewer in [None, Some(member(1)), Some(member(2))] {
                let row = (ops.fold_row)(key, rows, viewer).map(|p| (p.view, p.primary, p.effect));
                hash.update(format!("{row:?}\n").as_bytes());
            }
        }
        assert_eq!(
            (ops.view_version, hash.finalize().to_hex().as_str()),
            (version, pinned),
            "{:?}: raise VIEW_VERSION, then pin the new version and digest",
            ops.label
        );
    }
}

#[test]
fn each_label_registers_its_own_feature() {
    for &label in FeatureLabel::ALL_KNOWN {
        assert_eq!(FeatureLabel::from_tag(label.to_tag()), label);
        assert!(feature(label).is_none_or(|ops| ops.label == label));
    }
}
