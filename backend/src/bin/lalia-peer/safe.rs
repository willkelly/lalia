//! Adapt the paired endpoint keys to the core's signed text protocol.
use iroh::{EndpointId, SecretKey};
use lalia::Envelope;
pub(super) use lalia_core::safe::Wire;
use lalia_core::{safe::Scope, signed::SigningKey};

pub(super) fn pair(author: EndpointId, other: EndpointId) -> Scope {
    Scope::pair(*author.as_bytes(), *other.as_bytes())
}

pub(super) fn sign(scope: Scope, key: &SecretKey, post: &mut Envelope) -> Result<(), &'static str> {
    let seed = zeroize::Zeroizing::new(key.to_bytes());
    scope.sign(&SigningKey::from_bytes(&seed), post)
}
