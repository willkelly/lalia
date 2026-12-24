//! What the service that signs a network's roster does with one input.
//! It has no I/O, no clock and no secret key: a new roster goes out to be
//! signed and comes back through `signed`, which checks it like every device.
//! `doc/design/membership.md`, section 2, has the tables.

use crate::ids::{AudienceId, DeviceId, MemberId, NetworkId, X25519Public, derive_channel_id};
use crate::roster::{
    AudienceRecord, DOMAIN_ROSTER, DeviceEnrollmentProof, DeviceKind, DeviceProvenance,
    DeviceRecord, MemberRecord, Role, RosterBody, RosterEffect, RosterError, RosterEvent,
    RosterState, TypedRosterRequest, create_initial_roster, step_mut,
};
use crate::signer::{self, ChannelChange, ChannelRefusal, Newcomer, Wish};
use crate::wire::{self, EnvelopeFields, SignedEnvelope, WireError};
use minicbor::bytes::{ByteArray, ByteVec};
use minicbor::{Decode, Encode};

pub const DOMAIN_CHANGE: &str = "lalia/roster-change/v1";
pub const DOMAIN_READ: &str = "lalia/roster-read/v1";

/// What the login proved. Nothing here comes from the request.
#[derive(Debug, Clone)]
pub struct Login {
    /// Made from the network and the account, so it is always the same.
    pub member: MemberId,
    pub access: Access,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The account that the owner configured. It makes the network.
    Founder,
    Role,
    NoRole,
}

/// What the new device says. Its proof is signed over the member of the login.
#[derive(Debug, Clone, Encode, Decode)]
#[cbor(map)]
pub struct Request {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub device: DeviceId,
    #[n(2)]
    pub key: X25519Public,
    #[n(3)]
    pub proof: DeviceEnrollmentProof,
}

/// Signed by a device of the person who asks.
#[derive(Debug, Clone, Encode, Decode)]
#[cbor(map)]
pub struct ChangeRequest {
    #[n(0)]
    pub network: NetworkId,
    /// The number of the roster that the person saw. A copy of this request
    /// can so never take effect a second time.
    #[n(1)]
    pub base: u64,
    #[n(2)]
    pub change: Change,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub enum Change {
    #[n(0)]
    Create {
        #[n(0)]
        id: AudienceId,
        #[n(1)]
        name: String,
    },
    #[n(1)]
    Rename {
        #[n(0)]
        id: AudienceId,
        #[n(1)]
        from: String,
        #[n(2)]
        to: String,
    },
    #[n(2)]
    Archive {
        #[n(0)]
        id: AudienceId,
        #[n(1)]
        archived: bool,
    },
    #[n(3)]
    Remove {
        #[n(0)]
        member: MemberId,
    },
    /// Only for somebody who was removed. Their old devices stay removed.
    #[n(4)]
    LetIn {
        #[n(0)]
        member: MemberId,
    },
    #[n(5)]
    RemoveDevice {
        #[n(0)]
        device: DeviceId,
    },
    /// "Yes, this new device is mine", by the device that signs the request.
    #[n(6)]
    Approve {
        #[n(0)]
        device: DeviceId,
        /// From `sign_principal_approval`.
        #[n(1)]
        signature: ByteArray<64>,
    },
}

impl From<ChannelChange> for Change {
    fn from(change: ChannelChange) -> Self {
        match change {
            ChannelChange::Create { id, name } => Self::Create { id, name },
            ChannelChange::Rename { id, from, to } => Self::Rename { id, from, to },
            ChannelChange::Archive { id, archived } => Self::Archive { id, archived },
        }
    }
}

/// Signed by the device that asks, with the roster that it has.
#[derive(Debug, Clone, Encode, Decode)]
#[cbor(map)]
pub struct ReadRequest {
    #[n(0)]
    pub network: NetworkId,
    #[n(1)]
    pub roster: Option<ByteVec>,
}

#[derive(Clone)]
pub enum Input {
    Join(Login, Request),
    Change(SignedEnvelope),
    Read(SignedEnvelope),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The founder has not signed in yet.
    NotSetUp,
    NeedsRole,
    PersonRemoved,
    /// This device was removed.
    DeviceRemoved,
    /// The other one was removed, so nobody can confirm it.
    RemovedAlready,
    /// The newest roster does not list this device.
    DeviceUnknown,
    /// The key belongs to another person already.
    DeviceTaken,
    /// The name of the person.
    Name,
    /// Only founder and admins may do this.
    NotAllowed,
    /// This device has to be confirmed on another one of the person first.
    Unconfirmed,
    UnknownMember,
    /// The roster has changed. Take the newest and ask again on that base.
    Stale,
    Channel(ChannelRefusal),
    Full,
    /// The roster has a field from a newer version that would be lost.
    Outdated,
    /// Not signed or not formed as it must be. No app sends this.
    Wrong,
}

impl Refusal {
    /// The name of this answer between the service and the app.
    pub fn word(&self) -> &'static str {
        match self {
            Self::NotSetUp => "not_set_up",
            Self::NeedsRole => "needs_role",
            Self::PersonRemoved => "person_removed",
            Self::DeviceRemoved => "device_removed",
            Self::RemovedAlready => "removed_already",
            Self::DeviceUnknown => "device_unknown",
            Self::DeviceTaken => "device_taken",
            Self::Name => "name",
            Self::NotAllowed => "not_allowed",
            Self::Unconfirmed => "device_unconfirmed",
            Self::UnknownMember => "unknown_member",
            Self::Stale => "stale",
            Self::Channel(ChannelRefusal::Name) => "channel_name",
            Self::Channel(ChannelRefusal::NotFound) => "channel_not_found",
            Self::Channel(ChannelRefusal::General) => "channel_general",
            Self::Channel(ChannelRefusal::Made(_)) => "channel_made",
            Self::Channel(ChannelRefusal::Renamed(_)) => "channel_renamed",
            Self::Full => "full",
            Self::Outdated => "outdated",
            Self::Wrong => "wrong",
        }
    }
}

impl From<RosterError> for Refusal {
    fn from(error: RosterError) -> Self {
        if error == RosterError::UnauthorizedActor {
            Self::NotAllowed
        } else if error == RosterError::UnconfirmedDevice {
            Self::Unconfirmed
        } else if error == RosterError::LimitExceeded {
            Self::Full
        } else if error == RosterError::UnknownVariant {
            Self::Outdated
        } else {
            Self::Wrong
        }
    }
}

impl From<WireError> for Refusal {
    fn from(error: WireError) -> Self {
        if let WireError::RecordTooLarge(_) = error {
            Self::Full
        } else {
            Self::Wrong
        }
    }
}

impl From<signer::Refusal> for Refusal {
    fn from(refusal: signer::Refusal) -> Self {
        match refusal {
            signer::Refusal::Channel(reason) => Self::Channel(reason),
            signer::Refusal::Rejected(error) => error.into(),
            signer::Refusal::Wire(error) => error.into(),
        }
    }
}

#[derive(Debug)]
pub enum Answer {
    /// It holds already. `newest` is the answer.
    Holds,
    Sign(Unsigned),
}

/// A roster that waits for its signature, or a question of the key's holder.
#[derive(Debug)]
pub struct Unsigned {
    domain: &'static str,
    payload: Vec<u8>,
}

impl Unsigned {
    /// The bytes to sign.
    pub fn message(&self) -> Vec<u8> {
        wire::domain_message(self.domain, &self.payload)
    }
}

pub struct Service {
    state: RosterState,
    newest: Option<(SignedEnvelope, RosterBody)>,
}

/// General has a fixed ID, so the founder who signs in again finds it.
pub fn general(network: NetworkId) -> AudienceId {
    derive_channel_id(network, *blake3::hash(b"lalia/general/v1").as_bytes())
}

/// Whether the service made this network. Otherwise a device has the key.
pub fn made(roster: &RosterState) -> bool {
    roster.audience_kind(general(roster.network_id())).is_some()
}

impl Service {
    /// `saved` is what the service stored last, if anything.
    pub fn new(
        network: NetworkId,
        signer: DeviceId,
        saved: Option<SignedEnvelope>,
    ) -> Result<Self, Refusal> {
        let mut service = Self {
            state: RosterState::new(network, signer),
            newest: None,
        };
        if let Some(saved) = saved {
            service.take(saved)?;
        }
        Ok(service)
    }

    /// The roster to store and to give to whoever asked.
    pub fn newest(&self) -> Option<&SignedEnvelope> {
        self.newest.as_ref().map(|(envelope, _)| envelope)
    }

    /// May this person come in? Their name in the network, if they have one.
    pub fn ask(&self, login: &Login) -> Result<Option<&str>, Refusal> {
        match self.person(login.member) {
            Some(person) if person.active => return Ok(person.display_name.as_deref()),
            Some(_) => return Err(Refusal::PersonRemoved),
            None => {}
        }
        match login.access {
            Access::NoRole => Err(Refusal::NeedsRole),
            Access::Role if self.newest.is_none() => Err(Refusal::NotSetUp),
            Access::Role | Access::Founder => Ok(None),
        }
    }

    pub fn step(&mut self, input: Input) -> Result<Answer, Refusal> {
        match input {
            Input::Join(login, request) => self.join(&login, request),
            Input::Change(envelope) => self.change(&envelope),
            Input::Read(envelope) => {
                let request: ReadRequest = envelope.verify_and_decode(DOMAIN_READ)?;
                if request.network != self.state.network_id() {
                    return Err(Refusal::Wrong);
                }
                // First what the device brings: it may be newer than ours.
                if let Some(roster) = request.roster {
                    self.take(SignedEnvelope::from_bytes(&roster)?)?;
                }
                if !self.by_owner(&envelope) {
                    self.sender(envelope.signer)?;
                }
                Ok(Answer::Holds)
            }
        }
    }

    /// Nothing changes unless every device would take the signed roster.
    pub fn signed(&mut self, next: Unsigned, signature: [u8; 64]) -> Result<(), Refusal> {
        if next.domain != DOMAIN_ROSTER {
            return Err(Refusal::Wrong);
        }
        let envelope = self.sealed(next, signature)?;
        self.take(envelope)
    }

    pub fn sealed(&self, next: Unsigned, signature: [u8; 64]) -> Result<SignedEnvelope, WireError> {
        SignedEnvelope::from_fields(EnvelopeFields {
            domain: next.domain.into(),
            signer: self.state.service_signer(),
            payload: ByteVec::from(next.payload),
            signature: ByteArray::from(signature),
        })
    }

    /// What the holder of the key sends, as `founder.mjs` does: a question for
    /// the newest roster, or the removal of a device of the founder.
    pub fn by_key(&self, remove: Option<DeviceId>) -> Result<Unsigned, Refusal> {
        let network = self.state.network_id();
        let Some(device) = remove else {
            let read = ReadRequest {
                network,
                roster: None,
            };
            return Ok(Unsigned {
                domain: DOMAIN_READ,
                payload: wire::encode(&read)?,
            });
        };
        let (_, body) = self.newest.as_ref().ok_or(Refusal::NotSetUp)?;
        let change = ChangeRequest {
            network,
            base: body.version,
            change: Change::RemoveDevice { device },
        };
        Ok(Unsigned {
            domain: DOMAIN_CHANGE,
            payload: wire::encode(&change)?,
        })
    }

    /// The active devices of the founder, and which of them are confirmed.
    pub fn of_founder(&self) -> Vec<(DeviceId, bool)> {
        let Some((_, body)) = &self.newest else {
            return Vec::new();
        };
        let founder = body.members.iter().find(|m| m.role == Role::Founder);
        let devices = body.devices.iter().map(|d| d.device_id);
        devices
            .filter(|&d| self.owner(d) == founder.map(|m| (m.member_id, true)))
            .map(|d| (d, self.state.is_confirmed(d)))
            .collect()
    }

    /// The ordinary step of a device. An older roster changes nothing.
    fn take(&mut self, envelope: SignedEnvelope) -> Result<(), Refusal> {
        for effect in step_mut(
            &mut self.state,
            RosterEvent::IncomingRoster(envelope.clone()),
        ) {
            if let RosterEffect::Applied { .. } = effect {
                let body = wire::decode(&envelope.payload)?;
                self.newest = Some((envelope.clone(), body));
            } else if let RosterEffect::Rejected(_) = effect {
                return Err(Refusal::Wrong);
            }
        }
        Ok(())
    }

    fn person(&self, id: MemberId) -> Option<&MemberRecord> {
        let (_, body) = self.newest.as_ref()?;
        body.members.iter().find(|m| m.member_id == id)
    }

    /// Whether this device may be let in, for example by a relay.
    pub fn listed(&self, device: DeviceId) -> Result<(), Refusal> {
        self.sender(device).map(|_| ())
    }

    /// The person whose listed device signed this.
    fn sender(&self, device: DeviceId) -> Result<MemberId, Refusal> {
        if self.newest.is_none() {
            return Err(Refusal::NotSetUp);
        }
        let (owner, active) = self.owner(device).ok_or(Refusal::DeviceUnknown)?;
        match self.person(owner) {
            Some(person) if person.active && active => Ok(owner),
            Some(person) if person.active => Err(Refusal::DeviceRemoved),
            _ => Err(Refusal::PersonRemoved),
        }
    }

    fn record(&self, device: DeviceId) -> Result<&DeviceRecord, Refusal> {
        let (_, body) = self.newest.as_ref().ok_or(Refusal::NotSetUp)?;
        let mut devices = body.devices.iter();
        let found = devices.find(|d| d.device_id == device);
        found.ok_or(Refusal::DeviceUnknown)
    }

    fn owner(&self, device: DeviceId) -> Option<(MemberId, bool)> {
        let record = self.record(device).ok()?;
        if let DeviceKind::MemberDevice { member_id, .. } = record.kind {
            Some((member_id, record.active))
        } else {
            None
        }
    }

    fn join(&self, login: &Login, request: Request) -> Result<Answer, Refusal> {
        self.ask(login)?;
        if !signer::good_name(&request.name) {
            return Err(Refusal::Name);
        }
        match self.owner(request.device) {
            Some((owner, _)) if owner != login.member => return Err(Refusal::DeviceTaken),
            Some((_, false)) => return Err(Refusal::DeviceRemoved),
            Some((_, true)) | None => {}
        }
        let Some((saved, body)) = &self.newest else {
            return self.unsigned(&found(self.state.network_id(), login.member, request)?);
        };
        let newcomer = Newcomer {
            member: login.member,
            name: Some(request.name),
            device: request.device,
            key: request.key,
            proof: request.proof,
        };
        match signer::login(saved, body, newcomer)? {
            Some(next) => self.unsigned(&next),
            None => Ok(Answer::Holds),
        }
    }

    /// By the holder of the service's own key, who could sign any roster.
    fn by_owner(&self, envelope: &SignedEnvelope) -> bool {
        envelope.signer == self.state.service_signer()
    }

    fn change(&self, envelope: &SignedEnvelope) -> Result<Answer, Refusal> {
        let request: ChangeRequest = envelope.verify_and_decode(DOMAIN_CHANGE)?;
        if request.network != self.state.network_id() {
            return Err(Refusal::Wrong);
        }
        let (saved, body) = self.newest.as_ref().ok_or(Refusal::NotSetUp)?;
        let next = if self.by_owner(envelope) {
            // Nobody in the network could remove a lost device of the founder.
            let Change::RemoveDevice { device } = request.change else {
                return Err(Refusal::NotAllowed);
            };
            self.record(device)
                .and_then(|_| Ok(signer::founder_lost(saved, body, device)?))
        } else {
            self.sender(envelope.signer)?;
            self.wish(request.change)
                .and_then(|wish| Ok(signer::propose(saved, body, envelope.signer, wish)?))
        };
        match next {
            Ok(None) => Ok(Answer::Holds),
            // Also a refusal may be about what the person could not see yet.
            _ if request.base != body.version => Err(Refusal::Stale),
            Ok(Some(next)) => self.unsigned(&next),
            Err(refusal) => Err(refusal),
        }
    }

    fn wish(&self, change: Change) -> Result<Wish, Refusal> {
        Ok(match change {
            Change::Create { id, name } => Wish::Channel(ChannelChange::Create { id, name }),
            Change::Rename { id, from, to } => {
                Wish::Channel(ChannelChange::Rename { id, from, to })
            }
            Change::Archive { id, .. } if id == general(self.state.network_id()) => {
                return Err(Refusal::Channel(ChannelRefusal::General));
            }
            Change::Archive { id, archived } => {
                Wish::Channel(ChannelChange::Archive { id, archived })
            }
            Change::Remove { member } => {
                self.person(member).ok_or(Refusal::UnknownMember)?;
                Wish::Request(TypedRosterRequest::RemoveMember { member_id: member })
            }
            Change::LetIn { member } => {
                self.person(member).ok_or(Refusal::UnknownMember)?;
                Wish::LetIn(member)
            }
            Change::RemoveDevice { device } => {
                self.record(device)?;
                Wish::Request(TypedRosterRequest::RevokeDevice { device_id: device })
            }
            Change::Approve { device, signature } => {
                if !self.record(device)?.active {
                    return Err(Refusal::RemovedAlready);
                }
                Wish::Request(TypedRosterRequest::ApproveDevice {
                    device_id: device,
                    signature,
                })
            }
        })
    }

    /// A signature has always the same length, so the size is known before.
    fn unsigned(&self, next: &RosterBody) -> Result<Answer, Refusal> {
        let unsigned = |payload| Unsigned {
            domain: DOMAIN_ROSTER,
            payload,
        };
        let payload = wire::encode(next)?;
        self.sealed(unsigned(payload.clone()), [0; 64])?
            .check_size()?;
        Ok(Answer::Sign(unsigned(payload)))
    }
}

fn found(network: NetworkId, founder: MemberId, request: Request) -> Result<RosterBody, Refusal> {
    let device = DeviceRecord {
        device_id: request.device,
        active: true,
        kind: DeviceKind::MemberDevice {
            member_id: founder,
            enc_key: request.key,
            provenance: DeviceProvenance::ServiceReadmitted,
            enrollment_proof: None,
        },
    };
    let general = AudienceRecord {
        audience_id: general(network),
        members: vec![founder],
        bridged: Some(false),
        initial_name: Some("General".into()),
        archived: None,
        dm_nonce: None,
        original_members: None,
    };
    let channels = vec![general];
    let name = Some(request.name);
    Ok(create_initial_roster(
        network,
        founder,
        name,
        device,
        request.proof,
        channels,
    )?)
}
