//! Advisory positions inside signed directText. They have no part in
//! admission, delivery, read credit or transcript ordering.
use super::{Id, Post};
use crate::signed::Value::{self, Bytes, Null, Unsigned};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    run: [u8; 16],
    seq: u64,
    prev: Option<Id>,
}

impl Position {
    /// The original signed hint, independent of display order and delivery.
    pub fn parts(self) -> ([u8; 16], u64, Option<Id>) {
        (self.run, self.seq, self.prev)
    }

    pub fn first(run: [u8; 16]) -> Self {
        Self {
            run,
            seq: 1,
            prev: None,
        }
    }

    pub fn next(self, event: Id) -> Option<Self> {
        Some(Self {
            run: self.run,
            seq: self.seq.checked_add(1)?,
            prev: Some(event),
        })
    }

    pub(super) fn fields(self) -> Vec<(String, Value)> {
        vec![
            ("run".into(), Bytes(self.run.to_vec())),
            ("seq".into(), Unsigned(self.seq)),
            (
                "prev".into(),
                self.prev.map_or(Null, |id| Bytes(id.to_vec())),
            ),
        ]
    }

    pub(super) fn parse(extensions: &[(String, Value)]) -> Option<Self> {
        let get = |name: &str| {
            extensions
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value)
        };
        let (Bytes(run), Unsigned(seq)) = (get("run")?, get("seq")?) else {
            return None;
        };
        let prev = match (*seq, get("prev")?) {
            (1, Null) => None,
            (2.., Bytes(id)) => Some(id.as_slice().try_into().ok()?),
            _ => return None,
        };
        Some(Self {
            run: run.as_slice().try_into().ok()?,
            seq: *seq,
            prev,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Notice {
    Missing(u8),
    Unavailable,
    Conflict,
}

#[derive(Clone, Default)]
struct Run {
    // Only observed slots. Once forked, links cannot restore numeric
    // notices: keep just ordered visible anchors, including both siblings.
    observed: BTreeMap<u64, (Id, Option<Id>)>,
    conflict: Option<BTreeSet<(u64, Id)>>,
    suppressed: BTreeSet<Id>,
}

impl Run {
    fn record(&mut self, position: Position, event: Id) {
        let Position { seq, prev, .. } = position;
        if self.conflict.is_none() {
            let fork = self.observed.get(&seq).is_some_and(|&(id, _)| id != event);
            let wrong_prev = self
                .observed
                .get(&(seq - 1))
                .is_some_and(|&(id, _)| prev != Some(id));
            let wrong_next = seq
                .checked_add(1)
                .and_then(|n| self.observed.get(&n))
                .is_some_and(|&(_, link)| link != Some(event));
            if !(fork || wrong_prev || wrong_next) {
                self.observed.insert(seq, (event, prev));
                return;
            }
            self.conflict = Some(
                std::mem::take(&mut self.observed)
                    .into_iter()
                    .filter(|(_, (id, _))| !self.suppressed.contains(id))
                    .map(|(n, (id, _))| (n, id))
                    .collect(),
            );
        }
        if let Some(visible) = &mut self.conflict {
            if self.suppressed.contains(&event) {
                visible.remove(&(seq, event));
            } else {
                visible.insert((seq, event));
            }
        }
    }

    fn notices(&self, out: &mut BTreeMap<Id, Notice>) {
        if let Some(visible) = &self.conflict {
            if let Some(&(_, event)) = visible.first() {
                out.insert(event, Notice::Conflict);
            }
            return;
        }
        let Some((&high, _)) = self.observed.last_key_value() else {
            return;
        };
        let low = high.saturating_sub(255).max(1);
        // Count the prefix by subtracting this bounded suffix from the
        // number of distinct observations. No walk over an old backlog.
        let mut older = self.observed.len() as u64;
        let mut anchor = None;
        let mut first = high;
        let mut pending = 0;
        for (&seq, &(event, _)) in self.observed.range(low..).rev() {
            older -= 1;
            if anchor.is_some() {
                pending += first - seq - 1;
            }
            first = seq;
            if !self.suppressed.contains(&event) {
                if let Some(next) = anchor
                    && pending > 0
                {
                    out.insert(next, Notice::Missing(u8::try_from(pending).unwrap()));
                }
                anchor = Some(event);
                pending = 0;
            }
        }
        let Some(anchor) = anchor else { return };
        // All summed holes fit inside this 256-position window and at
        // least the anchor is present. Anything older folds to Unavailable.
        pending += first - low;
        if older < low - 1 {
            out.insert(anchor, Notice::Unavailable);
        } else if pending > 0 {
            out.insert(anchor, Notice::Missing(u8::try_from(pending).unwrap()));
        }
    }
}

type Scope = (Id, Id, Id, [u8; 16]);

/// Retain the signed position without retaining the text. Admission and
/// suppression authority are checked separately by the history reducer.
#[derive(Clone, Copy)]
pub struct Observation {
    sender: Id,
    recipient: Id,
    device: Id,
    event: Id,
    position: Position,
}

impl Post {
    pub fn observation(&self) -> Option<Observation> {
        Some(Observation {
            sender: self.sender,
            recipient: self.recipient,
            device: self.device,
            event: self.event,
            position: self.position?,
        })
    }
}

/// One private thread within one genesis. Include the signed direction
/// and device even on author mirrors, never the transport or courier.
#[derive(Clone, Default)]
pub struct Gaps {
    runs: BTreeMap<Scope, Run>,
    notices: OnceLock<BTreeMap<Id, Notice>>,
}

impl Gaps {
    pub fn record(&mut self, post: &Post) {
        if let Some(observation) = post.observation() {
            self.observe(observation, false);
        }
    }

    /// A verified tombstone counts even before local delivery. Neither
    /// blocked pickup nor the expiry of a courier ticket proves deletion.
    pub fn suppress(&mut self, observation: Observation) {
        self.observe(observation, true);
    }

    fn observe(&mut self, observation: Observation, suppress: bool) {
        let Observation {
            sender,
            recipient,
            device,
            event,
            position,
        } = observation;
        self.notices.take();
        let run = self
            .runs
            .entry((sender, recipient, device, position.run))
            .or_default();
        if suppress {
            run.suppressed.insert(event);
        }
        run.record(position, event);
    }

    pub fn notices(&self) -> &BTreeMap<Id, Notice> {
        self.notices.get_or_init(|| {
            let mut out = BTreeMap::new();
            for run in self.runs.values() {
                run.notices(&mut out);
            }
            out
        })
    }
}
