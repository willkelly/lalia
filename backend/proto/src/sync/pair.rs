//! Process-lifetime demand and session fences (sync-3c §3).
use std::collections::BTreeSet;

use super::{Head, Network, Open, Session, advance};
use crate::ids::{AudienceId, DeviceId};
use crate::link::{Handle, Keeper};
use crate::trust::{SyncScope, Trust};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    Restart,
    Permission,
    Protocol,
    UnknownAudience,
    /// This device's own fault, such as a failed commit. It starts the
    /// session again when its store works.
    Local,
    /// The peer reported such a fault. It starts the session again itself.
    /// This device does so only by its timer: two devices that both retried
    /// at once would never stop.
    PeerFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Binding {
    pub handle: Handle,
    pub id: Session,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Start {
    pub binding: Binding,
    pub head: Head,
    pub cut: i64,
    pub observed: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Walking,
    Push { scope: SyncScope, complete: bool },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Idle(Reason),
    Open(Start, Stage),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Demand {
    Low {
        wanted: u64,
        attempted: u64,
        local_pending: bool,
    },
    High {
        generation: u64,
        pending: bool,
        sent: BTreeSet<Handle>,
    },
}

/// These are sampled under the same exclusion as the triggering change.
pub struct Facts<'a> {
    pub keeper: &'a Keeper,
    pub trust: &'a Trust,
    /// Local if the store could not be read. The watermarks are then 0
    /// and no session may start.
    pub ready: Result<bool, Reason>,
    pub cut: i64,
    pub observed: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    /// First agreement, rights change, readiness, integrity or overflow.
    Trigger,
    /// A newly agreed second handle can carry a pending Want.
    Available,
    /// The store works: a commit in any audience, or a new contact.
    Committed,
    Room(i64),
    Lost(Handle),
    Want(Handle, u64),
    Sent(Handle, u64),
    Open(Handle, Open),
    Ended(Binding, Option<Reason>),
    Done(Binding, SyncScope, bool),
    Refused(Binding),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    Cancel(Binding, Reason),
    Refuse(Handle, Open, Reason),
    Close(Handle),
    Open(Start, Open),
    Accept(Start),
    WakeNetwork,
    ConsumeRoom(i64),
    Exhausted,
}

#[derive(Debug)]
pub struct Pair {
    peer: DeviceId,
    audience: AudienceId,
    remote: Option<[u8; 16]>,
    newest: Option<Session>,
    demand: Demand,
    state: State,
    room: Option<i64>,
    consumed: i64,
    interrupted: Option<Handle>,
}

impl Pair {
    pub fn new(keeper: &Keeper, peer: DeviceId, audience: AudienceId) -> Self {
        let demand = if keeper.identity().0 < peer {
            Demand::Low {
                wanted: 0,
                attempted: 0,
                local_pending: false,
            }
        } else {
            Demand::High {
                generation: 0,
                pending: false,
                sent: BTreeSet::new(),
            }
        };
        Self {
            peer,
            audience,
            remote: None,
            newest: None,
            demand,
            state: State::Idle(Reason::Restart),
            room: None,
            consumed: 0,
            interrupted: None,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }
    pub fn newest(&self) -> Option<Session> {
        self.newest
    }
    pub fn demand(&self) -> &Demand {
        &self.demand
    }
    pub fn current(&self, b: Binding) -> bool {
        matches!(self.state, State::Open(start, _) if start.binding == b)
    }

    /// Pull at the first byte. Acknowledging the handoff only marks this
    /// handle; an accepted Open is the only way to clear H's pending bit.
    pub fn want(&self, h: Handle, f: &Facts<'_>) -> Option<Network> {
        if let Demand::High {
            generation,
            pending: true,
            sent,
        } = &self.demand
            && !sent.contains(&h)
            && h.peer == self.peer
            && f.keeper.agreed(h)
            && f.trust.session(self.peer, self.audience) != SyncScope::None
        {
            Some(Network::Want(self.audience, *generation))
        } else {
            None
        }
    }

    pub fn in_sync(&self, keeper: &Keeper, trust: &Trust) -> bool {
        let needed = trust.session(self.peer, self.audience);
        matches!(self.state, State::Open(start, Stage::Push { scope, complete: true })
            if needed != SyncScope::None && scope >= needed && keeper.agreed(start.binding.handle)
            && Head::current(trust) == Some(start.head))
    }

    fn cancel(&mut self, reason: Reason, out: &mut Vec<Effect>) {
        if let State::Open(start, _) = self.state {
            out.push(Effect::Cancel(start.binding, reason));
        }
        self.state = State::Idle(reason);
        self.interrupted = None;
    }

    fn trigger(&mut self, out: &mut Vec<Effect>) {
        self.cancel(Reason::Restart, out);
        match &mut self.demand {
            Demand::Low { local_pending, .. } => *local_pending = true,
            Demand::High {
                generation,
                pending,
                sent,
            } => {
                let Some(next) = advance(*generation) else {
                    *pending = false;
                    self.state = State::Idle(Reason::Local);
                    out.push(Effect::Exhausted);
                    return;
                };
                *generation = next;
                *pending = true;
                sent.clear();
                out.push(Effect::WakeNetwork);
            }
        }
    }

    fn start(
        &mut self,
        handle: Handle,
        id: Session,
        head: Head,
        f: &Facts<'_>,
        out: &mut Vec<Effect>,
    ) -> Start {
        let start = Start {
            binding: Binding { handle, id },
            head,
            cut: f.cut,
            observed: f.observed,
        };
        self.newest = Some(id);
        self.state = State::Open(start, Stage::Walking);
        if let Some(n) = self.room.take() {
            self.consumed = n;
            out.push(Effect::ConsumeRoom(n));
        }
        start
    }

    pub fn step(&mut self, f: &Facts<'_>, event: Event) -> Vec<Effect> {
        let mut out = Vec::new();
        let (local, own_start) = f.keeper.identity();
        let scope = f.trust.session(self.peer, self.audience);
        let contact = f.keeper.contact(self.peer);
        let remote = contact.as_ref().map(|(s, _)| *s);
        let handle = contact.and_then(|(_, mut links)| links.next());
        if remote.is_some() && self.remote != remote {
            self.remote = remote;
            self.cancel(Reason::Restart, &mut out);
            match &mut self.demand {
                Demand::Low {
                    wanted, attempted, ..
                } => {
                    *wanted = 0;
                    *attempted = 0;
                }
                Demand::High { sent, .. } => {
                    self.newest = None;
                    sent.clear();
                }
            }
        }
        let agreed = |h: Handle| h.peer == self.peer && f.keeper.agreed(h);
        match event {
            Event::Trigger if scope == SyncScope::None => self.cancel(Reason::Permission, &mut out),
            Event::Trigger => self.trigger(&mut out),
            Event::Available => {
                if matches!(self.demand, Demand::High { pending: true, .. }) {
                    out.push(Effect::WakeNetwork);
                }
            }
            Event::Committed => {
                if self.state == State::Idle(Reason::Local) {
                    self.trigger(&mut out);
                }
            }
            Event::Room(n) => {
                if n > self.room.unwrap_or(self.consumed) {
                    self.room = Some(n);
                    if !matches!(self.state, State::Open(_, Stage::Walking)) {
                        self.trigger(&mut out);
                    }
                }
            }
            Event::Lost(h) => {
                if h.peer != self.peer {
                    return out;
                }
                if let Demand::High { sent, pending, .. } = &mut self.demand {
                    sent.clear();
                    if *pending && handle.is_some() {
                        out.push(Effect::WakeNetwork);
                    }
                }
                if self.interrupted == Some(h)
                    || matches!(self.state, State::Open(s, _) if s.binding.handle == h)
                {
                    self.cancel(Reason::Restart, &mut out);
                    if handle.is_some() {
                        self.trigger(&mut out);
                    }
                }
            }
            Event::Want(h, g) => {
                if !agreed(h) || scope == SyncScope::None {
                    return out;
                }
                if let Demand::Low { wanted, .. } = &mut self.demand
                    && g > 0
                {
                    *wanted = (*wanted).max(g);
                } else {
                    out.push(Effect::Close(h));
                    return out;
                }
            }
            Event::Sent(h, g) => {
                if agreed(h)
                    && let Demand::High {
                        generation,
                        pending: true,
                        sent,
                    } = &mut self.demand
                    && *generation == g
                {
                    sent.insert(h);
                }
            }
            Event::Open(h, o) => {
                if !agreed(h) {
                    out.push(Effect::Refuse(h, o, Reason::Restart));
                    return out;
                }
                if o.opener != self.peer
                    || self.peer >= local
                    || o.audience != self.audience
                    || o.counter == 0
                {
                    out.push(Effect::Refuse(h, o, Reason::Protocol));
                    return out;
                }
                if Some(o.start) != remote || self.newest.is_some_and(|s| s.counter >= o.counter) {
                    out.push(Effect::Refuse(h, o, Reason::Restart));
                    return out;
                }
                self.cancel(Reason::Restart, &mut out);
                let id = Session {
                    peer: self.peer,
                    audience: self.audience,
                    start: o.start,
                    counter: o.counter,
                };
                self.newest = Some(id);
                let unknown = (self.audience.is_direct_dm_id() || self.audience.is_group_dm_id())
                    && f.trust.witness(self.audience).is_none();
                let refusal = if unknown {
                    Some(Reason::UnknownAudience)
                } else if scope == SyncScope::None {
                    Some(Reason::Permission)
                } else {
                    match f.ready {
                        Ok(ready) => (!ready).then_some(Reason::Restart),
                        Err(why) => Some(why),
                    }
                };
                if let Some(reason) = refusal {
                    self.state = State::Idle(reason);
                    out.push(Effect::Refuse(h, o, reason));
                } else if let Some(head) = Head::current(f.trust) {
                    if let Demand::High { pending, .. } = &mut self.demand {
                        *pending = false;
                    }
                    let start = self.start(h, id, head, f, &mut out);
                    out.push(Effect::Accept(start));
                } else {
                    self.state = State::Idle(Reason::Local);
                    out.push(Effect::Refuse(h, o, Reason::Local));
                }
                return out;
            }
            Event::Ended(b, why) => {
                if !self.current(b) {
                    return out;
                }
                self.state = State::Idle(why.unwrap_or(Reason::Restart));
                if why.is_none() {
                    // Wait for Keeper::ended before picking a survivor.
                    self.interrupted = Some(b.handle);
                    out.push(Effect::Close(b.handle));
                    return out;
                }
                if self.room.is_some() {
                    self.trigger(&mut out);
                }
            }
            Event::Done(b, negotiated, complete) => {
                if let State::Open(s, Stage::Walking) = self.state
                    && s.binding == b
                {
                    self.state = State::Open(
                        s,
                        Stage::Push {
                            scope: negotiated,
                            complete,
                        },
                    );
                    if self.room.is_some() {
                        self.trigger(&mut out);
                    }
                }
            }
            Event::Refused(b) => {
                if let State::Open(s, Stage::Push { complete, .. }) = &mut self.state
                    && s.binding == b
                {
                    *complete = false;
                }
            }
        }
        if scope == SyncScope::None {
            if matches!(self.state, State::Open(..)) {
                self.cancel(Reason::Permission, &mut out);
            }
            return out;
        }
        if self.interrupted.is_none()
            && let Demand::Low {
                wanted,
                attempted,
                local_pending,
            } = &mut self.demand
            && (*local_pending || *wanted > *attempted)
            && f.ready != Ok(false)
            && let (Some(h), Some(head)) = (handle, Head::current(f.trust))
        {
            if let Err(why) = f.ready {
                // The demand stays. Its remedy is the one of the fault.
                self.cancel(why, &mut out);
                return out;
            }
            let Some(counter) = advance(self.newest.map_or(0, |s| s.counter)) else {
                self.cancel(Reason::Local, &mut out);
                out.push(Effect::Exhausted);
                return out;
            };
            let covers = *wanted;
            *attempted = covers;
            *local_pending = false;
            self.cancel(Reason::Restart, &mut out);
            let id = Session {
                peer: self.peer,
                audience: self.audience,
                start: own_start,
                counter,
            };
            let start = self.start(h, id, head, f, &mut out);
            out.push(Effect::Open(
                start,
                Open {
                    audience: self.audience,
                    opener: local,
                    start: own_start,
                    counter,
                    covers,
                },
            ));
        }
        out
    }
}

impl Head {
    pub fn current(trust: &Trust) -> Option<Self> {
        let r = trust.roster();
        Some(Self {
            version: r.version(),
            hash: r.body_hash()?,
        })
    }
}
