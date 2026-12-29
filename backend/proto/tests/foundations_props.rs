#[path = "../../test_common.rs"]
mod test_common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ed25519_dalek::SigningKey;
use hegel::{Hegel, TestCase, generators as gs};
use lalia_proto::ids::{
    AudienceId, BlobHash, DeviceId, EventId, KeyId, MemberId, NetworkId, Nonce, X25519Public,
};
use lalia_proto::roster::{
    self, AudienceKind, AudienceRecord, DeviceKind, DeviceLifecycle, DeviceProvenance,
    DeviceRecord, MemberRecord, Role, RosterBody, RosterEffect, RosterError, RosterEvent,
    RosterIgnoreReason, RosterState, sign_principal_approval, sign_roster,
};
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody};
use lalia_proto::wire::{EnvelopeFields, SignedEnvelope, decode, encode, understood};
use minicbor::bytes::{ByteArray, ByteVec};
use minicbor::{Decoder, Encoder};

fn sk(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn dev_id(seed: u8) -> DeviceId {
    DeviceId::from_bytes(sk(seed).verifying_key().to_bytes())
}

fn enc_sec(seed: u8) -> X25519Secret {
    X25519Secret::from_bytes([seed.wrapping_add(100); 32])
}

fn enc_pub(seed: u8) -> X25519Public {
    enc_sec(seed).public_key()
}

fn mem_id(n: u8) -> MemberId {
    MemberId::from_bytes([n; 32])
}

fn aud_id(n: u8) -> AudienceId {
    let mut b = [n; 32];
    b[0] = lalia_proto::ids::AUDIENCE_TAG_CHANNEL;
    AudienceId::from_bytes(b)
}

fn dm_aud_id() -> AudienceId {
    lalia_proto::dm::derive_group_dm_id(net_id(), [2; 32], &[mem_id(1), mem_id(2)])
}

fn net_id() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}

fn ev_id(n: u64) -> EventId {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&n.to_le_bytes());
    EventId::from_bytes(b)
}

fn nonce_from(n: u64) -> Nonce {
    let mut b = [0u8; 12];
    b[..8].copy_from_slice(&n.to_le_bytes());
    Nonce::from_bytes(b)
}

fn inject_unknown_cbor_field(map_bytes: &[u8], extra_key: u32, extra_val: &[u8]) -> Vec<u8> {
    let mut dec = Decoder::new(map_bytes);
    let len = dec.map().expect("expected CBOR map").expect("definite map");
    let mut pairs = Vec::with_capacity(len as usize + 1);
    for _ in 0..len {
        let k_start = dec.position();
        dec.skip().unwrap();
        let k_end = dec.position();
        let v_start = dec.position();
        dec.skip().unwrap();
        let v_end = dec.position();
        pairs.push((&map_bytes[k_start..k_end], &map_bytes[v_start..v_end]));
    }
    let mut out = Vec::new();
    let mut enc = Encoder::new(&mut out);
    enc.map(len + 1).unwrap();
    for (k, v) in pairs {
        enc.writer_mut().extend_from_slice(k);
        enc.writer_mut().extend_from_slice(v);
    }
    enc.u32(extra_key).unwrap();
    enc.bytes(extra_val).unwrap();
    out
}

#[hegel::test]
fn wire_unknown_fields_roundtrip_and_verify_signature(tc: TestCase) {
    let extra_key = tc.draw(gs::integers::<u32>().min_value(64).max_value(500));
    let extra_bytes = tc.draw(gs::vecs(gs::integers::<u8>()).max_size(64));
    let ct_bytes = tc.draw(gs::vecs(gs::integers::<u8>()).max_size(64));
    let has_blob = tc.draw(gs::booleans());
    let event_num = tc.draw(gs::integers::<u64>());

    let body = EncryptedEntryBody {
        network_id: net_id(),
        audience_id: aud_id(1),
        event_id: ev_id(event_num),
        key_id: KeyId::from_bytes([9; 16]),
        nonce: nonce_from(event_num),
        ciphertext: ByteVec::from(ct_bytes),
        blob_hash: has_blob.then(|| BlobHash::from_bytes([3; 32])),
        feature: None,
        author_seq: None,
        stream_id: None,
        hour: None,
        erase: Default::default(),
    };

    let raw = encode(&body).unwrap();
    let extended = inject_unknown_cbor_field(&raw, extra_key, &extra_bytes);

    let decoded: EncryptedEntryBody = decode(&extended).unwrap();
    assert_eq!(decoded, body);

    let signer = sk(11);
    let sig = lalia_proto::wire::sign_domain(&signer, DOMAIN_ENTRY, &extended);
    let env = SignedEnvelope::from_fields(EnvelopeFields {
        domain: DOMAIN_ENTRY.to_owned(),
        signer: dev_id(11),
        payload: ByteVec::from(extended),
        signature: ByteArray::from(sig),
    })
    .unwrap();
    let env_wire = encode(&env).unwrap();
    let env_roundtrip: SignedEnvelope = decode(&env_wire).unwrap();
    let verified: EncryptedEntryBody = env_roundtrip.verify_and_decode(DOMAIN_ENTRY).unwrap();
    assert_eq!(verified, body);
}

#[hegel::test]
fn wire_new_reader_decodes_old_record_missing_optional_fields(tc: TestCase) {
    let is_dm = tc.draw(gs::booleans());
    let member_seed = tc.draw(gs::integers::<u8>());
    let aud_seed = tc.draw(gs::integers::<u8>());
    let kind_disc: u32 = if is_dm { 1 } else { 0 };

    // Encode a v0 AudienceRecord CBOR map with ONLY fields 0..=2 (omitting additive field 3 `bridged`).
    let expected_aud = if is_dm {
        lalia_proto::dm::derive_group_dm_id(net_id(), [aud_seed; 32], &[mem_id(member_seed)])
    } else {
        aud_id(aud_seed)
    };
    let mut old_aud = Vec::new();
    {
        let mut enc = Encoder::new(&mut old_aud);
        enc.map(3).unwrap();
        enc.u32(0).unwrap().bytes(expected_aud.as_bytes()).unwrap();
        enc.u32(1).unwrap().u32(kind_disc).unwrap();
        enc.u32(2)
            .unwrap()
            .array(1)
            .unwrap()
            .bytes(&[member_seed; 32])
            .unwrap();
    }
    let decoded_aud: AudienceRecord = decode(&old_aud).unwrap();
    assert_eq!(decoded_aud.audience_id, expected_aud);
    assert_eq!(
        decoded_aud.kind(),
        if is_dm {
            AudienceKind::Dm
        } else {
            AudienceKind::Channel
        }
    );
    assert_eq!(decoded_aud.members, vec![mem_id(member_seed)]);
    assert_eq!(decoded_aud.bridged, None);
    assert!(!decoded_aud.is_bridged());

    // Encode a v0 EncryptedEntryBody CBOR map with ONLY fields 0..=5 (omitting optional field 6 `blob_hash`).
    let ct = tc.draw(gs::vecs(gs::integers::<u8>()).max_size(32));
    let event_num = tc.draw(gs::integers::<u64>());
    let mut old_entry = Vec::new();
    {
        let mut enc = Encoder::new(&mut old_entry);
        enc.map(6).unwrap();
        enc.u32(0).unwrap().bytes(net_id().as_bytes()).unwrap();
        enc.u32(1).unwrap().bytes(&[aud_seed; 32]).unwrap();
        enc.u32(2)
            .unwrap()
            .bytes(ev_id(event_num).as_bytes())
            .unwrap();
        enc.u32(3).unwrap().bytes(&[9u8; 16]).unwrap();
        enc.u32(4)
            .unwrap()
            .bytes(nonce_from(event_num).as_bytes())
            .unwrap();
        enc.u32(5).unwrap().bytes(&ct).unwrap();
    }
    let decoded_entry: EncryptedEntryBody = decode(&old_entry).unwrap();
    assert_eq!(decoded_entry.event_id, ev_id(event_num));
    assert_eq!(decoded_entry.ciphertext.as_slice(), ct.as_slice());
    assert_eq!(decoded_entry.blob_hash, None);
}

#[hegel::test]
fn wire_wrong_types_fail_loudly(tc: TestCase) {
    let bad_kind = tc.draw(gs::integers::<u8>().max_value(3));
    let mut buf = Vec::new();
    let mut enc = Encoder::new(&mut buf);
    match bad_kind {
        0 => {
            enc.array(2).unwrap().u32(1).unwrap().str("oops").unwrap();
        }
        1 => {
            enc.map(5).unwrap();
            enc.u32(0).unwrap().bytes(&[7; 32]).unwrap();
            enc.u32(1).unwrap().str("not-a-u64").unwrap();
            enc.u32(2).unwrap().array(0).unwrap();
            enc.u32(3).unwrap().array(0).unwrap();
            enc.u32(4).unwrap().array(0).unwrap();
        }
        2 => {
            enc.map(5).unwrap();
            enc.u32(0).unwrap().bytes(&[7; 16]).unwrap();
            enc.u32(1).unwrap().u64(1).unwrap();
            enc.u32(2).unwrap().array(0).unwrap();
            enc.u32(3).unwrap().array(0).unwrap();
            enc.u32(4).unwrap().array(0).unwrap();
        }
        _ => {
            enc.map(3).unwrap();
            enc.u32(0).unwrap().bytes(&[1; 32]).unwrap();
            enc.u32(1).unwrap().str("not-a-role").unwrap();
            enc.u32(2).unwrap().bool(true).unwrap();
            assert!(decode::<MemberRecord>(&buf).is_err());
            return;
        }
    }
    assert!(decode::<RosterBody>(&buf).is_err());
}

fn step_roster(state: &mut RosterState, env: SignedEnvelope) -> Vec<RosterEffect> {
    let owned = std::mem::replace(
        state,
        RosterState::new(state.network_id(), state.service_signer()),
    );
    let (next, effs) = roster::step(owned, RosterEvent::IncomingRoster(env));
    *state = next;
    effs
}

/// The roster counts, and exactly this about it is said.
#[track_caller]
fn assert_applied_but(effects: &[RosterEffect], warning: RosterError) {
    let (applied, rest): (Vec<_>, Vec<_>) = effects
        .iter()
        .cloned()
        .partition(|e| matches!(e, RosterEffect::Applied { .. }));
    assert_eq!(applied.len(), 1, "{effects:?}");
    assert_eq!(rest, [RosterEffect::Warning(warning)]);
}

/// Model-based stateful test matching Doc 0 & Doc 1's Roster state table.
/// Any active member device may approve siblings, AND any device (including approvers!)
/// may be revoked; monotonic revocation forbids reactivating revoked or dropped IDs.
struct RosterMachine {
    service_sk: SigningKey,
    sut: RosterState,
    version: u64,
    members: BTreeMap<MemberId, (Role, bool)>,
    devices: BTreeMap<DeviceId, DeviceRecord>,
    device_seeds: BTreeMap<DeviceId, u8>,
    revoked_ever: BTreeSet<DeviceId>,
    audiences: BTreeMap<AudienceId, AudienceRecord>,
    history: Vec<SignedEnvelope>,
    next_seed: u8,
    reached: Reached,
}

/// How often a roster had each of these: a device with another person, one
/// without its person, and a removal beside a bad record.
#[derive(Clone, Default)]
struct Reached(Arc<[AtomicUsize; 3]>);

impl Reached {
    fn add(&self, case: usize) {
        self.0[case].fetch_add(1, Ordering::Relaxed);
    }
}

impl RosterMachine {
    fn new(reached: Reached) -> Self {
        let service_sk = sk(250);
        let service_id = dev_id(250);
        let mut m = Self {
            service_sk,
            sut: RosterState::new(net_id(), service_id),
            version: 0,
            members: BTreeMap::new(),
            devices: BTreeMap::new(),
            device_seeds: BTreeMap::new(),
            revoked_ever: BTreeSet::new(),
            audiences: BTreeMap::new(),
            history: Vec::new(),
            next_seed: 10,
            reached,
        };
        let founder = mem_id(1);
        m.members.insert(founder, (Role::Founder, true));
        let founder_dev = DeviceRecord {
            device_id: dev_id(1),
            kind: DeviceKind::MemberDevice {
                member_id: founder,
                enc_key: enc_pub(1),
                provenance: DeviceProvenance::ServiceReadmitted,
                enrollment_proof: Some(
                    lalia_proto::roster::sign_device_enrollment(
                        &sk(1),
                        net_id(),
                        founder,
                        enc_pub(1),
                    )
                    .unwrap(),
                ),
            },
            active: true,
        };
        m.devices.insert(founder_dev.device_id, founder_dev);
        m.device_seeds.insert(dev_id(1), 1);
        m.audiences.insert(
            aud_id(1),
            AudienceRecord {
                audience_id: aud_id(1),
                members: vec![founder],
                bridged: Some(false),
                initial_name: None,
                archived: None,
                dm_nonce: None,
                original_members: None,
            },
        );
        let effs = m.commit_model_roster();
        assert!(matches!(effs.as_slice(), [RosterEffect::Applied { .. }]));
        m
    }

    fn build_body(&self, version: u64) -> RosterBody {
        RosterBody {
            network_id: net_id(),
            version,
            members: self
                .members
                .iter()
                .map(|(&member_id, &(role, active))| MemberRecord {
                    first: vec![self.first(member_id)],
                    member_id,
                    role,
                    active,
                    display_name: None,
                })
                .collect(),
            devices: self.devices.values().cloned().collect(),
            audiences: self.audiences.values().cloned().collect(),
        }
    }

    fn commit_model_roster(&mut self) -> Vec<RosterEffect> {
        self.version += 1;
        let body = self.build_body(self.version);
        let env = sign_roster(&self.service_sk, &body).unwrap();
        let effs = step_roster(&mut self.sut, env.clone());
        self.history.push(env);
        self.beside_orphans(effs)
    }

    /// The one device by login of a person has the seed of the person.
    fn first(&self, person: MemberId) -> DeviceId {
        let mut seeds = 1..self.next_seed;
        dev_id(seeds.find(|&seed| mem_id(seed) == person).unwrap())
    }

    /// Whether the approvals lead from the first device to this one.
    fn rooted(&self, device: DeviceId) -> bool {
        let mut at = device;
        loop {
            let (DeviceKind::MemberDevice {
                member_id,
                provenance,
                ..
            }
            | DeviceKind::Fido2Reader {
                member_id,
                provenance,
                ..
            }) = &self.devices[&at].kind
            else {
                return true;
            };
            if self.first(*member_id) == at {
                return true;
            }
            match provenance {
                DeviceProvenance::PrincipalApproved { approver, .. }
                    if self.devices.contains_key(approver) =>
                {
                    at = *approver;
                }
                DeviceProvenance::ServiceReadmitted
                | DeviceProvenance::PrincipalApproved { .. }
                | DeviceProvenance::Unknown(_) => return false,
            }
        }
    }

    /// The effects without the warnings that every roster gives here: one for
    /// each device whose approver is no longer listed, and one for each active
    /// device that no first one stands behind any more.
    #[track_caller]
    fn beside_orphans(&self, mut effects: Vec<RosterEffect>) -> Vec<RosterEffect> {
        for (&id, device) in &self.devices {
            if let DeviceKind::MemberDevice {
                provenance: DeviceProvenance::PrincipalApproved { approver, .. },
                ..
            } = &device.kind
                && (!self.devices.contains_key(approver) || device.active && !self.rooted(id))
            {
                let warning = RosterEffect::Warning(RosterError::InvalidPrincipalApproval(id));
                let at = effects.iter().position(|e| *e == warning);
                effects.remove(at.expect("a warning about the missing approver"));
            }
        }
        effects
    }

    fn approve(&mut self, owner_mid: MemberId, approver_seed: u8, is_member_dev: bool) -> DeviceId {
        let seed = self.next_seed;
        self.next_seed += 1;
        let new_dev_id = if is_member_dev {
            dev_id(seed)
        } else {
            lalia_proto::dm::derive_fido2_reader_device_id(net_id(), owner_mid, enc_pub(seed))
        };
        let prov = sign_principal_approval(
            &sk(approver_seed),
            net_id(),
            owner_mid,
            new_dev_id,
            enc_pub(seed),
        )
        .unwrap();
        let kind = if is_member_dev {
            DeviceKind::MemberDevice {
                member_id: owner_mid,
                enc_key: enc_pub(seed),
                provenance: prov,
                enrollment_proof: Some(
                    lalia_proto::roster::sign_device_enrollment_with_approver(
                        &sk(seed),
                        net_id(),
                        owner_mid,
                        enc_pub(seed),
                        Some(dev_id(approver_seed)),
                    )
                    .unwrap(),
                ),
            }
        } else {
            DeviceKind::Fido2Reader {
                member_id: owner_mid,
                enc_key: enc_pub(seed),
                provenance: prov,
            }
        };
        self.devices.insert(
            new_dev_id,
            DeviceRecord {
                device_id: new_dev_id,
                kind,
                active: true,
            },
        );
        self.device_seeds.insert(new_dev_id, seed);
        let effs = self.commit_model_roster();
        assert!(matches!(effs.as_slice(), [RosterEffect::Applied { .. }]));
        let known = self.sut.device_provenance(new_dev_id);
        assert!(
            matches!(known, Some(DeviceProvenance::PrincipalApproved { approver, .. })
                if *approver == dev_id(approver_seed)),
            "{known:?}"
        );
        new_dev_id
    }

    fn revoke(&mut self, victim: DeviceId, drop_from_list: bool) {
        let mut orphaned_readers = Vec::new();
        if drop_from_list {
            self.devices.remove(&victim);
            // Missing approver drops any Fido2Reader whose approver was pruned,
            // and an active one if the approver lost its own.
            for (&did, d) in &self.devices {
                if let DeviceKind::Fido2Reader {
                    provenance: DeviceProvenance::PrincipalApproved { approver, .. },
                    ..
                } = &d.kind
                    && (*approver == victim || d.active && !self.rooted(did))
                {
                    orphaned_readers.push(did);
                }
            }
            for did in &orphaned_readers {
                self.devices.remove(did);
                self.revoked_ever.insert(*did);
            }
        } else {
            self.devices.get_mut(&victim).unwrap().active = false;
        }
        self.revoked_ever.insert(victim);
        let effs = self.commit_model_roster();
        let applied = effs.iter().find_map(|e| match e {
            RosterEffect::Applied {
                revoked_devices, ..
            } => Some(revoked_devices),
            _ => None,
        });
        let revoked_devices = applied.expect("expected Applied");
        assert!(revoked_devices.contains(&victim));
        let expected_lc = if drop_from_list {
            DeviceLifecycle::New
        } else {
            DeviceLifecycle::Revoked
        };
        assert_eq!(self.sut.device_lifecycle(victim), expected_lc);
    }

    /// Nobody makes a removed device active again unnoticed.
    fn reactivate(&self, victim: DeviceId) {
        let cur_body = self.build_body(self.version);
        let mut body = self.build_body(self.version + 1);
        body.devices
            .iter_mut()
            .find(|d| d.device_id == victim)
            .unwrap()
            .active = true;
        // Signer-side `propose_request` rejects re-adding a revoked device!
        if let Some(d) = cur_body.devices.iter().find(|d| d.device_id == victim) {
            let mut reactivated = d.clone();
            reactivated.active = true;
            assert!(
                roster::propose_request(
                    &cur_body,
                    roster::RosterActor::Member(mem_id(1)),
                    roster::TypedRosterRequest::AddDevice {
                        device: reactivated,
                        enrollment_proof: None,
                    },
                )
                .is_err()
            );
        }
        // Client-side `step` emits Warning and matches a fresh client identically (D1: zero split!).
        let env = sign_roster(&self.service_sk, &body).unwrap();
        let mut probe = self.sut.clone();
        let effs = step_roster(&mut probe, env.clone());
        // A reader that no first device stands behind any more is left out, so
        // it is refused for that. Any other device is taken with a warning.
        let reader = matches!(self.devices[&victim].kind, DeviceKind::Fido2Reader { .. });
        let left_out = reader && !self.rooted(victim);
        let warning = if left_out {
            RosterError::InvalidPrincipalApproval(victim)
        } else {
            RosterError::RevokedDeviceReactivated(victim)
        };
        assert!(effs.contains(&RosterEffect::Warning(warning)), "{effs:?}");
        if left_out {
            assert!(!probe.is_device_active(victim));
        }
        let mut fresh = RosterState::new(net_id(), dev_id(250));
        step_roster(&mut fresh, env);
        assert_eq!(probe, fresh);
    }

    fn model_can_author(&self, dev: DeviceId, aud: AudienceId) -> bool {
        if self.revoked_ever.contains(&dev) {
            return false;
        }
        let Some(d) = self.devices.get(&dev) else {
            return false;
        };
        if !d.active {
            return false;
        }
        let Some(a) = self.audiences.get(&aud) else {
            return false;
        };
        match &d.kind {
            DeviceKind::MemberDevice { member_id, .. } => {
                self.members.get(member_id).is_some_and(|m| m.1) && a.members.contains(member_id)
            }
            DeviceKind::BridgeDevice { .. } => a.kind() == AudienceKind::Channel && a.is_bridged(),
            DeviceKind::Fido2Reader { .. } | DeviceKind::BlindPeer | DeviceKind::Unknown(_) => {
                false
            }
        }
    }

    fn model_can_read(&self, dev: DeviceId, aud: AudienceId) -> bool {
        if self.revoked_ever.contains(&dev) {
            return false;
        }
        let Some(d) = self.devices.get(&dev) else {
            return false;
        };
        if !d.active {
            return false;
        }
        let Some(a) = self.audiences.get(&aud) else {
            return false;
        };
        match &d.kind {
            DeviceKind::MemberDevice { member_id, .. } => {
                self.members.get(member_id).is_some_and(|m| m.1) && a.members.contains(member_id)
            }
            DeviceKind::Fido2Reader { member_id, .. } => {
                self.members.get(member_id).is_some_and(|m| m.1)
                    && a.kind() == AudienceKind::Dm
                    && a.members.contains(member_id)
            }
            DeviceKind::BridgeDevice { .. } => a.kind() == AudienceKind::Channel && a.is_bridged(),
            DeviceKind::BlindPeer | DeviceKind::Unknown(_) => false,
        }
    }
}

#[hegel::state_machine]
impl RosterMachine {
    #[rule]
    fn admit_member_with_device(&mut self, tc: TestCase) {
        tc.assume(self.next_seed < 80);
        let seed = self.next_seed;
        self.next_seed += 1;
        let role = if tc.draw(gs::booleans()) {
            Role::Admin
        } else {
            Role::Member
        };
        let mid = mem_id(seed);
        self.members.insert(mid, (role, true));
        self.devices.insert(
            dev_id(seed),
            DeviceRecord {
                device_id: dev_id(seed),
                kind: DeviceKind::MemberDevice {
                    member_id: mid,
                    enc_key: enc_pub(seed),
                    provenance: DeviceProvenance::ServiceReadmitted,
                    enrollment_proof: Some(
                        lalia_proto::roster::sign_device_enrollment(
                            &sk(seed),
                            net_id(),
                            mid,
                            enc_pub(seed),
                        )
                        .unwrap(),
                    ),
                },
                active: true,
            },
        );
        self.device_seeds.insert(dev_id(seed), seed);
        self.audiences
            .get_mut(&aud_id(1))
            .unwrap()
            .members
            .push(mid);
        let dm_id = lalia_proto::dm::derive_direct_dm_id(net_id(), mem_id(1), mid);
        self.audiences.insert(
            dm_id,
            AudienceRecord {
                audience_id: dm_id,
                members: vec![mem_id(1), mid],
                bridged: Some(false),
                initial_name: None,
                archived: None,
                dm_nonce: None,
                original_members: None,
            },
        );
        let effs = self.commit_model_roster();
        assert!(matches!(effs.as_slice(), [RosterEffect::Applied { .. }]));
    }

    #[rule]
    fn add_blind_or_bridge_peer(&mut self, tc: TestCase) {
        tc.assume(self.next_seed < 80);
        let seed = self.next_seed;
        self.next_seed += 1;
        let kind = if tc.draw(gs::booleans()) {
            DeviceKind::BlindPeer
        } else {
            DeviceKind::BridgeDevice {
                enc_key: enc_pub(seed),
            }
        };
        self.devices.insert(
            dev_id(seed),
            DeviceRecord {
                device_id: dev_id(seed),
                kind,
                active: true,
            },
        );
        self.device_seeds.insert(dev_id(seed), seed);
        let effs = self.commit_model_roster();
        assert!(matches!(effs.as_slice(), [RosterEffect::Applied { .. }]));
    }

    #[rule]
    fn toggle_channel_bridging(&mut self, _: TestCase) {
        let ch = self.audiences.get_mut(&aud_id(1)).unwrap();
        ch.bridged = Some(!ch.is_bridged());
        let effs = self.commit_model_roster();
        assert!(matches!(effs.as_slice(), [RosterEffect::Applied { .. }]));
    }

    #[rule]
    fn any_active_member_device_approves_sibling(&mut self, tc: TestCase) {
        tc.assume(self.next_seed < 80);
        // Pick ANY active MemberDevice (not just founder!) as approver.
        let approvers: Vec<(DeviceId, MemberId, u8)> = self
            .devices
            .iter()
            .filter_map(|(&id, d)| {
                if !d.active || self.revoked_ever.contains(&id) {
                    return None;
                }
                match &d.kind {
                    DeviceKind::MemberDevice { member_id, .. }
                        if self.members.get(member_id).is_some_and(|m| m.1) && self.rooted(id) =>
                    {
                        self.device_seeds.get(&id).map(|&s| (id, *member_id, s))
                    }
                    _ => None,
                }
            })
            .collect();
        tc.assume(!approvers.is_empty());
        let idx = tc.draw(gs::integers::<usize>().max_value(approvers.len() - 1));
        let (_, owner, approver_seed) = approvers[idx];
        self.approve(owner, approver_seed, tc.draw(gs::booleans()));
    }

    #[rule]
    fn downgrade_invalid_principal_approval_to_service_readmitted(&mut self, tc: TestCase) {
        // Self-approval, wrong-member approver, or bogus Ed25519 signature NEVER reject a
        // service-signed roster; instead they pin effective provenance to ServiceReadmitted.
        tc.assume(self.next_seed < 78);
        let fake_seed = self.next_seed + 100;
        let bad_kind = tc.draw(gs::integers::<u8>().max_value(2));
        let mut body = self.build_body(self.version + 1);
        let bad_prov = match bad_kind {
            0 => sign_principal_approval(
                &sk(fake_seed), // Self-approval MUST downgrade!
                net_id(),
                mem_id(1),
                dev_id(fake_seed),
                enc_pub(fake_seed),
            )
            .unwrap(),
            1 => {
                // Ensure a listed device belonging to a DIFFERENT member (mem_id(99)) is in `body`,
                // confirmed itself: nothing but the other member speaks against its approval.
                let other_m = mem_id(99);
                let other_dev = dev_id(249);
                if !body.members.iter().any(|m| m.member_id == other_m) {
                    body.members.push(MemberRecord {
                        first: vec![other_dev],
                        member_id: other_m,
                        role: Role::Member,
                        active: true,
                        display_name: None,
                    });
                }
                if !body.devices.iter().any(|d| d.device_id == other_dev) {
                    body.devices.push(DeviceRecord {
                        device_id: other_dev,
                        kind: DeviceKind::MemberDevice {
                            member_id: other_m,
                            enc_key: enc_pub(249),
                            provenance: DeviceProvenance::ServiceReadmitted,
                            enrollment_proof: Some(
                                lalia_proto::roster::sign_device_enrollment(
                                    &sk(249),
                                    net_id(),
                                    other_m,
                                    enc_pub(249),
                                )
                                .unwrap(),
                            ),
                        },
                        active: true,
                    });
                }
                sign_principal_approval(
                    &sk(249), // Wrong-member approver MUST downgrade!
                    net_id(),
                    mem_id(1),
                    dev_id(fake_seed),
                    enc_pub(fake_seed),
                )
                .unwrap()
            }
            _ => DeviceProvenance::PrincipalApproved {
                approver: dev_id(1),
                signature: ByteArray::from([0x55; 64]), // Forged sig MUST downgrade!
            },
        };
        let claimed_approver = match &bad_prov {
            DeviceProvenance::PrincipalApproved { approver, .. } => Some(*approver),
            _ => None,
        };
        let mut probe = self.sut.clone();
        body.devices.push(DeviceRecord {
            device_id: dev_id(fake_seed),
            kind: DeviceKind::MemberDevice {
                member_id: mem_id(1),
                enc_key: enc_pub(fake_seed),
                provenance: bad_prov,
                enrollment_proof: Some(
                    lalia_proto::roster::sign_device_enrollment_with_approver(
                        &sk(fake_seed),
                        net_id(),
                        mem_id(1),
                        enc_pub(fake_seed),
                        claimed_approver,
                    )
                    .unwrap(),
                ),
            },
            active: true,
        });
        let env = sign_roster(&self.service_sk, &body).unwrap();
        let effs = step_roster(&mut probe, env);
        assert_applied_but(
            &self.beside_orphans(effs),
            RosterError::InvalidPrincipalApproval(dev_id(fake_seed)),
        );
        assert_eq!(
            probe.device_provenance(dev_id(fake_seed)),
            Some(&DeviceProvenance::ServiceReadmitted)
        );
    }

    /// A device names its approver, or none if it signed in first. Neither the
    /// signer nor a device that reads the roster takes a record that differs.
    #[rule]
    fn a_device_agreed_to_its_own_approver_or_to_none(&mut self, tc: TestCase) {
        let approver = dev_id(1);
        tc.assume(self.devices.contains_key(&approver));
        let seed = 230;
        let approved = tc.draw(gs::booleans());
        let named =
            [None, Some(approver), Some(dev_id(2))][tc.draw(gs::integers::<usize>().max_value(2))];
        let good = named.is_none() || (approved && named == Some(approver));
        let mut body = self.build_body(self.version + 1);
        body.devices.push(DeviceRecord {
            device_id: dev_id(seed),
            kind: DeviceKind::MemberDevice {
                member_id: mem_id(1),
                enc_key: enc_pub(seed),
                provenance: if approved {
                    let key = enc_pub(seed);
                    sign_principal_approval(&sk(1), net_id(), mem_id(1), dev_id(seed), key).unwrap()
                } else {
                    DeviceProvenance::ServiceReadmitted
                },
                enrollment_proof: Some(
                    roster::sign_device_enrollment_with_approver(
                        &sk(seed),
                        net_id(),
                        mem_id(1),
                        enc_pub(seed),
                        named,
                    )
                    .unwrap(),
                ),
            },
            active: true,
        });
        let wrong = RosterError::InvalidEnrollmentProof(dev_id(seed));
        let next = roster::propose_request(
            &body,
            roster::RosterActor::Member(mem_id(1)),
            roster::TypedRosterRequest::AddMember {
                member_id: mem_id(200),
                display_name: None,
            },
        );
        assert_eq!(
            next.err() == Some(wrong.clone()),
            !good,
            "{approved} {named:?}"
        );
        let mut probe = self.sut.clone();
        let effects = step_roster(&mut probe, sign_roster(&self.service_sk, &body).unwrap());
        assert_eq!(effects.contains(&RosterEffect::Warning(wrong)), !good);
        assert_eq!(probe.is_device_active(dev_id(seed)), good);
    }

    #[rule]
    fn revoke_or_drop_any_active_device(&mut self, tc: TestCase) {
        // Allow revoking ANY active device, INCLUDING approvers and founder devices!
        let candidates: Vec<DeviceId> = self
            .devices
            .iter()
            .filter(|(id, d)| d.active && !self.revoked_ever.contains(*id))
            .map(|(&id, _)| id)
            .collect();
        tc.assume(!candidates.is_empty());
        let idx = tc.draw(gs::integers::<usize>().max_value(candidates.len() - 1));
        let victim = candidates[idx];
        let drop_from_list = tc.draw(gs::booleans());
        self.revoke(victim, drop_from_list);
    }

    #[rule]
    fn reject_reactivating_any_revoked_device(&mut self, tc: TestCase) {
        let revoked_in_roster: Vec<DeviceId> = self
            .devices
            .iter()
            .filter(|(_, d)| !d.active)
            .map(|(&id, _)| id)
            .collect();
        tc.assume(!revoked_in_roster.is_empty());
        let idx = tc.draw(gs::integers::<usize>().max_value(revoked_in_roster.len() - 1));
        let victim = revoked_in_roster[idx];
        self.reactivate(victim);
    }

    #[rule]
    fn reject_mutating_seen_device_record(&mut self, tc: TestCase) {
        let candidates: Vec<DeviceId> = self.devices.keys().copied().collect();
        tc.assume(!candidates.is_empty());
        let idx = tc.draw(gs::integers::<usize>().max_value(candidates.len() - 1));
        let target = candidates[idx];
        let cur_body = self.build_body(self.version);
        let mut body = self.build_body(self.version + 1);
        // One bad record must not hold back a removal in the same roster.
        let mut others: Vec<_> = body.devices.iter_mut().collect();
        others.retain(|d| d.device_id != target && self.sut.is_device_active(d.device_id));
        let removed = if others.is_empty() {
            None
        } else {
            let other = tc.draw(gs::integers::<usize>().max_value(others.len() - 1));
            others[other].active = false;
            Some(others[other].device_id)
        };
        let (members, devices) = (&mut body.members, &mut body.devices);
        let d = devices.iter_mut().find(|d| d.device_id == target).unwrap();
        let expected_warn = match &mut d.kind {
            DeviceKind::MemberDevice {
                member_id,
                enc_key,
                provenance,
                ..
            } => {
                let change = tc.draw(gs::integers::<u8>().max_value(3));
                if change == 0 {
                    *enc_key = enc_pub(240);
                    RosterError::InvalidEnrollmentProof(target)
                } else if change == 1 {
                    self.reached.add(0);
                    // The device never agreed to belong to this person.
                    let person = members.iter().map(|m| m.member_id).find(|m| m != member_id);
                    *member_id = person.unwrap_or_else(|| {
                        members.push(MemberRecord {
                            first: Vec::new(),
                            member_id: mem_id(251),
                            role: Role::Member,
                            active: true,
                            display_name: None,
                        });
                        mem_id(251)
                    });
                    RosterError::InvalidEnrollmentProof(target)
                } else if change == 2 {
                    self.reached.add(1);
                    members.retain(|m| m.member_id != *member_id);
                    RosterError::UnknownMember(*member_id)
                } else {
                    let warning = match provenance {
                        DeviceProvenance::PrincipalApproved { approver, .. }
                            if *approver != dev_id(1) =>
                        {
                            RosterError::InvalidEnrollmentProof(target)
                        }
                        DeviceProvenance::PrincipalApproved { .. } => {
                            RosterError::DeviceRecordChanged(target)
                        }
                        // A yes may come later, but this one is wrong.
                        DeviceProvenance::ServiceReadmitted | DeviceProvenance::Unknown(_) => {
                            RosterError::InvalidPrincipalApproval(target)
                        }
                    };
                    *provenance = DeviceProvenance::PrincipalApproved {
                        approver: dev_id(1),
                        signature: ByteArray::from([0u8; 64]),
                    };
                    warning
                }
            }
            DeviceKind::Fido2Reader {
                enc_key,
                provenance,
                ..
            } => {
                if tc.draw(gs::booleans()) {
                    *enc_key = enc_pub(240);
                    RosterError::InvalidEnrollmentProof(target)
                } else {
                    *provenance = DeviceProvenance::PrincipalApproved {
                        approver: dev_id(1),
                        signature: ByteArray::from([0u8; 64]),
                    };
                    RosterError::InvalidPrincipalApproval(target)
                }
            }
            DeviceKind::BridgeDevice { enc_key, .. } => {
                *enc_key = enc_pub(240);
                RosterError::DeviceRecordChanged(target)
            }
            DeviceKind::BlindPeer => {
                d.kind = DeviceKind::BridgeDevice {
                    enc_key: enc_pub(240),
                };
                RosterError::DeviceRecordChanged(target)
            }
            DeviceKind::Unknown(_) => RosterError::DeviceRecordChanged(target),
        };
        let _ = cur_body;
        let env = sign_roster(&self.service_sk, &body).unwrap();
        let mut probe = self.sut.clone();
        let effs = step_roster(&mut probe, env.clone());
        assert!(effs.contains(&RosterEffect::Warning(expected_warn.clone())));
        if let Some(removed) = removed {
            self.reached.add(2);
            assert!(!probe.is_device_active(removed));
        }
        if matches!(
            expected_warn,
            RosterError::InvalidEnrollmentProof(_) | RosterError::UnknownMember(_)
        ) {
            assert!(!probe.is_device_active(target));
            assert_eq!(probe.device_owner(target), None);
            assert_eq!(probe.device_enc_key(target), None);
        }
        let mut fresh = RosterState::new(net_id(), dev_id(250));
        step_roster(&mut fresh, env);
        assert_eq!(probe, fresh);
    }

    #[rule]
    fn reject_expanding_dm_audience(&mut self, tc: TestCase) {
        let dms: Vec<AudienceId> = self
            .audiences
            .values()
            .filter(|a| a.kind() == AudienceKind::Dm)
            .map(|a| a.audience_id)
            .collect();
        tc.assume(!dms.is_empty());
        let idx = tc.draw(gs::integers::<usize>().max_value(dms.len() - 1));
        let dm = dms[idx];
        let cur_body = self.build_body(self.version);
        let mut body = self.build_body(self.version + 1);
        if !body.members.iter().any(|m| m.member_id == mem_id(251)) {
            body.members.push(MemberRecord {
                first: Vec::new(),
                member_id: mem_id(251),
                role: Role::Member,
                active: true,
                display_name: None,
            });
        }
        let aud = body
            .audiences
            .iter_mut()
            .find(|a| a.audience_id == dm)
            .unwrap();
        aud.members.push(mem_id(251));
        let is_direct_dm = {
            let mut found = false;
            let mids: Vec<MemberId> = self.members.keys().copied().collect();
            for i in 0..mids.len() {
                for j in (i + 1)..mids.len() {
                    if lalia_proto::dm::derive_direct_dm_id(net_id(), mids[i], mids[j]) == dm {
                        found = true;
                    }
                }
            }
            found
        };
        let expected_reason = if is_direct_dm {
            RosterError::DirectDmIdSquatted(dm)
        } else {
            RosterError::DmAudienceExpanded(dm)
        };
        assert!(
            roster::propose_request(
                &cur_body,
                roster::RosterActor::Member(mem_id(1)),
                roster::TypedRosterRequest::SetChannelMembers {
                    audience_id: dm,
                    members: aud.members.clone(),
                },
            )
            .is_err()
        );
        let env = sign_roster(&self.service_sk, &body).unwrap();
        let mut probe = self.sut.clone();
        let effs = step_roster(&mut probe, env.clone());
        if is_direct_dm {
            assert!(effs.contains(&RosterEffect::AudienceRejected {
                audience_id: dm,
                reason: expected_reason,
            }));
        } else {
            assert!(effs.contains(&RosterEffect::Warning(expected_reason)));
        }
        let mut fresh = RosterState::new(net_id(), dev_id(250));
        step_roster(&mut fresh, env);
        assert_eq!(probe, fresh);
    }

    #[rule]
    fn direct_dm_lifecycle_and_bad_audience_never_stalls_roster(&mut self, tc: TestCase) {
        let active_mids: Vec<MemberId> = self
            .members
            .iter()
            .filter(|(_, (_, active))| *active)
            .map(|(&m, _)| m)
            .collect();
        tc.assume(active_mids.len() >= 2);
        let a = active_mids[0];
        let b = active_mids[1];
        let dm_ab = lalia_proto::dm::derive_direct_dm_id(net_id(), a, b);
        self.version += 1;
        let mut body = self.build_body(self.version);
        match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => {
                // Create or drop valid 1:1 DM cleanly (D2: dropped 1:1 can be recreated!).
                if self.audiences.contains_key(&dm_ab) {
                    self.audiences.remove(&dm_ab);
                    body.audiences.retain(|x| x.audience_id != dm_ab);
                } else {
                    let rec = AudienceRecord {
                        audience_id: dm_ab,
                        members: vec![a, b],
                        bridged: Some(false),
                        initial_name: None,
                        archived: None,
                        dm_nonce: None,
                        original_members: None,
                    };
                    self.audiences.insert(dm_ab, rec.clone());
                    body.audiences.push(rec);
                }
                let env = sign_roster(&self.service_sk, &body).unwrap();
                let effs = step_roster(&mut self.sut, env.clone());
                assert!(effs.iter().any(|e| matches!(e, RosterEffect::Applied { version, .. } if *version == self.version)));
                self.history.push(env);
            }
            1 => {
                // Squat or strip `dm_ab` with invalid members or Channel kind: roster MUST STILL
                // advance version and filter out the invalid record statelessly (D1/D2)!
                self.audiences.remove(&dm_ab);
                body.audiences.retain(|x| x.audience_id != dm_ab);
                body.audiences.push(AudienceRecord {
                    audience_id: dm_ab,
                    members: vec![a],
                    bridged: Some(false),
                    initial_name: None,
                    archived: None,
                    dm_nonce: None,
                    original_members: None,
                });
                let env = sign_roster(&self.service_sk, &body).unwrap();
                let effs = step_roster(&mut self.sut, env.clone());
                assert!(effs.iter().any(|e| matches!(
                    e,
                    RosterEffect::AudienceRejected { audience_id, .. } if *audience_id == dm_ab
                )));
                assert!(effs.iter().any(|e| matches!(e, RosterEffect::Applied { version, .. } if *version == self.version)));
                self.history.push(env);
            }
            2 => {
                // Duplicate audience in roster body: first wins, duplicate emits AudienceRejected,
                // roster STILL advances version (D1/p5)!
                if let Some(first) = body.audiences.first().cloned() {
                    let dup_id = first.audience_id;
                    body.audiences.push(first);
                    let env = sign_roster(&self.service_sk, &body).unwrap();
                    let effs = step_roster(&mut self.sut, env.clone());
                    assert!(effs.contains(&RosterEffect::AudienceRejected {
                        audience_id: dup_id,
                        reason: RosterError::DuplicateAudience(dup_id),
                    }));
                    assert!(effs.iter().any(|e| matches!(e, RosterEffect::Applied { version, .. } if *version == self.version)));
                    self.history.push(env);
                } else {
                    self.version -= 1;
                }
            }
            _ => {
                // Deactivate a non-founder member while also including a stripped 1:1 DM record:
                // revocation MUST STILL land!
                let non_founder = active_mids
                    .iter()
                    .copied()
                    .find(|m| !matches!(self.members.get(m), Some((Role::Founder, _))));
                if let Some(victim) = non_founder {
                    self.members.get_mut(&victim).unwrap().1 = false;
                    for (&did, dev_rec) in &mut self.devices {
                        let owned = match &dev_rec.kind {
                            DeviceKind::MemberDevice { member_id, .. }
                            | DeviceKind::Fido2Reader { member_id, .. } => *member_id == victim,
                            DeviceKind::BridgeDevice { .. }
                            | DeviceKind::BlindPeer
                            | DeviceKind::Unknown(_) => false,
                        };
                        if owned {
                            dev_rec.active = false;
                            self.revoked_ever.insert(did);
                        }
                    }
                    let mut body2 = self.build_body(self.version);
                    let pair_id = lalia_proto::dm::derive_direct_dm_id(net_id(), a, victim);
                    self.audiences.remove(&pair_id);
                    body2.audiences.retain(|x| x.audience_id != pair_id);
                    body2.audiences.push(AudienceRecord {
                        audience_id: pair_id,
                        members: vec![a],
                        bridged: Some(false),
                        initial_name: None,
                        archived: None,
                        dm_nonce: None,
                        original_members: None,
                    });
                    let env = sign_roster(&self.service_sk, &body2).unwrap();
                    let effs = step_roster(&mut self.sut, env.clone());
                    assert!(effs.iter().any(|e| matches!(e, RosterEffect::Applied { version, .. } if *version == self.version)));
                    self.history.push(env);
                } else {
                    self.version -= 1;
                }
            }
        }
    }

    #[rule]
    fn replay_older_roster_is_ignored(&mut self, tc: TestCase) {
        tc.assume(!self.history.is_empty());
        let idx = tc.draw(gs::integers::<usize>().max_value(self.history.len() - 1));
        let old = self.history[idx].clone();
        let effs = step_roster(&mut self.sut, old);
        assert!(matches!(
            effs.as_slice(),
            [RosterEffect::Ignored(
                RosterIgnoreReason::OlderOrEqualVersion { .. }
            )]
        ));
    }

    #[invariant(always_run)]
    fn sut_matches_model(&self, _: TestCase) {
        assert_eq!(self.sut.version(), self.version);
        for (&mid, &(role, active)) in &self.members {
            assert_eq!(
                self.sut.is_admin(mid),
                active && matches!(role, Role::Founder | Role::Admin)
            );
        }
        for &rev in &self.revoked_ever {
            let expected_lc = if self.devices.contains_key(&rev) {
                DeviceLifecycle::Revoked
            } else {
                DeviceLifecycle::New
            };
            assert_eq!(self.sut.device_lifecycle(rev), expected_lc);
            assert!(!self.sut.is_device_active(rev));
        }
        for &dev in self.devices.keys() {
            for &aud in self.audiences.keys() {
                assert_eq!(
                    self.sut.can_author(dev, aud),
                    self.model_can_author(dev, aud)
                );
                assert_eq!(self.sut.can_read(dev, aud), self.model_can_read(dev, aud));
            }
        }
    }
}

#[test]
fn roster_state_machine_matches_doc1() {
    let reached = Reached::default();
    Hegel::new(|tc| hegel::stateful::machine(RosterMachine::new(reached.clone())).run(tc)).run();
    let reached = reached.0.each_ref().map(|n| n.load(Ordering::Relaxed));
    eprintln!("bad records reached {reached:?}");
    assert!(!reached.contains(&0), "never reached all of {reached:?}");
}

/// A drawn case of the state machine above, found once in many runs.
#[test]
fn a_removed_reader_without_a_first_device_stays_out() {
    let mut machine = RosterMachine::new(Reached::default());
    let phone = machine.approve(mem_id(1), 1, true);
    let phone_seed = machine.device_seeds[&phone];
    let reader = machine.approve(mem_id(1), phone_seed, false);
    machine.revoke(reader, false);
    machine.reactivate(reader);
    // Now nothing leads from the first device to the phone that approved it.
    machine.revoke(dev_id(1), true);
    assert!(!machine.rooted(reader));
    machine.reactivate(reader);
}

/// v1 ok, v2 laptop approves phone,
/// v3 laptop revoked, v4 further roster change MUST succeed (never stuck!).
#[test]
fn revoking_approver_never_stalls_subsequent_rosters() {
    let service_sk = sk(250);
    let mut sut = RosterState::new(net_id(), dev_id(250));
    let alice = mem_id(1);
    let mut body = RosterBody {
        network_id: net_id(),
        version: 1,
        members: vec![MemberRecord {
            first: vec![dev_id(1)],
            member_id: alice,
            role: Role::Founder,
            active: true,
            display_name: None,
        }],
        devices: vec![DeviceRecord {
            device_id: dev_id(1),
            kind: DeviceKind::MemberDevice {
                member_id: alice,
                enc_key: enc_pub(1),
                provenance: DeviceProvenance::ServiceReadmitted,
                enrollment_proof: Some(
                    lalia_proto::roster::sign_device_enrollment(
                        &sk(1),
                        net_id(),
                        alice,
                        enc_pub(1),
                    )
                    .unwrap(),
                ),
            },
            active: true,
        }],
        audiences: vec![AudienceRecord {
            audience_id: aud_id(1),
            members: vec![alice],
            bridged: Some(false),
            initial_name: None,
            archived: None,
            dm_nonce: None,
            original_members: None,
        }],
    };
    assert!(matches!(
        step_roster(&mut sut, sign_roster(&service_sk, &body).unwrap()).as_slice(),
        [RosterEffect::Applied { version: 1, .. }]
    ));

    // v2: laptop (1) approves phone (2).
    body.version = 2;
    let prov = sign_principal_approval(&sk(1), net_id(), alice, dev_id(2), enc_pub(2)).unwrap();
    body.devices.push(DeviceRecord {
        device_id: dev_id(2),
        kind: DeviceKind::MemberDevice {
            member_id: alice,
            enc_key: enc_pub(2),
            provenance: prov,
            enrollment_proof: Some(
                lalia_proto::roster::sign_device_enrollment_with_approver(
                    &sk(2),
                    net_id(),
                    alice,
                    enc_pub(2),
                    Some(dev_id(1)),
                )
                .unwrap(),
            ),
        },
        active: true,
    });
    assert!(matches!(
        step_roster(&mut sut, sign_roster(&service_sk, &body).unwrap()).as_slice(),
        [RosterEffect::Applied { version: 2, .. }]
    ));

    // v3: stolen laptop (1) is revoked.
    body.version = 3;
    body.devices[0].active = false;
    assert!(matches!(
        step_roster(&mut sut, sign_roster(&service_sk, &body).unwrap()).as_slice(),
        [RosterEffect::Applied { version: 3, .. }]
    ));

    // v4: another roster update (e.g. blind peer joins) MUST still succeed!
    body.version = 4;
    body.devices.push(DeviceRecord {
        device_id: dev_id(99),
        kind: DeviceKind::BlindPeer,
        active: true,
    });
    assert!(matches!(
        step_roster(&mut sut, sign_roster(&service_sk, &body).unwrap()).as_slice(),
        [RosterEffect::Applied { version: 4, .. }]
    ));
}

/// A compromised `auth.wilk.dev` cannot
/// rewrite a seen device's provenance (or `enc_key`) and cannot drop & re-add a member
/// to a fixed-membership DM to trick an existing device into auto-resharing old DM keys.
#[test]
fn compromised_service_cannot_rewrite_provenance_or_readd_dm_member() {
    let service_sk = sk(250);
    let mut sut = RosterState::new(net_id(), dev_id(250));
    let alice = mem_id(1);
    let bob = mem_id(2);
    let dm = dm_aud_id();

    // v1: Alice's laptop (1) and Bob (2) are in DM.
    let mut body = RosterBody {
        network_id: net_id(),
        version: 1,
        members: vec![
            MemberRecord {
                first: vec![dev_id(1)],
                member_id: alice,
                role: Role::Founder,
                active: true,
                display_name: None,
            },
            MemberRecord {
                first: vec![dev_id(2)],
                member_id: bob,
                role: Role::Member,
                active: true,
                display_name: None,
            },
        ],
        devices: vec![
            DeviceRecord {
                device_id: dev_id(1),
                kind: DeviceKind::MemberDevice {
                    member_id: alice,
                    enc_key: enc_pub(1),
                    provenance: DeviceProvenance::ServiceReadmitted,
                    enrollment_proof: Some(
                        lalia_proto::roster::sign_device_enrollment(
                            &sk(1),
                            net_id(),
                            alice,
                            enc_pub(1),
                        )
                        .unwrap(),
                    ),
                },
                active: true,
            },
            DeviceRecord {
                device_id: dev_id(2),
                kind: DeviceKind::MemberDevice {
                    member_id: bob,
                    enc_key: enc_pub(2),
                    provenance: DeviceProvenance::ServiceReadmitted,
                    enrollment_proof: Some(
                        lalia_proto::roster::sign_device_enrollment(
                            &sk(2),
                            net_id(),
                            bob,
                            enc_pub(2),
                        )
                        .unwrap(),
                    ),
                },
                active: true,
            },
        ],
        audiences: vec![AudienceRecord {
            audience_id: dm,
            members: vec![alice, bob],
            bridged: Some(false),
            initial_name: None,
            archived: None,
            dm_nonce: Some(minicbor::bytes::ByteArray::from([2u8; 32])),
            original_members: Some(vec![mem_id(1), mem_id(2)]),
        }],
    };
    assert!(matches!(
        step_roster(&mut sut, sign_roster(&service_sk, &body).unwrap()).as_slice(),
        [RosterEffect::Applied { version: 1, .. }]
    ));

    // v2: Compromised service adds ServiceReadmitted device A (12).
    body.version = 2;
    body.devices.push(DeviceRecord {
        device_id: dev_id(12),
        kind: DeviceKind::MemberDevice {
            member_id: alice,
            enc_key: enc_pub(12),
            provenance: DeviceProvenance::ServiceReadmitted,
            enrollment_proof: Some(
                lalia_proto::roster::sign_device_enrollment(&sk(12), net_id(), alice, enc_pub(12))
                    .unwrap(),
            ),
        },
        active: true,
    });
    assert!(matches!(
        step_roster(&mut sut, sign_roster(&service_sk, &body).unwrap()).as_slice(),
        [RosterEffect::Applied { version: 2, .. }]
    ));

    // v3a: Signer-side `propose` rejects rewriting A's provenance; client-side `step` warns and
    // agrees identically with a fresh client (D1: zero client split!).
    let mut bad_prov = body.clone();
    bad_prov.version = 3;
    bad_prov.devices[2].kind = DeviceKind::MemberDevice {
        member_id: alice,
        enc_key: enc_pub(12),
        provenance: DeviceProvenance::PrincipalApproved {
            approver: dev_id(1),
            signature: ByteArray::from([0u8; 64]),
        },
        enrollment_proof: Some(
            lalia_proto::roster::sign_device_enrollment(&sk(12), net_id(), alice, enc_pub(12))
                .unwrap(),
        ),
    };
    let bad_prov_env = sign_roster(&service_sk, &bad_prov).unwrap();
    let mut probe = sut.clone();
    let probe_effs = step_roster(&mut probe, bad_prov_env.clone());
    assert_applied_but(
        &probe_effs,
        RosterError::InvalidPrincipalApproval(dev_id(12)),
    );
    // Invalid signature still downgrades provenance to ServiceReadmitted statelessly on both!
    assert_eq!(
        probe.device_provenance(dev_id(12)),
        Some(&DeviceProvenance::ServiceReadmitted)
    );
    let mut fresh_probe = RosterState::new(net_id(), dev_id(250));
    step_roster(&mut fresh_probe, bad_prov_env);
    assert_eq!(probe, fresh_probe);

    // v3b: Service drops Alice from the DM (shrink is allowed when someone leaves)...
    let mut body_v3 = body.clone();
    body_v3.version = 3;
    body_v3.audiences[0].members = vec![bob];
    assert!(matches!(
        step_roster(&mut sut, sign_roster(&service_sk, &body_v3).unwrap()).as_slice(),
        [RosterEffect::Applied { version: 3, .. }]
    ));

    // v4: ...and tries to re-add Alice to the group DM -> `propose_request` rejects editing a DM;
    // client emits Warning and agrees identically with a fresh client (zero split!).
    let mut body_v4 = body_v3.clone();
    body_v4.version = 4;
    body_v4.audiences[0].members = vec![alice, bob];
    assert!(
        roster::propose_request(
            &body_v3,
            roster::RosterActor::Member(alice),
            roster::TypedRosterRequest::SetChannelMembers {
                audience_id: dm,
                members: vec![alice, bob],
            },
        )
        .is_err()
    );
    let env_v4 = sign_roster(&service_sk, &body_v4).unwrap();
    let effs_v4 = step_roster(&mut sut, env_v4.clone());
    assert!(effs_v4.contains(&RosterEffect::Warning(RosterError::DmAudienceExpanded(dm))));
    assert!(
        effs_v4
            .iter()
            .any(|e| matches!(e, RosterEffect::Applied { version: 4, .. }))
    );
    let mut fresh_v4 = RosterState::new(net_id(), dev_id(250));
    step_roster(&mut fresh_v4, env_v4);
    assert_eq!(sut, fresh_v4);
}

#[test]
fn late_joiner_accepts_roster_after_approver_revoked_or_pruned() {
    let service_sk = sk(250);
    let alice_m = mem_id(1);
    let carol_m = mem_id(3);
    let laptop = dev_id(1);
    let phone = dev_id(10);
    let carol_dev = dev_id(30);

    let approval = sign_principal_approval(&sk(1), net_id(), alice_m, phone, enc_pub(10)).unwrap();

    // Case A: Carol's brand-new device first sees v3 where Alice's laptop is active=false.
    let v3_revoked = RosterBody {
        network_id: net_id(),
        version: 3,
        members: vec![
            MemberRecord {
                first: vec![laptop],
                member_id: alice_m,
                role: Role::Founder,
                active: true,
                display_name: None,
            },
            MemberRecord {
                first: vec![carol_dev],
                member_id: carol_m,
                role: Role::Member,
                active: true,
                display_name: None,
            },
        ],
        devices: vec![
            DeviceRecord {
                device_id: laptop,
                kind: DeviceKind::MemberDevice {
                    member_id: alice_m,
                    enc_key: enc_pub(1),
                    provenance: DeviceProvenance::ServiceReadmitted,
                    enrollment_proof: Some(
                        lalia_proto::roster::sign_device_enrollment(
                            &sk(1),
                            net_id(),
                            alice_m,
                            enc_pub(1),
                        )
                        .unwrap(),
                    ),
                },
                active: false, // Revoked before Carol ever joined!
            },
            DeviceRecord {
                device_id: phone,
                kind: DeviceKind::MemberDevice {
                    member_id: alice_m,
                    enc_key: enc_pub(10),
                    provenance: approval.clone(),
                    enrollment_proof: Some(
                        lalia_proto::roster::sign_device_enrollment_with_approver(
                            &sk(10),
                            net_id(),
                            alice_m,
                            enc_pub(10),
                            Some(laptop),
                        )
                        .unwrap(),
                    ),
                },
                active: true,
            },
            DeviceRecord {
                device_id: carol_dev,
                kind: DeviceKind::MemberDevice {
                    member_id: carol_m,
                    enc_key: enc_pub(30),
                    provenance: DeviceProvenance::ServiceReadmitted,
                    enrollment_proof: Some(
                        lalia_proto::roster::sign_device_enrollment(
                            &sk(30),
                            net_id(),
                            carol_m,
                            enc_pub(30),
                        )
                        .unwrap(),
                    ),
                },
                active: true,
            },
        ],
        audiences: vec![AudienceRecord {
            audience_id: aud_id(1),
            members: vec![alice_m, carol_m],
            bridged: None,
            initial_name: None,
            archived: None,
            dm_nonce: None,
            original_members: None,
        }],
    };
    let mut carol_a = RosterState::new(net_id(), dev_id(250));
    let effs = step_roster(&mut carol_a, sign_roster(&service_sk, &v3_revoked).unwrap());
    assert!(matches!(
        effs.as_slice(),
        [RosterEffect::Applied { version: 3, .. }]
    ));
    assert!(carol_a.is_device_active(phone));
    assert!(!carol_a.is_device_active(laptop));

    // Case B: service pruned the revoked laptop record completely before Carol joined at v4.
    // Roster still applies cleanly, AND missing approver is NEVER treated as a valid approval!
    let mut v4_pruned = v3_revoked;
    v4_pruned.version = 4;
    v4_pruned.devices.retain(|d| d.device_id != laptop);
    let mut carol_b = RosterState::new(net_id(), dev_id(250));
    let effs = step_roster(&mut carol_b, sign_roster(&service_sk, &v4_pruned).unwrap());
    assert_applied_but(&effs, RosterError::InvalidPrincipalApproval(phone));
    assert_eq!(carol_b.version(), 4);
    assert!(carol_b.is_device_active(phone));
    assert_eq!(
        carol_b.device_provenance(phone),
        Some(&DeviceProvenance::ServiceReadmitted)
    );
}

#[test]
fn member_record_display_name_cbor_compat() {
    // Legacy MemberRecord without key 3 decodes with display_name: None.
    let mut legacy = Vec::new();
    {
        let mut e = minicbor::Encoder::new(&mut legacy);
        e.map(3)
            .unwrap()
            .u32(0)
            .unwrap()
            .bytes(mem_id(1).as_bytes())
            .unwrap()
            .u32(1)
            .unwrap()
            .u32(0)
            .unwrap()
            .u32(2)
            .unwrap()
            .bool(true)
            .unwrap();
    }
    let decoded_legacy: MemberRecord = decode(&legacy).unwrap();
    assert_eq!(decoded_legacy.display_name, None);

    // New MemberRecord with key 3 round-trips cleanly.
    let named = MemberRecord {
        first: Vec::new(),
        member_id: mem_id(1),
        role: Role::Founder,
        active: true,
        display_name: Some("Will".to_owned()),
    };
    let bytes = encode(&named).unwrap();
    assert_eq!(decode::<MemberRecord>(&bytes).unwrap(), named);
}

/// Regression: `propose_request()` MUST reject a brand-new `PrincipalApproved` device signed
/// by a REVOKED approver (`active == false`), while keeping already-admitted devices valid after
/// their approver is revoked in a subsequent roster version!
#[test]
fn propose_rejects_revoked_approver_for_new_device_while_keeping_existing() {
    use lalia_proto::roster::{
        RosterActor, TypedRosterRequest, create_initial_roster, propose_request,
        sign_device_enrollment,
    };

    let aud = test_common::seed_aud(88);
    let dev1 = DeviceRecord {
        device_id: dev_id(1),
        kind: DeviceKind::MemberDevice {
            member_id: mem_id(1),
            enc_key: enc_pub(1),
            provenance: DeviceProvenance::ServiceReadmitted,
            enrollment_proof: Some(
                lalia_proto::roster::sign_device_enrollment(
                    &sk(1),
                    net_id(),
                    mem_id(1),
                    enc_pub(1),
                )
                .unwrap(),
            ),
        },
        active: true,
    };
    let proof1 = sign_device_enrollment(&sk(1), net_id(), mem_id(1), enc_pub(1)).unwrap();
    let v1 = create_initial_roster(
        net_id(),
        mem_id(1),
        None,
        dev1,
        proof1,
        vec![AudienceRecord {
            audience_id: aud,
            members: vec![mem_id(1)],
            bridged: Some(false),
            initial_name: Some("General".to_owned()),
            archived: None,
            dm_nonce: None,
            original_members: None,
        }],
    )
    .unwrap();

    // Active dev 1 approves dev 2 -> v2 succeeds.
    let prov2 =
        sign_principal_approval(&sk(1), net_id(), mem_id(1), dev_id(2), enc_pub(2)).unwrap();
    let v2 = propose_request(
        &v1,
        RosterActor::Member(mem_id(1)),
        TypedRosterRequest::AddDevice {
            device: DeviceRecord {
                device_id: dev_id(2),
                kind: DeviceKind::MemberDevice {
                    member_id: mem_id(1),
                    enc_key: enc_pub(2),
                    provenance: prov2,
                    enrollment_proof: Some(
                        lalia_proto::roster::sign_device_enrollment_with_approver(
                            &sk(2),
                            net_id(),
                            mem_id(1),
                            enc_pub(2),
                            Some(dev_id(1)),
                        )
                        .unwrap(),
                    ),
                },
                active: true,
            },
            enrollment_proof: Some(
                lalia_proto::roster::sign_device_enrollment_with_approver(
                    &sk(2),
                    net_id(),
                    mem_id(1),
                    enc_pub(2),
                    Some(dev_id(1)),
                )
                .unwrap(),
            ),
        },
    )
    .unwrap();

    // Revoke dev 1 -> v3 succeeds (existing dev 2 approved earlier stays valid!).
    let v3 = propose_request(
        &v2,
        RosterActor::Member(mem_id(1)),
        TypedRosterRequest::RevokeDevice {
            device_id: dev_id(1),
        },
    )
    .unwrap();

    // Stolen revoked dev 1 signs PrincipalApproved for brand-new thief dev 3 -> MUST BE REJECTED!
    let prov3 =
        sign_principal_approval(&sk(1), net_id(), mem_id(1), dev_id(3), enc_pub(3)).unwrap();
    assert_eq!(
        propose_request(
            &v3,
            RosterActor::Member(mem_id(1)),
            TypedRosterRequest::AddDevice {
                device: DeviceRecord {
                    device_id: dev_id(3),
                    kind: DeviceKind::MemberDevice {
                        member_id: mem_id(1),
                        enc_key: enc_pub(3),
                        provenance: prov3,
                        enrollment_proof: Some(
                            lalia_proto::roster::sign_device_enrollment_with_approver(
                                &sk(3),
                                net_id(),
                                mem_id(1),
                                enc_pub(3),
                                Some(dev_id(1)),
                            )
                            .unwrap()
                        ),
                    },
                    active: true,
                },
                enrollment_proof: Some(
                    lalia_proto::roster::sign_device_enrollment_with_approver(
                        &sk(3),
                        net_id(),
                        mem_id(1),
                        enc_pub(3),
                        Some(dev_id(1)),
                    )
                    .unwrap(),
                ),
            },
        ),
        Err(RosterError::InvalidPrincipalApproval(dev_id(3)))
    );

    // Active dev 2 approving dev 3 -> succeeds!
    let prov3_ok =
        sign_principal_approval(&sk(2), net_id(), mem_id(1), dev_id(3), enc_pub(3)).unwrap();
    assert!(
        propose_request(
            &v3,
            RosterActor::Member(mem_id(1)),
            TypedRosterRequest::AddDevice {
                device: DeviceRecord {
                    device_id: dev_id(3),
                    kind: DeviceKind::MemberDevice {
                        member_id: mem_id(1),
                        enc_key: enc_pub(3),
                        provenance: prov3_ok,
                        enrollment_proof: Some(
                            lalia_proto::roster::sign_device_enrollment_with_approver(
                                &sk(3),
                                net_id(),
                                mem_id(1),
                                enc_pub(3),
                                Some(dev_id(2)),
                            )
                            .unwrap()
                        ),
                    },
                    active: true,
                },
                enrollment_proof: Some(
                    lalia_proto::roster::sign_device_enrollment_with_approver(
                        &sk(3),
                        net_id(),
                        mem_id(1),
                        enc_pub(3),
                        Some(dev_id(2)),
                    )
                    .unwrap(),
                ),
            },
        )
        .is_ok()
    );
}

/// Old versions apply this rule for ever, so its bytes are written out.
#[test]
fn the_number_of_an_unknown_key_says_whether_it_may_be_ignored() {
    use lalia_proto::chat::ChatPayload;
    let understands = |hex: &str| {
        let digits = hex.as_bytes().chunks(2).map(|b| str::from_utf8(b).unwrap());
        let sent: Vec<_> = digits.map(|b| u8::from_str_radix(b, 16).unwrap()).collect();
        let domain = "lalia/test/chat";
        let signed = SignedEnvelope::from_fields(EnvelopeFields {
            domain: domain.into(),
            signer: dev_id(11),
            payload: ByteVec::from(sent.clone()),
            signature: lalia_proto::wire::sign_domain(&sk(11), domain, &sent).into(),
        })
        .unwrap();
        let bytes = signed.as_bytes();
        let received = SignedEnvelope::from_bytes(bytes).unwrap();
        let post: ChatPayload = received.verify_and_decode(domain).unwrap();
        let known = understood(&post, &received.payload);
        assert_eq!(encode(&received).unwrap(), bytes);
        assert_eq!(received.payload.as_slice(), sent);
        known
    };
    // [0, {0: 1000, 1: "a"}], then the same with one more field.
    assert!(understands("8200a2001903e8016161"));
    assert!(!understands("8200a3001903e8016161181ff5"), "key 31");
    assert!(understands("8200a3001903e80161611820f5"), "key 32");
    assert!(!understands("8200a4001903e80161611820f5181ff5"), "both");
    // A map without a length and a long number have the same keys.
    assert!(understands("8200bf001a000003e8016161ff"));
    assert!(!understands("8200bf001a000003e8016161181ff5ff"));
    assert!(!understands("8200a3001903e8016161181ff6"), "null at 31");
    assert!(understands("8200a3001903e80161611820f6"));
    assert!(!understands("8200bf0001016161181ff6ff"));
    // A writer with no reply omits key 2. An explicit null loses a key.
    assert!(!understands("8200a3001903e801616102f6"));
    // Inside a link preview.
    assert!(!understands("8200a3000101616104a3006161016162181ff6"));
    assert!(understands("8200a3000101616104a30061610161621820f6"));
    // The same inside a payload: field 3 is a list of attachments.
    let file = |fields: &str, more: &str| {
        let hash = "07".repeat(32);
        format!("8200a3001903e80161610381{fields}005820{hash}0101026161{more}")
    };
    assert!(understands(&file("a3", "")));
    assert!(!understands(&file("a4", "181ff5")));
    assert!(understands(&file("a4", "1822f5")));
    assert!(!understands(&file("a4", "181ff6")));
    assert!(understands(&file("a4", "1822f6")));
    assert!(understands(&file("a4", "1822a105f6")));
}

#[test]
fn an_unknown_kind_may_be_nested_to_any_depth() {
    use lalia_proto::personal::PersonalPayload;
    // {0: 1, 1: [99, [[[...]]]]} with a long 1, so that the bytes differ.
    let mut sent = vec![0xa2, 0, 0x18, 1, 1, 0x82, 0x18, 99];
    sent.extend(vec![0x81; 200_000]);
    sent.push(0);
    let value: PersonalPayload = decode(&sent).unwrap();
    assert!(understood(&value, &sent));
}
