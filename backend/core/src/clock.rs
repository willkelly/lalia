//! Injectable wall-clock abstraction, so a test can choose the time.

use std::time::{SystemTime, UNIX_EPOCH};

/// Current Unix wall-clock time in milliseconds.
pub fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Injectable wall-clock abstraction for stamps. Nothing waits on it, as anybody can set it.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

/// Default wall clock backed by `SystemTime::now()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        unix_now_ms()
    }
}
