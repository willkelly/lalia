//! The event id of every kind of command, along the whole path from the key
//! of the device and the request. A changed id would turn the repeated
//! command of a restored store into a second entry.
use lalia_contract::{CommandRequest, EventKey, FeatureDef, command_identity};
use lalia_features::{ChatCommand, ChatFeature, PersonalCommand, PersonalFeature};
use lalia_proto::chat::{AttachmentRef, LinkPreview, MessageRef, ReactionState};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, MemberId};
use lalia_proto::personal::ItemRef;
use lalia_proto::sync_gate::FeatureLabel;

fn check<F: FeatureDef>(chat: AudienceId, commands: Vec<(F::Command, &str)>)
where
    F::Command: Clone,
{
    let mut wrong = Vec::new();
    for (command, expected) in commands {
        let op = F::command_op(&command);
        let request = CommandRequest {
            chat,
            action_id: "0123456789abcdef-7".into(),
            base_nr: Some(5),
            base_fingerprint: Some([6; 32]),
            explicit_event_id: None,
            command,
        };
        let id = |device: u8, request: &CommandRequest<F::Command>| {
            let identity = command_identity::<F>(&EventKey::of(&[device; 32]), request);
            identity.unwrap_or_else(|_| panic!("{op}")).0
        };
        let first = id(1, &request);
        if hex::encode(first.as_bytes()) != expected {
            wrong.push((op, hex::encode(first.as_bytes())));
        }
        assert_eq!(id(1, &request), first, "{op}: not repeatable");
        assert_ne!(id(2, &request), first, "{op}: the same on another device");
        let other = CommandRequest {
            action_id: "0123456789abcdef-8".into(),
            ..request.clone()
        };
        assert_ne!(id(1, &other), first, "{op}: another action");
    }
    assert!(wrong.is_empty(), "changed event ids: {wrong:#?}");
}

#[test]
fn every_command_keeps_its_event_id_across_releases() {
    let chat = AudienceId::from_bytes([0x11; 32]);
    let target = MessageRef {
        device: DeviceId::from_bytes([3; 32]),
        event_id: EventId::from_bytes([4; 16]),
    };
    let preview = Some(LinkPreview {
        url: "https://example.org/a".into(),
        host: "example.org".into(),
        title: Some("Title".into()),
        summary: Some("Summary".into()),
    });
    let post = |reply_to| ChatCommand::Post {
        text: "Grüße 👋".into(),
        reply_to,
        requested_ms: None,
        attachments: Some(vec![AttachmentRef {
            blob_hash: BlobHash::from_bytes([5; 32]),
            size: 7,
            name: "a.png".into(),
            mime: Some("image/png".into()),
            blind_ref: None,
        }]),
        link_preview: preview.clone(),
        mentioned_member_ids: Some(vec![MemberId::from_bytes([8; 32])]),
        bridge_author: Some("bridge".into()),
    };
    let chat_commands = vec![
        (post(None), "52b98edaf2e2047ab3258fe580bc48b7"),
        (post(Some(target)), "d72cb04081a637f005cdb70947ae3d5d"),
        (
            ChatCommand::Edit {
                target,
                text: "new".into(),
                link_preview: preview.clone(),
            },
            "742af4fc0a86418a23f1dc9c3b3a306e",
        ),
        (
            ChatCommand::Delete { target },
            "1a795a69efdacbebc1d79e9fb33ce20a",
        ),
        (
            ChatCommand::React {
                target,
                emoji: "👍".into(),
                desired: ReactionState::Present,
            },
            "f1e51736e88cb0e7b745b0d18e7a3651",
        ),
    ];
    // A new kind of command does not compile here until it has a vector.
    let mut kinds = [false; 4];
    for (command, _) in &chat_commands {
        kinds[match command {
            ChatCommand::Post { .. } => 0,
            ChatCommand::Edit { .. } => 1,
            ChatCommand::Delete { .. } => 2,
            ChatCommand::React { .. } => 3,
        }] = true;
    }
    assert_eq!(kinds, [true; 4]);
    check::<ChatFeature>(chat, chat_commands);

    let item = ItemRef {
        feature: FeatureLabel::Chat,
        item: lalia_features::chat_item_key(target),
    };
    let settings = vec![
        (
            PersonalCommand::SetMute(chat, true),
            "c5dd1f8a1f35c76eee347ec8fac1fd1d",
        ),
        (
            PersonalCommand::SetDim(chat, true),
            "319fb0a7f39c62bce10c64785ecfbe79",
        ),
        (
            PersonalCommand::MarkRead(chat, item),
            "29acf38e4b5b8216bcc61580b9c30c29",
        ),
    ];
    let mut kinds = [false; 3];
    for (command, _) in &settings {
        kinds[match command {
            PersonalCommand::SetMute(..) => 0,
            PersonalCommand::SetDim(..) => 1,
            PersonalCommand::MarkRead(..) => 2,
        }] = true;
    }
    assert_eq!(kinds, [true; 3]);
    check::<PersonalFeature>(AudienceId::from_bytes([0x22; 32]), settings);
}

/// The key is a secret. It must not reach a log through its owner.
#[test]
fn the_event_key_is_not_printed() {
    let key = EventKey::of(&[1; 32]);
    assert_eq!(format!("{key:?}"), "EventKey(..)");
}

#[test]
fn stamps_at_the_limits_of_every_rule() {
    use lalia_contract::StampRule::{Beat, Follow, Import};
    use lalia_contract::{
        CLOCK_CEILING_MS as CEILING, FOLLOW_LIMIT_MS as DAY, command_stamp, follow_limit,
    };
    use lalia_proto::chat::MAX_ORDER_TIMESTAMP_MS;

    // An unrepresentable time cannot silently tie the previous winner.
    assert_eq!(command_stamp(1_000, Beat(None)), Some(1_000));
    assert_eq!(command_stamp(500, Beat(Some(1_000))), Some(1_001));
    let max = MAX_ORDER_TIMESTAMP_MS;
    assert_eq!(command_stamp(1_000, Beat(Some(max))), None);

    // Only the own clock is cut at the ceiling. What follows another stamp
    // can lie above it, up to the end.
    for now in [CEILING, CEILING + 1, max, max + 1, i64::MAX] {
        assert_eq!(command_stamp(now, Beat(None)), Some(CEILING));
        assert_eq!(command_stamp(now, Beat(Some(1_000))), Some(CEILING));
        assert_eq!(command_stamp(now, Beat(Some(CEILING))), Some(CEILING + 1));
        assert_eq!(command_stamp(now, Beat(Some(max - 1))), Some(max));
        assert_eq!(command_stamp(now, Beat(Some(max))), None);
        assert_eq!(command_stamp(now, Follow(None)), Some(CEILING));
        assert_eq!(command_stamp(now, Follow(Some(CEILING))), Some(CEILING + 1));
        assert_eq!(command_stamp(now, Import(i64::MAX)), Some(CEILING));
        assert_eq!(follow_limit(now), CEILING + DAY);
    }

    // Imports keep the earlier time and are never raised.
    assert_eq!(command_stamp(1_000, Import(-5)), Some(-5));
    assert_eq!(command_stamp(1_000, Import(i64::MAX)), Some(1_000));

    // A new item lies above every top that it follows. The limit says which
    // places it ignores.
    let base = 1_700_000_000_000i64;
    assert_eq!(follow_limit(base), base + DAY);
    assert_eq!(command_stamp(base, Follow(None)), Some(base));
    for ahead in [-DAY, -3_600_000, -1, 0, 1, 12, 3_600_000, DAY - 1] {
        let top = base + ahead;
        let stamp = command_stamp(base, Follow(Some(top))).unwrap();
        assert_eq!(stamp, base.max(top + 1), "{ahead}");
        assert!(top < stamp);
    }
    // No top can refuse the item.
    for top in [max - 1, max, i64::MAX] {
        assert_eq!(command_stamp(base, Follow(Some(top))), Some(max));
    }
}
