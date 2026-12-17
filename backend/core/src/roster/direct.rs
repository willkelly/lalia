//! Two-account messages. Direct pushes authenticate the original writer on
//! the link; sealed pickup independently verifies the same inner statement.
pub mod blocks;
pub mod delivery;
pub mod gaps;
pub mod inbox;
pub mod outbox;

use super::*;
use crate::history::channel::{FileObject, MAX_CLIENT_ID, MAX_TEXT};
use signed::Value::{Array, Bytes, Map, Text, Unsigned};
use std::{ops::Range, sync::Arc};
use zeroize::Zeroizing;

const KIND: &str = "directText";
const FILE: &str = "directFile";
pub const MAX_WIRE: usize = 20 * 1024;

pub struct Draft<'a> {
    pub client: &'a str,
    pub text: &'a str,
    pub created: i64,
    pub position: Option<gaps::Position>,
}

/// Clones lease the same immutable packet. The last release wipes it.
#[derive(Clone)]
pub struct Wire(Arc<Zeroizing<Vec<u8>>>);

impl From<Vec<u8>> for Wire {
    fn from(bytes: Vec<u8>) -> Self {
        Self(Arc::new(Zeroizing::new(bytes)))
    }
}

impl std::ops::Deref for Wire {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

enum Body {
    Received(Zeroizing<String>),
    Local { wire: Wire, range: Range<usize> },
}

pub struct Post {
    pub event: Id,
    pub sender: Id,
    pub recipient: Id,
    pub revision: Id,
    pub device: Id,
    pub created: i64,
    pub client: String,
    body: Body,
    file: Option<Box<FileObject>>,
    pub position: Option<gaps::Position>,
}

impl std::fmt::Debug for Post {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Post").finish_non_exhaustive()
    }
}

fn valid(client: &str, text: &str, created: i64) -> bool {
    !crate::blank(client)
        && client.len() <= MAX_CLIENT_ID
        && !client.contains(':')
        && !crate::blank(text)
        && text.len() <= MAX_TEXT
        && (1..=8_640_000_000_000_000).contains(&created)
}

impl Post {
    pub fn file(&self) -> Option<&FileObject> {
        self.file.as_deref()
    }

    pub fn text(&self) -> &str {
        match &self.body {
            Body::Received(text) => text,
            Body::Local { wire, range } => {
                std::str::from_utf8(&wire[range.clone()]).expect("verified immutable text")
            }
        }
    }

    pub fn local_wire(&self) -> Option<&Wire> {
        match &self.body {
            Body::Local { wire, .. } => Some(wire),
            Body::Received(_) => None,
        }
    }

    pub fn matches_writer(&self, grant: &PostGrant) -> bool {
        self.revision == grant.account && self.device == grant.device
    }
}

impl Roster {
    /// Only an explicit loss of the device grant permits discarding a
    /// held copy. An unresolved dispute temporarily stops service instead.
    pub fn retired_direct_devices(&self) -> impl Iterator<Item = PublicKey> + '_ {
        self.members.values().flat_map(|member| {
            member.devices.iter().filter_map(|(device, cert)| {
                (member.removal.is_some() || member.rotation.revoked.contains_key(device))
                    .then_some(cert.endpoint)
            })
        })
    }

    /// Distinguish a lost signing grant from a temporary control pause.
    /// Concurrent invitations may change the preferred admission without
    /// invalidating the original one. Never transfer a send to a new device.
    pub fn retired_direct_writer(&self, post: &Post, current: Option<&PostGrant>) -> bool {
        current.is_some_and(|grant| !post.matches_writer(grant))
            || self.members.get(&post.revision).is_none_or(|member| {
                member.removal.is_some()
                    || member.rotation.revoked.contains_key(&post.device)
                    || member.rotation.suspended.contains_key(&post.device)
            })
    }

    pub fn removed_accounts(&self) -> impl Iterator<Item = Id> + '_ {
        self.members
            .values()
            .filter(|m| m.removal.is_some())
            .map(|m| m.stable)
    }

    pub fn direct_peer(&self, local: &PublicKey, other: Id) -> Option<PostGrant> {
        let grant = self.active(local)?;
        (!self.requires_update()
            && self.stable_account(&grant.account)? != other
            && self.active_endpoints().any(|(account, _)| account == other))
        .then_some(grant)
    }

    pub fn sign_direct(
        &self,
        local: &PublicKey,
        key: &SigningKey,
        recipient: Id,
        client: &str,
        text: &str,
        created: i64,
    ) -> Option<Vec<u8>> {
        self.sign_direct_draft(
            local,
            key,
            recipient,
            Draft {
                client,
                text,
                created,
                position: None,
            },
        )
    }

    pub fn sign_direct_draft(
        &self,
        local: &PublicKey,
        key: &SigningKey,
        recipient: Id,
        draft: Draft<'_>,
    ) -> Option<Vec<u8>> {
        self.sign_direct_body(local, key, recipient, draft, None)
    }

    pub fn sign_direct_body(
        &self,
        local: &PublicKey,
        key: &SigningKey,
        recipient: Id,
        draft: Draft<'_>,
        file: Option<&FileObject>,
    ) -> Option<Vec<u8>> {
        let Draft {
            client,
            text,
            created,
            position,
        } = draft;
        let grant = self.direct_peer(local, recipient)?;
        if grant.signing_key != public(key) || !valid(client, text, created) {
            return None;
        }
        let sender = self.stable_account(&grant.account)?;
        let mut extensions = position.map_or_else(Vec::new, gaps::Position::fields);
        let mut required = vec![];
        if let Some(file) = file {
            if !file.valid(text) {
                return None;
            }
            required.push(Text(FILE.into()));
            extensions.push((FILE.into(), Array(file.fields().into())));
        }
        signed::sign(
            KIND,
            &[
                Bytes(self.network().to_vec()),
                Bytes(self.pin().genesis.to_vec()),
                Bytes(sender.to_vec()),
                Bytes(recipient.to_vec()),
                Bytes(grant.account.to_vec()),
                Bytes(grant.membership.to_vec()),
                Bytes(grant.device.to_vec()),
                Unsigned(created.try_into().ok()?),
                Text(client.into()),
                Text(text.into()),
                Array(required),
                Map(extensions),
            ],
            &[key],
        )
        .ok()
    }

    pub fn receive_direct(
        &self,
        local: &PublicKey,
        source: &PublicKey,
        wire: &[u8],
    ) -> Option<Post> {
        let author = self.active(source)?;
        let post = self.restore_direct(author.account, author.device, wire)?;
        let reader = self.active(local)?;
        let account = self.stable_account(&reader.account)?;
        if source == local || self.requires_update() {
            return None;
        }
        // An author's second device can receive a copy, but only while
        // the original recipient is still eligible for delivery too.
        (account == post.recipient
            || (account == post.sender && self.direct_peer(local, post.recipient).is_some()))
        .then_some(post)
    }

    /// For authenticated local history only. A past grant is never a
    /// permission to receive a new packet, even with an old timestamp.
    pub fn restore_direct(&self, revision: Id, device: Id, wire: &[u8]) -> Option<Post> {
        self.parse_direct(revision, device, wire, |_, text| {
            Some(Body::Received(Zeroizing::new(text.to_owned())))
        })
    }

    /// Retain the exact packet for retries only on the originating device.
    pub fn restore_local_direct(&self, revision: Id, device: Id, wire: &Wire) -> Option<Post> {
        self.parse_direct(revision, device, wire, |record, _| {
            Some(Body::Local {
                wire: wire.clone(),
                range: record.text_range(9)?,
            })
        })
    }

    fn parse_direct(
        &self,
        revision: Id,
        device: Id,
        wire: &[u8],
        body: impl FnOnce(&signed::Verified<'_>, &str) -> Option<Body>,
    ) -> Option<Post> {
        if wire.len() > MAX_WIRE {
            return None;
        }
        let member = self.members.get(&revision)?;
        let cert = member.devices.get(&device)?;
        let record = signed::verify(wire, &[cert.signing_key], &[FILE]).ok()?;
        let [
            Bytes(network),
            Bytes(genesis),
            Bytes(sender),
            Bytes(recipient),
            Bytes(account),
            Bytes(admission),
            Bytes(writer),
            Unsigned(time),
            Text(client),
            Text(text),
            Array(required),
            Map(extensions),
        ] = record.fields()?
        else {
            return None;
        };
        let created = i64::try_from(*time).ok()?;
        let recipient: Id = recipient.as_slice().try_into().ok()?;
        if record.kind() != KIND
            || network.as_slice() != self.network()
            || genesis.as_slice() != self.pin().genesis
            || sender.as_slice() != member.stable
            || recipient == member.stable
            || account.as_slice() != revision
            || writer.as_slice() != device
            || !cert.paths(member).any(|(id, _)| id == admission.as_slice())
            || !valid(client, text, created)
        {
            return None;
        }
        let file = match required.as_slice() {
            // A previously accepted optional extension stays inert.
            [] => None,
            [Text(name)] if name == FILE => {
                let (_, Array(fields)) = extensions.iter().find(|(key, _)| key == FILE)? else {
                    return None;
                };
                Some(Box::new(
                    FileObject::parse(fields).filter(|f| f.valid(text))?,
                ))
            }
            _ => return None,
        };
        Some(Post {
            event: record.id(),
            sender: member.stable,
            recipient,
            revision,
            device,
            created,
            client: client.clone(),
            body: body(&record, text)?,
            file,
            position: gaps::Position::parse(extensions),
        })
    }
}
