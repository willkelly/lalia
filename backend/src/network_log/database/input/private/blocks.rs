//! Only the peer replays local recovery reviews and promotion proofs.
//! Independently restore the graph and contributor views from authenticated
//! frames, then compare the *whole* durable policy before publication.
use super::*;
use direct::{Effect, wire};
use lalia_core::roster::direct::{
    Wire,
    blocks::{
        Blocks,
        sibling::{Coverage, PAGE, Replay},
    },
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub struct BlockHistory<'a> {
    pub legacy_prefix: bool,
    pub blocked: &'a BTreeSet<Id>,
    pub account: Option<AccountBlocks<'a>>,
}

pub struct AccountBlocks<'a> {
    pub owner: Id,
    pub graph: &'a Blocks,
    pub legacy: bool,
    pub baseline: bool,
    pub pending: &'a BTreeSet<Id>,
    pub sources: &'a BTreeMap<Id, Coverage>,
    pub fences: Restrictions<'a>,
}

#[derive(PartialEq, Eq)]
pub enum Restrictions<'a> {
    None,
    Except(&'a BTreeSet<Id>),
    Only(&'a BTreeSet<Id>),
}

#[derive(Deserialize)]
struct Import {
    grants: [[Id; 3]; 2],
    #[serde(deserialize_with = "wire::text")]
    view: Wire,
}

#[derive(Deserialize)]
struct Legacy {
    peer: Id,
    blocked: bool,
}

#[derive(Deserialize)]
struct Barrier {
    owner: Id,
    signup: Option<Vec<Id>>,
}

pub(super) struct Policy {
    owner: Id,
    local: Id,
    legacy_prefix: bool,
    barrier: Option<i64>,
    legacy: bool,
    baseline: bool,
    graph: Blocks,
    ordinals: Vec<i64>,
    targets: BTreeSet<Id>,
    pending: BTreeSet<Id>,
    blocked: BTreeSet<Id>,
    importing: Option<(Id, Replay, BTreeSet<Id>)>,
    pub(super) pickup: courier::Pickup,
    sources: BTreeMap<Id, Coverage>,
    mode: &'static str,
    fences: BTreeSet<Id>,
}

impl Policy {
    pub(super) fn new(genesis: Id, owner: Id, local: Id) -> Self {
        Self {
            owner,
            local,
            legacy_prefix: false,
            barrier: None,
            legacy: false,
            baseline: false,
            graph: Blocks::new(genesis, owner),
            ordinals: Vec::new(),
            targets: BTreeSet::new(),
            pending: BTreeSet::new(),
            blocked: BTreeSet::new(),
            importing: None,
            pickup: courier::Pickup::default(),
            sources: BTreeMap::new(),
            mode: "none",
            fences: BTreeSet::new(),
        }
    }

    fn block(&mut self, target: Id, blocked: bool) {
        if blocked {
            self.blocked.insert(target);
        } else if self.blocked.remove(&target) {
            self.pickup.unblock(&target);
        }
    }

    pub(super) fn observe(
        &mut self,
        roster: &Roster,
        ordinal: i64,
        frame: &direct::Frame,
        kind: Option<&str>,
    ) -> io::Result<()> {
        let record = &frame.record;
        self.pickup.observe(ordinal, frame, kind, &self.blocked)?;
        if kind == Some("account_blocks") {
            let barrier = Barrier::deserialize(&record["account_blocks"]).map_err(|_| invalid())?;
            if self.barrier.is_some() || barrier.owner != self.owner {
                return Err(invalid());
            }
            if let Some(frontier) = &barrier.signup {
                let view = roster.history_view(frontier).map_err(|_| invalid())?;
                let grant = view.active(&self.local).ok_or_else(invalid)?;
                if self.legacy_prefix
                    || view.stable_account(&grant.account) != Some(self.owner)
                    || !view.signup_device(&grant.account, &grant.device)
                {
                    return Err(invalid());
                }
            }
            self.barrier = Some(ordinal);
            self.legacy = self.legacy_prefix || barrier.signup.is_some();
            self.pending.clone_from(&self.blocked);
        }
        if self.barrier.is_none() {
            if frame.block_effect.is_some() {
                return Err(invalid());
            }
            self.legacy_prefix |= kind.is_some();
            if kind == Some("block") {
                let legacy = Legacy::deserialize(&record["block"]).map_err(|_| invalid())?;
                self.block(legacy.peer, legacy.blocked);
            }
            return Ok(());
        }
        let effect = Effect::deserialize(frame.block_effect.as_ref().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let expected = match kind {
            Some(key @ ("account_block" | "block_resolve")) => {
                Some(Id::deserialize(&record[key]["id"]).map_err(|_| invalid())?)
            }
            None => None,
            _ if matches!(effect, Effect::Unchanged(_)) => None,
            _ => return Err(invalid()),
        };
        match effect {
            Effect::Unchanged(root) if self.graph.root() == root && expected.is_none() => {}
            Effect::Unchanged(_) => return Err(invalid()),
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
                    .map_err(|_| invalid())?;
                let id = statement.id();
                let local = roster.endpoint(&device) == Some(self.local);
                if target != statement.target()
                    || expected.is_some_and(|e| e != id)
                    // An opaque operation cannot substitute for a verified
                    // sibling import, even with a readable historical effect.
                    || (self.importing.is_none() && !local)
                    || (!self.pending.is_empty()
                        && (!local
                            || !self.pending.contains(&target)
                            || !statement.blocked()
                            || !statement.parents().is_empty()))
                {
                    return Err(invalid());
                }
                if kind == Some("block_resolve") {
                    if self.importing.is_some()
                        || statement.blocked()
                        || !self.graph.heads(&target).eq(statement.parents())
                    {
                        return Err(invalid());
                    }
                    match self.mode {
                        "except" if self.fences.insert(target) => {}
                        "only" if self.fences.remove(&target) => {}
                        _ => return Err(invalid()),
                    }
                }
                let change = self
                    .graph
                    .prepare(statement)
                    .map_err(|_| invalid())?
                    .ok_or_else(invalid)?;
                if change.roots() != (before, after) {
                    return Err(invalid());
                }
                change.commit();
                self.ordinals.push(ordinal);
                self.targets.insert(target);
                self.pending.remove(&target);
                // Intermediate unblocks must not refund pickup credit.
                if let Some((_, _, touched)) = &mut self.importing {
                    touched.insert(target);
                } else {
                    self.block(target, self.graph.blocked(&target));
                }
            }
        }
        match kind {
            Some("block_import") if self.importing.is_none() && self.pending.is_empty() => {
                let Import { grants, view } =
                    Import::deserialize(&record["block_import"]).map_err(|_| invalid())?;
                let replay = self
                    .graph
                    .replay_view(roster, self.local, grants, &view)
                    .map_err(|_| invalid())?;
                self.importing = Some((grants[0][2], replay, BTreeSet::new()));
            }
            Some("block_known") => {
                let (_, replay, _) = self.importing.as_mut().ok_or_else(invalid)?;
                let ids = record["block_known"]
                    .as_array()
                    .filter(|ids| (1..=PAGE).contains(&ids.len()))
                    .ok_or_else(invalid)?;
                for id in ids {
                    let id = Id::deserialize(id).map_err(|_| invalid())?;
                    replay.push(&self.graph, id).map_err(|_| invalid())?;
                }
            }
            Some("account_block") => {
                if let Some((_, replay, _)) = &mut self.importing {
                    replay
                        .push(&self.graph, expected.ok_or_else(invalid)?)
                        .map_err(|_| invalid())?;
                }
            }
            Some("block_import_end") => {
                let (device, replay, touched) = self.importing.take().ok_or_else(invalid)?;
                let view = Id::deserialize(&record["block_import_end"]).map_err(|_| invalid())?;
                let coverage = replay.finish(view).map_err(|_| invalid())?;
                for target in touched {
                    self.block(target, self.graph.blocked(&target));
                }
                match coverage {
                    Coverage::Partial => {}
                    Coverage::Legacy => {
                        self.sources.entry(device).or_insert(coverage);
                    }
                    Coverage::Baseline => {
                        self.sources.insert(device, coverage);
                    }
                }
            }
            _ if self.importing.is_some() => return Err(invalid()),
            Some("block" | "block_import") => return Err(invalid()),
            Some("block_baseline") => self.baseline = true,
            Some("block_recovery") if self.mode == "none" => self.mode = "except",
            Some("block_apply") if self.mode == "except" => {
                let frontier = Vec::<Id>::deserialize(&record["block_apply"]["frontier"])
                    .map_err(|_| invalid())?;
                let view = roster.history_view(&frontier).map_err(|_| invalid())?;
                let active: BTreeSet<_> = view.active_endpoints().map(|(id, _)| id).collect();
                self.fences = view
                    .revisions()
                    .filter_map(|r| view.stable_account(&r))
                    .filter(|id| {
                        *id != self.owner
                            && !self.fences.contains(id)
                            && (!active.contains(id) || self.graph.blocked(id))
                    })
                    .collect();
                self.mode = "only";
                self.baseline = true;
            }
            Some("block_recovery" | "block_apply") => return Err(invalid()),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn check(&self, peer: &impl DirectHistory) -> io::Result<()> {
        if self.importing.is_some() || self.graph.decisions().len() != self.ordinals.len() {
            return Err(invalid());
        }
        let history = peer.blocks()?;
        if self.legacy_prefix != history.legacy_prefix
            || &self.blocked != history.blocked
            || self.barrier.is_some() != history.account.is_some()
        {
            return Err(invalid());
        }
        let Some(account) = history.account else {
            return Ok(());
        };
        let fences = match self.mode {
            "none" => Restrictions::None,
            "except" => Restrictions::Except(&self.fences),
            "only" => Restrictions::Only(&self.fences),
            _ => return Err(invalid()),
        };
        if self.owner != account.owner
            || self.legacy != account.legacy
            || self.baseline != account.baseline
            || &self.pending != account.pending
            || &self.sources != account.sources
            || fences != account.fences
            || self.graph.root() != account.graph.root()
            || !self
                .graph
                .decisions()
                .map(|s| s.wire())
                .eq(account.graph.decisions().map(|s| s.wire()))
            || self
                .targets
                .iter()
                .any(|t| !self.graph.heads(t).eq(account.graph.heads(t)))
        {
            return Err(invalid());
        }
        Ok(())
    }
}

mod storage;
pub(super) use storage::clear;
