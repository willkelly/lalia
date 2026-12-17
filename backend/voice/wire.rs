//! Private peer/runner streams. No Opus linkage, device or async runtime
//! needed to frame messages. Each direction has its own control and media
//! reader; neither reader can consume bytes from the following frame.
use crate::rate::Rate;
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
const CODEC: u8 = 1;
const PREFIX: usize = 2;
const HEADER: usize = PREFIX + 1 + 8;
const MAX: usize = 1280;
// One live stream per authenticated network route, including reunions
// above the room admission limit. Mirrors network_routes::MAX_LINKS.
pub const MAX_STREAMS: usize = 64;
// Largest outgoing message is Received. Keep one per partial write.
const OUT: usize = HEADER + 8 + 8 + 4 + 80;
const _: () = assert!(OUT <= MAX);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    ToRunner,
    ToPeer,
    Received,
    Encoded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    ListenOnly,
    Headphones,
    MonoEchoControlled,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Packet {
    sequence: u32,
    bytes: [u8; 80],
    len: usize,
}

impl Packet {
    /// A network frame outside the negotiated profile is a packet drop,
    /// never a reason to fail the local link.
    pub fn new(sequence: u32, opus: &[u8]) -> Option<Self> {
        if sequence == u32::MAX || !matches!(opus.len(), 40 | 60 | 80) {
            return None;
        }
        let mut bytes = [0; 80];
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
    Open {
        genesis: Id,
        call: Id,
    },
    Prepare(Serial),
    Gate {
        request: Serial,
        open: bool,
    },
    Bind {
        stream: Serial,
        account: Id,
    },
    Flush(Serial),
    Rate {
        request: Serial,
        rate: Rate,
        loss: u8,
    },
    Deafen(bool),
    Revalidate(Recovery),
    Close,
    Ready {
        recovery: Option<Recovery>,
        route: Route,
    },
    Mic {
        request: Serial,
        success: bool,
    },
    OutputLost(Serial),
    Closed,
    Received {
        stream: Serial,
        arrival_us: u64,
        packet: Packet,
    },
    Encoded {
        request: Serial,
        packet: Packet,
    },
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
            Open { .. }
            | Prepare(_)
            | Gate { .. }
            | Bind { .. }
            | Flush(_)
            | Rate { .. }
            | Deafen(_)
            | Revalidate(_)
            | Close => Lane::ToRunner,
            Ready { .. } | Mic { .. } | OutputLost(_) | Closed => Lane::ToPeer,
            Received { .. } => Lane::Received,
            Encoded { .. } => Lane::Encoded,
        }
    }

    pub fn encode(&self) -> io::Result<Bytes> {
        use Message::*;
        let mut data = [0; OUT];
        data[3..HEADER].copy_from_slice(&self.generation.get().to_be_bytes());
        let mut out = &mut data[HEADER..];
        let tag = match self.message {
            Open { genesis, call } => {
                out.write_all(&genesis)?;
                out.write_all(&call)?;
                1
            }
            Prepare(request) => {
                out.write_all(&request.get().to_be_bytes())?;
                2
            }
            Gate { request, open } => {
                out.write_all(&request.get().to_be_bytes())?;
                out.write_all(&[u8::from(open)])?;
                3
            }
            Bind { stream, account } => {
                out.write_all(&stream.get().to_be_bytes())?;
                out.write_all(&account)?;
                out.write_all(&[CODEC])?;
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
            Deafen(value) => {
                out.write_all(&[u8::from(value)])?;
                7
            }
            Revalidate(Recovery { loss, request }) => {
                out.write_all(&loss.get().to_be_bytes())?;
                out.write_all(&request.get().to_be_bytes())?;
                8
            }
            Close => 9,
            Ready { recovery, route } => {
                out.write_all(&recovery.map_or(0, |r| r.loss.get()).to_be_bytes())?;
                out.write_all(&recovery.map_or(0, |r| r.request.get()).to_be_bytes())?;
                out.write_all(&[match route {
                    Route::ListenOnly => 0,
                    Route::Headphones => 1,
                    Route::MonoEchoControlled => 2,
                }])?;
                16
            }
            Mic { request, success } => {
                out.write_all(&request.get().to_be_bytes())?;
                out.write_all(&[u8::from(success)])?;
                17
            }
            OutputLost(loss) => {
                out.write_all(&loss.get().to_be_bytes())?;
                18
            }
            Closed => 19,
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
            Encoded { request, packet } => {
                out.write_all(&request.get().to_be_bytes())?;
                out.write_all(&packet.sequence.to_be_bytes())?;
                out.write_all(packet.opus())?;
                33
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
        Packet::new(
            u32::from_be_bytes(self.take()?),
            std::mem::take(&mut self.0),
        )
        .ok_or_else(invalid)
    }

    fn decode(mut self, lane: Lane) -> io::Result<Frame> {
        let [tag] = self.take()?;
        let generation = self.serial()?;
        let message = match tag {
            1 => Message::Open {
                genesis: self.take()?,
                call: self.take()?,
            },
            2 => Message::Prepare(self.serial()?),
            3 => Message::Gate {
                request: self.serial()?,
                open: self.boolean()?,
            },
            4 => {
                let stream = self.serial()?;
                let account = self.take()?;
                if self.take()? != [CODEC] {
                    return Err(invalid());
                }
                Message::Bind { stream, account }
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
            7 => Message::Deafen(self.boolean()?),
            8 => Message::Revalidate(Recovery {
                loss: self.serial()?,
                request: self.serial()?,
            }),
            9 => Message::Close,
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
                    [1] => Route::Headphones,
                    [2] => Route::MonoEchoControlled,
                    _ => return Err(invalid()),
                },
            },
            17 => Message::Mic {
                request: self.serial()?,
                success: self.boolean()?,
            },
            18 => Message::OutputLost(self.serial()?),
            19 => Message::Closed,
            32 => Message::Received {
                stream: self.serial()?,
                arrival_us: u64::from_be_bytes(self.take()?),
                packet: self.packet()?,
            },
            33 => Message::Encoded {
                request: self.serial()?,
                packet: self.packet()?,
            },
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
