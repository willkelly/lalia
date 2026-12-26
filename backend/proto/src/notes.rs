//! The entries of a shared note (`doc/design/notes.md`, section 2).
//!
//! An entry puts one run of text beside a character and takes out ranges of
//! others. A character is named by the entry that wrote it and its number
//! there. These bytes are signed for ever, and so is the way in which
//! characters are counted: Unicode scalar values from 0, exactly as signed.
use minicbor::bytes::ByteArray;
use minicbor::decode::Error;
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::chat::{MessageRef, UnknownPayload};
use crate::wire::{WireError, decode, fields, understood};

/// Names the text of a run beside its entry. One entry can be signed with two
/// contents, and then a reference must not meet the wrong one.
pub type RunCheck = ByteArray<8>;

pub fn run_check(text: &str) -> RunCheck {
    let hash = blake3::derive_key("lalia/note-run-check/v1", text.as_bytes());
    let mut check = [0; 8];
    check.copy_from_slice(&hash[..8]);
    check.into()
}

/// One character of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Encode, Decode)]
#[cbor(map)]
pub struct Character {
    #[n(0)]
    pub entry: MessageRef,
    #[n(1)]
    pub check: RunCheck,
    #[n(2)]
    pub number: u32,
}

/// Where a run hangs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The writer saw no character at all, also no hidden one.
    Start,
    Before(Character),
    After(Character),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Put {
    pub place: Place,
    pub text: String,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct PutWire {
    #[n(0)]
    beside: Option<Character>,
    #[n(1)]
    side: Option<u32>,
    #[n(2)]
    text: String,
}

impl<C> Encode<C> for Put {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        let (beside, side) = match self.place {
            Place::Start => (None, None),
            Place::Before(c) => (Some(c), Some(0)),
            Place::After(c) => (Some(c), Some(1)),
        };
        PutWire {
            beside,
            side,
            text: self.text.clone(),
        }
        .encode(e, ctx)
    }
}

impl<'b, C> Decode<'b, C> for Put {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, Error> {
        let PutWire { beside, side, text } = PutWire::decode(d, ctx)?;
        let place = match (beside, side) {
            (None, None) => Place::Start,
            (Some(c), Some(0)) => Place::Before(c),
            (Some(c), Some(1)) => Place::After(c),
            _ => return Err(Error::message("a run beside no known place")),
        };
        Ok(Self { place, text })
    }
}

/// Ranges of one run that are taken out, each as (first, count).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Out {
    #[n(0)]
    pub entry: MessageRef,
    #[n(1)]
    pub check: RunCheck,
    #[n(2)]
    pub ranges: Vec<(u32, u32)>,
}

/// Encoded as `[kind, body]`, like a chat entry. In the body of every kind,
/// also a later one, key 0 is the time and key 1 the note, except in the kind
/// that creates a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotePayload {
    Create(Create),
    Change(Change),
    Delete(Delete),
    Restore(Restore),
    Unknown(UnknownPayload),
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Create {
    #[n(0)]
    pub stamp_ms: i64,
    #[n(2)]
    pub sent_ms: i64,
    #[n(3)]
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Change {
    #[n(0)]
    pub stamp_ms: i64,
    #[n(1)]
    pub note: MessageRef,
    #[n(2)]
    pub sent_ms: i64,
    #[n(3)]
    pub put: Option<Put>,
    #[n(4)]
    pub out: Option<Vec<Out>>,
}

impl Change {
    /// No text and no range. Nobody writes that.
    fn empty(&self) -> bool {
        self.put.as_ref().is_none_or(|put| put.text.is_empty())
            && self.out.iter().flatten().all(|out| out.ranges.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Delete {
    #[n(0)]
    pub stamp_ms: i64,
    #[n(1)]
    pub note: MessageRef,
    #[n(2)]
    pub sent_ms: i64,
}

/// Undoes the deletions that its writer knew.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Restore {
    #[n(0)]
    pub stamp_ms: i64,
    #[n(1)]
    pub note: MessageRef,
    #[n(2)]
    pub sent_ms: i64,
    #[n(3)]
    pub deletes: Vec<MessageRef>,
}

impl<C> Encode<C> for NotePayload {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.array(2)?;
        match self {
            Self::Create(body) => body.encode(e.u32(0)?, ctx),
            Self::Change(body) => body.encode(e.u32(1)?, ctx),
            Self::Delete(body) => body.encode(e.u32(2)?, ctx),
            Self::Restore(body) => body.encode(e.u32(3)?, ctx),
            Self::Unknown(body) => body.write(e),
        }
    }
}

impl<'b, C> Decode<'b, C> for NotePayload {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, Error> {
        if d.array()? != Some(2) {
            return Err(Error::message("a note entry must be [kind, body]"));
        }
        Ok(match d.u32()? {
            0 => Self::Create(Create::decode(d, ctx)?),
            1 => Self::Change(Change::decode(d, ctx)?),
            2 => Self::Delete(Delete::decode(d, ctx)?),
            3 => Self::Restore(Restore::decode(d, ctx)?),
            kind => Self::Unknown(UnknownPayload::read(kind, d)?),
        })
    }
}

/// What this version makes of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    Known(NotePayload),
    /// Written by a later version. If it names a note, it changes that one.
    Newer {
        stamp_ms: Option<i64>,
        note: Option<MessageRef>,
    },
}

/// Fails for damaged bytes.
pub fn read(payload: &[u8]) -> Result<Read, WireError> {
    let entry = decode::<NotePayload>(payload)?;
    let (stamp_ms, note) = match &entry {
        NotePayload::Create(c) => (c.stamp_ms, None),
        NotePayload::Change(c) => (c.stamp_ms, Some(c.note)),
        NotePayload::Delete(d) => (d.stamp_ms, Some(d.note)),
        NotePayload::Restore(r) => (r.stamp_ms, Some(r.note)),
        NotePayload::Unknown(later) => {
            let body = fields(&mut Decoder::new(later.raw_body())).unwrap_or_default();
            return Ok(Read::Newer {
                stamp_ms: body.get(&0).and_then(|field| decode(field).ok()),
                note: body.get(&1).and_then(|field| decode(field).ok()),
            });
        }
    };
    if !understood(&entry, payload) {
        let stamp_ms = Some(stamp_ms);
        return Ok(Read::Newer { stamp_ms, note });
    }
    if matches!(&entry, NotePayload::Change(c) if c.empty()) {
        let error = "a change that changes nothing".to_owned();
        return Err(WireError::Decode(error));
    }
    Ok(Read::Known(entry))
}
