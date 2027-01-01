//! Every registered feature takes part in the history over several devices.
//! What a device writes, and what every other device must then show, come
//! from the adapters and models of the kit for one device.
use super::progress::Moves;
use super::{Peer, Room, SCOPES, Seen, files, film, first};
use hegel::{TestCase, generators as gs};
use lalia_contract::FeatureOps;
use lalia_contract::ItemStatus;
use lalia_core::{CoreConfig, FileRow, SnapshotVersion};
use lalia_node::sync::Node;
use lalia_node::{
    ChatFeature, ChatStatus, CommandOutcome, CommandRefusal, CommandRequest, EventKey, FeatureDef,
    NotShown, UnreadCount, WindowCursor, WindowPage, WindowPart, WindowRow,
};
use lalia_proto::chat::{AttachmentRef, AuthorId, ChatPayload, MessageRef, Poll, PollChoice};
use lalia_proto::folders::{FolderList, FoldersPayload};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::decode;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[path = "features.rs"]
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
pub mod personal;
#[path = "sync_peer_previews.rs"]
mod previews;
#[path = "saved_sql.rs"]
#[allow(dead_code)]
mod sql;
#[path = "saved_submit.rs"]
mod submit;

pub use adapters::app::Shape;
pub use adapters::chat::{FILES, TAKEN_BACK, attachment, content, own_file};
use adapters::*;
pub use adapters::{Fact, Id, Key, Payload, Pick};
pub use later::{AppBody, AppWrite, HALF_EDIT};
pub use model::reading as app_stamp;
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
    /// Which of `CASES` it was.
    pub cases: Vec<&'static str>,
    /// What its item names with it for the first time.
    pub files: Vec<AttachmentRef>,
}

const UNEDITED: &str = "changed without an edit";
const TAKEN_AWAY: &str = "deleted outside";
const CASES: [&str; 8] = [
    chat::NO_TEXT,
    chat::QUIET,
    chat::GIVEN,
    chat::TAKEN_BACK,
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
    let cases = CASES[4..].iter().copied().zip(found);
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
    pub(super) async fn pass(self, node: &Arc<Node>) {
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
    chat_entry(id, id.1, &submit::post(text, None))
}

/// The same post with this file.
pub fn with_file(mut fact: Fact<Payload>, name: &str) -> Fact<Payload> {
    let mut payload = lalia_proto::wire::decode(&fact.value).unwrap();
    if let ChatPayload::Post { attachments, .. } = &mut payload {
        *attachments = Some(vec![chat::attachment(name)]);
    }
    fact.value = lalia_proto::wire::encode(&payload).unwrap();
    fact
}

/// An entry of a message, which is its own one for a post.
fn chat_entry(id: Id, message: MessageRef, payload: &ChatPayload) -> Fact<Payload> {
    let label = ChatFeature::LABEL;
    Fact {
        id,
        item: Some(Key(id.0, label, personal::key((label, message)))),
        value: lalia_proto::wire::encode(payload).unwrap(),
    }
}

pub fn poll(id: Id) -> Fact<Payload> {
    let mut payload = submit::post("a question".into(), None);
    if let ChatPayload::Post { poll, .. } = &mut payload {
        let choices = ["a", "b"].map(|text| PollChoice { text: text.into() });
        *poll = Some(Poll {
            choices: choices.into(),
            most: None,
        });
    }
    chat_entry(id, id.1, &payload)
}

/// What a device asks for to take back a message.
pub fn delete(id: Id, target: MessageRef) -> Fact<Payload> {
    let payload = ChatPayload::Withdraw {
        posted_time_ms: 0,
        target,
    };
    chat_entry(id, target, &payload)
}

pub fn close(id: Id, target: MessageRef) -> Fact<Payload> {
    let payload = ChatPayload::Close {
        posted_time_ms: 0,
        target,
        closed: true,
        seen: None,
    };
    chat_entry(id, target, &payload)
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
        cases: Vec::new(),
        files: Vec::new(),
    }
}

/// What a device asks for to change the text of a post.
pub fn edit(id: Id, target: MessageRef, text: String, posted_time_ms: i64) -> Fact<Payload> {
    let payload = lalia_proto::chat::ChatPayload::Edit {
        mentioned_member_ids: None,
        target,
        text,
        posted_time_ms,
        link_preview: None,
        origin: None,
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
    fault: Option<faulty::Fault>,
}

impl Version {
    pub fn of(p: &Peer) -> Self {
        Self {
            known: p.core.features.iter().map(|f| f.label).collect(),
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
    // For these rows the model supplied the payload missing from the snapshot.
    damaged: BTreeSet<i64>,
    tape: Inputs,
    // The entries that the rules of this version cannot read, and the items
    // that they cannot fold.
    unread: Vec<(AudienceId, FeatureLabel, u64)>,
    failed: BTreeMap<Key, (i64, u64)>,
    /// The messages that came in pages.
    paged: BTreeSet<MessageRef>,
}

impl Device {
    fn members(&self) -> Vec<(Id, Key, model::Membership)> {
        self.tape
            .memberships()
            .into_iter()
            .map(|((id, key), m)| (*id, key.clone(), m))
            .collect()
    }

    /// The highest count that this device has used in a chat.
    fn last(&self, a: AudienceId) -> i64 {
        self.saved
            .last_counts
            .get(&(a, self.own))
            .copied()
            .unwrap_or_default()
    }

    // `fresh` is the entry that the running command is about to add.
    fn read(node: &Node, version: &Version, kit: &Kit, fresh: Option<Id>) -> Self {
        let facts = &kit.facts;
        let snapshot = sql::pages(node.observe_snapshot().unwrap(), 1000, None);
        // The snapshot compares the bytes of each record with its id. Nothing
        // of a damaged one is shown, so its entry says nothing until the
        // repair. What the record says is known here.
        let damaged: BTreeSet<i64> = (snapshot.entries.iter())
            .filter(|e| e.version == SnapshotVersion::Damaged)
            .map(|e| {
                assert!(e.payload.is_empty(), "shows a damaged record");
                e.nr
            })
            .collect();
        let mut saved = sql::read(snapshot);
        saved.entries.sort_by_key(|e| e.nr);
        for e in &mut saved.entries {
            if damaged.contains(&e.nr.cast_signed()) {
                e.payload.clone_from(&facts[&(e.chat, e.id)].value);
            }
        }
        let chats = &saved.chats;
        let ready = |a| chats.get(&a).is_none_or(|c: &sql::Chat| c.next.is_none());
        let before = kit.before.get(&node.device_id());
        if before.is_none() {
            kit.check_numbers(&saved.entries);
        }
        let mut struck = Vec::new();
        let live = saved.entries.iter().filter(|e| !e.mark);
        let mut tape = Inputs::numbered(live.map(|e| {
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
            // It is the clock at the arrival, whatever the signed time says.
            let author = fixture_author(e.id.device);
            assert_eq!(e.author, lalia_proto::wire::encode(&author).unwrap());
            let mut found = Fact {
                id,
                item: Some(Key(e.chat, e.feature, e.item.clone())),
                value: e.payload.clone(),
            };
            if kit.updated {
                found.value = later::updated(&found).value;
            }
            let shown = version.known.contains(&e.feature);
            if unread {
                // Kept for a later version, or not yet read again by it. If
                // that version cannot read it either, only its notice says so.
                let damaged = kit.own_place(e.feature, &found.value).is_some();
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
        for e in saved.entries.iter().filter(|e| e.mark || e.first < e.nr) {
            let id = (e.chat, e.id);
            let mut losers = kit.losers.iter().filter(|(_, w)| w.fact.id == id);
            let Some((&hash, Written { fact: old, .. })) = losers.next() else {
                // The kit learns of the second version after its command.
                assert!(!e.mark);
                assert_eq!(kit.again, Some(id), "a version that nobody wrote");
                continue;
            };
            // A third version comes only after one of two is gone everywhere.
            assert!(losers.next().is_none());
            // Without it, the row could tell of an earlier version. Only
            // the exact record just removed by lose_sequence is known.
            if node.record(e.chat, hash).unwrap().is_none() {
                assert_eq!(
                    kit.missing_loser,
                    Some((node.device_id(), e.chat, hash)),
                    "missing record of the replaced version"
                );
            }
            // A move leaves a departure at the old item immediately
            // before the new winner, even across feature labels.
            if e.mark {
                assert!(e.first < e.nr);
                assert_eq!(old.item, Some(Key(e.chat, e.feature, e.item.clone())));
                assert_ne!(old.item, facts[&id].item);
                assert_eq!(tape.winner(&id), Some(&facts[&id]));
                assert_eq!(tape.live_numbers()[&id], e.nr + 1);
                tape.earlier(e.first, old.clone());
                tape.earlier(
                    e.nr,
                    Fact {
                        item: None,
                        ..old.clone()
                    },
                );
                continue;
            }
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
            kit.seen.count("replaced version read");
        }
        let fault = version.fault;
        let failed = fault.map(|fault| fault.failed(&tape, &kit.stamps));
        Self {
            own: node.device_id(),
            saved,
            damaged,
            tape,
            unread: struck,
            failed: failed.unwrap_or_default(),
            paged: kit.pages.values().flatten().copied().collect(),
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
            match item.own_row() {
                Some((_, nr, _)) => damaged.insert(nr),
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
    peer: &'a Peer,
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
    feature: &'static str,
    id: MessageRef,
    nr: u64,
    // The device had forgotten an earlier entry of this command.
    twice: bool,
    command: Rc<dyn Repeat>,
}

type Differed = (&'static str, Vec<&'static str>);

trait Repeat {
    fn repeat<'a>(&'a self, node: &'a Node) -> Later<'a, (MessageRef, u64, bool)>;
    /// Ask for something else under the name of the entry `id`. The device must
    /// refuse it, or name that entry if it is still the same command.
    /// Answers with its command and the parts that were others.
    fn differ<'a>(&'a self, node: &'a Node, id: MessageRef) -> Later<'a, Differed>;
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
    fn differ<'a>(&'a self, node: &'a Node, id: MessageRef) -> Later<'a, Differed> {
        Box::pin(async move {
            let name = F::command(&self.request().command);
            let rule = F::RULES.iter().find(|r| r.command == name).unwrap();
            let mut parts = Vec::new();
            for (part, other, same) in F::others(&self.0) {
                assert!(rule.fields.contains(&part), "{name}: undeclared {part}");
                parts.push(part);
                let other = Self(other, self.1, self.2);
                if same {
                    let (again, _, replayed) = other.repeat(node).await;
                    assert_eq!(
                        (again, replayed),
                        (id, true),
                        "{name}, {part}: the same command"
                    );
                    continue;
                }
                let request = other.request();
                let answer = node.command::<F>(request).await.unwrap();
                assert!(
                    matches!(answer, CommandOutcome::Refused(CommandRefusal::Conflict(_))),
                    "{name}, {part}: other content under a name that is taken"
                );
            }
            (name, parts)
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

trait Feature {
    fn name(&self) -> &'static str;
    fn lives(&self, personal: bool) -> bool;
    fn primary(&self, entries: &[(i64, &Fact<Payload>)]) -> Option<MessageRef>;
    fn refers(&self, fact: &Fact<Payload>) -> Option<Id>;
    fn ops(&self) -> FeatureOps;
    /// The files that each shown item names.
    fn names(&self, device: &Device) -> BTreeMap<Key, Vec<AttachmentRef>>;
    /// Why an entry has a row of its own instead of an item, and its place.
    fn own_row(&self, payload: &[u8]) -> Option<(NotShown, i64)>;
    fn later(&self, payload: &[u8]) -> bool;
    fn window(&self, node: &Node, a: AudienceId) -> WindowPage;
    fn check(
        &self,
        node: &Node,
        device: &Device,
        local: AuthorId,
        settled: &[AudienceId],
        seen: &Seen,
    ) -> Unread;
}

trait Commands: Feature {
    fn commands(&self) -> &'static [&'static str];
    fn rules(&self) -> &'static [CommandRule];
    fn names_version(&self) -> bool;
    fn has_item_for(&self, authors: [AuthorId; 2]) -> bool;
    /// If this cell is not one that the feature can never reach.
    fn reaches(&self, cell: &str) -> bool;
    fn write<'a>(&'a self, pick: Pick, place: Place<'a>) -> Later<'a, Saved>;
    /// Ask for a drawn change of a Slot that the device must still refuse.
    fn early<'a>(&'a self, pick: Pick, place: Place<'a>) -> Later<'a, ()>;
    /// Try a command that would be refused now. Count the refusal, or
    /// return the write if the command became valid before the commit.
    fn refused<'a>(&'a self, pick: Pick, place: Place<'a>) -> Later<'a, Option<Saved>>;
    /// The reasons that this feature must have met.
    fn reasons(&self) -> Vec<&'static str>;
    /// `other` is a device that writes after this one.
    fn share<'a>(&'a self, pick: Pick, other: Writer, place: Place<'a>) -> Later<'a, Saved>;
    /// Prefer two changes whose order the row can show.
    fn both(
        &self,
        item: &Key,
        other: Writer,
        place: Place<'_>,
        pick: Pick,
    ) -> (i64, Option<[Pick; 2]>);
    fn tied(&self, device: &Device, item: &Key, pair: [MessageRef; 2]) -> bool;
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
    /// Ask for every change that must be refused on an item whose Create is
    /// not here. Then make one that is allowed, if there is one.
    fn orphan<'a>(&'a self, item: &'a Key, place: Place<'a>) -> Later<'a, Option<Written>>;
    /// The rules of this device panic on the command of this entry.
    fn refuses<'a>(&'a self, fact: &Fact<Payload>, place: Place<'a>) -> Later<'a, ()>;
}

/// What a device has to write.
#[derive(Clone, Copy)]
pub enum Ask<'a> {
    /// The next drawn command.
    Any,
    /// The same by a feature whose commands name the version that they saw,
    /// if the device has one.
    Naming,
    /// The command of an entry that this device has forgotten. With the flag
    /// it asks for another text. The device can refuse either.
    Again(&'a Fact<Payload>, bool),
    /// A drawn command of this feature, on an item that another device can
    /// then change as well, so that both changes can get the same stamp.
    Shared(FeatureLabel, (DeviceId, i64)),
    /// A drawn change of this item that gets this stamp.
    Change(&'a Key, i64, Option<Pick>),
    /// An entry of a later version of the app, or its known text for a message.
    Later(Pick, Option<MessageRef>),
    /// A reader vector sent by the test writer of a later version.
    App(&'a AppWrite),
    /// An explicit activation by a member. The writer chooses its event.
    Click(Pick),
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
// The device that asks has used the event of that message for its own.
pub(super) const SAME_EVENT: &str = "NotCreator, same event";
pub(super) const EDIT_BESIDE_NEWER: &str = chat::BESIDE_NEWER[0];
// The writer's own last change has the time of now, so the next goes above.
const AFTER_OWN: &str = "changed twice at one time";
const ORPHAN: &str = " without Create";

/// The cell of a feature for an item whose Create is not here.
fn orphan(name: &str, cell: &str) -> String {
    format!("{name} {cell}{ORPHAN}")
}

/// The cell of a command that the device knew, with another value in this part.
fn differed(feature: &str, command: &str, part: &str) -> String {
    format!("{feature} {command} with other {part}")
}

// Each row that can be unread, with its count, from what was written.
pub type Unread = BTreeMap<Key, personal::Counted>;

type Choice<R> = (Pick, R, i64, Fact<Payload>);
type Candidates = BTreeMap<i64, [Vec<(Pick, Fact<Payload>)>; 2]>;

struct Adapter<F, M> {
    name: &'static str,
    feature: std::marker::PhantomData<F>,
    made: M,
}

// Only writers keep commands by the event id the core made, with action names.
type Of<F> = Adapter<F, RefCell<BTreeMap<Id, (EventId, <F as EncodeRequest>::Request)>>>;

impl<F, M: Default> Adapter<F, M> {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            feature: std::marker::PhantomData,
            made: M::default(),
        }
    }
}

impl<F: Exchange<Command: Send, Refuse: Send>> Of<F> {
    // Keep every winning entry of the item, even one that masks both changes.
    fn on_item(tape: &Inputs, item: &Key) -> Inputs {
        let winners = tape.winners();
        tape.excluding(|id| winners[id].item.as_ref() != Some(item))
    }

    fn orders(tape: &Inputs, item: &Key, pair: [MessageRef; 2]) -> [Option<F::Row>; 2] {
        [Order::Signed, Order::Swap(pair)].map(|order| {
            F::project_in(tape, None, order)
                .rows
                .into_values()
                .flatten()
                .find_map(|(key, row)| (key == *item).then_some(row))
        })
    }

    fn decide(
        tape: &Inputs,
        req: &F::Request,
        by: Writer,
        (readable, ready): (bool, bool),
    ) -> (model::Answer, (i64, Fact<Payload>), model::Target) {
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
        (answer, (p.stamp, p.write), p.target)
    }

    // The next drawn commands that the device may give, with what they write.
    fn allowed<'a>(
        pick: Pick,
        seen: &'a Inputs,
        tape: &'a Inputs,
        (a, rooms): (AudienceId, &'a [AudienceId]),
        by: Writer,
    ) -> impl Iterator<Item = Choice<F::Request>> + 'a {
        (0..128).filter_map(move |n| {
            let pick = Pick(pick.0.wrapping_add(n));
            let req = F::choose(pick, a, rooms, seen, by);
            let (answer, (stamp, write), _) = Self::decide(tape, &req, by, (true, true));
            // What nobody can read is in no item.
            let read = F::own_row(&write.value).is_none();
            (answer == model::Answer::Write && read).then_some((pick, req, stamp, write))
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
    ) -> Vec<Choice<F::Request>> {
        let others: BTreeSet<_> = of_feature(tape, F::LABEL)
            .filter(|(_, key, _)| *key != item)
            .map(|(id, ..)| id)
            .collect();
        let seen = tape.excluding(|id| others.contains(id));
        Self::allowed(pick, &seen, tape, at, by)
            .filter(|(.., w)| w.item.as_ref() == Some(item))
            .collect()
    }

    // Keep the first choice for each distinct change, grouped by common stamp.
    fn common(
        item: &Key,
        tape: &Inputs,
        at: (AudienceId, &[AudienceId]),
        writers: [Writer; 2],
    ) -> Candidates {
        let mut common = Candidates::new();
        for (i, by) in writers.into_iter().enumerate() {
            let mut seen = BTreeSet::new();
            for (pick, _, stamp, fact) in Self::changes(Pick(0), item, tape, at, by) {
                if seen.insert(fact.value.clone()) {
                    common.entry(stamp).or_default()[i].push((pick, fact));
                }
            }
        }
        common.retain(|_, pair| pair.iter().all(|changes| !changes.is_empty()));
        common
    }

    /// Has this device an entry with the event of the message that another
    /// one made?
    fn has_twin(tape: &Inputs, item: &Key, by: Writer) -> bool {
        let device = by.id.unwrap().device;
        personal::message(&item.2).is_some_and(|m| {
            let own = MessageRef { device, ..m };
            m.device != device && tape.winner(&(item.0, own)).is_some()
        })
    }

    // Commands that the device must refuse now, by the reason, with their
    // chats. An arrival can bring a future base within reach.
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
                let (answer, ..) = Self::decide(tape, &req, by, (true, true));
                let model::Answer::Refuse(why) = answer else {
                    continue;
                };
                let mut names = vec![format!("{why:?}")];
                // Each command checks these two for itself.
                if matches!(why, model::Refusal::NotCreator | model::Refusal::Deleted) {
                    let command = F::command(&F::request(&req).command);
                    names = vec![refusal(why, command)];
                }
                if why == model::Refusal::NotCreator {
                    let item = F::propose_by(tape, &req, by).key;
                    names.extend(Self::has_twin(tape, &item, by).then(|| SAME_EVENT.into()));
                }
                if matches!(why, model::Refusal::Feature(_)) {
                    names.extend(F::refused_as(tape, &req).map(String::from));
                }
                for name in names {
                    wrong.entry(name).or_insert((a, req.clone()));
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
            peer,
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
        // In this kit only the third device joins another of its person.
        // Its first comparison can finish during the command. An unknown
        // count before it starts allows a refusal. As for all refusals, we
        // check that it saved no action.
        let joining = F::LABEL == FeatureLabel::Personal
            && command == "read"
            && peer.seed == 3
            && peer.model.head.active(1)
            && !peer.model.head.is_first(peer.seed)
            && node.chat_state(a).unwrap().1 == UnreadCount::Unknown;
        first::note(format_args!(
            "device {}: {} {command} chat={a:?} event={event_id:?} base={:?}",
            peer.seed, self.name, request.base_nr
        ));
        let rule = F::RULES.iter().find(|r| r.command == command).unwrap();
        let files = F::brings(&before.tape, &req);
        let (drafts, _left) = files::choose(peer, kit.keeps, &kit.ways, a, F::LABEL, &files).await;
        // A reply targets an existing message but writes a new one. Only
        // a change to the message itself leaves the drafts in the field.
        let waiting =
            if drafts.is_empty() || F::changes(&F::propose_by(&before.tape, &req, by).write) {
                Vec::new()
            } else {
                drafts.clone()
            };
        let native = F::requested_time_ms(&request.command).is_none();
        let unread = Some(a).filter(|&chat| !before.ready(chat));
        let action = request.action_id.clone();
        let sent = || async {
            let outcome = node.command_with::<F>(given.request(), waiting.clone());
            let outcome = outcome.await?;
            if let CommandOutcome::Refused(CommandRefusal::StoreError(why)) = outcome {
                return Err(anyhow::anyhow!(why));
            }
            Ok(outcome)
        };
        let outcome = peer.act("commit", sent).await;
        let held = kit.held.borrow_mut().take();
        if let Some(held) = held {
            held.pass(node).await;
        }
        let after = Device::read(node, version, kit, Some(id));
        // Only a step of this history can make a chat ready.
        assert!(unread.is_none_or(|chat| !after.ready(chat)));
        let open = (!place.shut.contains(&a), unread.is_none());
        let answer = |seen: &Inputs| Self::decide(seen, &req, by, open);
        let then = |n| after.tape.prefix_with(n, &before.tape);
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
                        peer.act("commit", || node.remove_draft_file(number)).await;
                    }
                    return Err(None);
                }
                let (_, (all, _), _) = answer(&then(nr - 1));
                let seen = after.seen(a, then(nr - 1));
                let (answer, (stamp, fact), target) = answer(&seen);
                if answer != model::Answer::Write {
                    first::difference("command", answer, model::Answer::Write);
                }
                rule.check::<F>(target, &fact, model::Answer::Write);
                assert_eq!(answer, model::Answer::Write);
                let mut entries = after.saved.entries.iter();
                let entry = entries.find(|e| (e.chat, e.id) == id).unwrap();
                let saved = after.tape.winner(&id).unwrap();
                let overtaken = entry.nr != nr;
                if !overtaken {
                    assert!(
                        *saved == fact,
                        "{} {command}: {saved:?} {fact:?}",
                        self.name
                    );
                    // What nobody can read is saved with its place.
                    let place = F::own_row(&fact.value).map_or(stamp, |(_, at)| at);
                    assert_eq!(entry.stamp, Some(place));
                    let mut newest = req.clone();
                    if let Some((n, _)) = F::base_mut(&mut newest) {
                        *n = seen.nr();
                        if F::propose_by(&seen, &newest, by).write.value != fact.value {
                            kit.seen.count(OLDER);
                        }
                    }
                } else {
                    // The first version came back after the commit, and wins.
                    assert_eq!(kit.again, Some(id));
                    assert!(entry.nr > nr);
                    assert_eq!(entry.first == nr, saved.item == fact.item);
                    assert!(*saved == kit.facts[&id]);
                }
                if !drafts.is_empty() {
                    // Judge the post at its commit, before any later arrival.
                    // A deletion can have come back before the lost post.
                    let mut written = seen.prefix(seen.nr());
                    written.accept(fact.clone());
                    let stays = F::changes(&fact)
                        || F::LABEL == FeatureLabel::Chat
                            && adapters::chat::withdrawn(&written, id);
                    let rows = node.file_table().unwrap();
                    for number in drafts {
                        let waits = rows
                            .iter()
                            .any(|r| r.bytes == lalia_core::Bytes::Draft && r.key.part == number);
                        assert_eq!(waits, stays, "{command} {id:?} draft {number}: {files:?}");
                        if stays {
                            peer.act("commit", || node.remove_draft_file(number)).await;
                        }
                    }
                }
                if key.is_some() {
                    let command = (name.event_id, req);
                    self.made.borrow_mut().insert(id, command);
                }
                let mut cases = far_clocks(&after.saved.entries, (entry, native), by.now);
                cases.extend(F::cases(&seen, &fact));
                let written = Written {
                    cases,
                    stamp,
                    feature: self.name,
                    command,
                    early: stamp < all,
                    overtaken,
                    fact,
                    files,
                };
                let given = Given {
                    feature: self.name,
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
                        peer.act("commit", || node.remove_draft_file(number)).await;
                    }
                    return Err(None);
                }
                // It can also come back after a refusal for another reason.
                if let CommandRefusal::NotOpenYet { done, total } = &why {
                    let chat = unread.expect("refused in a chat that is ready");
                    assert_eq!((*done, *total), before.saved.chats[&chat].progress);
                }
                for number in drafts {
                    peer.act("commit", || node.remove_draft_file(number)).await;
                }
                let mut sent = after.saved.sent.keys();
                assert!(!sent.any(|(chat, _, name)| *chat == a && *name == action));
                let why = submit::refused(why, F::refusal);
                if joining && why == model::Refusal::Denied {
                    *before = after;
                    return Err(Some(why));
                }
                let mut held = (before.tape.nr()..=after.tape.nr()).map(then);
                let Some(held) = held.find(|held| answer(held).0 == model::Answer::Refuse(why))
                else {
                    let expected = answer(&then(after.tape.nr())).0;
                    first::difference(
                        "command at latest prefix",
                        expected,
                        model::Answer::Refuse(why),
                    );
                    panic!(
                        "{} {command} on {:?}: {why:?}, not {expected:?}",
                        self.name, request.base_nr
                    );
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
                    kit.seen.count(orphan(self.name, cell));
                }
                let p = F::propose_by(&held, &req, by);
                if matches!(why, model::Refusal::NotCreator | model::Refusal::Deleted) {
                    rule.check::<F>(p.target, &p.write, model::Answer::Refuse(why));
                }
                if let Some((n, _)) = p.base
                    && why == model::Refusal::BaseGone
                {
                    // What is left of the version still makes a row, and only
                    // the check knows that it is not the one of then.
                    let row = F::project(&held.left(n), None).rows;
                    let row = row.values().flatten().any(|(key, _)| *key == p.key);
                    let cell = match (held.is_gone(&p.key, n), row) {
                        (true, true) => REPLACED,
                        (false, true) => LOST,
                        (_, false) => "edit of a version without a row",
                    };
                    kit.seen.count(cell);
                }
                *before = after;
                Err(Some(why))
            }
        }
    }
}

impl<F: Exchange<Command: Send, Refuse: Send>> Commands for Of<F> {
    fn commands(&self) -> &'static [&'static str] {
        F::COMMANDS
    }
    fn rules(&self) -> &'static [CommandRule] {
        F::RULES
    }
    fn names_version(&self) -> bool {
        F::NAMES_VERSION
    }

    fn has_item_for(&self, authors: [AuthorId; 2]) -> bool {
        F::has_item_for(authors)
    }
    fn reaches(&self, cell: &str) -> bool {
        F::NEVER.iter().all(|(never, _)| *never != cell)
    }

    fn write<'a>(&'a self, mut pick: Pick, place: Place<'a>) -> Later<'a, Saved> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            // The device can also refuse. The simplest write must then work.
            for attempt in 0..2 {
                // Picking the first existing setting can pick a read mark
                // again. Ask for a fresh setting on the second attempt.
                let req = if attempt == 1 && F::LABEL == FeatureLabel::Personal {
                    F::choose(pick, a, rooms, &before.tape.prefix(0), by)
                } else {
                    F::choose(pick, a, rooms, &before.tape, by)
                };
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
    fn refused<'a>(&'a self, mut pick: Pick, place: Place<'a>) -> Later<'a, Option<Saved>> {
        Box::pin(async move {
            let mut before = Device::read(place.node, place.version, place.kit, None);
            let wrong = Self::wrong(pick, &before.tape, place);
            // A message whose event this device has used as well is rare.
            let rare = wrong.get(SAME_EVENT).filter(|_| pick.next(2) == 0);
            let rare = rare.map(|req| (SAME_EVENT.to_owned(), req.clone()));
            let (cell, (a, req)) = match rare {
                Some(rare) => rare,
                None => pick.of(&wrong.into_iter().collect::<Vec<_>>())?,
            };
            let command = F::command(&F::request(&req).command);
            let said = match self.send(req, &mut before, Place { a, ..place }).await {
                // An unrelated entry can leave the note unchanged at that
                // base. `send` checked the write at the actual commit.
                Ok(saved) if F::LABEL == FeatureLabel::Notes && cell == "Future" => {
                    return Some(saved);
                }
                Ok(_) => panic!("{}: wrote in spite of {cell}", self.name),
                Err(said) => said,
            };
            // What came meanwhile can give another reason.
            let why = said?;
            let reason = if matches!(why, model::Refusal::NotCreator | model::Refusal::Deleted)
                && !(why == model::Refusal::NotCreator && cell == SAME_EVENT)
            {
                refusal(why, command)
            } else {
                let said = format!("{why:?}");
                if cell.starts_with(&said) { cell } else { said }
            };
            let name = self.name;
            place.kit.seen.count(format!("{name} refused {reason}"));
            None
        })
    }
    fn reasons(&self) -> Vec<&'static str> {
        let all = [
            ("command:access", "Denied"),
            ("command:creator", SAME_EVENT),
            ("command:missing", "Missing"),
            ("command:base", "BaseGone"),
            ("command:fingerprint", "Fingerprint"),
            ("command:future", "Future"),
        ];
        let never = |cell| F::NEVER.iter().any(|(name, _)| *name == cell);
        let all = all.into_iter().filter(|&(cell, _)| !never(cell));
        let own = F::REASONS.iter().copied();
        all.map(|(_, why)| why).chain(own).collect()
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
    fn made(&self, id: Id) -> bool {
        self.made.borrow().contains_key(&id)
    }
    fn share<'a>(&'a self, pick: Pick, other: Writer, place: Place<'a>) -> Later<'a, Saved> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            let tape = &before.tape;
            // The numbers next to a pick share its later choices, and one of these
            // can forbid them all. The next starts lie far apart.
            // If it still finds none, the model has no such item. Look why, and
            // do not try more numbers.
            let mut starts = (0..128_u32).map(|n| pick.0.wrapping_add(n.wrapping_mul(0x9e37_79b9)));
            let found = starts.find_map(|start| {
                let mut writes = Self::allowed(Pick(start), tape, tape, (a, rooms), by);
                writes.find(|(.., write)| {
                    // Two devices of one person can replace the same Slot.
                    // Increments of a counter would add up in either order.
                    if by.author == other.author
                        && self.reaches("fold:slot")
                        && (makes_item(write) || F::changes(write))
                    {
                        return false;
                    }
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
                    !Self::common(item, &then, (a, rooms), next).is_empty()
                })
            });
            let (_, req, ..) =
                found.unwrap_or_else(|| panic!("{}: no item for two devices", self.name));
            self.send(req, &mut before, place).await.unwrap()
        })
    }
    fn both(
        &self,
        item: &Key,
        other: Writer,
        place: Place<'_>,
        mut pick: Pick,
    ) -> (i64, Option<[Pick; 2]>) {
        let Place {
            a, rooms, by, kit, ..
        } = place;
        let device = Device::read(place.node, place.version, place.kit, None);
        let mut common = Self::common(item, &device.tape, (a, rooms), [by, other]);
        let mut stamps: Vec<_> = common.keys().copied().collect();
        let start = pick.next(stamps.len());
        stamps.rotate_left(start);
        if self.reaches("tie:order") {
            let tape = Self::on_item(&device.tape, item);
            for &stamp in &stamps {
                let [mut one, mut two] = common.remove(&stamp).unwrap();
                for (i, choices) in [&mut one, &mut two].into_iter().enumerate() {
                    let start = kit.pick(i).next(choices.len());
                    choices.rotate_left(start);
                }
                for (x, left) in one.iter().take(8) {
                    for (y, right) in two.iter().take(8) {
                        let mut then = tape.prefix(tape.nr());
                        then.accept(left.clone());
                        then.accept(right.clone());
                        let pair = [left.id.1, right.id.1];
                        let [signed, swapped] = Self::orders(&then, item, pair);
                        if signed != swapped {
                            return (stamp, Some([*x, *y]));
                        }
                    }
                }
            }
        }
        (stamps[0], None)
    }
    fn tied(&self, device: &Device, item: &Key, pair: [MessageRef; 2]) -> bool {
        let tape = Self::on_item(&device.tape, item);
        let [Some(signed), Some(swapped)] = Self::orders(&tape, item, pair) else {
            return false;
        };
        let sensitive = self.reaches("tie:order");
        if sensitive && signed == swapped {
            return false;
        }
        let stored = device.saved.items.iter().find(|r| {
            r.chat == item.0 && r.feature == item.1 && r.key == item.2 && r.own_row().is_none()
        });
        let stored = stored.expect("tied item missing from the store");
        let actual = F::row(stored, &device.members());
        assert_eq!(actual, signed, "{} tie: signed order {pair:?}", self.name);
        if sensitive {
            assert_ne!(
                actual, swapped,
                "{} tie: reversed order {pair:?}",
                self.name
            );
        } else {
            assert_eq!(
                actual, swapped,
                "{} tie: order mattered {pair:?}",
                self.name
            );
        }
        true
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
            // The stamp was found among the first choices (`common`). The ones
            // from `pick` on need not have it, such as one certain reaction.
            let found = [pick, Pick(0)].into_iter().find_map(|pick| {
                let changes = Self::changes(pick, item, &before.tape, (a, rooms), by);
                changes.into_iter().find(|(_, _, at, _)| *at == stamp)
            });
            let (_, req, ..) =
                found.unwrap_or_else(|| panic!("{}: no change of {item:?}", self.name));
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
}

impl<F: Reader, M> Feature for Adapter<F, M> {
    fn name(&self) -> &'static str {
        self.name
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
    fn own_row(&self, payload: &[u8]) -> Option<(NotShown, i64)> {
        F::own_row(payload)
    }
    fn later(&self, payload: &[u8]) -> bool {
        F::later(payload)
    }
    fn window(&self, node: &Node, a: AudienceId) -> WindowPage {
        node.window::<F>(a, None, 50).unwrap()
    }
    fn check(
        &self,
        node: &Node,
        device: &Device,
        local: AuthorId,
        settled: &[AudienceId],
        seen: &Seen,
    ) -> Unread {
        let Device {
            saved,
            tape,
            unread: struck,
            failed,
            ..
        } = device;
        let members = device.members();
        let numbers = tape.live_numbers();
        let mut own = BTreeMap::<AudienceId, Vec<(u64, i64, NotShown)>>::new();
        for (id, _, payload) in of_feature(tape, F::LABEL) {
            if let Some((why, place)) = F::own_row(payload) {
                let rows = own.entry(id.0).or_default();
                rows.push((numbers[&id], place, why));
            }
        }
        own.values_mut()
            .for_each(|rows| rows.sort_unstable_by_key(|r| r.0));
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
            let failing: Vec<_> = failing.filter_map(sql::Item::own_row).collect();
            let (mut ours, mut places): (Vec<_>, Vec<_>) = failing
                .into_iter()
                .map(|(_, nr, place)| (nr, place))
                .unzip();
            ours.sort_unstable();
            let unreadable = struck.iter().filter(|(c, l, _)| (*c, *l) == (a, F::LABEL));
            let mut unreadable: Vec<_> = unreadable.map(|(.., nr)| *nr).collect();
            unreadable.sort_unstable();
            assert_eq!(ours, unreadable, "{} unread in {a:?}", self.name);
            // Nobody could read the time, so the public hour is the place.
            places.retain(|place| place.rem_euclid(3_600_000) != 0);
            assert!(places.is_empty(), "{} placed at {places:?}", self.name);
            let rows = items().filter_map(sql::Item::own_row);
            let rows = rows.filter(|(why, ..)| *why != NotShown::Failed);
            let mut found: Vec<_> = rows.map(|(why, nr, place)| (nr, place, why)).collect();
            found.sort_unstable_by_key(|r| r.0);
            let wanted = own.get(&a).map_or(&[][..], Vec::as_slice);
            assert_eq!(found, wanted, "{} own rows in {a:?}", self.name);
            let here = failed.iter().filter(|(k, _)| (k.0, k.1) == (a, F::LABEL));
            let here = here.map(|(k, at)| (k.clone(), *at)).collect();
            let healthy = faulty::split(items().filter(|i| i.own_row().is_none()), &here);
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
                seen.count(orphan(self.name, cell));
            }
        }
        if settled.is_empty() {
            return unread;
        }
        let named = |a, key: &[u8]| {
            let group = &groups[&Key(a, F::LABEL, key.to_vec())];
            primary::<F>(group.iter().copied()).unwrap()
        };
        let mut all = BTreeMap::new();
        let mut received = false;
        let messages = (F::LABEL == ChatFeature::LABEL).then(|| chat::chat_view(tape));
        for &a in settled {
            let bound = saved.items.len().max(1);
            let page = submit::pages(bound, 50, |cursor, limit| {
                let page = node.window::<F>(a, cursor, limit).unwrap();
                assert!(!page.has_more || page.rows.len() == limit);
                page
            });
            assert!(matches!(page.status, ChatStatus::Ready { .. }));
            from_any_place(&page, |at, limit| {
                let part = WindowPart::From(at);
                node.window_with_names::<F>(a, None, part, limit)
                    .unwrap()
                    .page
            });
            for row in &page.rows {
                let WindowRow::Item {
                    item_key,
                    author,
                    entry,
                    recipients,
                    mentioned,
                    view,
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
                if let Some(messages) = &messages {
                    let m = messages[&(a, id)].as_ref().unwrap();
                    let data: lalia_node::ChatItemData = decode(&view.data).unwrap();
                    assert_eq!(data.label, m.label);
                    assert_eq!(data.mentions_me, m.mentions.contains(&local));
                    let edit = m
                        .edit_mentions
                        .as_ref()
                        .filter(|_| !m.withdrawn && matches!(local, AuthorId::Member(_)));
                    let expected =
                        edit.map(|(nr, ids)| (i64::try_from(*nr).unwrap(), ids.contains(&local)));
                    assert_eq!(*recipients, expected);
                    let visible = !m.withdrawn && matches!(m.author, AuthorId::Member(_));
                    assert_eq!(mentioned.as_ref(), m.signed.as_ref().filter(|_| visible));
                }
                received |= id.device != device.own;
            }
            all.insert(a, page.rows.clone());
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
        crate::search::check::<F>(node, &all, &device.paged, seen);
        if received {
            seen.count(format!("{} checked", self.name));
        }
        unread
    }
}

/// The rows from any place on are the end of the whole list: from a row, from
/// where no row stands, from before the first and after the last.
fn from_any_place(all: &WindowPage, fetch: impl Fn(&WindowCursor, usize) -> WindowPage) {
    let gap = |place| WindowCursor {
        place,
        damage: false,
        tie: Vec::new(),
    };
    let mut starts = vec![gap(i64::MIN), gap(i64::MAX)];
    let count = all.places.len();
    for i in [0, count / 3, count / 2, count.wrapping_sub(1)] {
        let Some(at) = all.places.get(i) else {
            continue;
        };
        assert_eq!(WindowCursor::from_bytes(&at.to_bytes()).as_ref(), Some(at));
        starts.extend([gap(at.place), at.clone()]);
    }
    for start in starts {
        let first = all.places.partition_point(|at| *at < start);
        let limit = ((count - first) / 2).clamp(1, 50);
        let (mut rows, mut places) = (Vec::new(), Vec::new());
        let mut next = Some(start);
        while let Some(at) = next {
            assert!(rows.len() < count.max(1), "a page repeats");
            let page = fetch(&at, limit);
            assert_eq!(
                (page.has_more, page.older_cursor),
                (page.newer_cursor.is_some(), None)
            );
            rows.extend(page.rows);
            places.extend(page.places);
            next = page.newer_cursor;
        }
        assert_eq!(places, all.places[first..], "the places from any place on");
        assert_eq!(rows, all.rows[first..], "the rows from any place on");
    }
}

#[derive(Default)]
struct Registry {
    readers: Vec<Rc<dyn Feature>>,
    writers: Vec<Rc<dyn Commands>>,
}

impl Registry {
    fn without_ordinary_commands(&self) -> impl Iterator<Item = &'static str> {
        self.readers
            .iter()
            .map(|f| f.name())
            .filter(|&name| !self.writers.iter().any(|f| f.name() == name))
    }
}

fn registered() -> Registry {
    fn writer<F: Exchange<Command: Send, Refuse: Send>>(name: &'static str, all: &mut Registry) {
        let feature = Rc::new(Of::<F>::new(name));
        all.readers.push(feature.clone());
        all.writers.push(feature);
    }
    let mut all = Registry::default();
    macro_rules! each {
        (writer $label:ident, $feature:ty) => {
            const _: () = assert!(!<$feature>::NEEDS_GRANT);
            writer::<$feature>(stringify!($label), &mut all);
        };
        (granted $label:ident, $feature:ty) => {
            // Ordinary Exchange draws can supply explicit events and use
            // private chats. A granted action has its own writer input.
            const _: () = assert!(<$feature>::NEEDS_GRANT);
            each!(delivery $label, $feature);
        };
        (reader $label:ident, $feature:ty) => {
            // Adding a command must bring the writer checks with it.
            const _: fn(<$feature as FeatureDef>::Command) -> ! = |command| match command {};
            each!(delivery $label, $feature);
        };
        (delivery $label:ident, $feature:ty) => {
            let reader = Adapter::<$feature, ()>::new(stringify!($label));
            all.readers.push(Rc::new(reader));
        };
        ($($role:ident $label:ident => $feature:ty,)+) => {{
            let builtins = lalia_node::builtin_features();
            let labels: Vec<_> = builtins.iter().map(|f| f.label).collect();
            assert_eq!(labels, [$(FeatureLabel::$label),+]);
            $(
                assert_eq!(<$feature>::LABEL, FeatureLabel::$label);
                each!($role $label, $feature);
            )+
        }};
    }
    builtin!(each);
    probes!(writer, &mut all);
    all
}

/// The first page of the feature of this item, in its chat.
pub fn first_page(node: &Node, item: &Key) -> WindowPage {
    let all = registered().readers;
    let feature = all.iter().find(|f| f.ops().label == item.1).unwrap();
    feature.window(node, item.0)
}

/// What the store of every device in these histories can show.
pub fn ops() -> Vec<FeatureOps> {
    registered().readers.iter().map(|f| f.ops()).collect()
}

impl Kit {
    /// What a device may do and may not on an item whose Create is not here.
    /// Each write has an event of its own, `n` below the last one.
    pub async fn orphan(&mut self, p: &Peer, rooms: &[AudienceId], item: &Key, n: u64) {
        let version = Version::of(p);
        let device = p.node.device_id();
        let place = Place {
            key: None,
            peer: p,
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
                self.seen.count(orphan(name, AFTER_OWN));
            }
            self.record(&written);
        }
    }
}

/// What only a bridge can do. Nothing of it is left to chance.
pub fn from_outside() -> Vec<String> {
    let mirror = ChatFeature::RULES
        .iter()
        .find(|r| r.command == "mirror")
        .unwrap();
    let parts = mirror
        .fields
        .iter()
        .map(|part| differed("Chat", "mirror", part));
    let mut ways = vec!["Chat mirror written".into(), "Chat mirror received".into()];
    reference_cells("Chat", mirror, &mut ways);
    let cells = [chat::QUIET, chat::GIVEN, UNEDITED, TAKEN_AWAY].map(str::to_owned);
    parts.chain(ways).chain(cells).collect()
}

const REPLACED: &str = "edit of a replaced version";
const OLDER: &str = "edit that means an older version";
const LOST: &str = "edit after lost words";

fn refusal(why: model::Refusal, command: &str) -> String {
    format!("{why:?} {command}")
}

impl CommandRule {
    fn refusals(&self) -> impl Iterator<Item = model::Refusal> {
        use Reference::Change;
        let limited = matches!(self.reference, Change(Writers::Device | Writers::Author, _));
        let deleted = matches!(
            self.reference,
            Change(_, Deleted::Refuse | Deleted::RefuseIf(_))
        );
        [
            limited.then_some(model::Refusal::NotCreator),
            deleted.then_some(model::Refusal::Deleted),
        ]
        .into_iter()
        .flatten()
    }

    // Use the target at commit, not the one the writer saw when it chose.
    fn check<F: Exchange>(
        &self,
        target: model::Target,
        fact: &Fact<Payload>,
        actual: model::Answer,
    ) {
        use model::Answer::{Refuse, Write};
        use model::Target::{Item, New, Slot};
        let reference = F::refers(fact);
        let expected = match (&self.reference, target, reference) {
            (Reference::New, New, None) | (Reference::Slot, Slot, None) => Write,
            // A bridge copies a reply without looking up the parent.
            (Reference::Reply, New, _) | (Reference::Reply, Item { .. }, Some(_)) => Write,
            (Reference::Change(who, after), Item { deleted, .. }, Some((_, on))) => {
                let writer = fact.id.1.device;
                let allowed = match who {
                    Writers::Anyone => true,
                    Writers::Author => fixture_author(writer) == fixture_author(on.device),
                    Writers::Device => writer == on.device,
                };
                let gone = deleted
                    && match after {
                        Deleted::Allow => false,
                        Deleted::Refuse => true,
                        Deleted::RefuseIf(test) => test(fact),
                        Deleted::Impossible(reason) => panic!("{}: {reason}", self.command),
                    };
                if gone {
                    Refuse(model::Refusal::Deleted)
                } else if !allowed {
                    Refuse(model::Refusal::NotCreator)
                } else {
                    Write
                }
            }
            _ => panic!(
                "{}: unexpected target {target:?}, reference {reference:?}",
                self.command
            ),
        };
        assert_eq!(
            actual, expected,
            "{} on {target:?}: {reference:?}",
            self.command
        );
    }

    fn references(&self) -> bool {
        matches!(self.reference, Reference::Reply | Reference::Change(..))
    }

    fn foreign(&self) -> bool {
        self.references() && !matches!(self.reference, Reference::Change(Writers::Device, _))
    }
}

fn reference_cells(name: &str, rule: &CommandRule, cells: &mut Vec<String>) {
    let command = rule.command;
    if rule.references() {
        cells.extend(["refers", "early"].map(|way| format!("{name} {command} {way}")));
        let way = if rule.foreign() {
            "foreign"
        } else {
            "same device"
        };
        cells.push(format!("{name} {command} {way}"));
    }
}

/// Reject impossible requirements before running any histories.
pub fn check_commands() {
    let all = registered();
    let vectors = later::all();
    for name in all.without_ordinary_commands() {
        let mut found = BTreeSet::new();
        for &(_, vector) in vectors.iter().filter(|(feature, _)| *feature == name) {
            assert!(
                !vector.is_empty() && found.insert(vector),
                "{name}: bad delivery vector {vector}"
            );
        }
        assert!(!found.is_empty(), "{name}: no delivery vectors");
    }
    for f in all.writers {
        let name = f.name();
        let commands = f.commands();
        assert!(!commands.is_empty(), "{name}: no command producer");
        for rule in f.rules() {
            let command = rule.command;
            assert!(commands.contains(&command), "{name}: no command {command}");
            assert!(
                !rule.fields.is_empty(),
                "{name} {command}: no replay fields"
            );
            let mut fields = BTreeSet::new();
            for field in rule.fields {
                assert!(
                    !field.is_empty() && fields.insert(field),
                    "{name} {command}: bad field {field}"
                );
            }
            if let Reference::Change(_, Deleted::Impossible(reason)) = rule.reference {
                assert!(!reason.is_empty(), "{name} {command}: missing reason");
            }
        }
        let declared = f.rules().iter().map(|r| r.command);
        assert!(
            declared.eq(commands.iter().copied()),
            "{name}: missing rule"
        );
        assert_eq!(
            commands.iter().collect::<BTreeSet<_>>().len(),
            commands.len()
        );
        let requires = |why| {
            f.rules()
                .iter()
                .flat_map(CommandRule::refusals)
                .any(|r| r == why)
        };
        for (cell, why) in [
            ("command:creator", model::Refusal::NotCreator),
            ("command:deleted", model::Refusal::Deleted),
        ] {
            assert_eq!(requires(why), f.reaches(cell), "{name}: {cell}");
        }
        for why in f.reasons() {
            assert!(
                !why.starts_with("NotCreator ") && !why.starts_with("Deleted "),
                "{name}: declare {why} in RULES"
            );
        }
    }
}

/// Nothing that a feature can write may be missing from the histories.
pub fn required() -> Vec<String> {
    let mut cells: Vec<String> = [
        // Entries kept by a running device without the feature, and those
        // which came from one device and went on to another.
        "kept",
        "kept and relayed",
        // New items below others that waited in a chat which still prepared,
        // and the next ones there, above everything once it was ready.
        "early",
        "above",
        "overtaken",
        // Imports from a clock that was ahead, and commands that a restored
        // device repeated after their entries had come back.
        "ahead",
        "replayed",
        // Received entries that the feature cannot read, with only a public
        // hour and with a time of their own.
        "damaged, only an hour",
        "damaged, with a time",
        // Commands given again to a device that knew them. Of some, the
        // device had forgotten the first entry and written a second one.
        "repeated",
        "repeated twice",
        // Reads of a page that did not show all that was here by then.
        "read an old page",
        // Hits, also of a question that was asked while the history went on.
        "found by search",
        "search went on",
        "a waiting hit went away",
        // Its key came between two answers.
        "search found a late key",
        // Received changes of a mirrored message that Discord calls no edit.
        UNEDITED,
        TAKEN_AWAY,
        // Rows of which a device held an earlier version, each time it was
        // read. Edits of such a version, and edits after words of one's own
        // that are not here; both were refused.
        "replaced version read",
        REPLACED,
        LOST,
        // The same words at the same place of the newest version would be
        // another entry: others have changed the item since.
        OLDER,
        older::NOTE_WHOLE,
        older::NOTE_BEGUN,
        // Entries that arrived where the poll already had a close.
        "a vote after the close",
        "a second close",
    ]
    .into_iter()
    .chain(CASES)
    .chain(chat::BESIDE_NEWER)
    .chain(files::CASES)
    .chain(film::CASES)
    .chain(crate::search::PAGE_HITS)
    .chain([crate::search::BY_FILE])
    .map(str::to_owned)
    .collect();
    let later = later::all().into_iter();
    cells.extend(later.map(|(name, command)| format!("{name} {command} received")));
    cells.extend(previews::REQUIRED.map(str::to_owned));
    let all = registered();
    for name in all.without_ordinary_commands() {
        cells.extend(["older", "checked"].map(|cell| format!("{name} {cell}")));
    }
    for f in all.writers {
        let name = f.name();
        cells.extend(["older", "tie"].map(|cell| format!("{name} {cell}")));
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
            let orphans = waits.iter().copied().chain(shown);
            cells.extend(orphans.map(|cell| orphan(name, cell)));
        }
        cells.extend((f.reaches("fold:slot")).then(|| format!("{name} unread")));
        cells.extend((f.reasons().iter()).map(|why| format!("{name} refused {why}")));
        for rule in f.rules() {
            let command = rule.command;
            cells.extend(rule.fields.iter().map(|part| differed(name, command, part)));
            cells.push(format!("{name} {command} received"));
            reference_cells(name, rule, &mut cells);
            for why in rule.refusals() {
                cells.push(format!("{name} refused {}", refusal(why, command)));
            }
        }
    }
    cells
}

/// The part of a history that belongs to the features.
pub struct Kit {
    readers: Vec<Rc<dyn Feature>>,
    // The subset that can issue commands, in generator order.
    features: Vec<Rc<dyn Commands>>,
    // Drawn before the history starts. With none, each write is a new post.
    pub(super) picks: Vec<Pick>,
    // Which of these writes let the core make the event id.
    made: Vec<bool>,
    facts: Facts,
    // Unlike a window, a preview names exact signed originals.
    app_ids: BTreeMap<Id, EntryHash>,
    stamps: BTreeMap<Id, i64>,
    // Selects the device and the feature that it lacks.
    older: Pick,
    // That device, and how many more times it restarts without them.
    outdated: Option<(usize, usize)>,
    /// Outside the settings, drawn writes are only of this feature.
    pub only: Option<FeatureLabel>,
    before: BTreeMap<DeviceId, Before>,
    // The devices know what this version of the notes only keeps.
    updated: bool,
    // The commands that each device has committed, in their order.
    given: BTreeMap<u8, Vec<Given>>,
    // Of two entries with one event, the one that must lose everywhere.
    losers: BTreeMap<EntryHash, Written>,
    pub(super) missing_loser: Option<(DeviceId, AudienceId, EntryHash)>,
    // The event of each such pair so far. The winner can get a new number.
    contests: Vec<Id>,
    /// What each device has asked for and sent itself.
    pub files: BTreeMap<u8, files::Asked>,
    pub films: film::Films,
    pub ways: RefCell<files::Ways>,
    /// What these send stays where it is.
    pub keeps: Pick,
    /// The device and the file that meet a full disk at the end.
    pub refused: Pick,
    pub room: Pick,
    // The event that a device sends again while others have its first
    // version. That one can come back before the kit knows the second.
    again: Option<Id>,
    pub held: RefCell<Option<Held>>,
    /// The messages of each page, by the event of the page. Another device can
    /// use the event of a message again, but never that of the page.
    pages: BTreeMap<EventId, Vec<MessageRef>>,
    pub seen: Seen,
}

impl Default for Kit {
    fn default() -> Self {
        let Registry { readers, writers } = registered();
        Self {
            readers,
            features: writers,
            picks: vec![Pick(0)],
            made: vec![false],
            facts: Facts::new(),
            app_ids: BTreeMap::new(),
            stamps: BTreeMap::new(),
            older: Pick(0),
            outdated: None,
            only: None,
            before: BTreeMap::new(),
            updated: false,
            given: BTreeMap::new(),
            losers: BTreeMap::new(),
            missing_loser: None,
            contests: Vec::new(),
            files: BTreeMap::new(),
            films: Default::default(),
            ways: RefCell::default(),
            keeps: Pick(0),
            refused: Pick(0),
            room: Pick(0),
            again: None,
            held: RefCell::default(),
            pages: BTreeMap::new(),
            seen: Seen::default(),
        }
    }
}

impl Kit {
    fn pick(&self, ahead: usize) -> Pick {
        self.picks[(self.facts.len() + ahead) % self.picks.len()]
    }

    pub fn draw(&mut self, tc: &TestCase) {
        self.older = Pick(tc.draw(gs::integers()));
        self.refused = Pick(tc.draw(gs::integers()));
        self.room = Pick(tc.draw(gs::integers()));
        self.keeps = Pick(tc.draw(gs::integers()));
        self.picks = (0..64).map(|_| Pick(tc.draw(gs::integers()))).collect();
        self.made = (0..64).map(|_| tc.draw(gs::booleans())).collect();
    }

    /// Does the core make the event id of the next drawn write?
    pub fn makes_next(&self) -> bool {
        self.made[self.facts.len() % self.made.len()]
    }

    // The place of an entry that has a row of its own.
    fn own_place(&self, label: FeatureLabel, payload: &[u8]) -> Option<i64> {
        let feature = self.readers.iter().find(|f| f.ops().label == label);
        feature.unwrap().own_row(payload).map(|(_, at)| at)
    }

    /// Whether a command can name the version of this entry's item.
    pub fn names_version(&self, fact: &Fact<Payload>) -> bool {
        let label = fact.item.as_ref().map(|item| item.1);
        let mut features = self.features.iter();
        features.any(|f| Some(f.ops().label) == label && f.names_version())
    }

    /// A restored device can only repeat a command of a registered writer.
    pub fn has_writer(&self, written: &Written) -> bool {
        self.features.iter().any(|f| f.name() == written.feature)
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
            self.seen.count("kept");
            // The first device has the only Link to each of the others.
            let relayed = p.seed == 1 && devices == 3 && e.id.device != p.node.device_id();
            self.seen.many("kept and relayed", usize::from(relayed));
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

    /// Why this device has something in one of these chats that its version
    /// does not show, so that it may name a file that nobody sees here. The
    /// entries are those that it has, the reasons are the kit's own.
    pub fn hides(&self, p: &Peer, chats: &BTreeSet<AudienceId>) -> Option<&'static str> {
        let version = Version::of(p);
        let device = Device::read(&p.node, &version, self, None);
        let entries = device.saved.entries.iter();
        let mut reasons = entries.filter(|e| chats.contains(&e.chat)).filter_map(|e| {
            let payload = &self.facts[&(e.chat, e.id)].value;
            if !version.known.contains(&e.feature) {
                Some("stray kept: a feature that the version lacks")
            } else if version.unread(e) {
                Some("stray kept: an entry at which the version panics")
            } else {
                let place = self.own_place(e.feature, payload);
                place.map(|_| "stray kept: an entry of a later form, or damaged")
            }
        });
        let fails = || device.failed.keys().any(|key| chats.contains(&key.0));
        reasons
            .next()
            .or_else(|| fails().then_some("stray kept: an item at which the version panics"))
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
            peer: p,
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
            self.seen.count(format!("{name} unread"));
        }
    }

    /// The writers both devices know that can change a common item.
    pub fn common(&self, [p, q]: [&Peer; 2], home: bool) -> Vec<FeatureLabel> {
        let authors = [p, q].map(|p| fixture_author(p.node.device_id()));
        let [p, q] = [p, q].map(|p| Version::of(p).known);
        let known = |label| p.contains(&label) && q.contains(&label);
        let all = self.features.iter();
        let all = all.filter(|f| f.lives(home) && f.has_item_for(authors));
        all.map(|f| f.ops().label).filter(|l| known(*l)).collect()
    }

    /// A common stamp and, when possible, changes whose order matters.
    pub fn tie(
        &self,
        [p, q]: [&Peer; 2],
        rooms: &[AudienceId],
        item: &Key,
        event_id: EventId,
        pick: Pick,
    ) -> (i64, Option<[Pick; 2]>) {
        let [by, other] = [p, q].map(|p| {
            let device = p.node.device_id();
            Writer {
                author: fixture_author(device),
                now: p.now,
                id: Some(MessageRef { device, event_id }),
                last: 0,
            }
        });
        let version = Version::of(p);
        let place = Place {
            key: None,
            peer: p,
            node: &p.node,
            a: item.0,
            rooms,
            shut: &[],
            version: &version,
            kit: self,
            by,
        };
        let feature = self.features.iter().find(|f| f.ops().label == item.1);
        feature.unwrap().both(item, other, place, pick)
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
        let mut pick = self.pick(0);
        let waiting = || {
            let rows = p.node.file_table().unwrap().into_iter();
            rows.filter(|row| row.bytes == lalia_core::Bytes::Wanted)
                .count()
        };
        let waited = waiting();
        let home = !rooms.contains(&a);
        if let Ask::Later(pick, over) = ask {
            return Some(self.later(pick, over, p, (a, id), home).await);
        }
        if let Ask::App(operation) = ask {
            assert!(!home && !made);
            return Some(self.app_entry(p, (a, id), operation).await);
        }
        if let Ask::Click(pick) = ask {
            assert!(!home && made);
            return self.click(p, a, id, pick).await;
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
            peer: p,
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
        let (written, given) = match ask {
            Ask::Any | Ask::Naming => {
                let only = self.only.filter(|_| !home);
                let mut able = able.clone();
                able.retain(|f| only.is_none_or(|label| f.ops().label == label));
                // A replaced version is rare, and so is a command that names
                // it. Half of the writes next to one are by such a feature.
                let mut stale = Vec::new();
                if !self.losers.is_empty() {
                    let tape = Device::read(&p.node, &version, self, None).tape;
                    let here = |label| {
                        let mut old = tape.replaced();
                        old.any(|(item, _)| item.0 == a && item.1 == label)
                    };
                    stale.extend(able.iter().copied());
                    stale.retain(|f| f.names_version() && here(f.ops().label));
                }
                let stale = pick.of(&stale).filter(|_| pick.next(2) == 0);
                let mut naming = able.clone();
                naming.retain(|f| matches!(ask, Ask::Naming) && f.names_version());
                let feature = pick.of(&naming).or(stale);
                let feature = feature.unwrap_or_else(|| able[pick.next(able.len())]);
                // What was held back belongs to the write.
                let held = self.held.borrow().is_some();
                if !held && let Some(saved) = feature.refused(pick, place).await {
                    saved
                } else {
                    feature.write(pick, place).await
                }
            }
            Ask::Again(fact, changed) => {
                // Only the later version could repeat its own operation.
                let feature = of(fact.item.as_ref()?.1)?;
                if feature.later(&fact.value) {
                    return None;
                }
                feature.again(fact, changed, place).await?
            }
            Ask::Shared(label, (device, now)) => {
                let other = writer(device, now);
                of(label).unwrap().share(pick, other, place).await
            }
            Ask::Change(item, stamp, preferred) => {
                let feature = of(item.1).unwrap();
                let pick = preferred.unwrap_or(pick);
                feature.change(pick, item, stamp, place).await
            }
            Ask::Later(..) | Ask::App(_) | Ask::Click(_) => unreachable!("written above"),
        };
        self.seen.many("early", usize::from(written.early));
        self.seen.many("overtaken", usize::from(written.overtaken));
        for &case in &written.cases {
            self.seen.count(case);
        }
        self.seen
            .many("ahead", usize::from(chat::from_ahead(&written.fact, p.now)));
        self.given.entry(p.seed).or_default().push(given);
        let asked = self.files.entry(p.seed).or_default();
        if asked.sent(written.fact.item.clone().unwrap(), written.fact.id) {
            let sent = usize::from(waiting() < waited);
            self.seen.many(files::WANTED_AND_SENT, sent);
        } else {
            asked.brought(written.fact.item.as_ref().unwrap(), &written.files);
        }
        let ways = self.ways.get_mut();
        ways.sent(p.seed, written.fact.id.0, &written.files);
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
            command: ChatFeature::command(&ChatFeature::request(&request).command),
            fact,
            early: false,
            overtaken: false,
            cases: Vec::new(),
            files: Vec::new(),
        }
    }

    pub fn record(&mut self, w: &Written) {
        self.seen
            .count(format!("{} {} written", w.feature, w.command));
        assert!(self.stamps.insert(w.fact.id, w.stamp).is_none());
        assert!(self.facts.insert(w.fact.id, w.fact.clone()).is_none());
    }

    /// Whether a chat has been read again to its end. This asks nothing about
    /// entries, so it may meet some that are not known here.
    pub fn is_open(p: &Peer, a: AudienceId) -> bool {
        let saved = sql::read(sql::pages(p.node.observe_snapshot().unwrap(), 1000, None));
        saved.chats.get(&a).is_none_or(|c| c.next.is_none())
    }

    /// What the looks of this device have written by themselves goes among the
    /// rest. The answer: the new lists, each with the key of its share.
    pub fn learn_folders(&mut self, p: &Peer) -> Vec<(Vec<u8>, FolderList)> {
        let saved = sql::read(sql::pages(p.node.observe_snapshot().unwrap(), 1000, None));
        let label = FeatureLabel::Folders;
        let own = |e: &sql::Entry| e.feature == label && e.id.device == p.node.device_id();
        let mut new: Vec<_> = saved.entries.into_iter().filter(own).collect();
        new.retain(|e| !self.facts.contains_key(&(e.chat, e.id)));
        new.sort_by_key(|e| e.nr);
        let mut lists = Vec::new();
        for e in new {
            let payload: FoldersPayload = decode(&e.payload).unwrap();
            let command = match &payload {
                FoldersPayload::Share { .. } => "share",
                FoldersPayload::List {
                    stamp_ms,
                    hash,
                    size,
                    files,
                    bytes,
                    ..
                } => {
                    let list = FolderList {
                        hash: *hash,
                        size: *size,
                        files: *files,
                        bytes: *bytes,
                        stamp_ms: *stamp_ms,
                    };
                    lists.push((e.item.clone(), list));
                    "list"
                }
                FoldersPayload::Stop { .. } => "stop",
            };
            self.record(&Written {
                stamp: payload.stamp_ms(),
                feature: "Folders",
                command,
                fact: Fact {
                    id: (e.chat, e.id),
                    item: Some(Key(e.chat, label, e.item)),
                    value: e.payload,
                },
                early: false,
                overtaken: false,
                cases: Vec::new(),
                files: Vec::new(),
            });
        }
        lists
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
    pub fn contest(&mut self, hash: EntryHash, w: &Written, loser: (EntryHash, Written)) {
        if let Some(winner) = self.app_ids.get_mut(&w.fact.id) {
            *winner = hash;
        }
        self.stamps.insert(w.fact.id, w.stamp);
        self.facts.insert(w.fact.id, w.fact.clone());
        assert!(self.losers.insert(loser.0, loser.1).is_none());
        self.contests.push(w.fact.id);
    }

    pub fn switch_winner(&mut self, locked: EntryHash, kept: EntryHash, written: &mut Written) {
        let winner = self.uncontest(locked, kept).unwrap();
        let old = std::mem::replace(written, winner);
        assert!(self.losers.insert(locked, old).is_none());
    }

    /// Only `kept` is left of two entries with one event. If it had lost, it
    /// is what the event means now.
    pub fn uncontest(&mut self, gone: EntryHash, kept: EntryHash) -> Option<Written> {
        self.losers.remove(&gone);
        let w = self.losers.remove(&kept)?;
        if let Some(winner) = self.app_ids.get_mut(&w.fact.id) {
            *winner = kept;
        }
        self.stamps.insert(w.fact.id, w.stamp);
        self.facts.insert(w.fact.id, w.fact.clone());
        Some(w)
    }

    /// Nobody has this entry any more.
    pub fn forget(&mut self, id: Id) {
        assert!(self.facts.remove(&id).is_some());
        self.app_ids.remove(&id);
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
        self.seen.count("repeated");
        self.seen.many("repeated twice", usize::from(last.twice));
        for one in given {
            let (command, parts) = one.command.differ(&p.node, one.id).await;
            for part in parts {
                self.seen.count(differed(one.feature, command, part));
            }
        }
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
        (self.readers.iter().map(|f| (f, f.ops().label)))
            .filter(|(_, label)| p.core.features.iter().any(|f| f.label == *label))
            .map(|(f, label)| (label, f.window(&p.node, a)))
            .collect()
    }

    /// The places held in `a` for each writer, and a new item it can copy.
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
                let damage = self.own_place(key.1, &fact.value);
                // Each entry that nobody can read has a place of its own.
                let one = items.entry((key, damage.map(|_| id))).or_default();
                one.push((damage.unwrap_or(self.stamps[&id]), fact));
            }
        }
        let mut all = BTreeMap::<_, (Vec<_>, Option<_>)>::new();
        for ((key, _), entries) in items {
            // The entry that the row names also places it.
            let Some(feature) = self.features.iter().find(|f| f.ops().label == key.1) else {
                continue;
            };
            let Some(name) = feature.primary(&entries) else {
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
        let feature = self.readers.iter().find(|f| f.ops().label == item.1);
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

    /// The messages that this signed record brings.
    pub fn messages(&self, record: EventId) -> Vec<EventId> {
        self.pages.get(&record).map_or(vec![record], |all| {
            all.iter().map(|message| message.event_id).collect()
        })
    }

    /// The one that stands for the record.
    pub fn first(&self, record: EventId) -> EventId {
        self.pages
            .get(&record)
            .map_or(record, |all| all[0].event_id)
    }

    pub fn record_of(&self, message: MessageRef) -> EventId {
        let mut pages = self.pages.iter();
        let page = pages.find(|(_, all)| all.contains(&message));
        page.map_or(message.event_id, |(&record, _)| record)
    }

    /// The content of a record with another text in it, as a bad disk could
    /// make it.
    pub fn other_body(
        &self,
        a: AudienceId,
        device: DeviceId,
        record: EventId,
        seq: u64,
    ) -> Vec<u8> {
        self.body(
            (
                a,
                MessageRef {
                    device,
                    event_id: record,
                },
            ),
            seq,
            super::chat_command::other_text,
        )
    }

    /// The content of a record, where `change` may put another content into
    /// each message.
    fn body(&self, (a, record): Id, seq: u64, change: fn(Vec<u8>) -> Vec<u8>) -> Vec<u8> {
        use lalia_proto::page::{Message, pack};
        let device = record.device;
        let payload = |event_id| change(self.payload((a, MessageRef { device, event_id })));
        let Some(all) = self.pages.get(&record.event_id) else {
            return payload(record.event_id);
        };
        let many = u64::try_from(all.len()).unwrap();
        let messages: Vec<_> = (seq - many..)
            .zip(all)
            .map(|(sequence, message)| Message {
                event: message.event_id,
                sequence,
                feature: FeatureLabel::Chat,
                payload: payload(message.event_id),
            })
            .collect();
        pack(&messages).unwrap()
    }

    pub fn is_page(&self, record: EventId) -> bool {
        self.pages.contains_key(&record)
    }

    pub fn in_page(&self, message: MessageRef) -> bool {
        self.pages.values().any(|all| all.contains(&message))
    }

    /// How many more messages than records there are because of pages.
    pub fn beside(&self) -> usize {
        self.pages.values().map(|all| all.len() - 1).sum()
    }

    /// Write these new posts as one page. They are from the hours before now,
    /// the oldest first, and some of them count as unread.
    pub async fn page(
        &mut self,
        p: &Peer,
        a: AudienceId,
        messages: &[MessageRef],
        counts: usize,
    ) -> Vec<Written> {
        let mut last = last_count(&p.node, a);
        let mut all = Vec::new();
        for (n, &id) in messages.iter().enumerate() {
            let back = i64::try_from(messages.len() - 1 - n).unwrap() * 3_600_000;
            let text = format!("message {n} {}", crate::search::IN_PAGE);
            let mut written = imported((a, id), text, p.now.saturating_sub(back), &mut last);
            if counts >> n & 1 == 0 {
                let mut payload = decode::<ChatPayload>(&written.fact.value).unwrap();
                if let ChatPayload::Post { count, .. } = &mut payload {
                    last = count.take().unwrap().prev;
                }
                written.fact.value = lalia_proto::wire::encode(&payload).unwrap();
            }
            self.record(&written);
            all.push(written);
        }
        let draft: Vec<_> = (all.iter())
            .map(|w| (w.fact.id.1.event_id, w.fact.value.clone()))
            .collect();
        let events: Vec<_> = draft.iter().map(|(event, _)| *event).collect();
        let high = p.node.inclusion_page(a, 0, 1).unwrap().0;
        let tries = std::cell::Cell::new(0);
        let write = || {
            tries.set(tries.get() + 1);
            p.node.write_page(a, draft.clone())
        };
        // A page that the disk refused left nothing here, or these would not
        // all be new.
        assert_eq!(p.act("commit", write).await, events);
        if tries.get() > 1 {
            self.seen.count(crate::PAGE_REFUSED);
        }
        let (_, _, rows) = p.node.inclusion_page(a, high, 1000).unwrap();
        let mut own = rows.iter().filter_map(|row| {
            let saved = p.node.record(a, row.key.id()).unwrap().unwrap();
            (row.origin.is_none() && saved.kind == lalia_core::sync::Kind::Entry)
                .then(|| saved.event.unwrap())
        });
        let page = own.next().expect("one record");
        assert!(own.next().is_none(), "a page is one record");
        drop(own);
        assert!(self.pages.insert(page, messages.to_vec()).is_none());
        // What is here already is not written again.
        let high = p.node.inclusion_page(a, 0, 1).unwrap().0;
        assert!(p.act("commit", write).await.is_empty());
        let (_, _, rows) = p.node.inclusion_page(a, high, 1000).unwrap();
        assert!(
            rows.iter()
                .all(|row| row.set != lalia_proto::sync::Set::Entries || row.origin.is_some())
        );
        all
    }

    pub fn payload(&self, id: Id) -> Vec<u8> {
        self.facts[&id].value.clone()
    }

    pub fn is_post(&self, id: Id) -> bool {
        let label = ChatFeature::LABEL;
        self.facts[&id].item == Some(Key(id.0, label, personal::key((label, id.1))))
    }

    /// Where this device keeps an entry, and since when.
    pub fn place(&self, p: &Peer, a: AudienceId, entry: &lalia_core::sync::Record) -> [u64; 2] {
        let saved = Device::read(&p.node, &Version::of(p), self, None).saved;
        let id = MessageRef {
            device: entry.signer,
            event_id: self.first(entry.event.unwrap()),
        };
        let mut rows = saved.entries.iter().filter(|e| !e.mark);
        let row = rows.find(|e| (e.chat, e.id) == (a, id)).unwrap();
        [row.nr, row.first]
    }

    /// Compare what this device shows with the model of each feature. Nobody
    /// has the key of the `locked` ones any more.
    pub fn check(&self, p: &Peer, home: AudienceId, settled: &[AudienceId], locked: &BTreeSet<Id>) {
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
            .readers
            .iter()
            .filter(|f| version.known.contains(&f.ops().label))
        {
            unread.extend(f.check(&p.node, &device, local, settled, &self.seen));
        }
        let winners = device.tape.winners();
        for &a in settled {
            assert!(device.ready(a));
            // The rows must come from all that was written, not only from
            // what this device happens to have.
            let saved = winners.values().filter(|e| e.id.0 == a);
            let written = self.facts.values();
            let written = written.filter(|e| e.id.0 == a && !locked.contains(&e.id));
            assert!(
                saved
                    .map(|e| (e.id, &e.value))
                    .eq(written.map(|e| (e.id, &e.value))),
                "{:?} does not have what was written in {a:?}",
                p.node.device_id()
            );
            self.check_previews(&p.node, a, locked);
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

    /// Records can pass the Link between pages. Each restart must spend at
    /// least one real arrival in this store, including those of other chats.
    pub(super) fn read_pages(
        &self,
        node: &Node,
        start: u64,
        fetch: impl FnMut(Option<&WindowCursor>, usize) -> WindowPage,
    ) -> WindowPage {
        let bound = self.facts.len().max(1);
        let page = submit::window::walk(bound, 50, fetch, |before, after| {
            assert!(u64::try_from(before).unwrap() >= start);
            let mut saved = node.observe_snapshot().unwrap();
            let latest = saved.next_summary_page(1).unwrap().unwrap().next_nr;
            assert!(
                after <= latest,
                "window ahead of the store: {after} > {latest}"
            );
        });
        assert!(!page.has_more, "window failed to terminate");
        page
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
        // The row that the model means, where the window has it.
        let page = self.read_pages(&p.node, device.saved.nr, |cursor, limit| {
            p.node.window::<ChatFeature>(a, cursor, limit).unwrap()
        });
        let key = &rows[end].0.2;
        let end_row = |row: &WindowRow| match row {
            WindowRow::Item { item_key, .. } | WindowRow::NotShown { item_key, .. } => {
                item_key == key
            }
        };
        let place = &page.places[page.rows.iter().position(end_row).unwrap()];
        let risen = p.node.read_marks(a, place, arrival).unwrap().unwrap();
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

    /// Half of the events that the next drawn write gets are one of these.
    pub fn takes_next(&self, events: &[EventId]) -> Option<EventId> {
        let pick = self.picks[self.facts.len() % self.picks.len()];
        // The low bits choose the write.
        let mut pick = Pick(pick.0.swap_bytes());
        (pick.next(2) == 1).then(|| pick.of(events)).flatten()
    }

    /// Whether the next step in the settings is a look at a chat.
    pub fn looks_next(&self) -> Option<Pick> {
        let mut pick = self.picks[self.facts.len() % self.picks.len()];
        (pick.next(2) == 1).then_some(pick)
    }

    /// The files that this device shows, by item.
    fn named(&self, p: &Peer, device: &Device) -> BTreeMap<Key, Vec<AttachmentRef>> {
        let known = Version::of(p).known;
        (self.readers.iter())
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
        named.retain(|_, files| !files.is_empty());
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
        let judged = files::check(
            self,
            p,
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
        for (cell, n) in files::JUDGED.into_iter().zip(judged) {
            self.seen.many(cell, n);
        }
    }

    /// Count what crossed the network, and in which order it arrived.
    pub fn count<'a>(&mut self, p: &Peer, posts: impl Iterator<Item = &'a Written>) {
        let device = Device::read(&p.node, &Version::of(p), self, None);
        let numbers = device.tape.live_numbers();
        let winners = device.tape.winners();
        for w in posts {
            let Some(nr) = numbers.get(&w.fact.id) else {
                continue;
            };
            if w.fact.id.1.device == p.node.device_id() {
                continue;
            }
            let cell = |what| format!("{} {} {what}", w.feature, w.command);
            let Some(feature) = self.features.iter().find(|f| f.name() == w.feature) else {
                // Reader vectors and granted clicks. Check the actual delivery
                // before crediting it, independently of the window check.
                let reader = self.readers.iter().find(|f| f.name() == w.feature).unwrap();
                let entries = &device.saved.entries;
                let entry = entries
                    .iter()
                    .find(|e| (e.chat, e.id) == w.fact.id)
                    .unwrap();
                if device.damaged.contains(&entry.nr.cast_signed()) {
                    continue;
                }
                assert_eq!(entry.feature, reader.ops().label, "{}", cell("received"));
                assert_eq!(entry.payload, w.fact.value, "{}", cell("received"));
                self.seen.count(cell("received"));
                continue;
            };
            self.seen.count(cell("received"));
            if matches!(
                decode(&w.fact.value),
                Ok(ChatPayload::Edit { origin: Some(now), .. }) if now.edited_ms.is_none()
            ) {
                self.seen.count(UNEDITED);
            }
            let writer = fixture_author(w.fact.id.1.device);
            if matches!(
                (w.feature, w.command, writer),
                ("Chat", "delete", AuthorId::Device(_))
            ) {
                self.seen.count(TAKEN_AWAY);
            }
            let Some(item) = w.fact.item.as_ref() else {
                continue;
            };
            // A Create always comes first. A replaced or unread change cannot count.
            let change = |f: &Fact<Payload>| winners.get(&f.id) == Some(&f) && !makes_item(f);
            let tied = !item.2.is_empty()
                && device.ready(item.0)
                && !device.failed.contains_key(item)
                && change(&w.fact)
                && self.facts.values().any(|f| {
                    f.item.as_ref() == Some(item)
                        && f.id.1.device != w.fact.id.1.device
                        && self.stamps[&f.id] == w.stamp
                        && change(f)
                        && feature.tied(&device, item, [w.fact.id.1, f.id.1])
                });
            if tied {
                self.seen.count(format!("{} tie", w.feature));
            }
            let close = |f: &Fact<Payload>| {
                let payload = decode(&f.value);
                matches!(payload, Ok(ChatPayload::Close { closed: true, .. }))
                    && f.item.as_ref() == Some(item)
                    && numbers.get(&f.id).is_some_and(|first| first < nr)
            };
            let after = match w.command {
                "vote" => Some("a vote after the close"),
                "close" => Some("a second close"),
                _ => None,
            };
            if let Some(what) = after.filter(|_| self.facts.values().any(close)) {
                self.seen.count(what);
            }
            if let Some((NotShown::Damaged, place)) = feature.own_row(&w.fact.value) {
                let timed = place == w.stamp;
                let what = if timed { "with a time" } else { "only an hour" };
                self.seen.count(format!("damaged, {what}"));
            }
            let Some(target) = feature.refers(&w.fact) else {
                continue;
            };
            let foreign = target.1.device != w.fact.id.1.device;
            // Entries of a later version have no command in this one.
            if let Some(rule) = feature.rules().iter().find(|r| r.command == w.command) {
                assert!(rule.references(), "{} cannot refer", cell("received"));
                assert!(!foreign || rule.foreign(), "{} forbidden", cell("foreign"));
            }
            // A restored device can lose a post after its edit went out.
            let Some(target_nr) = numbers.get(&target) else {
                assert!(!self.facts.contains_key(&target));
                continue;
            };
            self.seen.count(cell("refers"));
            self.seen.many(cell("foreign"), usize::from(foreign));
            self.seen.many(cell("same device"), usize::from(!foreign));
            self.seen.many(cell("early"), usize::from(target_nr > nr));
        }
    }
}
