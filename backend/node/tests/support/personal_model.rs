//! Personal: decoded input facts, independent of the feature and of SQLite.
//! The shared history chooses live copies. The shared T4 model chooses Slots.
use lalia_node::{CommandRequest, PersonalCommand, PersonalFeature};

use super::model::{Actions, Aim, Answer, Conditions, Refusal, Rule, Target, Worker, ordered};
use lalia_proto::chat::{AuthorId, MessageRef};
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use std::collections::{BTreeMap, BTreeSet};

// Each generated Create has its own device + event key. An unrelated
// feature can reuse those bytes without sharing a read reference.
pub type Item = (FeatureLabel, MessageRef);
pub const LABEL: FeatureLabel = FeatureLabel::from_tag(6);

pub fn key((_, id): Item) -> Vec<u8> {
    [id.device.as_bytes().as_slice(), id.event_id.as_bytes()].concat()
}

pub fn message(key: &[u8]) -> Option<MessageRef> {
    let (device, event) = key.split_at_checked(32)?;
    Some(MessageRef {
        device: DeviceId::from_bytes(device.try_into().ok()?),
        event_id: EventId::from_bytes(event.try_into().ok()?),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Field {
    Alert,
    Dim,
    Read(DeviceId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Value {
    /// The number of the level, or no choice any more.
    Alert(Option<u8>),
    Dim(bool),
    /// Seen up to this count of the device.
    Read(DeviceId, i64),
}

impl Value {
    pub fn field(self) -> Field {
        match self {
            Self::Alert(_) => Field::Alert,
            Self::Dim(_) => Field::Dim,
            Self::Read(device, _) => Field::Read(device),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Setting {
    pub chat: AudienceId,
    pub value: Value,
    pub stamp: i64,
}

impl Setting {
    pub fn slot(self) -> Vec<u8> {
        let prefix = match self.value {
            Value::Alert(_) => b"alert/".as_slice(),
            Value::Dim(_) => b"dim/",
            Value::Read(..) => b"read/",
        };
        let mut slot = [prefix, self.chat.as_bytes()].concat();
        if let Value::Read(device, _) = self.value {
            slot.push(b'/');
            slot.extend(device.as_bytes());
        }
        slot
    }

    // Construct the expected bytes from the wire table. Only primitive
    // integers are encoded by the common codec.
    pub fn bytes(self) -> Vec<u8> {
        use lalia_proto::wire::encode;
        let mut out = vec![0xa2, 0];
        out.extend(encode(&self.stamp).unwrap());
        let tag = match self.value {
            Value::Alert(_) => 5,
            Value::Dim(_) => 1,
            Value::Read(..) => 3,
        };
        let fields = 0x80 + if tag == 3 { 3 } else { 2 };
        out.extend([1, 0x82, tag, fields, 0x58, 32]);
        out.extend(self.chat.as_bytes());
        match self.value {
            Value::Alert(level) => out.push(level.unwrap_or(0xf6)),
            Value::Dim(on) => out.push(if on { 0xf5 } else { 0xf4 }),
            Value::Read(device, count) => {
                out.extend([0x58, 32]);
                out.extend(device.as_bytes());
                out.extend(encode(&count).unwrap());
            }
        }
        out
    }
}

pub type Slots = BTreeMap<(AudienceId, Field), Setting>;

// One member's Personal audience. The target belongs in the key, the
// signing device only in the tie-breaker. Do not filter former devices.
pub fn fold(facts: impl Iterator<Item = (MessageRef, AuthorId, Setting)>) -> Slots {
    let mut by_order = BTreeMap::new();
    for (id, author, setting) in facts {
        let key = (setting.chat, setting.value.field());
        let row = (Aim::Slot(key), author, (key, setting));
        assert!(by_order.insert((setting.stamp, id), row).is_none());
    }
    let mut slots = Slots::new();
    for (key, setting) in ordered(by_order, false) {
        assert!(
            slots.insert(key, setting).is_none(),
            "multiple Personal owners"
        );
    }
    slots
}

/// What a read mark says: the member has seen this device up to this count.
pub type Seen = (DeviceId, i64);

pub fn read_event(home: AudienceId, chat: AudienceId, seen: Seen, action: &str) -> EventId {
    super::submit::event::<PersonalFeature>(&CommandRequest {
        chat: home,
        action_id: action.into(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: PersonalCommand::MarkRead(chat, seen.0, seen.1),
    })
}

/// Up to which count the member has seen each writer.
pub type Marks = BTreeMap<(AudienceId, DeviceId), i64>;

pub fn marks(slots: &Slots) -> Marks {
    let seen = slots.iter().filter_map(|(&(chat, _), s)| match s.value {
        Value::Read(device, count) => Some(((chat, device), count)),
        Value::Alert(_) | Value::Dim(_) => None,
    });
    seen.collect()
}

/// A Create that can be unread: its number here, and the count it carries.
pub type Counted = (u64, i64);

pub fn unread(marks: &Marks, chat: AudienceId, key: &[u8], (_, count): Counted) -> bool {
    let device = DeviceId::from_bytes(key[..32].try_into().unwrap());
    count > marks.get(&(chat, device)).copied().unwrap_or_default()
}

/// The marks that rise when a person sees some items of a chat: per device,
/// up to its last seen count below its first one that was not in view. Each
/// item is given as its device, its count and whether it was in view.
pub fn rise(
    marks: &Marks,
    chat: AudienceId,
    items: impl Iterator<Item = (DeviceId, i64, bool)>,
) -> Vec<Seen> {
    let mut of = BTreeMap::<DeviceId, [BTreeSet<i64>; 2]>::new();
    for (device, count, viewed) in items {
        let old = marks.get(&(chat, device)).copied().unwrap_or_default();
        if count > old {
            of.entry(device).or_default()[usize::from(viewed)].insert(count);
        }
    }
    let risen = of.into_iter().filter_map(|(device, [hidden, viewed])| {
        let first = hidden.first().copied().unwrap_or(i64::MAX);
        Some((device, *viewed.range(..first).next_back()?))
    });
    risen.collect()
}

/// What a person can say about any read, without knowing how marks work.
pub fn check_read(
    marks: &Marks,
    chat: AudienceId,
    items: &[(DeviceId, i64, bool)],
    risen: &[Seen],
) {
    let mut after = marks.clone();
    after.extend(risen.iter().map(|&(device, count)| ((chat, device), count)));
    let unread = |marks: &Marks, &(device, count, _): &(_, i64, _)| {
        count > marks.get(&(chat, device)).copied().unwrap_or_default()
    };
    let all = items.iter().all(|&(.., viewed)| viewed);
    for item in items {
        let (was, is) = (unread(marks, item), unread(&after, item));
        assert!(was || !is, "a read made something unread: {item:?}");
        assert!(!was || is || item.2, "read, but nobody saw it: {item:?}");
        assert!(!is || !all, "all was seen, but it is unread: {item:?}");
    }
}

/// What was seen once stays seen.
pub fn advance(slots: &Slots, chat: AudienceId, value: Value) -> Value {
    match (value, slots.get(&(chat, value.field())).map(|s| s.value)) {
        (Value::Read(device, count), Some(Value::Read(_, seen))) => {
            Value::Read(device, count.max(seen))
        }
        _ => value,
    }
}

// Mixed schedules have a single Personal audience, shared by devices
// of one member. Only the signed setting travels to the other receiver.
#[derive(Default)]
pub struct Reads {
    pub entries: BTreeMap<MessageRef, Setting>,
    actions: Actions<AudienceId, AudienceId, &'static str, String, (AudienceId, Seen)>,
}

pub struct Decision {
    pub answer: Answer,
    pub write: Option<Setting>,
    pub cell: Option<&'static str>,
    /// The mark is higher than before.
    pub risen: bool,
}

pub struct Mark {
    pub chat: AudienceId,
    pub seen: Seen,
    pub action: String,
    pub id: MessageRef,
    pub author: AuthorId,
    pub now: i64,
}

impl Reads {
    pub fn slots(&self, author: AuthorId) -> Slots {
        fold(
            self.entries
                .iter()
                .map(|(&id, &setting)| (id, author, setting)),
        )
    }

    pub fn request(&mut self, worker: &Worker<AudienceId>, mark: Mark) -> Decision {
        let Mark {
            chat,
            seen,
            action,
            id,
            author,
            now,
        } = mark;
        let home = worker.personal.unwrap();
        let personal = state(worker, home);
        let slots = self.slots(author);
        let value = Value::Read(seen.0, seen.1);
        let prior = slots.get(&(chat, value.field()));
        let stamp = super::model::stamp(now, Rule::Beat(prior.map(|s| s.stamp)));
        let error = stamp.is_none().then_some(Refusal::StampOverflow);
        let answer = self.actions.command(
            home,
            (home, "read", action),
            None,
            (chat, seen),
            |_| unreachable!(),
            conditions(true, personal, personal, Target::Slot, 0, error),
        );
        let write = (answer == Answer::Write).then(|| {
            let setting = Setting {
                chat,
                value: advance(&slots, chat, value),
                stamp: stamp.unwrap(),
            };
            assert!(self.entries.insert(id, setting).is_none());
            setting
        });
        // The chat may be in any state: a mark names only a device.
        let risen = write.is_some_and(|s| prior.is_none_or(|p| p.value != s.value));
        let cell = match state(worker, chat) {
            State::Denied => None,
            State::Preparing => Some("preparing"),
            State::Stalled => Some("stalled"),
            State::Ready => Some("ready"),
        };
        Decision {
            answer,
            write,
            cell: cell.filter(|_| risen),
            risen,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Denied,
    Preparing,
    Stalled,
    Ready,
}

pub fn state(worker: &Worker<AudienceId>, chat: AudienceId) -> State {
    if worker.denied.contains(&chat) {
        State::Denied
    } else if worker.due.contains_key(&chat) {
        State::Stalled
    } else if worker.runs.contains_key(&chat) {
        State::Preparing
    } else {
        State::Ready
    }
}

pub fn conditions(
    canonical: bool,
    personal: State,
    state: State,
    target: Target,
    highest: u64,
    write_error: Option<Refusal>,
) -> Conditions {
    Conditions {
        readable: canonical
            && personal != State::Denied
            && (target == Target::Slot || state != State::Denied),
        ready: personal == State::Ready && (target == Target::Slot || state == State::Ready),
        target,
        creator_only: false,
        allow_deleted: true,
        highest,
        write_error,
    }
}
