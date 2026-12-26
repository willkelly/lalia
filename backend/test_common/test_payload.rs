//! Check bytes made by a current writer, before adding any later fields.
use lalia_proto::wire::{decode, understood};
use minicbor::{Decode, Decoder, Encode, data::Type};

pub fn written<'a, T: Decode<'a, ()> + Encode<()>>(bytes: &'a [u8]) -> T {
    // A round trip alone would miss a writer that always emitted null.
    // A position in an array (e.g. an alert level) may itself be null.
    fn check(d: &mut Decoder<'_>) {
        let kind = d.datatype().unwrap();
        if matches!(kind, Type::Map | Type::MapIndef) {
            for _ in 0..d.map().unwrap().expect("writer gives the map length") {
                let key = d.i64().unwrap();
                assert_ne!(d.datatype().unwrap(), Type::Null, "null at key {key}");
                check(d);
            }
        } else if matches!(kind, Type::Array | Type::ArrayIndef) {
            for _ in 0..d.array().unwrap().expect("writer gives the list length") {
                check(d);
            }
        } else {
            d.skip().unwrap();
        }
    }
    check(&mut Decoder::new(bytes));
    let read: T = decode(bytes).unwrap();
    assert!(understood(&read, bytes), "{bytes:02x?}");
    read
}
