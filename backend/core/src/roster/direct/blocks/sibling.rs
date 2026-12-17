//! A current sibling can attest to a complete private graph, including
//! retired ancestors. A signed claim alone never admits a partial graph.
use super::*;
use crate::{history::PostGrant, roster::MAX_SET_IDS};
use signed::Value::{Text, Unsigned};

pub const PAGE: usize = 128;
pub const MAX_BYTES: usize = 64 * 1024 * 1024;
const KIND: &str = "directBlockView";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    Baseline,
    Legacy,
    Partial,
}

impl Coverage {
    fn name(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Legacy => "legacy",
            Self::Partial => "partial",
        }
    }
}

#[derive(PartialEq, Eq)]
struct Pair {
    scope: Scope,
    writer: PostGrant,
    reader: PostGrant,
    source: PublicKey,
    destination: PublicKey,
}

impl Pair {
    fn current(
        roster: &Roster,
        scope: Scope,
        source: PublicKey,
        destination: PublicKey,
    ) -> Result<Self, Error> {
        let grant = |endpoint| {
            roster
                .active(endpoint)
                .filter(|g| roster.stable_account(&g.account) == Some(scope.owner))
                .ok_or(Error::Unauthorized)
        };
        if roster.requires_update()
            || scope.genesis != roster.pin().genesis
            || source == destination
        {
            return Err(Error::Unauthorized);
        }
        let writer = grant(&source)?;
        let reader = grant(&destination)?;
        if writer.device == reader.device {
            return Err(Error::Unauthorized);
        }
        Ok(Self {
            scope,
            writer,
            reader,
            source,
            destination,
        })
    }

    fn check(&self, roster: &Roster) -> Result<(), Error> {
        if Self::current(roster, self.scope, self.source, self.destination)? != *self {
            return Err(Error::Stale);
        }
        Ok(())
    }
}

pub struct View {
    pair: Pair,
    root: Id,
    count: usize,
    coverage: Coverage,
    id: Id,
    wire: Wire,
}

impl Blocks {
    pub fn fits_exchange(&self) -> bool {
        self.order.len() <= MAX_SET_IDS && self.wire_bytes <= MAX_BYTES
    }

    pub fn freeze(
        &self,
        roster: &Roster,
        source: PublicKey,
        destination: PublicKey,
        key: &SigningKey,
        challenge: Id,
        coverage: Coverage,
    ) -> Result<View, Error> {
        let pair = Pair::current(roster, self.scope, source, destination)?;
        if pair.writer.signing_key != public(key) || !self.fits_exchange() {
            return Err(Error::Unauthorized);
        }
        let wire = signed::sign(
            KIND,
            &[
                Bytes(roster.network().to_vec()),
                Bytes(self.scope.genesis.to_vec()),
                Bytes(self.scope.owner.to_vec()),
                Bytes(pair.writer.account.to_vec()),
                Bytes(pair.writer.membership.to_vec()),
                Bytes(pair.writer.device.to_vec()),
                Bytes(pair.reader.device.to_vec()),
                Bytes(challenge.to_vec()),
                Bytes(self.root().to_vec()),
                Unsigned(
                    self.order
                        .len()
                        .try_into()
                        .map_err(|_| Error::InvalidProof)?,
                ),
                Text(coverage.name().into()),
                Array(vec![]),
                Map(vec![]),
            ],
            &[key],
        )?;
        self.verify_view(roster, source, destination, challenge, &wire)
    }

    /// Both endpoints and the outstanding challenge come from the local
    /// connection, never from the claim. Keep the exact bytes for staging.
    pub fn verify_view(
        &self,
        roster: &Roster,
        source: PublicKey,
        destination: PublicKey,
        challenge: Id,
        wire: &[u8],
    ) -> Result<View, Error> {
        let pair = Pair::current(roster, self.scope, source, destination)?;
        self.parse_view(roster, pair, Some(challenge), wire)
    }

    fn parse_view(
        &self,
        roster: &Roster,
        pair: Pair,
        challenge: Option<Id>,
        wire: &[u8],
    ) -> Result<View, Error> {
        if wire.len() > MAX_WIRE {
            return Err(Error::InvalidProof);
        }
        let record = signed::verify(wire, &[pair.writer.signing_key], &[])?;
        let [
            Bytes(network),
            Bytes(genesis),
            Bytes(owner),
            Bytes(account),
            Bytes(admission),
            Bytes(writer),
            Bytes(reader),
            Bytes(nonce),
            Bytes(root),
            Unsigned(count),
            Text(kind),
            _,
            _,
        ] = record.fields().ok_or(Error::Unsupported)?
        else {
            return Err(Error::InvalidProof);
        };
        let count = usize::try_from(*count).map_err(|_| Error::InvalidProof)?;
        if record.kind() != KIND
            || network.as_slice() != roster.network()
            || genesis.as_slice() != self.scope.genesis
            || owner.as_slice() != self.scope.owner
            || account.as_slice() != pair.writer.account
            || admission.as_slice() != pair.writer.membership
            || writer.as_slice() != pair.writer.device
            || reader.as_slice() != pair.reader.device
            || nonce.len() != 32
            || challenge.is_some_and(|value| nonce.as_slice() != value)
            || count > MAX_SET_IDS
        {
            return Err(Error::InvalidProof);
        }
        let coverage = [Coverage::Baseline, Coverage::Legacy, Coverage::Partial]
            .into_iter()
            .find(|coverage| coverage.name() == kind)
            .ok_or(Error::Unsupported)?;
        Ok(View {
            pair,
            root: root
                .as_slice()
                .try_into()
                .map_err(|_| Error::InvalidProof)?,
            count,
            coverage,
            id: record.id(),
            wire: wire.to_vec().into(),
        })
    }

    /// Only for an already admitted view in the authenticated local
    /// journal. Historical paths cannot be converted to a new Adoption.
    pub fn replay_view(
        &self,
        roster: &Roster,
        local: PublicKey,
        grants: [[Id; 3]; 2],
        wire: &[u8],
    ) -> Result<Replay, Error> {
        let historical = |[account, membership, device]: [Id; 3]| {
            let member = roster.members.get(&account).ok_or(Error::Unauthorized)?;
            let cert = member.devices.get(&device).ok_or(Error::Unauthorized)?;
            if member.stable != self.scope.owner
                || !cert.paths(member).any(|(id, _)| id == membership)
            {
                return Err(Error::Unauthorized);
            }
            Ok((member.grant(membership, device), cert.endpoint))
        };
        let (writer, source) = historical(grants[0])?;
        let (reader, destination) = historical(grants[1])?;
        if destination != local
            || source == destination
            || writer.device == reader.device
            || roster.pin().genesis != self.scope.genesis
        {
            return Err(Error::Unauthorized);
        }
        let pair = Pair {
            scope: self.scope,
            writer,
            reader,
            source,
            destination,
        };
        Ok(Replay(
            self.parse_view(roster, pair, None, wire)?.candidate(),
        ))
    }
}

impl View {
    pub fn id(&self) -> Id {
        self.id
    }

    pub fn wire(&self) -> &[u8] {
        &self.wire
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn grants(&self) -> [[Id; 3]; 2] {
        [&self.pair.writer, &self.pair.reader].map(|g| [g.account, g.membership, g.device])
    }

    pub fn page<'a>(
        &self,
        roster: &Roster,
        graph: &'a Blocks,
        offset: usize,
    ) -> Result<&'a [Id], Error> {
        self.pair.check(roster)?;
        if graph.scope != self.pair.scope || offset > self.count {
            return Err(Error::InvalidProof);
        }
        graph
            .order
            .get(offset..self.count.min(offset + PAGE))
            .ok_or(Error::Stale)
    }

    /// A match also proves every ancestor is present: the graph cannot
    /// ever contain a head without the exact parents it names.
    pub fn matches(&self, roster: &Roster, graph: &Blocks) -> Result<Option<Coverage>, Error> {
        self.pair.check(roster)?;
        Ok(self.coverage_of(graph))
    }

    fn coverage_of(&self, graph: &Blocks) -> Option<Coverage> {
        (self.pair.scope == graph.scope
            && self.count == graph.order.len()
            && graph.fits_exchange()
            && self.root == graph.root())
        .then_some(self.coverage)
    }

    pub fn candidate(self) -> Candidate {
        let scope = self.pair.scope;
        Candidate {
            view: self,
            graph: Blocks::new(scope.genesis, scope.owner),
        }
    }
}

/// No public access to partially reconstructed decisions. Both cached
/// and newly authenticated statements must satisfy the same inventory.
pub struct Candidate {
    view: View,
    graph: Blocks,
}

impl Candidate {
    pub fn push(
        mut self,
        roster: &Roster,
        offset: usize,
        expected: Id,
        statement: Statement,
    ) -> Result<Self, Error> {
        self.view.pair.check(roster)?;
        if offset != self.graph.order.len() || expected != statement.id {
            return Err(Error::InvalidProof);
        }
        self.add(statement)?;
        Ok(self)
    }

    fn add(&mut self, statement: Statement) -> Result<(), Error> {
        if self.graph.order.len() >= self.view.count
            || self.graph.wire_bytes.saturating_add(statement.wire.len()) > MAX_BYTES
            || !self.graph.record(statement)?
        {
            return Err(Error::InvalidProof);
        }
        Ok(())
    }

    pub fn finish(self, roster: &Roster) -> Result<Adoption, Error> {
        self.view
            .matches(roster, &self.graph)?
            .ok_or(Error::InvalidProof)?;
        Ok(Adoption {
            view: self.view,
            graph: self.graph,
        })
    }
}

/// Check the exact signed closure, including statements reused from the
/// reader's local history. Never infer coverage from the merged root.
pub struct Replay(Candidate);

impl Replay {
    pub fn push(&mut self, graph: &Blocks, id: Id) -> Result<(), Error> {
        self.0
            .add(graph.get(&id).ok_or(Error::MissingParent)?.clone())
    }

    pub fn finish(self, view: Id) -> Result<Coverage, Error> {
        if self.0.view.id != view {
            return Err(Error::InvalidProof);
        }
        self.0
            .view
            .coverage_of(&self.0.graph)
            .ok_or(Error::InvalidProof)
    }
}

pub struct Adoption {
    view: View,
    graph: Blocks,
}

impl Adoption {
    pub fn view(&self) -> &View {
        &self.view
    }

    pub fn evidence(
        &self,
        roster: &Roster,
    ) -> Result<(Coverage, impl Iterator<Item = &Statement>), Error> {
        self.view.pair.check(roster)?;
        Ok((
            self.view.coverage,
            self.graph.order.iter().map(|id| &self.graph.history[id]),
        ))
    }

    /// Union against the graph at publication time, not the graph the
    /// reader had when issuing the challenge. Pin both grants and the
    /// local graph until the caller commits or abandons this write.
    pub fn stage<'a>(
        self,
        roster: &'a Roster,
        source: PublicKey,
        destination: PublicKey,
        local: &'a mut Blocks,
    ) -> Result<Merge<'a>, Error> {
        if self.view.pair != Pair::current(roster, local.scope, source, destination)? {
            return Err(Error::Stale);
        }
        let mut targets = local.commitment.clone();
        let mut heads = BTreeMap::new();
        let mut changes = vec![];
        let Blocks {
            order, mut history, ..
        } = self.graph;
        for &id in &order {
            if local.history.contains_key(&id) {
                continue;
            }
            // Candidate already proved every dependency in this order.
            // A concurrent local successor may have removed a parent;
            // deleting an absent leaf is a no-op in the commitment.
            let statement = history.remove(&id).expect("verified inventory");
            let target = statement.target;
            let frontier = heads.entry(target).or_insert_with(|| {
                local
                    .targets
                    .get(&target)
                    .map(|f| f.commitment.clone())
                    .unwrap_or_default()
            });
            for &parent in &statement.parents {
                *frontier = frontier.set(Domain::Heads, parent, None);
            }
            *frontier = frontier.set(Domain::Heads, id, Some(id));
            let before = targets.digest(Domain::Targets);
            targets = targets.set(
                Domain::Targets,
                target,
                Some(frontier.digest(Domain::Heads)),
            );
            changes.push((statement, before, targets.digest(Domain::Targets)));
        }
        Ok(Merge {
            local,
            view: self.view,
            order,
            changes,
            heads,
            targets,
        })
    }
}

/// Prepared private effects. Only the final commitments of touched
/// targets survive staging. Dropping the guard publishes nothing.
pub struct Merge<'a> {
    local: &'a mut Blocks,
    view: View,
    order: Vec<Id>,
    changes: Vec<(Statement, Id, Id)>,
    heads: BTreeMap<Id, Tree>,
    targets: Tree,
}

impl Merge<'_> {
    pub fn coverage(&self) -> Coverage {
        self.view.coverage
    }

    pub fn view(&self) -> &View {
        &self.view
    }

    pub fn changes(&self) -> &[(Statement, Id, Id)] {
        &self.changes
    }

    pub fn inventory(&self) -> &[Id] {
        &self.order
    }

    /// Return final policy only, never a transient unblock within a batch.
    pub fn commit(self) -> BTreeMap<Id, bool> {
        for (statement, _, _) in self.changes {
            self.local.insert(statement);
        }
        self.local.commitment = self.targets;
        self.heads
            .into_iter()
            .map(|(target, commitment)| {
                let frontier = self
                    .local
                    .targets
                    .get_mut(&target)
                    .expect("committed target");
                frontier.commitment = commitment;
                (target, frontier.blocks != 0)
            })
            .collect()
    }
}
