//! Notes in the histories. The model keeps the entries of each note and the
//! list of their single characters.
use super::chat::plain;
use super::*;
use lalia_node::{
    NoteAct, NoteCommand, NoteItemData, NotePiece, NoteRefuse, NotesFeature, Stretch,
};
use lalia_proto::notes::{Change, Create, Delete, NotePayload, Place, Put, Restore};
use lalia_proto::wire::decode;
use note_model::Model;

#[path = "../../../test_common/note_model.rs"]
mod note_model;
#[path = "../../../test_common/test_payload.rs"]
mod test_payload;

#[derive(Clone)]
pub struct Request {
    chat: AudienceId,
    // The action and the entry have the same name.
    id: MessageRef,
    command: NoteCommand,
    base: Option<saved::Base>,
}

struct Written {
    key: MessageRef,
    author: AuthorId,
    stamp: i64,
    sent: i64,
    payload: NotePayload,
}

impl Written {
    fn act(&self) -> NoteAct {
        NoteAct {
            author: self.author,
            sent_ms: self.sent,
        }
    }
    fn text(&self) -> Option<note_model::Fact> {
        match &self.payload {
            NotePayload::Create(create) => {
                let (place, text) = (Place::Start, create.text.clone());
                Some(note_model::Fact::new(
                    self.key,
                    Some(Put { place, text }),
                    vec![],
                ))
            }
            NotePayload::Change(change) => Some(note_model::Fact {
                key: self.key,
                change: change.clone(),
            }),
            NotePayload::Delete(_) | NotePayload::Restore(_) | NotePayload::Unknown(_) => None,
        }
    }
}

/// What an entry says, and when.
fn meaning(value: &[u8]) -> (NotePayload, i64, i64) {
    let payload = decode(value).unwrap();
    let (stamp, sent) = match &payload {
        NotePayload::Create(p) => (p.stamp_ms, p.sent_ms),
        NotePayload::Change(p) => (p.stamp_ms, p.sent_ms),
        NotePayload::Delete(p) => (p.stamp_ms, p.sent_ms),
        NotePayload::Restore(p) => (p.stamp_ms, p.sent_ms),
        NotePayload::Unknown(_) => unreachable!("an unknown entry is in no note"),
    };
    (payload, stamp, sent)
}

/// What only a later version of the app can write: the note that it changes,
/// and when. Without a note it has a row of its own.
fn later(value: &[u8]) -> Option<(Option<MessageRef>, i64)> {
    let payload = decode::<NotePayload>(value).ok()?;
    if let NotePayload::Unknown(_) = payload {
        let (at, note) = plain::unknown_body(value);
        return Some((note.filter(|_| at.is_some()), at.unwrap_or(0)));
    }
    if !value.ends_with(plain::MUST_KNOW) {
        return None;
    }
    Some(match payload {
        NotePayload::Create(p) => (None, p.stamp_ms),
        NotePayload::Change(p) => (Some(p.note), p.stamp_ms),
        NotePayload::Delete(p) => (Some(p.note), p.stamp_ms),
        NotePayload::Restore(p) => (Some(p.note), p.stamp_ms),
        NotePayload::Unknown(_) => unreachable!("read above"),
    })
}

/// The places of the later entries that have a row of their own.
fn own_rows(tape: &Inputs, chat: AudienceId) -> impl Iterator<Item = i64> {
    let entries = of_feature(tape, FeatureLabel::Notes);
    let here = entries.filter(move |((c, _), ..)| *c == chat);
    here.filter_map(|(_, _, value)| NotesFeature::own_row(value).map(|(_, at)| at))
}

/// The entries of one note in signed order, and the times of those from a
/// later version. These change nothing, but the row says that they are here.
#[derive(Default)]
struct Note(Vec<Written>, Vec<i64>);

#[derive(Debug, Eq, PartialEq)]
pub struct NoteRow {
    place: i64,
    time: i64,
    deleted: bool,
    data: NoteItemData,
    text: String,
}

impl Note {
    fn create(&self) -> Option<&Written> {
        let mut all = self.0.iter();
        all.find(|w| matches!(w.payload, NotePayload::Create(_)))
    }
    fn deletes(&self) -> Vec<&Written> {
        let undone = |key: MessageRef| {
            self.0
                .iter()
                .any(|w| matches!(&w.payload, NotePayload::Restore(r) if r.deletes.contains(&key)))
        };
        let deletes = self.0.iter();
        deletes
            .filter(|w| matches!(w.payload, NotePayload::Delete(_)) && !undone(w.key))
            .collect()
    }
    fn facts(&self) -> Vec<note_model::Fact> {
        self.0.iter().filter_map(Written::text).collect()
    }
    fn stamps(&self) -> impl Iterator<Item = i64> {
        let known = self.0.iter().map(|w| w.stamp);
        known.chain(self.1.iter().copied())
    }
    fn row(&self) -> NoteRow {
        let facts = self.facts();
        let model = Model::new(&facts);
        let (mut text, pieces) = model.shown();
        let mut origins = Vec::<Stretch>::new();
        for (entry, first) in model.origins() {
            match origins.last_mut() {
                Some(s) if s.entry == entry && s.first + s.len == first => s.len += 1,
                _ => origins.push(Stretch {
                    entry,
                    first,
                    len: 1,
                }),
            }
        }
        let create = self.create();
        let first = self.stamps().min().unwrap();
        let place = create.map_or(first, |w| w.stamp);
        let mut changes = self.0.iter().rev();
        let changed = changes.find(|w| matches!(w.payload, NotePayload::Change(_)));
        let title = text.split('\n').next().unwrap().to_owned();
        let len = text.chars().count().try_into().unwrap();
        let pieces = pieces.into_iter().map(|(entry, piece)| {
            text += &piece;
            NotePiece {
                entry,
                author: fixture_author(entry.device),
                len: piece.chars().count().try_into().unwrap(),
            }
        });
        let data = NoteItemData {
            title,
            begun: create.map(Written::act),
            changed: changed.map(Written::act),
            deleted: self.deletes().last().map(|w| w.act()),
            newer: !self.1.is_empty(),
            pieces: pieces.collect(),
            len,
            origins,
        };
        NoteRow {
            place,
            time: create.map_or(first, |w| w.sent),
            deleted: data.deleted.is_some(),
            data,
            text,
        }
    }
}

fn key((chat, note): Id) -> Key {
    Key(
        chat,
        FeatureLabel::Notes,
        personal::key((FeatureLabel::Notes, note)),
    )
}

fn notes(tape: &Inputs) -> BTreeMap<Id, Note> {
    notes_in(tape, Order::Signed)
}

fn notes_in(tape: &Inputs, order: Order) -> BTreeMap<Id, Note> {
    let mut notes = BTreeMap::<_, Note>::new();
    for ((chat, id), item, value) in of_feature(tape, FeatureLabel::Notes) {
        if let Some((note, stamp)) = later(value) {
            if let Some(note) = note {
                notes.entry((chat, note)).or_default().1.push(stamp);
            }
            continue;
        }
        let (payload, stamp, sent) = meaning(value);
        let note = personal::message(&item.2).unwrap();
        notes.entry((chat, note)).or_default().0.push(Written {
            key: id,
            author: fixture_author(id.device),
            stamp,
            sent,
            payload,
        });
    }
    for note in notes.values_mut() {
        note.0.sort_by_key(|w| (w.stamp, order.rank(w.key)));
    }
    notes
}

/// What the store must have shown as the base of a command.
fn print(tape: &Inputs, note: Id, n: u64) -> Option<[u8; 32]> {
    tape.base(&key(note), n)?;
    shown(tape, note, n)
}

/// What the store showed then, also if it cannot be made again now.
fn shown(tape: &Inputs, note: Id, n: u64) -> Option<[u8; 32]> {
    let tape = tape.prefix(n);
    let row = notes(&tape).get(&note)?.row();
    Some(NotesFeature::view_fingerprint(&lalia_node::ItemRowView {
        status: if row.deleted {
            ItemStatus::Deleted
        } else {
            ItemStatus::Shown
        },
        stamp: row.place,
        time: row.time,
        after: None,
        unread: 0,
        count: None,
        changed: tape.changed(&key(note))?.try_into().unwrap(),
        data: encode(&row.data).unwrap(),
        text: Some(row.text),
    }))
}

/// The entries that the person saw: those of the base, and their own since.
fn seen_by(tape: &Inputs, note: Id, n: u64, own: &[MessageRef]) -> Vec<note_model::Fact> {
    let base = notes(&tape.prefix(n)).remove(&note);
    let mut facts = base.map_or_else(Vec::new, |note| note.facts());
    let now = notes(tape).remove(&note);
    let since = now.map_or_else(Vec::new, |note| note.facts());
    facts.retain(|f| !own.contains(&f.key));
    facts.extend(since.into_iter().filter(|f| own.contains(&f.key)));
    facts
}

names!(COMMANDS, name_command, NoteCommand, {
    NoteCommand::New { .. } => "new",
    NoteCommand::Edit { .. } => "edit",
    NoteCommand::Delete { .. } => "delete",
    NoteCommand::Restore { .. } => "restore",
});

impl Exchange for NotesFeature {
    const NEVER: &'static [(&'static str, &'static str)] = &[
        ("fold:slot", "a note has no Slot"),
        ("command:deleted", "words are saved also in a deleted note"),
        ("command:creator", "everybody may change a note"),
        ("fold:waiting", "nothing in a note is only for its creator"),
    ];
    const NAMES_VERSION: bool = true;
    const COMMANDS: &'static [&'static str] = COMMANDS;
    const RULES: &'static [CommandRule] = {
        use Reference::Change;
        const ON_NOTE: Reference = Change(Writers::Anyone, Deleted::Allow);
        &[
            rule("new", Reference::New, &["text"]),
            rule(
                "edit",
                ON_NOTE,
                &[
                    "note",
                    "entries",
                    "at",
                    "out",
                    "text",
                    "base",
                    "fingerprint",
                ],
            ),
            rule("delete", ON_NOTE, &["note"]),
            rule("restore", ON_NOTE, &["note"]),
        ]
    };
    fn command(command: &NoteCommand) -> &'static str {
        name_command(command)
    }
    fn others(req: &Request) -> Vec<(&'static str, Request, bool)> {
        use NoteCommand::{Delete, Edit, New, Restore};
        let with = |field, change: fn(&mut Request)| {
            let mut other = req.clone();
            change(&mut other);
            (field, other, false)
        };
        let note = || {
            with("note", |r| match &mut r.command {
                Edit { note, .. } | Delete { note } | Restore { note } => change_target(note),
                New { .. } => unreachable!(),
            })
        };
        let text = || {
            with("text", |r| match &mut r.command {
                New { text } | Edit { text, .. } => text.push('!'),
                Delete { .. } | Restore { .. } => unreachable!(),
            })
        };
        match req.command {
            New { .. } => vec![text()],
            Delete { .. } | Restore { .. } => vec![note()],
            Edit { .. } => vec![
                note(),
                with("entries", |r| {
                    if let Edit { entries, .. } = &mut r.command {
                        entries.push(r.id);
                    }
                }),
                with("at", |r| {
                    if let Edit { at, .. } = &mut r.command {
                        *at ^= 1;
                    }
                }),
                with("out", |r| {
                    if let Edit { out, .. } = &mut r.command {
                        *out ^= 1;
                    }
                }),
                text(),
                with("base", |r| r.base.as_mut().unwrap().0 ^= 1),
                with("fingerprint", |r| r.base.as_mut().unwrap().1[0] ^= 1),
            ],
        }
    }
    fn choose(
        mut pick: Pick,
        chat: AudienceId,
        _: &[AudienceId],
        seen: &Inputs,
        by: Writer,
    ) -> Request {
        let id = by.id.unwrap();
        let text = ["", "a", "one. ", "λ𝄞\n"][(pick.0 % 7 % 4) as usize].to_owned();
        let kind = pick.next(8);
        let notes = notes(seen);
        let here = notes.iter().filter(|((c, _), _)| *c == chat);
        // Nobody can write in a note whose beginning is not here.
        let edits = (1..=5).contains(&kind);
        let pool = here.filter(|(_, note)| !edits || note.create().is_some());
        let mut pool: Vec<_> = pool.map(|((_, id), _)| *id).collect();
        // The field can still show a version that is gone. That is rare, so
        // half of the edits look for it.
        let mut gone: Vec<_> = seen.replaced().collect();
        gone.retain(|(item, _)| pool.iter().any(|note| **item == key((chat, *note))));
        // Best one whose note still has its beginning: only the check for a
        // replaced version refuses that.
        let mut left = gone.clone();
        left.retain(|(item, n)| {
            let rest = self::notes(&seen.left(*n));
            let mut rest = rest.iter();
            rest.any(|(id, note)| key(*id) == **item && note.create().is_some())
        });
        if !left.is_empty() {
            gone = left;
        }
        let gone = pick.of(&gone).filter(|_| edits && pick.next(2) == 0);
        if let Some((item, _)) = gone {
            pool.retain(|note| *item == key((chat, *note)));
        }
        let target = pick.target(pool, id.device);
        let mut base = None;
        let command = match (kind, target) {
            (0, _) | (_, None) => NoteCommand::New { text },
            (1..=5, Some(note)) => {
                // The field can show an older text, with what this device has
                // written since then.
                let saw = |n: u64| {
                    let mut old = self::notes(&seen.prefix(n));
                    let old = old.remove(&(chat, note)).filter(|n| n.create().is_some())?;
                    Some((n, shown(seen, (chat, note), n)?, old))
                };
                let last = seen.nr();
                let mut older = last.saturating_sub(pick.next(8).try_into().unwrap());
                if let Some((_, nr)) = gone {
                    older = nr;
                }
                let (n, print, old) = saw(older).or_else(|| saw(last)).unwrap();
                base = Some((n, print));
                let new = |w: &&Written| {
                    let change = matches!(w.payload, NotePayload::Change(_));
                    change && w.key.device == id.device && old.0.iter().all(|o| o.key != w.key)
                };
                let own = notes[&(chat, note)].0.iter().filter(new);
                let mut entries: Vec<_> = own.map(|w| w.key).collect();
                if pick.next(8) == 0 {
                    // The person saw words of their own that are not in this
                    // note now. No history moves an entry to another note, so
                    // this names one that is nowhere.
                    entries.push(id);
                }
                let facts = seen_by(seen, (chat, note), n, &entries);
                let len = Model::new(&facts).shown().0.chars().count();
                let at = pick.next(len + 1);
                let out = pick.next((len - at).min(3) + 1);
                let nothing = text.is_empty() && out == 0;
                NoteCommand::Edit {
                    note,
                    entries,
                    at: at.try_into().unwrap(),
                    out: out.try_into().unwrap(),
                    text: if nothing { "x".into() } else { text },
                }
            }
            (6, Some(note)) => NoteCommand::Delete { note },
            (_, Some(note)) => NoteCommand::Restore { note },
        };
        Request {
            chat,
            id,
            command,
            base,
        }
    }
    fn again(fact: &Fact<Payload>, changed: bool) -> Request {
        let (chat, id) = fact.id;
        let mut base = None;
        let command = match meaning(&fact.value).0 {
            NotePayload::Create(create) => NoteCommand::New {
                text: create.text + if changed { " again" } else { "" },
            },
            NotePayload::Delete(delete) => NoteCommand::Delete { note: delete.note },
            NotePayload::Restore(restore) => NoteCommand::Restore { note: restore.note },
            NotePayload::Change(change) => {
                // No device can have seen the note before its first entry.
                base = Some((0, [0; 32]));
                NoteCommand::Edit {
                    note: change.note,
                    entries: vec![],
                    at: 0,
                    out: 0,
                    text: "again".into(),
                }
            }
            NotePayload::Unknown(_) => unreachable!(),
        };
        Request {
            chat,
            id,
            command,
            base,
        }
    }
    fn propose_by(tape: &Inputs, req: &Request, by: Writer) -> Proposal {
        use saved::Target;
        let id = by.id.unwrap_or(req.id);
        let notes = notes(tape);
        let note = match &req.command {
            NoteCommand::New { .. } => None,
            NoteCommand::Edit { note, .. }
            | NoteCommand::Delete { note }
            | NoteCommand::Restore { note } => Some(*note),
        };
        let now = note.and_then(|note| notes.get(&(req.chat, note)));
        // Whoever writes stands after all that they have. In the list that is
        // the place of each note, in a note its entries.
        let held: Vec<_> = match note {
            None => (notes.iter())
                .filter(|((chat, _), _)| *chat == req.chat)
                .map(|(_, note)| note.row().place)
                // So is the row that names no note.
                .chain(own_rows(tape, req.chat))
                .collect(),
            Some(_) => (now.iter()).flat_map(|note| note.stamps()).collect(),
        };
        let rule = saved::Rule::Follow(saved::top(by.now, held));
        let next = saved::stamp(by.now, rule);
        let stamp_ms = next.unwrap_or(saved::MAX_STAMP);
        let sent_ms = saved::reading(by.now);
        // Without all of their own words, what the person saw cannot be made
        // again, although the base is still here.
        let own: &[MessageRef] = match &req.command {
            NoteCommand::Edit { entries, .. } => entries,
            NoteCommand::New { .. } | NoteCommand::Delete { .. } | NoteCommand::Restore { .. } => {
                &[]
            }
        };
        let own_here = own
            .iter()
            .all(|key| now.is_some_and(|note| note.0.iter().any(|w| w.key == *key)));
        let original = match (note, &req.base) {
            (Some(note), Some((n, _))) if own_here => print(tape, (req.chat, note), *n),
            _ => None,
        };
        let payload = match &req.command {
            NoteCommand::New { text } => NotePayload::Create(Create {
                stamp_ms,
                sent_ms,
                text: text.clone(),
            }),
            NoteCommand::Edit {
                note,
                entries,
                at,
                out,
                text,
            } => {
                let (at, count) = (*at as usize, *out as usize);
                let n = req.base.map_or(0, |(n, _)| n);
                // Without its base the command is refused.
                let facts = original
                    .map_or_else(Vec::new, |_| seen_by(tape, (req.chat, *note), n, entries));
                let model = Model::new(&facts);
                let fits = at + count <= model.shown().0.chars().count();
                let (at, count) = if fits { (at, count) } else { (0, 0) };
                let (put, out) = model.splice(at, count, text);
                NotePayload::Change(Change {
                    stamp_ms,
                    note: *note,
                    sent_ms,
                    put,
                    out: (!out.is_empty()).then_some(out),
                })
            }
            NoteCommand::Delete { note } => NotePayload::Delete(Delete {
                stamp_ms,
                note: *note,
                sent_ms,
            }),
            NoteCommand::Restore { note } => {
                let deletes = now.map_or_else(Vec::new, |note| note.deletes());
                NotePayload::Restore(Restore {
                    stamp_ms,
                    note: *note,
                    sent_ms,
                    deletes: deletes.into_iter().map(|w| w.key).collect(),
                })
            }
        };
        let item = key((req.chat, note.unwrap_or(id)));
        let value = encode(&payload).unwrap();
        test_payload::written::<NotePayload>(&value);
        Proposal {
            key: match note {
                Some(_) => item.clone(),
                None => Key(req.chat, Self::LABEL, Vec::new()),
            },
            base: req.base,
            original,
            target: match (note, now) {
                (None, _) => Target::New,
                (Some(_), None) => Target::Missing,
                (Some(_), Some(now)) => Target::Item {
                    creator: now.create().is_some_and(|w| w.author == by.author),
                    deleted: !now.deletes().is_empty(),
                },
            },
            creator_only: false,
            allow_deleted: true,
            content: format!("{:?}", req.command).into_bytes(),
            write: Fact {
                id: (req.chat, id),
                item: Some(item),
                value,
            },
            stamp: stamp_ms,
            write_error: next.is_none().then_some(saved::Refusal::StampOverflow),
        }
    }
}

impl Reader for NotesFeature {
    type Row = NoteRow;
    fn wire_stamp(_: MessageRef, payload: &[u8]) -> Option<i64> {
        Some(later(payload).map_or_else(|| meaning(payload).1, |(_, at)| at))
    }
    fn row(r: &sql::Item, _: &[(Id, Key, Membership)]) -> NoteRow {
        assert_eq!(r.unread, 0);
        assert_eq!(r.place, r.stamp);
        assert!(r.parent.is_none());
        NoteRow {
            place: r.place,
            time: r.time,
            deleted: r.status == ItemStatus::Deleted,
            data: decode(&r.data).unwrap(),
            text: r.text.clone().unwrap(),
        }
    }
    fn project_in(tape: &Inputs, _: Option<AuthorId>, order: Order) -> Projection<NoteRow> {
        let mut rows = Items::new();
        for (id, note) in notes_in(tape, order) {
            rows.entry(id.0).or_default().push((key(id), note.row()));
        }
        for list in rows.values_mut() {
            list.sort_by_key(|(k, row)| (row.place, k.clone()));
        }
        Projection {
            rows,
            // Notes never make a chat unread.
            unread: BTreeMap::new(),
        }
    }
    fn changes(fact: &Fact<Payload>) -> bool {
        match later(&fact.value) {
            Some((note, _)) => note.is_some(),
            None => !matches!(meaning(&fact.value).0, NotePayload::Create(_)),
        }
    }
    fn own_row(payload: &[u8]) -> Option<(NotShown, i64)> {
        let (note, at) = later(payload)?;
        note.is_none().then_some((NotShown::Newer, at))
    }
    fn later(payload: &[u8]) -> bool {
        later(payload).is_some()
    }
}

impl EncodeRequest for NotesFeature {
    type Request = Request;
    fn action(req: &Request) -> Action {
        (
            req.chat,
            name_command(&req.command).into(),
            hex::encode(req.id.event_id.as_bytes()),
        )
    }
    fn request(req: &Request) -> CommandRequest<NoteCommand> {
        with_base(
            CommandRequest {
                chat: req.chat,
                action_id: hex::encode(req.id.event_id.as_bytes()),
                explicit_event_id: Some(req.id.event_id),
                command: req.command.clone(),
                base_nr: None,
                base_fingerprint: None,
            },
            &req.base,
        )
    }
    fn base_mut(req: &mut Request) -> &mut Option<saved::Base> {
        &mut req.base
    }
    fn refusal(reason: Self::Refuse) -> saved::Refusal {
        match reason {
            NoteRefuse::BaseGone => saved::Refusal::BaseGone,
            NoteRefuse::NoBeginning | NoteRefuse::Outside | NoteRefuse::EncodeFailed => {
                panic!("unexpected feature refusal {reason:?}")
            }
        }
    }
}
