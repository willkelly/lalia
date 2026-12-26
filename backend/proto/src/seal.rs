//! Signed history seals, entry envelope hashes and sealer authorization.

use ed25519_dalek::SigningKey;
use minicbor::{Decode, Encode};

use crate::ids::{AudienceId, DeviceId, EntryHash, EventId, NetworkId};
use crate::roster::{AudienceKind, RosterState};
use crate::wire::{SignedEnvelope, WireError};

pub const DOMAIN_HISTORY_SEAL: &str = "lalia/history-seal/v1";

/// Z1: Domain-separated BLAKE3 hash committing to the exact signed entry envelope bytes
/// (domain, signer, signature, and encrypted payload) so a revoked key holder cannot re-sign a
/// sealed `EventId` with different ciphertext and fool late devices.
pub fn entry_envelope_hash(envelope: &SignedEnvelope) -> EntryHash {
    let mut h = blake3::Hasher::new_derive_key("lalia/entry-envelope-hash/v1");
    h.update(&(envelope.domain.len() as u64).to_be_bytes());
    h.update(envelope.domain.as_bytes());
    h.update(envelope.signer.as_bytes());
    h.update(envelope.signature.as_ref());
    h.update(&(envelope.payload.len() as u64).to_be_bytes());
    h.update(envelope.payload.as_ref());
    EntryHash::from_bytes(*h.finalize().as_bytes())
}

/// Length of exactly the signed contents fed to `entry_envelope_hash`.
/// Additive fields of the outer map neither change the id nor consume room.
pub fn signed_content_len(envelope: &SignedEnvelope) -> usize {
    8 + envelope.domain.len()
        + DeviceId::LEN
        + envelope.signature.len()
        + 8
        + envelope.payload.len()
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct HistorySealBody {
    #[n(0)]
    pub network_id: NetworkId,
    #[n(1)]
    pub audience_id: AudienceId,
    #[n(2)]
    pub revoked_device: DeviceId,
    /// Optional 0-based chunk index when splitting large sealed entry lists by range.
    #[n(3)]
    pub chunk_index: Option<u32>,
    // Field `#[n(4)]` (legacy unhashed `event_ids`) is RETIRED (Z1): never reuse tag 4.
    /// Z1: Exact `(EventId, EntryHash)` pairs signed by `revoked_device` that this sealer
    /// accepted (before revocation or via an earlier valid seal).
    #[n(5)]
    pub sealed_entries: Vec<(EventId, EntryHash)>,
}

pub fn sign_history_seal(
    sealer_key: &SigningKey,
    body: &HistorySealBody,
) -> Result<SignedEnvelope, WireError> {
    SignedEnvelope::sign(sealer_key, DOMAIN_HISTORY_SEAL, body)
}

/// Authorized sealers for `(audience_id, revoked_device)` (`D4`):
/// - In a `Dm`: an active `MemberDevice` of ANY current participant (`can_author`),
///   so lost-last-device DM history can be sealed by the DM partner.
/// - In a `Channel` / `Personal`: `revoked_device`'s member's other active `MemberDevice`s (with
///   read access to `audience_id`) OR a device that acts with the rights of an admin (for
///   channels).
///
/// Everywhere the sealer has to be confirmed, with the one exception in `RosterState::vouches`.
/// Ordinary non-admin members in a channel can NEVER seal someone else's posts.
pub fn can_seal(
    roster: &RosterState,
    sealer_device: DeviceId,
    revoked_device: DeviceId,
    audience_id: AudienceId,
) -> bool {
    if sealer_device == revoked_device
        || !roster.is_device_active(sealer_device)
        || !roster.is_known_device(revoked_device)
    {
        return false;
    }
    let Some(sealer_member) = roster.device_owner(sealer_device) else {
        return false;
    };
    if roster.audience_kind(audience_id) == Some(AudienceKind::Dm) {
        return roster
            .device_owner(revoked_device)
            .is_some_and(|person| roster.vouches(sealer_device, person))
            && roster.can_author(sealer_device, audience_id);
    }
    let manages = roster.manages(sealer_device);
    if !roster.can_read(sealer_device, audience_id)
        && !(manages && roster.audience_kind(audience_id) == Some(AudienceKind::Channel))
    {
        return false;
    }
    let same_member = roster.device_owner(revoked_device) == Some(sealer_member);
    manages || same_member && roster.vouches(sealer_device, sealer_member)
}
