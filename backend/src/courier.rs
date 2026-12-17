//! Link-independent direct delivery (doc/direct-courier.md). Construct a
//! route from current grants and the authenticated hop on every transfer.
//! Only the destination opens the body. The outer ticket is attributable
//! to the live depositing link, not a transferable signature.
use crate::hpke;
use crate::network_seal::direct::{BUCKETS, bucket, unpad};
use lalia_core::{
    history::{Id, PostGrant},
    roster::{Roster, direct::Post},
    signed::{
        self, Value,
        Value::{Array, Bytes, Map, Text, Unsigned},
    },
};
use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use std::io;
use zeroize::Zeroizing;

pub mod spool;

#[cfg(test)]
mod tests;

pub const TTL_MS: u64 = 14 * 24 * 60 * 60 * 1000;
const SKEW_MS: u64 = 24 * 60 * 60 * 1000;
pub const MAX_RECORD: usize = 1024;
const OVERHEAD: usize = NONCE_LEN + 2 + 16;
const DEPOSIT: &str = "courierDeposit";

fn bytes(id: Id) -> Value {
    Bytes(id.to_vec())
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid courier object")
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut data = [0; N];
    SystemRandom::new()
        .fill(&mut data)
        .map_err(|_| io::Error::other("no courier randomness"))?;
    Ok(data)
}

fn cipher(key: &[u8; 32]) -> io::Result<LessSafeKey> {
    UnboundKey::new(&CHACHA20_POLY1305, key)
        .map(LessSafeKey::new)
        .map_err(|_| invalid())
}

fn body_hash(body: &[u8]) -> Option<Id> {
    BUCKETS
        .contains(&body.len().checked_sub(OVERHEAD)?)
        .then(|| signed::hash("courierCiphertext", &Bytes(body.to_vec())).ok())?
}

/// Retain the ciphertext and exact tickets, never this transient key.
pub struct Sealed {
    key: Zeroizing<[u8; 32]>,
    handle: Id,
    genesis: Id,
    writer: Id,
    account: Id,
    courier: Id,
    expires: u64,
    body: Vec<u8>,
    hash: Id,
    event: Id,
}

impl Sealed {
    pub fn event(&self) -> Id {
        self.event
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub fn expires(&self) -> u64 {
        self.expires
    }
}

pub struct Route<'a> {
    roster: &'a Roster,
    writer: Id,
    sender: Id,
    author: PostGrant,
    reader: Id,
    destination: PostGrant,
    account: Id,
    recipient_key: Id,
    courier: Id,
}

impl<'a> Route<'a> {
    /// Only a third active member account can carry a parcel.
    pub fn new(roster: &'a Roster, writer: Id, reader: Id, courier: Id) -> Option<Self> {
        let destination = roster.active(&reader)?;
        let account = roster.stable_account(&destination.account)?;
        let author = roster.direct_peer(&writer, account)?;
        let sender = roster.stable_account(&author.account)?;
        let relay = roster.stable_account(&roster.active(&courier)?.account)?;
        if relay == account || relay == sender {
            return None;
        }
        let recipient_key = roster.recipient_key(&destination.device)?;
        Some(Route {
            roster,
            writer,
            sender,
            author,
            reader,
            destination,
            account,
            recipient_key,
            courier,
        })
    }

    fn endpoint_for(roster: &Roster, ticket: &[u8], field: usize) -> Option<Id> {
        if ticket.len() > MAX_RECORD {
            return None;
        }
        let Array(fields) = signed::decode(ticket).ok()? else {
            return None;
        };
        let Bytes(device) = fields.get(field)? else {
            return None;
        };
        roster.endpoint(&device.as_slice().try_into().ok()?)
    }

    pub fn sender(&self) -> Id {
        self.sender
    }

    pub fn recipient(&self) -> Id {
        self.account
    }

    fn aad(&self, handle: Id) -> io::Result<Aad<Id>> {
        let scope = Array(vec![
            bytes(self.roster.network()),
            bytes(self.roster.pin().genesis),
            bytes(handle),
        ]);
        signed::hash("courierBody", &scope)
            .map(Aad::from)
            .map_err(|_| invalid())
    }

    /// Verify participants before sealing, not after handing the key to
    /// a recipient. A second device on the same account may share a body.
    pub fn seal(&self, wire: &[u8], now: u64) -> io::Result<Sealed> {
        let post = self
            .roster
            .receive_direct(&self.reader, &self.writer, wire)
            .ok_or_else(invalid)?;
        let size = bucket(wire.len()).ok_or_else(invalid)?;
        let key = Zeroizing::new(random()?);
        let handle = random()?;
        let nonce = random()?;
        let mut body = Zeroizing::new(Vec::with_capacity(size + OVERHEAD));
        body.extend_from_slice(&nonce);
        body.extend_from_slice(
            &u16::try_from(wire.len())
                .map_err(|_| invalid())?
                .to_be_bytes(),
        );
        body.extend_from_slice(wire);
        body.resize(NONCE_LEN + 2 + size, 0);
        let tag = cipher(&key)?
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                self.aad(handle)?,
                &mut body[NONCE_LEN..],
            )
            .map_err(|_| invalid())?;
        body.extend_from_slice(tag.as_ref());
        Ok(Sealed {
            key,
            handle,
            genesis: self.roster.pin().genesis,
            writer: self.author.device,
            account: self.account,
            courier: self.courier,
            expires: now.checked_add(TTL_MS).ok_or_else(invalid)?,
            hash: body_hash(&body).ok_or_else(invalid)?,
            body: std::mem::take(&mut *body),
            event: post.event,
        })
    }

    fn fields(&self, handle: Id, expires: u64, hash: Id, key_id: Id) -> Vec<Value> {
        vec![
            bytes(self.roster.network()),
            bytes(self.roster.pin().genesis),
            bytes(handle),
            bytes(self.author.account),
            bytes(self.author.device),
            bytes(self.account),
            bytes(self.destination.device),
            bytes(self.courier),
            Unsigned(expires),
            bytes(hash),
            bytes(key_id),
        ]
    }

    pub fn ticket(&self, sealed: &Sealed) -> io::Result<Vec<u8>> {
        if sealed.genesis != self.roster.pin().genesis
            || sealed.writer != self.author.device
            || sealed.account != self.account
            || sealed.courier != self.courier
        {
            return Err(invalid());
        }
        let key_id =
            signed::hash("courierKey", &bytes(self.recipient_key)).map_err(|_| invalid())?;
        let mut fields = self.fields(sealed.handle, sealed.expires, sealed.hash, key_id);
        fields.extend([Array(vec![]), Map(vec![])]);
        let info = signed::hash("courierWrap", &Array(fields.clone())).map_err(|_| invalid())?;
        let wrap = hpke::wrap(&self.recipient_key, &info, &sealed.key)?;
        fields.insert(fields.len() - 2, Bytes(wrap.to_vec()));
        fields.insert(0, Text(DEPOSIT.into()));
        signed::encode(&Array(fields)).map_err(|_| invalid())
    }

    /// Resolve the addressed device; the writer must be the authenticated
    /// depositing endpoint. No charge or release until `verify` succeeds.
    pub fn incoming(roster: &'a Roster, writer: Id, courier: Id, ticket: &[u8]) -> Option<Self> {
        Self::new(
            roster,
            writer,
            Self::endpoint_for(roster, ticket, 7)?,
            courier,
        )
    }

    /// The reader is local and the courier is authenticated on this hop.
    /// Resolve the claimed writer, then verify both the wrap and the inner
    /// signature before admitting anything to that writer's inbox.
    pub fn pickup(roster: &'a Roster, reader: Id, courier: Id, ticket: &[u8]) -> Option<Self> {
        Self::new(
            roster,
            Self::endpoint_for(roster, ticket, 5)?,
            reader,
            courier,
        )
    }

    /// Validates the complete route and framing. This does not authenticate
    /// the inner text, which requires `Deposit::open` at the destination.
    pub fn verify(&self, ticket: &[u8], now: u64) -> Option<Deposit<'_>> {
        if ticket.len() > MAX_RECORD {
            return None;
        }
        let record = signed::decode(ticket).ok()?;
        let Array(values) = &record else { return None };
        let [
            Text(kind),
            _,
            _,
            Bytes(handle),
            _,
            _,
            _,
            _,
            _,
            Unsigned(expires),
            Bytes(hash),
            Bytes(key_id),
            Bytes(wrap),
            Array(requires),
            Map(extensions),
        ] = values.as_slice()
        else {
            return None;
        };
        let handle = handle.as_slice().try_into().ok()?;
        let hash = hash.as_slice().try_into().ok()?;
        let key_id = key_id.as_slice().try_into().ok()?;
        let mut fields = self.fields(handle, *expires, hash, key_id);
        let prekey = extensions.iter().any(|(name, _)| name == "prekey");
        if kind != DEPOSIT
            || !requires.is_empty()
            || wrap.is_empty()
            || (!prekey && wrap.len() != 80)
            || *expires <= now
            || *expires - now > TTL_MS + SKEW_MS
            || values[1..=fields.len()] != fields
        {
            return None;
        }
        fields.extend([Array(vec![]), Map(extensions.clone())]);
        Some(Deposit {
            route: self,
            id: signed::hash("courierTicket", &record).ok()?,
            handle,
            hash,
            expires: *expires,
            info: signed::hash("courierWrap", &Array(fields)).ok()?,
            // Future wraps remain opaque to a storage-only peer. A reader
            // must never interpret an unsupported scheme as a static key.
            wrap: if !prekey
                && signed::hash("courierKey", &bytes(self.recipient_key)).ok()? == key_id
            {
                wrap.as_slice().try_into().ok()
            } else {
                None
            },
        })
    }
}

/// A ticket is valid only in the borrowed roster view.
pub struct Deposit<'a> {
    route: &'a Route<'a>,
    id: Id,
    handle: Id,
    hash: Id,
    expires: u64,
    info: Id,
    wrap: Option<[u8; 80]>,
}

/// Local diagnostics only. Do not send a reason over the link.
#[derive(Debug, Eq, PartialEq)]
pub enum OpenError {
    BodyHash,
    Key,
    UnsupportedWrap,
    Wrap,
    Ciphertext,
    Padding,
    Statement,
}

impl Deposit<'_> {
    pub fn deadline(&self, first_accept: u64) -> u64 {
        self.expires.min(first_accept.saturating_add(TTL_MS))
    }

    pub fn id(&self) -> Id {
        self.id
    }

    pub fn handle(&self) -> Id {
        self.handle
    }

    pub fn expires(&self) -> u64 {
        self.expires
    }

    pub fn matches(&self, body: &[u8]) -> bool {
        body_hash(body) == Some(self.hash)
    }

    pub fn open(
        &self,
        key: &hpke::Secret,
        body: &[u8],
    ) -> Result<(Post, Zeroizing<Vec<u8>>), OpenError> {
        if !self.matches(body) {
            return Err(OpenError::BodyHash);
        }
        if key.public() != self.route.recipient_key {
            return Err(OpenError::Key);
        }
        let secret = key
            .unwrap(
                &self.info,
                self.wrap.as_ref().ok_or(OpenError::UnsupportedWrap)?,
            )
            .map_err(|_| OpenError::Wrap)?;
        let (nonce, data) = body
            .split_first_chunk::<NONCE_LEN>()
            .ok_or(OpenError::Ciphertext)?;
        let mut clear = Zeroizing::new(data.to_vec());
        let padded = cipher(&secret)
            .map_err(|_| OpenError::Ciphertext)?
            .open_in_place(
                Nonce::assume_unique_for_key(*nonce),
                self.route
                    .aad(self.handle)
                    .map_err(|_| OpenError::Ciphertext)?,
                &mut clear,
            )
            .map_err(|_| OpenError::Ciphertext)?;
        let wire = unpad(padded).ok_or(OpenError::Padding)?;
        let len = wire.len();
        let post = self
            .route
            .roster
            .receive_direct(&self.route.reader, &self.route.writer, wire)
            .ok_or(OpenError::Statement)?;
        clear.copy_within(2..2 + len, 0);
        clear.truncate(len);
        Ok((post, clear))
    }
}
