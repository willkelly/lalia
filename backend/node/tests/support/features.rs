//! What each registered feature supplies to the generated histories, and
//! the model it is checked against. One device and several devices share it.
use super::model::{self as saved, Entry, History, Membership};
use super::personal;
use super::sql::{self, Action};
use super::submit::{self, common::*, profile::fixture_author};
use lalia_node::{ChatFeature, CommandRequest, FeatureDef, ItemStatus, NotShown, PersonalFeature};
use lalia_proto::chat::{AttachmentRef, AuthorId, MessageRef};
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use std::collections::{BTreeMap, BTreeSet};

#[path = "feature_chat.rs"]
pub mod chat;
#[path = "feature_notes.rs"]
pub mod notes;
#[path = "saved_probe.rs"]
pub mod probe;
#[path = "feature_personal.rs"]
pub mod settings;
#[path = "feature_folders.rs"]
pub mod shared;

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

/// Only the rank within a stamp changes. The writer and the entry keep their names.
#[derive(Clone, Copy)]
pub enum Order {
    Signed,
    Swap([MessageRef; 2]),
}

impl Order {
    pub fn rank(self, id: MessageRef) -> MessageRef {
        match self {
            Self::Swap([a, b]) if id == a => b,
            Self::Swap([a, b]) if id == b => a,
            Self::Signed | Self::Swap(_) => id,
        }
    }
}

// A generator supplies wire bytes and the independent meaning of each
// operation. The core owns selection, grouping, ordering and revisions.
#[derive(Clone)]
pub struct Sample {
    pub id: MessageRef,
    pub author: AuthorId,
    pub stamp: i64,
    pub aim: saved::Aim<Vec<u8>>,
    pub contribution: i64,
}

pub trait Generate: FeatureDef<Command = Payload, Refuse = std::convert::Infallible> {
    const OPERATIONS: &'static [&'static str];
    const RULES: &'static [CommandRule];
    fn variants(req: &GeneratedRequest) -> Vec<(&'static str, GeneratedRequest, bool)>;
    // The meaning of a payload, independent of the feature's own reading.
    fn sample(id: MessageRef, author: AuthorId, payload: Payload) -> Sample;
    // The next command of a device, among the items that it can see.
    fn choose(pick: Pick, writer: DeviceId, items: Vec<MessageRef>) -> Payload;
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
    selected_in::<F>(group, Order::Signed)
}

fn selected_in<'a, F: Generate>(
    group: impl IntoIterator<Item = &'a Sample>,
    order: Order,
) -> Option<Payload> {
    let selected: Vec<_> = saved::ordered(
        group
            .into_iter()
            .map(|e| ((e.stamp, order.rank(e.id)), (e.aim.clone(), e.author, e)))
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
    /// Why the core or the feature takes no such write: the last possible time
    /// is already taken, or the writer may not write this.
    pub write_error: Option<saved::Refusal>,
}

pub trait EncodeRequest: FeatureDef<Command: Send> {
    type Request: Clone;
    fn action(request: &Self::Request) -> Action;
    fn request(request: &Self::Request) -> CommandRequest<Self::Command>;
    fn base_mut(request: &mut Self::Request) -> &mut Option<saved::Base>;
    fn refusal(reason: Self::Refuse) -> saved::Refusal;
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

impl<F: Generate> EncodeRequest for F {
    type Request = GeneratedRequest;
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
}

// The device that writes. Each has its own clock, and the history names
// each event.
#[derive(Clone, Copy)]
pub struct Writer {
    pub author: AuthorId,
    pub now: i64,
    pub id: Option<MessageRef>,
    /// The highest count used before, if more than the history shows.
    pub last: i64,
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

/// A new item and a slot have no Create to refer to. A reply need not
/// name another message. A change always names the item it changes.
pub enum Reference {
    New,
    Slot,
    Reply,
    Change(Writers, Deleted),
}

#[derive(PartialEq)]
pub enum Writers {
    Anyone,
    Author,
    Device,
}

pub enum Deleted {
    Allow,
    Refuse,
    RefuseIf(fn(&Fact<Payload>) -> bool),
    Impossible(&'static str),
}

pub struct CommandRule {
    pub command: &'static str,
    pub reference: Reference,
    pub fields: &'static [&'static str],
}

pub const fn rule(
    command: &'static str,
    reference: Reference,
    fields: &'static [&'static str],
) -> CommandRule {
    CommandRule {
        command,
        reference,
        fields,
    }
}

fn change_target(target: &mut MessageRef) {
    target.event_id = if target.event_id == seed_event(99) {
        seed_event(98)
    } else {
        seed_event(99)
    };
}

/// What a device can learn from entries even if it cannot write any.
pub trait Reader: FeatureDef {
    type Row: Eq + std::fmt::Debug;
    fn wire_stamp(id: MessageRef, payload: &[u8]) -> Option<i64>;
    fn row(row: &sql::Item, members: &[(Id, Key, Membership)]) -> Self::Row;
    // Personal settings live in a room of their own. All else is shared.
    fn lives(personal: bool) -> bool {
        !personal
    }
    fn project(tape: &Inputs, local: Option<AuthorId>) -> Projection<Self::Row> {
        Self::project_in(tape, local, Order::Signed)
    }
    fn project_in(tape: &Inputs, local: Option<AuthorId>, order: Order) -> Projection<Self::Row>;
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
    // The files that each shown item names, in their order.
    fn names(_: &Inputs) -> BTreeMap<Key, Vec<AttachmentRef>> {
        BTreeMap::new()
    }
    // Why an entry has a row of its own instead of an item, and its place.
    fn own_row(_: &[u8]) -> Option<(NotShown, i64)> {
        None
    }
    // Only a later version of the app can write it.
    fn later(_: &[u8]) -> bool {
        false
    }
}

/// What a writer additionally supplies to histories over several devices.
pub trait Exchange: Reader + EncodeRequest {
    // Parts of the common coverage that this feature cannot reach: a name or
    // the start of one, and the reason. For a transition it is the start of
    // either state. All else must be reached.
    const NEVER: &'static [(&'static str, &'static str)];
    // Whether a command names the version of the item that the person saw.
    const NAMES_VERSION: bool = false;
    // Every kind of command. The history must send and deliver each one.
    const COMMANDS: &'static [&'static str];
    const RULES: &'static [CommandRule];
    fn command(command: &Self::Command) -> &'static str;
    // Whether devices of these two authors can ever change one item together.
    fn has_item_for(_authors: [AuthorId; 2]) -> bool {
        true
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
    /// The same command with other content, once for each declared field. A
    /// repeat must notice every one, except those that are marked as still the
    /// same command.
    fn others(req: &Self::Request) -> Vec<(&'static str, Self::Request, bool)>;
    fn propose_by(tape: &Inputs, request: &Self::Request, by: Writer) -> Proposal;
    // The cases of this write that the histories must reach, by their names.
    fn cases(_: &Inputs, _: &Fact<Payload>) -> Vec<&'static str> {
        Vec::new()
    }
    /// Reasons of its own for which the histories must see a refusal.
    const REASONS: &'static [&'static str] = &[];
    /// The one of them that also tells what this refused request asked.
    fn refused_as(_: &Inputs, _: &Self::Request) -> Option<&'static str> {
        None
    }
    // The files that an item names with this for the first time. The device
    // must have them.
    fn brings(_: &Inputs, _: &Self::Request) -> Vec<AttachmentRef> {
        Vec::new()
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
pub fn primary<'a, F: Reader>(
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
    const RULES: &'static [CommandRule] = F::RULES;
    fn others(req: &GeneratedRequest) -> Vec<(&'static str, GeneratedRequest, bool)> {
        F::variants(req)
    }
    fn command(command: &Payload) -> &'static str {
        F::command_op(command)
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
}

impl<F: Generate> Reader for F {
    type Row = Payload;
    fn wire_stamp(id: MessageRef, payload: &[u8]) -> Option<i64> {
        Some(F::sample(id, fixture_author(id.device), payload.to_vec()).stamp)
    }
    fn row(r: &sql::Item, _: &[(Id, Key, Membership)]) -> Payload {
        assert_eq!(r.status, ItemStatus::Shown);
        assert_eq!([r.place, r.stamp, r.time], [F::place(&r.data); 3]);
        r.data.clone()
    }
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
    fn own_row(payload: &[u8]) -> Option<(NotShown, i64)> {
        F::damaged_at(payload).map(|at| (NotShown::Damaged, at))
    }
    fn project_in(tape: &Inputs, _: Option<AuthorId>, order: Order) -> Projection<Payload> {
        let mut rows = Items::new();
        for (key, group) in samples::<F>(tape) {
            if let Some(value) = selected_in::<F>(&group, order) {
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
        assert_eq!(lalia_node::builtin_features().iter().map(|f|f.label).collect::<Vec<_>>(),[FeatureLabel::Chat,FeatureLabel::Folders,FeatureLabel::Notes,FeatureLabel::Personal]);
        $each!(Chat => ChatFeature, Folders => lalia_node::FoldersFeature, Notes => lalia_node::NotesFeature, Personal => lalia_node::PersonalFeature,);
    }};
}
pub(crate) use {builtin, probes};
