//! The single shared rebuild-backoff timer module in `lalia-core` (`structure-gate.md` §4c).
//!
//! No other module in `lalia-core` or `lalia-node` (outside `link.rs`) may call sleep/timeout.
//! Timer expiry and `ManualClock` advances enter the exact same worker dispatch (`step_once`).

use std::time::Duration;

use tokio::sync::Notify;

use crate::clock::Clock;

/// Wait until either `notify` fires OR `clock.now_ms()` reaches `due_ms` (or forever if `None`).
pub async fn wait_until_due_or_notified(notify: &Notify, clock: &dyn Clock, due_ms: Option<i64>) {
    match due_ms {
        Some(due) => {
            let wait_ms = due.saturating_sub(clock.now_ms());
            if wait_ms <= 0 {
                tokio::task::yield_now().await;
            } else {
                tokio::select! {
                    _ = notify.notified() => {},
                    _ = tokio::time::sleep(Duration::from_millis(wait_ms as u64)) => {},
                }
            }
        }
        None => {
            notify.notified().await;
        }
    }
}
