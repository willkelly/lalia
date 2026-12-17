//! Local call lifetime. The peer supplies monotonic time and validates
//! invitations, seats and roster authority before delivering events here.
//! A capture permit never grants permission to send to a particular peer.

use std::{num::NonZeroU64, time::Duration};

pub mod pair;
pub mod room;

pub const TIMEOUT: Duration = Duration::from_secs(30);
const RING_WINDOW: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Generation(u64);

impl Generation {
    /// For correlating local device work, never for constructing a permit.
    pub fn number(self) -> u64 {
        self.0
    }
}

/// A capability for exactly one asynchronous operation, never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub generation: Generation,
    serial: NonZeroU64,
}

impl Request {
    pub fn serial(self) -> NonZeroU64 {
        self.serial
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Ringing,
    Connecting,
    Listening,
    Preparing(Request),
    Talking(Request),
    Deafened,
    Suspended {
        request: Request,
        deafened: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    ListenOnly,
    Headphones,
    MonoEchoControlled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    Left,
    Declined,
    Refused,
    Full,
    Expired,
    RunnerClosed,
    AuthorityLost,
    Replaced,
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Invite {
        account: [u8; 32],
    },
    Join,
    Accept,
    SeatConfirmed,
    RouteChanged(Route),
    Unmute,
    MicReady(Request),
    MicFailed(Request),
    Mute,
    Deafen(bool),
    OutputLost,
    Revalidated(Request, Route),
    PeerReplaced {
        account: [u8; 32],
        endpoint: [u8; 32],
    },
    End(EndReason),
    /// Wake at the deadline; a stale wake cannot expire a newer request.
    Tick,
}

/// Begin effects use the new generation, Close tears down the old one.
/// CloseCapture and MicUnavailable both cancel pending work and drop PCM.
/// SilenceVoice and Suspend additionally flush all incoming voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    Busy,
    Ring,
    RequestSeat,
    OpenOutput,
    RouteUnavailable,
    UndeafenFirst,
    OutputUnavailable,
    PrepareMic(Request),
    OpenCapture(Request),
    CloseCapture,
    MicUnavailable,
    SilenceVoice,
    ResumeListening,
    Suspend(Request),
    Rebind {
        account: [u8; 32],
        endpoint: [u8; 32],
    },
    /// Close all gates, flush devices and bindings and notify peers,
    /// including when the local runner is gone.
    Close(EndReason),
}

#[derive(Default)]
pub struct Call {
    phase: Phase,
    generation: Generation,
    serial: u64,
    // Queued output from before an interruption must stay invalid even
    // after the same pair becomes audible again.
    listening_interval: u64,
    route: Option<Route>,
    deadline: Option<Duration>,
    // At most three per minute across devices. Survives call teardown.
    rings: Vec<([u8; 32], Duration)>,
}

impl Call {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn generation(&self) -> Generation {
        self.generation
    }

    /// No output yet (or interrupted) is distinct from listening only.
    pub fn route(&self) -> Option<Route> {
        self.route
    }

    /// A delayed Unmute must not cross an interruption or deafen.
    pub fn listening_interval(&self) -> u64 {
        self.listening_interval
    }

    pub fn deadline(&self) -> Option<Duration> {
        self.deadline
    }

    /// Fetching a detached roster frontier consumes the invitation's
    /// original lifetime. Rate-limit at delivery, not at a backdated time.
    pub fn invite(&mut self, account: [u8; 32], now: Duration, elapsed: Duration) -> Vec<Effect> {
        if elapsed >= TIMEOUT {
            return Vec::new();
        }
        let effects = self.step(self.generation, Event::Invite { account }, now);
        if effects.contains(&Effect::Ring) {
            self.deadline = Some(now + (TIMEOUT - elapsed));
        }
        effects
    }

    /// Recheck at dequeue. A late packet from an earlier unmute in the
    /// same call must not escape when the user enables the mic again.
    pub fn permits_capture(&self, request: Request) -> bool {
        self.phase == Phase::Talking(request)
    }

    fn request(&mut self, now: Duration) -> Request {
        self.serial += 1;
        self.deadline = Some(now + TIMEOUT);
        Request {
            generation: self.generation,
            serial: NonZeroU64::new(self.serial).expect("requests start at one"),
        }
    }

    fn close(&mut self, reason: EndReason) -> Effect {
        self.phase = Phase::Idle;
        self.route = None;
        self.deadline = None;
        self.generation.0 += 1;
        Effect::Close(reason)
    }

    fn mute(&mut self, effect: Effect) -> Effect {
        self.deadline = None;
        self.phase = Phase::Listening;
        effect
    }

    /// Schedule a wake at `deadline()` whenever it changes. Check the
    /// deadline on *every* event so a late grant cannot beat a delayed wake.
    #[must_use]
    pub fn step(&mut self, generation: Generation, event: Event, now: Duration) -> Vec<Effect> {
        use Event::*;
        use Phase::*;
        if generation != self.generation {
            return vec![];
        }
        if self.phase != Idle
            && let End(reason) = event
        {
            return vec![self.close(reason)];
        }
        let mut effects = Vec::new();
        if self.deadline.is_some_and(|end| now >= end) {
            if matches!(self.phase, Preparing(_)) {
                effects.push(self.mute(Effect::MicUnavailable));
            } else {
                effects.push(self.close(EndReason::Expired));
                // Only a new offer is independent of the expired call.
                if !matches!(event, Invite { .. }) {
                    return effects;
                }
            }
        }
        let effect = self.apply(event, now);
        if effect != Effect::None {
            effects.push(effect);
        }
        effects
    }

    fn apply(&mut self, event: Event, now: Duration) -> Effect {
        use Event::*;
        use Phase::*;
        match (self.phase, event) {
            (Idle, Invite { account }) => {
                self.rings.retain(|&(_, at)| now < at + RING_WINDOW);
                if self.rings.len() >= 3 || self.rings.iter().any(|&(id, _)| id == account) {
                    return Effect::Busy;
                }
                self.rings.push((account, now));
                self.generation.0 += 1;
                self.deadline = Some(now + TIMEOUT);
                self.phase = Ringing;
                Effect::Ring
            }
            (_, Invite { .. }) => Effect::Busy,
            (Idle, Join) => {
                self.generation.0 += 1;
                self.deadline = Some(now + TIMEOUT);
                self.phase = Connecting;
                Effect::RequestSeat
            }
            (Ringing, Accept) => {
                // Acceptance does not extend the original invitation.
                self.phase = Connecting;
                Effect::RequestSeat
            }
            (Connecting, SeatConfirmed) => self.mute(Effect::OpenOutput),
            (Ringing | Connecting | Listening | Deafened, RouteChanged(route)) => {
                self.route = Some(route);
                Effect::None
            }
            (Preparing(_) | Talking(_), RouteChanged(route)) => {
                self.route = Some(route);
                self.mute(Effect::CloseCapture)
            }
            (Listening, Unmute) if matches!(self.route, None | Some(Route::ListenOnly)) => {
                Effect::RouteUnavailable
            }
            (Deafened, Unmute) => Effect::UndeafenFirst,
            (Suspended { .. }, Unmute) => Effect::OutputUnavailable,
            (
                Listening | Preparing(_) | Talking(_) | Deafened | Suspended { .. },
                PeerReplaced { account, endpoint },
            ) => Effect::Rebind { account, endpoint },
            (Listening, Unmute) => {
                let request = self.request(now);
                self.phase = Preparing(request);
                Effect::PrepareMic(request)
            }
            (Preparing(active), MicReady(request)) if active == request => {
                self.deadline = None;
                self.phase = Talking(active);
                Effect::OpenCapture(active)
            }
            (Preparing(active) | Talking(active), MicFailed(request)) if active == request => {
                self.mute(Effect::MicUnavailable)
            }
            (Preparing(_) | Talking(_), Mute) => self.mute(Effect::CloseCapture),
            (Listening | Preparing(_) | Talking(_), Deafen(true)) => {
                self.listening_interval += 1;
                self.deadline = None;
                self.phase = Deafened;
                Effect::SilenceVoice
            }
            (Deafened, Deafen(false)) => self.mute(Effect::ResumeListening),
            (Listening | Preparing(_) | Talking(_) | Deafened, OutputLost) => {
                self.listening_interval += 1;
                self.route = None;
                let request = self.request(now);
                self.phase = Suspended {
                    request,
                    deafened: self.phase == Deafened,
                };
                Effect::Suspend(request)
            }
            (Suspended { request, .. }, Deafen(deafened)) => {
                self.phase = Suspended { request, deafened };
                Effect::None
            }
            (Suspended { request, deafened }, Revalidated(id, route)) if id == request => {
                self.route = Some(route);
                self.deadline = None;
                self.phase = if deafened { Deafened } else { Listening };
                if deafened {
                    Effect::SilenceVoice
                } else {
                    Effect::ResumeListening
                }
            }
            _ => Effect::None,
        }
    }
}

#[cfg(test)]
mod tests;
