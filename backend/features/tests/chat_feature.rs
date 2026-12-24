use std::collections::BTreeMap;

use lalia_contract::{
    AimOutcome, CommandActor, DecideResult, EventKey, FeatureDef, RawEntryRow,
    derive_command_event_id, derive_request_fingerprint,
};
use lalia_features::{
    ChatCommand, ChatFeature, ChatItemData, ChatItemState, chat_item_key, feature,
};
use lalia_proto::chat::{
    AttachmentRef, AuthorId, ChatPayload, LinkPreview, MessageRef, ReactionState,
};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, MemberId};
use lalia_proto::personal::{PersonalPayload, Setting};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};

#[test]
fn command_event_id_and_fingerprint_format_pinned() {
    let key = EventKey::of(&[9; 32]);
    let chat1 = AudienceId::from_bytes([0x11; 32]);
    let chat2 = AudienceId::from_bytes([0x22; 32]);
    let id1 = derive_command_event_id(&key, chat1, "post", "act-1", &[7; 32]);
    let id2 = derive_command_event_id(&key, chat2, "post", "act-1", &[7; 32]);
    assert_ne!(id1, id2);
    assert_ne!(
        id1,
        derive_command_event_id(&key, chat1, "post", "act-1", &[8; 32])
    );
    let actual_hex: String = id1.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(actual_hex, "a3fbcfc2d20b92c8660d81b857faf8a8");

    let target = lalia_contract::CommandTarget::Existing(b"target".to_vec());
    let fp1 = derive_request_fingerprint(chat1, "edit", &target, Some(4), None, b"hello");
    let fp2 = derive_request_fingerprint(chat1, "edit", &target, Some(5), None, b"hello");
    let fp3 = derive_request_fingerprint(chat1, "edit", &target, Some(4), None, b"world");
    let fp4 =
        derive_request_fingerprint(chat1, "edit", &target, Some(4), Some(&[0xaa; 32]), b"hello");
    assert_ne!(fp1, fp2);
    assert_ne!(fp1, fp3);
    assert_ne!(fp1, fp4);
}

#[test]
fn chat_section4_decide_matrix_exhaustive_and_no_already_so() {
    let dev1 = DeviceId::from_bytes([1; 32]);
    let ev1 = EventId::from_bytes([2; 16]);
    let target = MessageRef {
        device: dev1,
        event_id: ev1,
    };
    let alice = AuthorId::Member(MemberId::from_bytes([10; 32]));
    let bob = AuthorId::Member(MemberId::from_bytes([20; 32]));
    let act_alice = CommandActor {
        author: alice,
        device: dev1,
        event_key: EventKey::of(&[1; 32]),
        action_id: "a1".into(),
    };
    let act_bob = CommandActor {
        author: bob,
        device: DeviceId::from_bytes([2; 32]),
        event_key: EventKey::of(&[2; 32]),
        action_id: "b1".into(),
    };
    let act_alice = lalia_contract::CommandContext {
        actor: &act_alice,
        stamp_ms: 0,
        sent_ms: 0,
        count: None,
    };
    let act_bob = lalia_contract::CommandContext {
        actor: &act_bob,
        stamp_ms: 0,
        sent_ms: 0,
        count: None,
    };

    let live_mine = ChatItemState {
        count: None,
        target,
        creator: alice,
        post_stamp: 1_000,
        sent_ms: 1_000,
        post_nr: 1,
        reply_to: None,
        text: "hi".into(),
        edited: false,
        deleted: false,
        reactions: BTreeMap::new(),
        attachments: Vec::new(),
        post_newer: false,
        text_newer: false,
        mentions: Vec::new(),
    };
    let mut deleted_mine = live_mine.clone();
    deleted_mine.deleted = true;

    let edit_cmd = ChatCommand::Edit {
        target,
        text: "hi".into(),
        link_preview: None,
    };
    assert!(matches!(
        ChatFeature::decide(Some(&live_mine), None, &act_alice, &edit_cmd),
        DecideResult::Write(_)
    ));
    assert!(matches!(
        ChatFeature::decide(Some(&live_mine), None, &act_bob, &edit_cmd),
        DecideResult::Refuse(_)
    ));
    assert!(matches!(
        ChatFeature::decide(Some(&deleted_mine), None, &act_alice, &edit_cmd),
        DecideResult::Refuse(_)
    ));
    assert!(matches!(
        ChatFeature::decide(None, None, &act_alice, &edit_cmd),
        DecideResult::Refuse(_)
    ));

    let del_cmd = ChatCommand::Delete { target };
    assert!(matches!(
        ChatFeature::decide(Some(&live_mine), None, &act_alice, &del_cmd),
        DecideResult::Write(_)
    ));
    assert!(matches!(
        ChatFeature::decide(Some(&deleted_mine), None, &act_alice, &del_cmd),
        DecideResult::Write(_)
    ));
    assert!(matches!(
        ChatFeature::decide(Some(&live_mine), None, &act_bob, &del_cmd),
        DecideResult::Refuse(_)
    ));
    assert!(matches!(
        ChatFeature::decide(Some(&deleted_mine), None, &act_bob, &del_cmd),
        DecideResult::Refuse(_)
    ));
    assert!(matches!(
        ChatFeature::decide(None, None, &act_alice, &del_cmd),
        DecideResult::Refuse(_)
    ));

    let ron = ChatCommand::React {
        target,
        emoji: "🔥".into(),
        desired: ReactionState::Present,
    };
    assert!(matches!(
        ChatFeature::decide(Some(&live_mine), None, &act_alice, &ron),
        DecideResult::Write(_)
    ));
    assert!(matches!(
        ChatFeature::decide(Some(&live_mine), None, &act_bob, &ron),
        DecideResult::Write(_)
    ));
    assert!(matches!(
        ChatFeature::decide(Some(&deleted_mine), None, &act_alice, &ron),
        DecideResult::Refuse(_)
    ));
    assert!(matches!(
        ChatFeature::decide(None, None, &act_alice, &ron),
        DecideResult::Refuse(_)
    ));

    // A kiss of two people with skin tones, the flag of Scotland, and an emoji of Discord.
    let flag = "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}";
    let named = format!("<a:{}:{}>", "n".repeat(32), "1".repeat(20));
    for (emoji, taken) in [
        ("👩🏻‍❤️‍💋‍👨🏿", true),
        (flag, true),
        (&named, true),
        (&"a".repeat(128), true),
        (&"a".repeat(129), false),
        (&"a".repeat(60_000), false),
        ("", false),
        (" \n", false),
    ] {
        let react = ChatCommand::React {
            target,
            emoji: emoji.into(),
            desired: ReactionState::Present,
        };
        let answer = ChatFeature::decide(Some(&live_mine), None, &act_bob, &react);
        assert_eq!(matches!(answer, DecideResult::Write(_)), taken, "{emoji:?}");
    }

    let roff = ChatCommand::React {
        target,
        emoji: "🔥".into(),
        desired: ReactionState::Absent,
    };
    assert!(matches!(
        ChatFeature::decide(Some(&live_mine), None, &act_alice, &roff),
        DecideResult::Write(_)
    ));
    assert!(matches!(
        ChatFeature::decide(Some(&deleted_mine), None, &act_bob, &roff),
        DecideResult::Write(_)
    ));
    assert!(matches!(
        ChatFeature::decide(None, None, &act_alice, &roff),
        DecideResult::Refuse(_)
    ));

    let rep = ChatCommand::Post {
        text: "reply".into(),
        reply_to: Some(target),
        requested_ms: Some(2_000),
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        bridge_author: None,
    };
    for (parent_opt, want_ok) in [
        (Some(&live_mine), true),
        (Some(&deleted_mine), true),
        (None, false),
    ] {
        assert_eq!(
            matches!(
                ChatFeature::decide(parent_opt, None, &act_bob, &rep),
                DecideResult::Write(_)
            ),
            want_ok
        );
    }
}

#[test]
fn chat_command_fingerprint_covers_what_the_person_wrote() {
    let base_post = ChatCommand::Post {
        text: "same".into(),
        reply_to: None,
        requested_ms: Some(1_000),
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        bridge_author: None,
    };
    let mut with_attach = base_post.clone();
    if let ChatCommand::Post { attachments, .. } = &mut with_attach {
        *attachments = Some(vec![AttachmentRef {
            blob_hash: BlobHash::from_bytes([0xaa; 32]),
            size: 12,
            name: "a.png".into(),
            mime: Some("image/png".into()),
            blind_ref: None,
            width: None,
            height: None,
        }]);
    }
    let mut with_preview = base_post.clone();
    if let ChatCommand::Post { link_preview, .. } = &mut with_preview {
        *link_preview = Some(LinkPreview {
            url: "https://example.com".into(),
            host: "example.com".into(),
            title: Some("Example".into()),
            summary: None,
        });
    }
    let mut with_mention = base_post.clone();
    if let ChatCommand::Post {
        mentioned_member_ids,
        ..
    } = &mut with_mention
    {
        *mentioned_member_ids = Some(vec![MemberId::from_bytes([7; 32])]);
    }
    let mut with_bridge = base_post.clone();
    if let ChatCommand::Post { bridge_author, .. } = &mut with_bridge {
        *bridge_author = Some("Ada".into());
    }

    let fp_base = ChatFeature::command_fingerprint(&base_post);
    assert_ne!(fp_base, ChatFeature::command_fingerprint(&with_attach));
    assert_ne!(fp_base, ChatFeature::command_fingerprint(&with_preview));
    // Who is named follows from the text and from names that can change.
    assert_eq!(fp_base, ChatFeature::command_fingerprint(&with_mention));
    assert_ne!(fp_base, ChatFeature::command_fingerprint(&with_bridge));

    let target = MessageRef {
        device: DeviceId::from_bytes([1; 32]),
        event_id: EventId::from_bytes([2; 16]),
    };
    let edit_a = ChatCommand::Edit {
        target,
        text: "same".into(),
        link_preview: None,
    };
    let edit_b = ChatCommand::Edit {
        target,
        text: "same".into(),
        link_preview: Some(LinkPreview {
            url: "https://example.org".into(),
            host: "example.org".into(),
            title: None,
            summary: None,
        }),
    };
    assert_ne!(
        ChatFeature::command_fingerprint(&edit_a),
        ChatFeature::command_fingerprint(&edit_b)
    );
}

/// The message made of these payloads.
fn folded(payloads: &[Vec<u8>]) -> ChatItemData {
    let device = DeviceId::from_bytes([1; 32]);
    let events: Vec<_> = (0..)
        .map(|n| EventId::from_bytes([n; 16]))
        .take(payloads.len())
        .collect();
    let rows: Vec<_> = payloads
        .iter()
        .zip(1..)
        .map(|(payload, nr)| RawEntryRow {
            device,
            event_id: events[nr as usize - 1],
            author: Some(AuthorId::Member(MemberId::from_bytes([1; 32]))),
            stamp_ms: nr * 1_000,
            nr,
            mark: false,
            payload,
        })
        .collect();
    let key = chat_item_key(MessageRef {
        device,
        event_id: events[0],
    });
    let chat = feature(FeatureLabel::Chat).unwrap();
    let row = (chat.fold_row)(&key, &rows, None).unwrap();
    decode(&row.view.data).unwrap()
}

/// Whether it says that it has more than is shown.
fn says_newer(payloads: &[Vec<u8>]) -> bool {
    folded(payloads).newer
}

/// One more field with this key, from a later version.
fn later(mut payload: Vec<u8>, key: u8) -> Vec<u8> {
    let map = payload.iter().position(|b| b & 0xe0 == 0xa0).unwrap();
    payload[map] += 1;
    payload.extend([0x18, key, 0xf5]);
    payload
}

#[test]
fn a_half_understood_deletion_reaction_or_setting_does_nothing() {
    let target = MessageRef {
        device: DeviceId::from_bytes([1; 32]),
        event_id: EventId::from_bytes([0; 16]),
    };
    let chat = |payload| (FeatureLabel::Chat, encode::<ChatPayload>(&payload).unwrap());
    let setting = Setting::Mute(AudienceId::from_bytes([7; 32]), true);
    let personal = PersonalPayload {
        stamp_ms: 1_000,
        setting,
    };
    for (label, payload) in [
        chat(ChatPayload::Withdraw {
            posted_time_ms: 1_000,
            target,
        }),
        chat(ChatPayload::Reaction {
            posted_time_ms: 1_000,
            target,
            emoji: "a".into(),
            desired: ReactionState::Present,
        }),
        (FeatureLabel::Personal, encode(&personal).unwrap()),
    ] {
        let aim = |payload: &[u8]| {
            let ops = feature(label).unwrap();
            (ops.aim)(target.device, target.event_id, payload).0
        };
        let plain = aim(&payload);
        assert!(matches!(plain, AimOutcome::Item(_)));
        assert_eq!(aim(&later(payload.clone(), 32)), plain);
        let unknown = aim(&later(payload, 31));
        assert!(matches!(unknown, AimOutcome::ForwardUnknown { .. }));
    }
}

#[test]
fn a_part_that_cannot_be_shown_is_never_passed_over() {
    let preview = LinkPreview {
        url: "https://example.com".into(),
        host: "example.com".into(),
        title: None,
        summary: None,
    };
    let file = AttachmentRef {
        blob_hash: BlobHash::from_bytes([9; 32]),
        size: 12,
        name: "a.png".into(),
        mime: None,
        blind_ref: None,
        width: None,
        height: None,
    };
    let post = |attachments, link_preview: Option<LinkPreview>, bridge_author| {
        encode(&ChatPayload::Post {
            sent_ms: None,
            posted_time_ms: 1_000,
            text: String::new(),
            reply_to: None,
            attachments,
            link_preview,
            mentioned_member_ids: Some(vec![MemberId::from_bytes([2; 32])]),
            bridge_author,
            count: None,
        })
        .unwrap()
    };
    let edit = |link_preview| {
        encode(&ChatPayload::Edit {
            posted_time_ms: 2_000,
            target: MessageRef {
                device: DeviceId::from_bytes([1; 32]),
                event_id: EventId::from_bytes([0; 16]),
            },
            text: "edited".into(),
            link_preview,
        })
        .unwrap()
    };
    let withdraw = encode(&ChatPayload::Withdraw {
        posted_time_ms: 3_000,
        target: MessageRef {
            device: DeviceId::from_bytes([1; 32]),
            event_id: EventId::from_bytes([0; 16]),
        },
    })
    .unwrap();

    let plain = post(None, None, None);
    assert!(!says_newer(&[plain.clone()]));
    assert!(!says_newer(&[post(Some(vec![]), None, None)]));
    let with_file = post(Some(vec![file.clone()]), None, None);
    // Files are shown. An edit has no files of its own, so they stay.
    for payloads in [&[with_file.clone()][..], &[with_file.clone(), edit(None)]] {
        let shown = folded(payloads);
        assert_eq!((shown.files, shown.newer), (vec![file.clone()], false));
    }
    assert_eq!(folded(&[with_file, withdraw.clone()]).files, []);
    let with_preview = post(None, Some(preview.clone()), None);
    for more in [
        with_preview.clone(),
        post(None, None, Some("Ada".into())),
        later(plain.clone(), 31),
    ] {
        assert!(says_newer(&[more.clone()]));
        assert!(
            !says_newer(&[more, withdraw.clone()]),
            "a deleted message has no parts"
        );
    }
    // An edit replaces the text with its preview, and nothing else.
    assert!(!says_newer(&[with_preview, edit(None)]));
    assert!(!says_newer(&[plain.clone(), edit(None)]));
    assert!(says_newer(&[plain.clone(), edit(Some(preview))]));
    assert!(says_newer(&[plain.clone(), later(edit(None), 31)]));
    assert!(!says_newer(&[later(plain, 32), later(edit(None), 32)]));
}
