//! A fixed clock and canned proposals. The fixture never opens a profile,
//! signs a link or probes a socket.
use super::account::ORIGIN;
use crate::{
    Peer,
    driver::Driver,
    invitation::{
        DAY, Invitations, MAX_LINK, MAX_REMAINING, PREFIX, Policy, Setup, canonical, concrete,
        link_hash, paired_create,
    },
};
use serde_json::{Value, json};
use std::net::SocketAddr;

const NOW: u64 = 1_800_000_000;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Endpoint {
    First,
    Other,
}

impl Endpoint {
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::First => "abababababababababababababababababababababababababababababababab",
            Self::Other => "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd",
        }
    }

    pub(super) fn opposite(self) -> Self {
        match self {
            Self::First => Self::Other,
            Self::Other => Self::First,
        }
    }
}

#[derive(Default)]
pub(super) enum Pairing {
    #[default]
    Disabled,
    Unpaired(Setup<Fixture>),
    Paired(Endpoint, Policy),
}

impl Pairing {
    pub(super) fn unpaired(local: Endpoint) -> Self {
        Self::Unpaired(Setup::new(Fixture::new(local)))
    }

    pub(super) fn has_account(&self) -> bool {
        !matches!(self, Self::Paired(_, policy) if policy.registration_origin.is_none())
    }

    pub(super) fn decorate(&self, view: &mut Value) {
        if let Self::Paired(local, _) = self {
            view["local_endpoint"] = json!(local.id());
            view["remote_endpoint"] = json!(local.opposite().id());
        }
    }

    pub(super) fn line(&mut self, line: &[u8], chat: &mut Driver) -> Option<Value> {
        match self {
            Self::Disabled => None,
            Self::Unpaired(state) => {
                let (mut view, pair) = state.line(line);
                view["rev"] = chat.next_rev().into();
                if let Some((local, policy)) = pair {
                    *self = Self::Paired(local, policy);
                }
                Some(view)
            }
            Self::Paired(local, saved) => paired_create(line, chat, |policy| {
                Fixture::new(*local).create(policy.unwrap_or_else(|| saved.clone()))
            }),
        }
    }
}

pub(super) struct Fixture {
    local: Endpoint,
    faults: std::collections::BTreeSet<&'static str>,
}

impl Fixture {
    fn new(local: Endpoint) -> Self {
        Self {
            local,
            faults: Default::default(),
        }
    }

    fn fail_once(
        &mut self,
        link: &str,
        fixture: &'static str,
        error: &'static str,
    ) -> Result<(), &'static str> {
        if link == fixture && self.faults.insert(fixture) {
            return Err(error);
        }
        Ok(())
    }
}

fn proposal(link: &str) -> Result<(Endpoint, Policy), &'static str> {
    let mut sender = Endpoint::Other;
    let mut policy = Policy {
        expires: Some(NOW + DAY),
        addresses: vec![SocketAddr::from(([127, 0, 0, 1], 48102))],
        relay: None,
        registration_origin: None,
        chats: None,
    };
    match link.strip_prefix(PREFIX).ok_or("invalid_link")? {
        "demo" | "expires-on-accept" | "storage" | "already-paired" | "no-identity" => {}
        "registered" => policy.registration_origin = Some(ORIGIN.to_owned()),
        "expired" => policy.expires = Some(NOW),
        "invalid-signature" => return Err("invalid_signature"),
        "missing-expiry" => return Err("missing_expiry"),
        "invalid-policy" => return Err("invalid_policy"),
        "expiry-too-far" => return Err("expiry_too_far"),
        "clock" => return Err("clock"),
        name @ ("relay" | "mixed") => {
            policy.relay = Some("https://relay.invalid/".parse().expect("fixture URL"));
            if name == "relay" {
                policy.addresses.clear();
            } else {
                policy.addresses.extend([
                    SocketAddr::from(([192, 168, 1, 9], 48102)),
                    "[fd00::9]:48102".parse().expect("fixture IPv6 address"),
                ]);
                policy.chats = Some(vec![
                    crate::Chat {
                        id: "#dev".into(),
                        name: "تطوير".into(),
                        kind: crate::Kind::Channel,
                    },
                    crate::Chat {
                        id: "@mira".into(),
                        name: "Mira".into(),
                        kind: crate::Kind::Dm,
                    },
                ]);
            }
        }
        name if link.len() <= MAX_LINK => {
            let (id, body) = name
                .strip_prefix("simulated/")
                .and_then(|s| s.split_once('/'))
                .ok_or("invalid_link")?;
            sender = [Endpoint::First, Endpoint::Other]
                .into_iter()
                .find(|e| e.id() == id)
                .ok_or("invalid_link")?;
            let bytes = hex::decode(body).map_err(|_| "invalid_link")?;
            policy = serde_json::from_slice(&bytes).map_err(|_| "invalid_policy")?;
            let expires = policy.expires.ok_or("missing_expiry")?;
            if expires > NOW + MAX_REMAINING {
                return Err("expiry_too_far");
            }
            // Never synthesize a browser ticket on a user-provided origin.
            if policy
                .registration_origin
                .as_deref()
                .is_some_and(|s| s != ORIGIN)
            {
                return Err("invalid_policy");
            }
        }
        _ => return Err("invalid_link"),
    }
    policy
        .validate(sender.id().into())
        .map_err(|_| "invalid_policy")?;
    Ok((sender, policy))
}

pub(super) fn directory(policy: &Policy, local: &str, remote: &str) -> Peer {
    let pair = Peer::new(local.into(), remote.into());
    match &policy.chats {
        Some(chats) => pair
            .with_chats(chats.clone())
            .expect("validated invitation"),
        None => pair,
    }
}

impl Invitations for Fixture {
    type Pair = (Endpoint, Policy);
    const SIMULATED: bool = true;

    fn endpoint(&self) -> String {
        self.local.id().into()
    }

    fn create(&self, mut policy: Policy) -> Result<Value, &'static str> {
        if policy
            .registration_origin
            .as_deref()
            .is_some_and(|s| s != ORIGIN)
        {
            return Err("invalid_policy");
        }
        let sender = self.endpoint();
        policy
            .validate(sender.clone())
            .map_err(|_| "invalid_policy")?;
        let expires = *policy.expires.get_or_insert(NOW + DAY);
        if expires <= NOW {
            return Err("expired");
        }
        if expires - NOW > MAX_REMAINING {
            return Err("expiry_too_far");
        }
        let bytes = serde_json::to_vec(&policy).map_err(|_| "invalid_policy")?;
        // Apply the same size limit as a signed link, including its 64-byte
        // signature. Emit a distinct, inert fixture token instead.
        if PREFIX.len() + sender.len() + 1 + 2 * bytes.len() + 1 + 128 > MAX_LINK {
            return Err("invalid_policy");
        }
        let link = format!("{PREFIX}simulated/{sender}/{}", hex::encode(bytes));
        Ok(json!({"link":link, "expires":expires}))
    }

    fn inspect(&self, link: &str) -> Result<Value, &'static str> {
        let (sender, policy) = proposal(link)?;
        let mut view = json!(policy);
        view["sender"] = json!(sender.id());
        view["expired"] = json!(policy.expires.is_some_and(|deadline| deadline <= NOW));
        view["link_hash"] = json!(link_hash(link));
        Ok(view)
    }

    fn accept(
        &mut self,
        link: &str,
        sender: &str,
        origin: Option<&str>,
        bind: Option<&str>,
    ) -> Result<Self::Pair, &'static str> {
        let (creator, mut policy) = proposal(link)?;
        if !sender.eq_ignore_ascii_case(creator.id()) {
            return Err("wrong_sender");
        }
        if link == "lalia:invite/expires-on-accept"
            || policy.expires.is_none_or(|deadline| deadline <= NOW)
        {
            return Err("expired");
        }
        self.fail_once(link, "lalia:invite/no-identity", "no_identity")?;
        if origin != policy.registration_origin.as_deref() {
            return Err("origin_mismatch");
        }
        self.fail_once(link, "lalia:invite/already-paired", "already_paired")?;
        // A reply exports our local address and a new deadline, never the
        // sender's routes or the deadline on the incoming invitation.
        if policy.addresses.is_empty() {
            if bind.is_some() {
                return Err("bind_not_allowed");
            }
        } else {
            let addr = bind
                .ok_or("bind_required")?
                .parse()
                .map_err(|_| "bind_invalid")?;
            if !concrete(addr) {
                return Err("bind_invalid");
            }
            policy.addresses = vec![canonical(addr)];
        }
        if creator == self.local {
            return Err("wrong_sender");
        }
        if policy
            .addresses
            .contains(&SocketAddr::from(([127, 0, 0, 1], 48102)))
        {
            return Err("bind_unavailable");
        }
        self.fail_once(link, "lalia:invite/storage", "storage")?;
        policy.expires = None;
        Ok((self.local, policy))
    }
}
