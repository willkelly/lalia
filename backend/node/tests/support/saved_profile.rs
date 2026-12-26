//! Synthetic, isolated membership for the saved-state devices and benchmarks.
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, NetworkId};
use lalia_proto::roster::{AudienceKind, Role};

#[path = "../../../test_common.rs"]
pub mod common;
use common::*;

/// The one device that belongs to nobody. No synthetic roster has a member's
/// device by this number where entries are written.
pub const BRIDGE: u8 = 8;

// Devices 1 and 3 belong to the same member in every synthetic roster.
pub fn fixture_author(device: DeviceId) -> AuthorId {
    static OUTSIDE: std::sync::LazyLock<DeviceId> = std::sync::LazyLock::new(|| seed_dev(BRIDGE));
    if device == *OUTSIDE {
        return AuthorId::Device(device);
    }
    static DEVICES: std::sync::LazyLock<[DeviceId; 4]> =
        std::sync::LazyLock::new(|| [1, 2, 3, 4].map(seed_dev));
    let [local, remote, sibling, second] = *DEVICES;
    let member = if device == remote || device == second {
        2
    } else {
        assert!(
            device == local || device == sibling,
            "unknown synthetic device"
        );
        1
    };
    AuthorId::Member(seed_member(member))
}

pub fn network() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}
pub fn personal() -> AudienceId {
    lalia_proto::chat::derive_personal_replica_id(network(), seed_member(1))
}
pub fn roster(
    chats: &[AudienceId],
    version: u64,
    denied: impl Fn(AudienceId) -> bool,
) -> lalia_proto::wire::SignedEnvelope {
    let mut roster = TestRosterBuilder::new(network(), 250)
        .version(version)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, 2, true)
        // Siblings can exchange Personal entries only after approval.
        // Device 1 enrolled device 3, so both can share their own posts.
        .approved_device(3, 1, 1, true);
    for &chat in chats {
        if chat == personal() {
            if !denied(chat) {
                roster = roster.audience(chat, AudienceKind::Personal, &[1]);
            }
            continue;
        }
        roster = roster.audience(
            chat,
            AudienceKind::Channel,
            if denied(chat) { &[2] } else { &[1, 2] },
        );
    }
    roster.sign()
}
