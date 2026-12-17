//! One mutually confirmed pair of seats. The room supplies the two tenures;
//! the authenticated connection supplies the stream number space. Neither
//! a received commitment nor a roster entry can create a seat.

use super::{Call, Generation, Phase, Request, TIMEOUT};
use crate::{
    history::{Id, PostGrant},
    roster::Roster,
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, time::Duration};

mod packet;
use packet::Traffic;
pub use packet::{Frame, MAX_DATAGRAM};

pub const MAX_INDEX: u64 = (1 << 62) - 1;

/// One instance for the whole authenticated connection, including across
/// call changes. The exporter is shared by both ends, never sent on the wire.
pub struct Link {
    id: Id,
    local: Id,
    remote: Id,
    issued: u64,
    seen: u64,
    disabled: Option<Failure>,
    path_limit: usize,
}

impl Link {
    pub fn new(exporter: Id, local: Id, remote: Id, path_limit: usize) -> Self {
        Self {
            id: exporter,
            local,
            remote,
            issued: 0,
            seen: 0,
            disabled: None,
            path_limit,
        }
    }

    pub fn update_path(&mut self, limit: usize) {
        self.path_limit = limit;
    }

    /// A lane can break before there is a call. Only a new authenticated
    /// connection may start a new allocator after this point.
    pub fn fail(&mut self) {
        self.disabled.get_or_insert(Failure::ControlStream);
    }

    pub fn failure(&self) -> Option<Failure> {
        self.disabled
    }

    pub fn endpoints(&self) -> Option<(Id, Id)> {
        self.disabled.is_none().then_some((self.local, self.remote))
    }

    pub(super) fn contact(&self, root: Id) -> Id {
        Sha256::new()
            .chain_update(b"lalia/voice/contact\0")
            .chain_update(root)
            .chain_update(self.id)
            .finalize()
            .into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    ControlStream,
    IndexExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    Drop,
    /// Step Rebind immediately; restart the media clock on the new binding.
    Rebind,
}

#[derive(Clone)]
pub struct Seat {
    account: Id,
    term: Id,
    endpoint: Id,
    grant: PostGrant,
    incarnation: Id,
}

impl Seat {
    pub fn account(&self) -> Id {
        self.account
    }

    pub fn endpoint(&self) -> Id {
        self.endpoint
    }

    pub(super) fn grant(&self) -> &PostGrant {
        &self.grant
    }

    pub(super) fn term(&self) -> Id {
        self.term
    }

    pub fn incarnation(&self) -> Id {
        self.incarnation
    }

    pub fn current(roster: &Roster, endpoint: Id, incarnation: Id) -> Option<Self> {
        let grant = roster.active(&endpoint)?;
        let account = roster.stable_account(&grant.account)?;
        Some(Self {
            account,
            term: roster.voice_term(&grant.account)?,
            endpoint,
            grant,
            incarnation,
        })
    }

    pub(super) fn eligible(&self, roster: &Roster) -> bool {
        // Another valid invitation can change the preferred admission.
        // Recheck the original grant rather than recomputing a favourite.
        roster.stable_account(&self.grant.account) == Some(self.account)
            && roster.voice_term(&self.grant.account) == Some(self.term)
            && roster.allows(&self.grant, false, || false)
    }

    pub(super) fn fields(&self) -> [&Id; 7] {
        [
            &self.account,
            &self.endpoint,
            &self.grant.account,
            &self.grant.membership,
            &self.grant.device,
            &self.grant.signing_key,
            &self.incarnation,
        ]
    }
}

#[derive(Clone, Copy)]
pub enum Scope {
    Direct,
    General,
}

/// Borrow the current local decision, never a peer's assertion about it.
#[derive(Clone, Copy)]
pub struct Access<'a> {
    pub call: &'a Call,
    pub roster: &'a Roster,
    pub blocked: &'a BTreeSet<Id>,
    pub unrestricted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ready {
    pub call: Id,
    pub commitment: Id,
    pub receive: u64,
    pub echo: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Absent,
    Offered,
    Ready,
    Paused,
    Revoked,
}

#[derive(Clone, Copy)]
pub enum Event {
    /// Fresh full connection, explicit join, or authority convergence.
    Offer,
    Peer(Ready),
    /// Reconcile local changes without retrying a timed-out offer.
    Check,
    ControlFailed,
    Rebind,
    Revoke,
}

/// A local handle for purging queued media. Indices alone are only unique
/// on one connection and cannot identify a decoder across a reconnect.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    generation: Generation,
    link: Id,
    receive: u64,
}

#[derive(Default)]
#[must_use]
pub struct Effects {
    pub disabled: Option<Failure>,
    pub flush: Option<Binding>,
    pub reconcile: bool,
    pub send: Option<Ready>,
}

struct Exchange {
    binding: Binding,
    local: Id,
    remote: Id,
    peer: Option<u64>,
    traffic: Traffic,
}

enum Progress {
    Absent,
    Offered(Exchange, Duration),
    Ready(Exchange),
    Paused(Duration),
    Revoked,
}

pub struct Pair {
    generation: Generation,
    genesis: Id,
    id: Id,
    general: Option<Id>,
    local: Seat,
    remote: Seat,
    progress: Progress,
}

impl Pair {
    pub fn new(
        access: Access<'_>,
        id: Id,
        scope: Scope,
        local: Seat,
        remote: Seat,
    ) -> Option<Self> {
        let pair = Self {
            generation: access.call.generation(),
            genesis: access.roster.pin().genesis,
            id,
            general: match scope {
                Scope::Direct => None,
                Scope::General => Some(access.roster.general_conversation()?),
            },
            local,
            remote,
            progress: Progress::Absent,
        };
        (pair.local.account != pair.remote.account
            && pair.eligible(access)
            && pair.available(access))
        .then_some(pair)
    }

    pub fn state(&self) -> State {
        match self.progress {
            Progress::Absent => State::Absent,
            Progress::Offered(..) => State::Offered,
            Progress::Ready(_) => State::Ready,
            Progress::Paused(_) => State::Paused,
            Progress::Revoked => State::Revoked,
        }
    }

    pub fn deadline(&self) -> Option<Duration> {
        match self.progress {
            Progress::Offered(_, at) | Progress::Paused(at) => Some(at),
            _ => None,
        }
    }

    fn eligible(&self, access: Access<'_>) -> bool {
        self.generation == access.call.generation()
            && matches!(
                access.call.phase(),
                Phase::Listening
                    | Phase::Preparing(_)
                    | Phase::Talking(_)
                    | Phase::Deafened
                    | Phase::Suspended { .. }
            )
            && self.genesis == access.roster.pin().genesis
            && !access.blocked.contains(&self.remote.account)
            && self.local.eligible(access.roster)
            && self.remote.eligible(access.roster)
            && self
                .general
                .is_none_or(|id| access.roster.general_conversation() == Some(id))
    }

    fn available(&self, access: Access<'_>) -> bool {
        access.unrestricted && !access.roster.requires_update()
    }

    fn matches(&self, link: &Link) -> bool {
        link.local == self.local.endpoint && link.remote == self.remote.endpoint
    }

    fn commitment(&self, link: &Link, network: Id, sender: &Seat, receiver: &Seat) -> Id {
        let mut digest = Sha256::new();
        digest.update(b"lalia/voice/ready\0opus/48000/mono/960\0");
        digest.update(link.id);
        digest.update(network);
        digest.update(self.genesis);
        digest.update(self.id);
        match self.general {
            None => digest.update(b"direct\0"),
            Some(channel) => {
                digest.update(b"general\0");
                digest.update(channel);
            }
        }
        for field in sender.fields().into_iter().chain(receiver.fields()) {
            digest.update(field);
        }
        digest.finalize().into()
    }

    fn exchange(&self) -> Option<&Exchange> {
        match &self.progress {
            Progress::Offered(x, _) | Progress::Ready(x) => Some(x),
            _ => None,
        }
    }

    fn pause(&mut self, now: Duration, effects: &mut Effects) {
        if let Some(x) = self.exchange() {
            effects.flush = Some(x.binding);
            self.progress = Progress::Paused(now + TIMEOUT);
        }
    }

    fn offer(&mut self, roster: &Roster, link: &mut Link, now: Duration, effects: &mut Effects) {
        if link.issued == MAX_INDEX {
            link.disabled = Some(Failure::IndexExhausted);
            effects.disabled = link.disabled;
            self.progress = Progress::Absent;
            return;
        }
        link.issued += 1;
        let exchange = Exchange {
            binding: Binding {
                generation: self.generation,
                link: link.id,
                receive: link.issued,
            },
            local: self.commitment(link, roster.network(), &self.local, &self.remote),
            remote: self.commitment(link, roster.network(), &self.remote, &self.local),
            peer: None,
            // A new burst requires the peer to complete a round trip
            // echoing this binding before traffic can flow again.
            traffic: Traffic::default(),
        };
        self.progress = Progress::Offered(exchange, now + TIMEOUT);
    }

    /// Supply the current link (None on loss), never the connection from a
    /// stale event. The transport must discard controls from replaced links.
    pub fn step(
        &mut self,
        access: Access<'_>,
        link: Option<&mut Link>,
        event: Event,
        now: Duration,
    ) -> Effects {
        let mut effects = Effects::default();
        let mut link = link;
        if let Some(link) = &mut link
            && matches!(event, Event::ControlFailed)
            && link.failure().is_none()
        {
            link.fail();
            effects.disabled = link.disabled;
        }
        if matches!(self.progress, Progress::Revoked) {
            return effects;
        }
        if matches!(event, Event::Revoke) || !self.eligible(access) {
            effects.flush = self.exchange().map(|x| x.binding);
            self.progress = Progress::Revoked;
            return effects;
        }
        if self.deadline().is_some_and(|deadline| now >= deadline) {
            effects.flush = self.exchange().map(|x| x.binding);
            self.progress = Progress::Absent;
        }
        let Some(link) =
            link.filter(|l| self.matches(l) && l.disabled.is_none() && self.available(access))
        else {
            self.pause(now, &mut effects);
            return effects;
        };
        if self.exchange().is_some_and(|x| x.binding.link != link.id) {
            self.pause(now, &mut effects);
        }
        match event {
            Event::Offer if self.exchange().is_none() => {
                self.offer(access.roster, link, now, &mut effects)
            }
            Event::Rebind if matches!(self.progress, Progress::Ready(_)) => {
                self.pause(now, &mut effects);
                self.offer(access.roster, link, now, &mut effects);
            }
            Event::Peer(ready) if ready.call == self.id => {
                let Some(x) = self.exchange() else {
                    return effects;
                };
                if ready.receive == 0
                    || ready.receive > MAX_INDEX
                    || ready.receive < link.seen
                    || (ready.receive == link.seen && x.peer != Some(ready.receive))
                {
                    return effects;
                }
                if ready.commitment != x.remote {
                    self.pause(now, &mut effects);
                    effects.reconcile = true;
                    return effects;
                }
                // Only an index already offered can be acknowledged. A
                // fresh peer offer can itself cause a new local allocation.
                let restart = ready.receive > link.seen
                    && (matches!(self.progress, Progress::Ready(_))
                        || (x.peer.is_some() && ready.echo.is_none()));
                if restart {
                    self.pause(now, &mut effects);
                    self.offer(access.roster, link, now, &mut effects);
                }
                let Progress::Offered(x, _) = &mut self.progress else {
                    return effects;
                };
                let reply = x.peer != Some(ready.receive);
                link.seen = ready.receive;
                x.peer = Some(ready.receive);
                if !restart && ready.echo == Some(x.binding.receive) {
                    let Progress::Offered(x, _) =
                        std::mem::replace(&mut self.progress, Progress::Absent)
                    else {
                        unreachable!()
                    };
                    self.progress = Progress::Ready(x);
                }
                if !reply {
                    return effects;
                }
            }
            _ => return effects,
        }
        effects.send = self.exchange().map(|x| Ready {
            call: self.id,
            commitment: x.local,
            receive: x.binding.receive,
            echo: x.peer,
        });
        effects
    }

    fn live(&self, access: Access<'_>, link: &Link) -> bool {
        matches!(&self.progress, Progress::Ready(x) if x.binding.link == link.id
            && x.binding.receive == link.issued && x.peer == Some(link.seen))
            && self.matches(link)
            && link.disabled.is_none()
            && self.available(access)
            && self.eligible(access)
            && matches!(
                access.call.phase(),
                Phase::Listening | Phase::Preparing(_) | Phase::Talking(_)
            )
    }

    pub fn binding(&self) -> Option<Binding> {
        match &self.progress {
            Progress::Ready(x) => Some(x.binding),
            _ => None,
        }
    }

    /// At dequeue, require both the original capture request and destination.
    pub fn send(
        &mut self,
        access: Access<'_>,
        link: &Link,
        binding: Binding,
        mic: Request,
        frame: Frame<'_>,
        now: Duration,
    ) -> Result<Vec<u8>, SendError> {
        if !access.call.permits_capture(mic) || !self.live(access, link) {
            return Err(SendError::Drop);
        }
        let Progress::Ready(x) = &mut self.progress else {
            return Err(SendError::Drop);
        };
        if x.binding != binding {
            return Err(SendError::Drop);
        }
        x.traffic
            .send(x.peer.ok_or(SendError::Drop)?, link.path_limit, frame, now)
    }

    pub fn receive<'a>(
        &mut self,
        access: Access<'_>,
        link: &Link,
        data: &'a [u8],
        now: Duration,
    ) -> Option<Received<'a>> {
        if !self.live(access, link) {
            return None;
        }
        let Progress::Ready(x) = &mut self.progress else {
            return None;
        };
        let frame = x.traffic.receive(x.binding.receive, data, now)?;
        Some(Received {
            frame,
            permit: Playout(x.binding, access.call.listening_interval),
        })
    }

    pub fn permits_render(&self, access: Access<'_>, link: &Link, permit: Playout) -> bool {
        self.playout(access, link)
            .is_some_and(|(_, live)| live == permit)
    }

    /// Reserve a seat before the first packet; position must not depend
    /// on which participant speaks first.
    pub fn playout(&self, access: Access<'_>, link: &Link) -> Option<(Id, Playout)> {
        if !self.live(access, link) {
            return None;
        }
        Some((
            self.remote.account,
            Playout(self.binding()?, access.call.listening_interval),
        ))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Playout(Binding, u64);

impl Playout {
    pub fn binding(self) -> Binding {
        self.0
    }
}

pub struct Received<'a> {
    pub frame: Frame<'a>,
    pub permit: Playout,
}

#[cfg(test)]
mod tests;
