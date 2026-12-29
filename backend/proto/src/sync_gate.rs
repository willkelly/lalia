//! Signed entry format and verification of stored envelopes before rendering.

use ed25519_dalek::SigningKey;
use minicbor::bytes::ByteVec;
use minicbor::{Decode, Encode};

use crate::ids::{AudienceId, BlobHash, DeviceId, EventId, KeyId, NetworkId, Nonce};
use crate::wire::{SignedEnvelope, WireError};

pub const DOMAIN_ENTRY: &str = "lalia/entry/v1";

mod erase;
pub use erase::Erase;

/// One list gives each label its variant and its wire tag.
macro_rules! feature_labels {
    ($($name:ident = $tag:literal,)+) => {
        /// The signed feature label scopes payload tags to a single feature.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum FeatureLabel {
            $($name,)+
            Unknown(UnknownFeatureTag),
        }

        impl FeatureLabel {
            pub const ALL_KNOWN: &[Self] = &[$(Self::$name),+];

            pub const fn to_tag(self) -> u32 {
                match self {
                    $(Self::$name => $tag,)+
                    Self::Unknown(n) => n.0,
                }
            }

            #[deny(unreachable_patterns, reason = "two labels share a tag")]
            pub const fn from_tag(tag: u32) -> Self {
                match tag {
                    $($tag => Self::$name,)+
                    n => Self::Unknown(UnknownFeatureTag(n)),
                }
            }
        }
    };
}

feature_labels! {
    Chat = 0,
    Calendar = 1,
    Folders = 2,
    Notes = 3,
    // Retired combined preference records (4) remain opaque.
    Bridge = 5,
    Personal = 6,
    // Many messages in one entry (`page.rs`).
    Page = 7,
    App = 8,
    // Feature 9 is reserved for mention groups.
}

/// Labels that no version uses any more. They are never used again.
pub const RETIRED_FEATURES: [u32; 1] = [4];

/// Only `FeatureLabel::from_tag` can classify a wire tag as unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnknownFeatureTag(u32);

impl<C> Encode<C> for FeatureLabel {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut minicbor::Encoder<W>,
        _ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.u32(self.to_tag())?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for FeatureLabel {
    fn decode(
        d: &mut minicbor::Decoder<'b>,
        _ctx: &mut C,
    ) -> Result<Self, minicbor::decode::Error> {
        Ok(Self::from_tag(d.u32()?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct EncryptedEntryBody {
    #[n(0)]
    pub network_id: NetworkId,
    #[n(1)]
    pub audience_id: AudienceId,
    #[n(2)]
    pub event_id: EventId,
    #[n(3)]
    pub key_id: KeyId,
    #[n(4)]
    pub nonce: Nonce,
    #[n(5)]
    pub ciphertext: ByteVec,
    /// Not written: files are named inside the encrypted payload only.
    #[n(6)]
    pub blob_hash: Option<BlobHash>,
    /// Concept 2: Signed feature label preventing cross-feature payload tag collisions (additive).
    #[n(7)]
    pub feature: Option<FeatureLabel>,
    /// One-based monotonic sequence number per `(audience, author, stream)`.
    #[n(8)]
    pub author_seq: Option<u64>,
    /// Random stream ID for this profile, regenerated on profile reset.
    #[n(9)]
    pub stream_id: Option<[u8; 16]>,
    /// Required by Trust::entry. Legacy publishers omit this map key.
    #[n(10)]
    pub hour: Option<i64>,
    // Key 11 is reserved for the records that a page replaces
    // (`doc/design/pages.md`). Never give it to anything else.
    /// Presence alone, even a malformed value, protects this original.
    #[n(12)]
    pub erase: Erase,
}

pub fn sign_encrypted_entry(
    author_key: &SigningKey,
    body: &EncryptedEntryBody,
) -> Result<SignedEnvelope, WireError> {
    SignedEnvelope::sign(author_key, DOMAIN_ENTRY, body)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectReason {
    Wire(WireError),
    WrongNetwork,
    UnauthorizedOrRevokedAuthor,
    NotAcceptedForRender,
}

/// Reads a record of the own store that matches its saved id. Its signature was checked on
/// arrival. The signer, domain, network, audience and event are compared on every call.
pub fn read_stored_envelope(
    envelope: &SignedEnvelope,
    expected_network: NetworkId,
    expected_audience: AudienceId,
    expected_author: DeviceId,
    expected_event_id: EventId,
) -> Result<EncryptedEntryBody, RejectReason> {
    if envelope.signer != expected_author {
        return Err(RejectReason::UnauthorizedOrRevokedAuthor);
    }
    let body: EncryptedEntryBody = envelope
        .decode_saved(DOMAIN_ENTRY)
        .map_err(RejectReason::Wire)?;
    if body.network_id != expected_network {
        return Err(RejectReason::WrongNetwork);
    }
    if body.audience_id != expected_audience || body.event_id != expected_event_id {
        return Err(RejectReason::NotAcceptedForRender);
    }
    Ok(body)
}
