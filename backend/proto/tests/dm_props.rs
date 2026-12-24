//! Property, KDF vector, CBOR compat, and regression tests for Doc 4 DMs & Roster.

use ed25519_dalek::SigningKey;
use hegel::TestCase;
use hegel::generators as gs;
use lalia_proto::dm::{
    HmacSecretOutput, derive_direct_dm_id, derive_fido2_reader_device_id,
    derive_fido2_reader_secret, derive_fido2_salt, derive_group_dm_id, verify_fido2_reader,
};
use lalia_proto::ids::{
    AUDIENCE_TAG_CHANNEL, AUDIENCE_TAG_DIRECT_DM, AUDIENCE_TAG_GROUP_DM, AudienceId, DeviceId,
    MemberId, NetworkId,
};
use lalia_proto::roster::{
    self, AudienceRecord, DeviceKind, DeviceProvenance, DeviceRecord, MemberRecord, Role,
    RosterBody, RosterEffect, RosterError, RosterEvent, RosterState, sign_device_enrollment,
    sign_principal_approval, sign_roster,
};
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::wire::{decode, encode};

fn net_id() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}
fn mem_id(n: u8) -> MemberId {
    MemberId::from_bytes([n; 32])
}
fn aud_id(n: u8) -> AudienceId {
    let mut b = [n; 32];
    b[0] = AUDIENCE_TAG_CHANNEL;
    AudienceId::from_bytes(b)
}
fn sk(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}
fn dev_id(n: u8) -> DeviceId {
    DeviceId::from_bytes(sk(n).verifying_key().to_bytes())
}
fn enc_sec(n: u8) -> X25519Secret {
    X25519Secret::from_bytes([n.wrapping_add(100); 32])
}
fn enc_pub(n: u8) -> lalia_proto::ids::X25519Public {
    enc_sec(n).public_key()
}
fn hex_str(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn mk_member_dev(dev_seed: u8, mem_seed: u8, active: bool) -> DeviceRecord {
    let proof =
        sign_device_enrollment(&sk(dev_seed), net_id(), mem_id(mem_seed), enc_pub(dev_seed))
            .unwrap();
    DeviceRecord {
        device_id: dev_id(dev_seed),
        kind: DeviceKind::MemberDevice {
            member_id: mem_id(mem_seed),
            enc_key: enc_pub(dev_seed),
            provenance: DeviceProvenance::ServiceReadmitted,
            enrollment_proof: Some(proof),
        },
        active,
    }
}

fn build_roster_body(
    version: u64,
    alice_active: bool,
    fido_reader: Option<(DeviceId, lalia_proto::ids::X25519Public, MemberId)>,
    extra_dm: Option<(AudienceId, Vec<MemberId>)>,
) -> RosterBody {
    let mut devices = vec![
        mk_member_dev(1, 1, alice_active),
        mk_member_dev(2, 2, true),
        mk_member_dev(3, 3, true),
    ];
    if let Some((rdev, rpub, owner)) = fido_reader {
        let prov = sign_principal_approval(&sk(1), net_id(), owner, rdev, rpub).unwrap();
        devices.push(DeviceRecord {
            device_id: rdev,
            kind: DeviceKind::Fido2Reader {
                member_id: owner,
                enc_key: rpub,
                provenance: prov,
            },
            active: alice_active,
        });
    }
    let mut audiences = vec![AudienceRecord {
        audience_id: aud_id(1),
        members: vec![mem_id(1), mem_id(2), mem_id(3)],
        bridged: Some(false),
        initial_name: Some("General".to_owned()),
        archived: None,
        dm_nonce: None,
        original_members: None,
    }];
    if let Some((dm_id, members)) = extra_dm {
        audiences.push(AudienceRecord {
            audience_id: dm_id,
            members,
            bridged: Some(false),
            initial_name: None,
            archived: None,
            dm_nonce: None,
            original_members: None,
        });
    }
    RosterBody {
        network_id: net_id(),
        version,
        members: vec![
            MemberRecord {
                first: vec![dev_id(1)],
                member_id: mem_id(1),
                role: Role::Founder,
                active: alice_active,
                display_name: Some("Alice".to_owned()),
            },
            MemberRecord {
                first: vec![dev_id(2)],
                member_id: mem_id(2),
                role: Role::Member,
                active: true,
                display_name: Some("Bob".to_owned()),
            },
            MemberRecord {
                first: vec![dev_id(3)],
                member_id: mem_id(3),
                role: Role::Member,
                active: true,
                display_name: Some("Carol".to_owned()),
            },
        ],
        devices,
        audiences,
    }
}

fn apply_body(state: RosterState, body: &RosterBody) -> (RosterState, Vec<RosterEffect>) {
    roster::step(
        state,
        RosterEvent::IncomingRoster(sign_roster(&sk(250), body).unwrap()),
    )
}
fn fresh() -> RosterState {
    RosterState::new(net_id(), dev_id(250))
}
fn has_applied(effs: &[RosterEffect], ver: u64) -> bool {
    effs.iter()
        .any(|e| matches!(e, RosterEffect::Applied { version, .. } if *version == ver))
}
fn ab() -> AudienceId {
    derive_direct_dm_id(net_id(), mem_id(1), mem_id(2))
}

#[test]
fn dm_and_fido2_kdf_known_answer_vectors() {
    let net = NetworkId::from_bytes([7; 32]);
    let a = mem_id(1);
    let b = mem_id(2);
    let mut dm_in = [0u8; 96];
    dm_in[..32].copy_from_slice(&[7; 32]);
    dm_in[32..64].copy_from_slice(&[1; 32]);
    dm_in[64..96].copy_from_slice(&[2; 32]);
    let mut expected_dm = blake3::derive_key("lalia/dm-1to1/v1", &dm_in);
    expected_dm[0] = AUDIENCE_TAG_DIRECT_DM;
    assert_eq!(derive_direct_dm_id(net, a, b).as_bytes(), &expected_dm);
    assert_eq!(derive_direct_dm_id(net, b, a).as_bytes(), &expected_dm);

    let mut grp_in = Vec::new();
    grp_in.extend_from_slice(&[7; 32]);
    grp_in.extend_from_slice(&[55; 32]);
    grp_in.extend_from_slice(&2u32.to_be_bytes());
    grp_in.extend_from_slice(&[1; 32]);
    grp_in.extend_from_slice(&[2; 32]);
    let mut expected_grp = blake3::derive_key("lalia/dm-group/v2", &grp_in);
    expected_grp[0] = AUDIENCE_TAG_GROUP_DM;
    assert_eq!(
        derive_group_dm_id(net, [55; 32], &[b, a]).as_bytes(),
        &expected_grp
    );
    assert_ne!(expected_dm, expected_grp);

    let mut salt_in = [0u8; 64];
    salt_in[..32].copy_from_slice(&[7; 32]);
    salt_in[32..64].copy_from_slice(&[1; 32]);
    assert_eq!(
        derive_fido2_salt(net, a),
        blake3::derive_key("lalia/fido2-salt/v1", &salt_in)
    );

    let hmac = HmacSecretOutput::from_bytes([42; 32]);
    let mut sec_in = [0u8; 96];
    sec_in[..32].copy_from_slice(&[7; 32]);
    sec_in[32..64].copy_from_slice(&[1; 32]);
    sec_in[64..96].copy_from_slice(&[42; 32]);
    let expected_sec = blake3::derive_key("lalia/fido2-reader-x25519/v1", &sec_in);
    let expected_pub = X25519Secret::from_bytes(expected_sec).public_key();
    assert_eq!(
        derive_fido2_reader_secret(net, a, &hmac).public_key(),
        expected_pub
    );

    let mut id_in = [0u8; 96];
    id_in[..32].copy_from_slice(&[7; 32]);
    id_in[32..64].copy_from_slice(&[1; 32]);
    id_in[64..96].copy_from_slice(expected_pub.as_bytes());
    assert_eq!(
        derive_fido2_reader_device_id(net, a, expected_pub).as_bytes(),
        &blake3::derive_key("lalia/fido2-reader-id/v1", &id_in)
    );
    assert_ne!(
        hex_str(derive_direct_dm_id(NetworkId::from_bytes([8; 32]), a, b).as_bytes()),
        hex_str(&expected_dm)
    );
}

#[hegel::test]
fn direct_dm_id_is_symmetric_and_no_group_id(tc: TestCase) {
    let a = tc.draw(gs::integers::<u8>().min_value(1).max_value(200));
    let b = tc.draw(gs::integers::<u8>().min_value(1).max_value(200));
    tc.assume(a != b);
    let id1 = derive_direct_dm_id(net_id(), mem_id(a), mem_id(b));
    let id2 = derive_direct_dm_id(net_id(), mem_id(b), mem_id(a));
    assert_eq!(id1, id2);
    assert_ne!(
        id1,
        derive_group_dm_id(net_id(), [b; 32], &[mem_id(a), mem_id(b)])
    );
}

/// Removing Alice while stripping her from 1:1 DM MUST NOT freeze Bob or drop
/// Alice's revocation; both existing and brand-new clients advance version and revoke dev_id(1)!
#[test]
fn p1_inv_member_removal_with_stripped_direct_dm_still_applies_revocation() {
    let v1 = build_roster_body(1, true, None, Some((ab(), vec![mem_id(1), mem_id(2)])));
    let (mut s, e) = apply_body(fresh(), &v1);
    assert!(has_applied(&e, 1));
    for v in 2..6 {
        let mut b = build_roster_body(v, false, None, Some((ab(), vec![mem_id(2)])));
        b.audiences[0].members = vec![mem_id(2), mem_id(3)];
        let (n, e) = apply_body(s, &b);
        s = n;
        assert!(has_applied(&e, v), "roster v{v} must still apply: {e:?}");
        assert!(e.contains(&RosterEffect::AudienceRejected {
            audience_id: ab(),
            reason: RosterError::DirectDmIdSquatted(ab()),
        }));
        let (fresh_s, fresh_e) = apply_body(fresh(), &b);
        assert!(has_applied(&fresh_e, v));
        assert_eq!(s, fresh_s);
        assert_eq!(fresh_s.version(), v);
        assert!(!fresh_s.is_device_active(dev_id(1)));
        assert!(!fresh_s.can_read(dev_id(1), ab()));
    }
    assert_eq!(s.version(), 5);
    assert!(!s.is_device_active(dev_id(1)));
    assert!(!s.can_read(dev_id(1), ab()));
}

/// A duplicate audience in a roster body emits `AudienceRejected` without poisoning
/// later rosters or stalling version advancement!
#[test]
fn p5_inv_duplicate_audience_does_not_poison_roster() {
    let mut b = build_roster_body(1, true, None, None);
    let (mut s, _) = apply_body(fresh(), &b);
    let rec = build_roster_body(1, true, None, Some((ab(), vec![mem_id(1), mem_id(2)]))).audiences
        [1]
    .clone();
    b.version = 2;
    b.audiences.push(rec.clone());
    s = apply_body(s, &b).0;
    b.audiences.push(rec);
    for v in 3..6 {
        b.version = v;
        let (n, e) = apply_body(s, &b);
        s = n;
        assert!(has_applied(&e, v));
        assert!(e.contains(&RosterEffect::AudienceRejected {
            audience_id: ab(),
            reason: RosterError::DuplicateAudience(ab()),
        }));
    }
    assert_eq!(s.version(), 5);
}

#[test]
fn hmac_secret_debug_is_redacted() {
    let secret = HmacSecretOutput::from_bytes([0xab; 32]);
    let dbg = format!("{secret:?}");
    assert_eq!(dbg, "HmacSecretOutput([REDACTED])");
    assert!(!dbg.contains("ab") && !dbg.contains("171"));
}

/// F4: Legacy CBOR `DeviceKind::Fido2Reader` carrying retired `#[n(3)] uv_required` still decodes
/// cleanly, and multiple enrolled FIDO2 keys (main + backup, both mandatory UV) all recover cleanly.
#[test]
fn fido2_retired_uv_field_cbor_compat_and_multiple_keys_recover() {
    let tap = |key: u8| {
        let mut i = vec![key, 1u8];
        i.extend_from_slice(&derive_fido2_salt(net_id(), mem_id(1)));
        HmacSecretOutput::from_bytes(*blake3::hash(&i).as_bytes())
    };
    let make_reader = |key: u8| {
        let pubk = derive_fido2_reader_secret(net_id(), mem_id(1), &tap(key)).public_key();
        let id = derive_fido2_reader_device_id(net_id(), mem_id(1), pubk);
        let prov = sign_principal_approval(&sk(1), net_id(), mem_id(1), id, pubk).unwrap();
        (
            id,
            DeviceRecord {
                device_id: id,
                kind: DeviceKind::Fido2Reader {
                    member_id: mem_id(1),
                    enc_key: pubk,
                    provenance: prov,
                },
                active: true,
            },
        )
    };
    let (id1, rec1) = make_reader(1);
    let (id2, rec2) = make_reader(2);

    // Wire compat: hand-encode a legacy Fido2Reader variant carrying retired slot `3: bool`.
    let DeviceKind::Fido2Reader {
        member_id,
        enc_key,
        provenance,
    } = &rec1.kind
    else {
        unreachable!()
    };
    let prov_bytes = encode(provenance).unwrap();
    let mut legacy = Vec::new();
    {
        let mut e = minicbor::Encoder::new(&mut legacy);
        e.array(2).unwrap().u32(1).unwrap();
        e.array(4)
            .unwrap()
            .bytes(member_id.as_bytes())
            .unwrap()
            .bytes(enc_key.as_bytes())
            .unwrap()
            .writer_mut()
            .extend_from_slice(&prov_bytes);
        let mut e2 = minicbor::Encoder::new(&mut legacy);
        e2.bool(false).unwrap();
    }
    let decoded: DeviceKind = decode(&legacy).unwrap();
    assert_eq!(decoded, rec1.kind);

    // Both main and backup keys enrolled on the same member verify cleanly under unified UV!
    let mut body = build_roster_body(1, true, None, None);
    body.devices.push(rec1);
    body.devices.push(rec2);
    let (st, effs) = apply_body(fresh(), &body);
    assert!(has_applied(&effs, 1));
    assert_eq!(verify_fido2_reader(&st, dev_id(1), tap(1)).unwrap().0, id1);
    assert_eq!(verify_fido2_reader(&st, dev_id(1), tap(2)).unwrap().0, id2);
}
