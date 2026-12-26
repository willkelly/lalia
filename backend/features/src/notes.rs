//! Shared notes (`doc/design/notes.md`). The text is computed from the set of
//! the entries, so their order never matters to it.
use std::collections::{BTreeMap, BTreeSet};

use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, ItemAim, ItemEntry, ItemRowView,
    ItemStatus, checked_stamp, default_item_key,
};
use lalia_proto::chat::{AuthorId, MessageRef};
use lalia_proto::notes::{Change, Create, Delete, NotePayload, Read, Restore, read};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use minicbor::{Decode, Encode};

pub mod tree;

pub use tree::Stretch;
use tree::{Entry, Tree};

/// Who did something to the note, and when by their own clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct NoteAct {
    #[n(0)]
    pub author: AuthorId,
    #[n(1)]
    pub sent_ms: i64,
}

/// A text whose surroundings are not here.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct NotePiece {
    #[n(0)]
    pub entry: MessageRef,
    #[n(1)]
    pub author: AuthorId,
    /// The Unicode scalar values of its text. The texts of the pieces follow
    /// that of the note in `items.text`, in this order.
    #[n(2)]
    pub len: u64,
}

/// What `items.data` holds for a note.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct NoteItemData {
    /// The first line. A list needs no more.
    #[n(0)]
    pub title: String,
    /// Absent while the beginning of the note is not here.
    #[n(1)]
    pub begun: Option<NoteAct>,
    /// The last change of the text since then.
    #[n(2)]
    pub changed: Option<NoteAct>,
    /// The last deletion that nobody has undone.
    #[n(3)]
    pub deleted: Option<NoteAct>,
    /// Some changes need a later version.
    #[n(4)]
    pub newer: bool,
    #[n(5)]
    pub pieces: Vec<NotePiece>,
    /// The Unicode scalar values of the text of the note itself.
    #[n(6)]
    pub len: u64,
    /// Who the characters of that text are, so that the app can follow each of
    /// them from one row to the next.
    #[n(7)]
    pub origins: Vec<Stretch>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    key: MessageRef,
    author: AuthorId,
    payload: NotePayload,
}

impl Kept {
    fn sent_ms(&self) -> i64 {
        let (sent_ms, stamp_ms) = match &self.payload {
            NotePayload::Create(c) => (c.sent_ms, c.stamp_ms),
            NotePayload::Change(c) => (c.sent_ms, c.stamp_ms),
            NotePayload::Delete(d) => (d.sent_ms, d.stamp_ms),
            NotePayload::Restore(r) => (r.sent_ms, r.stamp_ms),
            NotePayload::Unknown(_) => (0, 0),
        };
        checked_stamp(sent_ms).unwrap_or(stamp_ms)
    }

    fn act(&self) -> NoteAct {
        NoteAct {
            author: self.author,
            sent_ms: self.sent_ms(),
        }
    }

    fn entry(&self) -> Option<Entry<'_>> {
        match &self.payload {
            NotePayload::Create(c) => Some(Entry::create(self.key, &c.text)),
            NotePayload::Change(c) => Some(Entry::change(self.key, c)),
            NotePayload::Delete(_) | NotePayload::Restore(_) | NotePayload::Unknown(_) => None,
        }
    }
}

/// The entries of one note, in signed order after its Create.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteState {
    entries: Vec<Kept>,
    /// The stamp of the first entry here.
    first: Option<i64>,
    newer: bool,
}

impl NoteState {
    fn begun(&self) -> Option<&Kept> {
        let first = self.entries.first();
        first.filter(|e| matches!(e.payload, NotePayload::Create(_)))
    }

    /// The deletions that no Restore here names.
    fn deletes(&self) -> Vec<&Kept> {
        let mut named = BTreeSet::<&MessageRef>::new();
        for e in &self.entries {
            if let NotePayload::Restore(r) = &e.payload {
                named.extend(&r.deletes);
            }
        }
        let deletes = self.entries.iter();
        deletes
            .filter(|e| matches!(e.payload, NotePayload::Delete(_)) && !named.contains(&e.key))
            .collect()
    }

    fn tree<'a>(entries: impl Iterator<Item = &'a Kept>) -> Tree {
        Tree::new(&entries.filter_map(Kept::entry).collect::<Vec<_>>())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteCommand {
    New {
        text: String,
    },
    /// What a person typed in the text of `base_nr`, together with their own
    /// `entries` since then. Numbers count Unicode scalar values.
    Edit {
        note: MessageRef,
        entries: Vec<MessageRef>,
        at: u32,
        out: u32,
        text: String,
    },
    Delete {
        note: MessageRef,
    },
    Restore {
        note: MessageRef,
    },
}

#[derive(Encode)]
#[cbor(map)]
struct EditFingerprintBody<'a> {
    #[n(0)]
    entries: &'a [MessageRef],
    #[n(1)]
    at: u32,
    #[n(2)]
    out: u32,
    #[n(3)]
    text: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteRefuse {
    /// Only its later entries are here.
    NoBeginning,
    /// The text that the person saw cannot be made again.
    BaseGone,
    /// There is no such place in the text, or nothing to change.
    Outside,
    EncodeFailed,
}

impl std::fmt::Display for NoteRefuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoBeginning => "The beginning of this note has not arrived yet.",
            Self::BaseGone => "The text that you changed is not here any more.",
            Self::Outside => "This change does not fit the text.",
            Self::EncodeFailed => "This note could not be saved.",
        })
    }
}

pub struct NotesFeature;

impl FeatureDef for NotesFeature {
    type State = NoteState;
    type Decoded = Option<Read>;
    type Command = NoteCommand;
    type Refuse = NoteRefuse;
    const LABEL: FeatureLabel = FeatureLabel::Notes;
    const VIEW_VERSION: u32 = 0xcdbf1e9f;
    const SHOWS_WITHOUT_CREATE: bool = true;
    const WRITES_FOLLOW: bool = true;

    fn aim(payload: &[u8]) -> (ItemAim, i64, Self::Decoded) {
        let on = |note: MessageRef| ItemAim::On(default_item_key(note.device, note.event_id));
        let Ok(entry) = read(payload) else {
            let signed_time_ms = None;
            return (ItemAim::Damaged { signed_time_ms }, 0, None);
        };
        let (aim, stamp) = match &entry {
            Read::Known(NotePayload::Create(c)) => (ItemAim::Create, c.stamp_ms),
            Read::Known(NotePayload::Change(c)) => (on(c.note), c.stamp_ms),
            Read::Known(NotePayload::Delete(d)) => (on(d.note), d.stamp_ms),
            Read::Known(NotePayload::Restore(r)) => (on(r.note), r.stamp_ms),
            // It changes nothing, but its note says that something is missing.
            // The note can have no other entry, and then this one places it.
            Read::Newer { stamp_ms, note } => {
                let stamp = stamp_ms.and_then(checked_stamp);
                let note = note.filter(|_| stamp.is_some());
                let aim = ItemAim::Newer {
                    on: note.map(|n| default_item_key(n.device, n.event_id)),
                    signed_time_ms: None,
                };
                (aim, stamp.unwrap_or(0))
            }
            Read::Known(NotePayload::Unknown(_)) => {
                let (on, signed_time_ms) = (None, None);
                (ItemAim::Newer { on, signed_time_ms }, 0)
            }
        };
        (aim, stamp, Some(entry))
    }

    fn start(create: Option<&ItemEntry<'_, Self::Decoded>>) -> Option<NoteState> {
        let mut state = NoteState::default();
        if let Some(create) = create {
            Self::add(&mut state, create);
        }
        Some(state)
    }

    fn add(state: &mut NoteState, entry: &ItemEntry<'_, Self::Decoded>) {
        state.first.get_or_insert(entry.stamp_ms);
        match &entry.decoded {
            Some(Read::Known(payload)) => state.entries.push(Kept {
                key: MessageRef {
                    device: entry.device,
                    event_id: entry.event_id,
                },
                author: entry.author,
                payload: payload.clone(),
            }),
            Some(Read::Newer { .. }) => state.newer = true,
            None => {}
        }
    }

    fn show(state: &NoteState, _: Option<AuthorId>) -> ItemRowView {
        let tree = NoteState::tree(state.entries.iter());
        let mut text = tree.text();
        let deleted = state.deletes().last().map(|e| e.act());
        let changed = |e: &&Kept| matches!(e.payload, NotePayload::Change(_));
        let begun = state.begun().map(Kept::act);
        let len = text.chars().count();
        let title = text.split('\n').next().unwrap_or_default().to_owned();
        let authors: BTreeMap<_, _> = state.entries.iter().map(|e| (e.key, e.author)).collect();
        let mut pieces = Vec::new();
        // Words may be missing only from a row that says so.
        let mut whole = true;
        for (entry, piece) in tree.pieces() {
            if let Some(&author) = authors.get(&entry) {
                let len = piece.chars().count() as u64;
                pieces.push(NotePiece { entry, author, len });
                text.push_str(&piece);
            } else {
                debug_assert!(false, "a piece of an entry that is not here");
                whole = false;
            }
        }
        let data = NoteItemData {
            title,
            begun,
            changed: state.entries.iter().rfind(changed).map(Kept::act),
            deleted,
            newer: state.newer,
            pieces,
            len: len as u64,
            origins: tree.origins(),
        };
        ItemRowView {
            status: if !whole {
                ItemStatus::Damaged
            } else if deleted.is_some() {
                ItemStatus::Deleted
            } else {
                ItemStatus::Shown
            },
            stamp: 0,
            time: begun.map_or(state.first.unwrap_or_default(), |act| act.sent_ms),
            after: None,
            // Notes never make a chat unread.
            unread: 0,
            count: None,
            changed: 0,
            data: encode(&data).unwrap_or_default(),
            text: Some(text),
        }
    }

    fn command_op(cmd: &NoteCommand) -> &'static str {
        match cmd {
            NoteCommand::New { .. } => "new",
            NoteCommand::Edit { .. } => "edit",
            NoteCommand::Delete { .. } => "delete",
            NoteCommand::Restore { .. } => "restore",
        }
    }

    fn command_target(cmd: &NoteCommand) -> CommandTarget {
        match cmd {
            NoteCommand::New { .. } => CommandTarget::New {
                draft_scope: Vec::new(),
            },
            NoteCommand::Edit { note, .. }
            | NoteCommand::Delete { note }
            | NoteCommand::Restore { note } => {
                CommandTarget::Existing(default_item_key(note.device, note.event_id))
            }
        }
    }

    fn command_fingerprint(cmd: &NoteCommand) -> Result<Vec<u8>, NoteRefuse> {
        match cmd {
            NoteCommand::New { text } => encode(text),
            NoteCommand::Edit {
                note: _,
                entries,
                at,
                out,
                text,
            } => encode(&EditFingerprintBody {
                entries,
                at: *at,
                out: *out,
                text,
            }),
            NoteCommand::Delete { note: _ } | NoteCommand::Restore { note: _ } => Ok(Vec::new()),
        }
        .map_err(|_| NoteRefuse::EncodeFailed)
    }

    fn decide(
        now: Option<&NoteState>,
        base: Option<&NoteState>,
        context: &CommandContext<'_>,
        cmd: &NoteCommand,
    ) -> DecideResult<NoteRefuse> {
        let (stamp_ms, sent_ms) = (context.stamp_ms, context.sent_ms);
        let payload = match cmd {
            NoteCommand::New { text } => Ok(NotePayload::Create(Create {
                stamp_ms,
                sent_ms,
                text: text.clone(),
            })),
            NoteCommand::Edit {
                note,
                entries,
                at,
                out,
                text,
            } => edit(now, base, entries, (*at, *out), text).map(|(put, out)| {
                NotePayload::Change(Change {
                    stamp_ms,
                    note: *note,
                    sent_ms,
                    put,
                    out: (!out.is_empty()).then_some(out),
                })
            }),
            NoteCommand::Delete { note } => Ok(NotePayload::Delete(Delete {
                stamp_ms,
                note: *note,
                sent_ms,
            })),
            NoteCommand::Restore { note } => {
                let deletes = now.map(NoteState::deletes).unwrap_or_default();
                Ok(NotePayload::Restore(Restore {
                    stamp_ms,
                    note: *note,
                    sent_ms,
                    deletes: deletes.into_iter().map(|e| e.key).collect(),
                }))
            }
        };
        match payload.and_then(|p| encode(&p).map_err(|_| NoteRefuse::EncodeFailed)) {
            Ok(bytes) => DecideResult::Write(bytes),
            Err(why) => DecideResult::Refuse(why),
        }
    }
}

type Splice = (
    Option<lalia_proto::notes::Put>,
    Vec<lalia_proto::notes::Out>,
);

/// Exactly what the person saw is made again. So their place needs no guess
/// about what others have done meanwhile. Two things make this true. The app
/// shows the row of `base_nr` with only the person's own entries since then.
/// And if an entry below the base was replaced, the core has already refused;
/// if one of their own was, its check no longer fits, so that what builds on
/// it is a piece and never stands at a wrong place. If its new content is not
/// in this note at all, the edit is refused.
fn edit(
    now: Option<&NoteState>,
    base: Option<&NoteState>,
    own: &[MessageRef],
    (at, out): (u32, u32),
    text: &str,
) -> Result<Splice, NoteRefuse> {
    let (Some(now), Some(base)) = (now, base) else {
        return Err(NoteRefuse::BaseGone);
    };
    if now.begun().is_none() || base.begun().is_none() {
        return Err(NoteRefuse::NoBeginning);
    }
    let own: BTreeSet<_> = own.iter().collect();
    let mine = || now.entries.iter().filter(|e| own.contains(&e.key));
    if mine().count() != own.len() {
        return Err(NoteRefuse::BaseGone);
    }
    if text.is_empty() && out == 0 {
        return Err(NoteRefuse::Outside);
    }
    // The base can have some of them already.
    let old = base.entries.iter().filter(|e| !own.contains(&e.key));
    let tree = NoteState::tree(old.chain(mine()));
    tree.splice(at as usize, out as usize, text)
        .ok_or(NoteRefuse::Outside)
}
