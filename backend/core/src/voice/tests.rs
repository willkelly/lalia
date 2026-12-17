use super::*;
use crate::{
    roster::{Account, Device, Directory, Roster},
    signed::SigningKey,
};
use Event::*;
use hegel::{TestCase, generators as gs};

pub(super) fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

pub(super) fn account(n: u8) -> Account {
    Account::certify(
        [1; 32],
        &key(n),
        &[Device {
            incarnation: [n; 32],
            endpoint: &key(n + 1),
            signing_key: &key(n + 2),
        }],
    )
    .unwrap()
}

pub(super) fn roster() -> Roster {
    let (pin, dir) = Directory::genesis([1; 32], [2; 32], &key(3), account(3)).unwrap();
    dir.verify(&pin, pin.genesis)
        .unwrap()
        .invite(&key(5), account(6))
        .unwrap()
}

fn step(call: &mut Call, event: Event, seconds: u64) -> Effect {
    call.step(call.generation(), event, Duration::from_secs(seconds))
        .last()
        .copied()
        .unwrap_or(Effect::None)
}

fn listening() -> Call {
    let mut call = Call::default();
    assert_eq!(step(&mut call, Join, 0), Effect::RequestSeat);
    assert_eq!(step(&mut call, SeatConfirmed, 1), Effect::OpenOutput);
    assert_eq!(step(&mut call, Unmute, 1), Effect::RouteUnavailable);
    assert_eq!(
        step(&mut call, RouteChanged(Route::Headphones), 2),
        Effect::None
    );
    call
}

fn prepare(call: &mut Call, seconds: u64) -> Request {
    let Effect::PrepareMic(request) = step(call, Unmute, seconds) else {
        panic!("expected an explicit mic request")
    };
    assert!(!call.permits_capture(request));
    request
}

#[test]
fn rings_are_limited_across_devices_and_acceptance_cannot_extend_the_offer() {
    let mut call = Call::default();
    let invite = |id| Invite { account: [id; 32] };
    assert_eq!(step(&mut call, invite(0), 0), Effect::Ring);
    assert_eq!(step(&mut call, invite(1), 20), Effect::Busy);
    assert_eq!(step(&mut call, Accept, 29), Effect::RequestSeat);
    assert_eq!(
        step(&mut call, SeatConfirmed, 30),
        Effect::Close(EndReason::Expired)
    );
    assert_eq!(step(&mut call, invite(0), 31), Effect::Busy);
    for id in [1, 2] {
        assert_eq!(step(&mut call, invite(id), 32), Effect::Ring);
        assert_eq!(
            step(&mut call, End(EndReason::Left), 32),
            Effect::Close(EndReason::Left)
        );
    }
    assert_eq!(step(&mut call, invite(3), 59), Effect::Busy);
    assert_eq!(step(&mut call, invite(0), 60), Effect::Ring);
    assert_eq!(step(&mut call, Tick, 90), Effect::Close(EndReason::Expired));
}

#[test]
fn interruption_at_permission_expiry_supersedes_it_and_resumes_muted() {
    let mut call = listening();
    let expired = prepare(&mut call, 3);
    assert_eq!(
        step(&mut call, MicReady(expired), 33),
        Effect::MicUnavailable
    );
    let later = prepare(&mut call, 34);
    let Effect::Suspend(first) = step(&mut call, OutputLost, 64) else {
        panic!("lost interruption")
    };
    assert_eq!(step(&mut call, MicReady(later), 65), Effect::None);
    let account = [1; 32];
    let endpoint = [2; 32];
    assert_eq!(
        step(&mut call, PeerReplaced { account, endpoint }, 65),
        Effect::Rebind { account, endpoint }
    );
    assert_eq!(step(&mut call, Unmute, 65), Effect::OutputUnavailable);
    assert_eq!(step(&mut call, Deafen(true), 66), Effect::None);
    let resume = |id| Revalidated(id, Route::MonoEchoControlled);
    assert_eq!(step(&mut call, resume(first), 67), Effect::SilenceVoice);
    assert_eq!(step(&mut call, Unmute, 68), Effect::UndeafenFirst);
    assert_eq!(step(&mut call, Deafen(false), 69), Effect::ResumeListening);
    assert_eq!(call.phase(), Phase::Listening);
    assert!(matches!(
        step(&mut call, OutputLost, 70),
        Effect::Suspend(_)
    ));
    assert_eq!(step(&mut call, resume(first), 71), Effect::None);
    assert_eq!(
        step(&mut call, Tick, 100),
        Effect::Close(EndReason::Expired)
    );
    assert_eq!(call.phase(), Phase::Idle);
}

#[test]
fn invitation_at_expiry_closes_before_ringing_and_keeps_the_new_route() {
    let mut call = Call::default();
    let _ = step(&mut call, Join, 0);
    let old = call.generation();
    assert_eq!(
        call.step(old, Invite { account: [1; 32] }, TIMEOUT),
        [Effect::Close(EndReason::Expired), Effect::Ring]
    );
    assert!(call.step(old, End(EndReason::Full), TIMEOUT).is_empty());
    let _ = step(&mut call, RouteChanged(Route::Headphones), 31);
    let _ = step(&mut call, Accept, 32);
    let _ = step(&mut call, SeatConfirmed, 33);
    let request = prepare(&mut call, 34);
    let _ = step(&mut call, MicReady(request), 35);
    let account = [2; 32];
    let endpoint = [3; 32];
    assert_eq!(
        step(&mut call, PeerReplaced { account, endpoint }, 36),
        Effect::Rebind { account, endpoint }
    );
    assert!(call.permits_capture(request));
    assert_eq!(
        step(&mut call, End(EndReason::RunnerClosed), 37),
        Effect::Close(EndReason::RunnerClosed)
    );
    assert!(!call.permits_capture(request));
}

// Independent authorization ledger. Derive the visible phase from facts
// about the offer, seat, output and consent, not from the previous phase.
#[derive(Default)]
struct Model {
    generation: u64,
    rings: Vec<(u64, [u8; 32])>,
    offer: Option<u64>,
    accepted: bool,
    seated: bool,
    eligible_route: bool,
    deaf: bool,
    resume: Option<(Request, u64)>,
    consent: Option<(Request, u64)>,
    open: bool,
    requests: Vec<Request>,
}

impl Model {
    fn phase(&self) -> Phase {
        if self.offer.is_some() {
            return if self.accepted {
                Phase::Connecting
            } else {
                Phase::Ringing
            };
        }
        if !self.seated {
            return Phase::Idle;
        }
        if let Some((request, _)) = self.resume {
            return Phase::Suspended {
                request,
                deafened: self.deaf,
            };
        }
        if self.deaf {
            return Phase::Deafened;
        }
        match self.consent {
            Some((request, _)) if self.open => Phase::Talking(request),
            Some((request, _)) => Phase::Preparing(request),
            None => Phase::Listening,
        }
    }

    fn deadline(&self) -> Option<u64> {
        self.offer
            .or(self.resume.map(|r| r.1))
            .or(self.consent.filter(|_| !self.open).map(|r| r.1))
            .map(|start| start + 30)
    }

    fn advance(&mut self, event: Event, now: u64, effects: &[Effect]) {
        let expired = self.deadline().is_some_and(|end| now >= end);
        let mut effects = effects.iter().copied();
        if self.offer.is_some() || self.seated {
            let end = match event {
                End(reason) => Some(reason),
                _ if expired && self.consent.is_none() => Some(EndReason::Expired),
                _ => None,
            };
            if let Some(reason) = end {
                assert_eq!(effects.next(), Some(Effect::Close(reason)));
                *self = Self {
                    generation: self.generation + 1,
                    rings: std::mem::take(&mut self.rings),
                    requests: std::mem::take(&mut self.requests),
                    ..Self::default()
                };
                if !matches!(event, Invite { .. }) {
                    assert!(effects.next().is_none());
                    return;
                }
            } else if expired {
                self.consent = None;
                assert_eq!(effects.next(), Some(Effect::MicUnavailable));
            }
        }
        let idle = self.offer.is_none() && !self.seated;
        let active = self.seated && self.resume.is_none();
        let mut expected = None;
        match event {
            Invite { account } => {
                let recent: Vec<_> = self.rings.iter().filter(|(at, _)| now - at < 60).collect();
                if idle && recent.len() < 3 && !recent.iter().any(|(_, id)| *id == account) {
                    self.rings.push((now, account));
                    self.offer = Some(now);
                    self.generation += 1;
                    expected = Some(Effect::Ring);
                } else {
                    expected = Some(Effect::Busy);
                }
            }
            Join if idle => {
                self.offer = Some(now);
                self.accepted = true;
                self.generation += 1;
                expected = Some(Effect::RequestSeat);
            }
            Accept if self.offer.is_some() && !self.accepted => {
                self.accepted = true;
                expected = Some(Effect::RequestSeat);
            }
            SeatConfirmed if self.offer.is_some() && self.accepted => {
                self.seated = true;
                self.offer = None;
                expected = Some(Effect::OpenOutput);
            }
            RouteChanged(route) if !idle && self.resume.is_none() => {
                self.eligible_route = route != Route::ListenOnly;
                if self.consent.take().is_some() {
                    expected = Some(Effect::CloseCapture);
                }
            }
            Unmute if self.seated && self.consent.is_none() => {
                if !active {
                    expected = Some(Effect::OutputUnavailable);
                } else if self.deaf {
                    expected = Some(Effect::UndeafenFirst);
                } else if !self.eligible_route {
                    expected = Some(Effect::RouteUnavailable);
                } else {
                    let Some(Effect::PrepareMic(id)) = effects.next() else {
                        panic!("no request")
                    };
                    self.record(id);
                    self.consent = Some((id, now));
                }
            }
            MicReady(id) if self.consent.is_some_and(|c| c.0 == id) && !self.open => {
                self.open = true;
                expected = Some(Effect::OpenCapture(id));
            }
            MicFailed(id) if self.consent.is_some_and(|c| c.0 == id) => {
                self.consent = None;
                expected = Some(Effect::MicUnavailable);
            }
            Mute if self.consent.is_some() => {
                self.consent = None;
                expected = Some(Effect::CloseCapture);
            }
            Deafen(value) if self.seated && self.deaf != value => {
                self.deaf = value;
                self.consent = None;
                if active {
                    expected = Some(if value {
                        Effect::SilenceVoice
                    } else {
                        Effect::ResumeListening
                    });
                }
            }
            OutputLost if active => {
                let Some(Effect::Suspend(id)) = effects.next() else {
                    panic!("no suspension")
                };
                self.record(id);
                self.resume = Some((id, now));
                self.consent = None;
            }
            Revalidated(id, route) if self.resume.is_some_and(|r| r.0 == id) => {
                self.resume = None;
                self.eligible_route = route != Route::ListenOnly;
                expected = Some(if self.deaf {
                    Effect::SilenceVoice
                } else {
                    Effect::ResumeListening
                });
            }
            PeerReplaced { account, endpoint } if self.seated => {
                expected = Some(Effect::Rebind { account, endpoint })
            }
            _ => {}
        }
        self.open &= self.consent.is_some();
        assert_eq!(effects.next(), expected);
        assert_eq!(effects.next(), None);
    }

    fn record(&mut self, id: Request) {
        assert_eq!(id.generation, Generation(self.generation));
        assert!(!self.requests.contains(&id));
        self.requests.push(id);
    }
}

#[hegel::test(test_cases = 256)]
fn arbitrary_prefixes_match_the_authorization_ledger(tc: TestCase) {
    let mut call = Call::default();
    let mut model = Model::default();
    let mut now = 0;
    for op in tc.draw(
        gs::vecs(gs::integers::<u8>().max_value(31))
            .min_size(8)
            .max_size(128),
    ) {
        now += tc.draw(gs::sampled_from(&[0, 1, 2, 3, 5, 29, 30, 61]));
        let generation = match tc.draw(gs::integers::<u8>().max_value(15)) {
            1 => Generation(model.generation.wrapping_sub(1)),
            2 => Generation(model.generation + 1),
            _ => Generation(model.generation),
        };
        let id = if model.requests.is_empty() {
            Request {
                generation,
                serial: NonZeroU64::MAX,
            }
        } else if tc.draw(gs::booleans()) {
            tc.draw(gs::sampled_from(&model.requests))
        } else {
            *model.requests.last().unwrap()
        };
        let route = tc.draw(gs::sampled_from(&[
            Route::ListenOnly,
            Route::Headphones,
            Route::MonoEchoControlled,
        ]));
        let account = [tc.draw(gs::integers::<u8>().max_value(4)); 32];
        let progress = match model.phase() {
            Phase::Idle => Join,
            Phase::Ringing => Accept,
            Phase::Connecting => SeatConfirmed,
            Phase::Listening if !model.eligible_route => RouteChanged(Route::Headphones),
            Phase::Listening => Unmute,
            Phase::Preparing(r) => MicReady(r),
            Phase::Talking(_) => OutputLost,
            Phase::Suspended { request, .. } => Revalidated(request, route),
            Phase::Deafened => Deafen(false),
        };
        let event = match op {
            0 => Join,
            1 => Accept,
            2 => SeatConfirmed,
            3 => Tick,
            4..=7 => End(tc.draw(gs::sampled_from(&[
                EndReason::Left,
                EndReason::Declined,
                EndReason::Refused,
                EndReason::Full,
                EndReason::Expired,
                EndReason::RunnerClosed,
                EndReason::AuthorityLost,
                EndReason::Replaced,
                EndReason::Disconnected,
            ]))),
            8 => Deafen(true),
            9 => Deafen(false),
            10 => Mute,
            11 => OutputLost,
            12 => Revalidated(id, route),
            13 => MicReady(id),
            14 => MicFailed(id),
            15 => PeerReplaced {
                account,
                endpoint: [7; 32],
            },
            16 | 17 => Unmute,
            18 | 19 => Invite { account },
            20 => RouteChanged(route),
            _ => progress,
        };
        let effects = call.step(generation, event, Duration::from_secs(now));
        if generation.0 == model.generation {
            model.advance(event, now, &effects);
        } else {
            assert!(effects.is_empty());
        }
        assert_eq!(call.phase(), model.phase());
        assert_eq!(call.generation(), Generation(model.generation));
        assert_eq!(call.deadline(), model.deadline().map(Duration::from_secs));
        for &request in model.requests.iter().chain([&id]) {
            assert_eq!(
                call.permits_capture(request),
                model.phase() == Phase::Talking(request)
            );
        }
    }
}
