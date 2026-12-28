//! The network of one roster, whose keys are the numbers of its devices.
use ed25519_dalek::SigningKey;
use lalia_proto::ids::{AUDIENCE_TAG_CHANNEL, AudienceId, DeviceId, MemberId, NetworkId};
use lalia_proto::roster::{
    AudienceRecord, DeviceKind, DeviceProvenance, DeviceRecord, MemberRecord, Role, RosterBody,
    sign_device_enrollment, sign_roster,
};
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::wire::SignedEnvelope;

pub const SERVICE: u8 = 250;

pub fn network() -> NetworkId {
    NetworkId::from_bytes([8; 32])
}

pub fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

pub fn device(seed: u8) -> DeviceId {
    DeviceId::from_bytes(key(seed).verifying_key().to_bytes())
}

/// One device per member. Member 1 is this node.
pub fn roster(version: u64, devices: &[(u8, bool)], room: &[u8]) -> SignedEnvelope {
    roster_with_owners(version, devices, room, |seed| seed)
}

pub fn roster_with_owners(
    version: u64,
    devices: &[(u8, bool)],
    room: &[u8],
    owner: impl Fn(u8) -> u8,
) -> SignedEnvelope {
    let member = |seed| MemberId::from_bytes([seed; 32]);
    let mut channel = [1; 32];
    channel[0] = AUDIENCE_TAG_CHANNEL;
    let members = devices
        .iter()
        .filter(|&&(seed, _)| owner(seed) == seed)
        .map(|&(seed, _)| MemberRecord {
            first: vec![device(seed)],
            member_id: member(seed),
            role: if seed == 1 {
                Role::Founder
            } else {
                Role::Member
            },
            active: true,
            display_name: None,
        });
    let records = devices.iter().map(|&(seed, active)| {
        let enc_key = X25519Secret::from_bytes([seed; 32]).public_key();
        let proof =
            sign_device_enrollment(&key(seed), network(), member(owner(seed)), enc_key).unwrap();
        DeviceRecord {
            device_id: device(seed),
            kind: DeviceKind::MemberDevice {
                member_id: member(owner(seed)),
                enc_key,
                provenance: DeviceProvenance::ServiceReadmitted,
                enrollment_proof: Some(proof),
            },
            active,
        }
    });
    let body = RosterBody {
        network_id: network(),
        version,
        members: members.collect(),
        devices: records.collect(),
        audiences: vec![AudienceRecord {
            audience_id: AudienceId::from_bytes(channel),
            members: room.iter().map(|&seed| member(seed)).collect(),
            bridged: Some(false),
            initial_name: Some("General".into()),
            archived: None,
            dm_nonce: None,
            original_members: None,
        }],
    };
    sign_roster(&key(SERVICE), &body).unwrap()
}
