//! The host understands the interval. A package supplies the meanings
//! of the text fields. An older editor must keep everything beyond them.
use crate::wire::value;
use minicbor::{Decoder, Encoder};

pub const FORMAT: u32 = 2;
pub const CREATE: u32 = 0;
pub const EDIT: u32 = 1;
pub const REMOVE: u32 = 2;

// Array of four byte strings: three 32-byte IDs and one 16-byte ID.
// Reserve the reference even on Create, where it has yet to be assigned.
pub const BODY_LIMIT: usize = 1024 - (1 + 3 * 34 + 17);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval {
    pub all_day: bool,
    pub start: i64,
    pub end: i64,
}

impl Interval {
    /// Civil dates from 0001-01-01 through 9999-12-31, or UTC instants
    /// in those years. The viewer checks local conversion separately.
    pub fn valid(self) -> bool {
        let unit = if self.all_day { 1 } else { 86_400_000 };
        -719_162 * unit <= self.start && self.start < self.end && self.end < 2_932_897 * unit
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.all_day == other.all_day && self.start < other.end && other.start < self.end
    }
}

/// The unknown portions borrow the winning original. Do not re-encode
/// them: the author may be using a newer version on a different device.
pub struct Entry<'a> {
    pub interval: Interval,
    pub fields: Vec<&'a str>,
    extra_fields: u64,
    extra_elements: u64,
    tail: &'a [u8],
}

fn parse<'a>(bytes: &'a [u8], fields: &mut [&'a str]) -> Option<Entry<'a>> {
    if bytes.len() > BODY_LIMIT {
        return None;
    }
    let mut d = Decoder::new(bytes);
    let extra = d.array().ok()??.checked_sub(4)?;
    let interval = Interval {
        all_day: d.bool().ok()?,
        start: d.i64().ok()?,
        end: d.i64().ok()?,
    };
    if !interval.valid() {
        return None;
    }
    let count = d.array().ok()??;
    for field in fields.iter_mut().take(usize::try_from(count).ok()?) {
        *field = d.str().ok()?;
    }
    let tail = &bytes[d.position()..];
    let extra_fields = count.saturating_sub(u64::try_from(fields.len()).ok()?);
    for _ in 0..extra_fields {
        d.str().ok()?;
    }
    for _ in 0..extra {
        value(&mut d)?;
    }
    (d.position() == bytes.len()).then(|| Entry {
        interval,
        fields: fields.to_vec(),
        extra_fields,
        extra_elements: extra,
        tail,
    })
}

/// Project only the bounds; no field allocation during the history walk.
pub fn bounds(bytes: &[u8]) -> Option<Interval> {
    Some(parse(bytes, &mut [])?.interval)
}

impl<'a> Entry<'a> {
    pub fn read(bytes: &'a [u8], known: usize) -> Option<Self> {
        if !(1..=8).contains(&known) {
            return None;
        }
        parse(bytes, &mut [""; 8][..known])
    }
}

/// Return the actual encoding, including an oversized draft so the
/// native editor can show how many bytes must be removed before Submit.
pub fn draft(interval: Interval, fields: &[&str], previous: Option<&Entry<'_>>) -> Option<Vec<u8>> {
    if !interval.valid() || !(1..=8).contains(&fields.len()) {
        return None;
    }
    let (extra_fields, extra_elements, tail) = match previous {
        Some(old) if old.fields.len() == fields.len() => {
            (old.extra_fields, old.extra_elements, old.tail)
        }
        Some(_) => return None,
        None => (0, 0, &[][..]),
    };
    let mut e = Encoder::new(Vec::new());
    e.array(4 + extra_elements).ok()?;
    e.bool(interval.all_day).ok()?;
    e.i64(interval.start).ok()?;
    e.i64(interval.end).ok()?;
    e.array(u64::try_from(fields.len()).ok()? + extra_fields)
        .ok()?;
    for field in fields {
        e.str(field).ok()?;
    }
    let mut bytes = e.into_writer();
    bytes.extend_from_slice(tail);
    Some(bytes)
}
