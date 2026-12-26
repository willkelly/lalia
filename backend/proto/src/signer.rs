//! What the signer of a roster does with the wish of a member. The service and
//! the local signer of the tests use the same functions, so they have the same
//! rules. `doc/design/membership.md` has the tables.

use crate::ids::{AudienceId, DeviceId, MemberId, X25519Public};
use crate::mirror::{self, MAX_MIRRORED, mirrored_channel};
use crate::roster::{
    AudienceRecord, DeviceEnrollmentProof, DeviceKind, DeviceProvenance, DeviceRecord,
    MAX_CHANNEL_NAME_BYTES, MAX_NAME_BYTES, MemberRecord, Role, RosterActor, RosterBody,
    RosterError, TypedRosterRequest, propose_requests,
};
use crate::wire::{self, SignedEnvelope, WireError};
use minicbor::{Decode, Encode};

/// Asking for the same again finds it in the roster and signs nothing.
pub enum Wish {
    /// A login for this person, made on the device of the founder.
    Admit(Newcomer),
    /// Somebody who was removed, into every channel again.
    LetIn(MemberId),
    Channel(ChannelChange),
    Request(TypedRosterRequest),
}

pub struct Newcomer {
    pub member: MemberId,
    pub name: Option<String>,
    pub device: DeviceId,
    pub key: X25519Public,
    pub proof: DeviceEnrollmentProof,
}

#[derive(Debug, Clone)]
pub enum ChannelChange {
    /// The ID names this action. All active members are in the channel.
    Create {
        id: AudienceId,
        name: String,
    },
    /// `from` is the name that the person saw.
    Rename {
        id: AudienceId,
        from: String,
        to: String,
    },
    Archive {
        id: AudienceId,
        archived: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelRefusal {
    Name,
    NotFound,
    /// Everybody who joins begins there, so it cannot be archived.
    General,
    /// This action already made a channel, which has this name now.
    Made(String),
    /// Somebody else was faster. This is the name now.
    Renamed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Channel(ChannelRefusal),
    Rejected(RosterError),
    Wire(WireError),
}

impl From<ChannelRefusal> for Refusal {
    fn from(reason: ChannelRefusal) -> Self {
        Self::Channel(reason)
    }
}

impl From<RosterError> for Refusal {
    fn from(error: RosterError) -> Self {
        Self::Rejected(error)
    }
}

impl From<WireError> for Refusal {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

/// One line that can be seen.
pub fn good_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= MAX_NAME_BYTES && !name.contains(char::is_control)
}

/// Also nothing that shows it in another order than it is written. Any other
/// name is fine: a channel is found by its ID, and two may have the same name.
pub fn good_channel_name(name: &str) -> bool {
    let turns = |c| matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    !name.trim().is_empty()
        && name.len() <= MAX_CHANNEL_NAME_BYTES
        && !name.contains(|c: char| c.is_control() || turns(c))
}

/// The roster to sign for this wish, or nothing if it holds already. `body`
/// is the verified content of `saved`, the newest roster.
pub fn propose(
    saved: &SignedEnvelope,
    body: &RosterBody,
    actor: DeviceId,
    wish: Wish,
) -> Result<Option<RosterBody>, Refusal> {
    decide(saved, body, requests(body, actor, wish)?)
}

/// The same for a login: this device and, if they are new, its member, into
/// every channel. The person needs no right and nobody lends them one.
pub fn login(
    saved: &SignedEnvelope,
    body: &RosterBody,
    newcomer: Newcomer,
) -> Result<Option<RosterBody>, Refusal> {
    decide(saved, body, admit(body, newcomer)?)
}

/// The holder of the service's key removes a lost device of the founder.
pub fn founder_lost(
    saved: &SignedEnvelope,
    body: &RosterBody,
    device: DeviceId,
) -> Result<Option<RosterBody>, Refusal> {
    let request = TypedRosterRequest::RevokeDevice { device_id: device };
    decide(saved, body, vec![(key_holder(body)?, request)])
}

fn key_holder(body: &RosterBody) -> Result<RosterActor, RosterError> {
    let is_founder = |m: &&MemberRecord| m.role == Role::Founder;
    let founder = body.members.iter().find(is_founder);
    let member_id = founder.ok_or(RosterError::NoActiveFounder)?.member_id;
    Ok(RosterActor::FounderLoginRecovery { member_id })
}

/// The holder of the service's key lets a bridge in.
pub fn let_bridge_in(
    saved: &SignedEnvelope,
    body: &RosterBody,
    device_id: DeviceId,
    enc_key: X25519Public,
) -> Result<Option<RosterBody>, Refusal> {
    let device = DeviceRecord {
        device_id,
        active: true,
        kind: DeviceKind::BridgeDevice { enc_key },
    };
    if body.devices.contains(&device) {
        return Ok(None);
    }
    let request = TypedRosterRequest::AddDevice {
        device,
        enrollment_proof: None,
    };
    decide(saved, body, vec![(key_holder(body)?, request)])
}

/// What a bridge wants a channel to be called.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Mirror {
    #[n(0)]
    pub discord: u64,
    /// The name in Lalia that this one replaces. Without it the channel is only
    /// made.
    #[n(1)]
    pub from: Option<String>,
    #[n(2)]
    pub to: String,
}

/// Every wish that holds on this roster. The others are left out: somebody
/// gave another name, or there is no room. The roster that comes back says it.
pub fn mirror(
    saved: &SignedEnvelope,
    body: &RosterBody,
    bridge: DeviceId,
    wishes: Vec<Mirror>,
) -> Result<Option<RosterBody>, Refusal> {
    let mut next = body.clone();
    let mut requests = Vec::new();
    // Each one costs work, and more can never be there.
    for Mirror { discord, from, to } in wishes.into_iter().take(MAX_MIRRORED) {
        let id = mirrored_channel(body.network_id, discord);
        let there = next.audiences.iter().find(|a| a.audience_id == id);
        let holds = there.is_none_or(|a| from.is_some() && a.initial_name == from);
        if !holds || !good_channel_name(&to) {
            continue;
        }
        let mut tried = next.clone();
        if mirror::mirror(&mut tried, bridge, discord, to.clone()).is_err() {
            continue;
        }
        next = tried;
        let request = TypedRosterRequest::Mirror { discord, name: to };
        requests.push((RosterActor::Device(bridge), request));
    }
    decide(saved, body, requests)
}

fn decide(
    saved: &SignedEnvelope,
    body: &RosterBody,
    requests: Vec<(RosterActor, TypedRosterRequest)>,
) -> Result<Option<RosterBody>, Refusal> {
    let next = match propose_requests(body, requests) {
        Err(RosterError::NoOpChange) => return Ok(None),
        next => next?,
    };
    // A newer writer may have added fields. Forward the original freely,
    // but never sign a mutation that would silently discard those fields.
    if wire::encode(body)? != saved.payload.as_slice()
        || wire::encode(&**saved)? != saved.as_bytes()
    {
        return Err(RosterError::UnknownVariant.into());
    }
    Ok(Some(next))
}

/// What is still to be done for this wish, by whom.
pub fn requests(
    body: &RosterBody,
    actor: DeviceId,
    wish: Wish,
) -> Result<Vec<(RosterActor, TypedRosterRequest)>, Refusal> {
    use TypedRosterRequest::{AddDevice, AddMember, ApproveDevice};
    // Also for a wish that holds already: a removed person learns nothing.
    let (person, confirmed) = body
        .principal(actor)
        .ok_or(RosterError::UnauthorizedActor)?;
    let by = |request| (RosterActor::Device(actor), request);
    let member = |id| body.members.iter().find(|m| m.member_id == id);
    Ok(match wish {
        Wish::Admit(newcomer) => {
            // The proof shows that the device agrees, not that its owner does.
            let founder = confirmed && person.role == Role::Founder;
            if !founder && newcomer.member != person.member_id {
                return Err(RosterError::UnauthorizedActor.into());
            }
            admit(body, newcomer)?
        }
        Wish::LetIn(id) => {
            let known = member(id).ok_or(RosterError::UnknownMember(id))?;
            if known.active {
                return Ok(Vec::new());
            }
            let add = AddMember {
                member_id: id,
                display_name: None,
            };
            [add]
                .into_iter()
                .chain(into_channels(body, id))
                .map(by)
                .collect()
        }
        Wish::Channel(change) => channel(body, change)?.into_iter().map(by).collect(),
        Wish::Request(mut request) => {
            // The proof may come beside the record. Compare what is stored.
            if let AddDevice {
                device,
                enrollment_proof,
            } = &mut request
                && let DeviceKind::MemberDevice {
                    enrollment_proof: stored,
                    ..
                } = &mut device.kind
                && let Some(proof) = enrollment_proof.take()
            {
                *stored = Some(proof);
            }
            let holds = match &request {
                AddDevice { device, .. } => body.devices.contains(device),
                AddMember {
                    member_id,
                    display_name,
                } => body.members.iter().any(|m| {
                    m.active && m.member_id == *member_id && &m.display_name == display_name
                }),
                // The first approval stays, and a first device needs none.
                ApproveDevice { device_id, .. } => body
                    .principal(*device_id)
                    .is_some_and(|(_, confirmed)| confirmed),
                TypedRosterRequest::RemoveMember { .. }
                | TypedRosterRequest::SetRole { .. }
                | TypedRosterRequest::RevokeDevice { .. }
                | TypedRosterRequest::CreateChannel { .. }
                | TypedRosterRequest::UpdateChannel { .. }
                | TypedRosterRequest::SetChannelMembers { .. }
                | TypedRosterRequest::Mirror { .. } => false,
            };
            (!holds).then(|| by(request)).into_iter().collect()
        }
    })
}

fn into_channels(body: &RosterBody, member: MemberId) -> impl Iterator<Item = TypedRosterRequest> {
    let missing =
        move |a: &&AudienceRecord| a.audience_id.is_channel_id() && !a.members.contains(&member);
    body.audiences.iter().filter(missing).map(move |channel| {
        TypedRosterRequest::SetChannelMembers {
            audience_id: channel.audience_id,
            members: channel.members.iter().copied().chain([member]).collect(),
        }
    })
}

fn admit(
    body: &RosterBody,
    newcomer: Newcomer,
) -> Result<Vec<(RosterActor, TypedRosterRequest)>, RosterError> {
    let member = newcomer.member;
    let by = |request| (RosterActor::Login(member), request);
    let person = body.members.iter().find(|m| m.member_id == member);
    let mut requests = Vec::new();
    if !person.is_some_and(|m| m.active) {
        requests.push(by(TypedRosterRequest::AddMember {
            member_id: member,
            display_name: newcomer.name,
        }));
        if person.is_some() {
            // This is refused to somebody who was removed. They learn no more.
            return Ok(requests);
        }
    }
    requests.extend(into_channels(body, member).map(by));
    let id = newcomer.device;
    let provenance = match body.devices.iter().find(|d| d.device_id == id) {
        None => DeviceProvenance::ServiceReadmitted,
        Some(listed) if !listed.active => {
            return Err(RosterError::RevokedDeviceReactivated(id));
        }
        // It may have been approved since.
        Some(listed) => match &listed.kind {
            DeviceKind::MemberDevice {
                member_id,
                provenance,
                ..
            } if *member_id == member => provenance.clone(),
            DeviceKind::MemberDevice { .. }
            | DeviceKind::Fido2Reader { .. }
            | DeviceKind::BridgeDevice { .. }
            | DeviceKind::BlindPeer
            | DeviceKind::Unknown(_) => return Err(RosterError::DuplicateDevice(id)),
        },
    };
    let device = DeviceRecord {
        device_id: id,
        active: true,
        kind: DeviceKind::MemberDevice {
            member_id: member,
            enc_key: newcomer.key,
            provenance,
            enrollment_proof: Some(newcomer.proof),
        },
    };
    if !body.devices.contains(&device) {
        requests.push(by(TypedRosterRequest::AddDevice {
            device,
            enrollment_proof: None,
        }));
    }
    Ok(requests)
}

fn channel(
    body: &RosterBody,
    change: ChannelChange,
) -> Result<Option<TypedRosterRequest>, ChannelRefusal> {
    let find = |id: AudienceId| {
        body.audiences
            .iter()
            .find(|a| a.audience_id == id && id.is_channel_id())
    };
    let named = |a: &AudienceRecord| a.initial_name.clone().unwrap_or_default();
    let check = |name: &str| {
        good_channel_name(name)
            .then_some(())
            .ok_or(ChannelRefusal::Name)
    };
    let update = |id, initial_name, archived| TypedRosterRequest::UpdateChannel {
        audience_id: id,
        initial_name,
        archived,
        bridged: None,
    };
    Ok(match change {
        ChannelChange::Create { id, name } => {
            check(&name)?;
            match find(id).map(named) {
                Some(now) if now == name => None,
                Some(now) => return Err(ChannelRefusal::Made(now)),
                None => Some(TypedRosterRequest::CreateChannel {
                    audience_id: id,
                    initial_name: Some(name),
                    members: body
                        .members
                        .iter()
                        .filter(|m| m.active)
                        .map(|m| m.member_id)
                        .collect(),
                    bridged: false,
                }),
            }
        }
        ChannelChange::Rename { id, from, to } => {
            check(&to)?;
            let now = find(id).map(named).ok_or(ChannelRefusal::NotFound)?;
            if now != to && now != from {
                return Err(ChannelRefusal::Renamed(now));
            }
            (now != to).then(|| update(id, Some(to), None))
        }
        ChannelChange::Archive { id, archived } => {
            let channel = find(id).ok_or(ChannelRefusal::NotFound)?;
            (channel.is_archived() != archived).then(|| update(id, None, Some(archived)))
        }
    })
}
