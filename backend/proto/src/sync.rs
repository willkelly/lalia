//! Shared values of the audience protocol. Endpoints are local to a set.
pub mod discovery;
mod frame;
pub mod pair;
pub mod retry;
mod transfer;
pub mod walk;
pub use frame::{Ack, Head, ListPage, Message, Network, Open, RecordBatch};
pub use transfer::{Credit, Push, Receive};

use crate::chat::MAX_ORDER_TIMESTAMP_MS;
use crate::ids::{AudienceId, DeviceId, EntryHash};
use minicbor::{Decode, Encode};

/// Maximum keys, records or outcomes in a walk batch (sync-3c §5).
pub const T: usize = 256;

/// Exhaustion requires a new process start. Never wrap an identity or
/// reuse a generation, even after the last connection disappears.
pub fn advance(counter: u64) -> Option<u64> {
    counter.checked_add(1)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Encode, Decode)]
#[cbor(map)]
pub struct Session {
    #[n(0)]
    pub peer: DeviceId,
    #[n(1)]
    pub audience: AudienceId,
    #[n(2)]
    pub start: [u8; 16],
    #[n(3)]
    pub counter: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Set {
    Membership,
    Keys,
    Entries,
}

/// An hour containing at least one representable order timestamp.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Hour(i64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Key {
    Id(EntryHash),
    Entry(Hour, EntryHash),
}

/// Half-open. Absent endpoints denote the two distinct domain ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Range {
    set: Set,
    lower: Option<Key>,
    upper: Option<Key>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fingerprint {
    pub count: u64,
    pub digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Stored,
    Superseded,
    RefusedCap,
}

const HOUR_MS: i64 = 3_600_000;

impl Hour {
    pub const MIN: Self = Self(i64::MIN.div_euclid(HOUR_MS));
    pub const MAX: Self = Self(MAX_ORDER_TIMESTAMP_MS.div_euclid(HOUR_MS));

    pub fn new(hour: i64) -> Option<Self> {
        (Self::MIN.0..=Self::MAX.0)
            .contains(&hour)
            .then_some(Self(hour))
    }

    pub fn from_stamp(ms: i64) -> Option<Self> {
        (ms <= MAX_ORDER_TIMESTAMP_MS).then(|| Self(ms.div_euclid(HOUR_MS)))
    }

    pub fn value(self) -> i64 {
        self.0
    }

    pub fn placement(self) -> i64 {
        self.0.saturating_mul(HOUR_MS)
    }
}

impl Set {
    pub fn minimum(self) -> Key {
        let zero = EntryHash::from_bytes([0; 32]);
        match self {
            Self::Entries => Key::Entry(Hour::MIN, zero),
            Self::Keys | Self::Membership => Key::Id(zero),
        }
    }

    pub fn contains(self, key: Key) -> bool {
        matches!(
            (self, key),
            (Self::Entries, Key::Entry(..)) | (Self::Keys | Self::Membership, Key::Id(_))
        )
    }
}

impl Key {
    pub fn id(self) -> EntryHash {
        match self {
            Self::Id(id) | Self::Entry(_, id) => id,
        }
    }

    pub fn bytes(self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(40);
        if let Self::Entry(hour, _) = self {
            bytes.extend_from_slice(&(hour.value() ^ i64::MIN).to_be_bytes());
        }
        bytes.extend_from_slice(self.id().as_bytes());
        bytes
    }

    pub fn parse(set: Set, bytes: &[u8]) -> Option<Self> {
        let id = |raw: &[u8]| raw.try_into().ok().map(EntryHash::from_bytes);
        match set {
            Set::Entries => {
                let (hour, rest) = bytes.split_first_chunk::<8>()?;
                Some(Self::Entry(
                    Hour::new(i64::from_be_bytes(*hour) ^ i64::MIN)?,
                    id(rest)?,
                ))
            }
            Set::Membership | Set::Keys => id(bytes).map(Self::Id),
        }
    }
}

impl Range {
    /// Bisect the occupied key *domain*, independently of either database.
    /// Upper endpoints at the start of an hour exclude that hour entirely.
    pub fn split(self) -> Option<[Self; 2]> {
        let lo = self.lower.unwrap_or_else(|| self.set.minimum());
        let zero = EntryHash::from_bytes([0; 32]);
        let mut last = [255; 32];
        let hour = if let Key::Entry(low, _) = lo {
            let high = match self.upper {
                Some(Key::Entry(h, id)) => h.value() - i64::from(id == zero),
                None => Hour::MAX.value(),
                Some(Key::Id(_)) => return None,
            };
            if high < low.value() {
                return None;
            }
            if high > low.value() {
                let mid = (i128::from(low.value()) + i128::from(high) + 1).div_euclid(2);
                return self.children(Key::Entry(Hour::new(mid.try_into().ok()?)?, zero));
            }
            Some(low)
        } else {
            None
        };
        if let Some(end) = self.upper
            && !matches!(end, Key::Entry(h, _) if Some(h) != hour)
        {
            last = *end.id().as_bytes();
            let i = last.iter().rposition(|&b| b != 0)?;
            last[i] -= 1;
            last[i + 1..].fill(255);
        }
        let first = *lo.id().as_bytes();
        let i = first.iter().zip(last).position(|(&a, b)| a != b)?;
        let mask = 0x80_u8 >> (first[i] ^ last[i]).leading_zeros();
        let mut middle = first;
        middle[i] = (first[i] & !(mask - 1)) | mask;
        middle[i + 1..].fill(0);
        let id = EntryHash::from_bytes(middle);
        self.children(hour.map_or(Key::Id(id), |h| Key::Entry(h, id)))
    }

    fn children(self, mid: Key) -> Option<[Self; 2]> {
        (self.contains(mid) && mid > self.lower.unwrap_or_else(|| self.set.minimum())).then_some([
            Self {
                upper: Some(mid),
                ..self
            },
            Self {
                lower: Some(mid),
                ..self
            },
        ])
    }

    pub fn whole(set: Set) -> Self {
        Self {
            set,
            lower: None,
            upper: None,
        }
    }

    pub fn new(set: Set, lower: Option<Key>, upper: Option<Key>) -> Option<Self> {
        if !lower.into_iter().chain(upper).all(|key| set.contains(key))
            || lower.zip(upper).is_some_and(|(lo, hi)| lo > hi)
        {
            return None;
        }
        Some(Self { set, lower, upper })
    }

    pub fn set(self) -> Set {
        self.set
    }
    pub fn lower(self) -> Option<Key> {
        self.lower
    }
    pub fn upper(self) -> Option<Key> {
        self.upper
    }

    pub fn contains(self, key: Key) -> bool {
        self.set.contains(key)
            && self.lower.is_none_or(|lo| lo <= key)
            && self.upper.is_none_or(|hi| key < hi)
    }
}
