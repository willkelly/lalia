//! Fold direct changes against their exact originals. Only the caller
//! speaks the package wire and assigns author numbers.
use super::{CHILDREN, Operation, Root};
use crate::{AudienceId, ChatAuthorId, DeviceId, EntryHash, EventId};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
mod dates;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid reduction")]
    Invalid,
    #[error("too much data")]
    TooMuch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    Sort(i64),
    Interval(i64, i64),
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Reduction {
    pub keep: Vec<(usize, bool, Option<Key>)>,
    pub free: Vec<usize>,
}

impl Reduction {
    /// Check the whole reply before indexing an input or offering cleanup.
    pub fn valid(&self, sent: usize) -> bool {
        if !(1..=CHILDREN).contains(&sent) {
            return false;
        }
        let mut retained = [false; CHILDREN];
        let shown = self.keep.first().is_some_and(|&(_, show, _)| show);
        let mut previous = None;
        for &(i, show, key) in &self.keep {
            if i >= sent
                || previous.map_or(i != 0, |last| i <= last)
                || show && !shown
                || matches!(key, Some(Key::Interval(from, to)) if from >= to)
            {
                return false;
            }
            retained[i] = true;
            previous = Some(i);
        }
        previous = None;
        for &i in &self.free {
            if i >= sent
                || previous.is_some_and(|last| i <= last)
                || if i == 0 {
                    !retained[0] || shown
                } else {
                    retained[i]
                }
            {
                return false;
            }
            previous = Some(i);
        }
        true
    }
}

const BUDGET: usize = 8 << 20;
type Identity = (AudienceId, DeviceId, EventId, EntryHash);

fn key(id: Root) -> Identity {
    (id.audience, id.device, id.event, id.hash)
}

#[derive(Clone)]
pub struct Record {
    pub links: Box<[Option<Root>]>,
    pub author: ChatAuthorId,
    pub id: Root,
    pub stamp: i64,
    pub kind: u32,
    pub data: Vec<u8>,
    pub format: u32,
    pub sort: Option<Key>,
}

impl Record {
    pub fn order(&self) -> (i64, DeviceId, EventId) {
        (self.stamp, self.id.device, self.id.event)
    }

    fn read(op: &Operation) -> Option<(Option<Root>, Self)> {
        let body = op.body()?;
        Some((
            op.item.root,
            Self {
                links: op.links.clone().into(),
                author: op.item.author,
                id: op.id,
                stamp: op.item.stamp_ms,
                kind: op.item.kind,
                data: body.data.to_vec(),
                format: op.item.format,
                sort: None,
            },
        ))
    }

    fn charge(&self) -> usize {
        256 + std::mem::size_of_val(&*self.links) + self.data.len()
    }
}

#[derive(Default)]
struct Incoming {
    original: Option<Record>,
    arrived: bool,
    changes: Vec<Record>,
}

enum Group {
    // A later exact lookup or arrival must never start the group again.
    Overflow,
    Pending(Box<[Record]>),
    Kept(Box<[(Record, bool)]>),
}

impl Group {
    fn charge(&self) -> usize {
        // Include the full key, B-tree slack, Arc and boxed slice.
        512 + match self {
            Self::Overflow => 0,
            Self::Pending(items) => items.iter().map(Record::charge).sum::<usize>(),
            Self::Kept(items) => items.iter().map(|(op, _)| op.charge()).sum(),
        }
    }
}

/// Copy only the directory before a read. Replace affected groups in the
/// candidate; a cancelled question cannot move the published cursor.
#[derive(Clone, Default)]
pub struct Fold {
    kinds: BTreeSet<u32>,
    groups: BTreeMap<Identity, Arc<Group>>,
    // A lookup may precede the original's own page. If the package
    // returns [], even that later page must not resurrect the group.
    dropped: BTreeSet<Identity>,
    bytes: usize,
    missing: usize,
    cleanup: bool,
    offered: BTreeSet<Identity>,
    dates: Option<dates::Dates>,
}

impl Fold {
    pub fn new(kinds: BTreeSet<u32>, cleanup: bool, dated: bool) -> Self {
        Self {
            kinds,
            cleanup,
            dates: dated.then(dates::Dates::default),
            ..Self::default()
        }
    }

    pub fn kept(&self) -> impl Iterator<Item = &[(Record, bool)]> {
        self.groups.values().filter_map(|group| match &**group {
            Group::Kept(records) => Some(records.as_ref()),
            Group::Pending(_) | Group::Overflow => None,
        })
    }

    pub fn missing(&self) -> usize {
        self.missing
    }

    pub fn overflowed(&self, pin: Option<Root>) -> bool {
        match pin {
            Some(id) => matches!(
                self.groups.get(&key(id)).map(Arc::as_ref),
                Some(Group::Overflow)
            ),
            None => self
                .groups
                .values()
                .any(|group| matches!(**group, Group::Overflow)),
        }
    }
    pub fn offers(&self) -> Vec<Root> {
        self.offered
            .iter()
            .map(|&(audience, device, event, hash)| Root {
                audience,
                device,
                event,
                hash,
            })
            .collect()
    }

    pub fn finish(&mut self) -> Result<(), Error> {
        self.dropped.clear();
        self.project()
    }

    pub fn full(&self, target: Root) -> bool {
        matches!(self.groups.get(&key(target)).map(Arc::as_ref),
            Some(Group::Kept(records)) if records.len() == CHILDREN)
    }

    fn check_budget(&self) -> Result<(), Error> {
        if self.bytes + self.dropped.len() * 512 + self.offered.len() * 256 > BUDGET {
            return Err(Error::TooMuch);
        }
        Ok(())
    }

    fn insert(&mut self, id: Identity, group: Group) -> Result<(), Error> {
        self.bytes += group.charge();
        self.check_budget()?;
        self.groups.insert(id, Arc::new(group));
        Ok(())
    }

    pub async fn extend<F: Future<Output = Result<Reduction, Error>>>(
        &mut self,
        mut changes: Vec<Operation>,
        mut targets: Vec<Operation>,
        mut ask: impl FnMut(&[Record]) -> F,
    ) -> Result<(), Error> {
        if let Some(dates) = &mut self.dates {
            dates.inspect(changes.iter_mut().chain(&mut targets))?;
        }
        let mut batch = BTreeMap::<Identity, Incoming>::new();

        let read = |op: &Operation| {
            self.kinds
                .contains(&op.item.kind)
                .then(|| Record::read(op))
                .flatten()
        };
        let mut indirect = BTreeSet::new();
        // A lookup can find the target before its ordinary page. Never
        // fold that original twice or count a lookup as an arrival.
        for op in targets {
            match read(&op) {
                Some((None, original)) => {
                    batch.entry(key(op.id)).or_default().original = Some(original)
                }
                _ => {
                    indirect.insert(key(op.id));
                }
            }
        }
        for op in changes {
            match read(&op) {
                Some((None, original)) => {
                    let incoming = batch.entry(key(op.id)).or_default();
                    incoming.original = Some(original);
                    incoming.arrived = true;
                }
                other => {
                    // This arrival can never serve as an original. Earlier
                    // dependents stay counted, but no longer need storage.
                    if let Some(old) = self.groups.remove(&key(op.id)) {
                        self.bytes -= old.charge();
                    }
                    if let Some((Some(id), change)) = other
                        && !indirect.contains(&key(id))
                    {
                        batch.entry(key(id)).or_default().changes.push(change);
                    } else {
                        self.missing += 1;
                    }
                }
            }
        }
        for (id, mut incoming) in batch {
            if incoming.arrived && self.dropped.remove(&id) && incoming.changes.is_empty() {
                continue;
            }
            let mut records = Vec::new();
            if let Some(old) = self.groups.remove(&id) {
                self.bytes -= old.charge();
                match &*old {
                    Group::Overflow => {
                        self.bytes += old.charge();
                        self.groups.insert(id, old);
                        continue;
                    }
                    Group::Pending(waiting) => {
                        self.missing -= waiting.len();
                        incoming.changes.extend_from_slice(waiting);
                    }
                    Group::Kept(kept) => {
                        if incoming.changes.is_empty() {
                            self.bytes += old.charge();
                            self.groups.insert(id, old);
                            continue;
                        }
                        records.extend(kept.iter().map(|(op, _)| op.clone()));
                    }
                }
            }
            if records.is_empty() {
                let Some(original) = incoming.original else {
                    self.missing += incoming.changes.len();
                    self.insert(id, Group::Pending(incoming.changes.into()))?;
                    continue;
                };
                records.push(original);
            }
            let mut new = incoming.changes.into_iter();
            loop {
                let room = CHILDREN - records.len();
                if room == 0 {
                    self.insert(id, Group::Overflow)?;
                    break;
                }
                records.extend(new.by_ref().take(room));
                records[1..].sort_by_key(Record::order);
                let reply = ask(&records).await?;
                if !reply.valid(records.len())
                    || !reply.free.is_empty() && !self.cleanup
                    || self.offered.contains(&id) && reply.keep.first().is_none_or(|item| item.1)
                {
                    return Err(Error::Invalid);
                }
                let indices = reply.keep;
                for position in reply.free {
                    self.offered.insert(key(records[position].id));
                }
                self.check_budget()?;
                if new.len() == 0 {
                    if !indices.is_empty() {
                        let kept = indices
                            .into_iter()
                            .map(|(i, draw, sort)| {
                                let mut op = records[i].clone();
                                op.sort = sort;
                                (op, draw)
                            })
                            .collect();
                        self.insert(id, Group::Kept(kept))?;
                    } else if !incoming.arrived {
                        self.dropped.insert(id);
                        self.check_budget()?;
                    }
                    break;
                }
                if indices.is_empty() {
                    // As at a page boundary: a further change brings its
                    // exact original back, even if no changes survived.
                    records.truncate(1);
                } else {
                    records = indices
                        .into_iter()
                        .map(|(i, ..)| records[i].clone())
                        .collect();
                }
            }
        }
        Ok(())
    }
}
