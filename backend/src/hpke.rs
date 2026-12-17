//! Single-shot RFC 9180 Base mode for General epoch secrets. The caller
//! supplies a certified X25519 recipient key and binds the context in `info`.
//! Base mode does not authenticate the sender.
use curve25519_dalek::MontgomeryPoint;
use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, Tag, UnboundKey},
    hkdf::{self, HKDF_SHA256},
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::io;
use zeroize::{Zeroize, Zeroizing};

// RFC 9180 §§4.1, 5: DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, ChaCha20Poly1305.
const KEM: &[u8] = b"HPKE-v1KEM\x00\x20";
const HPKE: &[u8] = b"HPKE-v1HPKE\x00\x20\x00\x01\x00\x03";

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid HPKE key or ciphertext")
}

/// Raw X25519 private key, clamped at multiplication time.
/// Dalek's `mul_base_clamped` and `mul_clamped` take the scalar by value,
/// so we cannot wipe the copies inside those calls.
pub struct Secret(Zeroizing<[u8; 32]>);

impl Secret {
    pub fn generate() -> io::Result<Self> {
        let mut bytes = Zeroizing::new([0; 32]);
        SystemRandom::new()
            .fill(&mut *bytes)
            .map_err(|_| io::Error::other("cannot obtain secure randomness"))?;
        Ok(Self(bytes))
    }

    pub fn from_bytes(mut bytes: [u8; 32]) -> Self {
        let secret = Self(Zeroizing::new(bytes));
        bytes.zeroize();
        secret
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn public(&self) -> [u8; 32] {
        MontgomeryPoint::mul_base_clamped(*self.0).to_bytes()
    }

    fn dh(&self, peer: &[u8; 32]) -> io::Result<Zeroizing<MontgomeryPoint>> {
        let dh = Zeroizing::new(MontgomeryPoint(*peer).mul_clamped(*self.0));
        // RFC 9180 §7.1.4: reject all-zero DH, including noncanonical
        // encodings of low-order inputs. Dalek compares points in constant time.
        if *dh == MontgomeryPoint([0; 32]) {
            return Err(invalid());
        }
        Ok(dh)
    }

    /// Authenticate and recover an epoch secret using the sender's `info`.
    pub fn unwrap(&self, info: &[u8], input: &[u8; 80]) -> io::Result<Zeroizing<[u8; 32]>> {
        let (enc, body) = input.split_first_chunk::<32>().ok_or_else(invalid)?;
        let (ciphertext, tag) = body.split_first_chunk::<32>().ok_or_else(invalid)?;
        let (key, nonce) = setup(self.dh(enc)?, enc, &self.public(), info)?;
        let mut plaintext = Zeroizing::new(*ciphertext);
        let tag = Tag::try_from(tag).map_err(|_| invalid())?;
        key.open_in_place_separate_tag(nonce, Aad::empty(), tag, &mut *plaintext, 0..)
            .map_err(|_| invalid())?;
        Ok(plaintext)
    }
}

/// Return `enc || ciphertext || tag` with empty AEAD associated data.
pub fn wrap(recipient: &[u8; 32], info: &[u8], plaintext: &[u8; 32]) -> io::Result<[u8; 80]> {
    let mut output = Zeroizing::new([0; 80]);
    output[32..64].copy_from_slice(plaintext);
    let ephemeral = Secret::generate()?;
    let (enc, tag) = seal(&ephemeral, recipient, info, &[], &mut output[32..64])?;
    output[..32].copy_from_slice(&enc);
    output[64..].copy_from_slice(tag.as_ref());
    Ok(*output)
}

fn seal(
    ephemeral: &Secret,
    recipient: &[u8; 32],
    info: &[u8],
    aad: &[u8],
    message: &mut [u8],
) -> io::Result<([u8; 32], Tag)> {
    let enc = ephemeral.public();
    let (key, nonce) = setup(ephemeral.dh(recipient)?, &enc, recipient, info)?;
    let tag = key
        .seal_in_place_separate_tag(nonce, Aad::from(aad), message)
        .map_err(|_| io::Error::other("cannot wrap epoch secret"))?;
    Ok((enc, tag))
}

fn setup(
    dh: Zeroizing<MontgomeryPoint>,
    enc: &[u8; 32],
    recipient: &[u8; 32],
    info: &[u8],
) -> io::Result<(LessSafeKey, Nonce)> {
    let shared = extract_and_expand(&dh, enc, recipient)?;
    let (key, nonce) = key_schedule(&shared, info)?;
    let key = UnboundKey::new(&CHACHA20_POLY1305, &*key).map_err(|_| invalid())?;
    Ok((LessSafeKey::new(key), nonce))
}

fn extract_and_expand(
    dh: &MontgomeryPoint,
    enc: &[u8; 32],
    recipient: &[u8; 32],
) -> io::Result<Zeroizing<[u8; 32]>> {
    // DHKEM ExtractAndExpand. Bind the exact wire encodings, in sender order.
    let ikm = Zeroizing::new([KEM, b"eae_prk", dh.as_bytes()].concat());
    let eae_prk = hkdf::Salt::new(HKDF_SHA256, &[]).extract(&ikm);
    let kem_context = [enc.as_slice(), recipient].concat();
    expand(&eae_prk, KEM, b"shared_secret", &kem_context)
}

fn key_schedule(shared: &[u8; 32], info: &[u8]) -> io::Result<(Zeroizing<[u8; 32]>, Nonce)> {
    // Base key schedule: mode 0, empty psk_id and psk, sequence number 0.
    let psk_id_hash = context_hash(b"psk_id_hash", &[]);
    let info_hash = context_hash(b"info_hash", info);
    let context = [&[0][..], psk_id_hash.as_ref(), info_hash.as_ref()].concat();
    let secret = hkdf::Salt::new(HKDF_SHA256, shared).extract(&[HPKE, b"secret"].concat());
    let key = expand::<32>(&secret, HPKE, b"key", &context)?;
    let nonce = expand::<NONCE_LEN>(&secret, HPKE, b"base_nonce", &context)?;
    Ok((key, Nonce::assume_unique_for_key(*nonce)))
}

// LabeledExtract with empty salt. The key schedule needs these two public
// hashes as bytes, whereas ring's HKDF extract returns an opaque Prk.
fn context_hash(label: &[u8], input: &[u8]) -> hmac::Tag {
    let mut hash = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, &[]));
    hash.update(HPKE);
    hash.update(label);
    hash.update(input);
    hash.sign()
}

fn expand<const N: usize>(
    prk: &hkdf::Prk,
    prefix: &[u8],
    label: &[u8],
    info: &[u8],
) -> io::Result<Zeroizing<[u8; N]>> {
    struct Length(u16);
    impl hkdf::KeyType for Length {
        fn len(&self) -> usize {
            usize::from(self.0)
        }
    }

    let len = u16::try_from(N).map_err(|_| invalid())?;
    let mut output = Zeroizing::new([0; N]);
    prk.expand(&[&len.to_be_bytes(), prefix, label, info], Length(len))
        .and_then(|okm| okm.fill(&mut *output))
        .map_err(|_| invalid())?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes<const N: usize>(hex: &str) -> [u8; N] {
        let mut output = [0; N];
        hex::decode_to_slice(hex, &mut output).unwrap();
        output
    }

    #[test]
    fn rfc9180_appendix_a_2_1_base_sequence_zero() {
        let ephemeral = Secret::from_bytes(bytes(
            "f4ec9b33b792c372c1d2c2063507b684ef925b8c75a42dbcbf57d63ccd381600",
        ));
        let recipient = Secret::from_bytes(bytes(
            "8057991eef8f1f1af18f4a9491d16a1ce333f695d4db8e38da75975c4478e0fb",
        ));
        let pk = bytes("4310ee97d88cc1f088a5576c77ab0cf5c3ac797f3d95139c6c84b5429c59662a");
        assert_eq!(recipient.public(), pk);
        let info = b"Ode on a Grecian Urn";
        let aad = b"Count-0";
        let mut message = *b"Beauty is truth, truth beauty";
        let (enc, tag) = seal(&ephemeral, &pk, info, aad, &mut message).unwrap();
        assert_eq!(
            enc,
            bytes("1afa08d3dec047a643885163f1180476fa7ddb54c6a8029ea33f95796bf2ac4a")
        );
        let dh = recipient.dh(&enc).unwrap();
        let shared = extract_and_expand(&dh, &enc, &pk).unwrap();
        assert_eq!(
            *shared,
            bytes("0bbe78490412b4bbea4812666f7916932b828bba79942424abb65244930d69a7")
        );
        let (key, base_nonce) = key_schedule(&shared, info).unwrap();
        assert_eq!(
            *key,
            bytes("ad2744de8e17f4ebba575b3f5f5a8fa1f69c2a07f6e7500bc60ca6e3e3ec1c91")
        );
        assert_eq!(base_nonce.as_ref(), &bytes("5c4d98150661b848853b547f"));
        assert_eq!(
            hex::encode([message.as_slice(), tag.as_ref()].concat()),
            concat!(
                "1c5250d8034ec2b784ba2cfd69dbdb8af406cfe3ff938e131f0def8c8b60b4db",
                "21993c62ce81883d2dd1b51a28"
            )
        );
    }

    #[test]
    fn only_the_recipient_with_the_same_context_can_open() {
        let recipient = Secret::generate().unwrap();
        let restored = Secret::from_bytes(*recipient.as_bytes());
        let info = b"General\0epoch 4";
        let message = [42; 32];
        let input = wrap(&recipient.public(), info, &message).unwrap();
        let second = wrap(&recipient.public(), info, &message).unwrap();
        assert_ne!(input[..32], second[..32]);
        assert_eq!(*restored.unwrap(info, &input).unwrap(), message);
        assert!(recipient.unwrap(b"General\0epoch 5", &input).is_err());
        assert!(Secret::generate().unwrap().unwrap(info, &input).is_err());
        // Flipping the high bit of enc leaves X25519 unchanged, but must
        // change the KEM context. Also corrupt the body and tag separately.
        for index in [31, 32, 79] {
            let mut altered = input;
            altered[index] ^= 0x80;
            assert!(recipient.unwrap(info, &altered).is_err());
        }
    }

    #[test]
    fn low_order_keys_fail_in_both_directions() {
        let recipient = Secret::generate().unwrap();
        let mut one = [0; 32];
        one[0] = 1;
        let p = bytes("edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f");
        for low in [[0; 32], one, p] {
            assert!(wrap(&low, b"", &[42; 32]).is_err());
            // Forge a valid tag under the predictable all-zero DH result:
            // rejecting an arbitrary bad tag would not prove key validation.
            let zero = Zeroizing::new(MontgomeryPoint([0; 32]));
            let (key, nonce) = setup(zero, &low, &recipient.public(), b"").unwrap();
            let mut input = [0; 80];
            input[..32].copy_from_slice(&low);
            let tag = key
                .seal_in_place_separate_tag(nonce, Aad::empty(), &mut input[32..64])
                .unwrap();
            input[64..].copy_from_slice(tag.as_ref());
            assert!(recipient.unwrap(b"", &input).is_err());
        }
    }
}
