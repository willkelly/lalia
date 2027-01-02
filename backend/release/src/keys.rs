use std::fmt;

use data_encoding::{BASE64, BASE64_NOPAD};
use ed25519_dalek::VerifyingKey;
use sha2::{Digest, Sha256};

use crate::manifest::count;

/// What a security key binds its signatures to; `ssh-keygen` got it when the key was made.
const APPLICATION: &str = "ssh:lalia-release";

/// The release keys that an app believes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    pub generation: u64,
    pub(crate) keys: Vec<Key>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    pub kind: &'static str,
    /// As it stands in a signature: kind, key and application.
    pub blob: Vec<u8>,
    pub key: VerifyingKey,
    /// Only a security key has one.
    pub application: Option<Vec<u8>>,
    /// What the owner called it. Nothing is decided by it.
    comment: String,
}

/// The list of keys breaks a rule; the text says which.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadKeys(pub &'static str);

impl fmt::Display for BadKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "release keys: {}", self.0)
    }
}

impl std::error::Error for BadKeys {}

impl Keys {
    /// Two lists are the same if and only if this is. Comments do not count.
    pub fn sha256(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        for key in &self.keys {
            hash.update(string(&key.blob));
        }
        hash.finalize().into()
    }

    /// Each key as `ssh-keygen -l` shows it, for a person to compare.
    pub fn lines(&self) -> impl Iterator<Item = String> {
        self.keys
            .iter()
            .map(|key| format!("{} {} {}", key.kind, key.fingerprint(), key.comment))
    }

    /// `SHA256:…` of each key, without a name that its maker chose.
    pub fn fingerprints(&self) -> impl Iterator<Item = String> {
        self.keys.iter().map(Key::fingerprint)
    }

    /// The one public line that a person pasted, without its comment.
    pub fn one(line: &str) -> Option<Self> {
        let mut keys = Self::read(&format!("keys 1\n{}", line.trim())).ok()?;
        let [key] = &mut keys.keys[..] else {
            return None;
        };
        key.comment.clear();
        Some(keys)
    }

    /// Whether all keys of `other` are here too.
    pub fn hold(&self, other: &Self) -> bool {
        let here = |key: &Key| self.keys.iter().any(|own| own.blob == key.blob);
        other.keys.iter().all(here)
    }

    /// The public line of each key, without a comment.
    pub fn public(&self) -> impl Iterator<Item = String> {
        self.keys
            .iter()
            .map(|key| format!("{} {}", key.kind, BASE64.encode(&key.blob)))
    }

    /// Reads `keys <generation>` and then one public line of `ssh-keygen` for each key.
    pub fn read(text: &str) -> Result<Self, BadKeys> {
        let mut lines = text.lines();
        let generation = lines
            .next()
            .and_then(|line| line.strip_prefix("keys "))
            .and_then(|number| count(number).ok())
            .ok_or(BadKeys("the first line must be `keys` and the generation"))?;
        let mut keys: Vec<Key> = Vec::new();
        for line in lines {
            let key = Key::read(line).ok_or(BadKeys("a line is no Ed25519 key of ssh-keygen"))?;
            if key
                .application
                .as_deref()
                .is_some_and(|a| a != APPLICATION.as_bytes())
            {
                return Err(BadKeys("a security key was made for another application"));
            }
            if keys.iter().any(|other| other.key == key.key) {
                return Err(BadKeys("a key stands there twice"));
            }
            keys.push(key);
        }
        if keys.is_empty() {
            return Err(BadKeys("there is none"));
        }
        Ok(Self { generation, keys })
    }
}

impl Key {
    fn fingerprint(&self) -> String {
        format!(
            "SHA256:{}",
            BASE64_NOPAD.encode(&Sha256::digest(&self.blob))
        )
    }

    pub fn read(line: &str) -> Option<Self> {
        let mut words = line.splitn(3, ' ');
        let kind = match words.next()? {
            "ssh-ed25519" => "ssh-ed25519",
            "sk-ssh-ed25519@openssh.com" => "sk-ssh-ed25519@openssh.com",
            _ => return None,
        };
        let blob = BASE64.decode(words.next()?.as_bytes()).ok()?;
        let rest = blob.strip_prefix(string(kind.as_bytes()).as_slice())?;
        let (key, rest) = rest
            .strip_prefix(&32u32.to_be_bytes())?
            .split_first_chunk()?;
        let key = VerifyingKey::from_bytes(key).ok()?;
        let application = if kind == "ssh-ed25519" {
            None
        } else {
            Some(rest.get(4..)?.to_vec())
        };
        if rest != application.as_deref().map(string).unwrap_or_default() {
            return None;
        }
        Some(Self {
            kind,
            blob,
            key,
            application,
            comment: words.next().unwrap_or_default().to_owned(),
        })
    }
}

/// A string as SSH writes it: the length in four bytes, then the bytes.
pub(crate) fn string(bytes: &[u8]) -> Vec<u8> {
    let len = u32::try_from(bytes.len()).expect("a short string");
    [&len.to_be_bytes(), bytes].concat()
}
