//! A verified sibling view is a single publication. The ordered effects
//! extend the local graph; known IDs rebuild the sibling's separate root.
use super::*;
use lalia::network_sync::BlockResult;
use lalia_core::roster::direct::blocks::sibling::{Adoption, Merge, PAGE, Replay};

pub(super) struct Import {
    replay: Replay,
    device: Id,
    policy: BTreeMap<Id, bool>,
}

impl Messages {
    pub(in super::super) fn finish_block_replay(&mut self) {
        if let Some(import) = self.ledger.as_mut().and_then(|l| l.importing.take()) {
            if self.pause.is_none() {
                self.pause = Some(Pause::Damaged);
            }
            self.unbounded_blocks();
            for (target, blocked) in import.policy {
                if blocked {
                    self.blocked.insert(target);
                }
            }
        }
    }

    pub(super) fn replay_import(
        &mut self,
        roster: &Roster,
        local: EndpointId,
        record: Option<&Record>,
        change: Option<(Id, bool)>,
    ) -> std::result::Result<(), Pause> {
        let ledger = self.ledger.as_mut().ok_or(Pause::Damaged)?;
        let invalid = |error| match error {
            lalia_core::roster::Error::Unsupported => Pause::Unsupported,
            _ => Pause::Damaged,
        };
        match (record, change) {
            (Some(Record::BlockImport { grants, view }), None)
                if ledger.pending.is_empty() && ledger.importing.is_none() =>
            {
                let replay = ledger
                    .graph
                    .replay_view(roster, *local.as_bytes(), **grants, view)
                    .map_err(invalid)?;
                ledger.importing = Some(Box::new(Import {
                    replay,
                    device: grants[0][2],
                    policy: BTreeMap::new(),
                }));
            }
            (Some(Record::BlockKnown(journal::Known(ids))), None)
                if (1..=PAGE).contains(&ids.len()) =>
            {
                let import = ledger.importing.as_mut().ok_or(Pause::Damaged)?;
                for &id in ids {
                    import.replay.push(&ledger.graph, id).map_err(invalid)?;
                }
            }
            (Some(Record::AccountBlock { id }), Some((target, blocked))) => {
                let import = ledger.importing.as_mut().ok_or(Pause::Damaged)?;
                import.replay.push(&ledger.graph, *id).map_err(invalid)?;
                import.policy.insert(target, blocked);
            }
            (Some(Record::BlockImportEnd(view)), None) => {
                let import = ledger.importing.take().ok_or(Pause::Damaged)?;
                let coverage = import.replay.finish(*view).map_err(invalid)?;
                ledger.sources.admit(import.device, coverage);
                self.apply_policy(import.policy, false);
            }
            _ => return Err(Pause::Damaged),
        }
        Ok(())
    }

    fn apply_policy(&mut self, policy: BTreeMap<Id, bool>, live: bool) {
        for (target, blocked) in policy {
            if self.blocked.contains(&target) != blocked {
                self.block(target, blocked);
                if !blocked {
                    self.clear_custody(target, live);
                }
            }
        }
    }
}

fn stage(batch: &mut chain::Batch<'_>, merge: &Merge<'_>, mut root: Id) -> io::Result<()> {
    let mut changes = merge.changes().iter().peekable();
    let mut write =
        |record, effect| batch.push(Zeroizing::new(journal::payload(&record, Some(effect))?));
    write(
        Record::BlockImport {
            grants: Box::new(merge.view().grants()),
            view: merge.view().wire().to_vec().into(),
        },
        Effect::Unchanged(root),
    )?;
    let mut known = journal::Known::default();
    for &id in merge.inventory() {
        if changes.peek().is_some_and(|(s, _, _)| s.id() == id) {
            if !known.0.is_empty() {
                write(
                    Record::BlockKnown(std::mem::take(&mut known)),
                    Effect::Unchanged(root),
                )?;
            }
            let (statement, before, after) = changes.next().expect("matched decision");
            write(
                Record::AccountBlock { id },
                Effect::decision(statement, (*before, *after)),
            )?;
            root = *after;
        } else {
            known.0.push(id);
            if known.0.len() == PAGE {
                write(
                    Record::BlockKnown(std::mem::take(&mut known)),
                    Effect::Unchanged(root),
                )?;
            }
        }
    }
    if !known.0.is_empty() {
        write(Record::BlockKnown(known), Effect::Unchanged(root))?;
    }
    write(
        Record::BlockImportEnd(merge.view().id()),
        Effect::Unchanged(root),
    )
}

impl Session<'_> {
    pub(in super::super) fn adopt_blocks(
        &mut self,
        source: EndpointId,
        full: bool,
        adoption: Adoption,
    ) -> Result<(BlockResult, bool)> {
        let unavailable = (BlockResult::Unavailable, false);
        if !full
            || !self.direct.blocks_known()
            || self.read_only().is_some()
            || self.directory.check_local(self.local, &self.key).is_err()
        {
            return Ok(unavailable);
        }
        let Some(ledger) = self.direct.ledger.as_mut().filter(|l| l.pending.is_empty()) else {
            return Ok(unavailable);
        };
        let root = ledger.graph.root();
        let Ok(merge) = adoption.stage(
            &self.directory.roster,
            *source.as_bytes(),
            *self.local.as_bytes(),
            &mut ledger.graph,
        ) else {
            return Ok(unavailable);
        };
        let id = merge.view().id();
        let device = merge.view().grants()[0][2];
        let coverage = merge.coverage();
        let changed = !merge.changes().is_empty();
        if !changed && !ledger.sources.advances(device, coverage) {
            return Ok((BlockResult::Committed(id), false));
        }
        let mut batch = self.direct.chain.batch(id);
        if let Err(error) =
            stage(&mut batch, &merge, root).and_then(|()| batch.reserve(&mut self.history))
        {
            if matches!(
                error.kind(),
                io::ErrorKind::StorageFull | io::ErrorKind::OutOfMemory
            ) {
                return Ok((BlockResult::StagingLimit, false));
            }
            return Err(error.into());
        }
        if let Err(error) = batch.publish(&mut self.history) {
            self.history.log.suspend();
            return Err(error.into());
        }
        let policy = merge.commit();
        ledger.sources.admit(device, coverage);
        self.direct.apply_policy(policy, true);
        if changed {
            self.restrict_private_files();
            self.history.feed.wake_blocks();
            self.history.feed.wake_direct(true);
            self.history.feed.wake_couriers(true);
        }
        Ok((BlockResult::Committed(id), true))
    }
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
