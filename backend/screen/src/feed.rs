//! The newest picture of a stream, for a texture that takes it when it draws.
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::Shown;

type Wake = Box<dyn Fn() + Send>;

pub(crate) enum Pending {
    Packed(Shown),
    #[cfg(feature = "codec")]
    Planes(crate::codec::Planes),
}

#[derive(Default)]
struct Slot {
    shown: Option<Pending>,
    wake: Option<Wake>,
    listener: usize,
}

#[derive(Default)]
pub struct Feed(Mutex<Slot>);

impl Feed {
    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces a picture that nobody took.
    pub fn put(&self, shown: Shown) {
        self.replace(Pending::Packed(shown));
    }

    #[cfg(feature = "codec")]
    pub(crate) fn put_planes(&self, planes: crate::codec::Planes) {
        self.replace(Pending::Planes(planes));
    }

    fn replace(&self, shown: Pending) {
        let mut slot = self.slot();
        let old = slot.shown.replace(shown);
        if let Some(wake) = &slot.wake {
            wake();
        }
        drop(slot);
        // It is large, so nobody waits for its end.
        drop(old);
    }

    /// The newest picture, if there is one since the last call.
    pub fn take(&self) -> Option<Shown> {
        match self.pending()? {
            Pending::Packed(shown) => Some(shown),
            #[cfg(feature = "codec")]
            Pending::Planes(planes) => planes
                .rgba()
                .inspect_err(|error| tracing::warn!(%error, "could not convert a shared picture"))
                .ok(),
        }
    }

    pub(crate) fn pending(&self) -> Option<Pending> {
        self.slot().shown.take()
    }

    /// Called for each new picture on the decoder's thread, and at once if
    /// one is there. It must not call the feed. After `listen(None)` it is
    /// not running and will not run again.
    pub fn listen(&self, wake: Option<Wake>) {
        self.listen_for(0, wake);
    }

    // A raster callback can keep an old handle alive until after another
    // texture has started watching this same feed.
    pub(crate) fn listen_for(&self, owner: usize, wake: Option<Wake>) {
        let mut slot = self.slot();
        if wake.is_none() && owner != 0 && owner != slot.listener {
            return;
        }
        if let (Some(wake), Some(_)) = (&wake, &slot.shown) {
            wake();
        }
        slot.listener = owner;
        slot.wake = wake;
    }
}
