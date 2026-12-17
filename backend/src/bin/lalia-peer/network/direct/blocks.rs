//! The barrier freezes the final legacy set. Until each migration decision
//! commits, the remaining targets are still blocked by that exact prefix.
use super::*;
use lalia_core::roster::direct::blocks::{Blocks, Statement, Step, sibling::Coverage};
pub(super) use seal::direct::Effect;
use zeroize::Zeroizing;

#[path = "blocks/bootstrap.rs"]
mod bootstrap;
#[path = "blocks/exchange.rs"]
mod exchange;
#[path = "blocks/import.rs"]
mod import;
#[path = "blocks/recovery.rs"]
mod recovery;
pub(super) use bootstrap::Baseline;
pub(in crate::network) use exchange::Exchange;
pub(super) use exchange::Gates;
pub(super) use recovery::{Apply, Recovery};

#[cfg(test)]
#[path = "blocks/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "blocks/historical.rs"]
mod historical;

pub(super) struct Ledger {
    owner: Id,
    legacy: bool,
    baseline: bool,
    fences: recovery::Fences,
    graph: Blocks,
    pending: BTreeSet<Id>,
    sources: Sources,
    importing: Option<Box<import::Import>>,
    unbounded: bool,
}

impl Ledger {
    fn new(genesis: Id, owner: Id, blocked: &BTreeSet<Id>, legacy: bool) -> Self {
        Self {
            owner,
            legacy,
            baseline: false,
            fences: recovery::Fences::None,
            graph: Blocks::new(genesis, owner),
            pending: blocked.clone(),
            sources: Sources::default(),
            importing: None,
            unbounded: false,
        }
    }

    pub(super) fn unchanged(&self) -> Effect {
        Effect::Unchanged(self.graph.root())
    }

    // Independent of the inner operation. An opaque operation may carry
    // a perfectly readable effect, or no usable bound on its scope.
    fn replay(
        &mut self,
        roster: &Roster,
        local: EndpointId,
        effect: Effect,
        expected: Option<Id>,
    ) -> std::result::Result<Option<(Id, bool)>, Pause> {
        match effect {
            Effect::Unchanged(root) => {
                if root != self.graph.root() || expected.is_some() {
                    return Err(Pause::Damaged);
                }
                Ok(None)
            }
            Effect::Changed {
                before,
                after,
                target,
                revision,
                device,
                wire,
            } => {
                let statement = self
                    .graph
                    .restore(roster, revision, device, &wire)
                    .map_err(|error| match error {
                        lalia_core::roster::Error::Unsupported => Pause::Unsupported,
                        _ => Pause::Damaged,
                    })?;
                if statement.target() != target
                    || expected.is_some_and(|id| id != statement.id())
                    || (expected.is_some()
                        && self.importing.is_none()
                        && roster.endpoint(&device).as_ref() != Some(local.as_bytes()))
                    || (!self.pending.is_empty()
                        && (!self.pending.contains(&target)
                            || !statement.blocked()
                            || !statement.parents().is_empty()
                            || roster.endpoint(&device).as_ref() != Some(local.as_bytes())))
                {
                    return Err(Pause::Damaged);
                }
                let change = self
                    .graph
                    .prepare(statement)
                    .map_err(|_| Pause::Damaged)?
                    .ok_or(Pause::Damaged)?;
                if change.roots() != (before, after) {
                    return Err(Pause::Damaged);
                }
                change.commit();
                self.pending.remove(&target);
                Ok(Some((target, self.graph.blocked(&target))))
            }
        }
    }
}

// Index only evidence already admitted to the authenticated journal.
// A legacy contribution covers one certified device, never its siblings.
// Whether to lift a local recovery fence is a separate decision.
#[derive(Default)]
struct Sources(BTreeMap<Id, Coverage>);

impl Sources {
    fn advances(&self, device: Id, coverage: Coverage) -> bool {
        match coverage {
            Coverage::Partial => false,
            Coverage::Legacy => !self.0.contains_key(&device),
            Coverage::Baseline => self.0.get(&device) != Some(&Coverage::Baseline),
        }
    }

    fn admit(&mut self, device: Id, coverage: Coverage) {
        if self.advances(device, coverage) {
            self.0.insert(device, coverage);
        }
    }
}

impl Messages {
    // Bind outstanding downloads to this peer's durable block decisions.
    // Replaying the old list after a failed cleanup must not re-request
    // bytes when the user unblocks the peer.
    pub(in crate::network) fn download_tag(&self, key: &SigningKey, peer: Id) -> Id {
        let mut hash = blake3::Hasher::new_derive_key("lalia/direct/download-policy");
        hash.update(key.as_bytes()).update(&peer);
        if let Some(ledger) = &self.ledger {
            for head in ledger.graph.heads(&peer) {
                hash.update(head);
            }
        }
        *hash.finalize().as_bytes()
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn block_history(
        &self,
    ) -> io::Result<lalia::network_log::database::BlockHistory<'_>> {
        use lalia::network_log::database::{AccountBlocks, BlockHistory, Restrictions};
        if !self.blocks_known()
            || self
                .ledger
                .as_ref()
                .is_some_and(|l| l.unbounded || l.importing.is_some())
        {
            return Err(invalid(STORAGE));
        }
        Ok(BlockHistory {
            legacy_prefix: self.legacy_prefix,
            blocked: &self.blocked,
            account: self.ledger.as_ref().map(|ledger| AccountBlocks {
                owner: ledger.owner,
                graph: &ledger.graph,
                legacy: ledger.legacy,
                baseline: ledger.baseline,
                pending: &ledger.pending,
                sources: &ledger.sources.0,
                fences: match &ledger.fences {
                    recovery::Fences::None => Restrictions::None,
                    recovery::Fences::Except(ids) => Restrictions::Except(ids),
                    recovery::Fences::Only(ids) => Restrictions::Only(ids),
                },
            }),
        })
    }

    pub(super) fn unbounded_blocks(&mut self) {
        if let Some(ledger) = &mut self.ledger {
            ledger.unbounded = true;
        }
    }

    // The graph is now recovery evidence only. The displayed restrictions
    // may grow but never shrink. Do not touch custody, display or receipts.
    pub(super) fn inspect_blocks(
        &mut self,
        roster: &Roster,
        local: EndpointId,
        frame: &journal::Frame,
    ) -> std::result::Result<(), Pause> {
        let Some(ledger) = &mut self.ledger else {
            // A legacy opaque operation can affect every account. There
            // is no authenticated map from which to resume verification.
            return Ok(());
        };
        let Some(effect) = frame
            .block_effect
            .as_ref()
            .and_then(|value| Effect::deserialize(value).ok())
        else {
            ledger.unbounded = true;
            return Ok(());
        };
        if ledger.unbounded {
            // A missing effect breaks the root chain permanently. A later
            // signed block can still restrict, never prove coverage.
            if let Effect::Changed {
                target,
                revision,
                device,
                wire,
                ..
            } = effect
                && let Ok(statement) = ledger.graph.restore(roster, revision, device, &wire)
                && statement.target() == target
                && statement.blocked()
            {
                self.blocked.insert(target);
            }
            return Ok(());
        }
        match ledger.replay(roster, local, effect, None) {
            Ok(Some((target, true))) => {
                self.blocked.insert(target);
            }
            Ok(_) => {}
            Err(Pause::Unsupported) => ledger.unbounded = true,
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub(super) fn replay_blocks(
        &mut self,
        roster: &Roster,
        local: EndpointId,
        frame: &journal::Frame,
        record: Option<&Record>,
    ) -> std::result::Result<(), Pause> {
        if let Some(Record::AccountBlocks { owner, signup }) = record {
            if self.ledger.is_some()
                || !roster.revisions().any(|revision| {
                    roster.stable_account(&revision) == Some(*owner)
                        && roster
                            .historical_endpoints(&revision)
                            .contains(local.as_bytes())
                })
            {
                return Err(Pause::Damaged);
            }
            if let Some(frontier) = signup {
                let view = roster.history_view(frontier).map_err(|_| Pause::Damaged)?;
                if self.legacy_prefix || !bootstrap::signup_device(&view, local, *owner) {
                    return Err(Pause::Damaged);
                }
            }
            self.ledger = Some(Ledger::new(
                roster.pin().genesis,
                *owner,
                &self.blocked,
                self.legacy_prefix || signup.is_some(),
            ));
        }
        let Some(ledger) = &mut self.ledger else {
            return if frame.block_effect.is_none()
                && !matches!(
                    record,
                    Some(
                        Record::AccountBlock { .. }
                            | Record::BlockBaseline(_)
                            | Record::BlockRecovery(_)
                            | Record::BlockApply(_)
                            | Record::BlockResolve { .. }
                            | Record::BlockImport { .. }
                            | Record::BlockKnown(_)
                            | Record::BlockImportEnd(_)
                    )
                ) {
                self.legacy_prefix |= record.is_some();
                Ok(())
            } else {
                Err(Pause::Damaged)
            };
        };
        if matches!(record, Some(Record::Block { .. })) {
            return Err(Pause::Damaged);
        }
        let effect = Effect::deserialize(frame.block_effect.as_ref().ok_or(Pause::Unsupported)?)
            .map_err(|_| Pause::Unsupported)?;
        let expected = match record {
            Some(Record::AccountBlock { id } | Record::BlockResolve { id }) => Some(*id),
            None => None, // An optional unknown inner operation was skipped.
            _ if matches!(effect, Effect::Unchanged(_)) => None,
            _ => return Err(Pause::Damaged),
        };
        let resolving = if let Some(Record::BlockResolve { id }) = record {
            let Effect::Changed { target, .. } = &effect else {
                return Err(Pause::Damaged);
            };
            if ledger.importing.is_some() || !ledger.fences.contains(target) {
                return Err(Pause::Damaged);
            }
            Some((*id, ledger.graph.heads(target).copied().collect::<Vec<_>>()))
        } else {
            None
        };
        let change = ledger.replay(roster, local, effect, expected)?;
        if ledger.importing.is_some()
            || matches!(
                record,
                Some(
                    Record::BlockImport { .. } | Record::BlockKnown(_) | Record::BlockImportEnd(_)
                )
            )
        {
            return self.replay_import(roster, local, record, change);
        }
        if let Some(Record::BlockBaseline(proof)) = record {
            return ledger.restore_baseline(roster, local, proof);
        }
        if let Some(Record::BlockRecovery(proof)) = record {
            return ledger.restore_recovery(roster, local, proof);
        }
        if let Some(Record::BlockApply(proof)) = record {
            return ledger.restore_apply(roster, local, proof);
        }
        if let Some((id, parents)) = resolving {
            let statement = ledger.graph.get(&id).ok_or(Pause::Damaged)?;
            if statement.blocked() || statement.parents() != parents {
                return Err(Pause::Damaged);
            }
            ledger.fences.resolve(statement.target());
        }
        if let Some((peer, blocked)) = change {
            self.block(peer, blocked);
            if !blocked {
                self.clear_custody(peer, false);
            }
        }
        Ok(())
    }
}

struct BlockWriter<'a> {
    direct: &'a mut Messages,
    history: &'a mut History,
    directory: &'a Directory,
    key: &'a SigningKey,
}

impl BlockWriter<'_> {
    fn begin_blocks(&mut self) -> Result<()> {
        let grant = self.directory.check_local(self.history.local, self.key)?;
        if self.direct.ledger.is_none() {
            let owner = self
                .directory
                .roster
                .stable_account(&grant.account)
                .ok_or(UNAVAILABLE)?;
            let roster = &self.directory.roster;
            let signup = (self.direct.chain.uninitialized()
                && bootstrap::signup_device(roster, self.history.local, owner))
            .then(|| roster.history_frontier());
            let ledger = Ledger::new(
                self.directory.genesis(),
                owner,
                &self.direct.blocked,
                self.direct.legacy_prefix || signup.is_some(),
            );
            let bytes = journal::payload(
                &Record::AccountBlocks { owner, signup },
                Some(ledger.unchanged()),
            )?;
            self.direct
                .chain
                .append(self.history, &Zeroizing::new(bytes))?;
            self.direct.ledger = Some(ledger);
        }
        Ok(())
    }

    fn sign_block(&mut self, target: Id, blocked: bool) -> Result<()> {
        let ledger = self.direct.ledger.as_mut().ok_or(UNAVAILABLE)?;
        loop {
            let mut nonce = [0; 16];
            seal::random(&mut nonce)?;
            let step = ledger
                .graph
                .sign(
                    &self.directory.roster,
                    self.history.local.as_bytes(),
                    self.key,
                    target,
                    blocked,
                    nonce,
                )
                .map_err(|_| UNAVAILABLE)?;
            let (statement, done) = match step {
                Step::Join(join) => (join, false),
                Step::Decision(decision) => (decision, true),
            };
            let resolve = done && !blocked && ledger.fences.contains(&target);
            let id = statement.id();
            let record = if resolve {
                Record::BlockResolve { id }
            } else {
                Record::AccountBlock { id }
            };
            let change = ledger
                .graph
                .prepare(statement)
                .map_err(invalid)?
                .ok_or_else(|| invalid("duplicate private decision"))?;
            let bytes = journal::payload(&record, Some(Effect::changed(&change)))?;
            self.direct
                .chain
                .append(self.history, &Zeroizing::new(bytes))?;
            change.commit();
            if resolve {
                ledger.fences.resolve(target);
                self.direct.gates.resolve(&target);
            }
            if done {
                ledger.pending.remove(&target);
                return Ok(());
            }
        }
    }

    fn migrate_blocks(&mut self) -> Result<()> {
        self.begin_blocks()?;
        while let Some(target) = self
            .direct
            .ledger
            .as_ref()
            .and_then(|l| l.pending.first().copied())
        {
            self.sign_block(target, true)?;
        }
        Ok(())
    }
}

impl Session<'_> {
    fn block_writer(&mut self) -> BlockWriter<'_> {
        BlockWriter {
            direct: &mut self.direct,
            history: &mut self.history,
            directory: &self.directory,
            key: &self.key,
        }
    }

    pub(super) fn save_block(&mut self, peer: Id, blocked: bool) -> Result<()> {
        let mut writer = self.block_writer();
        writer.migrate_blocks()?;
        writer.sign_block(peer, blocked)
    }
}
