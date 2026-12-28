//! Member settings carried in the member's own signed, encrypted audience.
use std::num::NonZeroU64;

use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::ids::{AudienceId, DeviceId};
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

/// What of a chat is announced to the member. Later ones announce more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Encode, Decode)]
#[cbor(index_only)]
pub enum AlertLevel {
    #[n(0)]
    Nothing,
    /// What names the member or answers them.
    #[n(1)]
    Mentions,
    #[n(2)]
    Everything,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Setting {
    /// Retired: true is `Alert` with nothing, false with no choice.
    Mute(AudienceId, bool),
    Dim(AudienceId, bool),
    /// Seen up to this count of the device.
    Read(AudienceId, DeviceId, i64),
    /// The member's own choice for the chat, or none. With the member's
    /// Personal chat it is for all channels without a choice of their own.
    Alert(AudienceId, Option<AlertLevel>),
    /// A private choice of Discord writer for mentions, or a withdrawal.
    DiscordMe(Option<NonZeroU64>),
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
            Self::Read(chat, device, count) => (3u32, (chat, device, count)).encode(e, ctx),
            Self::Alert(chat, level) => (5u32, (chat, level)).encode(e, ctx),
            Self::DiscordMe(writer) => (6u32, writer).encode(e, ctx),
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
        let unknown = |d: &Decoder<'b>| {
            Self::Unknown(UnknownSetting(d.input()[start..d.position()].to_vec()))
        };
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
            // Tag 2 named the last item that was read. It is retired.
            3 => {
                let (chat, device, count) = Decode::decode(d, ctx)?;
                Ok(Self::Read(chat, device, count))
            }
            5 => {
                let (chat, level): (_, Option<u64>) = Decode::decode(d, ctx)?;
                Ok(match level {
                    None => Self::Alert(chat, None),
                    Some(0) => Self::Alert(chat, Some(AlertLevel::Nothing)),
                    Some(1) => Self::Alert(chat, Some(AlertLevel::Mentions)),
                    Some(2) => Self::Alert(chat, Some(AlertLevel::Everything)),
                    // Of a later version. It is not damaged.
                    Some(_) => unknown(d),
                })
            }
            6 => Ok(Self::DiscordMe(Decode::decode(d, ctx)?)),
            _ => {
                if d.datatype()? == minicbor::data::Type::Break {
                    return Err(minicbor::decode::Error::message("missing setting body"));
                }
                d.skip()?;
                Ok(unknown(d))
            }
        }
    }
}
