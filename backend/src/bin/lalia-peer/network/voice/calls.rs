//! Session-local voice state. Only a local command can start or accept a
//! call. Network input can establish evidence, never microphone consent.
use super::*;
use lalia::network_sync::Source;
use lalia_core::voice::{Route as AudioRoute, TIMEOUT, room::MoveRequest};
use lalia_voice::rate::Controller;
use std::collections::VecDeque;

type Links = BTreeMap<EndpointId, Live>;

fn compact(room: &mut Room, links: &Links) {
    let id = room.id();
    room.compact_with(links.values().filter_map(|link| {
        let Lane::Live(line) = &link.voice else {
            return None;
        };
        Some(line.exchanges.get(&id)?.exchange.incoming())
    }));
}

struct Bound {
    tenure: Id,
    source: Source,
    pair: Pair,
    window: quality::Window,
}

struct Joining {
    request: Record,
    issuer: Source,
    proposed: Option<Record>,
}

struct Moving {
    source: Source,
    request: MoveRequest,
    predecessor: Id,
    tip: Id,
}

struct Moved {
    endpoint: EndpointId,
    room: Id,
    tenure: Id,
    until: Option<Duration>,
}

struct Active {
    id: Id,
    tenure: Option<Id>,
    ring: Option<Source>,
    joining: Option<Joining>,
    moving: Option<Moving>,
    direct_peer: Option<(Id, Id)>,
    dialing: Option<Duration>,
    controller: Controller,
    sample: Option<Duration>,
    pairs: BTreeMap<EndpointId, Bound>,
}

impl Active {
    fn new(id: Id) -> Self {
        Self {
            id,
            tenure: None,
            ring: None,
            joining: None,
            moving: None,
            direct_peer: None,
            dialing: None,
            controller: Controller::default(),
            sample: None,
            pairs: BTreeMap::new(),
        }
    }

    fn awaiting_answer(&self) -> bool {
        self.dialing.is_some() && self.direct_peer.is_none()
    }
}

#[derive(Default)]
pub(crate) struct Calls {
    epoch: Option<Instant>,
    after: Option<EndpointId>,
    verifier: Verifier,
    rooms: BTreeMap<Id, Room>,
    // A link can disappear outside the voice driver. Remember where
    // to compact, never a second copy of the reader's proofs.
    readers: BTreeMap<(EndpointId, Id), usize>,
    recent: VecDeque<Id>,
    departed: BTreeSet<Id>,
    contacts_due: Option<Duration>,
    active: Option<Active>,
    revision: Option<Id>,
    blocked: BTreeSet<Id>,
    reason: Option<EndReason>,
    moved_to: Option<Moved>,
    draining: JoinSet<bool>,
    withdrawal_only: bool,
}

impl Calls {
    pub(super) fn serving_departures(&self) -> bool {
        self.withdrawal_only && !self.departed.is_empty()
    }

    pub(super) fn forget_rooms(&mut self) {
        self.active = None;
        self.moved_to = None;
        self.rooms.clear();
        self.readers.clear();
        self.departed.clear();
        self.recent.clear();
        self.contacts_due = None;
    }

    fn rejoin(
        &self,
        links: &Links,
        roster: &Roster,
        blocked: &BTreeSet<Id>,
        now: Duration,
    ) -> Option<Id> {
        let moved = self.moved_to.as_ref()?;
        let room = self.rooms.get(&moved.room)?;
        if now >= moved.until? || !room.awaiting_successor(roster, moved.tenure) {
            return None;
        }
        let own = account(roster, moved.endpoint)?;
        let seats = room.members(roster);
        if seats.iter().any(|m| m.seat.account() == own) {
            return None;
        }
        seats.iter().any(|m| {
            !blocked.contains(&m.seat.account()) &&
                EndpointId::from_bytes(&m.seat.endpoint()).is_ok_and(|ep| {
                    matches!(links.get(&ep).map(|l| &l.voice), Some(Lane::Live(line)) if line.channel.is_open())
                })
        }).then_some(moved.room)
    }

    fn publish_departures(&self, line: &mut Line, access: Permission<'_>, now: Duration) {
        let Some(peer) = line.channel.peer(access, now) else {
            return;
        };
        for &id in &self.departed {
            if self.rooms[&id].peer(peer).is_ok() {
                line.exchanges.entry(id).or_default().publish = true;
            }
        }
    }

    fn drain(&self, line: &mut Line, access: Permission<'_>, now: Duration) {
        for (&id, inventory) in &mut line.exchanges {
            if inventory.pending() {
                let active = self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.id == id && a.tenure.is_some());
                inventory.drain(&mut line.channel, &self.rooms[&id], access, now, active);
            }
        }
    }

    fn withdraw(&mut self, roster: &Roster, key: &SigningKey) -> Option<(Id, Record)> {
        let active = self.active.take()?;
        let room = self.rooms.get_mut(&active.id)?;
        room.cancel();
        let Update::Withdrawal(record) = room.leave_tenure(roster, key, active.tenure?).ok()?
        else {
            return None;
        };
        self.departed.insert(active.id);
        Some((active.id, record))
    }

    #[cfg(test)]
    pub(super) fn expire_direct(&mut self) {
        let deadline = self.active.as_ref().unwrap().dialing.unwrap();
        self.epoch = Some(Instant::now() - deadline);
    }

    #[cfg(test)]
    pub(super) fn advance_to_expiry(&mut self, root: Id) {
        let deadline = self.rooms[&root].deadline().unwrap();
        self.epoch = Some(Instant::now() - deadline);
    }

    #[cfg(test)]
    pub(super) fn advance_to_deadline(&mut self, links: &Links) -> Option<Duration> {
        let deadline = self.deadline(links)?;
        self.epoch = Some(Instant::now() - deadline);
        Some(deadline)
    }

    #[cfg(test)]
    pub(super) fn miss_page(&mut self) {
        *self.epoch.as_mut().unwrap() -= TIMEOUT;
    }

    fn remember(&mut self, id: Id, links: &mut Links) {
        self.recent.retain(|other| *other != id);
        self.recent.push_back(id);
        const RECENT: usize = 64;
        if self.recent.len() <= RECENT {
            return;
        }
        self.recent.pop_front();
        let mut keep: BTreeSet<_> = self.recent.iter().copied().collect();
        keep.extend(self.active.iter().map(|a| a.id));
        keep.extend(links.values_mut().filter_map(|l| l.voice.line()?.announced));
        self.rooms.retain(|root, _| keep.contains(root));
        self.departed.retain(|root| keep.contains(root));
        for line in links.values_mut().filter_map(|l| l.voice.line()) {
            line.exchanges.retain(|root, _| keep.contains(root));
        }
    }

    fn deadline(&self, links: &Links) -> Option<Duration> {
        let lines = links.values().filter_map(|link| match &link.voice {
            Lane::Live(line) => Some(line),
            _ => None,
        });
        // After runner loss only the advertised snapshots are live.
        // Don't wake for abandoned invitations, reservations or media.
        if self.serving_departures() {
            return lines
                .flat_map(|line| line.exchanges.values())
                .filter_map(|x| x.exchange.deadline())
                .min();
        }
        self.rooms
            .values()
            .filter_map(Room::deadline)
            .chain(self.contacts_due)
            .chain(self.moved_to.as_ref().and_then(|m| m.until))
            .chain(self.active.iter().filter_map(|a| a.dialing))
            .chain(
                self.active
                    .iter()
                    .flat_map(|a| a.pairs.values().filter_map(|p| p.pair.deadline())),
            )
            .chain(lines.flat_map(|line| {
                line.exchanges
                    .values()
                    .flat_map(|x| [x.exchange.deadline(), x.resume].into_iter().flatten())
                    .chain(line.channel.introduction_deadline())
            }))
            .min()
    }

    pub(crate) async fn wait(&self, links: &mut Links, launch: &mut Launch) -> Trigger {
        let deadline = self.deadline(links);
        let sample = self.active.as_ref().and_then(|a| a.sample);
        let next = deadline.into_iter().chain(sample).min();
        tokio::select! {
            event = next_link(links, self.after) => event,
            wake = launch.next() => Trigger::Device(wake),
            () = async {
                match self.epoch.zip(next) {
                    Some((epoch, at)) => tokio::time::sleep_until(epoch + at).await,
                    None => std::future::pending().await,
                }
            } => if next == deadline { Trigger::Deadline } else { Trigger::Sample },
        }
    }
}

#[derive(Clone, Copy)]
struct Context<'a> {
    local: EndpointId,
    roster: &'a Roster,
    blocked: &'a BTreeSet<Id>,
    key: &'a SigningKey,
    now: Duration,
}

impl Context<'_> {
    fn access<'a>(&'a self, call: &'a Call) -> Permission<'a> {
        Permission {
            call,
            roster: self.roster,
            blocked: self.blocked,
            unrestricted: true,
        }
    }
}

struct Driver<'a> {
    ctx: Context<'a>,
    state: &'a mut Calls,
    runner: &'a mut Runner,
    links: &'a mut Links,
}

fn live(links: &Links, source: Source) -> Option<&Channel> {
    let Lane::Live(line) = &links.get(&source.endpoint)?.voice else {
        return None;
    };
    (line.channel.source() == source && line.channel.is_open()).then_some(&line.channel)
}

fn discoverable(links: &Links, id: Id, members: &[Member], blocked: &BTreeSet<Id>) -> bool {
    members.iter().any(|member| {
        !blocked.contains(&member.seat.account())
            && EndpointId::from_bytes(&member.seat.endpoint())
                .ok()
                .and_then(|ep| links.get(&ep))
                .is_some_and(|link| {
                    matches!(&link.voice, Lane::Live(line)
                    if line.announced == Some(id) && line.channel.is_open())
                })
    })
}

fn account(roster: &Roster, endpoint: EndpointId) -> Option<Id> {
    roster.stable_account(&roster.active(endpoint.as_bytes())?.account)
}

fn movable(
    links: &Links,
    room: &Room,
    members: &[Member],
    roster: &Roster,
    local: EndpointId,
    blocked: &BTreeSet<Id>,
) -> Option<(Id, EndpointId)> {
    let own = account(roster, local)?;
    let sibling = members.iter().find(|m| m.seat.account() == own)?;
    let endpoint = EndpointId::from_bytes(&sibling.seat.endpoint()).ok()?;
    if endpoint == local
        || blocked.contains(&own)
        || room.root().audience() != Audience::General
            && !members
                .iter()
                .any(|m| m.seat.account() != own && !blocked.contains(&m.seat.account()))
    {
        return None;
    }
    let Lane::Live(line) = &links.get(&endpoint)?.voice else {
        return None;
    };
    (line.announced == Some(room.id()) && line.channel.is_open())
        .then_some((sibling.tenure, endpoint))
}

impl Session<'_> {
    pub(super) fn serve_departures(&mut self) {
        let calls = &mut self.calls;
        let roster = &self.directory.roster;
        let blocked = self.direct.blocked();
        if calls.withdrawal_only
            && calls.revision == Some(roster.tip())
            && &calls.blocked == blocked
        {
            return;
        }
        calls.withdrawal_only = true;
        calls.revision = Some(roster.tip());
        calls.blocked.clone_from(blocked);
        let leave = calls.withdraw(roster, &self.key);
        calls.contacts_due = None;
        calls.rooms.retain(|id, _| calls.departed.contains(id));
        calls.readers.clear();
        for room in calls.rooms.values_mut() {
            room.compact();
        }
        calls.recent.clear();
        let access = Permission {
            call: &Call::default(),
            roster,
            blocked,
            unrestricted: true,
        };
        let now = calls.epoch.map_or(Duration::ZERO, |epoch| epoch.elapsed());
        for link in self.links.values_mut() {
            if !permitted(&self.directory, &link.connection) {
                continue;
            }
            let Some(line) = link.voice.line() else {
                continue;
            };
            line.announced = None;
            line.exchanges.clear();
            calls.publish_departures(line, access, now);
            if let Some((id, record)) = &leave
                && line.exchanges.contains_key(id)
            {
                line.channel.signal(
                    &calls.rooms[id],
                    access,
                    now,
                    Message::Leave {
                        record: record.clone(),
                    },
                );
                line.leaving = leave.clone();
            }
        }
    }

    // The device is gone. Only serve immutable evidence on the original
    // network; never run the invitation, admission or media handlers.
    fn departure_event(&mut self, trigger: Trigger) {
        let calls = &mut self.calls;
        let now = calls.epoch.map_or(Duration::ZERO, |epoch| epoch.elapsed());
        if matches!(trigger, Trigger::Deadline) {
            for line in self.links.values_mut().filter_map(|l| l.voice.line()) {
                for inventory in line.exchanges.values_mut() {
                    inventory.exchange.expire(now);
                }
            }
            return;
        }
        let Trigger::Link(endpoint, input) = trigger else {
            return;
        };
        calls.after = Some(endpoint);
        let Some(line) = self.links.get_mut(&endpoint).and_then(|l| l.voice.line()) else {
            return;
        };
        let access = Permission {
            call: &Call::default(),
            roster: &self.directory.roster,
            blocked: self.direct.blocked(),
            unrestricted: true,
        };
        let Some(mut input) = input else {
            calls.publish_departures(line, access, now);
            return;
        };
        if input.writable() {
            calls.drain(line, access, now);
            return;
        }
        let Some(signal) = line.channel.take_signal(&mut input, access) else {
            return;
        };
        let id = signal.root;
        match signal.message {
            Message::Left { withdrawal } => line.acknowledge(id, withdrawal, access.roster),
            Message::Fetch { .. } | Message::Refresh | Message::RootFetch { .. } => {
                if let Some(room) = calls.rooms.get_mut(&id)
                    && let Some(inventory) = line.exchanges.get_mut(&id)
                    && let Some(peer) = line.channel.peer(access, now)
                    && room.peer(peer).is_ok()
                    && let Ok((Some(reply), _)) =
                        inventory
                            .exchange
                            .receive(room, &mut calls.verifier, peer, signal)
                {
                    line.channel.signal(room, access, now, reply);
                }
            }
            _ => {}
        }
    }

    // Also works after an I/O error has destroyed the runner. Only the
    // pinned signed tenure is needed, never a microphone or output permit.
    pub(super) fn retire_voice(&mut self) {
        let roster = &self.directory.roster;
        let final_leave = self.calls.withdraw(roster, &self.key);
        let access = Permission {
            call: &Call::default(),
            roster,
            blocked: self.direct.blocked(),
            unrestricted: true,
        };
        let deadline = Instant::now() + Duration::from_secs(1);
        let now = self
            .calls
            .epoch
            .map_or(Duration::ZERO, |epoch| epoch.elapsed());
        for link in self.links.values_mut() {
            let Lane::Live(line) = std::mem::replace(&mut link.voice, Lane::Closed) else {
                continue;
            };
            if permitted(&self.directory, &link.connection)
                && let Some((root, record)) = final_leave.clone().or(line.leaving)
                && let Some(room) = self.calls.rooms.get(&root)
                && let Some(drain) = line.channel.finish_leave(room, access, now, record)
            {
                self.calls.draining.spawn(async move {
                    tokio::time::timeout_at(deadline, drain)
                        .await
                        .unwrap_or(false)
                });
            }
        }
    }

    pub(crate) async fn shutdown_voice(&mut self) -> usize {
        self.runner.disable();
        self.retire_voice();
        let mut acknowledged = 0;
        while let Some(result) = self.calls.draining.join_next().await {
            match result {
                Ok(true) => acknowledged += 1,
                Ok(false) => {}
                Err(error) => eprintln!("Voice withdrawal failed: {error}"),
            }
        }
        acknowledged
    }

    fn driver(&mut self) -> Option<Driver<'_>> {
        let Launch::Connected(runner) = &mut self.runner else {
            return None;
        };
        let now = self.calls.epoch.get_or_insert_with(Instant::now).elapsed();
        Some(Driver {
            ctx: Context {
                local: self.local,
                roster: &self.directory.roster,
                blocked: self.direct.blocked(),
                key: &self.key,
                now,
            },
            runner,
            state: &mut self.calls,
            links: &mut self.links,
        })
    }

    pub(super) fn refresh_voice(&mut self) {
        let Some(mut d) = self.driver() else {
            return;
        };
        let changed =
            d.state.revision != Some(d.ctx.roster.tip()) || &d.state.blocked != d.ctx.blocked;
        let lost = d.state.active.as_ref().is_some_and(|a| {
            a.ring
                .into_iter()
                .chain(a.joining.iter().map(|j| j.issuer))
                .chain(a.moving.iter().map(|m| m.source))
                .chain(a.pairs.values().map(|p| p.source))
                .any(|source| live(d.links, source).is_none())
        });
        if changed {
            d.state.revision = Some(d.ctx.roster.tip());
            d.state.blocked.clone_from(d.ctx.blocked);
            for room in d.state.rooms.values_mut() {
                room.refresh(d.ctx.roster);
            }
            let access = d.ctx.access(d.runner.call());
            for line in d.links.values_mut().filter_map(|l| l.voice.line()) {
                let Some(peer) = line.channel.peer(access, d.ctx.now) else {
                    line.exchanges.clear();
                    continue;
                };
                if let Some(id) = line.announced
                    && !line.exchanges.contains_key(&id)
                {
                    line.exchanges.entry(id).or_default().refresh = true;
                }
                line.exchanges.retain(|id, inventory| {
                    if inventory.needs_controls {
                        inventory.needs_controls = false;
                        inventory.resume = Some(d.ctx.now);
                    }
                    d.state.rooms[id].peer(peer).is_ok()
                });
            }
        }
        let mut released = BTreeSet::new();
        d.state.readers.retain(|&(endpoint, id), connection| {
            if let Some(line) = d.links.get_mut(&endpoint).and_then(|l| l.voice.line())
                && line.channel.source().connection == *connection
                && line
                    .exchanges
                    .get(&id)
                    .is_some_and(|i| i.exchange.incoming().pins_proofs())
            {
                return true;
            }
            released.insert(id);
            false
        });
        for id in released {
            if let Some(room) = d.state.rooms.get_mut(&id) {
                compact(room, d.links);
            }
        }
        if (changed || lost) && d.refresh().is_err() {
            self.runner.disable();
        }
    }

    pub(crate) fn voice_event(&mut self, trigger: Trigger) -> bool {
        let Some(mut d) = self.driver() else {
            if self.calls.serving_departures() {
                self.departure_event(trigger);
                return false;
            }
            return true;
        };
        match d.event(trigger) {
            Ok(changed) => changed,
            Err(_) => {
                self.runner.disable();
                true
            }
        }
    }

    pub(crate) fn voice_command(&mut self, command: Value) -> std::result::Result<(), String> {
        if !self.voice_eligible() {
            return Err("Voice is unavailable for this profile.".into());
        }
        let Some(mut d) = self.driver() else {
            return Err("Voice devices are not connected.".into());
        };
        let result = d.command(command);
        if let Err(error) = result {
            if let Some(reason) = error.downcast_ref::<io::Error>() {
                let message = format!("Voice devices disconnected: {reason}.");
                self.runner.disable();
                return Err(message);
            }
            return Err(error.to_string());
        }
        Ok(())
    }

    pub(crate) fn voice_view(&self, snapshot: &mut Value) {
        let Launch::Connected(runner) = &self.runner else {
            return;
        };
        let call = runner.call();
        let phase = match call.phase() {
            Phase::Idle => "idle",
            Phase::Ringing => "ringing",
            Phase::Connecting => "connecting",
            Phase::Listening => "listening",
            Phase::Preparing(_) => "preparing",
            Phase::Talking(_) => "talking",
            Phase::Deafened => "deafened",
            Phase::Suspended { .. } => "suspended",
        };
        let active = self.calls.active.as_ref();
        let blocked = self.direct.blocked();
        let roster = &self.directory.roster;
        let rejoin = self.calls.epoch.and_then(|epoch| {
            self.calls
                .rejoin(&self.links, roster, blocked, epoch.elapsed())
        });
        let output = call.route();
        snapshot["voice_call"] = json!({
            "generation": call.generation().number(), "phase": phase,
            "root": active.map(|a| hex::encode(a.id)),
            "output": output.is_some(),
            "route": output.map(|route| match route {
                AudioRoute::Headphones => "headphones",
                AudioRoute::MonoEchoControlled => "mono_aec",
                AudioRoute::ListenOnly => "listen_only",
            }),
            "interval": output.map(|_| call.listening_interval()),
            "dialing": active.is_some_and(Active::awaiting_answer),
            "ended": self.calls.reason.map(|r| format!("{r:?}")),
            "moved_to": self.calls.moved_to.as_ref().map(|m| hex::encode(m.endpoint.as_bytes())),
            "rejoin": rejoin.map(hex::encode),
        });
        let mut rooms = Vec::new();
        for (&id, room) in &self.calls.rooms {
            let root = room.root();
            let general = root.audience() == Audience::General;
            let seats = room.members(roster);
            let moving = movable(&self.links, room, &seats, roster, self.local, blocked);
            if active.is_none_or(|a| a.id != id)
                && moving.is_none()
                && rejoin != Some(id)
                && (!general || !discoverable(&self.links, id, &seats, blocked))
            {
                continue;
            }
            let target = if general {
                GENERAL_CHAT.to_owned()
            } else if let Some(peer) =
                account(roster, self.local).and_then(|own| root.direct_peer(own))
                && !blocked.contains(&peer)
            {
                format!("@{}", hex::encode(peer))
            } else {
                continue;
            };
            let members: Vec<_> = seats
                .into_iter()
                .map(|member| {
                    let ep = member.seat.endpoint();
                    let ready = active.filter(|a| a.id == id).is_some_and(|a| {
                        a.pairs
                            .values()
                            .any(|p| p.tenure == member.tenure && p.pair.binding().is_some())
                    });
                    json!({"account":hex::encode(member.seat.account()), "endpoint":hex::encode(ep),
                    "bookkeeper":member.bookkeeper == member.tenure, "ready":ready})
                })
                .collect();
            if !members.is_empty() {
                rooms.push(
                    json!({"root":hex::encode(id), "general":general, "members":members,
                    "target":target, "limit":root.audience().limit(),
                    "movable":moving.map(|(tenure, _)| hex::encode(tenure))}),
                );
            }
        }
        snapshot["voice_rooms"] = rooms.into();
    }
}

impl Driver<'_> {
    fn sample(&mut self) -> io::Result<()> {
        let Some(active) = &mut self.state.active else {
            return Ok(());
        };
        let Phase::Talking(mic) = self.runner.call().phase() else {
            active.sample = None;
            return Ok(());
        };
        const INTERVAL: Duration = Duration::from_secs(1);
        let starting = active.sample.is_none();
        let mut reset = active.sample.is_none_or(|at| self.ctx.now >= at + INTERVAL);
        active.sample = Some(self.ctx.now + INTERVAL);
        let mut paths = Vec::new();
        for bound in active.pairs.values_mut() {
            if starting || bound.pair.binding().is_none() {
                bound.window = quality::Window::default();
            }
            if bound.pair.binding().is_some() && live(self.links, bound.source).is_some() {
                match bound
                    .window
                    .sample(&self.links[&bound.source.endpoint].connection)
                {
                    Some(path) => paths.push(path),
                    None => reset = true,
                }
            }
        }
        let controller = &mut active.controller;
        let before = (controller.rate(), controller.loss_percent());
        if reset {
            controller.migrated();
        } else {
            controller.observe(&paths);
        }
        let after = (controller.rate(), controller.loss_percent());
        if after != before || starting && after != (Default::default(), 0) {
            self.runner.rate(mic, controller)?;
        }
        Ok(())
    }

    fn event(&mut self, trigger: Trigger) -> io::Result<bool> {
        match trigger {
            Trigger::Sample => {
                self.sample()?;
                return Ok(false);
            }
            Trigger::Device(None) => {}
            Trigger::Device(Some(wake)) => {
                let update = self.runner.dispatch(wake, |call, source, permit| {
                    let Some(bound) = self
                        .state
                        .active
                        .as_ref()
                        .and_then(|a| a.pairs.get(&source.endpoint))
                    else {
                        return false;
                    };
                    bound.source == source
                        && live(self.links, source).is_some_and(|ch| {
                            ch.permits_render(&bound.pair, self.ctx.access(call), permit)
                        })
                })?;
                if let Some((mic, packet)) = update.encoded {
                    let mut changed = false;
                    if let Some(active) = &mut self.state.active {
                        for (&ep, bound) in &mut active.pairs {
                            let Some(binding) = bound.pair.binding() else {
                                continue;
                            };
                            let Some(line) = self.links.get_mut(&ep).and_then(|l| l.voice.line())
                            else {
                                continue;
                            };
                            if line.channel.source() != bound.source {
                                continue;
                            }
                            let frame = Frame {
                                sequence: packet.sequence(),
                                opus: packet.opus(),
                            };
                            let (effects, _) = line.channel.send(
                                &mut bound.pair,
                                self.ctx.access(self.runner.call()),
                                binding,
                                mic,
                                frame,
                                self.ctx.now,
                            );
                            changed |= effects.disabled.is_some()
                                || effects.reconcile
                                || effects.flush.is_some();
                            if let Some(old) = effects.flush {
                                bound.window = quality::Window::default();
                                self.runner.flush(old)?;
                            }
                        }
                    }
                    if changed {
                        self.refresh()?;
                    }
                    return Ok(changed);
                }
                if update.effects.is_empty() && update.ready.is_none() {
                    return Ok(false);
                }
                self.effects(&update.effects)?;
            }
            Trigger::Link(endpoint, input) => {
                self.state.after = Some(endpoint);
                if input.is_none()
                    && let Some(line) = self.links.get_mut(&endpoint).and_then(|l| l.voice.line())
                {
                    // A peer that missed our departure knows the root.
                    // A digest lets it fetch the proof without rediscovering
                    // an inactive room or ringing on a new connection.
                    self.state.publish_departures(
                        line,
                        self.ctx.access(self.runner.call()),
                        self.ctx.now,
                    );
                }
                if let Some(mut input) = input {
                    let Some(line) = self.links.get_mut(&endpoint).and_then(|l| l.voice.line())
                    else {
                        return Ok(false);
                    };
                    let access = self.ctx.access(self.runner.call());
                    if input.writable() {
                        self.state.drain(line, access, self.ctx.now);
                        return Ok(false);
                    } else if let Some(signal) = line.channel.take_signal(&mut input, access) {
                        let id = signal.root;
                        let before = matches!(
                            signal.message,
                            Message::Leave { .. }
                                | Message::Retire { .. }
                                | Message::Replacement { .. }
                        )
                        .then(|| self.state.rooms.get(&id).map_or(0, Room::extra_terminals));
                        let changed = self.control(endpoint, signal)?;
                        // Release newly superseded variants even on a losing
                        // move, without walking the room again on replay.
                        if let Some(before) = before
                            && let Some(room) = self.state.rooms.get_mut(&id)
                            && room.extra_terminals() > before
                        {
                            compact(room, self.links);
                        }
                        if !changed {
                            return Ok(false);
                        }
                    } else {
                        let Some(bound) = self
                            .state
                            .active
                            .as_mut()
                            .and_then(|a| a.pairs.get_mut(&endpoint))
                            .filter(|p| p.source == line.channel.source())
                        else {
                            return Ok(false);
                        };
                        let before = bound.pair.binding();
                        let (effects, received) =
                            line.channel
                                .apply(&mut bound.pair, access, &input, self.ctx.now);
                        if let Some(old) = effects.flush {
                            bound.window = quality::Window::default();
                            self.runner.flush(old)?;
                        }
                        if let Some(packet) = received {
                            self.runner.receive(packet);
                        }
                        if before == bound.pair.binding()
                            && !effects.reconcile
                            && effects.disabled.is_none()
                        {
                            return Ok(false);
                        }
                    }
                }
            }
            Trigger::Deadline => {
                if let Some(moved) = &mut self.state.moved_to
                    && moved.until.is_some_and(|until| self.ctx.now >= until)
                {
                    moved.until = None;
                }
                for line in self.links.values_mut().filter_map(|l| l.voice.line()) {
                    line.channel.expire_introduction(self.ctx.now);
                    for inventory in line.exchanges.values_mut() {
                        inventory.refresh |= inventory.exchange.expire(self.ctx.now);
                        if inventory.resume.is_some_and(|at| self.ctx.now >= at) {
                            inventory.resume = None;
                            inventory.refresh = true;
                        }
                    }
                }
                if self.state.contacts_due.is_some_and(|at| self.ctx.now >= at) {
                    self.state.contacts_due = None;
                    for room in self.state.rooms.values_mut() {
                        if let Ok(Some(due)) = room.resume_contacts(
                            &mut self.state.verifier,
                            self.ctx.roster,
                            self.ctx.now,
                        ) {
                            self.state.contacts_due =
                                Some(due.min(self.state.contacts_due.unwrap_or(due)));
                        }
                    }
                }
                let access = self.ctx.access(self.runner.call());
                for room in self.state.rooms.values_mut() {
                    if room.deadline().is_none_or(|at| at > self.ctx.now) {
                        continue;
                    }
                    for release in room.expire(self.ctx.now) {
                        if let Ok(endpoint) = EndpointId::from_bytes(&release.endpoint)
                            && let Some(line) =
                                self.links.get_mut(&endpoint).and_then(|l| l.voice.line())
                            && let Some(peer) = line.channel.peer(access, self.ctx.now)
                            && let Some(record) = release.for_peer(room, peer)
                        {
                            line.exchanges.entry(room.id()).or_default().abandon = Some(record);
                        }
                    }
                }
            }
        }
        self.refresh()?;
        Ok(true)
    }

    fn control(&mut self, endpoint: EndpointId, signal: Signal) -> io::Result<bool> {
        let Some(line) = self.links.get_mut(&endpoint).and_then(|l| l.voice.line()) else {
            return Ok(false);
        };
        let access = self.ctx.access(self.runner.call());
        let id = signal.root;
        let source = line.channel.source();
        let new = !self.state.rooms.contains_key(&id);
        let signal = if new {
            let Ok(Some(intro)) =
                line.channel
                    .introduce(&mut self.state.verifier, access, self.ctx.now, signal)
            else {
                return Ok(false);
            };
            if let Some(account) = intro.caller {
                let effects = self.runner.invite(account, intro.elapsed)?;
                self.effects(&effects)?;
                if !effects.contains(&Effect::Ring) {
                    return Ok(false);
                }
                self.state.rooms.insert(id, intro.room);
                self.state.remember(id, self.links);
                let mut active = Active::new(id);
                active.ring = Some(source);
                self.state.active = Some(active);
                self.state.reason = None;
                self.state.moved_to = None;
                return Ok(true);
            }
            if intro.room.root().audience() != Audience::General
                && account(self.ctx.roster, self.ctx.local)
                    .is_none_or(|own| account(self.ctx.roster, endpoint) != Some(own))
            {
                return Ok(false);
            }
            self.state.rooms.insert(id, intro.room);
            intro.signal
        } else {
            signal
        };
        let Some(peer) = line.channel.peer(access, self.ctx.now) else {
            return Ok(false);
        };
        let room = self.state.rooms.get_mut(&id).unwrap();
        let Ok(remote) = room.peer(peer) else {
            return Ok(false);
        };
        let announced = matches!(signal.message, Message::Announce { .. })
            && (room.root().audience() == Audience::General
                || Some(remote.account()) == account(self.ctx.roster, self.ctx.local))
            && line.announced != Some(id);
        if announced {
            line.announced = Some(id);
        }
        let active = self.state.active.as_mut().filter(|a| a.id == id);
        match signal.message {
            Message::Invite { .. } => return Ok(false),
            Message::Move { record } => {
                if Some(remote.account()) != account(self.ctx.roster, self.ctx.local)
                    || !line.channel.room_capacity()
                {
                    return Ok(false);
                }
                let refuse = |room: &Room, channel: &mut Channel| {
                    if let Ok(request) = record.verified_id(self.ctx.roster) {
                        channel.signal(room, access, self.ctx.now, Message::Busy { request });
                    }
                    Ok(false)
                };
                let Some(active) = active.filter(|a| a.dialing.is_none()) else {
                    return refuse(room, &mut line.channel);
                };
                let Some(tenure) = active
                    .tenure
                    .filter(|&t| Some(t) == room.local_tenure(self.ctx.roster))
                else {
                    return refuse(room, &mut line.channel);
                };
                // Only membership is needed. The checked move keeps the
                // projection borrowed while we close the runner's gates.
                let idle = Call::default();
                let Some(peer) = line.channel.peer(self.ctx.access(&idle), self.ctx.now) else {
                    return Ok(false);
                };
                let Ok(transfer) = room.hand_over(&mut self.state.verifier, peer, &record) else {
                    return refuse(room, &mut line.channel);
                };
                let effects = self.runner.step(
                    self.runner.call().generation(),
                    Intent::End(EndReason::Replaced),
                )?;
                let access = self.ctx.access(self.runner.call());
                if let Ok(record) = transfer.retire(self.ctx.key) {
                    // The requester gets the first available reply slot.
                    line.channel.signal(
                        room,
                        access,
                        self.ctx.now,
                        Message::Retire {
                            record: record.clone(),
                        },
                    );
                    self.state.departed.insert(id);
                    for other in self.links.values_mut().filter_map(|l| l.voice.line()) {
                        if other.channel.source() != source {
                            other.channel.signal(
                                room,
                                access,
                                self.ctx.now,
                                Message::Retire {
                                    record: record.clone(),
                                },
                            );
                        }
                        other.exchanges.entry(id).or_default().publish = true;
                    }
                    active.tenure = None;
                    self.state.moved_to = Some(Moved {
                        endpoint,
                        room: id,
                        tenure,
                        until: Some(self.ctx.now + TIMEOUT),
                    });
                }
                self.effects(&effects)?;
            }
            Message::Left { withdrawal } => {
                line.acknowledge(id, withdrawal, self.ctx.roster);
                return Ok(false);
            }
            Message::Abandon { record } => {
                let Some(joining) = active.and_then(|a| a.joining.as_ref()).filter(|j| {
                    j.issuer == source
                        && j.proposed
                            .as_ref()
                            .is_some_and(|p| room.abandoned(peer, &record, p).is_ok())
                }) else {
                    return Ok(false);
                };
                let request = joining.request.clone();
                if !self.send_request(id, request) {
                    self.end(EndReason::Refused)?;
                }
            }
            Message::Join { record } => {
                if active.is_none() {
                    return Ok(false);
                }
                let reply =
                    match room.propose(&mut self.state.verifier, peer, self.ctx.key, &record) {
                        Ok(record) => Message::Proposal { record },
                        Err(reason @ (Error::Busy | Error::Full)) => {
                            let Ok(request) = record.verified_id(self.ctx.roster) else {
                                return Ok(false);
                            };
                            if reason == Error::Full {
                                Message::Full { request }
                            } else {
                                Message::Busy { request }
                            }
                        }
                        _ => return Ok(false),
                    };
                line.channel.signal(room, access, self.ctx.now, reply);
                return Ok(false);
            }
            Message::Busy { request } | Message::Full { request } => {
                if matches!(signal.message, Message::Busy { .. })
                    && active
                        .as_ref()
                        .and_then(|a| a.moving.as_ref())
                        .is_some_and(|m| {
                            m.source == source
                                && m.request.record().verified_id(self.ctx.roster) == Ok(request)
                        })
                {
                    self.end(EndReason::Refused)?;
                    return Ok(true);
                }
                let Some(joining) = active.and_then(|a| a.joining.as_ref()).filter(|j| {
                    j.issuer == source && j.request.verified_id(self.ctx.roster) == Ok(request)
                }) else {
                    return Ok(false);
                };
                let request = joining.request.clone();
                if !self.send_request(id, request) {
                    self.end(if matches!(signal.message, Message::Full { .. }) {
                        EndReason::Full
                    } else {
                        EndReason::Refused
                    })?;
                }
            }
            Message::Proposal { record } => {
                let Some(active) =
                    active.filter(|a| a.joining.as_ref().is_some_and(|j| j.issuer == source))
                else {
                    return Ok(false);
                };
                if let Err(error) = room.confirm(peer, self.ctx.key, &record) {
                    if error == Error::Reconcile {
                        active.joining.as_mut().unwrap().proposed = Some(record);
                        line.exchanges.entry(id).or_default().refresh = true;
                    }
                    return Ok(false);
                }
                active.joining = None;
                self.confirm(id)?;
            }
            Message::Leave { record } => {
                let update = Update::Withdrawal(record);
                let Ok(changed) = room.receive(&mut self.state.verifier, peer, &update, &[]) else {
                    return Ok(false);
                };
                if let Update::Withdrawal(record) = update
                    && let Ok(withdrawal) = record.verified_id(self.ctx.roster)
                {
                    line.channel
                        .signal(room, access, self.ctx.now, Message::Left { withdrawal });
                }
                return Ok(changed);
            }
            Message::Replacement {
                retirement,
                acceptance,
            } => {
                let update = Update::Replacement {
                    retirement,
                    acceptance,
                };
                return Ok(room.receive(&mut self.state.verifier, peer, &update, &[]) == Ok(true));
            }
            Message::Retire { record } => {
                if let Some(active) = active
                    && let Some(moving) = &active.moving
                    && moving.source == source
                    && let Ok(Update::Replacement {
                        retirement,
                        acceptance,
                    }) = room.accept_move(
                        &mut self.state.verifier,
                        peer,
                        self.ctx.key,
                        &moving.request,
                        &record,
                    )
                {
                    active.moving = None;
                    // A full-size retirement plus the fixed-size acceptance
                    // fits one control. Longer future formats use inventory.
                    if acceptance.wire.len() <= 512 {
                        for line in self.links.values_mut().filter_map(|l| l.voice.line()) {
                            line.channel.signal(
                                room,
                                access,
                                self.ctx.now,
                                Message::Replacement {
                                    retirement: retirement.clone(),
                                    acceptance: acceptance.clone(),
                                },
                            );
                        }
                    }
                    self.confirm(id)?;
                    return Ok(true);
                }
                if room.receive(
                    &mut self.state.verifier,
                    peer,
                    &Update::Retirement(record),
                    &[],
                ) != Ok(true)
                {
                    return Ok(false);
                }
            }
            _ => {
                let inventory = line.exchanges.entry(id).or_default();
                // Only pages can mutate the room. Even a rejected page
                // may have applied a retirement before a bad acceptance.
                let mut changed = matches!(signal.message, Message::Page { .. });
                let mut finished = false;
                let result =
                    inventory
                        .exchange
                        .receive(room, &mut self.state.verifier, peer, signal);
                if let Ok((reply, progress)) = result {
                    changed = progress.changed;
                    if let Some(reply) = reply {
                        line.channel.signal(room, access, self.ctx.now, reply);
                    }
                    match progress.deferred {
                        Some(Error::Backpressure { resume, .. }) => {
                            inventory.resume = Some(resume.min(inventory.resume.unwrap_or(resume)));
                            self.state.contacts_due =
                                Some(resume.min(self.state.contacts_due.unwrap_or(resume)));
                        }
                        Some(Error::MissingControls) => inventory.needs_controls = true,
                        _ => {}
                    }
                    finished = progress.finished;
                } else if matches!(result, Err(Error::Expired)) {
                    // This page won the race with Trigger::Deadline.
                    inventory.refresh = true;
                }
                if inventory.exchange.incoming().pins_proofs() {
                    self.state.readers.insert((endpoint, id), source.connection);
                } else {
                    finished |= self.state.readers.remove(&(endpoint, id)).is_some();
                }
                if finished {
                    compact(room, self.links);
                }
                if new {
                    self.state.remember(id, self.links);
                }
                return Ok(new || announced || changed);
            }
        }
        Ok(true)
    }

    fn refresh(&mut self) -> io::Result<()> {
        let Some(active) = &mut self.state.active else {
            return Ok(());
        };
        let id = active.id;
        let room = self.state.rooms.get_mut(&id).unwrap();
        let access = self.ctx.access(self.runner.call());
        if let Some(tenure) = active.tenure {
            if let Some(reason) = room.loss(self.ctx.roster, tenure) {
                return self.end(reason);
            }
            let peers = self
                .links
                .values_mut()
                .filter_map(|l| l.voice.line()?.channel.peer(access, self.ctx.now));
            match room.sync_contacts(
                &mut self.state.verifier,
                self.ctx.roster,
                self.ctx.key,
                peers,
                self.ctx.now,
            ) {
                Ok(Some(due)) => {
                    self.state.contacts_due = Some(due.min(self.state.contacts_due.unwrap_or(due)))
                }
                Ok(None) => {}
                Err(_) => return self.end(EndReason::AuthorityLost),
            }
        }
        let connected = |s| {
            live(self.links, s)
                .and_then(|c| c.peer(access, self.ctx.now))
                .is_some_and(|p| room.peer(p).is_ok())
        };
        let members = room.members(self.ctx.roster);
        if let Some(moving) = &active.moving {
            if !connected(moving.source) {
                self.end(EndReason::Disconnected)?;
            } else if moving.tip != self.ctx.roster.tip()
                || !members.iter().any(|m| m.tenure == moving.predecessor)
                    && !room.awaiting_successor(self.ctx.roster, moving.predecessor)
            {
                self.end(EndReason::AuthorityLost)?;
            }
            return Ok(());
        }
        if let Some(source) = active.ring {
            if !connected(source)
                || members.len() > 1
                || !members
                    .iter()
                    .any(|m| m.seat.endpoint() == *source.endpoint.as_bytes())
            {
                self.end(EndReason::Disconnected)?;
            }
            return Ok(());
        }
        if let Some(joining) = &active.joining {
            if !connected(joining.issuer)
                || !members
                    .iter()
                    .any(|m| m.seat.endpoint() == *joining.issuer.endpoint.as_bytes())
            {
                let request = joining.request.clone();
                if !self.send_request(id, request) {
                    self.end(EndReason::Disconnected)?;
                }
            } else if let Some(proposal) = &joining.proposed
                && let Some(peer) =
                    live(self.links, joining.issuer).and_then(|c| c.peer(access, self.ctx.now))
                && room.confirm(peer, self.ctx.key, proposal).is_ok()
            {
                active.joining = None;
                self.confirm(id)?;
                return self.refresh();
            }
            return Ok(());
        }
        let Some(own) = members
            .iter()
            .find(|m| m.seat.endpoint() == *self.ctx.local.as_bytes())
        else {
            return self.end(EndReason::AuthorityLost);
        };
        let scope = match room.root().audience() {
            Audience::General => Scope::General,
            Audience::Direct { recipient } => {
                let remote = members.iter().find(|m| m.tenure != own.tenure);
                if remote.is_some_and(|m| self.ctx.blocked.contains(&m.seat.account()))
                    || self.ctx.blocked.contains(&recipient)
                    || (recipient != own.seat.account()
                        && self
                            .ctx
                            .roster
                            .direct_peer(self.ctx.local.as_bytes(), recipient)
                            .is_none())
                {
                    return self.end(EndReason::AuthorityLost);
                }
                if active.dialing.is_some_and(|at| self.ctx.now >= at) {
                    return self.end(EndReason::Expired);
                }
                if let Some(peer) = remote {
                    active.direct_peer = Some((peer.tenure, peer.seat.account()));
                    active.dialing = None;
                } else {
                    if let Some((old, account)) = active.direct_peer {
                        if self.ctx.blocked.contains(&account)
                            || !room.awaiting_successor(self.ctx.roster, old)
                        {
                            return self.end(EndReason::Disconnected);
                        }
                        active.dialing.get_or_insert(self.ctx.now + TIMEOUT);
                    }
                    if active.dialing.is_none() {
                        return self.end(EndReason::Disconnected);
                    }
                }
                Scope::Direct
            }
        };
        // A removed connection may no longer have a Channel. Flush its
        // original permit before binding a replacement, even on equal IDs.
        let mut old = std::mem::take(&mut active.pairs);
        let mut flush = Vec::new();
        for (&ep, pair) in &old {
            if (!connected(pair.source)
                || !members
                    .iter()
                    .any(|m| m.tenure == pair.tenure && m.seat.endpoint() == *ep.as_bytes()))
                && let Some(binding) = pair.pair.binding()
            {
                flush.push(binding);
            }
        }
        for binding in flush {
            self.runner.flush(binding)?;
        }
        let digest = room.digest();
        for (&ep, link) in self.links.iter_mut() {
            let Some(line) = link.voice.line() else {
                continue;
            };
            let access = self.ctx.access(self.runner.call());
            let Some(peer) = line.channel.peer(access, self.ctx.now) else {
                continue;
            };
            let Ok(grant) = room.peer(peer) else { continue };
            if active.dialing.is_some() {
                continue;
            }
            let inventory = line.exchanges.entry(id).or_default();
            if inventory.sent != Some(digest) {
                inventory.publish = true;
                inventory.drain(&mut line.channel, room, access, self.ctx.now, true);
            }
            let Some(remote) = members
                .iter()
                .find(|m| m.seat.endpoint() == grant.endpoint())
            else {
                continue;
            };
            let source = line.channel.source();
            let mut bound = if let Some(bound) = old
                .remove(&ep)
                .filter(|p| p.source == source && p.tenure == remote.tenure)
            {
                bound
            } else {
                let Some(mut pair) = Pair::new(
                    access,
                    room.root().call(),
                    scope,
                    own.seat.clone(),
                    remote.seat.clone(),
                ) else {
                    continue;
                };
                let _ = line.channel.offer(&mut pair, access, self.ctx.now);
                Bound {
                    tenure: remote.tenure,
                    source,
                    pair,
                    window: quality::Window::default(),
                }
            };
            let effects = line.channel.check(&mut bound.pair, access, self.ctx.now);
            if let Some(binding) = effects.flush {
                bound.window = quality::Window::default();
                self.runner.flush(binding)?;
            }
            self.runner.bind(
                &line.channel,
                &bound.pair,
                self.ctx.roster,
                self.ctx.blocked,
                true,
            )?;
            active.pairs.insert(ep, bound);
        }
        Ok(())
    }

    fn command(&mut self, command: Value) -> Result<()> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Command {
            #[serde(rename = "op")]
            _op: String,
            #[serde(rename = "seq")]
            _seq: Option<u64>,
            generation: u64,
            action: String,
            interval: Option<u64>,
            target: Option<String>,
            root: Option<String>,
        }
        let cmd: Command = serde_json::from_value(command)?;
        let generation = self.runner.call().generation();
        if generation.number() != cmd.generation {
            return Err("That call has changed.".into());
        }
        if cmd.interval != (cmd.action == "unmute").then(|| self.runner.call().listening_interval())
        {
            return Err("That audio output has changed.".into());
        }
        let phase = self.runner.call().phase();
        let action = match (
            cmd.action.as_str(),
            cmd.target.as_deref(),
            cmd.root.as_deref(),
            phase,
        ) {
            ("dial", Some(target), None, Phase::Idle) => return self.dial(target),
            ("move_here", Some(target), Some(root), Phase::Idle) => {
                let id = direct::account(&format!("@{root}")).ok_or("Invalid room identifier.")?;
                let tenure =
                    direct::account(&format!("@{target}")).ok_or("Invalid seat identifier.")?;
                return self.move_here(id, tenure);
            }
            ("join", None, Some(root), Phase::Idle) => {
                let id = direct::account(&format!("@{root}")).ok_or("Invalid room identifier.")?;
                if self
                    .state
                    .rejoin(self.links, self.ctx.roster, self.ctx.blocked, self.ctx.now)
                    == Some(id)
                {
                    return self.join(id, Intent::Join);
                }
                if self.state.rooms.get(&id).is_none_or(|r| {
                    r.root().audience() != Audience::General
                        || !discoverable(
                            self.links,
                            id,
                            &r.members(self.ctx.roster),
                            self.ctx.blocked,
                        )
                }) {
                    return Err("That room is unavailable.".into());
                }
                return self.join(id, Intent::Join);
            }
            ("accept", None, None, Phase::Ringing) => {
                let id = self
                    .state
                    .active
                    .as_ref()
                    .ok_or("That invitation has ended.")?
                    .id;
                return self.join(id, Intent::Accept);
            }
            ("decline", None, None, Phase::Ringing) => Intent::End(EndReason::Declined),
            ("leave", None, None, p) if p != Phase::Idle => Intent::End(EndReason::Left),
            ("mute", None, None, Phase::Preparing(_) | Phase::Talking(_)) => Intent::Mute,
            ("unmute", None, None, Phase::Listening)
                if self
                    .state
                    .active
                    .as_ref()
                    .is_some_and(|a| !a.awaiting_answer()) =>
            {
                Intent::Unmute
            }
            ("deafen", None, None, Phase::Listening | Phase::Preparing(_) | Phase::Talking(_)) => {
                Intent::Deafen(true)
            }
            ("undeafen", None, None, Phase::Deafened) => Intent::Deafen(false),
            _ => return Err("That voice action is unavailable.".into()),
        };
        let effects = self.runner.step(generation, action)?;
        self.effects(&effects)?;
        self.refresh()?;
        if effects.contains(&Effect::RouteUnavailable) {
            return Err("Microphone unavailable on this output.".into());
        }
        Ok(())
    }

    fn move_here(&mut self, id: Id, tenure: Id) -> Result<()> {
        let room = self
            .state
            .rooms
            .get_mut(&id)
            .ok_or("That room is unavailable.")?;
        let (_, ep) = movable(
            self.links,
            room,
            &room.members(self.ctx.roster),
            self.ctx.roster,
            self.ctx.local,
            self.ctx.blocked,
        )
        .filter(|(old, _)| *old == tenure)
        .ok_or("That call has moved or ended.")?;
        let line = self
            .links
            .get_mut(&ep)
            .and_then(|l| l.voice.line())
            .ok_or("Other device offline.")?;
        let peer = line
            .channel
            .peer(self.ctx.access(self.runner.call()), self.ctx.now)
            .ok_or("Other device offline.")?;
        let request = room
            .request_move(peer, self.ctx.key, tenure, rand::random())
            .map_err(|_| "That call cannot move here.")?;
        let source = line.channel.source();
        let effects = self
            .runner
            .step(self.runner.call().generation(), Intent::Join)?;
        self.effects(&effects)?;
        if !effects.contains(&Effect::RequestSeat) {
            return Err("That call has changed.".into());
        }
        let mut active = Active::new(id);
        let record = request.record();
        active.moving = Some(Moving {
            source,
            request,
            predecessor: tenure,
            tip: self.ctx.roster.tip(),
        });
        self.state.active = Some(active);
        self.state.reason = None;
        self.state.moved_to = None;
        if !self
            .links
            .get_mut(&ep)
            .and_then(|l| l.voice.line())
            .is_some_and(|line| {
                line.channel.source() == source
                    && line.channel.signal(
                        &self.state.rooms[&id],
                        self.ctx.access(self.runner.call()),
                        self.ctx.now,
                        Message::Move { record },
                    )
            })
        {
            self.end(EndReason::Refused)?;
            return Err("Unable to request a move.".into());
        }
        Ok(())
    }

    fn dial(&mut self, target: &str) -> Result<()> {
        let audience = if target == GENERAL_CHAT {
            Audience::General
        } else {
            let recipient = direct::account(target).ok_or("Invalid call destination.")?;
            if self.ctx.blocked.contains(&recipient) {
                return Err("Unblock this account before calling.".into());
            }
            Audience::Direct { recipient }
        };
        let here = *self.ctx.local.as_bytes();
        let proof = Evidence::start(
            self.ctx.roster,
            here,
            self.ctx.key,
            audience,
            rand::random(),
            rand::random(),
        )
        .map_err(|_| "Cannot start a call here.")?;
        let id = proof.id();
        let room = Room::new(proof, here).map_err(|_| "Cannot open this room.")?;
        let mut active = Active::new(id);
        if let Audience::Direct { recipient } = audience {
            let access = self.ctx.access(self.runner.call());
            let mut sent = false;
            for line in self.links.values_mut().filter_map(|l| l.voice.line()) {
                if line
                    .channel
                    .peer(access, self.ctx.now)
                    .and_then(|p| room.peer(p).ok())
                    .is_some_and(|s| s.account() == recipient)
                {
                    sent |= line.channel.signal(
                        &room,
                        access,
                        self.ctx.now,
                        Message::Invite {
                            record: room.root_record(),
                        },
                    );
                }
            }
            if !sent {
                return Err("No voice connection to this account.".into());
            }
            active.dialing = Some(self.ctx.now + TIMEOUT);
        }
        self.state.rooms.insert(id, room);
        self.state.remember(id, self.links);
        self.state.active = Some(active);
        self.state.reason = None;
        self.state.moved_to = None;
        let effects = self
            .runner
            .step(self.runner.call().generation(), Intent::Join)?;
        self.effects(&effects)?;
        if !effects.contains(&Effect::RequestSeat) {
            self.state.active = None;
            return Err("Could not start a call.".into());
        }
        self.confirm(id)?;
        self.refresh()?;
        Ok(())
    }

    fn confirm(&mut self, id: Id) -> io::Result<()> {
        let Some(tenure) = self.state.rooms[&id].local_tenure(self.ctx.roster) else {
            return self.end(EndReason::AuthorityLost);
        };
        self.state.active.as_mut().unwrap().tenure = Some(tenure);
        self.state.departed.remove(&id);
        // The other end may have seen a different General room since our
        // last visit; renew discovery even on the same live connection.
        for line in self.links.values_mut().filter_map(|l| l.voice.line()) {
            if let Some(inventory) = line.exchanges.get_mut(&id) {
                inventory.sent = None;
            }
        }
        let effects = self.runner.confirm(
            self.runner.call().generation(),
            self.ctx.roster.pin().genesis,
            self.state.rooms[&id].root().call(),
        )?;
        self.effects(&effects)
    }

    fn join(&mut self, id: Id, intent: Intent) -> Result<()> {
        let effects = self.runner.step(self.runner.call().generation(), intent)?;
        self.effects(&effects)?;
        if !effects.contains(&Effect::RequestSeat) {
            return Err("That invitation has ended.".into());
        }
        self.state.active = Some(Active::new(id));
        self.state.reason = None;
        self.state.moved_to = None;
        let room = self.state.rooms.get_mut(&id).unwrap();
        let request = room.request(self.ctx.roster, self.ctx.key, rand::random(), self.ctx.now);
        if request.is_ok_and(|r| self.send_request(id, r)) {
            return Ok(());
        }
        self.end(EndReason::Refused)?;
        Err("No eligible participant could admit this device.".into())
    }

    fn send_request(&mut self, id: Id, request: Record) -> bool {
        let room = self.state.rooms.get_mut(&id).unwrap();
        let access = self.ctx.access(self.runner.call());
        let reachable = self
            .links
            .iter_mut()
            .filter_map(|(ep, link)| {
                let peer = link.voice.line()?.channel.peer(access, self.ctx.now)?;
                room.peer(peer).ok()?;
                Some(*ep.as_bytes())
            })
            .collect();
        while let Some(endpoint) = room.next_issuer(self.ctx.roster, &reachable, self.ctx.now) {
            let Ok(endpoint) = EndpointId::from_bytes(&endpoint) else {
                continue;
            };
            let Some(line) = self.links.get_mut(&endpoint).and_then(|l| l.voice.line()) else {
                continue;
            };
            if line.channel.signal(
                room,
                access,
                self.ctx.now,
                Message::Join {
                    record: request.clone(),
                },
            ) {
                self.state.active.as_mut().unwrap().joining = Some(Joining {
                    request,
                    issuer: line.channel.source(),
                    proposed: None,
                });
                return true;
            }
        }
        false
    }

    fn end(&mut self, reason: EndReason) -> io::Result<()> {
        let effects = self
            .runner
            .step(self.runner.call().generation(), Intent::End(reason))?;
        self.effects(&effects)
    }

    fn effects(&mut self, effects: &[Effect]) -> io::Result<()> {
        if !matches!(self.runner.call().phase(), Phase::Talking(_))
            && let Some(active) = &mut self.state.active
        {
            active.sample = None;
        }
        for effect in effects {
            match *effect {
                Effect::OpenCapture(_) => self.sample()?,
                Effect::Close(reason) => {
                    self.state.reason = Some(reason);
                    let Some((id, record)) = self.state.withdraw(self.ctx.roster, self.ctx.key)
                    else {
                        continue;
                    };
                    // A local rejoin can complete without an inbound pass.
                    let room = self.state.rooms.get_mut(&id).unwrap();
                    compact(room, self.links);
                    for line in self.links.values_mut().filter_map(|l| l.voice.line()) {
                        let access = self.ctx.access(self.runner.call());
                        if !line
                            .channel
                            .peer(access, self.ctx.now)
                            .is_some_and(|p| room.peer(p).is_ok())
                        {
                            continue;
                        }
                        line.channel.signal(
                            room,
                            access,
                            self.ctx.now,
                            Message::Leave {
                                record: record.clone(),
                            },
                        );
                        line.leaving = Some((id, record.clone()));
                        line.exchanges.entry(id).or_default().publish = true;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
