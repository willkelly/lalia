//! The sound of an app that I share, from its streams to a line of the
//! core. The runner brings what each stream plays; here it becomes one sound
//! in packets of 20 ms. One thread owns it, and it is not that of voice.
//! Nothing here waits.
use crate::codec::SharedEncoder;
use crate::line::{Lent, Line};
use crate::wire::{Frame, Lane, Message, Outbox, Packet};
use crate::{BLOCK, FRAME};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Write};
use std::num::NonZeroU64 as Serial;

#[cfg(test)]
mod tests;

/// Two streams of one app come one after the other, in pieces as large as the
/// sound server likes. So a packet waits until the farthest one is one piece
/// and some more ahead of it, but never more than this.
const LATEST: usize = 6 * BLOCK;
/// 200 ms, if a stream runs faster than the others.
const MOST: usize = 20 * BLOCK;
/// After so many silent packets nothing is sent until there is sound again.
const SILENT: u32 = 5;
/// The numbers of the packets follow the sound, and after a longer pause the
/// clock.
const PAUSE_US: u64 = 100_000;

type Pair = [f32; 2];

#[derive(Default)]
struct Stream {
    waits: VecDeque<Pair>,
    /// No more comes. What waits is still played.
    rests: bool,
}

/// All streams of the app together.
#[derive(Default)]
struct Sum {
    streams: BTreeMap<u32, Stream>,
    /// The largest piece so far.
    piece: usize,
}

impl Sum {
    fn hear(&mut self, id: u32, sound: &[Pair]) {
        self.piece = self.piece.max(sound.len());
        let others = self
            .streams
            .iter()
            .filter(|(other, s)| **other != id && !s.rests);
        let ahead = others.map(|(_, s)| s.waits.len()).max().unwrap_or(0);
        let stream = self.streams.entry(id).or_default();
        if stream.rests || stream.waits.is_empty() {
            // It starts as far ahead as the others are, after silence.
            let start = ahead.saturating_sub(sound.len());
            while stream.waits.len() > start && stream.waits.back() == Some(&[0.; 2]) {
                stream.waits.pop_back();
            }
            stream.waits.resize(stream.waits.len().max(start), [0.; 2]);
        }
        stream.rests = false;
        let clean = |v: f32| if v.is_finite() { v.clamp(-8., 8.) } else { 0. };
        stream
            .waits
            .extend(sound.iter().map(|pair| pair.map(clean)));
        let extra = stream.waits.len().saturating_sub(MOST);
        stream.waits.drain(..extra);
    }

    /// It ends with a silent packet, so that a viewer who gets no more does
    /// not go on with the last sound.
    fn rest(&mut self, id: u32) {
        if let Some(stream) = self.streams.get_mut(&id).filter(|s| !s.rests) {
            stream.rests = true;
            let whole = stream.waits.len().next_multiple_of(FRAME) + FRAME;
            stream.waits.resize(whole, [0.; 2]);
        }
    }

    /// The next 20 ms, as soon as they are complete. The stream that is
    /// farthest ahead sets the pace, so no clock is needed.
    fn next(&mut self) -> Option<Box<[Pair; FRAME]>> {
        let streams = &mut self.streams;
        let enough = FRAME + (self.piece + BLOCK).min(LATEST);
        streams.retain(|_, s| !(s.rests && s.waits.is_empty()));
        let rest = !streams.is_empty() && streams.values().all(|s| s.rests);
        let ahead = |s: &Stream| !s.rests && s.waits.len() >= enough;
        if !rest && !streams.values().any(ahead) {
            return None;
        }
        let mut sum = Box::new([[0.; 2]; FRAME]);
        for stream in streams.values_mut() {
            let size = stream.waits.len().min(FRAME);
            for (out, pair) in sum.iter_mut().zip(stream.waits.drain(..size)) {
                out[0] += pair[0];
                out[1] += pair[1];
            }
        }
        Some(sum)
    }
}

struct Recording {
    line: Lent,
    number: Serial,
    out: Outbox<()>,
    encoder: SharedEncoder,
    sum: Sum,
    /// The runner's monotonic clock when this recording began.
    start_us: Option<u64>,
    /// When the last packet was due, and its number.
    last: Option<(u64, u32)>,
    silent: u32,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Recording {
    fn open(line: Lent, number: u64) -> Option<Self> {
        let number = Serial::new(number)?;
        Some(Self {
            line,
            number,
            out: Outbox::from_app(number),
            encoder: SharedEncoder::new().ok()?,
            sum: Sum::default(),
            start_us: None,
            last: None,
            silent: SILENT,
        })
    }

    /// All packets that are complete now.
    fn send(&mut self, now_us: u64) -> io::Result<()> {
        let elapsed = now_us.saturating_sub(*self.start_us.get_or_insert(now_us));
        while let Some(sound) = self.sum.next() {
            let clock = u32::try_from(elapsed / 20_000).map_err(|_| invalid())?;
            let sequence = match self.last {
                None => clock,
                Some((at, last)) if now_us.saturating_sub(at) <= PAUSE_US => last + 1,
                Some((_, last)) => clock.max(last + 1),
            };
            // Even a silent packet must leave room for the next number.
            if sequence == u32::MAX {
                return Err(invalid());
            }
            self.last = Some((now_us, sequence));
            if sound.iter().all(|pair| *pair == [0.; 2]) {
                self.silent = (self.silent + 1).min(SILENT + 1);
                if self.silent > SILENT {
                    continue;
                }
            } else {
                self.silent = 0;
            }
            let opus = self.encoder.encode(&sound).map_err(|_| invalid())?;
            let packet = Packet::shared(sequence, opus).ok_or_else(invalid)?;
            self.out.shared(self.number, packet, ());
        }
        self.write()
    }

    fn plays(&mut self, plays: bool) -> io::Result<()> {
        self.out.control(Frame {
            generation: self.number,
            message: Message::Plays(plays),
        })?;
        self.write()
    }

    /// Try again on a wake or with the next packet. The oldest ones give way.
    fn write(&mut self) -> io::Result<()> {
        while self.out.pending() == Some(Lane::Shared) {
            let mut line = &self.line;
            match self.out.write(|()| true, |_, bytes| line.write(bytes)) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                result => result?,
            }
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
extern "C" fn lalia_recording_create(line: Option<&Line>, number: u64) -> Option<Box<Recording>> {
    // SAFETY: recording.h says that it stays until the recording is destroyed.
    let line = unsafe { Lent::new(*line?) };
    Recording::open(line, number).map(Box::new)
}

#[unsafe(no_mangle)]
extern "C" fn lalia_recording_destroy(_recording: Option<Box<Recording>>) {}

#[unsafe(no_mangle)]
extern "C" fn lalia_recording_pump(recording: Option<&mut Recording>) -> bool {
    recording.is_some_and(|recording| recording.write().is_ok())
}

/// What a stream of the app has played.
#[unsafe(no_mangle)]
extern "C" fn lalia_recording_hear(
    recording: Option<&mut Recording>,
    stream: u32,
    sound: *const Pair,
    len: usize,
    now_us: u64,
) -> bool {
    let Some(recording) = recording.filter(|_| !sound.is_null()) else {
        return false;
    };
    // SAFETY: the runner lends so many initialized pairs for this call.
    let sound = unsafe { std::slice::from_raw_parts(sound, len) };
    recording.sum.hear(stream, sound);
    recording.send(now_us).is_ok()
}

/// The stream paused or ended.
#[unsafe(no_mangle)]
extern "C" fn lalia_recording_rest(
    recording: Option<&mut Recording>,
    stream: u32,
    now_us: u64,
) -> bool {
    let Some(recording) = recording else {
        return false;
    };
    recording.sum.rest(stream);
    recording.send(now_us).is_ok()
}

/// Whether the app has a stream at all.
#[unsafe(no_mangle)]
extern "C" fn lalia_recording_plays(recording: Option<&mut Recording>, plays: bool) -> bool {
    recording.is_some_and(|r| r.plays(plays).is_ok())
}
