//! Network stream shared by all audiences on an authenticated device link.
mod candidate;
mod keeper;
pub use candidate::Action;
pub use keeper::{Attempt, Backoff, Failure, Handle, Keeper, Snapshot, State};

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use minicbor::{Decode, Decoder, Encoder, bytes::ByteArray};

use crate::ids::{DeviceId, NetworkId};
use crate::wire::MAX_RECORD_BYTES;

/// All limits include the four-byte prefix. Leave room on receive for
/// fields added by future senders even when a record fills its allowance.
pub const MAX_FRAME_BYTES: usize = MAX_RECORD_BYTES + 4096;
pub const MAX_SENT_FRAME_BYTES: usize = MAX_RECORD_BYTES + 77;

/// A device's own declaration, never a grant. Keep unknown pairs so a
/// later reader can use the last Hello even if that device is offline.
/// For every ID, higher revisions include all promises of lower revisions.
/// A change that drops a promise needs a new ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities(Vec<(u64, u64)>);

impl Capabilities {
    // Hello IDs: 1 shared lists, 2 groups, 3 keeps channel files,
    // 4 keeps shared folders (House step 2), 5 reads dated panes.
    pub const LISTS: u64 = 1;
    pub const GROUPS: u64 = 2;
    const KEEP_FILES: u64 = 3;
    pub const DATED: u64 = 5;

    pub fn lists() -> Self {
        Self(vec![(Self::LISTS, 1)])
    }

    pub fn lists_and_dates() -> Self {
        Self(vec![(Self::LISTS, 1), (Self::DATED, 1)])
    }

    pub fn house() -> Self {
        Self(vec![(Self::KEEP_FILES, 1)])
    }

    pub fn keeps_files(&self) -> bool {
        self.supports(Self::KEEP_FILES, 1)
    }

    pub fn supports(&self, id: u64, revision: u64) -> bool {
        self.0
            .iter()
            .any(|&(kind, rev)| kind == id && rev >= revision)
    }

    pub fn encode(&self) -> Vec<u8> {
        minicbor::to_vec(&self.0).expect("encoding integer pairs into a Vec")
    }

    pub fn decode(raw: &[u8]) -> Option<Self> {
        if raw.len() > 512 {
            return None;
        }
        let mut input = Decoder::new(raw);
        let count = input.array().ok()??;
        if count > 32 {
            return None;
        }
        let mut pairs = Vec::new();
        for _ in 0..count {
            if input.array().ok()? != Some(2) {
                return None;
            }
            pairs.push((input.u64().ok()?, input.u64().ok()?));
        }
        pairs.sort_unstable();
        if input.position() != raw.len() || pairs.windows(2).any(|p| p[0].0 == p[1].0) {
            return None;
        }
        Some(Self(pairs))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    Hello {
        network: NetworkId,
        start: [u8; 16],
        version: u64,
        body_hash: [u8; 32],
        capabilities: Option<Capabilities>,
    },
    Presence {
        start: [u8; 16],
        number: u64,
        devices: BTreeSet<DeviceId>,
        version: u64,
        body_hash: [u8; 32],
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    TooLarge,
    Malformed,
    UnknownKind(u8),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("link frame exceeds byte limit"),
            Self::Malformed => f.write_str("malformed link frame"),
            Self::UnknownKind(kind) => write!(f, "unknown link frame kind {kind}"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<minicbor::decode::Error> for FrameError {
    fn from(_: minicbor::decode::Error) -> Self {
        Self::Malformed
    }
}

impl From<minicbor::encode::Error<Infallible>> for FrameError {
    fn from(_: minicbor::encode::Error<Infallible>) -> Self {
        Self::Malformed
    }
}

/// Where the selected path of a connection leads now, not how it was set up.
/// What may go over it is up to each feature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Path {
    #[default]
    Unknown,
    PublicRelay,
    OwnRelay,
    Direct,
}

/// Estimate the upload cost of a selected direct path, for calls and files.
/// This is never evidence of identity or permission. Take the address and
/// round trip from the same path, without starting a probe.
pub fn same_house(remote: IpAddr, own: &[IpAddr], rtt: Option<Duration>) -> bool {
    if !rtt.is_some_and(|t| t < Duration::from_millis(10)) {
        return false;
    }
    match remote.to_canonical() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => {
            ip.is_unique_local()
                || ip.is_unicast_link_local()
                || (ip.segments()[0] & 0xe000 == 0x2000
                    && own.iter().any(|addr| {
                        matches!(addr, IpAddr::V6(local) if local.octets()[..8] == ip.octets()[..8])
                    }))
        }
    }
}

/// Upload cost on one connection. Our own traffic can push the round trip
/// over the threshold. Remember a positive estimate until the IP changes
/// or the connection switches away from a direct path.
#[derive(Debug, Default)]
pub struct LocalPath(Option<IpAddr>);

impl LocalPath {
    pub fn observe(&mut self, remote: Option<IpAddr>, local: bool) -> bool {
        let remote = remote.map(|ip| ip.to_canonical());
        self.0 = remote.filter(|ip| local || self.0 == Some(*ip));
        self.0.is_some()
    }
}

impl Frame {
    /// Check the prefix before allocating or waiting for the frame body.
    pub fn body_length(prefix: [u8; 4]) -> Result<usize, FrameError> {
        let len = usize::try_from(u32::from_be_bytes(prefix)).map_err(|_| FrameError::TooLarge)?;
        if len == 0 {
            return Err(FrameError::Malformed);
        }
        if len > MAX_FRAME_BYTES - 4 {
            return Err(FrameError::TooLarge);
        }
        Ok(len)
    }

    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        let mut out = Encoder::new(vec![0; 4]);
        out.map(2)?.u8(0)?;
        match self {
            Self::Hello {
                network,
                start,
                version,
                body_hash,
                capabilities,
            } => {
                out.u8(0)?
                    .u8(2)?
                    .map(4 + u64::from(capabilities.is_some()))?;
                out.u8(0)?.encode(network)?;
                out.u8(1)?.bytes(start)?;
                // Key 2 was the sender's clock. Do not use it again.
                out.u8(3)?.u64(*version)?;
                out.u8(4)?.bytes(body_hash)?;
                if let Some(list) = capabilities {
                    out.u8(5)?.encode(&list.0)?;
                }
            }
            Self::Presence {
                start,
                number,
                devices,
                version,
                body_hash,
            } => {
                // Each id costs 34 bytes. Even the smallest roster device
                // (blind peer) needs 42: map + 3 keys + id + [3, []] + bool.
                // B therefore bounds a full report to 6241 ids, leaving
                // more than 48 KiB for the header. Also bound synthetic sets.
                if devices.len() > MAX_SENT_FRAME_BYTES / (DeviceId::LEN + 2) {
                    return Err(FrameError::TooLarge);
                }
                out.u8(1)?.u8(2)?.map(5)?;
                out.u8(0)?.bytes(start)?;
                out.u8(1)?.u64(*number)?;
                out.u8(2)?.encode(devices)?;
                out.u8(3)?.u64(*version)?;
                out.u8(4)?.bytes(body_hash)?;
            }
        }
        finish(out)
    }

    pub fn decode(raw: &[u8]) -> Result<Self, FrameError> {
        Self::from_header(&Fields::header(raw)?)
    }

    pub(crate) fn from_header(header: &Fields<'_>) -> Result<Self, FrameError> {
        // A network stream has no session id.
        if header.0.contains_key(&1) {
            return Err(FrameError::Malformed);
        }
        match header.get(0)? {
            0 => {
                let body = Fields::read(header.raw(2)?)?;
                Ok(Self::Hello {
                    network: body.get(0)?,
                    start: body.get::<ByteArray<16>>(1)?.into(),
                    version: body.get(3)?,
                    body_hash: body.get::<ByteArray<32>>(4)?.into(),
                    capabilities: body.raw(5).ok().and_then(Capabilities::decode),
                })
            }
            1 => {
                let body = Fields::read(header.raw(2)?)?;
                let mut list = Decoder::new(body.raw(2)?);
                let count = list.array()?.ok_or(FrameError::Malformed)?;
                let mut devices = BTreeSet::new();
                for _ in 0..count {
                    let device = list.decode::<DeviceId>()?;
                    if devices.last().is_some_and(|prev| *prev >= device) {
                        return Err(FrameError::Malformed);
                    }
                    devices.insert(device);
                }
                Ok(Self::Presence {
                    start: body.get::<ByteArray<16>>(0)?.into(),
                    number: body.get(1)?,
                    devices,
                    version: body.get(3)?,
                    body_hash: body.get::<ByteArray<32>>(4)?.into(),
                })
            }
            other => Err(FrameError::UnknownKind(other)),
        }
    }
}

pub(crate) fn finish(out: Encoder<Vec<u8>>) -> Result<Vec<u8>, FrameError> {
    let mut raw = out.into_writer();
    if raw.len() > MAX_SENT_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    let len = u32::try_from(raw.len() - 4).map_err(|_| FrameError::TooLarge)?;
    raw[..4].copy_from_slice(&len.to_be_bytes());
    Ok(raw)
}

/// Remember the slices of complete values. Map order is immaterial and
/// duplicate keys are invalid, including keys unknown to this reader.
pub(crate) struct Fields<'a>(BTreeMap<u64, &'a [u8]>);

impl<'a> Fields<'a> {
    pub(crate) fn header(raw: &'a [u8]) -> Result<Self, FrameError> {
        let (prefix, cbor) = raw.split_first_chunk().ok_or(FrameError::Malformed)?;
        if Frame::body_length(*prefix)? != cbor.len() {
            return Err(FrameError::Malformed);
        }
        Self::read(cbor)
    }

    pub(crate) fn has(&self, key: u64) -> bool {
        self.0.contains_key(&key)
    }

    pub(crate) fn read(raw: &'a [u8]) -> Result<Self, FrameError> {
        let mut input = Decoder::new(raw);
        let count = input.map()?.ok_or(FrameError::Malformed)?;
        let mut fields = BTreeMap::new();
        for _ in 0..count {
            let key = input.u64()?;
            let begin = input.position();
            input.skip()?;
            if fields.insert(key, &raw[begin..input.position()]).is_some() {
                return Err(FrameError::Malformed);
            }
        }
        if input.position() != raw.len() {
            return Err(FrameError::Malformed);
        }
        Ok(Self(fields))
    }

    pub(crate) fn raw(&self, key: u64) -> Result<&'a [u8], FrameError> {
        self.0.get(&key).copied().ok_or(FrameError::Malformed)
    }

    pub(crate) fn get<T: Decode<'a, ()>>(&self, key: u64) -> Result<T, FrameError> {
        Ok(minicbor::decode(self.raw(key)?)?)
    }
}
