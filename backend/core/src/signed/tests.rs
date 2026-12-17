use super::{Value::*, *};
use data_encoding::HEXLOWER;
use hegel::{TestCase, generators as gs};
use serde::Deserialize;

fn hex(s: &str) -> Vec<u8> {
    HEXLOWER.decode(s.as_bytes()).unwrap()
}

#[test]
fn deterministic_cbor_vectors() {
    for (value, wire) in [
        // RFC 8949 Appendix A.
        (Unsigned(1000000000000), "1b000000e8d4a51000"),
        (Text("水".into()), "63e6b0b4"),
        (Bytes(vec![1, 2, 3, 4]), "4401020304"),
        (
            Array(vec![
                Unsigned(1),
                Array(vec![Unsigned(2), Unsigned(3)]),
                Array(vec![Unsigned(4), Unsigned(5)]),
            ]),
            "8301820203820405",
        ),
        (Unsigned(0), "00"),
        (Unsigned(23), "17"),
        (Unsigned(24), "1818"),
        (Unsigned(255), "18ff"),
        (Unsigned(256), "190100"),
        (Unsigned(65535), "19ffff"),
        (Unsigned(65536), "1a00010000"),
        (Unsigned(1 << 32), "1b0000000100000000"),
        (Unsigned(u64::MAX), "1bffffffffffffffff"),
        (Text("é".into()), "62c3a9"),
        (Bytes(vec![0, 255]), "4200ff"),
        (Array(vec![Bool(false), Bool(true), Null]), "83f4f5f6"),
        (
            Map(vec![("z".into(), Null), ("aa".into(), Array(vec![]))]),
            "a2617af662616180",
        ),
    ] {
        assert_eq!(encode(&value).unwrap(), hex(wire));
        assert_eq!(decode(&hex(wire)).unwrap(), value);
    }
    let map = Map(vec![("aa".into(), Array(vec![])), ("z".into(), Null)]);
    assert_eq!(encode(&map).unwrap(), hex("a2617af662616180"));
    let duplicate = Map(vec![("a".into(), Null), ("a".into(), Null)]);
    assert_eq!(encode(&duplicate), Err(Error::InvalidCbor));
}

#[test]
fn reject_alternate_encodings_and_other_cbor_types() {
    for wire in [
        "",
        "00ff",
        "1801",
        "1900ff",
        "1a0000ffff",
        "1b00000000ffffffff",
        "5801ff",
        "780161",
        "9800",
        "b800", // non-minimal lengths
        "a26161f56161f4",
        "a262616100617a00",
        "a2616200616100",
        "a10000",
        "20",
        "1c",
        "1f",
        "41",
        "61ff",
        "81",
        "a16161",
        "c000",
        "f7",
        "f814",
        "f90000",
        "fa00000000",
        "fb0000000000000000",
        "5fff",
        "7fff",
        "9fff",
        "bfff",
        "ff",
    ] {
        assert_eq!(decode(&hex(wire)), Err(Error::InvalidCbor), "{wire}");
    }
}

#[test]
fn limits_apply_in_both_directions_before_allocating_declared_lengths() {
    for wire in [
        "5bffffffffffffffff",
        "7bffffffffffffffff",
        "9bffffffffffffffff",
        "bbffffffffffffffff",
        "5a00100001",
        "990101",
        "b90101",
    ] {
        assert_eq!(decode(&hex(wire)), Err(Error::Limit), "{wire}");
    }
    let bytes = Bytes(vec![0; MAX_BYTES - 5]);
    let mut wire = encode(&bytes).unwrap();
    assert_eq!(wire.len(), MAX_BYTES);
    assert_eq!(decode(&wire).unwrap(), bytes);
    wire.push(0);
    assert_eq!(decode(&wire), Err(Error::Limit));
    assert_eq!(verify(&wire, &[], &[]).unwrap_err(), Error::Limit);
    assert_eq!(encode(&Bytes(vec![0; MAX_BYTES - 4])), Err(Error::Limit));
    assert_eq!(encode(&Array(vec![Null; 257])), Err(Error::Limit));
    let mut nested = Array(vec![Null; 256]);
    for _ in 1..16 {
        nested = Map(vec![("".into(), nested)]);
    }
    let wire = encode(&nested).unwrap();
    assert_eq!(decode(&wire).unwrap(), nested);
    assert_eq!(encode(&Array(vec![nested])), Err(Error::Limit));
    assert_eq!(
        decode(&[&[0x81], wire.as_slice()].concat()),
        Err(Error::Limit)
    );
}

// Hand-encoded CBOR, OpenSSL Ed25519 signatures (seeds [1; 32], [2; 32])
// except the mixed-order and alternate-nonce cases, and independent
// SHA-256 commitments over the four-item statements.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vector {
    case: String,
    signers: Vec<String>,
    wire: String,
    outcome: Outcome,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Id(String),
    Opaque(String),
    Reject(String),
}

fn vectors() -> Vec<Vector> {
    serde_json::from_str(include_str!("vectors.json")).unwrap()
}

fn vector(name: &str) -> Vec<u8> {
    hex(&vectors().iter().find(|v| v.case == name).unwrap().wire)
}

#[test]
fn signed_record_vectors() {
    for v in vectors() {
        let wire = hex(&v.wire);
        let keys: Vec<_> = v
            .signers
            .iter()
            .map(|s| hex(s).try_into().unwrap())
            .collect();
        let result = verify(&wire, &keys, &[]);
        match &v.outcome {
            Outcome::Reject(error) => {
                assert_eq!(&format!("{:?}", result.unwrap_err()), error, "{}", v.case);
            }
            Outcome::Id(id) | Outcome::Opaque(id) => {
                let record = result.unwrap();
                assert_eq!(record.wire(), wire);
                assert_eq!(record.id().as_slice(), hex(id), "{}", v.case);
                assert_eq!(
                    record.fields().is_none(),
                    matches!(v.outcome, Outcome::Opaque(_))
                );
            }
        }
    }
}

fn fields() -> Vec<Value> {
    vec![
        Unsigned(1),
        Array(vec![]),
        Map(vec![("x".into(), Bool(true))]),
    ]
}

fn public(seed: u8) -> PublicKey {
    SigningKey::from_bytes(&[seed; 32])
        .verifying_key()
        .to_bytes()
}

#[test]
fn interoperable_signatures_and_domain_separated_commitments() {
    let a = SigningKey::from_bytes(&[1; 32]);
    let b = SigningKey::from_bytes(&[2; 32]);
    for (keys, name) in [(vec![&a], "single"), (vec![&a, &b], "dual")] {
        let wire = vector(name);
        assert_eq!(sign("fixture", &fields(), &keys).unwrap(), wire);
        let mut expected: Vec<_> = keys.iter().map(|k| k.verifying_key().to_bytes()).collect();
        let verified = verify(&wire, &expected, &[]).unwrap();
        expected.sort();
        assert_eq!(verified.signers(), expected);
        assert_eq!(verified.kind(), "fixture");
        assert_eq!(verified.fields().unwrap(), fields());
        assert_eq!(verified.field_bytes(), hex("830180a16178f5"));
        assert_eq!(verified.wire(), wire);
        let envelope = decode(&wire).unwrap();
        assert_ne!(verified.id(), hash("record", &envelope).unwrap());
        let Array(mut items) = envelope else {
            unreachable!()
        };
        items.pop();
        let statement = Array(items);
        assert_eq!(verified.id(), hash("record", &statement).unwrap());
        assert_ne!(
            verified.id(),
            hash("record", &Bytes(encode(&statement).unwrap())).unwrap()
        );
    }
    let body = Bytes(b"abc".to_vec());
    let digest = hash("body", &body).unwrap();
    assert_eq!(
        digest.as_slice(),
        hex("f7c3dcc96da41e81f1e49b5cf2c3cfc861674f5675fb8b9b745409cc04f35dbe")
    );
    assert_ne!(digest, hash("account", &body).unwrap());
}

#[test]
fn alternate_valid_signatures_preserve_identity_and_original_wire() {
    let original = vector("single");
    // Same fixture key and statement, nonce scalar 1 (R = B).
    let alternate = vector("single with alternate nonce");
    let expected = [public(1)];
    let a = verify(&original, &expected, &[]).unwrap();
    let b = verify(&alternate, &expected, &[]).unwrap();
    assert_ne!(a.wire(), b.wire());
    assert_eq!(a.id(), b.id());
    assert_eq!(a.field_bytes(), b.field_bytes());
    let key = SigningKey::from_bytes(&[1; 32]);
    let other_kind = sign("other", &fields(), &[&key]).unwrap();
    let mut changed = fields();
    changed[0] = Unsigned(2);
    let other_fields = sign("fixture", &changed, &[&key]).unwrap();
    for different in [other_kind, other_fields] {
        assert_ne!(a.id(), verify(&different, &expected, &[]).unwrap().id());
    }
}

#[test]
fn signer_policy_is_the_callers_for_every_kind() {
    let keys: Vec<_> = (0..=255)
        .map(|seed| SigningKey::from_bytes(&[seed; 32]))
        .collect();
    let mut refs: Vec<_> = keys.iter().collect();
    let public: Vec<_> = keys.iter().map(|k| k.verifying_key().to_bytes()).collect();
    for (kind, n) in [("event", 2), ("future", 3), ("future", 256)] {
        let wire = sign(kind, &fields(), &refs[..n]).unwrap();
        assert_eq!(
            verify(&wire, &public[..n - 1], &[]).unwrap_err(),
            Error::InvalidSigners
        );
        let record = verify(&wire, &public[..n], &[]).unwrap();
        assert_eq!(record.signers().len(), n);
        assert!(record.signers().is_sorted_by(|a, b| a < b));
    }
    refs.push(&keys[0]);
    assert_eq!(sign("future", &fields(), &refs), Err(Error::Limit));
    assert_eq!(
        verify(&hex("856745643235353139990101"), &public, &[]).unwrap_err(),
        Error::Limit
    );
}

#[test]
fn only_exact_distinct_pinned_signer_sets() {
    let a = SigningKey::from_bytes(&[1; 32]);
    let b = SigningKey::from_bytes(&[2; 32]);
    for keys in [vec![], vec![&a, &a], vec![&a, &b, &a]] {
        assert_eq!(
            sign("fixture", &fields(), &keys),
            Err(Error::InvalidSigners)
        );
    }
    for expected in [vec![], vec![public(2)], vec![public(2), public(1)]] {
        assert_eq!(
            verify(&vector("single"), &expected, &[]).unwrap_err(),
            Error::InvalidSigners
        );
    }
    let both = [public(1), public(2)];
    let duplicate = [public(1); 2];
    for expected in [&duplicate[..], &[public(1)], &[public(1), public(3)]] {
        assert_eq!(
            verify(&vector("dual"), expected, &[]).unwrap_err(),
            Error::InvalidSigners
        );
    }
    let Array(mut record) = decode(&vector("dual")).unwrap() else {
        unreachable!()
    };
    let Array(signatures) = &record[4] else {
        unreachable!()
    };
    let [first, second] = signatures.as_slice() else {
        unreachable!()
    };
    let (first, second) = (first.clone(), second.clone());
    let mut check = |keys: &[PublicKey], signatures: Vec<Value>, error| {
        record[1] = Array(keys.iter().map(|key| Bytes(key.to_vec())).collect());
        record[4] = Array(signatures);
        let wire = encode(&Array(record.clone())).unwrap();
        assert_eq!(verify(&wire, keys, &[]).unwrap_err(), error);
    };
    check(
        &both,
        vec![second.clone(), first.clone()],
        Error::InvalidSigners,
    );
    check(&duplicate, vec![second.clone(); 2], Error::InvalidSigners);
    let sorted = [public(2), public(1)];
    check(&sorted, vec![first.clone()], Error::InvalidSignature);
    check(&sorted, vec![first.clone(); 2], Error::InvalidSignature);
    check(
        &sorted,
        vec![second.clone(), first],
        Error::InvalidSignature,
    );
    check(&[public(1)], vec![second], Error::InvalidSignature);
}

#[test]
fn reject_mixed_order_even_when_the_uncofactored_equation_holds() {
    // A = R = B + (0, -1); challenge k is odd, S = 1+k mod L.
    let wire = vector("mixed order");
    let key = wire[12..44].try_into().unwrap();
    let sig = Signature::from_bytes(wire[63..].try_into().unwrap());
    let message = signing_message(&wire[1..60]).unwrap();
    VerifyingKey::from_bytes(&key)
        .unwrap()
        .verify_strict(&message, &sig)
        .unwrap();
    assert_eq!(
        verify(&wire, &[key], &[]).unwrap_err(),
        Error::InvalidSigners
    );
}

#[test]
fn rfc8032_section_7_1_empty_message() {
    let public = hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
    let sig = hex(
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
        5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    );
    let sig = Signature::from_bytes(sig.as_slice().try_into().unwrap());
    assert!(canonical_signature(&sig));
    verify_signature(&public.try_into().unwrap(), b"", &sig).unwrap();
}

#[test]
fn reject_invalid_points_and_noncanonical_s() {
    let valid = vector("single");
    for point in [
        "0100000000000000000000000000000000000000000000000000000000000000", // identity
        "0100000000000000000000000000000000000000000000000000000000000080", // negative zero
        "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f", // unreduced y
        "0000000000000000000000000000000000000000000000000000000000000000", // order four
        "9599999999999999999999999999999999999999999999999999999999999999", // mixed
    ] {
        let key: PublicKey = hex(point).try_into().unwrap();
        let mut bad_key = valid.clone();
        bad_key[12..44].copy_from_slice(&key);
        assert_eq!(
            verify(&bad_key, &[key], &[]).unwrap_err(),
            Error::InvalidSigners
        );
        let mut bad_r = valid.clone();
        bad_r[63..95].copy_from_slice(&key);
        assert!(!canonical_signature(&Signature::from_bytes(
            bad_r[63..].try_into().unwrap()
        )));
        assert_eq!(
            verify(&bad_r, &[public(1)], &[]).unwrap_err(),
            Error::InvalidSignature
        );
    }
    let mut bad_s = valid;
    // S + L represents the same scalar.
    bad_s[95..].copy_from_slice(&hex(
        "3605cfbbdb03fc93b8b8769cbf3aa0e391d4bbdb3ee78ee2c5f11ec14af53418",
    ));
    assert!(!canonical_signature(&Signature::from_bytes(
        bad_s[63..].try_into().unwrap()
    )));
    assert_eq!(
        verify(&bad_s, &[public(1)], &[]).unwrap_err(),
        Error::InvalidSignature
    );
}

#[test]
fn envelope_shape_and_signature_lengths_are_exact() {
    let wire = vector("single");
    let expected = [public(1)];
    for head in [0x84, 0x86] {
        let mut bad = wire.clone();
        bad[0] = head;
        assert_eq!(
            verify(&bad, &expected, &[]).unwrap_err(),
            Error::InvalidRecord
        );
    }
    let Array(record) = decode(&wire).unwrap() else {
        unreachable!()
    };
    let check = |index: usize, value, error| {
        let mut changed = record.clone();
        changed[index] = value;
        let bad = encode(&Array(changed)).unwrap();
        assert_eq!(verify(&bad, &expected, &[]).unwrap_err(), error);
    };
    check(0, Bytes(b"Ed25519".to_vec()), Error::InvalidCbor);
    check(1, Array(vec![]), Error::InvalidSigners);
    let mut unsigned = record.clone();
    unsigned[1] = Array(vec![]);
    unsigned[4] = Array(vec![]);
    let unsigned = encode(&Array(unsigned)).unwrap();
    assert_eq!(
        verify(&unsigned, &[], &[]).unwrap_err(),
        Error::InvalidSigners
    );
    check(1, Array(vec![Bytes(vec![0; 31])]), Error::InvalidSigners);
    check(4, Null, Error::InvalidCbor);
    check(4, Array(vec![Null]), Error::InvalidCbor);
    check(4, Array(vec![]), Error::InvalidSignature);
    check(
        4,
        Array(vec![Bytes(wire[63..].to_vec()); 2]),
        Error::InvalidSignature,
    );
    for len in [0, 63, 65] {
        let mut sig = wire[63..].to_vec();
        sig.resize(len, 0);
        check(4, Array(vec![Bytes(sig)]), Error::InvalidSignature);
    }
}

#[test]
fn tampering_with_any_component_breaks_authentication() {
    let valid = vector("single");
    let expected = [public(1)];
    for i in [2, 12, 45, 54, 57, 59, 63, 95] {
        let mut tampered = valid.clone();
        tampered[i] ^= 1;
        assert!(verify(&tampered, &expected, &[]).is_err(), "offset {i}");
    }
    let mut extra = valid.clone();
    extra.push(0);
    assert!(verify(&extra, &expected, &[]).is_err());
    for end in 0..valid.len() {
        assert!(verify(&valid[..end], &expected, &[]).is_err());
    }
}

#[test]
fn require_the_common_trailer() {
    let key = SigningKey::from_bytes(&[1; 32]);
    for fields in [
        vec![],
        vec![Array(vec![])],
        vec![Null, Map(vec![])],
        vec![Array(vec![Unsigned(1)]), Map(vec![])],
        vec![Array(vec![]), Null],
    ] {
        assert_eq!(sign("fixture", &fields, &[&key]), Err(Error::InvalidRecord));
    }
}

#[hegel::test(test_cases = 32)]
fn relay_preserves_opaque_requirements_and_optional_fields(tc: TestCase) {
    let key = SigningKey::from_bytes(&[1; 32]);
    let values = vec![
        Unsigned(tc.draw(gs::integers::<u64>())),
        Array(vec![Text("history.next".into())]),
        Map(vec![(
            tc.draw(gs::text().max_size(32)),
            Array(vec![
                Text(tc.draw(gs::text().max_size(64))),
                Bytes(tc.draw(gs::binary().max_size(256))),
            ]),
        )]),
    ];
    let wire = sign("future", &values, &[&key]).unwrap();
    let opaque = verify(&wire, &[public(1)], &["history.other"]).unwrap();
    assert_eq!(opaque.fields(), None);
    assert_eq!(opaque.wire(), wire);
    let read = verify(opaque.wire(), &[public(1)], &["history.next"]).unwrap();
    assert_eq!(read.id(), opaque.id());
    assert_eq!(read.fields().unwrap(), values);
    assert_eq!(read.field_bytes(), encode(&Array(values)).unwrap());
    let mut tampered = wire;
    let offset = tc.draw(gs::integers::<usize>().max_value(tampered.len() - 1));
    tampered[offset] ^= 1 << tc.draw(gs::integers::<u8>().max_value(7));
    assert!(verify(&tampered, &[public(1)], &[]).is_err());
}

#[hegel::test]
fn every_accepted_encoding_is_a_fixed_point(tc: TestCase) {
    let wire = tc.draw(gs::binary().max_size(256));
    if let Ok(value) = decode(&wire) {
        assert_eq!(encode(&value).unwrap(), wire);
    }
}

#[hegel::test(test_cases = 32)]
fn a_valid_signature_cannot_hide_trailing_data_after_the_fields(tc: TestCase) {
    let key = SigningKey::from_bytes(&[1; 32]);
    let mut payload = encode(&Array(fields())).unwrap();
    payload.extend(tc.draw(gs::binary().min_size(1).max_size(256)));
    let mut record = vec![
        Text(ALGORITHM.into()),
        Array(vec![Bytes(public(1).to_vec())]),
        Text("future".into()),
        Bytes(payload),
    ];
    let mut message = vec![Text("lalia/history/sign".into())];
    message.extend_from_slice(&record);
    let signature = key.sign(&encode(&Array(message)).unwrap());
    record.push(Array(vec![Bytes(signature.to_bytes().to_vec())]));
    let wire = encode(&Array(record)).unwrap();
    assert_eq!(
        verify(&wire, &[public(1)], &[]).unwrap_err(),
        Error::InvalidCbor
    );
}
