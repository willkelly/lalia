//! The event id of every kind of command, along the whole path from the key
//! of the device and the request. A changed id would turn the repeated
//! command of a restored store into a second entry.
use lalia_contract::{CommandRequest, EventKey, FeatureDef, command_identity};
use lalia_features::{ChatCommand, ChatFeature, PersonalCommand, PersonalFeature};
use lalia_proto::chat::{AttachmentRef, LinkPreview, MessageRef, Poll, PollChoice, ReactionState};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, MemberId};
use lalia_proto::origin::{Changing, Fixed, Origin};
use lalia_proto::personal::AlertLevel;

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
        label: Default::default(),
        text: "Grüße 👋".into(),
        reply_to,
        requested_ms: None,
        attachments: Some(vec![AttachmentRef {
            blob_hash: BlobHash::from_bytes([5; 32]),
            size: 7,
            name: "a.png".into(),
            mime: Some("image/png".into()),
            blind_ref: None,
            width: None,
            height: None,
        }]),
        link_preview: preview.clone(),
        // Not part of the ID, so these are the IDs of posts without it.
        mentioned_member_ids: Some(vec![MemberId::from_bytes([8; 32])]),
        poll: None,
    };
    let mut poll = post(None);
    if let ChatCommand::Post { poll, .. } = &mut poll {
        *poll = Some(Poll {
            choices: ["Pizza", "Sushi"]
                .map(|text| PollChoice { text: text.into() })
                .into(),
            most: Some(2),
        });
    }
    let chat_commands = vec![
        (post(None), "00919f123ad8ece65183ab02ddd0bbe3"),
        (post(Some(target)), "42753717b9eabb56353c15bc99471ae2"),
        (
            ChatCommand::Mirror {
                text: "Grüße 👋".into(),
                origin: Box::new(Origin {
                    fixed: Fixed {
                        id: 7,
                        writer: Some(8),
                        name: Some("Ada".into()),
                        ..Fixed::default()
                    },
                    now: Changing::default(),
                }),
                reply_to: Some(target),
                requested_ms: 5,
                quiet: true,
            },
            "e0f5b30c142c2e083c138a17baf890cd",
        ),
        (
            ChatCommand::Edit {
                mentioned_member_ids: None,
                target,
                text: "new".into(),
                link_preview: preview.clone(),
                origin: None,
                // Not part of the ID either.
                base: Some([9; 32]),
            },
            "742af4fc0a86418a23f1dc9c3b3a306e",
        ),
        (
            ChatCommand::Delete {
                target,
                for_good: false,
            },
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
        (poll, "bcbc6a508754e43ec0c7655be1eae4fa"),
        (
            ChatCommand::Vote { target, choices: 3 },
            "9a2a7b24ae29f0f29d7f6cb07dda0eb6",
        ),
        (
            ChatCommand::Close {
                target,
                closed: true,
            },
            "8ec9202ae8f1208a91b10bf7a46426dd",
        ),
    ];
    // A new kind of command does not compile here until it has a vector.
    let mut kinds = [false; 7];
    for (command, _) in &chat_commands {
        kinds[match command {
            ChatCommand::Post { .. } => 0,
            ChatCommand::Edit { .. } => 1,
            ChatCommand::Delete { .. } => 2,
            ChatCommand::React { .. } => 3,
            ChatCommand::Mirror { .. } => 4,
            ChatCommand::Vote { .. } => 5,
            ChatCommand::Close { .. } => 6,
        }] = true;
    }
    assert_eq!(kinds, [true; 7]);
    check::<ChatFeature>(chat, chat_commands);

    let settings = vec![
        (
            PersonalCommand::SetAlert(chat, Some(AlertLevel::Nothing)),
            "69998898005b9a8b0e9ef913779d9498",
        ),
        (
            PersonalCommand::SetDim(chat, true),
            "319fb0a7f39c62bce10c64785ecfbe79",
        ),
        (
            PersonalCommand::MarkRead(chat, target.device, 7),
            "7ee9cc93b76fd857672aeca3905dc8a4",
        ),
        (
            PersonalCommand::SetDiscordMe(std::num::NonZeroU64::new(u64::MAX)),
            "22d56502284d3c5d21090fef30b7e4ac",
        ),
        (
            PersonalCommand::SetDiscordMe(None),
            "7809f44a6cabb33ecb2f026e7c27b6cf",
        ),
    ];
    let mut kinds = [false; 4];
    for (command, _) in &settings {
        kinds[match command {
            PersonalCommand::SetAlert(..) => 0,
            PersonalCommand::SetDim(..) => 1,
            PersonalCommand::MarkRead(..) => 2,
            PersonalCommand::SetDiscordMe(_) => 3,
        }] = true;
    }
    assert_eq!(kinds, [true; 4]);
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

    // Even at the lowest representable clock, the follow limit stays in range.
    assert_eq!(follow_limit(i64::MIN), i64::MIN + DAY);
    assert_eq!(command_stamp(i64::MIN, Follow(None)), Some(i64::MIN));
    assert_eq!(
        command_stamp(i64::MIN, Follow(Some(i64::MIN))),
        Some(i64::MIN + 1)
    );
}
