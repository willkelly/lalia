//! Small, whole-set oracle. No database, production extractor, incremental
//! reducer, or graph walk. Only the wire types are shared with the fold.
use std::collections::{BTreeMap, BTreeSet};

use lalia_proto::chat::{AttachmentRef, AuthorId, ChatPayload, MessageRef, ReactionState};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::decode;

use super::saved::{Aim, Class, PayloadKind, RowShape, Who, ordered};
use lalia_proto::ids::AudienceId;

pub type ScopedKey = (AudienceId, MessageRef);
pub type Facts = BTreeMap<ScopedKey, Input>;

#[derive(Clone)]
pub struct Input {
    pub feature: FeatureLabel,
    pub author: AuthorId,
    pub stamp_ms: i64,
    pub payload_cbor: Vec<u8>,
    pub arrival: u64,
}

#[derive(PartialEq, Eq)]
pub struct Message {
    pub author: AuthorId,
    pub stamp: i64,
    pub shown: i64,
    // The latest signed time of what only the creator may write, and of the
    // reactions of each person with each emoji. Ignored writes count.
    pub chain: i64,
    pub reacted: BTreeMap<(AuthorId, String), i64>,
    pub arrival: u64,
    /// Of the writing device. A value out of range is no count.
    pub count: Option<i64>,
    pub text: String,
    pub parent: Option<MessageRef>,
    pub withdrawn: bool,
    pub edited: bool,
    pub reactions: BTreeSet<(AuthorId, String)>,
    pub files: Vec<AttachmentRef>,
    /// The post, and the text, have a part that is not shown.
    pub newer: [bool; 2],
    pub mentions: Vec<AuthorId>,
}

impl From<&Message> for super::sql::Visible {
    fn from(m: &Message) -> Self {
        Self {
            author: m.author,
            stamp: m.stamp,
            place: m.stamp,
            time: m.shown,
            text: m.text.clone(),
            edited: m.edited,
            deleted: m.withdrawn,
            parent: m.parent.map(item),
            reactions: m.reactions.clone(),
            files: m.files.clone(),
            newer: m.newer.contains(&true),
        }
    }
}

/// One more field at the end of a payload map, from a later version. A key
/// below 32 must be understood, any other may be ignored.
pub const MUST_KNOW: &[u8] = &[0x18, 31, 0xf5];
pub const MAY_IGNORE: &[u8] = &[0x18, 32, 0xf5];

// No entry = no visible post. An entry with no message = damaged.
pub type View = BTreeMap<ScopedKey, Option<Message>>;

pub fn item(key: MessageRef) -> Vec<u8> {
    [key.device.as_bytes().as_slice(), key.event_id.as_bytes()].concat()
}

pub fn metadata(label: FeatureLabel, key: MessageRef, bytes: &[u8]) -> (Vec<u8>, i64, PayloadKind) {
    let known = PayloadKind::Known;
    match label {
        FeatureLabel::Chat => match decode::<ChatPayload>(bytes) {
            Ok(ChatPayload::Post { posted_time_ms, .. }) => (item(key), posted_time_ms, known),
            Ok(
                ChatPayload::Edit {
                    target,
                    posted_time_ms,
                    ..
                }
                | ChatPayload::Withdraw {
                    target,
                    posted_time_ms,
                }
                | ChatPayload::Reaction {
                    target,
                    posted_time_ms,
                    ..
                },
            ) => (item(target), posted_time_ms, known),
            Ok(ChatPayload::Unknown(_)) => (vec![], 0, PayloadKind::Unknown),
            Err(_) => (vec![], 0, PayloadKind::Malformed),
        },
        FeatureLabel::Personal => unreachable!("Personal uses its own Slot model"),
        FeatureLabel::Calendar
        | FeatureLabel::Notes
        | FeatureLabel::Folders
        | FeatureLabel::Bridge
        | FeatureLabel::Unknown(_) => (vec![], 0, PayloadKind::Unknown),
    }
}

/// A reaction has 1 to 128 bytes and is not blank. Any other is there and not shown.
pub fn can_stand_below(emoji: &str) -> bool {
    (1..=128).contains(&emoji.len()) && emoji.chars().any(|c| !c.is_whitespace())
}

pub fn view(facts: &Facts) -> View {
    let mut rows = View::new();
    let mut inputs = BTreeMap::new();
    for (&(chat, key), f) in facts
        .iter()
        .filter(|(_, f)| f.feature == FeatureLabel::Chat)
    {
        let payload = decode::<ChatPayload>(&f.payload_cbor);
        let shape = RowShape {
            chat: chat.as_bytes().len(),
            device: key.device.as_bytes().len(),
            event: key.event_id.as_bytes().len(),
            nr: i64::try_from(f.arrival).unwrap(),
            mark: 0,
            author: true,
            signed: payload.is_ok().then_some(f.stamp_ms),
            payload: match &payload {
                Ok(ChatPayload::Unknown(_)) => PayloadKind::Unknown,
                Err(_) => PayloadKind::Malformed,
                Ok(_) => PayloadKind::Known,
            },
        };
        match shape.classify() {
            Class::Damage { .. } => {
                rows.insert((chat, key), None);
                continue;
            }
            Class::Unassigned => continue,
            Class::Assigned => {}
            Class::Departure | Class::Global => unreachable!("typed live fact"),
        }
        let payload = payload.unwrap();
        let aim = match payload {
            ChatPayload::Unknown(_) => continue,
            ChatPayload::Post { .. } => Aim::Create((chat, key)),
            ChatPayload::Edit { target, .. } | ChatPayload::Withdraw { target, .. } => {
                Aim::On((chat, target), Who::Creator)
            }
            ChatPayload::Reaction { target, .. } => Aim::On((chat, target), Who::Anyone),
        };
        inputs.insert(
            (f.stamp_ms, (chat, key)),
            (aim, f.author, (chat, key, f, payload)),
        );
    }

    // A reply link is display data. Even a self-link or cycle leaves
    // placement entirely determined by the Create's own stamp.
    for (chat, key, f, payload) in ordered(inputs, false) {
        match payload {
            ChatPayload::Post {
                posted_time_ms: stamp,
                text,
                reply_to: parent,
                attachments,
                link_preview,
                mentioned_member_ids,
                bridge_author,
                sent_ms,
                count,
            } => {
                rows.insert(
                    (chat, key),
                    Some(Message {
                        author: f.author,
                        stamp,
                        chain: stamp,
                        reacted: BTreeMap::new(),
                        shown: sent_ms
                            .filter(|&ms| ms <= super::saved::MAX_STAMP)
                            .unwrap_or(stamp),
                        arrival: f.arrival,
                        count: count
                            .map(|c| c.now)
                            .filter(|n| (1..=super::saved::MAX_STAMP).contains(n)),
                        text,
                        parent,
                        withdrawn: false,
                        edited: false,
                        reactions: BTreeSet::new(),
                        files: attachments.unwrap_or_default(),
                        newer: [
                            bridge_author.is_some() || f.payload_cbor.ends_with(MUST_KNOW),
                            link_preview.is_some(),
                        ],
                        mentions: (mentioned_member_ids.into_iter().flatten())
                            .map(AuthorId::Member)
                            .collect(),
                    }),
                );
            }
            ChatPayload::Edit {
                target,
                text,
                link_preview,
                posted_time_ms: _,
            } => {
                let m = rows.get_mut(&(chat, target)).unwrap().as_mut().unwrap();
                m.chain = m.chain.max(f.stamp_ms);
                if !m.withdrawn {
                    m.text = text;
                    m.edited = true;
                    m.newer[1] = link_preview.is_some() || f.payload_cbor.ends_with(MUST_KNOW);
                }
            }
            ChatPayload::Withdraw { target, .. } => {
                let m = rows.get_mut(&(chat, target)).unwrap().as_mut().unwrap();
                m.chain = m.chain.max(f.stamp_ms);
                m.withdrawn = true;
            }
            ChatPayload::Reaction {
                target,
                emoji,
                desired,
                ..
            } => {
                let author = f.author;
                let m = rows.get_mut(&(chat, target)).unwrap().as_mut().unwrap();
                let last = m.reacted.entry((author, emoji.clone())).or_insert(i64::MIN);
                *last = f.stamp_ms.max(*last);
                match desired {
                    ReactionState::Present if can_stand_below(&emoji) => {
                        m.reactions.insert((author, emoji));
                    }
                    ReactionState::Absent => {
                        m.reactions.remove(&(author, emoji));
                    }
                    ReactionState::Present => {}
                }
            }
            ChatPayload::Unknown(_) => unreachable!(),
        }
    }
    for m in rows.values_mut().flatten().filter(|m| m.withdrawn) {
        m.text.clear();
        m.files.clear();
        m.newer = [false; 2];
        m.reactions.clear();
    }
    rows
}
