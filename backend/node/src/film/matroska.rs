//! Subtitle information missing from the demuxer's pads. The only way
//! into the middle of a film is a reference from its own index.
use bytes::Bytes;
use flate2::{Decompress, FlushDecompress, Status};

use ebml::{header, take, uint};

mod cues;
pub(crate) use cues::Lookup;
mod ebml;
#[cfg(test)]
mod tests;

const HEAD: usize = 1 << 20;
const TEXT: usize = 64 << 10;
const PICTURE: usize = 4 << 20;
const CUES: u64 = 0x1c53bb6b;
const CLUSTER: u64 = 0x1f43b675;

pub(crate) trait Available {
    fn size(&self) -> u64;
    /// Exactly these bytes, or none. Never wait for a download.
    async fn read_at(&self, offset: u64, len: u32) -> Option<Bytes>;
}

/// The track number in the file, independent of the order of the pads.
pub struct Track {
    pub number: u64,
    pub uid: u64,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub commentary: bool,
    pub webvtt: bool,
    kind: Option<Kind>,
    packing: Option<Packing>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Pgs,
    VobSub,
}

/// A packet needed at the new place, in stream time. For pictures an
/// empty byte vector marks the first packet missing after replay.
#[derive(Debug, PartialEq, Eq)]
pub struct Line {
    pub start_ns: u64,
    pub duration_ns: Option<u64>,
    pub bytes: Vec<u8>,
}

enum Packing {
    Plain,
    Stripped(Vec<u8>),
    Zlib,
}

impl Packing {
    fn unpack(&self, data: &[u8], limit: usize) -> Option<Vec<u8>> {
        if data.len() > limit {
            return None;
        }
        match self {
            Self::Plain => Some(data.to_vec()),
            Self::Stripped(before) if before.len() + data.len() <= limit => {
                Some([before.as_slice(), data].concat())
            }
            Self::Stripped(_) => None,
            Self::Zlib => {
                let mut decoder = Decompress::new(true);
                let mut output = vec![0; limit + 1];
                let status = decoder
                    .decompress(data, &mut output, FlushDecompress::Finish)
                    .ok()?;
                if status != Status::StreamEnd
                    || decoder.total_in() != data.len() as u64
                    || decoder.total_out() > limit as u64
                {
                    return None;
                }
                output.truncate(decoder.total_out() as usize);
                output.shrink_to_fit();
                Some(output)
            }
        }
    }
}

// Only a single compression of the block data. Other scopes, encryption
// and combinations stay with the demuxer.
fn packing(mut encodings: &[u8]) -> Option<Packing> {
    let (0x6240, mut encoding) = take(&mut encodings)? else {
        return None;
    };
    if !encodings.is_empty() {
        return None;
    }
    let mut compression = None;
    while !encoding.is_empty() {
        match take(&mut encoding)? {
            (0x5031 | 0x5033, n) if uint(n)? == 0 => {}
            (0x5032, n) if uint(n)? == 1 => {}
            (0x5034, contents) if compression.is_none() => compression = Some(contents),
            _ => return None,
        }
    }
    let mut fields = compression?;
    let mut algorithm = 0;
    let mut settings = &[][..];
    while !fields.is_empty() {
        match take(&mut fields)? {
            (0x4254, n) => algorithm = uint(n)?,
            (0x4255, bytes) => settings = bytes,
            _ => return None,
        }
    }
    match algorithm {
        0 if settings.is_empty() => Some(Packing::Zlib),
        3 if settings.len() <= TEXT => Some(Packing::Stripped(settings.to_vec())),
        _ => None,
    }
}

fn unsigned(bytes: &[u8], default: u64) -> Option<u64> {
    if bytes.is_empty() {
        Some(default)
    } else {
        uint(bytes)
    }
}

fn track(number: u64, mut fields: &[u8]) -> Option<Track> {
    let mut uid = None;
    let mut kind = None;
    let mut codec = None;
    let mut forced = false;
    let mut hearing_impaired = false;
    let mut commentary = false;
    let mut encodings = None;
    let mut normal_time = true;
    while !fields.is_empty() {
        match take(&mut fields)? {
            (0x73c5, n) if uid.is_none() => uid = Some(uint(n)?),
            (0x83, n) if kind.is_none() => kind = Some(uint(n)?),
            (0x86, bytes) if codec.is_none() => codec = Some(bytes),
            (0x55aa, n) => forced = unsigned(n, 0)? == 1,
            (0x55ab, n) => hearing_impaired = unsigned(n, 0)? == 1,
            (0x55af, n) => commentary = unsigned(n, 0)? == 1,
            (0x6d80, bytes) if encodings.is_none() => encodings = Some(bytes),
            (0x73c5 | 0x83 | 0x86 | 0x6d80, _) => return None,
            // TrackTimestampScale and TrackOffset are deprecated.
            (0x23314f | 0x537f, _) => normal_time = false,
            (0x56aa, delay) => normal_time &= unsigned(delay, 0)? == 0,
            _ => {}
        }
    }
    let codec = codec?;
    if number == 0 || kind? != 17 {
        return None;
    }
    let webvtt = matches!(
        codec,
        b"S_TEXT/WEBVTT" | b"D_WEBVTT/SUBTITLES" | b"D_WEBVTT/CAPTIONS"
    );
    let kind = match codec {
        b"S_HDMV/PGS" => Some(Kind::Pgs),
        b"S_VOBSUB" => Some(Kind::VobSub),
        b"S_TEXT/UTF8" | b"S_TEXT/ASS" | b"S_TEXT/SSA" | b"S_ASS" | b"S_SSA" => Some(Kind::Text),
        _ if webvtt => Some(Kind::Text),
        _ => None,
    };
    Some(Track {
        number,
        uid: uid.unwrap_or_default(),
        forced,
        hearing_impaired,
        commentary,
        webvtt,
        kind: kind.filter(|_| normal_time),
        packing: encodings.map_or(Some(Packing::Plain), packing),
    })
}

fn field(mut fields: &[u8], id: u64) -> Option<&[u8]> {
    while !fields.is_empty() {
        let (found, bytes) = take(&mut fields)?;
        if found == id {
            return Some(bytes);
        }
    }
    None
}

fn seek(mut entries: &[u8]) -> Option<u64> {
    while !entries.is_empty() {
        let (id, entry) = take(&mut entries)?;
        if id == 0x4dbb && uint(field(entry, 0x53ab)?)? == CUES {
            return uint(field(entry, 0x53ac)?);
        }
    }
    None
}

pub(crate) struct Head {
    pub tracks: Vec<Track>,
    start: u64,
    end: u64,
    scale: u64,
    cues: Option<u64>,
}

fn parse(mut bytes: &[u8], size: u64) -> Option<Head> {
    let length = bytes.len();
    let (0x1a45dfa3, ebml) = take(&mut bytes)? else {
        return None;
    };
    if !matches!(field(ebml, 0x4282)?, b"matroska" | b"webm") {
        return None;
    }
    while header(bytes)?.id == 0xec {
        take(&mut bytes)?;
    }
    let segment = header(bytes)?;
    if segment.id != 0x18538067 {
        return None;
    }
    bytes = bytes.get(segment.len..)?;
    let start = (length - bytes.len()) as u64;
    let size = size.checked_sub(start)?;
    let len = segment.size.unwrap_or(size);
    if len > size {
        return None;
    }
    bytes = &bytes[..len.min(bytes.len() as u64) as usize];
    let mut numbers = Vec::new();
    let mut tracks = Vec::new();
    let mut scale = 1_000_000;
    let mut cues = None;
    let mut offset = start;
    while let Some(h) = header(bytes) {
        match h.id {
            CLUSTER => break,
            CUES => {
                cues = Some(offset);
                if !tracks.is_empty() {
                    break;
                }
            }
            _ => {}
        }
        let Some((id, mut body)) = take(&mut bytes) else {
            break;
        };
        offset += (h.len + body.len()) as u64;
        match id {
            0x114d9b74 => {
                if let Some(at) = seek(body) {
                    cues = start.checked_add(at);
                }
            }
            0x1549a966 => {
                if let Some(n) = field(body, 0x2ad7b1) {
                    scale = unsigned(n, 1_000_000)?;
                }
            }
            0x1654ae6b => {
                while !body.is_empty() {
                    let (0xae, entry) = take(&mut body)? else {
                        continue;
                    };
                    // An unreadable track cannot supply marks, but its
                    // number can still make a different match ambiguous.
                    let mut fields = entry;
                    let mut number = None;
                    while let Some((id, n)) = take(&mut fields) {
                        if id == 0xd7 {
                            if number.is_some() {
                                return None;
                            }
                            number = Some(uint(n));
                        }
                    }
                    let number = number.flatten();
                    if numbers.len() == 100 || number.is_some() && numbers.contains(&number) {
                        return None;
                    }
                    numbers.push(number);
                    tracks.extend(number.and_then(|number| track(number, entry)));
                }
            }
            _ => {}
        }
    }
    if tracks.is_empty() || scale == 0 {
        return None;
    }
    Some(Head {
        tracks,
        start,
        end: start + len,
        scale,
        cues,
    })
}

pub(crate) async fn head(file: &impl Available) -> Option<Head> {
    // A partly loaded film can already have a complete Tracks element.
    let mut bytes = Vec::new();
    let end = file.size().min(HEAD as u64) as usize;
    while bytes.len() < end {
        let len = (end - bytes.len()).min(bytes.len().max(16 << 10));
        let Some(part) = file.read_at(bytes.len() as u64, len as u32).await else {
            break;
        };
        if part.len() != len {
            return None;
        }
        bytes.extend_from_slice(&part);
        if bytes.len() == len && !bytes.starts_with(&0x1a45dfa3_u32.to_be_bytes()) {
            return None;
        }
        if let Some(head) = parse(&bytes, file.size())
            && head.cues.is_some()
        {
            return Some(head);
        }
    }
    parse(&bytes, file.size())
}
