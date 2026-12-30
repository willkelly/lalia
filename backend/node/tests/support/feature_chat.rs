//! Chat's generated requests, field variations and portable projection.
//! Share the independent full-fold oracle with the upgrade properties.
use super::*;
use lalia_node::ChatCommand;
use lalia_proto::chat::{ChatPayload, Count, Poll, PollChoice, ReactionState};
use lalia_proto::origin::{Changing, File, FileCopy, Fixed, Origin};
use lalia_proto::wire::decode;
use sql::Visible;

#[path = "feature_model.rs"]
pub mod plain;

#[derive(Clone)]
pub struct Request {
    pub chat: AudienceId,
    pub action: &'static str,
    pub base: Option<saved::Base>,
    pub payload: ChatPayload,
    // An unresolved UI reference has no wire MessageRef. It still
    // distinguishes command content before the target lookup.
    pub how: How,
}

/// What an edit must sign so that nothing gets lost: the last one holds alone.
fn whole_change(before: &Origin, asked: Option<&Changing>) -> Changing {
    let mut whole = asked.cloned().unwrap_or_default();
    let mut later = before.now.later.clone();
    later.append(&mut whole.later);
    whole.later = later;
    if whole.copies.is_none() {
        whole.copies.clone_from(&before.now.copies);
    }
    // The last edit says all of it, unless it is the same as in the post.
    let last = before.now.fixed.as_ref().unwrap_or(&before.fixed);
    let new = whole.fixed.take().unwrap_or_else(|| before.fixed.clone());
    let content = (new.stickers.clone(), new.files.clone(), new.notice.clone());
    let mut fixed = if last.writer.is_none() {
        new
    } else {
        last.clone()
    };
    (fixed.stickers, fixed.files, fixed.notice) = content;
    whole.fixed = Some(fixed).filter(|fixed| *fixed != before.fixed);
    whole
}

/// These files stand in the message outside, and all of them are in Lalia.
fn give_files(fixed: &mut Fixed, copies: &mut Option<Vec<FileCopy>>, files: &[AttachmentRef]) {
    let numbered = || (1..).zip(files);
    let outside = |(id, file): (u64, &AttachmentRef)| File {
        id,
        name: file.name.clone(),
        size: file.size,
        mime: None,
        width: None,
        height: None,
        length_ms: None,
        description: None,
        flags: None,
    };
    let copy = |(id, file): (u64, &AttachmentRef)| FileCopy {
        id,
        hash: file.blob_hash,
        size: file.size,
        width: None,
        height: None,
    };
    fixed.files = Some(numbered().map(outside).collect());
    *copies = Some(numbered().map(copy).collect());
}

/// Which command writes a post.
#[derive(Clone, Copy, PartialEq)]
pub enum How {
    Now,
    /// At the time in its payload.
    Import,
    /// The same for somebody outside. Its original may be missing.
    Mirror {
        quiet: bool,
    },
}

impl Request {
    fn operation(&self) -> &'static str {
        match self.payload {
            ChatPayload::Post { .. } => "post",
            ChatPayload::Edit { .. } => "edit",
            ChatPayload::Reaction { .. } => "react",
            ChatPayload::Withdraw { .. } => "withdraw",
            ChatPayload::Vote { .. } => "vote",
            ChatPayload::Close { .. } => "close",
            ChatPayload::Unknown(_) => unreachable!(),
        }
    }
    /// The same post, for somebody outside. Any other request stays as it is.
    fn mirrored(mut self, how: How) -> Self {
        if let ChatPayload::Post {
            label,
            posted_time_ms,
            sent_ms,
            origin,
            attachments,
            link_preview,
            mentioned_member_ids,
            poll,
            ..
        } = &mut self.payload
        {
            // It asks for the time outside, not for its place in this chat.
            *posted_time_ms = sent_ms.unwrap_or(*posted_time_ms);
            let origin = origin.get_or_insert_with(|| Box::new(plain::outside_origin(1)));
            if let Some(files) = attachments.take() {
                give_files(&mut origin.fixed, &mut origin.now.copies, &files);
            }
            (*link_preview, *mentioned_member_ids) = (None, None);
            *label = Default::default();
            *poll = None;
            self.how = how;
        }
        self
    }
    pub fn id(&self) -> MessageRef {
        MessageRef {
            device: seed_dev(1),
            event_id: submit::event::<ChatFeature>(&ChatFeature::request(self)),
        }
    }
}

/// Every file that is sent in all chats, with content of its own.
pub const FILES: [&str; 4] = ["note.txt", "long.bin", "empty.bin", "list.bin"];

/// It is sent in this chat only, so who does not read it must never get it.
pub fn own_file(chat: AudienceId) -> String {
    let id: String = (chat.as_bytes().iter().take(4))
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("only in {id}.txt")
}

pub fn content(name: &str) -> Vec<u8> {
    match name {
        "empty.bin" => Vec::new(),
        // More than one piece of the store, and not a multiple of 32.
        "long.bin" => (0..50_001).map(|n: u32| n.to_le_bytes()[1]).collect(),
        // Large enough to stop a Play before the whole file is buffered.
        "unfinished.mkv" => vec![7; 4 << 20],
        // Its content is the hashes of two others.
        "list.bin" => FILES[..2]
            .iter()
            .flat_map(|name| *blake3::hash(&content(name)).as_bytes())
            .collect(),
        name => name.into(),
    }
}

pub fn attachment(name: &str) -> lalia_proto::chat::AttachmentRef {
    let content = content(name);
    lalia_proto::chat::AttachmentRef {
        blob_hash: lalia_proto::ids::BlobHash::from_bytes(*blake3::hash(&content).as_bytes()),
        size: content.len().try_into().unwrap(),
        name: name.into(),
        mime: None,
        blind_ref: None,
        width: None,
        height: None,
    }
}

impl plain::Message {
    /// What this device signs when it closes the poll.
    pub fn counts(&self) -> Option<Vec<u32>> {
        let poll = self.poll.as_ref()?;
        // Who does not understand every vote does not sign the numbers.
        if self.half.iter().any(Option::is_some) {
            return None;
        }
        let taken = |n| poll.votes.values().filter(|v| v.contains(&n)).count();
        Some(
            (0..poll.choices.len())
                .map(|n| taken(n).try_into().unwrap())
                .collect(),
        )
    }
}

// The limits of the sender, written out a second time.
fn bad_poll(text: &str, poll: &Poll) -> bool {
    let bad = |text: &str, most| text.trim().is_empty() || text.chars().count() > most;
    let choices: Vec<_> = poll.choices.iter().map(|c| c.text.as_str()).collect();
    let twice = |n: usize| choices[..n].iter().any(|c| c.trim() == choices[n].trim());
    bad(text, 300)
        || choices.len() < 2
        || choices.len() > 20
        || (0..choices.len()).any(|n| bad(choices[n], 100) || twice(n))
}

pub fn chat_view(tape: &Inputs) -> plain::View {
    chat_view_in(tape, Order::Signed)
}

fn chat_view_in(tape: &Inputs, order: Order) -> plain::View {
    let arrivals = tape.live_numbers();
    let facts = tape
        .winners()
        .into_iter()
        .filter(|(_, e)| e.item.as_ref().is_some_and(|k| k.1 == FeatureLabel::Chat))
        .map(|(&id, e)| {
            let (_, stamp_ms, _) = plain::metadata(FeatureLabel::Chat, id.1, &e.value);
            (
                (id.0, order.rank(id.1)),
                plain::Input {
                    feature: FeatureLabel::Chat,
                    author: fixture_author(id.1.device),
                    stamp_ms,
                    payload_cbor: e.value.clone(),
                    arrival: arrivals[&id],
                },
            )
        })
        .collect();
    plain::view(&facts)
}

/// A restored post may already have been withdrawn on this device.
pub fn withdrawn(tape: &Inputs, id: Id) -> bool {
    matches!(chat_view(tape).get(&id), Some(Some(message)) if message.withdrawn)
}

/// The message that this entry answers.
pub fn parent(e: &sql::Entry) -> Option<MessageRef> {
    match (e.feature, decode(&e.payload)) {
        (FeatureLabel::Chat, Ok(ChatPayload::Post { reply_to, .. })) => reply_to,
        _ => None,
    }
}

/// An import whose own time lies after the clock of the importer.
pub fn from_ahead(fact: &Fact<Payload>, now: i64) -> bool {
    let key = fact.item.as_ref();
    key.is_some_and(|k| k.1 == FeatureLabel::Chat)
        && matches!(
            decode(&fact.value).unwrap(),
            ChatPayload::Post { sent_ms: Some(sent), .. } if sent > now
        )
}

/// The highest count of this device among the posts that are held.
pub fn last_count(tape: &Inputs, chat: AudienceId, device: DeviceId) -> i64 {
    let held = chat_view(tape).into_iter();
    let counts = held.filter(|((c, id), _)| *c == chat && id.device == device);
    let counts = counts.filter_map(|(_, m)| m?.count);
    counts.max().unwrap_or_default()
}

// Every place this device holds in the chat's timeline, damage included.
// A damaged post has no readable time, and these stores have no public hour.
// What a later version wrote is where its time says.
fn places(tape: &Inputs, chat: AudienceId) -> Vec<i64> {
    chat_view(tape)
        .iter()
        .filter(|((c, _), _)| *c == chat)
        .map(|(id, m)| match m {
            Some(m) => m.stamp,
            None => plain::later(&tape.winner(id).unwrap().value).map_or(0, |(_, at)| at),
        })
        .collect()
}

pub const NO_TEXT: &str = "post without a text";
pub const QUIET: &str = "old post from outside";
pub const GIVEN: &str = "edit that brings a file";
pub const TAKEN_BACK: &str = "reaction taken back from a deleted post";

/// As `plain::MUST_KNOW`, but a reader that does not know it goes on. No kind uses this
/// key: a map with one key twice cannot be read.
pub const MAY_IGNORE: &[u8] = &[0x18, 99, 0xf5];

const NEWER_TEXT: &str = "Feature(\"newer text\")";
const NEWER_SAME_TEXT: &str = "Feature(\"newer text\"), the same text";
/// What is still allowed beside a part that this version cannot show.
pub const BESIDE_NEWER: [&str; 6] = [
    "edit beside a newer part of the post",
    "edit of a text with a field that may be ignored",
    "edit after a known text replaced a newer one",
    "reaction to a message with a newer text",
    "delete of a message with a newer text",
    "delete of a post with a newer part",
];

/// The entries that gave this message its text, now or before.
fn texts(tape: &Inputs, chat: AudienceId, message: MessageRef) -> Vec<(String, bool, bool)> {
    let entries = tape.winners().into_iter().filter(|((c, _), _)| *c == chat);
    let text = |((_, id), e): (&Id, &Fact<Payload>)| {
        // An unknown field of a post belongs to the post, not to its text.
        let half = plain::half_edit(&e.value);
        let (of, text, newer) = match decode(&e.value).ok()? {
            ChatPayload::Post {
                text, link_preview, ..
            } => (*id, text, link_preview.is_some()),
            ChatPayload::Edit {
                target,
                text,
                link_preview,
                ..
            } => (target, text, half || link_preview.is_some()),
            ChatPayload::Withdraw { .. }
            | ChatPayload::Reaction { .. }
            | ChatPayload::Vote { .. }
            | ChatPayload::Close { .. }
            | ChatPayload::Unknown(_) => return None,
        };
        (of == message).then(|| (text, newer, e.value.ends_with(MAY_IGNORE)))
    };
    entries.filter_map(text).collect()
}

// The same request with another value in this field, if it has one.
fn changed(req: &Request, field: &str) -> Option<Request> {
    use lalia_proto::chat::LinkPreview;
    let preview = Some(LinkPreview {
        url: "https://synthetic.invalid/".into(),
        host: "synthetic.invalid".into(),
        title: Some("title".into()),
        summary: None,
    });
    let mut changed = req.clone();
    if let ("quiet", How::Mirror { quiet }) = (field, &mut changed.how) {
        // Whether a message is old is decided once. The bridge that asks again
        // hears that it is there, and changes only what it says.
        *quiet = !*quiet;
        return Some(changed);
    }
    match (field, &mut changed.payload) {
        ("label", ChatPayload::Post { label, .. }) => {
            *label = if label.package().is_some() {
                Default::default()
            } else {
                lalia_node::PostLabel::from_package(&[b'x'; 36]).unwrap()
            };
        }
        ("attachments", ChatPayload::Post { attachments, .. }) => {
            *attachments = Some(vec![attachment(FILES[0])]);
        }
        ("preview", ChatPayload::Post { link_preview, .. })
        | ("edit preview", ChatPayload::Edit { link_preview, .. }) => *link_preview = preview,
        (
            "mentions",
            ChatPayload::Post {
                mentioned_member_ids,
                ..
            }
            | ChatPayload::Edit {
                mentioned_member_ids,
                ..
            },
        ) => *mentioned_member_ids = Some(vec![seed_member(2)]),
        ("bridge", ChatPayload::Post { origin, .. }) => origin.as_mut()?.fixed.id += 1,
        ("edit origin", ChatPayload::Edit { origin, .. }) => {
            *origin = Some(Box::new(plain::outside_change(2)));
        }
        ("text", ChatPayload::Post { text, .. } | ChatPayload::Edit { text, .. }) => text.push('!'),
        ("reply target", ChatPayload::Post { reply_to, .. }) => {
            *reply_to = Some(req.id());
        }
        ("edit target", ChatPayload::Edit { target, .. })
        | ("withdraw target", ChatPayload::Withdraw { target, .. })
        | ("reaction target", ChatPayload::Reaction { target, .. })
        | ("vote target", ChatPayload::Vote { target, .. })
        | ("close target", ChatPayload::Close { target, .. }) => {
            target.event_id = seed_event(99);
        }
        ("emoji", ChatPayload::Reaction { emoji, .. }) => emoji.push('!'),
        ("desired", ChatPayload::Reaction { desired, .. }) => {
            *desired = match desired {
                ReactionState::Present => ReactionState::Absent,
                ReactionState::Absent => ReactionState::Present,
            };
        }
        ("poll", ChatPayload::Post { poll, .. }) => {
            *poll = match poll {
                Some(_) => None,
                None => Some(Poll {
                    choices: vec![PollChoice { text: "a".into() }],
                    most: None,
                }),
            };
        }
        (
            "poll text",
            ChatPayload::Post {
                poll: Some(poll), ..
            },
        ) => poll.choices[0].text.push('!'),
        (
            "most",
            ChatPayload::Post {
                poll: Some(poll), ..
            },
        ) => {
            poll.most = match poll.most {
                Some(_) => None,
                None => Some(2),
            }
        }
        ("choices", ChatPayload::Vote { choices, .. }) => *choices ^= 1,
        ("closed", ChatPayload::Close { closed, .. }) => *closed = !*closed,
        _ => return None,
    }
    Some(changed)
}

names!(COMMANDS, name_command, ChatCommand, {
    ChatCommand::Post { .. } => "post",
    ChatCommand::Mirror { .. } => "mirror",
    ChatCommand::Edit { .. } => "edit",
    ChatCommand::Delete { .. } => "delete",
    ChatCommand::React { .. } => "react",
    ChatCommand::Vote { .. } => "vote",
    ChatCommand::Close { .. } => "close",
});
impl Exchange for ChatFeature {
    const NEVER: &'static [(&'static str, &'static str)] = &[("fold:slot", "chat has no Slot")];
    const COMMANDS: &'static [&'static str] = COMMANDS;
    const RULES: &'static [CommandRule] = {
        use Deleted::{Allow, Refuse, RefuseIf};
        use Reference::{Change, Reply};
        use Writers::{Anyone, Author};
        &[
            rule(
                "post",
                Reply,
                &[
                    "text",
                    "label",
                    "attachments",
                    "preview",
                    "mentions",
                    "reply target",
                    "poll",
                    "poll text",
                    "most",
                ],
            ),
            // A mirror keeps its files in the bridge data.
            rule(
                "mirror",
                Reply,
                &["text", "bridge", "quiet", "reply target"],
            ),
            rule(
                "edit",
                Change(Author, Refuse),
                &[
                    "text",
                    "edit preview",
                    "edit origin",
                    "edit target",
                    "mentions",
                ],
            ),
            rule("delete", Change(Author, Allow), &["withdraw target"]),
            rule(
                "react",
                Change(Anyone, RefuseIf(adding)),
                &["reaction target", "emoji", "desired"],
            ),
            rule("vote", Change(Anyone, Refuse), &["vote target", "choices"]),
            rule("close", Change(Author, Refuse), &["close target", "closed"]),
        ]
    };
    fn command(command: &ChatCommand) -> &'static str {
        name_command(command)
    }
    fn brings(tape: &Inputs, request: &Request) -> Vec<AttachmentRef> {
        match &request.payload {
            ChatPayload::Post {
                attachments,
                origin,
                ..
            } => match origin {
                Some(origin) => plain::mirrored_files(origin),
                None => attachments.clone().unwrap_or_default(),
            },
            // Also one that it had before a change and gets back.
            ChatPayload::Edit { target, origin, .. } => {
                let view = chat_view(tape);
                let Some(Some(m)) = view.get(&(request.chat, *target)) else {
                    return Vec::new();
                };
                let Some(mut now) = m.origin.clone() else {
                    return Vec::new();
                };
                now.now = whole_change(&now, origin.as_deref());
                let mut files = plain::mirrored_files(&now);
                files.retain(|file| !m.files.iter().any(|had| had.blob_hash == file.blob_hash));
                files
            }
            ChatPayload::Withdraw { .. }
            | ChatPayload::Reaction { .. }
            | ChatPayload::Vote { .. }
            | ChatPayload::Close { .. }
            | ChatPayload::Unknown(_) => Vec::new(),
        }
    }
    fn choose(
        mut pick: Pick,
        chat: AudienceId,
        _: &[AudienceId],
        seen: &Inputs,
        by: Writer,
    ) -> Request {
        use ChatPayload::{Close, Edit, Post, Reaction, Vote, Withdraw};
        let view = chat_view(seen);
        let pool = |allowed: &dyn Fn(&plain::Message) -> bool| -> Vec<_> {
            view.iter()
                .filter(|((c, _), m)| *c == chat && m.as_ref().is_some_and(allowed))
                .map(|((_, id), _)| *id)
                .collect()
        };
        let own = |m: &plain::Message| m.author == by.author;
        let editable = |m: &plain::Message| own(m) && !m.withdrawn;
        // Most choices are small numbers. Unmixed, all of the upper half is zero.
        let mut outside = Pick(pick.0.wrapping_mul(0x9e37_79b9).rotate_left(16));
        let mut extra = Pick(pick.0.wrapping_mul(0x85eb_ca6b).rotate_left(13));
        let kind = pick.next(15);
        let pool = match kind {
            0 | 1 => Vec::new(),
            // A reaction can be taken back from a deleted post, but not added.
            2 | 6 => pool(&|_| true),
            // Often one with a newer part beside its text, or one whose newer
            // text was replaced by a known one.
            3 => {
                let newer_post = pool(&|m| editable(m) && m.newer[0] && !m.newer[1]);
                let mut had = pool(&|m| editable(m) && !m.newer[1]);
                had.retain(|r| texts(seen, chat, *r).iter().any(|(_, newer, _)| *newer));
                match (newer_post.is_empty(), had.is_empty()) {
                    (false, true) => newer_post,
                    (true, false) => had,
                    (false, false) if extra.next(2) == 0 => newer_post,
                    (false, false) => had,
                    (true, true) => pool(&editable),
                }
            }
            // Often one whose text this version only half understands.
            4 => match pool(&|m| editable(m) && m.newer[1]) {
                newer if newer.is_empty() => pool(&editable),
                newer => newer,
            },
            5 => pool(&|m| !m.withdrawn),
            // Often one with a newer part of the post.
            7 => match pool(&|m| own(m) && !m.withdrawn && m.newer[0]) {
                newer if newer.is_empty() => pool(&own),
                newer => newer,
            },
            9 => Vec::new(),
            // Also a closed poll, and a message that is none.
            10..=12 => match pool(&|m| m.poll.is_some()) {
                polls if polls.is_empty() => pool(&|_| true),
                polls => polls,
            },
            // Often one with a vote that this version only half understands.
            13 | 14 => match pool(&|m| own(m) && m.half.iter().any(Option::is_some)) {
                polls if polls.is_empty() => pool(&|m| own(m) && m.poll.is_some()),
                polls => polls,
            },
            _ => pool(&own),
        };
        let target = pick.target(pool, by.id.unwrap().device);
        let posted_time_ms = by.now;
        // Only a post uses up a choice here. `changes` tries small numbers, and
        // a reaction needs the rest of them for an emoji that is allowed.
        let text = match kind {
            0..=2 if pick.next(8) == 1 => String::new(),
            _ => format!("{kind} {}", pick.0),
        };
        // Some posts are imports from before this device's clock.
        let age = match (kind, target) {
            (0..=2, _) | (_, None) => i64::try_from(pick.next(3)).unwrap() * 1_200_000,
            _ => 0,
        };
        let payload = match (kind, target) {
            (3 | 4, Some(target)) => Edit {
                posted_time_ms,
                target,
                mentioned_member_ids: None,
                // Sometimes the text that it has.
                text: match view.get(&(chat, target)) {
                    Some(Some(m)) if pick.next(4) == 1 => m.text.clone(),
                    _ => text,
                },
                link_preview: None,
                origin: None,
            },
            (5 | 6, Some(target)) => Reaction {
                posted_time_ms,
                target,
                emoji: match pick.next(8) {
                    0 => "a".repeat(129),
                    1 => " ".into(),
                    2 => "a".repeat(128),
                    n => ["a", "b"][n % 2].into(),
                },
                desired: [ReactionState::Present, ReactionState::Absent][pick.next(2)],
            },
            (7 | 8, Some(target)) => Withdraw {
                posted_time_ms,
                target,
            },
            // One, two or no choices of the three. Rarely one that is missing.
            (10..=12, Some(target)) => Vote {
                posted_time_ms,
                target,
                choices: [1, 2, 4, 3, 6, 0, 1, 2, 4, 8][pick.next(10)],
            },
            (13 | 14, Some(target)) => Close {
                posted_time_ms,
                target,
                closed: pick.next(3) != 0,
                seen: None,
            },
            (_, reply_to) => Post {
                label: Default::default(),
                posted_time_ms: by.now.saturating_sub(age),
                sent_ms: None,
                count: None,
                text,
                reply_to,
                attachments: None,
                link_preview: None,
                mentioned_member_ids: None,
                origin: None,
                // Polls are common enough that several people vote.
                poll: (kind >= 9).then(|| {
                    let texts: &[&str] = match pick.next(8) {
                        0 => &["a", "a"],
                        _ => &["a", "b", "c"],
                    };
                    let choice = |text: &&str| PollChoice {
                        text: (*text).into(),
                    };
                    Poll {
                        choices: texts.iter().map(choice).collect(),
                        most: [None, Some(2)][pick.next(2)],
                    }
                }),
            },
        };
        let request = Request {
            chat,
            action: "exchange",
            base: None,
            payload,
            how: if age == 0 { How::Now } else { How::Import },
        };
        let fields = [
            "attachments",
            "attachments",
            "attachments",
            "preview",
            "mentions",
            "edit preview",
            "edit origin",
            "mirror",
            "label",
        ];
        let field = fields[extra.next(fields.len())];
        let mut request = changed(&request, field).unwrap_or(request);
        let member = matches!(by.author, AuthorId::Member(_));
        if let Edit {
            mentioned_member_ids,
            ..
        } = &mut request.payload
        {
            // Leave the bridge's file choices alone.
            *mentioned_member_ids = if member {
                match extra.next(4) {
                    0 => None,
                    1 => Some(vec![]),
                    2 => Some(vec![seed_member(1)]),
                    _ => Some(vec![seed_member(2)]),
                }
            } else {
                None
            };
        }
        let mut files = || -> Vec<_> {
            (0..=extra.next(2))
                .map(|_| match FILES.get(extra.next(FILES.len() + 2)) {
                    Some(name) => attachment(name),
                    None => attachment(&own_file(chat)),
                })
                .collect()
        };
        if let Post {
            attachments: Some(drawn),
            ..
        } = &mut request.payload
        {
            *drawn = files();
        }
        // A bridge writes every post for somebody outside. A member may not.
        if (!member || field == "mirror")
            && let Post { reply_to, .. } = &mut request.payload
        {
            // The original can be here, come later or never. All posts share
            // one count, so the next numbers belong to the next posts.
            if reply_to.is_none() && outside.next(2) == 1 {
                let own = by.id.unwrap().event_id;
                let own = u64::from_be_bytes(*own.as_bytes().first_chunk().unwrap());
                let nr = match outside.next(3) {
                    0 => 1 + outside.next(40) as u64,
                    _ => own.wrapping_add(1 + outside.next(4) as u64),
                };
                *reply_to = Some(MessageRef {
                    device: seed_dev([1, 2, submit::profile::BRIDGE][outside.next(3)]),
                    event_id: seed_event(nr),
                });
            }
            let quiet = outside.next(2) == 1;
            if let Post { origin, .. } = &mut request.payload {
                *origin = Some(Box::new(plain::outside_origin(outside.next(4))));
            }
            request = request.mirrored(How::Mirror { quiet });
        }
        if let (
            false,
            Edit {
                target,
                text,
                origin,
                ..
            },
        ) = (member, &mut request.payload)
        {
            // None: like an empty one. Only what `whole_change` keeps stays.
            let change = outside.next(7);
            *origin = (change < 6).then(|| Box::new(plain::outside_change(change)));
            // Its files came to Lalia after the message, or it has others now.
            if field == "attachments" {
                let change = origin.get_or_insert_default();
                let fixed = (change.fixed).get_or_insert_with(|| plain::outside_origin(1).fixed);
                give_files(fixed, &mut change.copies, &files());
            }
            // Or only a count or a title is new.
            if let (1, Some(Some(m))) = (outside.next(2), view.get(&(chat, *target))) {
                text.clone_from(&m.text);
            }
        }
        // Others come from a computer whose clock is ahead of this one.
        if let (false, 1, Post { posted_time_ms, .. }) =
            (request.how == How::Now, pick.next(3), &mut request.payload)
        {
            *posted_time_ms = by.now.saturating_add(age);
        }
        request
    }
    fn again(fact: &Fact<Payload>, changed: bool) -> Request {
        let mut payload = decode(&fact.value).unwrap();
        if let (true, ChatPayload::Post { text, .. } | ChatPayload::Edit { text, .. }) =
            (changed, &mut payload)
        {
            *text += " again";
        }
        let mut request = Request {
            chat: fact.id.0,
            action: "exchange",
            base: None,
            payload,
            how: How::Now,
        };
        let AuthorId::Device(_) = fixture_author(fact.id.1.device) else {
            // A member's post command has no origin; only a later version's
            // claimed-origin entry carries one.
            if let ChatPayload::Post { origin, .. } = &mut request.payload {
                *origin = None;
            }
            return request;
        };
        // What was never written has no time of sending, and is not old.
        let quiet = matches!(
            request.payload,
            ChatPayload::Post {
                sent_ms: Some(_),
                count: None,
                ..
            }
        );
        request.mirrored(How::Mirror { quiet })
    }
    fn others(req: &Request) -> Vec<(&'static str, Request, bool)> {
        let command = Self::command(&Self::request(req).command);
        let rule = Self::RULES.iter().find(|r| r.command == command).unwrap();
        let other = |part: &&'static str| {
            let other = changed(req, part)?;
            let same = (&other.payload, other.how) == (&req.payload, req.how);
            // Mentions follow from the text and the names of that moment.
            (!same).then_some((*part, other, *part == "mentions"))
        };
        rule.fields.iter().filter_map(other).collect()
    }
    fn propose_by(tape: &Inputs, req: &Request, by: Writer) -> Proposal {
        use ChatPayload::{Close, Edit, Post, Reaction, Unknown, Vote, Withdraw};
        use saved::{Refusal, Target};
        let id = by.id.unwrap_or_else(|| req.id());
        let mut payload = req.payload.clone();
        let mirror = matches!(req.how, How::Mirror { .. });
        let (reference, clock) = match &mut payload {
            // Nobody looks for the original of a mirrored post.
            Post {
                reply_to,
                posted_time_ms,
                ..
            } => (reply_to.filter(|_| !mirror), posted_time_ms),
            Edit {
                target,
                posted_time_ms,
                ..
            }
            | Reaction {
                target,
                posted_time_ms,
                ..
            }
            | Withdraw {
                target,
                posted_time_ms,
            }
            | Vote {
                target,
                posted_time_ms,
                ..
            }
            | Close {
                target,
                posted_time_ms,
                ..
            } => (Some(*target), posted_time_ms),
            Unknown(_) => unreachable!(),
        };
        let key = |r| Key(req.chat, Self::LABEL, plain::item(r));
        let mut winner = None;
        let mut counts = None;
        let mut refuse = None;
        if let Post {
            text,
            poll: Some(poll),
            ..
        } = &req.payload
            && bad_poll(text, poll)
        {
            refuse = Some(Refusal::Feature("bad poll"));
        }
        let target = if let Some(r) = reference {
            if let Some(Some(m)) = chat_view(tape).get(&(req.chat, r)) {
                winner = match &req.payload {
                    Reaction { emoji, .. } => m.reacted.get(&(by.author, emoji.clone())).copied(),
                    Vote { choices, .. } => {
                        let vote = sql::bits(*choices);
                        let why = match &m.poll {
                            None => Some("no poll"),
                            Some(p) if p.closed => Some("closed poll"),
                            Some(p) => (vote.len() > p.most
                                || vote.iter().any(|n| *n >= p.choices.len()))
                            .then_some("bad vote"),
                        };
                        refuse = why.map(Refusal::Feature);
                        m.voted.get(&by.author).copied()
                    }
                    Close { .. } => {
                        counts = m.counts();
                        refuse = m.poll.is_none().then_some(Refusal::Feature("no poll"));
                        Some(m.chain)
                    }
                    Edit { .. } => {
                        refuse = m.newer[1].then_some(Refusal::Feature("newer text"));
                        Some(m.chain)
                    }
                    Post { .. } | Withdraw { .. } | Unknown(_) => Some(m.chain),
                };
                Target::Item {
                    creator: m.author == by.author,
                    deleted: m.withdrawn,
                }
            } else {
                Target::Missing
            }
        } else {
            Target::New
        };
        let rule = match req.payload {
            Post { .. } if req.how == How::Now => {
                saved::Rule::Follow(saved::top(by.now, places(tape, req.chat)))
            }
            Post { .. } => saved::Rule::Import(*clock),
            Edit { .. }
            | Reaction { .. }
            | Withdraw { .. }
            | Vote { .. }
            | Close { .. }
            | Unknown(_) => saved::Rule::Beat(winner),
        };
        let next = saved::stamp(by.now, rule);
        *clock = next.unwrap_or(saved::MAX_STAMP);
        let signed = *clock;
        if let Post {
            posted_time_ms,
            sent_ms,
            count,
            origin,
            ..
        } = &mut payload
        {
            if !mirror {
                *origin = None;
            }
            let last = last_count(tape, req.chat, id.device).max(by.last);
            // Without a count a post is never unread, and uses none up.
            *count = (req.how != How::Mirror { quiet: true }).then(|| Count {
                now: saved::reading(by.now).max(last + 1),
                prev: last,
            });
            // The sender's own clock is only shown. An import shows the
            // original time, which may even lie in the future.
            *sent_ms = Some(match req.payload {
                Post { posted_time_ms, .. } if req.how != How::Now => posted_time_ms,
                Post { .. }
                | Edit { .. }
                | Reaction { .. }
                | Withdraw { .. }
                | Vote { .. }
                | Close { .. }
                | Unknown(_) => saved::reading(by.now),
            });
            assert_eq!(*posted_time_ms, signed);
        }
        let mut not_a_bridge = mirror && matches!(by.author, AuthorId::Member(_));
        if let (Edit { origin, .. }, Some(r)) = (&mut payload, reference)
            && let Some(Some(m)) = chat_view(tape).get(&(req.chat, r))
        {
            match &m.origin {
                Some(kept) => {
                    let whole = whole_change(kept, origin.as_deref());
                    *origin = Some(Box::new(whole));
                }
                None => not_a_bridge |= origin.is_some(),
            }
        }
        // Who closes signs what they saw. The request does not name it.
        let mut content = req.payload.clone();
        if let Close { closed, seen, .. } = &mut payload {
            *seen = counts.filter(|_| *closed);
        }
        if let Close { seen, .. } = &mut content {
            *seen = None;
        }
        let bad_reaction =
            matches!(&req.payload, Reaction { emoji, .. } if !plain::can_stand_below(emoji));
        // Newer words are refused first, whoever edits them.
        let own = refuse
            .or(not_a_bridge.then_some(Refusal::NotABridge))
            .or(bad_reaction.then_some(Refusal::Reaction));
        let late = next.is_none().then_some(Refusal::StampOverflow);
        // The time of a post is set before the feature judges it. A change has
        // to name what it changes first: that says which time it must beat.
        let write_error = match req.payload {
            Post { .. } => late.or(own),
            Edit { .. }
            | Reaction { .. }
            | Withdraw { .. }
            | Vote { .. }
            | Close { .. }
            | Unknown(_) => own.or(late),
        };
        let destination = if matches!(payload, Post { .. }) {
            id
        } else {
            reference.unwrap()
        };
        Proposal {
            key: reference.map_or_else(|| Key(req.chat, Self::LABEL, Vec::new()), key),
            base: req.base,
            original: req.base.as_ref().and_then(|(n, _)| {
                tape.base(&key(reference?), *n)?;
                let view = chat_view(&tape.prefix(*n));
                let m = view.get(&(req.chat, reference?))?.as_ref()?;
                let mut reactions = BTreeMap::<_, Vec<_>>::new();
                for (author, emoji) in &m.reactions {
                    reactions.entry(emoji.clone()).or_default().push(*author);
                }
                let data = encode(&lalia_node::ChatItemData {
                    label: m.label.clone(),
                    author: m.author,
                    edited: m.edited,
                    reactions,
                    post_nr: m.arrival,
                    files: m.files.clone(),
                    mentions_me: m.mentions.contains(&by.author),
                    newer: m.newer.contains(&true),
                    origin: m.origin.clone(),
                    text_newer: m.newer[1],
                    poll: m.poll.as_ref().map(|p| lalia_features::PollView {
                        choices: p.choices.clone(),
                        most: p.most.try_into().unwrap(),
                        votes: (p.votes.iter())
                            .map(|(a, v)| (*a, v.iter().fold(0, |bits, n| bits | 1 << n)))
                            .collect(),
                        closed: p.closed,
                        seen: p.seen.clone(),
                        newer: p.newer,
                    }),
                })
                .unwrap();
                Some(Self::view_fingerprint(&lalia_node::ItemRowView {
                    status: if m.withdrawn {
                        ItemStatus::Deleted
                    } else {
                        ItemStatus::Shown
                    },
                    stamp: m.stamp,
                    time: m.shown,
                    after: m.parent.map(plain::item),
                    unread: 0,
                    count: None,
                    changed: tape
                        .prefix(*n)
                        .changed(&key(reference?))?
                        .try_into()
                        .unwrap(),
                    data,
                    text: (!m.withdrawn).then(|| m.text.clone()),
                }))
            }),
            target,
            creator_only: matches!(payload, Edit { .. } | Withdraw { .. } | Close { .. }),
            allow_deleted: !matches!(
                payload,
                Edit { .. }
                    | Vote { .. }
                    | Close { .. }
                    | Reaction {
                        desired: ReactionState::Present,
                        ..
                    }
            ),
            content: encode(&(&content, req.how == How::Mirror { quiet: true })).unwrap(),
            write: Fact {
                id: (req.chat, id),
                item: Some(key(destination)),
                value: encode(&payload).unwrap(),
            },
            stamp: signed,
            write_error,
        }
    }
    const REASONS: &'static [&'static str] = &[NEWER_TEXT, NEWER_SAME_TEXT];
    fn refused_as(tape: &Inputs, req: &Request) -> Option<&'static str> {
        let ChatPayload::Edit { target, text, .. } = &req.payload else {
            return None;
        };
        let view = chat_view(tape);
        let m = view.get(&(req.chat, *target))?.as_ref()?;
        (m.newer[1] && m.text == *text).then_some(NEWER_SAME_TEXT)
    }
    fn cases(tape: &Inputs, fact: &Fact<Payload>) -> Vec<&'static str> {
        let payload = decode(&fact.value).unwrap();
        if let ChatPayload::Post { text, count, .. } = &payload {
            // An old message is there from the beginning, and never unread.
            let found = [(NO_TEXT, text.is_empty()), (QUIET, count.is_none())];
            let found = found.into_iter().find(|(_, met)| *met);
            return found.map(|(case, _)| case).into_iter().collect();
        }
        let view = chat_view(tape);
        let on = Self::refers(fact).and_then(|id| view.get(&id)?.as_ref());
        let (Some(on), Some((chat, message))) = (on, Self::refers(fact)) else {
            return Vec::new();
        };
        let [
            edit_post,
            edit_ignored,
            edit_replaced,
            react,
            delete_text,
            delete_post,
        ] = BESIDE_NEWER;
        let found = match payload {
            ChatPayload::Edit { origin, .. } => {
                let now = (on.origin.clone().zip(origin)).map(|(mut now, change)| {
                    now.now = *change;
                    plain::mirrored_files(&now)
                });
                let had: BTreeSet<_> = on.files.iter().map(|f| f.blob_hash).collect();
                let brings = now.is_some_and(|now| now.iter().any(|f| !had.contains(&f.blob_hash)));
                let texts = texts(tape, chat, message);
                let ignored = |(text, _, ignored): &_| *ignored && *text == on.text;
                vec![
                    (edit_post, on.newer[0]),
                    (edit_ignored, texts.iter().any(ignored)),
                    (edit_replaced, texts.iter().any(|(_, newer, _)| *newer)),
                    (GIVEN, brings),
                ]
            }
            ChatPayload::Reaction { .. } => {
                vec![(TAKEN_BACK, on.withdrawn), (react, on.newer[1])]
            }
            ChatPayload::Withdraw { .. } => {
                vec![(delete_text, on.newer[1]), (delete_post, on.newer[0])]
            }
            ChatPayload::Post { .. }
            | ChatPayload::Vote { .. }
            | ChatPayload::Close { .. }
            | ChatPayload::Unknown(_) => Vec::new(),
        };
        let found = found.into_iter().filter(|(_, met)| *met);
        found.map(|(case, _)| case).collect()
    }
}

impl Reader for ChatFeature {
    type Row = Visible;
    fn wire_stamp(id: MessageRef, payload: &[u8]) -> Option<i64> {
        Some(plain::metadata(Self::LABEL, id, payload).1)
    }
    fn row(r: &sql::Item, members: &[(Id, Key, Membership)]) -> Visible {
        let nr = members
            .iter()
            .find_map(|((chat, id), key, m)| {
                (*chat == r.chat
                    && m.present
                    && key.1 == r.feature
                    && key.2 == r.key
                    && plain::item(*id) == r.key)
                    .then_some(m.nr)
            })
            .expect("shown Chat item without a live Create");
        r.chat(nr)
    }
    fn names(tape: &Inputs) -> BTreeMap<Key, Vec<AttachmentRef>> {
        (chat_view(tape).into_iter())
            .filter_map(|((chat, id), m)| {
                let files = m?.files;
                let key = Key(chat, Self::LABEL, plain::item(id));
                // An empty list ends earlier clicks. An unknown item cannot.
                Some((key, files))
            })
            .collect()
    }
    fn own_row(payload: &[u8]) -> Option<(NotShown, i64)> {
        match plain::later(payload)? {
            (plain::Later::Row, at) => Some((NotShown::Newer, at)),
            (plain::Later::Change(_) | plain::Later::Retired, _) => None,
        }
    }
    fn later(payload: &[u8]) -> bool {
        plain::later(payload).is_some()
    }
    fn changes(fact: &Fact<Payload>) -> bool {
        match decode(&fact.value).unwrap() {
            ChatPayload::Post { .. } => false,
            ChatPayload::Unknown(_) => Self::refers(fact).is_some(),
            ChatPayload::Edit { .. }
            | ChatPayload::Reaction { .. }
            | ChatPayload::Withdraw { .. }
            | ChatPayload::Vote { .. }
            | ChatPayload::Close { .. } => true,
        }
    }
    fn refers(fact: &Fact<Payload>) -> Option<Id> {
        let target = match decode(&fact.value).unwrap() {
            ChatPayload::Post { reply_to, .. } => reply_to?,
            ChatPayload::Edit { target, .. }
            | ChatPayload::Reaction { target, .. }
            | ChatPayload::Withdraw { target, .. }
            | ChatPayload::Vote { target, .. }
            | ChatPayload::Close { target, .. } => target,
            ChatPayload::Unknown(_) => match plain::later(&fact.value)?.0 {
                plain::Later::Change(target) => target,
                plain::Later::Row | plain::Later::Retired => return None,
            },
        };
        Some((fact.id.0, target))
    }
    fn project_in(tape: &Inputs, local: Option<AuthorId>, order: Order) -> Projection<Visible> {
        let mut rows = Items::new();
        let mut unread = BTreeMap::new();
        for ((chat, id), msg) in chat_view_in(tape, order) {
            let Some(m) = msg else { continue };
            let key = Key(chat, Self::LABEL, plain::item(id));
            if let Some(count) = m.count
                && !m.withdrawn
                && Some(m.author) != local
            {
                unread.insert(key.clone(), (m.arrival, count));
            }
            rows.entry(chat).or_default().push((key, Visible::from(&m)));
        }
        for list in rows.values_mut() {
            list.sort_by_key(|(k, m)| (m.place, k.clone()));
        }
        Projection { rows, unread }
    }
}

fn adding(fact: &Fact<Payload>) -> bool {
    let ChatPayload::Reaction { desired, .. } = decode(&fact.value).unwrap() else {
        unreachable!("a reaction")
    };
    desired == ReactionState::Present
}

impl EncodeRequest for ChatFeature {
    type Request = Request;
    fn action(req: &Request) -> Action {
        (req.chat, req.operation().into(), req.action.into())
    }
    fn request(req: &Request) -> CommandRequest<Self::Command> {
        let mut request = with_base(
            submit::request(req.chat, req.action, req.payload.clone()),
            &req.base,
        );
        if let How::Mirror { quiet } = req.how
            && let ChatPayload::Post {
                text,
                reply_to,
                posted_time_ms,
                origin: Some(origin),
                ..
            } = &req.payload
        {
            request.command = ChatCommand::Mirror {
                text: text.clone(),
                origin: origin.clone(),
                reply_to: *reply_to,
                requested_ms: *posted_time_ms,
                quiet,
            };
        }
        if let (How::Now, ChatCommand::Post { requested_ms, .. }) = (req.how, &mut request.command)
        {
            *requested_ms = None;
        }
        request
    }
    fn base_mut(req: &mut Request) -> &mut Option<saved::Base> {
        &mut req.base
    }
    fn refusal(reason: Self::Refuse) -> saved::Refusal {
        submit::chat_refusal(reason)
    }
}

#[test]
fn member_again_drops_claimed_origin() {
    use lalia_contract::{CommandActor, CommandContext, DecideResult, FeatureDef};

    let chat = AudienceId::from_bytes([2; 32]);
    let now = 3_600_000;
    let tape = Inputs::numbered(std::iter::empty());

    let check = |seed: u8, expect_origin: bool| {
        let device = seed_dev(seed);
        let id = MessageRef {
            device,
            event_id: seed_event(43),
        };
        let mut post = submit::post("later 42".into(), None);
        if let ChatPayload::Post {
            posted_time_ms,
            sent_ms,
            count,
            origin,
            ..
        } = &mut post
        {
            *posted_time_ms = now;
            *sent_ms = None;
            *count = None;
            *origin = Some(Box::new(plain::outside_origin(2)));
        }
        let fact = Fact {
            id: (chat, id),
            item: Some(Key(chat, ChatFeature::LABEL, plain::item(id))),
            value: encode(&post).unwrap(),
        };
        let req = ChatFeature::again(&fact, true);
        let by = Writer {
            author: fixture_author(device),
            now,
            id: Some(id),
            last: 0,
        };
        let proposal = ChatFeature::propose_by(&tape, &req, by);
        let command = ChatFeature::request(&req).command;
        assert_eq!(matches!(command, ChatCommand::Mirror { .. }), expect_origin);

        let actor = CommandActor {
            author: by.author,
            device,
            event_key: submit::event_key(seed),
            action_id: req.action.into(),
        };
        let ctx = CommandContext {
            originals: vec![],
            actor: &actor,
            stamp_ms: proposal.stamp,
            sent_ms: now,
            count: Some(Count { now, prev: 0 }),
        };
        let DecideResult::Write(decided) = ChatFeature::decide(None, None, &ctx, &command) else {
            panic!("expected write for seed {seed}");
        };
        assert_eq!(proposal.write.value, decided);
    };

    check(1, false);
    check(submit::profile::BRIDGE, true);
}
