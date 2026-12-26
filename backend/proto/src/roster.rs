//! Doc 0 & Doc 1 numbered `auth.wilk.dev`-signed roster state machine (`D1`).
//!
//! Pure function of the newest validly signed `RosterBody`:
//! - `RosterState` carries ZERO path-dependent client history (`pinned_devices`,
//!   `pinned_audience_kind`, `dm_allowed_members`, or client-only `revoked_devices`), so two
//!   honest clients at the same signed roster version ALWAYS compute the exact same state,
//!   regardless of intermediate versions skipped or restarts (`D1` / `p5`).
//! - Individual malformed records (duplicate IDs, orphan devices with unknown member, low-order
//!   X25519 `enc_key`, squatted 1:1 DM IDs, non-canonical `Personal` IDs) are skipped statelessly
//!   with `Warning` / `AudienceRejected` effects without ever rejecting the whole roster or
//!   blocking revocations.
//! - A reactivated device emits `RosterEffect::Warning`. Clients still apply the newest
//!   signed snapshot so they never split.
//! - Signer-side cross-version invariants live in `propose(current, next)`.

use std::collections::{BTreeMap, BTreeSet};

use curve25519_dalek::MontgomeryPoint;
use ed25519_dalek::SigningKey;
use minicbor::bytes::ByteArray;
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::ids::{AudienceId, DeviceId, MemberId, NetworkId, X25519Public};
use crate::wire::{SignedEnvelope, WireError, encode, sign_domain, verify_domain};

pub const DOMAIN_ROSTER: &str = "lalia/roster/v1";
pub const DOMAIN_PRINCIPAL_APPROVE: &str = "lalia/principal-approve/v1";
pub const DOMAIN_DEVICE_ENROLL: &str = "lalia/device-enroll/v1";

pub const MAX_NAME_BYTES: usize = 128;
/// The 100 characters that a channel may have on Discord.
pub const MAX_CHANNEL_NAME_BYTES: usize = 400;
pub const MAX_MEMBERS: usize = 10_000;
pub const MAX_DEVICES: usize = 50_000;
pub const MAX_AUDIENCES: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Founder,
    Admin,
    Member,
    /// D-2: Forward-compatible unknown future role (`>= 3`). Grants zero admin/founder rights
    /// while allowing the rest of the signed roster (including revocations!) to apply.
    Unknown(u32),
}

impl<C> Encode<C> for Role {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        _ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        let tag = match *self {
            Role::Founder => 0,
            Role::Admin => 1,
            Role::Member => 2,
            Role::Unknown(n) => n,
        };
        e.u32(tag)?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for Role {
    fn decode(d: &mut Decoder<'b>, _ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        Ok(match d.u32()? {
            0 => Role::Founder,
            1 => Role::Admin,
            2 => Role::Member,
            other => Role::Unknown(other),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AudienceKind {
    Channel,
    Dm,
    /// Distinct single-owner personal replica (e.g. encrypted read/mute/dim prefs) whose sole
    /// owner may never expand or change (H4: never conflated with a 1-member Channel!).
    Personal,
    /// Q3: Forward-compatible unknown future audience kind (`>= 3`). Grants neither read nor
    /// author access while allowing the rest of the signed roster (including revocations!) to apply.
    Unknown(u32),
}

impl AudienceKind {
    /// The chat list includes every audience with a conversation screen.
    pub fn chat_screen(self) -> Option<&'static str> {
        match self {
            Self::Channel => Some("channel"),
            Self::Dm => Some("dm"),
            Self::Personal | Self::Unknown(_) => None,
        }
    }
}

impl<C> Encode<C> for AudienceKind {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        _ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        let tag = match *self {
            AudienceKind::Channel => 0,
            AudienceKind::Dm => 1,
            AudienceKind::Personal => 2,
            AudienceKind::Unknown(n) => n,
        };
        e.u32(tag)?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for AudienceKind {
    fn decode(d: &mut Decoder<'b>, _ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        Ok(match d.u32()? {
            0 => AudienceKind::Channel,
            1 => AudienceKind::Dm,
            2 => AudienceKind::Personal,
            other => AudienceKind::Unknown(other),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceLifecycle {
    New,
    Active,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct MemberRecord {
    #[n(0)]
    pub member_id: MemberId,
    #[n(1)]
    pub role: Role,
    #[n(2)]
    pub active: bool,
    /// Optional additive display name signed by `auth.wilk.dev` (omitted in older rosters -> `None`).
    #[n(3)]
    pub display_name: Option<String>,
    /// Every device that nobody had to confirm, in the order in which they
    /// became the first. They stay after their removal, as the roots of the
    /// approvals and also when the person is let in again. Rosters from before
    /// leave it out: nothing is approved there.
    #[n(4)]
    #[cbor(skip_if = "Vec::is_empty")]
    pub first: Vec<DeviceId>,
}

/// Cryptographic proof of how a device joined a member's account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceProvenance {
    /// Admitted/re-admitted via `auth.wilk.dev` without an existing sibling device signature.
    ServiceReadmitted,
    /// Approved by an existing active `MemberDevice` belonging to the same member.
    PrincipalApproved {
        approver: DeviceId,
        signature: ByteArray<64>,
    },
    /// Forward-compatible unknown future provenance (`>= 2`). Treated conservatively as
    /// `ServiceReadmitted` by clients while allowing the rest of the signed roster to apply.
    Unknown(u32),
}

impl<C> Encode<C> for DeviceProvenance {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.array(2)?;
        match self {
            DeviceProvenance::ServiceReadmitted => {
                e.u32(0)?.array(0)?;
            }
            DeviceProvenance::PrincipalApproved {
                approver,
                signature,
            } => {
                e.u32(1)?.array(2)?;
                approver.encode(e, ctx)?;
                signature.encode(e, ctx)?;
            }
            DeviceProvenance::Unknown(tag) => {
                e.u32(*tag)?.array(0)?;
            }
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for DeviceProvenance {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let outer = d.array()?;
        let tag = d.u32()?;
        let out = match tag {
            0 => {
                d.skip()?;
                DeviceProvenance::ServiceReadmitted
            }
            1 => {
                let len = d.array()?;
                let approver = DeviceId::decode(d, ctx)?;
                let signature = ByteArray::<64>::decode(d, ctx)?;
                if let Some(n) = len {
                    for _ in 2..n {
                        d.skip()?;
                    }
                } else {
                    while d.datatype()? != minicbor::data::Type::Break {
                        d.skip()?;
                    }
                    d.skip()?;
                }
                DeviceProvenance::PrincipalApproved {
                    approver,
                    signature,
                }
            }
            other => {
                d.skip()?;
                DeviceProvenance::Unknown(other)
            }
        };
        if let Some(n) = outer {
            for _ in 2..n {
                d.skip()?;
            }
        } else {
            while d.datatype()? != minicbor::data::Type::Break {
                d.skip()?;
            }
            d.skip()?;
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceKind {
    MemberDevice {
        member_id: MemberId,
        enc_key: X25519Public,
        provenance: DeviceProvenance,
        /// Device-signed Ed25519 proof binding `(network_id, member_id, device_id, enc_key)`.
        /// Verified on every client so a compromised service can never swap `enc_key` or move
        /// a device to another member.
        enrollment_proof: Option<DeviceEnrollmentProof>,
    },
    /// Doc 4 FIDO2/YubiKey reader key registered as a reader-only device entry.
    /// (Slot 3 `uv_required` was retired — CTAP 2.1 UV + PIN is always required.)
    Fido2Reader {
        member_id: MemberId,
        enc_key: X25519Public,
        provenance: DeviceProvenance,
    },
    /// Doc 11 Discord bridge device. Scoped dynamically by `AudienceRecord.bridged` on channels.
    BridgeDevice { enc_key: X25519Public },
    /// Opt-in blind always-on storage peer: stores ciphertext + sealed key wraps only.
    BlindPeer,
    /// Forward-compatible unknown future device kind (`>= 4`). Grants zero read/author/key
    /// rights while allowing the rest of the signed roster (including revocations!) to apply.
    Unknown(u32),
}

impl<C> Encode<C> for DeviceKind {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.array(2)?;
        match self {
            DeviceKind::MemberDevice {
                member_id,
                enc_key,
                provenance,
                enrollment_proof,
            } => {
                e.u32(0)?.array(4)?;
                member_id.encode(e, ctx)?;
                enc_key.encode(e, ctx)?;
                provenance.encode(e, ctx)?;
                enrollment_proof.encode(e, ctx)?;
            }
            DeviceKind::Fido2Reader {
                member_id,
                enc_key,
                provenance,
            } => {
                e.u32(1)?.array(3)?;
                member_id.encode(e, ctx)?;
                enc_key.encode(e, ctx)?;
                provenance.encode(e, ctx)?;
            }
            DeviceKind::BridgeDevice { enc_key } => {
                e.u32(2)?.array(1)?;
                enc_key.encode(e, ctx)?;
            }
            DeviceKind::BlindPeer => {
                e.u32(3)?.array(0)?;
            }
            DeviceKind::Unknown(tag) => {
                e.u32(*tag)?.array(0)?;
            }
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for DeviceKind {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let outer = d.array()?;
        let tag = d.u32()?;
        let out = match tag {
            0 | 1 => {
                let len = d.array()?;
                let member_id = MemberId::decode(d, ctx)?;
                let enc_key = X25519Public::decode(d, ctx)?;
                let provenance = DeviceProvenance::decode(d, ctx)?;
                let mut consumed = 3usize;
                let enrollment_proof = if tag == 0 {
                    match len {
                        Some(n) if n >= 4 => {
                            consumed = 4;
                            Option::<DeviceEnrollmentProof>::decode(d, ctx)?
                        }
                        Some(_) => None,
                        None => {
                            if d.datatype()? != minicbor::data::Type::Break {
                                Option::<DeviceEnrollmentProof>::decode(d, ctx)?
                            } else {
                                None
                            }
                        }
                    }
                } else {
                    None
                };
                if let Some(n) = len {
                    for _ in consumed..n as usize {
                        d.skip()?;
                    }
                } else {
                    while d.datatype()? != minicbor::data::Type::Break {
                        d.skip()?;
                    }
                    d.skip()?;
                }
                if tag == 0 {
                    DeviceKind::MemberDevice {
                        member_id,
                        enc_key,
                        provenance,
                        enrollment_proof,
                    }
                } else {
                    DeviceKind::Fido2Reader {
                        member_id,
                        enc_key,
                        provenance,
                    }
                }
            }
            2 => {
                let len = d.array()?;
                let enc_key = X25519Public::decode(d, ctx)?;
                if let Some(n) = len {
                    for _ in 1..n {
                        d.skip()?;
                    }
                } else {
                    while d.datatype()? != minicbor::data::Type::Break {
                        d.skip()?;
                    }
                    d.skip()?;
                }
                DeviceKind::BridgeDevice { enc_key }
            }
            3 => {
                d.skip()?;
                DeviceKind::BlindPeer
            }
            other => {
                d.skip()?;
                DeviceKind::Unknown(other)
            }
        };
        if let Some(n) = outer {
            for _ in 2..n {
                d.skip()?;
            }
        } else {
            while d.datatype()? != minicbor::data::Type::Break {
                d.skip()?;
            }
            d.skip()?;
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct DeviceRecord {
    #[n(0)]
    pub device_id: DeviceId,
    #[n(1)]
    pub kind: DeviceKind,
    #[n(2)]
    pub active: bool,
}

/// Determine the `AudienceKind` directly from the leading byte of `audience_id`.
pub fn audience_kind_of(audience_id: AudienceId) -> AudienceKind {
    match audience_id.kind_byte() {
        crate::ids::AUDIENCE_TAG_CHANNEL => AudienceKind::Channel,
        crate::ids::AUDIENCE_TAG_DIRECT_DM | crate::ids::AUDIENCE_TAG_GROUP_DM => AudienceKind::Dm,
        crate::ids::AUDIENCE_TAG_PERSONAL => AudienceKind::Personal,
        other => AudienceKind::Unknown(u32::from(other)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AudienceRecord {
    #[n(0)]
    pub audience_id: AudienceId,
    // Key `#[n(1)]` (`kind`) was retired: kind is read strictly from `audience_id`'s leading byte.
    #[n(2)]
    pub members: Vec<MemberId>,
    /// Optional additive field (Doc 11): omitted in older records -> `false`.
    /// Ignored for DMs (bridges never read or author DMs).
    #[n(3)]
    pub bridged: Option<bool>,
    /// Optional additive field (Doc 3): signed channel name (also updated on rename via roster).
    /// (Key `#[n(4)]` was retired and must never be reused.)
    #[n(5)]
    pub initial_name: Option<String>,
    // Field numbers 6 (namespace) and 7 (commitment) are retired.
    /// Optional additive field (Doc 3): whether the channel is archived.
    #[n(8)]
    pub archived: Option<bool>,
    /// Group DM creation nonce committed inside `audience_id`.
    #[n(9)]
    pub dm_nonce: Option<ByteArray<32>>,
    /// Group DM original member set committed inside `audience_id`; current `members` must be
    /// a subset of `original_members`.
    #[n(10)]
    pub original_members: Option<Vec<MemberId>>,
}

/// Returns `true` iff `key` is a low-order X25519 point (all-zero DH output under any scalar).
pub fn is_low_order_x25519(key: X25519Public) -> bool {
    let probe_scalar = [9u8; 32];
    MontgomeryPoint(*key.as_bytes())
        .mul_clamped(probe_scalar)
        .to_bytes()
        .iter()
        .all(|&b| b == 0)
}

impl AudienceRecord {
    pub fn kind(&self) -> AudienceKind {
        audience_kind_of(self.audience_id)
    }

    pub fn is_bridged(&self) -> bool {
        self.bridged.unwrap_or(false)
    }

    pub fn is_archived(&self) -> bool {
        self.archived.unwrap_or(false)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RosterBody {
    #[n(0)]
    pub network_id: NetworkId,
    #[n(1)]
    pub version: u64,
    #[n(2)]
    pub members: Vec<MemberRecord>,
    #[n(3)]
    pub devices: Vec<DeviceRecord>,
    #[n(4)]
    pub audiences: Vec<AudienceRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct PrincipalApprovalPayload {
    #[n(0)]
    network_id: NetworkId,
    #[n(1)]
    member_id: MemberId,
    #[n(2)]
    new_device_id: DeviceId,
    #[n(3)]
    enc_key: X25519Public,
}

pub fn sign_principal_approval(
    approver_key: &SigningKey,
    network_id: NetworkId,
    member_id: MemberId,
    new_device_id: DeviceId,
    enc_key: X25519Public,
) -> Result<DeviceProvenance, WireError> {
    let payload = encode(&PrincipalApprovalPayload {
        network_id,
        member_id,
        new_device_id,
        enc_key,
    })?;
    let sig = sign_domain(approver_key, DOMAIN_PRINCIPAL_APPROVE, &payload);
    Ok(DeviceProvenance::PrincipalApproved {
        approver: DeviceId::from_bytes(approver_key.verifying_key().to_bytes()),
        signature: ByteArray::from(sig),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct DeviceEnrollPayload {
    #[n(0)]
    network_id: NetworkId,
    #[n(1)]
    member_id: MemberId,
    #[n(2)]
    device_id: DeviceId,
    #[n(3)]
    enc_key: X25519Public,
    #[n(4)]
    approver: Option<DeviceId>,
}

/// Self-signed proof binding a newly admitted device's identity, member, encryption key, and
/// claimed approver (None for ServiceReadmitted, Some(approver) for PrincipalApproved).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct DeviceEnrollmentProof {
    #[n(0)]
    pub signature: ByteArray<64>,
}

pub fn sign_device_enrollment(
    device_key: &SigningKey,
    network_id: NetworkId,
    member_id: MemberId,
    enc_key: X25519Public,
) -> Result<DeviceEnrollmentProof, WireError> {
    sign_device_enrollment_with_approver(device_key, network_id, member_id, enc_key, None)
}

pub fn sign_device_enrollment_with_approver(
    device_key: &SigningKey,
    network_id: NetworkId,
    member_id: MemberId,
    enc_key: X25519Public,
    approver: Option<DeviceId>,
) -> Result<DeviceEnrollmentProof, WireError> {
    let device_id = DeviceId::from_bytes(device_key.verifying_key().to_bytes());
    let payload = encode(&DeviceEnrollPayload {
        network_id,
        member_id,
        device_id,
        enc_key,
        approver,
    })?;
    let sig = sign_domain(device_key, DOMAIN_DEVICE_ENROLL, &payload);
    Ok(DeviceEnrollmentProof {
        signature: ByteArray::from(sig),
    })
}

pub fn sign_roster(
    service_key: &SigningKey,
    body: &RosterBody,
) -> Result<SignedEnvelope, WireError> {
    SignedEnvelope::sign(service_key, DOMAIN_ROSTER, body)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RosterError {
    Wire(WireError),
    WrongSigner,
    WrongNetwork,
    ZeroVersion,
    VersionOverflow,
    NoOpChange,
    LimitExceeded,
    UnauthorizedActor,
    NoActiveFounder,
    UnknownVariant,
    InvalidEnrollmentProof(DeviceId),
    MemberDropped(MemberId),
    DeviceDropped(DeviceId),
    AudienceDropped(AudienceId),
    InactiveMemberActiveDevice(DeviceId),
    InvalidDmAudience(AudienceId),
    ConflictingVersion {
        version: u64,
    },
    DuplicateMember(MemberId),
    DuplicateDevice(DeviceId),
    DuplicateAudience(AudienceId),
    UnknownMember(MemberId),
    /// There is no channel with this ID.
    UnknownAudience(AudienceId),
    InvalidEncKey(DeviceId),
    InvalidPrincipalApproval(DeviceId),
    RevokedDeviceReactivated(DeviceId),
    DeviceRecordChanged(DeviceId),
    AudienceKindChanged(AudienceId),
    DmAudienceExpanded(AudienceId),
    DirectDmIdSquatted(AudienceId),
    DirectDmCannotBeLeft(AudienceId),
    /// A device that came by login has no rights over others.
    UnconfirmedDevice,
    /// An admin always has a confirmed device.
    NoConfirmedDevice(MemberId),
    /// The roster lists a bridge, active or removed. A new one does not know
    /// yet what that one wrote.
    BridgeBefore,
    InvalidPersonalAudience(AudienceId),
}

impl From<WireError> for RosterError {
    fn from(err: WireError) -> Self {
        Self::Wire(err)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RosterIgnoreReason {
    OlderOrEqualVersion { current: u64, incoming: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RosterEvent {
    IncomingRoster(SignedEnvelope),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RosterEffect {
    Applied {
        version: u64,
        added_readers: BTreeMap<AudienceId, BTreeSet<DeviceId>>,
        removed_readers: BTreeMap<AudienceId, BTreeSet<DeviceId>>,
        revoked_devices: BTreeSet<DeviceId>,
    },
    /// Non-fatal per-audience stateless rejection (D1): the malformed audience record was skipped
    /// while the rest of the signed roster still applied.
    AudienceRejected {
        audience_id: AudienceId,
        reason: RosterError,
    },
    /// Non-fatal warning for a skipped malformed member/device record or cross-version anomaly
    /// (D1: clients still apply the newest signed snapshot so all clients agree).
    Warning(RosterError),
    Ignored(RosterIgnoreReason),
    Rejected(RosterError),
}

/// D-3: Authenticated caller invoking `propose_request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterActor {
    Member(MemberId),
    /// A device of an active member, with their rights once it is confirmed.
    Device(DeviceId),
    /// The holder of the service's key. Can add and remove the founder's own devices.
    FounderLoginRecovery {
        member_id: MemberId,
    },
    /// A login for this member. It brings in the member and their device, and
    /// changes nobody else. A removed member stays removed.
    Login(MemberId),
}

/// D-3: Typed actor-authorized roster mutation request validated by `propose_request`.
#[allow(
    clippy::large_enum_variant,
    reason = "made one at a time for a change of the roster"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypedRosterRequest {
    AddMember {
        member_id: MemberId,
        display_name: Option<String>,
    },
    RemoveMember {
        member_id: MemberId,
    },
    SetRole {
        member_id: MemberId,
        role: Role,
    },
    AddDevice {
        device: DeviceRecord,
        enrollment_proof: Option<DeviceEnrollmentProof>,
    },
    RevokeDevice {
        device_id: DeviceId,
    },
    /// The signature of `sign_principal_approval` by the device that asks.
    ApproveDevice {
        device_id: DeviceId,
        signature: ByteArray<64>,
    },
    CreateChannel {
        audience_id: AudienceId,
        initial_name: Option<String>,
        members: Vec<MemberId>,
        bridged: bool,
    },
    UpdateChannel {
        audience_id: AudienceId,
        initial_name: Option<String>,
        archived: Option<bool>,
        bridged: Option<bool>,
    },
    SetChannelMembers {
        audience_id: AudienceId,
        members: Vec<MemberId>,
    },
    /// Only by a bridge: make the channel of this Discord channel, or give it
    /// another name.
    Mirror {
        discord: u64,
        name: String,
    },
}

/// What two people compare to know that they mean the same device: 60 bits,
/// so that nobody finds a key with the same code by trying.
pub fn device_code(device: DeviceId) -> String {
    const LETTERS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let hash = blake3::derive_key("lalia/device-code/v1", device.as_bytes());
    let bits = hash[..8].iter().fold(0, |n, &b| n << 8 | u64::from(b));
    let letter = |i: u32| char::from(LETTERS[(bits >> (59 - 5 * i)) as usize & 31]);
    let group = |g: u32| (4 * g..4 * g + 4).map(letter).collect::<String>();
    [group(0), group(1), group(2)].join("-")
}

fn owner_of(device: &DeviceRecord) -> Option<MemberId> {
    if let DeviceKind::MemberDevice { member_id, .. } = device.kind {
        Some(member_id)
    } else {
        None
    }
}

fn owned_by(device: &DeviceRecord, member: MemberId) -> bool {
    owner_of(device) == Some(member)
}

/// The devices of a person that nobody had to confirm, removed or not, oldest
/// first. Every approval has to come from one of them. Without any, as in
/// rosters from before the list, nothing is approved.
fn first_of<'a>(
    person: &MemberRecord,
    devices: impl Iterator<Item = &'a DeviceRecord> + Clone,
) -> Vec<DeviceId> {
    let first = person.first.iter().copied();
    first
        .filter(|id| {
            let mut listed = devices.clone();
            listed.any(|d| d.device_id == *id && owned_by(d, person.member_id))
        })
        .collect()
}

impl DeviceRecord {
    /// A confirmed device of the person has approved this one.
    pub fn is_approved(&self) -> bool {
        matches!(
            self.kind,
            DeviceKind::MemberDevice {
                provenance: DeviceProvenance::PrincipalApproved { .. },
                ..
            }
        )
    }
}

impl RosterBody {
    fn first_devices(&self, person: &MemberRecord) -> Vec<DeviceId> {
        first_of(person, self.devices.iter())
    }

    /// The active person of an active device, and whether it is confirmed:
    /// their first one, or approved by a confirmed one.
    pub(crate) fn principal(&self, id: DeviceId) -> Option<(&MemberRecord, bool)> {
        let device = self.devices.iter().find(|d| d.device_id == id)?;
        let owner = |m: &&MemberRecord| m.active && owned_by(device, m.member_id);
        let person = self.members.iter().find(owner)?;
        let first = self.first_devices(person);
        let confirmed = first.contains(&id) || !first.is_empty() && device.is_approved();
        device.active.then_some((person, confirmed))
    }

    fn has_confirmed(&self, member: MemberId) -> bool {
        let own = |d: &&DeviceRecord| owned_by(d, member);
        let confirmed = |d: &DeviceRecord| self.principal(d.device_id).is_some_and(|(_, yes)| yes);
        self.devices.iter().filter(own).any(confirmed)
    }

    /// After a device of this person came or went. An admin without a
    /// confirmed one goes on as a member, before a login becomes the first:
    /// whoever gets into their Discord account must not become an admin.
    /// Nobody takes the role from the founder.
    fn devices_changed(&mut self, member: MemberId) {
        if !self.has_confirmed(member)
            && let Some(person) = self.members.iter_mut().find(|m| m.member_id == member)
            && person.active
            && person.role == Role::Admin
        {
            person.role = Role::Member;
        }
        self.follow_first(member);
    }

    /// The only device of a person becomes the first, if nobody approved it.
    fn follow_first(&mut self, member: MemberId) {
        let own = self.devices.iter();
        let mut own = own.filter(|d| d.active && owned_by(d, member));
        let (Some(only), None) = (own.next(), own.next()) else {
            return;
        };
        if !only.is_approved()
            && let Some(person) = self.members.iter_mut().find(|m| m.member_id == member)
            && !person.first.contains(&only.device_id)
        {
            person.first.push(only.device_id);
        }
    }
}

/// Whether every member of a channel may give it a new name, or only the
/// founder and the admins.
const MEMBERS_RENAME: bool = true;

/// The one change that a listed device may go through: it came by login and
/// is approved now, all else equal.
fn newly_approved(before: &DeviceKind, after: &DeviceKind) -> bool {
    let (
        DeviceKind::MemberDevice {
            provenance: DeviceProvenance::ServiceReadmitted,
            ..
        },
        DeviceKind::MemberDevice {
            member_id,
            enc_key,
            provenance: DeviceProvenance::PrincipalApproved { .. },
            enrollment_proof,
        },
    ) = (before, after)
    else {
        return false;
    };
    *before
        == DeviceKind::MemberDevice {
            member_id: *member_id,
            enc_key: *enc_key,
            provenance: DeviceProvenance::ServiceReadmitted,
            enrollment_proof: enrollment_proof.clone(),
        }
}

/// Whether this approval fits: signed for this device by a listed one of the
/// same person. The step that writes a roster and the state that reads one
/// both ask here. Neither asks here whether the approver is active: an
/// approval is checked for that once, when it enters, by whoever writes the
/// roster. It stays when the approver goes, so a state that asked again would
/// lose every device whose approver was removed since.
fn verify_principal_approval_against(
    network_id: NetworkId,
    devices: &BTreeMap<DeviceId, &DeviceRecord>,
    dev_id: DeviceId,
    member_id: MemberId,
    enc_key: X25519Public,
    provenance: &DeviceProvenance,
) -> bool {
    match provenance {
        DeviceProvenance::ServiceReadmitted => true,
        DeviceProvenance::Unknown(_) => false,
        DeviceProvenance::PrincipalApproved {
            approver,
            signature,
        } => {
            if approver == &dev_id {
                return false;
            }
            let Some(approver_dev) = devices.get(approver) else {
                return false;
            };
            let owner_ok = matches!(
                &approver_dev.kind,
                DeviceKind::MemberDevice {
                    member_id: approver_member,
                    ..
                } if *approver_member == member_id
            );
            owner_ok
                && encode(&PrincipalApprovalPayload {
                    network_id,
                    member_id,
                    new_device_id: dev_id,
                    enc_key,
                })
                .ok()
                .is_some_and(|payload| {
                    verify_domain(approver, DOMAIN_PRINCIPAL_APPROVE, &payload, signature).is_ok()
                })
        }
    }
}

fn provenance_approver(provenance: &DeviceProvenance) -> Option<DeviceId> {
    match provenance {
        DeviceProvenance::PrincipalApproved { approver, .. } => Some(*approver),
        DeviceProvenance::ServiceReadmitted | DeviceProvenance::Unknown(_) => None,
    }
}

fn verify_device_enrollment_proof(
    network_id: NetworkId,
    device_id: DeviceId,
    member_id: MemberId,
    enc_key: X25519Public,
    approver: Option<DeviceId>,
    proof: Option<&DeviceEnrollmentProof>,
) -> bool {
    let Some(proof) = proof else {
        return false;
    };
    encode(&DeviceEnrollPayload {
        network_id,
        member_id,
        device_id,
        enc_key,
        approver,
    })
    .ok()
    .is_some_and(|payload| {
        verify_domain(&device_id, DOMAIN_DEVICE_ENROLL, &payload, &proof.signature).is_ok()
    })
}

/// Whether a listed device agreed to its member and key, with its approver or,
/// if it signed in first, with none.
fn agreed(
    network_id: NetworkId,
    device_id: DeviceId,
    member_id: MemberId,
    enc_key: X25519Public,
    provenance: &DeviceProvenance,
    proof: Option<&DeviceEnrollmentProof>,
) -> bool {
    let with = |approver| {
        verify_device_enrollment_proof(network_id, device_id, member_id, enc_key, approver, proof)
    };
    let approver = provenance_approver(provenance);
    with(approver) || (approver.is_some() && with(None))
}

/// Bootstrap a valid initial (v1) roster with a founder member, their enrolled device, and
/// optional initial channels. All subsequent transitions MUST go through `propose_requests`.
pub fn create_initial_roster(
    network_id: NetworkId,
    founder_member: MemberId,
    founder_display_name: Option<String>,
    mut founder_device: DeviceRecord,
    enrollment_proof: DeviceEnrollmentProof,
    initial_channels: Vec<AudienceRecord>,
) -> Result<RosterBody, RosterError> {
    match &mut founder_device.kind {
        DeviceKind::MemberDevice {
            member_id,
            enc_key,
            provenance,
            enrollment_proof: stored_proof,
        } if *member_id == founder_member && founder_device.active => {
            if !verify_device_enrollment_proof(
                network_id,
                founder_device.device_id,
                *member_id,
                *enc_key,
                provenance_approver(provenance),
                Some(&enrollment_proof),
            ) {
                return Err(RosterError::InvalidEnrollmentProof(
                    founder_device.device_id,
                ));
            }
            *stored_proof = Some(enrollment_proof);
        }
        DeviceKind::MemberDevice { .. }
        | DeviceKind::Fido2Reader { .. }
        | DeviceKind::BridgeDevice { .. }
        | DeviceKind::BlindPeer
        | DeviceKind::Unknown(_) => return Err(RosterError::UnauthorizedActor),
    }
    let body = RosterBody {
        network_id,
        version: 1,
        members: vec![MemberRecord {
            member_id: founder_member,
            role: Role::Founder,
            active: true,
            display_name: founder_display_name,
            first: vec![founder_device.device_id],
        }],
        devices: vec![founder_device],
        audiences: initial_channels,
    };
    validate_transition(None, &body)?;
    Ok(body)
}

/// Signer-side structural validation of a proposed `next` roster against `current`.
/// Private: callers must use `create_initial_roster` (v1) or `propose_requests` (v2+).
fn validate_transition(current: Option<&RosterBody>, next: &RosterBody) -> Result<(), RosterError> {
    // First, because it needs no version: it holds after the last one too.
    // The version comes last, so that it hides no other reason.
    if let Some(cur) = current
        && cur.members == next.members
        && cur.devices == next.devices
        && cur.audiences == next.audiences
    {
        return Err(RosterError::NoOpChange);
    }
    if next.members.len() > MAX_MEMBERS
        || next.devices.len() > MAX_DEVICES
        || next.audiences.len() > MAX_AUDIENCES
    {
        return Err(RosterError::LimitExceeded);
    }
    if current.is_some_and(|cur| next.network_id != cur.network_id) {
        return Err(RosterError::WrongNetwork);
    }
    let mut members = BTreeMap::new();
    let mut active_founders = 0usize;
    for m in &next.members {
        if matches!(m.role, Role::Unknown(_)) {
            return Err(RosterError::UnknownVariant);
        }
        if m.display_name
            .as_deref()
            .is_some_and(|s| s.len() > MAX_NAME_BYTES)
        {
            return Err(RosterError::LimitExceeded);
        }
        if members.insert(m.member_id, m).is_some() {
            return Err(RosterError::DuplicateMember(m.member_id));
        }
        if m.active && m.role == Role::Founder {
            active_founders += 1;
        }
    }
    if active_founders == 0 {
        return Err(RosterError::NoActiveFounder);
    }
    let mut devices = BTreeMap::new();
    for d in &next.devices {
        if devices.insert(d.device_id, d).is_some() {
            return Err(RosterError::DuplicateDevice(d.device_id));
        }
        match &d.kind {
            DeviceKind::MemberDevice {
                member_id,
                enc_key,
                provenance,
                enrollment_proof,
            } => {
                if matches!(provenance, DeviceProvenance::Unknown(_)) {
                    return Err(RosterError::UnknownVariant);
                }
                let Some(_owner) = members.get(member_id) else {
                    return Err(RosterError::UnknownMember(*member_id));
                };
                if is_low_order_x25519(*enc_key) {
                    return Err(RosterError::InvalidEncKey(d.device_id));
                }
                if !agreed(
                    next.network_id,
                    d.device_id,
                    *member_id,
                    *enc_key,
                    provenance,
                    enrollment_proof.as_ref(),
                ) {
                    return Err(RosterError::InvalidEnrollmentProof(d.device_id));
                }
            }
            DeviceKind::Fido2Reader {
                member_id,
                enc_key,
                provenance,
            } => {
                if matches!(provenance, DeviceProvenance::Unknown(_)) {
                    return Err(RosterError::UnknownVariant);
                }
                let Some(_owner) = members.get(member_id) else {
                    return Err(RosterError::UnknownMember(*member_id));
                };
                if is_low_order_x25519(*enc_key) {
                    return Err(RosterError::InvalidEncKey(d.device_id));
                }
                if crate::dm::derive_fido2_reader_device_id(next.network_id, *member_id, *enc_key)
                    != d.device_id
                {
                    return Err(RosterError::InvalidEnrollmentProof(d.device_id));
                }
            }
            DeviceKind::BridgeDevice { enc_key } => {
                if is_low_order_x25519(*enc_key) {
                    return Err(RosterError::InvalidEncKey(d.device_id));
                }
            }
            DeviceKind::BlindPeer => {}
            DeviceKind::Unknown(_) => return Err(RosterError::UnknownVariant),
        }
    }
    let mut audiences = BTreeMap::new();
    for aud in &next.audiences {
        if matches!(aud.kind(), AudienceKind::Unknown(_)) {
            return Err(RosterError::UnknownVariant);
        }
        if aud
            .initial_name
            .as_deref()
            .is_some_and(|s| s.len() > MAX_CHANNEL_NAME_BYTES)
        {
            return Err(RosterError::LimitExceeded);
        }
        if aud.members.len() > MAX_MEMBERS {
            return Err(RosterError::LimitExceeded);
        }
        if audiences.insert(aud.audience_id, aud).is_some() {
            return Err(RosterError::DuplicateAudience(aud.audience_id));
        }
        for m in &aud.members {
            if !members.contains_key(m) {
                return Err(RosterError::UnknownMember(*m));
            }
        }
        if let Some(orig) = &aud.original_members {
            for m in orig {
                if !members.contains_key(m) {
                    return Err(RosterError::UnknownMember(*m));
                }
            }
        }
        if let Some(err) = validate_audience_stateless(next.network_id, aud) {
            return Err(err);
        }
        if aud.kind() == AudienceKind::Dm && aud.audience_id.is_group_dm_id() {
            let existed_before = current
                .is_some_and(|c| c.audiences.iter().any(|a| a.audience_id == aud.audience_id));
            if !existed_before {
                let uniq: BTreeSet<MemberId> = aud.members.iter().copied().collect();
                if uniq.len() < 2 {
                    return Err(RosterError::InvalidDmAudience(aud.audience_id));
                }
            }
        }
    }
    if let Some(cur) = current {
        for m in &cur.members {
            if !members.contains_key(&m.member_id) {
                return Err(RosterError::MemberDropped(m.member_id));
            }
        }
        let cur_members: BTreeMap<MemberId, &MemberRecord> =
            cur.members.iter().map(|m| (m.member_id, m)).collect();
        let cur_devices: BTreeMap<DeviceId, &DeviceRecord> =
            cur.devices.iter().map(|d| (d.device_id, d)).collect();
        for prev in &cur.devices {
            if !devices.contains_key(&prev.device_id) {
                return Err(RosterError::DeviceDropped(prev.device_id));
            }
        }
        for (&dev_id, &dev) in &devices {
            if let Some(&prev) = cur_devices.get(&dev_id) {
                if prev.kind != dev.kind && !newly_approved(&prev.kind, &dev.kind) {
                    return Err(RosterError::DeviceRecordChanged(dev_id));
                }
                let prev_member_active = match &prev.kind {
                    DeviceKind::MemberDevice { member_id, .. }
                    | DeviceKind::Fido2Reader { member_id, .. } => {
                        cur_members.get(member_id).is_some_and(|m| m.active)
                    }
                    DeviceKind::BridgeDevice { .. }
                    | DeviceKind::BlindPeer
                    | DeviceKind::Unknown(_) => true,
                };
                if (!prev.active || !prev_member_active) && dev.active {
                    return Err(RosterError::RevokedDeviceReactivated(dev_id));
                }
            }
        }
        let cur_auds: BTreeMap<AudienceId, &AudienceRecord> =
            cur.audiences.iter().map(|a| (a.audience_id, a)).collect();
        for prev in &cur.audiences {
            if !audiences.contains_key(&prev.audience_id) {
                return Err(RosterError::AudienceDropped(prev.audience_id));
            }
        }
        for (&aud_id, &aud) in &audiences {
            if let Some(&prev) = cur_auds.get(&aud_id) {
                if prev.kind() != aud.kind() {
                    return Err(RosterError::AudienceKindChanged(aud_id));
                }
                if aud.kind() == AudienceKind::Dm {
                    let prev_set: BTreeSet<MemberId> = prev.members.iter().copied().collect();
                    let next_set: BTreeSet<MemberId> = aud.members.iter().copied().collect();
                    if aud_id.is_direct_dm_id() {
                        if next_set != prev_set {
                            return Err(RosterError::DirectDmCannotBeLeft(aud_id));
                        }
                    } else if next_set.iter().any(|m| !prev_set.contains(m)) {
                        return Err(RosterError::DmAudienceExpanded(aud_id));
                    }
                }
            }
        }
    }
    for (&dev_id, &d) in &devices {
        match &d.kind {
            DeviceKind::MemberDevice {
                member_id,
                enc_key,
                provenance,
                ..
            }
            | DeviceKind::Fido2Reader {
                member_id,
                enc_key,
                provenance,
            } => {
                if d.active && members.get(member_id).is_some_and(|m| !m.active) {
                    return Err(RosterError::InactiveMemberActiveDevice(dev_id));
                }
                let is_new_approval = current
                    .and_then(|c| c.devices.iter().find(|cd| cd.device_id == dev_id))
                    .is_none_or(|before| before.kind != d.kind);
                // Checked once, when it enters. It stays when the approver goes.
                if is_new_approval
                    && let Some(approver) = provenance_approver(provenance)
                    && !next
                        .principal(approver)
                        .is_some_and(|(_, confirmed)| confirmed)
                {
                    return Err(RosterError::InvalidPrincipalApproval(dev_id));
                }
                if !verify_principal_approval_against(
                    next.network_id,
                    &devices,
                    dev_id,
                    *member_id,
                    *enc_key,
                    provenance,
                ) {
                    return Err(RosterError::InvalidPrincipalApproval(dev_id));
                }
            }
            DeviceKind::BridgeDevice { .. } | DeviceKind::BlindPeer | DeviceKind::Unknown(_) => {}
        }
    }
    if next.version == u64::MAX {
        return Err(RosterError::VersionOverflow);
    }
    if next.version <= current.map_or(0, |c| c.version) {
        return Err(RosterError::ZeroVersion);
    }
    Ok(())
}

/// Actor-authorized typed roster proposal: one request, one version.
pub fn propose_request(
    current: &RosterBody,
    actor: RosterActor,
    request: TypedRosterRequest,
) -> Result<RosterBody, RosterError> {
    propose_requests(current, [(actor, request)])
}

/// Single signer entrypoint for all v2+ roster transitions. All requests of
/// one input make one version. The rights of each actor and the proof of each
/// new device are checked against the roster as the requests before left it.
/// The rest is checked once, on the finished roster: no device ever sees a
/// state in between, because only the finished one is signed.
pub(crate) fn propose_requests(
    current: &RosterBody,
    requests: impl IntoIterator<Item = (RosterActor, TypedRosterRequest)>,
) -> Result<RosterBody, RosterError> {
    let mut next = current.clone();
    next.version = current.version.saturating_add(1);
    for (actor, request) in requests {
        apply_request(&mut next, actor, request)?;
    }
    validate_transition(Some(current), &next)?;
    Ok(next)
}

fn login_may(body: &RosterBody, member: MemberId, request: &TypedRosterRequest) -> bool {
    match request {
        TypedRosterRequest::AddMember { member_id, .. } => {
            *member_id == member && !body.members.iter().any(|m| m.member_id == member)
        }
        TypedRosterRequest::SetChannelMembers {
            audience_id,
            members,
        } => body.audiences.iter().any(|a| {
            let others = members.iter().filter(|m| **m != member);
            let before = a.members.iter().filter(|m| **m != member);
            a.audience_id == *audience_id && members.contains(&member) && others.eq(before)
        }),
        TypedRosterRequest::AddDevice { device, .. } => {
            matches!(device.kind, DeviceKind::MemberDevice { member_id, .. } if member_id == member)
        }
        TypedRosterRequest::RemoveMember { .. }
        | TypedRosterRequest::SetRole { .. }
        | TypedRosterRequest::RevokeDevice { .. }
        | TypedRosterRequest::ApproveDevice { .. }
        | TypedRosterRequest::CreateChannel { .. }
        | TypedRosterRequest::UpdateChannel { .. }
        | TypedRosterRequest::Mirror { .. } => false,
    }
}

/// Who may remove whom, or one of their devices. Nobody removes the founder.
fn may_remove(actor: Role, target: Role) -> bool {
    match target {
        Role::Founder => false,
        Role::Admin => actor == Role::Founder,
        Role::Member | Role::Unknown(_) => matches!(actor, Role::Founder | Role::Admin),
    }
}

/// Who may make whom an admin or a member. The founder stays the founder.
fn may_set_role(actor: Role, target: Role) -> bool {
    actor == Role::Founder && target != Role::Founder
}

/// Whether a request gives a channel a new name and does nothing else.
fn only_renames(req: &TypedRosterRequest) -> bool {
    matches!(
        req,
        TypedRosterRequest::UpdateChannel {
            initial_name: Some(_),
            archived: None,
            bridged: None,
            ..
        }
    )
}

fn apply_request(
    next: &mut RosterBody,
    actor: RosterActor,
    req: TypedRosterRequest,
) -> Result<(), RosterError> {
    let req = match (actor, req) {
        (RosterActor::Device(id), TypedRosterRequest::Mirror { discord, name }) => {
            return crate::mirror::mirror(next, id, discord, name);
        }
        (_, req) => req,
    };
    // The device that acts, if it came by login. Its person may have more
    // rights than it can use.
    let mut unconfirmed = None;
    let mut held_back = false;
    let any_member_may = MEMBERS_RENAME && only_renames(&req);
    let (actor_id, actor_role, is_recovery) = match actor {
        RosterActor::Device(id) => {
            let (person, confirmed) = next.principal(id).ok_or(RosterError::UnauthorizedActor)?;
            unconfirmed = (!confirmed).then_some(id);
            // By login it acts for a plain member, whatever the person is.
            let role = if confirmed { person.role } else { Role::Member };
            held_back = role != person.role;
            if held_back
                && !any_member_may
                && !matches!(req, TypedRosterRequest::RevokeDevice { .. })
            {
                return Err(RosterError::UnconfirmedDevice);
            }
            (person.member_id, role, false)
        }
        RosterActor::Member(mid) => {
            let m = next
                .members
                .iter()
                .find(|m| m.member_id == mid && m.active)
                .ok_or(RosterError::UnauthorizedActor)?;
            (mid, m.role, false)
        }
        RosterActor::FounderLoginRecovery { member_id } => {
            let m = next
                .members
                .iter()
                .find(|m| m.member_id == member_id && m.active && m.role == Role::Founder)
                .ok_or(RosterError::UnauthorizedActor)?;
            (member_id, m.role, true)
        }
        // The right of an admin, for exactly the requests that may pass.
        RosterActor::Login(member) if login_may(next, member, &req) => (member, Role::Admin, false),
        RosterActor::Login(_) => return Err(RosterError::UnauthorizedActor),
    };
    let is_admin = matches!(actor_role, Role::Founder | Role::Admin);
    let require_non_recovery = |ok: bool| {
        if !ok || is_recovery {
            Err(RosterError::UnauthorizedActor)
        } else {
            Ok(())
        }
    };

    match req {
        TypedRosterRequest::AddMember {
            member_id,
            display_name,
        } => {
            require_non_recovery(is_admin)?;
            if let Some(existing) = next.members.iter_mut().find(|m| m.member_id == member_id) {
                if existing.active {
                    return Err(RosterError::DuplicateMember(member_id));
                }
                // Re-admit a previously removed member as a regular Member; all old devices remain
                // inactive so they must enroll a brand-new device.
                existing.active = true;
                existing.role = Role::Member;
                if display_name.is_some() {
                    existing.display_name = display_name;
                }
            } else {
                next.members.push(MemberRecord {
                    member_id,
                    role: Role::Member,
                    active: true,
                    display_name,
                    first: Vec::new(),
                });
            }
        }
        TypedRosterRequest::RemoveMember { member_id } => {
            require_non_recovery(is_admin)?;
            let target = next
                .members
                .iter_mut()
                .find(|m| m.member_id == member_id)
                .ok_or(RosterError::UnknownMember(member_id))?;
            if !may_remove(actor_role, target.role) {
                return Err(RosterError::UnauthorizedActor);
            }
            target.active = false;
            for d in &mut next.devices {
                if matches!(
                    &d.kind,
                    DeviceKind::MemberDevice { member_id: m, .. }
                    | DeviceKind::Fido2Reader { member_id: m, .. } if *m == member_id
                ) {
                    d.active = false;
                }
            }
        }
        TypedRosterRequest::SetRole { member_id, role } => {
            require_non_recovery(matches!(role, Role::Admin | Role::Member))?;
            let confirmed = next.has_confirmed(member_id);
            let target = next
                .members
                .iter_mut()
                .find(|m| m.member_id == member_id && m.active)
                .ok_or(RosterError::UnknownMember(member_id))?;
            if !may_set_role(actor_role, target.role) {
                return Err(RosterError::UnauthorizedActor);
            }
            if role == Role::Admin && !confirmed {
                return Err(RosterError::NoConfirmedDevice(member_id));
            }
            target.role = role;
        }
        TypedRosterRequest::AddDevice {
            mut device,
            enrollment_proof,
        } => {
            match &mut device.kind {
                DeviceKind::MemberDevice {
                    member_id,
                    enc_key,
                    provenance,
                    enrollment_proof: stored_proof,
                } => {
                    // Only the member themselves may add their own device (never an admin for
                    // another member). Recovery actor is limited to the founder's own devices.
                    let owner = next
                        .members
                        .iter()
                        .find(|m| m.member_id == *member_id && m.active)
                        .ok_or(RosterError::UnknownMember(*member_id))?;
                    if actor_id != *member_id || (is_recovery && owner.role != Role::Founder) {
                        return Err(RosterError::UnauthorizedActor);
                    }
                    let proof = enrollment_proof
                        .or_else(|| stored_proof.clone())
                        .ok_or(RosterError::InvalidEnrollmentProof(device.device_id))?;
                    if !verify_device_enrollment_proof(
                        next.network_id,
                        device.device_id,
                        *member_id,
                        *enc_key,
                        provenance_approver(provenance),
                        Some(&proof),
                    ) {
                        return Err(RosterError::InvalidEnrollmentProof(device.device_id));
                    }
                    *stored_proof = Some(proof);
                }
                DeviceKind::Fido2Reader {
                    member_id,
                    enc_key,
                    provenance,
                } => {
                    // Only the member themselves (non-recovery) may register a FIDO2 reader, its
                    // DeviceId must match the deterministic reader KDF, and it must be approved by
                    // an existing active sibling device.
                    require_non_recovery(actor_id == *member_id)?;
                    if !next
                        .members
                        .iter()
                        .any(|m| m.member_id == *member_id && m.active)
                    {
                        return Err(RosterError::UnknownMember(*member_id));
                    }
                    let expected_id = crate::dm::derive_fido2_reader_device_id(
                        next.network_id,
                        *member_id,
                        *enc_key,
                    );
                    if device.device_id != expected_id
                        || !matches!(provenance, DeviceProvenance::PrincipalApproved { .. })
                    {
                        return Err(RosterError::InvalidEnrollmentProof(device.device_id));
                    }
                }
                // By the holder of the service's key alone.
                DeviceKind::BridgeDevice { .. } => {
                    if !is_recovery {
                        return Err(RosterError::UnauthorizedActor);
                    }
                    let bridge =
                        |d: &DeviceRecord| matches!(d.kind, DeviceKind::BridgeDevice { .. });
                    if next.devices.iter().any(bridge) {
                        return Err(RosterError::BridgeBefore);
                    }
                }
                DeviceKind::BlindPeer => require_non_recovery(is_admin)?,
                DeviceKind::Unknown(_) => return Err(RosterError::UnknownVariant),
            }
            let owner = owner_of(&device);
            next.devices.push(device);
            if let Some(owner) = owner {
                next.devices_changed(owner);
            }
        }
        TypedRosterRequest::ApproveDevice {
            device_id,
            signature,
        } => {
            let RosterActor::Device(approver) = actor else {
                return Err(RosterError::UnauthorizedActor);
            };
            if unconfirmed.is_some() {
                return Err(RosterError::UnconfirmedDevice);
            }
            let device = next
                .devices
                .iter_mut()
                .find(|d| d.device_id == device_id)
                .ok_or(RosterError::DeviceDropped(device_id))?;
            if !device.active || !owned_by(device, actor_id) {
                return Err(RosterError::UnauthorizedActor);
            }
            // The whole check of the approval follows on the finished roster.
            if let DeviceKind::MemberDevice { provenance, .. } = &mut device.kind {
                *provenance = DeviceProvenance::PrincipalApproved {
                    approver,
                    signature,
                };
            }
        }
        TypedRosterRequest::RevokeDevice { device_id } => {
            let dev = next
                .devices
                .iter_mut()
                .find(|d| d.device_id == device_id)
                .ok_or(RosterError::DeviceDropped(device_id))?;
            match &dev.kind {
                DeviceKind::MemberDevice { member_id, .. }
                | DeviceKind::Fido2Reader { member_id, .. } => {
                    let owner = next
                        .members
                        .iter()
                        .find(|m| m.member_id == *member_id)
                        .ok_or(RosterError::UnknownMember(*member_id))?;
                    let allowed = if actor_id == *member_id {
                        if unconfirmed.is_some_and(|own| own != device_id) {
                            return Err(RosterError::UnconfirmedDevice);
                        }
                        !is_recovery || owner.role == Role::Founder
                    } else {
                        !is_recovery && may_remove(actor_role, owner.role)
                    };
                    if !allowed {
                        return Err(if held_back {
                            RosterError::UnconfirmedDevice
                        } else {
                            RosterError::UnauthorizedActor
                        });
                    }
                }
                // It cannot come back, and no other one can come in yet.
                DeviceKind::BridgeDevice { .. } if held_back => {
                    return Err(RosterError::UnconfirmedDevice);
                }
                DeviceKind::BridgeDevice { .. } if actor_role != Role::Founder => {
                    return Err(RosterError::UnauthorizedActor);
                }
                DeviceKind::BridgeDevice { .. } => {}
                DeviceKind::BlindPeer => require_non_recovery(is_admin)?,
                DeviceKind::Unknown(_) => return Err(RosterError::UnknownVariant),
            }
            let owner = owner_of(dev);
            for d in next.devices.iter_mut().filter(|d| d.device_id == device_id) {
                d.active = false;
            }
            if let Some(owner) = owner {
                next.devices_changed(owner);
            }
        }
        TypedRosterRequest::CreateChannel {
            audience_id,
            initial_name,
            members,
            bridged,
        } => {
            require_non_recovery(is_admin)?;
            if !audience_id.is_channel_id() {
                return Err(RosterError::AudienceKindChanged(audience_id));
            }
            if members.len() > MAX_MEMBERS {
                return Err(RosterError::LimitExceeded);
            }
            let uniq: Vec<MemberId> = members
                .into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            next.audiences.push(AudienceRecord {
                audience_id,
                members: uniq,
                bridged: Some(bridged),
                initial_name,
                archived: None,
                dm_nonce: None,
                original_members: None,
            });
        }
        TypedRosterRequest::UpdateChannel {
            audience_id,
            initial_name,
            archived,
            bridged,
        } => {
            require_non_recovery(is_admin || any_member_may)?;
            let aud = next
                .audiences
                .iter_mut()
                .find(|a| a.audience_id == audience_id && a.kind() == AudienceKind::Channel)
                .ok_or(RosterError::UnknownAudience(audience_id))?;
            // A plain member changes nothing where they cannot read.
            if !is_admin && !aud.members.contains(&actor_id) {
                return Err(if held_back {
                    RosterError::UnconfirmedDevice
                } else {
                    RosterError::UnauthorizedActor
                });
            }
            if let Some(name) = initial_name {
                aud.initial_name = Some(name);
            }
            if let Some(arch) = archived {
                aud.archived = Some(arch);
            }
            if let Some(br) = bridged {
                aud.bridged = Some(br);
            }
        }
        TypedRosterRequest::SetChannelMembers {
            audience_id,
            members,
        } => {
            require_non_recovery(is_admin)?;
            if members.len() > MAX_MEMBERS {
                return Err(RosterError::LimitExceeded);
            }
            let uniq: Vec<MemberId> = members
                .into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let aud = next
                .audiences
                .iter_mut()
                .find(|a| a.audience_id == audience_id && a.kind() == AudienceKind::Channel)
                .ok_or(RosterError::UnknownAudience(audience_id))?;
            aud.members = uniq;
        }
        TypedRosterRequest::Mirror { .. } => return Err(RosterError::UnauthorizedActor),
    }
    Ok(())
}

/// Pure function of the newest validly signed `RosterBody` (`D1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterState {
    network_id: NetworkId,
    service_signer: DeviceId,
    version: u64,
    /// D-7: BLAKE3 hash of the applied signed roster payload so conflicting bodies at the SAME
    /// version resolve deterministically (lowest hash wins) with a warning!
    body_hash: Option<[u8; 32]>,
    members: BTreeMap<MemberId, MemberRecord>,
    devices: BTreeMap<DeviceId, DeviceRecord>,
    /// Effective provenance derived statelessly from the current snapshot's `devices`.
    verified_provenance: BTreeMap<DeviceId, DeviceProvenance>,
    audiences: BTreeMap<AudienceId, AudienceRecord>,
}

impl RosterState {
    pub fn new(network_id: NetworkId, service_signer: DeviceId) -> Self {
        Self {
            network_id,
            service_signer,
            version: 0,
            body_hash: None,
            members: BTreeMap::new(),
            devices: BTreeMap::new(),
            verified_provenance: BTreeMap::new(),
            audiences: BTreeMap::new(),
        }
    }

    pub fn network_id(&self) -> NetworkId {
        self.network_id
    }

    pub fn service_signer(&self) -> DeviceId {
        self.service_signer
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// Hash of the exact signed body, including additive fields. Two
    /// different snapshots can carry the same version.
    pub fn body_hash(&self) -> Option<[u8; 32]> {
        self.body_hash
    }

    pub fn device_lifecycle(&self, device_id: DeviceId) -> DeviceLifecycle {
        match self.devices.get(&device_id) {
            None => DeviceLifecycle::New,
            Some(_) if self.is_device_active(device_id) => DeviceLifecycle::Active,
            Some(_) => DeviceLifecycle::Revoked,
        }
    }

    pub fn is_admin(&self, member_id: MemberId) -> bool {
        self.members
            .get(&member_id)
            .is_some_and(|m| m.active && matches!(m.role, Role::Founder | Role::Admin))
    }

    pub fn is_founder(&self, member_id: MemberId) -> bool {
        self.members
            .get(&member_id)
            .is_some_and(|m| m.role == Role::Founder)
    }

    pub fn is_member_active(&self, member_id: MemberId) -> bool {
        self.members.get(&member_id).is_some_and(|m| m.active)
    }

    pub fn member_display_name(&self, member_id: MemberId) -> Option<&str> {
        self.members
            .get(&member_id)
            .and_then(|m| m.display_name.as_deref())
            .filter(|s| !s.is_empty())
    }

    pub fn is_device_active(&self, device_id: DeviceId) -> bool {
        self.devices.get(&device_id).is_some_and(|d| {
            if !d.active {
                return false;
            }
            match &d.kind {
                DeviceKind::MemberDevice { member_id, .. }
                | DeviceKind::Fido2Reader { member_id, .. } => self.is_member_active(*member_id),
                DeviceKind::BridgeDevice { .. } | DeviceKind::BlindPeer => true,
                DeviceKind::Unknown(_) => false,
            }
        })
    }

    pub fn audience_kind(&self, audience_id: AudienceId) -> Option<AudienceKind> {
        self.audiences.get(&audience_id).map(AudienceRecord::kind)
    }

    /// Return the original committed participant set for a DM or Personal audience.
    /// For direct DMs this is the exact 2-member pair; for group DMs it is the committed
    /// `original_members`; for Personal replicas it is the single owner; for Channels `None`.
    pub fn audience_original_members(&self, audience_id: AudienceId) -> Option<Vec<MemberId>> {
        let aud = self.audiences.get(&audience_id)?;
        if audience_id.is_group_dm_id() {
            aud.original_members.clone()
        } else if audience_id.is_direct_dm_id() || audience_id.is_personal_id() {
            Some(aud.members.clone())
        } else {
            None
        }
    }

    /// The devices of this person that nobody had to confirm, removed or not.
    pub fn first_devices(&self, member_id: MemberId) -> Vec<DeviceId> {
        let person = self.members.get(&member_id);
        person.map_or_else(Vec::new, |p| first_of(p, self.devices.values()))
    }

    /// Whether this device acts with all the rights of its person: it is
    /// a first one, or a confirmed one has approved it. A security key never.
    pub fn is_confirmed(&self, device: DeviceId) -> bool {
        self.is_device_active(device)
            && self
                .devices
                .get(&device)
                .and_then(owner_of)
                .is_some_and(|person| {
                    matches!(
                        self.device_provenance(device),
                        Some(DeviceProvenance::PrincipalApproved { .. })
                    ) || self.first_devices(person).contains(&device)
                })
    }

    /// Whether this device may vouch for posts of a removed device of `person`.
    /// A login that nobody has confirmed may only for its own person, and only
    /// while no device of that person is confirmed: else nobody could.
    pub fn vouches(&self, device: DeviceId, person: MemberId) -> bool {
        let own = |id: &DeviceId| self.devices.get(id).and_then(owner_of) == Some(person);
        self.is_confirmed(device)
            || own(&device)
                && !self
                    .devices
                    .keys()
                    .any(|id| own(id) && self.is_confirmed(*id))
    }

    /// Whether this device may change channels and members.
    pub fn manages(&self, device: DeviceId) -> bool {
        self.is_confirmed(device) && self.device_owner(device).is_some_and(|p| self.is_admin(p))
    }

    /// Whether this device may remove this person and their devices.
    pub fn removes(&self, device: DeviceId, person: MemberId) -> bool {
        let role = |id| self.members.get(&id).filter(|m| m.active).map(|m| m.role);
        let actor = self.devices.get(&device).and_then(owner_of).and_then(role);
        self.is_confirmed(device)
            && matches!((actor, role(person)), (Some(a), Some(b)) if may_remove(a, b))
    }

    /// Whether this device may make this person an admin, or a member again.
    pub fn sets_role(&self, device: DeviceId, person: MemberId) -> bool {
        let role = |id| self.members.get(&id).filter(|m| m.active).map(|m| m.role);
        let actor = self.devices.get(&device).and_then(owner_of).and_then(role);
        self.is_confirmed(device)
            && matches!((actor, role(person)), (Some(a), Some(b)) if may_set_role(a, b))
            && (role(person) == Some(Role::Admin)
                || self.confirmed_devices(person).next().is_some())
    }

    /// The confirmed devices of this person that are in use.
    pub fn confirmed_devices(&self, person: MemberId) -> impl Iterator<Item = DeviceId> {
        let own = move |d: &DeviceId| self.device_owner(*d) == Some(person);
        let devices = self.devices.keys().copied().filter(own);
        devices.filter(|&d| self.is_confirmed(d))
    }

    /// Whether this device may give a channel a new name.
    pub fn renames(&self, device: DeviceId) -> bool {
        let person = self.devices.get(&device).and_then(owner_of);
        let member = self.is_device_active(device)
            && person.is_some_and(|person| self.is_member_active(person));
        self.manages(device) || MEMBERS_RENAME && member
    }

    pub fn audience_initial_name(&self, audience_id: AudienceId) -> Option<&str> {
        self.audiences
            .get(&audience_id)
            .and_then(|a| a.initial_name.as_deref())
    }

    pub fn is_bridged(&self, audience_id: AudienceId) -> bool {
        self.audiences
            .get(&audience_id)
            .is_some_and(AudienceRecord::is_bridged)
    }

    pub fn audience_archived(&self, audience_id: AudienceId) -> bool {
        self.audiences
            .get(&audience_id)
            .is_some_and(AudienceRecord::is_archived)
    }

    pub fn audience_members(&self, audience_id: AudienceId) -> Option<&[MemberId]> {
        self.audiences
            .get(&audience_id)
            .map(|a| a.members.as_slice())
    }

    /// Look up the pin independently of activity. Recovery also checks activity.
    pub fn pinned_fido2_reader(&self, device_id: DeviceId) -> Option<(MemberId, X25519Public)> {
        match &self.devices.get(&device_id)?.kind {
            DeviceKind::Fido2Reader {
                member_id, enc_key, ..
            } => Some((*member_id, *enc_key)),
            DeviceKind::MemberDevice { .. }
            | DeviceKind::BridgeDevice { .. }
            | DeviceKind::BlindPeer
            | DeviceKind::Unknown(_) => None,
        }
    }

    pub fn is_bridge_device(&self, device_id: DeviceId) -> bool {
        self.is_device_active(device_id)
            && self
                .devices
                .get(&device_id)
                .is_some_and(|d| matches!(d.kind, DeviceKind::BridgeDevice { .. }))
    }

    pub fn is_blind_peer(&self, device_id: DeviceId) -> bool {
        self.is_device_active(device_id)
            && self
                .devices
                .get(&device_id)
                .is_some_and(|d| matches!(d.kind, DeviceKind::BlindPeer))
    }

    pub fn device_enc_key(&self, device_id: DeviceId) -> Option<X25519Public> {
        if !self.is_device_active(device_id) {
            return None;
        }
        let dev = self.devices.get(&device_id)?;
        match &dev.kind {
            DeviceKind::MemberDevice { enc_key, .. }
            | DeviceKind::Fido2Reader { enc_key, .. }
            | DeviceKind::BridgeDevice { enc_key, .. } => Some(*enc_key),
            DeviceKind::BlindPeer | DeviceKind::Unknown(_) => None,
        }
    }

    pub fn device_provenance(&self, device_id: DeviceId) -> Option<&DeviceProvenance> {
        self.verified_provenance.get(&device_id)
    }

    pub fn device_owner(&self, device_id: DeviceId) -> Option<MemberId> {
        match &self.devices.get(&device_id)?.kind {
            DeviceKind::MemberDevice { member_id, .. }
            | DeviceKind::Fido2Reader { member_id, .. } => Some(*member_id),
            DeviceKind::BridgeDevice { .. } | DeviceKind::BlindPeer | DeviceKind::Unknown(_) => {
                None
            }
        }
    }

    pub fn is_known_device(&self, device_id: DeviceId) -> bool {
        self.devices.contains_key(&device_id)
    }

    /// Includes inactive devices: historical signer roles are independent of activity.
    pub(crate) fn device_kind(&self, device: DeviceId) -> Option<&DeviceKind> {
        self.devices.get(&device).map(|record| &record.kind)
    }

    pub fn can_author(&self, device_id: DeviceId, audience_id: AudienceId) -> bool {
        if !self.is_device_active(device_id) {
            return false;
        }
        let Some(aud) = self.audiences.get(&audience_id) else {
            return false;
        };
        if matches!(aud.kind(), AudienceKind::Unknown(_)) {
            return false;
        }
        let Some(dev) = self.devices.get(&device_id) else {
            return false;
        };
        match &dev.kind {
            DeviceKind::MemberDevice { member_id, .. } => aud.members.contains(member_id),
            DeviceKind::BridgeDevice { .. } => {
                aud.kind() == AudienceKind::Channel && aud.is_bridged()
            }
            DeviceKind::Fido2Reader { .. } | DeviceKind::BlindPeer | DeviceKind::Unknown(_) => {
                false
            }
        }
    }

    /// Until a roster exists only public bootstrap is possible. Thereafter
    /// audience traffic may also go to an active ciphertext replica.
    pub fn peer_allowed_for_audience(&self, peer: DeviceId, audience: AudienceId) -> bool {
        (self.version() == 0 && !audience.is_dm_or_personal())
            || self.can_read(peer, audience)
            || self.is_blind_peer(peer)
    }

    pub fn can_read(&self, device_id: DeviceId, audience_id: AudienceId) -> bool {
        if !self.is_device_active(device_id) {
            return false;
        }
        let Some(aud) = self.audiences.get(&audience_id) else {
            return false;
        };
        if matches!(aud.kind(), AudienceKind::Unknown(_)) {
            return false;
        }
        let Some(dev) = self.devices.get(&device_id) else {
            return false;
        };
        match &dev.kind {
            DeviceKind::MemberDevice { member_id, .. } => aud.members.contains(member_id),
            DeviceKind::Fido2Reader { member_id, .. } => {
                aud.kind() == AudienceKind::Dm && aud.members.contains(member_id)
            }
            DeviceKind::BridgeDevice { .. } => {
                aud.kind() == AudienceKind::Channel && aud.is_bridged()
            }
            DeviceKind::BlindPeer | DeviceKind::Unknown(_) => false,
        }
    }

    pub fn audience_ids(&self) -> Vec<AudienceId> {
        self.audiences.keys().copied().collect()
    }

    #[cfg(feature = "keys")]
    pub(crate) fn retain_channels_and_personal(&mut self) {
        self.audiences
            .retain(|id, _| id.is_channel_id() || id.is_personal_id());
    }

    pub fn revoked_devices(&self) -> Vec<DeviceId> {
        self.devices
            .keys()
            .copied()
            .filter(|&id| !self.is_device_active(id))
            .collect()
    }

    /// D-4: All devices listed in the current signed roster (active or inactive).
    pub fn known_devices(&self) -> Vec<DeviceId> {
        self.devices.keys().copied().collect()
    }

    pub fn active_readers(&self, audience_id: AudienceId) -> BTreeSet<DeviceId> {
        self.devices
            .keys()
            .copied()
            .filter(|&id| self.can_read(id, audience_id))
            .collect()
    }
}

fn validate_audience_stateless(network_id: NetworkId, aud: &AudienceRecord) -> Option<RosterError> {
    let aud_id = aud.audience_id;
    let unique: Vec<MemberId> = aud
        .members
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    match aud_id.kind_byte() {
        crate::ids::AUDIENCE_TAG_CHANNEL => {}
        crate::ids::AUDIENCE_TAG_DIRECT_DM => {
            let valid = unique.len() == 2
                && crate::dm::derive_direct_dm_id(network_id, unique[0], unique[1]) == aud_id;
            if !valid {
                return Some(RosterError::DirectDmIdSquatted(aud_id));
            }
            if let Some(orig) = &aud.original_members {
                let orig_set: BTreeSet<MemberId> = orig.iter().copied().collect();
                let cur_set: BTreeSet<MemberId> = unique.iter().copied().collect();
                if orig_set != cur_set {
                    return Some(RosterError::DirectDmIdSquatted(aud_id));
                }
            }
        }
        crate::ids::AUDIENCE_TAG_GROUP_DM => {
            let (Some(nonce), Some(orig)) = (aud.dm_nonce.as_ref(), aud.original_members.as_ref())
            else {
                return Some(RosterError::InvalidDmAudience(aud_id));
            };
            let orig_set: BTreeSet<MemberId> = orig.iter().copied().collect();
            if orig_set.len() < 2 || orig_set.len() != orig.len() || orig_set.len() > MAX_MEMBERS {
                return Some(RosterError::InvalidDmAudience(aud_id));
            }
            if crate::dm::derive_group_dm_id(network_id, **nonce, orig) != aud_id {
                return Some(RosterError::InvalidDmAudience(aud_id));
            }
            if !unique.iter().all(|m| orig_set.contains(m)) {
                return Some(RosterError::DmAudienceExpanded(aud_id));
            }
        }
        crate::ids::AUDIENCE_TAG_PERSONAL => {
            let expected_id = unique
                .first()
                .map(|&owner| crate::chat::derive_personal_replica_id(network_id, owner));
            if unique.len() != 1 || expected_id != Some(aud_id) {
                return Some(RosterError::InvalidPersonalAudience(aud_id));
            }
        }
        _ => {
            // Unknown future leading tag: preserved safely with zero rights.
        }
    }
    None
}

/// `&mut` exhaustive reducer for Doc 0 & Doc 1 Roster transitions (`D1` + `M1`).
pub fn step_mut(state: &mut RosterState, event: RosterEvent) -> Vec<RosterEffect> {
    match event {
        RosterEvent::IncomingRoster(envelope) => match admit_roster(state, &envelope) {
            Ok((_, effects)) => effects,
            Err(e) => vec![RosterEffect::Rejected(e)],
        },
    }
}

/// Pure exhaustive reducer for Doc 0 & Doc 1 Roster transitions.
pub fn step(mut state: RosterState, event: RosterEvent) -> (RosterState, Vec<RosterEffect>) {
    let effs = step_mut(&mut state, event);
    (state, effs)
}

fn admit_roster(
    state: &mut RosterState,
    envelope: &SignedEnvelope,
) -> Result<(RosterBody, Vec<RosterEffect>), RosterError> {
    envelope.check_size()?;
    restore_roster(state, envelope)
}

/// Verify and apply a saved roster even if it predates the wire size limit.
pub fn restore_roster(
    state: &mut RosterState,
    envelope: &SignedEnvelope,
) -> Result<(RosterBody, Vec<RosterEffect>), RosterError> {
    apply_roster(state, envelope, |_, _| {})
}

pub(crate) fn apply_roster(
    state: &mut RosterState,
    envelope: &SignedEnvelope,
    prepare: impl FnOnce(&BTreeMap<MemberId, MemberRecord>, &mut BTreeMap<AudienceId, AudienceRecord>),
) -> Result<(RosterBody, Vec<RosterEffect>), RosterError> {
    if envelope.signer != state.service_signer {
        return Err(RosterError::WrongSigner);
    }
    let body: RosterBody = envelope.verify_and_decode(DOMAIN_ROSTER)?;
    if body.network_id != state.network_id {
        return Err(RosterError::WrongNetwork);
    }
    if body.version == 0 {
        return Err(RosterError::ZeroVersion);
    }
    let incoming_hash = *blake3::hash(envelope.payload.as_ref()).as_bytes();
    let effects = apply_body(state, &body, incoming_hash, prepare);
    Ok((body, effects))
}

fn apply_body(
    state: &mut RosterState,
    body: &RosterBody,
    incoming_hash: [u8; 32],
    prepare: impl FnOnce(&BTreeMap<MemberId, MemberRecord>, &mut BTreeMap<AudienceId, AudienceRecord>),
) -> Vec<RosterEffect> {
    let mut notes: Vec<RosterEffect> = Vec::new();
    if body.version < state.version {
        return vec![RosterEffect::Ignored(
            RosterIgnoreReason::OlderOrEqualVersion {
                current: state.version,
                incoming: body.version,
            },
        )];
    }
    if body.version == state.version {
        if state.body_hash == Some(incoming_hash) {
            return vec![RosterEffect::Ignored(
                RosterIgnoreReason::OlderOrEqualVersion {
                    current: state.version,
                    incoming: body.version,
                },
            )];
        }
        // D-7: Same version with two different signed bodies -> warn and pick lowest body hash
        // deterministically so all clients converge regardless of arrival order!
        let warn = RosterEffect::Warning(RosterError::ConflictingVersion {
            version: body.version,
        });
        if state.body_hash.is_some_and(|cur| incoming_hash > cur) {
            return vec![warn];
        }
        notes.push(warn);
    }

    // 1. Deduplicate members statelessly (inactive wins in both orders, warn on duplicate).
    let mut next_members: BTreeMap<MemberId, MemberRecord> = BTreeMap::new();
    for m in &body.members {
        let id = m.member_id;
        if let Some(existing) = next_members.get_mut(&id) {
            notes.push(RosterEffect::Warning(RosterError::DuplicateMember(id)));
            if !m.active {
                existing.active = false;
            }
        } else {
            next_members.insert(id, m.clone());
        }
    }

    // 2. Filter devices statelessly (duplicates: inactive wins (`D-5`); skip unknown-member
    //    orphans and low-order keys; `Unknown` device kind kept with zero rights (`D-2`)).
    let mut next_devices: BTreeMap<DeviceId, DeviceRecord> = BTreeMap::new();
    for d in &body.devices {
        let id = d.device_id;
        if let Some(existing) = next_devices.get_mut(&id) {
            notes.push(RosterEffect::Warning(RosterError::DuplicateDevice(id)));
            if !d.active {
                existing.active = false;
            }
            continue;
        }
        let bad_reason = match &d.kind {
            DeviceKind::MemberDevice {
                member_id,
                enc_key,
                provenance,
                enrollment_proof,
            } => {
                if !next_members.contains_key(member_id) {
                    Some(RosterError::UnknownMember(*member_id))
                } else if is_low_order_x25519(*enc_key) {
                    Some(RosterError::InvalidEncKey(id))
                } else {
                    let agreed = agreed(
                        state.network_id,
                        id,
                        *member_id,
                        *enc_key,
                        provenance,
                        enrollment_proof.as_ref(),
                    );
                    (!agreed).then_some(RosterError::InvalidEnrollmentProof(id))
                }
            }
            DeviceKind::Fido2Reader {
                member_id, enc_key, ..
            } => {
                if !next_members.contains_key(member_id) {
                    Some(RosterError::UnknownMember(*member_id))
                } else if is_low_order_x25519(*enc_key) {
                    Some(RosterError::InvalidEncKey(id))
                } else if crate::dm::derive_fido2_reader_device_id(
                    state.network_id,
                    *member_id,
                    *enc_key,
                ) != id
                {
                    Some(RosterError::InvalidEnrollmentProof(id))
                } else {
                    None
                }
            }
            DeviceKind::BridgeDevice { enc_key } => {
                is_low_order_x25519(*enc_key).then_some(RosterError::InvalidEncKey(id))
            }
            DeviceKind::BlindPeer | DeviceKind::Unknown(_) => None,
        };
        if let Some(reason) = bad_reason {
            notes.push(RosterEffect::Warning(reason));
            continue;
        }
        next_devices.insert(id, d.clone());
    }

    // 3. Derive effective provenance statelessly from `next_devices` alone.
    //    A missing approver is NEVER an approval: downgrade MemberDevices to ServiceReadmitted,
    //    and drop forged Fido2Readers that lack a valid sibling approval.
    let listed: BTreeMap<DeviceId, &DeviceRecord> =
        next_devices.iter().map(|(&id, d)| (id, d)).collect();
    let mut next_provenance: BTreeMap<DeviceId, DeviceProvenance> = BTreeMap::new();
    let mut approved_by: BTreeMap<DeviceId, Vec<DeviceId>> = BTreeMap::new();
    for (&dev_id, dev) in &next_devices {
        let (DeviceKind::MemberDevice {
            member_id,
            enc_key,
            provenance,
            ..
        }
        | DeviceKind::Fido2Reader {
            member_id,
            enc_key,
            provenance,
        }) = &dev.kind
        else {
            continue;
        };
        let valid = verify_principal_approval_against(
            state.network_id,
            &listed,
            dev_id,
            *member_id,
            *enc_key,
            provenance,
        );
        // It counts once it leads to a first device of the person, below.
        if let Some(approver) = provenance_approver(provenance).filter(|_| valid) {
            approved_by.entry(approver).or_default().push(dev_id);
        }
        next_provenance.insert(dev_id, DeviceProvenance::ServiceReadmitted);
    }
    let first = next_members.values();
    let first = first.flat_map(|m| first_of(m, next_devices.values()));
    let mut confirmed: Vec<DeviceId> = first.collect();
    while let Some(approver) = confirmed.pop() {
        for id in approved_by.remove(&approver).unwrap_or_default() {
            if let DeviceKind::MemberDevice { provenance, .. }
            | DeviceKind::Fido2Reader { provenance, .. } = &next_devices[&id].kind
            {
                next_provenance.insert(id, provenance.clone());
            }
            confirmed.push(id);
        }
    }
    // A service from before emptied the list of a person who was let in again.
    // What their old devices approved is over, and nothing is wrong.
    let over: BTreeSet<DeviceId> = approved_by.into_values().flatten().collect();
    let over = |id: &DeviceId| over.contains(id) && !next_devices[id].active;
    let unapproved: Vec<(DeviceId, bool)> = next_devices
        .iter()
        .filter(|(id, _)| next_provenance.get(id) == Some(&DeviceProvenance::ServiceReadmitted))
        .filter(|(id, _)| !over(id))
        .map(|(&id, d)| (id, matches!(d.kind, DeviceKind::Fido2Reader { .. })))
        .collect();
    for (id, reader) in unapproved {
        if reader || next_devices[&id].is_approved() {
            notes.push(RosterEffect::Warning(
                RosterError::InvalidPrincipalApproval(id),
            ));
        }
        if reader {
            next_devices.remove(&id);
            next_provenance.remove(&id);
        }
    }

    // 4. Filter audiences statelessly (never retaining stale records!).
    let mut next_audiences: BTreeMap<AudienceId, AudienceRecord> = BTreeMap::new();
    let mut seen_audiences: BTreeSet<AudienceId> = BTreeSet::new();
    for aud in &body.audiences {
        let aud_id = aud.audience_id;
        if !seen_audiences.insert(aud_id) {
            notes.push(RosterEffect::AudienceRejected {
                audience_id: aud_id,
                reason: RosterError::DuplicateAudience(aud_id),
            });
            continue;
        }
        if let Some(reason) = validate_audience_stateless(state.network_id, aud) {
            notes.push(RosterEffect::AudienceRejected {
                audience_id: aud_id,
                reason,
            });
            continue;
        }
        next_audiences.insert(aud_id, aud.clone());
    }
    prepare(&next_members, &mut next_audiences);

    // 5. Emit non-blocking cross-version anomaly warnings (D1: warn, still apply newest!).
    for (&dev_id, dev) in &next_devices {
        if let Some(prev) = state.devices.get(&dev_id) {
            if prev.kind != dev.kind && !newly_approved(&prev.kind, &dev.kind) {
                notes.push(RosterEffect::Warning(RosterError::DeviceRecordChanged(
                    dev_id,
                )));
            }
            if !state.is_device_active(dev_id) && dev.active {
                notes.push(RosterEffect::Warning(
                    RosterError::RevokedDeviceReactivated(dev_id),
                ));
            }
        }
    }
    for (&aud_id, aud) in &next_audiences {
        if let Some(prev) = state.audiences.get(&aud_id) {
            if prev.kind() != aud.kind() {
                notes.push(RosterEffect::Warning(RosterError::AudienceKindChanged(
                    aud_id,
                )));
            }
            if aud.kind() == AudienceKind::Dm && aud_id.is_group_dm_id() {
                let prev_set: BTreeSet<MemberId> = prev.members.iter().copied().collect();
                if aud.members.iter().any(|m| !prev_set.contains(m)) {
                    notes.push(RosterEffect::Warning(RosterError::DmAudienceExpanded(
                        aud_id,
                    )));
                }
            }
        }
    }

    let prev_readers: BTreeMap<AudienceId, BTreeSet<DeviceId>> = state
        .audiences
        .keys()
        .map(|&aud| (aud, state.active_readers(aud)))
        .collect();
    let prev_active_devices: BTreeSet<DeviceId> = state
        .devices
        .keys()
        .copied()
        .filter(|&id| state.is_device_active(id))
        .collect();

    state.version = body.version;
    state.body_hash = Some(incoming_hash);
    state.members = next_members;
    state.devices = next_devices;
    state.verified_provenance = next_provenance;
    state.audiences = next_audiences;

    let mut all_audiences: BTreeSet<AudienceId> = prev_readers.keys().copied().collect();
    all_audiences.extend(state.audiences.keys().copied());

    let mut added_readers = BTreeMap::new();
    let mut removed_readers = BTreeMap::new();
    for aud in all_audiences {
        let before = prev_readers.get(&aud).cloned().unwrap_or_default();
        let after = state.active_readers(aud);
        let added: BTreeSet<DeviceId> = after.difference(&before).copied().collect();
        let removed: BTreeSet<DeviceId> = before.difference(&after).copied().collect();
        if !added.is_empty() {
            added_readers.insert(aud, added);
        }
        if !removed.is_empty() {
            removed_readers.insert(aud, removed);
        }
    }

    let revoked_devices: BTreeSet<DeviceId> = prev_active_devices
        .into_iter()
        .filter(|&id| !state.is_device_active(id))
        .collect();

    notes.push(RosterEffect::Applied {
        version: body.version,
        added_readers,
        removed_readers,
        revoked_devices,
    });
    notes
}
