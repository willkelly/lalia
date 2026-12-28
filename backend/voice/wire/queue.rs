//! Nonblocking transmit half. Confine one outbox to each side of the link.
//! Only opening a stream allocates; never enqueue from a device callback.
use super::{Bytes, Frame, Id, Kind, Lane, Message, Microphone, Packet, Serial, invalid};
use std::{collections::VecDeque, io};

const CONTROLS: usize = 32;

struct Pending {
    bytes: Bytes,
    sent: usize,
}

impl Pending {
    fn write(&mut self, send: impl FnOnce(&[u8]) -> io::Result<usize>) -> io::Result<bool> {
        let rest = &self.bytes.as_ref()[self.sent..];
        let n = send(rest)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        if n > rest.len() {
            return Err(invalid());
        }
        self.sent += n;
        Ok(n == rest.len())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    generation: Serial,
    id: Serial,
}

struct Track<P> {
    key: Key,
    packets: VecDeque<(Pending, P)>,
}

/// `P` is the original local authority (a pair playout permit at the peer
/// or a mic request at the runner). A wire ID alone is never sufficient.
pub struct Outbox<P> {
    lane: Lane,
    controls: VecDeque<Pending>,
    tracks: VecDeque<Track<P>>,
    last: Option<Key>,
    partial: Option<(Key, Pending)>,
}

impl<P> Outbox<P> {
    fn capacity(&self) -> usize {
        // All of the detected word, including its current packet, can
        // arrive before the first write. Other lanes have no such burst.
        if self.lane == Lane::ToPeer {
            super::PAST + 1
        } else {
            8
        }
    }

    pub fn to_runner() -> Self {
        Self {
            lane: Lane::ToRunner,
            controls: VecDeque::with_capacity(CONTROLS),
            tracks: VecDeque::new(),
            last: None,
            partial: None,
        }
    }

    pub fn to_peer() -> Self {
        Self {
            lane: Lane::ToPeer,
            ..Self::to_runner()
        }
    }

    /// For the recording of a shared app, which is one stream.
    pub fn from_app(generation: Serial) -> Self {
        let mut new = Self {
            lane: Lane::Shared,
            ..Self::to_runner()
        };
        new.register(Key {
            generation,
            id: Serial::MIN,
        });
        new
    }

    /// Treat every control error (including overflow) as link loss.
    #[expect(clippy::wildcard_enum_match_arm, reason = "only answers matter")]
    pub fn control(&mut self, frame: Frame) -> io::Result<()> {
        match frame.message {
            Message::Bind { .. } | Message::Flush(_) => return Err(invalid()),
            Message::Close | Message::Closed | Message::OutputLost { input: true, .. } => {
                self.tracks
                    .retain(|track| track.key.generation != frame.generation);
            }
            Message::Mic {
                request,
                state: Microphone::Failed | Microphone::Missing | Microphone::Refused,
            } => {
                let key = Key {
                    generation: frame.generation,
                    id: request,
                };
                self.tracks.retain(|track| track.key != key);
            }
            _ => {}
        }
        self.push_control(frame)
    }

    fn push_control(&mut self, frame: Frame) -> io::Result<()> {
        if frame.lane() != self.lane {
            return Err(invalid());
        }
        let bytes = frame.encode()?;
        // Only another pending second of this same join can stand for it.
        // The microphone can start on exactly this playback block.
        if frame.message == Message::Second
            && self
                .controls
                .iter()
                .any(|p| p.bytes.as_ref() == bytes.as_ref())
        {
            return Ok(());
        }
        if self.controls.len() == CONTROLS {
            return Err(invalid());
        }
        self.controls.push_back(Pending { bytes, sent: 0 });
        Ok(())
    }

    fn register(&mut self, key: Key) {
        self.last = Some(key);
        self.tracks.push_back(Track {
            key,
            packets: VecDeque::with_capacity(self.capacity()),
        });
    }

    /// Allocate across *all* network links and generations, regardless of
    /// which connection-local receive index the pair selected.
    pub fn bind(&mut self, generation: Serial, account: Id, kind: Kind) -> io::Result<Serial> {
        if self.tracks.len() >= super::MAX_STREAMS
            || self.last.is_some_and(|last| last.generation > generation)
        {
            return Err(invalid());
        }
        let stream = self
            .last
            .map_or(Some(Serial::MIN), |last| last.id.checked_add(1))
            .ok_or_else(invalid)?;
        self.push_control(Frame {
            generation,
            message: Message::Bind {
                stream,
                account,
                kind,
            },
        })?;
        self.register(Key {
            generation,
            id: stream,
        });
        Ok(stream)
    }

    pub fn flush(&mut self, generation: Serial, stream: Serial) -> io::Result<()> {
        let key = Key {
            generation,
            id: stream,
        };
        self.tracks.retain(|track| track.key != key);
        self.push_control(Frame {
            generation,
            message: Message::Flush(stream),
        })
    }

    /// Register a single common encoder after the matching gate opens.
    pub fn capture(&mut self, generation: Serial, request: Serial) -> io::Result<()> {
        let key = Key {
            generation,
            id: request,
        };
        if self.lane != Lane::ToPeer
            || !self.tracks.is_empty()
            || self.last.is_some_and(|last| key <= last)
        {
            return Err(invalid());
        }
        self.register(key);
        Ok(())
    }

    /// On mute (encoder), output loss or teardown. Retain a
    /// partially sent frame only to preserve the next frame boundary.
    /// Flush can overtake it: the reader discards unbound media and
    /// neither stream IDs nor generation/request pairs can be reused.
    pub fn purge(&mut self) {
        self.tracks.clear();
    }

    /// Input broke off under the same grant. Keep the track, but leave
    /// only the partial write needed to finish a frame already started.
    #[cfg(feature = "opus")]
    pub(crate) fn discontinuity(&mut self) {
        for track in &mut self.tracks {
            track.packets.clear();
        }
    }

    pub fn received(
        &mut self,
        generation: Serial,
        stream: Serial,
        arrival_us: u64,
        packet: Packet,
        permit: P,
    ) -> bool {
        self.lane == Lane::ToRunner
            && self.enqueue(
                Key {
                    generation,
                    id: stream,
                },
                Message::Received {
                    stream,
                    arrival_us,
                    packet,
                },
                permit,
            )
    }

    pub fn encoded(
        &mut self,
        generation: Serial,
        request: Serial,
        first_us: i64,
        packet: Packet,
        permit: P,
    ) -> bool {
        self.lane == Lane::ToPeer
            && self.enqueue(
                Key {
                    generation,
                    id: request,
                },
                Message::Encoded {
                    request,
                    first_us,
                    packet,
                },
                permit,
            )
    }

    pub fn shared(&mut self, generation: Serial, packet: Packet, permit: P) -> bool {
        let id = Serial::MIN;
        self.lane == Lane::Shared
            && self.enqueue(Key { generation, id }, Message::Shared(packet), permit)
    }

    fn enqueue(&mut self, key: Key, message: Message, permit: P) -> bool {
        let capacity = self.capacity();
        let Some(track) = self.tracks.iter_mut().find(|t| t.key == key) else {
            return false;
        };
        let started = usize::from(self.partial.as_ref().is_some_and(|(k, _)| *k == key));
        let frame = Frame {
            generation: key.generation,
            message,
        };
        let Ok(bytes) = frame.encode() else {
            return false;
        };
        if track.packets.len() + started >= capacity {
            // Keep the newest speech. A started frame lives separately
            // and still occupies one slot until its last byte is written.
            track.packets.pop_front();
        }
        track
            .packets
            .push_back((Pending { bytes, sent: 0 }, permit));
        true
    }

    /// Request readiness on this lane. A blocked media write never
    /// prevents a later control write on the other descriptor. A blocked
    /// control deliberately stalls new media until the control drains.
    pub fn pending(&self) -> Option<Lane> {
        if !self.controls.is_empty() {
            return Some(self.lane);
        }
        if self.partial.is_none() && self.tracks.iter().all(|t| t.packets.is_empty()) {
            return None;
        }
        Some(match self.lane {
            Lane::ToRunner => Lane::Received,
            Lane::Shared => Lane::Shared,
            Lane::ToPeer | Lane::Received | Lane::Encoded => Lane::Encoded,
        })
    }

    /// At most one nonblocking write. On WouldBlock nothing has advanced;
    /// recheck readiness and permissions next time. Other errors are fatal.
    pub fn write(
        &mut self,
        mut allowed: impl FnMut(&P) -> bool,
        send: impl FnOnce(Lane, &[u8]) -> io::Result<usize>,
    ) -> io::Result<()> {
        let Some(lane) = self.pending() else {
            return Ok(());
        };
        let write = |bytes: &[u8]| send(lane, bytes);
        if let Some(control) = self.controls.front_mut() {
            if control.write(write)? {
                self.controls.pop_front();
            }
            return Ok(());
        }
        if let Some((_, partial)) = &mut self.partial {
            if partial.write(write)? {
                self.partial = None;
            }
            return Ok(());
        }
        for _ in 0..self.tracks.len() {
            let track = self.tracks.front_mut().unwrap();
            while let Some((pending, permit)) = track.packets.front_mut() {
                if !allowed(permit) {
                    track.packets.pop_front();
                    continue;
                }
                let complete = pending.write(write)?;
                let (pending, _) = track.packets.pop_front().unwrap();
                if !complete {
                    self.partial = Some((track.key, pending));
                }
                self.tracks.rotate_left(1);
                return Ok(());
            }
            self.tracks.rotate_left(1);
        }
        Ok(())
    }
}
