use std::collections::BTreeMap;

use lalia_contract::{
    AimOutcome, CommandActor, DecideResult, EventKey, FeatureDef, ItemStatus, RawEntryRow,
    derive_command_event_id, derive_request_fingerprint,
};
use lalia_features::{
    ChatCommand, ChatFeature, ChatItemData, ChatItemState, ChatRefuse, PollView, chat_item_key,
    feature,
};
use lalia_proto::chat::{
    AttachmentRef, AuthorId, ChatPayload, LinkPreview, MessageRef, Poll, PollChoice, PostLabel,
    ReactionState,
};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, MemberId};
use lalia_proto::origin::{Changing, Fixed, Origin};
use lalia_proto::personal::{PersonalPayload, Setting};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};
use sha2::{Digest, Sha256};

#[path = "../../test_common/test_payload.rs"]
mod test_payload;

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
        originals: vec![],
        actor: &act_alice,
        stamp_ms: 0,
        sent_ms: 0,
        count: None,
    };
    let act_bob = lalia_contract::CommandContext {
        originals: vec![],
        actor: &act_bob,
        stamp_ms: 0,
        sent_ms: 0,
        count: None,
    };

    let live_mine = ChatItemState {
        label: Default::default(),
        target,
        creator: alice,
        post_stamp: 1_000,
        sent_ms: 1_000,
        post_nr: 1,
        count: None,
        reply_to: None,
        text: "hi".into(),
        edited: false,
        deleted: false,
        reactions: BTreeMap::new(),
        attachments: Vec::new(),
        mentions: Some(Vec::new()),
        edit_mentions: None,
        post_newer: false,
        text_newer: false,
        origin: None,
        poll: None,
        poll_newer: Default::default(),
    };
    let mut deleted_mine = live_mine.clone();
    deleted_mine.deleted = true;

    let edit_cmd = ChatCommand::Edit {
        mentioned_member_ids: None,
        target,
        text: "hi".into(),
        link_preview: None,
        origin: None,
        base: None,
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

    // What the person saw is compared last, and only if it would be lost.
    let over = |text: &str, seen: &str| ChatCommand::Edit {
        mentioned_member_ids: None,
        target,
        text: text.into(),
        link_preview: None,
        origin: None,
        base: Some(Sha256::digest(seen).into()),
    };
    let refused = |now, act, cmd: &_| match ChatFeature::decide(now, None, act, cmd) {
        DecideResult::Refuse(why) => Some(why),
        DecideResult::Write(_) => None,
    };
    let mut newer_mine = live_mine.clone();
    newer_mine.text_newer = true;
    let mut newer_post = live_mine.clone();
    newer_post.post_newer = true;
    for (now, act, cmd, why) in [
        (Some(&newer_post), &act_alice, over("new", "hi"), None),
        // Even the same text would drop the part, so this comes before what
        // the person saw.
        (
            Some(&newer_mine),
            &act_alice,
            over("hi", "hi"),
            Some(ChatRefuse::Newer),
        ),
        (
            Some(&newer_mine),
            &act_alice,
            over("new", "older"),
            Some(ChatRefuse::Newer),
        ),
        (
            Some(&newer_mine),
            &act_bob,
            over("new", "hi"),
            Some(ChatRefuse::NotCreator),
        ),
        (Some(&live_mine), &act_alice, over("new", "hi"), None),
        (Some(&live_mine), &act_alice, over("hi", "older"), None),
        (
            Some(&live_mine),
            &act_alice,
            over("new", "older"),
            Some(ChatRefuse::Changed),
        ),
        (
            Some(&live_mine),
            &act_bob,
            over("new", "older"),
            Some(ChatRefuse::NotCreator),
        ),
        (
            Some(&deleted_mine),
            &act_alice,
            over("new", "older"),
            Some(ChatRefuse::Deleted),
        ),
        (
            None,
            &act_alice,
            over("new", "older"),
            Some(ChatRefuse::TargetMissing),
        ),
    ] {
        assert_eq!(refused(now, act, &cmd), why, "{cmd:?}");
    }

    let del_cmd = ChatCommand::Delete {
        target,
        for_good: false,
    };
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
        label: Default::default(),
        text: "reply".into(),
        reply_to: Some(target),
        requested_ms: Some(2_000),
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        poll: None,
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
        label: Default::default(),
        text: "same".into(),
        reply_to: None,
        requested_ms: Some(1_000),
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        poll: None,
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

    let fp_base = ChatFeature::command_fingerprint(&base_post);
    assert_ne!(fp_base, ChatFeature::command_fingerprint(&with_attach));
    assert_ne!(fp_base, ChatFeature::command_fingerprint(&with_preview));
    // Who is named follows from the text and from names that can change.
    assert_eq!(fp_base, ChatFeature::command_fingerprint(&with_mention));
    let attributed = |key: u8, name: &[u8]| {
        let mut post = base_post.clone();
        let bytes = [&[key; 32][..], name].concat();
        if let ChatCommand::Post { label, .. } = &mut post {
            *label = PostLabel::from_package(&bytes).unwrap();
        }
        ChatFeature::command_fingerprint(&post).unwrap()
    };
    let first = attributed(1, b"dice");
    assert_ne!(first, fp_base.unwrap());
    assert_ne!(first, attributed(2, b"dice"));
    assert_ne!(first, attributed(1, b"roll"));
    assert!(first.ends_with(&[&[0x18, 32, 0x58, 36][..], &[1; 32], b"dice"].concat()));

    let target = MessageRef {
        device: DeviceId::from_bytes([1; 32]),
        event_id: EventId::from_bytes([2; 16]),
    };
    let edit_a = ChatCommand::Edit {
        mentioned_member_ids: None,
        target,
        text: "same".into(),
        link_preview: None,
        origin: None,
        base: None,
    };
    let edit_b = ChatCommand::Edit {
        mentioned_member_ids: None,
        target,
        text: "same".into(),
        link_preview: Some(LinkPreview {
            url: "https://example.org".into(),
            host: "example.org".into(),
            title: None,
            summary: None,
        }),
        origin: None,
        base: None,
    };
    assert_ne!(
        ChatFeature::command_fingerprint(&edit_a),
        ChatFeature::command_fingerprint(&edit_b)
    );
}

/// The message made of these payloads, and what else it says about itself.
fn message(payloads: &[Vec<u8>]) -> (ItemStatus, ChatItemData) {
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
    (row.view.status, decode(&row.view.data).unwrap())
}

/// Whether it says that it has more than is shown.
fn says_newer(payloads: &[Vec<u8>]) -> bool {
    message(payloads).1.newer
}

/// One more field with this key, from a later version.
fn later(mut payload: Vec<u8>, key: u8) -> Vec<u8> {
    let map = payload.iter().position(|b| b & 0xe0 == 0xa0).unwrap();
    payload[map] += 1;
    payload.extend([0x18, key, 0xf5]);
    payload
}

#[test]
fn a_bad_package_claim_leaves_the_post_alone() {
    // [Post, {0: 1000, 1: "@Sam"}]. The sender supplied no mention list.
    let plain = b"\x82\x00\xa2\x00\x19\x03\xe8\x01\x64@Sam".to_vec();
    let original = message(std::slice::from_ref(&plain));
    let with = |value: &[u8]| {
        let mut bytes = later(plain.clone(), 32);
        bytes.pop();
        bytes.extend(value);
        let ChatPayload::Post {
            text,
            mentioned_member_ids,
            ..
        } = decode(&bytes).unwrap()
        else {
            panic!("lost Post");
        };
        assert_eq!(text, "@Sam");
        assert_eq!(mentioned_member_ids, None);
        message(&[bytes])
    };
    let field = |name: &[u8]| {
        let mut bytes = vec![0x58, u8::try_from(32 + name.len()).unwrap()];
        bytes.extend([3; 32]);
        bytes.extend(name);
        bytes
    };
    let ok = field(b"dice");
    let mut wide = vec![0x59, 0, 36];
    wide.extend(&ok[2..]);
    for value in [ok.clone(), wide, field(b"a"), field(&[b'a'; 32])] {
        let (status, mut shown) = with(&value);
        let label = std::mem::take(&mut shown.label);
        assert_eq!(
            label.package().unwrap(),
            &value[if value[0] == 0x59 { 3 } else { 2 }..]
        );
        assert_eq!((status, shown), original);
    }
    for bad in [
        vec![0xf6],
        vec![0xa1, 0, 0x80],
        vec![0x61, b'a'],
        [&[0x5f][..], &ok, &[0xff]].concat(),
        field(b""),
        field(b"1"),
        field(b"Dice"),
        field(b"d/ice"),
        field(b"a\xff"),
        field(&[b'a'; 33]),
    ] {
        assert_eq!(with(&bad), original);
    }
}

#[test]
fn a_half_understood_deletion_reaction_or_setting_is_not_applied() {
    let target = MessageRef {
        device: DeviceId::from_bytes([1; 32]),
        event_id: EventId::from_bytes([0; 16]),
    };
    let post = ChatPayload::Post {
        label: Default::default(),
        posted_time_ms: 900,
        text: "post".into(),
        reply_to: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: None,
        poll: None,
    };
    let post = encode(&post).unwrap();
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
        let half = later(payload, 31);
        if label == FeatureLabel::Personal {
            assert!(matches!(aim(&half), AimOutcome::Newer { .. }));
            continue;
        }
        // The message says that there is more, and is else as before.
        assert_eq!(aim(&half), plain);
        let (before, mut expected) = message(std::slice::from_ref(&post));
        assert!(!std::mem::replace(&mut expected.newer, true));
        assert_eq!(message(&[post.clone(), half]), (before, expected));
    }
}

fn entry(
    device: DeviceId,
    n: u8,
    payload: &[u8],
) -> lalia_contract::ItemEntry<'_, Option<ChatPayload>> {
    lalia_contract::ItemEntry {
        device,
        event_id: EventId::from_bytes([n; 16]),
        author: AuthorId::Device(device),
        stamp_ms: i64::from(n) + 1,
        nr: i64::from(n) + 1,
        payload,
        decoded: decode(payload).ok(),
    }
}

/// An edit writes key 35 whole. What a newer bridge put inside would be gone.
#[test]
fn an_older_bridge_drops_nothing_from_an_edit_of_a_newer_one() {
    let device = DeviceId::from_bytes([1; 32]);
    let author = AuthorId::Device(device);
    let target = MessageRef {
        device,
        event_id: EventId::from_bytes([0; 16]),
    };
    let fixed = Fixed {
        id: 7,
        writer: Some(9),
        ..Fixed::default()
    };
    let mirror = ChatCommand::Mirror {
        requested_ms: 1_000,
        text: "a".into(),
        reply_to: None,
        origin: Box::new(Origin {
            fixed: fixed.clone(),
            now: Changing::default(),
        }),
        quiet: true,
    };
    let now = Changing {
        fixed: Some(fixed.clone()),
        ..Changing::default()
    };
    let edit = encode(&ChatPayload::Edit {
        mentioned_member_ids: None,
        posted_time_ms: 2_000,
        target,
        text: "b".into(),
        link_preview: None,
        origin: Some(Box::new(now.clone())),
    })
    .unwrap();
    // These two maps stand at the end, one in the other.
    let with = |map: Vec<u8>, key: u8| {
        assert!(edit.ends_with(&map));
        let mut more = edit.clone();
        more[edit.len() - map.len()] += 1;
        more.extend([0x18, key, 0xf5]);
        more
    };
    let inside = |key| with(encode(&fixed).unwrap(), key);
    let beside = |key| with(encode(&now).unwrap(), key);
    let actor = CommandActor {
        author,
        device,
        event_key: EventKey::of(&[1; 32]),
        action_id: "a".into(),
    };
    let at = |stamp_ms| lalia_contract::CommandContext {
        originals: vec![],
        actor: &actor,
        stamp_ms,
        sent_ms: stamp_ms,
        count: None,
    };
    let DecideResult::Write(post) = ChatFeature::decide(None, None, &at(1_000), &mirror) else {
        panic!("the bridge could not post");
    };
    test_payload::written::<ChatPayload>(&post);
    let next = |last: Option<Vec<u8>>| {
        let mut state = ChatFeature::start(Some(&entry(device, 0, &post))).unwrap();
        if let Some(last) = &last {
            ChatFeature::add(&mut state, &entry(device, 1, last));
        }
        let command = ChatCommand::Edit {
            mentioned_member_ids: None,
            target,
            text: "c".into(),
            link_preview: None,
            origin: Some(Box::default()),
            base: None,
        };
        let payload = match ChatFeature::decide(Some(&state), None, &at(3_000), &command) {
            DecideResult::Write(payload) => payload,
            DecideResult::Refuse(why) => return Err(why),
        };
        let ChatPayload::Edit { origin, .. } = test_payload::written(&payload) else {
            panic!("an edit became something else");
        };
        Ok(origin.unwrap().later)
    };
    assert_eq!(next(None), Ok(BTreeMap::new()));
    assert_eq!(next(Some(edit.clone())), Ok(BTreeMap::new()));
    assert_eq!(next(Some(inside(31))), Err(ChatRefuse::Newer));
    let mut null = inside(31);
    *null.last_mut().unwrap() = 0xf6;
    assert_eq!(next(Some(null)), Err(ChatRefuse::Newer));
    // By its number it says that nobody needs it, inside another key.
    assert_eq!(next(Some(inside(32))), Ok(BTreeMap::new()));
    // A key of its own is repeated.
    let kept = BTreeMap::from([(40, vec![0xf5])]);
    assert_eq!(next(Some(beside(40))), Ok(kept));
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
    let post = |attachments, link_preview: Option<LinkPreview>, origin| {
        encode(&ChatPayload::Post {
            label: Default::default(),
            sent_ms: None,
            posted_time_ms: 1_000,
            text: String::new(),
            reply_to: None,
            attachments,
            link_preview,
            mentioned_member_ids: Some(vec![MemberId::from_bytes([2; 32])]),
            origin,
            count: None,
            poll: None,
        })
        .unwrap()
    };
    let edit = |link_preview| {
        encode(&ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: 2_000,
            target: MessageRef {
                device: DeviceId::from_bytes([1; 32]),
                event_id: EventId::from_bytes([0; 16]),
            },
            text: "edited".into(),
            link_preview,
            origin: None,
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
    // Only a bridge may name a writer, and these are posts of a member.
    let origin = Origin {
        fixed: Fixed::default(),
        now: Changing::default(),
    };
    assert!(!says_newer(std::slice::from_ref(&plain)));
    assert!(!says_newer(&[post(Some(vec![]), None, None)]));
    let with_file = post(Some(vec![file.clone()]), None, None);
    // Files are shown. An edit has no files of its own, so they stay.
    for payloads in [
        std::slice::from_ref(&with_file),
        &[with_file.clone(), edit(None)],
    ] {
        let shown = message(payloads).1;
        assert_eq!((shown.files, shown.newer), (vec![file.clone()], false));
    }
    assert_eq!(message(&[with_file, withdraw.clone()]).1.files, []);
    let with_preview = post(None, Some(preview.clone()), None);
    for more in [
        with_preview.clone(),
        post(None, None, Some(Box::new(origin))),
        later(plain.clone(), 31),
    ] {
        assert!(says_newer(std::slice::from_ref(&more)));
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
    let null = |payload, key| {
        let mut bytes = later(payload, key);
        *bytes.last_mut().unwrap() = 0xf6;
        bytes
    };
    let flags = |entries: &[Vec<u8>]| {
        let shown = message(entries).1;
        (shown.newer, shown.text_newer)
    };
    let newer = null(edit(None), 31);
    assert_eq!(flags(&[plain.clone(), newer.clone()]), (true, true));
    assert_eq!(flags(&[plain.clone(), newer, edit(None)]), (false, false));
    assert_eq!(flags(&[null(plain.clone(), 31), edit(None)]), (true, false));
    assert_eq!(
        flags(&[plain.clone(), null(edit(None), 33)]),
        (false, false)
    );
    assert!(!says_newer(&[later(plain, 32), later(edit(None), 33)]));
}

#[test]
fn a_poll_that_is_half_understood_takes_no_votes() {
    let poll = Poll {
        choices: ["a", "b"]
            .map(|text| PollChoice { text: text.into() })
            .into(),
        most: None,
    };
    let post = encode(&ChatPayload::Post {
        label: Default::default(),
        posted_time_ms: 1_000,
        text: "?".into(),
        reply_to: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: None,
        poll: Some(poll),
    })
    .unwrap();
    // The poll is the last field of the post, and the last choice of the
    // poll that has no `most` the last field of that.
    let inside = |head: &[u8], key: u8| {
        let at = post.windows(head.len()).rposition(|w| w == head).unwrap();
        let mut more = post.clone();
        more[at + head.len() - 1] += 1;
        more.extend([0x18, key, 0xf5]);
        message(&[more]).1
    };
    let in_poll: &[u8] = &[9, 0xa1];
    let in_choice: &[u8] = &[0xa1];
    for head in [in_poll, in_choice] {
        let shown = inside(head, 31);
        assert!(shown.newer && shown.poll.unwrap().newer);
        let shown = inside(head, 32);
        assert!(!shown.newer && !shown.poll.unwrap().newer);
    }
    // Another part of the post says nothing about the poll.
    let shown = message(&[later(post.clone(), 31)]).1;
    assert!(shown.newer && !shown.poll.unwrap().newer);

    let device = DeviceId::from_bytes([1; 32]);
    let creator = AuthorId::Member(MemberId::from_bytes([1; 32]));
    let target = MessageRef {
        device,
        event_id: EventId::from_bytes([0; 16]),
    };
    let state = |newer| ChatItemState {
        label: Default::default(),
        target,
        creator,
        post_stamp: 1_000,
        sent_ms: 1_000,
        post_nr: 1,
        count: None,
        reply_to: None,
        text: "?".into(),
        edited: false,
        deleted: false,
        reactions: BTreeMap::new(),
        attachments: Vec::new(),
        post_newer: newer,
        text_newer: false,
        mentions: None,
        edit_mentions: None,
        poll: Some(PollView {
            choices: vec!["a".into(), "b".into()],
            most: 1,
            votes: BTreeMap::new(),
            closed: false,
            seen: None,
            newer,
        }),
        origin: None,
        poll_newer: Default::default(),
    };
    let actor = CommandActor {
        author: creator,
        device,
        event_key: EventKey::of(&[1; 32]),
        action_id: "a".into(),
    };
    let context = lalia_contract::CommandContext {
        originals: vec![],
        actor: &actor,
        stamp_ms: 0,
        sent_ms: 0,
        count: None,
    };
    let vote = ChatCommand::Vote { target, choices: 1 };
    let close = ChatCommand::Close {
        target,
        closed: true,
    };
    for command in [vote, close] {
        let decide = |newer| ChatFeature::decide(Some(&state(newer)), None, &context, &command);
        assert!(matches!(decide(false), DecideResult::Write(_)));
        assert!(matches!(
            decide(true),
            DecideResult::Refuse(ChatRefuse::NewerPoll)
        ));
    }
}
