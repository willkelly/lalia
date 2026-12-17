//! The committed book is the reservation journal. Clone reservations with
//! the candidate change so a failed commit spends nothing. A stop request
//! isn't a refund: the writer may still extend or publish its stage.

use super::{BlobId, BlobStore, Download, Error, Key, Offer, Retention, Source, State, blob, core};
use crate::blob::stage_name;
use lalia_core::files::PolicyRefusal;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

#[cfg(test)]
mod tests;

// One incoming book per authenticated sender. Even an empty file can
// allocate a durable row, a worker and a private stage.
pub(super) const MAX_OFFERS: usize = 1024;

#[derive(Clone)]
pub(super) struct Budget {
    pub(super) limit: u64,
    pub(super) remaining: u64,
    // Per-offer, not per attempt or lease. Two offers of the same digest
    // can have separate, concurrent staging files.
    charged: Arc<BTreeMap<Key, Charge>>,
    installed: Arc<HashMap<BlobId, u64>>,
}

#[derive(Clone, Copy, Default)]
struct Charge {
    bytes: u64,
    // A rename can win a race with revocation or precede a sync failure.
    publishing: bool,
}

impl Budget {
    pub fn restore(
        payloads: &BTreeMap<String, u64>,
        state: &State,
        limit: u64,
    ) -> Result<Self, Error> {
        let remaining = payloads
            .values()
            .try_fold(limit, |left, n| left.checked_sub(*n))
            .ok_or(Error::TooLarge)?;
        let mut budget = Self {
            limit,
            remaining,
            charged: Arc::default(),
            installed: Arc::new(
                payloads
                    .iter()
                    .filter_map(|(name, n)| Some((name.parse().ok()?, *n)))
                    .collect(),
            ),
        };
        for row in state.offers() {
            let key = row.share.key();
            let blob = blob(row.share.blob);
            let paid = payloads.get(&stage_name(&key, blob)).copied().unwrap_or(0);
            if paid > 0 && row.attempt != 0 {
                Arc::make_mut(&mut budget.charged)
                    .entry(key.clone())
                    .or_default()
                    .bytes = paid;
            }
            // Cached approvals await a read, not a second copy. A failed
            // check must reserve any replacement when it requests one.
            if matches!(row.sender_retention(), Some(Retention::Saving(_)))
                && row.download != Download::Cached
            {
                budget.reserve(row).map_err(|_| Error::TooLarge)?;
            }
            budget.check(row)?;
        }
        Ok(budget)
    }

    pub fn reserve(&mut self, row: &Offer) -> Result<(), PolicyRefusal> {
        let key = row.share.key();
        let content = blob(row.share.blob);
        let size = content.size;
        let charge = self.charged.get(&key).copied().unwrap_or_default();
        if charge.publishing {
            return Err(PolicyRefusal::Publishing);
        }
        // A full checkpoint can remeasure an already renamed digest after
        // a crash or failed publication. That's a read, not stage credit.
        if row.bytes == size && self.installed.get(&content.id) == Some(&size) {
            return Ok(());
        }
        self.remaining = self
            .remaining
            .checked_sub(size.saturating_sub(charge.bytes))
            .ok_or(PolicyRefusal::Capacity)?;
        Arc::make_mut(&mut self.charged)
            .entry(key)
            .or_default()
            .bytes = size.max(charge.bytes);
        Ok(())
    }

    /// Called only after the worker has relinquished the stage. Progress
    /// isn't a length, nor does a failed publish prove the digest is absent.
    pub fn closed(&mut self, row: &Offer, store: &BlobStore) -> Result<(), Error> {
        let key = row.share.key();
        let Some(charge) = self.charged.get(&key) else {
            return Ok(());
        };
        let content = blob(row.share.blob);
        let stage = store.closed_stage_len(&key, content)?;
        let installed = if charge.publishing {
            store.installed_len(content.id)?
        } else {
            0
        };
        self.settle(&key, content.id, stage, installed)
    }

    pub fn settle(
        &mut self,
        key: &Key,
        id: BlobId,
        stage: u64,
        installed: u64,
    ) -> Result<(), Error> {
        let Some(charge) = self.charged.get(key) else {
            return Ok(());
        };
        let freed = charge.bytes.checked_sub(stage).ok_or(Error::TooLarge)?;
        // Transfer credit to the digest only once. Another offer may have
        // installed it while our own full stage is still present, so only
        // attribute bytes that actually left this reservation.
        let paid = self.installed.get(&id).copied().unwrap_or(0);
        let growth = installed.saturating_sub(paid).min(freed);
        if growth > 0 {
            Arc::make_mut(&mut self.installed).insert(id, paid + growth);
        }
        self.remaining += freed - growth;
        let charges = Arc::make_mut(&mut self.charged);
        if stage == 0 {
            charges.remove(key);
        } else {
            charges.insert(
                key.clone(),
                Charge {
                    bytes: stage,
                    publishing: false,
                },
            );
        }
        Ok(())
    }

    /// Also guard implicit starts (route changes, local retries, recovery).
    /// A source-denied partial is inert until a new approval buys the suffix.
    pub fn check(&mut self, row: &Offer) -> Result<(), Error> {
        let key = row.share.key();
        let content = blob(row.share.blob);
        let active = match row.download {
            Download::Waiting => row.sender.status != core::SourceStatus::Denied,
            Download::Fetching(_) | Download::Publishing => true,
            // Offline approval closed before any worker could have started.
            Download::Closed if row.attempt == 0 => return self.settle(&key, content.id, 0, 0),
            _ => false,
        };
        if active {
            let paid = self
                .charged
                .get(&key)
                .is_some_and(|c| c.bytes >= content.size);
            let local = matches!(
                row.download,
                Download::Fetching(Source::Local) | Download::Publishing
            ) && self.installed.get(&content.id) == Some(&content.size);
            if !matches!(row.sender_retention(), Some(Retention::Saving(_))) || !(paid || local) {
                return Err(Error::NotTrusted);
            }
            if row.download == Download::Publishing {
                Arc::make_mut(&mut self.charged)
                    .entry(key)
                    .or_default()
                    .publishing = true;
            }
        }
        Ok(())
    }
}
