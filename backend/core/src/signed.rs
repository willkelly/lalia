//! Pure history record authentication (doc/history.md). The caller supplies
//! the exact pinned signer set for this context. Authentication alone says
//! nothing about the meaning or authority of a record's inner fields.

mod cbor;
#[cfg(any(
    test,
    all(
        feature = "recovery-worker",
        target_arch = "wasm32",
        target_os = "unknown"
    )
))]
pub(crate) mod worker;

use cbor::{Decoder, Encoder};
use curve25519_dalek::{edwards::CompressedEdwardsY, scalar::Scalar};
use ed25519_dalek::{Signature, Signer, VerifyingKey};
use sha2::{Digest as _, Sha256};

pub use cbor::{MAX_BYTES, Value, decode, encode};
pub use ed25519_dalek::SigningKey;

pub type PublicKey = [u8; 32];
pub type Digest = [u8; 32];
const ALGORITHM: &str = "Ed25519";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Limit,
    InvalidCbor,
    InvalidRecord,
    UnsupportedAlgorithm,
    InvalidSigners,
    InvalidSignature,
}

/// H(tag, x) commits to x as a value, not a byte string wrapping x.
pub fn hash(tag: &str, value: &Value) -> Result<Digest, Error> {
    Ok(hash_prefix(tag)?
        .chain_update(encode(value)?)
        .finalize()
        .into())
}

fn hash_prefix(tag: &str) -> Result<Sha256, Error> {
    let mut prefix = Encoder::default();
    prefix.array_header(3)?;
    prefix.text("lalia/history")?;
    prefix.text(tag)?;
    Ok(Sha256::new().chain_update(prefix.finish()))
}

fn record_id(unsigned: &[u8]) -> Result<Digest, Error> {
    // The four original items need their own array head, not the envelope's
    // five-item head or a byte string wrapping the statement.
    let mut statement = Encoder::default();
    statement.array_header(4)?;
    Ok(hash_prefix("record")?
        .chain_update(statement.finish())
        .chain_update(unsigned)
        .finalize()
        .into())
}

fn signing_message(unsigned: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Encoder::default();
    out.array_header(5)?;
    out.text("lalia/history/sign")?;
    out.append(unsigned)?;
    Ok(out.finish())
}

fn check_signers(keys: &[PublicKey]) -> Result<(), Error> {
    if keys.is_empty() || !keys.is_sorted_by(|a, b| a < b) {
        return Err(Error::InvalidSigners);
    }
    Ok(())
}

fn requirements(fields: &[Value]) -> Result<&[Value], Error> {
    let [.., Value::Array(required), Value::Map(_)] = fields else {
        return Err(Error::InvalidRecord);
    };
    if !required.iter().all(|v| matches!(v, Value::Text(_))) {
        return Err(Error::InvalidRecord);
    }
    Ok(required)
}

/// Sign an entire field array including its required features and extensions.
/// Supply 1–256 distinct signing keys in any order. The caller determines
/// the authorized set for this kind and these fields.
pub fn sign(kind: &str, fields: &[Value], keys: &[&SigningKey]) -> Result<Vec<u8>, Error> {
    if keys.len() > cbor::MAX_ENTRIES {
        return Err(Error::Limit);
    }
    let mut keys = keys.to_vec();
    keys.sort_unstable_by_key(|key| key.verifying_key().to_bytes());
    let signers: Vec<_> = keys
        .iter()
        .map(|key| key.verifying_key().to_bytes())
        .collect();
    let (message, mut record) = prepare(kind, fields, &signers)?;
    for key in keys {
        record.bytes(&key.sign(&message).to_bytes())?;
    }
    Ok(record.finish())
}

fn prepare(
    kind: &str,
    fields: &[Value],
    signers: &[PublicKey],
) -> Result<(Vec<u8>, Encoder), Error> {
    check_signers(signers)?;

    let mut inner = Encoder::default();
    inner.array(fields, 0)?;
    requirements(fields)?;

    let mut unsigned = Encoder::default();
    unsigned.text(ALGORITHM)?;
    unsigned.array_header(signers.len())?;
    for key in signers {
        unsigned.bytes(key)?;
    }
    unsigned.text(kind)?;
    unsigned.bytes(&inner.finish())?;
    let unsigned = unsigned.finish();
    let message = signing_message(&unsigned)?;

    let mut record = Encoder::default();
    record.array_header(5)?;
    record.append(&unsigned)?;
    record.array_header(signers.len())?;
    Ok((message, record))
}

/// For a single non-exportable host key. Append exactly the raw Ed25519
/// signature to the returned prefix and verify the complete wire as usual.
pub(crate) fn external_signature(
    kind: &str,
    fields: &[Value],
    signer: PublicKey,
) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let (message, mut record) = prepare(kind, fields, &[signer])?;
    record.bytes_header(Signature::BYTE_SIZE)?;
    Ok((message, record.finish()))
}

#[derive(Debug)]
pub struct Verified<'a> {
    wire: &'a [u8],
    id: Digest,
    signers: Vec<PublicKey>,
    kind: &'a str,
    field_range: std::ops::Range<usize>,
    fields: Option<Vec<Value>>,
}

impl<'a> Verified<'a> {
    /// The exact received record, including all signatures, for relay.
    pub fn wire(&self) -> &'a [u8] {
        self.wire
    }

    /// H("record", [algorithm, signers, kind, bytes]). Alternate valid
    /// signatures authenticate the same statement under the same ID.
    pub fn id(&self) -> Digest {
        self.id
    }

    pub fn signers(&self) -> &[PublicKey] {
        &self.signers
    }

    pub fn kind(&self) -> &'a str {
        self.kind
    }

    pub fn field_bytes(&self) -> &'a [u8] {
        &self.wire[self.field_range.clone()]
    }

    /// Locate a top-level text field in the authenticated wire, even when
    /// another field contains exactly the same bytes.
    pub(crate) fn text_range(&self, index: usize) -> Option<std::ops::Range<usize>> {
        let Value::Text(expected) = self.fields()?.get(index)? else {
            return None;
        };
        let mut input = Decoder::new(self.field_bytes()).ok()?;
        input.array_len().ok()?;
        for _ in 0..index {
            input.value(1).ok()?;
        }
        let text = input.text().ok()?;
        let end = self.field_range.end - input.remaining().len();
        (text == expected).then_some(end - text.len()..end)
    }

    /// None means an unsupported requirement: keep opaque and do not apply.
    /// Callers must also recognize the kind and validate its particular schema.
    pub fn fields(&self) -> Option<&[Value]> {
        self.fields.as_deref()
    }
}

/// `expected` is the exact trusted set (any order), never keys learned
/// from this record. Unknown kinds require the same outer authentication.
pub fn verify<'a>(
    wire: &'a [u8],
    expected: &[PublicKey],
    supported: &[&str],
) -> Result<Verified<'a>, Error> {
    let mut input = Decoder::new(wire)?;
    if input.array_len()? != 5 {
        return Err(Error::InvalidRecord);
    }
    let start = input.remaining();
    if input.text()? != ALGORITHM {
        return Err(Error::UnsupportedAlgorithm);
    }
    if input.array_len()? != expected.len() {
        return Err(Error::InvalidSigners);
    }
    let mut signers = expected.to_vec();
    signers.sort_unstable();
    check_signers(&signers)?;
    for key in &signers {
        if input.bytes()? != key {
            return Err(Error::InvalidSigners);
        }
    }
    let kind = input.text()?;
    let field_bytes = input.bytes()?;
    let field_end = wire.len() - input.remaining().len();
    // Sign the original algorithm, signer array, kind and byte string,
    // including their CBOR heads, without projecting or normalizing fields.
    let unsigned = &start[..start.len() - input.remaining().len()];
    if input.array_len()? != signers.len() {
        return Err(Error::InvalidSignature);
    }
    let message = signing_message(unsigned)?;
    for key in &signers {
        let bytes = input
            .bytes()?
            .try_into()
            .map_err(|_| Error::InvalidSignature)?;
        verify_signature(key, &message, &Signature::from_bytes(bytes))?;
    }
    input.finish()?;

    let Value::Array(fields) = decode(field_bytes)? else {
        return Err(Error::InvalidRecord);
    };
    let understood = requirements(&fields)?
        .iter()
        .all(|v| matches!(v, Value::Text(name) if supported.contains(&name.as_str())));
    Ok(Verified {
        wire,
        id: record_id(unsigned)?,
        signers,
        kind,
        field_range: field_end - field_bytes.len()..field_end,
        fields: understood.then_some(fields),
    })
}

// Require a canonical non-identity prime-order R and canonical S even
// under Cargo feature unification.
fn canonical_signature(sig: &Signature) -> bool {
    CompressedEdwardsY(*sig.r_bytes())
        .decompress_nist_full()
        .is_some()
        && bool::from(Scalar::from_canonical_bytes(*sig.s_bytes()).is_some())
}

#[cfg(not(all(
    feature = "recovery-worker",
    target_arch = "wasm32",
    target_os = "unknown"
)))]
pub(crate) use verify_strict_signature as verify_signature;
#[cfg(all(
    feature = "recovery-worker",
    target_arch = "wasm32",
    target_os = "unknown"
))]
pub(crate) use worker::verify_signature;

pub(crate) fn verify_strict_signature(
    key: &PublicKey,
    message: &[u8],
    sig: &Signature,
) -> Result<(), Error> {
    // verify_strict checks the uncofactored equation and rejects small-order
    // points, but not all mixed-order points.
    if CompressedEdwardsY(*key).decompress_nist_full().is_none() {
        return Err(Error::InvalidSigners);
    }
    if !canonical_signature(sig) {
        return Err(Error::InvalidSignature);
    }
    VerifyingKey::from_bytes(key)
        .map_err(|_| Error::InvalidSigners)?
        .verify_strict(message, sig)
        .map_err(|_| Error::InvalidSignature)
}

#[cfg(test)]
mod tests;
