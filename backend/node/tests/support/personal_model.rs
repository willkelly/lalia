//! Personal: decoded input facts, independent of the feature and of SQLite.
//! The shared history chooses live copies. The shared T4 model chooses Slots.
use super::model::{
    Actions, Aim, Answer, Conditions, Entry, History, Refusal, Rule, Target, Worker, ordered,
};
use lalia_node::{CommandRequest, ItemRef, PersonalCommand, PersonalFeature};
use lalia_proto::chat::{AuthorId, MessageRef};
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use std::collections::BTreeMap;

// Each generated Create has its own device + event key. An unrelated
// feature can reuse those bytes without sharing a read reference.
pub type Item = (FeatureLabel, MessageRef);
pub const LABEL: FeatureLabel = FeatureLabel::from_tag(6);

pub fn key((_, id): Item) -> Vec<u8> {
    [id.device.as_bytes().as_slice(), id.event_id.as_bytes()].concat()
}

/// The event id of a read mark. Its bytes only have to be stable.
pub fn read_event(home: AudienceId, chat: AudienceId, item: Item, action: &str) -> EventId {
    super::submit::event::<PersonalFeature>(&CommandRequest {
        chat: home,
        action_id: action.into(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: PersonalCommand::MarkRead(
            chat,
            ItemRef {
                feature: item.0,
                item: key(item),
            },
        ),
    })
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
    Mute,
    Dim,
    Read,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Value {
    Mute(bool),
    Dim(bool),
    Read(Item),
}

impl Value {
    pub fn field(self) -> Field {
        match self {
            Self::Mute(_) => Field::Mute,
            Self::Dim(_) => Field::Dim,
            Self::Read(_) => Field::Read,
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
            Value::Mute(_) => b"mute/".as_slice(),
            Value::Dim(_) => b"dim/",
            Value::Read(_) => b"read/",
        };
        [prefix, self.chat.as_bytes()].concat()
    }

    // Construct the expected bytes from the wire table. Only primitive
    // integers are encoded by the common codec. Generated item keys are
    // the 48-byte keys of the Chat and Counter Creates in the test tape.
    pub fn bytes(self) -> Vec<u8> {
        use lalia_proto::wire::encode;
        let mut out = vec![0xa2, 0];
        out.extend(encode(&self.stamp).unwrap());
        let tag = match self.value {
            Value::Mute(_) => 0,
            Value::Dim(_) => 1,
            Value::Read(_) => 2,
        };
        out.extend([1, 0x82, tag, 0x82, 0x58, 32]);
        out.extend(self.chat.as_bytes());
        match self.value {
            Value::Mute(on) | Value::Dim(on) => out.push(if on { 0xf5 } else { 0xf4 }),
            Value::Read((feature, id)) => {
                out.extend([0xa2, 0]);
                out.extend(encode(&feature.to_tag()).unwrap());
                out.extend([1, 0x58, 48]);
                out.extend(key((feature, id)));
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
    for (key, setting) in ordered(by_order) {
        assert!(
            slots.insert(key, setting).is_none(),
            "multiple Personal owners"
        );
    }
    slots
}

// All live Creates, including other features, own posts and withdrawals.
// Their unread contribution is checked separately by the feature oracle.
type Creates = BTreeMap<(AudienceId, Item), u64>;

// A read position never moves back past a Create that this device has.
pub fn advance(slots: &Slots, posts: &Creates, chat: AudienceId, request: Item) -> Value {
    let nr = posts[&(chat, request)];
    match slots.get(&(chat, Field::Read)).map(|s| s.value) {
        Some(Value::Read(old)) if posts.get(&(chat, old)).is_some_and(|&n| n > nr) => {
            Value::Read(old)
        }
        _ => Value::Read(request),
    }
}

// Mixed schedules have a single Personal audience, shared by devices
// of one member. Only the signed setting travels to the other receiver.
#[derive(Default)]
pub struct Reads {
    pub local: BTreeMap<AudienceId, u64>,
    pub entries: BTreeMap<MessageRef, Setting>,
    actions: Actions<AudienceId, AudienceId, &'static str, String, Item>,
}

pub struct Decision {
    pub answer: Answer,
    pub write: Option<Setting>,
    pub cell: Option<&'static str>,
}

pub struct Mark {
    pub chat: AudienceId,
    pub item: Item,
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

    pub fn request(
        &mut self,
        worker: &Worker<AudienceId>,
        posts: &Creates,
        mark: Mark,
    ) -> Decision {
        let Mark {
            chat,
            item: request,
            action,
            id,
            author,
            now,
        } = mark;
        let home = worker.personal.unwrap();
        let personal = state(worker, home);
        let status = state(worker, chat);
        let slots = self.slots(author);
        let before = self.local.get(&chat).copied().unwrap_or_default();
        let arrival = posts.get(&(chat, request)).copied();
        let target = if arrival.is_some() {
            // Neither ownership nor withdrawal restricts MarkRead.
            Target::Item {
                creator: false,
                deleted: false,
            }
        } else {
            Target::Missing
        };
        let stamp = super::model::stamp(
            now,
            Rule::Beat(slots.get(&(chat, Field::Read)).map(|s| s.stamp)),
        );
        let error = stamp.is_none().then_some(Refusal::StampOverflow);
        let answer = self.actions.command(
            chat,
            (home, "read", action),
            None,
            request,
            |_| unreachable!(),
            conditions(true, personal, status, target, 0, error),
        );
        let write = (answer == Answer::Write).then(|| {
            let nr = arrival.unwrap();
            let value = advance(&slots, posts, chat, request);
            let setting = Setting {
                chat,
                value,
                stamp: stamp.unwrap(),
            };
            assert!(self.entries.insert(id, setting).is_none());
            self.local.insert(chat, before.max(nr));
            setting
        });
        let cell = mark_cell(
            personal,
            status,
            target,
            answer,
            before,
            self.local.get(&chat).copied().unwrap_or_default(),
        );
        Decision {
            answer,
            write,
            cell,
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

// Keep the original draw as a choice of Create, never as a value to
// persist. Late replacements can both change the position and turn a
// Create into a non-Create. Only the winning live copy can qualify.
pub fn creates<K: Ord, V: Eq>(
    tape: &History<(AudienceId, MessageRef), K, V>,
    create: impl Fn(&Entry<(AudienceId, MessageRef), K, V>) -> Option<FeatureLabel>,
) -> Creates {
    let numbers = tape.live_numbers();
    tape.winners()
        .into_iter()
        .filter_map(|(id, e)| {
            let feature = create(e)?;
            Some(((id.0, (feature, id.1)), numbers[id]))
        })
        .collect()
}

pub fn choose(creates: &Creates, chat: AudienceId, draw: u64) -> Option<Item> {
    let mut ordered: Vec<_> = creates
        .iter()
        .filter_map(|(&(c, key), &nr)| (chat == c).then_some((nr, key)))
        .collect();
    ordered.sort_unstable();
    let pos = draw
        .saturating_sub(1)
        .min(u64::try_from(ordered.len().saturating_sub(1)).unwrap());
    ordered
        .get(usize::try_from(pos).unwrap())
        .map(|&(_, key)| key)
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

// Credit is assigned after the driver has verified the observed answer,
// all entries, receipts, and the saved mark. Readiness outranks target
// lookup in T2, so a Preparing reply alone cannot establish coverage.
pub fn mark_cell(
    personal: State,
    state: State,
    target: Target,
    observed: Answer,
    before: u64,
    after: u64,
) -> Option<&'static str> {
    use State::*;
    if !matches!(target, Target::Item { .. }) || personal != Ready {
        return None;
    }
    match (state, observed) {
        (Ready, Answer::Write) if after > before => Some("ready"),
        (Preparing, Answer::Refuse(Refusal::Preparing)) if after == before => Some("preparing"),
        (Stalled, Answer::Refuse(Refusal::Preparing)) if after == before => Some("stalled"),
        _ => None,
    }
}
