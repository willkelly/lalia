use std::collections::BTreeMap;

use lalia_contract::{
    CommandActor, DecideResult, EventKey, FeatureDef, derive_command_event_id,
    derive_request_fingerprint,
};
use lalia_features::{ChatCommand, ChatFeature, ChatItemState};
use lalia_proto::chat::{AttachmentRef, AuthorId, LinkPreview, MessageRef, ReactionState};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, MemberId};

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
fn chat_command_fingerprint_covers_all_post_and_edit_fields() {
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
    assert_ne!(fp_base, ChatFeature::command_fingerprint(&with_mention));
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
