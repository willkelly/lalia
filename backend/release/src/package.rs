//! One signed extension. The key in the file identifies the signer.
//! Trust, permission and checking the component itself belong to the host.
use crate::keys::Key;
use crate::manifest::{bytes, count};
use crate::signature;
use sha2::{Digest, Sha256};

const METADATA: usize = 8192;
const COMPONENT: usize = 1024 * 1024;

use std::collections::{BTreeMap, BTreeSet};

/// Sources and effects. A place by itself gives no access.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rights {
    pub read_own: bool,
    pub save: bool,
    pub people: bool,
    pub presence: bool,
    pub channels: bool,
    pub unread: bool,
    pub shown: bool,
    pub mark: bool,
    pub argument: bool,
    pub post: bool,
    pub random: bool,
    pub read_card: bool,
    pub share: bool,
    pub local_date: bool,
}

impl Rights {
    pub fn valid(self) -> bool {
        (!self.presence || self.people)
            && (!self.unread || self.channels)
            && (!self.save || self.read_own)
            && (!self.mark || self.shown)
            && (!self.post || self.argument)
    }

    fn parse(line: &str) -> Result<Self, Invalid> {
        let mut rights = Self::default();
        for word in line.split_whitespace() {
            let flag = match word {
                "read-own" => &mut rights.read_own,
                "save-on-press" => &mut rights.save,
                "people" => &mut rights.people,
                "presence" => &mut rights.presence,
                "channels" => &mut rights.channels,
                "unread" => &mut rights.unread,
                "shown-text" => &mut rights.shown,
                "mark" => &mut rights.mark,
                "argument" => &mut rights.argument,
                "post" => &mut rights.post,
                "random" => &mut rights.random,
                "read-card" => &mut rights.read_card,
                "share" => &mut rights.share,
                "local-date" => &mut rights.local_date,
                _ => return Err(Invalid::Newer),
            };
            if std::mem::replace(flag, true) {
                return Err(Invalid::Header);
            }
        }
        rights.valid().then_some(rights).ok_or(Invalid::Header)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub formats: BTreeMap<u32, BTreeSet<u32>>,
    pub pane: Option<String>,
    pub beside: bool,
    pub answer: bool,
    pub card: bool,
    pub command: Option<String>,
    pub rights: Rights,
    pub cleanup: bool,
}

impl Request {
    /// The kit checks the same declaration and rights lines as the reader.
    pub fn parse(declarations: &str, rights: &str) -> Result<Self, Invalid> {
        for line in [declarations, rights] {
            if line.split_whitespace().collect::<Vec<_>>().join(" ") != line {
                return Err(Invalid::Header);
            }
        }
        let mut request = Self::default();
        for part in declarations.split_whitespace() {
            match part.split_once(':').unwrap_or((part, "")) {
                ("pane", name) if valid_name(name) && request.pane.is_none() => {
                    request.pane = Some(name.into());
                }
                ("command", word) if valid_name(word) && request.command.is_none() => {
                    request.command = Some(word.into());
                }
                ("format", spec) => {
                    let (id, list) = spec.split_once(':').ok_or(Invalid::Header)?;
                    let number = |s: &str| {
                        let n = s.parse::<u32>().map_err(|_| Invalid::Header)?;
                        (n.to_string() == s).then_some(n).ok_or(Invalid::Header)
                    };
                    let mut kinds = BTreeSet::new();
                    for kind in list.split(',') {
                        if !kinds.insert(number(kind)?) {
                            return Err(Invalid::Header);
                        }
                    }
                    let id = number(id)?;
                    if id == 0 || request.formats.insert(id, kinds).is_some() {
                        return Err(Invalid::Header);
                    }
                }
                ("pane" | "command", _) => return Err(Invalid::Header),
                _ => {
                    let flag = match part {
                        "beside" => &mut request.beside,
                        "answer" => &mut request.answer,
                        "card" => &mut request.card,
                        "cleanup" => &mut request.cleanup,
                        _ => return Err(Invalid::Newer),
                    };
                    if std::mem::replace(flag, true) {
                        return Err(Invalid::Header);
                    }
                }
            }
        }
        let r = Rights::parse(rights)?;
        if !(request.beside || request.answer || request.card || request.pane.is_some())
            || request.answer != request.command.is_some()
            || r.argument && !request.answer
            || r.mark && !request.beside
            || r.read_card && !request.card
            || r.random && !request.answer && request.pane.is_none()
            || r.read_own && request.formats.is_empty()
            || request.cleanup && !r.save
        {
            return Err(Invalid::Header);
        }
        request.rights = r;
        Ok(request)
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
    /// A signed header requires more than this host supports.
    Newer,
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid package: {self:?}")
    }
}

impl std::error::Error for Invalid {}

/// Verified for review. No rights have been granted.
#[derive(Debug)]
#[non_exhaustive]
pub struct Package<'a> {
    pub request: Request,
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
    declarations: &'a str,
    rights: &'a str,
    size: u64,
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

fn read(text: &[u8]) -> Result<Header<'_>, Invalid> {
    let text = std::str::from_utf8(text).map_err(|_| Invalid::Header)?;
    let mut lines = text.strip_suffix('\n').ok_or(Invalid::Header)?.split('\n');
    let mut line = || lines.next().ok_or(Invalid::Header);
    let publisher = line()?;
    let key = Key::read(publisher).ok_or(Invalid::Header)?;
    let name = line()?;
    let declarations = line()?;
    let rights = line()?;
    if key.kind != "ssh-ed25519" || publisher.matches(' ').count() != 1 || !valid_name(name) {
        return Err(Invalid::Header);
    }
    let size = count(line()?).map_err(|_| Invalid::Header)?;
    let digest = bytes(line()?).map_err(|_| Invalid::Header)?;
    if lines.next().is_some() {
        return Err(Invalid::Header);
    }
    Ok(Header {
        publisher,
        key,
        name,
        declarations,
        rights,
        size,
        digest,
    })
}

/// Sign these exact bytes with `ssh-keygen -Y sign -n lalia-extension`.
/// Append its armored signature and the unmodified component, in that order.
pub fn signed_header(
    publisher: &str,
    name: &str,
    declarations: &str,
    rights: &str,
    component: &[u8],
) -> Result<String, Invalid> {
    let size = component.len();
    if [publisher, name, declarations, rights]
        .iter()
        .any(|s| s.len() > METADATA)
        || !(1..=COMPONENT).contains(&size)
    {
        return Err(Invalid::Size);
    }
    Request::parse(declarations, rights)?;
    let hash = hex::encode(Sha256::digest(component));
    let text = format!("{publisher}\n{name}\n{declarations}\n{rights}\n{size}\n{hash}\n");
    if text.len() > METADATA {
        return Err(Invalid::Size);
    }
    let back = read(text.as_bytes())?;
    if back.publisher != publisher || back.name != name {
        return Err(Invalid::Header);
    }
    Ok(text)
}

/// The filter-only example cannot authorize any other source or effect.
pub fn header(publisher: &str, name: &str, component: &[u8]) -> Result<String, Invalid> {
    signed_header(publisher, name, "beside", "shown-text mark", component)
}

pub fn open(object: &[u8]) -> Result<Package<'_>, Invalid> {
    let package = inspect(object)?;
    if package.request != Request::parse("beside", "shown-text mark")? {
        return Err(Invalid::Header);
    }
    Ok(package)
}

/// Newer from the signed header says nothing about the component. It
/// permits only a notice. Only inspect can return a package for review.
fn verified_header(object: &[u8]) -> Result<(Header<'_>, Request, usize), Invalid> {
    let prefix = &object[..object.len().min(METADATA)];
    let (last, _) = prefix
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .nth(5)
        .ok_or(Invalid::Header)?;
    let (text, rest) = prefix.split_at(last + 1);
    let header = read(text)?;
    let end = signature::END.as_bytes();
    let length = rest
        .windows(end.len())
        .position(|w| w == end)
        .ok_or(Invalid::Size)?
        + end.len();
    signature::check(
        &rest[..length],
        text,
        std::slice::from_ref(&header.key),
        "lalia-extension",
    )
    .map_err(Invalid::Signature)?;
    if header.size > u64::try_from(COMPONENT).unwrap() {
        return Err(Invalid::Newer);
    }
    let request = Request::parse(header.declarations, header.rights)?;
    Ok((header, request, text.len() + length))
}

/// Classify a file already known to exceed MAX_LEN. Never read its tail.
pub fn oversized(file: impl std::io::Read) -> std::io::Result<Invalid> {
    use std::io::Read;
    let mut prefix = Vec::new();
    file.take(u64::try_from(METADATA).unwrap())
        .read_to_end(&mut prefix)?;
    Ok(verified_header(&prefix).err().unwrap_or(Invalid::Size))
}

pub fn inspect(object: &[u8]) -> Result<Package<'_>, Invalid> {
    let (header, request, offset) = verified_header(object)?;
    let component = &object[offset..];
    if u64::try_from(component.len()) != Ok(header.size) {
        return Err(Invalid::Size);
    }
    if <[u8; 32]>::from(Sha256::digest(component)) != header.digest {
        return Err(Invalid::Digest);
    }
    Ok(Package {
        request,
        publisher: header.publisher,
        publisher_key: header.key.key.to_bytes(),
        name: header.name,
        component,
        pin: Sha256::digest(object).into(),
    })
}
