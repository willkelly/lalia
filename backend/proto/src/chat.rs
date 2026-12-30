//! Chat and DM wire types and ordering rules.

use minicbor::data::Type;
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::ids::{
    AUDIENCE_TAG_PERSONAL, AudienceId, BlobHash, DeviceId, EventId, KeyId, MemberId, NetworkId,
};
use crate::origin::{Changing, Origin};
use crate::roster::RosterState;
use crate::wire::{fields, understood};

/// Opaque forward-compatibility payload produced ONLY by `minicbor::Decode` for unknown/retired
/// variant tags (4 and from 7 up), preserving exact raw CBOR body bytes verbatim on re-encode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownPayload {
    tag: u32,
    raw_body: Vec<u8>,
}

impl UnknownPayload {
    pub fn tag(&self) -> u32 {
        self.tag
    }

    pub fn raw_body(&self) -> &[u8] {
        &self.raw_body
    }

    /// The rest of `[tag, body]`, of whatever form.
    pub(crate) fn read(tag: u32, d: &mut Decoder<'_>) -> Result<Self, minicbor::decode::Error> {
        if d.datatype()? == Type::Break {
            return Err(minicbor::decode::Error::message("unexpected CBOR break"));
        }
        let start = d.position();
        d.skip()?;
        let raw_body = d.input()[start..d.position()].to_vec();
        Ok(Self { tag, raw_body })
    }

    pub(crate) fn write<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.u32(self.tag)?;
        e.writer_mut()
            .write_all(&self.raw_body)
            .map_err(minicbor::encode::Error::write)
    }

    /// Key 0 of every kind is the time that orders it.
    pub fn stamp(&self) -> Option<i64> {
        crate::wire::field(&self.raw_body, 0)
    }

    /// Key 1 is a message if and only if the entry changes that message. A
    /// kind that creates one puts something else there, as a post does.
    pub fn target(&self) -> Option<MessageRef> {
        crate::wire::field(&self.raw_body, 1)
    }
}

/// Kinds that no version uses any more. Their numbers are never used again.
pub const RETIRED_KINDS: [u32; 1] = [4];

/// Author identity for posts, edits, withdrawals, and reactions.
/// Member devices share authorship across all devices of the same `MemberId`;
/// non-member devices (e.g. Doc 11 `BridgeDevice`) author as `Device(device_id)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub enum AuthorId {
    #[n(0)]
    Member(#[n(0)] MemberId),
    #[n(1)]
    Device(#[n(0)] DeviceId),
}

pub fn author_of(roster: &RosterState, device_id: DeviceId) -> AuthorId {
    match roster.device_owner(device_id) {
        Some(member) => AuthorId::Member(member),
        None => AuthorId::Device(device_id),
    }
}

/// Stable reference to a post: `(originating_device, event_id)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
#[cbor(map)]
pub struct MessageRef {
    #[n(0)]
    pub device: DeviceId,
    #[n(1)]
    pub event_id: EventId,
}

/// Arrival-independent ordering key used for every CRDT latest-wins slot (edits, reactions,
/// channel meta).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
#[cbor(map)]
pub struct RawOrderKey {
    #[n(0)]
    pub posted_time_ms: i64,
    #[n(1)]
    pub device: DeviceId,
    #[n(2)]
    pub event_id: EventId,
}

/// Deterministic `AudienceId` for a member's encrypted single-member personal prefs replica
/// (leading byte `0x03`).
pub fn derive_personal_replica_id(network_id: NetworkId, member_id: MemberId) -> AudienceId {
    let mut input = [0u8; 64];
    input[..32].copy_from_slice(network_id.as_bytes());
    input[32..64].copy_from_slice(member_id.as_bytes());
    let mut out = blake3::derive_key("lalia/personal-prefs-replica/v1", &input);
    out[0] = AUDIENCE_TAG_PERSONAL;
    AudienceId::from_bytes(out)
}

/// Fixed wire-format upper bound on order timestamps (9999-12-31T23:59:59.999Z),
/// never relative to the local clock (`storage-states.md` v2).
pub const MAX_ORDER_TIMESTAMP_MS: i64 = 253_402_300_799_999;

/// Arrival-clamped ordering key used for timeline display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
#[cbor(map)]
pub struct TimelineOrderKey {
    #[n(0)]
    pub clamped_time_ms: i64,
    #[n(1)]
    pub device: DeviceId,
    #[n(2)]
    pub event_id: EventId,
}

/// Reserved additive reference to an encrypted blob held on blind storage peers (Doc 6 / #86).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct BlindBlobRef {
    #[n(0)]
    pub ciphertext_hash: BlobHash,
    #[n(1)]
    pub key_id: KeyId,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AttachmentRef {
    #[n(0)]
    pub blob_hash: BlobHash,
    #[n(1)]
    pub size: u64,
    #[n(2)]
    pub name: String,
    #[n(3)]
    pub mime: Option<String>,
    /// Reserved additive field for Doc 6 blind-peer ciphertext blob replication (#86).
    #[n(4)]
    pub blind_ref: Option<BlindBlobRef>,
    /// The shape of a picture as shown, which only its sender has seen.
    #[n(32)]
    pub width: Option<u32>,
    #[n(33)]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct LinkPreview {
    #[n(0)]
    pub url: String,
    #[n(1)]
    pub host: String,
    #[n(2)]
    pub title: Option<String>,
    #[n(3)]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum ReactionState {
    #[n(0)]
    Present,
    #[n(1)]
    Absent,
}

/// How far the sending device is in this chat, for read marks only. `prev`
/// lets a reader see that a post is missing, since counts leave gaps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(array)]
pub struct Count {
    #[n(0)]
    pub now: i64,
    /// The count that this device used before, 0 for its first post.
    #[n(1)]
    pub prev: i64,
}

/// The author's claim about which package supplied the original text.
/// It grants no rights. Older readers skip the whole field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PostLabel(Option<Box<[u8]>>);

impl PostLabel {
    pub const NONE: Self = Self(None);

    pub fn from_package(bytes: &[u8]) -> Option<Self> {
        crate::valid_package(bytes).then(|| Self(Some(bytes.into())))
    }

    pub fn package(&self) -> Option<&[u8]> {
        self.0.as_deref()
    }
}

impl<'a, C> Decode<'a, C> for PostLabel {
    fn decode(d: &mut Decoder<'a>, _: &mut C) -> Result<Self, minicbor::decode::Error> {
        // Anything a previous reader could skip must leave the Post readable.
        let label = d.probe().bytes().ok().and_then(Self::from_package);
        d.skip()?;
        Ok(label.unwrap_or_default())
    }

    fn nil() -> Option<Self> {
        Some(Self::default())
    }
}

impl<C> Encode<C> for PostLabel {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        let bytes = self
            .package()
            .ok_or_else(|| minicbor::encode::Error::message("absent label"))?;
        e.bytes(bytes)?;
        Ok(())
    }

    fn is_nil(&self) -> bool {
        self.0.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct PostWire {
    #[n(0)]
    posted_time_ms: i64,
    #[n(1)]
    text: String,
    #[n(2)]
    reply_to: Option<MessageRef>,
    #[n(3)]
    attachments: Option<Vec<AttachmentRef>>,
    #[n(4)]
    link_preview: Option<LinkPreview>,
    #[n(5)]
    mentioned_member_ids: Option<Vec<MemberId>>,
    // 6 was the name of a mirrored writer, only in trials that are gone.
    /// The sender's own clock, only shown. The stamp above orders.
    #[n(7)]
    sent_ms: Option<i64>,
    #[n(8)]
    count: Option<Count>,
    #[n(9)]
    poll: Option<Poll>,
    /// Only a bridge's device can say this.
    #[n(10)]
    origin: Option<Box<Origin>>,
    #[n(32)]
    label: PostLabel,
}

/// The choices of a poll. The text of the post is its question.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Poll {
    #[n(0)]
    pub choices: Vec<PollChoice>,
    /// How many choices one person may take. Absent or 0 means one.
    #[n(1)]
    pub most: Option<u32>,
}

/// A map, so that a picture can join the text later.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PollChoice {
    #[n(0)]
    pub text: String,
}

/// A vote is one bit for each choice.
pub const MAX_POLL_CHOICES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct EditWire {
    #[n(0)]
    posted_time_ms: i64,
    #[n(1)]
    target: MessageRef,
    #[n(2)]
    text: String,
    #[n(3)]
    link_preview: Option<LinkPreview>,
    /// As in a post.
    #[n(4)]
    origin: Option<Box<Changing>>,
    #[n(32)]
    mentioned_member_ids: Option<Vec<MemberId>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct WithdrawWire {
    #[n(0)]
    posted_time_ms: i64,
    #[n(1)]
    target: MessageRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct ReactionWire {
    #[n(0)]
    posted_time_ms: i64,
    #[n(1)]
    target: MessageRef,
    #[n(2)]
    emoji: String,
    #[n(3)]
    desired: ReactionState,
}

/// The whole vote of one person, never a part of it.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct VoteWire {
    #[n(0)]
    posted_time_ms: i64,
    #[n(1)]
    target: MessageRef,
    #[n(2)]
    choices: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct CloseWire {
    #[n(0)]
    posted_time_ms: i64,
    #[n(1)]
    target: MessageRef,
    #[n(2)]
    closed: bool,
    #[n(32)]
    seen: Option<Vec<u32>>,
}

// Variant tag 4 (legacy `ChannelMeta`) is RETIRED (channel name & archived live on signed
// `AudienceRecord`); tag 4 decodes as `ChatPayload::Unknown` and is ignored without error.

/// Additive minicbor wire payload carried inside an encrypted Doc 1 entry for Chat & DMs.
/// Encoded as a 2-element CBOR array `[tag: u32, body]`. Unknown/retired tags preserve
/// their raw CBOR body bytes verbatim (`ChatPayload::Unknown`) and are ignored cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatPayload {
    Post {
        label: PostLabel,
        posted_time_ms: i64,
        text: String,
        reply_to: Option<MessageRef>,
        attachments: Option<Vec<AttachmentRef>>,
        link_preview: Option<LinkPreview>,
        /// Reserved additive field for post-v1 `@mentions` (Owner Q7).
        mentioned_member_ids: Option<Vec<MemberId>>,
        /// What a mirrored message keeps of Discord.
        origin: Option<Box<Origin>>,
        /// The sender's own clock, only shown. Absent means the stamp.
        sent_ms: Option<i64>,
        /// Absent means never unread.
        count: Option<Count>,
        poll: Option<Poll>,
    },
    Edit {
        posted_time_ms: i64,
        target: MessageRef,
        text: String,
        link_preview: Option<LinkPreview>,
        /// The changing part, all of it.
        origin: Option<Box<Changing>>,
        /// Absent keeps the post's names. An empty list clears them.
        mentioned_member_ids: Option<Vec<MemberId>>,
    },
    Withdraw {
        posted_time_ms: i64,
        target: MessageRef,
    },
    Reaction {
        posted_time_ms: i64,
        target: MessageRef,
        emoji: String,
        desired: ReactionState,
    },
    /// Bit n of `choices` stands for choice n. No bit takes the vote back.
    Vote {
        posted_time_ms: i64,
        target: MessageRef,
        choices: u32,
    },
    /// Closes a poll or opens it again.
    Close {
        posted_time_ms: i64,
        target: MessageRef,
        closed: bool,
        /// The votes for each choice that the writer saw when closing.
        seen: Option<Vec<u32>>,
    },
    /// Forward-compatibility variant for unknown/retired payload kinds, preserving the exact raw
    /// CBOR body bytes for lossless round-tripping (constructible only via Decode).
    Unknown(UnknownPayload),
}

impl<C> Encode<C> for ChatPayload {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        match self {
            ChatPayload::Post {
                label,
                posted_time_ms,
                text,
                reply_to,
                attachments,
                link_preview,
                mentioned_member_ids,
                origin,
                sent_ms,
                count,
                poll,
            } => {
                e.array(2)?.u32(0)?;
                PostWire {
                    label: label.clone(),
                    posted_time_ms: *posted_time_ms,
                    text: text.clone(),
                    reply_to: *reply_to,
                    attachments: attachments.clone(),
                    link_preview: link_preview.clone(),
                    mentioned_member_ids: mentioned_member_ids.clone(),
                    origin: origin.clone(),
                    sent_ms: *sent_ms,
                    count: *count,
                    poll: poll.clone(),
                }
                .encode(e, ctx)
            }
            ChatPayload::Edit {
                posted_time_ms,
                target,
                text,
                link_preview,
                origin,
                mentioned_member_ids,
            } => {
                e.array(2)?.u32(1)?;
                EditWire {
                    posted_time_ms: *posted_time_ms,
                    target: *target,
                    text: text.clone(),
                    link_preview: link_preview.clone(),
                    origin: origin.clone(),
                    mentioned_member_ids: mentioned_member_ids.clone(),
                }
                .encode(e, ctx)
            }
            ChatPayload::Withdraw {
                posted_time_ms,
                target,
            } => {
                e.array(2)?.u32(2)?;
                WithdrawWire {
                    posted_time_ms: *posted_time_ms,
                    target: *target,
                }
                .encode(e, ctx)
            }
            ChatPayload::Reaction {
                posted_time_ms,
                target,
                emoji,
                desired,
            } => {
                e.array(2)?.u32(3)?;
                ReactionWire {
                    posted_time_ms: *posted_time_ms,
                    target: *target,
                    emoji: emoji.clone(),
                    desired: *desired,
                }
                .encode(e, ctx)
            }
            ChatPayload::Vote {
                posted_time_ms,
                target,
                choices,
            } => {
                e.array(2)?.u32(5)?;
                VoteWire {
                    posted_time_ms: *posted_time_ms,
                    target: *target,
                    choices: *choices,
                }
                .encode(e, ctx)
            }
            ChatPayload::Close {
                posted_time_ms,
                target,
                closed,
                seen,
            } => {
                e.array(2)?.u32(6)?;
                CloseWire {
                    posted_time_ms: *posted_time_ms,
                    target: *target,
                    closed: *closed,
                    seen: seen.clone(),
                }
                .encode(e, ctx)
            }
            ChatPayload::Unknown(u) => {
                if matches!(u.tag, 0..=3 | 5 | 6) || u.raw_body.is_empty() {
                    return Err(minicbor::encode::Error::message(
                        "UnknownPayload must have an unknown tag and valid raw_body",
                    ));
                }
                u.write(e.array(2)?)
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for ChatPayload {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let len = d.array()?;
        if len != Some(2) {
            return Err(minicbor::decode::Error::message(
                "ChatPayload must be a 2-element array [tag, body]",
            ));
        }
        let tag = d.u32()?;
        match tag {
            0 => {
                let w = PostWire::decode(d, ctx)?;
                if let Some(poll) = &w.poll
                    && !(1..=MAX_POLL_CHOICES).contains(&poll.choices.len())
                {
                    return Err(minicbor::decode::Error::message(
                        "a poll has 1 to 32 choices",
                    ));
                }
                Ok(ChatPayload::Post {
                    label: w.label,
                    posted_time_ms: w.posted_time_ms,
                    text: w.text,
                    reply_to: w.reply_to,
                    attachments: w.attachments,
                    link_preview: w.link_preview,
                    mentioned_member_ids: w.mentioned_member_ids,
                    origin: w.origin,
                    sent_ms: w.sent_ms,
                    count: w.count,
                    poll: w.poll,
                })
            }
            1 => {
                let w = EditWire::decode(d, ctx)?;
                Ok(ChatPayload::Edit {
                    posted_time_ms: w.posted_time_ms,
                    target: w.target,
                    text: w.text,
                    link_preview: w.link_preview,
                    origin: w.origin,
                    mentioned_member_ids: w.mentioned_member_ids,
                })
            }
            2 => {
                let w = WithdrawWire::decode(d, ctx)?;
                Ok(ChatPayload::Withdraw {
                    posted_time_ms: w.posted_time_ms,
                    target: w.target,
                })
            }
            3 => {
                let w = ReactionWire::decode(d, ctx)?;
                Ok(ChatPayload::Reaction {
                    posted_time_ms: w.posted_time_ms,
                    target: w.target,
                    emoji: w.emoji,
                    desired: w.desired,
                })
            }
            5 => {
                let w = VoteWire::decode(d, ctx)?;
                Ok(ChatPayload::Vote {
                    posted_time_ms: w.posted_time_ms,
                    target: w.target,
                    choices: w.choices,
                })
            }
            6 => {
                let w = CloseWire::decode(d, ctx)?;
                Ok(ChatPayload::Close {
                    posted_time_ms: w.posted_time_ms,
                    target: w.target,
                    closed: w.closed,
                    seen: w.seen,
                })
            }
            tag => Ok(ChatPayload::Unknown(UnknownPayload::read(tag, d)?)),
        }
    }
}

/// Whether this version understands everything that it must in the poll of
/// this post. Other unknown parts of the post do not change its numbers. If
/// the post cannot be read again the answer is no: then nobody votes on it.
pub fn poll_understood(poll: &Poll, post: &[u8]) -> bool {
    let mut d = Decoder::new(post);
    let head = d.array().and_then(|_| d.u32());
    let sent = head.and_then(|_| fields(&mut d));
    sent.is_ok_and(|sent| sent.get(&9).is_some_and(|sent| understood(poll, sent)))
}

pub fn payload_target(
    author_device: DeviceId,
    event_id: EventId,
    payload: &ChatPayload,
) -> Option<MessageRef> {
    match payload {
        ChatPayload::Post { .. } => Some(MessageRef {
            device: author_device,
            event_id,
        }),
        ChatPayload::Edit { target, .. }
        | ChatPayload::Withdraw { target, .. }
        | ChatPayload::Reaction { target, .. }
        | ChatPayload::Vote { target, .. }
        | ChatPayload::Close { target, .. } => Some(*target),
        ChatPayload::Unknown(kind) => kind.target(),
    }
}

/// Posted timestamp carried by a `ChatPayload` (`0` if an `Unknown` has none).
pub fn payload_posted_ms(payload: &ChatPayload) -> i64 {
    match payload {
        ChatPayload::Post { posted_time_ms, .. }
        | ChatPayload::Edit { posted_time_ms, .. }
        | ChatPayload::Withdraw { posted_time_ms, .. }
        | ChatPayload::Reaction { posted_time_ms, .. }
        | ChatPayload::Vote { posted_time_ms, .. }
        | ChatPayload::Close { posted_time_ms, .. } => *posted_time_ms,
        ChatPayload::Unknown(kind) => kind.stamp().unwrap_or(0),
    }
}
