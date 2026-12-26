//! Process fences outlive both the transport and permission to use it.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Weak;
use std::task::Waker;

use lalia_core::sync::{Action, Effects, Read};
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::link::{Handle, Keeper};
use lalia_proto::sync::pair::{self, Binding, Demand, Effect, Event, Facts, Pair, Reason, Start};
use lalia_proto::sync::{Head, Network};
use lalia_proto::trust::{Change, SyncScope, Trust};

use super::{Node, State, facts::Observation as O, stream};
use crate::link_io::AudienceStream;

pub(super) type Key = (DeviceId, AudienceId);

#[derive(Default)]
pub(super) struct Pairs {
    pub(super) owner: Weak<Node>,
    pub(super) map: BTreeMap<Key, Pair>,
    agreed: BTreeMap<DeviceId, BTreeSet<Handle>>,
    closing: BTreeSet<Handle>,
    bodies: BTreeSet<AudienceId>,
    pub(super) live: BTreeMap<Key, Live>,
    clearing: BTreeMap<Key, i64>,
}

pub(super) struct Live {
    scope: SyncScope,
    pub(super) io: Option<AudienceStream>,
    pub(super) wake: Option<Waker>,
    pub(super) dirty: bool,
}

impl Live {
    fn cancel(mut self, why: Reason) {
        if let Some(io) = self.io.take() {
            stream::reset(io, why);
        }
        if let Some(wake) = self.wake.take() {
            wake.wake();
        }
    }
}

impl Pairs {
    pub(super) fn stop(&mut self) {
        for live in std::mem::take(&mut self.live).into_values() {
            live.cancel(Reason::Local);
        }
    }
}

pub(super) fn audiences(trust: &Trust) -> impl Iterator<Item = AudienceId> + '_ {
    let roster = trust.roster().audience_ids();
    roster.into_iter().chain(trust.dm_ids())
}

fn facts<'a>(keeper: &'a Keeper, read: &'a Read<'_>, a: AudienceId) -> Facts<'a> {
    // Process cancellations and fences on store failure, but never start
    // a session without both watermarks.
    let sample =
        || -> anyhow::Result<_> { Ok((read.ready(a)?, read.high_water(a)?, read.generation()?)) };
    let (ready, cut, observed) = match sample() {
        Ok((ready, cut, observed)) => (Ok(ready), cut, observed),
        Err(error) => (Err(stream::local(error)), 0, 0),
    };
    Facts {
        keeper,
        trust: read.trust(),
        ready,
        cut,
        observed,
    }
}

impl State {
    pub(super) fn live(&mut self, start: Start) -> Result<&mut Live, Reason> {
        let b = start.binding;
        let key = (b.id.peer, b.id.audience);
        if !self.pairs.map[&key].current(b) || !self.devices.keeper.agreed(b.handle) {
            return Err(Reason::Restart);
        }
        // Explicit Link cancellation precedes Keeper::ended. Other losses
        // (including supersession) already fail the agreement check above.
        if self.pairs.closing.contains(&b.handle) || self.devices.socket(b.handle).is_none() {
            self.ended(b, None);
            return Err(Reason::Restart);
        }
        let live = self.pairs.live.get_mut(&key).ok_or(Reason::Local)?;
        let read = self.store.sync().map_err(stream::local)?;
        let trust = read.trust();
        let scope = trust.session(key.0, key.1);
        if scope == SyncScope::None {
            return Err(Reason::Permission);
        }
        if scope != live.scope || Head::current(trust) != Some(start.head) {
            return Err(Reason::Restart);
        }
        Ok(live)
    }

    pub(super) fn ended(&mut self, b: Binding, reason: Option<Reason>) {
        let key = (b.id.peer, b.id.audience);
        if self.pairs.map[&key].current(b) {
            if let Some(live) = self.pairs.live.remove(&key) {
                live.cancel(reason.unwrap_or(Reason::Local));
            }
            self.pair_notice(key.0, key.1, Event::Ended(b, reason));
        }
    }

    pub(super) fn pair_notice(&mut self, peer: DeviceId, a: AudienceId, event: Event) {
        if let Err(why) = self.pair_event(peer, a, event) {
            tracing::warn!(?peer, ?a, ?event, ?why, "pair transition failed");
        }
    }

    pub(super) fn pair_event(
        &mut self,
        peer: DeviceId,
        a: AudienceId,
        event: Event,
    ) -> Result<Option<Start>, Reason> {
        let key = (peer, a);
        let keeper = &self.devices.keeper;
        let read = self.store.sync().map_err(stream::local)?;
        let facts = facts(keeper, &read, a);
        let scope = facts.trust.session(peer, a);
        let pair = self
            .pairs
            .map
            .entry(key)
            .or_insert_with(|| Pair::new(keeper, peer, a));
        self.observer
            .record(|| O::PairInput(key, pair, &facts, event));
        let effects = pair.step(&facts, event);
        self.observer.record(|| O::PairResult(key, pair, &effects));
        // Without a contact nothing can start. The next one always tries.
        // A peer that failed starts again itself, but an older version does
        // so only when it saves something in this chat.
        if self.pairs.agreed.contains_key(&peer) {
            if pair.state() == pair::State::Idle(Reason::Local) {
                self.retry.fault();
            } else if pair.state() == pair::State::Idle(Reason::PeerFailed) {
                self.retry.peer_fault();
            }
        }
        self.progress.send_replace(());
        for effect in effects {
            match effect {
                Effect::Cancel(_, why) => {
                    if let Some(live) = self.pairs.live.remove(&key) {
                        live.cancel(why);
                    }
                }
                Effect::Close(h) => {
                    if self.pairs.closing.insert(h) {
                        self.devices.cancel([h]);
                    }
                }
                Effect::WakeNetwork => self.wake_network(),
                Effect::Exhausted => return Err(Reason::Local),
                Effect::Refuse(_, _, why) => return Err(why),
                Effect::ConsumeRoom(n) => {
                    self.pairs.clearing.insert(key, n);
                }
                Effect::Open(start, _) | Effect::Accept(start) => {
                    // This only clears a note. No other pair may start from
                    // here (sync-3c §3, "A start in the middle of a list").
                    // A failed clear stays due at the next start.
                    if let Some(&through) = self.pairs.clearing.get(&key) {
                        let clear = Action::Restarted {
                            audience: a,
                            peer,
                            through,
                        };
                        if let Err(why) = self.apply(clear).map_err(stream::local) {
                            self.ended(start.binding, Some(why));
                            return Err(why);
                        }
                        self.pairs.clearing.remove(&key);
                        if !self.pairs.map[&key].current(start.binding) {
                            return Err(Reason::Restart);
                        }
                    }
                    self.pairs.live.insert(
                        key,
                        Live {
                            scope,
                            io: None,
                            wake: None,
                            dirty: true,
                        },
                    );
                    if let Effect::Open(_, open) = effect {
                        let Some(socket) = self.devices.socket(start.binding.handle) else {
                            self.ended(start.binding, None);
                            return Err(Reason::Local);
                        };
                        stream::open(&self.pairs.owner, socket, start, open);
                    }
                    return Ok(Some(start));
                }
            }
        }
        Ok(None)
    }

    pub(super) fn next_want(&self, h: Handle, after: Option<AudienceId>) -> Option<Network> {
        let read = self.store.sync().expect("sync store");
        let keeper = &self.devices.keeper;
        let mut first = None;
        for (&(peer, a), pair) in &self.pairs.map {
            if peer != h.peer
                || (Some(a) <= after && first.is_some())
                || !matches!(pair.demand(), Demand::High { pending: true, .. })
            {
                continue;
            }
            if let Some(want) = pair.want(h, &facts(keeper, &read, a)) {
                if Some(a) > after {
                    return Some(want);
                }
                first = Some(want);
            }
        }
        first
    }

    pub(super) fn pair_contact(&mut self, peer: DeviceId) {
        self.refresh_pairs(peer, false);
    }

    fn refresh_pairs(&mut self, peer: DeviceId, roster: bool) {
        let keeper = &self.devices.keeper;
        let links = keeper.snapshot(peer, 0).map(|s| s.links);
        self.pairs
            .closing
            .retain(|h| h.peer != peer || links.is_some_and(|l| l.contains_key(h)));
        let now: BTreeSet<_> = links
            .into_iter()
            .flat_map(|links| links.keys().copied())
            .filter(|&h| keeper.agreed(h))
            .collect();
        let old = self.pairs.agreed.remove(&peer).unwrap_or_default();
        if !now.is_empty() {
            self.pairs.agreed.insert(peer, now.clone());
        }
        if !roster && old == now {
            return;
        }
        let mut ids: BTreeSet<_> = self
            .pairs
            .map
            .keys()
            .filter_map(|&(p, a)| (peer == p).then_some(a))
            .collect();
        let fresh = roster || (!now.is_empty() && now.is_disjoint(&old));
        if fresh && !now.is_empty() {
            let read = self.store.sync().expect("sync store");
            let trust = read.trust();
            ids.extend(audiences(trust).filter(|&a| trust.session(peer, a) != SyncScope::None));
        }
        for a in ids {
            if fresh {
                self.pair_notice(peer, a, Event::Trigger);
            } else {
                for &h in old.difference(&now) {
                    self.pair_notice(peer, a, Event::Lost(h));
                }
                if !now.is_subset(&old) {
                    self.pair_notice(peer, a, Event::Available);
                }
            }
        }
    }

    /// Has this pair started and not yet compared everything?
    pub(super) fn walks(&self, key: &Key) -> bool {
        let state = self.pairs.map.get(key).map(Pair::state);
        matches!(state, Some(pair::State::Open(_, pair::Stage::Walking)))
    }

    /// Pairs that a fault stopped although there is a contact.
    pub(super) fn stopped_pairs(&self, why: Reason) -> Vec<(DeviceId, AudienceId)> {
        let agreed = &self.pairs.agreed;
        let pairs = self.pairs.map.iter().filter(|((peer, _), pair)| {
            pair.state() == pair::State::Idle(why) && agreed.contains_key(peer)
        });
        pairs.map(|(&key, _)| key).collect()
    }

    /// A start can commit, but as a session that walks. So it resumes nothing
    /// and the list stays right. Two devices that both started again after
    /// each commit would never stop, so only the timer calls this for a
    /// peer's fault. True if any pair starts again.
    pub(super) fn retry_pairs(&mut self, why: Reason) -> bool {
        let event = if why == Reason::Local {
            Event::Committed
        } else {
            Event::Trigger
        };
        let stopped = self.stopped_pairs(why);
        for &(peer, a) in &stopped {
            let key = (peer, a);
            self.observer
                .record(|| O::Retry(key, &self.pairs.map[&key], why));
            self.pair_notice(peer, a, event);
        }
        !stopped.is_empty()
    }

    pub(super) fn pair_effects(&mut self, effects: &Effects) {
        let mut triggers: BTreeSet<_> = effects.ready.union(&effects.damaged).copied().collect();
        if matches!(effects.authority, Some(Change::Roster { .. })) {
            let mut peers: BTreeSet<_> = self.pairs.agreed.keys().copied().collect();
            peers.extend(self.devices.keeper.routes().into_keys());
            for peer in peers {
                self.refresh_pairs(peer, true);
            }
        }
        if let Some(Change::Dm {
            audience,
            availability_changed,
            departure_changed,
            ..
        }) = &effects.authority
            && (*availability_changed || *departure_changed)
        {
            triggers.insert(*audience);
        }
        // Restoring a damaged body can repeat an intact saved witness.
        // The register then reports Unchanged even though A just returned.
        let read = self.store.sync().expect("sync store");
        for &a in &effects.damaged {
            if read.trust().body(a).is_none() {
                self.pairs.bodies.remove(&a);
            }
        }
        if let Some(a) = effects.committed
            && read.trust().body(a).is_some()
            && self.pairs.bodies.insert(a)
        {
            triggers.insert(a);
        }
        for a in triggers {
            for peer in self.pairs.agreed.keys().copied().collect::<Vec<_>>() {
                self.pair_notice(peer, a, Event::Trigger);
            }
        }
        for &a in &effects.restart {
            if let Err(error) = self.rooms(a) {
                tracing::error!(?a, %error, "cannot read restart demand");
            }
        }
        if effects.included.is_empty() {
            return;
        }
        for (&(_, a), live) in &mut self.pairs.live {
            if effects.included.contains(&a) {
                live.dirty = true;
                if let Some(wake) = live.wake.take() {
                    wake.wake();
                }
            }
        }
    }

    pub(super) fn restore_rooms(&mut self) -> anyhow::Result<()> {
        let read = self.store.sync()?;
        self.pairs.bodies.extend(read.trust().dm_ids());
        let ids: Vec<_> = audiences(read.trust()).collect();
        for a in ids {
            self.rooms(a)?;
        }
        Ok(())
    }

    fn rooms(&mut self, a: AudienceId) -> anyhow::Result<()> {
        let mut after = None;
        let mut latest = BTreeMap::new();
        let read = self.store.sync()?;
        loop {
            let page = read.waiting(a, after)?;
            let Some(last) = page.last() else { break };
            after = Some((last.signer, last.peer));
            for row in page {
                if let Some(n) = row.restart {
                    let mark = latest.entry(row.peer).or_insert(0);
                    *mark = n.max(*mark);
                }
            }
        }
        for (peer, n) in latest {
            self.pair_notice(peer, a, Event::Room(n));
        }
        Ok(())
    }
}
