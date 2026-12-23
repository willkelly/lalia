//! Member settings carried in the member's own signed, encrypted audience.
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::ids::AudienceId;
use crate::sync_gate::FeatureLabel;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ItemRef {
    #[n(0)]
    pub feature: FeatureLabel,
    #[cbor(n(1), with = "minicbor::bytes")]
    pub item: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PersonalPayload {
    #[n(0)]
    pub stamp_ms: i64,
    #[n(1)]
    pub setting: Setting,
}

impl PersonalPayload {
    /// A malformed setting can still carry a signed clock value. Stop as
    /// soon as it is available, even if the rest of the body is truncated.
    pub fn readable_stamp(bytes: &[u8]) -> Option<i64> {
        let mut d = Decoder::new(bytes);
        let fields = d.map().ok()?.unwrap_or(u64::MAX);
        for _ in 0..fields {
            if d.u32().ok()? == 0 {
                return d.i64().ok();
            }
            d.skip().ok()?;
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Setting {
    Mute(AudienceId, bool),
    Dim(AudienceId, bool),
    Read(AudienceId, ItemRef),
    Unknown(UnknownSetting),
}

/// Preserve an unrecognized `[tag, body]` in full when forwarding it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownSetting(Vec<u8>);

impl<C> Encode<C> for Setting {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        match self {
            Self::Mute(chat, value) => (0u32, (chat, value)).encode(e, ctx),
            Self::Dim(chat, value) => (1u32, (chat, value)).encode(e, ctx),
            Self::Read(chat, item) => (2u32, (chat, item)).encode(e, ctx),
            Self::Unknown(raw) => e
                .writer_mut()
                .write_all(&raw.0)
                .map_err(minicbor::encode::Error::write),
        }
    }
}

impl<'b, C> Decode<'b, C> for Setting {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let start = d.position();
        if d.array()? != Some(2) {
            return Err(minicbor::decode::Error::message(
                "expected [setting tag, body]",
            ));
        }
        match d.u32()? {
            tag @ (0 | 1) => {
                let (chat, value) = Decode::decode(d, ctx)?;
                Ok(if tag == 0 {
                    Self::Mute(chat, value)
                } else {
                    Self::Dim(chat, value)
                })
            }
            2 => {
                let (chat, item) = Decode::decode(d, ctx)?;
                Ok(Self::Read(chat, item))
            }
            _ => {
                if d.datatype()? == minicbor::data::Type::Break {
                    return Err(minicbor::decode::Error::message("missing setting body"));
                }
                d.skip()?;
                Ok(Self::Unknown(UnknownSetting(
                    d.input()[start..d.position()].to_vec(),
                )))
            }
        }
    }
}
