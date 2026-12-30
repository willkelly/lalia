//! A VobSub index and a separately chosen MPEG program stream. Addresses
//! in the index refer only to the supplied bytes.
use std::sync::Arc;

use bytes::Bytes;

use super::{Error, text};

pub(crate) const SUB: usize = 100_000_000;

#[derive(Debug)]
pub(crate) struct Index {
    header: String,
    streams: Vec<Stream>,
}

#[derive(Debug)]
struct Stream {
    id: u8,
    language: String,
    entries: Vec<Entry>,
}

#[derive(Debug)]
struct Entry {
    time: u64,
    position: usize,
    end: usize,
}

pub struct Dvd {
    index: Arc<Index>,
    bytes: Bytes,
}

pub struct Picture<'a> {
    pub header: &'a str,
    pub start_ns: u64,
    pub next_ns: u64,
    pub packet: Vec<u8>,
}

fn clock(value: &str) -> Option<i64> {
    let (hms, ms) = value.rsplit_once(':')?;
    if ms.len() != 3 || hms.matches(':').count() != 2 {
        return None;
    }
    i64::try_from(text::time(&format!("{hms}.{ms}"))?).ok()
}

fn stream(value: &str) -> Option<Stream> {
    let (language, index) = value.split_once(',')?;
    let id = index.trim().strip_prefix("index:")?.trim().parse().ok()?;
    if id >= 32 {
        return None;
    }
    let language = language.trim();
    let language = if language.len() <= 35
        && language
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        language.to_owned()
    } else {
        String::new()
    };
    Some(Stream {
        id,
        language,
        entries: Vec::new(),
    })
}

impl Index {
    pub(crate) fn read(bytes: &[u8], size: usize) -> Result<Self, Error> {
        if size > SUB {
            return Err(Error::TooLarge);
        }
        let data = text::decode(bytes)?;
        if data.contains('\0') {
            return Err(Error::Unreadable);
        }
        let mut streams = Vec::<Stream>::new();
        let mut header = String::new();
        let (mut sized, mut palette) = (false, false);
        let mut count = 0;
        let mut delay = 0i64;
        for line in data.split(['\r', '\n']).map(str::trim) {
            let Some((field, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match field {
                "size" | "palette" => {
                    let seen = if field == "size" {
                        &mut sized
                    } else {
                        &mut palette
                    };
                    if *seen || value.is_empty() {
                        return Err(Error::Unreadable);
                    }
                    *seen = true;
                    if header.len() + line.len() + 1 > 64 << 10 {
                        return Err(Error::TooLarge);
                    }
                    header.push_str(line);
                    header.push('\n');
                }
                "id" => {
                    let next = stream(value).ok_or(Error::Unreadable)?;
                    if streams.iter().any(|s| s.id == next.id) {
                        return Err(Error::Unreadable);
                    }
                    streams.push(next);
                    delay = 0;
                }
                "delay" => {
                    let delta = clock(value.strip_prefix(['+', '-']).unwrap_or(value))
                        .ok_or(Error::Unreadable)?;
                    let delta = if value.starts_with('-') {
                        -delta
                    } else {
                        delta
                    };
                    delay = delay.checked_add(delta).ok_or(Error::Unreadable)?;
                }
                "timestamp" => {
                    count += 1;
                    if count > text::COUNT {
                        return Err(Error::TooLarge);
                    }
                    let stream = streams.last_mut().ok_or(Error::Unreadable)?;
                    let (time, address) = value.split_once(',').ok_or(Error::Unreadable)?;
                    let time = clock(time.trim())
                        .and_then(|t| t.checked_add(delay))
                        .ok_or(Error::Unreadable)?;
                    let position = address
                        .trim()
                        .strip_prefix("filepos:")
                        .and_then(|p| usize::from_str_radix(p.trim(), 16).ok())
                        .filter(|&p| p < size)
                        .unwrap_or(size);
                    stream.entries.push(Entry {
                        time: u64::try_from(time).unwrap_or(0),
                        position,
                        end: size,
                    });
                }
                _ => {}
            }
        }
        streams.retain(|s| !s.entries.is_empty());
        if !sized || !palette || streams.is_empty() {
            return Err(Error::Unreadable);
        }
        for s in &mut streams {
            // Even an out-of-time-order next packet in the same stream
            // bounds assembly. A different stream can be interleaved.
            let mut places: Vec<_> = s.entries.iter_mut().collect();
            places.sort_unstable_by_key(|e| e.position);
            let mut next = size;
            let mut last = size;
            for entry in places.into_iter().rev() {
                if entry.position != last {
                    next = last;
                    last = entry.position;
                }
                entry.end = next;
            }
            s.entries.sort_by_key(|e| e.time);
        }
        Ok(Self { header, streams })
    }

    pub(crate) fn streams(&self) -> impl Iterator<Item = (u8, &str)> {
        self.streams.iter().map(|s| (s.id, s.language.as_str()))
    }

    pub(crate) fn pair(self: Arc<Self>, bytes: Bytes) -> Dvd {
        Dvd { index: self, bytes }
    }
}

impl Dvd {
    /// Empty before the first picture and over a damaged packet. In either
    /// case the next timestamp is the next time the player has to ask.
    pub fn at(&self, id: u8, place: u64) -> Option<Picture<'_>> {
        let entries = &self.index.streams.iter().find(|s| s.id == id)?.entries;
        let n = entries.partition_point(|e| e.time <= place);
        let previous = entries[..n].last();
        let packet = previous
            .and_then(|e| self.bytes.get(e.position..e.end))
            .and_then(|data| assemble(data, id))
            .unwrap_or_default();
        Some(Picture {
            header: &self.index.header,
            start_ns: previous.map_or(0, |e| e.time),
            next_ns: entries.get(n).map_or(u64::MAX, |e| e.time),
            packet,
        })
    }
}

// Walk only whole packs and length-delimited PES packets. Never search
// inside compressed data for a start code. No SPU exceeds a 16-bit length.
fn assemble(mut data: &[u8], id: u8) -> Option<Vec<u8>> {
    let mut packet = Vec::new();
    while !data.is_empty() {
        data = data.strip_prefix(&[0, 0, 1])?;
        let (&kind, rest) = data.split_first()?;
        if kind == 0xba {
            let skip = match rest.first()? >> 6 {
                1 => 10 + usize::from(rest.get(9)? & 7),
                0 => 8,
                _ => return None,
            };
            data = rest.get(skip..)?;
            continue;
        }
        let len = usize::from(u16::from_be_bytes(rest.get(..2)?.try_into().ok()?));
        let (body, tail) = rest[2..].split_at_checked(len)?;
        data = tail;
        if kind != 0xbd {
            continue;
        }
        if body.first()? & 0xc0 != 0x80 {
            return None;
        }
        let payload = body.get(3 + usize::from(*body.get(2)?)..)?;
        let (&stream, bytes) = payload.split_first()?;
        if stream != 0x20 + id {
            continue;
        }
        // A new presentation time starts a new picture, never the
        // continuation of a damaged one.
        if !packet.is_empty() && body[1] & 0x80 != 0 {
            return None;
        }
        packet.extend_from_slice(bytes);
        if let Some(&[hi, lo]) = packet.first_chunk::<2>() {
            let len = usize::from(u16::from_be_bytes([hi, lo]));
            if len < 10 {
                return None;
            }
            if packet.len() >= len {
                packet.truncate(len);
                return Some(packet);
            }
        }
    }
    None
}
