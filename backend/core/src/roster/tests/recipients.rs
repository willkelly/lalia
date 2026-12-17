use super::*;
use curve25519_dalek::{
    constants::{ED25519_BASEPOINT_POINT, EIGHT_TORSION, X25519_BASEPOINT},
    scalar::Scalar,
};

fn recipient(n: u8) -> Id {
    (X25519_BASEPOINT * Scalar::from(n)).to_bytes()
}

fn certify(recipients: &[Id], history: Id) -> Result<Account, Error> {
    Account::certify_recipients(
        NET,
        &key(2),
        &[
            Device {
                incarnation: [2; 32],
                endpoint: &key(22),
                signing_key: &key(42),
            },
            Device {
                incarnation: [3; 32],
                endpoint: &key(23),
                signing_key: &key(43),
            },
        ],
        Some("Alice"),
        recipients,
        history,
    )
}

#[test]
fn recipient_keys_survive_replay_and_removal_alongside_legacy_devices() {
    let (pin, founder) = genesis();
    let legacy = live(&founder, 1);
    let proof = certify(&[recipient(1), recipient(2)], recipient(3)).unwrap();
    let invited = founder.invite(&key(41), proof).unwrap();
    let first = live(&invited, 2);
    let second = live(&invited, 3);
    let removed = invited.remove(&key(1), first.account, &[]).unwrap();
    let wire = serde_json::to_vec(removed.directory()).unwrap();
    let directory: Directory = serde_json::from_slice(&wire).unwrap();
    let reopened = directory.verify(&pin, removed.tip()).unwrap();
    assert_eq!(reopened.active(&endpoint(2)), None);
    for roster in [&invited, &reopened] {
        assert_eq!(roster.display_name(&first.account), Some("Alice"));
        assert_eq!(roster.recipient_key(&first.device), Some(recipient(1)));
        assert_eq!(roster.recipient_key(&second.device), Some(recipient(2)));
        assert_eq!(roster.history_key(&first.account), Some(recipient(3)));
        assert_eq!(roster.recipient_key(&legacy.device), None);
        assert_eq!(roster.history_key(&legacy.account), None);
        assert_eq!(roster.recipient_key(&first.account), None);
        assert_eq!(roster.history_key(&first.device), None);
    }
}

fn single(seed: u8) -> Account {
    Account::certify_recipients(
        NET,
        &key(seed),
        &[Device {
            incarnation: [seed; 32],
            endpoint: &key(seed + 20),
            signing_key: &key(seed + 40),
        }],
        None,
        &[recipient(1)],
        recipient(2),
    )
    .unwrap()
}

// Start with the legacy JSON and signed fields. Re-sign both levels so
// malformed claims exercise the reader, not a broken signature or device ID.
fn claims(interim: bool, device: Option<Value>, history: Option<Value>) -> serde_json::Value {
    let mut json = serde_json::to_value(account(2)).unwrap();
    let wire: Vec<u8> = serde_json::from_value(json["devices"][0]["wire"].clone()).unwrap();
    let keys = [key(2), key(22), key(42)];
    let signers = keys.each_ref().map(public);
    let record = signed::verify(&wire, &signers, &[]).unwrap();
    let mut fields = record.fields().unwrap().to_vec();
    if interim {
        json["devices"][0]["recipient_key"] = serde_json::json!(recipient(1));
        fields[5] = bytes(recipient(1));
    }
    if let Some(value) = device {
        fields[8] = Map(vec![("x25519Recipient".into(), value)]);
    }
    let wire = signed::sign("device", &fields, &keys.each_ref()).unwrap();
    let id = signed::verify(&wire, &signers, &[]).unwrap().id();
    json["devices"][0]["wire"] = serde_json::json!(wire);
    let wire: Vec<u8> = serde_json::from_value(json["record"].clone()).unwrap();
    json["record"] = serde_json::json!(resign(&wire, 2, |fields| {
        fields[5] = bytes(signed::hash("devices", &Array(vec![bytes(id)])).unwrap());
        if interim {
            fields[6] =
                bytes(signed::hash("archiveKeys", &Array(vec![bytes(recipient(2))])).unwrap());
        }
        if let Some(value) = history {
            fields[8] = Map(vec![("x25519History".into(), value)]);
        }
    }));
    if interim {
        json["history_key"] = serde_json::json!(recipient(2));
    }
    json
}

#[test]
fn old_readers_need_only_the_legacy_fields_and_no_new_requirements() {
    let proof = single(2);
    let json = serde_json::to_value(&proof).unwrap();
    assert_eq!(
        json,
        claims(false, Some(bytes(recipient(1))), Some(bytes(recipient(2))))
    );
    assert!(json.get("history_key").is_none());
    assert!(json["devices"][0].get("recipient_key").is_none());
    let wire: Vec<u8> = serde_json::from_value(json["devices"][0]["wire"].clone()).unwrap();
    let signers = [key(2), key(22), key(42)].each_ref().map(public);
    let device = signed::verify(&wire, &signers, &[]).unwrap();
    assert_eq!(device.fields().unwrap()[5], Null);
    let wire: Vec<u8> = serde_json::from_value(json["record"].clone()).unwrap();
    let account = signed::verify(&wire, &[public(&key(2))], &[]).unwrap();
    let root = signed::hash("archiveKeys", &Array(vec![])).unwrap();
    assert_eq!(account.fields().unwrap()[6], bytes(root));
    assert_eq!(proof.verify(NET), Ok(account.id()));
}

#[test]
fn interim_proofs_round_trip_but_their_detached_keys_cannot_change() {
    let json = claims(true, None, None);
    let proof: Account = serde_json::from_value(json.clone()).unwrap();
    let (_, founder) = genesis();
    let roster = founder.invite(&key(41), proof.clone()).unwrap();
    let grant = live(&roster, 2);
    assert_eq!(roster.recipient_key(&grant.device), Some(recipient(1)));
    assert_eq!(roster.history_key(&grant.account), Some(recipient(2)));
    assert_eq!(serde_json::to_value(proof).unwrap(), json);
    for field in ["/devices/0/recipient_key", "/history_key"] {
        for replacement in [Some(recipient(4)), None] {
            let mut changed = json.clone();
            *changed.pointer_mut(field).unwrap() = serde_json::json!(replacement);
            let received: Account = serde_json::from_value(changed).unwrap();
            assert_eq!(received.verify(NET), Err(Error::InvalidProof));
        }
    }
}

#[test]
fn malformed_partial_or_double_claims_are_never_keyless_accounts() {
    let device = Some(bytes(recipient(1)));
    let history = Some(bytes(recipient(2)));
    // A malformed claim alone must not be treated as an absent key.
    for bad in [Null, Bytes(vec![1; 31]), bytes([0; 32])] {
        for json in [
            claims(false, Some(bad.clone()), None),
            claims(false, None, Some(bad)),
        ] {
            let proof: Account = serde_json::from_value(json).unwrap();
            assert_eq!(proof.verify(NET), Err(Error::InvalidProof));
        }
    }
    for json in [
        claims(false, device.clone(), None),
        claims(false, None, history.clone()),
        claims(true, device, None),
        claims(true, None, history),
    ] {
        let proof: Account = serde_json::from_value(json).unwrap();
        assert_eq!(proof.verify(NET), Err(Error::InvalidProof));
    }
}

#[test]
fn stripping_signed_extensions_breaks_the_signature() {
    let legacy = serde_json::to_value(account(2)).unwrap();
    for field in ["/devices/0/wire", "/record"] {
        let mut json = serde_json::to_value(single(2)).unwrap();
        let envelope = |json: &serde_json::Value| {
            let wire: Vec<u8> =
                serde_json::from_value(json.pointer(field).unwrap().clone()).unwrap();
            let Array(items) = signed::decode(&wire).unwrap() else {
                unreachable!()
            };
            items
        };
        let mut stripped = envelope(&json);
        stripped[3] = envelope(&legacy)[3].clone();
        *json.pointer_mut(field).unwrap() =
            serde_json::json!(signed::encode(&Array(stripped)).unwrap());
        let proof: Account = serde_json::from_value(json).unwrap();
        assert_eq!(
            proof.verify(NET),
            Err(Error::Record(signed::Error::InvalidSignature))
        );
    }
}

#[test]
fn copying_public_recipients_does_not_dispute_either_account() {
    let (pin, founder) = genesis();
    let left = founder.invite(&key(41), single(2)).unwrap();
    let right = founder.invite(&key(41), single(3)).unwrap();
    let merged = left.merge(right.directory()).unwrap();
    let reopened = merged.directory().verify(&pin, merged.tip()).unwrap();
    for seed in [2, 3] {
        let grant = live(&reopened, seed);
        assert!(reopened.permits_general(&grant));
        assert_eq!(reopened.recipient_key(&grant.device), Some(recipient(1)));
        assert_eq!(reopened.history_key(&grant.account), Some(recipient(2)));
    }
}

#[test]
fn each_device_and_the_history_generation_require_a_separate_key() {
    let [a, b, c] = [1, 2, 3].map(recipient);
    for recipients in [&[][..], &[a], &[a, b, c]] {
        assert_eq!(certify(recipients, c).unwrap_err(), Error::InvalidProof);
    }
    for (recipients, history) in [
        ([a, a], c),
        ([a, b], b),
        ([a, public(&key(42))], c),
        ([a, b], public(&key(2))),
    ] {
        assert_eq!(
            certify(&recipients, history).unwrap_err(),
            Error::IdentityConflict
        );
    }
}

#[test]
fn reject_noncanonical_and_noncontributory_x25519_keys_in_both_roles() {
    let mut masked = recipient(1);
    masked[31] |= 0x80;
    let mut reduced = [0xff; 32]; // p + 9, another encoding of the base point
    reduced[0] = 0xf6;
    reduced[31] = 0x7f;
    for invalid in [
        masked,
        reduced,
        [0; 32],
        Scalar::ONE.to_bytes(),
        EIGHT_TORSION[1].to_montgomery().to_bytes(),
        (ED25519_BASEPOINT_POINT + EIGHT_TORSION[1])
            .to_montgomery()
            .to_bytes(),
    ] {
        let [a, b] = [2, 3].map(recipient);
        let expected = Some(Error::InvalidProof);
        assert_eq!(certify(&[invalid, a], b).err(), expected, "{invalid:?}");
        assert_eq!(certify(&[a, b], invalid).err(), expected, "{invalid:?}");
    }
}
