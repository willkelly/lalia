//! Our side of the sound worker of one join. The other side runs in the app
//! (`backend/voice/engine/device.rs`). Nothing here waits.
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::num::NonZeroU64 as Serial;
use std::time::Instant;

use lalia_proto::ids::DeviceId;
use lalia_voice::line::{End, pair};
use lalia_voice::wire::{
    self, Frame, Kind, Lane, MAX_STREAMS, Message, Microphone, Outbox, Packet, PeerOutput, Reader,
    Recovery, Route,
};

use super::near::Near;
use super::{Sound, Unheard, Way};

/// What a worker says.
#[expect(
    clippy::large_enum_variant,
    reason = "one at a time, and it is read at once"
)]
pub(super) enum Said {
    /// Playback is ready or needs revalidation.
    Playback,
    /// The microphone needs replacing too.
    DeviceChanged {
        chosen: bool,
    },
    /// The first sound of the microphone of this request, or why there is
    /// none.
    Mic(u64, Result<(), Unheard>),
    Stale(u64),
    Voice {
        request: u64,
        first_us: i64,
        packet: Packet,
    },
    /// It has played one more second.
    Second,
}

/// One person whom I hear.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Heard {
    /// Of their join.
    pub number: u64,
    pub volume: u8,
    /// In degrees.
    pub place: i8,
}

/// The app that I hear with the pictures that I watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HeardApp {
    pub from: DeviceId,
    /// Of that sound.
    pub number: u64,
    pub volume: u8,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Wanted {
    pub mic: Option<u64>,
    pub way: Way,
    pub deadline_us: Option<i64>,
    pub people: BTreeMap<DeviceId, Heard>,
    pub app: Option<HeardApp>,
}

pub(super) struct Worker {
    /// The number of the join.
    call: Serial,
    control: Near,
    packets: Near,
    out: Outbox<()>,
    answers: Reader,
    voice: Reader,
    output: PeerOutput,
    route: Route,
    recovery: Serial,
    /// Of a lost speaker that the worker may not open again yet.
    back: Option<Recovery>,
    mic: Option<Serial>,
    streams: BTreeMap<DeviceId, (Serial, Heard)>,
    app: Option<(Serial, HeardApp)>,
    since: Instant,
}

/// None if it would wait.
pub(super) fn now<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
        result => result.map(Some),
    }
}

impl Worker {
    /// And the ends for the app.
    pub fn open(join: u64) -> io::Result<(Self, [End; 2])> {
        let call = Serial::new(join).ok_or(io::ErrorKind::InvalidInput)?;
        let [control, far_control] = pair();
        let [packets, far_packets] = pair();
        let mut worker = Self {
            call,
            control: control.into(),
            packets: packets.into(),
            out: Outbox::to_runner(),
            answers: Reader::new(Lane::ToPeer),
            voice: Reader::new(Lane::Encoded),
            output: PeerOutput::default(),
            route: Route::ListenOnly,
            recovery: Serial::MIN,
            back: None,
            mic: None,
            streams: BTreeMap::new(),
            app: None,
            since: Instant::now(),
        };
        worker.say(Message::Open)?;
        Ok((worker, [far_control, far_packets]))
    }

    pub fn join(&self) -> u64 {
        self.call.get()
    }

    pub fn sound(&self) -> Sound {
        match (self.output.live(), self.route) {
            (false, _) => Sound::Starting,
            (true, Route::ListenOnly) => Sound::ListenOnly,
            (true, Route::Duplex) => Sound::Running,
        }
    }

    /// Until there may be something for `pump`.
    pub async fn ready(&self) {
        let pending = self.out.pending();
        tokio::select! {
            () = self.control.ready(pending == Some(Lane::ToRunner)) => {}
            () = self.packets.ready(pending == Some(Lane::Received)) => {}
        }
    }

    fn write(&mut self) -> io::Result<()> {
        while self.out.pending().is_some() {
            let (control, packets) = (self.control.end(), self.packets.end());
            let written = self.out.write(
                |()| true,
                |lane, bytes| {
                    let mut end = match lane {
                        Lane::ToRunner => control,
                        Lane::ToPeer | Lane::Received | Lane::Encoded | Lane::Shared => packets,
                    };
                    end.write(bytes)
                },
            );
            if now(written)?.is_none() {
                break;
            }
        }
        Ok(())
    }

    fn say(&mut self, message: Message) -> io::Result<()> {
        self.out.control(Frame {
            generation: self.call,
            message,
        })?;
        self.write()
    }

    /// The next thing that it said, None if it would wait. After an error
    /// the worker is gone.
    pub fn pump(&mut self, allowed: impl Fn() -> bool) -> io::Result<Option<Said>> {
        self.write()?;
        while let Some(frame) = now(self.answers.read(self.control.end()))? {
            match frame.message {
                Message::Ready { recovery, route } => {
                    if self.output.ready(recovery) {
                        self.route = route;
                        return Ok(Some(Said::Playback));
                    }
                }
                Message::OutputLost {
                    loss,
                    chosen,
                    input,
                } => {
                    if let Some(token) = self.output.lost(loss, self.recovery) {
                        let next = self.recovery.checked_add(1);
                        self.recovery = next.ok_or(io::ErrorKind::InvalidData)?;
                        self.out.purge();
                        self.streams.clear();
                        self.app = None;
                        self.back = Some(token);
                        return Ok(Some(if input {
                            Said::DeviceChanged { chosen }
                        } else {
                            Said::Playback
                        }));
                    }
                }
                Message::Mic { request, state } => {
                    if self.mic != Some(request) {
                        continue;
                    }
                    let answer = match state {
                        Microphone::Ready => {
                            if !allowed() {
                                return Ok(None);
                            }
                            let open = true;
                            self.say(Message::Gate { request, open })?;
                            continue;
                        }
                        Microphone::Runs => Ok(()),
                        Microphone::Stale => return Ok(Some(Said::Stale(request.get()))),
                        Microphone::Missing => Err(Unheard::NoMicrophone),
                        Microphone::Refused => Err(Unheard::Refused),
                        Microphone::Failed => Err(Unheard::Failed),
                    };
                    if answer.is_err() {
                        self.mic = None;
                    }
                    return Ok(Some(Said::Mic(request.get(), answer)));
                }
                Message::Second => return Ok(Some(Said::Second)),
                // It could not open a speaker.
                Message::Closed => return Err(io::ErrorKind::ConnectionAborted.into()),
                Message::Open
                | Message::Prepare { .. }
                | Message::Gate { .. }
                | Message::Bind { .. }
                | Message::Flush(_)
                | Message::Volume { .. }
                | Message::Place { .. }
                | Message::Rate { .. }
                | Message::Revalidate(_)
                | Message::Close
                | Message::Received { .. }
                | Message::Encoded { .. }
                | Message::Shared(_)
                | Message::Plays(_) => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        if let Some(frame) = now(self.voice.read(self.packets.end()))? {
            let Message::Encoded {
                request,
                first_us,
                packet,
            } = frame.message
            else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            let request = request.get();
            return Ok(Some(Said::Voice {
                request,
                first_us,
                packet,
            }));
        }
        Ok(None)
    }

    pub fn settle(&mut self, wanted: &Wanted) -> io::Result<()> {
        let mic = wanted.mic.and_then(Serial::new);
        if self.mic != mic {
            if let Some(request) = self.mic {
                let open = false;
                self.say(Message::Gate { request, open })?;
                if self.out.pending() == Some(Lane::ToRunner) {
                    // A stop that could not be delivered ends both lines.
                    return Err(io::ErrorKind::WouldBlock.into());
                }
            }
            self.mic = mic;
            if let Some(request) = mic {
                // Another way to talk always comes with another request.
                let way = match wanted.way {
                    Way::Speak => wire::Way::Speak,
                    Way::Hold => wire::Way::Hold,
                    Way::Open => wire::Way::Open,
                };
                self.say(Message::Prepare {
                    request,
                    way,
                    deadline_us: wanted.deadline_us,
                })?;
            }
        }
        // Playback alone needs this barrier.
        if let Some(token) = self.back.take() {
            self.say(Message::Revalidate(token))?;
        }
        if !self.output.live() {
            return Ok(());
        }
        let gone = self.streams.iter().filter(|(device, (_, heard))| {
            let now = wanted.people.get(device);
            now.is_none_or(|now| now.number != heard.number)
        });
        for device in gone.map(|(&device, _)| device).collect::<Vec<_>>() {
            if let Some((stream, _)) = self.streams.remove(&device) {
                self.out.flush(self.call, stream)?;
                self.write()?;
            }
        }
        let same = |app: &HeardApp| {
            let now = wanted.app.map(|now| (now.from, now.number));
            now == Some((app.from, app.number))
        };
        if let Some((stream, _)) = self.app.take_if(|(_, app)| !same(app)) {
            self.out.flush(self.call, stream)?;
            self.write()?;
        }
        for (&device, &heard) in &wanted.people {
            let (stream, volume, place) = match self.streams.get(&device) {
                Some(&(stream, before)) => (stream, before.volume, before.place),
                None if self.streams.len() + usize::from(self.app.is_some()) == MAX_STREAMS => {
                    continue;
                }
                None => {
                    // By device: a person can be on two of them for a moment.
                    let stream = self.out.bind(self.call, *device.as_bytes(), Kind::Voice)?;
                    self.write()?;
                    (stream, 100, 0)
                }
            };
            if volume != heard.volume {
                let percent = heard.volume;
                self.say(Message::Volume { stream, percent })?;
            }
            if place != heard.place {
                let degrees = heard.place;
                self.say(Message::Place { stream, degrees })?;
            }
            self.streams.insert(device, (stream, heard));
        }
        if let Some(wanted) = wanted.app {
            let (stream, volume) = match self.app {
                Some((stream, before)) => (stream, before.volume),
                // Not with so many people. An app that was there first keeps
                // its place instead of the last of them.
                None if self.streams.len() == MAX_STREAMS => return Ok(()),
                None => {
                    let from = *wanted.from.as_bytes();
                    let stream = self.out.bind(self.call, from, Kind::App)?;
                    self.write()?;
                    (stream, 100)
                }
            };
            if volume != wanted.volume {
                let percent = wanted.volume;
                self.say(Message::Volume { stream, percent })?;
            }
            self.app = Some((stream, wanted));
        }
        Ok(())
    }

    pub fn play(&mut self, from: DeviceId, sequence: u32, opus: &[u8]) -> io::Result<()> {
        let stream = self.streams.get(&from).map(|(stream, _)| *stream);
        self.pass_on(stream, Packet::new(sequence, opus))
    }

    /// The caller has checked that it is the one that I hear.
    pub fn play_app(&mut self, sequence: u32, opus: &[u8]) -> io::Result<()> {
        let stream = self.app.map(|(stream, _)| stream);
        self.pass_on(stream, Packet::shared(sequence, opus))
    }

    fn pass_on(&mut self, stream: Option<Serial>, packet: Option<Packet>) -> io::Result<()> {
        if let (Some(stream), Some(packet)) = (stream, packet) {
            let arrival = u64::try_from(self.since.elapsed().as_micros()).unwrap_or(u64::MAX);
            self.out.received(self.call, stream, arrival, packet, ());
        }
        self.write()
    }
}
