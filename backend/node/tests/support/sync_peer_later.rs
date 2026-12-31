//! Entries of a later version of the app. Every device must keep them and
//! pass them on. A kind that nobody here knows has a line of its own, or
//! marks the message that it changes. One that nobody uses any more shows
//! nothing. A post with one more field is shown, and says that it has more
//! if the field must be understood. So does one that claims to come from
//! outside, unless a bridge wrote it. The writer of a post with a later field
//! counts as it likes: without a count in range it is never unread. A vote or
//! a close with one more field counts for nothing until the app is updated. It
//! also votes for a choice that the poll does not have, and closes with numbers
//! for other choices: no command here does.
use super::*;
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, ItemAim, ItemEntry, ItemRowView, ReductionPlan,
    SummaryEffectFn,
};
use lalia_node::{NotesFeature, PersonalFeature, PersonalPayload};
use lalia_proto::chat::{ChatPayload, Count, Poll, PollChoice};
use lalia_proto::notes::{self, Change, Character, Create, Delete, NotePayload, Put};
use lalia_proto::personal::Setting;
use lalia_proto::wire::{decode, encode};
use std::marker::PhantomData;

const MESSAGE: &str = "later message";
const CHANGE: &str = "later change";
const DELETE: &str = "half known delete";
const BEGINNING: &str = "half known beginning";
const WORDS: &str = "half known change";
const RETIRED: &str = "retired kind";
const CLAIM: &str = "claimed origin";
const MUST_KNOW: &str = "field that must be known";
const SETTING: &str = "later setting";
const HALF: &str = "half known setting";
const LEVEL: &str = "later alert level";
pub const HALF_EDIT: &str = "half known edit";
/// It replaces any text. The later version can do that.
const EDIT: &str = "edit with a field that may be ignored";
const KINDS: [&str; 8] = [
    MESSAGE, CHANGE, DELETE, RETIRED, MUST_KNOW, CLAIM, HALF_EDIT, EDIT,
];
/// What a note can get. The first as often as the others together.
const NOTES: [&str; 4] = [WORDS, DELETE, CHANGE, BEGINNING];
const HALF_VOTE: &str = "half known vote";
const HALF_CLOSE: &str = "half known close";
const WRONG_VOTE: &str = "vote for no choice";
const WRONG_CLOSE: &str = "close with other numbers";
const ON_POLLS: [&str; 4] = [HALF_VOTE, HALF_CLOSE, WRONG_VOTE, WRONG_CLOSE];
/// The names of the posts, and the count that each one carries.
const COUNTS: [(&str, Option<i64>); 5] = [
    ("later field, no count", None),
    ("later field, count 0", Some(0)),
    ("later field, count below 0", Some(-1)),
    (
        "later field, count beyond the end",
        Some(model::MAX_STAMP + 1),
    ),
    ("later field, count used before", Some(1)),
];

pub fn all() -> Vec<(&'static str, &'static str)> {
    let mut all = vec![
        ("Personal", SETTING),
        ("Personal", HALF),
        ("Personal", LEVEL),
    ];
    all.extend(NOTES.map(|name| ("Notes", name)));
    all.extend(KINDS.map(|name| ("Chat", name)));
    all.extend(ON_POLLS.map(|name| ("Chat", name)));
    all.extend(COUNTS.map(|(name, _)| ("Chat", name)));
    all.extend([("App", "root"), ("App", "child")]);
    all
}

/// A feature in its later version. It writes the given bytes. With the flag
/// it is the reader of that version, which knows `plain::MUST_KNOW`.
struct Later<F, const READS: bool = false>(PhantomData<F>);

impl<F: FeatureDef, const READS: bool> FeatureDef for Later<F, READS> {
    type State = F::State;
    type Decoded = F::Decoded;
    type Command = Payload;
    type Refuse = &'static str;
    const LABEL: FeatureLabel = F::LABEL;
    const VIEW_VERSION: u32 = F::VIEW_VERSION.wrapping_add(READS as u32);
    const REDUCTION: Option<ReductionPlan<Self::Decoded>> = F::REDUCTION;
    const SHOWS_WITHOUT_CREATE: bool = F::SHOWS_WITHOUT_CREATE;
    const COUNTS_CREATES: bool = F::COUNTS_CREATES;
    const WRITES_FOLLOW: bool = F::WRITES_FOLLOW;
    const SUMMARY_EFFECT: Option<SummaryEffectFn<Self::State>> = F::SUMMARY_EFFECT;

    fn aim(payload: &[u8]) -> (ItemAim, i64, Self::Decoded) {
        if READS {
            return F::aim(&without_field(payload));
        }
        F::aim(payload)
    }
    fn count(decoded: &Self::Decoded) -> Option<i64> {
        F::count(decoded)
    }
    fn who(entry: &ItemEntry<'_, Self::Decoded>) -> lalia_contract::WriteWho {
        F::who(entry)
    }
    fn start(create: Option<&ItemEntry<'_, Self::Decoded>>) -> Option<Self::State> {
        F::start(create)
    }
    fn add(state: &mut Self::State, entry: &ItemEntry<'_, Self::Decoded>) {
        F::add(state, entry);
    }
    fn show(state: &Self::State, local: Option<AuthorId>) -> ItemRowView {
        F::show(state, local)
    }
    fn recipients(state: &Self::State, local: AuthorId) -> Option<lalia_contract::Recipients> {
        F::recipients(state, local)
    }
    fn mentioned(state: &Self::State) -> Option<&[lalia_proto::ids::MemberId]> {
        F::mentioned(state)
    }
    fn writer(data: &[u8]) -> Option<(u64, Option<String>)> {
        F::writer(data)
    }
    fn files(state: &Self::State) -> Vec<lalia_contract::FileRef> {
        F::files(state)
    }
    fn file_names(data: &[u8]) -> Option<Vec<String>> {
        F::file_names(data)
    }
    fn view_fingerprint(view: &ItemRowView) -> [u8; 32] {
        F::view_fingerprint(view)
    }
    // The test writes prepared bytes with their own time, without a grant or a lookup of originals.
    fn command_op(_: &Payload) -> &'static str {
        "later"
    }
    fn command_target(_: &Payload) -> CommandTarget {
        CommandTarget::New {
            draft_scope: Vec::new(),
        }
    }
    // The bytes are written before, so their time is the asked one.
    fn requested_time_ms(payload: &Payload) -> Option<i64> {
        Some(Self::aim(payload).1)
    }
    fn command_fingerprint(payload: &Payload) -> Result<Vec<u8>, Self::Refuse> {
        Ok(payload.clone())
    }
    fn decide(
        _: Option<&Self::State>,
        _: Option<&Self::State>,
        _: &CommandContext<'_>,
        payload: &Payload,
    ) -> DecideResult<Self::Refuse> {
        DecideResult::Write(payload.clone())
    }
}

async fn send<F: FeatureDef<Command: Send, Refuse: Send>>(node: &Node, w: &Written) {
    let (chat, id) = w.fact.id;
    send_payload::<F>(node, chat, id.event_id, w.fact.value.clone()).await;
}

async fn send_payload<F: FeatureDef<Command: Send, Refuse: Send>>(
    node: &Node,
    chat: AudienceId,
    event: EventId,
    command: Payload,
) {
    let request = CommandRequest {
        chat,
        action_id: hex::encode(event.as_bytes()),
        explicit_event_id: Some(event),
        base_nr: None,
        base_fingerprint: None,
        command,
    };
    let outcome = node.command::<Later<F>>(request).await.unwrap();
    assert!(
        matches!(
            outcome,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ),
        "{outcome:?}"
    );
}

// The name of the entry, the key of its note and its bytes.
type LaterNote = (&'static str, Vec<u8>, Payload);

/// One more field at the end of the last map of an entry.
fn with_field(mut value: Payload, map: usize, field: &[u8]) -> Payload {
    value[map] += 1;
    value.extend(field);
    value
}

/// What the entry says to a reader who knows the field.
fn without_field(payload: &[u8]) -> Payload {
    let mut value = payload.to_vec();
    if value.ends_with(chat::plain::MUST_KNOW) {
        value.truncate(value.len() - chat::plain::MUST_KNOW.len());
        // The map in `[kind, {...}]`.
        value[2] -= 1;
    }
    value
}

/// The rules for notes in the version that knows the field.
pub(super) fn note_rules() -> FeatureOps {
    FeatureOps::of::<Later<NotesFeature, true>>()
}

/// An entry as that version reads it, if it is one of a note.
pub(super) fn updated(fact: &Fact<Payload>) -> Fact<Payload> {
    let mut fact = fact.clone();
    let id = fact.id.1;
    if let Some(Key(_, FeatureLabel::Notes, item)) = &mut fact.item {
        fact.value = without_field(&fact.value);
        if item.is_empty() {
            *item = personal::key((FeatureLabel::Notes, id));
        }
    }
    fact
}

/// The wrong ones are understood in full and make no sense.
fn on_poll(wrong: bool) -> &'static [u8] {
    if wrong {
        chat::MAY_IGNORE
    } else {
        chat::plain::MUST_KNOW
    }
}

// These operations name signed originals. They can arrive
// before their targets or after another version has displaced them.
#[derive(Clone, Copy)]
pub enum AppBody {
    Record(u32),
    Data(u32, &'static [u8]),
    Link(lalia_proto::app::Root),
    OtherFormat,
    Dated(u32, &'static [u8]),
}

#[derive(Clone, Copy)]
pub struct AppWrite {
    pub root: Option<lalia_proto::app::Root>,
    pub body: Option<AppBody>,
    pub stamp: i64,
    pub size: usize,
    pub shape: Shape,
}

impl AppWrite {
    // Queue independent originals on the ordinary writer while offline.
    // Each has its own signature, event and receipt.
    pub(crate) async fn send_batch(self, node: &Node, chat: AudienceId, events: &[EventId]) {
        let payload = self.payload();
        for batch in events.chunks(32) {
            n0_future::join_all(batch.iter().map(|&event| {
                send_payload::<lalia_node::AppFeature>(node, chat, event, payload.clone())
            }))
            .await;
        }
    }

    pub(crate) fn payload(self) -> Payload {
        if let Some(operation) = self.body {
            use lalia_proto::app::{Body, Cause, Operation, dated};
            let package = [[7; 32].as_slice(), b"a-1"].concat();
            let (package, format, kind, data, link) = match operation {
                AppBody::Record(kind) => (package, 1, kind, &[][..], None),
                AppBody::Data(kind, data) => (package, 1, kind, data, None),
                AppBody::Link(link) => (package, 1, 1, &[][..], Some(link)),
                AppBody::OtherFormat => (package, 7, 0, &[][..], None),
                AppBody::Dated(kind, data) => (
                    [[8; 32].as_slice(), b"dates"].concat(),
                    dated::FORMAT,
                    kind,
                    data,
                    None,
                ),
            };
            return encode(&Operation {
                stamp_ms: self.stamp,
                package: &package,
                format,
                kind,
                body: &Body::encode(data, link.as_slice()).unwrap(),
                root: self.root,
                cause: Some(Cause::Click),
            })
            .unwrap();
        }
        let reference = self.root.map(|root| {
            let message = MessageRef {
                device: root.device,
                event_id: root.event,
            };
            (root.audience, message, root.hash)
        });
        app::payload(self.stamp, reference, self.size, self.shape)
    }

    pub fn shown(self, device: DeviceId) -> lalia_node::AppItem {
        chat::plain::app::operation(&self.payload())
            .unwrap()
            .shown(fixture_author(device))
    }
}

#[test]
fn records_stream_all_groups_and_resolve_only_exact_originals() {
    use crate::{Channel, History, evidence, worker};
    use lalia_node::sync::app_reader::{Operation, Selection, Update};
    use lalia_proto::app::Root;

    let run = async {
        let dir = tempfile::tempdir().unwrap();
        let start = AppWrite {
            stamp: 3_600_000,
            root: None,
            body: Some(AppBody::Record(70)),
            size: 0,
            shape: Shape::Plain,
        };
        let mut h = History::new(dir.path(), [start.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let first = h.send_app(0, Channel, start, totals).await;
        let second = AppWrite {
            stamp: start.stamp + 1,
            body: Some(AppBody::Record(71)),
            ..start
        };
        let other = h.send_app(0, Channel, second, totals).await;
        let change = |root, offset: i64| AppWrite {
            root: Some(root),
            body: Some(AppBody::Record(72)),
            stamp: start.stamp - offset,
            ..start
        };
        let early = h.send_app(0, Channel, change(first, 3), totals).await;
        let nested = h.send_app(0, Channel, change(early, 2), totals).await;
        let wrong = Root {
            hash: first.hash,
            ..other
        };
        let missing = h.send_app(0, Channel, change(wrong, 1), totals).await;
        let mut unrelated = vec![];
        for shape in [Shape::OtherPublisher, Shape::OtherFormat] {
            let op = AppWrite {
                shape,
                body: None,
                ..start
            };
            unrelated.push(h.send_app(0, Channel, op, totals).await);
        }

        let view = h.peers[0].node.app_chunks(Channel.a());
        let ask = |selection, previous| {
            view.records(
                view.revision().unwrap(),
                [[7; 32].as_slice(), b"a-1"].concat(),
                1,
                selection,
                previous,
            )
        };
        let cursor = |result| {
            let Ok(Update::Ready(applied)) = result else {
                panic!("expected a complete records page");
            };
            Some(applied)
        };
        let ids = |ops: &[Operation]| ops.iter().map(|op| op.id).collect::<Vec<_>>();
        let one = ask(Selection::Kind(70), None).await.unwrap().unwrap();
        assert_eq!(ids(&one.changes), [early, first]);
        assert_eq!(ids(&one.targets), [first]);
        let all = ask(Selection::All, cursor(one.result))
            .await
            .unwrap()
            .unwrap();
        assert!(all.reset);
        assert_eq!(ids(&all.changes), [early, nested, missing, first, other]);
        assert_eq!(ids(&all.targets), [first]);
        assert_eq!(all.targets[0].item, start.shown(first.device));

        // A wrong-chat reference to the same event must not consume
        // the one exact lookup for the two subsequent local references.
        let elsewhere = Root {
            audience: crate::Bridged.a(),
            ..first
        };
        let mut sent = vec![];
        for (offset, root) in [unrelated[0], unrelated[1], elsewhere, first, first]
            .into_iter()
            .enumerate()
        {
            let op = change(root, 4 + i64::try_from(offset).unwrap());
            sent.push(h.send_app(0, Channel, op, totals).await);
        }
        let references = ask(Selection::All, cursor(all.result))
            .await
            .unwrap()
            .unwrap();
        assert!(!references.reset);
        assert_eq!(ids(&references.changes), sent);
        assert_eq!(references.targets, all.targets);

        let link = AppWrite {
            body: Some(AppBody::Link(first)),
            ..change(other, 9)
        };
        let late = h.send_app(0, Channel, link, totals).await;
        let delta = ask(Selection::All, cursor(references.result))
            .await
            .unwrap()
            .unwrap();
        assert!(!delta.reset);
        assert_eq!(ids(&delta.changes), [late]);
        assert_eq!(delta.changes[0].links, [Some(first)]);
        assert_eq!(ids(&delta.targets), [other]);
        // Reading at the same revision reuses the fold.
        // Even an unrelated arrival can change a link, so the next
        // revision must replay the entire history.
        let same = ask(Selection::All, cursor(delta.result))
            .await
            .unwrap()
            .unwrap();
        assert!(!same.reset && same.changes.is_empty() && same.targets.is_empty());
        h.send_app(0, Channel, change(other, 10), totals).await;
        let replay = ask(Selection::All, cursor(same.result))
            .await
            .unwrap()
            .unwrap();
        assert!(replay.reset);
        assert_eq!(replay.changes.len(), 7 + sent.len());
        assert_eq!(replay.changes[1].id, late);
        assert_eq!(replay.changes[1].links, [Some(first)]);
        assert!(matches!(replay.result, Ok(Update::Ready(_))));
        for peer in h.peers {
            peer.node.shutdown().await.unwrap();
        }
    };
    evidence::fixed(|| worker::run(run));
}

impl Kit {
    pub(super) async fn app_entry(&mut self, p: &Peer, id: Id, op: &AppWrite) -> Written {
        let value = op.payload();
        let item = Some(Key(id.0, FeatureLabel::App, app::key(id.1, &value)));
        let w = Written {
            stamp: op.stamp,
            feature: "App",
            command: if op.root.is_none() { "root" } else { "child" },
            fact: Fact { id, item, value },
            early: false,
            overtaken: false,
            cases: Vec::new(),
            files: Vec::new(),
        };
        send::<lalia_node::AppFeature>(&p.node, &w).await;
        // The restore history records both signed versions together.
        if self.again != Some(id) {
            self.record(&w);
        }
        w
    }

    /// The writer may not hold the note, and no other device either.
    fn later_note(&self, pick: &mut Pick, chat: AudienceId, stamp_ms: i64) -> LaterNote {
        use chat::plain;
        let text = format!("later {}", self.facts.len());
        let sent_ms = stamp_ms;
        let begun = self.facts.values().filter_map(|f| {
            let notes = f.item.as_ref()?.1 == FeatureLabel::Notes;
            if f.id.0 != chat || !notes || !makes_item(f) {
                return None;
            }
            match decode(&f.value) {
                Ok(NotePayload::Create(create)) => Some((f.id.1, create.text)),
                _ => None,
            }
        });
        let begun = pick.of(&begun.collect::<Vec<_>>());
        let name = if pick.next(2) == 0 {
            WORDS
        } else {
            pick.of(&NOTES[1..]).unwrap()
        };
        let half = |payload| with_field(encode(&payload).unwrap(), 2, plain::MUST_KNOW);
        let (name, note, value) = match (name, begun) {
            (WORDS, Some((note, old))) => {
                let len = old.chars().count();
                let place = if len == 0 {
                    notes::Place::Start
                } else {
                    notes::Place::After(Character {
                        entry: note,
                        check: notes::run_check(&old),
                        number: pick.next(len).try_into().unwrap(),
                    })
                };
                let change = Change {
                    stamp_ms,
                    note,
                    sent_ms,
                    put: Some(Put { place, text }),
                    out: None,
                };
                (name, note, half(NotePayload::Change(change)))
            }
            (DELETE, Some((note, _))) => {
                let delete = Delete {
                    stamp_ms,
                    note,
                    sent_ms,
                };
                (name, note, half(NotePayload::Delete(delete)))
            }
            (CHANGE, Some((note, _))) => (name, note, plain::unknown_kind(stamp_ms, Some(note))),
            _ => {
                let create = Create {
                    stamp_ms,
                    sent_ms,
                    text,
                };
                return (BEGINNING, Vec::new(), half(NotePayload::Create(create)));
            }
        };
        (name, personal::key((FeatureLabel::Notes, note)), value)
    }

    /// With `over` it puts a text there that is known here.
    pub(super) async fn later(
        &mut self,
        pick: Pick,
        over: Option<MessageRef>,
        p: &Peer,
        id: Id,
        home: bool,
    ) -> Written {
        use chat::plain;
        let mut pick = if home {
            pick
        } else {
            // Most choices are small numbers. Unmixed, the later kinds collapse to 0.
            Pick(pick.0.wrapping_mul(0x9e37_79b9).rotate_left(16))
        };
        let stamp = model::reading(p.now);
        let (feature, command, item, value);
        if home {
            feature = "Personal";
            item = Some(Key(id.0, FeatureLabel::Personal, Vec::new()));
            let time = encode(&stamp).unwrap();
            let setting = |body: &[u8]| [&[0xa2, 0], &time[..], &[1], body].concat();
            // Level 3 for this chat.
            let level = [&[0x82, 5, 0x82, 0x58, 32], &id.0.as_bytes()[..], &[3]].concat();
            (command, value) = match pick.next(3) {
                0 => (SETTING, setting(&[0x82, 0x18, 99, 0x80])),
                1 => (LEVEL, setting(&level)),
                _ => {
                    let mute = PersonalPayload {
                        stamp_ms: stamp,
                        setting: Setting::Mute(id.0, true),
                    };
                    let mute = encode(&mute).unwrap();
                    (HALF, with_field(mute, 0, plain::MUST_KNOW))
                }
            };
        } else if over.is_none() && pick.next(3) == 0 {
            feature = "Notes";
            let note;
            (command, note, value) = self.later_note(&mut pick, id.0, stamp);
            item = Some(Key(id.0, FeatureLabel::Notes, note));
        } else {
            feature = "Chat";
            // The writer may not hold the message, and no other device either.
            let posts = self.facts.iter().filter(|((chat, r), f)| {
                let own = Key(*chat, FeatureLabel::Chat, plain::item(*r));
                *chat == id.0 && f.item.as_ref() == Some(&own)
            });
            let polls = posts.clone().filter(|(_, f)| {
                let post = decode(&f.value);
                matches!(post, Ok(ChatPayload::Post { poll: Some(_), .. }))
            });
            let polls: Vec<_> = polls.map(|((_, r), _)| *r).collect();
            let posts: Vec<_> = posts.map(|((_, r), _)| *r).collect();
            // Posts that had a text which this version only half understands.
            let half_text = self.facts.iter().filter_map(|((_, r), f)| {
                let half = plain::half_edit(&f.value);
                match decode(&f.value).ok()? {
                    ChatPayload::Edit {
                        target,
                        link_preview,
                        ..
                    } => (half || link_preview.is_some()).then_some(target),
                    ChatPayload::Post { link_preview, .. } => link_preview.map(|_| *r),
                    ChatPayload::Withdraw { .. }
                    | ChatPayload::Reaction { .. }
                    | ChatPayload::Vote { .. }
                    | ChatPayload::Close { .. }
                    | ChatPayload::Unknown(_) => None,
                }
            });
            let half_text: Vec<_> = half_text.filter(|r| posts.contains(r)).collect();
            // Only the creator can edit and close.
            let writer = fixture_author(id.1.device);
            let own = |of: &[MessageRef]| -> Vec<_> {
                let own = |r: &&MessageRef| fixture_author(r.device) == writer;
                of.iter().filter(own).copied().collect()
            };
            // The later version often puts a text there that is known here.
            let replace = pick.of(&own(&half_text));
            let replace = over.or(replace.filter(|_| pick.next(3) == 0));
            let (field, now) = COUNTS[pick.next(COUNTS.len())];
            let kind = match pick.next(5) {
                _ if replace.is_some() => EDIT,
                0 => field,
                1 | 2 => pick.of(&KINDS).unwrap(),
                3 if !own(&posts).is_empty() => HALF_EDIT,
                _ => pick.of(&ON_POLLS).unwrap(),
            };
            let target = match kind {
                HALF_VOTE | WRONG_VOTE => pick.of(&polls),
                HALF_CLOSE | WRONG_CLOSE => pick.of(&own(&polls)),
                HALF_EDIT | EDIT => replace.or_else(|| pick.of(&own(&posts))),
                _ => pick.of(&posts),
            };
            command = match kind {
                CHANGE | DELETE if target.is_none() => MESSAGE,
                // The next one with this pick finds a post or poll to change.
                HALF_EDIT | EDIT if target.is_none() => "post",
                kind if ON_POLLS.contains(&kind) && target.is_none() => "post",
                kind => kind,
            };
            item = match command {
                CHANGE | DELETE | HALF_EDIT | EDIT | HALF_VOTE | HALF_CLOSE | WRONG_VOTE
                | WRONG_CLOSE => Some(plain::item(target.unwrap())),
                // A row of its own, but no item.
                MESSAGE => Some(Vec::new()),
                RETIRED => None,
                _ => Some(plain::item(id.1)),
            }
            .map(|item| Key(id.0, FeatureLabel::Chat, item));
            let posted_time_ms = stamp;
            let post = |now: Option<i64>, outside: bool| {
                let mut post = submit::post(format!("later {}", self.facts.len()), None);
                if let ChatPayload::Post {
                    posted_time_ms,
                    count,
                    origin,
                    poll,
                    ..
                } = &mut post
                {
                    *posted_time_ms = stamp;
                    let choice = |text: &str| PollChoice { text: text.into() };
                    *poll = (command == "post").then(|| Poll {
                        choices: ["a", "b", "c"].map(choice).into(),
                        most: None,
                    });
                    *count = now.map(|now| Count { now, prev: 0 });
                    *origin = outside.then(|| Box::new(plain::outside_origin(2)));
                }
                encode(&post).unwrap()
            };
            value = match command {
                MESSAGE => plain::unknown_kind(stamp, None),
                CHANGE => plain::unknown_kind(stamp, target),
                RETIRED => encode(&(4u32, BTreeMap::from([(0u32, stamp)]))).unwrap(),
                DELETE => {
                    let target = target.unwrap();
                    let delete = ChatPayload::Withdraw {
                        posted_time_ms,
                        target,
                    };
                    with_field(encode(&delete).unwrap(), 2, plain::MUST_KNOW)
                }
                HALF_EDIT | EDIT => {
                    let edit = ChatPayload::Edit {
                        mentioned_member_ids: None,
                        posted_time_ms,
                        target: target.unwrap(),
                        text: format!("later {}", self.facts.len()),
                        link_preview: None,
                        origin: None,
                    };
                    let field = if command == EDIT {
                        chat::MAY_IGNORE
                    } else if pick.next(2) == 0 {
                        plain::MUST_KNOW_NULL
                    } else {
                        plain::MUST_KNOW
                    };
                    with_field(encode(&edit).unwrap(), 2, field)
                }
                HALF_VOTE | WRONG_VOTE => {
                    let wrong = command == WRONG_VOTE;
                    let vote = ChatPayload::Vote {
                        posted_time_ms,
                        target: target.unwrap(),
                        choices: if wrong { 1 << 31 } else { 1 },
                    };
                    with_field(encode(&vote).unwrap(), 2, on_poll(wrong))
                }
                HALF_CLOSE | WRONG_CLOSE => {
                    let wrong = command == WRONG_CLOSE;
                    let close = ChatPayload::Close {
                        posted_time_ms,
                        target: target.unwrap(),
                        closed: true,
                        seen: wrong.then(|| vec![1]),
                    };
                    with_field(encode(&close).unwrap(), 2, on_poll(wrong))
                }
                "post" => post(None, false),
                // The map in `[0, {...}]`.
                MUST_KNOW => with_field(post(None, false), 2, plain::MUST_KNOW),
                // The device of a member does what only a bridge may.
                CLAIM => post(None, true),
                _ => with_field(post(now, false), 2, chat::MAY_IGNORE),
            };
        }
        let fact = Fact { id, item, value };
        let w = Written {
            stamp,
            feature,
            command,
            fact,
            early: false,
            overtaken: false,
            cases: Vec::new(),
            files: Vec::new(),
        };
        match feature {
            "Personal" => send::<PersonalFeature>(&p.node, &w).await,
            "Notes" => send::<NotesFeature>(&p.node, &w).await,
            _ => send::<ChatFeature>(&p.node, &w).await,
        }
        if command == HALF_EDIT && w.fact.value.ends_with(plain::MUST_KNOW_NULL) {
            self.seen.count("Chat edit with an unknown null written");
        }
        self.record(&w);
        w
    }
}
