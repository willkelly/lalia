//! The encrypted payload of one App entry. Each operation is its own
//! item. A reference names the exact signed original of another item.
pub use crate::ids::EntryRef as Root;
use crate::wire::{FIRST_IGNORABLE_KEY, decode, single_map, value};
use minicbor::{Decode, Decoder, Encode};

pub mod dated;

/// Inside key 5. Neither the App wire reader nor relay depends on this
/// package-level contract. Links are independent of the parent in key 6.
#[derive(Debug, PartialEq, Eq)]
pub struct Body<'a> {
    pub data: &'a [u8],
    pub links: Vec<Root>,
}

impl<'a> Body<'a> {
    pub const LIMIT: usize = 1024;
    pub const LINKS: usize = 8;

    /// Each exact reference is an array of three 32-byte strings and a
    /// 16-byte string. Both enclosing array headers take one byte each.
    pub const fn data_limit(links: usize) -> usize {
        if links > Self::LINKS {
            return 0;
        }
        let room = Self::LIMIT - 2 - links * (1 + 3 * 34 + 17);
        room - if room > 257 { 3 } else { 2 }
    }

    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() > Self::LIMIT {
            return None;
        }
        let mut d = Decoder::new(bytes);
        if d.array().ok()? != Some(2) {
            return None;
        }
        let data = d.bytes().ok()?;
        let count = usize::try_from(d.array().ok()??).ok()?;
        if count > Self::LINKS {
            return None;
        }
        let mut links = Vec::with_capacity(count);
        for _ in 0..count {
            if d.probe().array().ok()? != Some(4) {
                return None;
            }
            links.push(d.decode().ok()?);
        }
        (d.position() == bytes.len()).then_some(Self { data, links })
    }

    pub fn encode(data: &[u8], links: &[Root]) -> Option<Vec<u8>> {
        if links.len() > Self::LINKS || data.len() > Self::data_limit(links.len()) {
            return None;
        }
        let mut e = minicbor::Encoder::new(Vec::new());
        e.array(2).ok()?.bytes(data).ok()?.encode(links).ok()?;
        let bytes = e.into_writer();
        (bytes.len() <= Self::LIMIT).then_some(bytes)
    }
}

/// The author's device reports what prompted this operation. This says
/// nothing about authority, the program used or whether a person acted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum Cause {
    #[n(0)]
    Click,
    #[n(1)]
    Trigger,
}

/// A view of the fields we understand. Relay the original, never a
/// re-encoding of this view: it may have additional fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode)]
#[cbor(map)]
pub struct Operation<'a> {
    #[n(0)]
    pub stamp_ms: i64,
    /// Public key bytes and ASCII name. This is a name, never authority.
    #[cbor(n(2), with = "minicbor::bytes")]
    pub package: &'a [u8],
    #[n(3)]
    pub format: u32,
    #[n(4)]
    pub kind: u32,
    #[cbor(n(5), with = "minicbor::bytes")]
    pub body: &'a [u8],
    #[n(6)]
    pub root: Option<Root>,
    /// Missing and unrecognized statements are both unspecified.
    #[n(32)]
    pub cause: Option<Cause>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Read<'a> {
    Known(Operation<'a>),
    Newer(Option<i64>),
    Damaged(Option<i64>),
}

/// Keep the original slices. In particular, a body too large to display
/// still has a meaning and must not be copied into a view just to size it.
pub fn read(payload: &[u8]) -> Read<'_> {
    let Ok(keys) = single_map(payload) else {
        return Read::Damaged(None);
    };
    let mut fields = [None; 7];
    let mut cause = None;
    let mut d = Decoder::new(payload);
    // single_map checked the entire map, including key types and uniqueness.
    if d.map().is_err() {
        return Read::Damaged(None);
    }
    for _ in &keys {
        let Ok(key) = d.u64() else {
            return Read::Damaged(None);
        };
        let start = d.position();
        if value(&mut d).is_none() {
            return Read::Damaged(None);
        }
        if key == 32 {
            cause = decode(&payload[start..d.position()]).ok();
        } else if let Ok(i) = usize::try_from(key)
            && let Some(slot) = fields.get_mut(i)
        {
            *slot = Some(&payload[start..d.position()]);
        }
    }
    let stamp = fields[0].and_then(|v| decode(v).ok());
    // Key 1 would mean a change to an existing core item.
    if keys.contains(&1)
        || keys
            .range(7..FIRST_IGNORABLE_KEY.unsigned_abs())
            .next()
            .is_some()
    {
        return Read::Newer(stamp);
    }
    let parse = || {
        let package = Decoder::new(fields[2]?).bytes().ok()?;
        if !crate::valid_package(package) {
            return None;
        }
        let root = if let Some(raw) = fields[6] {
            let mut d = Decoder::new(raw);
            if d.array().ok()? != Some(4) {
                return None;
            }
            Some(decode(raw).ok()?)
        } else {
            None
        };
        Some(Operation {
            stamp_ms: stamp?,
            package,
            format: decode(fields[3]?).ok()?,
            kind: decode(fields[4]?).ok()?,
            body: Decoder::new(fields[5]?).bytes().ok()?,
            root,
            cause,
        })
    };
    parse().map_or(Read::Damaged(stamp), Read::Known)
}
