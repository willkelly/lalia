//! Order one public conversation's authenticated post and reply headers.
//! No clocks, storage, network, or receipt effects. Recompute from evidence:
//! a newly discovered fork may remove rows from a previously valid view.

use std::collections::{BTreeMap, BTreeSet};

pub type Id = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Head {
    pub device: Id,
    pub sequence: u64,
    pub event: Id,
    pub depth: u64,
}

/// Only the verifier constructs these. It checks the signer, conversation
/// and detached commitments before the ordering pass sees a header.
#[derive(Clone, Debug)]
pub(super) struct Header {
    pub head: Head,
    pub previous: Option<Id>,
    pub targets: Vec<Id>,
    pub delta: Vec<Head>,
    /// Safe text names bounded observations, including the claimed head
    /// of its own predecessor, not an accumulated frontier.
    pub observations_only: bool,
    /// A withdrawn Safe statement can disprove a citation by ID, but
    /// cannot supply a position, a sibling or a signing tip.
    pub witness_only: bool,
    pub checkpoint: Option<Vec<Head>>,
    /// The signed head is readable but another causal field is malformed.
    pub fault: Option<Cause>,
}

/// The first demonstrated fault or the link that explains quarantine.
/// Follow a predecessor or reply ID to its own entry for the root cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Malformed,
    Sequence,
    Predecessor,
    InvalidPredecessor(Id),
    Depth,
    Delta,
    FrontierAncestry,
    Checkpoint,
    Fork,
    ForkSuccessor(Id),
    ReplyToInvalid(Id),
    ReplyToDisputed(Id),
}

/// Merge windows by event ID, then order by this key. A placeholder can
/// acquire or correct its depth; a verified key never changes. A gap with
/// no usable depth is anchored just before its earliest pending referrer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    At {
        depth: u64,
        event: Id,
    },
    Before {
        referrer_depth: Option<u64>,
        referrer: Id,
        event: Id,
    },
    Unplaced(Id),
}

impl SortKey {
    pub fn event(self) -> Id {
        match self {
            Self::At { event, .. } | Self::Before { event, .. } | Self::Unplaced(event) => event,
        }
    }

    /// An anchor is not a depth claim for the missing event.
    pub fn depth(self) -> Option<u64> {
        match self {
            Self::At { depth, .. } => Some(depth),
            _ => None,
        }
    }

    // Compare by the referrer's ordinary key, then gaps (in ID order)
    // before the row itself. No reserved depth or ID, including at MAX.
    fn order(&self) -> (bool, u64, &Id, bool, &Id) {
        let (depth, anchor, row, id) = match self {
            Self::At { depth, event } => (Some(*depth), event, true, event),
            Self::Unplaced(event) => (None, event, true, event),
            Self::Before {
                referrer_depth,
                referrer,
                event,
            } => (*referrer_depth, referrer, false, event),
        };
        (depth.is_none(), depth.unwrap_or_default(), anchor, row, id)
    }
}

impl Ord for SortKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.order().cmp(&other.order())
    }
}

impl PartialOrd for SortKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub(super) struct Gap {
    first: SortKey,
    hint: Option<Head>,
    successor: Option<(Id, u64)>,
    rejected: bool,
}

impl Gap {
    pub(super) fn new(first: SortKey) -> Self {
        Self {
            first,
            hint: None,
            successor: None,
            rejected: false,
        }
    }

    pub(super) fn cite(&mut self, source: &Header, event: Id, hint: Option<Head>) {
        let key = source.head.key();
        self.first = self.first.min(key);
        self.rejected |= key.depth().is_none();
        if source.previous == Some(event) {
            let next = (source.head.device, source.head.sequence);
            self.rejected |= self.successor.is_some_and(|old| old != next);
            self.successor = Some(next);
        }
        if let Some(leaf) = hint {
            self.rejected |= leaf.device == source.head.device
                || leaf.key().depth().is_none()
                || self.hint.is_some_and(|old| old != leaf);
            self.hint = Some(leaf);
        }
    }

    pub(super) fn key(self, event: Id) -> SortKey {
        if !self.rejected
            && let Some(leaf) = self.hint
            && self.first.depth().is_some_and(|depth| leaf.depth < depth)
            && self.successor.is_none_or(|(device, sequence)| {
                leaf.device == device && leaf.sequence.checked_add(1) == Some(sequence)
            })
        {
            return leaf.key();
        }
        SortKey::Before {
            referrer_depth: self.first.depth(),
            referrer: self.first.event(),
            event,
        }
    }
}

impl Head {
    pub(super) fn key(self) -> SortKey {
        if self.sequence == 0 || self.depth < self.sequence {
            return SortKey::Unplaced(self.event);
        }
        SortKey::At {
            depth: self.depth,
            event: self.event,
        }
    }
}

/// Only the first three states have a verified position. Ordinary history
/// needs the dependency proofs. Safe text checks the signed calculation
/// against available evidence and can withdraw it on a later contradiction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    Event,
    MissingBody,
    Unsupported,
    Pending,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub key: SortKey,
    pub state: SlotState,
}

impl Slot {
    pub fn position_verified(self) -> bool {
        matches!(
            self.state,
            SlotState::Event | SlotState::MissingBody | SlotState::Unsupported
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Projection {
    /// Display order including gaps. Only `Event` slots may be applied.
    pub slots: Vec<Slot>,
    /// Arrived late: verified slots (including sealed ones) inserted above
    /// a previous local display batch. Never an input to validation.
    pub behind_prefix: BTreeSet<Id>,
    /// Supported header IDs in display order, including missing bodies.
    pub visible: Vec<Id>,
    /// Held opaque records, even when pending, invalid or disputed.
    pub unsupported: BTreeSet<Id>,
    /// Detached proofs needed for held events, distinct from event IDs.
    pub missing_frontiers: BTreeSet<Id>,
    /// Absent dependencies of pending rows, including the first missing
    /// link of each required frontier proof. Never infer sequence ranges.
    pub missing: BTreeSet<Id>,
    /// When the first pending reference to a gap is an indirect frontier
    /// proof, save its key. Direct references are available on the headers.
    pub proof_referrers: BTreeMap<Id, SortKey>,
    /// Unverified positions. A signed but pending sibling is not proof of
    /// equivocation: only two checked successors can dispute each other.
    pub pending: BTreeSet<Id>,
    pub invalid: BTreeSet<Id>,
    /// Authentic Safe mode alternatives have no effects beyond text.
    /// Both remain readable; only the conflicting rows carry a warning.
    pub text_conflicts: BTreeSet<Id>,
    /// Forks, their successors, and replies to disputed or invalid rows.
    pub disputed: BTreeSet<Id>,
    /// One explanation per invalid or disputed ID, including the prefix.
    pub causes: BTreeMap<Id, Cause>,
}

impl Projection {
    fn reject(&mut self, id: Id, cause: Cause) {
        self.invalid.insert(id);
        self.causes.insert(id, cause);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Advance {
    /// At least one new header entered the cut, possibly in quarantine.
    Applied,
    /// No new headers were held.
    Empty,
    /// All remaining headers must stay open for repair.
    Blocked,
}

/// Evidence missing from a cut or a proposed extension, distinct from
/// ordinary gaps in the open window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CutError {
    /// The cut lacks the signed header for a retained rejection.
    MissingRejection(Id),
    /// A projection needs a header that should already be held.
    MissingHeader(Id),
    /// Replaying the cut left a previously sealed row pending.
    ReopenedPending(Id),
    /// Removing open evidence exposed gaps in the proposed extension.
    CandidateGaps {
        pending: BTreeSet<Id>,
        missing: BTreeSet<Id>,
    },
}

/// Local evidence for one conversation, built only from a verified prefix.
/// Keep its headers for old reply targets, ancestry proofs and late forks.
/// An ordinary window starts at the tips without replaying that prefix.
#[derive(Debug, Default)]
pub(super) struct Boundary {
    prefix: BTreeMap<Id, Header>,
    through: BTreeMap<Id, u64>,
    settled: Projection,
}

impl Boundary {
    pub(super) fn prior(&self, id: &Id) -> Option<&Header> {
        self.prefix.get(id)
    }

    fn rejected(&self) -> impl Iterator<Item = Result<&Header, CutError>> {
        self.settled
            .invalid
            .iter()
            .map(|id| self.prior(id).ok_or(CutError::MissingRejection(*id)))
    }

    pub(super) fn current<'a>(
        &self,
        window: impl IntoIterator<Item = &'a Header>,
    ) -> Result<Projection, CutError> {
        let view = project_window(window, self)?;
        if let Some(&id) = view.pending.iter().find(|id| self.prefix.contains_key(*id)) {
            return Err(CutError::ReopenedPending(id));
        }
        Ok(view)
    }

    pub(super) fn sealed_keys(&self, current: &Projection) -> impl Iterator<Item = SortKey> {
        self.prefix
            .values()
            .filter(|h| !current.causes.contains_key(&h.head.event))
            .map(|h| h.head.key())
    }

    /// Seal the largest part of the window closed over held dependencies.
    /// An invalid row can use signed facts from a pending row. Keep it and
    /// its dependents together so the cut is evidence on its own.
    pub(super) fn advance(
        &mut self,
        window: &mut BTreeMap<Id, Header>,
    ) -> Result<Advance, CutError> {
        let mut settled = self.current(window.values())?;
        window.retain(|id, _| !self.prefix.contains_key(id));
        if window.is_empty() {
            return Ok(Advance::Empty);
        }
        let mut open = std::mem::take(&mut settled.pending);
        // Only a rejection can bypass the ordinary pending propagation.
        let mut crosses_gap = false;
        if !open.is_empty() {
            for id in &settled.invalid {
                let h = window
                    .get(id)
                    .or_else(|| self.prior(id))
                    .ok_or(CutError::MissingRejection(*id))?;
                if h.dependencies().any(|dep| open.contains(&dep)) {
                    crosses_gap = true;
                    break;
                }
            }
        }
        if crosses_gap {
            let mut dependents = BTreeMap::<Id, Vec<Id>>::new();
            // A frontier proof may also cross a previously rejected row
            // whose predecessor has only now arrived.
            for h in window.values().map(Ok).chain(self.rejected()) {
                let h = h?;
                for dep in h.dependencies() {
                    dependents.entry(dep).or_default().push(h.head.event);
                }
            }
            let mut todo: Vec<_> = open.iter().copied().collect();
            while let Some(dep) = todo.pop() {
                for &id in dependents.get(&dep).into_iter().flatten() {
                    if open.insert(id) {
                        todo.push(id);
                    }
                }
            }
            // An excluded sibling or a newly supplied fact could have
            // changed even an old decision. Seal only the cut's own view.
            settled = project_window(
                window.values().filter(|h| !open.contains(&h.head.event)),
                self,
            )?;
            // Removing open evidence must not expose another gap.
            if !settled.pending.is_empty() || !settled.missing.is_empty() {
                return Err(CutError::CandidateGaps {
                    pending: settled.pending,
                    missing: settled.missing,
                });
            }
        }
        if window.keys().all(|id| open.contains(id)) {
            return Ok(Advance::Blocked);
        }
        settled.visible = Vec::new();
        settled.missing.clear();
        settled.proof_referrers.clear();
        for (id, h) in window.extract_if(.., |id, _| !open.contains(id)) {
            if !settled.invalid.contains(&id) {
                let last = self.through.entry(h.head.device).or_default();
                *last = (*last).max(h.head.sequence);
            }
            self.prefix.insert(id, h);
        }
        self.settled = settled;
        Ok(Advance::Applied)
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum ForkPoint {
    After(Option<Id>),
    Sequence(u64),
}

impl Header {
    // Safe text can be checked without its predecessor. Different missing
    // links can hide the earlier divergence, but cannot justify two signed
    // events at the same sequence. Ordinary cuts need only the first key.
    fn fork_points(&self) -> impl Iterator<Item = (Id, ForkPoint)> {
        let head = self.head;
        std::iter::once((head.device, ForkPoint::After(self.previous))).chain(
            self.observations_only
                .then_some((head.device, ForkPoint::Sequence(head.sequence))),
        )
    }

    /// Walk the checked predecessor branch newest first, stopping at the
    /// first checkpoint (at most 63 deltas). A pending sibling should pay
    /// for the devices it cites, not a copy of the entire prior frontier.
    fn inherited<'a>(
        &self,
        get: impl Fn(&Id) -> Option<&'a Header>,
    ) -> impl Iterator<Item = Result<&'a [Head], CutError>> {
        let mut previous = self.previous;
        std::iter::from_fn(move || {
            let id = previous.take()?;
            let Some(h) = get(&id) else {
                return Some(Err(CutError::MissingHeader(id)));
            };
            previous = h.previous;
            if let Some(full) = &h.checkpoint {
                previous = None;
                Some(Ok(full.as_slice()))
            } else {
                Some(Ok(h.delta.as_slice()))
            }
        })
    }

    fn direct(&self) -> impl Iterator<Item = Id> + '_ {
        self.previous
            .into_iter()
            .chain(self.targets.iter().copied())
    }

    fn dependencies(&self) -> impl Iterator<Item = Id> + '_ {
        self.direct().chain(self.delta.iter().map(|h| h.event))
    }

    /// Reject contradictions even when another dependency is absent.
    /// Depth and stream checks use the signed facts, including those of
    /// quarantined rows. Only a bad predecessor poisons this stream.
    pub(super) fn validate<'a>(
        &self,
        get: impl Fn(&Id) -> Option<&'a Header>,
        invalid: &BTreeSet<Id>,
    ) -> Result<(), Cause> {
        if let Some(cause) = self.fault {
            return Err(cause);
        }
        let h = self.head;
        let ordered = |leaves: &[Head]| {
            leaves.iter().all(|other| {
                other.device != h.device
                    || (self.observations_only && self.previous == Some(other.event))
            }) && leaves.windows(2).all(|p| p[0].device < p[1].device)
        };
        if h.sequence == 0 || self.previous.is_none() != (h.sequence == 1) {
            return Err(Cause::Sequence);
        }
        if self.checkpoint.is_some()
            != (!self.observations_only && (h.sequence - 1).is_multiple_of(64))
            || !self.checkpoint.as_deref().is_none_or(ordered)
        {
            return Err(Cause::Checkpoint);
        }
        if !ordered(&self.delta) {
            return Err(Cause::Delta);
        }
        if let Some(prev) = self.previous.as_ref().and_then(&get) {
            if prev.head.device != h.device || prev.head.sequence.checked_add(1) != Some(h.sequence)
            {
                return Err(Cause::Predecessor);
            }
            if prev.head.depth < h.depth && invalid.contains(&prev.head.event) {
                return Err(Cause::InvalidPredecessor(prev.head.event));
            }
        }
        // Delta depths are committed even if the cited header is absent.
        let mut depth = 0;
        for leaf in &self.delta {
            if get(&leaf.event).is_some_and(|h| h.head != *leaf) {
                return Err(Cause::Delta);
            }
            depth = depth.max(leaf.depth);
        }
        let mut unknown = false;
        for id in self.direct() {
            match get(&id) {
                Some(h) => depth = depth.max(h.head.depth),
                None => unknown = true,
            }
        }
        // Strict descent rules out cycles and makes the pass iterative.
        if h.depth < h.sequence
            || depth >= h.depth
            || (!unknown && depth.checked_add(1) != Some(h.depth))
        {
            return Err(Cause::Depth);
        }
        Ok(())
    }
}

// Sequence alone is insufficient: a different branch can be longer.
// Even an invalid post may be cited as knowledge. Require each step to
// descend the same stream, without assuming its prefix passed validation.
// Err names the first intervening header needed to decide.
fn extends<'a>(
    mut new: Head,
    old: Head,
    get: impl Fn(&Id) -> Option<&'a Header>,
) -> Result<bool, Id> {
    if new.sequence <= old.sequence {
        return Ok(false);
    }
    while new.sequence > old.sequence {
        let Some(prev) = get(&new.event).ok_or(new.event)?.previous else {
            return Ok(false);
        };
        let parent = get(&prev).ok_or(prev)?;
        if parent.head.device != new.device || parent.head.sequence != new.sequence - 1 {
            return Ok(false);
        }
        new = parent.head;
    }
    Ok(new == old)
}

#[cfg(test)]
pub(super) fn project<'a>(input: impl IntoIterator<Item = &'a Header>) -> Projection {
    Boundary::default().current(input).unwrap()
}

/// Show only new rows, but report quarantine across the whole history:
/// a late fork can also withdraw rows before the cut.
fn project_window<'a>(
    input: impl IntoIterator<Item = &'a Header>,
    boundary: &Boundary,
) -> Result<Projection, CutError> {
    // IDs commit to all fields and detached data. Repeated deliveries are
    // identical, whether from different holders or a live stream.
    let mut headers: BTreeMap<_, _> = input
        .into_iter()
        .filter(|h| !boundary.prefix.contains_key(&h.head.event))
        .map(|h| (h.head.event, h))
        .collect();
    // Some rejected rows need not have all their references present.
    // Late evidence can give a more specific explanation for a rejection.
    let mut fills_gap = false;
    for rejected in boundary.rejected() {
        fills_gap |= rejected?
            .dependencies()
            .any(|dep| headers.contains_key(&dep));
    }
    if fills_gap {
        // A demonstrated contradiction cannot be repaired. Only the
        // explanations of rejected rows need refreshing, even if the
        // newly supplied header is itself pending.
        for rejected in boundary.rejected() {
            let h = rejected?;
            headers.insert(h.head.event, h);
        }
    }
    evaluate(headers, boundary)
}

/// Safe mode discards old headers, unlike an ordinary cut. Keep the proof
/// of quarantine for each surviving header, even across expired links.
pub(super) fn retain_quarantine(
    headers: &BTreeMap<Id, Header>,
    keep: &mut BTreeSet<Id>,
    live: impl Iterator<Item = Id>,
    withdrawn: impl Iterator<Item = Id>,
) {
    let view = Boundary::default()
        .current(headers.values())
        .expect("Safe text has no cuts or frontier proofs");
    // A withdrawn invalid post may itself be reinstated before expiry.
    keep.extend(withdrawn.filter(|id| view.invalid.contains(id)));
    let mut siblings = BTreeMap::<_, Vec<Id>>::new();
    for &id in &view.text_conflicts {
        for point in headers[&id].fork_points() {
            let group = siblings.entry(point).or_default();
            if group.len() < 2 {
                group.push(id);
            }
        }
    }
    // Keep a witness for a live sibling, not its entire predecessor
    // chain. A successor is not itself evidence of a conflict.
    for id in live.filter(|id| view.text_conflicts.contains(id)) {
        for point in headers[&id].fork_points() {
            if let Some(other) = siblings[&point].iter().find(|&&other| other != id) {
                keep.insert(*other);
            }
        }
    }
    let mut todo = Vec::new();
    for &id in view.causes.keys() {
        if keep.contains(&id) {
            todo.push(id);
        }
    }
    while let Some(id) = todo.pop() {
        let mut retain = |proof| {
            if keep.insert(proof) {
                todo.push(proof);
            }
        };
        match view.causes.get(&id) {
            Some(Cause::InvalidPredecessor(prev)) => retain(*prev),
            // A signed observation (including the predecessor) may have
            // been contradicted by a header that would otherwise expire.
            Some(Cause::Predecessor | Cause::Delta) => {
                if let Some(leaf) = headers[&id]
                    .delta
                    .iter()
                    .find(|leaf| headers.get(&leaf.event).is_some_and(|h| h.head != **leaf))
                {
                    retain(leaf.event);
                }
            }
            _ => (),
        }
    }
}

fn evaluate<'a>(
    mut headers: BTreeMap<Id, &'a Header>,
    boundary: &'a Boundary,
) -> Result<Projection, CutError> {
    let get = |id: &Id| headers.get(id).copied().or_else(|| boundary.prefix.get(id));
    let mut order: Vec<_> = headers.values().copied().collect();
    order.sort_unstable_by_key(|h| (h.head.depth, h.head.event));
    let mut result = boundary.settled.clone();
    let mut proofs = BTreeMap::new();
    let mut siblings = BTreeMap::new();
    let mut forked = BTreeSet::new();
    let mut checked = Vec::new();
    for header in order {
        let head = header.head;
        let id = head.event;
        if let Err(cause) = header.validate(get, &result.invalid) {
            result.reject(id, cause);
            continue;
        }
        if header.witness_only {
            continue;
        }
        // Safe text signs all direct depths. Missing evidence is a
        // named gap beside the message, not a reason to withhold it.
        let blocked =
            |id| !header.observations_only && (get(&id).is_none() || result.pending.contains(&id));
        if !header.previous.is_some_and(blocked) {
            let mut gaps = Vec::new();
            let mut broken = false;
            for &leaf in header.delta.iter().filter(|_| !header.observations_only) {
                let mut old = None;
                for leaves in header.inherited(get) {
                    let leaves = leaves?;
                    if let Ok(index) = leaves.binary_search_by_key(&leaf.device, |h| h.device) {
                        old = Some(leaves[index]);
                        break;
                    }
                }
                if let Some(old) = old {
                    // Siblings can all cite the same long jump. Share that
                    // walk for this evidence set, never across arrivals.
                    let proof = if leaf.sequence.saturating_sub(old.sequence) > 1 {
                        *proofs
                            .entry((old.event, leaf.event))
                            .or_insert_with(|| extends(leaf, old, get))
                    } else {
                        extends(leaf, old, get)
                    };
                    match proof {
                        Ok(true) => (),
                        Ok(false) => {
                            broken = true;
                            break;
                        }
                        // A missing leaf is already a direct dependency.
                        Err(missing) if missing == leaf.event => (),
                        Err(missing) => gaps.push(missing),
                    }
                }
            }
            if broken {
                result.reject(id, Cause::FrontierAncestry);
                continue;
            }
            if let Some(full) = &header.checkpoint {
                // Only checkpoints require every inherited device.
                let mut frontier = BTreeMap::new();
                let layers =
                    std::iter::once(Ok(header.delta.as_slice())).chain(header.inherited(get));
                'layers: for layer in layers {
                    for leaf in layer? {
                        frontier.entry(leaf.device).or_insert(leaf);
                        if frontier.len() > full.len() {
                            break 'layers;
                        }
                    }
                }
                if !frontier.into_values().eq(full) {
                    result.reject(id, Cause::Checkpoint);
                    continue;
                }
            }
            if gaps.is_empty() && !header.dependencies().any(blocked) {
                // A claimed sequence is cheap. Only a checked successor
                // can force replay or count toward proof of a fork.
                if boundary
                    .through
                    .get(&head.device)
                    .is_some_and(|&last| head.sequence <= last)
                {
                    // Replay once: an empty boundary has no tips to reopen.
                    headers.extend(boundary.prefix.iter().map(|(&id, h)| (id, h)));
                    let mut view = evaluate(headers, &Boundary::default())?;
                    view.visible.retain(|id| !boundary.prefix.contains_key(id));
                    return Ok(view);
                }
                for point in header.fork_points() {
                    if let Some(other) = siblings.insert(point, id) {
                        forked.extend([other, id]);
                    }
                }
                checked.push(header);
                continue;
            }
            for missing in gaps {
                if result.missing.insert(missing) {
                    result.proof_referrers.insert(missing, head.key());
                }
            }
        }
        result.pending.insert(id);
        result
            .missing
            .extend(header.dependencies().filter(|dep| get(dep).is_none()));
    }
    // A late second child disputes the *first* too. A fork affects the
    // whole suffix. A dependent reply affects further replies, not the
    // author's next independent post. A citation shows only knowledge.
    for header in checked {
        let id = header.head.event;
        if header.observations_only {
            if forked.contains(&id) {
                result.text_conflicts.insert(id);
            }
            result.visible.push(id);
            continue;
        }
        let cause = if forked.contains(&id) {
            Some(Cause::Fork)
        } else if let Some(prev) = header.previous
            && matches!(
                result.causes.get(&prev),
                Some(Cause::Fork | Cause::ForkSuccessor(_))
            )
        {
            Some(Cause::ForkSuccessor(prev))
        } else if let Some(&target) = header
            .targets
            .iter()
            .find(|id| result.invalid.contains(*id))
        {
            Some(Cause::ReplyToInvalid(target))
        } else if let Some(&target) = header
            .targets
            .iter()
            .find(|id| result.disputed.contains(*id))
        {
            Some(Cause::ReplyToDisputed(target))
        } else {
            None
        };
        if let Some(cause) = cause {
            result.disputed.insert(id);
            result.causes.insert(id, cause);
        } else {
            result.visible.push(id);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Fixture;
    use Advance::{Applied, Blocked, Empty};
    use hegel::{TestCase, generators as gs};

    fn project_from<'a>(
        input: impl IntoIterator<Item = &'a Header>,
        base: &Boundary,
    ) -> Projection {
        base.current(input).unwrap()
    }

    fn post(id: u8, author: u8, prev: Option<&Header>, reply: Option<&Header>) -> Header {
        let sequence = prev.map_or(1, |p| p.head.sequence + 1);
        Header {
            observations_only: false,
            witness_only: false,
            head: Head {
                event: [id; 32],
                device: [author; 32],
                sequence,
                depth: 1 + prev
                    .into_iter()
                    .chain(reply)
                    .map(|p| p.head.depth)
                    .max()
                    .unwrap_or(0),
            },
            previous: prev.map(|p| p.head.event),
            targets: reply.into_iter().map(|p| p.head.event).collect(),
            delta: vec![],
            checkpoint: (sequence % 64 == 1).then(Vec::new),
            fault: None,
        }
    }

    fn observe(mut post: Header, other: &Header) -> Header {
        post.head.depth = post.head.depth.max(other.head.depth + 1);
        post.delta.push(other.head);
        if let Some(full) = &mut post.checkpoint {
            full.push(other.head);
        }
        post
    }

    fn batch<'a>(headers: impl IntoIterator<Item = &'a Header>) -> BTreeMap<Id, Header> {
        headers
            .into_iter()
            .map(|h| (h.head.event, h.clone()))
            .collect()
    }

    fn seal<'a>(headers: impl IntoIterator<Item = &'a Header>) -> Boundary {
        let mut window = batch(headers);
        let mut base = Boundary::default();
        let expected = if window.is_empty() { Empty } else { Applied };
        assert_eq!(base.advance(&mut window), Ok(expected));
        assert!(window.is_empty());
        base
    }

    mod slots;

    #[test]
    fn a_recent_window_inherits_the_cut_but_a_checkpoint_alone_is_not_a_cut() {
        let peer = post(1, 2, None, None);
        let mut stream = Vec::new();
        for n in 1u64..=1000 {
            let mut h = post(0, 1, stream.last(), None);
            h.head.event[..8].copy_from_slice(&n.to_be_bytes());
            if n == 1 {
                h = observe(h, &peer);
            } else if h.checkpoint.is_some() {
                h.checkpoint = Some(vec![peer.head]);
            }
            stream.push(h);
        }
        let (prefix, window) = stream.split_at(898);
        let gap = project(window);
        assert_eq!(gap.pending.len(), window.len());
        assert_eq!(gap.missing, BTreeSet::from([prefix[897].head.event]));
        let base = seal(prefix.iter().chain([&peer]));
        assert_eq!(
            project_from(window.iter().rev().chain([&prefix[897], &peer]), &base),
            Projection {
                visible: window.iter().map(|h| h.head.event).collect(),
                ..Projection::default()
            }
        );
        // Neither a repeated observation nor dropping inherited heads at
        // the next checkpoint is admissible just because we paged.
        let repeat = observe(window[0].clone(), &peer);
        assert!(
            project_from([&repeat], &base)
                .invalid
                .contains(&repeat.head.event)
        );
        let mut lie = window[62].clone(); // sequence 961
        lie.checkpoint = Some(vec![]);
        assert!(
            project_from(window[..62].iter().chain([&lie]), &base)
                .invalid
                .contains(&lie.head.event)
        );
    }

    #[test]
    fn a_late_fork_can_withdraw_old_rows_and_their_replies() {
        let a = post(1, 1, None, None);
        let b = post(2, 1, Some(&a), None);
        let c = post(3, 1, Some(&b), None);
        let reply = post(4, 2, None, Some(&b));
        let fork = post(5, 1, Some(&a), None);
        let later = post(6, 2, Some(&reply), None);
        let prefix = [&a, &b, &c, &reply];
        let base = seal(prefix);
        assert_eq!(
            project_from([&later, &fork], &base),
            Projection {
                visible: vec![later.head.event],
                disputed: BTreeSet::from([[2; 32], [3; 32], [4; 32], [5; 32]]),
                causes: BTreeMap::from([
                    ([2; 32], Cause::Fork),
                    ([3; 32], Cause::ForkSuccessor([2; 32])),
                    ([4; 32], Cause::ReplyToDisputed([2; 32])),
                    ([5; 32], Cause::Fork),
                ]),
                ..Projection::default()
            }
        );
        let mut invalid = fork.clone();
        invalid.head.depth += 1;
        for sibling in [&fork, &invalid] {
            let mut advanced = seal(prefix);
            assert_eq!(advanced.advance(&mut batch([sibling])), Ok(Applied));
            assert_eq!(
                project_from([&later], &advanced),
                project_from([&later, sibling], &base)
            );
        }
        assert_eq!(
            project_from([&later, &invalid], &base).visible,
            [later.head.event]
        );
    }

    #[test]
    fn a_pending_sibling_is_not_proof_of_equivocation() {
        let a = post(1, 1, None, None);
        let b = post(2, 1, Some(&a), None);
        let target = post(3, 2, None, None);
        let sibling = post(4, 1, Some(&a), Some(&target));
        let unknown = post(5, 1, None, None);
        let orphan = post(6, 1, Some(&unknown), None);
        let mut window = batch([&a, &b, &sibling, &orphan]);
        let mut base = Boundary::default();
        let waiting = Projection {
            pending: [sibling.head.event, orphan.head.event].into(),
            missing: [target.head.event, unknown.head.event].into(),
            ..Projection::default()
        };
        assert_eq!(
            project(window.values()).visible,
            [a.head.event, b.head.event]
        );
        assert_eq!(base.advance(&mut window), Ok(Applied));
        // A gap below the tip must be answerable without prefix replay.
        let rows = window.values().map(|h| (h.head.event, h)).collect();
        assert_eq!(evaluate(rows, &base).unwrap(), waiting);
        let later = post(7, 1, Some(&b), None);
        window.insert(later.head.event, later.clone());
        assert_eq!(
            project_from(window.values(), &base).visible,
            [later.head.event]
        );
        assert_eq!(base.advance(&mut window), Ok(Applied));
        assert_eq!(project_from(window.values(), &base), waiting);

        window.insert(target.head.event, target);
        let filled = project_from(window.values(), &base);
        assert_eq!(filled.pending, [orphan.head.event].into());
        assert_eq!(filled.causes[&b.head.event], Cause::Fork);
        assert_eq!(filled.causes[&sibling.head.event], Cause::Fork);
        assert_eq!(
            filled.causes[&later.head.event],
            Cause::ForkSuccessor(b.head.event)
        );
    }

    #[test]
    fn pending_siblings_must_advance_the_latest_observation_of_each_device() {
        let a = post(1, 1, None, None);
        let b = post(2, 1, Some(&a), None);
        let c = post(3, 1, Some(&b), None);
        let peer = post(4, 3, None, None);
        let x = observe(observe(post(5, 2, None, None), &a), &peer);
        let y = observe(post(6, 2, Some(&x), None), &b);
        let parent = post(7, 2, Some(&y), None);
        let tip = post(8, 2, Some(&parent), None);
        let absent = post(9, 4, None, None);
        let branch = |id, leaf| observe(post(id, 2, Some(&parent), Some(&absent)), leaf);
        let repeat_delta = branch(10, &b);
        let repeat_checkpoint = branch(11, &peer);
        let waiting = branch(12, &c);
        let base = seal([&a, &b, &c, &peer, &x, &y, &parent, &tip]);
        let window = [&repeat_delta, &repeat_checkpoint, &waiting];
        let view = project_from(window, &base);
        assert_eq!(view.pending, [waiting.head.event].into());
        assert_eq!(view.missing, [absent.head.event].into());
        assert_eq!(
            view.causes[&repeat_delta.head.event],
            Cause::FrontierAncestry
        );
        assert_eq!(
            view.causes[&repeat_checkpoint.head.event],
            Cause::FrontierAncestry
        );
        assert!(view.disputed.is_empty());
    }

    #[test]
    fn every_target_must_be_accounted_for_before_a_cut_can_use_a_position() {
        let a = post(1, 1, None, None);
        let fork = post(2, 1, None, None);
        let parent = post(3, 2, None, None);
        let mut late = post(4, 2, Some(&parent), None);
        let mut reply = post(5, 3, None, Some(&late));
        reply.targets.insert(0, a.head.event);
        let later = post(6, 3, Some(&reply), None);

        // While its detached proof is outstanding the fixture holds
        // `late` outside the projection. The first target is disputed,
        // but that cannot settle the reply or authenticate its successor.
        for fault in [None, Some(Cause::Malformed)] {
            let mut cut = Boundary::default();
            let mut held = batch([&a, &fork, &reply, &later]);
            assert_eq!(cut.advance(&mut held), Ok(Applied));
            let gap = project_from(held.values(), &cut);
            assert_eq!(gap.pending, [reply.head.event, later.head.event].into());
            assert_eq!(gap.missing, [late.head.event].into());
            assert_eq!(gap.disputed, [a.head.event, fork.head.event].into());

            // A good proof exposes a predecessor gap. A malformed proof
            // supplies only the signed head, enough to explain quarantine.
            late.fault = fault;
            held.insert(late.head.event, late.clone());
            let outcome = if fault.is_some() { Applied } else { Blocked };
            assert_eq!(cut.advance(&mut held), Ok(outcome));
            let view = project_from(held.values(), &cut);
            if fault.is_some() {
                assert!(held.is_empty());
                assert_eq!(
                    view.causes[&reply.head.event],
                    Cause::ReplyToInvalid(late.head.event)
                );
            } else {
                assert_eq!(view.missing, [parent.head.event].into());
                assert_eq!(
                    view.pending,
                    [late.head.event, reply.head.event, later.head.event].into()
                );
            }
            held.insert(parent.head.event, parent.clone());
            assert_eq!(cut.advance(&mut held), Ok(Applied));
            let mut expected = project([&a, &fork, &parent, &late, &reply, &later]);
            expected.visible.clear();
            assert!(held.is_empty());
            assert_eq!(project_from([], &cut), expected);
        }
    }

    #[test]
    fn a_late_header_can_refine_a_sealed_rejection_even_while_pending() {
        let root = post(1, 1, None, None);
        let late = post(2, 1, Some(&root), None);
        let mut lie = observe(post(3, 2, None, None), &late);
        lie.delta[0].depth += 1;
        lie.checkpoint = Some(lie.delta.clone());
        let mut base = seal([&lie]);
        assert_eq!(
            project_from([], &base).causes[&lie.head.event],
            Cause::Depth
        );
        let mut window = batch([&late]);
        let expected = project([&late, &lie]);
        assert_eq!(expected.causes[&lie.head.event], Cause::Delta);
        assert_eq!(expected.pending, [late.head.event].into());
        assert_eq!(base.advance(&mut window), Ok(Blocked));
        assert_eq!(project_from(window.values(), &base), expected);
        window.insert(root.head.event, root);
        assert_eq!(base.advance(&mut window), Ok(Applied));
        assert!(window.is_empty());
        assert_eq!(
            project_from([], &base).causes[&lie.head.event],
            Cause::Delta
        );
    }

    #[test]
    fn a_cut_must_not_borrow_pending_facts_to_prove_a_rejection_or_fork() {
        let root = post(1, 1, None, None);
        let pending = post(2, 1, Some(&root), None);
        let mut bad = post(3, 2, None, Some(&pending));
        bad.head.depth = pending.head.depth;
        let sibling = post(4, 3, None, Some(&bad));
        let good = post(5, 3, None, None);
        let mut window = batch([&pending, &bad, &sibling]);
        let mut base = Boundary::default();
        // Even a checked row cannot move by itself if it depends on
        // evidence that must stay open. No part of this candidate seals.
        let before = project(window.values());
        assert_eq!(base.advance(&mut window), Ok(Blocked));
        assert_eq!(project_from(window.values(), &base), before);
        assert!(base.prefix.is_empty());
        window.insert(good.head.event, good.clone());
        let expected = project(window.values());
        assert_eq!(expected.causes[&bad.head.event], Cause::Depth);
        assert_eq!(expected.causes[&good.head.event], Cause::Fork);
        assert_eq!(base.advance(&mut window), Ok(Applied));
        assert_eq!(project_from([], &base), Projection::default());
        assert_eq!(project_from([&good], &base), Projection::default());
        assert_eq!(project_from(window.values(), &base), expected);
        window.insert(root.head.event, root);
        assert_eq!(base.advance(&mut window), Ok(Applied));
        assert!(window.is_empty());
        assert_eq!(project_from([], &base).causes, expected.causes);
    }

    #[test]
    fn a_missing_rejection_header_cannot_be_carried_into_another_cut() {
        let a = post(1, 1, None, None);
        let mut bad = post(2, 2, None, None);
        bad.head.depth += 1;
        let next = post(3, 1, Some(&a), None);
        let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
        history.boundary = seal([&a, &bad]);
        // Public admission cannot lose retained evidence. Model a damaged
        // cut to check that the lookup fails closed and keeps the window.
        history.boundary.prefix.remove(&bad.head.event);
        let error = CutError::MissingRejection(bad.head.event);
        assert_eq!(history.advance(), Err(error.clone()));
        assert_eq!(history.project(), Err(error.clone()));
        assert_eq!(history.sealed_slots(), Err(error.clone()));
        history.headers = batch([&next]);
        assert_eq!(history.advance(), Err(error.clone()));
        assert!(history.headers.contains_key(&next.head.event));
        let fork = post(4, 1, None, None);
        history.headers.insert(fork.head.event, fork);
        assert_eq!(history.project(), Err(error.clone()));
        assert_eq!(history.sealed_slots(), Err(error.clone()));
        assert_eq!(history.advance(), Err(error));
        assert_eq!(history.headers.len(), 2);
        history.boundary.prefix.insert(bad.head.event, bad);
        assert_eq!(history.advance(), Ok(Applied));
        assert!(history.headers.is_empty());
    }

    #[test]
    fn a_missing_inherited_layer_returns_its_id_instead_of_truncating_the_frontier() {
        let peer = post(1, 2, None, None);
        let first = observe(post(2, 1, None, None), &peer);
        let second = post(3, 1, Some(&first), None);
        let repeat = observe(post(4, 1, Some(&second), None), &peer);
        let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
        history.boundary = seal([&first, &second, &peer]);
        history.headers = batch([&repeat]);
        history.boundary.prefix.remove(&first.head.event);
        let error = CutError::MissingHeader(first.head.event);
        assert_eq!(history.project(), Err(error.clone()));
        assert_eq!(history.sealed_slots(), Err(error.clone()));
        assert_eq!(history.advance(), Err(error));
        history.boundary.prefix.insert(first.head.event, first);
        assert_eq!(
            history.project().unwrap().causes[&repeat.head.event],
            Cause::FrontierAncestry
        );
    }

    #[test]
    fn a_fork_reopening_an_incomplete_cut_refuses_to_advance() {
        let absent = post(4, 2, None, None);
        let pending = post(5, 2, Some(&absent), None);
        let mut bad = post(6, 3, None, Some(&pending));
        bad.fault = Some(Cause::Malformed);
        let root = post(1, 1, None, Some(&bad));
        let child = post(2, 1, Some(&root), None);
        let fork = post(3, 1, None, None);
        let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
        history.boundary = seal([&bad, &root, &child]);
        // Simulate lost evidence: replay now needs a parent that should
        // already have been sealed. This is not an ordinary open gap.
        history.boundary.prefix.remove(&root.head.event);
        history.headers = batch([&fork]);
        let error = CutError::ReopenedPending(child.head.event);
        assert_eq!(history.project(), Err(error.clone()));
        assert_eq!(history.sealed_slots(), Err(error.clone()));
        assert_eq!(history.advance(), Err(error));
        assert!(history.headers.contains_key(&fork.head.event));

        // The complete window can prove the fork, but root has to stay
        // open with the pending evidence cited by the rejection. Only
        // rechecking the smaller candidate exposes the missing parent.
        let missing = root.head.event;
        history.headers.insert(missing, root);
        history.headers.insert(pending.head.event, pending);
        let before = history.project().unwrap();
        assert_eq!(before.disputed.len(), 3);
        assert_eq!(
            history.advance(),
            Err(CutError::CandidateGaps {
                pending: [child.head.event].into(),
                missing: [missing].into(),
            })
        );
        assert_eq!(history.project().unwrap(), before);
        assert_eq!(history.headers.len(), 3);
        history.headers.insert(absent.head.event, absent);
        assert_eq!(history.advance(), Ok(Applied));
        assert_eq!(history.project().unwrap().disputed.len(), 3);
    }

    #[test]
    fn settled_quarantine_carries_across_cuts_without_blocking_independent_posts() {
        let a = post(1, 1, None, None);
        let fork = post(2, 1, None, None);
        let mut bad = post(3, 2, None, None);
        bad.head.depth += 1;
        let b = post(4, 3, None, Some(&a));
        let c = post(5, 3, Some(&b), Some(&bad));
        let mut base = seal([&a, &fork, &bad, &b, &c]);
        let later = post(6, 3, Some(&c), None);
        let nested = post(7, 3, Some(&later), Some(&b));
        let branch = post(8, 1, Some(&fork), None);
        let suffix = post(9, 2, Some(&bad), None);
        let window = [&later, &nested, &branch, &suffix];
        let view = project_from(window, &base);
        assert_eq!(view.visible, [later.head.event]);
        assert_eq!(
            view.causes[&b.head.event],
            Cause::ReplyToDisputed(a.head.event)
        );
        assert_eq!(
            view.causes[&c.head.event],
            Cause::ReplyToInvalid(bad.head.event)
        );
        assert_eq!(
            view.causes[&nested.head.event],
            Cause::ReplyToDisputed(b.head.event)
        );
        assert_eq!(
            view.causes[&branch.head.event],
            Cause::ForkSuccessor(fork.head.event)
        );
        assert_eq!(
            view.causes[&suffix.head.event],
            Cause::InvalidPredecessor(bad.head.event)
        );
        assert_eq!(base.advance(&mut batch(window)), Ok(Applied));
        let independent = post(10, 3, Some(&nested), None);
        let view = project_from([&independent, &bad, &fork], &base);
        assert_eq!(view.visible, [independent.head.event]);
        assert_eq!(view.causes.len(), 8);
    }

    #[test]
    fn a_live_frontier_proof_requests_the_missing_link_through_an_invalid_row() {
        let a = post(1, 1, None, None);
        let middle = post(2, 1, Some(&a), None);
        let mut bad = post(3, 1, Some(&middle), None);
        bad.checkpoint = Some(vec![]);
        let x = observe(post(4, 2, None, None), &a);
        let y = observe(post(5, 2, Some(&x), None), &bad);
        let mut base = seal([&a, &bad, &x]);
        assert!(project_from([], &base).missing.is_empty());
        let gap = project_from([&y], &base);
        assert_eq!(gap.pending, [y.head.event].into());
        assert_eq!(gap.missing, [middle.head.event].into());
        let mut window = batch([&y]);
        assert_eq!(base.advance(&mut window), Ok(Blocked));
        assert_eq!(project_from(window.values(), &base), gap);
        let sibling = observe(post(6, 2, Some(&x), None), &bad);
        let pair = BTreeSet::from([y.head.event, sibling.head.event]);
        let waiting = project_from([&y, &sibling], &base);
        assert_eq!(waiting.pending, pair);
        assert_eq!(waiting.missing, gap.missing);
        let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
        history.boundary = seal([&a, &bad, &x]);
        history.headers = batch([&sibling, &y]);
        let view = history.project().unwrap();
        assert_eq!(
            view.slots[0].key,
            SortKey::Before {
                referrer_depth: Some(y.head.depth),
                referrer: y.head.event,
                event: middle.head.event,
            }
        );
        assert_eq!(view.slots[1].key.event(), y.head.event);
        assert_eq!(project_from([&middle, &y, &sibling], &base).disputed, pair);
        let filled = project_from([&middle, &y], &base);
        assert_eq!(filled.visible, [middle.head.event, y.head.event]);
        assert_eq!(filled.causes[&bad.head.event], Cause::Checkpoint);
        window.insert(middle.head.event, middle);
        assert_eq!(base.advance(&mut window), Ok(Applied));
        assert!(window.is_empty());
        assert!(project_from([], &base).missing.is_empty());
    }

    #[test]
    fn a_frontier_walk_through_a_sealed_rejection_must_stay_with_its_pending_link() {
        let a = post(1, 1, None, None);
        let target = post(2, 3, None, None);
        let middle = post(3, 1, Some(&a), Some(&target));
        let mut bad = post(4, 1, Some(&middle), None);
        bad.checkpoint = Some(vec![]);
        let x = observe(post(5, 2, None, None), &a);
        let y = observe(post(6, 2, Some(&x), None), &bad);
        let mut base = seal([&a, &bad, &x]);
        let mut window = batch([&y, &middle]);
        // The signed link proves ancestry, but without it the cut alone
        // could not establish y's position.
        assert_eq!(base.advance(&mut window), Ok(Blocked));
        let view = project_from(window.values(), &base);
        assert_eq!(view.pending, [middle.head.event].into());
        assert_eq!(view.visible, [y.head.event]);
        window.insert(target.head.event, target);
        assert_eq!(base.advance(&mut window), Ok(Applied));
        assert!(window.is_empty());
    }

    #[test]
    fn frontier_proofs_cannot_cross_devices_or_skip_a_sequence_even_through_invalid_rows() {
        let root = post(1, 1, None, None);
        let x = observe(post(2, 2, None, None), &root);
        for middle in [post(3, 3, Some(&root), None), post(3, 1, Some(&root), None)] {
            let mut head = post(4, 1, Some(&middle), None);
            if middle.head.device == root.head.device {
                head.head.sequence += 1;
                head.head.depth += 1;
            }
            let y = observe(post(5, 2, Some(&x), None), &head);
            let view = project([&root, &x, &middle, &head, &y]);
            assert_eq!(view.causes[&y.head.event], Cause::FrontierAncestry);
            let base = seal([&root, &x, &middle, &head, &y]);
            // A rejected child must not consume its predecessor's frontier.
            let repeat = observe(post(6, 2, Some(&x), None), &root);
            let view = project_from([&repeat], &base);
            assert_eq!(view.causes[&repeat.head.event], Cause::FrontierAncestry);
        }
    }

    #[hegel::test]
    fn checkpoint_cuts_preserve_the_latest_observation_and_explain_a_bad_suffix(tc: TestCase) {
        let first = post(200, 2, None, None);
        let second = post(201, 2, Some(&first), None);
        let change = tc.draw(gs::integers::<u8>().min_value(2).max_value(129));
        let cut = tc.draw(gs::integers::<usize>().min_value(1).max_value(130));
        let corrupt = tc.draw(gs::sampled_from(&[None, Some(65), Some(129)]));
        let mut chain = vec![observe(post(1, 1, None, None), &first)];
        for n in 2..=130 {
            let mut h = post(n, 1, chain.last(), None);
            if n == change {
                h = observe(h, &second);
            }
            if n == 65 || n == 129 {
                let leaf = if n < change { first.head } else { second.head };
                h.checkpoint = Some(if corrupt == Some(n) {
                    vec![]
                } else {
                    vec![leaf]
                });
            }
            chain.push(h);
        }
        let (prefix, window) = chain.split_at(cut);
        let base = seal(prefix.iter().chain([&first, &second]));
        let view = project_from(window, &base);
        let stop = corrupt.unwrap_or(131);
        let expected: Vec<_> = window
            .iter()
            .take_while(|h| h.head.event[0] < stop)
            .map(|h| h.head.event)
            .collect();
        assert_eq!(view.visible, expected);
        assert_eq!(view.invalid.len(), usize::from(131 - stop));
        for n in stop..=130 {
            let cause = if n == stop {
                Cause::Checkpoint
            } else {
                Cause::InvalidPredecessor([n - 1; 32])
            };
            assert_eq!(view.causes[&[n; 32]], cause);
        }
    }

    // The generator makes DAGs with competing branches and may omit
    // a mandatory checkpoint. For verified rows ignore arrival and signed depth:
    // remove incomplete rows to a fixed point, find sibling pairs, then
    // close the two different kinds of dispute separately.
    fn oracle<'a>(input: impl IntoIterator<Item = &'a Header>) -> (Projection, Vec<Slot>) {
        let rows: BTreeMap<_, _> = input.into_iter().map(|h| (h.head.event, h)).collect();
        let mut view = Projection::default();
        let mut edges = BTreeMap::new();
        for (&id, h) in &rows {
            let mut needs = h.targets.clone();
            needs.extend(h.previous);
            needs.extend(h.delta.iter().map(|leaf| leaf.event));
            view.missing
                .extend(needs.iter().filter(|dep| !rows.contains_key(*dep)));
            edges.insert(id, needs);
            if h.head.sequence == 1 && h.checkpoint.is_none() {
                view.invalid.insert(id);
                view.causes.insert(id, Cause::Checkpoint);
            }
        }
        loop {
            let before = edges.len();
            let present: BTreeSet<_> = edges.keys().copied().collect();
            edges.retain(|_, deps| deps.iter().all(|dep| present.contains(dep)));
            if edges.len() == before {
                break;
            }
        }
        loop {
            let before = view.invalid.len();
            for (&id, h) in &rows {
                if let Some(prev) = h.previous
                    && view.invalid.contains(&prev)
                {
                    view.invalid.insert(id);
                    view.causes.insert(id, Cause::InvalidPredecessor(prev));
                }
            }
            if view.invalid.len() == before {
                break;
            }
        }
        for (&id, h) in &rows {
            if view.invalid.contains(&id) {
                continue;
            }
            if !edges.contains_key(&id) {
                view.pending.insert(id);
            } else if edges.keys().any(|other| {
                *other != id
                    && !view.invalid.contains(other)
                    && rows[other].head.device == h.head.device
                    && rows[other].previous == h.previous
            }) {
                view.disputed.insert(id);
                view.causes.insert(id, Cause::Fork);
            }
        }
        for by_reply in [false, true] {
            loop {
                let before = view.disputed.len();
                for &id in edges.keys() {
                    if view.causes.contains_key(&id) {
                        continue;
                    }
                    let h = rows[&id];
                    let parent = if by_reply {
                        h.targets
                            .iter()
                            .copied()
                            .find(|id| view.causes.contains_key(id))
                    } else {
                        h.previous
                    };
                    if let Some(p) = parent
                        && view.causes.contains_key(&p)
                    {
                        let cause = if !by_reply {
                            Cause::ForkSuccessor(p)
                        } else if view.invalid.contains(&p) {
                            Cause::ReplyToInvalid(p)
                        } else {
                            Cause::ReplyToDisputed(p)
                        };
                        view.disputed.insert(id);
                        view.causes.insert(id, cause);
                    }
                }
                if before == view.disputed.len() {
                    break;
                }
            }
        }
        // Only provisional positions use signed claims. This generator's
        // deltas are truthful, so any hint suffices; without one the gap
        // belongs just before the earliest row naming it.
        let mut slots = Vec::new();
        for &event in &view.pending {
            let depth = rows[&event].head.depth;
            slots.push(Slot {
                key: SortKey::At { depth, event },
                state: SlotState::Pending,
            });
        }
        for &event in &view.missing {
            let pending = view.pending.iter().map(|id| rows[id]);
            let hint = pending
                .clone()
                .flat_map(|h| &h.delta)
                .find(|leaf| leaf.event == event);
            let key = if let Some(leaf) = hint {
                SortKey::At {
                    depth: leaf.depth,
                    event,
                }
            } else {
                let (depth, referrer) = pending
                    .filter(|h| h.previous == Some(event) || h.targets.contains(&event))
                    .map(|h| (h.head.depth, h.head.event))
                    .min()
                    .unwrap();
                SortKey::Before {
                    referrer_depth: Some(depth),
                    referrer,
                    event,
                }
            };
            slots.push(Slot {
                key,
                state: SlotState::Missing,
            });
        }
        // Peel a whole layer at a time, in bytewise ID order.
        let mut depth = 0;
        while !edges.is_empty() {
            depth += 1;
            let layer: Vec<_> = edges
                .iter()
                .filter(|(_, deps)| deps.iter().all(|dep| !edges.contains_key(dep)))
                .map(|(&id, _)| id)
                .collect();
            assert!(!layer.is_empty());
            for id in layer {
                edges.remove(&id);
                if !view.causes.contains_key(&id) {
                    view.visible.push(id);
                    slots.push(Slot {
                        key: SortKey::At { depth, event: id },
                        state: SlotState::MissingBody,
                    });
                }
            }
        }
        // Order ordinary rows by the authored values, then splice each
        // group of unhinted gaps before its anchor. Don't use SortKey::cmp.
        let mut gaps = BTreeMap::<Id, Vec<Slot>>::new();
        slots.retain(|s| {
            if let SortKey::Before { referrer, .. } = s.key {
                gaps.entry(referrer).or_default().push(*s);
                return false;
            }
            true
        });
        slots.sort_unstable_by_key(|s| (s.key.depth().unwrap(), s.key.event()));
        let slots = slots
            .into_iter()
            .flat_map(|s| {
                gaps.remove(&s.key.event())
                    .unwrap_or_default()
                    .into_iter()
                    .chain([s])
            })
            .collect();
        assert!(gaps.is_empty());
        (view, slots)
    }

    fn check_arrivals(tc: &TestCase, prefix: &[Header], evidence: &[&Header]) {
        let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
        history.boundary = seal(prefix);
        let mut sealed: BTreeSet<_> = prefix.iter().map(|h| h.head.event).collect();
        struct Screen {
            present: Vec<(u64, Id)>,
            shown: Vec<(u64, Id)>,
        }
        let mut displays = Vec::<Screen>::new();
        let mut received: Vec<_> = prefix.iter().collect();
        // Start with the cut alone, then check each individual delivery,
        // including replays of previously sealed and still-pending rows.
        for i in 0..=evidence.len() {
            if i != 0 {
                let row = evidence[i - 1];
                received.push(row);
                history.headers.insert(row.head.event, row.clone());
            }
            let (mut expected, all) = oracle(received.iter().copied());
            expected.visible.retain(|id| !sealed.contains(id));
            assert_eq!(
                project_from(received.iter().copied(), &history.boundary),
                expected
            );
            let verified: Vec<_> = all
                .iter()
                .copied()
                .filter(|s| s.state == SlotState::MissingBody)
                .collect();
            let position = |s: &Slot| (s.key.depth().unwrap(), s.key.event());
            for key in verified.iter().map(position) {
                // Search screens preceding the row's insertion, even
                // for displayed positions subsequently withdrawn.
                if displays
                    .iter()
                    .take_while(|screen| !screen.present.contains(&key))
                    .flat_map(|screen| &screen.shown)
                    .any(|other| *other > key)
                {
                    expected.behind_prefix.insert(key.1);
                }
            }
            let (page, open): (Vec<_>, _) = all
                .iter()
                .copied()
                .partition(|s| sealed.contains(&s.key.event()));
            expected.slots = open;
            assert_eq!(history.sealed_slots().unwrap(), page);
            assert_eq!(history.project().unwrap(), expected);

            if tc.draw(gs::booleans()) {
                let screen: Vec<_> = verified
                    .iter()
                    .copied()
                    .filter(|_| tc.draw(gs::booleans()))
                    .collect();
                history.record_displayed(&screen).unwrap();
                displays.push(Screen {
                    present: verified.iter().map(position).collect(),
                    shown: screen.iter().map(position).collect(),
                });
                assert_eq!(history.project().unwrap(), expected);
            }
            if i == evidence.len() || i % 3 == 1 || tc.draw(gs::booleans()) {
                // These DAGs have truthful headers. Every settled row can
                // seal, including checked siblings in a dispute.
                let before = sealed.len();
                sealed.extend(
                    received
                        .iter()
                        .map(|h| h.head.event)
                        .filter(|id| !expected.pending.contains(id)),
                );
                let outcome = if sealed.len() > before {
                    Applied
                } else if expected.pending.is_empty() {
                    Empty
                } else {
                    Blocked
                };
                assert_eq!(history.advance(), Ok(outcome));
                expected.visible.clear();
                expected.slots.retain(|s| s.state != SlotState::MissingBody);
                assert_eq!(history.sealed_slots().unwrap(), verified);
                assert_eq!(history.project().unwrap(), expected);
            }
        }
    }

    fn dag(tc: &TestCase) -> Vec<Header> {
        let n = tc.draw(gs::integers::<u8>().min_value(1).max_value(24));
        let mut ids: Vec<u8> = (1..=n).collect();
        let mut graph: Vec<Header> = Vec::new();
        let mut tips = BTreeMap::new();
        let mut frontiers = Vec::<BTreeMap<u8, usize>>::new();
        while !ids.is_empty() {
            let id = ids.remove(tc.draw(gs::integers::<usize>().max_value(ids.len() - 1)));
            let author = tc.draw(gs::integers::<u8>().min_value(1).max_value(4));
            let mut prev = tips.get(&author).copied();
            if prev.is_some() && tc.draw(gs::booleans()) {
                // Branch anywhere, including before the cut or at genesis.
                let siblings: Vec<_> = graph
                    .iter()
                    .enumerate()
                    .filter(|(_, h)| h.head.device == [author; 32])
                    .map(|(i, _)| i)
                    .collect();
                let k = tc.draw(gs::integers::<usize>().max_value(siblings.len() - 1));
                prev = k.checked_sub(1).map(|i| siblings[i]);
            }
            let reply = (!graph.is_empty() && tc.draw(gs::booleans()))
                .then(|| &graph[tc.draw(gs::integers::<usize>().max_value(graph.len() - 1))]);
            let mut h = post(id, author, prev.map(|i| &graph[i]), reply);
            let mut frontier = prev.map(|i| frontiers[i].clone()).unwrap_or_default();
            for (&peer, &i) in &tips {
                if peer == author || !tc.draw(gs::booleans()) {
                    continue;
                }
                // Only advance along a branch containing our old observation.
                if let Some(&old) = frontier.get(&peer) {
                    let mut path = graph[i].previous;
                    while let Some(p) = path
                        && p != graph[old].head.event
                    {
                        path = graph.iter().find(|h| h.head.event == p).unwrap().previous;
                    }
                    if path.is_none() {
                        continue;
                    }
                }
                h = observe(h, &graph[i]);
                frontier.insert(peer, i);
            }
            tips.insert(author, graph.len());
            frontiers.push(frontier);
            graph.push(h);
        }
        graph
    }

    #[hegel::test]
    fn repeated_cuts_with_gaps_and_contradictions_converge_with_replay(tc: TestCase) {
        let mut graph = dag(&tc);
        for i in 0..graph.len() {
            let (prior, rest) = graph.split_at_mut(i);
            let h = &mut rest[0];
            if i > 0 && tc.draw(gs::booleans()) {
                let target = prior[tc.draw(gs::integers::<usize>().max_value(i - 1))].head;
                h.targets.push(target.event);
                h.head.depth = h.head.depth.max(target.depth + 1);
            }
            match tc.draw(gs::integers::<u8>().max_value(9)) {
                0 => h.head.depth += 1,
                1 => h.checkpoint = None,
                2 if !h.delta.is_empty() => h.delta[0].sequence += 1,
                3 => h.fault = Some(Cause::Malformed),
                _ => (),
            }
        }
        // IDs were assigned independently of dependency order. Deliver
        // every header once in ID order, then redeliver across the cut.
        graph.sort_unstable_by_key(|h| h.head.event);
        let mut base = Boundary::default();
        let mut window = BTreeMap::new();
        for (i, h) in graph.iter().enumerate() {
            window.insert(h.head.event, h.clone());
            let mut expected = project(&graph[..=i]);
            expected.visible.retain(|id| !base.prefix.contains_key(id));
            assert_eq!(project_from(window.values(), &base), expected);
            base.advance(&mut window).unwrap();
            expected.visible.retain(|id| !base.prefix.contains_key(id));
            assert_eq!(project_from(window.values(), &base), expected);
            let mut sealed = project(base.prefix.values());
            assert!(sealed.pending.is_empty());
            sealed.visible.clear();
            assert_eq!(project_from([], &base), sealed);
        }
        assert!(window.is_empty());
        assert_eq!(project_from(&graph, &base), project_from([], &base));
    }

    #[hegel::test]
    fn arbitrary_dags_gaps_and_cuts_agree_with_the_complete_set(tc: TestCase) {
        let mut graph = dag(&tc);
        let cut = tc.draw(gs::integers::<usize>().max_value(graph.len()));
        let prefix = &graph[..cut];
        let mut sample = Vec::new();
        for h in &graph {
            if tc.draw(gs::booleans()) {
                let at = tc.draw(gs::integers::<usize>().max_value(sample.len()));
                sample.insert(at, h);
            }
        }
        // Finish the randomized partial delivery with a complete replay,
        // checking all the intermediate gaps and subsequent repairs.
        let (expected, _) = oracle(sample.iter().copied());
        assert_eq!(project(sample.iter().chain(&sample).copied()), expected);
        sample.extend(&graph);
        for evidence in [sample, graph.iter().rev().collect()] {
            let (expected, _) = oracle(evidence.iter().copied());
            assert_eq!(project(evidence.iter().chain(&evidence).copied()), expected);
            check_arrivals(&tc, prefix, &evidence);
        }
        // Remove a mandatory checkpoint without changing the graph's
        // depths. All evidence is present, so the oracle can close the
        // invalid suffix and identify replies even across the cut.
        graph[0].checkpoint = None;
        let (mut expected, slots) = oracle(&graph);
        assert_eq!(project(&graph), expected);
        let (prefix, window) = graph.split_at(cut);
        let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
        history.boundary = seal(prefix);
        history.headers = batch(window);
        expected
            .visible
            .retain(|id| history.headers.contains_key(id));
        let (open, sealed): (Vec<_>, Vec<_>) = slots
            .iter()
            .copied()
            .partition(|s| history.headers.contains_key(&s.key.event()));
        expected.slots = open;
        assert_eq!(history.project().unwrap(), expected);
        assert_eq!(history.sealed_slots().unwrap(), sealed);
        history.advance().unwrap();
        assert_eq!(history.sealed_slots().unwrap(), slots);
    }

    #[test]
    fn all_subsets_and_arrival_orders_agree_with_the_known_conversation() {
        let a = post(9, 1, None, None);
        let b = post(3, 2, None, None);
        let c = post(4, 1, Some(&a), Some(&b));
        let d = post(2, 2, Some(&b), Some(&c));
        let e = post(1, 1, Some(&a), None);
        let f = observe(post(7, 3, None, None), &c);
        // Independent truth table. All 6! permutations, and at every
        // prefix redeliver the entire prefix from another holder.
        let posts = [&a, &b, &c, &d, &e, &f];
        for mut n in 0..720 {
            let mut remaining = posts.to_vec();
            let mut seen = Vec::new();
            while !remaining.is_empty() {
                let len = remaining.len();
                seen.push(remaining.remove(n % len));
                n /= len;
                let has = |id| seen.iter().any(|p| p.head.event == [id; 32]);
                let mut expected = Projection::default();
                for (id, needs, ready, split) in [
                    (3, &[][..], true, false),
                    (9, &[], true, false),
                    (1, &[9], has(9), has(4) && has(3)),
                    (4, &[9, 3], has(9) && has(3), has(1)),
                    (2, &[3, 4], has(9) && has(3) && has(4), has(1)),
                    (7, &[4], has(9) && has(3) && has(4), false),
                ] {
                    if !has(id) {
                        continue;
                    }
                    for &dep in needs {
                        if !has(dep) {
                            expected.missing.insert([dep; 32]);
                        }
                    }
                    if !ready {
                        expected.pending.insert([id; 32]);
                    } else if split {
                        expected.disputed.insert([id; 32]);
                        expected.causes.insert(
                            [id; 32],
                            if id == 2 {
                                Cause::ReplyToDisputed([4; 32])
                            } else {
                                Cause::Fork
                            },
                        );
                    } else {
                        expected.visible.push([id; 32]);
                    }
                }
                assert_eq!(project(seen.iter().chain(&seen).copied()), expected);
            }
        }
    }

    #[test]
    fn bad_depth_and_wrong_stream_reject_the_suffix_not_another_device() {
        let a = post(1, 1, None, None);
        let b = post(2, 1, Some(&a), None);
        let other = post(5, 2, None, None);
        for depth in [0, 1, 3, u64::MAX] {
            let mut bad = b.clone();
            bad.head.depth = depth;
            let after = post(4, 1, Some(&b), None);
            let view = project([&a, &bad, &after, &other]);
            assert_eq!(view.visible, [[1; 32], [5; 32]]);
            assert_eq!(view.invalid, BTreeSet::from([[2; 32], [4; 32]]));
        }
        let cross = post(6, 1, Some(&other), None);
        assert!(
            project([&other, &cross])
                .invalid
                .contains(&cross.head.event)
        );
    }

    #[test]
    fn bad_depth_spares_observers_and_quarantines_only_dependent_effects() {
        let a = post(1, 1, None, None);
        let mut bad = post(2, 1, Some(&a), None);
        bad.head.depth += 1;
        let suffix = post(3, 1, Some(&bad), None);
        let b = observe(post(4, 2, None, None), &bad);
        let c = observe(post(5, 2, Some(&b), None), &suffix);
        let reply = post(6, 3, None, Some(&bad));
        let independent = post(7, 3, Some(&reply), None);
        let nested = post(8, 4, None, Some(&reply));
        assert_eq!(
            project([&a, &bad, &suffix, &b, &c, &reply, &independent, &nested]),
            Projection {
                visible: vec![[1; 32], [4; 32], [5; 32], [7; 32]],
                invalid: BTreeSet::from([[2; 32], [3; 32]]),
                disputed: BTreeSet::from([[6; 32], [8; 32]]),
                causes: BTreeMap::from([
                    ([2; 32], Cause::Depth),
                    ([3; 32], Cause::InvalidPredecessor([2; 32])),
                    ([6; 32], Cause::ReplyToInvalid([2; 32])),
                    ([8; 32], Cause::ReplyToDisputed([6; 32])),
                ]),
                ..Projection::default()
            }
        );
    }

    #[test]
    fn only_live_gaps_request_missing_headers() {
        let a = post(1, 1, None, None);
        let absent = post(2, 2, None, None);
        let mut zero = post(3, 2, None, Some(&absent));
        zero.head.sequence = 0;
        let mut skip = post(4, 1, Some(&a), Some(&absent));
        skip.head.sequence = 3;
        skip.head.depth = 3;
        let suffix = post(5, 1, Some(&skip), Some(&absent));
        let mut lie = post(6, 3, None, Some(&absent));
        lie.checkpoint = Some(vec![a.head]);
        let mut depth = observe(post(8, 3, None, None), &absent);
        depth.head.depth += 1;
        let invalid = [&a, &zero, &skip, &suffix, &lie, &depth];
        let mut expected = Projection {
            visible: vec![[1; 32]],
            invalid: BTreeSet::from([[3; 32], [4; 32], [5; 32], [6; 32], [8; 32]]),
            causes: BTreeMap::from([
                ([3; 32], Cause::Sequence),
                ([4; 32], Cause::Predecessor),
                ([5; 32], Cause::InvalidPredecessor([4; 32])),
                ([6; 32], Cause::Checkpoint),
                ([8; 32], Cause::Depth),
            ]),
            ..Projection::default()
        };
        assert_eq!(project(invalid), expected);
        let valid = post(7, 4, None, Some(&absent));
        expected.pending.insert(valid.head.event);
        expected.missing.insert(absent.head.event);
        assert_eq!(project(invalid.into_iter().chain([&valid])), expected);
    }

    #[test]
    fn neither_counter_can_wrap() {
        let mut max = post(1, 1, None, None);
        max.head.depth = u64::MAX;
        max.head.sequence = u64::MAX;
        max.previous = Some([9; 32]);
        max.checkpoint = None;
        let mut reply = post(2, 2, None, None);
        reply.targets.push(max.head.event);
        let mut next = post(3, 1, None, None);
        next.previous = Some(max.head.event);
        next.head.sequence = 2;
        next.head.depth = u64::MAX;
        let view = project([&max, &reply, &next]);
        assert_eq!(view.invalid, BTreeSet::from([[2; 32], [3; 32]]));
        assert_eq!(view.pending, BTreeSet::from([[1; 32]]));
        assert_eq!(view.missing, BTreeSet::from([[9; 32]]));
    }

    #[test]
    fn a_diamond_needs_both_arms_in_device_order() {
        let root = post(1, 1, None, None);
        let b = post(2, 2, None, Some(&root));
        let c = post(3, 3, None, Some(&root));
        let mut d = observe(observe(post(4, 1, Some(&root), None), &b), &c);
        let tail = post(5, 1, Some(&d), None);
        let view = project([&b, &c, &d, &tail]);
        assert_eq!(
            view.pending,
            BTreeSet::from([[2; 32], [3; 32], [4; 32], [5; 32]])
        );
        assert_eq!(view.missing, BTreeSet::from([[1; 32]]));
        assert_eq!(project([&root, &b, &c, &d, &tail]).visible.len(), 5);
        d.delta.reverse();
        assert_eq!(
            project([&root, &b, &c, &d, &tail]).invalid,
            BTreeSet::from([[4; 32], [5; 32]])
        );
    }

    #[test]
    fn a_frontier_must_advance_on_the_same_branch_and_match_signed_depths() {
        let a = post(1, 1, None, None);
        let b = post(2, 1, Some(&a), None);
        let fork = post(3, 1, None, None);
        let longer = post(4, 1, Some(&fork), None);
        let x = observe(post(5, 2, None, None), &a);
        let next = |h| observe(post(6, 2, Some(&x), None), h);
        let valid = next(&b);
        let check = |event: &Header| project([&a, &b, &fork, &longer, &x, event]);
        assert_eq!(check(&valid).visible, [[5; 32], [6; 32]]);
        for bad in [next(&a), next(&fork), next(&longer)] {
            assert!(check(&bad).invalid.contains(&bad.head.event));
        }
        let mut lie = valid.clone();
        lie.delta[0].depth -= 1;
        assert!(check(&lie).invalid.contains(&lie.head.event));
        let mut duplicate = valid.clone();
        duplicate.delta.push(b.head);
        assert!(check(&duplicate).invalid.contains(&duplicate.head.event));
    }

    #[test]
    fn checkpoint_includes_inherited_heads_even_when_the_delta_is_empty() {
        let peer = post(100, 1, None, None);
        let mut chain = vec![observe(post(1, 2, None, None), &peer)];
        for n in 2..=65 {
            chain.push(post(n, 2, chain.last(), None));
        }
        let view = |chain: &[Header]| project(chain.iter().chain([&peer]));
        assert_eq!(view(&chain).invalid, BTreeSet::from([[65; 32]]));
        chain[64].checkpoint = None;
        assert_eq!(view(&chain).invalid, BTreeSet::from([[65; 32]]));
        chain[64].checkpoint = Some(vec![peer.head]);
        assert_eq!(view(&chain).visible.len(), 66);
        chain[63].checkpoint = Some(vec![peer.head]);
        assert_eq!(view(&chain).invalid, BTreeSet::from([[64; 32], [65; 32]]));
    }
}
