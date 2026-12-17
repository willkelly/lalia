use lalia::Envelope;
use lalia_core::{safe::Scope, signed::SigningKey};

fn key(name: &str) -> SigningKey {
    let byte = match name {
        "a" => 1,
        "b" => 2,
        _ => panic!("unexpected endpoint"),
    };
    SigningKey::from_bytes(&[byte; 32])
}

pub fn endpoint(name: &str) -> String {
    hex::encode(key(name).verifying_key().to_bytes())
}

pub fn signed(mut post: Envelope) -> Envelope {
    let a = key("a");
    let b = key("b");
    let scope = Scope::pair(a.verifying_key().to_bytes(), b.verifying_key().to_bytes());
    scope.sign(&a, &mut post).unwrap();
    post
}
