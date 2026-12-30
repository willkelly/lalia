//! Doc 3 Chat property-based tests:
//! - Wire round-trip, unknown-field tolerance, and lossless unknown-payload-tag round-trip
//!   across every `ChatPayload` variant and the Personal settings.
//! - Permutation, skew, duplicate, withdrawal and roster-change properties.

use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::SigningKey;
use hegel::TestCase;
use hegel::generators as gs;
use lalia_contract::{FeatureDef, ItemAim, RawEntryRow, fold_feature_state};
use lalia_features::{ChatFeature, ChatItemState, chat_item_key};
use lalia_proto::chat::{
    AttachmentRef, AuthorId, BlindBlobRef, ChatPayload, Count, LinkPreview, MessageRef,
    ReactionState, TimelineOrderKey, payload_posted_ms, payload_target,
};
use lalia_proto::ids::{
    AUDIENCE_TAG_CHANNEL, AudienceId, BlobHash, DeviceId, EventId, MemberId, NetworkId,
};
use lalia_proto::origin::{
    Answers, Changing, File, FileCopy, Fixed, Origin, Program, Reactions, Sticker,
};
use lalia_proto::roster::{
    self, AudienceRecord, DeviceKind, DeviceProvenance, DeviceRecord, MemberRecord, Role,
    RosterBody, RosterEvent, RosterState, sign_device_enrollment, sign_roster,
};
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::wire::{decode, encode, field, fields, understood};

#[path = "../../test_common/test_payload.rs"]
mod test_payload;

fn net_id() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}
fn mem_id(n: u8) -> MemberId {
    MemberId::from_bytes([n; 32])
}
fn aud_id(n: u8) -> AudienceId {
    let mut b = [n; 32];
    b[0] = AUDIENCE_TAG_CHANNEL;
    AudienceId::from_bytes(b)
}
fn ev_id(n: u8) -> EventId {
    EventId::from_bytes([n; 16])
}
fn sk(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}
fn dev_id(seed: u8) -> DeviceId {
    DeviceId::from_bytes(sk(seed).verifying_key().to_bytes())
}
fn enc_pub(seed: u8) -> lalia_proto::ids::X25519Public {
    X25519Secret::from_bytes([seed.wrapping_add(100); 32]).public_key()
}
fn member_dev(seed: u8, member_id: MemberId, active: bool) -> DeviceRecord {
    let ek = enc_pub(seed);
    DeviceRecord {
        device_id: dev_id(seed),
        kind: DeviceKind::MemberDevice {
            member_id,
            enc_key: ek,
            provenance: DeviceProvenance::ServiceReadmitted,
            enrollment_proof: Some(
                sign_device_enrollment(&sk(seed), net_id(), member_id, ek).unwrap(),
            ),
        },
        active,
    }
}

/// Fixture roster:
/// - Alice (`mem_id(1)`, Founder/Admin): `dev_id(1)` (desktop) + `dev_id(10)` (phone)
/// - Bob (`mem_id(2)`, Member): `dev_id(2)`
/// - Carol (`mem_id(3)`, Member or Admin): `dev_id(3)`
/// - Bridge (`dev_id(50)`, `BridgeDevice`): authorized on bridged `aud_id(1)` only
/// - `aud_id(1)`: bridged channel with `initial_name: Some("general")`
/// - `aud_id(2)`: unbridged channel with `initial_name: Some("random")`
fn make_roster_ex(
    version: u64,
    alice_phone_active: bool,
    bob_active: bool,
    carol_admin: bool,
    ch1_bridged: bool,
    include_ch1_alice: bool,
) -> RosterState {
    let service_sk = sk(250);
    let mut ch1_members = vec![mem_id(2), mem_id(3)];
    if include_ch1_alice {
        ch1_members.insert(0, mem_id(1));
    }
    let body = RosterBody {
        network_id: net_id(),
        version,
        members: vec![
            MemberRecord {
                first: vec![dev_id(1)],
                member_id: mem_id(1),
                role: Role::Founder,
                active: true,
                display_name: Some("Alice".to_owned()),
            },
            MemberRecord {
                first: vec![dev_id(2)],
                member_id: mem_id(2),
                role: Role::Member,
                active: bob_active,
                display_name: Some("Bob".to_owned()),
            },
            MemberRecord {
                first: vec![dev_id(3)],
                member_id: mem_id(3),
                role: if carol_admin {
                    Role::Admin
                } else {
                    Role::Member
                },
                active: true,
                display_name: Some("Carol".to_owned()),
            },
        ],
        devices: vec![
            member_dev(1, mem_id(1), true),
            member_dev(10, mem_id(1), alice_phone_active),
            member_dev(2, mem_id(2), bob_active),
            member_dev(3, mem_id(3), true),
            DeviceRecord {
                device_id: dev_id(50),
                kind: DeviceKind::BridgeDevice {
                    enc_key: enc_pub(50),
                },
                active: true,
            },
        ],
        audiences: vec![
            AudienceRecord {
                audience_id: aud_id(1),
                members: ch1_members,
                bridged: Some(ch1_bridged),
                initial_name: Some("general".to_owned()),
                archived: None,
                dm_nonce: None,
                original_members: None,
            },
            AudienceRecord {
                audience_id: aud_id(2),
                members: vec![mem_id(1), mem_id(2), mem_id(3)],
                bridged: Some(false),
                initial_name: Some("random".to_owned()),
                archived: None,
                dm_nonce: None,
                original_members: None,
            },
        ],
    };
    let mut r = RosterState::new(net_id(), dev_id(250));
    let env = sign_roster(&service_sk, &body).unwrap();
    let (next, _) = roster::step(r, RosterEvent::IncomingRoster(env));
    r = next;
    r
}

fn make_roster(version: u64, bob_active: bool, ch1_bridged: bool) -> RosterState {
    make_roster_ex(version, true, bob_active, false, ch1_bridged, true)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TestEvent {
    author_device: DeviceId,
    event_id: EventId,
    author: AuthorId,
    arrival: u64,
    payload: ChatPayload,
    payload_cbor: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FoldedMsg {
    Absent,
    Held,
    Shown {
        state: ChatItemState,
        timeline_order: TimelineOrderKey,
    },
}

impl FoldedMsg {
    fn timeline_order(&self) -> Option<TimelineOrderKey> {
        match self {
            FoldedMsg::Shown { timeline_order, .. } => Some(*timeline_order),
            FoldedMsg::Absent | FoldedMsg::Held => None,
        }
    }
    fn live_state(&self) -> Option<&ChatItemState> {
        match self {
            FoldedMsg::Shown { state, .. } if !state.deleted => Some(state),
            _ => None,
        }
    }
    fn is_withdrawn(&self) -> bool {
        matches!(self, FoldedMsg::Shown { state, .. } if state.deleted)
    }
}

fn fold_via_chat_feature(target: MessageRef, events: &[TestEvent]) -> FoldedMsg {
    let raw: Vec<RawEntryRow<'_>> = events
        .iter()
        .map(|e| RawEntryRow {
            device: e.author_device,
            event_id: e.event_id,
            author: Some(e.author),
            stamp_ms: payload_posted_ms(&e.payload),
            nr: e.arrival as i64,
            mark: false,
            payload: &e.payload_cbor,
        })
        .collect();
    let item_k = chat_item_key(target);
    let (st_opt, _, _) = fold_feature_state::<ChatFeature>(&item_k, &raw);
    match st_opt {
        Some(state) => {
            let clamped = ChatFeature::show(&state, None).stamp;
            FoldedMsg::Shown {
                state,
                timeline_order: TimelineOrderKey {
                    clamped_time_ms: clamped,
                    device: target.device,
                    event_id: target.event_id,
                },
            }
        }
        None if !events.is_empty() => FoldedMsg::Held,
        None => FoldedMsg::Absent,
    }
}

// Outcomes of the Chat-only harness.
#[derive(Debug, PartialEq, Eq)]
enum ChatEffect {
    MessageUpdated {
        audience_id: AudienceId,
        msg_ref: MessageRef,
    },
    Ignored(ChatIgnoreReason),
    Rejected(ChatRejectReason),
}
#[derive(Debug, PartialEq, Eq)]
enum ChatIgnoreReason {
    UnknownPayloadKind,
    DuplicateEvent,
    StaleEditOrReaction,
}
#[derive(Debug, PartialEq, Eq)]
enum ChatRejectReason {
    UnauthorizedAuthor,
}

struct FoldChat {
    next_arrival: u64,
    events: BTreeMap<(AudienceId, MessageRef), Vec<TestEvent>>,
    seen: BTreeSet<(AudienceId, DeviceId, EventId)>,
    folded: BTreeMap<(AudienceId, MessageRef), FoldedMsg>,
}

impl FoldChat {
    fn new() -> Self {
        Self {
            next_arrival: 1,
            events: BTreeMap::new(),
            seen: BTreeSet::new(),
            folded: BTreeMap::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ingest(
        &mut self,
        roster: &RosterState,
        audience_id: AudienceId,
        author_device: DeviceId,
        event_id: EventId,
        persisted: Option<u64>,
        payload: ChatPayload,
    ) -> Vec<ChatEffect> {
        if persisted.is_none() && !roster.can_author(author_device, audience_id) {
            return vec![ChatEffect::Rejected(ChatRejectReason::UnauthorizedAuthor)];
        }
        let Some(target) = payload_target(author_device, event_id, &payload) else {
            return vec![ChatEffect::Ignored(ChatIgnoreReason::UnknownPayloadKind)];
        };
        if !self.seen.insert((audience_id, author_device, event_id)) {
            return vec![ChatEffect::Ignored(ChatIgnoreReason::DuplicateEvent)];
        }
        let arrival = match (&payload, persisted) {
            (ChatPayload::Post { .. }, Some(arr)) => {
                self.next_arrival = self.next_arrival.max(arr + 1);
                arr
            }
            (ChatPayload::Post { .. }, None) => {
                let arr = self.next_arrival;
                self.next_arrival += 1;
                arr
            }
            _ => 0,
        };
        let prev = self
            .folded
            .get(&(audience_id, target))
            .cloned()
            .unwrap_or(FoldedMsg::Absent);
        let payload_cbor = encode(&payload).unwrap();
        test_payload::written::<ChatPayload>(&payload_cbor);
        let list = self.events.entry((audience_id, target)).or_default();
        list.push(TestEvent {
            author_device,
            event_id,
            author: lalia_proto::chat::author_of(roster, author_device),
            arrival,
            payload,
            payload_cbor,
        });
        let next = fold_via_chat_feature(target, list);
        let vis = |m: &FoldedMsg| match m {
            FoldedMsg::Absent => (0u8, false, false, String::new(), BTreeMap::new()),
            FoldedMsg::Held => (1u8, false, false, String::new(), BTreeMap::new()),
            FoldedMsg::Shown { state, .. } => (
                2u8,
                state.deleted,
                state.edited,
                state.text.clone(),
                state.visible_reactions(),
            ),
        };
        let changed = vis(&next) != vis(&prev);
        if !matches!(next, FoldedMsg::Absent) {
            self.folded.insert((audience_id, target), next);
        }
        if changed {
            vec![ChatEffect::MessageUpdated {
                audience_id,
                msg_ref: target,
            }]
        } else {
            vec![ChatEffect::Ignored(ChatIgnoreReason::StaleEditOrReaction)]
        }
    }

    fn timeline(&self, audience_id: AudienceId) -> Vec<&FoldedMsg> {
        let mut rows: Vec<&FoldedMsg> = self
            .folded
            .iter()
            .filter(|((aud, _), st)| *aud == audience_id && st.timeline_order().is_some())
            .map(|(_, st)| st)
            .collect();
        rows.sort_by_key(|m| m.timeline_order().unwrap());
        rows
    }

    fn message_state(&self, audience_id: AudienceId, msg_ref: MessageRef) -> &FoldedMsg {
        self.folded
            .get(&(audience_id, msg_ref))
            .unwrap_or(&FoldedMsg::Absent)
    }
}

fn inject_unknown_field_in_payload(raw: &[u8]) -> Vec<u8> {
    let mut d = minicbor::Decoder::new(raw);
    assert_eq!(d.array().unwrap(), Some(2));
    let tag = d.u32().unwrap();
    let map_len = d.map().unwrap().unwrap();
    let entries_start = d.position();
    let mut out = Vec::new();
    let mut e = minicbor::Encoder::new(&mut out);
    e.array(2).unwrap().u32(tag).unwrap();
    e.map(map_len + 1).unwrap();
    out.extend_from_slice(&raw[entries_start..]);
    let mut e2 = minicbor::Encoder::new(&mut out);
    e2.u32(99).unwrap().str("future-v2-field").unwrap();
    out
}

fn inject_unknown_field_in_map(raw: &[u8]) -> Vec<u8> {
    let mut d = minicbor::Decoder::new(raw);
    let map_len = d.map().unwrap().unwrap();
    let entries_start = d.position();
    let mut out = Vec::new();
    let mut e = minicbor::Encoder::new(&mut out);
    e.map(map_len + 1).unwrap();
    out.extend_from_slice(&raw[entries_start..]);
    let mut e2 = minicbor::Encoder::new(&mut out);
    e2.u32(99).unwrap().str("future-pref").unwrap();
    out
}

#[hegel::test]
fn chat_wire_all_variants_roundtrip_unknown_fields_and_unknown_tag(tc: TestCase) {
    let ts = tc.draw(gs::integers::<i64>().min_value(0).max_value(1_000_000));
    let txt: String = tc.draw(gs::text().max_size(32));
    let emoji: String = tc.draw(gs::text().min_size(1).max_size(8));
    let target = MessageRef {
        device: dev_id(1),
        event_id: ev_id(2),
    };
    let count = Count {
        now: tc.draw(gs::integers::<i64>()),
        prev: tc.draw(gs::integers::<i64>()),
    };
    // The two come together or not at all.
    let half = [&[0x81][..], &encode(&count.now).unwrap()].concat();
    assert!(decode::<Count>(&half).is_err());
    let whole = encode(&count).unwrap();
    let preview = |summary| LinkPreview {
        url: "https://example.org".to_owned(),
        host: "example.org".to_owned(),
        title: Some("Example".to_owned()),
        summary,
    };
    let variants = vec![
        ChatPayload::Post {
            label: Default::default(),
            posted_time_ms: ts,
            text: txt.clone(),
            reply_to: Some(target),
            attachments: Some(vec![AttachmentRef {
                blob_hash: BlobHash::from_bytes([9; 32]),
                size: 42,
                name: "pic.png".to_owned(),
                mime: Some("image/png".to_owned()),
                blind_ref: Some(BlindBlobRef {
                    ciphertext_hash: BlobHash::from_bytes([11; 32]),
                    key_id: lalia_proto::ids::KeyId::from_bytes([12; 16]),
                }),
                width: Some(3),
                height: Some(2),
            }]),
            link_preview: Some(preview(None)),
            mentioned_member_ids: Some(vec![mem_id(2)]),
            origin: Some(Box::new(Origin {
                fixed: draw_fixed(&tc),
                now: Changing::default(),
            })),
            sent_ms: Some(-ts),
            count: Some(count),
            poll: None,
        },
        ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: ts,
            target,
            text: txt.clone(),
            link_preview: Some(preview(Some(txt.clone()))),
            origin: Some(Box::new(Changing {
                edited_ms: Some(ts),
                fixed: Some(draw_fixed(&tc)),
                ..Changing::default()
            })),
        },
        ChatPayload::Withdraw {
            posted_time_ms: ts,
            target,
        },
        ChatPayload::Reaction {
            posted_time_ms: ts,
            target,
            emoji,
            desired: if tc.draw(gs::booleans()) {
                ReactionState::Present
            } else {
                ReactionState::Absent
            },
        },
    ];
    for payload in variants {
        let bytes = encode(&payload).unwrap();
        let decoded: ChatPayload = test_payload::written(&bytes);
        assert_eq!(decoded, payload);
        for ids in [vec![], vec![mem_id(1), mem_id(2)]] {
            let mut edit = payload.clone();
            let ChatPayload::Edit {
                mentioned_member_ids,
                ..
            } = &mut edit
            else {
                break;
            };
            *mentioned_member_ids = Some(ids.clone());
            let mut expected = bytes.clone();
            expected[2] += 1;
            expected.extend([0x18, 32]);
            expected.extend(encode(&ids).unwrap());
            assert_eq!(encode(&edit).unwrap(), expected);
            assert_eq!(test_payload::written::<ChatPayload>(&expected), edit);
        }
        if let ChatPayload::Post { origin, .. } = &payload {
            // `origin` stands behind the count.
            let last = encode(origin).unwrap();
            let bytes = &bytes[..bytes.len() - last.len() - 1];
            let start = bytes.len() - whole.len();
            assert_eq!(bytes[start..], whole);
            let post = [&bytes[..start], &half, &[10], &last].concat();
            assert!(decode::<ChatPayload>(&post).is_err());
        }
        let with_unknown = inject_unknown_field_in_payload(&bytes);
        let decoded_unknown: ChatPayload = decode(&with_unknown).unwrap();
        assert_eq!(decoded_unknown, payload);
    }

    use lalia_proto::personal::{AlertLevel, PersonalPayload, Setting};
    for setting in [
        Setting::Mute(aud_id(1), tc.draw(gs::booleans())),
        Setting::Dim(aud_id(1), tc.draw(gs::booleans())),
        Setting::Alert(aud_id(1), None),
        Setting::Alert(aud_id(1), Some(AlertLevel::Nothing)),
        Setting::Alert(aud_id(1), Some(AlertLevel::Mentions)),
        Setting::Alert(aud_id(1), Some(AlertLevel::Everything)),
        Setting::DiscordMe(std::num::NonZeroU64::new(
            tc.draw(gs::integers::<u64>().min_value(1)),
        )),
        Setting::DiscordMe(None),
        Setting::Read(
            aud_id(1),
            dev_id(1),
            tc.draw(gs::integers::<i64>().min_value(0)),
        ),
    ] {
        let pref = PersonalPayload {
            stamp_ms: ts,
            setting,
        };
        let bytes = encode(&pref).unwrap();
        assert_eq!(test_payload::written::<PersonalPayload>(&bytes), pref);
        assert_eq!(
            decode::<PersonalPayload>(&inject_unknown_field_in_map(&bytes)).unwrap(),
            pref
        );
    }

    // A setting of a later version is whole and not damaged, whether its tag
    // is new or only its alert level.
    let level = tc.draw(gs::integers::<u64>().min_value(3));
    let tag = tc.draw(gs::integers::<u32>().min_value(7));
    for later in [
        encode(&(5_u32, (aud_id(1), level))).unwrap(),
        encode(&(tag, (aud_id(1), 0_u64))).unwrap(),
    ] {
        let bytes = [&[0xa2, 0, 7, 1], &later[..]].concat();
        let read = decode::<PersonalPayload>(&bytes).unwrap();
        assert_eq!(read.stamp_ms, 7);
        assert!(matches!(read.setting, Setting::Unknown(_)), "{read:?}");
        assert_eq!(encode(&read).unwrap(), bytes);
    }

    for id in [1, u64::MAX] {
        let bytes = encode(&(6_u32, id)).unwrap();
        assert_eq!(
            decode::<Setting>(&bytes).unwrap(),
            Setting::DiscordMe(std::num::NonZeroU64::new(id))
        );
    }
    assert_eq!(encode(&Setting::DiscordMe(None)).unwrap(), [0x82, 6, 0xf6]);
    for invalid in [0, 0x20, 0xf4, 0x80] {
        assert!(decode::<Setting>(&[0x82, 6, invalid]).is_err());
    }

    // Retired tag `4` (former ChannelMeta) and future tags `>= 7` decode cleanly as Unknown,
    // preserve raw body verbatim on re-encode, and are ignored by the Chat fold.
    let future_tag = match tc.draw(gs::integers::<u32>().min_value(6).max_value(1000)) {
        6 => 4,
        tag => tag,
    };
    let mut raw_future = Vec::new();
    {
        let mut e = minicbor::Encoder::new(&mut raw_future);
        e.array(2)
            .unwrap()
            .u32(future_tag)
            .unwrap()
            .map(2)
            .unwrap()
            .u32(0)
            .unwrap()
            .str("future-payload")
            .unwrap()
            .u32(1)
            .unwrap()
            .array(2)
            .unwrap()
            .u32(1)
            .unwrap()
            .u32(2)
            .unwrap();
    }
    let decoded_future: ChatPayload = decode(&raw_future).unwrap();
    assert!(matches!(
        &decoded_future,
        ChatPayload::Unknown(u) if u.tag() == future_tag && !u.raw_body().is_empty()
    ));
    let reencoded = encode(&decoded_future).unwrap();
    assert_eq!(
        reencoded, raw_future,
        "Unknown payload re-encoding must preserve raw body bytes verbatim"
    );

    let roster = make_roster(1, true, true);
    let mut state = FoldChat::new();
    let effs = state.ingest(
        &roster,
        aud_id(1),
        dev_id(2),
        ev_id(99),
        None,
        decoded_future,
    );
    assert_eq!(
        effs,
        vec![ChatEffect::Ignored(ChatIgnoreReason::UnknownPayloadKind)]
    );
}

/// Whether it is deleted, its text and its reactions.
type VisibleMessage = (bool, Option<String>, BTreeMap<String, BTreeSet<AuthorId>>);

fn draw_fixed(tc: &TestCase) -> Fixed {
    let id = || gs::integers::<u64>();
    let words = || gs::text().max_size(12);
    let has = || tc.draw(gs::booleans());
    Fixed {
        id: tc.draw(id()),
        writer: tc.draw(gs::optional(id())),
        name: tc.draw(gs::optional(words())),
        program: has().then(|| Program {
            webhook: has(),
            picture: tc.draw(gs::optional(words())),
        }),
        thread: tc.draw(gs::optional(id())),
        answers: has().then(|| Answers {
            message: tc.draw(id()),
            channel: tc.draw(gs::optional(id())),
            forwarded: tc.draw(gs::optional(gs::booleans())),
        }),
        kind: tc.draw(gs::optional(gs::integers::<u32>())),
        stickers: has().then(|| {
            vec![Sticker {
                id: tc.draw(id()),
                name: tc.draw(words()),
                format: tc.draw(gs::integers::<u32>()),
            }]
        }),
        files: has().then(|| {
            let file = |_| File {
                id: tc.draw(gs::integers::<u64>().max_value(3)),
                name: tc.draw(words()),
                size: tc.draw(id()),
                mime: tc.draw(gs::optional(words())),
                width: tc.draw(gs::optional(gs::integers::<u32>())),
                height: tc.draw(gs::optional(gs::integers::<u32>())),
                length_ms: tc.draw(gs::optional(id())),
                description: tc.draw(gs::optional(words())),
                flags: tc.draw(gs::optional(id())),
            };
            (0..tc.draw(gs::integers::<u8>().max_value(3)))
                .map(file)
                .collect()
        }),
        notice: tc.draw(gs::optional(words())),
    }
}

fn draw_copies(tc: &TestCase) -> Vec<FileCopy> {
    let copy = |_| FileCopy {
        id: tc.draw(gs::integers::<u64>().max_value(3)),
        hash: BlobHash::from_bytes([tc.draw(gs::integers::<u8>()); 32]),
        size: tc.draw(gs::integers::<u64>()),
        width: tc.draw(gs::optional(gs::integers::<u32>())),
        height: tc.draw(gs::optional(gs::integers::<u32>())),
    };
    (0..tc.draw(gs::integers::<u8>().max_value(3)))
        .map(copy)
        .collect()
}

/// A bridge that is older than the last edit must repeat what it cannot read,
/// byte for byte, and an app must say when it leaves something out.
#[hegel::test]
fn what_a_message_keeps_of_discord_survives_with_fields_of_a_newer_bridge(tc: TestCase) {
    let has = || tc.draw(gs::booleans());
    // Not the shortest way to write 1, so writing it anew would show.
    let odd = vec![0x82, 0x18, 1, 0x61, b'x'];
    let later: BTreeMap<i64, Vec<u8>> = (0..tc.draw(gs::integers::<u8>().max_value(3)))
        .map(|_| (tc.draw(gs::integers::<i64>().min_value(37)), odd.clone()))
        .collect();
    let sent = Origin {
        fixed: draw_fixed(&tc),
        now: Changing {
            edited_ms: tc.draw(gs::optional(gs::integers::<i64>())),
            reactions: has().then(|| {
                vec![Reactions {
                    emoji: tc.draw(gs::optional(gs::integers::<u64>())),
                    name: tc.draw(gs::text().max_size(8)),
                    count: tc.draw(gs::integers::<u64>()),
                }]
            }),
            title: tc.draw(gs::optional(gs::text().max_size(12))),
            fixed: has().then(|| draw_fixed(&tc)),
            copies: has().then(|| draw_copies(&tc)),
            later,
        },
    };
    let bytes = encode(&sent).unwrap();
    let read: Origin = test_payload::written(&bytes);
    assert_eq!(read, sent);
    // An edit holds the same changing part under the same numbers.
    let edit = encode(&sent.now).unwrap();
    assert_eq!(test_payload::written::<Changing>(&edit), sent.now);
    let mut d = minicbor::Decoder::new(&edit);
    for (key, value) in fields(&mut d).unwrap() {
        assert!(key >= 32, "an edit holds the fixed field {key}");
        assert!(!sent.now.later.contains_key(&key) || value == odd);
    }
    assert_eq!(field::<u64>(&bytes, 0), Some(sent.fixed.id));
}

/// Numbers that are signed for ever, so they are written out.
#[test]
fn the_bytes_of_what_a_message_keeps_of_discord_stay() {
    let hex = |s: &str| {
        let digits = s.as_bytes().chunks(2).map(|b| str::from_utf8(b).unwrap());
        digits
            .map(|b| u8::from_str_radix(b, 16).unwrap())
            .collect::<Vec<_>>()
    };
    let read = |s: &str| decode::<Origin>(&hex(s));
    // {0: 7, 1: 8, 2: "a", 3: {0: true}, 4: 9, 5: {0: 6}, 6: 3, 9: "b", 32: 1000,
    //  33: [{1: "c", 2: 2}], 34: "d", 36: [{0: 11, 1: 32 bytes of 5}]}
    let all = [
        "ac",
        "0007",
        "0108",
        "026161",
        "03a100f5",
        "0409",
        "05a10006",
        "0603",
        "096162",
        "18201903e8",
        "182181a20161630202",
        "18226164",
        "182481a5000b015820",
        &"05".repeat(32),
        "020403050406",
    ];
    let all = all.concat();
    let all = all.as_str();
    let origin = read(all).unwrap();
    assert_eq!((origin.fixed.id, origin.fixed.writer), (7, Some(8)));
    assert_eq!(origin.fixed.name.as_deref(), Some("a"));
    assert!(origin.fixed.program.as_ref().unwrap().webhook);
    assert_eq!(origin.fixed.thread, Some(9));
    assert_eq!(origin.fixed.answers.as_ref().unwrap().message, 6);
    assert_eq!(
        (origin.fixed.kind, origin.now.edited_ms),
        (Some(3), Some(1000))
    );
    assert_eq!(origin.fixed.notice.as_deref(), Some("b"));
    assert_eq!(origin.now.reactions.as_ref().unwrap()[0].count, 2);
    assert_eq!(origin.now.title.as_deref(), Some("d"));
    let copy = FileCopy {
        id: 11,
        hash: BlobHash::from_bytes([5; 32]),
        size: 4,
        width: Some(5),
        height: Some(6),
    };
    assert_eq!(origin.now.copies, Some(vec![copy]));
    assert_eq!(encode(&origin).unwrap(), hex(all));
    assert!(read("a10108").is_err(), "no ID of the message");
    let unsized_file = format!("a20007182481a2000b015820{}", "05".repeat(32));
    assert!(read(&unsized_file).is_err(), "a file without its size");
    // Key 31 must be understood, key 40 need not.
    let left_out = |s: &str| !understood(&read(s).unwrap(), &hex(s));
    assert!(left_out("a20007181ff5"));
    assert!(!left_out("a200071828f5"));
    // Field 35 is known, so its own map must be checked too.
    assert!(left_out("a200071823a20007181ff6"));
    assert!(!left_out("a200071823a200071820f6"));
}

/// The first writer that could be read stays, and the newest content holds.
#[hegel::test]
fn an_edit_replaces_the_content_and_never_the_writer(tc: TestCase) {
    let mut kept = Origin {
        fixed: draw_fixed(&tc),
        now: Changing::default(),
    };
    let mut shown = kept.fixed.clone();
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(4)) {
        let new = match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => None,
            1 => Some(kept.fixed.clone()),
            _ => Some(draw_fixed(&tc)),
        };
        // Without key 35 it is again as in the post.
        let content = new.as_ref().unwrap_or(&kept.fixed);
        if shown.writer.is_none() {
            shown = content.clone();
        } else {
            shown.stickers.clone_from(&content.stickers);
            shown.files.clone_from(&content.files);
            shown.notice.clone_from(&content.notice);
        }
        kept.now = kept.next(Changing {
            fixed: new,
            ..Changing::default()
        });
        assert_eq!(kept.shown(), shown);
        // The bridge asks, and the command asks again.
        assert_eq!(kept.next(kept.now.clone()), kept.now);
        assert_eq!(kept.now.fixed.is_some(), shown != kept.fixed);
    }
}

/// The rows of files go by their place in this list. So a file that came later
/// stands behind the others, and an edit that says nothing keeps them all.
#[hegel::test]
fn files_of_discord_that_are_here_stay_until_discord_or_the_bridge_drops_them(tc: TestCase) {
    let mut kept = Origin {
        fixed: draw_fixed(&tc),
        now: Changing::default(),
    };
    let mut copies = Vec::new();
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(4)) {
        let fixed = tc.draw(gs::booleans()).then(|| draw_fixed(&tc));
        let new = tc.draw(gs::booleans()).then(|| draw_copies(&tc));
        copies = new.clone().unwrap_or(copies);
        kept.now = kept.next(Changing {
            fixed,
            copies: new,
            ..Changing::default()
        });
        let there = kept.shown().files.unwrap_or_default();
        let mut expected = Vec::new();
        for (n, copy) in copies.iter().enumerate() {
            // The same one named again shows nothing more.
            if copies[..n].iter().any(|c| c.id == copy.id) {
                continue;
            }
            if let Some(file) = there.iter().find(|file| file.id == copy.id) {
                // Discord's size is never that of the bytes here.
                let shape = match (copy.width, copy.height) {
                    (Some(width), Some(height)) => Some((width, height)),
                    _ => file.width.zip(file.height),
                };
                expected.push((copy.hash, copy.size, file.name.clone(), shape));
            }
        }
        let files = kept.files().into_iter();
        let files: Vec<_> = files
            .map(|f| (f.blob_hash, f.size, f.name, f.width.zip(f.height)))
            .collect();
        assert_eq!(files, expected);
    }
}

#[derive(Debug, PartialEq, Eq)]
struct VisibleSnapshot {
    /// In the order of the timeline, which is the same on every replica.
    messages: Vec<((AudienceId, MessageRef), VisibleMessage)>,
}

fn snapshot_visible(state: &FoldChat) -> VisibleSnapshot {
    let mut messages = Vec::new();
    for aud in [aud_id(1), aud_id(2)] {
        for m in state.timeline(aud) {
            match m {
                FoldedMsg::Shown { state, .. } if !state.deleted => {
                    messages.push((
                        (aud, state.target),
                        (false, Some(state.text.clone()), state.visible_reactions()),
                    ));
                }
                FoldedMsg::Shown { state, .. } => {
                    messages.push(((aud, state.target), (true, None, BTreeMap::new())));
                }
                FoldedMsg::Absent | FoldedMsg::Held => unreachable!(),
            }
        }
    }
    VisibleSnapshot { messages }
}

/// Who writes with this device. A bridge writes for itself.
fn owner(device: DeviceId) -> AuthorId {
    match [1, 10, 2, 3].map(dev_id).iter().position(|d| *d == device) {
        Some(0 | 1) => AuthorId::Member(mem_id(1)),
        Some(2) => AuthorId::Member(mem_id(2)),
        Some(_) => AuthorId::Member(mem_id(3)),
        None => AuthorId::Device(device),
    }
}

/// What everybody must see of these entries: the last text of the author, and
/// the last wish of each person for each emoji.
fn expected_visible<'a>(
    entries: impl Iterator<Item = (AudienceId, MessageRef, &'a ChatPayload)>,
) -> VisibleSnapshot {
    let mut entries: Vec<_> = entries.collect();
    entries.sort_by_key(|&(aud, id, payload)| (aud, payload_posted_ms(payload), id));
    let messages = entries.iter().filter_map(|&(aud, id, payload)| {
        let ChatPayload::Post { text, .. } = payload else {
            return None;
        };
        let mut text = text;
        let mut reactions = BTreeMap::<_, BTreeSet<_>>::new();
        for &(on, by, payload) in &entries {
            if on != aud || payload_target(by.device, by.event_id, payload) != Some(id) {
                continue;
            }
            let (by, creator) = (owner(by.device), owner(id.device));
            match payload {
                ChatPayload::Withdraw { .. } if by == creator => {
                    return Some(((aud, id), (true, None, BTreeMap::new())));
                }
                ChatPayload::Edit { text: new, .. } if by == creator => text = new,
                ChatPayload::Reaction { emoji, desired, .. } => {
                    let who = reactions.entry(emoji.clone()).or_default();
                    match desired {
                        ReactionState::Present => who.insert(by),
                        ReactionState::Absent => who.remove(&by),
                    };
                }
                ChatPayload::Post { .. }
                | ChatPayload::Edit { .. }
                | ChatPayload::Withdraw { .. }
                | ChatPayload::Vote { .. }
                | ChatPayload::Close { .. }
                | ChatPayload::Unknown(_) => {}
            }
        }
        reactions.retain(|_, who| !who.is_empty());
        Some(((aud, id), (false, Some(text.clone()), reactions)))
    });
    VisibleSnapshot {
        messages: messages.collect(),
    }
}

/// Central convergence property:
/// Feed two replicas ANY two permutations of the same event set — with randomly placed duplicates,
/// skewed clocks, out-of-order edits/withdrawals/reactions, multiple audiences, mid-stream roster
/// changes and Discord bridge authors. Both replicas converge to the same messages
/// in the same order, and these are what the authors wrote.
#[hegel::test]
fn two_replicas_converge_under_any_permutation_duplicates_skew_and_roster_changes(tc: TestCase) {
    let roster_v1 = make_roster_ex(1, true, true, false, true, true);
    // Mid-stream roster update: Carol promoted to Admin!
    let roster_v2 = make_roster_ex(2, true, true, true, true, true);
    let devices = [dev_id(1), dev_id(10), dev_id(2), dev_id(3), dev_id(50)];
    let emojis = ["🔥", "👍"];

    let n_events = tc.draw(gs::integers::<usize>().min_value(6).max_value(18));
    let mut post_refs = Vec::new();
    #[derive(Clone)]
    struct SpecEvent {
        aud: AudienceId,
        dev: DeviceId,
        ev: EventId,
        payload: ChatPayload,
    }
    let mut batch: Vec<SpecEvent> = Vec::with_capacity(n_events);
    let test_skew = tc.draw(gs::booleans());
    for i in 0..n_events {
        let ev = ev_id((i + 1) as u8);
        let aud = if tc.draw(gs::booleans()) {
            aud_id(1)
        } else {
            aud_id(2)
        };
        let dev = devices[tc.draw(gs::integers::<usize>().max_value(devices.len() - 1))];
        let posted_time_ms = if test_skew {
            tc.draw(gs::integers::<i64>().min_value(0).max_value(20_000))
        } else {
            tc.draw(gs::integers::<i64>().min_value(100).max_value(2_000))
        };
        let kind = if post_refs.is_empty() {
            0
        } else {
            tc.draw(gs::integers::<u8>().max_value(4))
        };
        match kind {
            0 => {
                let mref = MessageRef {
                    device: dev,
                    event_id: ev,
                };
                post_refs.push((aud, mref));
                batch.push(SpecEvent {
                    aud,
                    dev,
                    ev,
                    payload: ChatPayload::Post {
                        label: Default::default(),
                        posted_time_ms,
                        text: format!("post-{i}"),
                        reply_to: None,
                        attachments: None,
                        link_preview: None,
                        mentioned_member_ids: None,
                        origin: None,
                        sent_ms: None,
                        count: None,
                        poll: None,
                    },
                });
            }
            1 => {
                let idx = tc.draw(gs::integers::<usize>().max_value(post_refs.len() - 1));
                let (t_aud, target) = post_refs[idx];
                batch.push(SpecEvent {
                    aud: t_aud,
                    dev,
                    ev,
                    payload: ChatPayload::Edit {
                        mentioned_member_ids: None,
                        posted_time_ms,
                        target,
                        text: format!("edit-{i}"),
                        link_preview: None,
                        origin: None,
                    },
                });
            }
            2 => {
                let idx = tc.draw(gs::integers::<usize>().max_value(post_refs.len() - 1));
                let (t_aud, target) = post_refs[idx];
                batch.push(SpecEvent {
                    aud: t_aud,
                    dev,
                    ev,
                    payload: ChatPayload::Withdraw {
                        posted_time_ms,
                        target,
                    },
                });
            }
            3 => {
                let idx = tc.draw(gs::integers::<usize>().max_value(post_refs.len() - 1));
                let (t_aud, target) = post_refs[idx];
                let emoji = emojis[tc.draw(gs::integers::<usize>().max_value(emojis.len() - 1))];
                let desired = if tc.draw(gs::booleans()) {
                    ReactionState::Present
                } else {
                    ReactionState::Absent
                };
                batch.push(SpecEvent {
                    aud: t_aud,
                    dev,
                    ev,
                    payload: ChatPayload::Reaction {
                        posted_time_ms,
                        target,
                        emoji: emoji.to_owned(),
                        desired,
                    },
                });
            }
            _ => {
                // Build Unknown variant strictly through `decode` (private fields).
                let mut raw = Vec::new();
                let mut e = minicbor::Encoder::new(&mut raw);
                e.array(2).unwrap().u32(77).unwrap().map(0).unwrap();
                let unk: ChatPayload = decode(&raw).unwrap();
                batch.push(SpecEvent {
                    aud,
                    dev,
                    ev,
                    payload: unk,
                });
            }
        }
    }

    // Build two shuffled schedules with RANDOMLY PLACED duplicates and mid-stream roster update
    // (after roster v2 lands, re-deliver Carol's meta events to mimic sync reconciliation after
    // promotion — proving `seen_events` did NOT poison them while Carol wasn't admin yet!).
    let mut order_a: Vec<usize> = (0..batch.len()).collect();
    let mut order_b: Vec<usize> = (0..batch.len()).collect();
    for k in (1..order_a.len()).rev() {
        let j = tc.draw(gs::integers::<usize>().max_value(k));
        order_a.swap(k, j);
    }
    for k in (1..order_b.len()).rev() {
        let j = tc.draw(gs::integers::<usize>().max_value(k));
        order_b.swap(k, j);
    }
    // Insert random duplicates at random positions (not just the end).
    for _ in 0..3 {
        let src_a = tc.draw(gs::integers::<usize>().max_value(batch.len() - 1));
        let pos_a = tc.draw(gs::integers::<usize>().max_value(order_a.len()));
        order_a.insert(pos_a, src_a);
        let src_b = tc.draw(gs::integers::<usize>().max_value(batch.len() - 1));
        let pos_b = tc.draw(gs::integers::<usize>().max_value(order_b.len()));
        order_b.insert(pos_b, src_b);
    }
    // Append a full v2 pass so events rejected before v2 promotion are redelivered after v2.
    let split_a = tc.draw(gs::integers::<usize>().max_value(order_a.len()));
    let split_b = tc.draw(gs::integers::<usize>().max_value(order_b.len()));

    let mut replica_a = FoldChat::new();
    let mut replica_b = FoldChat::new();
    let deliver = |st: &mut FoldChat, r: &RosterState, e: &SpecEvent| {
        st.ingest(r, e.aud, e.dev, e.ev, None, e.payload.clone());
    };

    for (pos, &idx) in order_a.iter().enumerate() {
        let r = if pos < split_a {
            &roster_v1
        } else {
            &roster_v2
        };
        deliver(&mut replica_a, r, &batch[idx]);
    }
    for (pos, &idx) in order_b.iter().enumerate() {
        let r = if pos < split_b {
            &roster_v1
        } else {
            &roster_v2
        };
        deliver(&mut replica_b, r, &batch[idx]);
    }
    // Reconcile under final roster v2 (any event rejected pre-promotion is retried cleanly).
    for item in &batch {
        deliver(&mut replica_a, &roster_v2, item);
        deliver(&mut replica_b, &roster_v2, item);
    }

    let shown = snapshot_visible(&replica_a);
    assert_eq!(shown, snapshot_visible(&replica_b));
    // Only the first channel has a bridge.
    let written = batch
        .iter()
        .filter(|e| e.dev != dev_id(50) || e.aud == aud_id(1))
        .map(|e| {
            let id = MessageRef {
                device: e.dev,
                event_id: e.ev,
            };
            (e.aud, id, &e.payload)
        });
    assert_eq!(shown, expected_visible(written));
}

/// Held reactions, edits, withdrawals and roster changes.
struct ChatMachine {
    roster: RosterState,
    roster_ver: u64,
    alice_in_ch1: bool,
    alice_phone_active: bool,
    bob_active: bool,
    ch1_bridged: bool,
    sut: FoldChat,
    next_ev: u8,
    now_ms: i64,
    known_targets: Vec<(AudienceId, MessageRef)>,
    ever_withdrawn: BTreeSet<(AudienceId, MessageRef)>,
}

impl ChatMachine {
    fn new() -> Self {
        Self {
            roster: make_roster(1, true, true),
            roster_ver: 1,
            alice_in_ch1: true,
            alice_phone_active: true,
            bob_active: true,
            ch1_bridged: true,
            sut: FoldChat::new(),
            next_ev: 1,
            now_ms: 1_000,
            known_targets: Vec::new(),
            ever_withdrawn: BTreeSet::new(),
        }
    }

    fn may_write(&self, device: DeviceId, aud: AudienceId) -> bool {
        let first = aud == aud_id(1);
        let alice = !first || self.alice_in_ch1;
        let may = match device {
            d if d == dev_id(1) => alice,
            d if d == dev_id(10) => alice && self.alice_phone_active,
            d if d == dev_id(2) => self.bob_active,
            d if d == dev_id(3) => true,
            _ => first && self.ch1_bridged,
        };
        assert_eq!(self.roster.can_author(device, aud), may);
        may
    }

    fn alloc_ev(&mut self) -> EventId {
        let e = ev_id(self.next_ev);
        self.next_ev = self.next_ev.wrapping_add(1).max(1);
        e
    }
}

#[hegel::state_machine]
impl ChatMachine {
    #[rule]
    fn incoming_post(&mut self, tc: TestCase) {
        tc.assume(self.next_ev < 220);
        let devices = [dev_id(1), dev_id(10), dev_id(2), dev_id(3), dev_id(50)];
        let dev = devices[tc.draw(gs::integers::<usize>().max_value(devices.len() - 1))];
        let aud = if tc.draw(gs::booleans()) {
            aud_id(1)
        } else {
            aud_id(2)
        };
        let ev = self.alloc_ev();
        self.now_ms += 10;
        let posted = self.now_ms + tc.draw(gs::integers::<i64>().min_value(-500).max_value(500));
        let allowed = self.may_write(dev, aud);
        let effs = self.sut.ingest(
            &self.roster,
            aud,
            dev,
            ev,
            None,
            ChatPayload::Post {
                label: Default::default(),
                posted_time_ms: posted,
                text: format!("msg-{}", ev.as_bytes()[0]),
                reply_to: None,
                attachments: None,
                link_preview: None,
                mentioned_member_ids: None,
                origin: None,
                sent_ms: None,
                count: None,
                poll: None,
            },
        );
        if !allowed {
            assert_eq!(
                effs,
                vec![ChatEffect::Rejected(ChatRejectReason::UnauthorizedAuthor)]
            );
        } else {
            let mref = MessageRef {
                device: dev,
                event_id: ev,
            };
            assert_eq!(
                effs,
                vec![ChatEffect::MessageUpdated {
                    audience_id: aud,
                    msg_ref: mref,
                }]
            );
            self.known_targets.push((aud, mref));
        }
    }

    #[rule]
    fn held_reaction_then_post(&mut self, tc: TestCase) {
        tc.assume(self.next_ev < 218);
        let aud = aud_id(1);
        let post_ev = self.alloc_ev();
        let react_ev = self.alloc_ev();
        let target = MessageRef {
            device: dev_id(3),
            event_id: post_ev,
        };
        self.now_ms += 10;
        let desired = if tc.draw(gs::booleans()) {
            ReactionState::Present
        } else {
            ReactionState::Absent
        };
        self.sut.ingest(
            &self.roster,
            aud,
            dev_id(3),
            react_ev,
            None,
            ChatPayload::Reaction {
                posted_time_ms: self.now_ms,
                target,
                emoji: "🔥".to_owned(),
                desired,
            },
        );
        assert!(matches!(
            self.sut.message_state(aud, target),
            FoldedMsg::Held
        ));
        self.sut.ingest(
            &self.roster,
            aud,
            dev_id(3),
            post_ev,
            None,
            ChatPayload::Post {
                label: Default::default(),
                posted_time_ms: self.now_ms,
                text: "late post".to_owned(),
                reply_to: None,
                attachments: None,
                link_preview: None,
                mentioned_member_ids: None,
                origin: None,
                sent_ms: None,
                count: None,
                poll: None,
            },
        );
        self.known_targets.push((aud, target));
        let live = self
            .sut
            .message_state(aud, target)
            .live_state()
            .expect("held post must become Live");
        let has_fire = live
            .visible_reactions()
            .get("🔥")
            .is_some_and(|s| s.contains(&AuthorId::Member(mem_id(3))));
        assert_eq!(has_fire, desired == ReactionState::Present);
    }

    #[rule]
    fn withdraw_known_post(&mut self, tc: TestCase) {
        tc.assume(!self.known_targets.is_empty() && self.next_ev < 220);
        let idx = tc.draw(gs::integers::<usize>().max_value(self.known_targets.len() - 1));
        let (aud, target) = self.known_targets[idx];
        let devices = [dev_id(1), dev_id(10), dev_id(2), dev_id(3), dev_id(50)];
        let actor = devices[tc.draw(gs::integers::<usize>().max_value(devices.len() - 1))];
        let ev = self.alloc_ev();
        self.now_ms += 5;
        let can_author = self.may_write(actor, aud);
        let same_owner = owner(actor) == owner(target.device);
        let already_withdrawn = self.ever_withdrawn.contains(&(aud, target));
        let effs = self.sut.ingest(
            &self.roster,
            aud,
            actor,
            ev,
            None,
            ChatPayload::Withdraw {
                posted_time_ms: self.now_ms,
                target,
            },
        );
        if !can_author {
            assert_eq!(
                effs,
                vec![ChatEffect::Rejected(ChatRejectReason::UnauthorizedAuthor)]
            );
        } else if !same_owner || already_withdrawn {
            assert!(matches!(effs.as_slice(), [ChatEffect::Ignored(_)]));
            if !same_owner {
                assert_eq!(
                    self.sut.message_state(aud, target).is_withdrawn(),
                    already_withdrawn
                );
            }
        } else {
            assert_eq!(
                effs,
                vec![ChatEffect::MessageUpdated {
                    audience_id: aud,
                    msg_ref: target,
                }]
            );
            self.ever_withdrawn.insert((aud, target));
        }
    }

    #[rule]
    fn toggle_roster_permissions(&mut self, tc: TestCase) {
        match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => self.ch1_bridged = !self.ch1_bridged,
            1 => self.alice_in_ch1 = !self.alice_in_ch1, // exercises Denied -> Reconnect -> Publish!
            2 => {
                if self.bob_active {
                    self.bob_active = false;
                }
            }
            _ => {
                if self.alice_phone_active {
                    self.alice_phone_active = false;
                }
            }
        }
        self.now_ms += 10;
        self.roster_ver += 1;
        self.roster = make_roster_ex(
            self.roster_ver,
            self.alice_phone_active,
            self.bob_active,
            false,
            self.ch1_bridged,
            self.alice_in_ch1,
        );
    }

    #[invariant(always_run)]
    fn timeline_and_withdrawals_match_model(&self, _: TestCase) {
        // 1. Withdrawals irreversible & timelines sorted.
        for &(aud, mref) in &self.ever_withdrawn {
            assert!(self.sut.message_state(aud, mref).is_withdrawn());
        }
        // An accepted post stays, whatever the roster says later.
        for &(aud, mref) in &self.known_targets {
            let shown = self.sut.message_state(aud, mref).live_state().is_some();
            assert_eq!(shown, !self.ever_withdrawn.contains(&(aud, mref)));
        }
        for aud in [aud_id(1), aud_id(2)] {
            let tl = self.sut.timeline(aud);
            for w in tl.windows(2) {
                assert!(w[0].timeline_order().unwrap() < w[1].timeline_order().unwrap());
            }
        }
    }
}

#[hegel::test]
fn chat_state_machine_matches_doc3(tc: TestCase) {
    hegel::stateful::machine(ChatMachine::new()).run(tc);
}

#[test]
fn unknown_target_device_edit_held_until_post() {
    let roster_v1 = make_roster_ex(1, true, true, false, true, true);
    let mut state = FoldChat::new();

    // Edit arrives targeting unknown device `dev_id(99)` (e.g. Carol's new phone not in v1 yet).
    // Must be HELD (not permanently dropped in seen_events) so when the post arrives it applies!
    let target = MessageRef {
        device: dev_id(99),
        event_id: ev_id(40),
    };
    let effs = state.ingest(
        &roster_v1,
        aud_id(1),
        dev_id(3),
        ev_id(41),
        None,
        ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: 1010,
            target,
            text: "edited by sibling".to_owned(),
            link_preview: None,
            origin: None,
        },
    );
    assert!(matches!(
        effs.as_slice(),
        [ChatEffect::MessageUpdated { .. }]
    ));
    assert!(matches!(
        state.message_state(aud_id(1), target),
        FoldedMsg::Held
    ));

    // Channel name comes directly from the signed `AudienceRecord` in the roster!
    assert_eq!(roster_v1.audience_initial_name(aud_id(1)), Some("general"));
}

#[test]
fn persisted_arrival_preserves_timeline_order_across_restart() {
    let roster = make_roster(1, true, true);
    let mut s1 = FoldChat::new();

    // Post A (posted 9000, arrival 1) and post B (posted 2000, arrival 2).
    // The stamps order them, not the arrivals.
    s1.ingest(
        &roster,
        aud_id(1),
        dev_id(2),
        ev_id(1),
        None,
        ChatPayload::Post {
            label: Default::default(),
            posted_time_ms: 9000,
            text: "A".to_owned(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            origin: None,
            sent_ms: None,
            count: None,
            poll: None,
        },
    );
    s1.ingest(
        &roster,
        aud_id(1),
        dev_id(2),
        ev_id(2),
        None,
        ChatPayload::Post {
            label: Default::default(),
            posted_time_ms: 2000,
            text: "B".to_owned(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            origin: None,
            sent_ms: None,
            count: None,
            poll: None,
        },
    );
    let mut s2 = FoldChat::new();
    s2.ingest(
        &roster,
        aud_id(1),
        dev_id(2),
        ev_id(2),
        Some(2),
        ChatPayload::Post {
            label: Default::default(),
            posted_time_ms: 2000,
            text: "B".to_owned(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            origin: None,
            sent_ms: None,
            count: None,
            poll: None,
        },
    );
    s2.ingest(
        &roster,
        aud_id(1),
        dev_id(2),
        ev_id(1),
        Some(1),
        ChatPayload::Post {
            label: Default::default(),
            posted_time_ms: 9000,
            text: "A".to_owned(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            origin: None,
            sent_ms: None,
            count: None,
            poll: None,
        },
    );

    let order_before: Vec<EventId> = s1
        .timeline(aud_id(1))
        .into_iter()
        .map(|m| m.live_state().unwrap().target.event_id)
        .collect();
    let order_after: Vec<EventId> = s2
        .timeline(aud_id(1))
        .into_iter()
        .map(|m| m.live_state().unwrap().target.event_id)
        .collect();
    assert_eq!(order_before, vec![ev_id(2), ev_id(1)]);
    assert_eq!(order_after, order_before);
}

#[test]
fn attachment_and_chat_cbor_reservations() {
    let mut enc_att_no_opt = minicbor::Encoder::new(Vec::new());
    enc_att_no_opt
        .map(3)
        .unwrap()
        .u32(0)
        .unwrap()
        .encode(BlobHash::from_bytes([1; 32]))
        .unwrap()
        .u32(1)
        .unwrap()
        .u64(10)
        .unwrap()
        .u32(2)
        .unwrap()
        .str("a.bin")
        .unwrap();
    let att_dec: AttachmentRef = decode(&enc_att_no_opt.into_writer()).unwrap();
    assert_eq!(att_dec.mime, None);
    assert_eq!(att_dec.blind_ref, None);

    let mut enc_att_bad = minicbor::Encoder::new(Vec::new());
    enc_att_bad
        .map(4)
        .unwrap()
        .u32(0)
        .unwrap()
        .encode(BlobHash::from_bytes([1; 32]))
        .unwrap()
        .u32(1)
        .unwrap()
        .u64(10)
        .unwrap()
        .u32(2)
        .unwrap()
        .str("a.bin")
        .unwrap()
        .u32(4)
        .unwrap()
        .str("not-a-blind-ref")
        .unwrap();
    assert!(decode::<AttachmentRef>(&enc_att_bad.into_writer()).is_err());

    let mut enc_post_bad_bridge = minicbor::Encoder::new(Vec::new());
    enc_post_bad_bridge
        .array(2)
        .unwrap()
        .u32(0)
        .unwrap()
        .map(3)
        .unwrap()
        .u32(0)
        .unwrap()
        .i64(100)
        .unwrap()
        .u32(1)
        .unwrap()
        .str("hi")
        .unwrap()
        .u32(10)
        .unwrap()
        .u64(123) // wrong type for origin!
        .unwrap();
    assert!(decode::<ChatPayload>(&enc_post_bad_bridge.into_writer()).is_err());
}
/// Withdrawal preserves the reply reference and edit status in every delivery order.
#[test]
fn seam_c2_reply_orders_cycles_withdrawn_first_and_cbor_compat() {
    use lalia_proto::chat::AuthorId;
    let m_a = MessageRef {
        device: dev_id(1),
        event_id: ev_id(1),
    };
    let m_b = MessageRef {
        device: dev_id(1),
        event_id: ev_id(2),
    };
    let m_c = MessageRef {
        device: dev_id(2),
        event_id: ev_id(3),
    };
    let m_d = MessageRef {
        device: dev_id(2),
        event_id: ev_id(4),
    };
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let author1 = AuthorId::Member(mem_id(1));
    let mk_test_ev = |dev, ev, arr, payload: ChatPayload| TestEvent {
        payload_cbor: encode(&payload).unwrap(),
        author_device: dev,
        event_id: ev,
        author: author1,
        arrival: arr,
        payload,
    };
    let post = |posted_time_ms, reply_to| ChatPayload::Post {
        label: Default::default(),
        posted_time_ms,
        text: "reply-b".into(),
        reply_to,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: None,
        poll: None,
    };
    // The chain and cycles preserve their links in any arrival order.
    // Placement depends only on the individual post's stamp.
    let chain = [
        (m_a, 5_000, None),
        (m_b, 1_000, Some(m_a)),
        (m_c, 500, Some(m_b)),
    ];
    let cycles = [
        (m_a, 100, Some(m_b)),
        (m_b, 200, Some(m_a)),
        (m_c, 300, Some(m_c)),
        (m_d, 50, Some(m_b)),
    ];
    let roster = make_roster(1, true, true);
    let check = |rows: &[(MessageRef, i64, Option<MessageRef>)]| {
        let mut chat = FoldChat::new();
        for &(id, posted, parent) in rows {
            chat.ingest(
                &roster,
                aud_id(1),
                id.device,
                id.event_id,
                None,
                post(posted, parent),
            );
        }
        for &(id, posted, parent) in rows {
            let folded = chat.message_state(aud_id(1), id);
            assert_eq!(folded.live_state().unwrap().reply_to, parent);
            assert_eq!(folded.timeline_order().unwrap().clamped_time_ms, posted);
        }
    };
    for order in perms {
        check(&order.map(|index| chain[index]));
    }
    check(&cycles);
    let b_events = [
        mk_test_ev(m_b.device, m_b.event_id, 2, post(1_000, Some(m_a))),
        mk_test_ev(
            dev_id(1),
            ev_id(20),
            0,
            ChatPayload::Edit {
                mentioned_member_ids: None,
                posted_time_ms: 1_100,
                target: m_b,
                text: "reply-b-edited".into(),
                link_preview: None,
                origin: None,
            },
        ),
        mk_test_ev(
            dev_id(1),
            ev_id(21),
            0,
            ChatPayload::Withdraw {
                posted_time_ms: 1_200,
                target: m_b,
            },
        ),
    ];
    let mut folded_ref = None;
    for p in perms {
        let ordered = vec![
            b_events[p[0]].clone(),
            b_events[p[1]].clone(),
            b_events[p[2]].clone(),
        ];
        let st = fold_via_chat_feature(m_b, &ordered);
        match &st {
            FoldedMsg::Shown {
                state,
                timeline_order,
                ..
            } if state.deleted => {
                assert_eq!(state.reply_to, Some(m_a));
                assert!(state.edited);
                assert_eq!(timeline_order.clamped_time_ms, 1_000);
            }
            other => panic!("expected Withdrawn preserving reply_to & edited, got {other:?}"),
        }
        if let Some(ref exp) = folded_ref {
            assert_eq!(&st, exp);
        } else {
            folded_ref = Some(st);
        }
    }

    // Unknown tags remain forward compatible.
    let mut enc_unk = minicbor::Encoder::new(Vec::new());
    enc_unk
        .array(2)
        .unwrap()
        .u32(99)
        .unwrap()
        .map(1)
        .unwrap()
        .u32(0)
        .unwrap()
        .str("future-chat-variant")
        .unwrap();
    let (aim, stamp_ms, _) = ChatFeature::aim(&enc_unk.into_writer());
    assert_eq!(
        aim,
        ItemAim::Newer {
            on: None,
            signed_time_ms: None
        },
        "unknown chat variant kept without an item"
    );
    assert_eq!(stamp_ms, 0);
}
