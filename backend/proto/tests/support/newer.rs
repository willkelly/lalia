//! A roster as a later version writes it, with a key that this one does not know.

use ed25519_dalek::SigningKey;
use lalia_proto::ids::DeviceId;
use lalia_proto::roster::{DOMAIN_ROSTER, RosterBody};
use lalia_proto::wire::{EnvelopeFields, SignedEnvelope, decode, encode, sign_domain};
use minicbor::{Decoder, Encoder};

/// The body, a person, a device, a channel, or the envelope around them.
pub const PLACES: u32 = 5;

pub fn newer(signer: &SigningKey, body: &RosterBody, place: u32) -> SignedEnvelope {
    let plain = encode(body).unwrap();
    let payload = match place {
        0 => add_key(&plain, None),
        // The keys of the three lists in the body.
        1..=3 => add_key(&plain, Some(place + 1)),
        _ => plain,
    };
    let envelope = signed(signer, payload);
    if place == PLACES - 1 {
        decode(&add_key(envelope.as_bytes(), None)).unwrap()
    } else {
        envelope
    }
}

pub fn signed(signer: &SigningKey, payload: Vec<u8>) -> SignedEnvelope {
    let signature = sign_domain(signer, DOMAIN_ROSTER, &payload);
    SignedEnvelope::from_fields(EnvelopeFields {
        domain: DOMAIN_ROSTER.to_owned(),
        signer: DeviceId::from_bytes(signer.verifying_key().to_bytes()),
        payload: payload.into(),
        signature: signature.into(),
    })
    .unwrap()
}

/// Into this map, or into the first record of the list under `list`.
fn add_key(map: &[u8], list: Option<u32>) -> Vec<u8> {
    let mut from = Decoder::new(map);
    let mut to = Encoder::new(Vec::new());
    let keys = from.map().unwrap().unwrap();
    to.map(keys + u64::from(list.is_none())).unwrap();
    for _ in 0..keys {
        let key = from.u32().unwrap();
        to.u32(key).unwrap();
        let start = from.position();
        from.skip().unwrap();
        let mut value = &map[start..from.position()];
        if list == Some(key) {
            let mut records = Decoder::new(value);
            to.array(records.array().unwrap().unwrap()).unwrap();
            let start = records.position();
            records.skip().unwrap();
            let end = records.position();
            to.writer_mut().extend(add_key(&value[start..end], None));
            value = &value[end..];
        }
        to.writer_mut().extend(value);
    }
    if list.is_none() {
        to.u32(200).unwrap().u8(1).unwrap();
    }
    to.into_writer()
}
