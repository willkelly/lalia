//! Chat's generated requests, field variations and portable projection.
//! Share the independent full-fold oracle with the upgrade properties.
use super::*;
use lalia_node::ChatCommand;
use lalia_proto::chat::{ChatPayload, Count, ReactionState};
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
    // Written now. Otherwise a post is an import at the time in its payload.
    pub native: bool,
}

impl Request {
    fn operation(&self) -> &'static str {
        match self.payload {
            ChatPayload::Post { .. } => "post",
            ChatPayload::Edit { .. } => "edit",
            ChatPayload::Reaction { .. } => "react",
            ChatPayload::Withdraw { .. } => "withdraw",
            ChatPayload::Unknown(_) => unreachable!(),
        }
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

fn chat_view(tape: &Inputs) -> plain::View {
    let arrivals = tape.live_numbers();
    let facts = tape
        .winners()
        .into_iter()
        .filter(|(_, e)| e.item.as_ref().is_some_and(|k| k.1 == FeatureLabel::Chat))
        .map(|(&id, e)| {
            let (_, stamp_ms, _) = plain::metadata(FeatureLabel::Chat, id.1, &e.value);
            (
                id,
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
fn places(tape: &Inputs, chat: AudienceId) -> Vec<i64> {
    chat_view(tape)
        .iter()
        .filter(|((c, _), _)| *c == chat)
        .map(|(_, m)| m.as_ref().map_or(0, |m| m.stamp))
        .collect()
}

pub const NO_TEXT: &str = "post without a text";
pub const TAKEN_BACK: &str = "reaction taken back from a deleted post";

const FIELDS: &[&str] = &[
    "attachments",
    "preview",
    "mentions",
    "bridge",
    "edit preview",
    "text",
    "reply target",
    "edit target",
    "withdraw target",
    "reaction target",
    "emoji",
    "desired",
];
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
    match (field, &mut changed.payload) {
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
            },
        ) => *mentioned_member_ids = Some(vec![seed_member(2)]),
        ("bridge", ChatPayload::Post { bridge_author, .. }) => {
            *bridge_author = Some("synthetic".into())
        }
        ("text", ChatPayload::Post { text, .. } | ChatPayload::Edit { text, .. }) => text.push('!'),
        ("reply target", ChatPayload::Post { reply_to, .. }) => {
            *reply_to = Some(req.id());
        }
        ("edit target", ChatPayload::Edit { target, .. })
        | ("withdraw target", ChatPayload::Withdraw { target, .. })
        | ("reaction target", ChatPayload::Reaction { target, .. }) => {
            target.event_id = seed_event(99);
        }
        ("emoji", ChatPayload::Reaction { emoji, .. }) => emoji.push('!'),
        ("desired", ChatPayload::Reaction { desired, .. }) => {
            *desired = match desired {
                ReactionState::Present => ReactionState::Absent,
                ReactionState::Absent => ReactionState::Present,
            };
        }
        _ => return None,
    }
    Some(changed)
}

names!(COMMANDS, name_command, ChatCommand, {
    ChatCommand::Post { .. } => "post",
    ChatCommand::Edit { .. } => "edit",
    ChatCommand::Delete { .. } => "delete",
    ChatCommand::React { .. } => "react",
});
impl Exchange for ChatFeature {
    const NEVER: &'static [(&'static str, &'static str)] = &[("fold:slot", "chat has no Slot")];
    const COMMANDS: &'static [&'static str] = COMMANDS;
    fn command(command: &ChatCommand) -> &'static str {
        name_command(command)
    }
    fn brings(request: &Request) -> Vec<AttachmentRef> {
        match &request.payload {
            ChatPayload::Post { attachments, .. } => attachments.clone().unwrap_or_default(),
            ChatPayload::Edit { .. }
            | ChatPayload::Withdraw { .. }
            | ChatPayload::Reaction { .. }
            | ChatPayload::Unknown(_) => Vec::new(),
        }
    }
    fn names(tape: &Inputs) -> BTreeMap<Key, Vec<AttachmentRef>> {
        (chat_view(tape).into_iter())
            .filter_map(|((chat, id), m)| {
                let files = m?.files;
                let key = Key(chat, Self::LABEL, plain::item(id));
                (!files.is_empty()).then_some((key, files))
            })
            .collect()
    }
    fn choose(
        mut pick: Pick,
        chat: AudienceId,
        _: &[AudienceId],
        seen: &Inputs,
        by: Writer,
    ) -> Request {
        use ChatPayload::{Edit, Post, Reaction, Withdraw};
        let view = chat_view(seen);
        let pool = |allowed: &dyn Fn(&plain::Message) -> bool| -> Vec<_> {
            view.iter()
                .filter(|((c, _), m)| *c == chat && m.as_ref().is_some_and(allowed))
                .map(|((_, id), _)| *id)
                .collect()
        };
        let own = |m: &plain::Message| m.author == by.author;
        let kind = pick.next(9);
        let pool = match kind {
            0 | 1 => Vec::new(),
            // A reaction can be taken back from a deleted post, but not added.
            2 | 6 => pool(&|_| true),
            3 | 4 => pool(&|m| own(m) && !m.withdrawn),
            5 => pool(&|m| !m.withdrawn),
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
                text,
                link_preview: None,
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
            (_, reply_to) => Post {
                posted_time_ms: by.now.saturating_sub(age),
                sent_ms: None,
                count: None,
                text,
                reply_to,
                attachments: None,
                link_preview: None,
                mentioned_member_ids: None,
                bridge_author: None,
            },
        };
        let request = Request {
            chat,
            action: "exchange",
            base: None,
            payload,
            native: age == 0,
        };
        let fields = [
            "attachments",
            "preview",
            "mentions",
            "bridge",
            "edit preview",
            "",
            "",
        ];
        let mut request = changed(&request, fields[pick.next(fields.len())]).unwrap_or(request);
        if let Post {
            attachments: Some(files),
            ..
        } = &mut request.payload
        {
            *files = (0..=pick.next(2))
                .map(|_| match FILES.get(pick.next(FILES.len() + 2)) {
                    Some(name) => attachment(name),
                    None => attachment(&own_file(chat)),
                })
                .collect();
        }
        // Others come from a computer whose clock is ahead of this one.
        if let (false, 1, Post { posted_time_ms, .. }) =
            (request.native, pick.next(3), &mut request.payload)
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
        Request {
            chat: fact.id.0,
            action: "exchange",
            base: None,
            payload,
            native: true,
        }
    }
    const DIFFERS: bool = true;
    fn others(req: &Request) -> Vec<(Request, bool)> {
        // Mentions follow from the text and the names of that moment.
        let other = |field: &&str| Some((changed(req, field)?, *field == "mentions"));
        let other = FIELDS.iter().filter_map(other);
        other.filter(|(o, _)| o.payload != req.payload).collect()
    }
    fn propose_by(tape: &Inputs, req: &Request, by: Writer) -> Proposal {
        use ChatPayload::{Edit, Post, Reaction, Unknown, Withdraw};
        use saved::Target;
        let id = by.id.unwrap_or_else(|| req.id());
        let mut payload = req.payload.clone();
        let (reference, clock) = match &mut payload {
            Post {
                reply_to,
                posted_time_ms,
                ..
            } => (*reply_to, posted_time_ms),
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
            } => (Some(*target), posted_time_ms),
            Unknown(_) => unreachable!(),
        };
        let key = |r| Key(req.chat, Self::LABEL, plain::item(r));
        let mut winner = None;
        let target = if let Some(r) = reference {
            if let Some(Some(m)) = chat_view(tape).get(&(req.chat, r)) {
                winner = match &req.payload {
                    Reaction { emoji, .. } => m.reacted.get(&(by.author, emoji.clone())).copied(),
                    Post { .. } | Edit { .. } | Withdraw { .. } | Unknown(_) => Some(m.chain),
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
            Post { .. } if req.native => {
                saved::Rule::Follow(saved::top(by.now, places(tape, req.chat)))
            }
            Post { .. } => saved::Rule::Import(*clock),
            Edit { .. } | Reaction { .. } | Withdraw { .. } | Unknown(_) => {
                saved::Rule::Beat(winner)
            }
        };
        let next = saved::stamp(by.now, rule);
        *clock = next.unwrap_or(saved::MAX_STAMP);
        let signed = *clock;
        if let Post {
            posted_time_ms,
            sent_ms,
            count,
            ..
        } = &mut payload
        {
            let last = last_count(tape, req.chat, id.device).max(by.last);
            *count = Some(Count {
                now: saved::reading(by.now).max(last + 1),
                prev: last,
            });
            // The sender's own clock is only shown. An import shows the
            // original time, which may even lie in the future.
            *sent_ms = Some(match req.payload {
                Post { posted_time_ms, .. } if !req.native => posted_time_ms,
                Post { .. } | Edit { .. } | Reaction { .. } | Withdraw { .. } | Unknown(_) => {
                    saved::reading(by.now)
                }
            });
            assert_eq!(*posted_time_ms, signed);
        }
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
                    author: m.author,
                    edited: m.edited,
                    reactions,
                    post_nr: m.arrival,
                    newer: m.newer.contains(&true),
                    files: m.files.clone(),
                    mentions_me: m.mentions.contains(&by.author),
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
            creator_only: matches!(payload, Edit { .. } | Withdraw { .. }),
            allow_deleted: !matches!(
                payload,
                Edit { .. }
                    | Reaction {
                        desired: ReactionState::Present,
                        ..
                    }
            ),
            content: encode(&req.payload).unwrap(),
            write: Fact {
                id: (req.chat, id),
                item: Some(key(destination)),
                value: encode(&payload).unwrap(),
            },
            stamp: signed,
            write_error: match &req.payload {
                _ if next.is_none() => Some(saved::Refusal::StampOverflow),
                Reaction { emoji, .. } if !plain::can_stand_below(emoji) => {
                    Some(saved::Refusal::Reaction)
                }
                Post { .. } | Edit { .. } | Withdraw { .. } | Reaction { .. } | Unknown(_) => None,
            },
        }
    }
    fn case(tape: &Inputs, fact: &Fact<Payload>) -> Option<&'static str> {
        match decode(&fact.value).unwrap() {
            ChatPayload::Post { text, .. } => text.is_empty().then_some(NO_TEXT),
            ChatPayload::Reaction { target, .. } => {
                let view = chat_view(tape);
                let on = view.get(&(fact.id.0, target))?.as_ref()?;
                on.withdrawn.then_some(TAKEN_BACK)
            }
            ChatPayload::Edit { .. } | ChatPayload::Withdraw { .. } | ChatPayload::Unknown(_) => {
                None
            }
        }
    }
    fn changes(fact: &Fact<Payload>) -> bool {
        match decode(&fact.value).unwrap() {
            ChatPayload::Post { .. } | ChatPayload::Unknown(_) => false,
            ChatPayload::Edit { .. }
            | ChatPayload::Reaction { .. }
            | ChatPayload::Withdraw { .. } => true,
        }
    }
    fn refers(fact: &Fact<Payload>) -> Option<Id> {
        let target = match decode(&fact.value).unwrap() {
            ChatPayload::Post { reply_to, .. } => reply_to?,
            ChatPayload::Edit { target, .. }
            | ChatPayload::Reaction { target, .. }
            | ChatPayload::Withdraw { target, .. } => target,
            ChatPayload::Unknown(_) => return None,
        };
        Some((fact.id.0, target))
    }
    fn project(tape: &Inputs, local: Option<AuthorId>) -> Projection<Visible> {
        let mut rows = Items::new();
        let mut unread = BTreeMap::new();
        for ((chat, id), msg) in chat_view(tape) {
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

impl DecodeRow for ChatFeature {
    type Row = Visible;
    type Request = Request;
    fn wire_stamp(id: MessageRef, payload: &[u8]) -> Option<i64> {
        Some(plain::metadata(Self::LABEL, id, payload).1)
    }
    fn action(req: &Request) -> Action {
        (req.chat, req.operation().into(), req.action.into())
    }
    fn request(req: &Request) -> CommandRequest<Self::Command> {
        let mut request = with_base(
            submit::request(req.chat, req.action, req.payload.clone()),
            &req.base,
        );
        if req.native
            && let lalia_node::ChatCommand::Post { requested_ms, .. } = &mut request.command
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
}
