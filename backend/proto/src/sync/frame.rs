//! The network stream has no session. Open binds an audience stream once;
//! subsequent messages inherit its authenticated identity and audience.
use super::{Fingerprint, Key, Outcome, Range, Set, T};
use crate::ids::{AudienceId, DeviceId, EntryHash};
use crate::link::{Fields, Frame, FrameError as Error, MAX_SENT_FRAME_BYTES, finish};
use crate::trust::SyncScope;
use crate::wire::{MAX_RECORD_BYTES as B, SignedEnvelope};
use minicbor::{Decoder, Encoder, bytes::ByteArray};

type Out = Encoder<Vec<u8>>;
type Result<T> = std::result::Result<T, Error>;

// Four-byte prefix, two-field map, two one-byte keys, single-byte kind.
// A B-byte string has a five-byte header. Introduce also carries a
// three-field map, three keys, 32-byte audience and maximum u64 generation.
const HEADER: usize = 4 + 1 + 2 + 1;
const ROSTER: usize = HEADER + 5 + B;
const INTRO: usize = ROSTER + 1 + 3 + 34 + 9;
const RECORDS: usize = ROSTER + 1;
const _: () = {
    assert!(ROSTER == B + 13 && ROSTER <= MAX_SENT_FRAME_BYTES);
    assert!(INTRO == B + 60 && INTRO <= MAX_SENT_FRAME_BYTES);
    assert!(RECORDS == B + 14 && RECORDS <= MAX_SENT_FRAME_BYTES);
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Head {
    pub version: u64,
    pub hash: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListPage {
    pub head: Head,
    pub generation: u64,
    /// The last id on the preceding page. Absent only at the start.
    pub previous: Option<AudienceId>,
    pub audiences: Vec<AudienceId>,
    pub last: bool,
    pub partial: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Network {
    Link(Frame),
    Roster(SignedEnvelope),
    List(ListPage),
    Request(AudienceId, u64),
    Body(AudienceId, u64, Vec<u8>),
    Witness(AudienceId, u64, Vec<u8>),
    Want(AudienceId, u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Open {
    pub audience: AudienceId,
    pub opener: DeviceId,
    pub start: [u8; 16],
    pub counter: u64,
    pub covers: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ack {
    pub id: EntryHash,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Message {
    Open(Open),
    Select(Range, Fingerprint),
    Equal,
    Split([Fingerprint; 2]),
    Difference([bool; 2]),
    Ids(Vec<Key>),
    Request(Vec<Key>),
    Records(RecordBatch),
    Superseded(EntryHash),
    Ack(Vec<Ack>),
    End(Range),
    Scope(SyncScope),
    Done { complete: bool },
}

fn check(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(Error::Malformed) }
}

fn header(kind: u8) -> Result<Out> {
    let mut out = Encoder::new(vec![0; 4]);
    out.map(if kind == 8 { 3 } else { 2 })?.u8(0)?.u8(kind)?;
    if kind != 8 {
        out.u8(2)?;
    }
    Ok(out)
}

fn length(n: usize) -> Result<u64> {
    check(n <= T)?;
    u64::try_from(n).map_err(|_| Error::TooLarge)
}

fn array<T>(raw: &[u8], mut item: impl FnMut(&mut Decoder<'_>) -> Result<T>) -> Result<Vec<T>> {
    let mut d = Decoder::new(raw);
    let n = d.array()?.ok_or(Error::Malformed)?;
    check(n <= length(T)?)?;
    let mut items = Vec::new();
    for _ in 0..n {
        items.push(item(&mut d)?);
    }
    check(d.position() == raw.len())?;
    Ok(items)
}

fn bytes(out: &mut Out, raw: &[u8]) -> Result<()> {
    if raw.len() > B {
        return Err(Error::TooLarge);
    }
    out.bytes(raw)?;
    Ok(())
}

fn envelope(d: &mut Decoder<'_>) -> Result<SignedEnvelope> {
    SignedEnvelope::from_bytes(d.bytes()?).map_err(|_| Error::Malformed)
}

fn prefix(n: usize) -> usize {
    match n {
        0..=23 => 1,
        24..=255 => 2,
        256..=65535 => 3,
        _ => 5,
    }
}

/// Same bounded batch for requested records, offers and push. A receiver
/// accepts additive frame overhead up to the Link receive limit.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecordBatch {
    records: Vec<SignedEnvelope>,
    size: usize,
}

impl RecordBatch {
    pub fn records(&self) -> &[SignedEnvelope] {
        &self.records
    }

    /// On false, leave this key for the next batch.
    pub fn push(&mut self, env: &SignedEnvelope) -> Result<bool> {
        let n = env.as_bytes().len();
        if n > B {
            return Err(Error::TooLarge);
        }
        let size = self.size + prefix(n) + n;
        if self.records.len() == T
            || HEADER + prefix(self.records.len() + 1) + size > MAX_SENT_FRAME_BYTES
        {
            return Ok(false);
        }
        self.size = size;
        self.records.push(env.clone());
        Ok(true)
    }
}

impl Network {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = header(match self {
            Self::Link(frame) => return frame.encode(),
            Self::Roster(_) => 2,
            Self::List(_) => 3,
            Self::Request(..) => 4,
            Self::Body(..) => 5,
            Self::Witness(..) => 6,
            Self::Want(..) => 7,
        })?;
        match self {
            Self::Link(_) => return Err(Error::Malformed),
            Self::Roster(env) => bytes(&mut out, env.as_bytes())?,
            Self::List(p) => {
                p.validate()?;
                out.map(if p.previous.is_some() { 7 } else { 6 })?
                    .u8(0)?
                    .u64(p.head.version)?
                    .u8(1)?
                    .bytes(&p.head.hash)?
                    .u8(2)?
                    .u64(p.generation)?
                    .u8(3)?
                    .array(length(p.audiences.len())?)?;
                for a in &p.audiences {
                    out.encode(a)?;
                }
                out.u8(4)?.bool(p.last)?.u8(5)?.bool(p.partial)?;
                if let Some(id) = p.previous {
                    out.u8(6)?.encode(id)?;
                }
            }
            Self::Request(a, g) | Self::Want(a, g) => {
                check(*g != 0)?;
                out.map(2)?.u8(0)?.encode(a)?.u8(1)?.u64(*g)?;
            }
            Self::Body(a, g, raw) | Self::Witness(a, g, raw) => {
                check(*g != 0)?;
                out.map(3)?.u8(0)?.encode(a)?.u8(1)?.u64(*g)?.u8(2)?;
                bytes(&mut out, raw)?;
            }
        }
        finish(out)
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        let h = Fields::header(raw)?;
        check(!h.has(1))?;
        let kind = h.get(0)?;
        match kind {
            0 | 1 => Ok(Self::Link(Frame::from_header(&h)?)),
            2 => Ok(Self::Roster(envelope(&mut Decoder::new(h.raw(2)?))?)),
            3 => {
                let f = Fields::read(h.raw(2)?)?;
                let p = ListPage {
                    head: Head {
                        version: f.get(0)?,
                        hash: f.get::<ByteArray<32>>(1)?.into(),
                    },
                    generation: f.get(2)?,
                    previous: f.has(6).then(|| f.get(6)).transpose()?,
                    audiences: array(f.raw(3)?, |d| Ok(d.decode()?))?,
                    last: f.get(4)?,
                    partial: f.get(5)?,
                };
                p.validate()?;
                Ok(Self::List(p))
            }
            4..=7 => {
                let f = Fields::read(h.raw(2)?)?;
                let a = f.get(0)?;
                let g = f.get(1)?;
                check(g != 0)?;
                match kind {
                    4 => Ok(Self::Request(a, g)),
                    7 => Ok(Self::Want(a, g)),
                    _ => {
                        // Keep untrusted contents opaque until the live
                        // request check. An invalid answer fails one offer.
                        let bytes = Decoder::new(f.raw(2)?).bytes()?.to_vec();
                        Ok(if kind == 5 {
                            Self::Body(a, g, bytes)
                        } else {
                            Self::Witness(a, g, bytes)
                        })
                    }
                }
            }
            other => Err(Error::UnknownKind(other)),
        }
    }
}

impl ListPage {
    pub(super) fn validate(&self) -> Result<()> {
        check(
            self.generation != 0
                && self.audiences.len() <= T
                && (self.last || !self.audiences.is_empty())
                && self.audiences.windows(2).all(|w| w[0] < w[1])
                && self
                    .audiences
                    .iter()
                    .all(|a| a.is_direct_dm_id() || a.is_group_dm_id()),
        )
    }
}

fn put_range(out: &mut Out, range: Range, fp: Option<Fingerprint>) -> Result<()> {
    let set = match range.set() {
        Set::Membership => 0,
        Set::Keys => 1,
        Set::Entries => 2,
    };
    out.map(if fp.is_some() { 5 } else { 3 })?
        .u8(0)?
        .u8(set)?
        .u8(1)?
        .bytes(&range.lower().map(Key::bytes).unwrap_or_default())?
        .u8(2)?
        .bytes(&range.upper().map(Key::bytes).unwrap_or_default())?;
    if let Some(fp) = fp {
        out.u8(3)?.u64(fp.count)?.u8(4)?.bytes(&fp.digest)?;
    }
    Ok(())
}

fn range(f: &Fields<'_>) -> Result<Range> {
    let set = match f.get::<u8>(0)? {
        0 => Set::Membership,
        1 => Set::Keys,
        2 => Set::Entries,
        _ => return Err(Error::Malformed),
    };
    let bound = |k| {
        let raw = Decoder::new(f.raw(k)?).bytes()?;
        if raw.is_empty() {
            Ok(None)
        } else {
            Key::parse(set, raw).map(Some).ok_or(Error::Malformed)
        }
    };
    Range::new(set, bound(1)?, bound(2)?).ok_or(Error::Malformed)
}

fn fingerprint(f: &Fields<'_>, k: u64) -> Result<Fingerprint> {
    Ok(Fingerprint {
        count: f.get(k)?,
        digest: f.get::<ByteArray<32>>(k + 1)?.into(),
    })
}

impl Message {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = header(match self {
            Self::Open(_) => 8,
            Self::Select(..) => 9,
            Self::Equal => 10,
            Self::Split(_) => 11,
            Self::Difference(_) => 12,
            Self::Ids(_) => 13,
            Self::Request(_) => 14,
            Self::Records(_) => 15,
            Self::Superseded(_) => 16,
            Self::Ack(_) => 17,
            Self::End(_) => 18,
            Self::Scope(_) => 19,
            Self::Done { .. } => 20,
        })?;
        match self {
            Self::Open(o) => {
                check(o.counter > 0)?;
                out.u8(1)?
                    .array(3)?
                    .encode(o.opener)?
                    .bytes(&o.start)?
                    .u64(o.counter)?
                    .u8(2)?
                    .map(2)?
                    .u8(0)?
                    .encode(o.audience)?
                    .u8(1)?
                    .u64(o.covers)?;
            }
            Self::Select(r, fp) => put_range(&mut out, *r, Some(*fp))?,
            Self::End(r) => put_range(&mut out, *r, None)?,
            Self::Equal => {
                out.map(0)?;
            }
            Self::Split([lo, hi]) => {
                out.map(4)?
                    .u8(0)?
                    .u64(lo.count)?
                    .u8(1)?
                    .bytes(&lo.digest)?
                    .u8(2)?
                    .u64(hi.count)?
                    .u8(3)?
                    .bytes(&hi.digest)?;
            }
            Self::Difference([lo, hi]) => {
                out.u8(u8::from(*lo) | (u8::from(*hi) << 1))?;
            }
            Self::Ids(keys) | Self::Request(keys) => {
                check(!keys.is_empty() || matches!(self, Self::Ids(_)))?;
                out.array(length(keys.len())?)?;
                for key in keys {
                    out.bytes(&key.bytes())?;
                }
            }
            Self::Records(batch) => {
                check(!batch.records.is_empty())?;
                out.array(length(batch.records.len())?)?;
                for env in &batch.records {
                    bytes(&mut out, env.as_bytes())?;
                }
            }
            Self::Superseded(id) => {
                out.encode(id)?;
            }
            Self::Ack(acks) => {
                check(!acks.is_empty())?;
                out.array(length(acks.len())?)?;
                for ack in acks {
                    out.array(2)?.encode(ack.id)?.u8(match ack.outcome {
                        Outcome::Stored => 0,
                        Outcome::Superseded => 1,
                        Outcome::RefusedCap => 2,
                    })?;
                }
            }
            Self::Scope(scope) => {
                out.u8(match scope {
                    SyncScope::Controls => 1,
                    SyncScope::Full => 2,
                    SyncScope::None => return Err(Error::Malformed),
                })?;
            }
            Self::Done { complete } => {
                out.bool(*complete)?;
            }
        }
        finish(out)
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        let h = Fields::header(raw)?;
        let kind = h.get(0)?;
        check(h.has(1) == (kind == 8))?;
        let body = h.raw(2)?;
        match kind {
            8 => {
                let mut d = Decoder::new(h.raw(1)?);
                check(d.array()? == Some(3))?;
                let f = Fields::read(body)?;
                let o = Open {
                    opener: d.decode()?,
                    start: d.decode::<ByteArray<16>>()?.into(),
                    counter: d.u64()?,
                    audience: f.get(0)?,
                    covers: f.get(1)?,
                };
                check(o.counter > 0)?;
                Ok(Self::Open(o))
            }
            9 => {
                let f = Fields::read(body)?;
                Ok(Self::Select(range(&f)?, fingerprint(&f, 3)?))
            }
            10 => {
                Fields::read(body)?;
                Ok(Self::Equal)
            }
            11 => {
                let f = Fields::read(body)?;
                Ok(Self::Split([fingerprint(&f, 0)?, fingerprint(&f, 2)?]))
            }
            12 => {
                let bits = h.get::<u8>(2)?;
                check(bits <= 3)?;
                Ok(Self::Difference([bits & 1 != 0, bits & 2 != 0]))
            }
            13 | 14 => {
                let keys = array(body, |d| {
                    let raw = d.bytes()?;
                    Key::parse(
                        if raw.len() == 32 {
                            Set::Keys
                        } else {
                            Set::Entries
                        },
                        raw,
                    )
                    .ok_or(Error::Malformed)
                })?;
                check(keys.windows(2).all(|w| w[0] > w[1]))?;
                if kind == 13 {
                    Ok(Self::Ids(keys))
                } else {
                    check(!keys.is_empty())?;
                    Ok(Self::Request(keys))
                }
            }
            15 => {
                let records = array(body, envelope)?;
                check(!records.is_empty())?;
                let size = records
                    .iter()
                    .map(|e| {
                        let n = e.as_bytes().len();
                        prefix(n) + n
                    })
                    .sum();
                Ok(Self::Records(RecordBatch { records, size }))
            }
            16 => Ok(Self::Superseded(h.get(2)?)),
            17 => {
                let acks = array(body, |d| {
                    check(d.array()? == Some(2))?;
                    Ok(Ack {
                        id: d.decode()?,
                        outcome: match d.u8()? {
                            0 => Outcome::Stored,
                            1 => Outcome::Superseded,
                            2 => Outcome::RefusedCap,
                            _ => return Err(Error::Malformed),
                        },
                    })
                })?;
                check(!acks.is_empty())?;
                Ok(Self::Ack(acks))
            }
            18 => Ok(Self::End(range(&Fields::read(body)?)?)),
            19 => Ok(Self::Scope(match h.get::<u8>(2)? {
                1 => SyncScope::Controls,
                2 => SyncScope::Full,
                _ => return Err(Error::Malformed),
            })),
            20 => Ok(Self::Done {
                complete: h.get(2)?,
            }),
            other => Err(Error::UnknownKind(other)),
        }
    }
}
