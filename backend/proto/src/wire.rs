//! Additive, backward/forward compatible `minicbor` framing and Ed25519 envelopes.
//!
//! Every wire struct uses `#[cbor(map)]` with explicit numbered `#[n(k)]` keys so
//! older readers skip unknown fields added by newer writers while wrong wire types
//! fail loudly. In the payload of a feature the number of an unknown key says
//! whether it may be skipped, see [`understood`]. Signatures cover the exact encoded payload bytes (`ByteVec`) so
//! an older reader still verifies a newer writer's signature without losing
//! unknown fields.

use core::fmt;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use minicbor::bytes::{ByteArray, ByteVec};
use minicbor::{Decode, Decoder, Encode};
#[cfg(feature = "keys")]
use std::collections::BTreeSet;
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::ids::DeviceId;

/// Inclusive size of a signed record on the wire, including its envelope.
pub const MAX_RECORD_BYTES: usize = 256 * 1024;

/// The dev admission socket encodes this as the existing `[actual, limit]` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
#[cbor(array)]
pub struct RecordTooLarge {
    #[n(0)]
    pub actual: usize,
    #[n(1)]
    pub limit: usize,
}

impl fmt::Display for RecordTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "signed record is {} bytes; maximum is {}",
            self.actual, self.limit
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    Encode(String),
    Decode(String),
    RecordTooLarge(RecordTooLarge),
    InvalidPublicKey,
    BadSignature,
    DomainMismatch,
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encode(msg) => write!(f, "cbor encode error: {msg}"),
            Self::Decode(msg) => write!(f, "cbor decode error: {msg}"),
            Self::RecordTooLarge(size) => size.fmt(f),
            Self::InvalidPublicKey => write!(f, "invalid Ed25519 public key"),
            Self::BadSignature => write!(f, "Ed25519 signature verification failed"),
            Self::DomainMismatch => write!(f, "signed envelope domain mismatch"),
        }
    }
}

impl std::error::Error for WireError {}

pub fn encode<T: Encode<()>>(value: &T) -> Result<Vec<u8>, WireError> {
    minicbor::to_vec(value).map_err(|e| WireError::Encode(e.to_string()))
}

pub fn decode<'a, T: Decode<'a, ()>>(bytes: &'a [u8]) -> Result<T, WireError> {
    minicbor::decode(bytes).map_err(|e| WireError::Decode(e.to_string()))
}

#[cfg(feature = "keys")]
struct Skip;

#[cfg(feature = "keys")]
impl<'a> Decode<'a, ()> for Skip {
    fn decode(input: &mut Decoder<'a>, _: &mut ()) -> Result<Self, minicbor::decode::Error> {
        input.skip()?;
        Ok(Self)
    }
}

/// The keys of the one map that fills `raw`, each there once.
#[cfg(feature = "keys")]
pub(crate) fn single_map(raw: &[u8]) -> Result<BTreeSet<u64>, WireError> {
    let read = || {
        let mut input = Decoder::new(raw);
        let mut keys = BTreeSet::new();
        for pair in input.map_iter::<u64, Skip>()? {
            if !keys.insert(pair?.0) {
                return Err(minicbor::decode::Error::message("duplicate field"));
            }
        }
        if input.position() != raw.len() {
            return Err(minicbor::decode::Error::message("trailing bytes"));
        }
        Ok(keys)
    };
    read().map_err(|e| WireError::Decode(e.to_string()))
}

/// App checks each field this way, including unknown fields. Leave older
/// features on their original skip rules so peers judge the same bytes alike.
/// A break can finish an indefinite collection only between its elements
/// (between pairs for maps). Decoder::skip alone accepts it as a value.
/// Count definite children without recursion, even for deeply nested input.
#[cfg(feature = "keys")]
pub(crate) fn value(d: &mut Decoder<'_>) -> Option<()> {
    use minicbor::data::Type;

    let mut left = 1u64;
    let mut indefinite = Vec::new();
    loop {
        if left == 0 {
            let Some(&(outer, width)) = indefinite.last() else {
                return Some(());
            };
            if d.datatype().ok()? == Type::Break {
                d.skip().ok()?;
                indefinite.pop();
                left = outer;
                continue;
            }
            left = width;
        }
        left -= 1;
        let (count, width) = match d.datatype().ok()? {
            Type::Break | Type::Unknown(_) => return None,
            Type::Tag => {
                d.tag().ok()?;
                (Some(1), 1)
            }
            Type::Array | Type::ArrayIndef => (d.array().ok()?, 1),
            Type::Map | Type::MapIndef => (d.map().ok()?, 2),
            Type::Simple => {
                let start = d.position();
                if d.simple().ok()? < 32 && d.position() != start + 1 {
                    return None;
                }
                continue;
            }
            Type::Bool
            | Type::Null
            | Type::Undefined
            | Type::U8
            | Type::U16
            | Type::U32
            | Type::U64
            | Type::I8
            | Type::I16
            | Type::I32
            | Type::I64
            | Type::Int
            | Type::F16
            | Type::F32
            | Type::F64
            | Type::Bytes
            | Type::BytesIndef
            | Type::String
            | Type::StringIndef => {
                d.skip().ok()?;
                continue;
            }
        };
        if let Some(n) = count {
            left = left.checked_add(n.checked_mul(width)?)?;
        } else {
            indefinite.push((left, width));
            left = 0;
        }
    }
}

/// Keys of a payload map from this number up may be ignored by a version that
/// does not know them. A lower one must be understood. Never change this: old
/// versions apply it for ever.
pub const FIRST_IGNORABLE_KEY: i64 = 32;

/// Whether this version understands everything that it must in `sent`.
/// `value` must be what `decode` made of these same bytes: only the keys are
/// compared, because then no value can differ. Every feature asks this for its payloads. The
/// rule holds for the maps inside a payload too. `sent` stays as it is.
pub fn understood<T: Encode<()>>(value: &T, sent: &[u8]) -> bool {
    encode(value).is_ok_and(|known| {
        known == sent
            || same_keys(&mut Decoder::new(&known), &mut Decoder::new(sent)).unwrap_or(false)
    })
}

fn same_keys(
    known: &mut Decoder<'_>,
    sent: &mut Decoder<'_>,
) -> Result<bool, minicbor::decode::Error> {
    use minicbor::data::Type::{Array, ArrayIndef, Map, MapIndef};
    match (known.datatype()?, sent.datatype()?) {
        (Map | MapIndef, Map | MapIndef) => {
            let here = fields(known)?;
            for (key, sent) in fields(sent)? {
                let mut value = Decoder::new(sent);
                let same = match here.get(&key) {
                    // What an unknown kind holds is kept as it is, however
                    // deep, and ends here.
                    Some(&known) if known == sent => true,
                    Some(known) => same_keys(&mut Decoder::new(known), &mut value)?,
                    None => key >= FIRST_IGNORABLE_KEY,
                };
                if !same {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Array | ArrayIndef, Array | ArrayIndef) => {
            let (mut a, mut b) = (known.array()?, sent.array()?);
            let mut same = true;
            while more(known, &mut a)? {
                same &= more(sent, &mut b)? && same_keys(known, sent)?;
            }
            Ok(same && !more(sent, &mut b)?)
        }
        _ => {
            known.skip()?;
            sent.skip()?;
            Ok(true)
        }
    }
}

/// One field of a map, if it is there and has this type.
pub fn field<'a, T: Decode<'a, ()>>(map: &'a [u8], key: i64) -> Option<T> {
    decode(fields(&mut Decoder::new(map)).ok()?.get(&key)?).ok()
}

/// The number and the bytes of every field of a map.
pub fn fields<'a>(d: &mut Decoder<'a>) -> Result<BTreeMap<i64, &'a [u8]>, minicbor::decode::Error> {
    let mut fields = BTreeMap::new();
    let mut left = d.map()?;
    while more(d, &mut left)? {
        let key = d.i64()?;
        let start = d.position();
        d.skip()?;
        fields.insert(key, &d.input()[start..d.position()]);
    }
    Ok(fields)
}

/// Whether one more value follows in a map or an array.
fn more(d: &mut Decoder<'_>, left: &mut Option<u64>) -> Result<bool, minicbor::decode::Error> {
    match left {
        Some(0) => Ok(false),
        Some(n) => {
            *n -= 1;
            Ok(true)
        }
        None if d.datatype()? == minicbor::data::Type::Break => {
            d.set_position(d.position() + 1);
            *left = Some(0);
            Ok(false)
        }
        None => Ok(true),
    }
}

pub(crate) fn domain_message(domain: &str, payload: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(domain.len() + 1 + payload.len());
    msg.extend_from_slice(domain.as_bytes());
    msg.push(0);
    msg.extend_from_slice(payload);
    msg
}

pub fn sign_domain(signing_key: &SigningKey, domain: &str, payload: &[u8]) -> [u8; 64] {
    let msg = domain_message(domain, payload);
    signing_key.sign(&msg).to_bytes()
}

pub fn verify_domain(
    signer: &DeviceId,
    domain: &str,
    payload: &[u8],
    sig: &[u8; 64],
) -> Result<(), WireError> {
    check(signer, &domain_message(domain, payload), sig)
}

fn check(signer: &DeviceId, msg: &[u8], sig: &[u8; 64]) -> Result<(), WireError> {
    VerifyingKey::from_bytes(signer.as_bytes())
        .map_err(|_| WireError::InvalidPublicKey)?
        .verify(msg, &Signature::from_bytes(sig))
        .map_err(|_| WireError::BadSignature)
}

/// Signatures found right since this was made, so that each is checked once.
/// It replaces only the signature check. What a record says, and whether its
/// signer may say it, is for the caller to check every time.
#[derive(Default)]
pub struct Signatures(Mutex<Halves>);

impl fmt::Debug for Signatures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Signatures({})", self.count())
    }
}

/// What was checked before changes no answer, so owners compare without it.
impl PartialEq for Signatures {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Signatures {}

/// A full newer half replaces the older one, which bounds the memory.
#[derive(Default)]
struct Halves {
    newer: HashSet<[u8; 32]>,
    older: HashSet<[u8; 32]>,
}

impl Signatures {
    const HALF: usize = 8 * 1024;

    pub fn verify(
        &self,
        signer: &DeviceId,
        domain: &str,
        payload: &[u8],
        sig: &[u8; 64],
    ) -> Result<(), WireError> {
        let msg = domain_message(domain, payload);
        let key = Self::key(signer, &msg, sig);
        if self.contains(&key) {
            return Ok(());
        }
        check(signer, &msg, sig)?;
        self.insert(key);
        Ok(())
    }

    /// Everything that the check reads. Changed bytes are checked again.
    fn key(signer: &DeviceId, msg: &[u8], sig: &[u8; 64]) -> [u8; 32] {
        *blake3::Hasher::new()
            .update(signer.as_bytes())
            .update(sig)
            .update(msg)
            .finalize()
            .as_bytes()
    }

    fn count(&self) -> usize {
        let halves = self.0.lock().unwrap();
        halves.newer.len() + halves.older.len()
    }

    fn contains(&self, key: &[u8; 32]) -> bool {
        let halves = self.0.lock().unwrap();
        halves.newer.contains(key) || halves.older.contains(key)
    }

    fn insert(&self, key: [u8; 32]) {
        let mut halves = self.0.lock().unwrap();
        if halves.newer.len() == Self::HALF {
            halves.older = std::mem::take(&mut halves.newer);
        }
        let _ = halves.newer.insert(key);
    }
}

/// Fields understood by this reader. The payload is itself signed CBOR.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct EnvelopeFields {
    #[n(0)]
    pub domain: String,
    #[n(1)]
    pub signer: DeviceId,
    #[n(2)]
    pub payload: ByteVec,
    #[n(3)]
    pub signature: ByteArray<64>,
}

/// Immutable, so the decoded fields and original bytes cannot diverge.
/// Persist and forward the original, including fields unknown to this reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedEnvelope {
    fields: EnvelopeFields,
    original: Arc<[u8]>,
}

impl std::ops::Deref for SignedEnvelope {
    type Target = EnvelopeFields;

    fn deref(&self) -> &Self::Target {
        &self.fields
    }
}

impl<'a, C> Decode<'a, C> for SignedEnvelope {
    fn decode(
        input: &mut minicbor::Decoder<'a>,
        ctx: &mut C,
    ) -> Result<Self, minicbor::decode::Error> {
        let start = input.position();
        let fields = EnvelopeFields::decode(input, ctx)?;
        let original = Arc::from(&input.input()[start..input.position()]);
        Ok(Self { fields, original })
    }
}

impl<C> Encode<C> for SignedEnvelope {
    fn encode<W: minicbor::encode::Write>(
        &self,
        out: &mut minicbor::Encoder<W>,
        _: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        out.writer_mut()
            .write_all(&self.original)
            .map_err(minicbor::encode::Error::write)
    }
}

impl SignedEnvelope {
    /// Assemble an envelope for a supplied signature. As with CBOR decoding,
    /// the result is unverified and must pass admission before use.
    pub fn from_fields(fields: EnvelopeFields) -> Result<Self, WireError> {
        let original = encode(&fields)?.into();
        Ok(Self { fields, original })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.original
    }

    pub fn check_length(actual: usize) -> Result<(), WireError> {
        if actual > MAX_RECORD_BYTES {
            return Err(WireError::RecordTooLarge(RecordTooLarge {
                actual,
                limit: MAX_RECORD_BYTES,
            }));
        }
        Ok(())
    }

    pub fn check_size(&self) -> Result<(), WireError> {
        Self::check_length(self.original.len())
    }

    /// Bound new input before decoding and require exactly one envelope.
    pub fn from_bytes(raw: &[u8]) -> Result<Self, WireError> {
        Self::check_length(raw.len())?;
        let envelope: Self = decode(raw)?;
        if envelope.as_bytes().len() != raw.len() {
            return Err(WireError::Decode("trailing envelope bytes".into()));
        }
        Ok(envelope)
    }

    pub fn sign<T: Encode<()>>(
        signing_key: &SigningKey,
        domain: &str,
        body: &T,
    ) -> Result<Self, WireError> {
        let payload = encode(body)?;
        let signature = ByteArray::from(sign_domain(signing_key, domain, &payload));
        let envelope = Self::from_fields(EnvelopeFields {
            domain: domain.to_owned(),
            signer: DeviceId::from_bytes(signing_key.verifying_key().to_bytes()),
            payload: ByteVec::from(payload),
            signature,
        })?;
        envelope.check_size()?;
        Ok(envelope)
    }

    /// Verify domain + Ed25519 signature over the exact raw payload bytes and
    /// decode `T` from those bytes (skipping unknown additive fields cleanly).
    /// Check size on admission and publication, never to revoke a saved record.
    pub fn verify_and_decode<T>(&self, expected_domain: &str) -> Result<T, WireError>
    where
        for<'a> T: Decode<'a, ()>,
    {
        self.decode_checked(expected_domain, verify_domain)
    }

    /// The same, without checking a signature again that is in `signatures`.
    pub fn verify_once<T>(
        &self,
        signatures: &Signatures,
        expected_domain: &str,
    ) -> Result<T, WireError>
    where
        for<'a> T: Decode<'a, ()>,
    {
        self.decode_checked(expected_domain, |signer, domain, payload, sig| {
            signatures.verify(signer, domain, payload, sig)
        })
    }

    /// The same for a record of the own store. The caller has compared its
    /// id, which covers signer, domain, payload and signature. The signature
    /// was checked before it was saved.
    pub fn decode_saved<T>(&self, expected_domain: &str) -> Result<T, WireError>
    where
        for<'a> T: Decode<'a, ()>,
    {
        self.decode_checked(expected_domain, |_, _, _, _| Ok(()))
    }

    fn decode_checked<T>(
        &self,
        expected_domain: &str,
        check: impl FnOnce(&DeviceId, &str, &[u8], &[u8; 64]) -> Result<(), WireError>,
    ) -> Result<T, WireError>
    where
        for<'a> T: Decode<'a, ()>,
    {
        if self.domain != expected_domain {
            return Err(WireError::DomainMismatch);
        }
        check(
            &self.signer,
            expected_domain,
            self.payload.as_slice(),
            &self.signature,
        )?;
        decode(self.payload.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_are_bounded_and_checked_once() {
        const DOMAIN: &str = "lalia/test/v1";
        let signing = SigningKey::from_bytes(&[1; 32]);
        let signer = DeviceId::from_bytes(signing.verifying_key().to_bytes());
        let sign = |n: usize| sign_domain(&signing, DOMAIN, &n.to_be_bytes());
        let set = Signatures::default();
        let verify = |n: usize, sig: &[u8; 64]| set.verify(&signer, DOMAIN, &n.to_be_bytes(), sig);
        let key = |n: usize, sig: &[u8; 64]| {
            let msg = domain_message(DOMAIN, &n.to_be_bytes());
            Signatures::key(&signer, &msg, sig)
        };
        let last = 2 * Signatures::HALF;
        for n in 0..=last {
            verify(n, &sign(n)).unwrap();
            assert!(set.count() <= last);
        }
        let kept = |n| set.contains(&key(n, &sign(n)));
        assert!(kept(last) && kept(Signatures::HALF) && !kept(0));
        verify(0, &sign(0)).unwrap();
        assert!(kept(0));

        // Only a set that already has this wrong signature takes it, so what
        // is in the set does not run the check.
        let wrong = sign(1);
        for _ in 0..2 {
            assert_eq!(verify(0, &wrong), Err(WireError::BadSignature));
        }
        set.insert(key(0, &wrong));
        assert_eq!(verify(0, &wrong), Ok(()));
    }
}
