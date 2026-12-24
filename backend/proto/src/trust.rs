//! Trust for the new sync path. The roster supplies device identities, channels
//! and Personal. Only the signed DM controls below supply DM permissions.
//! Stage changes until storage commits. No transport, key book or entry history.

mod membership;
mod records;
mod rights;
mod sharing;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::ids::{AudienceId, DeviceId, EntryHash, MemberId, NetworkId};
use crate::roster::{self, AudienceRecord, RosterEffect, RosterError, RosterState};
use crate::wire::{Signatures, SignedEnvelope, WireError};

pub use membership::{DOMAIN_ATTESTATION, DOMAIN_LEFT, DmBody, Left, sign_attestation};
pub use records::{Control, Eligibility, EntryFacts, Hold, Retain, VerifiedControl, VerifiedEntry};
pub use rights::{Discovery, Rights, SyncScope};
pub use sharing::{Readers, Witnessed};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustError {
    Wire(WireError),
    Roster(RosterError),
    WrongNetwork,
    WrongAudience,
    InvalidBody,
    InvalidSavedMembership,
    UnknownSigner,
    InvalidSequence,
    DirectLeave,
    EmptySeal,
    Permission,
}

impl From<WireError> for TrustError {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trust {
    /// Shared by every clone, so that staged changes profit as well.
    signatures: Arc<Signatures>,
    roster: RosterState,
    local: DeviceId,
    dms: BTreeMap<AudienceId, Dm>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Dm {
    body: DmBody,
    attesters: BTreeMap<DeviceId, EntryHash>,
    // Key by the signed person, never the signer's current owner.
    // None is a damaged left, which still records the departure.
    lefts: BTreeMap<MemberId, BTreeMap<DeviceId, Option<EntryHash>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Local,
    Peer(DeviceId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Roster(SignedEnvelope),
    Introduce {
        audience: AudienceId,
        body: DmBody,
        attestation: SignedEnvelope,
        source: Source,
    },
    DmControl {
        audience: AudienceId,
        envelope: SignedEnvelope,
    },
    /// Local only. None names an attestation, Some the signed person of a left.
    Damage {
        audience: AudienceId,
        signer: DeviceId,
        person: Option<MemberId>,
        record: EntryHash,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charge {
    Exempt,
    Held,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Keep roster warnings and diagnostics. Only channel and Personal
    /// reader deltas apply here; derive all DM changes from `rights`.
    Roster {
        effects: Vec<RosterEffect>,
        dropped: BTreeSet<DeviceId>,
        added: BTreeSet<DeviceId>,
    },
    Dm {
        audience: AudienceId,
        /// The new winner, or None on damage.
        record: Option<EntryHash>,
        replaced: Option<EntryHash>,
        availability_changed: bool,
        departure_changed: bool,
    },
    /// An exact repeat or a damage report for a past winner.
    Unchanged,
    Superseded {
        winner: EntryHash,
    },
}

impl Trust {
    pub fn new(network: NetworkId, service: DeviceId, local: DeviceId) -> Self {
        Self {
            signatures: Arc::default(),
            roster: RosterState::new(network, service),
            local,
            dms: BTreeMap::new(),
        }
    }

    pub fn signatures(&self) -> &Signatures {
        &self.signatures
    }

    pub fn roster(&self) -> &RosterState {
        &self.roster
    }

    /// Includes bodies temporarily lacking an effective witness.
    pub fn body(&self, audience: AudienceId) -> Option<&DmBody> {
        self.dms.get(&audience).map(|dm| &dm.body)
    }

    pub fn dm_ids(&self) -> impl Iterator<Item = AudienceId> + '_ {
        self.dms.keys().copied()
    }

    /// A missing body confers no rights. The store retains dormant slots
    /// for restore_dm on the next authenticated Introduce.
    pub fn lose_body(&mut self, audience: AudienceId) {
        self.dms.remove(&audience);
    }

    /// Recheck after a commit or restore, including loss of a local witness.
    pub fn needs_attestation(&self, audience: AudienceId) -> bool {
        self.dms.get(&audience).is_some_and(|dm| {
            self.roster.is_device_active(self.local)
                && dm.body.member_device(&self.roster, self.local)
                && !dm.attesters.contains_key(&self.local)
        })
    }

    fn apply_roster(&mut self, envelope: SignedEnvelope) -> Result<Change, TrustError> {
        let before: BTreeSet<_> = self.roster.known_devices().into_iter().collect();
        let network = self.roster.network_id();
        envelope
            .check_size()
            .map_err(|e| TrustError::Roster(e.into()))?;
        let (_, effects) =
            roster::apply_roster(&mut self.roster, &envelope, |members, audiences| {
                // Replace listed Personal scopes before comparing readers. No
                // signed bytes or head identity change, including at restore.
                audiences.retain(|id, _| !id.is_personal_id());
                for &owner in members.keys() {
                    let audience_id = crate::chat::derive_personal_replica_id(network, owner);
                    audiences.insert(
                        audience_id,
                        AudienceRecord {
                            audience_id,
                            members: vec![owner],
                            bridged: None,
                            initial_name: None,
                            archived: None,
                            dm_nonce: None,
                            original_members: None,
                        },
                    );
                }
            })
            .map_err(TrustError::Roster)?;
        // Keep the signed head and its diagnostics. Only authenticated DM
        // bodies supply private chats, including when restoring the store.
        self.roster.retain_channels_and_personal();
        // Only listing changes require reindexing. Rights and control effects
        // consult this roster at use, including on same-version replacements.
        let after: BTreeSet<_> = self.roster.known_devices().into_iter().collect();
        Ok(Change::Roster {
            effects,
            dropped: before.difference(&after).copied().collect(),
            added: after.difference(&before).copied().collect(),
        })
    }
}

pub fn step(mut state: Trust, event: Event) -> (Trust, Result<Change, TrustError>) {
    let result = step_mut(&mut state, event);
    (state, result)
}

/// Apply to staged state. Only a winning membership record changes its slot.
pub fn step_mut(state: &mut Trust, event: Event) -> Result<Change, TrustError> {
    match event {
        Event::Roster(envelope) => state.apply_roster(envelope),
        Event::Introduce {
            audience,
            body,
            attestation,
            source,
        } => state.introduce(audience, body, &attestation, source),
        Event::DmControl { audience, envelope } => state.apply_dm_control(audience, &envelope),
        Event::Damage {
            audience,
            signer,
            person,
            record,
        } => state.update_dm(audience, signer, record, membership::Update::Damage(person)),
    }
}
