//! Literal inputs are independent of both the reader and a future writer.
#![cfg(feature = "keys")]

use hegel::{TestCase, generators as gs};
use lalia_proto::app::{Operation, Read, Root, read};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId};
use lalia_proto::wire::encode;

// Stamp 1000, publisher 0x11 repeated, package "list", format 1, kind 2.
const HEAD: &str = concat!(
    "001903e8025824",
    "1111111111111111111111111111111111111111111111111111111111111111",
    "6c6973740301040205"
);
const REFERENCE: &str = concat!(
    "0684",
    "58200000000000000000000000000000000000000000000000000000000000000000",
    "58202222222222222222222222222222222222222222222222222222222222222222",
    "5033333333333333333333333333333333",
    "58204444444444444444444444444444444444444444444444444444444444444444"
);

fn bytes(value: &str) -> Vec<u8> {
    hex::decode(value).unwrap()
}

#[test]
fn exact_root_or_no_reference() {
    let package = [[0x11; 32].as_slice(), b"list"].concat();
    let root = Root {
        audience: AudienceId::from_bytes([0; 32]),
        device: DeviceId::from_bytes([0x22; 32]),
        event: EventId::from_bytes([0x33; 16]),
        hash: EntryHash::from_bytes([0x44; 32]),
    };
    for (map, tail, reference) in [("a5", "", None), ("a6", REFERENCE, Some(root))] {
        let raw = bytes(&format!("{map}{HEAD}42ff00{tail}"));
        let expected = Operation {
            stamp_ms: 1000,
            package: &package,
            format: 1,
            kind: 2,
            body: &[255, 0],
            root: reference,
        };
        assert_eq!(read(&raw), Read::Known(expected), "exact reference");
        for end in 0..raw.len() {
            assert!(matches!(read(&raw[..end]), Read::Damaged(_)), "short {end}");
        }
        let mut extra = raw;
        extra.push(0);
        assert_eq!(read(&extra), Read::Damaged(None), "trailing byte");
    }
}

#[test]
fn ambiguous_or_malformed_fields_never_become_roots() {
    for tail in ["06f6", "0680", "0600", "068400000000"] {
        let raw = bytes(&format!("a6{HEAD}40{tail}"));
        assert_eq!(read(&raw), Read::Damaged(Some(1000)), "bad tuple {tail}");
    }
    for tail in ["0001", "0540", "2000", "616100", "182000182001"] {
        let raw = bytes(&format!("bf{HEAD}40{tail}ff"));
        assert_eq!(read(&raw), Read::Damaged(None), "invalid map {tail}");
    }
    for bad in ["ff", "81ff", "a100ff", "bf00ff", "9fc0ffff", "f81f"] {
        let invalid = bytes(&format!("a6{HEAD}401820{bad}"));
        assert_eq!(read(&invalid), Read::Damaged(None), "bad value {bad}");
    }
    for good in ["f820", "9fbf0102ffff", "bf00c08101ff", "81bf0041ffff"] {
        let raw = bytes(&format!("a6{HEAD}401820{good}"));
        assert!(matches!(read(&raw), Read::Known(_)), "valid value {good}");
    }
    let valid = bytes(&format!("bf{HEAD}40182001ff"));
    assert!(matches!(read(&valid), Read::Known(_)));
    for (old, new) in [
        ("582000", "581f"),
        ("582022", "581f"),
        ("5033", "4f"),
        ("582044", "581f"),
    ] {
        let bad = REFERENCE.replacen(old, new, 1);
        let raw = bytes(&format!("a6{HEAD}40{bad}"));
        assert_eq!(read(&raw), Read::Damaged(Some(1000)), "reference {old}");
    }
    let long = REFERENCE.replacen("0684", "0685", 1);
    let raw = bytes(&format!("a6{HEAD}40{long}f6"));
    assert_eq!(read(&raw), Read::Damaged(Some(1000)), "fifth element");
    for bad in ["List", "1ist", "li/t", "lis.", "lIst"] {
        let name = HEAD.replace("6c697374", &hex::encode(bad));
        let raw = bytes(&format!("a5{name}40"));
        assert_eq!(read(&raw), Read::Damaged(Some(1000)), "package {bad}");
    }
}

#[test]
fn each_field_has_its_own_type_and_limits() {
    for (old, new) in [
        ("1903e8", "1bffffffffffffffff"),
        ("1903e8", "f6"),
        ("0301", "0320"),
        ("0301", "031b0000000100000000"),
        ("0402", "0420"),
        ("0402", "041b0000000100000000"),
        ("0540", "0560"),
    ] {
        let raw = format!("a5{HEAD}40").replacen(old, new, 1);
        assert!(matches!(read(&bytes(&raw)), Read::Damaged(_)), "{old}");
    }
    let fields = ["0001", &HEAD[8..HEAD.len() - 10], "0301", "0402", "0540"];
    for missing in fields {
        let raw = fields.concat().replacen(missing, "", 1);
        let raw = bytes(&format!("a4{raw}"));
        assert!(matches!(read(&raw), Read::Damaged(_)), "missing {missing}");
    }
    for n in [31, 32, 33, 64, 65] {
        let mut raw = bytes("a5000102");
        raw.extend(encode(&minicbor::bytes::ByteVec::from(vec![b'a'; n])).unwrap());
        raw.extend(bytes("030104020540"));
        assert_eq!(matches!(read(&raw), Read::Known(_)), (33..=64).contains(&n));
    }
}

#[hegel::test]
fn opaque_bodies_and_future_fields(tc: TestCase) {
    let n = tc.draw(gs::integers::<usize>().max_value(2048));
    let byte = tc.draw(gs::integers::<u8>());
    let body = vec![byte; n];
    let mut raw = bytes(&format!("a6{HEAD}"));
    raw.extend(encode(&minicbor::bytes::ByteVec::from(body.clone())).unwrap());
    let at = raw.len();
    let other = tc.draw(gs::integers::<u64>().min_value(32));
    for key in [1, 7, 31, 32, other, u64::MAX] {
        raw.truncate(at);
        raw.extend(encode(&key).unwrap());
        raw.extend([0xa1, 0, 0x81, 1]);
        if key < 32 {
            assert_eq!(read(&raw), Read::Newer(Some(1000)), "required {key}");
        } else {
            let Read::Known(value) = read(&raw) else {
                panic!("ignorable field {key}");
            };
            assert_eq!(value.body, body, "opaque bytes");
            assert_eq!(value.root, None);
        }
    }
}
