//! Each full connection owns its challenges, frozen writer and partial
//! reader. No transport task has access to the installation signing key.
use super::*;
use lalia::network_sync::{
    BlockResult,
    blocks::{Request, Response, Step as Operation},
};
use lalia_core::history::PostGrant;
use lalia_core::roster::direct::blocks::sibling::{Candidate, Coverage, PAGE, View};
use std::collections::VecDeque;

#[cfg(test)]
#[path = "exchange_tests.rs"]
mod tests;

#[derive(Default)]
pub(in crate::network) struct Exchange {
    stopped: bool,
    outgoing: Option<Box<Sending>>,
    challenge: Option<Id>,
    incoming: Option<Box<Receiving>>,
    offered: Option<Box<recovery::Returned>>,
    matched: Option<Id>,
    receipt: Option<(Id, Coverage)>,
    received: bool,
    missing: Vec<Id>,
    sending_problem: Option<&'static str>,
    receiving_problem: Option<&'static str>,
}

struct Sending {
    view: View,
    next: usize,
    through: usize,
    finished: bool,
}

struct Receiving {
    challenge: Id,
    view: Id,
    count: usize,
    offset: usize,
    page: VecDeque<Id>,
    candidate: Option<Candidate>,
}

const HISTORY: &str = "Partial — block history exceeds the sync limit.";
const QUOTA: &str = "Partial — not enough space to stage block history.";
const UPGRADE: &str = "Another device needs an update to sync blocks.";

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Checking,
    Unavailable,
    Unsupported,
    Incomplete,
}

impl Sending {
    fn next(&mut self, roster: &Roster, graph: &Blocks, response: Response) -> Option<Request> {
        let id = self.view.id();
        match response {
            Response::Page(view, offset)
                if view == id && offset == self.through && !self.finished =>
            {
                let ids = self.view.page(roster, graph, offset).ok()?;
                if ids.is_empty() {
                    self.finished = true;
                    return Some(Request::Finish(id));
                }
                self.next = offset;
                self.through += ids.len();
                Some(Request::Page(id, offset, ids.to_vec()))
            }
            Response::Want(view, offset)
                if view == id && (self.next..self.through).contains(&offset) =>
            {
                let key = self.view.page(roster, graph, offset).ok()?.first()?;
                let statement = graph.get(key)?;
                let (revision, device) = statement.signer();
                self.next = offset + 1;
                Some(Request::Statement(
                    id,
                    offset,
                    revision,
                    device,
                    statement.wire().to_vec().into(),
                ))
            }
            _ => None,
        }
    }
}

impl Receiving {
    fn push(&mut self, roster: &Roster, statement: Statement) -> Option<()> {
        let expected = self.page.pop_front()?;
        let candidate = self.candidate.take()?;
        self.candidate = Some(
            candidate
                .push(roster, self.offset, expected, statement)
                .ok()?,
        );
        self.offset += 1;
        Some(())
    }

    fn advance(&mut self, roster: &Roster, graph: &Blocks) -> Option<Response> {
        while let Some(id) = self.page.front() {
            let Some(statement) = graph.get(id) else {
                return Some(Response::Want(self.view, self.offset));
            };
            self.push(roster, statement.clone())?;
        }
        Some(Response::Page(self.view, self.offset))
    }
}

impl Exchange {
    fn wait(&self) -> Option<Id> {
        let challenge = self
            .challenge
            .or_else(|| self.incoming.as_ref().map(|p| p.challenge))?;
        Some(blake3::derive_key("lalia local block wait", &challenge))
    }

    // Availability is connection-local. In particular, a fresh incoming
    // pass overrides an earlier refusal in the other direction.
    fn source(&self) -> Source {
        if self.stopped {
            Source::Unavailable
        } else if self.challenge.is_some() || self.incoming.is_some() {
            Source::Checking
        } else if self.received || self.receiving_problem.is_some() {
            Source::Incomplete
        } else if self.sending_problem == Some(UPGRADE) {
            Source::Unsupported
        } else {
            // Neither a live link nor our own outgoing pass guarantees
            // that the sibling will initiate a pass in this direction.
            Source::Unavailable
        }
    }

    pub(super) fn returning(&self, root: Id) -> Option<&recovery::Returned> {
        self.offered
            .as_deref()
            .filter(|_| self.received && self.matched == Some(root))
    }

    fn status(&self) -> (Option<(Id, Coverage)>, Option<&'static str>) {
        // A receipt only covers our outgoing graph. An interrupted
        // incoming pass may already have learned a new restriction.
        (
            self.receipt.filter(|_| self.received),
            self.receiving_problem.or(self.sending_problem),
        )
    }

    fn send(
        &mut self,
        peer: &mut Session<'_>,
        source: EndpointId,
        response: Option<Response>,
    ) -> Result<Option<Request>> {
        let Some(response) = response else {
            self.outgoing = None;
            self.missing.clear();
            return Ok(Some(Request::Probe));
        };
        if let Some(public) = self.missing.pop() {
            let Response::History(wrapped) = response else {
                self.missing.clear();
                return Ok(None);
            };
            if let Some(wrapped) = wrapped {
                peer.receive_history_key(source, public, &wrapped);
            }
            return Ok(self.missing.last().copied().map(Request::History));
        }
        match response {
            Response::Challenge(challenge) if self.outgoing.is_none() => {
                if self.sending_problem == Some(UPGRADE) {
                    self.sending_problem = None;
                }
                peer.block_writer().migrate_blocks()?;
                let ledger = peer.direct.ledger.as_ref().unwrap();
                let graph = &ledger.graph;
                if !graph.fits_exchange() {
                    self.sending_problem = Some(HISTORY);
                    return Ok(Some(Request::Limit));
                }
                let Ok(view) = graph.freeze(
                    &peer.directory.roster,
                    *peer.local.as_bytes(),
                    *source.as_bytes(),
                    &peer.key,
                    challenge,
                    ledger.coverage(),
                ) else {
                    return Ok(None);
                };
                let request = Request::View(view.wire().to_vec().into());
                self.outgoing = Some(Box::new(Sending {
                    view,
                    next: 0,
                    through: 0,
                    finished: false,
                }));
                return Ok(Some(request));
            }
            Response::Unsupported => self.sending_problem = Some(UPGRADE),
            Response::HistoryLimit => self.sending_problem = Some(HISTORY),
            Response::StagingLimit => self.sending_problem = Some(QUOTA),
            Response::Committed(id) => {
                if let Some(pass) = &self.outgoing
                    && pass.view.id() == id
                    && (pass.through == 0 || pass.finished)
                    && let Some(ledger) = &peer.direct.ledger
                    && let Ok(Some(coverage)) =
                        pass.view.matches(&peer.directory.roster, &ledger.graph)
                    && coverage == ledger.coverage()
                {
                    self.receipt = Some((ledger.graph.root(), coverage));
                    self.sending_problem = None;
                    self.missing = peer.missing_history_keys(source);
                }
            }
            response => {
                if let Some(pass) = &mut self.outgoing
                    && let Some(ledger) = &peer.direct.ledger
                    && let Some(request) =
                        pass.next(&peer.directory.roster, &ledger.graph, response)
                {
                    return Ok(Some(request));
                }
            }
        }
        self.outgoing = None;
        Ok(self.missing.last().copied().map(Request::History))
    }

    fn receive(
        &mut self,
        peer: &mut Session<'_>,
        source: EndpointId,
        request: Request,
    ) -> Result<Response> {
        if self.stopped {
            return Ok(Response::Deferred);
        }
        let roster = &peer.directory.roster;
        match request {
            Request::History(public) if self.received => {
                return Ok(Response::History(peer.wrap_history_key(source, public)));
            }
            Request::Probe => {
                self.receiving_problem = None;
                if self.sending_problem == Some(UPGRADE) {
                    self.sending_problem = None;
                }
                self.received = false;
                self.offered = None;
                self.matched = None;
                self.incoming = None;
                peer.release_pass(source, false);
                let mut challenge = [0; 32];
                seal::random(&mut challenge)?;
                self.challenge = Some(challenge);
                return Ok(Response::Challenge(challenge));
            }
            Request::Limit if self.challenge.take().is_some() => {
                self.receiving_problem = Some(HISTORY);
                return Ok(Response::HistoryLimit);
            }
            Request::View(wire) => {
                let Some(challenge) = self.challenge.take() else {
                    return Ok(Response::Deferred);
                };
                peer.block_writer().migrate_blocks()?;
                let roster = &peer.directory.roster;
                let ledger = peer.direct.ledger.as_ref().unwrap();
                let graph = &ledger.graph;
                let Ok(view) = graph.verify_view(
                    roster,
                    *source.as_bytes(),
                    *peer.local.as_bytes(),
                    challenge,
                    &wire,
                ) else {
                    return Ok(Response::Deferred);
                };
                let id = view.id();
                if ledger.coverage() == Coverage::Partial {
                    self.offered = Some(Box::new(recovery::Returned {
                        source: *source.as_bytes(),
                        challenge,
                        view: id,
                        wire,
                    }));
                }
                // A stronger attestation needs its own sealed import.
                // Rebuild from known IDs even when no bytes are missing.
                if let Ok(Some(coverage)) = view.matches(roster, graph)
                    && !ledger.sources.advances(view.grants()[0][2], coverage)
                {
                    return Ok(Response::Committed(id));
                }
                self.incoming = Some(Box::new(Receiving {
                    challenge,
                    view: id,
                    count: view.count(),
                    offset: 0,
                    page: VecDeque::new(),
                    candidate: Some(view.candidate()),
                }));
                return Ok(Response::Page(id, 0));
            }
            _ => {}
        }
        let Some(mut pass) = self.incoming.take() else {
            return Ok(Response::Deferred);
        };
        let graph = &peer.direct.ledger.as_ref().unwrap().graph;
        match request {
            Request::Page(view, offset, page)
                if view == pass.view
                    && offset == pass.offset
                    && pass.page.is_empty()
                    && !page.is_empty()
                    && page.len() == PAGE.min(pass.count - offset) =>
            {
                pass.page = page.into();
            }
            Request::Statement(view, offset, revision, device, wire)
                if view == pass.view && offset == pass.offset && !pass.page.is_empty() =>
            {
                let Ok(statement) = graph.restore(roster, revision, device, &wire) else {
                    return Ok(Response::Deferred);
                };
                let Some(grant) = roster.active(source.as_bytes()) else {
                    return Ok(Response::Deferred);
                };
                let target = statement.target();
                let positive = statement.blocked() && statement.matches_writer(&grant);
                let new = graph.get(&statement.id()).is_none();
                if pass.push(roster, statement).is_none() {
                    return Ok(Response::Deferred);
                }
                if new {
                    peer.direct
                        .gates
                        .add(&peer.direct.blocked, source, grant, target, positive);
                }
            }
            Request::Finish(view)
                if view == pass.view && pass.page.is_empty() && pass.offset == pass.count =>
            {
                let Ok(adoption) = pass.candidate.unwrap().finish(roster) else {
                    return Ok(Response::Deferred);
                };
                return Ok(match peer.adopt_blocks(source, true, adoption)?.0 {
                    BlockResult::Committed(id) => Response::Committed(id),
                    BlockResult::Unavailable => Response::Deferred,
                    BlockResult::StagingLimit => {
                        self.receiving_problem = Some(QUOTA);
                        Response::StagingLimit
                    }
                });
            }
            _ => return Ok(Response::Deferred),
        }
        let graph = &peer.direct.ledger.as_ref().unwrap().graph;
        let Some(response) = pass.advance(roster, graph) else {
            return Ok(Response::Deferred);
        };
        self.incoming = Some(pass);
        Ok(response)
    }
}

struct Gate {
    grant: PostGrant,
    targets: BTreeMap<Id, bool>,
}

/// Temporary restrictions are not a durable decision. In particular
/// they cannot satisfy migration or produce a courier custody record.
#[derive(Default)]
pub(in super::super) struct Gates {
    passes: BTreeMap<EndpointId, Gate>,
    fenced: BTreeSet<Id>,
    effective: Option<BTreeSet<Id>>,
}

impl Gates {
    pub(super) fn pending(&self) -> bool {
        !self.passes.is_empty()
    }

    pub(super) fn replace_fences(&mut self, durable: &BTreeSet<Id>, fenced: BTreeSet<Id>) {
        self.fenced = fenced;
        self.effective = Some(
            durable
                .iter()
                .chain(&self.fenced)
                .chain(self.passes.values().flat_map(|gate| gate.targets.keys()))
                .copied()
                .collect(),
        );
    }

    pub(super) fn resolve(&mut self, target: &Id) {
        self.fenced.remove(target);
    }

    pub(in super::super) fn fenced(&self, target: &Id) -> bool {
        self.fenced.contains(target)
    }

    pub(in super::super) fn contains(&self, target: &Id) -> bool {
        self.passes
            .values()
            .any(|gate| gate.targets.contains_key(target))
    }

    pub(in super::super) fn refresh(&mut self, target: Id, blocked: bool) {
        let restricted = blocked || self.contains(&target) || self.fenced(&target);
        if let Some(effective) = &mut self.effective {
            if restricted {
                effective.insert(target);
            } else {
                effective.remove(&target);
            }
        }
    }

    fn add(
        &mut self,
        durable: &BTreeSet<Id>,
        source: EndpointId,
        grant: PostGrant,
        target: Id,
        positive: bool,
    ) {
        let gate = self.passes.entry(source).or_insert_with(|| Gate {
            grant,
            targets: BTreeMap::new(),
        });
        *gate.targets.entry(target).or_default() |= positive;
        self.effective
            .get_or_insert_with(|| durable.clone())
            .insert(target);
    }
}

impl Messages {
    pub(in super::super) fn restricted(&self) -> &BTreeSet<Id> {
        self.gates.effective.as_ref().unwrap_or(&self.blocked)
    }
}

impl Session<'_> {
    pub(in crate::network) fn release_pass(&mut self, source: EndpointId, complete: bool) {
        let gates = &mut self.direct.gates;
        let Some(gate) = gates.passes.get_mut(&source) else {
            return;
        };
        let retain = !complete && self.directory.local_grant(source).as_ref() == Some(&gate.grant);
        let mut removed = vec![];
        gate.targets.retain(|id, positive| {
            if retain && *positive {
                return true;
            }
            removed.push(*id);
            false
        });
        if gate.targets.is_empty() {
            gates.passes.remove(&source);
        }
        for target in removed {
            if !self.direct.blocked.contains(&target) && !gates.contains(&target) {
                gates.refresh(target, false);
                if let Some(thread) = self.direct.threads.get(&target) {
                    thread.capacity.send_replace(());
                }
                self.history.feed.wake_direct(true);
                self.history.feed.wake_couriers(true);
            }
        }
        if gates.passes.is_empty() && gates.fenced.is_empty() {
            gates.effective = None;
        }
    }

    pub(in crate::network) fn recheck_passes(&mut self) {
        for link in self.links.values_mut() {
            link.blocks = Exchange {
                stopped: link.blocks.stopped,
                ..Exchange::default()
            };
        }
        for source in self.direct.gates.passes.keys().copied().collect::<Vec<_>>() {
            self.release_pass(source, false);
        }
    }

    fn sibling(&self, source: EndpointId) -> bool {
        let Ok(local) = self.directory.check_local(self.local, &self.key) else {
            return false;
        };
        let Some(remote) = self.directory.local_grant(source) else {
            return false;
        };
        source != self.local
            && local.device != remote.device
            && self
                .directory
                .roster
                .same_account(&local.account, &remote.account)
    }

    pub(in super::super) fn exchange_blocks(
        &mut self,
        source: EndpointId,
        eligible: bool,
        step: Operation,
    ) -> Result<bool> {
        if !eligible || !self.sibling(source) {
            return Ok(false);
        }
        let Some(link) = self.links.get_mut(&source) else {
            return Ok(false);
        };
        let mut pass = std::mem::take(&mut link.blocks);
        // A step can add or release inspections for this source only.
        // Even an already fenced account changes its Unblock action.
        let status = |peer: &Self, pass: &Exchange| {
            (
                pass.status(),
                pass.source(),
                pass.wait(),
                pass.matched,
                peer.direct
                    .gates
                    .passes
                    .get(&source)
                    .map(|gate| gate.targets.len()),
                peer.general.as_ref().map(general::Chat::missing_keys),
            )
        };
        let before = status(self, &pass);
        let mut committed = false;
        match step {
            Operation::Write(response, tx) => {
                let _ = tx.send(pass.send(self, source, response)?);
            }
            Operation::Read(request, tx) => {
                let restricted = self.direct.restricted().len();
                let response = pass.receive(self, source, request)?;
                if self.direct.restricted().len() > restricted {
                    self.suspend_private_files();
                }
                committed = matches!(response, Response::Committed(_));
                if committed {
                    self.block_writer().promote_blocks()?;
                    if let Some(proof) = pass.offered.as_deref()
                        && let Some(ledger) = &self.direct.ledger
                        && ledger.matches_return(&self.directory.roster, self.local, proof)
                    {
                        pass.matched = Some(ledger.graph.root());
                    }
                    pass.received = true;
                    pass.receiving_problem = None;
                }
                if committed
                    || matches!(
                        response,
                        Response::Deferred | Response::HistoryLimit | Response::StagingLimit
                    )
                {
                    pass.incoming = None;
                    pass.challenge = None;
                    self.release_pass(source, committed);
                }
                let _ = tx.send(Some(response));
            }
            Operation::Abandon => {
                pass.incoming = None;
                pass.challenge = None;
                self.release_pass(source, false);
            }
        }
        let after = status(self, &pass);
        self.links.get_mut(&source).unwrap().blocks = pass;
        Ok(committed || before != after)
    }

    fn block_sources(&self, owner: Id) -> impl Iterator<Item = (Id, Option<&Exchange>)> + '_ {
        self.directory
            .roster
            .active_endpoints()
            .filter_map(move |(account, endpoint)| {
                if account != owner || endpoint == *self.local.as_bytes() {
                    return None;
                }
                let source = EndpointId::from_bytes(&endpoint)
                    .ok()
                    .and_then(|id| self.links.get(&id))
                    .filter(|link| {
                        link.connection.close_reason().is_none()
                            && link.connection.alpn() == transport::ALPN
                    })
                    .map(|link| &link.blocks);
                Some((endpoint, source))
            })
    }

    pub(super) fn checking_source(&self, owner: Id) -> bool {
        self.block_sources(owner)
            .any(|(_, pass)| pass.is_some_and(|p| p.source() == Source::Checking))
    }

    pub(in crate::network) fn stop_block_wait(&mut self, command: Value) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Stop {
            #[serde(rename = "op")]
            _op: String,
            #[serde(rename = "seq")]
            _seq: Option<u64>,
            endpoint: String,
            wait: String,
        }
        let Stop { endpoint, wait, .. } = serde_json::from_value(command)?;
        if !self.direct.checking || !self.direct.blocks_known() || self.read_only().is_some() {
            return Err(STALE.into());
        }
        let owner = self.direct.ledger.as_ref().ok_or(STALE)?.owner;
        let source = self
            .block_sources(owner)
            .find_map(|(id, pass)| {
                if hex::encode(id) != endpoint || hex::encode(pass?.wait()?) != wait {
                    return None;
                }
                EndpointId::from_bytes(&id).ok()
            })
            .filter(|&id| self.sibling(id))
            .ok_or(STALE)?;
        let pass = &mut self.links.get_mut(&source).ok_or(STALE)?.blocks;
        pass.stopped = true;
        pass.challenge = None;
        pass.incoming = None;
        pass.offered = None;
        // A partial import may already have verified a positive block.
        self.release_pass(source, false);
        Ok(())
    }

    pub(in crate::network) fn block_status(&self, snapshot: &mut Value) {
        if !self.direct.blocks_known() {
            return;
        }
        let roster = &self.directory.roster;
        let Some(local) = self.directory.local_grant(self.local) else {
            return;
        };
        let Some(owner) = roster.stable_account(&local.account) else {
            return;
        };
        if let Some(ledger) = &self.direct.ledger {
            self.show_return(snapshot);
            snapshot["block_review"] = self.block_review().into();
            if let recovery::Fences::Except(_) = ledger.fences {
                snapshot["block_recovery"] = "partial".into();
            }
            let fenced: Vec<_> = self
                .direct
                .gates
                .fenced
                .difference(&self.direct.blocked)
                .map(hex::encode)
                .collect();
            if !fenced.is_empty() {
                snapshot["blocked_after_reset"] = json!(fenced);
            }
            snapshot["block_coverage"] = match ledger.coverage() {
                Coverage::Partial => "partial",
                Coverage::Legacy => "legacy",
                Coverage::Baseline => "baseline",
            }
            .into();
        }
        let mut pending = false;
        let mut paired = false;
        let mut warning = None;
        let mut sources = BTreeMap::new();
        let mut waits = BTreeMap::new();
        for (endpoint, pass) in self.block_sources(owner) {
            if self.direct.checking {
                sources.insert(
                    hex::encode(endpoint),
                    pass.map_or(Source::Unavailable, Exchange::source),
                );
                if let Some(token) = pass.and_then(Exchange::wait) {
                    waits.insert(hex::encode(endpoint), hex::encode(token));
                }
            }
            paired = true;
            let (receipt, problem) = pass.map(Exchange::status).unwrap_or_default();
            warning = warning.or(problem);
            pending |= !receipt.is_some_and(|(root, coverage)| {
                self.direct
                    .ledger
                    .as_ref()
                    .is_some_and(|l| l.graph.root() == root && l.coverage() == coverage)
            });
        }
        if self.direct.checking {
            snapshot["block_sources"] = json!(sources);
            if !waits.is_empty() {
                snapshot["block_waits"] = json!(waits);
            }
        }
        if paired {
            snapshot["block_sync"] = if warning.is_some() {
                "partial"
            } else if pending {
                "pending"
            } else {
                "mirrored"
            }
            .into();
        }
        if let Some(message) = warning {
            let prior = snapshot["network_warning"].as_str().unwrap_or("");
            snapshot["network_warning"] = format!("{prior} {message}").trim().into();
        }
    }
}
