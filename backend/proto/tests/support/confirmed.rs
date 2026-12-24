//! Which devices of a person are confirmed, told in another way than the
//! roster does it: as a set that only grows, carried from roster to roster.

use ed25519_dalek::SigningKey;
use lalia_proto::ids::{DeviceId, MemberId};
use lalia_proto::roster::*;
use minicbor::bytes::ByteArray;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct Confirmed {
    pub devices: BTreeSet<DeviceId>,
    /// Oldest first.
    pub first: BTreeMap<MemberId, Vec<DeviceId>>,
    out: BTreeSet<MemberId>,
}

impl Confirmed {
    /// After each signed roster. An approval counts. A person whose only
    /// active device is not confirmed goes on with that one. A person who was
    /// removed and let in again has none until then.
    pub fn follow(&mut self, body: &RosterBody) {
        for m in &body.members {
            if !m.active {
                self.out.insert(m.member_id);
            } else if self.out.remove(&m.member_id) {
                self.first.remove(&m.member_id);
            }
        }
        let mut active: BTreeMap<MemberId, Vec<DeviceId>> = BTreeMap::new();
        for d in &body.devices {
            if d.is_approved() {
                self.devices.insert(d.device_id);
            }
            if let DeviceKind::MemberDevice { member_id, .. } = d.kind
                && d.active
            {
                active.entry(member_id).or_default().push(d.device_id);
            }
        }
        for (person, own) in active {
            if let [only] = own[..]
                && self.devices.insert(only)
            {
                self.first.entry(person).or_default().push(only);
            }
        }
    }

    pub fn has(&self, device: DeviceId) -> bool {
        self.devices.contains(&device)
    }
}

/// Whether `wish` is the signature that this device makes for the other one,
/// as the roster has it. Signatures of one key over one text are always equal.
pub fn honest_yes(
    body: &RosterBody,
    by: &SigningKey,
    other: DeviceId,
    wish: &ByteArray<64>,
) -> bool {
    // Nobody confirms themselves.
    if other.as_bytes() == by.verifying_key().as_bytes() {
        return false;
    }
    let found = body.devices.iter().find(|d| d.device_id == other);
    let Some(DeviceKind::MemberDevice {
        member_id, enc_key, ..
    }) = found.map(|d| &d.kind)
    else {
        return false;
    };
    let made = sign_principal_approval(by, body.network_id, *member_id, other, *enc_key);
    let DeviceProvenance::PrincipalApproved { signature, .. } = made.unwrap() else {
        panic!("not an approval")
    };
    signature == *wish
}
