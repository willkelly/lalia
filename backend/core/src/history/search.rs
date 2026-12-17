//! Consumer-paced, newest-first literal search. The driver verifies each
//! candidate in the current scope. No bodies, queries or leases live here.
use std::ops::Bound;

const HITS: usize = 100;
const ROWS: usize = 1024;
const BYTES: usize = 4 << 20;

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Hit,
    Miss,
    Unavailable,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Outside,
    Unvisited,
    Recheck,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    More,
    Partial,
    Complete,
}

pub enum End {
    Exhausted,
    Unavailable,
}

/// A demand must refer to this exact handoff. An empty final slice can
/// share a cursor with the preceding non-final one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer<K> {
    generation: super::Id,
    cursor: Option<K>,
    end: bool,
}

pub struct Slice<K> {
    pub hits: Vec<K>,
    pub checked: u64,
    pub unavailable: u64,
    pub coverage: Coverage,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    NotReading,
    OutOfOrder,
    Overflow,
}

enum State {
    Reading,
    Waiting { end: bool },
    Finished,
    Cancelled,
}

pub struct Scan<K> {
    generation: super::Id,
    upper: Option<K>,
    cursor: Option<K>,
    state: State,
    checked: u64,
    unavailable: u64,
    first_hit: bool,
    hits: Vec<K>,
    rows: usize,
    bytes: usize,
}

impl<K: Copy + Ord> Scan<K> {
    /// Use a fresh generation for each search, including a restart of
    /// the same query. None means a verified empty interval.
    pub fn new(generation: super::Id, upper: Option<K>) -> Self {
        Self {
            generation,
            upper,
            cursor: None,
            state: if upper.is_some() {
                State::Reading
            } else {
                State::Waiting { end: true }
            },
            checked: 0,
            unavailable: 0,
            first_hit: true,
            hits: Vec::new(),
            rows: 0,
            bytes: 0,
        }
    }

    pub fn resume(&self) -> Option<Bound<K>> {
        if !matches!(self.state, State::Reading) {
            return None;
        }
        Some(match self.cursor {
            Some(key) => Bound::Excluded(key),
            None => Bound::Included(self.upper?),
        })
    }

    /// Charge all decoded bytes including index and evidence reads. Stop
    /// immediately on an offer and release the snapshot before handoff.
    pub fn visit(
        &mut self,
        key: K,
        bytes: usize,
        decision: Decision,
    ) -> Result<Option<Offer<K>>, Error> {
        let bound = self.resume().ok_or(Error::NotReading)?;
        if !matches!(bound, Bound::Included(k) if key <= k)
            && !matches!(bound, Bound::Excluded(k) if key < k)
        {
            return Err(Error::OutOfOrder);
        }
        self.checked = self.checked.checked_add(1).ok_or(Error::Overflow)?;
        self.cursor = Some(key);
        self.rows += 1;
        self.bytes = self.bytes.saturating_add(bytes);
        match decision {
            Decision::Hit => self.hits.push(key),
            Decision::Miss => {}
            Decision::Unavailable => self.unavailable = self.unavailable.saturating_add(1),
        }
        if self.rows >= ROWS
            || self.bytes >= BYTES
            || self.hits.len() >= HITS
            || (self.first_hit && !self.hits.is_empty())
        {
            self.state = State::Waiting { end: false };
        }
        Ok(self.offer())
    }

    /// A failed range is one unavailable unit even if its size is unknown.
    pub fn finish(&mut self, end: End) -> Result<Offer<K>, Error> {
        if !matches!(self.state, State::Reading) {
            return Err(Error::NotReading);
        }
        if matches!(end, End::Unavailable) {
            self.unavailable = self.unavailable.saturating_add(1);
        }
        self.state = State::Waiting { end: true };
        self.offer().ok_or(Error::NotReading)
    }

    pub fn offer(&self) -> Option<Offer<K>> {
        let State::Waiting { end } = self.state else {
            return None;
        };
        Some(Offer {
            generation: self.generation,
            cursor: self.cursor,
            end,
        })
    }

    /// Apply all changes since the read before consuming. The driver must
    /// also withdraw displayed claims and recheck each visited key, even
    /// when it was absent from the bounded result window.
    pub fn invalidate(&mut self, key: K) -> Change {
        if matches!(self.state, State::Cancelled) || self.upper.is_none_or(|upper| key > upper) {
            return Change::Outside;
        }
        if !matches!(self.state, State::Finished | State::Waiting { end: true })
            && self.cursor.is_none_or(|cursor| key < cursor)
        {
            return Change::Unvisited;
        }
        self.hits.retain(|&hit| hit != key);
        Change::Recheck
    }

    pub fn consume(&mut self, offer: Offer<K>) -> Option<Slice<K>> {
        if self.offer()? != offer {
            return None;
        }
        self.rows = 0;
        self.bytes = 0;
        self.first_hit &= self.hits.is_empty();
        self.state = if offer.end {
            State::Finished
        } else {
            State::Reading
        };
        Some(Slice {
            hits: std::mem::take(&mut self.hits),
            checked: self.checked,
            unavailable: self.unavailable,
            coverage: if !offer.end {
                Coverage::More
            } else if self.unavailable == 0 {
                Coverage::Complete
            } else {
                Coverage::Partial
            },
        })
    }

    pub fn cancel(&mut self) {
        self.hits.clear();
        self.state = State::Cancelled;
    }
}

#[cfg(test)]
mod tests;
