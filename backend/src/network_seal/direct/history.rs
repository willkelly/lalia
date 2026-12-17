//! One account's retained copy of a signed DM (doc/personal-history.md).
//! This codec proves historical bindings only. The caller must separately
//! check live grants, policy, durable acceptance and manifest coverage.
use super::{BUCKETS, Id, Post, Text, bucket, unpad};
use crate::{
    hpke,
    network_seal::{AEAD_OVERHEAD, Key},
};
use lalia_core::{
    roster::Roster,
    signed::{
        self, SigningKey, Value,
        Value::{Array, Bytes, Map, Unsigned},
    },
};
use ring::aead::Aad;
use std::io;
use zeroize::Zeroizing;

pub mod range;
#[cfg(test)]
mod tests;

const KIND: &str = "directHistory";
pub const MAX_HEADER: usize = 1024;
// Direction, original revision, device, event, first receipt and wire length.
const PREFIX: usize = 1 + 3 * 32 + 8 + 2;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid private history copy")
}

/// Check declared lengths before allocating either part.
pub fn valid_lengths(header: usize, body: usize) -> bool {
    (1..=MAX_HEADER).contains(&header)
        && body
            .checked_sub(AEAD_OVERHEAD + PREFIX)
            .is_some_and(|size| BUCKETS.contains(&size))
}

fn bytes(id: Id) -> Value {
    Bytes(id.to_vec())
}

/// Independently selected stream in the issuer's verified roster view.
pub struct Stream<'a> {
    view: &'a Roster,
    owner: Id,
    issuer: Id,
    signer: Id,
    generation: Id,
    handle: Id,
    scope: Value,
}

/// Only these two opaque byte strings go to the storing peer.
pub struct Object {
    pub header: Vec<u8>,
    pub body: Vec<u8>,
}

/// Private selection from the authenticated manifest, not the storing peer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub address: Id,
    pub event: Id,
    pub incoming: bool,
    pub received: i64,
}

/// Exact ciphertext and header verified without access to the inner event.
pub struct Verified<'a> {
    stream: &'a Stream<'a>,
    object: &'a Object,
    address: Id,
    info: Id,
    wrap: [u8; 80],
    range: Option<range::Manifest>,
}

impl Object {
    fn address(&self) -> io::Result<Id> {
        signed::hash(
            "directHistoryObject",
            &Array(vec![Bytes(self.header.clone()), Bytes(self.body.clone())]),
        )
        .map_err(|_| invalid())
    }
}

impl<'a> Stream<'a> {
    /// Use the current view for sealing. For historical verification use
    /// `Roster::history_view` with the exact detached issuer frontier. The
    /// deposit envelope supplies that frontier and the claimed owner,
    /// issuer and handle. Treat all as hints until `verify` succeeds.
    pub fn new(view: &'a Roster, owner: Id, issuer: Id, handle: Id) -> Option<Self> {
        let grant = view.active(&view.endpoint(&issuer)?)?;
        if view.requires_update()
            || grant.device != issuer
            || view.stable_account(&grant.account)? != owner
        {
            return None;
        }
        let generation = view.history_key(&grant.account)?;
        let scope = Array(
            [
                view.network(),
                view.pin().genesis,
                owner,
                grant.account,
                issuer,
                view.tip(),
                generation,
                handle,
            ]
            .map(bytes)
            .into(),
        );
        Some(Self {
            view,
            owner,
            issuer,
            signer: grant.signing_key,
            generation,
            handle,
            scope,
        })
    }

    fn aad(&self) -> io::Result<Aad<Vec<u8>>> {
        let id = signed::hash("directHistoryBody", &self.scope).map_err(|_| invalid())?;
        Ok(Aad::from(id.to_vec()))
    }

    // Use the same exact three fields in the signed header and HPKE info.
    fn commitment(&self, body: &[u8]) -> io::Result<([Value; 3], Id)> {
        let digest = signed::hash("directHistoryCiphertext", &Bytes(body.to_vec()))
            .map_err(|_| invalid())?;
        let fields = [
            self.scope.clone(),
            Unsigned(body.len() as u64),
            bytes(digest),
        ];
        let info =
            signed::hash("directHistoryWrap", &Array(fields.to_vec())).map_err(|_| invalid())?;
        Ok((fields, info))
    }

    /// Only seal a committed, eligible original. Persist the result once;
    /// retries send the same object, not a second randomized encryption.
    pub fn seal(&self, signer: &SigningKey, text: &Text) -> io::Result<(Object, Selection)> {
        self.seal_at(signer, text, None)
    }

    fn seal_at(
        &self,
        signer: &SigningKey,
        text: &Text,
        position: Option<range::Position>,
    ) -> io::Result<(Object, Selection)> {
        if signer.verifying_key().to_bytes() != self.signer {
            return Err(invalid());
        }
        let post = self
            .view
            .restore_direct(text.revision, text.device, &text.wire)
            .ok_or_else(invalid)?;
        text.origin
            .peer(self.owner, self.issuer, &post)
            .ok_or_else(invalid)?;
        let incoming = post.recipient == self.owner;
        let size = PREFIX + bucket(text.wire.len()).ok_or_else(invalid)?;
        let mut clear = Zeroizing::new(Vec::with_capacity(size));
        clear.push(u8::from(incoming));
        clear.extend(post.revision);
        clear.extend(post.device);
        clear.extend(post.event);
        clear.extend(text.received.to_be_bytes());
        clear.extend(
            u16::try_from(text.wire.len())
                .map_err(|_| invalid())?
                .to_be_bytes(),
        );
        clear.extend_from_slice(&text.wire);
        clear.resize(size, 0);

        let key = Key::fresh()?;
        let body = key.encrypt(self.aad()?, &clear)?;
        let ([scope, length, digest], info) = self.commitment(&body)?;
        let wrap = key.wrap_for(&self.generation, &info)?;
        let (requires, extensions) = match position {
            Some(position) => position.seal(&key, info, incoming, post.event, text.received)?,
            None => (Array(vec![]), Map(vec![])),
        };
        let fields = [
            scope,
            length,
            digest,
            Bytes(wrap.to_vec()),
            requires,
            extensions,
        ];
        let header = signed::sign(KIND, &fields, &[signer]).map_err(|_| invalid())?;
        if !valid_lengths(header.len(), body.len()) {
            return Err(invalid());
        }
        let object = Object { header, body };
        let selection = Selection {
            address: object.address()?,
            event: post.event,
            incoming,
            received: text.received,
        };
        Ok((object, selection))
    }

    pub fn verify<'s>(&'s self, object: &'s Object) -> io::Result<Verified<'s>> {
        if !valid_lengths(object.header.len(), object.body.len()) {
            return Err(invalid());
        }
        let record = signed::verify(&object.header, &[self.signer], &[range::FEATURE])
            .map_err(|_| invalid())?;
        if record.kind() != KIND {
            return Err(invalid());
        }
        let fields = record.fields().ok_or(io::ErrorKind::Unsupported)?;
        let [_, _, _, Bytes(wrap), Array(required), Map(extensions)] = fields else {
            return Err(invalid());
        };
        let (expected, info) = self.commitment(&object.body)?;
        if fields[..3] != expected {
            return Err(invalid());
        }
        Ok(Verified {
            stream: self,
            object,
            address: object.address()?,
            info,
            wrap: wrap.as_slice().try_into().map_err(|_| invalid())?,
            range: range::Manifest::parse(required, extensions)?,
        })
    }
}

impl Verified<'_> {
    pub fn address(&self) -> Id {
        self.address
    }

    /// Return evidence only, never a local retry packet or a delivery ACK.
    pub fn open(&self, key: &hpke::Secret, expected: Selection) -> io::Result<Post> {
        if self.address != expected.address || key.public() != self.stream.generation {
            return Err(invalid());
        }
        let secret = Key::unwrap_for(key, &self.info, &self.wrap)?;
        if let Some(range) = &self.range
            && range.open(&secret, self.info, self.address)? != expected
        {
            return Err(invalid());
        }
        self.original(&secret, expected)
    }

    fn original(&self, secret: &Key, expected: Selection) -> io::Result<Post> {
        let clear = secret
            .decrypt(self.stream.aad()?, &self.object.body)
            .map_err(|_| invalid())?;
        let (direction, rest) = clear.split_first().ok_or_else(invalid)?;
        let (revision, rest) = rest.split_first_chunk().ok_or_else(invalid)?;
        let (device, rest) = rest.split_first_chunk().ok_or_else(invalid)?;
        let (event, rest) = rest.split_first_chunk::<32>().ok_or_else(invalid)?;
        let (time, padded) = rest.split_first_chunk().ok_or_else(invalid)?;
        if *direction != u8::from(expected.incoming)
            || *event != expected.event
            || i64::from_be_bytes(*time) != expected.received
        {
            return Err(invalid());
        }
        let wire = unpad(padded).ok_or_else(invalid)?;
        let post = self
            .stream
            .view
            .restore_direct(*revision, *device, wire)
            .ok_or_else(invalid)?;
        let participant = if expected.incoming {
            post.recipient
        } else {
            post.sender
        };
        if post.event != *event || post.sender == post.recipient || participant != self.stream.owner
        {
            return Err(invalid());
        }
        Ok(post)
    }
}
