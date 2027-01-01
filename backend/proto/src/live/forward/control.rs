//! The single bidirectional stream of a blind forwarder connection.
//! Each direction sends complete declarations, with room for new fields.
use std::collections::{BTreeMap, BTreeSet};

use minicbor::{Decode, Decoder, Encode, Encoder};

use super::server::{PEOPLE, STREAMS};
use super::{Carries, FrameError, Tells};
use crate::link::Fields;

pub const ALPN: &[u8] = b"lalia/forward";
const MAX_BODY: usize = 32 * 1024;

/// Before allocating the body, in both directions.
pub fn control_length(prefix: [u8; 4]) -> Result<usize, FrameError> {
    let len = usize::try_from(u32::from_be_bytes(prefix)).map_err(|_| FrameError::TooLarge)?;
    match len {
        0 => Err(FrameError::Malformed),
        1..=MAX_BODY => Ok(len),
        _ => Err(FrameError::TooLarge),
    }
}

fn frame(
    number: u64,
    gives: impl Encode<()>,
    takes: impl Encode<()>,
) -> Result<Vec<u8>, FrameError> {
    let mut out = Encoder::new(vec![0; 4]);
    out.map(3)?
        .u8(0)?
        .u64(number)?
        .u8(1)?
        .encode(gives)?
        .u8(2)?
        .encode(takes)?;
    let mut raw = out.into_writer();
    let prefix = u32::try_from(raw.len() - 4)
        .map_err(|_| FrameError::TooLarge)?
        .to_be_bytes();
    control_length(prefix)?;
    raw[..4].copy_from_slice(&prefix);
    Ok(raw)
}

fn fields(body: &[u8]) -> Result<Fields<'_>, FrameError> {
    if body.len() > MAX_BODY {
        return Err(FrameError::TooLarge);
    }
    Fields::read(body)
}

// Check each collection's declared size before decoding even its first item.
// Duplicate entries must not hide an oversized declaration or change consent.
fn count(n: Option<u64>, limit: usize) -> Result<usize, FrameError> {
    usize::try_from(n.ok_or(FrameError::Malformed)?)
        .ok()
        .filter(|&n| n <= limit)
        .ok_or(FrameError::TooLarge)
}

fn map<'a, K: Ord + Decode<'a, ()>, V>(
    input: &mut Decoder<'a>,
    limit: usize,
    mut read: impl FnMut(&mut Decoder<'a>) -> Result<V, FrameError>,
) -> Result<BTreeMap<K, V>, FrameError> {
    let mut result = BTreeMap::new();
    for _ in 0..count(input.map()?, limit)? {
        let key = input.decode()?;
        if result.insert(key, read(input)?).is_some() {
            return Err(FrameError::Malformed);
        }
    }
    Ok(result)
}

fn set<'a, K: Ord + Decode<'a, ()>>(input: &mut Decoder<'a>) -> Result<BTreeSet<K>, FrameError> {
    let mut result = BTreeSet::new();
    for _ in 0..count(input.array()?, PEOPLE)? {
        if !result.insert(input.decode()?) {
            return Err(FrameError::Malformed);
        }
    }
    Ok(result)
}

impl Tells {
    /// Includes the length prefix.
    pub fn encode(&self, number: u64) -> Result<Vec<u8>, FrameError> {
        if !self.fits() {
            return Err(FrameError::TooLarge);
        }
        frame(number, &self.gives, &self.takes)
    }

    /// Without the length prefix.
    pub fn decode(body: &[u8]) -> Result<(u64, Self), FrameError> {
        let fields = fields(body)?;
        let gives = map(&mut Decoder::new(fields.raw(1)?), STREAMS, set)?;
        let takes = set(&mut Decoder::new(fields.raw(2)?))?;
        Ok((fields.get(0)?, Self { gives, takes }))
    }
}

impl Carries {
    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        if self.gives.len() > STREAMS
            || self.takes.len() > PEOPLE
            || self.gives.values().any(|v| v.len() > PEOPLE)
        {
            return Err(FrameError::TooLarge);
        }
        frame(self.number, &self.gives, &self.takes)
    }

    pub fn decode(body: &[u8]) -> Result<Self, FrameError> {
        let fields = fields(body)?;
        let gives = map(&mut Decoder::new(fields.raw(1)?), STREAMS, |d| {
            map(d, PEOPLE, |d| Ok(d.decode()?))
        })?;
        let takes = map(&mut Decoder::new(fields.raw(2)?), PEOPLE, |d| {
            Ok(d.decode()?)
        })?;
        Ok(Self {
            number: fields.get(0)?,
            gives,
            takes,
        })
    }
}
