//! What each registered feature supplies to the generated histories, and
//! the model it is checked against. One device and several devices share it.
use super::model::{self as saved, Entry, History, Membership};
use super::personal;
use super::sql::{self, Action};
use super::submit::{self, EPOCH, common::*, profile::fixture_author};
use hegel::{TestCase, generators as gs};
use lalia_node::{ChatFeature, CommandRequest, FeatureDef, ItemStatus, PersonalFeature};
use lalia_proto::chat::{AttachmentRef, AuthorId, MessageRef};
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use std::collections::{BTreeMap, BTreeSet};

#[path = "feature_chat.rs"]
pub mod chat;
#[path = "saved_probe.rs"]
pub mod probe;
#[path = "feature_personal.rs"]
pub mod settings;

pub type Payload = Vec<u8>;
pub type Inputs = History<Id, Key, Payload>;

pub type Id = (AudienceId, MessageRef);
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Key(pub AudienceId, pub FeatureLabel, pub Vec<u8>);
pub type Fact<V> = Entry<Id, Key, V>;
pub type Rows<R> = Vec<(Key, R)>;
pub type Items<R> = BTreeMap<AudienceId, Rows<R>>;

pub struct Projection<R> {
    pub rows: Items<R>,
    // What can be unread. A read mark decides by the count.
    pub unread: BTreeMap<Key, personal::Counted>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Post,
    Reply,
    On,
    Slot,
    Unknown,
    Damage { signed: Option<i64>, received: i64 },
}

pub fn variants<V>(
    ids: [Id; 2],
    key: impl Fn(Id) -> Key,
    make: impl Fn(Option<Id>) -> V,
) -> Vec<Fact<V>> {
    let mut pool = Vec::new();
    for id in ids {
        for target in [None, Some(ids[0]), Some(ids[1])] {
            pool.push(Fact {
                id,
                item: Some(key(target.unwrap_or(id))),
                value: make(target),
            });
        }
    }
    pool
}

// A generator supplies wire bytes and the independent meaning of each
// operation. The core owns selection, grouping, ordering and revisions.
#[derive(Clone)]
pub struct Sample {
    pub id: MessageRef,
    pub operation: &'static str,
    pub author: AuthorId,
    pub stamp: i64,
    pub aim: saved::Aim<Vec<u8>>,
    pub payload: Payload,
    pub changed_content: Payload,
    pub contribution: i64,
    pub changed_contribution: i64,
}

// Only a time recoverable from the damaged body can arrive via ingest.
// The core also accepts a previously saved time alongside the body.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ZeroSource {
    Payload,
    Saved,
}

#[derive(Clone, Copy)]
pub struct Unassigned {
    pub future: &'static [u8],
    pub absent: &'static [u8],
    pub zero: &'static [u8],
    pub zero_source: ZeroSource,
}
impl Unassigned {
    pub fn kind(self, payload: &[u8]) -> Option<Kind> {
        if payload == self.future {
            Some(Kind::Unknown)
        } else if payload == self.absent || payload == self.zero {
            Some(Kind::Damage {
                signed: (payload == self.zero).then_some(0),
                received: 7,
            })
        } else {
            None
        }
    }
}

pub trait Generate: FeatureDef<Command = Payload, Refuse = std::convert::Infallible> {
    const OPERATIONS: &'static [&'static str];
    const EXAMPLES: Unassigned;
    fn inputs(tc: &TestCase) -> Vec<Sample>;
    // The meaning of a payload, independent of the feature's own reading.
    fn sample(id: MessageRef, author: AuthorId, payload: Payload) -> Sample;
    // The next command of a device, among the items that it can see.
    fn choose(pick: Pick, writer: DeviceId, items: Vec<MessageRef>) -> Payload;
    // An operation on this item that these writers may apply, if any.
    fn on(key: &[u8], who: saved::Who) -> Option<Payload>;
    const NEVER: &'static [(&'static str, &'static str)];
    fn value(place: i64, values: impl Iterator<Item = i64>) -> Vec<u8>;
    fn place(data: &[u8]) -> i64;
    // Where a payload stands that the feature cannot read: at the time in
    // it, else at its public hour.
    fn damaged_at(payload: &[u8]) -> Option<i64>;
    // The command that writes this payload.
    fn asked(payload: &[u8]) -> Payload;
    fn stamped(payload: &[u8], stamp: i64) -> Payload;
}

impl Sample {
    pub fn key(&self) -> &[u8] {
        match &self.aim {
            saved::Aim::Create(k) | saved::Aim::On(k, _) | saved::Aim::Slot(k) => k,
        }
    }
}

pub fn selected_value<'a, F: Generate>(
    group: impl IntoIterator<Item = &'a Sample>,
) -> Option<Payload> {
    let selected: Vec<_> = saved::ordered(
        group
            .into_iter()
            .map(|e| ((e.stamp, e.id), (e.aim.clone(), e.author, e)))
            .collect(),
        F::SHOWS_WITHOUT_CREATE,
    )
    .collect();
    // The winning Create or the last Slot places the item. An On does only
    // if it is shown without either, and then the first one.
    let place = selected
        .iter()
        .rfind(|e| !matches!(e.aim, saved::Aim::On(..)))
        .or(selected.first())?
        .stamp;
    Some(F::value(place, selected.iter().map(|e| e.contribution)))
}

pub enum InputStep<C> {
    Receive(Fact<Payload>),
    Submit(C),
}

// A feature describes what a write would mean. Whether it is allowed
// and whether it is a retry are always decided by the T2 model.
pub struct Proposal {
    pub key: Key,
    pub base: Option<saved::Base>,
    pub original: Option<[u8; 32]>,
    pub target: saved::Target,
    pub creator_only: bool,
    pub allow_deleted: bool,
    pub content: Payload,
    pub write: Fact<Payload>,
    pub stamp: i64,
    /// The core or the feature takes no such write.
    pub write_error: Option<saved::Refusal>,
}

pub trait DecodeRow: FeatureDef<Command: Send> {
    const UNASSIGNED: Unassigned;
    type Row: Eq + std::fmt::Debug;
    type Request: Clone;
    fn wire_stamp(id: MessageRef, payload: &[u8]) -> Option<i64>;
    fn action(request: &Self::Request) -> Action;
    fn request(request: &Self::Request) -> CommandRequest<Self::Command>;
    fn base_mut(request: &mut Self::Request) -> &mut Option<saved::Base>;
    fn refusal(reason: Self::Refuse) -> saved::Refusal;
    const FUTURE_STAMP: Option<i64> = None;
    fn row(row: &sql::Item, members: &[(Id, Key, Membership)]) -> Self::Row;
    fn text(_: &Self::Row) -> Option<&str> {
        None
    }
}

#[derive(Clone)]
pub struct GeneratedRequest {
    pub operation: &'static str,
    pub fact: Fact<Payload>,
    pub base: Option<saved::Base>,
}

pub fn with_base<C>(mut req: CommandRequest<C>, base: &Option<saved::Base>) -> CommandRequest<C> {
    if let Some((n, fingerprint)) = base {
        req.base_nr = Some((*n).try_into().unwrap());
        req.base_fingerprint = Some(*fingerprint);
    }
    req
}

// The view of a row that has only a stamp and data.
pub fn fingerprint<F: FeatureDef>(stamp: i64, data: Vec<u8>) -> [u8; 32] {
    F::view_fingerprint(&lalia_node::ItemRowView {
        status: ItemStatus::Shown,
        stamp,
        time: stamp,
        after: None,
        unread: 0,
        count: None,
        changed: 0,
        data,
        text: None,
    })
}

impl<F: Generate> DecodeRow for F {
    const UNASSIGNED: Unassigned = F::EXAMPLES;
    type Row = Payload;
    type Request = GeneratedRequest;
    fn wire_stamp(id: MessageRef, payload: &[u8]) -> Option<i64> {
        Some(F::sample(id, fixture_author(id.device), payload.to_vec()).stamp)
    }
    fn action(req: &Self::Request) -> Action {
        let (chat, id) = req.fact.id;
        (
            chat,
            req.operation.into(),
            hex::encode(id.event_id.as_bytes()),
        )
    }
    fn request(req: &Self::Request) -> CommandRequest<Payload> {
        let (chat, _, action_id) = Self::action(req);
        with_base(
            CommandRequest {
                chat,
                action_id,
                explicit_event_id: Some(req.fact.id.1.event_id),
                command: req.fact.value.clone(),
                base_nr: None,
                base_fingerprint: None,
            },
            &req.base,
        )
    }
    fn base_mut(req: &mut Self::Request) -> &mut Option<saved::Base> {
        &mut req.base
    }
    fn refusal(reason: Self::Refuse) -> saved::Refusal {
        match reason {}
    }
    fn row(r: &sql::Item, _: &[(Id, Key, Membership)]) -> Payload {
        assert_eq!(r.status, ItemStatus::Shown);
        assert_eq!([r.place, r.stamp, r.time], [F::place(&r.data); 3]);
        r.data.clone()
    }
}

// The device that writes. One device alone has fixed values. Several
// devices have their own clocks, and the history names each event.
#[derive(Clone, Copy)]
pub struct Writer {
    pub author: AuthorId,
    pub now: i64,
    pub id: Option<MessageRef>,
    /// The highest count used before, if more than the history shows.
    pub last: i64,
}

impl Writer {
    pub fn local() -> Self {
        Self {
            author: AuthorId::Member(seed_member(1)),
            now: EPOCH,
            id: None,
            last: 0,
        }
    }
}

// A number drawn before the history runs. What it selects depends on what
// the writer can see by then, so a race cannot change the drawn choices.
#[derive(Clone, Copy, Debug)]
pub struct Pick(pub u32);

impl Pick {
    // Take the next choice among n and keep the rest of the number.
    pub fn next(&mut self, n: usize) -> usize {
        let n = u32::try_from(n).unwrap();
        let choice = self.0 % n;
        self.0 /= n;
        usize::try_from(choice).unwrap()
    }
    pub fn of<T: Clone>(&mut self, items: &[T]) -> Option<T> {
        (!items.is_empty()).then(|| items[self.next(items.len())].clone())
    }
    // Mostly an item that another device created, if there is one.
    pub fn target(&mut self, items: Vec<MessageRef>, writer: DeviceId) -> Option<MessageRef> {
        let other = self.next(4) != 0;
        let (own, others): (Vec<_>, Vec<_>) = items.into_iter().partition(|i| i.device == writer);
        let pools = if other { [others, own] } else { [own, others] };
        let pool = pools.iter().find(|pool| !pool.is_empty())?;
        self.of(pool)
    }
}

// Name every variant. With no wildcard, a new variant does not compile
// until it has a name here, and each name must then occur in the tests.
macro_rules! names {
    ($list:ident, $of:ident, $type:ty, { $($variant:pat => $name:literal,)+ }) => {
        const $list: &[&str] = &[$($name),+];
        fn $of(value: &$type) -> &'static str {
            match value { $($variant => $name,)+ }
        }
    };
}
use names;

/// What a feature supplies to take part in a history over several devices.
pub trait Exchange: DecodeRow {
    // Parts of the common coverage that this feature cannot reach: a name or
    // the start of one, and the reason. For a transition it is the start of
    // either state. All else must be reached.
    const NEVER: &'static [(&'static str, &'static str)];
    // Every kind of command. The history must send and deliver each one.
    const COMMANDS: &'static [&'static str];
    fn command(command: &Self::Command) -> &'static str;
    // Every kind of payload, with the ones that an older version sees from
    // a newer one. Unreadable bytes have no kind.
    const PAYLOADS: &'static [&'static str];
    fn payload(payload: &[u8]) -> Option<&'static str>;
    // Personal settings live in a room of their own. All else is shared.
    fn lives(personal: bool) -> bool {
        !personal
    }
    // A write that this device may make now. Zero must always be allowed.
    // `rooms` are the chats that a private setting can name.
    fn choose(
        pick: Pick,
        chat: AudienceId,
        rooms: &[AudienceId],
        seen: &Inputs,
        by: Writer,
    ) -> Self::Request;
    // The same request, if the event id that it gets is part of it.
    fn named(request: Self::Request, _: Writer) -> Self::Request {
        request
    }
    // The request that wrote this entry. With `changed` it may ask for
    // something else under the same name.
    fn again(fact: &Fact<Payload>, changed: bool) -> Self::Request;
    fn propose_by(tape: &Inputs, request: &Self::Request, by: Writer) -> Proposal;
    fn project(tape: &Inputs, local: Option<AuthorId>) -> Projection<Self::Row>;
    // An operation on an item that another entry creates.
    fn changes(fact: &Fact<Payload>) -> bool;
    // Only the creator of the item may make this change.
    fn creators_only(_: &Fact<Payload>) -> bool {
        false
    }
    // The Create that this entry needs. It can arrive after the entry.
    fn refers(fact: &Fact<Payload>) -> Option<Id> {
        if !Self::changes(fact) {
            return None;
        }
        let key = fact.item.as_ref()?;
        Some((key.0, personal::message(&key.2).unwrap()))
    }
    // The files that a new item brings along. The device must have them.
    fn brings(_: &Self::Request) -> Vec<AttachmentRef> {
        Vec::new()
    }
    // The files that each shown item names, in their order.
    fn names(_: &Inputs) -> BTreeMap<Key, Vec<AttachmentRef>> {
        BTreeMap::new()
    }
    // The place of an entry that the feature cannot read.
    fn damage(_: &[u8]) -> Option<i64> {
        None
    }
}

// The entries of one feature, among those of all the others.
pub fn of_feature(
    tape: &Inputs,
    label: FeatureLabel,
) -> impl Iterator<Item = (Id, &Key, &Payload)> {
    tape.winners().into_iter().filter_map(move |(&id, e)| {
        let key = e.item.as_ref()?;
        (key.1 == label).then_some((id, key, &e.value))
    })
}

// The entry that the row of an item names, if these entries make a row. A
// Create stands for its item. Without it, the first change does if the
// feature shows such an item. In a Slot, the last entry does.
pub fn primary<'a, F: Exchange>(
    entries: impl Iterator<Item = (i64, &'a Fact<Payload>)>,
) -> Option<MessageRef> {
    let mut entries: Vec<_> = entries.collect();
    entries.sort_by_key(|(stamp, e)| (*stamp, e.id.1));
    let create = |e: &Fact<Payload>| {
        let key = e.item.as_ref().unwrap();
        key.2 == personal::key((key.1, e.id.1))
    };
    let facts = || entries.iter().map(|(_, e)| *e);
    let found = facts().find(|e| create(e)).or_else(|| {
        if facts().any(|e| F::changes(e)) {
            facts().find(|e| F::SHOWS_WITHOUT_CREATE && !F::creators_only(e))
        } else {
            facts().next_back()
        }
    });
    found.map(|e| e.id.1)
}

fn samples<F: Generate>(tape: &Inputs) -> BTreeMap<Key, Vec<Sample>> {
    let mut groups = BTreeMap::<Key, Vec<Sample>>::new();
    for ((_, id), key, payload) in of_feature(tape, F::LABEL) {
        if F::damaged_at(payload).is_some() {
            continue;
        }
        let sample = F::sample(id, fixture_author(id.device), payload.clone());
        assert_eq!(sample.key(), key.2);
        groups.entry(key.clone()).or_default().push(sample);
    }
    groups
}

impl<F: Generate> Exchange for F {
    const NEVER: &'static [(&'static str, &'static str)] = F::NEVER;
    const COMMANDS: &'static [&'static str] = F::OPERATIONS;
    fn changes(fact: &Fact<Payload>) -> bool {
        let id = fact.id.1;
        if F::damaged_at(&fact.value).is_some() {
            return false;
        }
        let sample = F::sample(id, fixture_author(id.device), fact.value.clone());
        matches!(sample.aim, saved::Aim::On(..))
    }
    fn creators_only(fact: &Fact<Payload>) -> bool {
        let id = fact.id.1;
        let sample = F::sample(id, fixture_author(id.device), fact.value.clone());
        matches!(sample.aim, saved::Aim::On(_, saved::Who::Creator))
    }
    fn command(command: &Payload) -> &'static str {
        F::command_op(command)
    }
    const PAYLOADS: &'static [&'static str] = F::OPERATIONS;
    fn payload(payload: &[u8]) -> Option<&'static str> {
        let known = F::EXAMPLES.kind(payload).is_none();
        known.then(|| F::command_op(&payload.to_vec()))
    }
    fn choose(
        pick: Pick,
        chat: AudienceId,
        _: &[AudienceId],
        seen: &Inputs,
        by: Writer,
    ) -> GeneratedRequest {
        let id = by.id.unwrap();
        let items = samples::<F>(seen)
            .into_iter()
            .filter(|(key, group)| {
                let create = |s: &Sample| matches!(s.aim, saved::Aim::Create(_));
                key.0 == chat && (group.iter().any(create) || F::SHOWS_WITHOUT_CREATE)
            })
            .map(|(key, _)| personal::message(&key.2).unwrap());
        let value = F::choose(pick, id.device, items.collect());
        let request = GeneratedRequest {
            operation: F::command_op(&value),
            fact: Fact {
                id: (chat, id),
                item: None,
                value,
            },
            base: None,
        };
        Self::named(request, by)
    }
    fn named(mut request: GeneratedRequest, by: Writer) -> GeneratedRequest {
        let fact = &mut request.fact;
        fact.id.1 = by.id.unwrap();
        let sample = F::sample(fact.id.1, by.author, fact.value.clone());
        fact.item = Some(Key(fact.id.0, F::LABEL, sample.key().to_vec()));
        request
    }
    fn again(fact: &Fact<Payload>, _: bool) -> GeneratedRequest {
        let value = F::asked(&fact.value);
        GeneratedRequest {
            operation: F::command_op(&value),
            fact: Fact {
                value,
                ..fact.clone()
            },
            base: None,
        }
    }
    fn damage(payload: &[u8]) -> Option<i64> {
        F::damaged_at(payload)
    }
    fn propose_by(tape: &Inputs, req: &GeneratedRequest, by: Writer) -> Proposal {
        use saved::{Aim, Target, Who};
        let fact = &req.fact;
        let mut key = fact.item.clone().unwrap();
        let sample = F::sample(fact.id.1, by.author, fact.value.clone());
        let groups = samples::<F>(tape);
        let group = groups.get(&key).map_or(&[][..], Vec::as_slice);
        let create = group.iter().find(|s| matches!(s.aim, Aim::Create(_)));
        // The latest write that this one competes with sets the clock: what
        // only the creator may write, or the author's own of the same kind.
        let prior = group
            .iter()
            .filter(|s| match (&sample.aim, &s.aim) {
                (Aim::On(_, Who::Creator), Aim::Create(_)) => true,
                (Aim::On(_, Who::Creator), Aim::On(_, Who::Creator)) => {
                    create.is_some_and(|c| c.author == s.author)
                }
                (Aim::On(_, Who::Anyone), Aim::On(_, Who::Anyone))
                | (Aim::Slot(_), Aim::Slot(_)) => by.author == s.author,
                _ => false,
            })
            .map(|s| s.stamp)
            .max();
        let original = req.base.as_ref().and_then(|(n, _)| {
            tape.base(&key, *n)?;
            let before = samples::<F>(&tape.prefix(*n));
            let data = selected_value::<F>(before.get(&key)?)?;
            Some(fingerprint::<F>(F::place(&data), data))
        });
        let target = match sample.aim {
            Aim::Create(_) => {
                key.2.clear();
                Target::New
            }
            Aim::Slot(_) => Target::Slot,
            // Without the Create nobody knows who the creator is.
            Aim::On(_, who)
                if create.is_none()
                    && (who == Who::Creator || selected_value::<F>(group).is_none()) =>
            {
                Target::Missing
            }
            Aim::On(..) => Target::Item {
                creator: create.is_some_and(|c| c.author == by.author),
                deleted: false,
            },
        };
        let rule = if let Target::New = target
            && key.2.is_empty()
        {
            // Nothing in the same chat may be shown after a new item.
            let here = groups.iter().filter(|(k, _)| k.0 == key.0);
            let places = here.filter_map(|(_, g)| Some(F::place(&selected_value::<F>(g)?)));
            // What nobody can read is shown at its place as well.
            let damage = of_feature(tape, F::LABEL)
                .filter(|(_, k, _)| k.0 == key.0)
                .filter_map(|(_, _, payload)| F::damaged_at(payload));
            saved::Rule::Follow(saved::top(by.now, places.chain(damage)))
        } else {
            saved::Rule::Beat(prior)
        };
        let next = saved::stamp(by.now, rule);
        let stamp = next.unwrap_or(saved::MAX_STAMP);
        let value = F::stamped(&fact.value, stamp);
        let mut item = fact.item.clone();
        if F::damaged_at(&value).is_some() {
            item.as_mut().unwrap().2.clear();
        }
        Proposal {
            key,
            target,
            original,
            base: req.base,
            // This feature refuses nothing. The fold ignores the write of
            // another author.
            creator_only: false,
            allow_deleted: false,
            content: fact.value.clone(),
            write: Fact {
                item,
                value,
                ..fact.clone()
            },
            stamp,
            write_error: next.is_none().then_some(saved::Refusal::StampOverflow),
        }
    }
    fn project(tape: &Inputs, _: Option<AuthorId>) -> Projection<Payload> {
        let mut rows = Items::new();
        for (key, group) in samples::<F>(tape) {
            if let Some(value) = selected_value::<F>(&group) {
                rows.entry(key.0).or_default().push((key, value));
            }
        }
        for list in rows.values_mut() {
            list.sort_by_key(|(k, data)| (F::place(data), k.clone()));
        }
        Projection {
            rows,
            unread: BTreeMap::new(),
        }
    }
}

pub trait Registered: Exchange {
    fn kind(e: &Fact<Payload>) -> Kind;
    fn operations(tc: &TestCase, chat: AudienceId) -> Vec<InputStep<Self::Request>>;
    fn alternatives(chat: AudienceId, history: bool) -> Vec<Fact<Payload>>;
    fn propose(tape: &Inputs, request: &Self::Request) -> Proposal {
        Self::propose_by(tape, request, Writer::local())
    }
    const FIELDS: &'static [&'static str];
    fn changed(request: &Self::Request, field: &str) -> Option<Self::Request>;
    // Fixed encoded deliveries and literal portable rows, independent of
    // both the changing model and production fold.
    fn view_vector(chat: AudienceId) -> (u32, Vec<Fact<Payload>>, Rows<Self::Row>);
}

// Declare test features once. Storage must recognize them via the
// production registry; the model cannot supply the extracted item key.
macro_rules! probes {
    ($property:ident,$($arg:expr),+) => {
        $property::<probe::Counter>("Counter", $($arg),+);
        $property::<probe::Alone>("Alone", $($arg),+)
    };
}

// Check the type list against the composition root on every run.
macro_rules! builtin {
    ($each:ident) => {{
        assert_eq!(lalia_node::builtin_features().iter().map(|f|f.label).collect::<Vec<_>>(),[FeatureLabel::Chat,FeatureLabel::Personal]);
        $each!(Chat => ChatFeature, Personal => lalia_node::PersonalFeature,);
    }};
}
pub(crate) use {builtin, probes};
