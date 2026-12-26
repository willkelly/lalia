//! What a Discord bridge may change in the roster: doc/design/bridge-service.md.
use crate::ids::{AudienceId, DeviceId, NetworkId, derive_channel_id};
use crate::roster::{AudienceRecord, DeviceKind, DeviceRecord, RosterBody, RosterError};
use crate::wire::{MAX_RECORD_BYTES, WireError, encode};
use std::collections::BTreeSet;

/// Channels never leave a roster, and everybody is in each of them. A roster
/// with this many of the longest names, made by a bridge, still has room for
/// fifty people with three devices each.
pub const MAX_MIRRORED: usize = 80;
/// What a bridge may fill of a roster, so that people always find room.
const MIRROR_ROOM: usize = MAX_RECORD_BYTES / 2;

/// The channel in Lalia for one on Discord.
pub fn mirrored_channel(network: NetworkId, discord: u64) -> AudienceId {
    let name = [b"lalia/discord-channel/v1/", &discord.to_be_bytes()[..]].concat();
    derive_channel_id(network, *blake3::hash(&name).as_bytes())
}

/// All that a bridge can change. The ID is made here and the members are those
/// of the roster, so a bridge reaches no channel of people and lets nobody in.
/// An archived channel stays archived.
pub(crate) fn mirror(
    next: &mut RosterBody,
    bridge: DeviceId,
    discord: u64,
    name: String,
) -> Result<(), RosterError> {
    let active = |d: &DeviceRecord| {
        d.device_id == bridge && d.active && matches!(d.kind, DeviceKind::BridgeDevice { .. })
    };
    if !next.devices.iter().any(active) {
        return Err(RosterError::UnauthorizedActor);
    }
    let audience_id = mirrored_channel(next.network_id, discord);
    let mut channels = next.audiences.iter();
    let there = channels.position(|a| a.audience_id == audience_id);
    // Also those that an admin marked as bridged: they take the same room.
    let mirrored = next.audiences.iter().filter(|a| a.is_bridged()).count();
    match there {
        Some(at) if !next.audiences[at].is_bridged() => return Err(RosterError::UnauthorizedActor),
        None if mirrored >= MAX_MIRRORED => return Err(RosterError::LimitExceeded),
        _ => {}
    }
    let size = |body: &RosterBody| Ok::<_, WireError>(encode(body)?.len());
    let before = size(next)?;
    if let Some(at) = there {
        next.audiences[at].initial_name = Some(name);
    } else {
        let active = next.members.iter().filter(|m| m.active);
        // In the order that every other change of a channel gives them.
        let members: BTreeSet<_> = active.map(|m| m.member_id).collect();
        next.audiences.push(AudienceRecord {
            audience_id,
            members: members.into_iter().collect(),
            bridged: Some(true),
            initial_name: Some(name),
            archived: None,
            dm_nonce: None,
            original_members: None,
        });
    }
    let after = size(next)?;
    if after > before && after > MIRROR_ROOM {
        return Err(RosterError::LimitExceeded);
    }
    Ok(())
}
