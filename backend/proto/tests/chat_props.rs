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
    AttachmentRef, AuthorId, BlindBlobRef, ChatPayload, LinkPreview, MessageRef, ReactionState,
    TimelineOrderKey, payload_posted_ms, payload_target,
};
use lalia_proto::ids::{
    AUDIENCE_TAG_CHANNEL, AudienceId, BlobHash, DeviceId, EventId, MemberId, NetworkId,
};
use lalia_proto::roster::{
    self, AudienceRecord, DeviceKind, DeviceProvenance, DeviceRecord, MemberRecord, Role,
    RosterBody, RosterEvent, RosterState, sign_device_enrollment, sign_roster,
};
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::wire::{decode, encode};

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
                member_id: mem_id(1),
                role: Role::Founder,
                active: true,
                display_name: Some("Alice".to_owned()),
            },
            MemberRecord {
                member_id: mem_id(2),
                role: Role::Member,
                active: bob_active,
                display_name: Some("Bob".to_owned()),
            },
            MemberRecord {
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
    received_ms: i64,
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
            received_ms: e.received_ms,
            nr: e.arrival as i64,
            mark: false,
            payload: &e.payload_cbor,
        })
        .collect();
    let item_k = chat_item_key(target);
    let (st_opt, _, _, _) = fold_feature_state::<ChatFeature>(&item_k, &raw);
    match st_opt {
        Some(state) => {
            let clamped = ChatFeature::show(&state, None).own;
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
        arrival_time_ms: i64,
        persisted: Option<(i64, u64)>,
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
        let (clamped_ms, arrival) = match (&payload, persisted) {
            (ChatPayload::Post { .. }, Some((cm, arr))) => {
                self.next_arrival = self.next_arrival.max(arr + 1);
                (cm, arr)
            }
            (ChatPayload::Post { .. }, None) => {
                let arr = self.next_arrival;
                self.next_arrival += 1;
                (arrival_time_ms, arr)
            }
            _ => (arrival_time_ms, 0),
        };
        let prev = self
            .folded
            .get(&(audience_id, target))
            .cloned()
            .unwrap_or(FoldedMsg::Absent);
        let payload_cbor = encode(&payload).unwrap();
        let list = self.events.entry((audience_id, target)).or_default();
        list.push(TestEvent {
            author_device,
            event_id,
            author: lalia_proto::chat::author_of(roster, author_device),
            received_ms: clamped_ms,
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
    let variants = vec![
        ChatPayload::Post {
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
            }]),
            link_preview: Some(LinkPreview {
                url: "https://example.org".to_owned(),
                host: "example.org".to_owned(),
                title: Some("Example".to_owned()),
                summary: None,
            }),
            mentioned_member_ids: Some(vec![mem_id(2)]),
            bridge_author: Some("discord-alice".to_owned()),
        },
        ChatPayload::Edit {
            posted_time_ms: ts,
            target,
            text: txt.clone(),
            link_preview: None,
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
        let decoded: ChatPayload = decode(&bytes).unwrap();
        assert_eq!(decoded, payload);
        let with_unknown = inject_unknown_field_in_payload(&bytes);
        let decoded_unknown: ChatPayload = decode(&with_unknown).unwrap();
        assert_eq!(decoded_unknown, payload);
    }

    use lalia_proto::personal::{ItemRef, PersonalPayload, Setting};
    use lalia_proto::sync_gate::FeatureLabel;
    for setting in [
        Setting::Mute(aud_id(1), tc.draw(gs::booleans())),
        Setting::Dim(aud_id(1), tc.draw(gs::booleans())),
        Setting::Read(
            aud_id(1),
            ItemRef {
                feature: FeatureLabel::Chat,
                item: chat_item_key(MessageRef {
                    device: dev_id(1),
                    event_id: ev_id(5),
                }),
            },
        ),
    ] {
        let pref = PersonalPayload {
            stamp_ms: ts,
            setting,
        };
        let bytes = encode(&pref).unwrap();
        assert_eq!(decode::<PersonalPayload>(&bytes).unwrap(), pref);
        assert_eq!(
            decode::<PersonalPayload>(&inject_unknown_field_in_map(&bytes)).unwrap(),
            pref
        );
    }

    // Retired tag `4` (former ChannelMeta) and future tags `>= 5` decode cleanly as Unknown,
    // preserve raw body verbatim on re-encode, and are ignored by the Chat fold.
    let future_tag = tc.draw(gs::integers::<u32>().min_value(4).max_value(1000));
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
        1000,
        None,
        decoded_future,
    );
    assert_eq!(
        effs,
        vec![ChatEffect::Ignored(ChatIgnoreReason::UnknownPayloadKind)]
    );
}

#[derive(Debug, PartialEq, Eq)]
struct VisibleSnapshot {
    messages: BTreeMap<
        (AudienceId, MessageRef),
        (bool, Option<String>, BTreeMap<String, BTreeSet<AuthorId>>),
    >,
}

fn snapshot_visible(state: &FoldChat) -> VisibleSnapshot {
    let mut messages = BTreeMap::new();
    for aud in [aud_id(1), aud_id(2)] {
        for m in state.timeline(aud) {
            match m {
                FoldedMsg::Shown { state, .. } if !state.deleted => {
                    messages.insert(
                        (aud, state.target),
                        (false, Some(state.text.clone()), state.visible_reactions()),
                    );
                }
                FoldedMsg::Shown { state, .. } => {
                    messages.insert((aud, state.target), (true, None, BTreeMap::new()));
                }
                FoldedMsg::Absent | FoldedMsg::Held => unreachable!(),
            }
        }
    }
    VisibleSnapshot { messages }
}

/// Central convergence property:
/// Feed two replicas ANY two permutations of the same event set — with randomly placed duplicates,
/// skewed clocks, out-of-order edits/withdrawals/reactions, multiple audiences, mid-stream roster
/// changes and Discord bridge authors. Both replicas converge to the same messages.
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
                        posted_time_ms,
                        text: format!("post-{i}"),
                        reply_to: None,
                        attachments: None,
                        link_preview: None,
                        mentioned_member_ids: None,
                        bridge_author: None,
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
                        posted_time_ms,
                        target,
                        text: format!("edit-{i}"),
                        link_preview: None,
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
    let mut clock_a = if test_skew {
        tc.draw(gs::integers::<i64>().min_value(100).max_value(500))
    } else {
        5_000
    };
    let mut clock_b = if test_skew {
        tc.draw(gs::integers::<i64>().min_value(5_000).max_value(9_000))
    } else {
        6_000
    };

    let deliver = |st: &mut FoldChat, r: &RosterState, clock: i64, e: &SpecEvent| {
        st.ingest(r, e.aud, e.dev, e.ev, clock, None, e.payload.clone());
    };

    for (pos, &idx) in order_a.iter().enumerate() {
        clock_a += tc.draw(gs::integers::<i64>().min_value(0).max_value(20));
        let r = if pos < split_a {
            &roster_v1
        } else {
            &roster_v2
        };
        deliver(&mut replica_a, r, clock_a, &batch[idx]);
    }
    for (pos, &idx) in order_b.iter().enumerate() {
        clock_b += tc.draw(gs::integers::<i64>().min_value(0).max_value(20));
        let r = if pos < split_b {
            &roster_v1
        } else {
            &roster_v2
        };
        deliver(&mut replica_b, r, clock_b, &batch[idx]);
    }
    // Reconcile under final roster v2 (any event rejected pre-promotion is retried cleanly).
    for item in &batch {
        deliver(&mut replica_a, &roster_v2, clock_a + 100, item);
        deliver(&mut replica_b, &roster_v2, clock_b + 100, item);
    }

    assert_eq!(snapshot_visible(&replica_a), snapshot_visible(&replica_b));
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
        let allowed = self.roster.can_author(dev, aud);
        let effs = self.sut.ingest(
            &self.roster,
            aud,
            dev,
            ev,
            self.now_ms,
            None,
            ChatPayload::Post {
                posted_time_ms: posted,
                text: format!("msg-{}", ev.as_bytes()[0]),
                reply_to: None,
                attachments: None,
                link_preview: None,
                mentioned_member_ids: None,
                bridge_author: None,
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
            self.now_ms,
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
            self.now_ms + 1,
            None,
            ChatPayload::Post {
                posted_time_ms: self.now_ms,
                text: "late post".to_owned(),
                reply_to: None,
                attachments: None,
                link_preview: None,
                mentioned_member_ids: None,
                bridge_author: None,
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
        let model_owner = |d: DeviceId| -> AuthorId {
            if d == dev_id(1) || d == dev_id(10) {
                AuthorId::Member(mem_id(1))
            } else if d == dev_id(2) {
                AuthorId::Member(mem_id(2))
            } else if d == dev_id(3) {
                AuthorId::Member(mem_id(3))
            } else {
                AuthorId::Device(d)
            }
        };
        let can_author = self.roster.can_author(actor, aud);
        let same_owner = model_owner(actor) == model_owner(target.device);
        let already_withdrawn = self.ever_withdrawn.contains(&(aud, target));
        let effs = self.sut.ingest(
            &self.roster,
            aud,
            actor,
            ev,
            self.now_ms,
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
        1000,
        None,
        ChatPayload::Edit {
            posted_time_ms: 1010,
            target,
            text: "edited by sibling".to_owned(),
            link_preview: None,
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

    // Post A (posted 9000, arrived at 1000 -> clamped to 1000, arrival 1).
    // Post B (posted 2000, arrived at 2000 -> clamped to 2000, arrival 2).
    s1.ingest(
        &roster,
        aud_id(1),
        dev_id(2),
        ev_id(1),
        1000,
        None,
        ChatPayload::Post {
            posted_time_ms: 9000,
            text: "A".to_owned(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            bridge_author: None,
        },
    );
    s1.ingest(
        &roster,
        aud_id(1),
        dev_id(2),
        ev_id(2),
        2000,
        None,
        ChatPayload::Post {
            posted_time_ms: 2000,
            text: "B".to_owned(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            bridge_author: None,
        },
    );
    let mut s2 = FoldChat::new();
    s2.ingest(
        &roster,
        aud_id(1),
        dev_id(2),
        ev_id(2),
        2000,
        Some((2000, 2)),
        ChatPayload::Post {
            posted_time_ms: 2000,
            text: "B".to_owned(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            bridge_author: None,
        },
    );
    s2.ingest(
        &roster,
        aud_id(1),
        dev_id(2),
        ev_id(1),
        1000,
        Some((1000, 1)),
        ChatPayload::Post {
            posted_time_ms: 9000,
            text: "A".to_owned(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            bridge_author: None,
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
    assert_eq!(order_before, vec![ev_id(1), ev_id(2)]);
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
        .u32(6)
        .unwrap()
        .u64(123) // wrong type for bridge_author!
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
    let mk_test_ev = |dev, ev, rec, arr, payload: ChatPayload| TestEvent {
        payload_cbor: encode(&payload).unwrap(),
        author_device: dev,
        event_id: ev,
        author: author1,
        received_ms: rec,
        arrival: arr,
        payload,
    };
    let post = |posted_time_ms, reply_to| ChatPayload::Post {
        posted_time_ms,
        text: "reply-b".into(),
        reply_to,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        bridge_author: None,
    };
    // The chain and cycles preserve their links in any arrival order.
    // Placement depends only on the individual post's stamp and receipt.
    let chain = [
        (m_a, 5_000, 5_000, None),
        (m_b, 5_001, 1_000, Some(m_a)),
        (m_c, 5_002, 500, Some(m_b)),
    ];
    let cycles = [
        (m_a, 100, 100, Some(m_b)),
        (m_b, 200, 200, Some(m_a)),
        (m_c, 300, 300, Some(m_c)),
        (m_d, 201, 50, Some(m_b)),
    ];
    let roster = make_roster(1, true, true);
    let check = |rows: &[(MessageRef, i64, i64, Option<MessageRef>)]| {
        let mut chat = FoldChat::new();
        for &(id, posted, received, parent) in rows {
            chat.ingest(
                &roster,
                aud_id(1),
                id.device,
                id.event_id,
                received,
                None,
                post(posted, parent),
            );
        }
        for &(id, posted, received, parent) in rows {
            let folded = chat.message_state(aud_id(1), id);
            assert_eq!(folded.live_state().unwrap().reply_to, parent);
            assert_eq!(
                folded.timeline_order().unwrap().clamped_time_ms,
                posted.min(received)
            );
        }
    };
    for order in perms {
        check(&order.map(|index| chain[index]));
    }
    check(&cycles);
    let b_events = [
        mk_test_ev(m_b.device, m_b.event_id, 1_000, 2, post(1_000, Some(m_a))),
        mk_test_ev(
            dev_id(1),
            ev_id(20),
            1_100,
            0,
            ChatPayload::Edit {
                posted_time_ms: 1_100,
                target: m_b,
                text: "reply-b-edited".into(),
                link_preview: None,
            },
        ),
        mk_test_ev(
            dev_id(1),
            ev_id(21),
            1_200,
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
        ItemAim::ForwardUnknown {
            signed_time_ms: None
        },
        "unknown chat variant kept without an item"
    );
    assert_eq!(stamp_ms, 0);
}
