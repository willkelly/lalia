//! The notes between two linked devices, and what waits to be sent.
use std::collections::BTreeMap;

use minicbor::{Decode, Encode};

use crate::ids::{AudienceId, BlobHash};
use crate::link::FrameError;

/// A file in a chat. The same bytes in another chat are another matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId {
    pub chat: AudienceId,
    pub hash: BlobHash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    /// Can you give me this? The question stays open.
    Want(FileId),
    /// To an open question, and again whenever the answer changes.
    Answer(FileId, bool),
    /// My question is closed.
    Enough(FileId),
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Wire {
    #[n(0)]
    kind: u32,
    #[n(1)]
    chat: Option<AudienceId>,
    #[n(2)]
    hash: Option<BlobHash>,
    #[n(3)]
    yes: Option<bool>,
}

impl Note {
    pub fn encode(self) -> impl Encode<()> {
        let (kind, file, yes) = match self {
            Self::Want(file) => (0, file, None),
            Self::Answer(file, yes) => (1, file, Some(yes)),
            Self::Enough(file) => (2, file, None),
        };
        Wire {
            kind,
            chat: Some(file.chat),
            hash: Some(file.hash),
            yes,
        }
    }

    /// None for a kind of a later version.
    pub fn decode(body: &[u8]) -> Result<Option<Self>, FrameError> {
        let wire: Wire = minicbor::decode(body)?;
        if wire.kind > 2 {
            return Ok(None);
        }
        let file = FileId {
            chat: wire.chat.ok_or(FrameError::Malformed)?,
            hash: wire.hash.ok_or(FrameError::Malformed)?,
        };
        Ok(Some(match wire.kind {
            0 => Self::Want(file),
            1 => Self::Answer(file, wire.yes.ok_or(FrameError::Malformed)?),
            _ => Self::Enough(file),
        }))
    }
}

/// What the other side of one Link still has to hear: for each file the last
/// thing said by each of the two roles, in the order of the files' first
/// note. So it never holds more than the open questions of both sides.
#[derive(Clone, Debug, Default)]
pub struct Outbox {
    next: u64,
    order: BTreeMap<u64, Note>,
    places: BTreeMap<(FileId, bool), u64>,
}

impl Outbox {
    fn place(note: Note) -> (FileId, bool) {
        match note {
            Note::Want(file) | Note::Enough(file) => (file, true),
            Note::Answer(file, _) => (file, false),
        }
    }

    /// Replaces the unsent note of the same role about this file, and gives
    /// it back.
    pub fn push(&mut self, note: Note) -> Option<Note> {
        let old = self.places.insert(Self::place(note), self.next);
        let old = old.and_then(|old| self.order.remove(&old));
        self.order.insert(self.next, note);
        self.next += 1;
        old
    }

    /// Take back an unsent answer.
    pub fn drop_answer(&mut self, file: FileId) {
        if let Some(place) = self.places.remove(&(file, false)) {
            self.order.remove(&place);
        }
    }

    pub fn pop(&mut self) -> Option<Note> {
        let (_, note) = self.order.pop_first()?;
        self.places.remove(&Self::place(note));
        Some(note)
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}
