//! One instance on each side per open generation. The peer additionally
//! checks the live Call and roster; these tokens only order device work.
use super::{Recovery, Serial};

#[derive(Default)]
enum Phase {
    #[default]
    Opening,
    Lost,
    Reopening(Recovery),
    Live,
}

impl Phase {
    fn ready(&mut self, token: Option<Recovery>) -> bool {
        match (&*self, token) {
            (Self::Opening, None) => {}
            (Self::Reopening(active), Some(received)) if *active == received => {}
            _ => return false,
        }
        *self = Self::Live;
        true
    }
}

#[derive(Default)]
pub struct DeviceOutput {
    loss: u64,
    phase: Phase,
}

impl DeviceOutput {
    /// Gate the device and purge queued work before publishing this loss.
    /// Counter exhaustion is terminal for the call.
    pub fn lost(&mut self) -> Option<Serial> {
        self.phase = Phase::Lost;
        self.loss = self.loss.checked_add(1)?;
        Serial::new(self.loss)
    }

    /// Start a new device operation only on the first matching response.
    pub fn revalidate(&mut self, token: Recovery) -> bool {
        if !matches!(self.phase, Phase::Lost) || token.loss.get() != self.loss {
            return false;
        }
        self.phase = Phase::Reopening(token);
        true
    }

    /// Called on asynchronous completion, not when opening the device.
    pub fn ready(&mut self, token: Option<Recovery>) -> bool {
        self.phase.ready(token)
    }

    pub fn live(&self) -> bool {
        matches!(self.phase, Phase::Live)
    }
}

#[derive(Default)]
pub struct PeerOutput {
    loss: u64,
    phase: Phase,
}

impl PeerOutput {
    pub fn newer(&self, loss: Serial) -> bool {
        loss.get() > self.loss
    }

    /// Use the current suspended request without resetting its deadline.
    pub fn lost(&mut self, loss: Serial, request: Serial) -> Option<Recovery> {
        if !self.newer(loss) {
            return None;
        }
        self.loss = loss.get();
        let token = Recovery { loss, request };
        self.phase = Phase::Reopening(token);
        Some(token)
    }

    pub fn ready(&mut self, token: Option<Recovery>) -> bool {
        self.phase.ready(token)
    }

    pub fn live(&self) -> bool {
        matches!(self.phase, Phase::Live)
    }
}
