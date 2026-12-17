//! Offline account recovery (doc/recovery.md). `account` is always the
//! certified account revision ID, never a name or a device ID.
use crate::hpke;
use lalia_core::{history::Id, roster::Roster, signed::SigningKey};
use ring::{
    digest::{Context, Digest, SHA256},
    hkdf::{HKDF_SHA256, Salt},
    rand::{SecureRandom, SystemRandom},
};
use std::io;
use zeroize::Zeroizing;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const SYMBOLS: usize = 56; // 256 random bits and 24 checksum bits, no padding.
const GROUP: usize = 4;

/// A random seed followed by its transcription checksum.
pub struct Code(Zeroizing<[u8; 35]>);

pub struct Keys {
    pub signing: SigningKey,
    pub recipient: hpke::Secret,
}

fn checksum(seed: &[u8]) -> Digest {
    let mut hash = Context::new(&SHA256);
    hash.update(b"lalia/recovery/checksum\0");
    hash.update(seed);
    hash.finish()
}

fn invalid_code() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid recovery code")
}

fn group_boundary(symbols: usize) -> bool {
    symbols != 0 && symbols.is_multiple_of(GROUP)
}

impl Code {
    pub fn generate() -> io::Result<Self> {
        let mut bytes = Zeroizing::new([0; 35]);
        let (seed, check) = bytes.split_at_mut(32);
        SystemRandom::new()
            .fill(seed)
            .map_err(|_| io::Error::other("cannot obtain secure randomness"))?;
        check.copy_from_slice(&checksum(seed).as_ref()[..3]);
        Ok(Self(bytes))
    }

    /// This string is a secret. Keep it out of logs and diagnostics.
    pub fn encode(&self) -> Zeroizing<String> {
        let mut text = Zeroizing::new(String::with_capacity(SYMBOLS + SYMBOLS / GROUP - 1));
        let mut bits = Zeroizing::new(0u16);
        let mut available = 0;
        let mut count = 0;
        for &byte in self.0.iter() {
            *bits = (*bits << 8) | u16::from(byte);
            available += 8;
            while available >= 5 {
                if group_boundary(count) {
                    text.push('-');
                }
                available -= 5;
                let index = usize::from((*bits >> available) & 31);
                text.push(char::from(ALPHABET[index]));
                count += 1;
            }
        }
        text
    }

    /// Accept either ASCII case and an optional hyphen or space between
    /// groups. Never guess at ambiguous characters or correct a typo.
    pub fn parse(text: &str) -> io::Result<Self> {
        let mut input = text.bytes().peekable();
        let mut bytes = Zeroizing::new([0; 35]);
        let mut bits = Zeroizing::new(0usize);
        let mut available = 0;
        let mut count = 0;
        for byte in bytes.iter_mut() {
            while available < 8 {
                if group_boundary(count) {
                    input.next_if(|c| matches!(c, b'-' | b' '));
                }
                let symbol = input.next().ok_or_else(invalid_code)?.to_ascii_uppercase();
                let index = ALPHABET
                    .iter()
                    .position(|&c| c == symbol)
                    .ok_or_else(invalid_code)?;
                *bits = (*bits << 5) | index;
                available += 5;
                count += 1;
            }
            available -= 8;
            *byte = (*bits >> available).to_le_bytes()[0];
        }
        let (seed, check) = bytes.split_at(32);
        if input.next().is_some() || check != &checksum(seed).as_ref()[..3] {
            return Err(invalid_code());
        }
        Ok(Self(bytes))
    }

    fn expand(&self, genesis: Id, account: Id, label: &[u8]) -> io::Result<Zeroizing<[u8; 32]>> {
        let prk = Salt::new(HKDF_SHA256, &genesis).extract(&self.0[..32]);
        let mut key = Zeroizing::new([0; 32]);
        prk.expand(&[label, &account], HKDF_SHA256)
            .and_then(|okm| okm.fill(&mut *key))
            .map_err(|_| io::Error::other("cannot derive recovery key"))?;
        Ok(key)
    }

    fn signing(&self, genesis: Id, account: Id) -> io::Result<SigningKey> {
        // Fail to build if a feature change disables dalek's key wipe.
        fn require_wipe<T: zeroize::ZeroizeOnDrop>() {}
        require_wipe::<SigningKey>();
        let seed = self.expand(genesis, account, b"lalia/recovery/signing\0")?;
        Ok(SigningKey::from_bytes(&seed))
    }

    pub fn derive(&self, genesis: Id, account: Id) -> io::Result<Keys> {
        Ok(Keys {
            signing: self.signing(genesis, account)?,
            recipient: hpke::Secret::from_bytes(*self.expand(
                genesis,
                account,
                b"lalia/recovery/recipient\0",
            )?),
        })
    }

    /// Open all certified history generations in authority order, without
    /// returning reset authority. The caller must independently establish
    /// the account revision, pin, freshness and permission to read.
    pub fn open_history(self, roster: &Roster, account: Id) -> io::Result<Vec<hpke::Secret>> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidData, message);
        let recovery = roster
            .recovery(&account)
            .ok_or_else(|| invalid("recovery is not enabled"))?;
        let (salt, scope) = roster
            .recovery_context(&account)
            .ok_or_else(|| invalid("missing recovery context"))?;
        let keys = self.derive(salt, scope)?;
        if recovery.signing != keys.signing.verifying_key().to_bytes()
            || recovery.recipient != keys.recipient.public()
        {
            return Err(invalid("code does not match the enrolled recovery keys"));
        }
        drop(keys.signing);
        // A fork without a current generation is not a successful login.
        // Only the separate account reset flow reconciles those branches.
        let generations = roster.history_generations(&account);
        if generations.is_empty()
            || generations.last().copied() != roster.history_key(&account)
            || generations.len() != recovery.wraps.len()
        {
            return Err(invalid("incomplete recovery history"));
        }
        generations
            .into_iter()
            .map(|public| {
                let ciphertext = recovery
                    .wraps
                    .get(&public)
                    .ok_or_else(|| invalid("missing recovery wrap"))?;
                unwrap_history(&keys.recipient, salt, scope, public, ciphertext)
            })
            .collect()
    }
}

fn info(genesis: Id, account: Id, recipient: &Id, public: &Id) -> Vec<u8> {
    [
        b"lalia/recovery/history\0".as_slice(),
        &genesis,
        &account,
        recipient,
        public,
    ]
    .concat()
}

/// Wrap a history generation to the certified recovery recipient.
pub fn wrap(
    recipient: &Id,
    genesis: Id,
    account: Id,
    history: &hpke::Secret,
) -> io::Result<[u8; 80]> {
    let context = info(genesis, account, recipient, &history.public());
    hpke::wrap(recipient, &context, history.as_bytes())
}

impl Keys {
    /// Check a new backup before committing to its randomized ciphertext.
    pub fn wrap_checked(
        &self,
        salt: Id,
        scope: Id,
        history: &hpke::Secret,
    ) -> io::Result<[u8; 80]> {
        let ciphertext = wrap(&self.recipient.public(), salt, scope, history)?;
        let opened = self.unwrap(salt, scope, history.public(), &ciphertext)?;
        if opened.as_bytes() != history.as_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "new recovery wrap does not match the history key",
            ));
        }
        Ok(ciphertext)
    }

    /// `public` must come from the certified history generation. HPKE Base
    /// alone does not authenticate whoever supplied the ciphertext.
    pub fn unwrap(
        &self,
        genesis: Id,
        account: Id,
        public: Id,
        ciphertext: &[u8; 80],
    ) -> io::Result<hpke::Secret> {
        unwrap_history(&self.recipient, genesis, account, public, ciphertext)
    }
}

fn unwrap_history(
    recipient: &hpke::Secret,
    genesis: Id,
    account: Id,
    public: Id,
    ciphertext: &[u8; 80],
) -> io::Result<hpke::Secret> {
    let context = info(genesis, account, &recipient.public(), &public);
    let history = hpke::Secret::from_bytes(*recipient.unwrap(&context, ciphertext)?);
    if history.public() != public {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "wrong history key",
        ));
    }
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRINTED: &str = "000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFH-QGRK";

    fn bytes<const N: usize>(hex: &str) -> [u8; N] {
        let mut output = [0; N];
        hex::decode_to_slice(hex, &mut output).unwrap();
        output
    }

    #[test]
    fn independent_vector() {
        // Python cryptography, including a fixed HPKE ephemeral (doc/recovery.md).
        let genesis = bytes("202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f");
        let account = bytes("404142434445464748494a4b4c4d4e4f505152535455565758595a5b5c5d5e5f");
        let code = Code::parse(PRINTED).unwrap();
        assert_eq!(code.encode().as_str(), PRINTED);
        let keys = code.derive(genesis, account).unwrap();
        assert_eq!(
            keys.signing.to_bytes(),
            bytes("aa4f36687624c16c09726017181504ea3eead820e124e9a38fc38e191126c3b8")
        );
        assert_eq!(
            *keys.recipient.as_bytes(),
            bytes("5dd244017774b346596e0c2741f7380f75749bac9079fca0d82adb128f83e778")
        );
        let public = bytes("675dd574ed7789310b3d2e7681f3790b466c773b1521fecf36577958371ea52f");
        let ciphertext = bytes(concat!(
            "493e82fc74464a59268817623d2053c5eb8e2cc4a988b4fee179ec6b010d531d",
            "00af4e8e47582d730f4bbb18b6917e71caa99cb6c8ce915342ec967d896936f5",
            "f403390d94ce1fb8e6eb8349583aca9b"
        ));
        let history = keys.unwrap(genesis, account, public, &ciphertext).unwrap();
        assert_eq!(
            *history.as_bytes(),
            bytes("606162636465666768696a6b6c6d6e6f707172737475767778797a7b7c7d7e7f")
        );
    }

    #[test]
    fn transcription_accepts_case_and_group_separators_only() {
        for text in [
            PRINTED.to_ascii_lowercase(),
            PRINTED.replace('-', " "),
            PRINTED.replace('-', ""),
        ] {
            assert_eq!(Code::parse(&text).unwrap().encode().as_str(), PRINTED);
        }
        for text in [
            PRINTED[1..].to_owned(),
            format!("{PRINTED}0"),
            PRINTED.replace('-', "--"),
            PRINTED.replace('-', "\t"),
            PRINTED.replace("000G-", "00-0G"),
            PRINTED.replacen('0', "O", 1),
            PRINTED.replacen('1', "i", 1),
            PRINTED.replacen('1', "L", 1),
            PRINTED.replace('K', "K"),
            PRINTED.replacen('0', "1", 1),
            PRINTED.replace("QGRK", "QGRJ"),
        ] {
            assert!(Code::parse(&text).is_err());
        }
    }

    #[test]
    fn both_public_keys_depend_on_code_genesis_and_revision() {
        let code = Code::generate().unwrap();
        let keys = code.derive([1; 32], [2; 32]).unwrap();
        for other in [
            Code::generate().unwrap().derive([1; 32], [2; 32]).unwrap(),
            code.derive([3; 32], [2; 32]).unwrap(),
            code.derive([1; 32], [3; 32]).unwrap(),
        ] {
            assert_ne!(keys.signing.verifying_key(), other.signing.verifying_key());
            assert_ne!(keys.recipient.public(), other.recipient.public());
        }
    }

    #[test]
    fn only_the_expected_history_generation_can_be_recovered() {
        let genesis = [1; 32];
        let account = [2; 32];
        let code = Code::generate().unwrap();
        let recipient = code.derive(genesis, account).unwrap().recipient.public();
        let history = hpke::Secret::generate().unwrap();
        let public = history.public();
        let ciphertext = wrap(&recipient, genesis, account, &history).unwrap();
        let restored = Code::parse(&code.encode())
            .unwrap()
            .derive(genesis, account)
            .unwrap();
        let opened = restored
            .unwrap(genesis, account, public, &ciphertext)
            .unwrap();
        assert!(opened.as_bytes() == history.as_bytes());
        assert!(
            restored
                .unwrap(account, account, public, &ciphertext)
                .is_err()
        );
        assert!(
            restored
                .unwrap(genesis, genesis, public, &ciphertext)
                .is_err()
        );
        assert!(
            restored
                .unwrap(genesis, account, recipient, &ciphertext)
                .is_err()
        );

        // A sender can authenticate the right context but encrypt a different key.
        let context = info(genesis, account, &recipient, &public);
        let wrong = hpke::wrap(&recipient, &context, &[0; 32]).unwrap();
        assert!(restored.unwrap(genesis, account, public, &wrong).is_err());
    }
}
