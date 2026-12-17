//! A local contribution can keep the prior device policy in service.
//! Certifying a whole account to a new installation needs stronger proof.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Basis {
    Signup,
    Contributors,
    Sibling(Id),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Baseline {
    owner: Id,
    frontier: Vec<Id>,
    basis: Basis,
}

pub(super) fn signup_device(roster: &Roster, local: EndpointId, owner: Id) -> bool {
    roster.active(local.as_bytes()).is_some_and(|grant| {
        roster.stable_account(&grant.account) == Some(owner)
            && roster.signup_device(&grant.account, &grant.device)
    })
}

impl Ledger {
    pub(super) fn coverage(&self) -> Coverage {
        if self.baseline {
            Coverage::Baseline
        } else if self.legacy {
            Coverage::Legacy
        } else {
            Coverage::Partial
        }
    }

    fn basis(&self, roster: &Roster, local: EndpointId) -> Option<Basis> {
        if self.baseline
            || !matches!(self.fences, recovery::Fences::None)
            || !self.pending.is_empty()
            || self.importing.is_some()
            || self.unbounded
            || roster.requires_update()
        {
            return None;
        }
        let grant = roster.active(local.as_bytes())?;
        if roster.stable_account(&grant.account)? != self.owner {
            return None;
        }
        let signup = roster.signup_device(&grant.account, &grant.device);
        if signup
            && self.legacy
            && roster
                .revisions()
                .filter(|revision| roster.stable_account(revision) == Some(self.owner))
                .flat_map(|revision| roster.historical_endpoints(&revision))
                .all(|endpoint| endpoint == *local.as_bytes())
        {
            return Some(Basis::Signup);
        }
        let mut another = false;
        let mut complete = self.legacy;
        for (account, endpoint) in roster.active_endpoints() {
            if account != self.owner || endpoint == *local.as_bytes() {
                continue;
            }
            another = true;
            let device = roster.active(&endpoint)?.device;
            match self.sources.0.get(&device) {
                Some(Coverage::Baseline) => return Some(Basis::Sibling(device)),
                Some(Coverage::Legacy) => {}
                _ => complete = false,
            }
        }
        (another && complete).then_some(Basis::Contributors)
    }

    pub(super) fn promotion(&self, roster: &Roster, local: EndpointId) -> Option<Baseline> {
        Some(Baseline {
            owner: self.owner,
            basis: self.basis(roster, local)?,
            frontier: roster.history_frontier(),
        })
    }

    pub(super) fn restore_baseline(
        &mut self,
        roster: &Roster,
        local: EndpointId,
        proof: &Baseline,
    ) -> std::result::Result<(), Pause> {
        if self.owner != proof.owner {
            return Err(Pause::Damaged);
        }
        // A later pairing or retirement must not rewrite the cohort
        // that authorized this transition.
        let historical;
        let view = if proof.frontier == roster.history_frontier() {
            roster
        } else {
            historical = roster
                .history_view(&proof.frontier)
                .map_err(|_| Pause::Damaged)?;
            &historical
        };
        if self.basis(view, local) != Some(proof.basis) {
            return Err(Pause::Damaged);
        }
        self.baseline = true;
        Ok(())
    }
}

impl BlockWriter<'_> {
    pub(super) fn promote_blocks(&mut self) -> Result<()> {
        let Some(ledger) = self.direct.ledger.as_ref() else {
            return Ok(());
        };
        let Some(proof) = ledger.promotion(&self.directory.roster, self.history.local) else {
            return Ok(());
        };
        self.directory.check_local(self.history.local, self.key)?;
        self.direct
            .save(self.history, &Record::BlockBaseline(proof))?;
        self.direct.ledger.as_mut().unwrap().baseline = true;
        self.direct.checking = false;
        for thread in self.direct.threads.values() {
            thread.capacity.send_replace(());
        }
        self.history.feed.wake_blocks();
        self.history.feed.wake_direct(true);
        self.history.feed.wake_couriers(true);
        Ok(())
    }
}

impl Messages {
    // Pair approval runs offline. Keep the original journal lock while
    // recording the state that justified the first baseline, before
    // publishing the additional device. Never open a courier spool here.
    pub(in crate::network) fn before_pairing(
        dir: &Path,
        directory: &Directory,
        local: EndpointId,
        key: &SigningKey,
        log: Store,
    ) -> Result<Store> {
        let mut history = History::inspect(directory, Journal::live(log), local)?;
        history.log.writer()?;
        let mut direct = Self::load(dir, directory, &history, key);
        if !direct.blocks_known() {
            return Err("Can't pair until Lalia can verify this device's block list. Update Lalia or restore a matching backup.".into());
        }
        let mut writer = BlockWriter {
            direct: &mut direct,
            history: &mut history,
            directory,
            key,
        };
        writer.migrate_blocks()?;
        writer.promote_blocks()?;
        let Journal::Open(log, Writer::Live) = history.log else {
            return Err(STORAGE.into());
        };
        Ok(log)
    }
}

impl Session<'_> {
    pub(in crate::network) fn bootstrap_blocks(&mut self) -> Result<()> {
        // Even a suspended writer sees new roster members. Compute the
        // local gate before any early return or attempt to seal a proof.
        self.direct.refresh_fences(&self.directory.roster);
        self.direct.checking =
            self.direct
                .ledger
                .as_ref()
                .map_or(!self.direct.legacy_prefix, |ledger| {
                    matches!(ledger.fences, recovery::Fences::None)
                        && ledger.coverage() == Coverage::Partial
                });
        if !self.direct.blocks_known()
            || self.history.log.failure().is_some()
            || self.directory.check_local(self.local, &self.key).is_err()
        {
            return Ok(());
        }
        self.direct.checking = true;
        let mut writer = self.block_writer();
        writer.migrate_blocks()?;
        writer.promote_blocks()?;
        let ledger = writer.direct.ledger.as_ref().ok_or(UNAVAILABLE)?;
        writer.direct.checking = matches!(ledger.fences, recovery::Fences::None)
            && ledger.coverage() == Coverage::Partial;
        Ok(())
    }
}
