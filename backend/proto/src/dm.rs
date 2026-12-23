//! Doc 4: DMs (1:1 & multi-user private chats + direct FIDO2 `hmac-secret` DM recovery).
//!
//! Lean, zero-bloat DM & FIDO2 primitives on top of Doc 1 (`roster` + `sender_keys`):
//! - Deterministic 1:1 DM IDs by sorted member pair (`derive_direct_dm_id`).
//! - Separate domain for group DM IDs (`derive_group_dm_id`).
//! - Discoverable (resident) FIDO2 `hmac-secret` salt & in-RAM X25519 reader-key derivation
//!   with redacting `HmacSecretOutput` (no `Clone`, zeroized on drop) and pure
//!   `verify_fido2_reader` checking active, pinned `Fido2Reader` records.

use std::collections::BTreeSet;
use std::fmt;

use zeroize::{Zeroize, Zeroizing};

use crate::ids::{
    AUDIENCE_TAG_DIRECT_DM, AUDIENCE_TAG_GROUP_DM, AudienceId, DeviceId, MemberId, NetworkId,
    X25519Public,
};
use crate::roster::{DeviceKind, RosterState};
#[cfg(feature = "keys")]
use crate::sender_keys::X25519Secret;

/// Single canonical FIDO2 Relying Party ID used across enrollment, recovery, and UI (F9).
pub const DEFAULT_FIDO2_RP_ID: &str = "lalia.local";

const KDF_DIRECT_DM_ID: &str = "lalia/dm-1to1/v1";
const KDF_GROUP_DM_ID: &str = "lalia/dm-group/v2";
const KDF_FIDO2_SALT: &str = "lalia/fido2-salt/v1";
#[cfg(feature = "keys")]
const KDF_FIDO2_READER_SECRET: &str = "lalia/fido2-reader-x25519/v1";
const KDF_FIDO2_READER_DEVICE_ID: &str = "lalia/fido2-reader-id/v1";

/// Redacting, non-`Clone`, zeroize-on-drop wrapper around raw 32-byte CTAP2 `hmac-secret` output
/// so secrets are never printed via `Debug` or copied around on the stack.
pub struct HmacSecretOutput(Zeroizing<[u8; 32]>);

impl HmacSecretOutput {
    pub fn from_zeroizing(bytes: Zeroizing<[u8; 32]>) -> Self {
        Self(bytes)
    }

    pub fn from_bytes(mut bytes: [u8; 32]) -> Self {
        let out = Zeroizing::new(bytes);
        bytes.zeroize();
        Self(out)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for HmacSecretOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HmacSecretOutput([REDACTED])")
    }
}

/// Deterministic 1:1 DM `AudienceId` deduplicated by sorted member pair (leading byte `0x01`).
pub fn derive_direct_dm_id(network_id: NetworkId, a: MemberId, b: MemberId) -> AudienceId {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let mut input = [0u8; 96];
    input[..32].copy_from_slice(network_id.as_bytes());
    input[32..64].copy_from_slice(lo.as_bytes());
    input[64..96].copy_from_slice(hi.as_bytes());
    let mut out = blake3::derive_key(KDF_DIRECT_DM_ID, &input);
    out[0] = AUDIENCE_TAG_DIRECT_DM;
    AudienceId::from_bytes(out)
}

/// Group DM `AudienceId` committed to `(network_id, nonce, sorted original members)`
/// with leading byte `0x02`. Because the ID commits to the original member set, no
/// roster can add a stranger to an existing group DM (even for an offline device).
pub fn derive_group_dm_id(
    network_id: NetworkId,
    nonce: [u8; 32],
    original_members: &[MemberId],
) -> AudienceId {
    let sorted: BTreeSet<MemberId> = original_members.iter().copied().collect();
    let mut input = Vec::with_capacity(64 + 4 + sorted.len() * 32);
    input.extend_from_slice(network_id.as_bytes());
    input.extend_from_slice(&nonce);
    input.extend_from_slice(&(sorted.len() as u32).to_be_bytes());
    for m in sorted {
        input.extend_from_slice(m.as_bytes());
    }
    let mut out = blake3::derive_key(KDF_GROUP_DM_ID, &input);
    out[0] = AUDIENCE_TAG_GROUP_DM;
    AudienceId::from_bytes(out)
}

/// Deterministic 32-byte CTAP2 `hmac-secret` salt for a member's discoverable (resident) FIDO2
/// credential. Allows a brand-new replacement device after total device loss to recover DMs with
/// ZERO local files or synced enrollment records (Doc 4).
pub fn derive_fido2_salt(network_id: NetworkId, member_id: MemberId) -> [u8; 32] {
    let mut input = [0u8; 64];
    input[..32].copy_from_slice(network_id.as_bytes());
    input[32..64].copy_from_slice(member_id.as_bytes());
    blake3::derive_key(KDF_FIDO2_SALT, &input)
}

/// Derive a FIDO2 reader's X25519 private key strictly in RAM from the direct `libfido2`
/// `hmac-secret` output (zeroizing all intermediate stack buffers; never crosses the UI seam).
#[cfg(feature = "keys")]
pub fn derive_fido2_reader_secret(
    network_id: NetworkId,
    member_id: MemberId,
    hmac_output: &HmacSecretOutput,
) -> X25519Secret {
    let mut material = [0u8; 96];
    material[..32].copy_from_slice(network_id.as_bytes());
    material[32..64].copy_from_slice(member_id.as_bytes());
    material[64..96].copy_from_slice(hmac_output.as_bytes());
    let mut derived = blake3::derive_key(KDF_FIDO2_READER_SECRET, &material);
    material.zeroize();
    let secret = X25519Secret::from_bytes(derived);
    derived.zeroize();
    secret
}

/// Deterministic `DeviceId` identifier for a FIDO2 reader entry in the roster.
pub fn derive_fido2_reader_device_id(
    network_id: NetworkId,
    member_id: MemberId,
    reader_pub: X25519Public,
) -> DeviceId {
    let mut material = [0u8; 96];
    material[..32].copy_from_slice(network_id.as_bytes());
    material[32..64].copy_from_slice(member_id.as_bytes());
    material[64..96].copy_from_slice(reader_pub.as_bytes());
    DeviceId::from_bytes(blake3::derive_key(KDF_FIDO2_READER_DEVICE_ID, &material))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DmError {
    TooFewParticipants,
    InactiveOrUnknownParticipant(MemberId),
    AudienceIdCollision(AudienceId),
    DirectDmCannotBeLeft,
}

impl fmt::Display for DmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooFewParticipants => f.write_str("choose another member for this chat"),
            Self::InactiveOrUnknownParticipant(_) => {
                f.write_str("this person is no longer an active member")
            }
            Self::AudienceIdCollision(id) => write!(f, "conflicting private chat: {id:?}"),
            Self::DirectDmCannotBeLeft => f.write_str("only group chats can be left"),
        }
    }
}

impl std::error::Error for DmError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DmRecoveryError {
    DeviceNotActive,
    NotAMemberDevice,
    ReaderKeyMismatch,
    ReaderRevoked,
    AlreadyRunning,
    Closed,
    Local(String),
}

impl fmt::Display for DmRecoveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DeviceNotActive => "this device is inactive",
            Self::NotAMemberDevice => "this device does not belong to a member",
            Self::ReaderKeyMismatch => "the security key does not match an enrolled reader",
            Self::ReaderRevoked => "the enrolled reader is no longer active",
            Self::AlreadyRunning => "security key recovery is already running",
            Self::Closed => "the session closed during recovery",
            Self::Local(reason) => return f.write_str(reason),
        })
    }
}

impl RosterState {
    /// Only a member device can request a principal approval or recover
    /// history. A reader itself also has an owner, but cannot do either.
    pub fn active_principal(&self, device: DeviceId) -> Result<MemberId, DmRecoveryError> {
        if !self.is_device_active(device) {
            return Err(DmRecoveryError::DeviceNotActive);
        }
        match self.device_kind(device) {
            Some(DeviceKind::MemberDevice { member_id, .. }) => Ok(*member_id),
            _ => Err(DmRecoveryError::NotAMemberDevice),
        }
    }

    pub fn check_reader(
        &self,
        member: MemberId,
        reader: DeviceId,
        public: X25519Public,
    ) -> Result<(), DmRecoveryError> {
        if self.pinned_fido2_reader(reader) != Some((member, public)) {
            return Err(DmRecoveryError::ReaderKeyMismatch);
        }
        if !self.is_device_active(reader) {
            return Err(DmRecoveryError::ReaderRevoked);
        }
        Ok(())
    }
}

/// Consume the assertion and match the derived key against today's roster.
#[cfg(feature = "keys")]
pub fn verify_fido2_reader(
    roster: &RosterState,
    local_device: DeviceId,
    hmac_output: HmacSecretOutput,
) -> Result<(DeviceId, X25519Secret), DmRecoveryError> {
    let member_id = roster.active_principal(local_device)?;
    let secret = derive_fido2_reader_secret(roster.network_id(), member_id, &hmac_output);
    drop(hmac_output);
    let reader_pub = secret.public_key();
    let reader_device = derive_fido2_reader_device_id(roster.network_id(), member_id, reader_pub);
    roster.check_reader(member_id, reader_device, reader_pub)?;
    Ok((reader_device, secret))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnrollmentError {
    DeviceNotActive,
    NoRosterSigner,
    PinRequired,
}

/// Validate FIDO2 enrollment prerequisites BEFORE touching the hardware key (F2).
#[cfg(feature = "keys")]
pub fn check_fido2_enroll_eligibility(
    device_active: bool,
    signer_available: bool,
    has_pin: bool,
) -> Result<(), EnrollmentError> {
    if !device_active {
        return Err(EnrollmentError::DeviceNotActive);
    }
    if !signer_available {
        return Err(EnrollmentError::NoRosterSigner);
    }
    if !has_pin {
        return Err(EnrollmentError::PinRequired);
    }
    Ok(())
}
