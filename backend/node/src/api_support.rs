//! Explicit facade helpers for `lalia-api` so `lalia-api` depends ONLY on `lalia-node`

use anyhow::{Result, anyhow};
use lalia_proto::wire::{decode, encode};

/// Compute a 32-byte BLAKE3 hash.
pub fn blake3_hash(data: &[u8]) -> [u8; 32] {
    *blake3::hash(data).as_bytes()
}

/// Encode a `minicbor::Encode` value to canonical CBOR bytes.
pub fn encode_cbor<T: minicbor::Encode<()>>(val: &T) -> Result<Vec<u8>> {
    encode(val).map_err(|e| anyhow!("{e}"))
}

/// Decode a `minicbor::Decode` value from CBOR bytes.
pub fn decode_cbor<'a, T: minicbor::Decode<'a, ()>>(bytes: &'a [u8]) -> Result<T> {
    decode(bytes).map_err(|e| anyhow!("{e}"))
}
