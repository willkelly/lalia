//! Pictures of a shared screen, from the desktop's picker to a texture at each
//! viewer (doc/design/live-sessions.md, 2.4 and 3).
//!
//! ```text
//! capture -> encoder -> Fan -> one stream per group and viewer
//!                       stream -> Watch -> decoder -> Feed -> texture
//! ```
//!
//! Every arrow is bounded and drops pictures instead of waiting. The capture,
//! the encoder and the decoder have threads of their own. They stand behind
//! [`Screen`], so the node needs neither them nor their crates, which come
//! with the feature `codec`.
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use lalia_proto::live::Quality;
use tokio::sync::{mpsc, watch};

#[cfg(feature = "codec")]
mod codec;
#[cfg(feature = "codec")]
mod desk;
#[cfg(feature = "drawn")]
mod drawn;
mod feed;
#[cfg(all(feature = "mac-picker", any(target_os = "macos", test)))]
mod mac;
#[cfg(all(feature = "codec", unix))]
mod niri;
mod patience;
mod picked;
#[cfg(any(
    all(feature = "capture", any(target_os = "linux", windows)),
    all(feature = "mac-picker", any(target_os = "macos", test))
))]
mod portal;
#[cfg(feature = "codec")]
mod program;
mod raw;
mod receive;
mod send;
mod share;
mod wire;

#[cfg(feature = "codec")]
pub use codec::{Codec, Decoder, Encoder, Error, Image, Setting};
#[cfg(feature = "codec")]
pub use desk::{Capture, Desk, Refused, Source};
#[cfg(feature = "drawn")]
pub use drawn::Drawn;
pub use feed::Feed;
#[cfg(all(feature = "mac-picker", target_os = "macos"))]
pub use mac::MacSource;
#[cfg(all(feature = "codec", unix))]
pub use niri::window_process;
pub use patience::PATIENCE;
pub use picked::{PickedApp, PickedPcm, PickedSound, PickedSource, SoundGate};
#[cfg(all(feature = "capture", target_os = "linux"))]
pub use portal::Portal;
#[cfg(all(feature = "capture", windows))]
pub use portal::Wgc;
#[cfg(feature = "codec")]
pub use program::{Program, serve};
pub use raw::RawFeed;
pub use receive::{Reader, Watch};
pub use send::{Group, Lane, Queue};
pub use share::{Said, Share};
pub use wire::{Header, MAX_PICTURE};

pub type IoFuture<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;

/// A viewer who lost a group sees a picture again after at most this long.
pub const GROUP: Duration = Duration::from_secs(2);

/// One encoded picture. `at` is its capture time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub at: Duration,
    pub starts_group: bool,
    pub data: Bytes,
}

/// Packed RGBA, as a texture takes it.
pub struct Shown {
    pub at: Duration,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// What the viewers need from the encoder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Demand {
    /// None: nobody watches. The capture stays open and the encoder rests.
    pub quality: Option<Quality>,
    /// Start a group whenever this grows.
    pub groups: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Captured {
    /// The person picked a source, or it has another size now. The size is
    /// that of the stream.
    Opened {
        width: u32,
        height: u32,
    },
    /// The source is a window, told at most once and after [`Self::Opened`].
    /// With the process that has it, if the desktop says so.
    Window {
        process: Option<u32>,
    },
    /// The encoder would offer a higher frame rate on a direct path.
    RelayLimited(bool),
    Cancelled,
    /// The window was closed, or the desktop stopped it.
    Ended,
    Failed(String),
    Picture(Picture),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decoded {
    Shown,
    Refused,
}

/// The desktop and the codec of this computer. Both calls return at once.
pub trait Screen: Send + Sync {
    /// Open the picker, and then capture until the sender of `demand` is
    /// gone. That also closes the picker.
    fn share(&self, demand: watch::Receiver<Demand>, out: mpsc::Sender<Captured>);

    /// A source with its own sound supplies a fresh handle for this share.
    /// Others keep their existing sound chooser, if any.
    fn share_with_sound(
        &self,
        demand: watch::Receiver<Demand>,
        out: mpsc::Sender<Captured>,
    ) -> Option<PickedSound> {
        self.share(demand, out);
        None
    }

    /// Put the pictures into the feed until their sender is gone, and answer
    /// each one, also those that are skipped after a refused one.
    fn show(&self, pictures: mpsc::Receiver<Picture>, feed: Arc<Feed>, out: mpsc::Sender<Decoded>);
}

/// A computer or an app that can do neither.
pub struct NoScreen;

impl Screen for NoScreen {
    fn share(&self, _: watch::Receiver<Demand>, out: mpsc::Sender<Captured>) {
        let why = "this version of Lalia cannot share";
        out.try_send(Captured::Failed(why.into())).ok();
    }

    fn show(&self, _: mpsc::Receiver<Picture>, _: Arc<Feed>, _: mpsc::Sender<Decoded>) {}
}
