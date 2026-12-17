//! A departure cited by a join is a claim about its past, not a source
//! of authority. Derive every comparison field from verified terminals.
use super::*;
use sha2::{Digest, Sha256};
use std::cmp::{Ordering, Reverse};

pub(super) type Prefix = Arc<[Watermark]>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Watermark {
    pub origin: Id,
    pub ordinal: u64,
    pub depth: u64,
    pub terminal: Id,
}

impl Watermark {
    pub(super) fn order(self) -> (u64, u64, Id) {
        (self.ordinal, self.depth, self.terminal)
    }
}

pub(super) fn digest(root: Id, terminals: impl Iterator<Item = Id>) -> Id {
    let mut hash = Sha256::new()
        .chain_update(b"lalia/voice/departures\0")
        .chain_update(root);
    for terminal in terminals {
        hash.update(terminal);
    }
    hash.finalize().into()
}

pub(super) fn field(root: Id, prefix: &[Watermark]) -> Value {
    if prefix.is_empty() {
        Null
    } else if prefix.len() > gossip::RANGE {
        Array(vec![
            Unsigned(prefix.len() as u64),
            bytes(&digest(root, prefix.iter().map(|m| m.terminal))),
        ])
    } else {
        Array(prefix.iter().map(|m| bytes(&m.terminal)).collect())
    }
}

pub(super) fn detached(value: &Value, limit: usize) -> Result<Option<(usize, Id)>, Error> {
    if let Array(v) = value
        && let [Unsigned(count), hash] = v.as_slice()
    {
        let count = usize::try_from(*count).map_err(|_| Error::TooLarge)?;
        if !(gossip::RANGE + 1..=limit.min(MAX_SET_IDS)).contains(&count) {
            return Err(Error::Invalid);
        }
        return Ok(Some((count, id(hash)?)));
    }
    Ok(None)
}

impl Room {
    pub(super) fn compare(&self, left: &[Watermark], right: &[Watermark]) -> Ordering {
        // Sparse vector: a present entry beats an absent one at the first
        // differing priority. Only compare ordinals for identical origins.
        let rank = |m: &Watermark| (Reverse(self.priority(m.origin)), m.order());
        left.iter().map(rank).cmp(right.iter().map(rank))
    }

    // Resolve signed dependencies before charging for a historical view.
    // A missing proof may cost several pages, never several signer tokens.
    pub(super) fn cited(
        &self,
        join: &records::Checked,
        supplied: Option<&[Id]>,
        limit: usize,
    ) -> Result<Option<Prefix>, Error> {
        let [_, _, value] = &join.body[..] else {
            return Err(Error::Invalid);
        };
        let inline;
        let ids = match value {
            Null if supplied.is_none() => return Ok(Some(Arc::default())),
            Array(v)
                if !v.is_empty()
                    && v.len() <= gossip::RANGE
                    && matches!(v[0], Bytes(_))
                    && supplied.is_none() =>
            {
                inline = v.iter().map(id).collect::<Result<Vec<_>, _>>()?;
                &inline[..]
            }
            _ => {
                let (count, hash) = detached(value, limit)?.ok_or(Error::Invalid)?;
                let Some(ids) = supplied else {
                    // A direct delivery can use only an exact local match.
                    return Ok(None);
                };
                if ids.len() != count || digest(self.id(), ids.iter().copied()) != hash {
                    return Err(Error::Invalid);
                }
                ids
            }
        };
        if ids.len() > limit {
            return Err(Error::Invalid);
        }
        let (&last, prior) = ids.split_last().ok_or(Error::Invalid)?;
        // Induction: the final terminal's origin already proved the
        // entire preceding vector, including its account and term.
        let (origin, mark) = self.terminal(last)?;
        if !origin
            .departures
            .iter()
            .map(|m| m.terminal)
            .eq(prior.iter().copied())
        {
            return Err(Error::Invalid);
        }
        let mut prefix = origin.departures.to_vec();
        prefix.push(mark);
        Ok(Some(prefix.into()))
    }

    pub(super) fn parse_prefix(
        &self,
        view: &Roster,
        seat: &Seat,
        value: &Value,
        supplied: Option<Prefix>,
    ) -> Result<Prefix, Error> {
        let Some(prefix) = supplied else {
            let current = self.departures(seat);
            if field(self.id(), &current) != *value {
                return Err(Error::Reconcile);
            }
            return Ok(current);
        };
        let revision = seat.grant().account;
        if let Some(mark) = prefix.last() {
            let (origin, _) = self.terminal(mark.terminal)?;
            if origin.seat.account() != seat.account() || origin.seat.term() != seat.term() {
                return Err(Error::Invalid);
            }
        }
        let mut before = self.priority(seat.grant().device);
        for m in prefix.iter().rev() {
            let rank = self.priority(m.origin);
            if m.ordinal == 0
                || rank >= before
                || view.certified_signer(&revision, &m.origin).is_none()
            {
                return Err(Error::Invalid);
            }
            before = rank;
        }
        Ok(prefix)
    }
}
