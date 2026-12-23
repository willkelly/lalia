//! A device our roster does not list yet can hold the newer roster that
//! lists it. It stays apart from the peers, so that no route, presence or
//! audience ever depends on it. Whatever ends the wait closes the Link.
use super::keeper::{HANDSHAKE_MS, above};
use super::{Failure, Frame, Handle, Keeper};
use crate::ids::DeviceId;
use crate::sync::Network;
use crate::wire::SignedEnvelope;

const MAX_CANDIDATES: usize = 4;

#[derive(Debug)]
pub(super) struct Candidate {
    stage: Stage,
    pub(super) due: u64,
}

#[derive(Debug)]
enum Stage {
    Hello,
    Roster,
}

#[derive(Debug)]
pub enum Action {
    Reply(Frame),
    Wait,
    /// The candidate is over, whatever this roster turns out to say.
    Apply(SignedEnvelope),
}

impl Keeper {
    pub fn admit(&mut self, device: DeviceId, now: u64) -> Option<Handle> {
        if self.stopped
            || self.peers.contains_key(&device)
            || self.candidates.len() >= MAX_CANDIDATES
            || self.candidates.keys().any(|h| h.peer == device)
        {
            return None;
        }
        let handle = Handle::fresh(&mut self.next, device);
        let candidate = Candidate {
            stage: Stage::Hello,
            due: now.saturating_add(HANDSHAKE_MS),
        };
        self.candidates.insert(handle, candidate);
        Some(handle)
    }

    pub fn is_candidate(&self, handle: Handle) -> bool {
        self.candidates.contains_key(&handle)
    }

    pub fn candidate_frame(
        &mut self,
        handle: Handle,
        frame: Network,
        now: u64,
        clock_ms: i64,
    ) -> Result<Action, Failure> {
        let candidate = self.candidates.remove(&handle).ok_or(Failure::Inactive)?;
        if now >= candidate.due {
            return Err(Failure::HandshakeTimeout);
        }
        let action = match (candidate.stage, frame) {
            (
                Stage::Hello,
                Network::Link(Frame::Hello {
                    network,
                    version,
                    body_hash,
                    ..
                }),
            ) => {
                if network != self.network {
                    return Err(Failure::Protocol);
                }
                if !self.head().is_some_and(|h| above((version, body_hash), h)) {
                    return Err(Failure::Inactive);
                }
                Action::Reply(self.local_hello(clock_ms)?)
            }
            // The dialer sends its Presence before its roster.
            (Stage::Roster, Network::Link(Frame::Presence { .. })) => Action::Wait,
            (Stage::Roster, Network::Roster(envelope)) => return Ok(Action::Apply(envelope)),
            (Stage::Hello, Network::Link(Frame::Presence { .. }) | Network::Roster(_))
            | (Stage::Roster, Network::Link(Frame::Hello { .. }))
            | (
                Stage::Hello | Stage::Roster,
                Network::List(_)
                | Network::Request(..)
                | Network::Body(..)
                | Network::Witness(..)
                | Network::Want(..),
            ) => return Err(Failure::Protocol),
        };
        self.candidates.insert(
            handle,
            Candidate {
                stage: Stage::Roster,
                due: candidate.due,
            },
        );
        Ok(action)
    }
}
