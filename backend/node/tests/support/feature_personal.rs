//! Translate literal Personal requests. The model reads a setting from its
//! bytes, never through the registered feature.
use super::personal::{self, Field, Setting, Value};
use super::*;
use lalia_node::{AlertLevel, PersonalCommand, PersonalPayload};
use lalia_proto::personal::Setting as Wire;
use lalia_proto::wire::decode;
use std::num::NonZeroU64;

#[derive(Clone)]
pub struct Request {
    pub audience: AudienceId,
    pub action: String,
    pub chat: AudienceId,
    pub value: Value,
    pub base: Option<saved::Base>,
}

const LEVELS: [AlertLevel; 3] = [
    AlertLevel::Nothing,
    AlertLevel::Mentions,
    AlertLevel::Everything,
];
const WRITERS: [Option<NonZeroU64>; 3] = [None, NonZeroU64::new(42), NonZeroU64::new(u64::MAX)];

fn level(number: Option<u8>) -> Option<AlertLevel> {
    number.map(|n| LEVELS[usize::from(n)])
}

fn expected(setting: Setting) -> PersonalPayload {
    let c = setting.chat;
    let value = match setting.value {
        Value::Alert(n) => Wire::Alert(c, level(n)),
        Value::Dim(b) => Wire::Dim(c, b),
        Value::Read(device, count) => Wire::Read(c, device, count),
        Value::DiscordMe(writer) => Wire::DiscordMe(writer),
    };
    PersonalPayload {
        stamp_ms: setting.stamp,
        setting: value,
    }
}

pub fn fact(audience: AudienceId, id: MessageRef, setting: Setting) -> Fact<Payload> {
    let value = setting.bytes();
    let wire = expected(setting);
    assert_eq!(decode::<PersonalPayload>(&value).unwrap(), wire);
    assert_eq!(encode(&wire).unwrap(), value);
    Fact {
        id: (audience, id),
        item: Some(Key(audience, FeatureLabel::Personal, setting.slot())),
        value,
    }
}

// The inverse of `fact`. The model writes the expected bytes itself, so a
// field that it does not know about fails here.
fn meaning(audience: AudienceId, bytes: &[u8]) -> Setting {
    let PersonalPayload { stamp_ms, setting } = decode(bytes).unwrap();
    let (chat, value) = match &setting {
        Wire::Alert(chat, level) => {
            let number = |l| LEVELS.iter().position(|x| *x == l).unwrap();
            let number = level.map(|l| u8::try_from(number(l)).unwrap());
            (*chat, Value::Alert(number))
        }
        Wire::Mute(..) => unreachable!("nobody writes this any more"),
        Wire::Dim(chat, on) => (*chat, Value::Dim(*on)),
        Wire::Read(chat, device, count) => (*chat, Value::Read(*device, *count)),
        Wire::DiscordMe(writer) => (audience, Value::DiscordMe(*writer)),
        Wire::Unknown(_) => unreachable!("an unknown setting has no slot"),
    };
    let setting = Setting {
        chat,
        value,
        stamp: stamp_ms,
    };
    assert_eq!(setting.bytes(), bytes);
    setting
}

/// Does this entry silence a chat?
pub fn silences(payload: &[u8]) -> bool {
    matches!(
        decode::<PersonalPayload>(payload).map(|p| p.setting),
        Ok(Wire::Alert(_, Some(AlertLevel::Nothing)))
    )
}

/// End what the first entry did.
pub fn unsilencing(id: Id, first: &Fact<Payload>) -> Fact<Payload> {
    let setting = Setting {
        value: Value::Alert(None),
        ..meaning(id.0, &first.value)
    };
    fact(id.0, id.1, setting)
}

pub fn silencing(id: Id, chat: AudienceId) -> Fact<Payload> {
    let setting = Setting {
        chat,
        value: Value::Alert(Some(0)),
        stamp: 0,
    };
    fact(id.0, id.1, setting)
}

/// The device that made this item.
pub fn writer(key: &Key) -> DeviceId {
    DeviceId::from_bytes(key.2[..32].try_into().unwrap())
}

fn slots(tape: &Inputs, audience: AudienceId) -> personal::Slots {
    slots_in(tape, audience, Order::Signed)
}

fn slots_in(tape: &Inputs, audience: AudienceId, order: Order) -> personal::Slots {
    personal::fold(
        of_feature(tape, FeatureLabel::Personal)
            .filter(|(id, _, value)| id.0 == audience && !PersonalFeature::later(value))
            .map(|((_, id), _, value)| {
                (
                    order.rank(id),
                    fixture_author(id.device),
                    meaning(audience, value),
                )
            }),
    )
}

impl EncodeRequest for PersonalFeature {
    type Request = Request;
    fn action(request: &Request) -> Action {
        let operation = match request.value.field() {
            Field::Alert => "alert",
            Field::Dim => "dim",
            Field::Read(_) => "read",
            Field::DiscordMe => "discord-me",
        };
        (request.audience, operation.into(), request.action.clone())
    }
    fn request(request: &Request) -> CommandRequest<PersonalCommand> {
        let c = request.chat;
        let command = match request.value {
            Value::Alert(n) => PersonalCommand::SetAlert(c, level(n)),
            Value::Dim(b) => PersonalCommand::SetDim(c, b),
            Value::Read(device, count) => PersonalCommand::MarkRead(c, device, count),
            Value::DiscordMe(writer) => PersonalCommand::SetDiscordMe(writer),
        };
        with_base(
            CommandRequest {
                chat: request.audience,
                action_id: request.action.clone(),
                command,
                explicit_event_id: None,
                base_nr: None,
                base_fingerprint: None,
            },
            &request.base,
        )
    }
    fn base_mut(req: &mut Request) -> &mut Option<saved::Base> {
        &mut req.base
    }
    fn refusal(_: Self::Refuse) -> saved::Refusal {
        panic!("Personal commands must use the typed core refusals")
    }
}

names!(COMMANDS, name_command, PersonalCommand, {
    PersonalCommand::SetAlert(..) => "alert",
    PersonalCommand::SetDim(..) => "dim",
    PersonalCommand::MarkRead(..) => "read",
    PersonalCommand::SetDiscordMe(_) => "discord-me",
});
impl Exchange for PersonalFeature {
    const NEVER: &'static [(&'static str, &'static str)] = &[
        (
            "command:creator",
            "a person changes only their own settings",
        ),
        ("command:deleted", "a setting cannot be deleted"),
        ("command:missing", "a setting has no target"),
    ];
    const COMMANDS: &'static [&'static str] = COMMANDS;
    const RULES: &'static [CommandRule] = &[
        rule("alert", Reference::Slot, &["value", "chat"]),
        rule("dim", Reference::Slot, &["value", "chat"]),
        rule("read", Reference::Slot, &["value", "chat", "writer"]),
        rule("discord-me", Reference::Slot, &["value"]),
    ];
    fn command(command: &PersonalCommand) -> &'static str {
        name_command(command)
    }
    fn choose(
        mut pick: Pick,
        audience: AudienceId,
        rooms: &[AudienceId],
        seen: &Inputs,
        by: Writer,
    ) -> Request {
        // Half of the time it changes a setting that exists.
        let old: Vec<_> = slots(seen, audience).into_values().collect();
        let old = pick.of(&old).filter(|_| pick.next(2) == 0);
        let kind = pick.next(5);
        let on = pick.next(2) == 1;
        let level = [None, Some(0), Some(1), Some(2)][pick.next(4)];
        let mut chat = old.map_or_else(|| pick.of(rooms).unwrap(), |s| s.chat);
        // What can be unread there, and one count beyond it.
        let posts = ChatFeature::project(seen, None).unread;
        let posts: Vec<_> = posts
            .into_iter()
            .filter(|(key, _)| key.0 == chat)
            .map(|(key, (_, count))| (writer(&key), count))
            .collect();
        let read = pick.of(&posts);
        let more = i64::from(pick.next(4) == 0);
        let value = match (old.map(|s| s.value), kind, read) {
            (Some(Value::DiscordMe(_)), ..) | (None, 4, _) => {
                chat = audience;
                Value::DiscordMe(WRITERS[pick.next(WRITERS.len())])
            }
            (Some(Value::Read(device, count)), ..) => Value::Read(device, count + more),
            (Some(Value::Dim(_)), ..) => Value::Dim(on),
            (Some(Value::Alert(_)), ..) => Value::Alert(level),
            (None, 2 | 3, Some((device, count))) => Value::Read(device, count + more),
            (None, 1, _) => Value::Dim(on),
            (None, ..) => Value::Alert(level),
        };
        // The one for all channels.
        if old.is_none() && matches!(value, Value::Alert(_)) && pick.next(3) == 0 {
            chat = audience;
        }
        Request {
            audience,
            action: hex::encode(by.id.unwrap().event_id.as_bytes()),
            chat,
            value,
            base: None,
        }
    }
    fn again(fact: &Fact<Payload>, _: bool) -> Request {
        let Setting { chat, value, .. } = meaning(fact.id.0, &fact.value);
        Request {
            audience: fact.id.0,
            action: hex::encode(fact.id.1.event_id.as_bytes()),
            chat,
            value,
            base: None,
        }
    }
    fn others(req: &Request) -> Vec<(&'static str, Request, bool)> {
        let values = match req.value {
            // No choice, or another level.
            Value::Alert(was) => [None, Some(0), Some(1), Some(2)]
                .into_iter()
                .filter(|&n| n != was)
                .map(Value::Alert)
                .collect(),
            Value::Dim(on) => vec![Value::Dim(!on)],
            Value::Read(device, count) => vec![Value::Read(device, count + 1)],
            Value::DiscordMe(was) => WRITERS
                .into_iter()
                .filter(|&writer| writer != was)
                .map(Value::DiscordMe)
                .collect(),
        };
        let other = |value| Request {
            value,
            ..req.clone()
        };
        let mut changes: Vec<_> = values
            .into_iter()
            .map(|v| ("value", other(v), false))
            .collect();
        if matches!(req.value, Value::DiscordMe(_)) {
            return changes;
        }
        let mut chat = req.clone();
        chat.chat = seed_aud(if req.chat == seed_aud(99) { 98 } else { 99 });
        changes.push(("chat", chat, false));
        if let Value::Read(writer, count) = req.value {
            let device = seed_dev(if writer == seed_dev(1) { 2 } else { 1 });
            changes.push(("writer", other(Value::Read(device, count)), false));
        }
        changes
    }
    fn propose_by(tape: &Inputs, req: &Request, by: Writer) -> Proposal {
        let slots = slots(tape, req.audience);
        let prior = slots.get(&(req.chat, req.value.field()));
        let value = personal::advance(&slots, req.chat, req.value);
        let setting = |value, stamp| Setting {
            chat: req.chat,
            value,
            stamp,
        };
        let id = by.id.unwrap_or_else(|| MessageRef {
            device: seed_dev(1),
            event_id: submit::event::<PersonalFeature>(&Self::request(req)),
        });
        let next = saved::stamp(by.now, saved::Rule::Beat(prior.map(|s| s.stamp)));
        let stamp = next.unwrap_or(saved::MAX_STAMP);
        let write = fact(req.audience, id, setting(value, stamp));
        let key = write.item.clone().unwrap();
        let original = req.base.as_ref().and_then(|(n, _)| {
            tape.base(&key, *n)?;
            let before = self::slots(&tape.prefix(*n), req.audience);
            let row = before.get(&(req.chat, req.value.field()))?;
            Some(fingerprint::<Self>(row.stamp, row.bytes()))
        });
        Proposal {
            key,
            base: req.base,
            original,
            target: saved::Target::Slot,
            creator_only: false,
            allow_deleted: true,
            content: setting(req.value, 0).bytes(),
            write,
            stamp,
            write_error: next.is_none().then_some(saved::Refusal::StampOverflow),
        }
    }
}

impl Reader for PersonalFeature {
    type Row = Payload;
    fn wire_stamp(_: MessageRef, payload: &[u8]) -> Option<i64> {
        Some(decode::<PersonalPayload>(payload).unwrap().stamp_ms)
    }
    fn row(r: &sql::Item, _: &[(Id, Key, Membership)]) -> Payload {
        assert_eq!(r.status, ItemStatus::Shown);
        assert_eq!(r.unread, 0);
        assert!(r.text.is_none() && r.parent.is_none());
        assert_eq!((r.place, r.time), (r.stamp, r.stamp));
        assert_eq!(
            r.stamp,
            decode::<PersonalPayload>(&r.data).unwrap().stamp_ms
        );
        r.data.clone()
    }
    fn project_in(tape: &Inputs, _: Option<AuthorId>, order: Order) -> Projection<Payload> {
        let entries = of_feature(tape, FeatureLabel::Personal);
        let audiences: BTreeSet<_> = entries.map(|(_, key, _)| key.0).collect();
        let mut rows = Items::new();
        for chat in audiences {
            let mut values: Vec<_> = slots_in(tape, chat, order)
                .into_values()
                .map(|s| (Key(chat, FeatureLabel::Personal, s.slot()), s))
                .collect();
            values.sort_by_key(|(key, s)| (s.stamp, key.2.clone()));
            let bytes = values.into_iter().map(|(key, s)| (key, s.bytes()));
            rows.insert(chat, bytes.collect());
        }
        Projection {
            rows,
            unread: BTreeMap::new(),
        }
    }
    fn lives(personal: bool) -> bool {
        personal
    }
    fn own_row(payload: &[u8]) -> Option<(NotShown, i64)> {
        let at = decode::<PersonalPayload>(payload).unwrap().stamp_ms;
        Self::later(payload).then_some((NotShown::Newer, at))
    }
    fn later(payload: &[u8]) -> bool {
        let PersonalPayload { setting, .. } = decode(payload).unwrap();
        matches!(setting, Wire::Unknown(_)) || payload.ends_with(chat::plain::MUST_KNOW)
    }
    fn changes(_: &Fact<Payload>) -> bool {
        false
    }
    fn refers(_: &Fact<Payload>) -> Option<Id> {
        None
    }
}

// The effect of one person's settings on their other chats.
pub fn effects(tape: &Inputs, audience: AudienceId) -> sql::Settings {
    let mut settings = sql::Settings::default();
    for ((chat, _), setting) in slots(tape, audience) {
        match setting.value {
            Value::Alert(number) => {
                settings.alerts.extend(level(number).map(|l| (chat, l)));
            }
            Value::Dim(on) => {
                settings.dimmed.insert(chat, on);
            }
            Value::Read(device, count) => {
                settings.marks.insert((chat, device), count);
            }
            Value::DiscordMe(_) => {}
        }
    }
    settings
}
