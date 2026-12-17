//! Signed snapshots on a live link. The wire is `payload || signature[64]`.
//! The verifier supplies the topic, certified key and link context locally.
//! Ed25519 signs the canonical CBOR array (see [`crate::signed`]):
//!
//! ```text
//! ["lalia/live/update", topic, payload_domain, genesis, endpoint,
//!  challenge, sequence, SHA256(UTF8(payload_domain) || 0x00 || payload)]
//! ```
//!
//! The first three fields are text, sequence is unsigned, and all other
//! fields are 32-byte byte strings. The signature binds both the topic
//! and the payload domain, even if two topics use the same encoding.
use crate::signed::{
    self, Digest, Error, PublicKey, SigningKey,
    Value::{Array, Bytes, Text, Unsigned},
};
use ed25519_dalek::{Signature, Signer};
use sha2::{Digest as _, Sha256};

/// Protocol constants, independent of any particular connection.
#[derive(Clone, Copy)]
pub struct Topic {
    pub name: &'static str,
    /// Domain for the canonical payload, without the terminating NUL.
    pub payload_domain: &'static str,
}

impl Topic {
    /// Stable content commitment, independent of the link or signing key.
    pub fn digest(self, payload: &[u8]) -> Digest {
        Sha256::new()
            .chain_update(self.payload_domain)
            .chain_update([0])
            .chain_update(payload)
            .finalize()
            .into()
    }

    fn transcript(
        self,
        genesis: Digest,
        endpoint: PublicKey,
        challenge: Digest,
        sequence: u64,
        payload: &[u8],
    ) -> Result<Vec<u8>, Error> {
        signed::encode(&Array(vec![
            Text("lalia/live/update".into()),
            Text(self.name.into()),
            Text(self.payload_domain.into()),
            Bytes(genesis.to_vec()),
            Bytes(endpoint.to_vec()),
            Bytes(challenge.to_vec()),
            Unsigned(sequence),
            Bytes(self.digest(payload).to_vec()),
        ]))
    }

    /// Append the signature to the caller's canonical payload.
    pub fn sign(
        self,
        key: &SigningKey,
        genesis: Digest,
        endpoint: PublicKey,
        challenge: Digest,
        sequence: u64,
        mut payload: Vec<u8>,
    ) -> Result<Vec<u8>, Error> {
        let message = self.transcript(genesis, endpoint, challenge, sequence, &payload)?;
        payload.extend(key.sign(&message).to_bytes());
        Ok(payload)
    }

    /// Return the exact authenticated payload. The caller bounds the frame,
    /// supplies a fresh verifier challenge and the expected update number,
    /// and checks the topic's permissions and payload schema.
    pub fn verify(
        self,
        signing_key: PublicKey,
        genesis: Digest,
        endpoint: PublicKey,
        challenge: Digest,
        sequence: u64,
        bytes: &[u8],
    ) -> Result<&[u8], Error> {
        let (payload, signature) = bytes.split_last_chunk().ok_or(Error::InvalidSignature)?;
        let message = self.transcript(genesis, endpoint, challenge, sequence, payload)?;
        signed::verify_signature(&signing_key, &message, &Signature::from_bytes(signature))?;
        Ok(payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use data_encoding::HEXLOWER;

    #[test]
    fn authenticated_topic_and_payload_domain_are_independent() {
        let status = Topic {
            name: "status",
            payload_domain: "lalia/status/text",
        };
        let key = SigningKey::from_bytes(&[1; 32]);
        let sequence = 0x0102030405060708;
        let wire = status
            .sign(&key, [2; 32], [3; 32], [4; 32], sequence, b"busy".to_vec())
            .unwrap();
        // Independent CBOR transcript and OpenSSL Ed25519 signature.
        assert_eq!(
            HEXLOWER.encode(&wire),
            concat!(
                "62757379",
                "5b87ae7f865eb1bfb0ccdd08100d12785d6653c88eb7fabcc33219b8324cd86c",
                "180c3e67456f0fd656c2b7196e72cd9975d1827d18e1336065055ec582015b04"
            )
        );
        let verify = |topic: Topic| {
            topic.verify(
                key.verifying_key().to_bytes(),
                [2; 32],
                [3; 32],
                [4; 32],
                sequence,
                &wire,
            )
        };
        assert_eq!(verify(status).unwrap(), b"busy");
        for crossed in [
            Topic {
                name: "folders",
                ..status
            },
            Topic {
                payload_domain: "lalia/status/json",
                ..status
            },
        ] {
            assert_eq!(verify(crossed), Err(Error::InvalidSignature));
        }
    }
}
