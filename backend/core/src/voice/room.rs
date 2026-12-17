//! Admission evidence is historical. It must survive a founder's departure
//! without conferring any present right to invite, speak or publish.
use super::pair::{Access, Link, Seat};
use crate::{
    history::Id,
    roster::{MAX_SET_IDS, Roster},
    signed::{self, SigningKey, Value, Value::*},
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Weak},
    time::Duration,
};

mod admission;
mod changes;
mod departures;
pub mod gossip;
mod membership;
mod records;
use admission::Pending;
pub use admission::{Abandonment, Peer};
pub use changes::{Handover, MoveRequest};
use departures::{Prefix, Watermark};
pub use membership::{Member, Room};
pub use records::{Record, Update};

const ROOT: &str = "voiceRoot";
const MAX_RECORD: usize = 4096;
const INLINE_HEADS: usize = gossip::HEADS;
pub const MESH_LIMIT: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Audience {
    General,
    Direct { recipient: Id },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Author {
    pub revision: Id,
    pub device: Id,
}

/// No raw records in diagnostics, including opaque extension bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Ineligible,
    MissingControls,
    NeedFrontier(Id),
    TooLarge,
    Backpressure { account: Id, resume: Duration },
    MissingProof(Id),
    Busy,
    Full,
    Expired,
    Unsupported,
    Replay,
    Reconcile,
}

/// A verified signature alone does not authorize forwarding. Unknown
/// requirements stay opaque and cannot be projected into a Root.
pub struct Evidence {
    id: Id,
    author: Author,
    wire: Vec<u8>,
    root: Option<Root>,
}

pub struct Root {
    genesis: Id,
    call: Id,
    audience: Audience,
    initial: Seat,
    tip: Id,
    frontier: Vec<Id>,
}

fn bytes(id: &Id) -> Value {
    Bytes(id.to_vec())
}

fn id(value: &Value) -> Result<Id, Error> {
    let Bytes(data) = value else {
        return Err(Error::Invalid);
    };
    data.as_slice().try_into().map_err(|_| Error::Invalid)
}

impl Audience {
    pub fn limit(self) -> usize {
        match self {
            Self::General => MESH_LIMIT,
            Self::Direct { .. } => 2,
        }
    }

    fn encode(self, roster: &Roster, seat: &Seat) -> Result<Value, Error> {
        if roster.requires_update() {
            return Err(Error::Ineligible);
        }
        Ok(Array(match self {
            Self::General => vec![
                Text("general".into()),
                bytes(&roster.general_conversation().ok_or(Error::Ineligible)?),
            ],
            Self::Direct { recipient } => {
                roster
                    .direct_peer(&seat.endpoint(), recipient)
                    .ok_or(Error::Ineligible)?;
                vec![
                    Text("direct".into()),
                    bytes(&seat.account()),
                    bytes(&recipient),
                ]
            }
        }))
    }
}

fn seat_fields(seat: &Seat, ordinal: u64) -> Value {
    let mut fields: Vec<_> = seat.fields().into_iter().map(bytes).collect();
    fields.push(Unsigned(ordinal));
    Array(fields)
}

fn frontier_field(roster: &Roster) -> Value {
    let heads = roster.history_frontier();
    if heads.len() <= INLINE_HEADS {
        Array(heads.iter().map(bytes).collect())
    } else {
        bytes(&roster.tip())
    }
}

/// Session state, shared by all rooms and links. Only authenticated
/// certificates create entries; neither room IDs nor relay IDs are keys.
#[derive(Default)]
pub struct Verifier {
    past: Option<(Id, Box<Roster>)>,
    accounts: BTreeMap<(Id, Id), Budget>,
    contacts: BTreeMap<(Id, Id), changes::ContactBudget>,
}

#[derive(Default)]
struct Budget {
    debt: Duration,
    clock: Duration,
    // Keep one burst even if the driver immediately drops an invitation.
    // Older proofs remain lookups for as long as their room owns them.
    recent: VecDeque<Arc<Evidence>>,
    retained: BTreeMap<Id, Weak<Evidence>>,
    verified: VecDeque<Id>,
}

impl Budget {
    const BURST: u16 = 4;
    const PERIOD: Duration = Duration::from_secs(15);

    fn charge(&mut self, account: Id, now: Duration) -> Result<(), Error> {
        self.debt = self.debt.saturating_sub(now.saturating_sub(self.clock));
        self.clock = self.clock.max(now);
        let next = self.debt + Self::PERIOD;
        let capacity = Self::PERIOD * u32::from(Self::BURST);
        if next > capacity {
            return Err(Error::Backpressure {
                account,
                resume: self.clock.saturating_add(next - capacity),
            });
        }
        self.debt = next;
        Ok(())
    }

    fn refund(&mut self) {
        self.debt = self.debt.saturating_sub(Self::PERIOD);
    }

    fn remember(&mut self, proof: Arc<Evidence>) {
        if self.recent.len() == usize::from(Self::BURST) {
            self.recent.pop_front();
        }
        self.retained.retain(|_, item| item.strong_count() != 0);
        self.retained.insert(proof.id, Arc::downgrade(&proof));
        if !self.verified.contains(&proof.id) {
            if self.verified.len() == 256 {
                self.verified.pop_front();
            }
            self.verified.push_back(proof.id);
        }
        self.recent.push_back(proof);
    }
}

#[derive(Clone, Copy)]
struct Charge {
    account: Id,
    supplier: Id,
    now: Duration,
}

enum Origin {
    Local,
    Invite(Id),
    Relay(Id),
}

impl Verifier {
    /// A lookup, including a retained proof originally learned through
    /// reconciliation, is never a new invitation. Check the routing ID
    /// before remembering anything under the authenticated record ID.
    pub fn invitation(
        &mut self,
        peer: Peer<'_>,
        expected: Id,
        record: &Record,
        heads: &[Id],
    ) -> Result<(Arc<Evidence>, Id), Error> {
        let roster = peer.access.roster;
        let (_, remote) = peer.link.endpoints().ok_or(Error::Ineligible)?;
        let account = Seat::current(roster, remote, [0; 32])
            .ok_or(Error::Ineligible)?
            .account();
        if !peer.access.unrestricted
            || roster.requires_update()
            || peer.access.blocked.contains(&account)
            || roster.endpoint(&record.author.device) != Some(remote)
        {
            return Err(Error::Ineligible);
        }
        let proof = self.verify_from(
            roster,
            record.author,
            &record.wire,
            heads,
            peer.now,
            Origin::Invite(expected),
        )?;
        let caller = proof
            .root()
            .ok_or(Error::Unsupported)?
            .caller(peer.access, peer.link)
            .ok_or(Error::Ineligible)?;
        Ok((proof, caller))
    }

    fn budget(&mut self, roster: &Roster, account: Id) -> &mut Budget {
        self.accounts
            .entry((roster.pin().genesis, account))
            .or_default()
    }

    // Keep the charge adjacent to reconstruction, including on cache hits.
    // No token is spent just to discover a missing dependency.
    fn view<'a>(
        &'a mut self,
        roster: &'a Roster,
        field: &Value,
        detached: &[Id],
        charge: Charge,
    ) -> Result<&'a Roster, Error> {
        let inline;
        let heads = match field {
            Array(values) if !values.is_empty() && values.len() <= INLINE_HEADS => {
                inline = values.iter().map(id).collect::<Result<Vec<_>, _>>()?;
                if !detached.is_empty() && inline != detached {
                    return Err(Error::Invalid);
                }
                inline.as_slice()
            }
            Bytes(_) => {
                let tip = id(field)?;
                if tip == roster.tip() {
                    let heads = roster.history_frontier();
                    if heads.len() <= INLINE_HEADS || !detached.is_empty() && heads != detached {
                        return Err(Error::Invalid);
                    }
                    self.budget(roster, charge.account)
                        .charge(charge.account, charge.now)?;
                    return Ok(roster);
                }
                if detached.is_empty() {
                    return Err(Error::NeedFrontier(tip));
                }
                if !(INLINE_HEADS + 1..=MAX_SET_IDS).contains(&detached.len()) {
                    return Err(Error::Invalid);
                }
                detached
            }
            _ => return Err(Error::Invalid),
        };
        if !heads.is_sorted_by(|a, b| a < b) {
            return Err(Error::Invalid);
        }
        if heads.iter().any(|head| !roster.has_control(head)) {
            return Err(Error::MissingControls);
        }
        let relayed = matches!(field, Bytes(_)) && charge.account != charge.supplier;
        // Detached heads are supplied outside the signature. Reserve both
        // tokens before doing work, then keep exactly one debit according
        // to whether the supplier met the signed commitment.
        self.budget(roster, charge.account)
            .charge(charge.account, charge.now)?;
        if relayed
            && let Err(error) = self
                .budget(roster, charge.supplier)
                .charge(charge.supplier, charge.now)
        {
            self.budget(roster, charge.account).refund();
            return Err(error);
        }
        if matches!(field, Array(_)) && heads == roster.history_frontier() {
            return Ok(roster);
        }
        if self.past.as_ref().is_none_or(|(source, view)| {
            *source != roster.tip() || view.history_frontier() != heads
        }) {
            self.past = roster
                .history_view(heads)
                .ok()
                .map(|past| (roster.tip(), Box::new(past)));
        }
        let valid = self
            .past
            .as_ref()
            .is_some_and(|(_, past)| !matches!(field, Bytes(_)) || id(field) == Ok(past.tip()));
        if relayed {
            let refund = if valid {
                charge.supplier
            } else {
                charge.account
            };
            self.budget(roster, refund).refund();
        }
        self.past
            .as_ref()
            .filter(|_| valid)
            .map(|(_, view)| view.as_ref())
            .ok_or(Error::Invalid)
    }
}

impl Evidence {
    /// Supply independent random call and incarnation IDs from the driver.
    pub fn start(
        roster: &Roster,
        endpoint: Id,
        key: &SigningKey,
        audience: Audience,
        call: Id,
        incarnation: Id,
    ) -> Result<Arc<Self>, Error> {
        let initial = Seat::current(roster, endpoint, incarnation).ok_or(Error::Ineligible)?;
        if key.verifying_key().to_bytes() != initial.grant().signing_key {
            return Err(Error::Ineligible);
        }
        let author = Author::of(&initial);
        let fields = [
            bytes(&roster.network()),
            bytes(&roster.pin().genesis),
            bytes(&call),
            audience.encode(roster, &initial)?,
            Unsigned(u64::try_from(audience.limit()).unwrap()),
            seat_fields(&initial, 1),
            frontier_field(roster),
            Array(vec![]),
            Map(vec![]),
        ];
        let wire = signed::sign(ROOT, &fields, &[key]).map_err(|_| Error::Invalid)?;
        Verifier::default().verify(roster, author, &wire, &[], Duration::ZERO)
    }
}

impl Verifier {
    pub fn verify(
        &mut self,
        roster: &Roster,
        author: Author,
        wire: &[u8],
        detached: &[Id],
        now: Duration,
    ) -> Result<Arc<Evidence>, Error> {
        self.verify_from(roster, author, wire, detached, now, Origin::Local)
    }

    /// Explicit reconciliation of an evicted dependency, not a fresh ring.
    pub fn recover(
        &mut self,
        peer: Peer<'_>,
        author: Author,
        wire: &[u8],
        detached: &[Id],
    ) -> Result<Arc<Evidence>, Error> {
        let roster = peer.access.roster;
        let (local, source) = peer.link.endpoints().ok_or(Error::Ineligible)?;
        let payer = Seat::current(roster, source, [0; 32])
            .ok_or(Error::Ineligible)?
            .account();
        if !peer.access.unrestricted
            || roster.requires_update()
            || roster.active(&local).is_none()
            || peer.access.blocked.contains(&payer)
        {
            return Err(Error::Ineligible);
        }
        self.verify_from(
            roster,
            author,
            wire,
            detached,
            peer.now,
            Origin::Relay(payer),
        )
    }

    fn verify_from(
        &mut self,
        roster: &Roster,
        author: Author,
        wire: &[u8],
        detached: &[Id],
        now: Duration,
        origin: Origin,
    ) -> Result<Arc<Evidence>, Error> {
        if wire.len() > MAX_RECORD {
            return Err(Error::TooLarge);
        }
        let signer = roster
            .certified_signer(&author.revision, &author.device)
            .ok_or(Error::MissingControls)?;
        let record = signed::verify(wire, &[signer], &[]).map_err(|_| Error::Invalid)?;
        if record.kind() != ROOT
            || matches!(origin, Origin::Invite(expected) if expected != record.id())
        {
            return Err(Error::Invalid);
        }
        let account = roster
            .stable_account(&author.revision)
            .ok_or(Error::MissingControls)?;
        let budget = self.budget(roster, account);
        if let Some(proof) = budget.retained.get(&record.id()).and_then(Weak::upgrade) {
            if proof.author != author {
                return Err(Error::Invalid);
            }
            if matches!(origin, Origin::Invite(_)) {
                return Err(Error::Replay);
            }
            if let Some(root) = proof.root() {
                if !detached.is_empty() && detached != root.frontier() {
                    return Err(Error::Invalid);
                }
                if root.frontier().iter().any(|head| !roster.has_control(head)) {
                    return Err(Error::MissingControls);
                }
            }
            return Ok(proof);
        }
        let payer = if budget.verified.contains(&record.id()) {
            let Origin::Relay(supplier) = origin else {
                return Err(Error::Replay);
            };
            supplier
        } else {
            account
        };
        let root = if let Some(fields) = record.fields() {
            Some(Root::parse(
                self,
                roster,
                author,
                fields,
                detached,
                Charge {
                    account: payer,
                    supplier: match origin {
                        Origin::Relay(supplier) => supplier,
                        _ => payer,
                    },
                    now,
                },
            )?)
        } else {
            self.budget(roster, payer).charge(payer, now)?;
            None
        };
        let proof = Arc::new(Evidence {
            id: record.id(),
            author,
            wire: wire.to_vec(),
            root,
        });
        self.budget(roster, account).remember(proof.clone());
        Ok(proof)
    }
}

impl Evidence {
    pub fn id(&self) -> Id {
        self.id
    }
    pub fn author(&self) -> Author {
        self.author
    }
    pub fn wire(&self) -> &[u8] {
        &self.wire
    }
    pub fn root(&self) -> Option<&Root> {
        self.root.as_ref()
    }
}

impl Root {
    fn parse(
        verifier: &mut Verifier,
        roster: &Roster,
        author: Author,
        fields: &[Value],
        detached: &[Id],
        charge: Charge,
    ) -> Result<Self, Error> {
        let [
            network,
            genesis,
            call,
            audience,
            Unsigned(limit),
            seat,
            frontier,
            _,
            _,
        ] = fields
        else {
            return Err(Error::Invalid);
        };
        let genesis = id(genesis)?;
        if id(network)? != roster.network() || genesis != roster.pin().genesis {
            return Err(Error::Invalid);
        }
        let call = id(call)?;
        let Array(raw) = seat else {
            return Err(Error::Invalid);
        };
        let [
            _,
            endpoint,
            revision,
            _,
            device,
            _,
            incarnation,
            Unsigned(1),
        ] = raw.as_slice()
        else {
            return Err(Error::Invalid);
        };
        if id(revision)? != author.revision || id(device)? != author.device {
            return Err(Error::Invalid);
        }
        let Array(scope) = audience else {
            return Err(Error::Invalid);
        };
        let target = match scope.as_slice() {
            [Text(tag), _] if tag == "general" => Audience::General,
            [Text(tag), _, recipient] if tag == "direct" => Audience::Direct {
                recipient: id(recipient)?,
            },
            _ => return Err(Error::Invalid),
        };
        if usize::try_from(*limit) != Ok(target.limit()) {
            return Err(Error::Invalid);
        }
        let past = verifier.view(roster, frontier, detached, charge)?;
        let initial =
            Seat::current(past, id(endpoint)?, id(incarnation)?).ok_or(Error::Ineligible)?;
        if seat_fields(&initial, 1) != *seat || target.encode(past, &initial)? != *audience {
            return Err(Error::Invalid);
        }
        Ok(Self {
            genesis,
            call,
            audience: target,
            initial,
            tip: past.tip(),
            frontier: past.history_frontier(),
        })
    }

    pub fn call(&self) -> Id {
        self.call
    }
    pub fn audience(&self) -> Audience {
        self.audience
    }
    pub fn frontier(&self) -> &[Id] {
        &self.frontier
    }
    pub fn tip(&self) -> Id {
        self.tip
    }
    pub fn initiator(&self) -> Id {
        self.initial.endpoint()
    }

    /// The signed audience doesn't change when a device leaves or moves.
    /// This identifies the other account, not a live seat or a grant.
    pub fn direct_peer(&self, account: Id) -> Option<Id> {
        let Audience::Direct { recipient } = self.audience else {
            return None;
        };
        let caller = self.initial.account();
        if account == caller {
            Some(recipient)
        } else {
            (account == recipient).then_some(caller)
        }
    }

    /// Only for a fresh ring on the caller's own full link. Gossip,
    /// retransmission and expired offers must never dispatch an invitation.
    pub fn caller(&self, access: Access<'_>, link: &Link) -> Option<Id> {
        let Audience::Direct { recipient } = self.audience else {
            return None;
        };
        let (local, source) = link.endpoints()?;
        let roster = access.roster;
        if !access.unrestricted
            || roster.requires_update()
            || self.genesis != roster.pin().genesis
            || source != self.initial.endpoint()
            || access.blocked.contains(&self.initial.account())
            || !self.initial.eligible(roster)
        {
            return None;
        }
        let reader = roster.active(&local)?;
        (roster.stable_account(&reader.account)? == recipient).then_some(self.initial.account())
    }
}

#[cfg(test)]
mod tests;
