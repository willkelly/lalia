//! Pure public-history fixture. Pins are supplied out of band; there is
//! deliberately no path from a received key, invitation or registry reply
//! to a grant. This is not a production membership or custody policy.

pub mod channel;
mod display;
mod projection;
pub mod search;

use std::collections::{BTreeMap, BTreeSet};

use crate::signed::{self, PublicKey, Value};
pub use display::{Bookmark, ChannelDisplays, DisplayError};
pub use projection::CutError as AdvanceError;
pub use projection::{Advance, Cause, CutError, Id, Projection, Slot, SlotState, SortKey};
use projection::{Boundary, Head, Header};

/// One fixture device with permission to post in the pinned conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostGrant {
    pub membership: Id,
    pub account: Id,
    pub device: Id,
    pub signing_key: PublicKey,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Cut(CutError),
    Record(signed::Error),
    /// Retry the exact same evidence after public roster synchronization.
    MissingControl(Id),
    MissingWriter(Id),
    Unauthorized,
    ConflictingGrant,
    Unsupported,
    Malformed,
    WrongCommitment,
}

impl From<signed::Error> for Error {
    fn from(error: signed::Error) -> Self {
        Self::Record(error)
    }
}

fn id(value: &Value) -> Result<Id, Error> {
    let Value::Bytes(bytes) = value else {
        return Err(Error::Malformed);
    };
    bytes.as_slice().try_into().map_err(|_| Error::Malformed)
}

fn optional(value: &Value) -> Result<Option<Id>, Error> {
    match value {
        Value::Null => Ok(None),
        other => id(other).map(Some),
    }
}

// Targets are part of the stable causal header, independent of the operation
// and required features. Legacy mappings are content, never depth edges.
fn event_targets(value: &Value) -> Result<Vec<Id>, Error> {
    let Value::Array(targets) = value else {
        return Err(Error::Malformed);
    };
    let mut events = Vec::new();
    for target in targets {
        if let Value::Array(tuple) = target
            && matches!(tuple.as_slice(), [Value::Text(tag), _, _, _, _] if tag == "legacy")
        {
            continue;
        }
        events.push(id(target)?);
    }
    Ok(events)
}

/// A held event waiting for one or both detached commitments.
struct Waiting {
    header: Header,
    delta: Id,
    checkpoint: Option<Id>,
}

impl Waiting {
    fn roots(&self) -> impl Iterator<Item = Id> {
        std::iter::once(self.delta).chain(self.checkpoint)
    }
}

/// A batch in exactly one scope. Even a valid header from a different
/// conversation must not satisfy a reference or become a boundary here.
pub struct Fixture {
    network: Id,
    conversation: Id,
    grants: Vec<PostGrant>,
    headers: BTreeMap<Id, Header>,
    records: BTreeMap<Id, Vec<u8>>,
    bodies: BTreeMap<Id, std::sync::Arc<[u8]>>,
    opaque: BTreeSet<Id>,
    malformed: BTreeSet<Id>,
    waiting: BTreeMap<Id, Waiting>,
    // None is a verified commitment to malformed leaves, not a missing proof.
    frontiers: BTreeMap<Id, Option<Vec<Head>>>,
    boundary: Boundary,
    display: display::Display,
}

impl Fixture {
    pub fn new(network: Id, conversation: Id, grants: Vec<PostGrant>) -> Result<Self, Error> {
        let mut devices = BTreeMap::new();
        for grant in &grants {
            let identity = (grant.account, grant.signing_key);
            if devices
                .insert(grant.device, identity)
                .is_some_and(|old| old != identity)
            {
                return Err(Error::ConflictingGrant);
            }
        }
        Ok(Self {
            network,
            conversation,
            grants,
            headers: BTreeMap::new(),
            records: BTreeMap::new(),
            bodies: BTreeMap::new(),
            opaque: BTreeSet::new(),
            malformed: BTreeSet::new(),
            waiting: BTreeMap::new(),
            frontiers: BTreeMap::new(),
            boundary: Boundary::default(),
            display: display::Display::default(),
        })
    }

    /// Exact authenticated bytes, including pending and quarantined records.
    pub fn record(&self, id: &Id) -> Option<&[u8]> {
        self.records.get(id).map(Vec::as_slice)
    }

    /// Detached bytes verified against this event. As with `record`,
    /// possession is not authority to display: consult the current slots.
    pub fn body(&self, event: &Id) -> Option<&[u8]> {
        self.bodies.get(event).map(AsRef::as_ref)
    }

    /// Explicitly evict a cached payload, keeping the signed position.
    /// This fixture makes no custody claim. This is neither a deletion
    /// nor permission for a custodian to discard its copy.
    pub fn drop_body(&mut self, event: &Id) {
        self.bodies.remove(event);
    }

    /// Opaque content never contributes effects, even with a proved position.
    pub fn opaque(&self, event: &Id) -> Option<&[u8]> {
        self.record(event).filter(|_| self.opaque.contains(event))
    }

    fn frontier(&self, root: Id, bytes: &[u8]) -> Result<Option<Vec<Head>>, Error> {
        let value = signed::decode(bytes)?;
        if signed::hash("frontier", &value)? != root {
            return Err(Error::WrongCommitment);
        }
        let Value::Array(leaves) = value else {
            return Ok(None);
        };
        // A malformed leaf cannot mask a foreign scope later in the proof.
        let mut heads = Vec::new();
        for leaf in &leaves {
            let Value::Array(fields) = leaf else { continue };
            let Some(Value::Array(stream)) = fields.first() else {
                continue;
            };
            let [network, conversation, ..] = stream.as_slice() else {
                continue;
            };
            if id(network)? != self.network || id(conversation)? != self.conversation {
                return Err(Error::Unauthorized);
            }
            if let [_, _, device] = stream.as_slice()
                && let [_, Value::Unsigned(sequence), event, Value::Unsigned(depth)] =
                    fields.as_slice()
                && let (Ok(device), Ok(event)) = (id(device), id(event))
            {
                heads.push(Head {
                    device,
                    event,
                    sequence: *sequence,
                    depth: *depth,
                });
            }
        }
        Ok((heads.len() == leaves.len()).then_some(heads))
    }

    fn resolve(&mut self, mut waiting: Waiting) {
        let event = waiting.header.head.event;
        let delta = self.frontiers.get(&waiting.delta);
        let full = waiting.checkpoint.and_then(|id| self.frontiers.get(&id));
        match (delta, full) {
            // The same cause regardless of which malformed proof arrived first.
            (Some(None), _) | (_, Some(None)) => {
                waiting.header.fault = Some(Cause::Malformed);
                self.opaque.insert(event);
            }
            (Some(Some(leaves)), checkpoint)
                if waiting.checkpoint.is_none() || checkpoint.is_some() =>
            {
                waiting.header.delta.clone_from(leaves);
                waiting.header.checkpoint = checkpoint.cloned().flatten();
            }
            _ => {
                self.waiting.insert(event, waiting);
                return;
            }
        }
        self.headers.insert(event, waiting.header);
    }

    fn verify_frontiers(
        &mut self,
        roots: impl Iterator<Item = Id>,
        objects: &BTreeMap<Id, Vec<u8>>,
    ) -> Result<(), Error> {
        // Stage both proofs: a bad second proof must not install the first.
        let mut proofs = BTreeMap::new();
        for root in roots {
            if let Some(bytes) = objects.get(&root) {
                let proof = self.frontier(root, bytes)?;
                if !self.frontiers.contains_key(&root) {
                    proofs.insert(root, proof);
                }
            }
        }
        if !proofs.is_empty() {
            let ready: Vec<_> = self
                .waiting
                .extract_if(.., |_, row| row.roots().any(|id| proofs.contains_key(&id)))
                .collect();
            self.frontiers.extend(proofs);
            for (_, row) in ready {
                self.resolve(row);
            }
        }
        Ok(())
    }

    /// Check the precise grant, signature and detached objects before
    /// adding any evidence. `body` may be absent (pruned or outside the
    /// window); a supplied body must match even on a duplicate delivery.
    /// Admission does not imply the event is in the visible projection.
    pub fn admit(
        &mut self,
        grant: &PostGrant,
        wire: &[u8],
        objects: &BTreeMap<Id, Vec<u8>>,
        body: Option<&[u8]>,
    ) -> Result<Id, Error> {
        if !self.grants.contains(grant) {
            return Err(Error::Unauthorized);
        }
        let record = signed::verify(wire, &[grant.signing_key], &[])?;
        // Requirements govern the content, not the stable causal header.
        // A change to ordering itself needs a new kind. Recover only the
        // authenticated header when a content feature isn't understood.
        let raw;
        let fields = if let Some(fields) = record.fields() {
            fields
        } else {
            let Value::Array(values) = signed::decode(record.field_bytes())? else {
                return Err(Error::Malformed);
            };
            raw = values;
            &raw
        };
        let [
            network,
            conversation,
            membership,
            account,
            device,
            rest @ ..,
            _,
            _,
        ] = fields
        else {
            return Err(Error::Malformed);
        };
        if id(network)? != self.network
            || id(conversation)? != self.conversation
            || id(membership)? != grant.membership
            || id(account)? != grant.account
            || id(device)? != grant.device
        {
            return Err(Error::Unauthorized);
        }
        let event = record.id();
        // A different kind can share the scope prefix but none of the
        // event semantics. Never use it as a head or interpret a body.
        if record.kind() != "event" {
            if body.is_some() {
                return Err(Error::Unsupported);
            }
            self.records.entry(event).or_insert_with(|| wire.to_vec());
            self.opaque.insert(event);
            return Ok(event);
        }
        let delta = rest.get(2).and_then(|value| id(value).ok());
        let checkpoint = rest.get(3).and_then(|value| optional(value).ok());
        // Only the complete event shape below can bind a body. Check all
        // supplied objects even on redelivery; only a new record needs
        // its header installed.
        let mut retain = |digest: Option<Id>| -> Result<bool, Error> {
            if let Some(bytes) = body {
                let digest = digest.ok_or(Error::Malformed)?;
                if bytes.len() > signed::MAX_BYTES {
                    return Err(Error::Record(signed::Error::Limit));
                }
                if signed::hash("body", &Value::Bytes(bytes.to_vec()))? != digest {
                    return Err(Error::WrongCommitment);
                }
            }
            self.verify_frontiers(delta.into_iter().chain(checkpoint.flatten()), objects)?;
            if let Some(bytes) = body {
                self.bodies.entry(event).or_insert_with(|| bytes.into());
            }
            if self.records.contains_key(&event) {
                return Ok(false);
            }
            self.records.insert(event, wire.to_vec());
            Ok(true)
        };
        let [
            Value::Unsigned(sequence),
            previous,
            _,
            _,
            Value::Unsigned(depth),
            content @ ..,
        ] = rest
        else {
            if retain(None)? {
                self.malformed.insert(event);
                self.opaque.insert(event);
            }
            return Ok(event);
        };
        let mut header = Header {
            observations_only: false,
            witness_only: false,
            head: Head {
                device: grant.device,
                event,
                sequence: *sequence,
                depth: *depth,
            },
            previous: None,
            targets: vec![],
            delta: vec![],
            checkpoint: None,
            fault: None,
        };
        // The signed field array has fixed arity, including for a future
        // operation. Never guess at a shifted causal field.
        let events = content.get(1).and_then(|value| event_targets(value).ok());
        let (
            Ok(previous),
            Some(delta),
            Some(checkpoint),
            Some(events),
            [op, targets, digest, attachment, legacy],
        ) = (optional(previous), delta, checkpoint, events, content)
        else {
            if retain(None)? {
                header.fault = Some(Cause::Malformed);
                self.headers.insert(event, header);
                self.opaque.insert(event);
            }
            return Ok(event);
        };
        let digest = id(digest).ok();
        if !retain(digest)? {
            return Ok(event);
        }
        header.previous = previous;
        header.targets = events;
        let supported = record.fields().is_some()
            && digest.is_some()
            && *attachment == Value::Null
            && *legacy == Value::Null
            && match (op, targets) {
                (Value::Text(name), Value::Array(raw)) if name == "post" => raw.is_empty(),
                (Value::Text(name), Value::Array(raw)) if name == "reply" => {
                    raw.len() == 1 && header.targets.len() == 1
                }
                _ => false,
            };
        if !supported {
            self.opaque.insert(event);
        }
        self.resolve(Waiting {
            header,
            delta,
            checkpoint,
        });
        Ok(event)
    }

    /// Move settled evidence and quarantine decisions into the cut. Keep
    /// pending headers and their dependents in the window for repair.
    /// Empty and blocked windows are normal; a refusal means the cut
    /// or its proposed extension lacks required evidence.
    pub fn advance(&mut self) -> Result<Advance, AdvanceError> {
        match self.boundary.advance(&mut self.headers)? {
            Advance::Empty if !self.waiting.is_empty() => Ok(Advance::Blocked),
            outcome => Ok(outcome),
        }
    }

    /// Current verified slots in the cut, in key order. Merge with the open
    /// window by key. Refresh after admissions, cuts or cache changes: a
    /// late fork can withdraw an old slot, and redelivering a body with
    /// `admit` fills its original key in place.
    pub fn sealed_slots(&self) -> Result<Vec<Slot>, CutError> {
        let current = self.boundary.current(self.headers.values())?;
        let mut slots: Vec<_> = self
            .boundary
            .sealed_keys(&current)
            .map(|key| self.verified_slot(key))
            .collect();
        slots.sort_unstable_by_key(|slot| slot.key);
        Ok(slots)
    }

    fn verified_slot(&self, key: SortKey) -> Slot {
        let id = key.event();
        let state = if self.opaque.contains(&id) {
            SlotState::Unsupported
        } else if self.bodies.contains_key(&id) {
            SlotState::Event
        } else {
            SlotState::MissingBody
        };
        Slot { key, state }
    }

    /// Replace the open window on each projection. Across cuts, retain
    /// verified slots by ID, withdraw invalid and disputed rows, and merge
    /// by `Slot::key`. Provisional gaps belong only to the current window.
    pub fn project(&self) -> Result<Projection, CutError> {
        let mut view = self.boundary.current(self.headers.values())?;
        view.unsupported.clone_from(&self.opaque);
        for &id in &self.malformed {
            view.invalid.insert(id);
            view.causes.insert(id, Cause::Malformed);
        }
        for (&id, waiting) in &self.waiting {
            view.pending.insert(id);
            // These direct edges are signed even before all detached
            // evidence arrives. Do not infer any intermediate events.
            view.missing.extend(waiting.header.previous);
            view.missing.extend(&waiting.header.targets);
            if let Some(Some(delta)) = self.frontiers.get(&waiting.delta) {
                view.missing.extend(delta.iter().map(|leaf| leaf.event));
            }
            for root in waiting.roots() {
                if !self.frontiers.contains_key(&root) {
                    view.missing_frontiers.insert(root);
                }
            }
        }
        // A held non-event or a record without a usable head cannot prove a
        // dependency. Asking for those same bytes again cannot prove it either.
        view.missing.retain(|id| !self.records.contains_key(id));
        self.place_slots(&mut view)?;
        view.behind_prefix = self.display.markers(&self.boundary, &view);
        Ok(view)
    }

    fn place_slots(&self, view: &mut Projection) -> Result<(), CutError> {
        // Rechecks may include evidence retained on the far side of a cut.
        let header = |id: &Id| {
            self.headers
                .get(id)
                .or_else(|| self.boundary.prior(id))
                .ok_or(CutError::MissingHeader(*id))
        };
        for id in &view.visible {
            view.slots.push(self.verified_slot(header(id)?.head.key()));
        }
        view.visible.retain(|id| !self.opaque.contains(id));
        view.proof_referrers
            .retain(|id, _| view.missing.contains(id));
        let mut gaps: BTreeMap<_, _> = view
            .proof_referrers
            .iter()
            .map(|(&id, &key)| (id, projection::Gap::new(key)))
            .collect();
        for id in &view.pending {
            let (row, delta) = if let Some(waiting) = self.waiting.get(id) {
                let leaves = self
                    .frontiers
                    .get(&waiting.delta)
                    .and_then(Option::as_deref);
                (&waiting.header, leaves.unwrap_or_default())
            } else {
                let row = header(id)?;
                (row, row.delta.as_slice())
            };
            view.slots.push(Slot {
                key: row.head.key(),
                state: SlotState::Pending,
            });
            // Only deltas claim a depth, but every reference constrains it.
            let direct = row
                .previous
                .iter()
                .chain(&row.targets)
                .map(|&id| (id, None));
            for (id, hint) in direct.chain(delta.iter().map(|&leaf| (leaf.event, Some(leaf)))) {
                if view.missing.contains(&id) {
                    gaps.entry(id)
                        .or_insert_with(|| projection::Gap::new(row.head.key()))
                        .cite(row, id, hint);
                }
            }
        }
        for &id in &view.missing {
            view.slots.push(Slot {
                key: gaps
                    .remove(&id)
                    .map_or(SortKey::Unplaced(id), |gap| gap.key(id)),
                state: SlotState::Missing,
            });
        }
        view.slots.sort_unstable_by_key(|slot| slot.key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Advance::{Applied, Blocked, Empty};
    use SlotState::{Event, Missing, MissingBody, Pending, Unsupported};
    use Value::{Array, Bytes, Map, Null, Text, Unsigned};
    use hegel::{TestCase, generators as gs};
    use signed::SigningKey;

    fn at(depth: u64, event: Id, state: SlotState) -> Slot {
        Slot {
            key: SortKey::At { depth, event },
            state,
        }
    }

    fn merged_slots(sealed: &[Slot], open: &Projection) -> Vec<Slot> {
        assert!(sealed.iter().all(|slot| slot.position_verified()));
        for page in [sealed, &open.slots] {
            assert!(page.windows(2).all(|pair| pair[0].key < pair[1].key));
        }
        let mut merged = sealed.to_vec();
        merged.extend(&open.slots);
        let ids: BTreeSet<_> = merged.iter().map(|slot| slot.key.event()).collect();
        assert_eq!(ids.len(), merged.len(), "a position occupies two slots");
        merged.sort_unstable_by_key(|slot| slot.key);
        merged
    }

    fn before(depth: u64, referrer: Id, event: Id) -> Slot {
        Slot {
            key: SortKey::Before {
                referrer_depth: Some(depth),
                referrer,
                event,
            },
            state: Missing,
        }
    }

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn grant(seed: u8) -> PostGrant {
        PostGrant {
            membership: [3; 32],
            account: [seed + 10; 32],
            device: [seed; 32],
            signing_key: key(seed).verifying_key().to_bytes(),
        }
    }

    fn fixture() -> Fixture {
        Fixture::new([1; 32], [2; 32], vec![grant(4), grant(5)]).unwrap()
    }

    fn bytes(id: Id) -> Value {
        Bytes(id.to_vec())
    }

    fn root(leaves: &Value) -> Id {
        signed::hash("frontier", leaves).unwrap()
    }

    fn objects(leaves: Value) -> BTreeMap<Id, Vec<u8>> {
        BTreeMap::from([(root(&leaves), signed::encode(&leaves).unwrap())])
    }

    fn observation(device: u8, event: Id, depth: u64) -> Value {
        Array(vec![Array(vec![
            Array(vec![bytes([1; 32]), bytes([2; 32]), bytes([device; 32])]),
            Unsigned(1),
            bytes(event),
            Unsigned(depth),
        ])])
    }

    fn record_id(seed: u8, wire: &[u8]) -> Id {
        signed::verify(wire, &[grant(seed).signing_key], &[])
            .unwrap()
            .id()
    }

    fn fields(seed: u8) -> Vec<Value> {
        let grant = grant(seed);
        let empty = bytes(root(&Array(vec![])));
        vec![
            bytes([1; 32]),
            bytes([2; 32]),
            bytes(grant.membership),
            bytes(grant.account),
            bytes(grant.device),
            Unsigned(1),
            Null,
            empty.clone(),
            empty,
            Unsigned(1),
            Text("post".into()),
            Array(vec![]),
            bytes(signed::hash("body", &Bytes(b"hello".to_vec())).unwrap()),
            Null,
            Null,
            Array(vec![]),
            Map(vec![("optional".into(), Unsigned(42))]),
        ]
    }

    fn sign(seed: u8, fields: &[Value]) -> Vec<u8> {
        signed::sign("event", fields, &[&key(seed)]).unwrap()
    }

    fn second(seed: u8, previous: Id, depth: u64) -> Vec<Value> {
        let mut next = fields(seed);
        next[5] = Unsigned(2);
        next[6] = bytes(previous);
        next[8] = Null;
        next[9] = Unsigned(depth);
        next
    }

    fn legacy_target() -> Value {
        Array(vec![
            Text("legacy".into()),
            bytes([2; 32]),
            bytes([9; 32]),
            Unsigned(17),
            bytes([8; 32]),
        ])
    }

    #[test]
    fn a_digest_at_the_expected_offset_does_not_bind_a_malformed_event() {
        let empty = objects(Array(vec![]));
        let mut extra = fields(4);
        extra.insert(15, Null);
        let mut short = fields(4);
        short.remove(14);
        let mut headless = fields(4);
        headless[9] = Null;
        let mut bad_target = fields(4);
        bad_target[11] = Array(vec![Unsigned(0)]);
        for row in [extra, short, headless, bad_target] {
            let mut history = fixture();
            let wire = sign(4, &row);
            let id = record_id(4, &wire);
            for held in [false, true] {
                if held {
                    history.admit(&grant(4), &wire, &empty, None).unwrap();
                    history.advance().unwrap();
                    assert_eq!(history.project().unwrap().causes[&id], Cause::Malformed);
                }
                assert_eq!(
                    history.admit(&grant(4), &wire, &empty, Some(b"hello")),
                    Err(Error::Malformed)
                );
                assert_eq!(history.record(&id).is_some(), held);
                assert_eq!(history.body(&id), None);
                assert!(history.sealed_slots().unwrap().is_empty());
            }
        }
    }

    #[hegel::test(test_cases = 16)]
    fn body_eviction_and_refill_preserve_verified_keys_across_cuts(tc: TestCase) {
        let mut history = fixture();
        let empty = objects(Array(vec![]));
        let first = sign(4, &fields(4));
        let a = record_id(4, &first);
        let mut future = second(4, a, 2);
        future[10] = Text("future".into());
        let opaque = sign(4, &future);
        let b = record_id(4, &opaque);
        let payload = tc.draw(gs::binary().max_size(64));
        let mut last = second(4, b, 3);
        last[5] = Unsigned(3);
        last[12] = bytes(signed::hash("body", &Bytes(payload.clone())).unwrap());
        let last = sign(4, &last);
        let invalid = sign(4, &second(4, a, 3));

        // Deliver the tail first, sometimes evicting its body while its
        // position is still unproved. The malformed depth cannot compete.
        let mut deliveries = vec![&first, &opaque, &invalid];
        let c = history
            .admit(&grant(4), &last, &empty, Some(&payload))
            .unwrap();
        let mut cached = [true; 3];
        if tc.draw(gs::booleans()) {
            history.drop_body(&c);
            cached[2] = false;
        }
        assert_eq!(history.advance(), Ok(Blocked));
        assert!(history.sealed_slots().unwrap().is_empty());
        assert!(history.project().unwrap().pending.contains(&c));
        while !deliveries.is_empty() {
            let index = tc.draw(gs::integers::<usize>().max_value(deliveries.len() - 1));
            let wire = deliveries.remove(index);
            history
                .admit(&grant(4), wire, &empty, Some(b"hello"))
                .unwrap();
            if tc.draw(gs::booleans()) {
                history.advance().unwrap();
            }
        }
        assert_eq!(
            history.project().unwrap().causes[&record_id(4, &invalid)],
            Cause::Depth
        );
        let rows = [
            (a, &first, b"hello".as_slice()),
            (b, &opaque, b"hello".as_slice()),
            (c, &last, payload.as_slice()),
        ];
        let index = tc.draw(gs::sampled_from(&[0usize, 2]));
        history.drop_body(&rows[index].0);
        cached[index] = false;
        history.advance().unwrap();

        // The expected keys and order come from the authored chain, not
        // an earlier projection. A body never enables an opaque operation.
        let check = |history: &Fixture, cached: [bool; 3]| {
            let expected = |present| if present { Event } else { MissingBody };
            assert_eq!(
                history.sealed_slots().unwrap(),
                [
                    at(1, a, expected(cached[0])),
                    at(2, b, Unsupported),
                    at(3, c, expected(cached[2])),
                ]
            );
            assert!(history.project().unwrap().slots.is_empty());
        };
        check(&history, cached);
        let other = 2 - index;
        let actions = tc.draw(gs::vecs(gs::integers::<usize>().max_value(2)).max_size(5));
        for i in [index, other].into_iter().chain(actions) {
            let (id, wire, body) = rows[i];
            if cached[i] {
                history.drop_body(&id);
                assert_eq!(history.body(&id), None);
            } else {
                let mut wrong = body.to_vec();
                wrong.push(0);
                assert_eq!(
                    history.admit(&grant(4), wire, &empty, Some(&wrong)),
                    Err(Error::WrongCommitment)
                );
                check(&history, cached);
                history.admit(&grant(4), wire, &empty, Some(body)).unwrap();
                assert_eq!(history.body(&id), Some(body));
            }
            cached[i] = !cached[i];
            if tc.draw(gs::booleans()) {
                assert_eq!(history.advance(), Ok(Empty));
            }
            check(&history, cached);
        }
    }

    #[test]
    fn a_response_for_a_stale_body_gap_cannot_restore_a_disputed_slot() {
        let mut history = fixture();
        let empty = objects(Array(vec![]));
        let first = sign(4, &fields(4));
        let a = history.admit(&grant(4), &first, &empty, None).unwrap();
        let mut reply = fields(5);
        reply[9] = Unsigned(2);
        reply[10] = Text("reply".into());
        reply[11] = Array(vec![bytes(a)]);
        let b = history
            .admit(&grant(5), &sign(5, &reply), &empty, Some(b"hello"))
            .unwrap();
        assert_eq!(history.advance(), Ok(Applied));
        let candidate = history.sealed_slots().unwrap();
        assert_eq!(candidate, [at(1, a, MissingBody), at(2, b, Event)]);
        assert_eq!(
            history.admit(
                &grant(4),
                &first,
                &empty,
                Some(&vec![0; signed::MAX_BYTES + 1])
            ),
            Err(Error::Record(signed::Error::Limit))
        );
        assert_eq!(history.body(&a), None);
        assert_eq!(history.sealed_slots().unwrap(), candidate);

        // A pending sibling cannot withdraw an old position. Its last
        // dependency can, even before the next cut is taken.
        let next = sign(5, &second(5, b, 3));
        let c = record_id(5, &next);
        let mut fork = fields(4);
        fork[9] = Unsigned(4);
        fork[10] = Text("reply".into());
        fork[11] = Array(vec![bytes(c)]);
        history
            .admit(&grant(4), &sign(4, &fork), &empty, None)
            .unwrap();
        assert_eq!(history.sealed_slots().unwrap(), candidate);
        history.admit(&grant(5), &next, &empty, None).unwrap();
        assert!(history.sealed_slots().unwrap().is_empty());
        history
            .admit(&grant(4), &first, &empty, Some(b"hello"))
            .unwrap();
        assert!(history.sealed_slots().unwrap().is_empty());
        assert_eq!(
            history.project().unwrap().causes[&b],
            Cause::ReplyToDisputed(a)
        );
        assert_eq!(history.advance(), Ok(Applied));
        assert_eq!(history.sealed_slots().unwrap(), [at(3, c, MissingBody)]);
    }

    #[test]
    fn cross_device_reply_with_a_frontier_matches_the_window() {
        let mut history = fixture();
        let mut window = fixture();
        let empty = objects(Array(vec![]));
        let a = sign(4, &fields(4));
        let id = window.admit(&grant(4), &a, &empty, Some(b"hello")).unwrap();
        assert_eq!(window.advance(), Ok(Applied));
        let leaves = observation(4, id, 1);
        let mut response = fields(5);
        response[7] = bytes(root(&leaves));
        response[8] = bytes(root(&leaves));
        response[9] = Unsigned(2);
        response[10] = Text("reply".into());
        response[11] = Array(vec![bytes(id)]);
        let b = sign(5, &response);
        let listed = objects(leaves);
        let reply = history.admit(&grant(5), &b, &listed, None).unwrap();
        assert_eq!(history.project().unwrap().missing, [id].into());
        assert!(history.project().unwrap().visible.is_empty());
        assert_eq!(
            history.project().unwrap().slots,
            [at(1, id, Missing), at(2, reply, Pending)]
        );
        history.admit(&grant(4), &a, &empty, None).unwrap();
        let gaps = [at(1, id, MissingBody), at(2, reply, MissingBody)];
        assert_eq!(history.project().unwrap().slots, gaps);
        assert_eq!(
            history.admit(&grant(4), &a, &empty, Some(b"wrong")),
            Err(Error::WrongCommitment)
        );
        assert_eq!(history.project().unwrap().slots, gaps);
        history
            .admit(&grant(4), &a, &empty, Some(b"hello"))
            .unwrap();
        assert_eq!(history.project().unwrap().visible, [id, reply]);
        assert_eq!(history.body(&id), Some(b"hello".as_slice()));
        assert_eq!(
            history.project().unwrap().slots,
            [at(1, id, Event), at(2, reply, MissingBody)]
        );
        history.drop_body(&id);
        assert_eq!(history.body(&id), None);
        assert_eq!(history.project().unwrap().slots, gaps);
        window
            .admit(&grant(5), &b, &listed, Some(b"hello"))
            .unwrap();
        assert_eq!(window.project().unwrap().visible, [reply]);
        assert_eq!(window.advance(), Ok(Applied));
        window.admit(&grant(4), &a, &empty, None).unwrap();
        window.admit(&grant(5), &b, &listed, None).unwrap();
        assert!(window.project().unwrap().visible.is_empty());
    }

    #[test]
    fn conflicting_delta_claims_reserve_one_unplaced_gap_until_the_header_arrives() {
        let peer = sign(6, &fields(6));
        let id = record_id(6, &peer);
        let claim = |seed, depth| {
            let leaves = observation(6, id, depth);
            let mut row = fields(seed);
            row[7] = bytes(root(&leaves));
            row[8] = row[7].clone();
            row[9] = Unsigned(depth + 1);
            (grant(seed), sign(seed, &row), objects(leaves))
        };
        let honest = claim(4, 1);
        let false_depth = claim(5, 2);
        let good = record_id(4, &honest.1);
        let bad = record_id(5, &false_depth.1);
        for pair in [[&honest, &false_depth], [&false_depth, &honest]] {
            let mut history =
                Fixture::new([1; 32], [2; 32], vec![grant(4), grant(5), grant(6)]).unwrap();
            for (grant, wire, proof) in pair {
                history.admit(grant, wire, proof, Some(b"hello")).unwrap();
            }
            let view = history.project().unwrap();
            assert_eq!(
                view.slots,
                [
                    before(2, good, id),
                    at(2, good, Pending),
                    at(3, bad, Pending)
                ]
            );
            assert!(view.visible.is_empty());
            assert_eq!(history.advance(), Ok(Blocked));
            history
                .admit(&grant(6), &peer, &objects(Array(vec![])), None)
                .unwrap();
            let ready = history.project().unwrap();
            assert_eq!(ready.causes[&bad], Cause::Delta);
            assert_eq!(ready.slots, [at(1, id, MissingBody), at(2, good, Event)]);
            assert!(ready.behind_prefix.is_empty());
        }
    }

    #[test]
    fn a_checkpoint_gap_at_65_keeps_its_key_and_flags_a_late_peer_across_cuts() {
        let mut history = fixture();
        let empty = objects(Array(vec![]));
        let mut previous = history
            .admit(&grant(4), &sign(4, &fields(4)), &empty, None)
            .unwrap();
        for n in 2..=64 {
            let mut row = second(4, previous, n);
            row[5] = Unsigned(n);
            previous = history
                .admit(&grant(4), &sign(4, &row), &empty, None)
                .unwrap();
        }
        let prefix = history.project().unwrap();
        assert_eq!(prefix.slots.len(), 64);
        assert_eq!(prefix.slots[63], at(64, previous, MissingBody));
        history.record_displayed(&prefix.slots).unwrap();
        assert_eq!(history.advance(), Ok(Applied));
        let peer = sign(5, &fields(5));
        let early = record_id(5, &peer);
        let delta = observation(5, early, 1);
        let mut checkpoint = second(4, previous, 65);
        checkpoint[5] = Unsigned(65);
        checkpoint[7] = bytes(root(&delta));
        checkpoint[8] = checkpoint[7].clone();
        let last = history
            .admit(
                &grant(4),
                &sign(4, &checkpoint),
                &objects(delta),
                Some(b"hello"),
            )
            .unwrap();
        let gap = history.project().unwrap();
        assert_eq!(gap.slots, [at(1, early, Missing), at(65, last, Pending)]);
        assert!(gap.behind_prefix.is_empty());
        assert_eq!(history.advance(), Ok(Blocked));
        assert_eq!(history.project().unwrap(), gap);
        history
            .admit(&grant(5), &peer, &empty, Some(b"hello"))
            .unwrap();
        let ready = history.project().unwrap();
        assert_eq!(ready.slots, [at(1, early, Event), at(65, last, Event)]);
        assert_eq!(ready.behind_prefix, [early].into());
        assert_eq!(history.advance(), Ok(Applied));
        assert!(history.project().unwrap().slots.is_empty());
        assert_eq!(history.project().unwrap().behind_prefix, [early].into());
    }

    #[hegel::test(test_cases = 16)]
    fn late_rows_merge_once_and_keep_their_markers_until_withdrawn(tc: TestCase) {
        let mut history = fixture();
        let empty = objects(Array(vec![]));
        assert_eq!(history.advance(), Ok(Empty));
        let a = history
            .admit(&grant(4), &sign(4, &fields(4)), &empty, None)
            .unwrap();
        let b = history
            .admit(&grant(4), &sign(4, &second(4, a, 2)), &empty, None)
            .unwrap();
        assert_eq!(history.advance(), Ok(Applied));
        let mut third = second(4, b, 3);
        third[5] = Unsigned(3);
        let c = history
            .admit(&grant(4), &sign(4, &third), &empty, Some(b"hello"))
            .unwrap();
        let stable = [
            at(1, a, MissingBody),
            at(2, b, MissingBody),
            at(3, c, Event),
        ];
        assert_eq!(
            merged_slots(
                &history.sealed_slots().unwrap(),
                &history.project().unwrap()
            ),
            stable
        );

        // Vary the ID tie-breaks independently of the delivery order.
        let mut first = fields(5);
        first[16] = Map(vec![(
            "seed".into(),
            Unsigned(tc.draw(gs::integers::<u64>())),
        )]);
        let first = sign(5, &first);
        let x = record_id(5, &first);
        let mut next = second(5, x, 2);
        let state = if tc.draw(gs::booleans()) {
            next[10] = Text("future".into());
            Unsupported
        } else {
            MissingBody
        };
        let next = sign(5, &next);
        let y = record_id(5, &next);
        let mut deliveries = [&first, &next];
        if tc.draw(gs::booleans()) {
            deliveries.reverse();
        }
        let split = tc.draw(gs::booleans());
        let show_third = tc.draw(gs::booleans());
        history
            .record_displayed(&stable[..if show_third { 3 } else { 2 }])
            .unwrap();
        for (i, wire) in deliveries.into_iter().enumerate() {
            history.admit(&grant(5), wire, &empty, None).unwrap();
            let open = history.project().unwrap();
            let merged = merged_slots(&history.sealed_slots().unwrap(), &open);
            let kept: Vec<_> = merged
                .iter()
                .copied()
                .filter(|slot| ![x, y].contains(&slot.key.event()))
                .collect();
            assert_eq!(kept, stable);
            if i == 0 {
                if wire == &next {
                    assert_eq!(open.pending, [y].into());
                    assert!(open.behind_prefix.is_empty());
                } else {
                    assert_eq!(open.behind_prefix, [x].into());
                }
                if split {
                    assert_eq!(history.advance(), Ok(Applied));
                    assert_eq!(
                        merged_slots(
                            &history.sealed_slots().unwrap(),
                            &history.project().unwrap()
                        ),
                        merged
                    );
                }
            }
        }
        // Sealing and display are independent. At equal depth the ID
        // decides whether the insertion is above the last displayed row.
        let late = if show_third || y < b {
            BTreeSet::from([x, y])
        } else {
            [x].into()
        };
        let mut expected = stable.to_vec();
        expected.extend([at(1, x, MissingBody), at(2, y, state)]);
        expected.sort_by_key(|slot| (slot.key.depth(), slot.key.event()));
        let open = history.project().unwrap();
        assert_eq!(
            merged_slots(&history.sealed_slots().unwrap(), &open),
            expected
        );
        assert_eq!(open.behind_prefix, late);
        history.record_displayed(&expected).unwrap();
        assert_eq!(history.advance(), Ok(Applied));
        assert_eq!(history.sealed_slots().unwrap(), expected);
        assert_eq!(history.advance(), Ok(Empty));
        assert_eq!(history.project().unwrap().behind_prefix, late);

        // Even when the correct frontier is already cached, a mismatched
        // proof must prevent a matching body from filling the sealed gap.
        let bad = BTreeMap::from([(
            root(&Array(vec![])),
            signed::encode(&Array(vec![Null])).unwrap(),
        )]);
        assert_eq!(
            history.admit(&grant(5), &first, &bad, Some(b"hello")),
            Err(Error::WrongCommitment)
        );
        assert_eq!(history.body(&x), None);
        assert_eq!(history.sealed_slots().unwrap(), expected);
        history
            .admit(&grant(5), &first, &empty, Some(b"hello"))
            .unwrap();
        expected
            .iter_mut()
            .find(|s| s.key.event() == x)
            .unwrap()
            .state = Event;
        assert_eq!(history.sealed_slots().unwrap(), expected);
        assert_eq!(history.project().unwrap().behind_prefix, late);

        let mut fork = fields(5);
        fork[16] = Map(vec![]);
        history
            .admit(&grant(5), &sign(5, &fork), &empty, None)
            .unwrap();
        assert!(history.project().unwrap().behind_prefix.is_empty());
        assert_eq!(history.sealed_slots().unwrap(), stable);
        assert_eq!(history.advance(), Ok(Applied)); // Sealing quarantine is progress too.
        assert!(history.project().unwrap().behind_prefix.is_empty());
        assert_eq!(history.sealed_slots().unwrap(), stable);
    }

    #[test]
    fn display_evidence_survives_restart_only_on_the_local_device() {
        let local = key(8);
        let empty = objects(Array(vec![]));
        let mut history = fixture();
        let a = sign(4, &fields(4));
        let x = record_id(4, &a);
        let b = sign(4, &second(4, x, 2));
        let peer = sign(5, &fields(5));
        let y = record_id(5, &peer);
        for wire in [&a, &b] {
            history
                .admit(&grant(4), wire, &empty, Some(b"hello"))
                .unwrap();
        }
        history
            .record_displayed(&history.project().unwrap().slots)
            .unwrap();
        let before = history.save_display(&local).unwrap();
        history.admit(&grant(5), &peer, &empty, None).unwrap();
        assert_eq!(history.advance(), Ok(Applied));
        history
            .record_displayed(&history.sealed_slots().unwrap())
            .unwrap();
        let after = history.save_display(&local).unwrap();
        let mut other = Fixture::new([1; 32], [7; 32], vec![]).unwrap();
        assert_eq!(
            other.restore_display(&local, &after),
            Err(DisplayError::InvalidSnapshot)
        );

        for saved in [&before, &after] {
            let mut restart = fixture();
            let mut damaged = saved.clone();
            damaged[0] ^= 1;
            assert_eq!(
                restart.restore_display(&local, &damaged),
                Err(DisplayError::InvalidSnapshot)
            );
            assert_eq!(
                restart.restore_display(&key(5), saved),
                Err(DisplayError::InvalidSnapshot)
            );
            restart.restore_display(&local, saved).unwrap();
            assert!(restart.project().unwrap().slots.is_empty());
            // Replay on either side of a different cut. The peer may
            // arrive first; no local label is inferred from replay order.
            restart
                .admit(&grant(5), &peer, &empty, Some(b"hello"))
                .unwrap();
            assert_eq!(restart.advance(), Ok(Applied));
            for wire in [&b, &a] {
                restart.admit(&grant(4), wire, &empty, None).unwrap();
            }
            assert_eq!(restart.project().unwrap().behind_prefix, [y].into());
            assert_eq!(
                restart.restore_display(&local, &before),
                Err(DisplayError::AlreadyDisplayed)
            );
        }
    }

    #[hegel::test(test_cases = 16)]
    fn slots_merge_in_causal_order_under_permutations_and_partial_cuts(tc: TestCase) {
        // Two independent roots and two successors, each needing both
        // roots. Only the reply supplies a delta hint for the other root.
        let a = sign(4, &fields(4));
        let b = sign(5, &fields(5));
        let x = record_id(4, &a);
        let y = record_id(5, &b);
        let delta = observation(5, y, 1);
        let mut reply = second(4, x, 2);
        reply[7] = bytes(root(&delta));
        reply[10] = Text("reply".into());
        reply[11] = Array(vec![bytes(y)]);
        let mut future = second(5, y, 2);
        future[10] = Text("future".into());
        future[11] = Array(vec![bytes(x)]);
        let mut proofs = objects(delta);
        proofs.extend(objects(Array(vec![])));
        let mut deliveries = vec![
            (4, a, Event),
            (5, b, MissingBody),
            (4, sign(4, &reply), Event),
            (5, sign(5, &future), Unsupported),
        ];
        let mut history =
            Fixture::new([1; 32], [2; 32], vec![grant(4), grant(5), grant(6)]).unwrap();
        let mut seen = BTreeMap::new();
        let mut expected_prefix = Vec::new();
        let mut shown = BTreeSet::new();
        let mut late = BTreeSet::new();
        while !deliveries.is_empty() {
            let index = tc.draw(gs::integers::<usize>().max_value(deliveries.len() - 1));
            let (seed, wire, state) = deliveries.remove(index);
            let body = (state == Event).then_some(b"hello".as_slice());
            let id = history.admit(&grant(seed), &wire, &proofs, body).unwrap();
            seen.insert(id, state);
            let mut expected = Vec::new();
            let mut first = None;
            let mut hint = false;
            for (&id, &state) in &seen {
                if id == x || id == y {
                    expected.push(at(1, id, state));
                } else {
                    first.get_or_insert(id);
                    hint |= state == Event;
                    let ready = seen.contains_key(&x) && seen.contains_key(&y);
                    expected.push(at(2, id, if ready { state } else { Pending }));
                }
            }
            if let Some(first) = first {
                if !seen.contains_key(&x) {
                    expected.push(before(2, first, x));
                }
                if !seen.contains_key(&y) {
                    expected.push(if hint {
                        at(1, y, Missing)
                    } else {
                        before(2, first, y)
                    });
                }
            }
            // The independent roots sort first, then the unhinted gaps
            // as a group, then the two successors, each group in ID order.
            expected.sort_by_key(|slot| {
                let group = if slot.key.depth() == Some(1) {
                    0
                } else if slot.state == Missing {
                    1
                } else {
                    2
                };
                (group, slot.key.event())
            });
            let view = history.project().unwrap();
            let prefix = history.sealed_slots().unwrap();
            assert_eq!(prefix, expected_prefix);
            assert_eq!(merged_slots(&prefix, &view), expected);
            let batch: Vec<_> = expected
                .iter()
                .copied()
                .filter(|s| matches!(s.state, Event | MissingBody | Unsupported))
                .collect();
            // Compare indices in the independently ordered conversation,
            // never the current production window or cut.
            for (i, s) in batch.iter().enumerate() {
                if !shown.contains(&s.key.event())
                    && batch[i + 1..]
                        .iter()
                        .any(|later| shown.contains(&later.key.event()))
                {
                    late.insert(s.key.event());
                }
            }
            assert_eq!(view.behind_prefix, late);
            if deliveries.is_empty() || tc.draw(gs::booleans()) {
                history.record_displayed(&batch).unwrap();
                shown.extend(batch.iter().map(|s| s.key.event()));
                assert_eq!(history.project().unwrap().behind_prefix, late);
            }
            if tc.draw(gs::booleans()) {
                expected_prefix = expected
                    .into_iter()
                    .filter(|slot| slot.position_verified())
                    .collect();
                let outcome = if expected_prefix.len() > prefix.len() {
                    Applied
                } else {
                    Blocked
                };
                assert_eq!(history.advance(), Ok(outcome));
                history.admit(&grant(seed), &wire, &proofs, body).unwrap();
                assert_eq!(history.sealed_slots().unwrap(), expected_prefix);
                assert_eq!(history.project().unwrap().behind_prefix, late);
            }
        }
        // Force a positive case even if the first four rows arrived in
        // order, or were first displayed together.
        let peer = history
            .admit(&grant(6), &sign(6, &fields(6)), &proofs, None)
            .unwrap();
        late.insert(peer);
        assert_eq!(history.project().unwrap().behind_prefix, late);
        assert_eq!(history.advance(), Ok(Applied));
        assert_eq!(history.project().unwrap().behind_prefix, late);
    }

    #[test]
    fn valid_signatures_do_not_override_the_scope_or_grant() {
        let mut history = fixture();
        let empty = objects(Array(vec![]));
        for i in 0..5 {
            let mut wrong = fields(4);
            wrong[i] = bytes([99; 32]);
            assert_eq!(
                history.admit(&grant(4), &sign(4, &wrong), &empty, None),
                Err(Error::Unauthorized)
            );
        }
        let fake = grant(6);
        assert_eq!(
            history.admit(&fake, &sign(6, &fields(6)), &empty, None),
            Err(Error::Unauthorized)
        );
        assert!(matches!(
            history.admit(&grant(4), &sign(5, &fields(4)), &empty, None),
            Err(Error::Record(signed::Error::InvalidSigners))
        ));
        assert_eq!(history.project().unwrap(), Projection::default());
    }

    #[test]
    fn a_stream_cannot_switch_signers_or_accounts() {
        for other in [
            PostGrant {
                account: [42; 32],
                ..grant(4)
            },
            PostGrant {
                signing_key: grant(5).signing_key,
                ..grant(4)
            },
        ] {
            assert!(matches!(
                Fixture::new([1; 32], [2; 32], vec![grant(4), other]),
                Err(Error::ConflictingGrant)
            ));
        }
    }

    #[test]
    fn opaque_content_satisfies_the_next_post_but_is_not_applied() {
        for (index, value) in [
            (10, Text("future".into())),
            (12, Bytes(vec![0; 31])),
            (13, bytes([7; 32])),
            (13, Unsigned(1)),
            (14, Array(vec![Unsigned(1)])),
            (15, Array(vec![Text("later".into())])),
        ] {
            let mut history = fixture();
            let empty = objects(Array(vec![]));
            let mut opaque = fields(4);
            opaque[index] = value;
            let wire = sign(4, &opaque);
            let id = history.admit(&grant(4), &wire, &empty, None).unwrap();
            let next = second(4, id, 2);
            let later = history
                .admit(&grant(4), &sign(4, &next), &empty, None)
                .unwrap();
            assert_eq!(history.opaque(&id), Some(wire.as_slice()));
            let view = history.project().unwrap();
            assert_eq!(view.visible, [later]);
            assert_eq!(
                view.slots,
                [at(1, id, Unsupported), at(2, later, MissingBody)]
            );
            assert_eq!(view.unsupported, [id].into());
            assert!(view.missing.is_empty());
        }
    }

    #[test]
    fn every_event_target_counts_even_with_a_future_operation_or_requirement() {
        let empty = objects(Array(vec![]));
        let mut origin = fixture();
        let a = sign(5, &fields(5));
        let first = origin.admit(&grant(5), &a, &empty, None).unwrap();
        let b = sign(5, &second(5, first, 2));
        let deepest = origin.admit(&grant(5), &b, &empty, None).unwrap();
        for op in ["future", "post"] {
            let mut history = fixture();
            let mut row = fields(4);
            row[9] = Unsigned(3);
            row[10] = Text(op.into());
            row[11] = Array(vec![bytes(first), legacy_target(), bytes(deepest)]);
            if op == "post" {
                row[15] = Array(vec![Text("later".into())]);
            }
            let wire = sign(4, &row);
            let gap = history.admit(&grant(4), &wire, &empty, None).unwrap();
            let next = sign(4, &second(4, gap, 4));
            let last = history.admit(&grant(4), &next, &empty, None).unwrap();
            let waiting = history.project().unwrap();
            assert_eq!(waiting.pending, [gap, last].into());
            assert_eq!(waiting.unsupported, [gap].into());
            assert_eq!(waiting.missing, [first, deepest].into());
            assert_eq!(
                waiting.slots,
                [
                    before(3, gap, first.min(deepest)),
                    before(3, gap, first.max(deepest)),
                    at(3, gap, Pending),
                    at(4, last, Pending),
                ]
            );
            assert!(waiting.slots.iter().all(|slot| !slot.position_verified()));
            history.admit(&grant(5), &a, &empty, None).unwrap();
            assert_eq!(history.project().unwrap().missing, [deepest].into());
            history.admit(&grant(5), &b, &empty, None).unwrap();
            let view = history.project().unwrap();
            assert_eq!(view.visible, [first, deepest, last]);
            assert_eq!(
                view.slots,
                [
                    at(1, first, MissingBody),
                    at(2, deepest, MissingBody),
                    at(3, gap, Unsupported),
                    at(4, last, MissingBody)
                ]
            );
            assert!(view.slots.iter().all(|slot| slot.position_verified()));
            assert_eq!(history.opaque(&gap), Some(wire.as_slice()));
            assert!(view.missing.is_empty());
            row[9] = Unsigned(2);
            let lie = history
                .admit(&grant(4), &sign(4, &row), &empty, None)
                .unwrap();
            let view = history.project().unwrap();
            assert_eq!(view.causes[&lie], Cause::Depth);
            assert_eq!(view.unsupported, [gap, lie].into());
        }
    }

    #[test]
    fn a_legacy_reply_has_no_depth_edge_and_a_disputed_gap_is_not_displayed() {
        let empty = objects(Array(vec![]));
        let mut history = fixture();
        let mut reply = fields(4);
        reply[10] = Text("reply".into());
        reply[11] = Array(vec![legacy_target()]);
        let wire = sign(4, &reply);
        let id = history.admit(&grant(4), &wire, &empty, None).unwrap();
        assert_eq!(history.project().unwrap().slots, [at(1, id, Unsupported)]);
        assert_eq!(history.advance(), Ok(Applied));
        let next = sign(4, &second(4, id, 2));
        let later = history.admit(&grant(4), &next, &empty, None).unwrap();
        assert_eq!(
            history.project().unwrap().slots,
            [at(2, later, MissingBody)]
        );
        let fork = sign(4, &fields(4));
        history.admit(&grant(4), &fork, &empty, None).unwrap();
        let view = history.project().unwrap();
        assert_eq!(view.causes[&id], Cause::Fork);
        assert_eq!(view.causes[&later], Cause::ForkSuccessor(id));
        assert!(view.slots.is_empty());
        assert_eq!(view.unsupported, [id].into());
        assert_eq!(history.opaque(&id), Some(wire.as_slice()));
    }

    #[test]
    fn a_scoped_unknown_kind_is_held_but_never_supplies_an_event() {
        let mut history = fixture();
        let empty = objects(Array(vec![]));
        let sign_other = |fields: &[Value]| signed::sign("other", fields, &[&key(4)]).unwrap();
        let mut wrong = fields(4);
        wrong[1] = bytes([99; 32]);
        assert_eq!(
            history.admit(&grant(4), &sign_other(&wrong), &empty, None),
            Err(Error::Unauthorized)
        );
        let wire = sign_other(&fields(4));
        assert_eq!(
            history.admit(&grant(4), &wire, &empty, Some(b"hello")),
            Err(Error::Unsupported)
        );
        assert_eq!(history.project().unwrap(), Projection::default());
        let other = history.admit(&grant(4), &wire, &empty, None).unwrap();
        let next = sign(4, &second(4, other, 2));
        let later = history.admit(&grant(4), &next, &empty, None).unwrap();
        let view = history.project().unwrap();
        assert_eq!(history.opaque(&other), Some(wire.as_slice()));
        assert_eq!(view.unsupported, [other].into());
        assert_eq!(view.pending, [later].into());
        assert_eq!(view.slots, [at(2, later, Pending)]);
        assert!(view.missing.is_empty());
    }

    #[test]
    fn malformed_positions_are_held_without_inventing_dependencies_or_depths() {
        let mut history = fixture();
        let empty = objects(Array(vec![]));
        let mut extra = fields(4);
        extra.insert(15, Null);
        let mut short = fields(4);
        short.drain(5..15);
        let mut bad_target = fields(4);
        bad_target[10] = Text("future".into());
        bad_target[11] = Array(vec![Unsigned(0)]);
        let mut bad_depth = fields(4);
        bad_depth[9] = Null;
        for row in [extra, short, bad_target, bad_depth] {
            let wire = sign(4, &row);
            let id = history.admit(&grant(4), &wire, &empty, None).unwrap();
            assert_eq!(history.record(&id), Some(wire.as_slice()));
            assert_eq!(history.project().unwrap().causes[&id], Cause::Malformed);
        }
        let view = history.project().unwrap();
        assert_eq!(view.invalid.len(), 4);
        assert!(view.slots.is_empty());
        assert!(view.missing.is_empty());
    }

    #[test]
    fn committed_malformed_leaves_quarantine_the_position_and_dependent_effects() {
        let mut history = fixture();
        let empty = objects(Array(vec![]));
        let malformed = Array(vec![Array(vec![
            Array(vec![bytes([1; 32]), bytes([2; 32]), bytes([5; 32])]),
            Unsigned(1),
            bytes([9; 32]),
        ])]);
        let mut row = fields(4);
        row[7] = bytes(root(&malformed));
        row[8] = row[7].clone();
        let wire = sign(4, &row);
        let bad = history
            .admit(&grant(4), &wire, &objects(malformed), None)
            .unwrap();
        assert_eq!(history.record(&bad), Some(wire.as_slice()));
        let mut reply = fields(5);
        reply[9] = Unsigned(2);
        reply[10] = Text("reply".into());
        reply[11] = Array(vec![bytes(bad)]);
        let dependent = history
            .admit(&grant(5), &sign(5, &reply), &empty, None)
            .unwrap();
        let next = sign(5, &second(5, dependent, 3));
        let later = history.admit(&grant(5), &next, &empty, None).unwrap();
        let view = history.project().unwrap();
        assert_eq!(view.causes[&bad], Cause::Malformed);
        assert_eq!(view.causes[&dependent], Cause::ReplyToInvalid(bad));
        assert_eq!(view.visible, [later]);
        assert!(view.missing.is_empty());
    }

    #[hegel::test]
    fn a_signed_frontier_cannot_import_another_scope(tc: TestCase) {
        let mut history = fixture();
        let mut scope = [bytes([1; 32]), bytes([2; 32]), bytes([5; 32])];
        let i = tc.draw(gs::integers::<usize>().max_value(1));
        let other = tc.draw(gs::integers::<u8>().min_value(3));
        scope[i] = bytes([other; 32]);
        let mut leaves = vec![Array(vec![
            Array(scope.to_vec()),
            Unsigned(1),
            bytes([7; 32]),
            Unsigned(1),
        ])];
        if tc.draw(gs::booleans()) {
            leaves.insert(0, Null);
        }
        let foreign = Array(leaves);
        let mut event = fields(4);
        event[7] = bytes(root(&foreign));
        event[8] = event[7].clone();
        event[9] = Unsigned(2);
        assert_eq!(
            history.admit(&grant(4), &sign(4, &event), &objects(foreign), None),
            Err(Error::Unauthorized)
        );
        assert_eq!(history.project().unwrap(), Projection::default());
    }

    #[test]
    fn a_held_record_requests_only_absent_proofs_and_resumes_when_they_arrive() {
        let mut history = fixture();
        let empty = objects(Array(vec![]));
        let mut row = fields(4);
        row[10] = Text("future".into());
        let wire = sign(4, &row);
        let first = history
            .admit(&grant(4), &wire, &BTreeMap::new(), None)
            .unwrap();
        let later = sign(4, &second(4, first, 2));
        let last = history
            .admit(&grant(4), &later, &BTreeMap::new(), None)
            .unwrap();
        let view = history.project().unwrap();
        assert_eq!(view.pending, [first, last].into());
        assert_eq!(view.slots, [at(1, first, Pending), at(2, last, Pending)]);
        assert_eq!(view.unsupported, [first].into());
        assert!(view.missing.is_empty());
        assert_eq!(view.missing_frontiers, [root(&Array(vec![]))].into());
        let mut other = fields(5);
        let bad = root(&Array(vec![Null]));
        other[8] = bytes(bad);
        let mut swapped = empty.clone();
        swapped.insert(bad, signed::encode(&Array(vec![])).unwrap());
        assert_eq!(
            history.admit(&grant(5), &sign(5, &other), &swapped, None),
            Err(Error::WrongCommitment)
        );
        assert_eq!(history.project().unwrap(), view);
        history.admit(&grant(4), &later, &empty, None).unwrap();
        let ready = history.project().unwrap();
        assert_eq!(
            ready.slots,
            [at(1, first, Unsupported), at(2, last, MissingBody)]
        );
        assert!(ready.pending.is_empty());
        assert!(ready.missing_frontiers.is_empty());
    }

    #[test]
    fn a_missing_proof_parks_the_record_but_a_wrong_proof_never_installs() {
        let mut history = fixture();
        let wire = sign(4, &fields(4));
        let digest = root(&Array(vec![]));
        let swapped = BTreeMap::from([(digest, signed::encode(&Array(vec![Null])).unwrap())]);
        assert_eq!(
            history.admit(&grant(4), &wire, &swapped, None),
            Err(Error::WrongCommitment)
        );
        let empty = objects(Array(vec![]));
        assert_eq!(
            history.admit(&grant(4), &wire, &empty, Some(b"other")),
            Err(Error::WrongCommitment)
        );
        assert_eq!(history.project().unwrap(), Projection::default());
        let held = history
            .admit(&grant(4), &wire, &BTreeMap::new(), None)
            .unwrap();
        assert_eq!(history.record(&held), Some(wire.as_slice()));
        assert_eq!(history.advance(), Ok(Blocked));
        assert_eq!(
            history.project().unwrap(),
            Projection {
                slots: vec![at(1, held, Pending)],
                pending: [held].into(),
                missing_frontiers: [digest].into(),
                ..Projection::default()
            }
        );
        let accepted = history.admit(&grant(4), &wire, &empty, None).unwrap();
        assert_eq!(accepted, held);
        assert!(history.project().unwrap().missing_frontiers.is_empty());
        assert_eq!(
            history.admit(&grant(4), &wire, &swapped, None),
            Err(Error::WrongCommitment)
        );
        assert_eq!(history.project().unwrap().visible, [accepted]);
    }

    #[test]
    fn an_unfetchable_target_does_not_block_later_cuts() {
        let mut history = fixture();
        let empty = objects(Array(vec![]));
        let accepted = history
            .admit(&grant(4), &sign(4, &fields(4)), &empty, None)
            .unwrap();
        let mut future = fields(5);
        future[10] = Text("future".into());
        let wire = sign(5, &future);
        let opaque = history.admit(&grant(5), &wire, &empty, None).unwrap();
        let mut pending = fields(5);
        pending[5] = Unsigned(2);
        pending[6] = bytes(opaque);
        pending[8] = Null;
        pending[9] = Unsigned(2);
        pending[10] = Text("reply".into());
        pending[11] = Array(vec![bytes([9; 32])]);
        let waiting = history
            .admit(&grant(5), &sign(5, &pending), &empty, None)
            .unwrap();
        let initial = history.project().unwrap();
        assert_eq!(initial.visible, [accepted]);
        assert_eq!(initial.unsupported, [opaque].into());
        assert_eq!(initial.missing, [[9; 32]].into());
        assert_eq!(history.advance(), Ok(Applied));
        assert_eq!(history.opaque(&opaque), Some(wire.as_slice()));
        let mut next = fields(4);
        next[5] = Unsigned(2);
        next[6] = bytes(accepted);
        next[8] = Null;
        next[9] = Unsigned(2);
        let later = history
            .admit(&grant(4), &sign(4, &next), &empty, None)
            .unwrap();
        assert_eq!(history.project().unwrap().visible, [later]);
        assert_eq!(history.advance(), Ok(Applied));
        assert_eq!(
            history.project().unwrap(),
            Projection {
                slots: vec![before(2, waiting, [9; 32]), at(2, waiting, Pending)],
                unsupported: [opaque].into(),
                pending: [waiting].into(),
                missing: [[9; 32]].into(),
                ..Projection::default()
            }
        );
    }
}
