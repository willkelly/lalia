//! Pure, event-driven routing for a direct pair. Only the lower endpoint
//! dials for chat. The other announces its boot on a separate connection.
//! The same boot token arrives on chat, in either order with the announcement.

pub type Boot = [u8; 16];

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Start,
    Activity,
    NetworkChanged,
    Ready(Boot),
    DialFailed,
    Announced,
    Opened(usize, Boot),
    Closed(usize),
    Paused(usize),
    SaveFailed,
    Saved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Dial,
    Announce,
    Install,
    Close,
}

#[derive(Debug)]
pub struct Route {
    initiator: bool,
    active: Option<(usize, Boot)>,
    closing: bool,
    dialing: bool,
    pending: bool,
    save_failed: bool,
    suspended: bool,
}

impl Route {
    pub fn new(initiator: bool) -> Self {
        Self {
            initiator,
            active: None,
            closing: false,
            dialing: false,
            pending: false,
            save_failed: false,
            suspended: false,
        }
    }

    pub fn current(&self, id: usize) -> bool {
        self.active.is_some_and(|(current, _)| id == current)
    }

    /// Coalesce wakes during a dial. A successful dial consumes them; a
    /// failed dial gets another chance only if a new event arrived.
    pub fn step(&mut self, event: Event) -> Option<Effect> {
        use Event::*;
        match event {
            Start | Activity | NetworkChanged => {
                if self.active.is_some() {
                    return None;
                }
                self.suspended = false;
            }
            Ready(boot) => {
                if !self.initiator || self.closing || self.suspended {
                    return None;
                }
                if let Some((_, current)) = self.active {
                    // The old route can no longer carry messages. Its close
                    // event will mark us offline and initiate a fresh dial.
                    self.closing = boot != current;
                    return self.closing.then_some(Effect::Close);
                }
            }
            DialFailed | Announced => {
                self.dialing = false;
                if !std::mem::take(&mut self.pending) || self.active.is_some() {
                    return None;
                }
            }
            Opened(id, boot) => {
                if self.initiator {
                    self.dialing = false;
                }
                self.pending = false;
                if self.suspended {
                    return None;
                }
                self.active = Some((id, boot));
                self.closing = false;
                return Some(Effect::Install);
            }
            Closed(id) | Paused(id) => {
                if !self.current(id) {
                    return None;
                }
                self.active = None;
                self.closing = false;
                if matches!(event, Paused(_)) {
                    return None;
                }
            }
            SaveFailed => {
                // One immediate reconnect for a transient failure. If the
                // disk stays unavailable, wait for an external wake rather
                // than entering a reconnect loop with the other endpoint.
                self.suspended = self.save_failed;
                self.save_failed = true;
                if self.active.is_some() && !self.closing {
                    self.closing = true;
                    return Some(Effect::Close);
                }
                return None;
            }
            Saved => {
                self.save_failed = false;
                self.suspended = false;
                return None;
            }
        }
        if self.suspended {
            return None;
        }
        if self.dialing {
            self.pending = true;
            return None;
        }
        self.dialing = true;
        Some(if self.initiator {
            Effect::Dial
        } else {
            Effect::Announce
        })
    }

    pub fn suspended(&self) -> bool {
        self.suspended
    }
}
