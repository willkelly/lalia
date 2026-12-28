//! One signed extension. The key in the file identifies the signer.
//! Trust, permission and checking the component itself belong to the host.
use crate::keys::Key;
use crate::manifest::{bytes, count};
use crate::signature;
use sha2::{Digest, Sha256};

const METADATA: usize = 8192;
const COMPONENT: usize = 1024 * 1024;

/// Each interface has one exact signed request in the disposable trial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interface {
    Highlight,
    Drawing,
    Reducing,
}

impl Interface {
    fn lines(self) -> (&'static str, &'static str) {
        match self {
            Self::Highlight => ("lalia:alerts/highlight", "read+mark"),
            Self::Drawing => ("lalia:panes/drawing", "draw:home"),
            Self::Reducing => ("lalia:panes/reducing", "draw:home"),
        }
    }
}

/// Read at most this many bytes and refuse a longer file.
pub const MAX_LEN: usize = METADATA + COMPONENT;

#[derive(Debug, PartialEq, Eq)]
pub enum Invalid {
    Size,
    Header,
    Signature(signature::Refused),
    Digest,
}

/// Verified for the requested interface. No rights have been granted.
#[derive(Debug)]
#[non_exhaustive]
pub struct Package<'a> {
    pub interface: Interface,
    pub publisher: &'a str,
    pub publisher_key: [u8; 32],
    pub name: &'a str,
    pub component: &'a [u8],
    /// SHA-256 of the complete file, including the signature.
    pub pin: [u8; 32],
}

struct Header<'a> {
    publisher: &'a str,
    key: Key,
    name: &'a str,
    size: usize,
    digest: [u8; 32],
}

/// A package name, also used to recognize a slot whose header is damaged.
pub fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn read(text: &[u8], expected: Interface) -> Result<Header<'_>, Invalid> {
    let text = std::str::from_utf8(text).map_err(|_| Invalid::Header)?;
    let mut lines = text.strip_suffix('\n').ok_or(Invalid::Header)?.split('\n');
    let mut line = || lines.next().ok_or(Invalid::Header);
    let publisher = line()?;
    let key = Key::read(publisher).ok_or(Invalid::Header)?;
    let name = line()?;
    let (interface, rights) = expected.lines();
    if key.kind != "ssh-ed25519"
        || publisher.matches(' ').count() != 1
        || !valid_name(name)
        || line()? != interface
        || line()? != rights
    {
        return Err(Invalid::Header);
    }
    let size = count(line()?).map_err(|_| Invalid::Header)?;
    let size = usize::try_from(size).map_err(|_| Invalid::Size)?;
    if size > COMPONENT {
        return Err(Invalid::Size);
    }
    let digest = bytes(line()?).map_err(|_| Invalid::Header)?;
    if lines.next().is_some() {
        return Err(Invalid::Header);
    }
    Ok(Header {
        publisher,
        key,
        name,
        size,
        digest,
    })
}

/// Original highlight-only kit.
pub fn header(publisher: &str, name: &str, component: &[u8]) -> Result<String, Invalid> {
    Interface::Highlight.header(publisher, name, component)
}

/// Existing highlight callers must never accept a drawing as a filter.
pub fn open(object: &[u8]) -> Result<Package<'_>, Invalid> {
    Interface::Highlight.open(object)
}

impl Interface {
    /// Sign these exact bytes with `ssh-keygen -Y sign -n lalia-extension`.
    /// Append its armored signature and the unmodified component, in that order.
    pub fn header(self, publisher: &str, name: &str, component: &[u8]) -> Result<String, Invalid> {
        if publisher.len() > METADATA
            || name.len() > 32
            || !(1..=COMPONENT).contains(&component.len())
        {
            return Err(Invalid::Size);
        }
        let size = component.len();
        let digest: [u8; 32] = Sha256::digest(component).into();
        let (interface, rights) = self.lines();
        let text = format!(
            "{publisher}\n{name}\n{interface}\n{rights}\n{size}\n{}\n",
            hex::encode(digest)
        );
        let back = read(text.as_bytes(), self)?;
        if (back.publisher, back.name, back.size, back.digest) != (publisher, name, size, digest) {
            return Err(Invalid::Header);
        }
        Ok(text)
    }

    /// Verify the signed header and its commitment to the entire component.
    pub fn open(self, object: &[u8]) -> Result<Package<'_>, Invalid> {
        if object.len() > MAX_LEN {
            return Err(Invalid::Size);
        }
        let (last, _) = object
            .iter()
            .take(METADATA)
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .nth(5)
            .ok_or(Invalid::Header)?;
        let (text, rest) = object.split_at(last + 1);
        let header = read(text, self)?;
        let length = rest.len().checked_sub(header.size).ok_or(Invalid::Size)?;
        if text.len() + length > METADATA {
            return Err(Invalid::Size);
        }
        let (armor, component) = rest.split_at(length);
        let publisher_key = header.key.key.to_bytes();
        signature::check(armor, text, &[header.key], "lalia-extension")
            .map_err(Invalid::Signature)?;
        if <[u8; 32]>::from(Sha256::digest(component)) != header.digest {
            return Err(Invalid::Digest);
        }
        Ok(Package {
            interface: self,
            publisher: header.publisher,
            publisher_key,
            name: header.name,
            component,
            pin: Sha256::digest(object).into(),
        })
    }
}
