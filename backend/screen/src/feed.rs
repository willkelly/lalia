//! The newest picture of a stream, for a texture that takes it when it draws.
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::Shown;

type Wake = Box<dyn Fn() + Send>;

#[derive(Default)]
struct Slot {
    shown: Option<Shown>,
    wake: Option<Wake>,
}

#[derive(Default)]
pub struct Feed(Mutex<Slot>);

impl Feed {
    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces a picture that nobody took.
    pub fn put(&self, shown: Shown) {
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
        self.slot().shown.take()
    }

    /// Called for each new picture on the decoder's thread, and at once if
    /// one is there. It must not call the feed. After `listen(None)` it is
    /// not running and will not run again.
    pub fn listen(&self, wake: Option<Wake>) {
        let mut slot = self.slot();
        if let (Some(wake), Some(_)) = (&wake, &slot.shown) {
            wake();
        }
        slot.wake = wake;
    }
}
