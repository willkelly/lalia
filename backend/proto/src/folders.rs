//! Shared folders (`doc/design/folders.md` 2.2). The entries live in General.
//! What is in a folder stands in a file, the list, which an entry only names.

use minicbor::{Decode, Decoder, Encode};

use crate::chat::{AuthorId, MessageRef};
use crate::ids::{BlobHash, DeviceId};
use crate::wire::{WireError, decode, fields, understood};

/// Key 0 is the time, and key 1 names the share if the entry changes one.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub enum FoldersPayload {
    #[n(0)]
    #[cbor(map)]
    Share {
        #[n(0)]
        stamp_ms: i64,
        #[n(2)]
        name: String,
    },
    #[n(1)]
    #[cbor(map)]
    List {
        #[n(0)]
        stamp_ms: i64,
        #[n(1)]
        share: MessageRef,
        #[n(2)]
        hash: BlobHash,
        #[n(3)]
        size: u64,
        #[n(4)]
        files: u64,
        #[n(5)]
        bytes: u64,
        /// The device that writes this, for the reduction. The signature
        /// decides whether that is true.
        #[n(6)]
        device: DeviceId,
    },
    /// Final.
    #[n(2)]
    #[cbor(map)]
    Stop {
        #[n(0)]
        stamp_ms: i64,
        #[n(1)]
        share: MessageRef,
    },
}

const KINDS: u32 = 3;

impl FoldersPayload {
    pub fn stamp_ms(&self) -> i64 {
        match self {
            Self::Share { stamp_ms, .. }
            | Self::List { stamp_ms, .. }
            | Self::Stop { stamp_ms, .. } => *stamp_ms,
        }
    }

    /// The share that it changes.
    pub fn share(&self) -> Option<MessageRef> {
        match self {
            Self::Share { .. } => None,
            Self::List { share, .. } | Self::Stop { share, .. } => Some(*share),
        }
    }
}

/// What this version makes of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    Known(FoldersPayload),
    /// Written by a later version. If it names a share, it changes that one.
    Newer {
        stamp_ms: Option<i64>,
        share: Option<MessageRef>,
    },
}

/// Fails for damaged bytes.
pub fn read(payload: &[u8]) -> Result<Read, WireError> {
    let entry = match decode::<FoldersPayload>(payload) {
        Ok(entry) => entry,
        Err(error) => return later_kind(payload).ok_or(error),
    };
    Ok(if understood(&entry, payload) {
        Read::Known(entry)
    } else {
        Read::Newer {
            stamp_ms: Some(entry.stamp_ms()),
            share: entry.share(),
        }
    })
}

/// None if these bytes are no whole entry of a kind that is still free.
fn later_kind(payload: &[u8]) -> Option<Read> {
    let mut d = Decoder::new(payload);
    if d.array().ok()? != Some(2) || d.u32().ok()? < KINDS {
        return None;
    }
    let body = d.position();
    d.skip().ok()?;
    if d.position() != payload.len() {
        return None;
    }
    let body = fields(&mut Decoder::new(&payload[body..])).unwrap_or_default();
    Some(Read::Newer {
        stamp_ms: body.get(&0).and_then(|field| decode(field).ok()),
        share: body.get(&1).and_then(|field| decode(field).ok()),
    })
}

/// The file that says what is in the folder, and what a page says of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FolderList {
    #[n(0)]
    pub hash: BlobHash,
    #[n(1)]
    pub size: u64,
    #[n(2)]
    pub files: u64,
    #[n(3)]
    pub bytes: u64,
    #[n(4)]
    pub stamp_ms: i64,
}

/// `items.data` of a share.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FolderState {
    #[n(0)]
    pub author: AuthorId,
    /// The only device whose lists count.
    #[n(1)]
    pub device: DeviceId,
    /// As the sender wrote it. Clean it before use.
    #[n(2)]
    pub name: String,
    #[n(3)]
    pub list: Option<FolderList>,
    #[n(4)]
    pub stopped: bool,
    #[n(5)]
    pub stamp_ms: i64,
    /// A later version of Lalia has changed it in a way that this one cannot
    /// show.
    #[n(6)]
    pub newer: bool,
}
