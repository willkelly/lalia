//! Only follow the Cues of the chosen track. Positions in SeekHead and
//! CueClusterPosition count from the start of the Segment data. A
//! CueRelativePosition counts from the start of the Cluster data.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::ebml::{header, take, uint, vint};
use super::{Available, CLUSTER, CUES, Head, Kind, Line, PICTURE, TEXT, Track, field};

const CUE_BYTES: u64 = 16 << 20;
const CLUSTER_BYTES: u64 = 32 << 20;
const OVERLAPS: usize = 256;
const PGS_PACKETS: usize = 16;
const PICTURE_PACKETS: usize = 512;
const PICTURE_BYTES: usize = 16 << 20;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Cue {
    time: u64,
    cluster: u64,
    relative: Option<u64>,
    duration: Option<u64>,
}

#[derive(Default)]
struct Entries {
    current: BTreeSet<Cue>,
    following: BTreeSet<Cue>,
}

impl Entries {
    // Spend one budget on both halves. Latest overlaps first as before;
    // only then take the nearest lines which the demuxer might skip.
    fn next_text(&mut self) -> Option<(Cue, BTreeMap<u64, Cue>)> {
        let (cue, rest) = if let Some(cue) = self.current.pop_last() {
            (cue, &mut self.current)
        } else {
            (self.following.pop_first()?, &mut self.following)
        };
        let mut wanted = BTreeMap::from([(cue.time, cue)]);
        if cue.relative.is_none() {
            rest.retain(|other| {
                if other.cluster != cue.cluster || other.relative.is_some() {
                    return true;
                }
                wanted.entry(other.time).or_insert(*other);
                false
            });
        }
        Some((cue, wanted))
    }
}

fn entries(mut cues: &[u8], number: u64, kind: Kind, now: u64, through: u64) -> Option<Entries> {
    let limit = match kind {
        Kind::Text => OVERLAPS,
        Kind::Pgs => PGS_PACKETS,
        Kind::VobSub => 1,
    };
    let mut found = Entries::default();
    let mut last = None;
    while !cues.is_empty() {
        let (0xbb, mut point) = take(&mut cues)? else {
            continue;
        };
        let time = uint(field(point, 0xb3)?)?;
        if time > through {
            continue;
        }
        let group = if time <= now {
            &mut found.current
        } else {
            &mut found.following
        };
        while !point.is_empty() {
            let (0xb7, position) = take(&mut point)? else {
                continue;
            };
            if uint(field(position, 0xf7)?)? != number {
                continue;
            }
            let mut cue = Cue {
                time,
                cluster: uint(field(position, 0xf1)?)?,
                relative: field(position, 0xf0).and_then(uint),
                duration: field(position, 0xb2).and_then(uint),
            };
            if kind != Kind::Text {
                // A palette change can still need an earlier object.
                // Two references to one packet count once, whatever
                // duration the index gives them.
                cue.duration = None;
                // A cue without a position already asks for every packet
                // at that time in the cluster, including positioned ones.
                if cue.relative.is_none() {
                    group.retain(|c| c.time != time || c.cluster != cue.cluster);
                } else if group.contains(&Cue {
                    relative: None,
                    ..cue
                }) {
                    continue;
                }
                group.insert(cue);
            } else if let Some(duration) = cue.duration {
                if duration > now.saturating_sub(time) {
                    group.insert(cue);
                }
            } else if time > now {
                group.insert(cue);
            } else if last.is_none_or(|previous| previous < cue) {
                last = Some(cue);
            }
            if time > now {
                let count = if kind == Kind::Text {
                    OVERLAPS
                } else {
                    // Keep the time of the first packet beyond the budget.
                    PICTURE_PACKETS + 1
                };
                if group.len() > count {
                    group.pop_last();
                }
            } else if group.len() > limit {
                group.pop_first();
            }
        }
    }
    found.current.extend(last);
    if found.current.len() > limit {
        found.current.pop_first();
    }
    Some(found)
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
    data: &'a [u8],
}

fn block(id: u64, body: &[u8], number: u64, time: u64) -> Option<Block<'_>> {
    let (bytes, duration) = match id {
        0xa0 => (field(body, 0xa1)?, field(body, 0x9b).and_then(uint)),
        0xa3 => (body, None),
        _ => return None,
    };
    let (track, n) = vint(bytes)?;
    let (stamp, data) = bytes.get(n..)?.split_first_chunk::<3>()?;
    let delta = i16::from_be_bytes([stamp[0], stamp[1]]);
    // Each lace would need its own time and length.
    if number != track || stamp[2] & 6 != 0 {
        return None;
    }
    Some(Block {
        time: time.checked_add_signed(i64::from(delta))?,
        duration,
        data,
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

    async fn blocks(&mut self, cue: Cue, limit: usize) -> Option<(u64, Vec<u8>)> {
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
            if !matches!(h.id, 0xa0 | 0xa3) || h.size? > (limit * 2) as u64 {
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
        if duration_ns.is_some_and(|ns| ns <= self.place.saturating_sub(start_ns)) {
            return None;
        }
        Some(Line {
            start_ns,
            duration_ns,
            bytes: self.track.packing.as_ref()?.unpack(block.data, TEXT)?,
        })
    }

    async fn lines(&mut self, mut entries: Entries) -> Vec<Line> {
        let mut lines = Vec::new();
        // Count malformed compressed blocks against the same work limit.
        let mut left = OVERLAPS;
        'cues: while let Some((cue, wanted)) = entries.next_text() {
            let Some((time, bytes)) = self.blocks(cue, TEXT).await else {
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

    // Work backwards so a missing older cluster does not hide a later
    // acquisition point. Never join the two sides of a missing packet.
    async fn pictures(&mut self, mut current: BTreeSet<Cue>, kind: Kind) -> Option<Vec<Line>> {
        let packing = self.track.packing.as_ref()?;
        let mut lines = Vec::new();
        let mut left = PICTURE_BYTES;
        while let Some(cue) = current.pop_last() {
            let (time, bytes) = self.blocks(cue, PICTURE).await?;
            let mut wanted = BTreeMap::from([(cue.time, VecDeque::new())]);
            if cue.relative.is_none() {
                while let Some(next) = current.last()
                    && next.cluster == cue.cluster
                    && next.relative.is_none()
                {
                    wanted.entry(next.time).or_default();
                    current.pop_last();
                }
            }
            // A single cue can cover several segments at the same time.
            // Keep their file order even when the timestamps are equal.
            let mut rest = bytes.as_slice();
            while !rest.is_empty() {
                let (id, body) = take(&mut rest)?;
                if let Some(b) = block(id, body, self.track.number, time)
                    && let Some(packets) = wanted.get_mut(&b.time)
                {
                    if kind == Kind::VobSub || packets.len() == PGS_PACKETS {
                        packets.pop_front();
                    }
                    packets.push_back(b.data);
                }
            }
            for (time, packets) in wanted.into_iter().rev() {
                if packets.is_empty() {
                    return None;
                }
                for data in packets.into_iter().rev() {
                    if lines.len() == PGS_PACKETS {
                        return None;
                    }
                    let bytes = packing.unpack(data, PICTURE.min(left))?;
                    left -= bytes.len();
                    let start = kind == Kind::VobSub || starts_epoch(&bytes);
                    lines.push(Line {
                        start_ns: time.checked_mul(self.head.scale)?,
                        duration_ns: None,
                        bytes,
                    });
                    if start {
                        lines.reverse();
                        if kind == Kind::Pgs && complete_prefix(&lines) != lines.len() {
                            return None;
                        }
                        return Some(lines);
                    }
                }
            }
        }
        None
    }

    // Once replay is settled, feed the decoder in the same order as the
    // demuxer. A missing packet ends this prefix, even if later bytes exist.
    // Return the time (in ticks) of the first missing packet on failure.
    async fn following(&mut self, cues: BTreeSet<Cue>, lines: &mut Vec<Line>) -> Result<(), u64> {
        let mut left = PICTURE_BYTES - lines.iter().map(|l| l.bytes.len()).sum::<usize>();
        let mut ordered = Vec::from_iter(cues);
        ordered.sort_by_key(|c| (c.cluster, c.relative, c.time));
        let mut cues = ordered.into_iter().peekable();
        while let Some(cue) = cues.next() {
            // A cluster reference can cover several packets or times.
            let mut wanted = BTreeSet::from([(cue.time, cue.relative)]);
            if cue.relative.is_none() {
                // Mixed references: visit the whole cluster once, with
                // positioned packets in their original places.
                while let Some(next) = cues.next_if(|c| c.cluster == cue.cluster) {
                    wanted.insert((next.time, next.relative));
                }
            }
            let first = wanted.first().map_or(cue.time, |w| w.0);
            if lines.len() == PICTURE_PACKETS || left == 0 {
                return Err(first);
            }
            let (time, bytes) = self.blocks(cue, PICTURE).await.ok_or(first)?;
            let mut rest = bytes.as_slice();
            let mut unpositioned = None;
            while !rest.is_empty() {
                let relative = cue.relative.unwrap_or((bytes.len() - rest.len()) as u64);
                let (id, body) = take(&mut rest).ok_or_else(|| {
                    wanted
                        .first()
                        .map_or(unpositioned.unwrap_or(cue.time), |w| w.0)
                })?;
                let Some(b) = block(id, body, self.track.number, time) else {
                    continue;
                };
                if wanted.remove(&(b.time, None)) {
                    unpositioned = Some(b.time);
                } else if unpositioned != Some(b.time) && !wanted.remove(&(b.time, Some(relative)))
                {
                    continue;
                }
                if let Some(&(t, pos)) = wanted.first()
                    && (t < b.time || pos.is_some_and(|p| p < relative))
                {
                    return Err(t);
                }
                if lines.len() == PICTURE_PACKETS {
                    return Err(b.time);
                }
                let bytes = self
                    .track
                    .packing
                    .as_ref()
                    .and_then(|packing| packing.unpack(b.data, PICTURE.min(left)))
                    .filter(|bytes| !bytes.is_empty())
                    .ok_or(b.time)?;
                left -= bytes.len();
                lines.push(Line {
                    // Only times from cues at or before `through` get here.
                    start_ns: b.time * self.head.scale,
                    duration_ns: None,
                    bytes,
                });
            }
            if let Some(&(time, _)) = wanted.first() {
                return Err(time);
            }
        }
        Ok(())
    }
}

// In Matroska a PGS segment starts with its type and big-endian
// length. The eighth byte of a presentation segment is its state.
fn starts_epoch(data: &[u8]) -> bool {
    data.first() == Some(&0x16) && matches!(data.get(10), Some(0x80 | 0x40))
}

// Check the display set boundaries here. The decoder checks the
// contents (including object references) before drawing anything.
fn complete_prefix(lines: &[Line]) -> usize {
    let mut open = false;
    let mut count = 0;
    for (i, line) in lines.iter().enumerate() {
        let mut rest = line.bytes.as_slice();
        if rest.is_empty() {
            return count;
        }
        while !rest.is_empty() {
            let Some((&[kind, hi, lo], body)) = rest.split_first_chunk::<3>() else {
                return count;
            };
            let size = usize::from(u16::from_be_bytes([hi, lo]));
            let Some(next) = body.get(size..) else {
                return count;
            };
            match kind {
                0x16 if !open && size >= 11 => open = true,
                0x14 | 0x15 | 0x17 if open => {}
                0x80 if open && size == 0 => open = false,
                _ => return count,
            }
            rest = next;
        }
        if !open {
            count = i + 1;
        }
    }
    count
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
        through: u64,
    ) -> Option<Lookup> {
        if through < place {
            return None;
        }
        let track = self
            .tracks
            .iter()
            .find(|t| t.number == track && t.packing.is_some())?;
        let kind = track.kind?;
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
        let found = entries(
            &cues,
            track.number,
            kind,
            place / self.scale,
            through / self.scale,
        )?;
        // A file with only video cues tells us nothing about a cached
        // picture. If we *did* find a picture cue but cannot reconstruct
        // the set, the player must not revive an older acquisition.
        if kind != Kind::Text && found.current.is_empty() && found.following.is_empty() {
            return None;
        }
        let mut jump = Jump {
            file,
            head: self,
            track,
            left: CLUSTER_BYTES,
            place,
        };
        Some(Lookup::Lines(match kind {
            Kind::Text => jump.lines(found).await,
            Kind::Pgs | Kind::VobSub => {
                let mut lines = jump.pictures(found.current, kind).await.unwrap_or_default();
                let replay = lines.len();
                let mut gap = jump
                    .following(found.following, &mut lines)
                    .await
                    .err()
                    .map(|time| time * self.scale);
                if kind == Kind::Pgs {
                    let keep = replay + complete_prefix(&lines[replay..]);
                    if let Some(partial) = lines.get(keep) {
                        gap = Some(partial.start_ns);
                        lines.truncate(keep);
                    }
                }
                if let Some(start_ns) = gap {
                    lines.push(Line {
                        start_ns,
                        duration_ns: None,
                        bytes: Vec::new(),
                    });
                }
                lines
            }
        }))
    }
}
