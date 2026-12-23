//! Every registered feature takes part in the history over several devices.
//! What a device writes, and what every other device must then show, come
//! from the adapters and models of the kit for one device.
use super::Peer;
use hegel::{TestCase, generators as gs};
use lalia_contract::FeatureOps;
use lalia_core::CoreConfig;
use lalia_node::sync::Node;
use lalia_node::{
    ChatFeature, ChatStatus, CommandOutcome, CommandRefusal, CommandRequest, FeatureDef,
    UnreadCount, WindowPage,
};
use lalia_proto::chat::{AuthorId, MessageRef};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::pin::Pin;
use std::rc::Rc;

#[path = "features.rs"]
#[allow(dead_code)]
mod adapters;
#[path = "sync_peer_later.rs"]
mod later;
#[path = "saved_model.rs"]
#[allow(dead_code)]
mod model;
#[path = "sync_peer_older.rs"]
mod older;
#[path = "personal_model.rs"]
#[allow(dead_code)]
mod personal;
#[path = "saved_sql.rs"]
#[allow(dead_code)]
mod sql;
#[path = "saved_submit.rs"]
#[allow(dead_code)]
mod submit;

use adapters::*;
pub use adapters::{Fact, Key, Payload, Pick};
use submit::profile::fixture_author;

/// One signed entry, as its writer meant it.
#[derive(Clone)]
pub struct Written {
    pub stamp: i64,
    pub feature: &'static str,
    pub command: &'static str,
    pub fact: Fact<Payload>,
}

impl Written {
    /// A plain chat post by a test that builds its own request.
    pub fn post(id: Id, text: String, stamp: i64) -> Self {
        let mut payload = submit::post(text, None);
        if let lalia_proto::chat::ChatPayload::Post { posted_time_ms, .. } = &mut payload {
            *posted_time_ms = stamp;
        }
        Self {
            stamp,
            feature: "Chat",
            command: "post",
            fact: Fact {
                id,
                item: Some(Key(
                    id.0,
                    ChatFeature::LABEL,
                    personal::key((ChatFeature::LABEL, id.1)),
                )),
                value: lalia_proto::wire::encode(&payload).unwrap(),
            },
        }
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

/// It creates the item that it names, instead of changing another one.
pub fn makes_item(fact: &Fact<Payload>) -> bool {
    let id = fact.id.1;
    fact.item
        .as_ref()
        .is_some_and(|k| k.2 == personal::key((k.1, id)))
}

type Facts = BTreeMap<Id, Fact<Payload>>;

// The version of the app that a device runs.
pub struct Version {
    known: BTreeSet<FeatureLabel>,
}

impl Version {
    pub fn of(p: &Peer) -> Self {
        Self {
            known: p.core.features.iter().map(|f| f.label).collect(),
        }
    }
}

// Kept for a later version, or not yet read again by it.
fn waits(e: &sql::Entry) -> bool {
    e.item.is_empty() && e.stamp.is_none()
}

// The local numbers on a device just before it learnt more features.
struct Before {
    device: DeviceId,
    highest: u64,
    // By entry, with whether the old version could read it.
    numbers: BTreeMap<Id, (u64, bool)>,
}

impl Before {
    fn of(device: DeviceId, saved: &sql::Saved, known: impl Fn(&sql::Entry) -> bool) -> Self {
        let entries = saved.entries.iter();
        Self {
            device,
            highest: entries.clone().map(|e| e.nr).max().unwrap_or_default(),
            numbers: entries
                .map(|e| ((e.chat, e.id), (e.nr, known(e))))
                .collect(),
        }
    }
}

// What one device has saved, in the order that it arrived there.
struct Device {
    saved: sql::Saved,
    tape: Inputs,
    returned: BTreeSet<MessageRef>,
}

impl Device {
    // `fresh` is the entry that the running command is about to add.
    fn read(node: &Node, version: &Version, kit: &Kit, fresh: Option<Id>) -> Self {
        let facts = &kit.facts;
        let mut returned = BTreeSet::new();
        let snapshot = node.observe_snapshot().unwrap();
        let mut saved = sql::read(sql::pages(snapshot, 1000, None));
        saved.entries.sort_by_key(|e| e.nr);
        let chats = &saved.chats;
        let ready = |a| chats.get(&a).is_none_or(|c: &sql::Chat| c.next.is_none());
        let before = kit.before.as_ref();
        let before = before.filter(|b| b.device == node.device_id());
        if before.is_none() {
            kit.check_numbers(&saved.entries);
        }
        let tape = Inputs::numbered(saved.entries.iter().map(|e| {
            let id = (e.chat, e.id);
            // The time of a later operation can be readable without it.
            let later = facts.get(&id).is_some_and(|f| f.item.is_none());
            let unread = waits(e) || later && e.item.is_empty();
            // An entry that waited for its feature gets a new number when the
            // device can first read it. Nothing else changes a number here.
            if let Some(b) = before.filter(|_| !kit.sent_twice(id))
                && let Some(&(old, known)) = b.numbers.get(&id)
            {
                let kept = known || unread;
                assert!(
                    if kept { e.nr == old } else { e.nr > b.highest },
                    "{id:?} moved from {old} to {}",
                    e.nr
                );
            }
            assert!(e.first == e.nr || e.first < e.nr && kit.sent_twice(id));
            assert!(!e.mark);
            if let Some(stamp) = e.stamp {
                if e.id.device == node.device_id() && kit.lost.contains(&id) {
                    // It came back from another device, or was sent again.
                    if e.received == node.now_ms() {
                        returned.insert(e.id);
                    } else {
                        assert!(kit.sent_twice(id) || fresh == Some(id));
                    }
                }
                let receiver = Receiver {
                    device: node.device_id(),
                    now: node.now_ms(),
                    returned: &returned,
                };
                assert_eq!(e.received, received(Some(receiver), e.id, stamp));
            }
            let author = fixture_author(e.id.device);
            assert_eq!(e.author, lalia_proto::wire::encode(&author).unwrap());
            let mut found = Fact {
                id,
                item: Some(Key(e.chat, e.feature, e.item.clone())),
                value: e.payload.clone(),
            };
            let shown = version.known.contains(&e.feature);
            if unread {
                // Kept for a later version, or not yet read again by it.
                found.item = facts[&id].item.clone();
                assert!(later || !shown || !ready(e.chat), "unread entry {id:?}");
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
            found.item = found.item.filter(|_| shown);
            (e.nr, found)
        }));
        Self {
            saved,
            tape,
            returned,
        }
    }
    fn receiver(&self, node: &Node) -> Receiver<'_> {
        Receiver {
            device: node.device_id(),
            now: node.now_ms(),
            returned: &self.returned,
        }
    }
    fn ready(&self, a: AudienceId) -> bool {
        self.saved.chats.get(&a).is_none_or(|c| c.next.is_none())
    }
}

// The new entry, how far it marks a chat as read, and its command.
type Saved = (Written, Option<(AudienceId, u64)>, Given);
type Later<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Clone, Copy)]
struct Place<'a> {
    node: &'a Node,
    a: AudienceId,
    rooms: &'a [AudienceId],
    version: &'a Version,
    kit: &'a Kit,
    by: Writer<'a>,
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

struct Command<F: Exchange>(F::Request, EventId);

impl<F: Exchange<Command: Send, Refuse: Send>> Command<F> {
    fn request(&self) -> CommandRequest<F::Command> {
        let mut request = F::request(&self.0);
        request.action_id = hex::encode(self.1.as_bytes());
        request.explicit_event_id = Some(self.1);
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
    marks: BTreeMap<AudienceId, u64>,
    given: Vec<Given>,
}

trait Feature {
    fn name(&self) -> &'static str;
    fn commands(&self) -> &'static [&'static str];
    fn lives(&self, personal: bool) -> bool;
    fn changes(&self, fact: &Fact<Payload>) -> bool;
    fn refers(&self, fact: &Fact<Payload>) -> Option<Id>;
    fn ops(&self) -> FeatureOps;
    fn slots(&self) -> bool;
    fn write<'a>(&'a self, pick: Pick, place: Place<'a>) -> Later<'a, Saved>;
    /// Ask for a drawn change of a Slot that the device must still refuse.
    fn early<'a>(&'a self, pick: Pick, place: Place<'a>) -> Later<'a, ()>;
    fn share<'a>(
        &'a self,
        pick: Pick,
        other: (Writer<'a>, &'a Version),
        place: Place<'a>,
    ) -> Later<'a, Saved>;
    fn change<'a>(&'a self, pick: Pick, item: &'a Key, place: Place<'a>) -> Later<'a, Saved>;
    /// Repeat the command of an entry that this device has forgotten. The
    /// device can refuse it, because what it refers to can be gone as well.
    fn again<'a>(
        &'a self,
        fact: &Fact<Payload>,
        changed: bool,
        place: Place<'a>,
    ) -> Later<'a, Option<Saved>>;
    fn window(&self, node: &Node, a: AudienceId) -> WindowPage;
    fn check(
        &self,
        node: &Node,
        device: &Device,
        local: AuthorId,
        settled: &[AudienceId],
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
    /// then change as well. Both changes then get the next stamp.
    Shared(FeatureLabel, (DeviceId, i64), &'a Version),
    /// A drawn change of this item.
    Change(&'a Key),
    /// An entry of a later version of the app.
    Later(Pick),
}

// The local number of each row that counts as unread.
type Unread = BTreeMap<Key, u64>;

struct Of<F>(&'static str, PhantomData<F>);

impl<F: Exchange<Command: Send, Refuse: Send>> Of<F> {
    fn decide(
        tape: &Inputs,
        req: &F::Request,
        by: Writer,
        ready: bool,
    ) -> (model::Answer, Fact<Payload>) {
        let p = F::propose_by(tape, req, by);
        let answer = model::Actions::default().command(
            p.key,
            F::action(req),
            p.base,
            p.content,
            |_| p.original,
            model::Conditions {
                readable: true,
                ready,
                target: p.target,
                creator_only: p.creator_only,
                allow_deleted: p.allow_deleted,
                highest: tape.nr(),
                write_error: None,
            },
        );
        (answer, p.write)
    }

    // The first of the next drawn commands that the device may give and that
    // writes what is wanted.
    fn find(
        pick: Pick,
        seen: &Inputs,
        tape: &Inputs,
        (a, rooms): (AudienceId, &[AudienceId]),
        by: Writer,
        wanted: impl Fn(&Fact<Payload>) -> bool,
    ) -> Option<(F::Request, i64)> {
        (0..128).find_map(|n| {
            let req = F::choose(Pick(pick.0.wrapping_add(n)), a, rooms, seen, by);
            let (answer, write) = Self::decide(tape, &req, by, true);
            (answer == model::Answer::Write && wanted(&write)).then(|| (req, Self::stamp(&write)))
        })
    }

    fn stamp(write: &Fact<Payload>) -> i64 {
        F::wire_stamp(write.id.1, &write.value).unwrap()
    }

    // Hide the other items of the feature, so that only this one is chosen.
    fn find_change(
        pick: Pick,
        item: &Key,
        tape: &Inputs,
        at: (AudienceId, &[AudienceId]),
        by: Writer,
    ) -> Option<(F::Request, i64)> {
        let others: BTreeSet<_> = of_feature(tape, F::LABEL)
            .filter(|(_, key, _)| *key != item)
            .map(|(id, ..)| id)
            .collect();
        let seen = tape.excluding(|id| others.contains(id));
        Self::find(pick, &seen, tape, at, by, |w| w.item.as_ref() == Some(item))
    }

    // The network can add entries between the choice and the commit. The
    // number of the new entry says which ones the command has seen.
    async fn send(&self, req: F::Request, before: &mut Device, place: Place<'_>) -> Option<Saved> {
        let Place {
            node,
            a,
            version,
            kit,
            by,
            ..
        } = place;
        let id = (a, by.id.unwrap());
        let given = Command::<F>(req.clone(), id.1.event_id);
        let request = given.request();
        let command = F::command(&request.command);
        // A read position also waits for the chat that it is in.
        let mut audiences = std::iter::once(a).chain(F::read_mark(&req).map(|(chat, _)| chat));
        let unread = audiences.find(|&chat| !before.ready(chat));
        let action = request.action_id.clone();
        let outcome = node.command::<F>(request).await.unwrap();
        let after = Device::read(node, version, kit, Some(id));
        // Only a step of this history can make a chat ready.
        assert!(unread.is_none_or(|chat| !after.ready(chat)));
        let answer = |n| {
            let receiver = Some(after.receiver(node));
            Self::decide(
                &after.tape.prefix(n),
                &req,
                Writer { receiver, ..by },
                unread.is_none(),
            )
        };
        match outcome {
            CommandOutcome::Done {
                device,
                event_id,
                nr,
                replayed,
            } => {
                assert_eq!((device, event_id), (id.1.device, id.1.event_id));
                assert!(!replayed);
                let nr = u64::try_from(nr).unwrap();
                let (answer, fact) = answer(nr - 1);
                assert_eq!(answer, model::Answer::Write);
                let mut entries = after.saved.entries.iter();
                let entry = entries.find(|e| e.nr == nr).unwrap();
                let saved = after.tape.winner(&id).unwrap();
                assert_eq!((entry.chat, entry.id), id);
                assert!(*saved == fact, "{} {command}: {saved:?} {fact:?}", self.0);
                let stamp = F::wire_stamp(id.1, &fact.value).unwrap();
                assert_eq!(entry.stamp, Some(stamp));
                let read = F::read_mark(&req)
                    .map(|(chat, item)| (chat, creates(&after.tape.prefix(nr - 1))[&(chat, item)]));
                let written = Written {
                    stamp,
                    feature: self.0,
                    command,
                    fact,
                };
                let given = Given {
                    id: id.1,
                    nr,
                    twice: false,
                    command: Rc::new(given),
                };
                Some((written, read, given))
            }
            CommandOutcome::Refused(why) => {
                if after.tape.winner(&id).is_some() {
                    // It came back. The device knows the entry but not its
                    // command.
                    assert!(matches!(why, CommandRefusal::Conflict(_)), "{why:?}");
                    return None;
                }
                if let CommandRefusal::NotOpenYet { done, total } = &why {
                    let chat = unread.expect("refused in a chat that is ready");
                    assert_eq!((*done, *total), before.saved.chats[&chat].progress);
                }
                let mut sent = after.saved.sent.keys();
                assert!(!sent.any(|(chat, _, name)| *chat == a && *name == action));
                let why = model::Answer::Refuse(submit::refused(why, F::refusal));
                assert!(
                    (before.tape.nr()..=after.tape.nr()).any(|n| answer(n).0 == why),
                    "{} {command}: unexpected {why:?}",
                    self.0
                );
                *before = after;
                None
            }
        }
    }
}

impl<F: Exchange<Command: Send, Refuse: Send>> Feature for Of<F> {
    fn name(&self) -> &'static str {
        self.0
    }
    fn commands(&self) -> &'static [&'static str] {
        F::COMMANDS
    }
    fn lives(&self, personal: bool) -> bool {
        F::lives(personal)
    }
    fn changes(&self, fact: &Fact<Payload>) -> bool {
        F::changes(fact)
    }
    fn refers(&self, fact: &Fact<Payload>) -> Option<Id> {
        F::refers(fact)
    }
    fn ops(&self) -> FeatureOps {
        FeatureOps::of::<F>()
    }
    fn slots(&self) -> bool {
        F::NEVER.iter().all(|(cell, _)| *cell != "fold:slot")
    }

    fn write<'a>(&'a self, mut pick: Pick, place: Place<'a>) -> Later<'a, Saved> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            // The device can also refuse. The simplest write must then work.
            for _ in 0..2 {
                let receiver = Some(before.receiver(place.node));
                let req = F::choose(pick, a, rooms, &before.tape, Writer { receiver, ..by });
                if let Some(saved) = self.send(req, &mut before, place).await {
                    return saved;
                }
                pick = Pick(0);
            }
            panic!("{}: the simplest write was refused", self.0)
        })
    }
    fn early<'a>(&'a self, pick: Pick, place: Place<'a>) -> Later<'a, ()> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            let receiver = Some(before.receiver(place.node));
            let by = Writer { receiver, ..by };
            let req = (0..128)
                .map(|n| F::choose(Pick(pick.0.wrapping_add(n)), a, rooms, &before.tape, by))
                .find(|req| F::propose_by(&before.tape, req, by).target == model::Target::Slot)
                .unwrap();
            let saved = self.send(req, &mut before, place).await;
            assert!(saved.is_none(), "{}: wrote in an unread chat", self.0);
        })
    }
    fn again<'a>(
        &'a self,
        fact: &Fact<Payload>,
        changed: bool,
        place: Place<'a>,
    ) -> Later<'a, Option<Saved>> {
        let req = F::again(fact, changed);
        Box::pin(async move {
            let mut before = Device::read(place.node, place.version, place.kit, None);
            self.send(req, &mut before, place).await
        })
    }
    fn share<'a>(
        &'a self,
        pick: Pick,
        (other, version): (Writer<'a>, &'a Version),
        place: Place<'a>,
    ) -> Later<'a, Saved> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            let receiver = Some(before.receiver(place.node));
            let by = Writer { receiver, ..by };
            let tape = &before.tape;
            // An older app cannot, for example, mark a post that it only keeps.
            let entries = before.saved.entries.iter();
            let kept: BTreeSet<_> = entries
                .filter(|e| !version.known.contains(&e.feature))
                .map(|e| (e.chat, e.id))
                .collect();
            let none = BTreeSet::new();
            let found = Self::find(pick, tape, tape, (a, rooms), by, |write| {
                let mut then = tape.prefix(tape.nr());
                then.accept(write.clone());
                let item = write.item.as_ref().unwrap();
                // The next change of either device must come right after it.
                // The fold can ignore a write, and one clock can be later.
                [(by, &none), (other, &kept)].into_iter().all(|(by, kept)| {
                    let next = Writer {
                        id: by.id.map(|id| MessageRef {
                            event_id: submit::common::seed_event(u64::MAX),
                            ..id
                        }),
                        ..by
                    };
                    let seen = then.excluding(|id| kept.contains(id));
                    let change = Self::find_change(pick, item, &seen, (a, rooms), next);
                    change.is_some_and(|(_, stamp)| stamp == Self::stamp(write) + 1)
                })
            });
            let (req, _) = found.unwrap_or_else(|| panic!("{}: no item for two devices", self.0));
            self.send(req, &mut before, place).await.unwrap()
        })
    }
    fn change<'a>(&'a self, pick: Pick, item: &'a Key, place: Place<'a>) -> Later<'a, Saved> {
        Box::pin(async move {
            let Place { a, rooms, by, .. } = place;
            let mut before = Device::read(place.node, place.version, place.kit, None);
            let receiver = Some(before.receiver(place.node));
            let by = Writer { receiver, ..by };
            let found = Self::find_change(pick, item, &before.tape, (a, rooms), by);
            let (req, _) = found.unwrap_or_else(|| panic!("{}: no change of {item:?}", self.0));
            self.send(req, &mut before, place).await.unwrap()
        })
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
    ) -> Unread {
        let Device { saved, tape, .. } = device;
        let members: Vec<_> = tape
            .memberships()
            .into_iter()
            .map(|((id, key), m)| (*id, key.clone(), m))
            .collect();
        let row = |item: &sql::Item| {
            let key = Key(item.chat, F::LABEL, item.key.clone());
            (key, F::row(item, &members))
        };
        let expected = F::project_at(tape, Some(local), Some(device.receiver(node)));
        let mut unread = Unread::new();
        for &a in saved.chats.keys().filter(|a| device.ready(**a)) {
            let items = || {
                let of = |i: &&sql::Item| i.chat == a && i.feature == F::LABEL;
                saved.items.iter().filter(of)
            };
            let stored: Vec<_> = items().map(row).collect();
            let rows = expected.rows.get(&a).map_or(&[][..], Vec::as_slice);
            assert!(
                stored == rows,
                "{} rows differ on {:?} in {a:?}",
                self.0,
                node.device_id()
            );
            let counted = items().filter(|i| i.unread > 0);
            unread.extend(counted.map(|i| (row(i).0, i.unread)));
        }
        let wanted = expected.unread.into_iter();
        assert_eq!(unread, wanted.filter(|(k, _)| device.ready(k.0)).collect());
        if settled.is_empty() {
            return unread;
        }
        let primary = primaries(saved.entries.iter().filter_map(|e| {
            let stamp = e.stamp?;
            Some((Key(e.chat, e.feature, e.item.clone()), stamp, e.id))
        }));
        for &a in settled {
            let bound = saved.items.len().max(1);
            let page = submit::pages(bound, 50, |cursor, limit| {
                let page = node.window::<F>(a, cursor, limit).unwrap();
                assert!(!page.has_more || page.rows.len() == limit);
                page
            });
            assert!(matches!(page.status, ChatStatus::Ready { .. }));
            sql::window_rows(a, F::LABEL, &saved.items, page.rows, |item| {
                let (_, _, id) = primary[&Key(a, F::LABEL, item.key.clone())];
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
    fn add<F: Exchange<Command: Send, Refuse: Send>>(all: &mut Vec<Box<dyn Feature>>) {
        let path = std::any::type_name::<F>().split('<').next().unwrap();
        let name = path.rsplit("::").next().unwrap();
        all.push(Box::new(Of::<F>(name, PhantomData)));
    }
    let mut all = Vec::<Box<dyn Feature>>::new();
    macro_rules! each {
        ($($label:ident => $feature:ty,)+) => { $(
            all.push(Box::new(Of::<$feature>(stringify!($label), PhantomData)));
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
    // Entries kept by a running device, and how many of them came from one
    // device and went on to another.
    kept: usize,
    relayed: usize,
    // Commands given again to a device that knew them. Of some, the device
    // had forgotten the first entry and written a second one.
    pub repeated: usize,
    pub repeated_twice: usize,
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
        self.kept += other.kept;
        self.relayed += other.relayed;
        self.repeated += other.repeated;
        self.repeated_twice += other.repeated_twice;
    }
    pub fn check(&self) {
        for (key, n) in &self.commands {
            eprintln!("peer-feature {key:?} {n:?}");
        }
        eprintln!("peer-tie {:?}", self.ties);
        eprintln!("peer-unread {:?}", self.unread);
        eprintln!(
            "peer-repeat {} twice={}",
            self.repeated, self.repeated_twice
        );
        eprintln!(
            "peer-older {:?} kept={} relayed={}",
            self.older, self.kept, self.relayed
        );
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
            ("repeated".to_owned(), self.repeated),
            ("repeated twice".to_owned(), self.repeated_twice),
        ];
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
            if f.slots() {
                let n = self.unread.get(name).copied().unwrap_or_default();
                cells.push((format!("{name} unread"), n));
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
    facts: Facts,
    stamps: BTreeMap<Id, i64>,
    // Selects the device and the feature that it lacks.
    older: Pick,
    // That device, and how many more times it restarts without them.
    outdated: Option<(usize, usize)>,
    before: Option<Before>,
    // How far each device has marked each chat as read by itself.
    marks: BTreeMap<(u8, AudienceId), u64>,
    // The commands that each device has committed, in their order.
    given: BTreeMap<u8, Vec<Given>>,
    // Own entries that a device forgot, while others still have them.
    lost: BTreeSet<Id>,
    // Of two entries with one event, the one that must lose everywhere.
    losers: BTreeMap<EntryHash, Written>,
    // The event of each such pair so far. The winner can get a new number.
    contests: Vec<Id>,
    pub seen: Seen,
}

impl Default for Kit {
    fn default() -> Self {
        Self {
            features: registered(),
            picks: vec![Pick(0)],
            facts: Facts::new(),
            stamps: BTreeMap::new(),
            older: Pick(0),
            outdated: None,
            before: None,
            marks: BTreeMap::new(),
            given: BTreeMap::new(),
            lost: BTreeSet::new(),
            losers: BTreeMap::new(),
            contests: Vec::new(),
            seen: Seen::default(),
        }
    }
}

impl Kit {
    pub fn draw(&mut self, tc: &TestCase) {
        self.older = Pick(tc.draw(gs::integers()));
        self.picks = (0..64).map(|_| Pick(tc.draw(gs::integers()))).collect();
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
        let version = Version::of(p);
        let device = Device::read(&p.node, &version, self, None);
        let known = |label| version.known.contains(&label);
        self.before = Some(Before::of(p.node.device_id(), &device.saved, |e| {
            known(e.feature)
        }));
        for e in device.saved.entries.iter().filter(|e| !known(e.feature)) {
            self.seen.kept += 1;
            // The first device has the only Link to each of the others.
            let relayed = p.seed == 1 && devices == 3 && e.id.device != p.node.device_id();
            self.seen.relayed += usize::from(relayed);
        }
        core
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
            node: &p.node,
            a,
            rooms,
            version: &version,
            kit: self,
            by: Writer {
                author: fixture_author(id.device),
                now: p.now,
                id: Some(id),
                receiver: None,
            },
        };
        let mut names = Vec::new();
        for f in self.features.iter().filter(|f| f.lives(home) && f.slots()) {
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

    /// Let one device write one entry in `a`, with the given event. It can
    /// refuse only what it is asked again.
    pub async fn write(
        &mut self,
        p: &Peer,
        a: AudienceId,
        rooms: &[AudienceId],
        id: MessageRef,
        ask: Ask<'_>,
    ) -> Option<Written> {
        let mut pick = self.picks[self.facts.len() % self.picks.len()];
        let home = !rooms.contains(&a);
        if let Ask::Later(pick) = ask {
            return Some(self.later(pick, p, (a, id), home).await);
        }
        let version = Version::of(p);
        let able: Vec<_> = (self.features.iter())
            .filter(|f| f.lives(home) && version.known.contains(&f.ops().label))
            .collect();
        let writer = |device, now| Writer {
            author: fixture_author(device),
            now,
            id: Some(MessageRef { device, ..id }),
            receiver: None,
        };
        let place = Place {
            node: &p.node,
            a,
            rooms,
            version: &version,
            kit: self,
            by: writer(id.device, p.now),
        };
        let of = |label| able.iter().find(|f| f.ops().label == label);
        let (written, read, given) = match ask {
            Ask::Any => {
                let feature = able[pick.next(able.len())];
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
            Ask::Change(item) => of(item.1).unwrap().change(pick, item, place).await,
            Ask::Later(_) => unreachable!("written above"),
        };
        if let Some((chat, nr)) = read {
            let mark = self.marks.entry((p.seed, chat)).or_default();
            *mark = (*mark).max(nr);
        }
        self.given.entry(p.seed).or_default().push(given);
        // Of two entries with one event, the caller knows the winner.
        if !self.facts.contains_key(&written.fact.id) {
            self.record(&written);
        }
        Some(written)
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
        assert!(first.is_subset(&unused), "{first:?} {unused:?}");
        // One more is unused for each further time that an event was sent.
        let again = moved.iter().map(|e| {
            let id = (e.chat, e.id);
            self.contests.iter().filter(|&&c| c == id).count() - 1
        });
        assert!(
            unused.len() - first.len() <= again.sum(),
            "{first:?} {unused:?}"
        );
    }

    fn sent_twice(&self, id: Id) -> bool {
        self.contests.contains(&id)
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
        // Its writer can send it again, and then no first version comes back.
        self.lost.remove(&id);
    }

    /// How far this device has marked each chat as read by itself.
    pub fn marks(&self, seed: u8) -> BTreeMap<AudienceId, u64> {
        self.marks
            .iter()
            .filter_map(|(&(d, a), &nr)| (d == seed).then_some((a, nr)))
            .collect()
    }

    pub fn copied(&self, seed: u8) -> Copied {
        Copied {
            marks: self.marks(seed),
            given: self.given.get(&seed).cloned().unwrap_or_default(),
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

    /// An older store is back, with its marks and without these entries.
    pub fn put_back(&mut self, p: &Peer, copy: Copied, lost: impl Iterator<Item = Id>) {
        let (seed, own) = (p.seed, p.node.device_id());
        if self.before.as_ref().is_some_and(|b| b.device == own) {
            // What it forgot comes back with other numbers. What it learnt
            // to read since the copy, it must learn again.
            let snapshot = p.node.observe_snapshot().unwrap();
            let saved = sql::read(sql::pages(snapshot, 1000, None));
            self.before = Some(Before::of(own, &saved, |e| !waits(e)));
        }
        self.marks.retain(|&(d, _), _| d != seed);
        self.marks
            .extend(copy.marks.into_iter().map(|(a, nr)| ((seed, a), nr)));
        self.given.insert(seed, copy.given);
        self.lost.retain(|id| id.1.device != own);
        self.lost.extend(lost);
    }

    /// The first page of every feature that this device knows.
    pub fn pages(&self, p: &Peer, a: AudienceId) -> BTreeMap<FeatureLabel, WindowPage> {
        (self.features.iter().map(|f| (f, f.ops().label)))
            .filter(|(_, label)| p.core.features.iter().any(|f| f.label == *label))
            .map(|(f, label)| (label, f.window(&p.node, a)))
            .collect()
    }

    /// The item whose tick is about this entry, if there is one now. A
    /// Create stands for its item. In a Slot, the last entry does. A change can
    /// come back before the Create that it names. Then no window shows it.
    pub fn stands_for(&self, p: &Peer, id: Id) -> Option<Key> {
        let item = self.facts[&id].item.as_ref()?;
        let feature = self.features.iter().find(|f| f.ops().label == item.1);
        if feature.unwrap().changes(&self.facts[&id]) {
            return None;
        }
        if !p.core.features.iter().any(|f| f.label == item.1) {
            return None;
        }
        let snap = p.node.observe_snapshot().unwrap();
        let held = snap.accepted_ids(id.0, 1000).unwrap();
        let entries = held.into_iter().filter_map(|(device, event_id)| {
            let other = MessageRef { device, event_id };
            let fact = &self.facts[&(id.0, other)];
            (fact.item.as_ref() == Some(item)).then(|| {
                let stamp = self.stamps[&(id.0, other)];
                (item.clone(), stamp, other)
            })
        });
        let (_, _, last) = primaries(entries).remove(item)?;
        (last == id.1).then(|| item.clone())
    }

    pub fn is_post(&self, id: Id) -> bool {
        let label = ChatFeature::LABEL;
        self.facts[&id].item == Some(Key(id.0, label, personal::key((label, id.1))))
    }

    /// Compare what this device shows with the model of each feature.
    pub fn check(&self, p: &Peer, home: AudienceId, settled: &[AudienceId]) {
        let version = Version::of(p);
        let device = Device::read(&p.node, &version, self, None);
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
            unread.extend(f.check(&p.node, &device, local, settled));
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
            return;
        }
        let mine = self.marks(p.seed);
        let mut settings = if trust.rights(p.node.device_id(), home).reads {
            settings::effects(&device.tape, home)
        } else {
            sql::Settings::default()
        };
        settings.arrivals = mine.clone();
        assert_eq!(device.saved.settings, settings);
        // An item has no place yet while its chat still has to read it.
        let mut creates = creates(&device.tape);
        for e in device.saved.entries.iter().filter(|e| waits(e)) {
            creates.remove(&(e.chat, (e.feature, e.id)));
        }
        let mut read = mine;
        for (&chat, (feature, key)) in &settings.references {
            let item = (*feature, personal::message(key).unwrap());
            let here = creates.get(&(chat, item)).copied().unwrap_or_default();
            let mark = read.entry(chat).or_default();
            *mark = (*mark).max(here);
        }
        assert_eq!(device.saved.read_thresholds, read);
        for &a in settled {
            let mark = read.get(&a).copied().unwrap_or_default();
            let count = unread.iter().filter(|(k, nr)| k.0 == a && **nr > mark);
            let count = u64::try_from(count.count().min(1000)).unwrap();
            assert_eq!(p.node.chat_state(a).unwrap().1, UnreadCount::Known(count));
        }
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
            if w.fact.item.is_none() {
                continue;
            }
            let same = self.facts.values().filter(|f| f.item == w.fact.item);
            let tied = same
                .filter(|f| f.id.1.device != w.fact.id.1.device)
                .any(|f| numbers.contains_key(&f.id) && self.stamps[&f.id] == w.stamp);
            *self.seen.ties.entry(w.feature).or_default() += usize::from(tied);
            let feature = self.features.iter().find(|f| f.name() == w.feature);
            let Some(target) = feature.unwrap().refers(&w.fact) else {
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
