//! Peer half of the private Linux audio link. The network session drives
//! this directly: no command queue or background copy of call authority.
use super::{Channel, Id, Pair, Playout, Received, Roster, Source, pair};
use lalia_core::voice::{Call, Effect, EndReason, Event, Generation, Phase, Request, Route};
use lalia_voice::{
    rate::Controller,
    wire::{self, Frame, Lane, Message, Outbox, Packet, PeerOutput, Reader},
};
use std::{collections::BTreeSet, io, num::NonZeroU64 as Serial, time::Duration};
use tokio::{net::UnixStream, time::Instant};

const _: () = assert!(wire::MAX_STREAMS == crate::network_routes::MAX_LINKS);

struct Track {
    source: Source,
    permit: Playout,
    stream: Serial,
    start: Instant,
}

struct Output {
    generation: Serial,
    opening: Option<Duration>,
    state: PeerOutput,
    tracks: Vec<Track>,
}

#[derive(Default)]
#[must_use]
pub struct Update {
    pub effects: Vec<Effect>,
    /// Also set on the initial (muted) open, which has no Call effect.
    pub ready: Option<Route>,
    /// Fan out synchronously via Channel::send, which rechecks both the
    /// original mic request and each destination binding.
    pub encoded: Option<(Request, Packet)>,
}

pub struct Runner {
    control: UnixStream,
    media: UnixStream,
    replies: Reader,
    packets: Reader,
    send: Outbox<(Source, Playout)>,
    epoch: Instant,
    call: Call,
    newest: u64,
    output: Option<Output>,
}

/// Split waiting from dispatch so the driver can listen on the same
/// channels it has to consult at the last possible moment before writing.
pub struct Wake(Option<Lane>);

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Runner {
    pub fn new(control: UnixStream, media: UnixStream) -> Self {
        Self {
            control,
            media,
            replies: Reader::new(Lane::ToPeer),
            packets: Reader::new(Lane::Encoded),
            send: Outbox::to_runner(),
            epoch: Instant::now(),
            call: Call::default(),
            newest: 0,
            output: None,
        }
    }

    pub fn call(&self) -> &Call {
        &self.call
    }

    pub fn invite(&mut self, account: Id, elapsed: Duration) -> io::Result<Vec<Effect>> {
        let now = self.epoch.elapsed();
        let mut effects = self.apply(self.call.generation(), Event::Tick, now)?;
        effects.extend(self.call.invite(account, now, elapsed));
        Ok(effects)
    }

    fn queue(&mut self, message: Message) -> io::Result<()> {
        self.send.control(Frame {
            generation: self.output.as_ref().ok_or_else(invalid)?.generation,
            message,
        })
    }

    /// Local intent or a verified room transition. Device completions
    /// come only from the corresponding authenticated socket.
    pub fn step(&mut self, generation: Generation, event: Event) -> io::Result<Vec<Effect>> {
        match event {
            Event::SeatConfirmed
            | Event::MicReady(_)
            | Event::MicFailed(_)
            | Event::RouteChanged(_)
            | Event::OutputLost
            | Event::Revalidated(..) => Err(invalid()),
            _ => self.apply(generation, event, self.epoch.elapsed()),
        }
    }

    /// Only after confirming the local seat in the current projection.
    pub fn confirm(
        &mut self,
        generation: Generation,
        genesis: Id,
        call: Id,
    ) -> io::Result<Vec<Effect>> {
        let opening = self.call.deadline();
        let effects = self.apply(generation, Event::SeatConfirmed, self.epoch.elapsed())?;
        if effects.contains(&Effect::OpenOutput) {
            self.newest = generation.number();
            self.output = Some(Output {
                generation: Serial::new(self.newest).ok_or_else(invalid)?,
                opening,
                state: PeerOutput::default(),
                tracks: Vec::new(),
            });
            self.queue(Message::Open { genesis, call })?;
        }
        Ok(effects)
    }

    fn apply(
        &mut self,
        generation: Generation,
        event: Event,
        now: Duration,
    ) -> io::Result<Vec<Effect>> {
        let before = self.call.phase();
        let effects = self.call.step(generation, event, now);
        for effect in &effects {
            match *effect {
                Effect::PrepareMic(request) => self.queue(Message::Prepare(request.serial()))?,
                Effect::OpenCapture(request) => self.queue(Message::Gate {
                    request: request.serial(),
                    open: true,
                })?,
                Effect::CloseCapture | Effect::MicUnavailable => {
                    if let Phase::Preparing(request) | Phase::Talking(request) = before {
                        self.queue(Message::Gate {
                            request: request.serial(),
                            open: false,
                        })?;
                    }
                }
                Effect::SilenceVoice | Effect::Suspend(_) => {
                    self.send.purge();
                    self.output.as_mut().ok_or_else(invalid)?.tracks.clear();
                    if *effect == Effect::SilenceVoice {
                        self.queue(Message::Deafen(true))?;
                    }
                }
                Effect::ResumeListening => self.queue(Message::Deafen(false))?,
                Effect::Close(_) if self.output.is_some() => {
                    self.queue(Message::Close)?;
                    self.output = None;
                }
                _ => {}
            }
        }
        Ok(effects)
    }

    pub fn rate(&mut self, mic: Request, rate: &Controller) -> io::Result<()> {
        if self.call.permits_capture(mic) {
            self.queue(Message::Rate {
                request: mic.serial(),
                rate: rate.rate(),
                loss: u8::try_from(rate.loss_percent()).map_err(|_| invalid())?,
            })?;
        }
        Ok(())
    }

    /// Call after a ready transition and again after undeafen or recovery.
    /// The account and permission come from the same current pair.
    pub fn bind(
        &mut self,
        channel: &Channel,
        pair: &Pair,
        roster: &Roster,
        blocked: &BTreeSet<Id>,
        unrestricted: bool,
    ) -> io::Result<()> {
        let Some(output) = self.output.as_mut().filter(|o| o.state.live()) else {
            return Ok(());
        };
        let access = pair::Access {
            call: &self.call,
            roster,
            blocked,
            unrestricted,
        };
        let Some((account, permit)) = pair.playout(access, &channel.indices) else {
            return Ok(());
        };
        if channel.limit().is_none() || output.tracks.iter().any(|t| t.permit == permit) {
            return Ok(());
        }
        let stream = self.send.bind(output.generation, account)?;
        output.tracks.push(Track {
            source: channel.source(),
            permit,
            stream,
            start: Instant::now(),
        });
        Ok(())
    }

    pub fn flush(&mut self, binding: pair::Binding) -> io::Result<()> {
        if let Some(output) = &mut self.output
            && let Some(i) = output
                .tracks
                .iter()
                .position(|t| t.permit.binding() == binding)
        {
            self.send
                .flush(output.generation, output.tracks.swap_remove(i).stream)?;
        }
        Ok(())
    }

    pub fn receive(&mut self, packet: Received<'_>) -> bool {
        let Some(output) = &self.output else {
            return false;
        };
        let Some(track) = output.tracks.iter().find(|t| t.permit == packet.permit) else {
            return false;
        };
        let Some(audio) = Packet::new(packet.frame.sequence, packet.frame.opus) else {
            return false;
        };
        let Ok(us) = u64::try_from(track.start.elapsed().as_micros()) else {
            return false;
        };
        self.send.received(
            output.generation,
            track.stream,
            us,
            audio,
            (track.source, packet.permit),
        )
    }

    fn input(&mut self, frame: Frame, now: Duration) -> io::Result<Update> {
        let mut update = Update::default();
        if frame.generation.get() > self.newest {
            return Err(invalid());
        }
        let Some(output) = self
            .output
            .as_mut()
            .filter(|o| o.generation == frame.generation)
        else {
            return Ok(update);
        };
        let generation = self.call.generation();
        let event = match frame.message {
            Message::Ready { recovery, route } if output.state.ready(recovery) => {
                output.opening = None;
                let route = match route {
                    wire::Route::ListenOnly => Route::ListenOnly,
                    wire::Route::Headphones => Route::Headphones,
                    wire::Route::MonoEchoControlled => Route::MonoEchoControlled,
                };
                update.ready = Some(route);
                match self.call.phase() {
                    Phase::Suspended { request, .. } => Event::Revalidated(request, route),
                    _ => Event::RouteChanged(route),
                }
            }
            // Establishment failure is Closed. Entering suspension before
            // Ready would replace the original join deadline.
            Message::OutputLost(_) if output.opening.is_some() => return Err(invalid()),
            Message::OutputLost(loss) if output.state.newer(loss) => {
                update.effects = self.apply(generation, Event::OutputLost, now)?;
                if let Phase::Suspended { request, .. } = self.call.phase() {
                    let output = self.output.as_mut().ok_or_else(invalid)?;
                    let token = output
                        .state
                        .lost(loss, request.serial())
                        .ok_or_else(invalid)?;
                    self.queue(Message::Revalidate(token))?;
                }
                return Ok(update);
            }
            Message::Mic { request, success } => {
                let (Phase::Preparing(active) | Phase::Talking(active)) = self.call.phase() else {
                    return Ok(update);
                };
                if request != active.serial() {
                    return Ok(update);
                }
                if success {
                    Event::MicReady(active)
                } else {
                    Event::MicFailed(active)
                }
            }
            Message::Encoded { request, packet } => {
                if let Phase::Talking(mic) = self.call.phase()
                    && request == mic.serial()
                    && output.state.live()
                {
                    update.encoded = Some((mic, packet));
                }
                return Ok(update);
            }
            Message::Closed => {
                // Unsolicited on establishment failure. Do not echo Close.
                self.send.purge();
                self.output = None;
                Event::End(EndReason::RunnerClosed)
            }
            Message::Ready { .. } | Message::OutputLost(_) => return Ok(update),
            _ => return Err(invalid()),
        };
        update.effects = self.apply(generation, event, now)?;
        Ok(update)
    }

    fn deadline(&self) -> Option<Duration> {
        self.output
            .as_ref()
            .and_then(|o| o.opening)
            .or(self.call.deadline())
    }

    /// Cancellation safe. The session checks local authority before
    /// polling, and checks the current channel again at each media write.
    /// On any error drop both sockets and end the call.
    pub async fn next(
        &mut self,
        allowed: impl Fn(&Call, Source, Playout) -> bool,
    ) -> io::Result<Update> {
        let wake = self.wait().await?;
        self.dispatch(wake, allowed)
    }

    pub async fn wait(&self) -> io::Result<Wake> {
        let pending = self.send.pending();
        let deadline = self.deadline();
        let lane = tokio::select! {
            biased;
            () = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(self.epoch + at).await,
                    None => std::future::pending().await,
                }
            } => None,
            result = self.control.readable() => { result?; Some(Lane::ToPeer) }
            result = self.control.writable(), if pending == Some(Lane::ToRunner) => { result?; pending }
            result = self.media.readable() => { result?; Some(Lane::Encoded) }
            result = self.media.writable(), if pending == Some(Lane::Received) => { result?; pending }
        };
        Ok(Wake(lane))
    }

    /// Handle exactly one wake, synchronously in the winning select arm.
    pub fn dispatch(
        &mut self,
        Wake(lane): Wake,
        allowed: impl Fn(&Call, Source, Playout) -> bool,
    ) -> io::Result<Update> {
        let now = self.epoch.elapsed();
        if self.deadline().is_some_and(|at| now >= at) {
            let event = if self.call.deadline().is_some() {
                Event::Tick
            } else {
                Event::End(EndReason::Expired)
            };
            return Ok(Update {
                effects: self.apply(self.call.generation(), event, now)?,
                ..Update::default()
            });
        }
        let result = match lane {
            Some(Lane::ToPeer | Lane::Encoded) => {
                let (socket, reader) = if lane == Some(Lane::ToPeer) {
                    (&self.control, &mut self.replies)
                } else {
                    (&self.media, &mut self.packets)
                };
                socket.try_read(reader.buffer()).and_then(|n| {
                    if self.newest == 0 && n > 0 {
                        return Err(invalid());
                    }
                    reader.advance(n)
                })
            }
            Some(_) => self
                .send
                .write(
                    |&(source, permit)| allowed(&self.call, source, permit),
                    |lane, bytes| match lane {
                        Lane::ToRunner => self.control.try_write(bytes),
                        _ => self.media.try_write(bytes),
                    },
                )
                .map(|()| None),
            None => Ok(None),
        };
        match result {
            Ok(Some(frame)) => self.input(frame, now),
            Ok(None) => Ok(Update::default()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(Update::default()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests;
