//! When to try again what a fault stopped (sync-3c §3).
use crate::link::Backoff;

/// Nothing announces that a disk works again.
const WAIT_MS: [u64; 2] = [1000, 15 * 60_000];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Off,
    Waiting {
        due_ms: u64,
    },
    /// The stopped work runs again. Only its next fault needs a timer.
    Trying,
}

/// The one timer of a device, not one for each stopped item.
#[derive(Debug, Default)]
pub struct Retry {
    wait: Backoff,
    due: Option<u64>,
    tried: u64,
}

impl Retry {
    pub fn state(&self) -> State {
        match self.due {
            Some(due_ms) => State::Waiting { due_ms },
            None if self.wait == Backoff::default() => State::Off,
            None => State::Trying,
        }
    }

    pub fn due(&self) -> Option<u64> {
        self.due
    }

    /// A fault stopped something. True starts the timer. Once the last try
    /// has gone well for the longest wait, this is a new fault.
    pub fn fault(&mut self, now: u64, jitter: u8) -> bool {
        let start = self.due.is_none();
        if start {
            if now.saturating_sub(self.tried) >= WAIT_MS[1] {
                self.wait = Backoff::default();
            }
            self.due = Some(self.wait.failed(WAIT_MS, now, jitter));
        }
        start
    }

    /// True if the stopped work must run again now.
    pub fn expire(&mut self, now: u64) -> bool {
        let expired = self.due.take_if(|due| *due <= now).is_some();
        if expired {
            self.tried = now;
        }
        expired
    }

    /// The stopped work runs again for another reason: a commit wrote
    /// something, or a contact is new. The next fault waits briefly.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}
