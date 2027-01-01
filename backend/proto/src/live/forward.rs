//! The call forwarder. A server sees two declarations of interest, never
//! the keys that travel between the two devices on their Link.
use minicbor::{Decode, Encode};
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::Told;
use crate::ids::DeviceId;
use crate::link::FrameError;

mod client;
mod control;
mod media;
mod server;
mod voice;
pub use client::{Change, Epoch, Plan};
pub(super) use client::{Config, Sharing, Viewer, Watching};
pub use control::{ALPN, control_length};
pub use media::{Media, Opener, Sealer};
pub use server::{Carries, Connection, Declaration, Give, Server, Status, Tells};
pub use voice::Voices;

pub const MAX_TAKERS: usize = 24;

/// A particular upload. A new connection to either server gets a new
/// number, even if both ends still call the share by the same name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Encode, Decode)]
#[cbor(map)]
pub struct Route {
    #[n(0)]
    pub join: u64,
    #[n(1)]
    pub stream: u64,
    #[n(2)]
    pub server: u8,
    #[n(3)]
    pub number: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Encode, Decode)]
#[cbor(map)]
pub struct Source {
    #[n(0)]
    pub giver: DeviceId,
    #[n(1)]
    pub route: Route,
}

/// Independent random keys, delivered over the peer Link only.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop, Encode, Decode)]
#[cbor(map)]
pub struct Keys {
    #[cbor(n(0), with = "minicbor::bytes")]
    picture: [u8; 32],
    #[cbor(n(1), with = "minicbor::bytes")]
    sound: [u8; 32],
}

impl Keys {
    /// Keep the bytes private so that diagnostics always use the redacted
    /// Debug implementation, even for a single track.
    pub fn new(picture: [u8; 32], sound: [u8; 32]) -> Self {
        Self { picture, sound }
    }
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keys(..)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Via {
    #[n(0)]
    pub route: Route,
    #[n(1)]
    pub epoch: u64,
    /// Latest group allowed a full group length to arrive.
    #[n(2)]
    pub group: u64,
    /// Absent only on the wire after this Link carried them.
    #[n(3)]
    pub keys: Option<Keys>,
}

#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop, Encode, Decode)]
#[cbor(transparent)]
pub struct VoiceKey(#[cbor(n(0), with = "minicbor::bytes")] [u8; 32]);

impl VoiceKey {
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl std::fmt::Debug for VoiceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VoiceKey(..)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Speaking {
    #[n(0)]
    pub listener: u64,
    #[n(1)]
    pub epoch: Epoch,
    #[n(2)]
    pub previous: Option<u64>,
    #[n(3)]
    pub key: Option<VoiceKey>,
}

/// One per direction of a Link. The watch channel can skip any number of
/// updates; never infer delivery from the state last put on that channel.
#[derive(Default)]
pub struct LinkKeys {
    share: Option<(Route, u64, Keys)>,
    voice: Option<(Epoch, u64, VoiceKey)>,
}

impl LinkKeys {
    fn known(&self, via: &Via) -> Option<&Keys> {
        let (route, epoch, keys) = self.share.as_ref()?;
        (*route == via.route && *epoch == via.epoch).then_some(keys)
    }

    /// Shorten the writer's private copy only.
    pub fn shorten(&self, word: &mut Told) {
        if let Some(s) = word.here.as_mut().and_then(|h| h.speaking.as_mut())
            && let Some((epoch, listener, key)) = &self.voice
            && (*epoch, *listener, Some(key)) == (s.epoch, s.listener, s.key.as_ref())
        {
            s.key = None;
        }
        if let Some(via) = word.here.as_mut().and_then(|h| h.via.as_mut())
            && via.keys.is_some()
            && self.known(via) == via.keys.as_ref()
        {
            via.keys = None;
        }
    }

    /// On the writer after write_all succeeds, and on the reader before
    /// ordering the words from different Links.
    pub fn delivered(&mut self, word: &mut Told) -> Result<(), FrameError> {
        if let Some(s) = word.here.as_mut().and_then(|h| h.speaking.as_mut()) {
            if let Some(key) = &s.key {
                self.voice = Some((s.epoch, s.listener, key.clone()));
            } else if let Some((epoch, listener, key)) = &self.voice
                && (*epoch, *listener) == (s.epoch, s.listener)
            {
                s.key = Some(key.clone());
            } else {
                return Err(FrameError::Malformed);
            }
        } else {
            self.voice = None;
        }
        if let Some(via) = word.here.as_mut().and_then(|h| h.via.as_mut()) {
            if let Some(keys) = &via.keys {
                self.share = Some((via.route, via.epoch, keys.clone()));
            } else {
                via.keys = Some(self.known(via).ok_or(FrameError::Malformed)?.clone());
            }
        } else {
            self.share = None;
        }
        Ok(())
    }
}
