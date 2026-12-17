//! The signed record, not a hop's projection of its fields, is the unit of
//! storage and retransmission. Pair-scoped records are development fixtures;
//! network channels use the roster-bound history event inside the same frame.
use crate::{
    Ack, Envelope, MAX_ENVELOPE, Peer, SAFE_CHAT,
    signed::{self, Digest, PublicKey, SigningKey, Value},
};
use data_encoding::HEXLOWER;
use serde::{Deserialize, Serialize};

const KIND: &str = "safePost";
pub const INVALID: &str = "invalid signed Safe mode post";
const TOO_LARGE: &str = "signed Safe mode post exceeds 64 KiB";
const WRAPPER: usize = br#"{"safe":""}"#.len();

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Wire {
    safe: String,
}

// General also uses this wrapper for inner packets containing file keys.
impl std::fmt::Debug for Wire {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wire").finish_non_exhaustive()
    }
}

#[derive(Clone, Copy)]
pub struct Scope {
    network: Digest,
    author: PublicKey,
}

impl Scope {
    pub fn pair(author: PublicKey, other: PublicKey) -> Self {
        let mut keys = [author, other];
        keys.sort_unstable();
        let pair = Value::Array(keys.map(|key| Value::Bytes(key.to_vec())).into());
        Self {
            network: signed::hash("safe-pair", &pair).expect("two fixed-size public keys"),
            author,
        }
    }

    pub fn sign(self, key: &SigningKey, post: &mut Envelope) -> Result<(), &'static str> {
        if key.verifying_key().to_bytes() != self.author
            || !post.is_plain_text()
            || !post.extensions.is_empty()
            || post.id.contains(':')
        {
            return Err(INVALID);
        }
        if post.text.len() + post.id.len() > (MAX_ENVELOPE - WRAPPER) / 2 {
            return Err(TOO_LARGE);
        }
        let fields = [
            Value::Bytes(self.network.to_vec()),
            Value::Text(post.id.clone()),
            Value::Text(post.text.clone()),
            post.ts
                .map_or(Value::Null, |ts| Value::Bytes(ts.to_be_bytes().to_vec())),
            Value::Array(vec![]),
            Value::Map(vec![]),
        ];
        let record = signed::sign(KIND, &fields, &[key]).map_err(|_| INVALID)?;
        if record.len() > (MAX_ENVELOPE - WRAPPER) / 2 {
            return Err(TOO_LARGE);
        }
        post.extensions.insert(
            Envelope::SAFE_RECORD.into(),
            HEXLOWER.encode(&record).into(),
        );
        Ok(())
    }

    /// Compare every cached field, including the author-qualified ID, with
    /// the signed statement. Return the ID without signature bytes.
    pub fn check(self, post: &Envelope, remote: Option<&str>) -> Result<Digest, Ack> {
        let wire = Wire::stored(post).ok_or_else(|| Ack::Deferred {
            reason: "signed Safe mode post required".into(),
        })?;
        let (mut projected, id) = wire.open(self)?;
        if let Some(author) = remote {
            projected.id = format!("{author}:{}", projected.id);
        }
        if &projected != post {
            return Err(invalid());
        }
        Ok(id)
    }
}

fn invalid() -> Ack {
    Ack::Rejected {
        reason: INVALID.into(),
    }
}

fn unavailable() -> Ack {
    Ack::Deferred {
        reason: "Safe mode requires a network or signing key not available here".into(),
    }
}

impl Peer {
    /// Unknown required semantics cannot be projected. Only keep an opaque
    /// copy after independently checking the fixed routing prefix, author
    /// and record kind. In particular, an unfamiliar signer is not enough.
    pub fn pending_safe_id(&self, wire: &Wire) -> Option<Digest> {
        let scope = self.safe_scope(false).ok()?;
        let bytes = wire.bytes().ok()?;
        let record = signed::verify(&bytes, &[scope.author], &[]).ok()?;
        if record.kind() != KIND || record.fields().is_some() {
            return None;
        }
        let Value::Array(fields) = signed::decode(record.field_bytes()).ok()? else {
            return None;
        };
        let Value::Bytes(network) = fields.first()? else {
            return None;
        };
        (network.as_slice() == scope.network).then(|| record.id())
    }

    pub(crate) fn safe_scope(&self, own: bool) -> Result<Scope, Ack> {
        let key = |name: &str| -> Result<PublicKey, Ack> {
            HEXLOWER
                .decode(name.as_bytes())
                .map_err(|_| unavailable())?
                .try_into()
                .map_err(|_| unavailable())
        };
        let local = key(&self.local)?;
        let remote = key(&self.remote)?;
        Ok(if own {
            Scope::pair(local, remote)
        } else {
            Scope::pair(remote, local)
        })
    }
}

impl Wire {
    pub(crate) const MAX_BYTES: usize = (MAX_ENVELOPE - WRAPPER) / 2;

    /// Frame opaque bytes for replay. This alone authenticates nothing.
    pub fn wrap(bytes: &[u8]) -> Option<Self> {
        (bytes.len() <= Self::MAX_BYTES).then(|| Self {
            safe: HEXLOWER.encode(bytes),
        })
    }

    pub fn stored(post: &Envelope) -> Option<Self> {
        let safe = post
            .extensions
            .get(Envelope::SAFE_RECORD)?
            .as_str()?
            .to_owned();
        Some(Self { safe })
    }

    pub fn verify(self, scope: Scope) -> Result<Envelope, Ack> {
        self.open(scope).map(|(message, _)| message)
    }

    pub fn bytes(&self) -> Result<Vec<u8>, Ack> {
        if self.safe.len() > MAX_ENVELOPE - WRAPPER {
            return Err(invalid());
        }
        HEXLOWER.decode(self.safe.as_bytes()).map_err(|_| invalid())
    }

    pub(super) fn open(self, scope: Scope) -> Result<(Envelope, Digest), Ack> {
        let bytes = self.bytes()?;
        let record = signed::verify(&bytes, &[scope.author], &[]).map_err(|error| match error {
            signed::Error::InvalidSigners => unavailable(),
            _ => invalid(),
        })?;
        if record.kind() != KIND {
            return Err(invalid());
        }
        let fields = record.fields().ok_or_else(|| Ack::Deferred {
            reason: "unsupported Safe mode requirement".into(),
        })?;
        let [
            Value::Bytes(network),
            Value::Text(id),
            Value::Text(text),
            time,
            Value::Array(_),
            Value::Map(_),
        ] = fields
        else {
            return Err(invalid());
        };
        if network.len() != scope.network.len() || id.contains(':') {
            return Err(invalid());
        }
        if network.as_slice() != scope.network {
            return Err(unavailable());
        }
        let ts = match time {
            Value::Null => None,
            Value::Bytes(bytes) => Some(i64::from_be_bytes(
                bytes.as_slice().try_into().map_err(|_| invalid())?,
            )),
            _ => return Err(invalid()),
        };
        let post = Envelope {
            chat: SAFE_CHAT.into(),
            id: id.clone(),
            text: text.clone(),
            reply: None,
            ts,
            extensions: [(Envelope::SAFE_RECORD.into(), self.safe.into())].into(),
        };
        if !post.is_plain_text() {
            return Err(invalid());
        }
        Ok((post, record.id()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn signed_text_is_bound_to_the_author_network_and_exact_fields() {
        let key = SigningKey::from_bytes(&[1; 32]);
        let author = key.verifying_key().to_bytes();
        let other = SigningKey::from_bytes(&[2; 32]).verifying_key().to_bytes();
        let scope = Scope::pair(author, other);
        let mut post = serde_json::from_value(json!({
            "chat":SAFE_CHAT, "id":"id", "text":"\nCafé 🎵", "ts":i64::MIN
        }))
        .unwrap();
        scope.sign(&key, &mut post).unwrap();
        let wire = Wire::stored(&post).unwrap();
        assert_eq!(wire.clone().verify(scope).unwrap(), post);
        for wrong in [
            Scope::pair(other, author),
            Scope::pair(
                author,
                SigningKey::from_bytes(&[3; 32]).verifying_key().to_bytes(),
            ),
        ] {
            assert!(matches!(
                wire.clone().verify(wrong),
                Err(Ack::Deferred { .. })
            ));
        }
        let mut changed = HEXLOWER.decode(wire.safe.as_bytes()).unwrap();
        let index = changed
            .windows(4)
            .position(|bytes| bytes == b"Caf\xc3")
            .unwrap();
        changed[index] = b'c';
        assert!(matches!(
            Wire {
                safe: HEXLOWER.encode(&changed)
            }
            .verify(scope),
            Err(Ack::Rejected { .. })
        ));
        let extra = json!({"safe":wire.safe,"text":"fallback"});
        assert!(serde_json::from_value::<Wire>(extra).is_err());
    }

    #[test]
    fn an_unrecognized_requirement_is_not_a_plain_text_fallback() {
        let key = SigningKey::from_bytes(&[1; 32]);
        let scope = Scope::pair(
            key.verifying_key().to_bytes(),
            SigningKey::from_bytes(&[2; 32]).verifying_key().to_bytes(),
        );
        let signed = signed::sign(
            KIND,
            &[
                Value::Bytes(scope.network.to_vec()),
                Value::Text("id".into()),
                Value::Text("fallback".into()),
                Value::Null,
                Value::Array(vec![Value::Text("sealed_v2".into())]),
                Value::Map(vec![]),
            ],
            &[&key],
        )
        .unwrap();
        let wire = Wire {
            safe: HEXLOWER.encode(&signed),
        };
        assert!(matches!(wire.verify(scope), Err(Ack::Deferred { .. })));
    }
}
