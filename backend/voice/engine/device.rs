//! Linux worker side of the two private streams. One owner serializes
//! dispatch, asynchronous device completions and the render clock. Device
//! callbacks carry a copy of State from when the operation started.
use super::*;
use crate::capture;
use crate::wire::{
    self, DeviceOutput, Frame, Kind, Lane, Message, Microphone, Outbox, Reader, Recovery, Route,
    Way,
};
use std::{
    collections::VecDeque,
    io::{self, Write},
    num::NonZeroU64 as Serial,
    os::{fd::BorrowedFd, unix::net::UnixStream},
};

#[cfg(test)]
mod tests;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct State {
    generation: u64,
    loss: u64,
    recovery: u64,
    request: u64,
    live: bool,
    capture: bool,
    write_control: bool,
    write_media: bool,
    /// Packets with my voice go out now.
    sending: bool,
}

impl State {
    fn same_output(&self, other: &Self) -> bool {
        self.generation != 0
            && self.generation == other.generation
            && self.loss == other.loss
            && self.recovery == other.recovery
    }
}

/// Longer than any speaker takes at once.
const STILL_US: u64 = 100_000;

/// Somebody's sign stays for so many samples after their last sound, so that
/// it does not flicker.
const SPEAKS: u64 = 14_400;

/// So many samples.
const SECOND: u64 = 48_000;

struct Device {
    control: UnixStream,
    media: UnixStream,
    commands: Reader,
    packets: Reader,
    responses: Outbox<(Serial, Serial)>,
    newest: u64,
    last_stream: u64,
    call: Option<Active>,
    echoes: bool,
    positional: bool,
    /// How sure the detector must be, from 0 to 1.
    sure: f32,
}

struct Active {
    generation: Serial,
    engine: Box<Voice>,
    output: DeviceOutput,
    recovery: Option<Recovery>,
    loss: u64,
    route: Route,
    granted: bool,
    input: Option<Box<capture::Capture>>,
    way: Way,
    /// Its first sound has come.
    runs: bool,
    ear: Ear,
    sending: bool,
    /// The newest packets that were not sent, because I was silent.
    past: VecDeque<wire::Packet>,
    /// Where the speaker was when a packet came, and since when, in us.
    stands: (u64, u64),
}

/// The ear knows of a word only when it has begun. Then so many packets from
/// before go out as well, at once. The listener skips the silent ones among
/// them, and catches up with the rest in my first pause.
const PAST: usize = 7;

/// Whether I speak.
#[derive(Default)]
struct Ear(usize);

impl Ear {
    /// 400 ms of samples after the last voice: a pause between two words is
    /// shorter.
    const HOLD: usize = 19_200;

    fn hear(&mut self, sure: bool, samples: usize) {
        self.0 = if sure {
            Self::HOLD
        } else {
            self.0.saturating_sub(samples)
        };
    }

    fn speaks(&self) -> bool {
        self.0 > 0
    }
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Active {
    /// The microphone is closed, or its sound broke off.
    fn retire(&mut self) {
        self.input = None;
        self.granted = false;
        self.runs = false;
        self.ear = Ear::default();
        self.sending = false;
        self.past.clear();
    }

    fn request(&self) -> Option<Serial> {
        match self.engine.mic {
            Mic::Idle | Mic::Closed { .. } => None,
            Mic::Prepared | Mic::Open(_) => Serial::new(self.engine.request),
        }
    }

    fn permit(&self) -> Option<(Serial, Serial)> {
        if self.output.live() && matches!(self.engine.mic, Mic::Open(_)) {
            Some((self.generation, self.request()?))
        } else {
            None
        }
    }

    fn receive(&mut self, stream: Serial, us: u64, packet: wire::Packet) {
        // The time of arrival is where the speaker is now. Any other clock
        // would drift away from it, and each pause of the speaker would add
        // to the distance until nobody is heard.
        let at = self.engine.next.unwrap_or(self.engine.earliest);
        if self.stands.0 != at {
            self.stands = (at, us);
        }
        // After a network that stood still, packets come all at once. Only
        // when time goes by between them it is the speaker that does.
        let still = us.saturating_sub(self.stands.1) > STILL_US;
        // One that is late or too much is lost like any other.
        if let Some(track) = self.engine.streams.get_mut(&stream.get()) {
            if still {
                track.playout.catch_up();
            }
            let _lost = track.playout.push(packet.sequence(), at, packet.opus());
        } else if let Some((of, app)) = &mut self.engine.app
            && *of == stream.get()
        {
            if still {
                app.playout.catch_up();
            }
            let _lost = app.playout.push(packet.sequence(), at, packet.opus());
        }
    }
}

impl Device {
    fn state(&self) -> State {
        let mut state = State {
            write_control: self.responses.pending() == Some(Lane::ToPeer),
            write_media: self.responses.pending() == Some(Lane::Encoded),
            ..State::default()
        };
        if let Some(call) = &self.call {
            state.generation = call.generation.get();
            state.loss = call.loss;
            state.recovery = call.recovery.map_or(0, |r| r.request.get());
            state.request = call.request().map_or(0, Serial::get);
            state.live = call.output.live();
            state.capture = call.permit().is_some();
            state.sending = state.capture && call.sending;
        }
        state
    }

    fn reply(&mut self, message: Message) -> io::Result<()> {
        self.responses.control(Frame {
            generation: self.call.as_ref().ok_or_else(invalid)?.generation,
            message,
        })
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "answers go the other way")]
    fn input(&mut self, frame: Frame) -> io::Result<()> {
        let Frame {
            generation,
            message,
        } = frame;
        let g = generation.get();
        if message == Message::Open {
            if g <= self.newest {
                // An obsolete open cannot replace a call.
                return Ok(());
            }
            self.newest = g;
            self.responses.purge();
            self.call = Some(Active {
                generation,
                engine: lalia_voice_create(g),
                output: DeviceOutput::default(),
                recovery: None,
                loss: 0,
                route: Route::ListenOnly,
                granted: false,
                input: None,
                way: Way::Hold,
                runs: false,
                ear: Ear::default(),
                sending: false,
                past: VecDeque::with_capacity(PAST),
                stands: (0, 0),
            });
            return Ok(());
        }
        let Some(call) = self.call.as_mut().filter(|c| c.generation == generation) else {
            if g > self.newest && !matches!(message, Message::Received { .. }) {
                return Err(invalid());
            }
            return Ok(());
        };
        match message {
            Message::Close => {
                self.reply(Message::Closed)?;
                self.call = None;
            }
            Message::Revalidate(token) => {
                if call.output.revalidate(token) {
                    call.recovery = Some(token);
                }
            }
            Message::Bind {
                stream,
                account,
                kind,
            } => {
                if stream.get() <= self.last_stream {
                    return Err(invalid());
                }
                self.last_stream = stream.get();
                let engine = &mut call.engine;
                let bound = !call.output.live()
                    || match kind {
                        Kind::Voice => {
                            lalia_voice_bind(Some(engine), g, stream.get(), Some(&account))
                        }
                        Kind::App => bind_app(engine, stream.get()),
                    };
                if !bound {
                    return Err(invalid());
                }
            }
            // Also while there is no speaker: it opens when the speaker runs, and
            // the worker sees whether an open microphone is still wanted.
            Message::Prepare { request, way } => {
                if request.get() <= call.engine.request {
                    return Ok(());
                }
                if !lalia_voice_prepare(Some(&mut call.engine), g, request.get()) {
                    return Err(invalid());
                }
                call.retire();
                call.way = way;
                if call.output.live() && call.route == Route::ListenOnly {
                    self.mic(Microphone::Missing)?;
                }
            }
            Message::Gate { request, open } if call.request() == Some(request) => {
                if !open {
                    self.responses.purge();
                    call.retire();
                    lalia_voice_gate(Some(&mut call.engine), g, request.get(), false);
                } else if call.granted && matches!(call.engine.mic, Mic::Prepared) {
                    if lalia_voice_gate(Some(&mut call.engine), g, request.get(), true) {
                        self.responses.capture(generation, request)?;
                        call.input = Some(capture::create());
                    } else {
                        self.failed(request, Microphone::Failed)?;
                    }
                }
            }
            _ if !call.output.live() => {}
            // The stream may have ended with its route.
            Message::Volume { stream, percent } => {
                let volume = f32::from(percent) / 100.;
                if let Some(stream) = call.engine.streams.get_mut(&stream.get()) {
                    stream.talker.volume(volume);
                } else if let Some((of, app)) = &mut call.engine.app
                    && *of == stream.get()
                {
                    app.wanted = volume;
                }
            }
            Message::Place { stream, degrees } => {
                if let Some(stream) = call.engine.streams.get_mut(&stream.get()) {
                    stream.talker.place(degrees);
                }
            }
            Message::Flush(stream) => {
                lalia_voice_flush(Some(&mut call.engine), g, stream.get());
            }
            Message::Received {
                stream,
                arrival_us,
                packet,
            } => call.receive(stream, arrival_us, packet),
            Message::Rate {
                request,
                rate,
                loss,
            } if call.permit() == Some((generation, request)) => {
                let Mic::Open(encoder) = &mut call.engine.mic else {
                    return Err(invalid());
                };
                if encoder.configure(rate, loss.into()).is_err() {
                    self.failed(request, Microphone::Failed)?;
                }
            }
            Message::Gate { .. } | Message::Rate { .. } => {}
            _ => return Err(invalid()),
        }
        Ok(())
    }

    fn rebuffer(&mut self) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let Mic::Open(encoder) = &mut call.engine.mic else {
            return Ok(());
        };
        if encoder.rebuffer().is_err() {
            let request = call.request().ok_or_else(invalid)?;
            return self.failed(request, Microphone::Failed);
        }
        call.input = Some(capture::create());
        call.ear = Ear::default();
        call.past.clear();
        Ok(())
    }

    fn ready(&mut self, route: Route) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let recovery = call.recovery;
        if call.output.ready(recovery) {
            call.route = route;
            self.reply(Message::Ready { recovery, route })?;
            if route == Route::ListenOnly {
                self.mic(Microphone::Missing)?;
            }
        }
        Ok(())
    }

    fn lost(&mut self, chosen: bool) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let loss = call.output.lost().ok_or_else(invalid)?;
        call.loss = loss.get();
        call.retire();
        call.recovery = None;
        lalia_voice_route(Some(&mut call.engine), call.generation.get());
        self.reply(Message::OutputLost { loss, chosen })
    }

    fn failed(&mut self, request: Serial, state: Microphone) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        call.retire();
        lalia_voice_gate(
            Some(&mut call.engine),
            call.generation.get(),
            request.get(),
            false,
        );
        self.reply(Message::Mic { request, state })
    }

    fn mic(&mut self, state: Microphone) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let Some(request) = call.request() else {
            return Ok(());
        };
        if state != Microphone::Ready {
            return self.failed(request, state);
        }
        if !call.granted {
            call.granted = true;
            self.reply(Message::Mic { request, state })?;
        }
        Ok(())
    }

    fn tick(
        &mut self,
        media: &Stereo,
        capture: Option<&[f32; BLOCK]>,
        output: &mut Stereo,
    ) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let permit = call.permit();
        let at = call.engine.next.unwrap_or(call.engine.earliest);
        let mut packet = Packet {
            sequence: 0,
            size: 0,
            data: [0; 80],
        };
        call.engine.echoes = self.echoes;
        call.engine.mixer.positional = self.positional;
        let speaks = call.ear.speaks();
        call.engine.speaks = call.way == Way::Hold || speaks;
        let first = capture.is_some() && permit.is_some() && !call.runs;
        call.runs |= first;
        match lalia_voice_tick(
            Some(&mut call.engine),
            call.generation.get(),
            at,
            Some(media),
            permit
                .filter(|_| capture.is_some())
                .map_or(0, |(_, r)| r.get()),
            capture.filter(|_| permit.is_some()),
            Some(output),
            Some(&mut packet),
        ) {
            // The engine latched the failure and silenced the affected
            // path. Only a control operation may free the retired codecs.
            Tick::Failed | Tick::CaptureClosed => Ok(()),
            Tick::Rendered => {
                // While the node does not read, one waits, and not all.
                if (at + BLOCK as u64).is_multiple_of(SECOND)
                    && self.responses.pending() != Some(Lane::ToPeer)
                {
                    self.reply(Message::Second)?;
                }
                if let Some((_, request)) = permit.filter(|_| first) {
                    let state = Microphone::Runs;
                    self.reply(Message::Mic { request, state })?;
                }
                if packet.size != 0 {
                    let key = permit.ok_or_else(invalid)?;
                    let call = self.call.as_mut().ok_or_else(invalid)?;
                    // The encoder hears the pauses as well, and the numbers
                    // go on, so nothing jumps when I speak again.
                    let len = usize::try_from(packet.size).map_err(|_| invalid())?;
                    let encoded = wire::Packet::new(packet.sequence, &packet.data[..len])
                        .ok_or_else(invalid)?;
                    call.sending = call.way != Way::Speak || speaks;
                    if !call.sending {
                        if call.past.len() == PAST {
                            call.past.pop_front();
                        }
                        call.past.push_back(encoded);
                        return Ok(());
                    }
                    for packet in call.past.drain(..).chain([encoded]) {
                        if !self.responses.encoded(key.0, key.1, packet, key) {
                            return Err(invalid());
                        }
                    }
                }
                Ok(())
            }
        }
    }

    fn settle(&mut self) -> io::Result<()> {
        if let Some(call) = &self.call {
            if call.engine.failed {
                return self.lost(false);
            }
            if matches!(call.engine.mic, Mic::Closed { .. }) {
                let request = Serial::new(call.engine.request).ok_or_else(invalid)?;
                return self.failed(request, Microphone::Failed);
            }
        }
        Ok(())
    }

    fn pump(&mut self) -> io::Result<()> {
        self.settle()?;
        // Bound work per wake. Both sockets are level-triggered; leave
        // unread bytes for the next dispatch rather than starving devices.
        for _ in 0..32 {
            match self.commands.read(&self.control) {
                Ok(frame) => self.input(frame)?,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        for _ in 0..64 {
            match self.packets.read(&self.media) {
                Ok(frame) => self.input(frame)?,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        let current = self.call.as_ref().and_then(Active::permit);
        while self.responses.pending().is_some() {
            match self.responses.write(
                |key| Some(*key) == current,
                |lane, bytes| {
                    if lane == Lane::ToPeer {
                        (&self.control).write(bytes)
                    } else {
                        (&self.media).write(bytes)
                    }
                },
            ) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                result => result?,
            }
        }
        Ok(())
    }
}

fn fifo<'a>(
    device: Option<&'a mut Device>,
    token: Option<&State>,
) -> Option<&'a mut capture::Capture> {
    let token = token?;
    let call = device?.call.as_mut()?;
    let (generation, request) = call.permit()?;
    if !token.capture || token.generation != generation.get() || token.request != request.get() {
        return None;
    }
    call.input.as_deref_mut()
}

#[unsafe(no_mangle)]
extern "C" fn lalia_capture_push(
    mut device: Option<&mut Device>,
    token: Option<&State>,
    samples: *const f32,
    len: usize,
    sure: f32,
) -> bool {
    let needed = device.as_ref().map_or(1., |d| d.sure);
    // SAFETY: the worker lends initialized post-APM mono samples
    // until the synchronous copy returns.
    let pushed = unsafe { capture::push(fifo(device.as_deref_mut(), token), samples, len) };
    if let Some(call) = device.and_then(|d| d.call.as_mut()).filter(|_| pushed) {
        call.ear.hear(sure >= needed, len);
    }
    pushed
}

#[unsafe(no_mangle)]
extern "C" fn lalia_capture_read(
    device: Option<&mut Device>,
    token: Option<&State>,
    block: Option<&mut [f32; BLOCK]>,
) -> i32 {
    capture::read(fifo(device, token), block)
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_create(control: i32, media: i32) -> Option<Box<Device>> {
    if control < 0 || media < 0 || control == media {
        return None;
    }
    let duplicate = |fd| {
        // SAFETY: VoiceLink lends valid descriptors until disconnect,
        // which joins the worker before releasing either descriptor.
        let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
        let socket = UnixStream::from(borrowed.try_clone_to_owned().ok()?);
        socket.set_nonblocking(true).ok()?;
        Some(socket)
    };
    Some(Box::new(Device {
        control: duplicate(control)?,
        media: duplicate(media)?,
        commands: Reader::new(Lane::ToRunner),
        packets: Reader::new(Lane::Received),
        responses: Outbox::to_peer(),
        newest: 0,
        last_stream: 0,
        call: None,
        echoes: false,
        positional: false,
        sure: 0.2,
    }))
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_destroy(_device: Option<Box<Device>>) {}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_pump(device: Option<&mut Device>, state: Option<&mut State>) -> bool {
    let (Some(device), Some(state)) = (device, state) else {
        return false;
    };
    if device.pump().is_err() {
        *state = State::default();
        return false;
    }
    *state = device.state();
    true
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_echoes(device: Option<&mut Device>, echoes: bool) {
    if let Some(device) = device {
        device.echoes = echoes;
    }
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_positional(device: Option<&mut Device>, positional: bool) {
    if let Some(device) = device {
        device.positional = positional;
    }
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_sure(device: Option<&mut Device>, sure: f32) {
    if let Some(device) = device {
        device.sure = sure;
    }
}

/// Fills in the devices whose voice comes now, and says how many.
#[unsafe(no_mangle)]
extern "C" fn lalia_device_speaking(
    device: Option<&Device>,
    ids: Option<&mut [Id; wire::MAX_STREAMS]>,
) -> usize {
    let call = device.and_then(|d| d.call.as_ref());
    let (Some(call), Some(ids)) = (call, ids) else {
        return 0;
    };
    let now = call.engine.next.unwrap_or(0);
    let streams = call.engine.streams.values();
    let speaking = streams.filter(|s| s.voiced.is_some_and(|at| now - at <= SPEAKS));
    let mut count = 0;
    for (id, stream) in ids.iter_mut().zip(speaking) {
        *id = stream.account;
        count += 1;
    }
    count
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_event(
    device: Option<&mut Device>,
    token: Option<&State>,
    event: u8,
) -> bool {
    let (Some(device), Some(token)) = (device, token) else {
        return false;
    };
    if device.settle().is_err() {
        return false;
    }
    let current = device.state();
    if !current.same_output(token) {
        return true;
    }
    match event {
        0 => device.lost(false),
        7 => device.lost(true),
        1 => device.ready(Route::ListenOnly),
        2 => device.ready(Route::Duplex),
        3 | 4 | 8 | 9 if token.request == current.request => device.mic(match event {
            4 => Microphone::Ready,
            8 => Microphone::Missing,
            9 => Microphone::Refused,
            _ => Microphone::Failed,
        }),
        3 | 4 | 8 | 9 => Ok(()),
        // Device establishment failed. No automatic retries; keep the
        // authenticated link available for another explicit join.
        5 if !current.live => device.input(Frame {
            generation: device.call.as_ref().unwrap().generation,
            message: Message::Close,
        }),
        5 => Ok(()),
        6 if token.capture && current.capture && token.request == current.request => {
            device.rebuffer()
        }
        6 => Ok(()),
        _ => return false,
    }
    .is_ok()
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_tick(
    device: Option<&mut Device>,
    token: Option<&State>,
    media: Option<&Stereo>,
    capture: Option<&[f32; BLOCK]>,
    output: Option<&mut Stereo>,
) -> bool {
    let Some(output) = output else { return false };
    output.fill([0.; 2]);
    let (Some(device), Some(token), Some(media)) = (device, token, media) else {
        return false;
    };
    let current = device.state();
    if !current.live
        || !token.live
        || !current.same_output(token)
        || current.capture != token.capture
        || current.request != token.request
    {
        return true;
    }
    device.tick(media, capture, output).is_ok()
}
