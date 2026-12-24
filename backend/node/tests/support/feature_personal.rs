//! Translate literal Personal requests. The model reads a setting from its
//! bytes, never through the registered feature.
use super::personal::{self, Field, Setting, Value};
use super::*;
use lalia_node::{AlertLevel, PersonalCommand, PersonalPayload};
use lalia_proto::personal::Setting as Wire;
use lalia_proto::wire::decode;
use submit::profile;

#[derive(Clone)]
pub struct Request {
    pub audience: AudienceId,
    pub action: String,
    pub chat: AudienceId,
    pub value: Value,
    pub base: Option<saved::Base>,
}

pub fn mark(chat: AudienceId, (device, count): personal::Seen, action: &str) -> Request {
    Request {
        audience: profile::personal(),
        chat,
        value: Value::Read(device, count),
        action: action.into(),
        base: None,
    }
}

const LEVELS: [AlertLevel; 3] = [
    AlertLevel::Nothing,
    AlertLevel::Mentions,
    AlertLevel::Everything,
];

fn level(number: Option<u8>) -> Option<AlertLevel> {
    number.map(|n| LEVELS[usize::from(n)])
}

fn expected(setting: Setting) -> PersonalPayload {
    let c = setting.chat;
    let value = match setting.value {
        Value::Alert(n) => Wire::Alert(c, level(n)),
        Value::Dim(b) => Wire::Dim(c, b),
        Value::Read(device, count) => Wire::Read(c, device, count),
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
pub fn meaning(bytes: &[u8]) -> Setting {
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
        ..meaning(&first.value)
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

/// The marks of the person whose own chat this is.
pub fn marks(tape: &Inputs) -> personal::Marks {
    personal::marks(&slots(tape, profile::personal()))
}

/// The device that made this item.
pub fn writer(key: &Key) -> DeviceId {
    DeviceId::from_bytes(key.2[..32].try_into().unwrap())
}

fn slots(tape: &Inputs, audience: AudienceId) -> personal::Slots {
    personal::fold(
        of_feature(tape, FeatureLabel::Personal)
            .filter(|(id, ..)| id.0 == audience)
            .map(|((_, id), _, value)| (id, fixture_author(id.device), meaning(value))),
    )
}

const LATER: [u8; 42] = {
    let mut bytes = [7; 42];
    let head = [0xa2, 0, 1, 1, 0x82, 5, 0x82, 0x58, 32];
    let mut at = 0;
    while at < head.len() {
        bytes[at] = head[at];
        at += 1;
    }
    bytes[41] = 3;
    bytes
};

impl DecodeRow for PersonalFeature {
    type Row = Payload;
    type Request = Request;
    const FUTURE_STAMP: Option<i64> = Some(1);
    const UNASSIGNED: Unassigned = Unassigned {
        // An alert level of a later version.
        future: &LATER,
        absent: &[0xff],
        zero: &[0xa2, 0, 0, 1, 0x82, 0, 0x80],
        zero_source: ZeroSource::Payload,
    };
    fn wire_stamp(_: MessageRef, payload: &[u8]) -> Option<i64> {
        Some(decode::<PersonalPayload>(payload).unwrap().stamp_ms)
    }
    fn action(request: &Request) -> Action {
        let operation = match request.value.field() {
            Field::Alert => "alert",
            Field::Dim => "dim",
            Field::Read(_) => "read",
        };
        (request.audience, operation.into(), request.action.clone())
    }
    fn request(request: &Request) -> CommandRequest<PersonalCommand> {
        let c = request.chat;
        let command = match request.value {
            Value::Alert(n) => PersonalCommand::SetAlert(c, level(n)),
            Value::Dim(b) => PersonalCommand::SetDim(c, b),
            Value::Read(device, count) => PersonalCommand::MarkRead(c, device, count),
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
}

names!(COMMANDS, name_command, PersonalCommand, {
    PersonalCommand::SetAlert(..) => "alert",
    PersonalCommand::SetDim(..) => "dim",
    PersonalCommand::MarkRead(..) => "read",
});
names!(PAYLOADS, name_payload, Wire, {
    Wire::Alert(..) => "alert",
    Wire::Mute(..) => "mute",
    Wire::Dim(..) => "dim",
    Wire::Read(..) => "read",
    Wire::Unknown(_) => "unknown",
});

impl Exchange for PersonalFeature {
    const NEVER: &'static [(&'static str, &'static str)] = &[
        ("waiting", "a setting waits for no other entry"),
        ("row:waiting", "a setting waits for no other entry"),
        ("fold:create", "each setting is a Slot"),
        ("fold:on", "each setting is a Slot"),
        ("ready:post", "each setting is a Slot"),
        ("preparing:post", "each setting is a Slot"),
        ("stalled:post", "each setting is a Slot"),
        (
            "command:creator",
            "a person changes only their own settings",
        ),
        ("command:deleted", "a setting cannot be deleted"),
        ("command:missing", "a setting has no target"),
        ("mute", "retired, see the fixture of the view version"),
        ("ready:mark", "a read position is marked in another chat"),
        (
            "preparing:mark",
            "a read position is marked in another chat",
        ),
        ("stalled:mark", "a read position is marked in another chat"),
    ];
    const COMMANDS: &'static [&'static str] = COMMANDS;
    fn command(command: &PersonalCommand) -> &'static str {
        name_command(command)
    }
    const PAYLOADS: &'static [&'static str] = PAYLOADS;
    fn payload(payload: &[u8]) -> Option<&'static str> {
        let decoded = decode::<PersonalPayload>(payload).ok()?;
        Some(name_payload(&decoded.setting))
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
        let kind = pick.next(4);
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
        let Setting { chat, value, .. } = meaning(&fact.value);
        Request {
            audience: fact.id.0,
            action: hex::encode(fact.id.1.event_id.as_bytes()),
            chat,
            value,
            base: None,
        }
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
    fn project(tape: &Inputs, _: Option<AuthorId>) -> Projection<Payload> {
        let entries = of_feature(tape, FeatureLabel::Personal);
        let audiences: BTreeSet<_> = entries.map(|(_, key, _)| key.0).collect();
        let mut rows = Items::new();
        for chat in audiences {
            let mut values: Vec<_> = slots(tape, chat)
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
        }
    }
    settings
}
