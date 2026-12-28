//! Private peer/runner streams. No Opus linkage, device or async runtime
//! needed to frame messages. Each direction has its own control and media
//! reader; neither reader can consume bytes from the following frame.
use crate::{SHARED, rate::Rate};
use std::{
    io::{self, Read, Write},
    num::NonZeroU64,
};

mod output;
mod queue;
#[cfg(test)]
mod tests;
pub use output::{DeviceOutput, PeerOutput};
pub use queue::Outbox;

type Id = [u8; 32];
type Serial = NonZeroU64;
pub const MAX_VOLUME: u8 = 200;
/// Degrees to each side.
pub const MAX_PLACE: i8 = 90;
/// Only a desktop shortcut can open the microphone over another app.
pub const GLOBAL_HOLD_US: i64 = 120_000_000;
/// In voice detection mode, keep 160 ms before the packet that opens
/// the gate. A late detector can otherwise lose the start of a word.
pub(crate) const PAST: usize = 8;
/// Age of the first sample on the local monotonic clock. A word can
/// already be 8 × 20 ms + 20 ms current + 20 ms noise suppression = 200 ms
/// old when detected. Allow another 100 ms for capture and scheduling.
pub fn fresh(first_us: i64, now_us: i64) -> bool {
    first_us >= 0 && (0..300_000).contains(&now_us.saturating_sub(first_us))
}
const PREFIX: usize = 2;
const HEADER: usize = PREFIX + 1 + 8;
const MAX: usize = 1280;
// One live stream per authenticated network route, including reunions
// above the room admission limit. Mirrors network_routes::MAX_LINKS.
pub const MAX_STREAMS: usize = 64;
// Largest outgoing message is Received. Keep one per partial write.
const OUT: usize = HEADER + 8 + 8 + 4 + SHARED;
const _: () = assert!(OUT <= MAX);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    ToRunner,
    ToPeer,
    Received,
    Encoded,
    /// From the recording of a shared app, on a socket of its own.
    Shared,
}

/// Whose sound a stream brings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Voice,
    /// An app that somebody shares. It has two channels and no place.
    App,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    ListenOnly,
    Duplex,
}

/// How this person talks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// Send only while they speak.
    Speak,
    /// All of a press is sent.
    Hold,
    /// All is sent, for as long as the call lasts.
    Open,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Microphone {
    /// Waits for its gate.
    Ready,
    /// Its first sound has come, silence included.
    Runs,
    /// Sound expired before it could leave the worker. The mic stays open.
    Stale,
    Missing,
    Refused,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Packet {
    sequence: u32,
    bytes: [u8; SHARED],
    len: usize,
}

impl Packet {
    /// A network frame outside the negotiated profile is a packet drop,
    /// never a reason to fail the local link.
    pub fn new(sequence: u32, opus: &[u8]) -> Option<Self> {
        matches!(opus.len(), 40 | 60 | 80)
            .then(|| Self::of(sequence, opus))
            .flatten()
    }

    /// The same for the sound of an app.
    pub fn shared(sequence: u32, opus: &[u8]) -> Option<Self> {
        (opus.len() == SHARED)
            .then(|| Self::of(sequence, opus))
            .flatten()
    }

    fn of(sequence: u32, opus: &[u8]) -> Option<Self> {
        if sequence == u32::MAX {
            return None;
        }
        let mut bytes = [0; SHARED];
        bytes[..opus.len()].copy_from_slice(opus);
        Some(Self {
            sequence,
            bytes,
            len: opus.len(),
        })
    }

    pub fn sequence(&self) -> u32 {
        self.sequence
    }

    pub fn opus(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Recovery {
    pub loss: Serial,
    pub request: Serial,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Open,
    Prepare {
        request: Serial,
        way: Way,
        /// Absolute microseconds on the machine's monotonic clock. Only
        /// global Hold has a deadline; the other forms keep their old bytes.
        deadline_us: Option<i64>,
    },
    Gate {
        request: Serial,
        open: bool,
    },
    Bind {
        stream: Serial,
        account: Id,
        kind: Kind,
    },
    Flush(Serial),
    /// How loud this person hears that stream, 100 as sent. Every stream
    /// starts at 100, also when its speaker returns.
    Volume {
        stream: Serial,
        percent: u8,
    },
    /// Where this person hears that stream: -90 degrees is left, 90 is right.
    /// Every stream starts at 0. The first place before any sound is taken at
    /// once, a later one is a way there.
    Place {
        stream: Serial,
        degrees: i8,
    },
    Rate {
        request: Serial,
        rate: Rate,
        loss: u8,
    },
    Revalidate(Recovery),
    Close,
    Ready {
        recovery: Option<Recovery>,
        route: Route,
    },
    Mic {
        request: Serial,
        state: Microphone,
    },
    OutputLost {
        loss: Serial,
        /// The person chose another device.
        chosen: bool,
        /// The microphone must be replaced too.
        input: bool,
    },
    Closed,
    /// One more second of sound has been played, also if nobody speaks. After
    /// a pause of the node one stands for several.
    Second,
    Received {
        stream: Serial,
        arrival_us: u64,
        packet: Packet,
    },
    Encoded {
        request: Serial,
        first_us: i64,
        packet: Packet,
    },
    /// The sound of a shared app.
    Shared(Packet),
    /// Whether that app has a stream that can be heard.
    Plays(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub generation: Serial,
    pub message: Message,
}

pub struct Bytes {
    data: [u8; OUT],
    size: usize,
}

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.data[..self.size]
    }
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Frame {
    pub fn lane(&self) -> Lane {
        use Message::*;
        match self.message {
            Open
            | Prepare { .. }
            | Gate { .. }
            | Bind { .. }
            | Flush(_)
            | Volume { .. }
            | Place { .. }
            | Rate { .. }
            | Revalidate(_)
            | Close => Lane::ToRunner,
            Ready { .. } | Mic { .. } | OutputLost { .. } | Closed | Second => Lane::ToPeer,
            Received { .. } => Lane::Received,
            Encoded { .. } => Lane::Encoded,
            Shared(_) | Plays(_) => Lane::Shared,
        }
    }

    pub fn encode(&self) -> io::Result<Bytes> {
        use Message::*;
        let mut data = [0; OUT];
        data[3..HEADER].copy_from_slice(&self.generation.get().to_be_bytes());
        let mut out = &mut data[HEADER..];
        let tag = match self.message {
            Open => 1,
            Prepare {
                request,
                way,
                deadline_us,
            } => {
                out.write_all(&request.get().to_be_bytes())?;
                match (way, deadline_us) {
                    (Way::Speak, None) => out.write_all(&[0])?,
                    (Way::Hold, None) => out.write_all(&[1])?,
                    (Way::Open, None) => out.write_all(&[2])?,
                    (Way::Hold, Some(end)) if end > 0 => {
                        // A truncated global must never decode as local.
                        out.write_all(&[3])?;
                        out.write_all(&end.to_be_bytes())?;
                    }
                    _ => return Err(invalid()),
                }
                2
            }
            Gate { request, open } => {
                out.write_all(&request.get().to_be_bytes())?;
                out.write_all(&[u8::from(open)])?;
                3
            }
            Bind {
                stream,
                account,
                kind,
            } => {
                out.write_all(&stream.get().to_be_bytes())?;
                out.write_all(&account)?;
                out.write_all(&[match kind {
                    Kind::Voice => 1,
                    Kind::App => 2,
                }])?;
                4
            }
            Flush(stream) => {
                out.write_all(&stream.get().to_be_bytes())?;
                5
            }
            Rate {
                request,
                rate,
                loss,
            } => {
                if loss > 100 {
                    return Err(invalid());
                }
                out.write_all(&request.get().to_be_bytes())?;
                out.write_all(&[u8::try_from(rate.bits_per_second() / 1000).unwrap(), loss])?;
                6
            }
            Revalidate(Recovery { loss, request }) => {
                out.write_all(&loss.get().to_be_bytes())?;
                out.write_all(&request.get().to_be_bytes())?;
                8
            }
            Close => 9,
            Volume { stream, percent } => {
                if percent > MAX_VOLUME {
                    return Err(invalid());
                }
                out.write_all(&stream.get().to_be_bytes())?;
                out.write_all(&[percent])?;
                10
            }
            Place { stream, degrees } => {
                if degrees.unsigned_abs() > MAX_PLACE.unsigned_abs() {
                    return Err(invalid());
                }
                out.write_all(&stream.get().to_be_bytes())?;
                out.write_all(&degrees.to_be_bytes())?;
                11
            }
            Ready { recovery, route } => {
                out.write_all(&recovery.map_or(0, |r| r.loss.get()).to_be_bytes())?;
                out.write_all(&recovery.map_or(0, |r| r.request.get()).to_be_bytes())?;
                out.write_all(&[match route {
                    Route::ListenOnly => 0,
                    Route::Duplex => 1,
                }])?;
                16
            }
            Mic { request, state } => {
                out.write_all(&request.get().to_be_bytes())?;
                out.write_all(&[match state {
                    Microphone::Failed => 0,
                    Microphone::Ready => 1,
                    Microphone::Runs => 2,
                    Microphone::Missing => 3,
                    Microphone::Refused => 4,
                    Microphone::Stale => 5,
                }])?;
                17
            }
            OutputLost {
                loss,
                chosen,
                input,
            } => {
                out.write_all(&loss.get().to_be_bytes())?;
                out.write_all(&[u8::from(chosen), u8::from(input)])?;
                18
            }
            Closed => 19,
            Second => 20,
            Received {
                stream,
                arrival_us,
                packet,
            } => {
                out.write_all(&stream.get().to_be_bytes())?;
                out.write_all(&arrival_us.to_be_bytes())?;
                out.write_all(&packet.sequence.to_be_bytes())?;
                out.write_all(packet.opus())?;
                32
            }
            Encoded {
                request,
                first_us,
                packet,
            } => {
                out.write_all(&request.get().to_be_bytes())?;
                out.write_all(&first_us.to_be_bytes())?;
                out.write_all(&packet.sequence.to_be_bytes())?;
                out.write_all(packet.opus())?;
                33
            }
            Shared(packet) => {
                out.write_all(&packet.sequence.to_be_bytes())?;
                out.write_all(packet.opus())?;
                34
            }
            Plays(plays) => {
                out.write_all(&[u8::from(plays)])?;
                35
            }
        };
        let size = OUT - out.len();
        data[2] = tag;
        data[..PREFIX].copy_from_slice(&u16::try_from(size - PREFIX).unwrap().to_be_bytes());
        Ok(Bytes { data, size })
    }
}

struct Body<'a>(&'a [u8]);

impl Body<'_> {
    fn take<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut bytes = [0; N];
        self.0.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn serial(&mut self) -> io::Result<Serial> {
        Serial::new(u64::from_be_bytes(self.take()?)).ok_or_else(invalid)
    }

    fn boolean(&mut self) -> io::Result<bool> {
        match self.take()? {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(invalid()),
        }
    }

    fn packet(&mut self) -> io::Result<Packet> {
        let sequence = u32::from_be_bytes(self.take()?);
        let opus = std::mem::take(&mut self.0);
        Packet::new(sequence, opus)
            .or_else(|| Packet::shared(sequence, opus))
            .ok_or_else(invalid)
    }

    fn decode(mut self, lane: Lane) -> io::Result<Frame> {
        let [tag] = self.take()?;
        let generation = self.serial()?;
        let message = match tag {
            1 => Message::Open,
            2 => {
                let request = self.serial()?;
                let (way, deadline_us) = match self.take()? {
                    [0] => (Way::Speak, None),
                    [1] => (Way::Hold, None),
                    [2] => (Way::Open, None),
                    [3] => {
                        let end = i64::from_be_bytes(self.take()?);
                        if end <= 0 {
                            return Err(invalid());
                        }
                        (Way::Hold, Some(end))
                    }
                    _ => return Err(invalid()),
                };
                Message::Prepare {
                    request,
                    way,
                    deadline_us,
                }
            }
            3 => Message::Gate {
                request: self.serial()?,
                open: self.boolean()?,
            },
            4 => {
                let stream = self.serial()?;
                let account = self.take()?;
                let kind = match self.take()? {
                    [1] => Kind::Voice,
                    [2] => Kind::App,
                    _ => return Err(invalid()),
                };
                Message::Bind {
                    stream,
                    account,
                    kind,
                }
            }
            5 => Message::Flush(self.serial()?),
            6 => {
                let request = self.serial()?;
                let [kbps, loss] = self.take()?;
                if loss > 100 {
                    return Err(invalid());
                }
                let rate = match kbps {
                    16 => Rate::Low,
                    24 => Rate::Medium,
                    32 => Rate::High,
                    _ => return Err(invalid()),
                };
                Message::Rate {
                    request,
                    rate,
                    loss,
                }
            }
            8 => Message::Revalidate(Recovery {
                loss: self.serial()?,
                request: self.serial()?,
            }),
            9 => Message::Close,
            10 => {
                let stream = self.serial()?;
                let [percent] = self.take()?;
                if percent > MAX_VOLUME {
                    return Err(invalid());
                }
                Message::Volume { stream, percent }
            }
            11 => {
                let stream = self.serial()?;
                let degrees = i8::from_be_bytes(self.take()?);
                if degrees.unsigned_abs() > MAX_PLACE.unsigned_abs() {
                    return Err(invalid());
                }
                Message::Place { stream, degrees }
            }
            16 => Message::Ready {
                recovery: match (
                    Serial::new(u64::from_be_bytes(self.take()?)),
                    Serial::new(u64::from_be_bytes(self.take()?)),
                ) {
                    (None, None) => None,
                    (Some(loss), Some(request)) => Some(Recovery { loss, request }),
                    _ => return Err(invalid()),
                },
                route: match self.take()? {
                    [0] => Route::ListenOnly,
                    [1] => Route::Duplex,
                    _ => return Err(invalid()),
                },
            },
            17 => Message::Mic {
                request: self.serial()?,
                state: match self.take()? {
                    [0] => Microphone::Failed,
                    [1] => Microphone::Ready,
                    [2] => Microphone::Runs,
                    [3] => Microphone::Missing,
                    [4] => Microphone::Refused,
                    [5] => Microphone::Stale,
                    _ => return Err(invalid()),
                },
            },
            18 => Message::OutputLost {
                loss: self.serial()?,
                chosen: self.boolean()?,
                input: self.boolean()?,
            },
            19 => Message::Closed,
            20 => Message::Second,
            32 => Message::Received {
                stream: self.serial()?,
                arrival_us: u64::from_be_bytes(self.take()?),
                packet: self.packet()?,
            },
            33 => Message::Encoded {
                request: self.serial()?,
                first_us: i64::from_be_bytes(self.take()?),
                packet: self.packet()?,
            },
            34 => Message::Shared(self.packet()?),
            35 => Message::Plays(self.boolean()?),
            _ => return Err(invalid()),
        };
        let frame = Frame {
            generation,
            message,
        };
        if self.0.is_empty() && frame.lane() == lane {
            Ok(frame)
        } else {
            Err(invalid())
        }
    }
}

/// A short read is not a frame boundary. Keep this across readiness
/// notifications; discard the entire link on any error (including EOF).
pub struct Reader {
    lane: Lane,
    data: [u8; MAX],
    used: usize,
    end: usize,
}

impl Reader {
    pub fn new(lane: Lane) -> Self {
        Self {
            lane,
            data: [0; MAX],
            used: 0,
            end: PREFIX,
        }
    }

    pub fn buffer(&mut self) -> &mut [u8] {
        &mut self.data[self.used..self.end]
    }

    /// Consume one frame, or preserve the exact prefix on WouldBlock.
    pub fn read(&mut self, mut input: impl Read) -> io::Result<Frame> {
        loop {
            let count = input.read(self.buffer())?;
            if let Some(frame) = self.advance(count)? {
                return Ok(frame);
            }
        }
    }

    pub fn advance(&mut self, count: usize) -> io::Result<Option<Frame>> {
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if count > self.end - self.used {
            return Err(invalid());
        }
        self.used += count;
        if self.used < self.end {
            return Ok(None);
        }
        if self.end == PREFIX {
            let size = PREFIX + usize::from(u16::from_be_bytes([self.data[0], self.data[1]]));
            if !(HEADER..=MAX).contains(&size) {
                return Err(invalid());
            }
            self.end = size;
            return Ok(None);
        }
        let frame = Body(&self.data[PREFIX..self.end]).decode(self.lane)?;
        self.used = 0;
        self.end = PREFIX;
        Ok(Some(frame))
    }
}
