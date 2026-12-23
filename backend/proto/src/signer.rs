//! What the signer of a roster does with the wish of a member. The service and
//! the local signer of the tests use the same functions, so they have the same
//! rules. `doc/design/membership.md` has the tables.

use crate::ids::{AudienceId, DeviceId, MemberId, X25519Public};
use crate::roster::{
    AudienceRecord, DeviceEnrollmentProof, DeviceKind, DeviceProvenance, DeviceRecord,
    MAX_NAME_BYTES, Role, RosterActor, RosterBody, RosterError, TypedRosterRequest,
    propose_requests,
};
use crate::wire::{self, SignedEnvelope, WireError};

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

#[derive(Debug, PartialEq, Eq)]
pub enum ChannelRefusal {
    Name,
    NotFound,
    /// This action already made a channel, which has this name now.
    Made(String),
    /// Somebody else was faster. This is the name now.
    Renamed(String),
}

#[derive(Debug, PartialEq, Eq)]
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

/// One line that can be seen, for people and channels.
pub fn good_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= MAX_NAME_BYTES && !name.contains(char::is_control)
}

/// People write "#" before a channel and "@" before a person, General is there
/// already, and "native-" begins the IDs that the app gives to channels.
pub fn good_channel_name(name: &str) -> bool {
    let bare = name.trim();
    let starts = |with: &str| {
        bare.get(..with.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(with))
    };
    good_name(name)
        && !bare.starts_with(['#', '@'])
        && !bare.eq_ignore_ascii_case("general")
        && !starts("native-")
}

/// The roster to sign for this wish, or nothing if it holds already. `body`
/// is the verified content of `saved`, the newest roster.
pub fn propose(
    saved: &SignedEnvelope,
    body: &RosterBody,
    actor: MemberId,
    wish: Wish,
) -> Result<Option<RosterBody>, Refusal> {
    // Also for a wish that holds already: a removed person learns nothing.
    if !body
        .members
        .iter()
        .any(|m| m.member_id == actor && m.active)
    {
        return Err(RosterError::UnauthorizedActor.into());
    }
    decide(saved, body, requests(body, actor, wish)?)
}

/// The same for a login: this device and, if they are new, its member, into
/// every channel. The person needs no right and nobody lends them one.
pub fn login(
    saved: &SignedEnvelope,
    body: &RosterBody,
    newcomer: Newcomer,
) -> Result<Option<RosterBody>, Refusal> {
    decide(saved, body, admit(body, newcomer))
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
    actor: MemberId,
    wish: Wish,
) -> Result<Vec<(RosterActor, TypedRosterRequest)>, Refusal> {
    use TypedRosterRequest::{AddDevice, AddMember};
    let by = |request| (RosterActor::Member(actor), request);
    let member = |id| body.members.iter().find(|m| m.member_id == id);
    Ok(match wish {
        Wish::Admit(newcomer) => {
            // The proof shows that the device agrees, not that its owner does.
            let founder = member(actor).is_some_and(|m| m.active && m.role == Role::Founder);
            if !founder && newcomer.member != actor {
                return Err(RosterError::UnauthorizedActor.into());
            }
            admit(body, newcomer)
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
                TypedRosterRequest::RemoveMember { .. }
                | TypedRosterRequest::SetRole { .. }
                | TypedRosterRequest::RevokeDevice { .. }
                | TypedRosterRequest::CreateChannel { .. }
                | TypedRosterRequest::UpdateChannel { .. }
                | TypedRosterRequest::SetChannelMembers { .. } => false,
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

fn admit(body: &RosterBody, newcomer: Newcomer) -> Vec<(RosterActor, TypedRosterRequest)> {
    let member = newcomer.member;
    let mut requests = Vec::new();
    // For a removed person this is refused.
    if !body
        .members
        .iter()
        .any(|m| m.member_id == member && m.active)
    {
        requests.push(TypedRosterRequest::AddMember {
            member_id: member,
            display_name: newcomer.name,
        });
    }
    requests.extend(into_channels(body, member));
    let device = DeviceRecord {
        device_id: newcomer.device,
        active: true,
        kind: DeviceKind::MemberDevice {
            member_id: member,
            enc_key: newcomer.key,
            provenance: DeviceProvenance::ServiceReadmitted,
            enrollment_proof: Some(newcomer.proof),
        },
    };
    if !body.devices.contains(&device) {
        requests.push(TypedRosterRequest::AddDevice {
            device,
            enrollment_proof: None,
        });
    }
    let by = |request| (RosterActor::Login(member), request);
    requests.into_iter().map(by).collect()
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
