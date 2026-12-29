//! The encrypted payload of one App entry. Each operation is its own
//! item. A reference names the exact signed original of another item.
pub use crate::ids::EntryRef as Root;
use crate::wire::{FIRST_IGNORABLE_KEY, decode, single_map, value};
use minicbor::{Decode, Decoder, Encode};

pub mod dated;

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
        let name = package.get(32..)?;
        if !(1..=32).contains(&name.len())
            || !name[0].is_ascii_lowercase()
            || !name
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        {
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
