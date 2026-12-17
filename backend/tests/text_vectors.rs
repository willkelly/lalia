use lalia::{Ack, Envelope, Input, Peer, driver::Driver};
use lalia_core::{
    safe::{Scope, Wire},
    signed::{self, Error, SigningKey},
};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};

fn expand(spec: &Value, post: &mut Envelope, wire_size: usize) -> Value {
    post.text = "x".repeat(serde_json::from_value(spec["x_count"].clone()).unwrap());
    let safe = [
        spec["prefix"].as_str().unwrap(),
        &hex::encode(&post.text),
        spec["suffix"].as_str().unwrap(),
    ]
    .concat();
    let wire = json!({"safe": safe});
    let bytes = serde_json::to_vec(&wire).unwrap();
    assert_eq!(bytes.len(), wire_size);
    assert_eq!(hex::encode(digest(&SHA256, &bytes)), spec["wire_sha256"]);
    wire
}

// Distinguish malformed CBOR and bad signatures from valid signed records
// rejected only by the Safe mode schema or wire budget.
fn check_record(name: &str, frame: &Value, author: signed::PublicKey) {
    let bytes = hex::decode(frame["safe"].as_str().unwrap()).unwrap();
    let error = match name {
        "excess_extensions" | "excess_depth" => Some(Error::Limit),
        "negative_extension" | "float_extension" => Some(Error::InvalidCbor),
        "wrong_signer" => Some(Error::InvalidSigners),
        "altered_text" | "altered_signature" | "altered_requires" => Some(Error::InvalidSignature),
        _ => None,
    };
    assert_eq!(
        signed::verify(&bytes, &[author], &[]).err(),
        error,
        "{name}"
    );
}

#[test]
fn paired_safe_posts_match_the_independent_vectors() {
    let vectors: Value = serde_json::from_str(include_str!("../../doc/vectors/text.json")).unwrap();
    let key = |name: &str| {
        SigningKey::from_bytes(&[serde_json::from_value(vectors[name].clone()).unwrap(); 32])
    };
    let signer = key("author_seed_byte");
    let author = signer.verifying_key().to_bytes();
    let other = key("other_seed_byte").verifying_key().to_bytes();
    let scope = Scope::pair(author, other);
    let peer = Peer::new(hex::encode(other), hex::encode(author))
        .with_safe_chat()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();

    for (name, expected) in vectors["expected"].as_object().unwrap() {
        let mut post: Envelope = serde_json::from_value(vectors["post"].clone()).unwrap();
        let mut frame = vectors[name].clone();
        if frame.get("x_count").is_some() {
            let fits = expected == "accepted";
            frame = expand(&frame, &mut post, if fits { 65_535 } else { 65_537 });
            let mut local = post.clone();
            if fits {
                scope.sign(&signer, &mut local).unwrap();
                assert_eq!(json!(Wire::stored(&local)), frame);
            } else {
                assert!(scope.sign(&signer, &mut local).is_err());
            }
        }

        let wire = serde_json::from_value::<Wire>(frame.clone());
        if expected == "invalid_wrapper" {
            assert!(wire.is_err(), "{name}");
            continue;
        }
        check_record(name, &frame, author);

        // Start fresh so a conflict on m1 cannot hide acceptance.
        let mut receiver = Driver::paired(&dir.path().join(name), peer.clone()).unwrap();
        receiver.apply(Input::ConnectedText).unwrap();
        let (ack, changed) = receiver.receive_safe(wire.unwrap()).unwrap();
        assert_eq!(&json!(ack)["result"], expected, "{name}: {ack:?}");
        let pending = name == "unknown_requirement";
        assert_eq!(changed, expected == "accepted" || pending, "{name}");
        assert_eq!(
            receiver.snapshot(None, None)["safe_pending"],
            if pending { json!(1) } else { Value::Null },
            "{name}"
        );
        if expected == "accepted" {
            assert_eq!(ack, Ack::ACCEPTED);
            post.id = format!("{}:{}", hex::encode(author), post.id);
            post.extensions
                .insert(Envelope::SAFE_RECORD.into(), frame["safe"].clone());
            assert_eq!(
                receiver.safe_posts().next().unwrap().message(),
                &post,
                "{name}"
            );
        } else {
            assert!(receiver.safe_posts().next().is_none(), "{name}");
            assert_eq!(receiver.writes(), 0, "{name}");
        }
    }
}
