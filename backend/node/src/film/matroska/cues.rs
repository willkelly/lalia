//! Only follow the Cues of the chosen track. Positions in SeekHead and
//! CueClusterPosition count from the start of the Segment data. A
//! CueRelativePosition counts from the start of the Cluster data.
use std::collections::{BTreeMap, BTreeSet};

use super::ebml::{header, take, uint, vint};
use super::{Available, CLUSTER, CUES, Head, Line, TEXT, Track, field};

const CUE_BYTES: u64 = 16 << 20;
const CLUSTER_BYTES: u64 = 32 << 20;
const OVERLAPS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Cue {
    time: u64,
    cluster: u64,
    relative: Option<u64>,
    duration: Option<u64>,
}

fn entries(mut cues: &[u8], number: u64, now: u64) -> Option<BTreeSet<Cue>> {
    let mut current = BTreeSet::new();
    let mut last = None;
    while !cues.is_empty() {
        let (0xbb, mut point) = take(&mut cues)? else {
            continue;
        };
        let time = uint(field(point, 0xb3)?)?;
        if time > now {
            continue;
        }
        while !point.is_empty() {
            let (0xb7, position) = take(&mut point)? else {
                continue;
            };
            if uint(field(position, 0xf7)?)? != number {
                continue;
            }
            let cue = Cue {
                time,
                cluster: uint(field(position, 0xf1)?)?,
                relative: field(position, 0xf0).and_then(uint),
                duration: field(position, 0xb2).and_then(uint),
            };
            if let Some(duration) = cue.duration {
                if duration > now - time {
                    current.insert(cue);
                }
            } else if last.is_none_or(|previous| previous < cue) {
                last = Some(cue);
            }
            if current.len() > OVERLAPS {
                current.pop_first();
            }
        }
    }
    current.extend(last);
    if current.len() > OVERLAPS {
        current.pop_first();
    }
    Some(current)
}

async fn read(file: &impl Available, mut at: u64, len: u64) -> Option<Vec<u8>> {
    let end = at.checked_add(len)?;
    if end > file.size() {
        return None;
    }
    let mut bytes = Vec::new();
    while at < end {
        let n = (end - at).min(u64::from(super::super::MAX_READ)) as u32;
        let part = file.read_at(at, n).await?;
        if part.len() != n as usize {
            return None;
        }
        bytes.extend_from_slice(&part);
        at += u64::from(n);
    }
    Some(bytes)
}

/// No more than 12 bytes for any EBML header.
async fn element(
    file: &impl Available,
    at: u64,
    end: u64,
    left: &mut u64,
) -> Option<super::ebml::Header> {
    let len = end.checked_sub(at)?.min(12);
    *left = left.checked_sub(len)?;
    header(&read(file, at, len).await?)
}

struct Block<'a> {
    time: u64,
    duration: Option<u64>,
    text: &'a [u8],
}

fn block(id: u64, body: &[u8], number: u64, time: u64) -> Option<Block<'_>> {
    let (bytes, duration) = match id {
        0xa0 => (field(body, 0xa1)?, field(body, 0x9b).and_then(uint)),
        0xa3 => (body, None),
        _ => return None,
    };
    let (track, n) = vint(bytes)?;
    let (stamp, text) = bytes.get(n..)?.split_first_chunk::<3>()?;
    let delta = i16::from_be_bytes([stamp[0], stamp[1]]);
    // Each lace would need its own time and length.
    if number != track || stamp[2] & 6 != 0 {
        return None;
    }
    Some(Block {
        time: time.checked_add_signed(i64::from(delta))?,
        duration,
        text,
    })
}

struct Jump<'a, F> {
    file: &'a F,
    head: &'a Head,
    track: &'a Track,
    left: u64,
    place: u64,
}

impl<F: Available> Jump<'_, F> {
    async fn bytes(&mut self, at: u64, len: u64) -> Option<Vec<u8>> {
        self.left = self.left.checked_sub(len)?;
        read(self.file, at, len).await
    }

    async fn blocks(&mut self, cue: Cue) -> Option<(u64, Vec<u8>)> {
        let at = self.head.start.checked_add(cue.cluster)?;
        let h = element(self.file, at, self.head.end, &mut self.left).await?;
        if h.id != CLUSTER {
            return None;
        }
        let start = at + h.len as u64;
        let size = h.size.unwrap_or(self.head.end - start);
        if size > self.head.end - start {
            return None;
        }
        if let Some(relative) = cue.relative {
            let first = self.bytes(start, size.min(256)).await?;
            let time = uint(field(&first, 0xe7)?)?;
            let at = start.checked_add(relative)?;
            let h = element(self.file, at, start + size, &mut self.left).await?;
            if !matches!(h.id, 0xa0 | 0xa3) || h.size? > (TEXT * 2) as u64 {
                return None;
            }
            let len = h.len as u64 + h.size?;
            if len > size - relative {
                return None;
            }
            Some((time, self.bytes(at, len).await?))
        } else {
            let cluster = self.bytes(start, size).await?;
            Some((uint(field(&cluster, 0xe7)?)?, cluster))
        }
    }

    fn line(&self, block: Block<'_>, cue: Cue) -> Option<Line> {
        let start_ns = block.time.checked_mul(self.head.scale)?;
        let duration_ns = match block.duration.or(cue.duration) {
            Some(ticks) => Some(ticks.checked_mul(self.head.scale)?),
            None => None,
        };
        if duration_ns.is_some_and(|ns| ns <= self.place - start_ns) {
            return None;
        }
        Some(Line {
            start_ns,
            duration_ns,
            bytes: self.track.packing.as_ref()?.unpack(block.text)?,
        })
    }

    async fn lines(&mut self, mut current: BTreeSet<Cue>) -> Vec<Line> {
        let mut lines = Vec::new();
        // Count malformed compressed blocks against the same work limit.
        let mut left = OVERLAPS;
        'cues: while let Some(cue) = current.pop_last() {
            // Without relative positions, scan the cluster once for all
            // its requested times. Two signs can start at the same time.
            let mut wanted = BTreeMap::from([(cue.time, cue)]);
            if cue.relative.is_none() {
                current.retain(|other| {
                    if other.cluster != cue.cluster || other.relative.is_some() {
                        return true;
                    }
                    wanted.entry(other.time).or_insert(*other);
                    false
                });
            }
            let Some((time, bytes)) = self.blocks(cue).await else {
                continue;
            };
            let mut rest = bytes.as_slice();
            while let Some((id, body)) = take(&mut rest) {
                if let Some(block) = block(id, body, self.track.number, time)
                    && let Some(&entry) = wanted.get(&block.time)
                {
                    lines.extend(self.line(block, entry));
                    left -= 1;
                    if left == 0 {
                        break 'cues;
                    }
                }
            }
        }
        lines.sort_by_key(|line| line.start_ns);
        lines
    }
}

/// Distinguish a permanent size error from bytes that might come later.
pub(crate) enum Lookup {
    TooLarge,
    Lines(Vec<Line>),
}

impl Head {
    pub(crate) async fn lines_before(
        &self,
        file: &impl Available,
        track: u64,
        place: u64,
    ) -> Option<Lookup> {
        let track = self
            .tracks
            .iter()
            .find(|t| t.number == track && t.text && t.packing.is_some())?;
        let at = self.cues?;
        if at >= self.end {
            return Some(Lookup::TooLarge);
        }
        let mut left = CUE_BYTES;
        let h = element(file, at, self.end, &mut left).await?;
        if h.id != CUES {
            return None;
        }
        let start = at + h.len as u64;
        let Some(size) = h.size.filter(|&n| n <= left && n <= self.end - start) else {
            return Some(Lookup::TooLarge);
        };
        let cues = read(file, start, size).await?;
        let current = entries(&cues, track.number, place / self.scale)?;
        let mut jump = Jump {
            file,
            head: self,
            track,
            left: CLUSTER_BYTES,
            place,
        };
        Some(Lookup::Lines(jump.lines(current).await))
    }
}
