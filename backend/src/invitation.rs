//! Public invitation policy and JSON Lines review protocol. Only the peer
//! backend handles identities, signed links, sockets or profile storage.
mod setup;
pub use setup::{Invitations, Setup, paired_create};

use std::net::SocketAddr;

use crate::{Chat, Kind, Peer};
use iroh::RelayUrl;
pub use lalia_core::labels::valid_label;
use lalia_core::labels::{MAX_LABEL, valid_chat_name};
use serde::{Deserialize, Serialize};

pub const PREFIX: &str = "lalia:invite/";
pub const MAX_LINK: usize = 32 * 1024;
pub const DAY: u64 = 24 * 60 * 60;
pub const MAX_REMAINING: u64 = 30 * DAY;
const MAX_CHATS: usize = 64;
pub const MAX_ADDRESSES: usize = 8;

pub fn link_hash(link: &str) -> String {
    blake3::hash(link.as_bytes()).to_hex().to_string()
}

pub fn valid_origin(origin: &str) -> bool {
    reqwest::Url::parse(origin).is_ok_and(|url| {
        url.scheme() == "https"
            && url.port() != Some(0)
            && url
                .domain()
                .is_none_or(|host| rustls::pki_types::DnsName::try_from(host).is_ok())
            && url.origin().ascii_serialization() == origin
    })
}

pub fn concrete(addr: SocketAddr) -> bool {
    let ip = addr.ip().to_canonical();
    addr.port() != 0
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && ip != std::net::Ipv4Addr::BROADCAST
}

pub fn canonical(mut addr: SocketAddr) -> SocketAddr {
    // Preserve scope IDs on native IPv6 routes.
    addr.set_ip(addr.ip().to_canonical());
    addr
}

pub fn validate_routes(
    direct: impl Iterator<Item = SocketAddr>,
    relay: Option<&RelayUrl>,
    origin: Option<&str>,
) -> Result<(), &'static str> {
    if origin.is_some_and(|s| !valid_origin(s)) {
        return Err(
            "registration_origin must be a canonical HTTPS origin without a trailing slash",
        );
    }
    let mut direct = direct.peekable();
    if direct.peek().is_none() && relay.is_none() {
        return Err("set address, addresses or relay in peer.json");
    }
    if !direct.all(concrete) {
        return Err("expected a concrete remote IP address and nonzero port");
    }
    if let Some(url) = relay
        && (!matches!(url.scheme(), "https" | "http")
            || url.signature_canonical().is_none()
            || url.port() == Some(0)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some())
    {
        return Err("expected an HTTP(S) relay URL without credentials, query or fragment");
    }
    Ok(())
}

// Chat normally tolerates extensions. An invitation must not silently drop
// fields while showing and importing a signed policy.
pub fn read_chats<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<Vec<Chat>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Entry {
        id: String,
        name: String,
        kind: Kind,
    }
    Ok(Option::<Vec<Entry>>::deserialize(input)?.map(|entries| {
        entries
            .into_iter()
            .map(|Entry { id, name, kind }| Chat { id, name, kind })
            .collect()
    }))
}

// An allowlist, never the profile itself. In particular, a paired profile's
// remote addresses belong to the recipient, not the sender.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub expires: Option<u64>,
    #[serde(default)]
    pub addresses: Vec<SocketAddr>,
    pub relay: Option<RelayUrl>,
    pub registration_origin: Option<String>,
    #[serde(default, deserialize_with = "read_chats")]
    pub chats: Option<Vec<Chat>>,
}

impl Policy {
    pub fn validate(&mut self, sender: String) -> Result<(), Box<dyn std::error::Error>> {
        if self.addresses.is_empty() && self.relay.is_none() {
            return Err("invitation needs addresses or an HTTPS relay".into());
        }
        if self.addresses.len() > MAX_ADDRESSES {
            return Err(format!("at most {MAX_ADDRESSES} direct addresses are allowed").into());
        }
        let mut unique = std::collections::BTreeSet::new();
        for addr in &mut self.addresses {
            *addr = canonical(*addr);
            if !unique.insert((addr.ip(), addr.port())) {
                return Err("duplicate invitation address".into());
            }
        }
        if self
            .relay
            .as_ref()
            .is_some_and(|url| url.scheme() != "https")
        {
            return Err("invitation relay must use HTTPS".into());
        }
        if let Some(chats) = &self.chats {
            if chats.len() > MAX_CHATS {
                return Err(format!("at most {MAX_CHATS} invitation chats are allowed").into());
            }
            for chat in chats {
                if !valid_label(&chat.id) || !valid_chat_name(&chat.name) {
                    return Err(format!("chat IDs and names must be visible, trimmed, at most {MAX_LABEL} UTF-8 bytes and free of hidden characters").into());
                }
            }
            Peer::new(String::new(), sender).with_chats(chats.clone())?;
        }
        Ok(validate_routes(
            self.addresses.iter().copied(),
            self.relay.as_ref(),
            self.registration_origin.as_deref(),
        )?)
    }
}
