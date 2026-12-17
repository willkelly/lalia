//! Installation-local authenticated encryption. Callers separate purposes
//! when deriving keys and bind the exact scope in the associated data.

use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use std::{io, mem::MaybeUninit};
use zeroize::Zeroizing;

pub(super) const OVERHEAD: usize = NONCE_LEN + 16;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid local history seal")
}

pub(super) fn random(bytes: &mut [u8]) -> io::Result<()> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| io::Error::other("cannot obtain secure randomness"))
}

pub(super) struct Key(pub(super) Zeroizing<[u8; 32]>);

impl Key {
    pub(super) fn fresh() -> io::Result<Self> {
        let mut key = Key(Zeroizing::new([0; 32]));
        random(&mut *key.0)?;
        Ok(key)
    }

    pub(super) fn unwrap(&self, aad: Aad<Vec<u8>>, wrapped: &[u8]) -> io::Result<Key> {
        if wrapped.len() != OVERHEAD + 32 {
            return Err(invalid());
        }
        let mut bytes = Zeroizing::new(wrapped.to_vec());
        let mut key = Key(Zeroizing::new([0; 32]));
        key.0.copy_from_slice(self.open(aad, &mut bytes)?);
        Ok(key)
    }

    fn with_cipher<T>(&self, use_key: impl FnOnce(&LessSafeKey) -> io::Result<T>) -> io::Result<T> {
        // ring's ChaCha key holds its own copy of the key words. Wipe
        // that slot on every exit without constructing an invalid all-zero
        // LessSafeKey. Revisit this if ring ever needs a destructor.
        const { assert!(!std::mem::needs_drop::<LessSafeKey>()) };
        let mut slot = Zeroizing::new(MaybeUninit::uninit());
        let key = UnboundKey::new(&CHACHA20_POLY1305, &*self.0).map_err(|_| invalid())?;
        use_key(slot.write(LessSafeKey::new(key)))
    }

    pub(super) fn seal(&self, aad: Aad<Vec<u8>>, data: &[u8]) -> io::Result<Vec<u8>> {
        let mut nonce = [0; NONCE_LEN];
        random(&mut nonce)?;
        let mut sealed = Zeroizing::new(Vec::with_capacity(data.len() + OVERHEAD));
        sealed.extend_from_slice(&nonce);
        sealed.extend_from_slice(data);
        let tag = self.with_cipher(|key| {
            key.seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                aad,
                &mut sealed[NONCE_LEN..],
            )
            .map_err(|_| invalid())
        })?;
        sealed.extend_from_slice(tag.as_ref());
        Ok(std::mem::take(&mut *sealed))
    }

    pub(super) fn open<'a>(&self, aad: Aad<Vec<u8>>, sealed: &'a mut [u8]) -> io::Result<&'a [u8]> {
        let (nonce, body) = sealed
            .split_first_chunk_mut::<NONCE_LEN>()
            .ok_or_else(invalid)?;
        let plain = self.with_cipher(|key| {
            key.open_in_place(Nonce::assume_unique_for_key(*nonce), aad, body)
                .map_err(|_| invalid())
        })?;
        Ok(plain)
    }
}
