//! Small, whole-set oracle. No database, production extractor, incremental
//! reducer, or graph walk. Only the wire types are shared with the fold.
use std::collections::{BTreeMap, BTreeSet};

use lalia_proto::chat::{AttachmentRef, AuthorId, ChatPayload, MessageRef, ReactionState};
use lalia_proto::origin::{Changing, Fixed, Origin, Reactions};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::decode;

use super::saved::{Aim, Class, PayloadKind, RowShape, Who, ordered};
use super::sql::{Poll, bits};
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
    pub mentions: Vec<AuthorId>,
    /// The post (or a change of it), and the text, have a part that is not
    /// shown.
    pub newer: [bool; 2],
    /// Of a message by a bridge's device: what it keeps from outside.
    pub origin: Option<Box<Origin>>,
    pub poll: Option<Poll>,
    // The latest signed time of a vote of each person, also on a message
    // that is no poll.
    pub voted: BTreeMap<AuthorId, i64>,
    // Whose last vote is only half understood, and None for the last close.
    pub half: BTreeSet<Option<AuthorId>>,
}

/// What a bridge can know of a message outside. 0: it could not read it.
pub fn outside_origin(n: usize) -> Origin {
    let known = n > 0;
    Origin {
        fixed: Fixed {
            id: 7,
            writer: known.then_some(8),
            name: known.then(|| "Ada".into()),
            notice: (!known).then(|| "not readable".into()),
            ..Fixed::default()
        },
        now: outside_change(if n > 1 { n } else { 0 }),
    }
}

/// 0 is nothing, 1 the fixed part of a message that can be read now, 2 an
/// edit, 3 a reaction without an edit, 4 what only a newer bridge writes, 5
/// other content, said to be by somebody else.
pub fn outside_change(n: usize) -> Changing {
    Changing {
        edited_ms: (n == 2).then_some(5),
        reactions: (n == 3).then(|| {
            vec![Reactions {
                emoji: None,
                name: "x".into(),
                count: 2,
            }]
        }),
        title: None,
        fixed: match n {
            1 => Some(outside_origin(1).fixed),
            5 => Some(Fixed {
                id: 7,
                writer: Some(9),
                name: Some("Bo".into()),
                notice: Some("a card".into()),
                ..Fixed::default()
            }),
            _ => None,
        },
        copies: None,
        later: (n == 4).then(|| (40, vec![0x18, 1])).into_iter().collect(),
    }
}

/// Of the copies, those whose file still stands in the newest content. The
/// steps here draw no ID twice, and give no file a shape or a kind.
pub fn mirrored_files(origin: &Origin) -> Vec<AttachmentRef> {
    let newest = origin.now.fixed.as_ref().unwrap_or(&origin.fixed);
    let mut files = Vec::new();
    for copy in origin.now.copies.iter().flatten() {
        for file in newest.files.iter().flatten().filter(|f| f.id == copy.id) {
            files.push(AttachmentRef {
                blob_hash: copy.hash,
                size: copy.size,
                name: file.name.clone(),
                mime: None,
                blind_ref: None,
                width: None,
                height: None,
            });
        }
    }
    files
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
            poll: m.poll.clone(),
            newer: m.newer.contains(&true) || !m.half.is_empty(),
            origin: m.origin.clone(),
            text_newer: m.newer[1],
        }
    }
}

/// One more field at the end of a payload map, from a later version. A key
/// below 32 must be understood.
pub const MUST_KNOW: &[u8] = &[0x18, 31, 0xf5];
pub const MUST_KNOW_NULL: &[u8] = &[0x18, 31, 0xf6];

pub fn half_edit(payload: &[u8]) -> bool {
    payload.ends_with(MUST_KNOW) || payload.ends_with(MUST_KNOW_NULL)
}

// No entry = no visible post. An entry with no message = it cannot be shown.
pub type View = BTreeMap<ScopedKey, Option<Message>>;

pub fn item(key: MessageRef) -> Vec<u8> {
    [key.device.as_bytes().as_slice(), key.event_id.as_bytes()].concat()
}

/// What an entry does that only a later version understands.
pub enum Later {
    /// It gets a row of its own.
    Row,
    /// Its message says that it has more than is shown.
    Change(MessageRef),
    /// Nobody uses this kind any more. It shows nothing.
    Retired,
}

#[derive(minicbor::Encode, minicbor::Decode)]
#[cbor(map)]
struct LaterBody {
    #[n(0)]
    at: Option<i64>,
    #[n(1)]
    target: Option<MessageRef>,
}

/// The bytes of a kind that this version does not know.
pub fn unknown_kind(at: i64, target: Option<MessageRef>) -> Vec<u8> {
    let at = Some(at);
    lalia_proto::wire::encode(&(99u32, LaterBody { at, target })).unwrap()
}

/// The time and the target of a kind that this version does not know.
pub fn unknown_body(payload: &[u8]) -> (Option<i64>, Option<MessageRef>) {
    let body = decode::<(u32, LaterBody)>(payload).map(|(_, body)| body);
    body.map_or((None, None), |body| (body.at, body.target))
}

/// With the time that the entry seems to have. Decoded here once more, so
/// that the product does not check itself.
pub fn later(payload: &[u8]) -> Option<(Later, i64)> {
    match decode::<ChatPayload>(payload).ok()? {
        ChatPayload::Unknown(kind) if kind.tag() == 4 => Some((Later::Retired, 0)),
        ChatPayload::Unknown(_) => {
            let (at, target) = unknown_body(payload);
            Some((target.map_or(Later::Row, Later::Change), at.unwrap_or(0)))
        }
        ChatPayload::Withdraw {
            posted_time_ms,
            target,
        }
        | ChatPayload::Reaction {
            posted_time_ms,
            target,
            ..
        } if payload.ends_with(MUST_KNOW) => Some((Later::Change(target), posted_time_ms)),
        ChatPayload::Post { .. }
        | ChatPayload::Edit { .. }
        | ChatPayload::Withdraw { .. }
        | ChatPayload::Reaction { .. }
        | ChatPayload::Vote { .. }
        | ChatPayload::Close { .. } => None,
    }
}

pub fn metadata(label: FeatureLabel, key: MessageRef, bytes: &[u8]) -> (Vec<u8>, i64, PayloadKind) {
    let known = PayloadKind::Known;
    if label == FeatureLabel::Chat
        && let Some((later, at)) = later(bytes)
    {
        return match later {
            Later::Row => (vec![], at, PayloadKind::Newer),
            Later::Change(target) => (item(target), at, known),
            Later::Retired => (vec![], at, PayloadKind::Unknown),
        };
    }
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
                }
                | ChatPayload::Vote {
                    target,
                    posted_time_ms,
                    ..
                }
                | ChatPayload::Close {
                    target,
                    posted_time_ms,
                    ..
                },
            ) => (item(target), posted_time_ms, known),
            Ok(ChatPayload::Unknown(_)) => unreachable!("read above"),
            Err(_) => (vec![], 0, PayloadKind::Malformed),
        },
        FeatureLabel::Notes | FeatureLabel::Folders | FeatureLabel::Personal => {
            unreachable!("they have their own models")
        }
        FeatureLabel::Calendar
        | FeatureLabel::Bridge
        | FeatureLabel::Page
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
            payload: metadata(f.feature, key, &f.payload_cbor).2,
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
        if let Some((Later::Change(target), _)) = later(&f.payload_cbor) {
            let aim = Aim::On((chat, target), Who::Anyone);
            let value = (chat, key, f, payload);
            inputs.insert((f.stamp_ms, (chat, key)), (aim, f.author, value));
            continue;
        }
        let aim = match payload {
            ChatPayload::Unknown(_) => unreachable!("it has a row, or none"),
            ChatPayload::Post { .. } => Aim::Create((chat, key)),
            ChatPayload::Edit { target, .. }
            | ChatPayload::Withdraw { target, .. }
            | ChatPayload::Close { target, .. } => Aim::On((chat, target), Who::Creator),
            ChatPayload::Reaction { target, .. } | ChatPayload::Vote { target, .. } => {
                Aim::On((chat, target), Who::Anyone)
            }
        };
        inputs.insert(
            (f.stamp_ms, (chat, key)),
            (aim, f.author, (chat, key, f, payload)),
        );
    }

    // A reply link is display data. Even a self-link or cycle leaves
    // placement entirely determined by the Create's own stamp.
    for (chat, key, f, payload) in ordered(inputs, false) {
        if let Some((Later::Change(target), _)) = later(&f.payload_cbor) {
            let m = rows.get_mut(&(chat, target)).unwrap().as_mut().unwrap();
            m.newer[0] = true;
            continue;
        }
        match payload {
            ChatPayload::Post {
                posted_time_ms: stamp,
                text,
                reply_to: parent,
                attachments,
                link_preview,
                mentioned_member_ids,
                origin,
                sent_ms,
                count,
                poll,
            } => {
                let outside = matches!(f.author, AuthorId::Device(_));
                let claimed = origin.is_some() && !outside;
                let origin = if outside { origin } else { None };
                let when = origin.as_ref().and_then(|o| o.now.edited_ms);
                let files = match &origin {
                    Some(origin) => mirrored_files(origin),
                    None => attachments.unwrap_or_default(),
                };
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
                        edited: when.is_some(),
                        origin,
                        reactions: BTreeSet::new(),
                        files,
                        mentions: (mentioned_member_ids.into_iter().flatten())
                            .map(AuthorId::Member)
                            .collect(),
                        newer: [
                            claimed || f.payload_cbor.ends_with(MUST_KNOW),
                            link_preview.is_some(),
                        ],
                        poll: poll.map(|p| Poll {
                            // Nothing or 0 means one, too much means all.
                            most: match p.most {
                                None | Some(0) => 1,
                                Some(n) => p.choices.len().min(n.try_into().unwrap()),
                            },
                            choices: p.choices.into_iter().map(|c| c.text).collect(),
                            votes: BTreeMap::new(),
                            closed: false,
                            seen: None,
                            newer: false,
                        }),
                        voted: BTreeMap::new(),
                        half: BTreeSet::new(),
                    }),
                );
            }
            ChatPayload::Edit {
                target,
                text,
                link_preview,
                origin,
                posted_time_ms: _,
            } => {
                let m = rows.get_mut(&(chat, target)).unwrap().as_mut().unwrap();
                m.chain = m.chain.max(f.stamp_ms);
                if !m.withdrawn {
                    m.text = text;
                    m.newer[1] = link_preview.is_some() || half_edit(&f.payload_cbor);
                    match &mut m.origin {
                        None => {
                            m.edited = true;
                            m.newer[1] |= origin.is_some();
                        }
                        Some(kept) => {
                            kept.now = origin.map_or_else(Changing::default, |now| *now);
                            m.edited = kept.now.edited_ms.is_some();
                            m.files = mirrored_files(kept);
                        }
                    }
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
            ChatPayload::Vote {
                target, choices, ..
            } => {
                let m = rows.get_mut(&(chat, target)).unwrap().as_mut().unwrap();
                let last = m.voted.entry(f.author).or_insert(i64::MIN);
                *last = f.stamp_ms.max(*last);
                if let Some(poll) = &mut m.poll {
                    let half = f.payload_cbor.ends_with(MUST_KNOW);
                    m.half.remove(&Some(f.author));
                    m.half.extend(half.then_some(Some(f.author)));
                    // Forget the earlier vote first, whatever this one says.
                    poll.votes.remove(&f.author);
                    let vote = bits(choices);
                    let known = vote.iter().all(|n| *n < poll.choices.len());
                    if !half && !vote.is_empty() && known && vote.len() <= poll.most {
                        poll.votes.insert(f.author, vote);
                    }
                }
            }
            ChatPayload::Close {
                target,
                closed,
                seen,
                ..
            } => {
                let m = rows.get_mut(&(chat, target)).unwrap().as_mut().unwrap();
                m.chain = m.chain.max(f.stamp_ms);
                if let Some(poll) = &mut m.poll {
                    let half = f.payload_cbor.ends_with(MUST_KNOW);
                    m.half.remove(&None);
                    m.half.extend(half.then_some(None));
                    poll.closed = closed && !half;
                    poll.seen = seen.filter(|s| poll.closed && s.len() == poll.choices.len());
                }
            }
            ChatPayload::Unknown(_) => unreachable!("it has a row, or none"),
        }
    }
    for m in rows.values_mut().flatten().filter(|m| m.withdrawn) {
        m.text.clear();
        m.files.clear();
        m.newer = [false; 2];
        m.origin = None;
        m.half.clear();
        m.reactions.clear();
        m.poll = None;
    }
    rows
}
