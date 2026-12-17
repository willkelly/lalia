//! Linux worker side of the two private streams. One owner serializes
//! dispatch, asynchronous device completions and the render clock. Device
//! callbacks carry a copy of State from when the operation started.
use super::*;
use crate::capture;
use crate::wire::{self, DeviceOutput, Frame, Lane, Message, Outbox, Reader, Recovery, Route};
use std::{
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
    flush: u64,
    live: bool,
    capture: bool,
    write_control: bool,
    write_media: bool,
}

impl State {
    fn same_output(&self, other: &Self) -> bool {
        self.generation != 0
            && self.generation == other.generation
            && self.loss == other.loss
            && self.recovery == other.recovery
    }
}

struct Device {
    control: UnixStream,
    media: UnixStream,
    commands: Reader,
    packets: Reader,
    responses: Outbox<(Serial, Serial)>,
    newest: u64,
    last_stream: u64,
    call: Option<Active>,
}

struct Active {
    generation: Serial,
    engine: Box<Voice>,
    output: DeviceOutput,
    recovery: Option<Recovery>,
    loss: u64,
    route: Route,
    flush: u64,
    granted: bool,
    input: Option<Box<capture::Capture>>,
    priming: u8,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Active {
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
        let next = self.engine.next.unwrap_or(self.engine.earliest);
        let Some(track) = self.engine.streams.get_mut(&stream.get()) else {
            return;
        };
        let (first, start) = *track.anchor.get_or_insert((us, next));
        // Subtract before converting: the offset at first delivery may
        // be arbitrarily large, and conversion must not accumulate drift.
        let Some(delta) = us.checked_sub(first) else {
            return;
        };
        let samples = delta / 125 * 6 + delta % 125 * 6 / 125;
        if let Some(at) = start.checked_add(samples) {
            let _ = track.playout.push(packet.sequence(), at, packet.opus());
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
            state.flush = call.flush;
            state.live = call.output.live();
            state.capture = call.permit().is_some();
        }
        state
    }

    fn reply(&mut self, message: Message) -> io::Result<()> {
        self.responses.control(Frame {
            generation: self.call.as_ref().ok_or_else(invalid)?.generation,
            message,
        })
    }

    fn input(&mut self, frame: Frame) -> io::Result<()> {
        let Frame {
            generation,
            message,
        } = frame;
        let g = generation.get();
        if let Message::Open { genesis, call } = message {
            if g <= self.newest {
                // An obsolete open cannot replace a call, even if the
                // supplied genesis and call differ from the live ones.
                return Ok(());
            }
            self.newest = g;
            self.responses.purge();
            self.call = Some(Active {
                generation,
                engine: lalia_voice_create(g, Some(&genesis), Some(&call), false)
                    .ok_or_else(invalid)?,
                output: DeviceOutput::default(),
                recovery: None,
                loss: 0,
                route: Route::ListenOnly,
                flush: 0,
                granted: false,
                input: None,
                priming: 0,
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
            Message::Bind { stream, account } => {
                if stream.get() <= self.last_stream {
                    return Err(invalid());
                }
                self.last_stream = stream.get();
                if call.output.live()
                    && !call.engine.deafened
                    && !lalia_voice_bind(Some(&mut call.engine), g, stream.get(), Some(&account))
                {
                    return Err(invalid());
                }
            }
            Message::Deafen(deaf) => {
                if deaf {
                    self.responses.purge();
                    call.input = None;
                    call.granted = false;
                    call.flush = call.flush.checked_add(1).ok_or_else(invalid)?;
                }
                lalia_voice_deafen(Some(&mut call.engine), g, deaf);
            }
            _ if !call.output.live() => {}
            Message::Flush(stream) => {
                if lalia_voice_flush(Some(&mut call.engine), g, stream.get()) {
                    call.flush = call.flush.checked_add(1).ok_or_else(invalid)?;
                }
            }
            Message::Received {
                stream,
                arrival_us,
                packet,
            } => call.receive(stream, arrival_us, packet),
            Message::Prepare(request) => {
                if request.get() <= call.engine.request {
                    return Ok(());
                }
                if !lalia_voice_prepare(Some(&mut call.engine), g, request.get()) {
                    return Err(invalid());
                }
                call.granted = false;
                if call.route == Route::ListenOnly {
                    self.mic(false)?;
                }
            }
            Message::Gate { request, open } if call.request() == Some(request) => {
                if !open {
                    self.responses.purge();
                    call.input = None;
                    call.granted = false;
                    lalia_voice_gate(Some(&mut call.engine), g, request.get(), false);
                } else if call.granted && matches!(call.engine.mic, Mic::Prepared) {
                    if lalia_voice_gate(Some(&mut call.engine), g, request.get(), true) {
                        self.responses.capture(generation, request)?;
                        call.input = Some(capture::create());
                        call.priming = 100;
                    } else {
                        self.failed(request)?;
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
                    self.failed(request)?;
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
        if encoder.started() {
            call.priming = 100;
        }
        if encoder.rebuffer().is_err() {
            let request = call.request().ok_or_else(invalid)?;
            return self.failed(request);
        }
        call.input = Some(capture::create());
        Ok(())
    }

    fn ready(&mut self, route: Route) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let recovery = call.recovery;
        if call.output.ready(recovery) {
            call.route = route;
            lalia_voice_route(
                Some(&mut call.engine),
                call.generation.get(),
                route == Route::Headphones,
            );
            self.reply(Message::Ready { recovery, route })?;
        }
        Ok(())
    }

    fn lost(&mut self) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let loss = call.output.lost().ok_or_else(invalid)?;
        call.loss = loss.get();
        call.input = None;
        call.recovery = None;
        call.granted = false;
        lalia_voice_route(Some(&mut call.engine), call.generation.get(), false);
        self.reply(Message::OutputLost(loss))
    }

    fn failed(&mut self, request: Serial) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        call.input = None;
        call.granted = false;
        lalia_voice_gate(
            Some(&mut call.engine),
            call.generation.get(),
            request.get(),
            false,
        );
        self.reply(Message::Mic {
            request,
            success: false,
        })
    }

    fn mic(&mut self, success: bool) -> io::Result<()> {
        let call = self.call.as_mut().ok_or_else(invalid)?;
        let Some(request) = call.request() else {
            return Ok(());
        };
        if !success {
            return self.failed(request);
        }
        if !call.granted {
            call.granted = true;
            self.reply(Message::Mic { request, success })?;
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
        if permit.is_some() && capture.is_none() && call.priming > 0 {
            call.priming -= 1;
        }
        let at = call.engine.next.unwrap_or(call.engine.earliest);
        let mut packet = Packet {
            sequence: 0,
            size: 0,
            data: [0; 80],
        };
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
                if packet.size != 0 {
                    let key = permit.ok_or_else(invalid)?;
                    let len = usize::try_from(packet.size).map_err(|_| invalid())?;
                    let encoded = wire::Packet::new(packet.sequence, &packet.data[..len])
                        .ok_or_else(invalid)?;
                    if !self.responses.encoded(key.0, key.1, encoded, key) {
                        return Err(invalid());
                    }
                }
                Ok(())
            }
        }
    }

    fn settle(&mut self) -> io::Result<()> {
        if let Some(call) = &self.call {
            if call.engine.failed {
                return self.lost();
            }
            if matches!(call.engine.mic, Mic::Closed { .. }) {
                return self.failed(Serial::new(call.engine.request).ok_or_else(invalid)?);
            }
            if let Mic::Open(encoder) = &call.engine.mic
                && call.priming == 0
                && !encoder.started()
            {
                return self.failed(Serial::new(call.engine.request).ok_or_else(invalid)?);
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
    device: Option<&mut Device>,
    token: Option<&State>,
    samples: *const f32,
    len: usize,
) -> bool {
    // SAFETY: the worker lends initialized post-APM mono samples
    // until the synchronous copy returns.
    unsafe { capture::push(fifo(device, token), samples, len) }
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
        0 => device.lost(),
        1 => device.ready(Route::ListenOnly),
        2 => device.ready(Route::MonoEchoControlled),
        3 => device.ready(Route::Headphones),
        4 | 5 if token.request == current.request => device.mic(event == 5),
        4 | 5 => Ok(()),
        // Device establishment failed. No automatic retries; keep the
        // authenticated link available for another explicit join.
        6 if !current.live => device.input(Frame {
            generation: device.call.as_ref().unwrap().generation,
            message: Message::Close,
        }),
        6 => Ok(()),
        7 if token.capture && current.capture && token.request == current.request => {
            device.rebuffer()
        }
        7 => Ok(()),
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
        || current.flush != token.flush
        || current.capture != token.capture
        || current.request != token.request
    {
        return true;
    }
    device.tick(media, capture, output).is_ok()
}
