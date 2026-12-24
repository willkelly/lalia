//! Chat feature implementation (`core-items.md` §4 + `core-tables.md` T2/T4).

use std::collections::{BTreeMap, BTreeSet};

use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, FileRef, ItemAim, ItemEntry,
    ItemRowView, ItemStatus, Reduction, ReductionPlan, WriteWho, checked_count, checked_stamp,
    decode_default_item_key, default_item_key,
};
use lalia_proto::chat::{
    AttachmentRef, AuthorId, ChatPayload, LinkPreview, MessageRef, ReactionState,
};
use lalia_proto::ids::MemberId;
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode, understood};
use minicbor::{Decode, Encode};

/// Encode a Chat `MessageRef` into its canonical 48-byte `item` key (`device || event_id`).
pub fn chat_item_key(target: MessageRef) -> Vec<u8> {
    default_item_key(target.device, target.event_id)
}

/// Decode a 48-byte Chat `item` key back into a `MessageRef`.
pub fn decode_chat_item_key(bytes: &[u8]) -> Option<MessageRef> {
    let (device, event_id) = decode_default_item_key(bytes)?;
    Some(MessageRef { device, event_id })
}

/// The longest emoji of several people with skin tones takes 41 bytes, a flag of a region 28,
/// and Discord's name for an emoji of its own 57.
pub const MAX_REACTION_BYTES: usize = 128;

/// Whether this can stand below a message. Checked when it is written and again in the fold,
/// because a signed one can come from any device.
fn is_reaction(emoji: &str) -> bool {
    !emoji.trim().is_empty() && emoji.len() <= MAX_REACTION_BYTES
}

/// Compact CBOR metadata stored in `items.data` for a Chat message row (`text` lives in `item_texts`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ChatItemData {
    #[n(0)]
    pub author: AuthorId,
    #[n(1)]
    pub edited: bool,
    #[n(2)]
    pub reactions: BTreeMap<String, Vec<AuthorId>>,
    /// Creation entry `nr` (arrival for the delivery indicator).
    #[n(3)]
    pub post_nr: u64,
    /// It names the member who reads here.
    #[n(4)]
    pub mentions_me: bool,
    /// It has a part that this version cannot show.
    #[n(5)]
    pub newer: bool,
    /// The names are as the sender wrote them. Clean them before use.
    #[n(6)]
    pub files: Vec<AttachmentRef>,
}

/// Pure in-memory fold state for one Chat message item (never saved to SQLite).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatItemState {
    pub target: MessageRef,
    pub creator: AuthorId,
    pub post_stamp: i64,
    pub sent_ms: i64,
    pub post_nr: i64,
    pub count: Option<i64>,
    pub reply_to: Option<MessageRef>,
    pub text: String,
    pub edited: bool,
    pub deleted: bool,
    pub reactions: BTreeMap<String, BTreeSet<AuthorId>>,
    pub attachments: Vec<AttachmentRef>,
    /// The post has a part that this version cannot show.
    pub post_newer: bool,
    /// The same for a part that belongs to the text. An edit replaces it.
    pub text_newer: bool,
    pub mentions: Vec<MemberId>,
}

/// The members that one message can name. The rest is not looked at.
pub const MENTION_LIMIT: usize = 64;

impl ChatItemState {
    pub fn visible_reactions(&self) -> BTreeMap<String, BTreeSet<AuthorId>> {
        self.reactions
            .iter()
            .filter(|(_, s)| !s.is_empty())
            .map(|(k, s)| (k.clone(), s.clone()))
            .collect()
    }
}

/// Typed Chat command refusal (`core-tables.md` T2 + PINNED 14:45).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatRefuse {
    TargetMissing,
    Deleted,
    NotCreator,
    Reaction,
    EncodeFailed,
}

impl std::fmt::Display for ChatRefuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TargetMissing => write!(f, "This message is damaged or not on this device."),
            Self::Deleted => write!(f, "A deleted message cannot be changed."),
            Self::NotCreator => write!(f, "Only the author can change a message."),
            Self::Reaction => write!(f, "This cannot be used as a reaction."),
            Self::EncodeFailed => write!(f, "This message could not be saved."),
        }
    }
}

/// Chat commands checked by `ChatFeature::decide` (`core-items.md` §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatCommand {
    Post {
        text: String,
        reply_to: Option<MessageRef>,
        /// The original time of an imported message. A native post has none.
        requested_ms: Option<i64>,
        attachments: Option<Vec<AttachmentRef>>,
        link_preview: Option<LinkPreview>,
        mentioned_member_ids: Option<Vec<MemberId>>,
        bridge_author: Option<String>,
    },
    Edit {
        target: MessageRef,
        text: String,
        link_preview: Option<LinkPreview>,
    },
    Delete {
        target: MessageRef,
    },
    React {
        target: MessageRef,
        emoji: String,
        desired: ReactionState,
    },
}

/// Canonical CBOR projection of ALL content fields for `S6` command fingerprinting (never includes
/// a time, so retries at a new wall-clock ms still produce the identical fingerprint).
#[derive(Encode)]
#[cbor(map)]
struct PostFingerprintBody<'a> {
    #[n(0)]
    text: &'a str,
    #[n(1)]
    attachments: &'a Option<Vec<AttachmentRef>>,
    #[n(2)]
    link_preview: &'a Option<LinkPreview>,
    // 3 was the list of mentions. It follows from the text and the names of
    // that moment, so a retry after a change of a name is still the same.
    #[n(4)]
    bridge_author: &'a Option<String>,
}

#[derive(Encode)]
#[cbor(map)]
struct EditFingerprintBody<'a> {
    #[n(0)]
    text: &'a str,
    #[n(1)]
    link_preview: &'a Option<LinkPreview>,
}

#[derive(Encode)]
#[cbor(map)]
struct ReactFingerprintBody<'a> {
    #[n(0)]
    emoji: &'a str,
    #[n(1)]
    present: bool,
}

/// Whether the sender's version wrote a field that this one must understand
/// and does not know.
fn has_unknown_field(entry: &ItemEntry<'_, Option<ChatPayload>>) -> bool {
    let decoded = entry.decoded.as_ref();
    decoded.is_some_and(|payload| !understood(payload, entry.payload))
}

pub struct ChatFeature;

impl FeatureDef for ChatFeature {
    type State = ChatItemState;
    type Decoded = Option<ChatPayload>;
    type Command = ChatCommand;
    type Refuse = ChatRefuse;
    const LABEL: FeatureLabel = FeatureLabel::Chat;
    const VIEW_VERSION: u32 = 0xacc9a369;
    const REDUCTION: Option<ReductionPlan<Self::Decoded>> = Some(ReductionPlan {
        roles: &[
            Reduction::Identity,
            Reduction::First(WriteWho::Creator),
            Reduction::LastBefore {
                role: 1,
                who: WriteWho::Creator,
            },
            Reduction::LastPerGroup,
        ],
        role: |decoded| match decoded {
            Some(ChatPayload::Withdraw { .. }) => 1,
            Some(ChatPayload::Edit { .. }) => 2,
            Some(ChatPayload::Reaction { .. }) => 3,
            Some(ChatPayload::Post { .. } | ChatPayload::Unknown(_)) | None => 0,
        },
        group: |decoded| {
            let Some(ChatPayload::Reaction { emoji, .. }) = decoded else {
                unreachable!("only reactions are grouped")
            };
            emoji.as_bytes()
        },
    });

    fn aim(payload: &[u8]) -> (ItemAim, i64, Self::Decoded) {
        let Ok(decoded) = decode::<ChatPayload>(payload) else {
            return (
                ItemAim::Damaged {
                    signed_time_ms: None,
                },
                0,
                None,
            );
        };
        // With only half of it understood, a deletion or a reaction must do
        // nothing. A post or an edit shows its text and says so instead.
        if let ChatPayload::Withdraw { .. } | ChatPayload::Reaction { .. } = &decoded
            && !understood(&decoded, payload)
        {
            let signed_time_ms = None;
            return (ItemAim::ForwardUnknown { signed_time_ms }, 0, None);
        }
        let aim = match &decoded {
            ChatPayload::Post { .. } => ItemAim::Create,
            ChatPayload::Edit { target, .. }
            | ChatPayload::Withdraw { target, .. }
            | ChatPayload::Reaction { target, .. } => ItemAim::On(chat_item_key(*target)),
            ChatPayload::Unknown(_) => ItemAim::ForwardUnknown {
                signed_time_ms: None,
            },
        };
        (
            aim,
            lalia_proto::chat::payload_posted_ms(&decoded),
            Some(decoded),
        )
    }

    fn count(decoded: &Self::Decoded) -> Option<i64> {
        match decoded {
            Some(ChatPayload::Post { count, .. }) => count.map(|c| c.now),
            _ => None,
        }
    }

    fn start(create: Option<&ItemEntry<'_, Self::Decoded>>) -> Option<Self::State> {
        let entry = create?;
        let Some(ChatPayload::Post {
            posted_time_ms,
            text,
            reply_to,
            attachments,
            link_preview,
            mentioned_member_ids,
            bridge_author,
            sent_ms,
            count,
        }) = &entry.decoded
        else {
            return None;
        };
        Some(ChatItemState {
            target: MessageRef {
                device: entry.device,
                event_id: entry.event_id,
            },
            creator: entry.author,
            post_stamp: *posted_time_ms,
            sent_ms: sent_ms.and_then(checked_stamp).unwrap_or(*posted_time_ms),
            post_nr: entry.nr,
            count: count.and_then(|c| checked_count(c.now)),
            reply_to: *reply_to,
            text: text.clone(),
            edited: false,
            deleted: false,
            reactions: BTreeMap::new(),
            attachments: attachments.clone().unwrap_or_default(),
            // A part leaves this list when it is shown.
            post_newer: bridge_author.is_some() || has_unknown_field(entry),
            text_newer: link_preview.is_some(),
            mentions: (mentioned_member_ids.iter().flatten())
                .take(MENTION_LIMIT)
                .copied()
                .collect(),
        })
    }

    fn add(state: &mut Self::State, entry: &ItemEntry<'_, Self::Decoded>) {
        match &entry.decoded {
            Some(ChatPayload::Edit {
                posted_time_ms: _,
                target: _,
                text,
                link_preview,
            }) => {
                if !state.deleted {
                    state.text.clone_from(text);
                    state.edited = true;
                    state.text_newer = link_preview.is_some() || has_unknown_field(entry);
                }
            }
            Some(ChatPayload::Withdraw { .. }) => {
                state.deleted = true;
                state.text.clear();
                state.reactions.clear();
                state.attachments.clear();
            }
            Some(ChatPayload::Reaction {
                posted_time_ms: _,
                target: _,
                emoji,
                desired,
            }) => {
                if !state.deleted && is_reaction(emoji) {
                    let set = state.reactions.entry(emoji.clone()).or_default();
                    match desired {
                        ReactionState::Present => {
                            let _ = set.insert(entry.author);
                        }
                        ReactionState::Absent => {
                            let _ = set.remove(&entry.author);
                        }
                    }
                }
            }
            Some(ChatPayload::Post { .. } | ChatPayload::Unknown(_)) | None => {}
        }
    }

    fn show(state: &Self::State, local_author: Option<AuthorId>) -> ItemRowView {
        let status = if state.deleted {
            ItemStatus::Deleted
        } else {
            ItemStatus::Shown
        };
        let count = state
            .count
            .filter(|_| status == ItemStatus::Shown && local_author != Some(state.creator));
        let reactions: BTreeMap<String, Vec<AuthorId>> = state
            .reactions
            .iter()
            .filter(|(_, s)| !s.is_empty())
            .map(|(k, s)| (k.clone(), s.iter().copied().collect()))
            .collect();
        let data = encode(&ChatItemData {
            author: state.creator,
            edited: state.edited,
            reactions,
            post_nr: state.post_nr.max(0) as u64,
            newer: !state.deleted && (state.post_newer || state.text_newer),
            files: state.attachments.clone(),
            mentions_me: (state.mentions.iter())
                .any(|&m| local_author == Some(AuthorId::Member(m))),
        })
        .unwrap_or_default();
        ItemRowView {
            status,
            stamp: state.post_stamp,
            time: state.sent_ms,
            after: state.reply_to.map(chat_item_key),
            unread: count.map_or(0, |_| state.post_nr),
            count,
            changed: state.post_nr,
            data,
            text: (status == ItemStatus::Shown).then(|| state.text.clone()),
        }
    }

    fn files(state: &Self::State) -> Vec<FileRef> {
        let file = |a: &AttachmentRef| FileRef {
            hash: a.blob_hash,
            size: a.size,
            name: a.name.clone(),
            shape: a.width.zip(a.height),
        };
        state.attachments.iter().map(file).collect()
    }

    fn command_op(cmd: &Self::Command) -> &'static str {
        match cmd {
            ChatCommand::Post { .. } => "post",
            ChatCommand::Edit { .. } => "edit",
            ChatCommand::Delete { .. } => "withdraw",
            ChatCommand::React { .. } => "react",
        }
    }

    fn command_target(cmd: &Self::Command) -> CommandTarget {
        match cmd {
            ChatCommand::Post {
                reply_to: Some(parent),
                ..
            } => CommandTarget::NewOn(chat_item_key(*parent)),
            ChatCommand::Post { reply_to: None, .. } => CommandTarget::New {
                draft_scope: Vec::new(),
            },
            ChatCommand::Edit { target, .. }
            | ChatCommand::Delete { target }
            | ChatCommand::React { target, .. } => CommandTarget::Existing(chat_item_key(*target)),
        }
    }

    fn requested_time_ms(cmd: &Self::Command) -> Option<i64> {
        match cmd {
            ChatCommand::Post { requested_ms, .. } => *requested_ms,
            ChatCommand::Edit { .. } | ChatCommand::Delete { .. } | ChatCommand::React { .. } => {
                None
            }
        }
    }

    /// `S6`: covers every content field. The request fingerprint adds the target,
    /// and a retry may carry a new time.
    fn command_fingerprint(cmd: &Self::Command) -> Result<Vec<u8>, Self::Refuse> {
        match cmd {
            ChatCommand::Post {
                text,
                reply_to: _,
                requested_ms: _,
                attachments,
                link_preview,
                mentioned_member_ids: _,
                bridge_author,
            } => encode(&PostFingerprintBody {
                text,
                attachments,
                link_preview,
                bridge_author,
            }),
            ChatCommand::Edit {
                target: _,
                text,
                link_preview,
            } => encode(&EditFingerprintBody { text, link_preview }),
            ChatCommand::Delete { target: _ } => Ok(Vec::new()),
            ChatCommand::React {
                target: _,
                emoji,
                desired,
            } => encode(&ReactFingerprintBody {
                emoji,
                present: *desired == ReactionState::Present,
            }),
        }
        .map_err(|_| ChatRefuse::EncodeFailed)
    }

    fn decide(
        now: Option<&Self::State>,
        _base: Option<&Self::State>,
        context: &CommandContext<'_>,
        cmd: &Self::Command,
    ) -> DecideResult<ChatRefuse> {
        let act = context.actor;
        let payload = match cmd {
            ChatCommand::Post {
                text,
                reply_to,
                requested_ms: _,
                attachments,
                link_preview,
                mentioned_member_ids,
                bridge_author,
            } => {
                let reply_ref = match reply_to {
                    Some(_) if now.is_none() => {
                        return DecideResult::Refuse(ChatRefuse::TargetMissing);
                    }
                    reply => *reply,
                };
                ChatPayload::Post {
                    posted_time_ms: context.stamp_ms,
                    text: text.clone(),
                    reply_to: reply_ref,
                    attachments: attachments.clone(),
                    link_preview: link_preview.clone(),
                    mentioned_member_ids: mentioned_member_ids.clone(),
                    bridge_author: bridge_author.clone(),
                    sent_ms: Some(context.sent_ms),
                    count: context.count,
                }
            }
            ChatCommand::Edit {
                target,
                text,
                link_preview,
            } => {
                let Some(st) = now else {
                    return DecideResult::Refuse(ChatRefuse::TargetMissing);
                };
                if st.deleted {
                    return DecideResult::Refuse(ChatRefuse::Deleted);
                }
                if st.creator != act.author {
                    return DecideResult::Refuse(ChatRefuse::NotCreator);
                }
                ChatPayload::Edit {
                    posted_time_ms: context.stamp_ms,
                    target: *target,
                    text: text.clone(),
                    link_preview: link_preview.clone(),
                }
            }
            ChatCommand::Delete { target } => {
                let Some(st) = now else {
                    return DecideResult::Refuse(ChatRefuse::TargetMissing);
                };
                if st.creator != act.author {
                    return DecideResult::Refuse(ChatRefuse::NotCreator);
                }
                ChatPayload::Withdraw {
                    posted_time_ms: context.stamp_ms,
                    target: *target,
                }
            }
            ChatCommand::React {
                target,
                emoji,
                desired,
            } => {
                let Some(st) = now else {
                    return DecideResult::Refuse(ChatRefuse::TargetMissing);
                };
                if st.deleted && *desired == ReactionState::Present {
                    return DecideResult::Refuse(ChatRefuse::Deleted);
                }
                if !is_reaction(emoji) {
                    return DecideResult::Refuse(ChatRefuse::Reaction);
                }
                ChatPayload::Reaction {
                    posted_time_ms: context.stamp_ms,
                    target: *target,
                    emoji: emoji.clone(),
                    desired: *desired,
                }
            }
        };
        match encode(&payload) {
            Ok(bytes) => DecideResult::Write(bytes),
            Err(_) => DecideResult::Refuse(ChatRefuse::EncodeFailed),
        }
    }
}
