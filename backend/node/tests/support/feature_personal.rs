//! Translate literal Personal requests. The model reads a setting from its
//! bytes, never through the registered feature.
use super::personal::{self, Field, Setting, Value};
use super::*;
use lalia_node::{ItemRef, PersonalCommand, PersonalPayload};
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

fn reference(item: personal::Item) -> ItemRef {
    ItemRef {
        feature: item.0,
        item: personal::key(item),
    }
}

pub fn mark(chat: AudienceId, item: personal::Item, action: &str) -> Request {
    Request {
        audience: profile::personal(),
        chat,
        value: Value::Read(item),
        action: action.into(),
        base: None,
    }
}

fn expected(setting: Setting) -> PersonalPayload {
    let c = setting.chat;
    let value = match setting.value {
        Value::Mute(b) => Wire::Mute(c, b),
        Value::Dim(b) => Wire::Dim(c, b),
        Value::Read(key) => Wire::Read(c, reference(key)),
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
        Wire::Mute(chat, on) => (*chat, Value::Mute(*on)),
        Wire::Dim(chat, on) => (*chat, Value::Dim(*on)),
        Wire::Read(chat, r) => (
            *chat,
            Value::Read((r.feature, personal::message(&r.item).unwrap())),
        ),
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

fn slots(tape: &Inputs, audience: AudienceId) -> personal::Slots {
    personal::fold(
        of_feature(tape, FeatureLabel::Personal)
            .filter(|(id, ..)| id.0 == audience)
            .map(|((_, id), _, value)| (id, fixture_author(id.device), meaning(value))),
    )
}

impl DecodeRow for PersonalFeature {
    type Row = Payload;
    type Request = Request;
    const FUTURE_STAMP: Option<i64> = Some(1);
    const UNASSIGNED: Unassigned = Unassigned {
        future: &[0xa2, 0, 1, 1, 0x82, 0x18, 99, 0x80],
        absent: &[0xff],
        zero: &[0xa2, 0, 0, 1, 0x82, 0, 0x80],
        zero_source: ZeroSource::Payload,
    };
    fn wire_stamp(_: MessageRef, payload: &[u8]) -> Option<i64> {
        Some(decode::<PersonalPayload>(payload).unwrap().stamp_ms)
    }
    fn action(request: &Request) -> Action {
        let operation = match request.value.field() {
            Field::Mute => "mute",
            Field::Dim => "dim",
            Field::Read => "read",
        };
        (request.audience, operation.into(), request.action.clone())
    }
    fn request(request: &Request) -> CommandRequest<PersonalCommand> {
        let c = request.chat;
        let command = match request.value {
            Value::Mute(b) => PersonalCommand::SetMute(c, b),
            Value::Dim(b) => PersonalCommand::SetDim(c, b),
            Value::Read(key) => PersonalCommand::MarkRead(c, reference(key)),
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
        assert_eq!(r.place, r.own);
        assert_eq!(r.time, r.own);
        assert_eq!(
            r.stamp,
            decode::<PersonalPayload>(&r.data).unwrap().stamp_ms
        );
        r.data.clone()
    }
}

names!(COMMANDS, name_command, PersonalCommand, {
    PersonalCommand::SetMute(..) => "mute",
    PersonalCommand::SetDim(..) => "dim",
    PersonalCommand::MarkRead(..) => "read",
});
names!(PAYLOADS, name_payload, Wire, {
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
        (
            "command:missing",
            "only a read position has a target: read:missing",
        ),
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
        let field = [Field::Mute, Field::Dim, Field::Read, Field::Read][pick.next(4)];
        let on = pick.next(2) == 1;
        let chat = pick.of(rooms).unwrap();
        let creates = creates(seen);
        let n = creates.keys().filter(|(c, _)| *c == chat).count();
        let draw = u64::try_from(pick.next(n.max(1))).unwrap() + 1;
        let read = personal::choose(&creates, chat, draw);
        let value = match (field, read) {
            (Field::Read, Some(item)) => Value::Read(item),
            (Field::Dim, _) => Value::Dim(on),
            (Field::Mute | Field::Read, _) => Value::Mute(on),
        };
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
        use saved::Target;
        let slots = slots(tape, req.audience);
        let prior = slots.get(&(req.chat, req.value.field()));
        let (value, target) = match req.value {
            Value::Mute(_) | Value::Dim(_) => (req.value, Target::Slot),
            Value::Read(item) => {
                let posts = creates(tape);
                match posts.get(&(req.chat, item)) {
                    None => (req.value, Target::Missing),
                    Some(_) => (
                        personal::advance(&slots, &posts, req.chat, item),
                        // Neither ownership nor withdrawal matters.
                        Target::Item {
                            creator: false,
                            deleted: false,
                        },
                    ),
                }
            }
        };
        let setting = |value, stamp| Setting {
            chat: req.chat,
            value,
            stamp,
        };
        let id = by.id.unwrap_or_else(|| {
            let (chat, op, action) = Self::action(req);
            MessageRef {
                device: seed_dev(1),
                event_id: derive_command_event_id(chat, &op, &action),
            }
        });
        let stamp = saved::stamp(by.now, None, prior.map(|s| s.stamp)).unwrap();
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
            target,
            creator_only: false,
            allow_deleted: true,
            content: setting(req.value, 0).bytes(),
            write,
        }
    }
    fn project_at(
        tape: &Inputs,
        _: Option<AuthorId>,
        receiver: Option<Receiver>,
    ) -> Projection<Payload> {
        let entries = of_feature(tape, FeatureLabel::Personal);
        let primary =
            primaries(entries.map(|((_, id), key, value)| (key.clone(), meaning(value).stamp, id)));
        let audiences: BTreeSet<_> = primary.keys().map(|key| key.0).collect();
        let mut rows = Items::new();
        for chat in audiences {
            let mut values: Vec<_> = slots(tape, chat)
                .into_values()
                .map(|s| (Key(chat, FeatureLabel::Personal, s.slot()), s))
                .collect();
            values.sort_by_key(|(key, s)| {
                let (_, stamp, id) = primary[key];
                (stamp.min(received(receiver, id, s.stamp)), key.2.clone())
            });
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
    fn refers(fact: &Fact<Payload>) -> Option<Id> {
        let setting = meaning(&fact.value);
        match setting.value {
            Value::Read((_, id)) => Some((setting.chat, id)),
            Value::Mute(_) | Value::Dim(_) => None,
        }
    }
    fn read_mark(req: &Request) -> Option<(AudienceId, personal::Item)> {
        match req.value {
            Value::Read(item) => Some((req.chat, item)),
            Value::Mute(_) | Value::Dim(_) => None,
        }
    }
}

// The effect of one person's settings on their other chats, apart from
// the read positions that this device marked by itself.
pub fn effects(tape: &Inputs, audience: AudienceId) -> sql::Settings {
    let mut settings = sql::Settings::default();
    for ((chat, _), setting) in slots(tape, audience) {
        match setting.value {
            Value::Mute(on) => {
                settings.muted.insert(chat, on);
            }
            Value::Dim(on) => {
                settings.dimmed.insert(chat, on);
            }
            Value::Read(item) => {
                settings
                    .references
                    .insert(chat, (item.0, personal::key(item)));
            }
        }
    }
    settings
}
