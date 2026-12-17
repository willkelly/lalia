//! Recovery restrictions belong to this installation, never to the
//! shared decision graph. In particular, absence from today's roster
//! cannot certify that a person is safe to contact tomorrow.
use super::*;

#[derive(Default)]
pub(super) enum Fences {
    #[default]
    None,
    Except(BTreeSet<Id>),
    Only(BTreeSet<Id>),
}

impl Fences {
    pub(super) fn contains(&self, target: &Id) -> bool {
        match self {
            Self::None => false,
            Self::Except(allowed) => !allowed.contains(target),
            Self::Only(held) => held.contains(target),
        }
    }

    pub(super) fn resolve(&mut self, target: Id) {
        match self {
            Self::Except(allowed) => {
                allowed.insert(target);
            }
            Self::Only(held) => {
                held.remove(&target);
            }
            Self::None => {}
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Returned {
    pub(super) source: Id,
    pub(super) challenge: Id,
    pub(super) view: Id,
    #[serde(
        serialize_with = "journal::wire::serialize",
        deserialize_with = "journal::wire::text"
    )]
    pub(super) wire: Wire,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Apply {
    frontier: Vec<Id>,
    review: String,
    proof: Returned,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Recovery {
    owner: Id,
    frontier: Vec<Id>,
    review: String,
}

impl Ledger {
    fn review(&self, roster: &Roster, local: EndpointId) -> String {
        let mut hash = blake3::Hasher::new_derive_key("lalia local block review");
        hash.update(&roster.pin().genesis);
        hash.update(local.as_bytes());
        hash.update(&self.owner);
        hash.update(&roster.tip());
        hash.update(&self.graph.root());
        hash.update(&[u8::from(self.baseline)]);
        for (device, coverage) in &self.sources.0 {
            hash.update(device);
            hash.update(&[u8::from(*coverage == Coverage::Baseline)]);
        }
        if let Fences::Except(ids) | Fences::Only(ids) = &self.fences {
            hash.update(if matches!(self.fences, Fences::Except(_)) {
                b"except"
            } else {
                b"only"
            });
            for id in ids {
                hash.update(id);
            }
        }
        hash.finalize().to_hex().to_string()
    }

    // A matching count and root prove that the entire signed closure
    // including every local floor is already in this journal.
    pub(super) fn matches_return(
        &self,
        roster: &Roster,
        local: EndpointId,
        proof: &Returned,
    ) -> bool {
        matches!(self.fences, Fences::Except(_))
            && self
                .graph
                .verify_view(
                    roster,
                    proof.source,
                    *local.as_bytes(),
                    proof.challenge,
                    &proof.wire,
                )
                .is_ok_and(|view| {
                    view.id() == proof.view
                        && self.sources.0.get(&view.grants()[0][2]) == Some(&Coverage::Baseline)
                        && view.matches(roster, &self.graph) == Ok(Some(Coverage::Baseline))
                })
    }

    fn groups(&self, roster: &Roster) -> (BTreeSet<Id>, BTreeSet<Id>) {
        roster
            .active_endpoints()
            .map(|(id, _)| id)
            .filter(|id| *id != self.owner && self.fences.contains(id))
            .partition(|id| !self.graph.blocked(id))
    }

    fn remaining(
        &self,
        roster: &Roster,
        local: EndpointId,
        record: &Apply,
    ) -> std::result::Result<BTreeSet<Id>, Pause> {
        if self.review(roster, local) != record.review
            || !self.matches_return(roster, local, &record.proof)
        {
            return Err(Pause::Damaged);
        }
        let (lift, _) = self.groups(roster);
        Ok(roster
            .revisions()
            .filter_map(|id| roster.stable_account(&id))
            .filter(|id| *id != self.owner && self.fences.contains(id) && !lift.contains(id))
            .collect())
    }

    fn finish_recovery(&mut self, remaining: BTreeSet<Id>) {
        self.fences = Fences::Only(remaining);
        self.baseline = true;
    }

    pub(super) fn restore_apply(
        &mut self,
        roster: &Roster,
        local: EndpointId,
        record: &Apply,
    ) -> std::result::Result<(), Pause> {
        let view = roster
            .history_view(&record.frontier)
            .map_err(|_| Pause::Damaged)?;
        let remaining = self.remaining(&view, local, record)?;
        self.finish_recovery(remaining);
        Ok(())
    }

    fn can_continue(&self, roster: &Roster, local: EndpointId) -> bool {
        matches!(self.fences, Fences::None)
            && self.pending.is_empty()
            && self.importing.is_none()
            && !self.unbounded
            && !roster.requires_update()
            && roster
                .active(local.as_bytes())
                .is_some_and(|grant| roster.stable_account(&grant.account) == Some(self.owner))
            && self.coverage() == Coverage::Partial
            && self.promotion(roster, local).is_none()
    }

    pub(super) fn restore_recovery(
        &mut self,
        roster: &Roster,
        local: EndpointId,
        record: &Recovery,
    ) -> std::result::Result<(), Pause> {
        let view = roster
            .history_view(&record.frontier)
            .map_err(|_| Pause::Damaged)?;
        if self.owner != record.owner
            || !self.can_continue(&view, local)
            || self.review(&view, local) != record.review
        {
            return Err(Pause::Damaged);
        }
        self.fences = Fences::Except(BTreeSet::new());
        Ok(())
    }
}

impl Messages {
    pub(in super::super) fn refresh_fences(&mut self, roster: &Roster) {
        let Some(ledger) = &self.ledger else { return };
        if matches!(ledger.fences, Fences::None) {
            return;
        }
        let targets = roster
            .revisions()
            .filter_map(|id| roster.stable_account(&id))
            .filter(|id| id != &ledger.owner && ledger.fences.contains(id))
            .collect();
        self.gates.replace_fences(&self.blocked, targets);
    }
}

impl Session<'_> {
    fn returning(&self) -> Option<&Returned> {
        let ledger = self.direct.ledger.as_ref()?;
        if !matches!(ledger.fences, Fences::Except(_))
            || self.direct.gates.pending()
            || !self.direct.ready()
            || self.read_only().is_some()
        {
            return None;
        }
        self.links
            .values()
            .filter(|link| link.connection.close_reason().is_none())
            .find_map(|link| link.blocks.returning(ledger.graph.root()))
    }

    pub(super) fn show_return(&self, snapshot: &mut Value) {
        if let Some(proof) = self.returning() {
            let ledger = self.direct.ledger.as_ref().unwrap();
            let (lift, keep) = ledger.groups(&self.directory.roster);
            snapshot["block_return"] = json!({
                "view":hex::encode(proof.view),
                "unblock":lift.iter().map(hex::encode).collect::<Vec<_>>(),
                "keep":keep.iter().map(hex::encode).collect::<Vec<_>>(),
            });
        }
    }

    pub(in crate::network) fn apply_baseline(&mut self, command: Value) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Confirm {
            #[serde(rename = "op")]
            _op: String,
            #[serde(rename = "seq")]
            _seq: Option<u64>,
            review: String,
            view: String,
        }
        let Confirm { review, view, .. } = serde_json::from_value(command)?;
        self.directory.check_local(self.local, &self.key)?;
        let proof = self
            .returning()
            .filter(|p| hex::encode(p.view) == view)
            .ok_or(STALE)?
            .clone();
        let roster = &self.directory.roster;
        let record = Box::new(Apply {
            frontier: roster.history_frontier(),
            review,
            proof,
        });
        let ledger = self.direct.ledger.as_ref().ok_or(UNAVAILABLE)?;
        let remaining = ledger
            .remaining(roster, self.local, &record)
            .map_err(|_| STALE)?;
        self.direct
            .save(&mut self.history, &Record::BlockApply(record))?;
        self.direct
            .ledger
            .as_mut()
            .unwrap()
            .finish_recovery(remaining);
        self.direct.refresh_fences(roster);
        for thread in self.direct.threads.values() {
            thread.capacity.send_replace(());
        }
        self.history.feed.wake_blocks();
        self.history.feed.wake_direct(true);
        self.history.feed.wake_couriers(true);
        Ok(())
    }

    pub(in crate::network) fn block_review(&self) -> Option<String> {
        let ledger = self.direct.ledger.as_ref()?;
        Some(ledger.review(&self.directory.roster, self.local))
    }

    pub(in crate::network) fn continue_blocks(&mut self, command: Value) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Confirm {
            #[serde(rename = "op")]
            _op: String,
            #[serde(rename = "seq")]
            _seq: Option<u64>,
            review: String,
        }
        let Confirm { review, .. } = serde_json::from_value(command)?;
        let roster = &self.directory.roster;
        self.directory.check_local(self.local, &self.key)?;
        let ledger = self.direct.ledger.as_ref().ok_or(UNAVAILABLE)?;
        if !self.direct.blocks_known()
            || !self.direct.checking
            || self.read_only().is_some()
            || self.checking_source(ledger.owner)
            || !ledger.can_continue(roster, self.local)
            || ledger.review(roster, self.local) != review
        {
            return Err(STALE.into());
        }
        let record = Recovery {
            owner: ledger.owner,
            frontier: roster.history_frontier(),
            review,
        };
        self.direct
            .save(&mut self.history, &Record::BlockRecovery(record))?;
        self.direct.ledger.as_mut().unwrap().fences = Fences::Except(BTreeSet::new());
        self.direct.refresh_fences(roster);
        self.direct.checking = false;
        self.history.feed.wake_direct(true);
        self.history.feed.wake_couriers(true);
        Ok(())
    }
}
