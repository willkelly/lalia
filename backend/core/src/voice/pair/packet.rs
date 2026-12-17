//! One mono Opus packet per unreliable datagram. No decoder or allocation
//! on the receive path. A little reordering is useful, replay is not.

use super::SendError;
use std::time::Duration;

pub const MAX_DATAGRAM: usize = 1200;
const PERIOD: Duration = Duration::from_millis(20);
const BURST: Duration = Duration::from_millis(160);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub sequence: u32,
    pub opus: &'a [u8],
}

impl Frame<'_> {
    pub fn position(&self) -> u64 {
        u64::from(self.sequence) * 960
    }
}

// RFC 6716 §3.1–3.2. The negotiated encoder uses CBR, including padded
// code-3 packets. Reject stereo, empty frames and other packet durations
// before touching a decoder. Count time in 2.5 ms units.
fn valid(opus: &[u8]) -> bool {
    let Some((&toc, mut body)) = opus.split_first() else {
        return false;
    };
    if toc & 4 != 0 {
        return false;
    }
    let config = toc >> 3;
    let duration = match config {
        0..12 => [4, 8, 16, 24][usize::from(config % 4)],
        12..16 => [4, 8][usize::from(config % 2)],
        _ => 1 << (config % 4),
    };
    let count = match toc & 3 {
        0 => 1,
        1 => 2,
        2 => return false,
        _ => {
            let Some((&flags, data)) = body.split_first() else {
                return false;
            };
            if flags & 128 != 0 {
                return false;
            }
            body = data;
            if flags & 64 != 0 {
                loop {
                    let Some((&n, data)) = body.split_first() else {
                        return false;
                    };
                    let Some(len) = data.len().checked_sub(usize::from(n.min(254))) else {
                        return false;
                    };
                    body = &data[..len];
                    if n != 255 {
                        break;
                    }
                }
            }
            usize::from(flags & 63)
        }
    };
    count * duration == 8 && !body.is_empty() && body.len().is_multiple_of(count)
}

// QUIC varints, always shortest on this wire. The top two bits encode
// log2(length); all allocated indices fit in 62 bits.
fn width(index: u64) -> usize {
    match index {
        0..64 => 1,
        64..16384 => 2,
        16384..1073741824 => 4,
        _ => 8,
    }
}

fn header(index: u64, sequence: u32, length: usize) -> Vec<u8> {
    let n = width(index);
    let mut out = Vec::with_capacity(n + 4 + length);
    out.extend_from_slice(&index.to_be_bytes()[8 - n..]);
    out[0] |= match n {
        1 => 0,
        2 => 0x40,
        4 => 0x80,
        _ => 0xc0,
    };
    out.extend(sequence.to_be_bytes());
    out
}

fn parse(index: u64, data: &[u8]) -> Option<Frame<'_>> {
    let n = 1 << (data.first()? >> 6);
    if n != width(index) || data.len() > MAX_DATAGRAM {
        return None;
    }
    let (encoded, rest) = data.split_at_checked(n)?;
    let mut bytes = [0; 8];
    bytes[8 - n..].copy_from_slice(encoded);
    bytes[8 - n] &= 0x3f;
    if u64::from_be_bytes(bytes) != index {
        return None;
    }
    let (seq, opus) = rest.split_first_chunk()?;
    valid(opus).then_some(Frame {
        sequence: u32::from_be_bytes(*seq),
        opus,
    })
}

#[derive(Default)]
struct Pace(Duration);

impl Pace {
    fn accept(&mut self, now: Duration) -> bool {
        let next = self.0.max(now).saturating_add(PERIOD);
        if next > now.saturating_add(BURST) {
            return false;
        }
        self.0 = next;
        true
    }
}

#[derive(Default)]
pub(super) struct Traffic {
    sent: Option<u32>,
    highest: u32,
    received: u64,
    outgoing: Pace,
    incoming: Pace,
}

impl Traffic {
    pub(super) fn send(
        &mut self,
        index: u64,
        path_limit: usize,
        frame: Frame<'_>,
        now: Duration,
    ) -> Result<Vec<u8>, SendError> {
        if frame.sequence == u32::MAX {
            return Err(SendError::Rebind);
        }
        if self.sent.is_some_and(|last| frame.sequence <= last)
            || frame.opus.len()
                > MAX_DATAGRAM
                    .min(path_limit)
                    .saturating_sub(width(index) + 4)
            || !valid(frame.opus)
            || !self.outgoing.accept(now)
        {
            return Err(SendError::Drop);
        }
        self.sent = Some(frame.sequence);
        let mut out = header(index, frame.sequence, frame.opus.len());
        out.extend_from_slice(frame.opus);
        Ok(out)
    }

    pub(super) fn receive<'a>(
        &mut self,
        index: u64,
        data: &'a [u8],
        now: Duration,
    ) -> Option<Frame<'a>> {
        let frame = parse(index, data)?;
        let highest = self.highest.max(frame.sequence);
        let recent = self
            .received
            .checked_shl(highest - self.highest)
            .unwrap_or(0);
        let bit = 1u64.checked_shl(highest - frame.sequence)?;
        if recent & bit != 0 || !self.incoming.accept(now) {
            return None;
        }
        self.highest = highest;
        self.received = recent | bit;
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use std::collections::BTreeSet;

    #[test]
    fn only_twenty_milliseconds_of_mono_cbr_audio() {
        for opus in [
            &[0xf8, 0xff, 0xfe][..],
            &[0x08, 1],
            &[0x68, 1],
            &[0xf1, 1, 2],
            &[0xfb, 65, 1, 7, 0],
            &[0xe3, 8, 1, 2, 3, 4, 5, 6, 7, 8],
        ] {
            assert!(valid(opus), "{opus:?}");
        }
        for opus in [
            &[][..],
            &[0xf8],
            &[0xfc, 1],
            &[0xf0, 1],
            &[0x10, 1],
            &[0xf1, 1],
            &[0xfa, 1],
            &[0xfb, 0],
            &[0xfb, 65, 2, 1, 2],
            &[0xfb, 65, 255],
            &[0xf3, 2, 1, 2, 3],
            &[0xfb, 129, 1],
        ] {
            assert!(!valid(opus), "{opus:?}");
        }
    }

    #[test]
    fn index_boundaries_mtu_and_sequence_exhaustion() {
        assert_eq!(parse(1, &[0x40, 1, 0, 0, 0, 1, 0xf8, 1]), None);
        for (index, size) in [
            (1, 1),
            (63, 1),
            (64, 2),
            (16383, 2),
            (16384, 4),
            ((1 << 30) - 1, 4),
            (1 << 30, 8),
            (super::super::MAX_INDEX, 8),
        ] {
            let mut tx = Traffic::default();
            let opus = vec![0xf8; MAX_DATAGRAM - size - 4];
            let frame = Frame {
                sequence: u32::MAX - 1,
                opus: &opus,
            };
            let now = Duration::ZERO;
            for limit in [0, size + 3, MAX_DATAGRAM - 1] {
                assert_eq!(tx.send(index, limit, frame, now), Err(SendError::Drop));
            }
            let mut packet = tx.send(index, MAX_DATAGRAM, frame, now).unwrap();
            assert_eq!(packet.len(), MAX_DATAGRAM);
            assert_eq!(parse(index, &packet), Some(frame));
            assert_eq!(parse(index - 1, &packet), None);
            packet.push(0);
            assert_eq!(parse(index, &packet), None);
            assert_eq!(
                tx.send(
                    index,
                    MAX_DATAGRAM,
                    Frame {
                        sequence: u32::MAX,
                        ..frame
                    },
                    now
                ),
                Err(SendError::Rebind)
            );
        }
    }

    #[hegel::test]
    fn reordered_datagrams_match_a_bounded_set_and_token_bucket(tc: TestCase) {
        let mut rx = Traffic::default();
        let mut used = BTreeSet::new();
        let mut now = 0;
        let mut credit = 160;
        for sequence in tc.draw(
            gs::vecs(gs::integers::<u32>().max_value(160))
                .min_size(12)
                .max_size(128),
        ) {
            let elapsed = tc.draw(gs::integers::<u64>().max_value(23));
            now += elapsed;
            credit = (credit + elapsed).min(160);
            let mut packet = header(42, sequence, 3);
            packet.extend([0xf8, 0xff, 0xfe]);
            let expected = credit >= 20
                && !used.contains(&sequence)
                && used.last().is_none_or(|&last| last < sequence + 64);
            let time = Duration::from_millis(now);
            assert!(rx.receive(41, &packet, time).is_none());
            assert_eq!(rx.receive(42, &packet, time).is_some(), expected);
            if expected {
                credit -= 20;
                used.insert(sequence);
                assert!(rx.receive(42, &packet, time).is_none());
            }
        }
    }
}
