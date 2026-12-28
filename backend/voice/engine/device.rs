//! The worker's side of its two lines. One owner serializes
//! dispatch, asynchronous completions, capture and playback. Device
//! callbacks carry a copy of State from when the operation started.
use super::*;
use crate::line::{Lent, Line};
use crate::reference::{OPEN, Reference};
use crate::wire::{
    self, DeviceOutput, Frame, Kind, Lane, Message, Microphone, Outbox, PAST, Reader, Recovery,
    Route, Way,
};
use std::{
    collections::VecDeque,
    io::{self, Write},
    num::NonZeroU64 as Serial,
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
    /// The worker is encoding my voice. Only the node sees the transport.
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
    micros: Option<extern "C" fn() -> i64>,
    control: Lent,
    media: Lent,
    commands: Reader,
    packets: Reader,
    responses: Outbox<(Serial, Serial, i64)>,
    newest: u64,
    last_stream: u64,
    call: Option<Active>,
    reference: Option<Reference>,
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
    way: Way,
    deadline_us: Option<i64>,
    /// Its first sound has come.
    runs: bool,
    /// Already reported a run of expired packets.
    stale: bool,
    /// First sample of the next microphone block, across all presses.
    captured: u64,
    /// At most one processed block for ducking. Never a source for encoding.
    local: Option<[f32; BLOCK]>,
    ear: Ear,
    sending: bool,
    /// The newest packets that were not sent, because I was silent.
    past: VecDeque<(i64, wire::Packet)>,
    /// First sample of the half-packet in the encoder.
    first_us: Option<i64>,
    /// Where the speaker was when a packet came, and since when, in us.
    stands: (u64, u64),
}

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
        self.deadline_us = None;
        self.granted = false;
        self.runs = false;
        self.stale = false;
        self.local = None;
        self.ear = Ear::default();
        self.sending = false;
        self.past.clear();
        self.first_us = None;
    }

    fn close_gate(&mut self) {
        self.retire();
        // Burn even a still-opening request. A late grant cannot reopen it.
        let request = self.engine.request;
        lalia_voice_gate(
            Some(&mut self.engine),
            self.generation.get(),
            request,
            false,
        );
    }

    fn request(&self) -> Option<Serial> {
        match self.engine.mic {
            Mic::Idle | Mic::Closed { .. } => None,
            Mic::Prepared | Mic::Open(_) => Serial::new(self.engine.request),
        }
    }

    fn permit(&self) -> Option<(Serial, Serial)> {
        if matches!(self.engine.mic, Mic::Open(_)) {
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

fn expired(micros: Option<extern "C" fn() -> i64>, deadline_us: Option<i64>) -> bool {
    deadline_us.is_some_and(|end| {
        let now = micros.map_or(-1, |read| read());
        now < 0 || !(1..=wire::GLOBAL_HOLD_US).contains(&end.saturating_sub(now))
    })
}

impl Device {
    fn expire(&mut self) {
        if let Some(call) = &mut self.call
            && expired(self.micros, call.deadline_us)
        {
            self.responses.purge();
            call.close_gate();
        }
    }

    fn state(&self) -> State {
        let mut state = State::default();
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
                way: Way::Hold,
                deadline_us: None,
                runs: false,
                stale: false,
                captured: 0,
                local: None,
                ear: Ear::default(),
                sending: false,
                past: VecDeque::with_capacity(PAST),
                first_us: None,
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
            // A microphone can start before the speaker.
            Message::Prepare {
                request,
                way,
                deadline_us,
            } => {
                if request.get() <= call.engine.request {
                    return Ok(());
                }
                if !lalia_voice_prepare(Some(&mut call.engine), g, request.get()) {
                    return Err(invalid());
                }
                call.retire();
                call.way = way;
                call.deadline_us = deadline_us;
                if expired(self.micros, deadline_us) {
                    call.close_gate();
                } else if call.output.live() && call.route == Route::ListenOnly {
                    self.mic(Microphone::Missing)?;
                }
            }
            Message::Gate { request, open } if call.request() == Some(request) => {
                if !open || expired(self.micros, call.deadline_us) {
                    self.responses.purge();
                    call.close_gate();
                } else if call.granted && matches!(call.engine.mic, Mic::Prepared) {
                    if lalia_voice_gate(Some(&mut call.engine), g, request.get(), true) {
                        self.responses.capture(generation, request)?;
                    } else {
                        self.failed(request, Microphone::Failed)?;
                    }
                }
            }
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
        call.ear = Ear::default();
        call.local = None;
        call.sending = false;
        self.responses.discontinuity();
        call.past.clear();
        call.first_us = None;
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

    fn lost(&mut self, chosen: bool, input: bool) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let loss = call.output.lost().ok_or_else(invalid)?;
        call.loss = loss.get();
        call.recovery = None;
        call.engine.reset_playback();
        if input {
            call.close_gate();
        }
        self.reply(Message::OutputLost {
            loss,
            chosen,
            input,
        })
    }

    fn failed(&mut self, request: Serial, state: Microphone) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        call.close_gate();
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

    fn record(&mut self, samples: &[f32; BLOCK], first_us: i64) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let key = call.permit().ok_or_else(invalid)?;
        let at = call.captured;
        call.captured = at.checked_add(BLOCK as u64).ok_or_else(invalid)?;
        let mut packet = Packet {
            sequence: 0,
            size: 0,
            data: [0; 80],
        };
        if !call
            .engine
            .capture(at, key.1.get(), Some(samples), &mut packet)
        {
            // The next pump reports the failure and frees the retired codec.
            return Ok(());
        }
        let speaks = call.ear.speaks();
        call.local = (call.way == Way::Hold || speaks).then_some(*samples);
        if !call.runs {
            call.runs = true;
            self.responses.control(Frame {
                generation: key.0,
                message: Message::Mic {
                    request: key.1,
                    state: Microphone::Runs,
                },
            })?;
        }
        if packet.size == 0 {
            call.first_us = Some(first_us);
            return Ok(());
        }
        let first_us = call.first_us.take().ok_or_else(invalid)?;
        // The encoder hears pauses too. Keep only the start of a possible word.
        let len = usize::try_from(packet.size).map_err(|_| invalid())?;
        let encoded =
            wire::Packet::new(packet.sequence, &packet.data[..len]).ok_or_else(invalid)?;
        call.sending = call.way != Way::Speak || speaks;
        if !call.sending {
            if call.past.len() == PAST {
                call.past.pop_front();
            }
            call.past.push_back((first_us, encoded));
            return Ok(());
        }
        for (first, packet) in call.past.drain(..).chain([(first_us, encoded)]) {
            let permit = (key.0, key.1, first);
            if !self.responses.encoded(key.0, key.1, first, packet, permit) {
                return Err(invalid());
            }
        }
        Ok(())
    }

    fn render(&mut self, media: &Stereo, output: &mut Stereo) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let engine = &mut call.engine;
        let at = engine.next.unwrap_or(engine.earliest);
        engine.mixer.positional = self.positional;
        let Some(media) = engine.playout(at, media) else {
            return Ok(());
        };
        engine.mixer.render(
            &media,
            call.local.take().as_ref(),
            self.reference.is_some(),
            output,
        );
        // Film time and the receiver advance on playback alone.
        if (at + BLOCK as u64).is_multiple_of(SECOND) {
            self.reply(Message::Second)?;
        }
        Ok(())
    }

    fn settle(&mut self) -> io::Result<()> {
        self.expire();
        if let Some(call) = &self.call {
            if call.engine.failed {
                return self.lost(false, false);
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
        // Bound work per wake, so that the devices do not starve. The rest
        // waits for the next one.
        let mut left = 32;
        while let Some(frame) = next(self.commands.read(&self.control))? {
            self.input(frame)?;
            left -= 1;
            if left == 0 {
                self.control.again();
                break;
            }
        }
        left = 64;
        while let Some(frame) = next(self.packets.read(&self.media))? {
            self.input(frame)?;
            left -= 1;
            if left == 0 {
                self.media.again();
                break;
            }
        }
        self.expire();
        let call = self.call.as_ref();
        let current = call.and_then(Active::permit);
        let deadline = call.and_then(|c| c.deadline_us);
        while self.responses.pending().is_some() {
            let mut stale = None;
            let written = self.responses.write(
                |&(generation, request, first)| {
                    if Some((generation, request)) != current || expired(self.micros, deadline) {
                        return false;
                    }
                    let fresh = self.micros.is_some_and(|now| wire::fresh(first, now()));
                    stale = Some((request, !fresh));
                    fresh
                },
                |lane, bytes| {
                    if lane == Lane::ToPeer {
                        (&self.control).write(bytes)
                    } else {
                        (&self.media).write(bytes)
                    }
                },
            );
            if let Some((request, stopped)) = stale {
                let call = self.call.as_mut().ok_or_else(invalid)?;
                if !std::mem::replace(&mut call.stale, stopped) && stopped {
                    self.reply(Message::Mic {
                        request,
                        state: Microphone::Stale,
                    })?;
                }
            }
            match written {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                result => result?,
            }
        }
        self.expire();
        Ok(())
    }
}

/// None if it would wait.
fn next(read: io::Result<Frame>) -> io::Result<Option<Frame>> {
    match read {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
        result => result.map(Some),
    }
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_create(lines: Option<&[Line; 2]>) -> Option<Box<Device>> {
    // SAFETY: device.h says that both stay until the device is destroyed.
    let [control, media] = lines?.map(|line| unsafe { Lent::new(line) });
    Some(Box::new(Device {
        micros: None,
        control,
        media,
        commands: Reader::new(Lane::ToRunner),
        packets: Reader::new(Lane::Received),
        responses: Outbox::to_peer(),
        newest: 0,
        last_stream: 0,
        call: None,
        reference: None,
        positional: false,
        sure: 0.2,
    }))
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_destroy(_device: Option<Box<Device>>) {}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_clock(device: Option<&mut Device>, micros: extern "C" fn() -> i64) {
    if let Some(device) = device {
        device.micros = Some(micros);
    }
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_deadline(device: Option<&Device>) -> i64 {
    device
        .and_then(|d| d.call.as_ref()?.deadline_us)
        .unwrap_or(0)
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_holding(device: Option<&Device>) -> bool {
    device
        .and_then(|d| d.call.as_ref())
        .is_some_and(|call| call.way == Way::Hold && call.request().is_some())
}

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
    if let Some(device) = device
        && echoes != device.reference.is_some()
    {
        device.reference = echoes.then(Reference::new);
    }
}

/// Only after a successful write. Null retires the previous route.
#[unsafe(no_mangle)]
extern "C" fn lalia_device_played(device: Option<&mut Device>, block: Option<&[f32; BLOCK]>) {
    if let Some(reference) = device.and_then(|d| d.reference.as_mut()) {
        match block {
            Some(samples) => reference.played(samples),
            None => reference.clear(),
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_reference(
    device: Option<&mut Device>,
    delay_us: i64,
    opening: bool,
    out: Option<&mut [[f32; BLOCK]; OPEN]>,
) -> i32 {
    let reference = device.and_then(|d| d.reference.as_mut());
    match (reference, out) {
        (Some(reference), Some(out)) if (0..=500_000).contains(&delay_us) => {
            reference.read(delay_us, opening, out)
        }
        _ => -1,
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
    if current.generation == 0 || current.generation != token.generation {
        return true;
    }
    match event {
        3 | 4 | 8 | 9 if token.request == current.request => device.mic(match event {
            4 => Microphone::Ready,
            8 => Microphone::Missing,
            9 => Microphone::Refused,
            _ => Microphone::Failed,
        }),
        3 | 4 | 8 | 9 => Ok(()),
        6 if token.capture && current.capture && token.request == current.request => {
            device.rebuffer()
        }
        6 => Ok(()),
        _ if !current.same_output(token) => Ok(()),
        0 => device.lost(false, true),
        7 => device.lost(true, true),
        10 => device.lost(false, false),
        11 => device.lost(true, false),
        1 => device.ready(Route::ListenOnly),
        2 => device.ready(Route::Duplex),
        // Device establishment failed. No automatic retries; keep the
        // authenticated link available for another explicit join.
        5 if !current.live => device.input(Frame {
            generation: device.call.as_ref().unwrap().generation,
            message: Message::Close,
        }),
        5 => Ok(()),
        _ => return false,
    }
    .is_ok()
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_capture(
    device: Option<&mut Device>,
    token: Option<&State>,
    samples: Option<&[f32; BLOCK]>,
    sure: f32,
    first_us: i64,
) -> bool {
    let (Some(device), Some(token), Some(samples)) = (device, token, samples) else {
        return false;
    };
    let Some(call) = &mut device.call else {
        return true;
    };
    if !token.capture
        || token.generation != call.generation.get()
        || token.request != call.engine.request
        || call.permit().is_none()
        || expired(device.micros, call.deadline_us)
    {
        return true;
    }
    call.ear.hear(sure >= device.sure, BLOCK);
    device.record(samples, first_us).is_ok()
}

#[unsafe(no_mangle)]
extern "C" fn lalia_device_tick(
    device: Option<&mut Device>,
    token: Option<&State>,
    media: Option<&Stereo>,
    output: Option<&mut Stereo>,
) -> bool {
    let Some(output) = output else { return false };
    output.fill([0.; 2]);
    let (Some(device), Some(token), Some(media)) = (device, token, media) else {
        return false;
    };
    if device
        .call
        .as_ref()
        .is_some_and(|call| expired(device.micros, call.deadline_us))
    {
        // The following pump retires the codec off the audio tick.
        return true;
    }
    let current = device.state();
    if !current.live
        || !token.live
        || !current.same_output(token)
        || current.capture != token.capture
        || current.request != token.request
    {
        return true;
    }
    device.render(media, output).is_ok()
}
