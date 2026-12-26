//! What a mirrored message keeps of Discord (`doc/design/bridge-origin.md`).
//! IDs are Discord's own numbers. Only a bridge device may sign any of this.

use std::collections::{BTreeMap, BTreeSet};

use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::chat::AttachmentRef;
use crate::ids::BlobHash;
use crate::wire::fields;

/// Key 10 of a post: the fixed part, and beside it the changing part as it
/// was when the post was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub fixed: Fixed,
    pub now: Changing,
}

/// Keys 0 to 6 say who and what, and never change. Keys 7 to 9 are content: an
/// edit can bring newer ones, see [`Changing::fixed`]. One without `id` cannot
/// be read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Fixed {
    #[n(0)]
    pub id: u64,
    /// Absent if the message could not be read.
    #[n(1)]
    pub writer: Option<u64>,
    #[n(2)]
    pub name: Option<String>,
    /// Absent for a person.
    #[n(3)]
    pub program: Option<Program>,
    #[n(4)]
    pub thread: Option<u64>,
    /// Absent if it answers nothing on Discord. A link without it is ours.
    #[n(5)]
    pub answers: Option<Answers>,
    /// Discord's number for the kind of message. Absent for an ordinary one.
    #[n(6)]
    pub kind: Option<u32>,
    #[n(7)]
    pub stickers: Option<Vec<Sticker>>,
    #[n(8)]
    pub files: Option<Vec<File>>,
    /// The bridge's own words, which it also cuts to a limit.
    #[n(9)]
    pub notice: Option<String>,
}

/// The writer is no person.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Program {
    /// A webhook, else a bot.
    #[n(0)]
    pub webhook: bool,
    /// The mark of a webhook's picture, which belongs to the message.
    #[n(1)]
    pub picture: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Answers {
    #[n(0)]
    pub message: u64,
    /// Only if it is another channel.
    #[n(1)]
    pub channel: Option<u64>,
    /// It is a copy of that message, no answer.
    #[n(2)]
    pub forwarded: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Sticker {
    #[n(0)]
    pub id: u64,
    #[n(1)]
    pub name: String,
    /// Discord's number for the format.
    #[n(2)]
    pub format: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct File {
    #[n(0)]
    pub id: u64,
    #[n(1)]
    pub name: String,
    #[n(2)]
    pub size: u64,
    #[n(3)]
    pub mime: Option<String>,
    #[n(4)]
    pub width: Option<u32>,
    #[n(5)]
    pub height: Option<u32>,
    #[n(6)]
    pub length_ms: Option<u64>,
    #[n(7)]
    pub description: Option<String>,
    /// Discord's marks, such as spoiler and voice message.
    #[n(8)]
    pub flags: Option<u64>,
}

/// Key 4 of an edit, and part of [`Origin`]. Each edit repeats all of it,
/// because the last edit holds alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changing {
    /// When it was last edited on Discord. Only this makes "edited".
    pub edited_ms: Option<i64>,
    pub reactions: Option<Vec<Reactions>>,
    /// Of the thread that this message began.
    pub title: Option<String>,
    /// Whole, if it is no longer that of the post: with other content, or
    /// readable for the first time.
    pub fixed: Option<Fixed>,
    /// Which of its files are in Lalia. Absent in what the bridge asks for if
    /// that says nothing about them: then they stay.
    pub copies: Option<Vec<FileCopy>>,
    /// Fields of a newer bridge, as they came. The next edit repeats them.
    pub later: BTreeMap<i64, Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Reactions {
    /// Absent for an ordinary sign, which stands in `name`.
    #[n(0)]
    pub emoji: Option<u64>,
    #[n(1)]
    pub name: String,
    #[n(2)]
    pub count: u64,
}

/// A file of key 8 that is in Lalia. Its name stands there.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileCopy {
    /// Discord's ID of the file.
    #[n(0)]
    pub id: u64,
    #[n(1)]
    pub hash: BlobHash,
    /// Of these bytes. The one in key 8 is Discord's, and can be another.
    #[n(2)]
    pub size: u64,
    /// The shape of these bytes, if it is another than in key 8.
    #[n(3)]
    pub width: Option<u32>,
    #[n(4)]
    pub height: Option<u32>,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct ChangingWire {
    #[n(32)]
    edited_ms: Option<i64>,
    #[n(33)]
    reactions: Option<Vec<Reactions>>,
    #[n(34)]
    title: Option<String>,
    #[n(35)]
    fixed: Option<Fixed>,
    #[n(36)]
    copies: Option<Vec<FileCopy>>,
}

const LAST_KNOWN_KEY: i64 = 36;

impl Fixed {
    /// This one with the content of a newer reading. Who wrote what in answer
    /// to whom never changes, once it could be read.
    fn holding(&self, newer: &Self) -> Self {
        if self.writer.is_none() {
            return newer.clone();
        }
        Self {
            stickers: newer.stickers.clone(),
            files: newer.files.clone(),
            notice: newer.notice.clone(),
            ..self.clone()
        }
    }
}

impl Origin {
    /// The fixed part with the newest content.
    pub fn shown(&self) -> Fixed {
        match &self.now.fixed {
            Some(newer) => self.fixed.holding(newer),
            None => self.fixed.clone(),
        }
    }

    /// The files that are in Lalia, in the order in which they came, so one
    /// that is added moves none. One that the message no longer has on Discord
    /// is left out, and those after it move up. Each stands here once.
    pub fn files(&self) -> Vec<AttachmentRef> {
        let there = self.shown().files.unwrap_or_default();
        let copy = |copy: &FileCopy| {
            let file = there.iter().find(|file| file.id == copy.id)?;
            let shape = copy.width.zip(copy.height);
            let shape = shape.or(file.width.zip(file.height)).unzip();
            Some(AttachmentRef {
                blob_hash: copy.hash,
                size: copy.size,
                name: file.name.clone(),
                mime: file.mime.clone(),
                blind_ref: None,
                width: shape.0,
                height: shape.1,
            })
        };
        let mut named = BTreeSet::new();
        let copies = self.now.copies.iter().flatten();
        let copies = copies.filter(|copy| named.insert(copy.id));
        copies.filter_map(copy).collect()
    }

    /// What the next edit must hold to say `now`: with everything that a
    /// newer bridge wrote, the files if `now` does not name them, and with key
    /// 35 only if it differs from the post.
    /// Without key 35 `now` has the content of the post, so to ask for the
    /// answer once more gives the same.
    pub fn next(&self, mut now: Changing) -> Changing {
        for (key, value) in &self.now.later {
            now.later.entry(*key).or_insert_with(|| value.clone());
        }
        now.copies = now.copies.or_else(|| self.now.copies.clone());
        let next = self
            .shown()
            .holding(now.fixed.as_ref().unwrap_or(&self.fixed));
        now.fixed = (next != self.fixed).then_some(next);
        now
    }
}

impl Changing {
    /// Every field with its bytes, also those of a newer bridge.
    fn parts(&self) -> Result<BTreeMap<i64, Vec<u8>>, String> {
        let known = ChangingWire {
            edited_ms: self.edited_ms,
            reactions: self.reactions.clone(),
            title: self.title.clone(),
            fixed: self.fixed.clone(),
            copies: self.copies.clone(),
        };
        let mut parts = self.later.clone();
        parts.extend(split(&known)?);
        Ok(parts)
    }
}

fn split<T: Encode<()>>(value: &T) -> Result<BTreeMap<i64, Vec<u8>>, String> {
    let bytes = minicbor::to_vec(value).map_err(|e| e.to_string())?;
    let parts = fields(&mut Decoder::new(&bytes)).map_err(|e| e.to_string())?;
    Ok(parts
        .into_iter()
        .map(|(key, v)| (key, v.to_vec()))
        .collect())
}

fn write<W: Write>(
    e: &mut Encoder<W>,
    parts: &BTreeMap<i64, Vec<u8>>,
) -> Result<(), EncodeError<W::Error>> {
    e.map(parts.len() as u64)?;
    for (key, value) in parts {
        e.i64(*key)?;
        e.writer_mut()
            .write_all(value)
            .map_err(EncodeError::write)?;
    }
    Ok(())
}

impl<C> Encode<C> for Changing {
    fn encode<W: Write>(&self, e: &mut Encoder<W>, _: &mut C) -> Result<(), EncodeError<W::Error>> {
        write(e, &self.parts().map_err(EncodeError::message)?)
    }
}

impl<C> Encode<C> for Origin {
    fn encode<W: Write>(&self, e: &mut Encoder<W>, _: &mut C) -> Result<(), EncodeError<W::Error>> {
        let mut parts = self.now.parts().map_err(EncodeError::message)?;
        parts.extend(split(&self.fixed).map_err(EncodeError::message)?);
        write(e, &parts)
    }
}

impl<'b, C> Decode<'b, C> for Changing {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, minicbor::decode::Error> {
        let start = d.position();
        let later = fields(d)?
            .into_iter()
            .filter(|(key, _)| *key > LAST_KNOWN_KEY)
            .map(|(key, value)| (key, value.to_vec()))
            .collect();
        let known: ChangingWire = minicbor::decode(&d.input()[start..d.position()])?;
        Ok(Self {
            edited_ms: known.edited_ms,
            reactions: known.reactions,
            title: known.title,
            fixed: known.fixed,
            copies: known.copies,
            later,
        })
    }
}

impl<'b, C> Decode<'b, C> for Origin {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let start = d.position();
        let now = Changing::decode(d, ctx)?;
        let fixed = minicbor::decode(&d.input()[start..d.position()])?;
        Ok(Self { fixed, now })
    }
}
