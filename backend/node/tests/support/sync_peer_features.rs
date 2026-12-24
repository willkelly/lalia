//! Every registered feature takes part in the history over several devices.
//! What a device writes, and what every other device must then show, come
//! from the adapters and models of the kit for one device.
use super::progress::Moves;
use super::{Peer, Room, SCOPES, files};
use hegel::{TestCase, generators as gs};
use lalia_contract::FeatureOps;
use lalia_contract::ItemStatus;
use lalia_core::{CoreConfig, FileRow};
use lalia_node::sync::Node;
use lalia_node::{
    ChatFeature, ChatStatus, CommandOutcome, CommandRefusal, CommandRequest, EventKey, FeatureDef,
    ItemRef, UnreadCount, WindowPage, WindowRow,
};
use lalia_proto::chat::{AttachmentRef, AuthorId, MessageRef};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[path = "features.rs"]
#[allow(dead_code)]
mod adapters;
#[path = "sync_peer_faulty.rs"]
pub mod faulty;
#[path = "sync_peer_later.rs"]
mod later;
#[path = "saved_model.rs"]
#[allow(dead_code)]
mod model;
#[path = "sync_peer_older.rs"]
mod older;
#[path = "personal_model.rs"]
#[allow(dead_code)]
pub mod personal;
#[path = "saved_sql.rs"]
#[allow(dead_code)]
mod sql;
#[path = "saved_submit.rs"]
#[allow(dead_code)]
mod submit;

pub use adapters::chat::{FILES, content, own_file};
use adapters::*;
pub use adapters::{Fact, Id, Key, Payload, Pick};
use submit::profile::fixture_author;

/// One signed entry, as its writer meant it.
#[derive(Clone)]
pub struct Written {
    pub stamp: i64,
    pub feature: &'static str,
    pub command: &'static str,
    pub fact: Fact<Payload>,
    /// Something higher waited in the chat, which was still preparing.
    pub early: bool,
    /// Its first version came back, and won, before the kit read it.
    pub overtaken: bool,
    /// Which cases of a clock at the end of time it was, of `CLOCKS`.
    pub clocks: Vec<&'static str>,
}

const CLOCKS: [&str; 4] = [
    "reply to a newer message",
    "reply beyond the limit",
    "another person at the end",
    "own clock back from the end",
];

/// What a device whose clock is right does next to entries ahead of it.
/// An import never looks at the places of others, so its parent counts for
/// nothing.
fn far_clocks(
    entries: &[sql::Entry],
    (new, native): (&sql::Entry, bool),
    now: i64,
) -> Vec<&'static str> {
    let end = |e: &sql::Entry| e.stamp.is_some_and(|stamp| stamp >= model::CEILING);
    let same =
        |e: &sql::Entry| (e.chat, e.feature) == (new.chat, new.feature) && e.item == new.item;
    let others = || {
        entries
            .iter()
            .filter(|e| e.nr < new.nr && !e.mark && same(e))
    };
    let parent = chat::parent(new).filter(|_| native);
    let answers = |ahead: std::ops::Range<i64>| {
        (entries.iter())
            .filter(|e| e.chat == new.chat && Some(e.id) == parent)
            .any(|e| e.stamp.is_some_and(|stamp| ahead.contains(&stamp)))
    };
    let limit = now.saturating_add(model::DAY);
    let found = [
        answers(now.saturating_add(1)..limit),
        answers(limit..i64::MAX),
        !end(new) && others().any(|e| end(e) && e.author != new.author),
        others().any(|e| end(e) && e.id.device == new.id.device && e.stamp < new.stamp),
    ];
    let cases = CLOCKS.into_iter().zip(found);
    let right = now < model::CEILING;
    cases
        .filter(|(_, met)| right && *met)
        .map(|(case, _)| case)
        .collect()
}

/// Records that wait at both ends of a Link until a command is saved.
pub struct Held {
    pub release: CancellationToken,
    /// The first version of the event that the command sends again, if the
    /// other end has it.
    pub first: Option<(AudienceId, EntryHash)>,
}

impl Held {
    async fn pass(self, node: &Arc<Node>) {
        self.release.cancel();
        let Some((a, first)) = self.first else { return };
        let mut progress = Moves::new([node]);
        while node.record(a, first).unwrap().is_none() {
            progress.changed().await;
        }
    }
}

/// What a device asks for to write a plain post.
pub fn post(id: Id, text: String) -> Fact<Payload> {
    let label = ChatFeature::LABEL;
    Fact {
        id,
        item: Some(Key(id.0, label, personal::key((label, id.1)))),
        value: lalia_proto::wire::encode(&submit::post(text, None)).unwrap(),
    }
}

/// The last count that this device has used in this chat.
pub fn last_count(node: &Node, a: AudienceId) -> i64 {
    let saved = sql::pages(node.observe_snapshot().unwrap(), 1000, None);
    let last = saved.last_counts.get(&(a, node.device_id()));
    last.copied().unwrap_or_default()
}

/// A post that brings the time of its writer. No other entry can move it.
/// `last` is the count that its device used before, and then the one it uses.
pub fn imported(id: Id, text: String, now: i64, last: &mut i64) -> Written {
    let stamp = model::stamp(now, model::Rule::Import(now)).unwrap();
    let mut fact = post(id, text);
    let mut payload =
        lalia_proto::wire::decode::<lalia_proto::chat::ChatPayload>(&fact.value).unwrap();
    if let lalia_proto::chat::ChatPayload::Post {
        posted_time_ms,
        sent_ms,
        count,
        ..
    } = &mut payload
    {
        (*posted_time_ms, *sent_ms) = (stamp, Some(now));
        let prev = std::mem::replace(last, model::reading(now).max(*last + 1));
        *count = Some(lalia_proto::chat::Count { now: *last, prev });
    }
    fact.value = lalia_proto::wire::encode(&payload).unwrap();
    Written {
        stamp,
        feature: "Chat",
        command: "post",
        fact,
        early: false,
        overtaken: false,
        clocks: Vec::new(),
    }
}

/// What a device asks for to change the text of a post.
pub fn edit(id: Id, target: MessageRef, text: String, posted_time_ms: i64) -> Fact<Payload> {
    let payload = lalia_proto::chat::ChatPayload::Edit {
        target,
        text,
        posted_time_ms,
        link_preview: None,
    };
    let label = ChatFeature::LABEL;
    Fact {
        id,
        item: Some(Key(id.0, label, personal::key((label, target)))),
        value: lalia_proto::wire::encode(&payload).unwrap(),
    }
}

/// What a device asks for to mark a writer as seen in a chat.
pub fn seen(id: Id, chat: AudienceId, seen: personal::Seen) -> Fact<Payload> {
    let setting = personal::Setting {
        chat,
        value: personal::Value::Read(seen.0, seen.1),
        stamp: 0,
    };
    settings::fact(id.0, id.1, setting)
}

/// It creates the item that it names, instead of changing another one.
pub fn makes_item(fact: &Fact<Payload>) -> bool {
    let id = fact.id.1;
    fact.item
        .as_ref()
        .is_some_and(|k| k.2 == personal::key((k.1, id)))
}

/// Each row that only one side has, or that is not the same on both.
fn differing<R: PartialEq + std::fmt::Debug>(
    actual: &[(Key, R)],
    expected: &[&(Key, R)],
) -> String {
    let actual: &[_] = &actual.iter().collect::<Vec<_>>();
    let find = |rows: &[&(Key, R)], key: &Key| rows.iter().position(|(k, _)| k == key);
    let keys: BTreeSet<_> = actual.iter().chain(expected).map(|(key, _)| key).collect();
    let mut text = String::new();
    for key in keys {
        let [a, e] = [actual, expected].map(|rows| find(rows, key));
        let [row, wanted] = [(actual, a), (expected, e)].map(|(rows, i)| i.map(|i| &rows[i].1));
        if a != e || row != wanted {
            text += &format!(
                "\n  {key:?}\n    expected at {e:?}: {wanted:?}\n    actual at {a:?}: {row:?}"
            );
        }
    }
    text
}

type Facts = BTreeMap<Id, Fact<Payload>>;

// The version of the app that a device runs.
pub struct Version {
    known: BTreeSet<FeatureLabel>,
    // Every value the clock of the device had.
    clocks: BTreeSet<i64>,
    fault: Option<faulty::Fault>,
}

impl Version {
    pub fn of(p: &Peer) -> Self {
        Self {
            known: p.core.features.iter().map(|f| f.label).collect(),
            clocks: p.clocks.clone(),
            fault: p.fault,
        }
    }
    // The rules of this version panic while they read this entry.
    fn unread(&self, e: &sql::Entry) -> bool {
        (self.fault).is_some_and(|fault| fault.unread(e.feature, &e.payload))
    }
}

// Kept for a later version, or not yet read again by it.
fn waits(e: &sql::Entry) -> bool {
    e.item.is_empty() && e.stamp.is_none()
}

// The local numbers on a device just before it learnt more features.
struct Before {
    highest: u64,
    // By entry, with whether the old version could read it.
    numbers: BTreeMap<Id, (u64, bool)>,
}

impl Before {
    fn of(saved: &sql::Saved, known: impl Fn(&sql::Entry) -> bool) -> Self {
        let entries = saved.entries.iter();
        Self {
            highest: entries.clone().map(|e| e.nr).max().unwrap_or_default(),
            numbers: entries
                .map(|e| ((e.chat, e.id), (e.nr, known(e))))
                .collect(),
        }
    }
}

// What one device has saved, in the order that it arrived there.
struct Device {
    own: DeviceId,
    saved: sql::Saved,
    tape: Inputs,
    // The entries that the rules of this version cannot read, and the items
    // that they cannot fold.
    unread: Vec<(AudienceId, FeatureLabel, u64)>,
    failed: BTreeMap<Key, (i64, u64)>,
}

impl Device {
    /// The highest count that this device has used in a chat.
    fn last(&self, a: AudienceId) -> i64 {
        self.saved
            .last_counts
            .get(&(a, self.own))
            .copied()
            .unwrap_or_default()
    }

    /// The entries that an app of this version only keeps. It cannot, for
    /// example, mark such a post as read.
    fn kept(&self, version: &Version) -> BTreeSet<Id> {
        let entries = self.saved.entries.iter();
        entries
            .filter(|e| !version.known.contains(&e.feature))
            .map(|e| (e.chat, e.id))
            .collect()
    }

    // `fresh` is the entry that the running command is about to add.
    fn read(node: &Node, version: &Version, kit: &Kit, fresh: Option<Id>) -> Self {
        let facts = &kit.facts;
        let snapshot = node.observe_snapshot().unwrap();
        let mut saved = sql::read(sql::pages(snapshot, 1000, None));
        saved.entries.sort_by_key(|e| e.nr);
        let chats = &saved.chats;
        let ready = |a| chats.get(&a).is_none_or(|c: &sql::Chat| c.next.is_none());
        let before = kit.before.get(&node.device_id());
        if before.is_none() {
            kit.check_numbers(&saved.entries);
        }
        let mut struck = Vec::new();
        let mut tape = Inputs::numbered(saved.entries.iter().map(|e| {
            let id = (e.chat, e.id);
            let fails = version.unread(e);
            // The time of a later operation can be readable without it.
            let later = facts.get(&id).is_some_and(|f| f.item.is_none());
            // The version before this one could not read it, and it is not yet
            // read again.
            let repaired =
                || before.is_some_and(|b| b.numbers.get(&id).is_some_and(|&(_, known)| !known));
            let unread = !fails && (waits(e) || (later || repaired()) && e.item.is_empty());
            // An entry that waited for its feature gets a new number when the
            // device can first read it. Nothing else changes a number here.
            if let Some(b) = before.filter(|_| !kit.sent_twice(id))
                && let Some(&(old, known)) = b.numbers.get(&id)
            {
                let kept = known || unread || fails;
                assert!(
                    if kept { e.nr == old } else { e.nr > b.highest },
                    "{id:?} moved from {old} to {}",
                    e.nr
                );
            }
            assert!(
                e.first == e.nr || e.first < e.nr && kit.sent_twice(id),
                "{id:?} moved from {} to {}, {:?} item={:?} stamp={:?} waits={unread} \
                 updated={} writing={fresh:?} of {:?}",
                e.first,
                e.nr,
                e.feature,
                e.item,
                e.stamp,
                before.is_some(),
                node.device_id()
            );
            assert!(!e.mark);
            // It is the clock at the arrival, whatever the signed time says.
            assert!(version.clocks.contains(&e.received));
            let author = fixture_author(e.id.device);
            assert_eq!(e.author, lalia_proto::wire::encode(&author).unwrap());
            let mut found = Fact {
                id,
                item: Some(Key(e.chat, e.feature, e.item.clone())),
                value: e.payload.clone(),
            };
            let shown = version.known.contains(&e.feature);
            if unread {
                // Kept for a later version, or not yet read again by it. If
                // that version cannot read it either, only its notice says so.
                let damaged = kit.damage(e.feature, &e.payload).is_some();
                let read = shown && ready(e.chat);
                assert!(later || !read || damaged, "unread entry {id:?}");
                if !damaged {
                    found.item = facts[&id].item.clone();
                }
            } else if fails {
                assert!(e.item.is_empty(), "read by rules that panic: {id:?}");
                found.item = facts[&id].item.clone();
                struck.push((e.chat, e.feature, e.nr));
            } else {
                assert!(shown, "read without its feature: {id:?}");
            }
            match facts.get(&id) {
                Some(fact) => {
                    let loser = || kit.losers.values().any(|w| w.fact == found);
                    assert!(
                        *fact == found || fresh == Some(id) || loser(),
                        "changed on the way: {fact:?} {found:?}"
                    );
                }
                None => assert_eq!(fresh, Some(id), "unknown entry"),
            }
            found.item = found.item.filter(|_| shown && !fails);
            (e.nr, found)
        }));
        for e in saved.entries.iter().filter(|e| e.first < e.nr) {
            let id = (e.chat, e.id);
            let mut losers = kit.losers.iter().filter(|(_, w)| w.fact.id == id);
            let Some((&hash, Written { fact: old, .. })) = losers.next() else {
                // The kit learns of the second version after its command.
                assert_eq!(kit.again, Some(id), "a version that nobody wrote");
                continue;
            };
            // A third version comes only after one of two is gone everywhere.
            assert!(losers.next().is_none());
            // Without it, the row could tell of a version from before that.
            assert!(node.record(e.chat, hash).unwrap().is_some());
            assert_eq!(old.item, facts[&id].item);
            let now = tape.winner(&id).unwrap().item.is_some();
            let item = old.item.clone().filter(|_| now);
            tape.earlier(
                e.first,
                Fact {
                    item,
                    ..old.clone()
                },
            );
        }
        let fault = version.fault;
        let failed = fault.map(|fault| fault.failed(&tape, &kit.stamps));
        Self {
            own: node.device_id(),
            saved,
            tape,
            unread: struck,
            failed: failed.unwrap_or_default(),
        }
    }
    fn ready(&self, a: AudienceId) -> bool {
        self.saved.chats.get(&a).is_none_or(|c| c.next.is_none())
    }
    // What a command in `a` can see of the entries that the device holds.
    // All of them count in a ready chat. One that still prepares has only
    // the items which it has read, and the others wait.
    fn seen(&self, a: AudienceId, tape: Inputs) -> Inputs {
        if self.ready(a) {
            return tape;
        }
        let (mut items, mut damaged) = (BTreeSet::new(), BTreeSet::new());
        for item in self.saved.items.iter().filter(|i| i.chat == a) {
            match item.damage() {
                Some((nr, _)) => damaged.insert(nr),
                None => items.insert(Key(a, item.feature, item.key.clone())),
            };
        }
        let numbers = tape.live_numbers();
        let waits = |id: &Id| {
            let item = tape.winner(id).unwrap().item.as_ref();
            id.0 == a && !item.is_some_and(|i| items.contains(i)) && !damaged.contains(&numbers[id])
        };
        tape.excluding(waits)
    }
}

// The new entry, and its command.
type Saved = (Written, Given);
type Later<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Clone, Copy)]
struct Place<'a> {
    node: &'a Arc<Node>,
    a: AudienceId,
    rooms: &'a [AudienceId],
    /// Where this device may write nothing, whatever arrives.
    shut: &'a [AudienceId],
    version: &'a Version,
    kit: &'a Kit,
    by: Writer,
    /// The core makes the event id. Its secret, if so.
    key: Option<&'a EventKey>,
}

/// A command that a device has committed, and the number of its entry then.
#[derive(Clone)]
struct Given {
    id: MessageRef,
    nr: u64,
    // The device had forgotten an earlier entry of this command.
    twice: bool,
    command: Rc<dyn Repeat>,
}

trait Repeat {
    fn repeat<'a>(&'a self, node: &'a Node) -> Later<'a, (MessageRef, u64, bool)>;
}

// The name of its action, and whether the core makes the event id from it.
struct Command<F: Exchange>(F::Request, EventId, bool);

impl<F: Exchange<Command: Send, Refuse: Send>> Command<F> {
    fn request(&self) -> CommandRequest<F::Command> {
        let mut request = F::request(&self.0);
        request.action_id = hex::encode(self.1.as_bytes());
        request.explicit_event_id = (!self.2).then_some(self.1);
        request
    }
}

impl<F: Exchange<Command: Send, Refuse: Send>> Repeat for Command<F> {
    fn repeat<'a>(&'a self, node: &'a Node) -> Later<'a, (MessageRef, u64, bool)> {
        Box::pin(async move {
            let answer = node.command::<F>(self.request()).await.unwrap();
            let CommandOutcome::Done {
                device,
                event_id,
                nr,
                replayed,
            } = answer
            else {
                panic!("refused what it has committed");
            };
            let id = MessageRef { device, event_id };
            (id, u64::try_from(nr).unwrap(), replayed)
        })
    }
}

/// What the kit knows about one device when its store is copied.
#[derive(Clone, Default)]
pub struct Copied {
    given: Vec<Given>,
    files: files::Asked,
}

impl Copied {
    /// The files are not in the copy. Those of the device are gone.
    pub fn lost_files(&mut self) {
        self.files.lost();
    }
}

/// Another device that writes after this one.
type Other<'a> = (Writer, &'a Version);

trait Feature {
    fn name(&self) -> &'static str;
    fn commands(&self) -> &'static [&'static str];
    fn lives(&self, personal: bool) -> bool;
    fn primary(&self, entries: &[(i64, &Fact<Payload>)]) -> Option<MessageRef>;
    fn refers(&self, fact: &Fact<Payload>) -> Option<Id>;
    fn ops(&self) -> FeatureOps;
    /// If this cell is not one that the feature can never reach.
    fn reaches(&self, cell: &str) -> bool;
    /// The files that each shown item names.
    fn names(&self, device: &Device) -> BTreeMap<Key, Vec<AttachmentRef>>;
    /// The files that this entry brought along.
    fn brought(&self, fact: &Fact<Payload>) -> Vec<AttachmentRef>;
    fn write<'a>(&'a self, pick: Pick, place: Place<'a>) -> Later<'a, Saved>;
    /// Ask for a drawn change of a Slot that the device must still refuse.
    fn early<'a>(&'a self, pick: Pick, place: Place<'a>) -> Later<'a, ()>;
    /// Give one command that the device must refuse, if there is any now, and
    /// name the reason.
    fn refused<'a>(&'a self, pick: Pick, place: Place<'a>) -> Later<'a, Option<String>>;
    /// The reasons that this feature must have met.
    fn reasons(&self) -> Vec<&'static str>;
    fn share<'a>(&'a self, pick: Pick, other: Other<'a>, place: Place<'a>) -> Later<'a, Saved>;
    /// The stamps that this device and another one can both give to their
    /// next change of the item.
    fn both(&self, item: &Key, other: Other<'_>, place: Place<'_>) -> BTreeSet<i64>;
    fn change<'a>(
        &'a self,
        pick: Pick,
        item: &'a Key,
        stamp: i64,
        place: Place<'a>,
    ) -> Later<'a, Saved>;
    /// Repeat the command of an entry that this device has forgotten. The
    /// device can refuse it, because what it refers to can be gone as well.
    fn again<'a>(
        &'a self,
        fact: &Fact<Payload>,
        changed: bool,
        place: Place<'a>,
    ) -> Later<'a, Option<Saved>>;
    /// Did the core make this event id?
    fn made(&self, id: Id) -> bool;
    /// The place of an entry that the feature cannot read.
    fn damage(&self, payload: &[u8]) -> Option<i64>;
    /// Ask for every change that must be refused on an item whose Create is
    /// not here. Then make one that is allowed, if there is one.
    fn orphan<'a>(&'a self, item: &'a Key, place: Place<'a>) -> Later<'a, Option<Written>>;
    fn window(&self, node: &Node, a: AudienceId) -> WindowPage;
    /// The rules of this device panic on the command of this entry.
    fn refuses<'a>(&'a self, fact: &Fact<Payload>, place: Place<'a>) -> Later<'a, ()>;
    fn check(
        &self,
        node: &Node,
        device: &Device,
        local: AuthorId,
        settled: &[AudienceId],
        orphans: &Orphans,
    ) -> Unread;
}

/// What a device has to write.
#[derive(Clone, Copy)]
pub enum Ask<'a> {
    /// The next drawn command.
    Any,
    /// The command of an entry that this device has forgotten. With the flag
    /// it asks for another text. The device can refuse either.
    Again(&'a Fact<Payload>, bool),
    /// A drawn command of this feature, on an item that another device can
    /// then change as well, so that both changes can get the same stamp.
    Shared(FeatureLabel, (DeviceId, i64), &'a Version),
    /// A drawn change of this item that gets this stamp.
    Change(&'a Key, i64),
    /// An entry of a later version of the app.
    Later(Pick),
}

// How often the row of an item was looked at while its Create was not here.
// Some of these rows came from a rebuild that read the item in several turns.
const PAGED: &str = "shown in turns";
// How often such an item refused a command: a change that only the creator
// may make, or any, because nothing here makes a row.
const NO_CREATOR: &str = "refused a change by the creator";
// Only changes by the creator are here, and nobody knows who that is.
const NO_ROW: &str = "refused a change by anyone, without a row";
const NOTHING: &str = "refused, without an entry or a row";
// The writer's own last change has the time of now, so the next goes above.
const AFTER_OWN: &str = "changed twice at one time";
type Orphans = RefCell<BTreeMap<(&'static str, &'static str), usize>>;

// Each row that can be unread, with its count, from what was written.
pub type Unread = BTreeMap<Key, personal::Counted>;

struct Of<F: DecodeRow> {
    name: &'static str,
    // The commands of the entries whose event id the core made, by that id,
    // with the names of their actions.
    made: RefCell<BTreeMap<Id, (EventId, F::Request)>>,
}

impl<F: DecodeRow> Of<F> {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            made: RefCell::default(),
        }
    }
}

impl<F: Exchange<Command: Send, Refuse: Send>> Of<F> {
    fn decide(
        tape: &Inputs,
        req: &F::Request,
        by: Writer,
        (readable, ready): (bool, bool),
    ) -> (model::Answer, (i64, Fact<Payload>)) {
        let p = F::propose_by(tape, req, by);
        let answer = model::Actions::default().command(
            p.key,
            F::action(req),
            p.base,
            p.content,
            |_| p.original,
            model::Conditions {
                readable,
                ready,
                target: p.target,
                creator_only: p.creator_only,
                allow_deleted: p.allow_deleted,
                highest: tape.nr(),
                write_error: p.write_error,
            },
        );
        (answer, (p.stamp, p.write))
    }

    // The next drawn commands that the device may give, with what they write.
    fn allowed<'a>(
        pick: Pick,
        seen: &'a Inputs,
        tape: &'a Inputs,
        (a, rooms): (AudienceId, &'a [AudienceId]),
        by: Writer,
    ) -> impl Iterator<Item = (F::Request, i64, Fact<Payload>)> + 'a {
        (0..128).filter_map(move |n| {
            let req = F::choose(Pick(pick.0.wrapping_add(n)), a, rooms, seen, by);
            let (answer, (stamp, write)) = Self::decide(tape, &req, by, (true, true));
            // What nobody can read is in no item.
            let read = F::damage(&write.value).is_none();
            (answer == model::Answer::Write && read).then_some((req, stamp, write))
        })
    }

    // The same, but only changes of this item. The others are hidden, so that
    // only this one is chosen.
    fn changes(
        pick: Pick,
        item: &Key,
        tape: &Inputs,
        at: (AudienceId, &[AudienceId]),
        by: Writer,
    ) -> Vec<(F::Request, i64)> {
        let others: BTreeSet<_> = of_feature(tape, F::LABEL)
            .filter(|(_, key, _)| *key != item)
            .map(|(id, ..)| id)
            .collect();
        let seen = tape.excluding(|id| others.contains(id));
        Self::allowed(pick, &seen, tape, at, by)
            .filter(|(.., w)| w.item.as_ref() == Some(item))
            .map(|(req, stamp, _)| (req, stamp))
            .collect()
    }

    // The stamps that a change of this item by either device can get.
    fn common(
        item: &Key,
        tape: &Inputs,
        kept: &BTreeSet<Id>,
        at: (AudienceId, &[AudienceId]),
        [by, other]: [Writer; 2],
    ) -> BTreeSet<i64> {
        let theirs = tape.excluding(|id| kept.contains(id));
        let [one, other] = [(by, tape), (other, &theirs)].map(|(by, tape)| {
            let changes = Self::changes(Pick(0), item, tape, at, by);
            changes.into_iter().map(|(_, stamp)| stamp).collect()
        });
        BTreeSet::intersection(&one, &other).copied().collect()
    }

    // Commands that the device must refuse now, by the reason, with their
    // chats. Nothing that arrives before the commit can make one right.
    fn wrong(
        pick: Pick,
        tape: &Inputs,
        place: Place<'_>,
    ) -> BTreeMap<String, (AudienceId, F::Request)> {
        let Place { a, rooms, by, .. } = place;
        // A post that nobody has.
        let mut ghost = tape.prefix(tape.nr());
        for &chat in rooms.iter().chain([&a]) {
            let event_id = submit::common::seed_event(u64::MAX);
            let name = MessageRef {
                event_id,
                ..by.id.unwrap()
            };
            ghost.accept(post((chat, name), String::new()));
        }
        // And an item of this feature that nobody has.
        let own = of_feature(tape, F::LABEL)
            .find(|((chat, id), key, _)| *chat == a && key.2 == personal::key((key.1, *id)));
        if let Some((_, _, value)) = own {
            let name = MessageRef {
                event_id: submit::common::seed_event(u64::MAX - 1),
                ..by.id.unwrap()
            };
            ghost.accept(Fact {
                id: (a, name),
                item: Some(Key(a, F::LABEL, personal::key((F::LABEL, name)))),
                value: value.clone(),
            });
        }
        let writers = tape.winners().into_keys().map(|(_, id)| id.device);
        let writers: Vec<_> = writers.collect();
        let mut wrong = BTreeMap::new();
        let mut rest = pick;
        if let Some(chat) = rest.of(place.shut) {
            let req = F::named(F::choose(rest, chat, rooms, tape, by), by);
            wrong.insert(format!("{:?}", model::Refusal::Denied), (chat, req));
        }
        for n in 0..8 {
            let pick = Pick(pick.0.wrapping_add(n));
            let mut rest = pick;
            // What another author could have done, at an earlier time.
            let then = rest.next(usize::try_from(tape.nr()).unwrap() + 1);
            let earlier = tape.prefix(u64::try_from(then).unwrap());
            let author = rest.of(&writers).map_or(by.author, fixture_author);
            let mut asked = vec![
                F::choose(pick, a, rooms, &earlier, Writer { author, ..by }),
                F::choose(pick, a, rooms, &ghost, by),
            ];
            // What the person saw of the item is not what the device showed.
            let right = F::choose(pick, a, rooms, tape, by);
            if F::propose_by(tape, &right, by).target != model::Target::New {
                for nr in [0, tape.nr(), tape.nr() + 1_000_000] {
                    let mut req = right.clone();
                    *F::base_mut(&mut req) = Some((nr, [0; 32]));
                    asked.push(req);
                }
            }
            for req in asked {
                let req = F::named(req, by);
                if let (model::Answer::Refuse(why), _) = Self::decide(tape, &req, by, (true, true))
                {
                    wrong.entry(format!("{why:?}")).or_insert((a, req));
                }
            }
        }
        wrong
    }

    // The network can add entries between the choice and the commit. The
    // number of the new entry says which ones the command has seen. Without
    // a new entry it returns the reason, or none if the entry came back.
    async fn send(
        &self,
        req: F::Request,
        before: &mut Device,
        place: Place<'_>,
    ) -> Result<Saved, Option<model::Refusal>> {
        let Place {
            node,
            a,
            version,
            kit,
            by,
            key,
            ..
        } = place;
        let name = by.id.unwrap();
        let given = Command::<F>(req.clone(), name.event_id, key.is_some());
        let request = given.request();
        let event_id = key.map_or(name.event_id, |key| {
            let identity = lalia_node::command_identity::<F>(key, &request);
            identity.unwrap_or_else(|_| panic!("no identity")).0
        });
        let id = (a, MessageRef { event_id, ..name });
        let by = Writer {
            id: Some(id.1),
            last: before.last(a),
            ..by
        };
        let req = F::named(req, by);
        let command = F::command(&request.command);
        let files = F::brings(&req);
        let drafts = files::choose(node, a, F::LABEL, &files).await;
        let native = F::requested_time_ms(&request.command).is_none();
        let unread = Some(a).filter(|&chat| !before.ready(chat));
        let action = request.action_id.clone();
        let outcome = node.command::<F>(request).await.unwrap();
        let held = kit.held.borrow_mut().take();
        if let Some(held) = held {
            held.pass(node).await;
        }
        let after = Device::read(node, version, kit, Some(id));
        // Only a step of this history can make a chat ready.
        assert!(unread.is_none_or(|chat| !after.ready(chat)));
        let open = (!place.shut.contains(&a), unread.is_none());
        let answer = |seen: &Inputs| Self::decide(seen, &req, by, open);
        let then = |n| after.tape.prefix(n);
        match outcome {
            CommandOutcome::Done {
                device,
                event_id,
                nr,
                replayed,
            } => {
                assert_eq!((device, event_id), (id.1.device, id.1.event_id));
                let nr = u64::try_from(nr).unwrap();
                if replayed {
                    // It came back, maybe since `before`. The id alone tells
                    // that it is the same command, because the device forgot
                    // having run it.
                    assert!(self.made(id));
                    assert_eq!(after.tape.live_numbers()[&id], nr);
                    let known = before.tape.live_numbers();
                    assert!(known.get(&id).is_none_or(|&old| old == nr));
                    assert!(before.tape.nr() <= after.tape.nr());
                    for number in drafts {
                        node.remove_draft_file(number).await.unwrap();
                    }
                    return Err(None);
                }
                let (_, (all, _)) = answer(&then(nr - 1));
                let (answer, fact) = answer(&after.seen(a, then(nr - 1)));
                assert_eq!(answer, model::Answer::Write);
                let mut entries = after.saved.entries.iter();
                let entry = entries.find(|e| (e.chat, e.id) == id).unwrap();
                let saved = after.tape.winner(&id).unwrap();
                let (stamp, fact) = fact;
                let overtaken = entry.nr != nr;
                if !overtaken {
                    assert!(
                        *saved == fact,
                        "{} {command}: {saved:?} {fact:?}",
                        self.name
                    );
                    // What nobody can read is saved with its place.
                    let place = F::damage(&fact.value).unwrap_or(stamp);
                    assert_eq!(entry.stamp, Some(place));
                } else {
                    // The first version came back after the commit, and wins.
                    assert_eq!(kit.again, Some(id));
                    assert!(entry.nr > nr);
                    assert_eq!(entry.first == nr, saved.item == fact.item);
                    assert!(*saved == kit.facts[&id]);
                }
                if key.is_some() {
                    let command = (name.event_id, req);
                    self.made.borrow_mut().insert(id, command);
                }
                let written = Written {
                    clocks: far_clocks(&after.saved.entries, (entry, native), by.now),
                    stamp,
                    feature: self.name,
                    command,
                    early: stamp < all,
                    overtaken,
                    fact,
                };
                let given = Given {
                    id: id.1,
                    nr,
                    twice: false,
                    command: Rc::new(given),
                };
                Ok((written, given))
            }
            CommandOutcome::Refused(why) => {
                let known = before.tape.winner(&id).is_some();
                let conflict = matches!(why, CommandRefusal::Conflict(_));
                if known || conflict && after.tape.winner(&id).is_some() {
                    // It came back. The device knows the entry but not its
                    // command. The caller has chosen the id, so another
                    // command can have it as well.
                    assert!(key.is_none());
                    assert!(conflict, "{why:?}");
                    for number in drafts {
                        node.remove_draft_file(number).await.unwrap();
                    }
                    return Err(None);
                }
                // It can also come back after a refusal for another reason.
                if let CommandRefusal::NotOpenYet { done, total } = &why {
                    let chat = unread.expect("refused in a chat that is ready");
                    assert_eq!((*done, *total), before.saved.chats[&chat].progress);
                }
                for number in drafts {
                    node.remove_draft_file(number).await.unwrap();
                }
                let mut sent = after.saved.sent.keys();
                assert!(!sent.any(|(chat, _, name)| *chat == a && *name == action));
                let why = submit::refused(why, F::refusal);
                let mut held = (before.tape.nr()..=after.tape.nr()).map(then);
                let Some(held) = held.find(|held| answer(held).0 == model::Answer::Refuse(why))
                else {
                    panic!("{} {command}: unexpected {why:?}", self.name);
                };
                if F::SHOWS_WITHOUT_CREATE && why == model::Refusal::Missing {
                    let item = F::propose_by(&held, &req, by).key;
                    let rows = F::project(&held, None).rows;
                    let row = rows.values().flatten().any(|(key, _)| *key == item);
                    let mut entries = held.winners().into_values();
                    let here = entries.any(|e| e.item.as_ref() == Some(&item));
                    let anyone = !F::propose_by(&held, &req, by).creator_only;
                    let cell = match (row, here, anyone) {
                        (true, ..) => NO_CREATOR,
                        (false, true, true) => NO_ROW,
                        (false, ..) => NOTHING,
                    };
                    let mut orphans = kit.seen.orphans.borrow_mut();
                    *orphans.entry((self.name, cell)).or_default() += 1;
                }
                *before = after;
                Err(Some(why))
            }
        }
    }
}

impl<F: Exchange<Command: Send, Refuse: Send>> Feature for Of<F> {
    fn name(&self) -> &'static str {
        self.name
    }
    fn commands(&self) -> &'static [&'static str] {
        F::COMMANDS
    }
    fn lives(&self, personal: bool) -> bool {
        F::lives(personal)
    }
    fn primary(&self, entries: &[(i64, &Fact<Payload>)]) -> Option<MessageRef> {
        primary::<F>(entries.iter().copied())
    }
    fn refers(&self, fact: &Fact<Payload>) -> Option<Id> {
        F::refers(fact)
    }
    fn ops(&self) -> FeatureOps {
        FeatureOps::of::<F>()
    }
    fn names(&self, device: &Device) -> BTreeMap<Key, Vec<AttachmentRef>> {
        F::names(&device.tape)
    }
    fn brought(&self, fact: &Fact<Payload>) -> Vec<AttachmentRef> {
        F::brings(&F::again(fact, false))
    }
    fn reaches(&self, cell: &str) -> bool {
        F::NEVER.iter().all(|(never, _)| *never != cell)
    }

    fn write<'a>(&'a self, mut pick: Pick, place: Place<'a>) -> Later<'a, Saved> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            // The device can also refuse. The simplest write must then work.
            for _ in 0..2 {
                let req = F::choose(pick, a, rooms, &before.tape, by);
                if let Ok(saved) = self.send(req, &mut before, place).await {
                    return saved;
                }
                pick = Pick(0);
            }
            panic!("{}: the simplest write was refused", self.name)
        })
    }
    fn early<'a>(&'a self, pick: Pick, place: Place<'a>) -> Later<'a, ()> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            let req = (0..128)
                .map(|n| F::choose(Pick(pick.0.wrapping_add(n)), a, rooms, &before.tape, by))
                .find(|req| F::propose_by(&before.tape, req, by).target == model::Target::Slot)
                .unwrap();
            let saved = self.send(req, &mut before, place).await;
            assert!(saved.is_err(), "{}: wrote in an unread chat", self.name);
        })
    }
    fn refused<'a>(&'a self, mut pick: Pick, place: Place<'a>) -> Later<'a, Option<String>> {
        Box::pin(async move {
            let mut before = Device::read(place.node, place.version, place.kit, None);
            let wrong = Self::wrong(pick, &before.tape, place);
            let (why, (a, req)) = pick.of(&wrong.into_iter().collect::<Vec<_>>())?;
            let saved = self.send(req, &mut before, Place { a, ..place }).await;
            let Err(said) = saved else {
                panic!("{}: wrote in spite of {why}", self.name)
            };
            said.map(|why| format!("{why:?}"))
        })
    }
    fn reasons(&self) -> Vec<&'static str> {
        let all = [
            ("command:access", "Denied"),
            ("command:creator", "NotCreator"),
            ("command:deleted", "Deleted"),
            ("command:missing", "Missing"),
            ("command:base", "BaseGone"),
            ("command:fingerprint", "Fingerprint"),
            ("command:future", "Future"),
        ];
        let never = |cell| F::NEVER.iter().any(|(name, _)| *name == cell);
        let all = all.into_iter().filter(|&(cell, _)| !never(cell));
        all.map(|(_, why)| why).collect()
    }
    fn again<'a>(
        &'a self,
        fact: &Fact<Payload>,
        changed: bool,
        place: Place<'a>,
    ) -> Later<'a, Option<Saved>> {
        // Another text under the same action would be another command, with
        // an id of its own. Repeat the one that the device forgot.
        let made = self.made.borrow().get(&fact.id).cloned();
        let (req, name) = match made {
            Some((name, req)) => (req, Some(name)),
            None => (F::again(fact, changed), None),
        };
        Box::pin(async move {
            let id = place.by.id.map(|id| MessageRef {
                event_id: name.unwrap_or(id.event_id),
                ..id
            });
            let place = Place {
                by: Writer { id, ..place.by },
                key: place.key.filter(|_| name.is_some()),
                ..place
            };
            let mut before = Device::read(place.node, place.version, place.kit, None);
            self.send(req, &mut before, place).await.ok()
        })
    }
    fn damage(&self, payload: &[u8]) -> Option<i64> {
        F::damage(payload)
    }
    fn made(&self, id: Id) -> bool {
        self.made.borrow().contains_key(&id)
    }
    fn share<'a>(&'a self, pick: Pick, other: Other<'a>, place: Place<'a>) -> Later<'a, Saved> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            let tape = &before.tape;
            let (other, version) = other;
            let kept = before.kept(version);
            let found = Self::allowed(pick, tape, tape, (a, rooms), by).find(|(.., write)| {
                let mut then = tape.prefix(tape.nr());
                then.accept(write.clone());
                let next = [by, other].map(|by| Writer {
                    id: by.id.map(|id| MessageRef {
                        event_id: submit::common::seed_event(u64::MAX),
                        ..id
                    }),
                    ..by
                });
                let item = write.item.as_ref().unwrap();
                !Self::common(item, &then, &kept, (a, rooms), next).is_empty()
            });
            let (req, ..) =
                found.unwrap_or_else(|| panic!("{}: no item for two devices", self.name));
            self.send(req, &mut before, place).await.unwrap()
        })
    }
    fn both(&self, item: &Key, (other, version): Other<'_>, place: Place<'_>) -> BTreeSet<i64> {
        let Place { a, rooms, by, .. } = place;
        let device = Device::read(place.node, place.version, place.kit, None);
        let kept = device.kept(version);
        Self::common(item, &device.tape, &kept, (a, rooms), [by, other])
    }
    fn change<'a>(
        &'a self,
        pick: Pick,
        item: &'a Key,
        stamp: i64,
        place: Place<'a>,
    ) -> Later<'a, Saved> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            let changes = Self::changes(pick, item, &before.tape, (a, rooms), by);
            let found = changes.into_iter().find(|(_, at)| *at == stamp);
            let (req, _) = found.unwrap_or_else(|| panic!("{}: no change of {item:?}", self.name));
            self.send(req, &mut before, place).await.unwrap()
        })
    }
    fn orphan<'a>(&'a self, item: &'a Key, place: Place<'a>) -> Later<'a, Option<Written>> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            let others: BTreeSet<_> = of_feature(&before.tape, F::LABEL)
                .filter(|(_, key, _)| *key != item)
                .map(|(id, ..)| id)
                .collect();
            let seen = before.tape.excluding(|id| others.contains(id));
            let missing = model::Target::Missing;
            let tape = before.tape.prefix(before.tape.nr());
            let find = |refused: bool, creator: bool| {
                (0..128)
                    .map(|n| F::choose(Pick(n), a, rooms, &seen, by))
                    .find(|req| {
                        let p = F::propose_by(&tape, req, by);
                        p.key == *item
                            && (p.target == missing) == refused
                            && p.creator_only == creator
                    })
            };
            // Not every feature has such a change.
            for creator in [true, false] {
                if let Some(req) = find(true, creator) {
                    let saved = self.send(req, &mut before, place).await;
                    assert!(saved.is_err(), "{}: wrote without a Create", self.name);
                }
            }
            let req = find(false, false)?;
            let (written, ..) = self.send(req, &mut before, place).await.ok()?;
            Some(written)
        })
    }
    fn window(&self, node: &Node, a: AudienceId) -> WindowPage {
        node.window::<F>(a, None, 50).unwrap()
    }
    fn refuses<'a>(&'a self, fact: &Fact<Payload>, place: Place<'a>) -> Later<'a, ()> {
        let name = place.by.id.unwrap().event_id;
        let request = Command::<F>(F::again(fact, false), name, false).request();
        Box::pin(async move {
            let answer = place.node.command::<F>(request).await.unwrap();
            assert!(
                matches!(answer, CommandOutcome::Refused(CommandRefusal::Failed)),
                "{}: wrote what this device cannot show: {answer:?}",
                self.name
            );
        })
    }

    fn check(
        &self,
        node: &Node,
        device: &Device,
        local: AuthorId,
        settled: &[AudienceId],
        orphans: &Orphans,
    ) -> Unread {
        let Device {
            saved,
            tape,
            unread: struck,
            failed,
            ..
        } = device;
        let members: Vec<_> = tape
            .memberships()
            .into_iter()
            .map(|((id, key), m)| (*id, key.clone(), m))
            .collect();
        let numbers = tape.live_numbers();
        let mut damaged = BTreeMap::<AudienceId, Vec<(u64, i64)>>::new();
        for (id, _, payload) in of_feature(tape, F::LABEL) {
            if let Some(place) = F::damage(payload) {
                damaged.entry(id.0).or_default().push((numbers[&id], place));
            }
        }
        damaged.values_mut().for_each(|rows| rows.sort_unstable());
        let row = |item: &sql::Item| {
            let key = Key(item.chat, F::LABEL, item.key.clone());
            (key, F::row(item, &members))
        };
        let expected = F::project(tape, Some(local));
        let mut stored_unread = Unread::new();
        for &a in saved.chats.keys().filter(|a| device.ready(**a)) {
            let items = || {
                let of = |i: &&sql::Item| i.chat == a && i.feature == F::LABEL;
                saved.items.iter().filter(of)
            };
            let failing = items().filter(|i| i.status == ItemStatus::Failed);
            let failing: Vec<_> = failing.filter_map(sql::Item::damage).collect();
            let (mut ours, mut places): (Vec<_>, Vec<_>) = failing.into_iter().unzip();
            ours.sort_unstable();
            let unreadable = struck.iter().filter(|(c, l, _)| (*c, *l) == (a, F::LABEL));
            let mut unreadable: Vec<_> = unreadable.map(|(.., nr)| *nr).collect();
            unreadable.sort_unstable();
            assert_eq!(ours, unreadable, "{} unread in {a:?}", self.name);
            // Nobody could read the time, so the public hour is the place.
            places.retain(|place| place.rem_euclid(3_600_000) != 0);
            assert!(places.is_empty(), "{} placed at {places:?}", self.name);
            let damage = items().filter(|i| i.status == ItemStatus::Damaged);
            let mut found: Vec<_> = damage.filter_map(sql::Item::damage).collect();
            found.sort_unstable();
            let wanted = damaged.get(&a).map_or(&[][..], Vec::as_slice);
            assert_eq!(found, wanted, "{} damage in {a:?}", self.name);
            let here = failed.iter().filter(|(k, _)| (k.0, k.1) == (a, F::LABEL));
            let here = here.map(|(k, at)| (k.clone(), *at)).collect();
            let healthy = faulty::split(items().filter(|i| i.damage().is_none()), &here);
            let stored: Vec<_> = healthy.into_iter().map(row).collect();
            let rows = expected.rows.get(&a).map_or(&[][..], Vec::as_slice);
            let rows = rows.iter().filter(|(k, _)| !failed.contains_key(k));
            let rows: Vec<_> = rows.collect();
            assert!(
                stored.iter().eq(rows.iter().copied()),
                "{} rows differ on {:?} in {a:?}:{}",
                self.name,
                node.device_id(),
                differing(&stored, &rows)
            );
            let counted = items().filter(|i| i.unread > 0);
            stored_unread.extend(counted.map(|i| (row(i).0, (i.unread, i.count.unwrap()))));
        }
        let mut unread = expected.unread;
        unread.retain(|key, _| device.ready(key.0) && !failed.contains_key(key));
        assert_eq!(stored_unread, unread, "{}: can be unread", self.name);
        let winners = tape.winners();
        let mut groups = BTreeMap::<&Key, Vec<_>>::new();
        for e in saved.entries.iter().filter(|e| e.feature == F::LABEL) {
            let fact = winners[&(e.chat, e.id)];
            if let (Some(stamp), Some(key)) = (e.stamp, &fact.item)
                && device.ready(e.chat)
            {
                groups.entry(key).or_default().push((stamp, fact));
            }
        }
        // Items whose Create is not here, and what becomes of them.
        for group in groups.values() {
            let mut changes = group.iter().map(|(_, fact)| *fact);
            if changes.all(|fact| F::changes(fact)) {
                let shown = primary::<F>(group.iter().copied()).is_some();
                let cell = if shown { "shown" } else { "waiting" };
                *orphans.borrow_mut().entry((self.name, cell)).or_default() += 1;
            }
        }
        if settled.is_empty() {
            return unread;
        }
        let named = |a, key: &[u8]| {
            let group = &groups[&Key(a, F::LABEL, key.to_vec())];
            primary::<F>(group.iter().copied()).unwrap()
        };
        for &a in settled {
            let bound = saved.items.len().max(1);
            let page = submit::pages(bound, 50, |cursor, limit| {
                let page = node.window::<F>(a, cursor, limit).unwrap();
                assert!(!page.has_more || page.rows.len() == limit);
                page
            });
            assert!(matches!(page.status, ChatStatus::Ready { .. }));
            for row in &page.rows {
                let WindowRow::Item {
                    item_key,
                    author,
                    entry,
                    ..
                } = row
                else {
                    continue;
                };
                let id = named(a, item_key);
                let wanted = (
                    Some(fixture_author(id.device)),
                    Some((id.device, id.event_id)),
                );
                assert_eq!((*author, *entry), wanted, "{} {item_key:?}", self.name);
            }
            sql::window_rows(a, F::LABEL, &saved.items, page.rows, |item| {
                let id = named(a, &item.key);
                saved
                    .sent
                    .iter()
                    .find_map(|((c, _, action), ((sent, _), _))| {
                        (*c == a && *sent == id).then_some(action.as_str())
                    })
            });
        }
        unread
    }
}

fn registered() -> Vec<Box<dyn Feature>> {
    fn add<F: Exchange<Command: Send, Refuse: Send>>(
        name: &'static str,
        all: &mut Vec<Box<dyn Feature>>,
    ) {
        all.push(Box::new(Of::<F>::new(name)));
    }
    let mut all = Vec::<Box<dyn Feature>>::new();
    macro_rules! each {
        ($($label:ident => $feature:ty,)+) => { $(
            all.push(Box::new(Of::<$feature>::new(stringify!($label))));
        )+ };
    }
    builtin!(each);
    probes!(add, &mut all);
    all
}

/// The first page of the feature of this item, in its chat.
pub fn first_page(node: &Node, item: &Key) -> WindowPage {
    let all = registered();
    let feature = all.iter().find(|f| f.ops().label == item.1).unwrap();
    feature.window(node, item.0)
}

/// What the store of every device in these histories can show.
pub fn ops() -> Vec<FeatureOps> {
    registered().iter().map(|f| f.ops()).collect()
}

#[derive(Clone, Copy, Debug, Default)]
struct Count {
    written: usize,
    // Of the entries that another device received.
    received: usize,
    // The entry refers to an item.
    refers: usize,
    // Another device created that item.
    foreign: usize,
    // The entry arrived before the item that it refers to.
    early: usize,
}

impl Kit {
    /// What a device may do and may not on an item whose Create is not here.
    /// Each write has an event of its own, `n` below the last one.
    pub async fn orphan(&mut self, p: &Peer, rooms: &[AudienceId], item: &Key, n: u64) {
        let version = Version::of(p);
        let device = p.node.device_id();
        let place = Place {
            key: None,
            node: &p.node,
            a: item.0,
            rooms,
            shut: &[],
            version: &version,
            kit: self,
            by: Writer {
                author: fixture_author(device),
                now: p.now,
                id: Some(MessageRef {
                    device,
                    event_id: submit::common::seed_event(u64::MAX - n),
                }),
                last: 0,
            },
        };
        let feature = self.features.iter().find(|f| f.ops().label == item.1);
        let feature = feature.unwrap();
        let name = feature.name();
        if let Some(written) = feature.orphan(item, place).await {
            if written.stamp > p.now {
                let mut orphans = self.seen.orphans.borrow_mut();
                *orphans.entry((name, AFTER_OWN)).or_default() += 1;
            }
            self.record(&written);
        }
    }
}

/// How often each command of each feature took part.
#[derive(Default)]
pub struct Seen {
    commands: BTreeMap<(&'static str, &'static str), Count>,
    // Entries that a store without the feature kept and passed on.
    older: BTreeMap<&'static str, usize>,
    // Entries that arrived next to one of another device, on the same item
    // and with the same stamp.
    ties: BTreeMap<&'static str, usize>,
    // Changes of a Slot that a device refused, because it still had to read
    // its entries again.
    unread: BTreeMap<&'static str, usize>,
    // Drawn commands that a device refused, by feature and reason.
    refused: BTreeMap<(&'static str, String), usize>,
    orphans: Orphans,
    // Entries kept by a running device, and how many of them came from one
    // device and went on to another.
    kept: usize,
    relayed: usize,
    // New items below others that waited in a chat which still prepared,
    // and the next ones there, above everything once it was ready.
    pub early: usize,
    pub above: usize,
    pub overtaken: usize,
    clocks: BTreeMap<&'static str, usize>,
    // Imports from a clock that was ahead, and commands that a restored
    // device repeated after their entries had come back.
    pub ahead: usize,
    pub replayed: usize,
    // Received entries that the feature cannot read, with only a public
    // hour and with a time of their own.
    pub damaged: [usize; 2],
    // Commands given again to a device that knew them. Of some, the device
    // had forgotten the first entry and written a second one.
    pub repeated: usize,
    pub repeated_twice: usize,
    // Rows that said why the disk refused a file.
    pub refused_files: usize,
    // Files that a device could not read just once when another one asked.
    pub unread_files: usize,
    // The same again. Then it waits before it looks.
    pub unread_waits: usize,
    // Files that a linked device has, asked for by one that reads none of
    // their chats.
    pub withheld_files: usize,
    // Files that a small limit or a full disk had driven out at the end, and
    // files that waited for room or found none.
    pub given_up_files: usize,
    pub making_room: usize,
    pub no_room: usize,
    // Files that came to a linked device in a chat of both, asked for after
    // the last message with them was deleted or the bytes were given up.
    pub unnamed_files: usize,
    // Files of a chat that this device may not read any more.
    pub barred_files: usize,
    // Files that came through another chat, that were lost between two
    // starts, that waited at a start, and that waited until this device sent
    // them itself.
    pub files_elsewhere: usize,
    pub lost_files: usize,
    pub wanted_at_start: usize,
    pub wanted_and_sent: usize,
    // Reads of a page that did not show all that was here by then.
    pub old_pages: usize,
}

impl Seen {
    pub fn add(&mut self, other: &Self) {
        for (key, n) in &other.commands {
            let sum = self.commands.entry(*key).or_default();
            sum.written += n.written;
            sum.received += n.received;
            sum.refers += n.refers;
            sum.foreign += n.foreign;
            sum.early += n.early;
        }
        for (name, n) in &other.older {
            *self.older.entry(name).or_default() += n;
        }
        for (name, n) in &other.ties {
            *self.ties.entry(name).or_default() += n;
        }
        for (name, n) in &other.unread {
            *self.unread.entry(name).or_default() += n;
        }
        for (cell, n) in &other.refused {
            *self.refused.entry(cell.clone()).or_default() += n;
        }
        for (cell, n) in other.orphans.borrow().iter() {
            *self.orphans.get_mut().entry(*cell).or_default() += n;
        }
        self.kept += other.kept;
        self.relayed += other.relayed;
        self.early += other.early;
        self.above += other.above;
        self.overtaken += other.overtaken;
        for (case, n) in &other.clocks {
            *self.clocks.entry(case).or_default() += n;
        }
        self.ahead += other.ahead;
        self.replayed += other.replayed;
        for (sum, n) in self.damaged.iter_mut().zip(other.damaged) {
            *sum += n;
        }
        self.repeated += other.repeated;
        self.repeated_twice += other.repeated_twice;
        self.refused_files += other.refused_files;
        self.unread_files += other.unread_files;
        self.unread_waits += other.unread_waits;
        self.given_up_files += other.given_up_files;
        self.making_room += other.making_room;
        self.no_room += other.no_room;
        self.withheld_files += other.withheld_files;
        self.unnamed_files += other.unnamed_files;
        self.barred_files += other.barred_files;
        self.files_elsewhere += other.files_elsewhere;
        self.lost_files += other.lost_files;
        self.wanted_at_start += other.wanted_at_start;
        self.wanted_and_sent += other.wanted_and_sent;
        self.old_pages += other.old_pages;
    }
    pub fn check(&self) {
        for (key, n) in &self.commands {
            eprintln!("peer-feature {key:?} {n:?}");
        }
        eprintln!("peer-tie {:?}", self.ties);
        eprintln!("peer-unread {:?}", self.unread);
        eprintln!("peer-refused {:?}", self.refused);
        eprintln!("peer-without-create {:?}", self.orphans.borrow());
        eprintln!(
            "peer-repeat {} twice={} old pages={}",
            self.repeated, self.repeated_twice, self.old_pages
        );
        eprintln!(
            "peer-room given up={} making={} none={}",
            self.given_up_files, self.making_room, self.no_room
        );
        eprintln!(
            "peer-files refused={} unread={} waits={} withheld={} unnamed={} barred={} elsewhere={} lost={} wanted at start={} and sent={}",
            self.refused_files,
            self.unread_files,
            self.unread_waits,
            self.withheld_files,
            self.unnamed_files,
            self.barred_files,
            self.files_elsewhere,
            self.lost_files,
            self.wanted_at_start,
            self.wanted_and_sent
        );
        eprintln!(
            "peer-older {:?} kept={} relayed={} early={} above={}",
            self.older, self.kept, self.relayed, self.early, self.above
        );
        eprintln!(
            "peer-ids ahead={} replayed={} overtaken={} damaged={:?}",
            self.ahead, self.replayed, self.overtaken, self.damaged
        );
        eprintln!("peer-clocks {:?}", self.clocks);
        let missing = self.missing();
        assert!(
            missing.is_empty(),
            "the histories never reached {missing:?}"
        );
    }

    /// Nothing that a feature can write may be missing from the histories.
    pub fn missing(&self) -> BTreeSet<String> {
        let mut cells = vec![
            ("kept".to_owned(), self.kept),
            ("relayed".to_owned(), self.relayed),
            ("early".to_owned(), self.early),
            ("above".to_owned(), self.above),
            ("overtaken".to_owned(), self.overtaken),
            ("ahead".to_owned(), self.ahead),
            ("replayed".to_owned(), self.replayed),
            ("damaged, only an hour".to_owned(), self.damaged[0]),
            ("damaged, with a time".to_owned(), self.damaged[1]),
            ("repeated".to_owned(), self.repeated),
            ("repeated twice".to_owned(), self.repeated_twice),
            ("refused file".to_owned(), self.refused_files),
            ("unread file".to_owned(), self.unread_files),
            ("unread file waits".to_owned(), self.unread_waits),
            ("file given up".to_owned(), self.given_up_files),
            ("making room".to_owned(), self.making_room),
            ("no room".to_owned(), self.no_room),
            ("withheld file".to_owned(), self.withheld_files),
            ("file of a deleted message".to_owned(), self.unnamed_files),
            ("barred file".to_owned(), self.barred_files),
            ("file elsewhere".to_owned(), self.files_elsewhere),
            ("lost files".to_owned(), self.lost_files),
            ("file wanted at the start".to_owned(), self.wanted_at_start),
            ("file wanted, then sent".to_owned(), self.wanted_and_sent),
            ("read an old page".to_owned(), self.old_pages),
        ];
        for case in CLOCKS {
            let n = self.clocks.get(case).copied().unwrap_or_default();
            cells.push((case.to_owned(), n));
        }
        for key in later::ALL {
            let n = self.commands.get(&key).map_or(0, |n| n.received);
            cells.push((format!("{} {} received", key.0, key.1), n));
        }
        for f in registered() {
            let name = f.name();
            for (cell, all) in [("older", &self.older), ("tie", &self.ties)] {
                let n = all.get(name).copied().unwrap_or_default();
                cells.push((format!("{name} {cell}"), n));
            }
            // Personal has no Creates.
            if !f.lives(true) {
                // A change that only the creator may make waits everywhere.
                let waits: &[_] = match f.ops().shows_without_create {
                    _ if !f.reaches("fold:waiting") => &[],
                    true => &["waiting", NO_CREATOR, NO_ROW],
                    false => &["waiting"],
                };
                let shown = ["shown", PAGED, AFTER_OWN].into_iter();
                let shown = shown.filter(|_| f.ops().shows_without_create);
                for cell in waits.iter().copied().chain(shown) {
                    let n = self.orphans.borrow().get(&(name, cell)).copied();
                    cells.push((format!("{name} {cell} without Create"), n.unwrap_or(0)));
                }
            }
            if f.reaches("fold:slot") {
                let n = self.unread.get(name).copied().unwrap_or_default();
                cells.push((format!("{name} unread"), n));
            }
            for why in f.reasons() {
                let n = self.refused.get(&(name, why.to_owned()));
                cells.push((format!("{name} {why}"), n.copied().unwrap_or_default()));
            }
            for &command in f.commands() {
                let n = self.commands.get(&(name, command));
                let n = n.copied().unwrap_or_default();
                cells.push((format!("{name} {command} received"), n.received));
                if n.refers > 0 {
                    cells.push((format!("{name} {command} foreign"), n.foreign));
                    cells.push((format!("{name} {command} early"), n.early));
                }
            }
        }
        let missing = cells.into_iter().filter(|(_, n)| *n == 0);
        missing.map(|(cell, _)| cell).collect()
    }
}

/// The part of a history that belongs to the features.
pub struct Kit {
    features: Vec<Box<dyn Feature>>,
    // Drawn before the history starts. With none, each write is a new post.
    picks: Vec<Pick>,
    // Which of these writes let the core make the event id.
    made: Vec<bool>,
    facts: Facts,
    stamps: BTreeMap<Id, i64>,
    // Selects the device and the feature that it lacks.
    older: Pick,
    // That device, and how many more times it restarts without them.
    outdated: Option<(usize, usize)>,
    before: BTreeMap<DeviceId, Before>,
    // The commands that each device has committed, in their order.
    given: BTreeMap<u8, Vec<Given>>,
    // Of two entries with one event, the one that must lose everywhere.
    losers: BTreeMap<EntryHash, Written>,
    // The event of each such pair so far. The winner can get a new number.
    contests: Vec<Id>,
    /// What each device has asked for and sent itself.
    pub files: BTreeMap<u8, files::Asked>,
    pub ways: RefCell<files::Ways>,
    /// The device and the file that meet a full disk at the end.
    pub refused: Pick,
    // The event that a device sends again while others have its first
    // version. That one can come back before the kit knows the second.
    again: Option<Id>,
    pub held: RefCell<Option<Held>>,
    pub seen: Seen,
}

impl Default for Kit {
    fn default() -> Self {
        Self {
            features: registered(),
            picks: vec![Pick(0)],
            made: vec![false],
            facts: Facts::new(),
            stamps: BTreeMap::new(),
            older: Pick(0),
            outdated: None,
            before: BTreeMap::new(),
            given: BTreeMap::new(),
            losers: BTreeMap::new(),
            contests: Vec::new(),
            files: BTreeMap::new(),
            ways: RefCell::default(),
            refused: Pick(0),
            again: None,
            held: RefCell::default(),
            seen: Seen::default(),
        }
    }
}

impl Kit {
    pub fn draw(&mut self, tc: &TestCase) {
        self.older = Pick(tc.draw(gs::integers()));
        self.refused = Pick(tc.draw(gs::integers()));
        self.picks = (0..64).map(|_| Pick(tc.draw(gs::integers()))).collect();
        self.made = (0..64).map(|_| tc.draw(gs::booleans())).collect();
    }

    /// Does the core make the event id of the next drawn write?
    pub fn makes_next(&self) -> bool {
        self.made[self.facts.len() % self.made.len()]
    }

    // The place of an entry that its feature cannot read.
    fn damage(&self, label: FeatureLabel, payload: &[u8]) -> Option<i64> {
        let feature = self.features.iter().find(|f| f.ops().label == label);
        feature.unwrap().damage(payload)
    }

    /// Did the core make this event id?
    pub fn made(&self, id: Id) -> bool {
        self.features.iter().any(|f| f.made(id))
    }

    /// Mostly let one of the first two devices start without the test
    /// features. The history must then restart that empty device.
    pub fn outdate(&mut self, peers: &mut [Peer]) -> Option<usize> {
        let i = self.older.next(3);
        // Often long enough for a third device to join in the meantime.
        let restarts = self.older.next(8);
        let p = peers.get_mut(i)?;
        p.core.features = lalia_node::builtin_features();
        self.outdated = Some((i, restarts + 1));
        Some(i)
    }

    // Mostly so few entries at a time that one item takes several turns.
    fn chunk(&self) -> usize {
        [1, 2, 3, lalia_core::REBUILD_CHUNK_SIZE][Pick(self.older.0).next(4)]
    }

    /// A device that still has the older version must now learn the rest.
    pub fn update(&mut self) -> Option<usize> {
        let (i, restarts) = self.outdated.as_mut()?;
        *restarts = 0;
        Some(*i)
    }

    /// What this device runs after its next restart.
    pub fn next_version(&mut self, p: &Peer, devices: usize) -> CoreConfig {
        let mut core = p.core.clone();
        match &mut self.outdated {
            Some((i, restarts)) if usize::from(p.seed) == *i + 1 => {
                if *restarts > 0 {
                    *restarts -= 1;
                    return core;
                }
            }
            _ => return core,
        }
        self.outdated = None;
        core.features = ops();
        core.view_version += 1;
        core.chunk_size = self.chunk();
        let version = Version::of(p);
        let saved = self.learns(p, &version);
        let known = |label| version.known.contains(&label);
        for e in saved.entries.iter().filter(|e| !known(e.feature)) {
            self.seen.kept += 1;
            // The first device has the only Link to each of the others.
            let relayed = p.seed == 1 && devices == 3 && e.id.device != p.node.device_id();
            self.seen.relayed += usize::from(relayed);
        }
        core
    }

    // The next version of this device reads what this one could not.
    fn learns(&mut self, p: &Peer, version: &Version) -> sql::Saved {
        let saved = Device::read(&p.node, version, self, None).saved;
        let before = Before::of(&saved, |e| {
            version.known.contains(&e.feature) && !version.unread(e)
        });
        self.before.insert(p.node.device_id(), before);
        saved
    }

    pub fn ready(&self, p: &Peer, a: AudienceId) -> bool {
        Device::read(&p.node, &Version::of(p), self, None).ready(a)
    }

    /// This device has just learnt more, and reads its entries again. A change
    /// of a Slot must come after the last one, which it may not have read yet.
    pub async fn early(&mut self, p: &Peer, a: AudienceId, rooms: &[AudienceId], id: MessageRef) {
        if self.ready(p, a) {
            return;
        }
        let version = Version::of(p);
        let home = !rooms.contains(&a);
        let place = Place {
            key: None,
            node: &p.node,
            a,
            rooms,
            shut: &[],
            version: &version,
            kit: self,
            by: Writer {
                author: fixture_author(id.device),
                now: p.now,
                id: Some(id),
                last: 0,
            },
        };
        let mut names = Vec::new();
        for f in self
            .features
            .iter()
            .filter(|f| f.lives(home) && f.reaches("fold:slot"))
        {
            f.early(self.picks[0], place).await;
            names.push(f.name());
        }
        for name in names {
            *self.seen.unread.entry(name).or_default() += 1;
        }
    }

    /// The features that both devices know, in a room of one of these kinds.
    pub fn common(&self, [p, q]: [&Peer; 2], home: bool) -> Vec<FeatureLabel> {
        let [p, q] = [p, q].map(|p| Version::of(p).known);
        let known = |label| p.contains(&label) && q.contains(&label);
        let all = self.features.iter().filter(|f| f.lives(home));
        all.map(|f| f.ops().label).filter(|l| known(*l)).collect()
    }

    /// A stamp that both devices can give to their next change of this item.
    pub fn tie(
        &self,
        [p, q]: [&Peer; 2],
        rooms: &[AudienceId],
        item: &Key,
        event_id: EventId,
        mut pick: Pick,
    ) -> i64 {
        let [by, other] = [p, q].map(|p| {
            let device = p.node.device_id();
            Writer {
                author: fixture_author(device),
                now: p.now,
                id: Some(MessageRef { device, event_id }),
                last: 0,
            }
        });
        let [version, others] = [p, q].map(Version::of);
        let place = Place {
            key: None,
            node: &p.node,
            a: item.0,
            rooms,
            shut: &[],
            version: &version,
            kit: self,
            by,
        };
        let feature = self.features.iter().find(|f| f.ops().label == item.1);
        let stamps = feature.unwrap().both(item, (other, &others), place);
        pick.of(&stamps.into_iter().collect::<Vec<_>>()).unwrap()
    }

    /// Let one device write one entry in `a`. It can refuse only what it is
    /// asked again. The entry has the given event, or with `made` one that the
    /// core makes from the command.
    pub async fn write(
        &mut self,
        p: &Peer,
        a: AudienceId,
        rooms: &[AudienceId],
        id: MessageRef,
        ask: Ask<'_>,
        made: bool,
    ) -> Option<Written> {
        let mut pick = self.picks[self.facts.len() % self.picks.len()];
        let waiting = || {
            let rows = p.node.file_table().unwrap().into_iter();
            rows.filter(|row| row.bytes == lalia_core::Bytes::Wanted)
                .count()
        };
        let waited = waiting();
        let home = !rooms.contains(&a);
        if let Ask::Later(pick) = ask {
            return Some(self.later(pick, p, (a, id), home).await);
        }
        let version = Version::of(p);
        let able: Vec<_> = (self.features.iter())
            .filter(|f| f.lives(home) && version.known.contains(&f.ops().label))
            .collect();
        let key = submit::event_key(p.seed);
        // No newer head may open one of these before the commit. A head that
        // changes `guest` or `barred` could: `guest` is set only in sync_share,
        // `barred` only in the live phase, and neither writes through here.
        let shut: Vec<_> = (SCOPES.into_iter())
            .filter(|&r| !p.model.writes(r, p.seed))
            // Another membership record can still open a DM.
            .filter(|&r| !r.dm() || p.model.departed(r, p.seed))
            .map(Room::a)
            .collect();
        let writer = |device, now| Writer {
            author: fixture_author(device),
            now,
            id: Some(MessageRef { device, ..id }),
            last: 0,
        };
        let place = Place {
            node: &p.node,
            a,
            rooms,
            shut: &shut,
            version: &version,
            kit: self,
            by: writer(id.device, p.now),
            key: (made || matches!(ask, Ask::Again(..))).then_some(&key),
        };
        let of = |label| able.iter().find(|f| f.ops().label == label);
        let mut refused = None;
        let (written, given) = match ask {
            Ask::Any => {
                let feature = able[pick.next(able.len())];
                // What was held back belongs to the write.
                if self.held.borrow().is_none() {
                    let why = feature.refused(pick, place).await;
                    refused = why.map(|why| (feature.name(), why));
                }
                feature.write(pick, place).await
            }
            Ask::Again(fact, changed) => {
                // Only the later version could repeat its own operation.
                let feature = of(fact.item.as_ref()?.1)?;
                feature.again(fact, changed, place).await?
            }
            Ask::Shared(label, (device, now), version) => {
                let other = (writer(device, now), version);
                of(label).unwrap().share(pick, other, place).await
            }
            Ask::Change(item, stamp) => {
                let feature = of(item.1).unwrap();
                feature.change(pick, item, stamp, place).await
            }
            Ask::Later(_) => unreachable!("written above"),
        };
        if let Some(cell) = refused {
            *self.seen.refused.entry(cell).or_default() += 1;
        }
        self.seen.early += usize::from(written.early);
        self.seen.overtaken += usize::from(written.overtaken);
        for &case in &written.clocks {
            *self.seen.clocks.entry(case).or_default() += 1;
        }
        self.seen.ahead += usize::from(chat::from_ahead(&written.fact, p.now));
        self.given.entry(p.seed).or_default().push(given);
        let asked = self.files.entry(p.seed).or_default();
        if asked.sent(written.fact.item.clone().unwrap(), written.fact.id) {
            self.seen.wanted_and_sent += usize::from(waiting() < waited);
            let item = written.fact.item.as_ref().unwrap();
            let files = of(item.1).map_or_else(Vec::new, |f| f.brought(&written.fact));
            self.ways.get_mut().sent(p.seed, item.0, &files);
        }
        // Of two entries with one event, the caller knows the winner.
        if !self.facts.contains_key(&written.fact.id) {
            self.record(&written);
        }
        Some(written)
    }

    /// What this device must sign when it writes this plain post now.
    pub fn next_post(&self, p: &Peer, id: Id, text: String) -> Written {
        let device = Device::read(&p.node, &Version::of(p), self, None);
        let request = ChatFeature::again(&post(id, text), false);
        let by = Writer {
            author: fixture_author(id.1.device),
            now: p.now,
            id: Some(id.1),
            last: device.last(id.0),
        };
        let seen = device.seen(id.0, device.tape.prefix(device.tape.nr()));
        let fact = ChatFeature::propose_by(&seen, &request, by).write;
        Written {
            stamp: ChatFeature::wire_stamp(id.1, &fact.value).unwrap(),
            feature: "Chat",
            command: "post",
            fact,
            early: false,
            overtaken: false,
            clocks: Vec::new(),
        }
    }

    pub fn record(&mut self, w: &Written) {
        let count = self
            .seen
            .commands
            .entry((w.feature, w.command))
            .or_default();
        count.written += 1;
        assert!(self.stamps.insert(w.fact.id, w.stamp).is_none());
        assert!(self.facts.insert(w.fact.id, w.fact.clone()).is_none());
    }

    /// A device counts its entries up. Only the later winner of two entries
    /// with one event gets another number here, and then the unused numbers
    /// are where such events first were.
    fn check_numbers(&self, entries: &[sql::Entry]) {
        let used: BTreeSet<_> = entries.iter().map(|e| e.nr).collect();
        let last = used.last().copied().unwrap_or(0);
        let unused: BTreeSet<_> = (1..=last).filter(|nr| !used.contains(nr)).collect();
        let moved: Vec<_> = entries.iter().filter(|e| e.first != e.nr).collect();
        let first: BTreeSet<_> = moved.iter().map(|e| e.first).collect();
        assert_eq!(first.len(), moved.len());
        // An event moves at most once. While others have one version of it, its
        // writer sends no third one.
        assert_eq!(first, unused);
    }

    fn sent_twice(&self, id: Id) -> bool {
        self.contests.iter().chain(&self.again).any(|&c| c == id)
    }

    /// The next command sends this event a second time. Then `None`.
    pub fn sends_again(&mut self, id: Option<Id>) {
        self.again = id;
    }

    pub fn loses(&self, hash: EntryHash) -> bool {
        self.losers.contains_key(&hash)
    }

    /// Two signed entries have the event of `w`, which wins.
    pub fn contest(&mut self, w: &Written, loser: (EntryHash, Written)) {
        self.stamps.insert(w.fact.id, w.stamp);
        self.facts.insert(w.fact.id, w.fact.clone());
        assert!(self.losers.insert(loser.0, loser.1).is_none());
        self.contests.push(w.fact.id);
    }

    /// Only `kept` is left of two entries with one event. If it had lost, it
    /// is what the event means now.
    pub fn uncontest(&mut self, gone: EntryHash, kept: EntryHash) -> Option<Written> {
        self.losers.remove(&gone);
        let w = self.losers.remove(&kept)?;
        self.stamps.insert(w.fact.id, w.stamp);
        self.facts.insert(w.fact.id, w.fact.clone());
        Some(w)
    }

    /// Nobody has this entry any more.
    pub fn forget(&mut self, id: Id) {
        assert!(self.facts.remove(&id).is_some());
        self.stamps.remove(&id);
    }

    pub fn copied(&self, seed: u8) -> Copied {
        Copied {
            given: self.given.get(&seed).cloned().unwrap_or_default(),
            files: self.files.get(&seed).cloned().unwrap_or_default(),
        }
    }

    /// Give a device a command again that it has committed, the nth last one.
    /// It must name the entry of the first time.
    pub async fn repeat(&mut self, p: &Peer, n: usize) {
        let given = self.given.get(&p.seed).map_or(&[][..], Vec::as_slice);
        if given.is_empty() {
            return;
        }
        let last = &given[given.len() - 1 - n % given.len()];
        let answer = last.command.repeat(&p.node).await;
        assert_eq!(answer, (last.id, last.nr, true));
        self.seen.repeated += 1;
        self.seen.repeated_twice += usize::from(last.twice);
    }

    /// The last command of this device had an entry before, now forgotten.
    pub fn given_twice(&mut self, seed: u8) {
        let given = self.given.get_mut(&seed).and_then(|all| all.last_mut());
        given.unwrap().twice = true;
    }

    /// An older store is back.
    pub fn put_back(&mut self, p: &Peer, copy: Copied) {
        let (seed, own) = (p.seed, p.node.device_id());
        if self.before.contains_key(&own) {
            // What it forgot comes back with other numbers. What it learnt
            // to read since the copy, it must learn again.
            let snapshot = p.node.observe_snapshot().unwrap();
            let saved = sql::read(sql::pages(snapshot, 1000, None));
            self.before.insert(own, Before::of(&saved, |e| !waits(e)));
        }
        self.given.insert(seed, copy.given);
        let before = self.files.insert(seed, copy.files);
        let files = self.files.entry(seed).or_default();
        files.keep_let_go(before.unwrap_or_default());
        self.ways.get_mut().returned(seed, files);
    }

    /// The first page of every feature that this device knows.
    pub fn pages(&self, p: &Peer, a: AudienceId) -> BTreeMap<FeatureLabel, WindowPage> {
        (self.features.iter().map(|f| (f, f.ops().label)))
            .filter(|(_, label)| p.core.features.iter().any(|f| f.label == *label))
            .map(|(f, label)| (label, f.window(&p.node, a)))
            .collect()
    }

    /// The places of each feature in `a` that this device holds, read or not,
    /// and one of its new items there.
    pub fn places(
        &self,
        p: &Peer,
        a: AudienceId,
    ) -> BTreeMap<FeatureLabel, (Vec<i64>, Option<Id>)> {
        let snap = p.node.observe_snapshot().unwrap();
        let mut items = BTreeMap::<_, Vec<_>>::new();
        for (device, event_id) in snap.accepted_ids(a, 1000).unwrap() {
            let id = (a, MessageRef { device, event_id });
            let fact = &self.facts[&id];
            if let Some(key) = &fact.item {
                let damage = self.damage(key.1, &fact.value);
                // Each entry that nobody can read has a place of its own.
                let one = items.entry((key, damage.map(|_| id))).or_default();
                one.push((damage.unwrap_or(self.stamps[&id]), fact));
            }
        }
        let mut all = BTreeMap::<_, (Vec<_>, Option<_>)>::new();
        for ((key, _), entries) in items {
            // The entry that the row names also places it.
            let feature = self.features.iter().find(|f| f.ops().label == key.1);
            let Some(name) = feature.unwrap().primary(&entries) else {
                continue;
            };
            let (place, _) = entries.iter().find(|(_, e)| e.id.1 == name).unwrap();
            let (places, create) = all.entry(key.1).or_default();
            places.push(*place);
            let made = personal::message(&key.2).filter(|m| *m == name);
            *create = create.or(made.map(|m| (a, m)));
        }
        all
    }

    /// The same new item once more, under another name.
    pub fn copy(&self, of: Id, id: Id) -> Fact<Payload> {
        let Fact { item, value, .. } = self.facts[&of].clone();
        let Key(a, label, _) = item.unwrap();
        Fact {
            id,
            item: Some(Key(a, label, personal::key((label, id.1)))),
            value,
        }
    }

    /// The item whose tick is about this entry, if there is one now. A
    /// change can come back before the Create that it names. `counting` are the
    /// versions of contested events that count here now.
    pub fn stands_for(&self, p: &Peer, id: Id, counting: &BTreeSet<EntryHash>) -> Option<Key> {
        let item = self.facts[&id].item.as_ref()?;
        let feature = self.features.iter().find(|f| f.ops().label == item.1);
        // Nobody can read it.
        if item.2.is_empty() {
            return None;
        }
        if !p.core.features.iter().any(|f| f.label == item.1) {
            return None;
        }
        let snap = p.node.observe_snapshot().unwrap();
        let held = snap.accepted_ids(id.0, 1000).unwrap();
        let entries: Vec<_> = held
            .into_iter()
            .map(|(device, event_id)| (id.0, MessageRef { device, event_id }))
            .map(|other| {
                let mut losers = counting.iter().filter_map(|hash| self.losers.get(hash));
                match losers.find(|w| w.fact.id == other) {
                    Some(w) => (w.stamp, &w.fact),
                    None => (self.stamps[&other], &self.facts[&other]),
                }
            })
            .filter(|(_, fact)| fact.item.as_ref() == Some(item))
            .collect();
        (feature?.primary(&entries)? == id.1).then(|| item.clone())
    }

    pub fn payload(&self, id: Id) -> Vec<u8> {
        self.facts[&id].value.clone()
    }

    pub fn is_post(&self, id: Id) -> bool {
        let label = ChatFeature::LABEL;
        self.facts[&id].item == Some(Key(id.0, label, personal::key((label, id.1))))
    }

    /// Compare what this device shows with the model of each feature.
    pub fn check(&self, p: &Peer, home: AudienceId, settled: &[AudienceId]) {
        let version = Version::of(p);
        let rows = p.node.file_table().unwrap();
        let device = Device::read(&p.node, &version, self, None);
        self.check_files(p, &device, &rows);
        assert!(
            device
                .saved
                .items
                .iter()
                .all(|i| version.known.contains(&i.feature))
        );
        let local = fixture_author(p.node.device_id());
        let mut unread = Unread::new();
        for f in self
            .features
            .iter()
            .filter(|f| version.known.contains(&f.ops().label))
        {
            unread.extend(f.check(&p.node, &device, local, settled, &self.seen.orphans));
        }
        let winners = device.tape.winners();
        for &a in settled {
            assert!(device.ready(a));
            // The rows must come from all that was written, not only from
            // what this device happens to have.
            let saved = winners.values().filter(|e| e.id.0 == a);
            let written = self.facts.values().filter(|e| e.id.0 == a);
            assert!(
                saved
                    .map(|e| (e.id, &e.value))
                    .eq(written.map(|e| (e.id, &e.value))),
                "{:?} does not have what was written in {a:?}",
                p.node.device_id()
            );
        }
        // A device that lost access to its settings stops applying them.
        let trust = p.node.trust().unwrap();
        if !device.ready(home) {
            assert!(settled.is_empty());
            // Without the marks every message would look unread.
            let state = |a| p.node.chat_state(a).unwrap();
            let shown = device.saved.chats.keys().map(|&a| (a, state(a).1));
            let shown: Vec<_> = shown.collect();
            if !matches!(state(home).0, ChatStatus::Ready { .. }) {
                let known = |(_, n): &&_| matches!(n, UnreadCount::Known(_));
                assert_eq!(shown.iter().find(known), None, "unread without marks");
            }
            return;
        }
        let mut settings = if trust.rights(p.node.device_id(), home).reads {
            settings::effects(&device.tape, home)
        } else {
            sql::Settings::default()
        };
        // A setting that this device cannot fold has no effect here.
        for Key(_, label, slot) in device.failed.keys() {
            if *label == FeatureLabel::Personal {
                let alert = |chat: &AudienceId| [b"alert/", &chat.as_bytes()[..]].concat();
                settings.alerts.retain(|chat, _| alert(chat) != *slot);
            }
        }
        assert_eq!(device.saved.settings, settings);
        // Both come from what was written and what the person looked at.
        let marks = &settings.marks;
        let mut wrong = String::new();
        for &a in settled {
            let of_chat = || unread.iter().filter(|(k, _)| k.0 == a);
            let open = |k: &Key, n| personal::unread(marks, a, &k.2, n);
            let count = of_chat().filter(|(k, n)| open(k, **n)).count() as u64;
            let expected = UnreadCount::Known(count.min(p.core.unread_limit.into()));
            let (_, actual) = p.node.chat_state(a).unwrap();
            if actual == expected {
                continue;
            }
            wrong += &format!("\n{a:?}: expected {expected:?}, actual {actual:?}");
            for (k, n) in of_chat() {
                let mark = marks.get(&(a, settings::writer(k)));
                let open = open(k, *n);
                wrong += &format!("\n  {k:?} count {} mark {mark:?} unread {open}", n.1);
            }
        }
        assert!(wrong.is_empty(), "unread on device {}:{wrong}", p.seed);
    }

    /// The person looks at a chat from its first row down to one of its rows.
    /// Gives the marks that this is worth.
    pub fn look(
        &self,
        p: &Peer,
        a: AudienceId,
        arrival: i64,
        held: &Unread,
        mut row: Pick,
    ) -> Vec<personal::Seen> {
        let version = Version::of(p);
        if !version.known.contains(&ChatFeature::LABEL) {
            return vec![];
        }
        let device = Device::read(&p.node, &version, self, None);
        let own = fixture_author(p.node.device_id());
        let mut shown = ChatFeature::project(&device.tape, Some(own));
        let rows = shown.rows.remove(&a).unwrap_or_default();
        if rows.is_empty() {
            return vec![];
        }
        let end = rows.len() - 1 - row.next(rows.len());
        let viewed: BTreeSet<_> = rows[..=end].iter().map(|(key, _)| key).collect();
        let items = shown.unread.iter();
        let items = items.filter(|(key, _)| key.0 == a && !device.failed.contains_key(key));
        let items = items.map(|(key, counted)| {
            let viewed = held.get(key) == Some(counted) && viewed.contains(key);
            (settings::writer(key), counted.1, viewed)
        });
        let items: Vec<_> = items.collect();
        let marks = settings::effects(&device.tape, crate::Personal.a()).marks;
        let expected = personal::rise(&marks, a, items.iter().copied());
        let item = ItemRef {
            feature: ChatFeature::LABEL,
            item: rows[end].0.2.clone(),
        };
        let risen = p.node.read_marks(a, &item, arrival).unwrap().unwrap();
        assert_eq!(
            risen,
            expected,
            "device {} read {a:?} to row {end} of {} at {arrival}: {items:?} of {:?}, marks {marks:?}",
            p.seed,
            rows.len(),
            shown.unread
        );
        personal::check_read(&marks, a, &items, &risen);
        risen
    }

    /// The posts here that could be unread. Another copy of the same post
    /// has another number, and nobody has seen it yet.
    pub fn could_be_unread(&self, p: &Peer, a: AudienceId) -> Unread {
        let device = Device::read(&p.node, &Version::of(p), self, None);
        let own = fixture_author(p.node.device_id());
        let mut unread = ChatFeature::project(&device.tape, Some(own)).unread;
        unread.retain(|key, _| key.0 == a && !device.failed.contains_key(key));
        unread
    }

    /// Whether the next step in the settings is a look at a chat.
    pub fn looks_next(&self) -> Option<Pick> {
        let mut pick = self.picks[self.facts.len() % self.picks.len()];
        (pick.next(2) == 1).then_some(pick)
    }

    /// The files that this device shows, by item.
    fn named(&self, p: &Peer, device: &Device) -> BTreeMap<Key, Vec<AttachmentRef>> {
        let known = Version::of(p).known;
        (self.features.iter())
            .filter(|f| known.contains(&f.ops().label))
            .flat_map(|f| f.names(device))
            .filter(|(key, _)| device.ready(key.0))
            .collect()
    }

    /// What the person at this device can click on now. An item that cannot
    /// be shown here offers nothing, but keeps its rows.
    pub fn shown_files(&self, p: &Peer) -> BTreeMap<Key, Vec<AttachmentRef>> {
        let device = Device::read(&p.node, &Version::of(p), self, None);
        let mut named = self.named(p, &device);
        for item in device.saved.items.iter().filter(|item| item.failed()) {
            named.remove(&Key(item.chat, item.feature, item.key.clone()));
        }
        named
    }

    /// A row lives as long as its item names the file. Others can change
    /// items between these reads, so a row counts only if both have it.
    fn check_files(&self, p: &Peer, device: &Device, before: &[FileRow]) {
        let named = self.named(p, device);
        let after = p.node.file_table().unwrap();
        files::check(
            self.files.get(&p.seed),
            &named,
            |chat| device.ready(chat),
            |chat| {
                p.node
                    .trust()
                    .unwrap()
                    .rights(p.node.device_id(), chat)
                    .reads
            },
            before,
            &after,
        );
    }

    /// Count what crossed the network, and in which order it arrived.
    pub fn count<'a>(&mut self, p: &Peer, posts: impl Iterator<Item = &'a Written>) {
        let device = Device::read(&p.node, &Version::of(p), self, None);
        let numbers = device.tape.live_numbers();
        for w in posts {
            let Some(nr) = numbers.get(&w.fact.id) else {
                continue;
            };
            if w.fact.id.1.device == p.node.device_id() {
                continue;
            }
            let count = self
                .seen
                .commands
                .entry((w.feature, w.command))
                .or_default();
            count.received += 1;
            let Some(item) = w.fact.item.as_ref() else {
                continue;
            };
            // What nobody can read is in no item.
            let read = !item.2.is_empty();
            let same = (self.facts.values()).filter(|f| read && f.item.as_ref() == Some(item));
            let tied = same
                .filter(|f| f.id.1.device != w.fact.id.1.device)
                .any(|f| numbers.contains_key(&f.id) && self.stamps[&f.id] == w.stamp);
            *self.seen.ties.entry(w.feature).or_default() += usize::from(tied);
            let feature = self.features.iter().find(|f| f.name() == w.feature);
            let feature = feature.unwrap();
            if let Some(place) = feature.damage(&w.fact.value) {
                self.seen.damaged[usize::from(place == w.stamp)] += 1;
            }
            let Some(target) = feature.refers(&w.fact) else {
                continue;
            };
            // A restored device can lose a post after its edit went out.
            let Some(target_nr) = numbers.get(&target) else {
                assert!(!self.facts.contains_key(&target));
                continue;
            };
            count.refers += 1;
            count.foreign += usize::from(target.1.device != w.fact.id.1.device);
            count.early += usize::from(target_nr > nr);
        }
    }
}
