//! One signed extension. The key in the file identifies the signer.
//! Trust, permission and checking the component itself belong to the host.
use crate::keys::Key;
use crate::manifest::{bytes, count};
use crate::signature;
use sha2::{Digest, Sha256};

const METADATA: usize = 8192;
const COMPONENT: usize = 1024 * 1024;

/// The signed request. No other package capabilities are implied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interface {
    Highlight,
    Drawing,
    Reducing,
    /// Reducing guest with a native title on the Start and its picker entry.
    Named {
        clean_list: bool,
    },
    /// Native directory leaves. Never accepts a shared write or a filter.
    Directory(Sources),
    /// Dated entries in one channel, with an optional native editor.
    Dated {
        save: bool,
    },
    /// One submitted argument, optionally followed by a single random block.
    Command(CommandWord),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandWord {
    word: [u8; 32],
    pub random_post: bool,
}

impl CommandWord {
    pub fn new(word: &str) -> Result<Self, Invalid> {
        if !valid_name(word) {
            return Err(Invalid::Header);
        }
        let mut bytes = [0; 32];
        bytes[..word.len()].copy_from_slice(word.as_bytes());
        Ok(Self {
            word: bytes,
            random_post: false,
        })
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.word)
            .unwrap()
            .trim_end_matches('\0')
    }
}

/// A requested source includes names; the flag adds one optional value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sources {
    People { presence: bool },
    Channels { unread: bool },
    Both { presence: bool, unread: bool },
}

impl Sources {
    pub fn people(self) -> Option<bool> {
        match self {
            Self::People { presence } | Self::Both { presence, .. } => Some(presence),
            Self::Channels { .. } => None,
        }
    }

    pub fn channels(self) -> Option<bool> {
        match self {
            Self::Channels { unread } | Self::Both { unread, .. } => Some(unread),
            Self::People { .. } => None,
        }
    }

    fn read(rights: &str) -> Result<Self, Invalid> {
        let mut parts = rights.split('+').peekable();
        if parts.next() != Some("draw:home") {
            return Err(Invalid::Header);
        }
        let mut take = |part| parts.next_if_eq(&part).is_some();
        let people = take("people").then(|| take("presence"));
        let channels = take("channels").then(|| take("unread"));
        if let Some(part) = parts.next() {
            return Err(match part {
                "" | "people" | "presence" | "channels" | "unread" => Invalid::Header,
                _ => Invalid::Newer,
            });
        }
        match (people, channels) {
            (Some(presence), Some(unread)) => Ok(Self::Both { presence, unread }),
            (Some(presence), None) => Ok(Self::People { presence }),
            (None, Some(unread)) => Ok(Self::Channels { unread }),
            (None, None) => Err(Invalid::Header),
        }
    }
}

impl Interface {
    fn lines(self) -> (&'static str, String) {
        match self {
            Self::Highlight => ("lalia:alerts/highlight", "read+mark".into()),
            Self::Drawing => ("lalia:panes/drawing", "draw:home".into()),
            Self::Reducing => ("lalia:panes/reducing", "draw:home".into()),
            Self::Named { clean_list: false } => ("lalia:panes/named", "draw:home".into()),
            Self::Named { clean_list: true } => {
                ("lalia:panes/named", "draw:home+clean-list".into())
            }
            Self::Dated { save: false } => ("lalia:panes/dated", "draw:home".into()),
            Self::Dated { save: true } => ("lalia:panes/dated", "draw:home+save".into()),
            Self::Command(word) => {
                let request = if word.random_post { "+random+post" } else { "" };
                (
                    "lalia:chat/command",
                    format!("submit:{}{request}", word.as_str()),
                )
            }
            Self::Directory(sources) => {
                let mut request = String::from("draw:home");
                if let Some(presence) = sources.people() {
                    request.push_str("+people");
                    if presence {
                        request.push_str("+presence");
                    }
                }
                if let Some(unread) = sources.channels() {
                    request.push_str("+channels");
                    if unread {
                        request.push_str("+unread");
                    }
                }
                ("lalia:panes/directory", request)
            }
        }
    }

    fn read(interface: &str, rights: &str) -> Result<Self, Invalid> {
        if interface == "lalia:panes/directory" {
            return Sources::read(rights).map(Self::Directory);
        }
        if interface == "lalia:chat/command" {
            let word = rights.strip_prefix("submit:").ok_or(Invalid::Header)?;
            let random = word.strip_suffix("+random+post");
            let mut command = CommandWord::new(random.unwrap_or(word))?;
            command.random_post = random.is_some();
            return Ok(Self::Command(command));
        }
        [
            Self::Highlight,
            Self::Drawing,
            Self::Reducing,
            Self::Named { clean_list: false },
            Self::Named { clean_list: true },
            Self::Dated { save: false },
            Self::Dated { save: true },
        ]
        .into_iter()
        .find(|kind| {
            let (name, request) = kind.lines();
            name == interface && request == rights
        })
        .ok_or(Invalid::Header)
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
    /// A verified package requests a source this host cannot supply.
    Newer,
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid package: {self:?}")
    }
}

impl std::error::Error for Invalid {}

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
    interface: &'a str,
    rights: &'a str,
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

fn read(text: &[u8]) -> Result<Header<'_>, Invalid> {
    let text = std::str::from_utf8(text).map_err(|_| Invalid::Header)?;
    let mut lines = text.strip_suffix('\n').ok_or(Invalid::Header)?.split('\n');
    let mut line = || lines.next().ok_or(Invalid::Header);
    let publisher = line()?;
    let key = Key::read(publisher).ok_or(Invalid::Header)?;
    let name = line()?;
    let interface = line()?;
    let rights = line()?;
    if key.kind != "ssh-ed25519" || publisher.matches(' ').count() != 1 || !valid_name(name) {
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
        interface,
        rights,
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
        let back = read(text.as_bytes())?;
        if (back.publisher, back.name, back.size, back.digest) != (publisher, name, size, digest)
            || Self::read(back.interface, back.rights)? != self
        {
            return Err(Invalid::Header);
        }
        Ok(text)
    }

    /// Verify the signed header and its commitment to the entire component.
    pub fn open(self, object: &[u8]) -> Result<Package<'_>, Invalid> {
        let package = inspect(object)?;
        if package.interface != self {
            return Err(Invalid::Header);
        }
        Ok(package)
    }
}

/// Inspect any signed request for review. Resolve sources only after
/// verifying the entire file, including requests newer than this host.
pub fn inspect(object: &[u8]) -> Result<Package<'_>, Invalid> {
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
    let header = read(text)?;
    let length = rest.len().checked_sub(header.size).ok_or(Invalid::Size)?;
    if text.len() + length > METADATA {
        return Err(Invalid::Size);
    }
    let (armor, component) = rest.split_at(length);
    let publisher_key = header.key.key.to_bytes();
    signature::check(armor, text, &[header.key], "lalia-extension").map_err(Invalid::Signature)?;
    if <[u8; 32]>::from(Sha256::digest(component)) != header.digest {
        return Err(Invalid::Digest);
    }
    Ok(Package {
        interface: Interface::read(header.interface, header.rights)?,
        publisher: header.publisher,
        publisher_key,
        name: header.name,
        component,
        pin: Sha256::digest(object).into(),
    })
}
