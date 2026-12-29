//! Wire compatibility at the 3b / 3c boundary.
#[path = "support/sync_evidence.rs"]
#[allow(dead_code)]
mod evidence;

use ed25519_dalek::SigningKey;
use evidence::Trace;
use hegel::generators as gs;
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, KeyId, NetworkId, Nonce};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sync::Hour;
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel, sign_encrypted_entry};
use lalia_proto::trust::{Trust, TrustError, VerifiedEntry};
use lalia_proto::wire::{
    EnvelopeFields, RecordTooLarge, SignedEnvelope, WireError, decode, encode, sign_domain,
};
use ring::signature::{Ed25519KeyPair, KeyPair};

const SEED: [u8; 32] = [17; 32];
const DOMAIN: &[u8] = b"lalia/entry/v1";
// The last supported millisecond in year 9999 (chat.rs at b3b982c0).
const LAST_MS: i64 = 253_402_300_799_999;
const HOUR: i64 = 3_600_000;

fn body() -> EncryptedEntryBody {
    EncryptedEntryBody {
        network_id: NetworkId::from_bytes([1; 32]),
        audience_id: AudienceId::from_bytes([0; 32]),
        event_id: EventId::from_bytes([2; 16]),
        key_id: KeyId::from_bytes([3; 16]),
        nonce: Nonce::from_bytes([4; 12]),
        ciphertext: vec![5; 24].into(),
        blob_hash: None,
        feature: Some(FeatureLabel::Chat),
        author_seq: Some(25),
        stream_id: None,
        hour: None,
        erase: Default::default(),
    }
}

#[test]
fn absent_hour_preserves_pre_3c_bytes_and_record_ids() {
    let mut trace = Trace::default();
    // Independent CBOR bytes for b3b982c0, all 16 optional-field shapes.
    // In particular field 9 was an array, not a CBOR byte string.
    let signer = Ed25519KeyPair::from_seed_unchecked(&SEED).unwrap();
    let public = signer.public_key().as_ref();
    for mask in 0u8..16 {
        let mut entry = body();
        let mut raw = vec![0xa6 + u8::try_from(mask.count_ones()).unwrap(), 0, 0x58, 32];
        raw.extend([1; 32]);
        raw.extend([1, 0x58, 32]);
        raw.extend([0; 32]);
        raw.extend([2, 0x50]);
        raw.extend([2; 16]);
        raw.extend([3, 0x50]);
        raw.extend([3; 16]);
        raw.extend([4, 0x4c]);
        raw.extend([4; 12]);
        raw.extend([5, 0x58, 24]);
        raw.extend([5; 24]);
        if mask & 1 != 0 {
            entry.blob_hash = Some(BlobHash::from_bytes([6; 32]));
            raw.extend([6, 0x58, 32]);
            raw.extend([6; 32]);
        }
        if mask & 2 != 0 {
            raw.extend([7, 0]);
        } else {
            entry.feature = None;
        }
        if mask & 4 != 0 {
            raw.extend([8, 0x18, 25]);
        } else {
            entry.author_seq = None;
        }
        if mask & 8 != 0 {
            entry.stream_id = Some([7; 16]);
            raw.extend([9, 0x90]);
            raw.extend([7; 16]);
        }
        assert_eq!(encode(&entry).unwrap(), raw, "mask {mask}");
        assert_eq!(entry.hour, None);
        trace.same("hour", "absent", "legacyEncode");
        assert_eq!(decode::<EncryptedEntryBody>(&raw).unwrap(), entry);
        trace.same("hour", "absent", "legacyDecode");

        let sig = signer.sign(&[DOMAIN, &[0], &raw].concat());
        let mut outer = vec![0xa4, 0, 0x6e];
        outer.extend_from_slice(DOMAIN);
        outer.extend([1, 0x58, 32]);
        outer.extend_from_slice(public);
        outer.extend([2, 0x58, u8::try_from(raw.len()).unwrap()]);
        outer.extend_from_slice(&raw);
        outer.extend([3, 0x58, 64]);
        outer.extend_from_slice(sig.as_ref());
        let signed = sign_encrypted_entry(&SigningKey::from_bytes(&SEED), &entry).unwrap();
        assert_eq!(signed.as_bytes(), outer, "mask {mask}");
        let mut contents = u64::try_from(DOMAIN.len()).unwrap().to_be_bytes().to_vec();
        contents.extend_from_slice(DOMAIN);
        contents.extend_from_slice(public);
        contents.extend_from_slice(sig.as_ref());
        contents.extend(u64::try_from(raw.len()).unwrap().to_be_bytes());
        contents.extend_from_slice(&raw);
        let id = blake3::derive_key("lalia/entry-envelope-hash/v1", &contents);
        assert_eq!(entry_envelope_hash(&signed).as_bytes(), &id, "mask {mask}");
    }
    trace.emit("legacy-entry");
}

fn parse(entry: &EncryptedEntryBody) -> Result<VerifiedEntry, TrustError> {
    let signer = SigningKey::from_bytes(&SEED);
    let local = DeviceId::from_bytes(signer.verifying_key().to_bytes());
    let trust = Trust::new(body().network_id, DeviceId::from_bytes([9; 32]), local);
    let signed = sign_encrypted_entry(&signer, entry).unwrap();
    assert_eq!(
        &decode::<EncryptedEntryBody>(&signed.payload).unwrap(),
        entry
    );
    trust.entry(entry.audience_id, &signed)
}

fn check_stamp(entry: &mut EncryptedEntryBody, ms: i64, trace: &mut Trace) {
    let hour = ms.div_euclid(HOUR);
    entry.hour = Some(hour);
    let checked = parse(entry).unwrap();
    assert_eq!(Some(checked.feature()), entry.feature);
    assert_eq!(Some(checked.sequence()), entry.author_seq);
    if checked.feature() == FeatureLabel::Chat {
        trace.observed("S", "parse", "unchecked", "knownFeature", "valid");
    }
    let got = checked.hour();
    assert_eq!(got.value(), hour);
    assert_eq!(Hour::from_stamp(ms), Some(got));
    assert_eq!(got.placement(), hour.saturating_mul(HOUR));
    let event = match ms {
        i64::MIN => "minStamp",
        -3_600_000 => "negativeBoundary",
        -1 => "minusOne",
        0 => "zero",
        HOUR => "positiveBoundary",
        LAST_MS => "maxStamp",
        _ => return,
    };
    trace.same("hour", "signed", event);
}

#[test]
fn signed_hours_on_both_sides_of_a_boundary() {
    evidence::histories("signed-hours", 100, |tc, trace| {
        let mut entry = body();
        let h = tc.draw(
            gs::integers::<i64>()
                .min_value(i64::MIN.div_euclid(HOUR) + 1)
                .max_value(LAST_MS.div_euclid(HOUR)),
        );
        for delta in [-1, 0, 1] {
            check_stamp(&mut entry, h * HOUR + delta, trace);
        }
    });
}

#[test]
fn new_path_requires_hour_sequence_and_feature_but_accepts_unknown_tags() {
    let mut trace = Trace::default();
    let mut entry = body();
    assert!(matches!(
        parse(&entry),
        Err(TrustError::Wire(WireError::Decode(_)))
    ));
    assert_eq!(entry.hour, None);
    trace.same("hour", "absent", "newPathReject");
    trace.observed("S", "parse", "unchecked", "missingHour", "invalid");
    let legacy = encode(&entry).unwrap();
    entry.hour = Some(-1);
    let mut expected = legacy;
    expected[0] += 1;
    expected.extend([10, 0x20]);
    assert_eq!(encode(&entry).unwrap(), expected);
    let checked = parse(&entry).unwrap();
    assert_eq!(checked.hour().value(), -1);
    assert_eq!(checked.feature(), FeatureLabel::Chat);
    assert_eq!(checked.sequence(), 25);
    trace.observed("S", "parse", "unchecked", "knownFeature", "valid");
    entry.feature = None;
    assert!(matches!(
        parse(&entry),
        Err(TrustError::Wire(WireError::Decode(_)))
    ));
    trace.observed("S", "parse", "unchecked", "missingFeature", "invalid");
    entry.feature = Some(FeatureLabel::from_tag(123));
    let unknown = parse(&entry).unwrap();
    assert!(matches!(unknown.feature(), FeatureLabel::Unknown(_)));
    assert_eq!(unknown.feature().to_tag(), 123);
    trace.observed("S", "parse", "unchecked", "unknownTag", "valid");
    for seq in [None, Some(0), Some(i64::MAX.unsigned_abs() + 1)] {
        entry.author_seq = seq;
        assert_eq!(parse(&entry), Err(TrustError::InvalidSequence));
        let event = match seq {
            None => "missingSequence",
            Some(0) => "zeroSequence",
            Some(n) if n > i64::MAX.unsigned_abs() => "excessSequence",
            Some(n) => panic!("valid sequence {n}"),
        };
        trace.observed("S", "parse", "unchecked", event, "invalid");
    }
    for seq in [i64::MAX.unsigned_abs(), 1] {
        entry.author_seq = Some(seq);
        assert_eq!(parse(&entry).unwrap().sequence(), seq);
    }
    for ms in [
        i64::MIN,
        i64::MIN + 1,
        -HOUR - 1,
        -HOUR,
        -HOUR + 1,
        -1,
        0,
        1,
        HOUR - 1,
        HOUR,
        HOUR + 1,
        LAST_MS - 1,
        LAST_MS,
    ] {
        check_stamp(&mut entry, ms, &mut trace);
    }
    assert_eq!(Hour::from_stamp(LAST_MS + 1), None);
    assert_eq!(Hour::from_stamp(i64::MAX), None);
    for hour in [
        i64::MIN.div_euclid(3_600_000) - 1,
        LAST_MS.div_euclid(3_600_000) + 1,
    ] {
        entry.hour = Some(hour);
        assert!(matches!(
            parse(&entry),
            Err(TrustError::Wire(WireError::Decode(_)))
        ));
        assert_eq!(Hour::new(hour), None);
        trace.same(
            "hour",
            "outside",
            if hour < i64::MIN.div_euclid(HOUR) {
                "belowDomain"
            } else {
                assert!(hour > LAST_MS.div_euclid(HOUR));
                "aboveDomain"
            },
        );
    }
    trace.emit("entry");
}

#[test]
fn erase_names_are_signed_and_bad_values_protect_but_erase_nothing() {
    use lalia_proto::sync_gate::Erase;
    let mut entry = body();
    entry.hour = Some(0);
    let key = SigningKey::from_bytes(&SEED);
    let original = sign_encrypted_entry(&key, &entry).unwrap();
    let trust = Trust::new(
        entry.network_id,
        DeviceId::from_bytes([9; 32]),
        original.signer,
    );
    let check = |env: &SignedEnvelope| trust.entry(entry.audience_id, env).unwrap();
    assert!(!check(&original).has_erase());
    let a = DeviceId::from_bytes([1; 32]);
    let b = DeviceId::from_bytes([2; 32]);
    let x = EventId::from_bytes([3; 16]);
    let y = EventId::from_bytes([4; 16]);
    assert!(Erase::new([]).is_none());
    assert!(Erase::new([(a, x), (a, x)]).is_none());
    let names = |n: u128| (0..n).map(|i| (a, EventId::from_bytes(i.to_be_bytes())));
    assert!(Erase::new(names(257)).is_none());
    for n in [1, 256] {
        entry.erase = Erase::new(names(n)).unwrap();
        let env = sign_encrypted_entry(&key, &entry).unwrap();
        assert_eq!(check(&env).erase_names(&env), names(n).collect::<Vec<_>>());
    }
    entry.erase = Erase::new([(b, x), (a, y), (a, x)]).unwrap();
    let signed = sign_encrypted_entry(&key, &entry).unwrap();
    let checked = check(&signed);
    assert!(checked.has_erase());
    assert_eq!(checked.erase_names(&signed), [(a, x), (a, y), (b, x)]);
    assert!(checked.erase_names(&original).is_empty());
    let pair = |device: DeviceId, bytes: &[u8]| {
        let mut out = minicbor::Encoder::new(Vec::new());
        out.bytes(device.as_bytes()).unwrap().bytes(bytes).unwrap();
        out.into_writer()
    };
    let first = pair(a, x.as_bytes());
    let repeated = [*x.as_bytes(), *x.as_bytes()].concat();
    for bad in [
        vec![0xf6],
        vec![0x80],
        vec![0xa0],
        [&[0xa1, 0x41, 0, 0x50][..], x.as_bytes()].concat(),
        [&[0xa2][..], &first, &pair(a, y.as_bytes())].concat(),
        [&[0xa2][..], &first, &pair(b, &repeated)].concat(),
        [&[0xa2][..], &first, &pair(b, &[7; 17])].concat(),
    ] {
        let mut payload = original.payload.to_vec();
        payload[0] += 1;
        payload.push(12);
        payload.extend(bad);
        let env = SignedEnvelope::from_fields(EnvelopeFields {
            domain: original.domain.clone(),
            signer: original.signer,
            signature: sign_domain(&key, &original.domain, &payload).into(),
            payload: payload.into(),
        })
        .unwrap();
        let record = check(&env);
        assert!(record.has_erase());
        assert!(record.erase_names(&env).is_empty());
        let decoded: EncryptedEntryBody = decode(&env.payload).unwrap();
        assert_eq!(encode(&decoded).unwrap(), env.payload.as_slice());
    }
}

#[test]
fn signed_entry_size_includes_unknown_outer_fields() {
    const B: usize = 262_144;
    let mut entry = body();
    entry.hour = Some(0);
    let signer = SigningKey::from_bytes(&SEED);
    let original = sign_encrypted_entry(&signer, &entry).unwrap();
    let trust = Trust::new(
        entry.network_id,
        DeviceId::from_bytes([9; 32]),
        original.signer,
    );
    for actual in [B - 1, B, B + 1] {
        let mut bytes = original.as_bytes().to_vec();
        assert_eq!(bytes[0], 0xa4);
        bytes[0] = 0xa5;
        bytes.extend([4, 0x5a]);
        let size = u32::try_from(actual - bytes.len() - 4).unwrap();
        bytes.extend(size.to_be_bytes());
        bytes.resize(actual, 0);
        let envelope: SignedEnvelope = decode(&bytes).unwrap();
        assert_eq!(envelope.as_bytes(), bytes);
        assert_eq!(
            entry_envelope_hash(&envelope),
            entry_envelope_hash(&original)
        );
        let admitted = trust.entry(entry.audience_id, &envelope);
        if actual <= B {
            assert_eq!(SignedEnvelope::from_bytes(&bytes).unwrap(), envelope);
            assert_eq!(admitted.unwrap().id(), entry_envelope_hash(&original));
        } else {
            let error = WireError::RecordTooLarge(RecordTooLarge { actual, limit: B });
            assert_eq!(SignedEnvelope::from_bytes(&bytes), Err(error.clone()));
            assert_eq!(admitted, Err(TrustError::Wire(error)));
        }
    }
    let mut trailing = original.as_bytes().to_vec();
    trailing.push(0);
    assert!(matches!(
        SignedEnvelope::from_bytes(&trailing),
        Err(WireError::Decode(_))
    ));
}

#[test]
fn entry_requires_one_complete_signed_map_with_distinct_fields() {
    let mut entry = body();
    entry.hour = Some(0);
    let signer = SigningKey::from_bytes(&SEED);
    let original = sign_encrypted_entry(&signer, &entry).unwrap();
    let trust = Trust::new(
        entry.network_id,
        DeviceId::from_bytes([9; 32]),
        original.signer,
    );
    // Sign each altered payload so rejection cannot come from a broken signature.
    let extend = |fields: u8, extra: &[u8]| {
        let mut payload = original.payload.to_vec();
        assert_eq!(payload[0], 0xa9);
        payload[0] += fields;
        payload.extend_from_slice(extra);
        SignedEnvelope::from_fields(EnvelopeFields {
            domain: original.domain.clone(),
            signer: original.signer,
            signature: sign_domain(&signer, &original.domain, &payload).into(),
            payload: payload.into(),
        })
        .unwrap()
    };
    let added = extend(1, &[11, 1]);
    let checked = trust.entry(entry.audience_id, &added).unwrap();
    assert_eq!(checked.hour().value(), 0);
    assert_eq!(checked.id(), entry_envelope_hash(&added));
    assert_ne!(checked.id(), entry_envelope_hash(&original));
    for malformed in [
        extend(1, &[10, 1]),
        extend(2, &[11, 1, 11, 2]),
        extend(0, &[0]),
    ] {
        assert!(matches!(
            trust.entry(entry.audience_id, &malformed),
            Err(TrustError::Wire(WireError::Decode(_)))
        ));
    }
}
