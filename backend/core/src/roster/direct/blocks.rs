//! Private, per-target causal decisions. There is no clock or cross-device
//! sequence. Commit only dependency-closed evidence; partial transfers and
//! recovery fences are separate from the verified graph.
use super::{Id, MAX_WIRE, PublicKey, Roster, SigningKey, Wire, public, signed};
use crate::roster::Error;
use root::{Domain, Tree};
use signed::Value::{Array, Bool, Bytes, Map};
use std::collections::{BTreeMap, BTreeSet};

mod root;
pub mod sibling;
#[cfg(test)]
mod tests;

const KIND: &str = "directBlock";
const MAX_PARENTS: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Scope {
    genesis: Id,
    owner: Id,
}

/// The signer hints locate a historical certificate, never grant authority.
#[derive(Clone)]
pub struct Statement {
    scope: Scope,
    revision: Id,
    membership: Id,
    device: Id,
    target: Id,
    blocked: bool,
    parents: Vec<Id>,
    id: Id,
    wire: Wire,
}

impl Statement {
    pub fn id(&self) -> Id {
        self.id
    }

    pub fn target(&self) -> Id {
        self.target
    }

    pub fn blocked(&self) -> bool {
        self.blocked
    }

    pub fn parents(&self) -> &[Id] {
        &self.parents
    }

    pub fn signer(&self) -> (Id, Id) {
        (self.revision, self.device)
    }

    pub fn matches_writer(&self, grant: &crate::history::PostGrant) -> bool {
        self.signer() == (grant.account, grant.device) && self.membership == grant.membership
    }

    pub fn wire(&self) -> &[u8] {
        &self.wire
    }
}

/// A large frontier requires one or more semantics-preserving joins.
/// Only the final decision completes the user's command.
pub enum Step {
    Join(Statement),
    Decision(Statement),
}

#[derive(Default)]
struct Frontier {
    heads: BTreeSet<Id>,
    blocks: usize,
    commitment: Tree,
}

pub struct Blocks {
    scope: Scope,
    history: BTreeMap<Id, Statement>,
    // Immutable, parent-first prefix. A sibling pass freezes its length
    // without duplicating the graph or holding a borrow across the link.
    order: Vec<Id>,
    wire_bytes: usize,
    targets: BTreeMap<Id, Frontier>,
    commitment: Tree,
}

/// Exclusive staging guard: the caller can authenticate the next root
/// without publishing the decision or copying the history. Drop to abort.
pub struct Change<'a> {
    graph: &'a mut Blocks,
    statement: Statement,
    heads: Tree,
    targets: Tree,
}

impl Change<'_> {
    pub fn statement(&self) -> &Statement {
        &self.statement
    }

    pub fn roots(&self) -> (Id, Id) {
        (self.graph.root(), self.targets.digest(Domain::Targets))
    }

    pub fn commit(self) {
        let Self {
            graph,
            statement,
            heads,
            targets,
        } = self;
        graph.commitment = targets;
        graph.insert(statement).commitment = heads;
    }
}

impl Blocks {
    // The caller has checked scope, uniqueness and ancestry, and installs
    // the prepared commitments for the affected frontiers before release.
    fn insert(&mut self, statement: Statement) -> &mut Frontier {
        let frontier = self.targets.entry(statement.target).or_default();
        for id in &statement.parents {
            if frontier.heads.remove(id) {
                frontier.blocks -= usize::from(self.history[id].blocked);
            }
        }
        frontier.heads.insert(statement.id);
        frontier.blocks += usize::from(statement.blocked);
        self.order.push(statement.id);
        self.wire_bytes = self.wire_bytes.saturating_add(statement.wire.len());
        self.history.insert(statement.id, statement);
        frontier
    }

    pub fn new(genesis: Id, owner: Id) -> Self {
        Self {
            scope: Scope { genesis, owner },
            history: BTreeMap::new(),
            order: vec![],
            wire_bytes: 0,
            targets: BTreeMap::new(),
            commitment: Tree::default(),
        }
    }

    pub fn root(&self) -> Id {
        self.commitment.digest(Domain::Targets)
    }

    pub fn get(&self, id: &Id) -> Option<&Statement> {
        self.history.get(id)
    }

    /// Original committed order, with every parent before its children.
    pub fn decisions(&self) -> impl ExactSizeIterator<Item = &Statement> {
        self.order.iter().map(|id| &self.history[id])
    }

    pub fn heads(&self, target: &Id) -> impl Iterator<Item = &Id> {
        self.targets.get(target).into_iter().flat_map(|f| &f.heads)
    }

    /// Absence is not an authorization when coverage is incomplete.
    pub fn blocked(&self, target: &Id) -> bool {
        self.targets.get(target).is_some_and(|f| f.blocks != 0)
    }

    /// Every committed node is reachable from a maximal node. A target's
    /// floor must come from a complete, authenticated map, not a partial page.
    pub fn covers(&self, target: &Id, floor: &[Id]) -> bool {
        floor
            .iter()
            .all(|id| self.get(id).is_some_and(|s| s.target == *target))
    }

    /// Check before durability. Missing ancestors must be fetched and
    /// admitted first; no speculative unblock or partial frontier mutation.
    pub fn check(&self, statement: &Statement) -> Result<bool, Error> {
        if statement.scope != self.scope {
            return Err(Error::WrongPin);
        }
        if self.history.contains_key(&statement.id) {
            return Ok(false);
        }
        for id in &statement.parents {
            let parent = self.get(id).ok_or(Error::MissingParent)?;
            if parent.target != statement.target {
                return Err(Error::InvalidProof);
            }
        }
        Ok(true)
    }

    pub fn prepare(&mut self, statement: Statement) -> Result<Option<Change<'_>>, Error> {
        if !self.check(&statement)? {
            return Ok(None);
        }
        let mut heads = Tree::default();
        if let Some(frontier) = self.targets.get(&statement.target) {
            heads = frontier.commitment.clone();
            for id in &statement.parents {
                if frontier.heads.contains(id) {
                    heads = heads.set(Domain::Heads, *id, None);
                }
            }
        }
        heads = heads.set(Domain::Heads, statement.id, Some(statement.id));
        let targets = self.commitment.set(
            Domain::Targets,
            statement.target,
            Some(heads.digest(Domain::Heads)),
        );
        Ok(Some(Change {
            graph: self,
            statement,
            heads,
            targets,
        }))
    }

    /// For already committed evidence. Use `prepare` to check sealed
    /// effects against both roots before committing a journal transition.
    pub fn record(&mut self, statement: Statement) -> Result<bool, Error> {
        let Some(change) = self.prepare(statement)? else {
            return Ok(false);
        };
        change.commit();
        Ok(true)
    }

    fn parents(&self, target: &Id) -> (Vec<Id>, Option<bool>) {
        let mut heads = self.heads(target).copied();
        let parents: Vec<_> = heads.by_ref().take(MAX_PARENTS).collect();
        let join = heads
            .next()
            .map(|_| parents.iter().any(|id| self.history[id].blocked));
        (parents, join)
    }

    /// The shell supplies a fresh OS nonce per statement and serializes
    /// rechecking the confirmed frontier through the local commit.
    pub fn sign(
        &self,
        roster: &Roster,
        local: &PublicKey,
        key: &SigningKey,
        target: Id,
        blocked: bool,
        nonce: [u8; 16],
    ) -> Result<Step, Error> {
        let grant = roster.active(local).ok_or(Error::Unauthorized)?;
        if roster.requires_update()
            || roster.pin().genesis != self.scope.genesis
            || roster.stable_account(&grant.account) != Some(self.scope.owner)
            || grant.signing_key != public(key)
            || target == self.scope.owner
        {
            return Err(Error::Unauthorized);
        }
        let (parents, join) = self.parents(&target);
        let wire = signed::sign(
            KIND,
            &[
                Bytes(roster.network().to_vec()),
                Bytes(self.scope.genesis.to_vec()),
                Bytes(self.scope.owner.to_vec()),
                Bytes(grant.account.to_vec()),
                Bytes(grant.membership.to_vec()),
                Bytes(grant.device.to_vec()),
                Bytes(target.to_vec()),
                Bool(join.unwrap_or(blocked)),
                Bytes(nonce.to_vec()),
                Array(parents.iter().map(|id| Bytes(id.to_vec())).collect()),
                Array(vec![]),
                Map(vec![]),
            ],
            &[key],
        )?;
        let statement = self.restore(roster, grant.account, grant.device, &wire)?;
        Ok(if join.is_some() {
            Step::Join(statement)
        } else {
            Step::Decision(statement)
        })
    }

    /// Direct peer authoring. A relay of another writer's evidence needs
    /// separate authenticated adoption, not just a valid old signature.
    pub fn receive(
        &self,
        roster: &Roster,
        local: &PublicKey,
        source: &PublicKey,
        wire: &[u8],
    ) -> Result<Statement, Error> {
        let author = roster.active(source).ok_or(Error::Unauthorized)?;
        let reader = roster.active(local).ok_or(Error::Unauthorized)?;
        if local == source
            || roster.requires_update()
            || roster.stable_account(&reader.account) != Some(self.scope.owner)
            || roster.stable_account(&author.account) != Some(self.scope.owner)
        {
            return Err(Error::Unauthorized);
        }
        let statement = self.restore(roster, author.account, author.device, wire)?;
        if !statement.matches_writer(&author) {
            return Err(Error::Unauthorized);
        }
        Ok(statement)
    }

    /// For local replay or a candidate awaiting verified adoption.
    /// A historical signature does not confer live authority.
    pub fn restore(
        &self,
        roster: &Roster,
        revision: Id,
        device: Id,
        wire: &[u8],
    ) -> Result<Statement, Error> {
        if wire.len() > MAX_WIRE || roster.pin().genesis != self.scope.genesis {
            return Err(Error::InvalidProof);
        }
        let member = roster.members.get(&revision).ok_or(Error::Unauthorized)?;
        let cert = member.devices.get(&device).ok_or(Error::Unauthorized)?;
        let record = signed::verify(wire, &[cert.signing_key], &[])?;
        let [
            Bytes(network),
            Bytes(genesis),
            Bytes(owner),
            Bytes(account),
            Bytes(admission),
            Bytes(writer),
            Bytes(target),
            Bool(blocked),
            Bytes(nonce),
            Array(parents),
            _,
            _,
        ] = record.fields().ok_or(Error::Unsupported)?
        else {
            return Err(Error::InvalidProof);
        };
        let id = |bytes: &[u8]| bytes.try_into().map_err(|_| Error::InvalidProof);
        let target: Id = id(target)?;
        if record.kind() != KIND
            || network.as_slice() != roster.network()
            || genesis.as_slice() != self.scope.genesis
            || owner.as_slice() != self.scope.owner
            || member.stable != self.scope.owner
            || target == self.scope.owner
            || account.as_slice() != revision
            || writer.as_slice() != device
            || !cert.paths(member).any(|(id, _)| id == admission.as_slice())
            || nonce.len() != 16
            || parents.len() > MAX_PARENTS
        {
            return Err(Error::InvalidProof);
        }
        let parents = parents
            .iter()
            .map(|parent| match parent {
                Bytes(bytes) => id(bytes),
                _ => Err(Error::InvalidProof),
            })
            .collect::<Result<Vec<Id>, _>>()?;
        if !parents.is_sorted_by(|a, b| a < b) {
            return Err(Error::InvalidProof);
        }
        Ok(Statement {
            scope: self.scope,
            revision,
            membership: id(admission)?,
            device,
            target,
            blocked: *blocked,
            parents,
            id: record.id(),
            wire: wire.to_vec().into(),
        })
    }
}
