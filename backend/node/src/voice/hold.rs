//! The session owns one driver. Across all its input sources a binding
//! generation and the press numbers within it only increase.
use super::{LinkClock, Mic, Way};
use lalia_voice::wire::GLOBAL_HOLD_US;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Button,
    Key,
    Global,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hold {
    pub join: u64,
    pub binding: u64,
    pub source: Source,
    pub press: u64,
}

#[derive(Default)]
pub(super) struct Holds {
    newest: Option<(u64, u64, u64)>,
    active: Option<(Hold, Option<i64>)>,
    /// Even a newly numbered repeat cannot renew an expired shortcut.
    waiting: Option<Hold>,
}

impl Holds {
    fn fresh(&mut self, hold: Hold) -> bool {
        let number = (hold.join, hold.binding, hold.press);
        if self.newest.is_some_and(|last| number <= last) {
            return false;
        }
        self.newest = Some(number);
        true
    }

    /// Retire even a second down or a down outside Hold. Neither may
    /// take over when the first key goes up or the mode changes.
    pub fn down(&mut self, hold: Hold, down_us: i64, now: i64, way: Way) -> bool {
        if !self.fresh(hold) || self.active.is_some() || way != Way::Hold {
            return false;
        }
        let deadline = if hold.source == Source::Global {
            if self
                .waiting
                .is_some_and(|last| (last.join, last.binding) == (hold.join, hold.binding))
            {
                return false;
            }
            let Some(end) = down_us.checked_add(GLOBAL_HOLD_US) else {
                return false;
            };
            if down_us < 0 || now < down_us || now >= end {
                return false;
            }
            Some(end)
        } else {
            None
        };
        self.active = Some((hold, deadline));
        true
    }

    pub fn up(&mut self, hold: Hold) -> bool {
        // The up may reach us before its down, or after a newer press.
        self.fresh(hold);
        self.waiting.take_if(|last| *last == hold);
        self.active.take_if(|(owner, _)| *owner == hold).is_some()
    }

    /// Live can also end a press (mute, mic failure, leave, sleep, ...).
    pub fn follow(&mut self, way: Way, mine: Option<(u64, Mic)>) {
        if way != Way::Hold || mine.is_none() {
            self.waiting = None;
        }
        self.active.take_if(|(hold, _)| {
            way != Way::Hold || mine.is_none_or(|(join, mic)| hold.join != join || mic == Mic::Off)
        });
    }

    pub fn deadline(&self) -> Option<i64> {
        self.active?.1
    }

    pub fn expired(&self, clock: &dyn LinkClock) -> bool {
        self.deadline().is_some_and(|end| {
            let now = clock.micros();
            now >= end || now < end - GLOBAL_HOLD_US
        })
    }

    pub fn expire(&mut self, clock: &dyn LinkClock) -> bool {
        if !self.expired(clock) {
            return false;
        }
        self.waiting = self.active.take().map(|(hold, _)| hold);
        true
    }
}

/// `until` counts from a different epoch. Convert only for waking; all
/// permissions use the original, unrounded machine timestamp.
pub(super) async fn alarm(clock: &dyn LinkClock, deadline: Option<i64>) {
    let Some(end) = deadline else {
        return std::future::pending().await;
    };
    let now = clock.now();
    let remaining = end.saturating_sub(clock.micros());
    if (1..=GLOBAL_HOLD_US).contains(&remaining) {
        let us = u64::try_from(remaining).unwrap();
        clock.until(now.saturating_add(us.div_ceil(1000))).await;
    }
}
