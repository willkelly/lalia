//! Legacy private frames are authenticated under genesis and the exact
//! previous ciphertext tip. The sealed independent head selects a prefix.
use super::Id;
use lalia_core::roster::direct::{
    MAX_WIRE, Post, Wire,
    blocks::{Change, Statement},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod dispatch;
pub mod history;

// Live courier parcels and retained private history use the same canonical
// length prefix and padding, but different keys, domains and authority.
pub(crate) const BUCKETS: [usize; 4] = [1024, 4096, 16 * 1024, MAX_WIRE];

pub(crate) fn bucket(len: usize) -> Option<usize> {
    BUCKETS.into_iter().find(|&size| len <= size)
}

pub(crate) fn unpad(padded: &[u8]) -> Option<&[u8]> {
    let (length, payload) = padded.split_first_chunk::<2>()?;
    let len = usize::from(u16::from_be_bytes(*length));
    if bucket(len) != Some(payload.len()) || payload[len..].iter().any(|&b| b != 0) {
        return None;
    }
    Some(&payload[..len])
}

pub use crate::network_log::tag::PRIVATE;
pub const HEAD: &str = "network.direct-head";
pub const BLOCKS: &str = "account-blocks";

pub fn next(tip: Id, ciphertext: &[u8]) -> Id {
    *blake3::Hasher::new()
        .update(b"lalia/direct/tip\0")
        .update(&tip)
        .update(ciphertext)
        .finalize()
        .as_bytes()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pause {
    Unsupported,
    Damaged,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Local,
    Mirror,
    Remote,
    Courier,
}

impl Origin {
    /// Check this installation's journal role against the original signature.
    pub(crate) fn peer(self, owner: Id, device: Id, post: &Post) -> Option<Id> {
        match self {
            Self::Local if post.sender == owner && post.device == device => Some(post.recipient),
            Self::Mirror if post.sender == owner && post.device != device => Some(post.recipient),
            Self::Remote | Self::Courier if post.recipient == owner => Some(post.sender),
            _ => None,
        }
        .filter(|peer| *peer != owner)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Text {
    pub origin: Origin,
    pub revision: Id,
    pub device: Id,
    pub received: i64,
    #[serde(serialize_with = "wire::serialize", deserialize_with = "wire::text")]
    pub wire: Wire,
}

#[derive(Serialize, Deserialize)]
pub struct Delivered {
    pub recipient: bool,
    pub event: Id,
    pub endpoint: Id,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub via_courier: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Displayed {
    pub peer: Id,
    pub event: Id,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Setting {
    SetCourier {
        bytes: usize,
    },
    UseCouriers {
        enabled: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        disclosed: bool,
    },
    DiscardDamagedCouriers {},
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Charge {
    pub peer: Id,
    pub event: Id,
    pub bytes: usize,
}

/// Independent of the inner operation. Even an unknown optional record
/// must carry a verifiable effect once the account-block barrier is set.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Effect {
    Unchanged(Id),
    Changed {
        before: Id,
        after: Id,
        target: Id,
        revision: Id,
        device: Id,
        #[serde(serialize_with = "wire::serialize", deserialize_with = "wire::text")]
        wire: Wire,
    },
}

impl Effect {
    pub fn changed(change: &Change<'_>) -> Self {
        Self::decision(change.statement(), change.roots())
    }

    pub fn decision(statement: &Statement, (before, after): (Id, Id)) -> Self {
        let (revision, device) = statement.signer();
        Self::Changed {
            before,
            after,
            target: statement.target(),
            revision,
            device,
            wire: statement.wire().to_vec().into(),
        }
    }
}

pub mod wire {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(value: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&zeroize::Zeroizing::new(hex::encode(value)))
    }

    pub fn text<'de, D: Deserializer<'de>>(decoder: D) -> Result<super::Wire, D::Error> {
        deserialize(decoder).map(Into::into)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(decoder: D) -> Result<Vec<u8>, D::Error> {
        let encoded = zeroize::Zeroizing::new(String::deserialize(decoder)?);
        hex::decode(encoded.as_bytes()).map_err(D::Error::custom)
    }
}

#[derive(Deserialize)]
pub struct Frame {
    critical: bool,
    requires: Vec<String>,
    pub record: Value,
    #[serde(default)]
    pub block_effect: Option<Value>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        super::wipe(&mut self.record);
        if let Some(effect) = &mut self.block_effect {
            super::wipe(effect);
        }
        self.extra.values_mut().for_each(super::wipe);
    }
}

impl Frame {
    /// Apply the same feature gate before interpreting even a familiar
    /// operation. A skipped optional record may still carry a block effect;
    /// the peer must separately replay it before accepting the history.
    pub fn kind(&self) -> Result<Option<&str>, Pause> {
        let fields = self.record.as_object().ok_or(Pause::Damaged)?;
        if fields.len() != 1 {
            return Err(Pause::Damaged);
        }
        let kind = fields.keys().next().ok_or(Pause::Damaged)?.as_str();
        let upgraded = self.requires == [BLOCKS];
        let block = matches!(
            kind,
            "account_blocks"
                | "account_block"
                | "block_import"
                | "block_known"
                | "block_import_end"
                | "block_baseline"
                | "block_recovery"
                | "block_apply"
                | "block_resolve"
        );
        let known = block
            || matches!(
                kind,
                "text"
                    | "delivered"
                    | "displayed"
                    | "block"
                    | "couriers"
                    | "custody"
                    | "dispatch"
                    | "deposit"
                    | "withdrawn"
            );
        if (!self.requires.is_empty() && !upgraded) || !known {
            return if self.critical {
                Err(Pause::Unsupported)
            } else {
                Ok(None)
            };
        }
        if upgraded != self.block_effect.is_some() || (block && (!upgraded || !self.critical)) {
            return Err(Pause::Damaged);
        }
        Ok(Some(kind))
    }

    pub fn has_extensions(&self) -> bool {
        !self.extra.is_empty()
    }
}
