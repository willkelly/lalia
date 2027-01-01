//! The server copies the clear routing header and opaque packets. The
//! receiving device authenticates both before accepting even a group number.
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};

use super::{DeviceId, Epoch, Keys, Route, Source, Via};

/// One per picture stream on QUIC, or one per audio datagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Media {
    pub source: Source,
    pub epoch: u64,
    /// Positive for pictures. Zero for voice (stream zero) and app sound.
    pub group: u64,
}

impl Media {
    pub const LEN: usize = DeviceId::LEN + 1 + 5 * 8;
    /// Packet counter followed by the authentication tag, in addition to
    /// the encrypted bytes. The length prefix of a picture is separate.
    pub const OVERHEAD: usize = 8 + 16;

    pub fn encode(self) -> [u8; Self::LEN] {
        let mut raw = [0; Self::LEN];
        let route = self.source.route;
        raw[..32].copy_from_slice(self.source.giver.as_bytes());
        raw[32] = route.server;
        for (slot, n) in raw[33..].as_chunks_mut::<8>().0.iter_mut().zip([
            route.join,
            route.stream,
            route.number,
            self.epoch,
            self.group,
        ]) {
            slot.copy_from_slice(&n.to_be_bytes());
        }
        raw
    }

    pub fn split(raw: &[u8]) -> Option<(Self, &[u8])> {
        let (giver, raw) = raw.split_first_chunk()?;
        let (&server, raw) = raw.split_first()?;
        let (numbers, rest) = raw.split_first_chunk::<40>()?;
        let &[join, stream, number, epoch, group] = numbers.as_chunks::<8>().0 else {
            return None;
        };
        let route = Route {
            join: u64::from_be_bytes(join),
            stream: u64::from_be_bytes(stream),
            number: u64::from_be_bytes(number),
            server,
        };
        let source = Source {
            giver: DeviceId::from_bytes(*giver),
            route,
        };
        Some((
            Self {
                source,
                epoch: u64::from_be_bytes(epoch),
                group: u64::from_be_bytes(group),
            },
            rest,
        ))
    }

    fn aad(self, position: u64) -> Aad<[u8; Self::LEN + 8]> {
        let mut bytes = [0; Self::LEN + 8];
        bytes[..Self::LEN].copy_from_slice(&self.encode());
        bytes[Self::LEN..].copy_from_slice(&position.to_be_bytes());
        Aad::from(bytes)
    }
}

fn nonce(counter: u64) -> Nonce {
    let mut n = [0; 12];
    n[4..].copy_from_slice(&counter.to_be_bytes());
    Nonce::assume_unique_for_key(n)
}

struct Stream {
    giver: DeviceId,
    epoch: Epoch,
    keys: Keys,
}

impl Stream {
    fn voice(giver: DeviceId, epoch: Epoch, key: &super::VoiceKey) -> Self {
        debug_assert_eq!(epoch.route.stream, 0);
        Self {
            giver,
            epoch,
            keys: Keys::new([0; 32], key.0),
        }
    }
    fn new(giver: DeviceId, via: &Via) -> Option<Self> {
        Some(Self {
            giver,
            epoch: Epoch {
                route: via.route,
                number: via.epoch,
            },
            keys: via.keys.clone()?,
        })
    }

    fn header(&self, group: u64) -> Media {
        Media {
            source: Source {
                giver: self.giver,
                route: self.epoch.route,
            },
            epoch: self.epoch.number,
            group,
        }
    }

    fn key(&self, group: u64) -> LessSafeKey {
        let bytes = if group == 0 {
            &self.keys.sound
        } else {
            &self.keys.picture
        };
        LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, bytes).expect("32-byte key"))
    }
}

/// Owned by the uploader for the lifetime of these keys. Neither a change
/// of viewers' connections nor a new picture group restarts the counter.
pub struct Sealer {
    stream: Stream,
    pictures: u64,
    sound: u64,
}

impl Sealer {
    pub(super) fn voice(giver: DeviceId, epoch: Epoch, key: &super::VoiceKey, sent: u64) -> Self {
        Self {
            stream: Stream::voice(giver, epoch, key),
            pictures: 0,
            sound: sent,
        }
    }
    pub fn new(giver: DeviceId, via: &Via) -> Option<Self> {
        Some(Self {
            stream: Stream::new(giver, via)?,
            pictures: 0,
            sound: 0,
        })
    }

    pub fn header(&self, group: u64) -> Media {
        self.stream.header(group)
    }

    /// A complete datagram for group zero. Otherwise a length-prefixed
    /// picture for a stream beginning with `header(group)`. Position starts
    /// at zero in each group and is implicit in the reliable byte stream.
    pub fn seal(&mut self, group: u64, position: u64, plain: &[u8]) -> Option<Vec<u8>> {
        let counter = if group == 0 {
            &mut self.sound
        } else {
            &mut self.pictures
        };
        *counter = counter.checked_add(1)?;
        let counter = *counter;
        let header = self.header(group);
        let len = u32::try_from(plain.len().checked_add(Media::OVERHEAD)?).ok()?;
        let mut out = if group == 0 {
            header.encode().to_vec()
        } else {
            len.to_be_bytes().to_vec()
        };
        out.extend(counter.to_be_bytes());
        let start = out.len();
        out.extend_from_slice(plain);
        let tag = self
            .stream
            .key(group)
            .seal_in_place_separate_tag(nonce(counter), header.aad(position), &mut out[start..])
            .ok()?;
        out.extend_from_slice(tag.as_ref());
        Some(out)
    }
}

/// Shared across the streams in this epoch, including a replacement
/// connection to the same server. The two keys have independent packet
/// numbers: fast datagrams must not age out a delayed picture stream.
pub struct Opener {
    stream: Stream,
    pictures: Window,
    sound: Window,
}

#[derive(Default)]
struct Window {
    newest: u64,
    seen: u64,
}

impl Opener {
    pub(super) fn voice(giver: DeviceId, epoch: Epoch, key: &super::VoiceKey) -> Self {
        Self {
            stream: Stream::voice(giver, epoch, key),
            pictures: Window::default(),
            sound: Window::default(),
        }
    }
    pub fn new(giver: DeviceId, via: &Via) -> Option<Self> {
        Some(Self {
            stream: Stream::new(giver, via)?,
            pictures: Window::default(),
            sound: Window::default(),
        })
    }

    /// `packet` is behind the header and (for pictures) the length.
    pub fn open<'a>(
        &mut self,
        header: Media,
        position: u64,
        packet: &'a mut [u8],
    ) -> Option<&'a [u8]> {
        if header != self.stream.header(header.group) {
            return None;
        }
        let (counter, body) = packet.split_first_chunk_mut()?;
        let counter = u64::from_be_bytes(*counter);
        let window = if header.group == 0 {
            &mut self.sound
        } else {
            &mut self.pictures
        };
        let newest = counter.max(window.newest);
        let age = newest - counter;
        if counter == 0 || age >= 64 {
            return None;
        }
        let advance = (newest - window.newest).min(64);
        let seen = if advance == 64 {
            0
        } else {
            window.seen << advance
        };
        if seen & (1 << age) != 0 {
            return None;
        }
        let plain = self
            .stream
            .key(header.group)
            .open_in_place(nonce(counter), header.aad(position), body)
            .ok()?;
        window.newest = newest;
        window.seen = seen | (1 << age);
        Some(plain)
    }
}
