//! Shared deterministic roster & identity builder for `lalia-proto` and `lalia-node` test suites.

use ed25519_dalek::SigningKey;
use lalia_proto::ids::{AudienceId, DeviceId, EventId, MemberId, NetworkId, X25519Public};
use lalia_proto::roster::{
    AudienceKind, AudienceRecord, DeviceKind, DeviceProvenance, DeviceRecord, MemberRecord, Role,
    RosterBody, sign_device_enrollment, sign_principal_approval, sign_roster,
};
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::wire::SignedEnvelope;

#[allow(dead_code)]
pub fn seed_sk(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

#[allow(dead_code)]
pub fn seed_dev(seed: u8) -> DeviceId {
    DeviceId::from_bytes(seed_sk(seed).verifying_key().to_bytes())
}

#[allow(dead_code)]
pub fn seed_enc(seed: u8) -> X25519Secret {
    X25519Secret::from_bytes([seed.wrapping_add(100); 32])
}

#[allow(dead_code)]
pub fn seed_enc_pub(seed: u8) -> X25519Public {
    seed_enc(seed).public_key()
}

#[allow(dead_code)]
pub fn seed_member(seed: u8) -> MemberId {
    MemberId::from_bytes([seed; 32])
}

#[allow(dead_code)]
pub fn seed_aud(seed: u8) -> AudienceId {
    let mut b = [seed; 32];
    b[0] = lalia_proto::ids::AUDIENCE_TAG_CHANNEL;
    AudienceId::from_bytes(b)
}

#[allow(dead_code)]
pub fn seed_event(n: u64) -> EventId {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&n.to_be_bytes());
    EventId::from_bytes(b)
}

#[derive(minicbor::Encode)]
#[cbor(map)]
struct Left {
    #[n(0)]
    audience: AudienceId,
    #[n(1)]
    person: MemberId,
    #[n(90)]
    unknown: Option<u64>,
}

/// Without a value these are the exact bytes the product signs. A value fills
/// a field of a newer format: readers ignore it, but the record has its own id.
#[allow(dead_code)]
pub fn signed_left(
    signer: u8,
    audience: AudienceId,
    person: u8,
    unknown: Option<u64>,
) -> SignedEnvelope {
    let left = Left {
        audience,
        person: seed_member(person),
        unknown,
    };
    SignedEnvelope::sign(&seed_sk(signer), lalia_proto::trust::DOMAIN_LEFT, &left).unwrap()
}

/// Concise builder for valid signed `RosterBody` fixtures across test suites (`#146`).
#[allow(dead_code)]
#[derive(Clone)]
pub struct TestRosterBuilder {
    pub network_id: NetworkId,
    pub service_sk: SigningKey,
    pub version: u64,
    pub members: Vec<MemberRecord>,
    pub devices: Vec<DeviceRecord>,
    pub audiences: Vec<AudienceRecord>,
}

#[allow(dead_code)]
impl TestRosterBuilder {
    pub fn new(network_id: NetworkId, service_seed: u8) -> Self {
        Self {
            network_id,
            service_sk: seed_sk(service_seed),
            version: 1,
            members: Vec::new(),
            devices: Vec::new(),
            audiences: Vec::new(),
        }
    }

    pub fn version(mut self, v: u64) -> Self {
        self.version = v;
        self
    }

    pub fn member(mut self, seed: u8, role: Role, active: bool) -> Self {
        self.members.push(MemberRecord {
            first: Vec::new(),
            member_id: seed_member(seed),
            role,
            active,
            display_name: Some(format!("member-{seed}")),
        });
        self
    }

    /// A device by login. The person's first one is named, like the signer does.
    pub fn device(mut self, dev_seed: u8, member_seed: u8, active: bool) -> Self {
        let mut people = self.members.iter_mut();
        if let Some(person) = people.find(|m| m.member_id == seed_member(member_seed))
            && person.first.is_empty()
        {
            person.first.push(seed_dev(dev_seed));
        }
        let proof = sign_device_enrollment(
            &seed_sk(dev_seed),
            self.network_id,
            seed_member(member_seed),
            seed_enc_pub(dev_seed),
        )
        .expect("sign device enrollment");
        self.devices.push(DeviceRecord {
            device_id: seed_dev(dev_seed),
            kind: DeviceKind::MemberDevice {
                member_id: seed_member(member_seed),
                enc_key: seed_enc_pub(dev_seed),
                provenance: DeviceProvenance::ServiceReadmitted,
                enrollment_proof: Some(proof),
            },
            active,
        });
        self
    }

    /// A device whose encryption key gives every sender the same secret.
    /// No roster may list it.
    pub fn broken_device(mut self, dev_seed: u8, member_seed: u8) -> Self {
        let enc_key = X25519Public::from_bytes([0; 32]);
        let member_id = seed_member(member_seed);
        let proof = sign_device_enrollment(&seed_sk(dev_seed), self.network_id, member_id, enc_key)
            .expect("sign device enrollment");
        self.devices.push(DeviceRecord {
            device_id: seed_dev(dev_seed),
            kind: DeviceKind::MemberDevice {
                member_id,
                enc_key,
                provenance: DeviceProvenance::ServiceReadmitted,
                enrollment_proof: Some(proof),
            },
            active: true,
        });
        self
    }

    pub fn approved_device(
        mut self,
        dev_seed: u8,
        member_seed: u8,
        approver_seed: u8,
        active: bool,
    ) -> Self {
        let proof = lalia_proto::roster::sign_device_enrollment_with_approver(
            &seed_sk(dev_seed),
            self.network_id,
            seed_member(member_seed),
            seed_enc_pub(dev_seed),
            Some(seed_dev(approver_seed)),
        )
        .expect("sign device enrollment");
        let prov = sign_principal_approval(
            &seed_sk(approver_seed),
            self.network_id,
            seed_member(member_seed),
            seed_dev(dev_seed),
            seed_enc_pub(dev_seed),
        )
        .expect("sign principal approval");
        self.devices.push(DeviceRecord {
            device_id: seed_dev(dev_seed),
            kind: DeviceKind::MemberDevice {
                member_id: seed_member(member_seed),
                enc_key: seed_enc_pub(dev_seed),
                provenance: prov,
                enrollment_proof: Some(proof),
            },
            active,
        });
        self
    }

    pub fn audience(mut self, aud: AudienceId, _kind: AudienceKind, member_seeds: &[u8]) -> Self {
        let is_channel = aud.is_channel_id();
        self.audiences.push(AudienceRecord {
            audience_id: aud,
            members: member_seeds.iter().map(|&s| seed_member(s)).collect(),
            bridged: is_channel.then_some(false),
            initial_name: is_channel.then(|| "General".to_owned()),
            archived: None,
            dm_nonce: None,
            original_members: None,
        });
        self
    }

    pub fn group_dm(
        mut self,
        nonce: [u8; 32],
        orig_member_seeds: &[u8],
        current_member_seeds: &[u8],
    ) -> Self {
        let mut orig: Vec<MemberId> = orig_member_seeds.iter().map(|&s| seed_member(s)).collect();
        orig.sort();
        orig.dedup();
        let aud = lalia_proto::dm::derive_group_dm_id(self.network_id, nonce, &orig);
        self.audiences.push(AudienceRecord {
            audience_id: aud,
            members: current_member_seeds
                .iter()
                .map(|&s| seed_member(s))
                .collect(),
            bridged: None,
            initial_name: None,
            archived: None,
            dm_nonce: Some(minicbor::bytes::ByteArray::from(nonce)),
            original_members: Some(orig),
        });
        self
    }

    pub fn body(&self) -> RosterBody {
        RosterBody {
            network_id: self.network_id,
            version: self.version,
            members: self.members.clone(),
            devices: self.devices.clone(),
            audiences: self.audiences.clone(),
        }
    }

    pub fn sign(&self) -> SignedEnvelope {
        sign_roster(&self.service_sk, &self.body()).expect("sign test roster")
    }
}
