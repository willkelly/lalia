//! Chat feature implementation (`core-items.md` §4 + `core-tables.md` T2/T4).

use std::collections::{BTreeMap, BTreeSet};

use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, FileRef, ItemAim, ItemEntry,
    ItemRowView, ItemStatus, Recipients, Reduction, ReductionPlan, WriteWho, checked_count,
    checked_stamp, decode_default_item_key, default_item_key,
};
use lalia_proto::chat::{
    AttachmentRef, AuthorId, ChatPayload, LinkPreview, MessageRef, Poll, PostLabel, RETIRED_KINDS,
    ReactionState, poll_understood,
};
use lalia_proto::files::clean_name;
use lalia_proto::ids::MemberId;
use lalia_proto::origin::{Changing, Origin};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{WireError, decode, encode, understood};
use minicbor::{Decode, Encode};
use sha2::{Digest, Sha256};

use crate::poll::{PollPart, PollView, may_ask};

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
    #[n(6)]
    pub poll: Option<PollView>,
    /// Of a mirrored message that is not deleted.
    #[n(7)]
    pub origin: Option<Box<Origin>>,
    /// The part belongs to the text, so an edit here would drop it.
    #[n(8)]
    pub text_newer: bool,
    /// The names are as the sender wrote them. Clean them before use.
    #[n(9)]
    pub files: Vec<AttachmentRef>,
    #[n(10)]
    pub label: PostLabel,
}

/// Pure in-memory fold state for one Chat message item (never saved to SQLite).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatItemState {
    pub label: PostLabel,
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
    pub mentions: Option<Vec<MemberId>>,
    pub edit_mentions: Option<(i64, Vec<MemberId>)>,
    /// The post has a part, or got a change, that this version cannot show.
    pub post_newer: bool,
    /// The same for a part that belongs to the text. An edit replaces it.
    pub text_newer: bool,
    /// Only if a bridge's device wrote it.
    pub origin: Option<Box<Origin>>,
    pub poll: Option<PollView>,
    /// The last votes and the last close that this version only half
    /// understands. Nobody can say here what they do.
    pub poll_newer: BTreeSet<PollPart>,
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
    /// The text has a part that this version cannot show. It would be lost.
    Newer,
    NotABridge,
    /// The person saw another text than the one that would be replaced.
    Changed,
    /// A question or choices that this version does not write.
    BadPoll,
    NotPoll,
    /// The poll has a part that this version does not know.
    NewerPoll,
    PollClosed,
    BadVote,
    Reaction,
    EncodeFailed,
}

impl std::fmt::Display for ChatRefuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TargetMissing => write!(f, "This message is damaged or not on this device."),
            Self::Deleted => write!(f, "A deleted message cannot be changed."),
            Self::NotCreator => write!(f, "Only the author can change a message."),
            Self::NotABridge => write!(f, "Only a bridge can write for others."),
            Self::Newer => write!(f, "Update Lalia to edit this message."),
            Self::Changed => write!(f, "This message was edited in the meantime."),
            Self::BadPoll => write!(
                f,
                "A poll needs a question and 2 to 20 different, short choices."
            ),
            Self::NotPoll => write!(f, "This message is not a poll."),
            Self::NewerPoll => write!(f, "Unsupported message. Update Lalia."),
            Self::PollClosed => write!(f, "This poll is closed."),
            Self::BadVote => write!(f, "This poll does not allow these choices."),
            Self::Reaction => write!(f, "This cannot be used as a reaction."),
            Self::EncodeFailed => write!(f, "This message could not be saved."),
        }
    }
}

/// Chat commands checked by `ChatFeature::decide` (`core-items.md` §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatCommand {
    Post {
        label: PostLabel,
        text: String,
        reply_to: Option<MessageRef>,
        /// The original time of an imported message. A native post has none.
        requested_ms: Option<i64>,
        attachments: Option<Vec<AttachmentRef>>,
        link_preview: Option<LinkPreview>,
        mentioned_member_ids: Option<Vec<MemberId>>,
        poll: Option<Poll>,
    },
    /// A message from outside that the bridge's device writes for its author.
    Mirror {
        text: String,
        origin: Box<Origin>,
        /// The original may come later or never, as when sync brings a reply first.
        reply_to: Option<MessageRef>,
        requested_ms: i64,
        /// Old history: shown, and never unread.
        quiet: bool,
    },
    Edit {
        target: MessageRef,
        text: String,
        link_preview: Option<LinkPreview>,
        /// Only for a mirrored message.
        origin: Option<Box<Changing>>,
        mentioned_member_ids: Option<Vec<MemberId>>,
        /// SHA-256 of the text that the person saw. None if nobody saw one.
        base: Option<[u8; 32]>,
    },
    Delete {
        target: MessageRef,
        for_good: bool,
    },
    React {
        target: MessageRef,
        emoji: String,
        desired: ReactionState,
    },
    /// The whole vote: bit n stands for choice n, and 0 takes it back.
    Vote {
        target: MessageRef,
        choices: u32,
    },
    /// Close a poll or open it again.
    Close {
        target: MessageRef,
        closed: bool,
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
    // 4 was the name of a mirrored writer. No command ever had one.
    #[n(5)]
    poll: &'a Option<Poll>,
    #[n(32)]
    label: &'a PostLabel,
}

#[derive(Encode)]
#[cbor(map)]
struct MirrorFingerprintBody<'a> {
    #[n(0)]
    text: &'a str,
    #[n(1)]
    origin: &'a Origin,
    #[n(2)]
    reply_to: &'a Option<MessageRef>,
    #[n(3)]
    quiet: bool,
}

#[derive(Encode)]
#[cbor(map)]
struct EditFingerprintBody<'a> {
    #[n(0)]
    text: &'a str,
    #[n(1)]
    link_preview: &'a Option<LinkPreview>,
    #[n(2)]
    origin: &'a Option<Box<Changing>>,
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

impl ChatFeature {
    pub const EDIT: usize = 2;

    pub fn edit_names(payload: &[u8], me: MemberId) -> Result<Option<bool>, WireError> {
        let ChatPayload::Edit {
            mentioned_member_ids,
            ..
        } = decode(payload)?
        else {
            return Err(WireError::Decode("expected a chat edit".into()));
        };
        Ok(mentioned_member_ids.map(|ids| ids.iter().take(MENTION_LIMIT).any(|&m| m == me)))
    }
}

impl FeatureDef for ChatFeature {
    type State = ChatItemState;
    type Decoded = Option<ChatPayload>;
    type Command = ChatCommand;
    type Refuse = ChatRefuse;
    const LABEL: FeatureLabel = FeatureLabel::Chat;
    const VIEW_VERSION: u32 = 0x19e7fd5f;
    const REDUCTION: Option<ReductionPlan<Self::Decoded>> = Some(ReductionPlan {
        roles: &[
            Reduction::Identity,
            Reduction::First(WriteWho::Creator),
            Reduction::LastBefore {
                role: 1,
                who: WriteWho::Creator,
            },
            Reduction::LastPerGroup,
            // What a later version changed. One of each author is enough.
            Reduction::LastPerGroup,
            // The last vote of each person.
            Reduction::LastPerGroup,
            // The last close or reopening.
            Reduction::LastBefore {
                role: 1,
                who: WriteWho::Creator,
            },
        ],
        role: |decoded| match decoded {
            Some(ChatPayload::Withdraw { .. }) => 1,
            Some(ChatPayload::Edit { .. }) => Self::EDIT,
            Some(ChatPayload::Reaction { .. }) => 3,
            Some(ChatPayload::Post { .. }) => 0,
            Some(ChatPayload::Unknown(_)) | None => 4,
            Some(ChatPayload::Vote { .. }) => 5,
            Some(ChatPayload::Close { .. }) => 6,
        },
        group: |decoded| match decoded {
            Some(ChatPayload::Reaction { emoji, .. }) => emoji.as_bytes(),
            // A person has one vote, whatever they chose.
            _ => &[],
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
        let stamp = lalia_proto::chat::payload_posted_ms(&decoded);
        let newer = |target: Option<MessageRef>| {
            let aim = ItemAim::Newer {
                on: target.map(chat_item_key),
                signed_time_ms: None,
            };
            (aim, checked_stamp(stamp).unwrap_or(0), None)
        };
        let aim = match &decoded {
            // With only half of it understood, a deletion or a reaction must do
            // nothing. A post or an edit shows its text and says so instead.
            ChatPayload::Withdraw { target, .. } | ChatPayload::Reaction { target, .. }
                if !understood(&decoded, payload) =>
            {
                return newer(Some(*target));
            }
            ChatPayload::Unknown(kind) if RETIRED_KINDS.contains(&kind.tag()) => ItemAim::Retired,
            ChatPayload::Unknown(kind) => return newer(kind.target()),
            ChatPayload::Post { .. } => ItemAim::Create,
            ChatPayload::Edit { target, .. }
            | ChatPayload::Withdraw { target, .. }
            | ChatPayload::Reaction { target, .. }
            // Half understood, these stay a vote and a close, or the earlier
            // one of the same writer would count.
            | ChatPayload::Vote { target, .. }
            | ChatPayload::Close { target, .. } => ItemAim::On(chat_item_key(*target)),
        };
        (aim, stamp, Some(decoded))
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
        }) = &entry.decoded
        else {
            return None;
        };
        // Else a member could write in the name of somebody else.
        let mirrored = matches!(entry.author, AuthorId::Device(_));
        let kept = origin.clone().filter(|_| mirrored);
        Some(ChatItemState {
            label: if mirrored || origin.is_some() {
                PostLabel::default()
            } else {
                label.clone()
            },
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
            edited: kept.as_ref().is_some_and(|o| o.now.edited_ms.is_some()),
            deleted: false,
            reactions: BTreeMap::new(),
            attachments: match &kept {
                Some(origin) => origin.files(),
                None => attachments.clone().unwrap_or_default(),
            },
            mentions: mentioned_member_ids
                .as_ref()
                .map(|ids| ids.iter().take(MENTION_LIMIT).copied().collect()),
            edit_mentions: None,
            poll: poll
                .as_ref()
                .map(|poll| PollView::new(poll, !poll_understood(poll, entry.payload))),
            poll_newer: BTreeSet::new(),
            // A part leaves this list when it is shown.
            post_newer: origin.is_some() && !mirrored || has_unknown_field(entry),
            text_newer: link_preview.is_some(),
            origin: kept,
        })
    }

    fn add(state: &mut Self::State, entry: &ItemEntry<'_, Self::Decoded>) {
        match &entry.decoded {
            Some(ChatPayload::Edit {
                text,
                link_preview,
                origin,
                mentioned_member_ids,
                ..
            }) => {
                if !state.deleted {
                    state.text.clone_from(text);
                    state.text_newer = link_preview.is_some() || has_unknown_field(entry);
                    if let Some(kept) = &mut state.origin {
                        kept.now = origin.as_deref().cloned().unwrap_or_default();
                        // Another count or title is no edit.
                        state.edited = kept.now.edited_ms.is_some();
                        state.attachments = kept.files();
                    } else {
                        state.edited = true;
                        state.edit_mentions = mentioned_member_ids.as_ref().map(|ids| {
                            (entry.nr, ids.iter().take(MENTION_LIMIT).copied().collect())
                        });
                        state.text_newer |= origin.is_some();
                    }
                }
            }
            Some(ChatPayload::Withdraw { .. }) => {
                state.deleted = true;
                state.text.clear();
                state.reactions.clear();
                state.attachments.clear();
                state.poll = None;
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
            // An ordinary or deleted message ignores both.
            Some(ChatPayload::Vote {
                posted_time_ms: _,
                target: _,
                choices,
            }) => {
                if let Some(poll) = &mut state.poll {
                    // Half understood, it still replaces the earlier vote.
                    let half = has_unknown_field(entry);
                    PollPart::Vote(entry.author).note(&mut state.poll_newer, half);
                    poll.cast(entry.author, if half { 0 } else { *choices });
                }
            }
            Some(ChatPayload::Close {
                posted_time_ms: _,
                target: _,
                closed,
                seen,
            }) => {
                if let Some(poll) = &mut state.poll {
                    let half = has_unknown_field(entry);
                    PollPart::Close.note(&mut state.poll_newer, half);
                    poll.close(*closed && !half, seen.as_ref());
                }
            }
            Some(ChatPayload::Post { .. }) => {}
            Some(ChatPayload::Unknown(_)) | None => state.post_newer = true,
        }
    }

    fn recipients(state: &Self::State, local: AuthorId) -> Option<Recipients> {
        let (nr, ids) = state.edit_mentions.as_ref()?;
        let AuthorId::Member(me) = local else {
            return None;
        };
        (!state.deleted).then(|| Recipients {
            role: Self::EDIT,
            creator: state.creator,
            original: state.mentions.as_ref().is_some_and(|ids| ids.contains(&me)),
            version: *nr,
            named: ids.contains(&me),
        })
    }

    fn mentioned(state: &Self::State) -> Option<&[MemberId]> {
        if state.deleted || matches!(state.creator, AuthorId::Device(_)) {
            None
        } else if state.edited {
            state.edit_mentions.as_ref().map(|(_, ids)| ids.as_slice())
        } else {
            state.mentions.as_deref()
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
            label: if state.edited || state.deleted {
                PostLabel::default()
            } else {
                state.label.clone()
            },
            author: state.creator,
            edited: state.edited,
            reactions,
            post_nr: state.post_nr.max(0) as u64,
            files: state.attachments.clone(),
            mentions_me: (state.mentions.iter().flatten())
                .any(|&m| local_author == Some(AuthorId::Member(m))),
            newer: !state.deleted
                && (state.post_newer || state.text_newer || !state.poll_newer.is_empty()),
            poll: state.poll.clone(),
            origin: state.origin.clone().filter(|_| !state.deleted),
            text_newer: !state.deleted && state.text_newer,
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

    fn writer(data: &[u8]) -> Option<(u64, Option<String>)> {
        let row = decode::<ChatItemData>(data).ok()?;
        if row.newer || !matches!(row.author, AuthorId::Device(_)) {
            return None;
        }
        let fixed = row.origin?.shown();
        if fixed.program.is_some_and(|program| program.webhook) {
            return None;
        }
        Some((fixed.writer?, fixed.name.filter(|name| !name.is_empty())))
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

    fn file_names(data: &[u8]) -> Option<Vec<String>> {
        let data: ChatItemData = decode(data).ok()?;
        Some(data.files.iter().map(|f| clean_name(&f.name)).collect())
    }

    fn command_op(cmd: &Self::Command) -> &'static str {
        match cmd {
            // One item either way: the same event ID stays the same message.
            ChatCommand::Post { .. } | ChatCommand::Mirror { .. } => "post",
            ChatCommand::Edit { .. } => "edit",
            ChatCommand::Delete { .. } => "withdraw",
            ChatCommand::React { .. } => "react",
            ChatCommand::Vote { .. } => "vote",
            ChatCommand::Close { .. } => "close",
        }
    }

    fn erase_post(cmd: &Self::Command) -> Option<MessageRef> {
        let ChatCommand::Delete {
            target,
            for_good: true,
        } = cmd
        else {
            return None;
        };
        Some(*target)
    }

    fn command_target(cmd: &Self::Command) -> CommandTarget {
        match cmd {
            ChatCommand::Post {
                reply_to: Some(parent),
                ..
            } => CommandTarget::NewOn(chat_item_key(*parent)),
            ChatCommand::Post { reply_to: None, .. } | ChatCommand::Mirror { .. } => {
                CommandTarget::New {
                    draft_scope: Vec::new(),
                }
            }
            ChatCommand::Edit { target, .. }
            | ChatCommand::Delete { target, .. }
            | ChatCommand::React { target, .. }
            | ChatCommand::Vote { target, .. }
            | ChatCommand::Close { target, .. } => CommandTarget::Existing(chat_item_key(*target)),
        }
    }

    fn requested_time_ms(cmd: &Self::Command) -> Option<i64> {
        match cmd {
            ChatCommand::Post { requested_ms, .. } => *requested_ms,
            ChatCommand::Mirror { requested_ms, .. } => Some(*requested_ms),
            ChatCommand::Edit { .. }
            | ChatCommand::Delete { .. }
            | ChatCommand::React { .. }
            | ChatCommand::Vote { .. }
            | ChatCommand::Close { .. } => None,
        }
    }

    /// `S6`: covers every content field. The request fingerprint adds the target,
    /// and a retry may carry a new time.
    fn command_fingerprint(cmd: &Self::Command) -> Result<Vec<u8>, Self::Refuse> {
        match cmd {
            ChatCommand::Post {
                label,
                text,
                reply_to: _,
                requested_ms: _,
                attachments,
                link_preview,
                mentioned_member_ids: _,
                poll,
            } => encode(&PostFingerprintBody {
                label,
                text,
                attachments,
                link_preview,
                poll,
            }),
            ChatCommand::Mirror {
                text,
                origin,
                reply_to,
                requested_ms: _,
                quiet,
            } => encode(&MirrorFingerprintBody {
                text,
                origin,
                reply_to,
                quiet: *quiet,
            }),
            ChatCommand::Edit {
                text,
                link_preview,
                origin,
                ..
            } => encode(&EditFingerprintBody {
                text,
                link_preview,
                origin,
            }),
            ChatCommand::Delete { for_good, .. } => {
                Ok(if *for_good { vec![1] } else { Vec::new() })
            }
            ChatCommand::React {
                target: _,
                emoji,
                desired,
            } => encode(&ReactFingerprintBody {
                emoji,
                present: *desired == ReactionState::Present,
            }),
            ChatCommand::Vote { target: _, choices } => encode(choices),
            ChatCommand::Close { target: _, closed } => encode(closed),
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
                label,
                text,
                reply_to,
                requested_ms: _,
                attachments,
                link_preview,
                mentioned_member_ids,
                poll,
            } => {
                if poll.as_ref().is_some_and(|poll| !may_ask(text, poll)) {
                    return DecideResult::Refuse(ChatRefuse::BadPoll);
                }
                let reply_ref = match reply_to {
                    Some(_) if now.is_none() => {
                        return DecideResult::Refuse(ChatRefuse::TargetMissing);
                    }
                    reply => *reply,
                };
                ChatPayload::Post {
                    label: label.clone(),
                    posted_time_ms: context.stamp_ms,
                    text: text.clone(),
                    reply_to: reply_ref,
                    attachments: attachments.clone(),
                    link_preview: link_preview.clone(),
                    mentioned_member_ids: mentioned_member_ids.clone(),
                    origin: None,
                    sent_ms: Some(context.sent_ms),
                    count: context.count,
                    poll: poll.clone(),
                }
            }
            ChatCommand::Mirror {
                text,
                origin,
                reply_to,
                requested_ms: _,
                quiet,
            } => {
                // Of the devices without a member, only a bridge can write.
                if !matches!(act.author, AuthorId::Device(_)) {
                    return DecideResult::Refuse(ChatRefuse::NotABridge);
                }
                ChatPayload::Post {
                    label: PostLabel::default(),
                    posted_time_ms: context.stamp_ms,
                    text: text.clone(),
                    reply_to: *reply_to,
                    attachments: None,
                    link_preview: None,
                    mentioned_member_ids: None,
                    origin: Some(origin.clone()),
                    sent_ms: Some(context.sent_ms),
                    count: context.count.filter(|_| !quiet),
                    poll: None,
                }
            }
            ChatCommand::Edit {
                target,
                text,
                link_preview,
                origin,
                mentioned_member_ids,
                base,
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
                if st.text_newer {
                    return DecideResult::Refuse(ChatRefuse::Newer);
                }
                // Whatever it does not name would be gone: the last edit holds alone.
                let origin = match (&st.origin, origin) {
                    (None, None) => None,
                    (None, Some(_)) => return DecideResult::Refuse(ChatRefuse::NotABridge),
                    (Some(kept), now) => {
                        let now = now.as_deref().cloned().unwrap_or_default();
                        Some(Box::new(kept.next(now)))
                    }
                };
                let seen = |base| Sha256::digest(&st.text).as_slice() == base;
                if st.text != *text && !base.is_none_or(seen) {
                    return DecideResult::Refuse(ChatRefuse::Changed);
                }
                ChatPayload::Edit {
                    posted_time_ms: context.stamp_ms,
                    target: *target,
                    text: text.clone(),
                    link_preview: link_preview.clone(),
                    mentioned_member_ids: mentioned_member_ids.clone().filter(|_| origin.is_none()),
                    origin,
                }
            }
            ChatCommand::Delete { target, for_good } => {
                let Some(st) = now else {
                    return DecideResult::Refuse(ChatRefuse::TargetMissing);
                };
                if st.creator != act.author {
                    return DecideResult::Refuse(ChatRefuse::NotCreator);
                }
                if *for_good && st.deleted {
                    return DecideResult::Refuse(ChatRefuse::Deleted);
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
            ChatCommand::Vote { target, choices } => {
                let Some(st) = now else {
                    return DecideResult::Refuse(ChatRefuse::TargetMissing);
                };
                if st.deleted {
                    return DecideResult::Refuse(ChatRefuse::Deleted);
                }
                let Some(poll) = &st.poll else {
                    return DecideResult::Refuse(ChatRefuse::NotPoll);
                };
                if poll.newer {
                    return DecideResult::Refuse(ChatRefuse::NewerPoll);
                }
                if poll.closed {
                    return DecideResult::Refuse(ChatRefuse::PollClosed);
                }
                if !poll.allows(*choices) {
                    return DecideResult::Refuse(ChatRefuse::BadVote);
                }
                ChatPayload::Vote {
                    posted_time_ms: context.stamp_ms,
                    target: *target,
                    choices: *choices,
                }
            }
            ChatCommand::Close { target, closed } => {
                let Some(st) = now else {
                    return DecideResult::Refuse(ChatRefuse::TargetMissing);
                };
                if st.deleted {
                    return DecideResult::Refuse(ChatRefuse::Deleted);
                }
                if st.creator != act.author {
                    return DecideResult::Refuse(ChatRefuse::NotCreator);
                }
                let Some(poll) = &st.poll else {
                    return DecideResult::Refuse(ChatRefuse::NotPoll);
                };
                if poll.newer {
                    return DecideResult::Refuse(ChatRefuse::NewerPoll);
                }
                // Without the votes that only a later version understands, the
                // numbers would say that others came after the close.
                let sees = !st.poll_newer.iter().any(|p| matches!(p, PollPart::Vote(_)));
                ChatPayload::Close {
                    posted_time_ms: context.stamp_ms,
                    target: *target,
                    closed: *closed,
                    seen: (*closed && sees).then(|| poll.tally()),
                }
            }
        };
        match encode(&payload) {
            Ok(bytes) => DecideResult::Write(bytes),
            Err(_) => DecideResult::Refuse(ChatRefuse::EncodeFailed),
        }
    }
}
