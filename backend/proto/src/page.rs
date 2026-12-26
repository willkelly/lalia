//! Many messages in one signed entry (`doc/design/pages.md`, section 2).
//!
//! The plaintext of an entry of [`FeatureLabel::Page`] is one packed map of
//! columns. Like columns lie side by side because they pack better so.

use std::collections::BTreeSet;

use minicbor::bytes::ByteVec;
use minicbor::{Decode, Encode};
use miniz_oxide::{deflate, inflate};

use crate::ids::EventId;
use crate::sync_gate::FeatureLabel;
use crate::wire::{FIRST_IGNORABLE_KEY, decode, encode, single_map};

/// These limits may only ever grow: a version that refused an old page would
/// lose its messages. More than this version allows is from a newer one.
pub const MAX_MESSAGES: usize = 256;
pub const MAX_UNPACKED: usize = 1024 * 1024;
const LEVEL: u8 = 9;

/// How many messages an entry of this kind can bring.
pub fn most(feature: FeatureLabel) -> usize {
    if feature == FeatureLabel::Page {
        MAX_MESSAGES
    } else {
        1
    }
}

/// What a single entry would hold, byte for byte in `payload`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub event: EventId,
    /// The author's number, as `author_seq` of a single entry.
    pub sequence: u64,
    pub feature: FeatureLabel,
    pub payload: Vec<u8>,
}

/// The same answer on every device: it depends on the page alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageError {
    /// Kept until an update can read it.
    Newer,
    Damaged(&'static str),
}

/// Every key below [`FIRST_IGNORABLE_KEY`] must be understood.
const KNOWN: u64 = 4;

#[derive(Encode, Decode)]
#[cbor(map)]
struct Columns {
    #[n(0)]
    events: ByteVec,
    /// The first number, then the distance of each from the one before it.
    #[n(1)]
    sequences: Vec<u64>,
    #[n(2)]
    features: Vec<FeatureLabel>,
    #[n(3)]
    payloads: Vec<ByteVec>,
}

/// The author reads its own page before anyone signs it, so `unpack` is the
/// only place that knows these rules. Whether the hour of the entry fits is for
/// whoever reads the payloads.
pub fn pack(messages: &[Message]) -> Result<Vec<u8>, PageError> {
    let mut last = 0;
    let mut sequences = Vec::with_capacity(messages.len());
    for m in messages {
        let step = m.sequence.checked_sub(last);
        sequences.push(step.ok_or(PageError::Damaged("numbers do not rise"))?);
        last = m.sequence;
    }
    let columns = Columns {
        events: messages
            .iter()
            .flat_map(|m| *m.event.as_bytes())
            .collect::<Vec<_>>()
            .into(),
        sequences,
        features: messages.iter().map(|m| m.feature).collect(),
        payloads: messages.iter().map(|m| m.payload.clone().into()).collect(),
    };
    let plain = encode(&columns).map_err(|_| PageError::Damaged("not encoded"))?;
    let packed = deflate::compress_to_vec(&plain, LEVEL);
    if unpack(&packed)? != messages {
        return Err(PageError::Damaged("packed wrongly"));
    }
    Ok(packed)
}

pub fn unpack(packed: &[u8]) -> Result<Vec<Message>, PageError> {
    let plain = inflate::decompress_to_vec_with_limit(packed, MAX_UNPACKED).map_err(|e| {
        if e.status == inflate::TINFLStatus::HasMoreOutput {
            PageError::Newer
        } else {
            PageError::Damaged("cannot be unpacked")
        }
    })?;
    let keys = single_map(&plain).map_err(|_| PageError::Damaged("not one map"))?;
    if keys
        .range(KNOWN..FIRST_IGNORABLE_KEY.unsigned_abs())
        .next()
        .is_some()
    {
        return Err(PageError::Newer);
    }
    let columns: Columns = decode(&plain).map_err(|_| PageError::Damaged("bad columns"))?;
    let n = columns.payloads.len();
    let (events, rest) = columns.events.as_chunks::<{ EventId::LEN }>();
    if n == 0
        || !rest.is_empty()
        || [
            events.len(),
            columns.sequences.len(),
            columns.features.len(),
        ] != [n; 3]
    {
        return Err(PageError::Damaged("columns of different length"));
    }
    if n > MAX_MESSAGES {
        return Err(PageError::Newer);
    }
    let mut seen = BTreeSet::new();
    let mut sequence = 0_u64;
    let mut messages = Vec::with_capacity(n);
    for (((event, step), feature), payload) in events
        .iter()
        .zip(columns.sequences)
        .zip(columns.features)
        .zip(columns.payloads)
    {
        sequence = sequence
            .checked_add(step)
            .filter(|&s| step > 0 && i64::try_from(s).is_ok())
            .ok_or(PageError::Damaged("numbers do not rise"))?;
        if !seen.insert(event) {
            return Err(PageError::Damaged("one event twice"));
        }
        if feature == FeatureLabel::Page {
            return Err(PageError::Damaged("a page in a page"));
        }
        messages.push(Message {
            event: EventId::from_bytes(*event),
            sequence,
            feature,
            payload: payload.into(),
        });
    }
    Ok(messages)
}
