//! Chat's generated requests, field variations and portable projection.
//! Share the independent full-fold oracle with the upgrade properties.
use super::*;
use lalia_node::ChatCommand;
use lalia_proto::chat::{ChatPayload, Count, ReactionState};
use lalia_proto::wire::decode;
use sql::Visible;
use submit::{Act, post};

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

pub fn edit_request(chat: AudienceId, target: MessageRef) -> Request {
    effective_request(chat, target, Act::Edit("current"))
}

pub fn effective_request(chat: AudienceId, target: MessageRef, act: Act) -> Request {
    Request {
        chat,
        action: "effective",
        base: None,
        payload: act.payload(target),
        native: false,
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

impl Registered for ChatFeature {
    const FIELDS: &'static [&'static str] = &[
        "attachments",
        "preview",
        "mentions",
        "bridge",
        "edit preview",
        "edit text",
        "reply target",
        "edit target",
        "withdraw target",
        "reaction target",
        "emoji",
        "desired",
    ];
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
            ("edit text", ChatPayload::Edit { text, .. }) => text.push('!'),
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
    fn kind(e: &Fact<Payload>) -> Kind {
        if let Some(kind) = Self::UNASSIGNED.kind(&e.value) {
            return kind;
        }
        match decode::<ChatPayload>(&e.value).unwrap() {
            ChatPayload::Post { reply_to: None, .. } => Kind::Post,
            ChatPayload::Post { .. } => Kind::Reply,
            ChatPayload::Unknown(_) => Kind::Unknown,
            ChatPayload::Edit { .. }
            | ChatPayload::Reaction { .. }
            | ChatPayload::Withdraw { .. } => Kind::On,
        }
    }
    fn alternatives(chat: AudienceId, history: bool) -> Vec<Fact<Payload>> {
        let ids = [40, 41].map(|n| {
            (
                chat,
                MessageRef {
                    device: seed_dev(1),
                    event_id: seed_event(n),
                },
            )
        });
        let mut pool = variants(
            ids,
            |(_, id)| Key(chat, Self::LABEL, plain::item(id)),
            |target| {
                encode(&target.map_or_else(
                    || post("body".into(), None),
                    |(_, id)| Act::Edit("move").payload(id),
                ))
                .unwrap()
            },
        );
        if history {
            // Leave both Creates intact while a third event changes its
            // content or target. Include edits ordered before the Create.
            pool.retain(|e| Self::kind(e) == Kind::Post);
            for (_, target) in ids {
                for posted_time_ms in 0..6 {
                    pool.push(Fact {
                        id: (
                            chat,
                            MessageRef {
                                device: target.device,
                                event_id: seed_event(42),
                            },
                        ),
                        item: Some(Key(chat, Self::LABEL, plain::item(target))),
                        value: encode(&ChatPayload::Edit {
                            target,
                            posted_time_ms,
                            text: format!("revision {posted_time_ms}"),
                            link_preview: None,
                        })
                        .unwrap(),
                    });
                }
            }
        }
        pool
    }
    fn view_vector(chat: AudienceId) -> (u32, Vec<Fact<Payload>>, Rows<Visible>) {
        let id = |n| MessageRef {
            device: seed_dev(1),
            event_id: seed_event(n),
        };
        let key = |n| Key(chat, Self::LABEL, plain::item(id(n)));
        let post = |n, parent| post(format!("p{n}"), parent);
        // Both replies keep their links and own time. Equal times sort
        // by item key, placing one reply on either side of the parent.
        let input = [
            (1, 1, post(1, Some(id(2)))),
            (3, 3, post(3, Some(id(2)))),
            (
                4,
                2,
                ChatPayload::Edit {
                    target: id(2),
                    text: "edited".into(),
                    posted_time_ms: 2,
                    link_preview: None,
                },
            ),
            (2, 2, post(2, None)),
        ]
        .into_iter()
        .map(|(n, k, payload)| Fact {
            id: (chat, id(n)),
            item: Some(key(k)),
            value: encode(&payload).unwrap(),
        })
        .collect();
        let row = |n, text: &str| {
            (
                key(n),
                Visible {
                    author: AuthorId::Member(seed_member(1)),
                    stamp: 1,
                    place: 1,
                    time: 1,
                    text: text.into(),
                    edited: n == 2,
                    deleted: false,
                    parent: (n != 2).then(|| plain::item(id(2))),
                    reactions: BTreeSet::new(),
                    files: Vec::new(),
                    newer: false,
                },
            )
        };
        (8, input, vec![row(1, "p1"), row(2, "edited"), row(3, "p3")])
    }
    fn operations(tc: &TestCase, chat: AudienceId) -> Vec<InputStep<Request>> {
        let text = match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => String::new(),
            1 => "λ".repeat(16385),
            _ => "body".into(),
        };
        let new = |text| Request {
            chat,
            action: "root",
            base: None,
            payload: post(text, None),
            native: false,
        };
        let create = new(text);
        let root = create.id();
        let key = Key(chat, Self::LABEL, plain::item(root));
        let edit = |i| {
            InputStep::Receive(Fact {
                id: (
                    chat,
                    MessageRef {
                        device: seed_dev(1),
                        event_id: seed_event(i),
                    },
                ),
                item: Some(key.clone()),
                value: encode(&ChatPayload::Edit {
                    posted_time_ms: 2,
                    target: root,
                    text: format!("edit {i}"),
                    link_preview: None,
                })
                .unwrap(),
            })
        };
        let mut steps = vec![edit(1), edit(2)];
        let position = tc.draw(gs::integers::<usize>().max_value(2));
        steps.insert(position, InputStep::Submit(create));
        steps.push(InputStep::Submit(new("conflict".into())));
        if chat == seed_aud(1) {
            // All three initial inputs have arrived. The two edits tie
            // at stamp 2; event 2 wins in every delivery order.
            steps.push(InputStep::Submit(Request {
                chat,
                action: "send",
                base: Some((3, [0; 32])),
                payload: Act::Edit("draft 0").payload(root),
                native: false,
            }));
        }
        // Requests carry time 1. Two delivered edits have
        // the same stamp 2. Each further write on this item advances it,
        // even if it repeats a reaction or deletion.
        use Act::{Edit, React, Remove};
        let missing = MessageRef {
            event_id: seed_event(99),
            ..root
        };
        steps.push(InputStep::Submit(Request {
            chat,
            action: "missing",
            base: None,
            payload: Edit("new").payload(missing),
            native: false,
        }));
        // Reuse an event ID across writers. A local edit and deletion
        // of this live remote Create must both fail for the creator rule.
        let remote = MessageRef {
            device: seed_dev(2),
            ..root
        };
        steps.push(InputStep::Receive(Fact {
            id: (chat, remote),
            item: Some(Key(chat, Self::LABEL, plain::item(remote))),
            value: encode(&post("remote".into(), None)).unwrap(),
        }));
        for op in [Edit("other"), Remove] {
            steps.push(InputStep::Submit(Request {
                chat,
                action: "other",
                base: None,
                payload: op.payload(remote),
                native: false,
            }));
        }
        if chat == seed_aud(2) {
            // The creator withdraws it. A second withdrawal is allowed
            // only for that creator, even though it would change no text.
            steps.push(InputStep::Receive(Fact {
                id: (
                    chat,
                    MessageRef {
                        event_id: seed_event(98),
                        ..remote
                    },
                ),
                item: Some(Key(chat, Self::LABEL, plain::item(remote))),
                value: encode(&Remove.at(remote, 2)).unwrap(),
            }));
            steps.push(InputStep::Submit(Request {
                chat,
                action: "other",
                base: None,
                payload: Remove.payload(remote),
                native: false,
            }));
        }
        // Shuffle within target states. Every trace must save an edit and
        // a reaction before deletion, including a minimized failing trace.
        let mut groups = [
            vec![
                ("one", Act::Post),
                ("one", Edit("new")),
                ("one", React(true)),
                ("two", React(true)),
            ],
            vec![("one", Remove)],
            vec![
                ("two", Edit("new")),
                ("three", React(true)),
                ("four", React(false)),
                ("two", Remove),
                ("reply", Act::Reply),
            ],
        ];
        if chat != seed_aud(1) && tc.draw(gs::booleans()) {
            let [live, delete, deleted] = &mut groups;
            live.append(delete);
            live.append(deleted);
        }
        for mut commands in groups {
            while !commands.is_empty() {
                let i = tc.draw(gs::integers::<usize>().max_value(commands.len() - 1));
                let (action, act) = commands.swap_remove(i);
                steps.push(InputStep::Submit(Request {
                    chat,
                    action,
                    base: None,
                    payload: act.payload(root),
                    native: false,
                }));
            }
        }
        // Posts by devices whose clocks differ, and what this device
        // writes after each: a new post, then an import of that time.
        const DAY: i64 = 24 * 60 * 60 * 1000;
        const ACTIONS: [[&str; 2]; 3] =
            [["new 0", "old 0"], ["new 1", "old 1"], ["new 2", "old 2"]];
        let count = tc.draw(gs::integers::<usize>().max_value(ACTIONS.len()));
        for (n, [new, old]) in (200..).zip(ACTIONS).take(count) {
            let offset = tc.draw(gs::sampled_from(vec![
                0,
                1,
                1000,
                59 * 60_000,
                DAY - 1,
                DAY,
                DAY + 1,
                365 * DAY,
            ]));
            let stamp = match tc.draw(gs::integers::<u8>().max_value(9)) {
                0 => saved::MAX_STAMP,
                1 => saved::MAX_STAMP - 1,
                2 => 0,
                3..=5 => EPOCH - offset,
                _ => EPOCH + offset,
            };
            let mut remote = post("other clock".into(), None);
            let ChatPayload::Post {
                posted_time_ms,
                sent_ms,
                count,
                ..
            } = &mut remote
            else {
                unreachable!()
            };
            *posted_time_ms = stamp;
            // A post without a count, or with a wrong one, is never unread.
            let own = i64::try_from(n).unwrap();
            let drawn = tc.draw(gs::sampled_from(vec![
                Some(own),
                Some(own),
                Some(1),
                None,
                Some(0),
                Some(saved::MAX_STAMP),
                Some(saved::MAX_STAMP + 1),
            ]));
            *count = drawn.map(|now| Count { now, prev: 0 });
            // The shown time never sorts. One beyond the range is ignored.
            *sent_ms = [None, Some(-stamp), Some(saved::MAX_STAMP + 1)]
                [usize::from(offset > 0) + usize::from(offset > 1000)];
            let id = MessageRef {
                device: seed_dev(2),
                event_id: seed_event(n),
            };
            steps.push(InputStep::Receive(Fact {
                id: (chat, id),
                item: Some(Key(chat, Self::LABEL, plain::item(id))),
                value: encode(&remote).unwrap(),
            }));
            for (action, native) in [(new, true), (old, false)] {
                steps.push(InputStep::Submit(Request {
                    chat,
                    action,
                    base: None,
                    payload: remote.clone(),
                    native,
                }));
            }
        }
        steps
    }
}

names!(COMMANDS, name_command, ChatCommand, {
    ChatCommand::Post { .. } => "post",
    ChatCommand::Edit { .. } => "edit",
    ChatCommand::Delete { .. } => "delete",
    ChatCommand::React { .. } => "react",
});
names!(PAYLOADS, name_payload, ChatPayload, {
    ChatPayload::Post { .. } => "post",
    ChatPayload::Edit { .. } => "edit",
    ChatPayload::Withdraw { .. } => "withdraw",
    ChatPayload::Reaction { .. } => "reaction",
    ChatPayload::Unknown(_) => "unknown",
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
    const PAYLOADS: &'static [&'static str] = PAYLOADS;
    fn payload(payload: &[u8]) -> Option<&'static str> {
        decode(payload).ok().as_ref().map(name_payload)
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
            2 => pool(&|_| true),
            3 | 4 => pool(&|m| own(m) && !m.withdrawn),
            5 | 6 => pool(&|m| !m.withdrawn),
            _ => pool(&own),
        };
        let target = pick.target(pool, by.id.unwrap().device);
        let posted_time_ms = by.now;
        let text = format!("{kind} {}", pick.0);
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
        let mut request =
            Self::changed(&request, fields[pick.next(fields.len())]).unwrap_or(request);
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
    const UNASSIGNED: Unassigned = Unassigned {
        future: &[0x82, 4, 0xa0],
        absent: &[0xff],
        zero: &[],
        zero_source: ZeroSource::Saved,
    };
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
    fn text(row: &Visible) -> Option<&str> {
        (!row.deleted).then_some(&row.text)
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
