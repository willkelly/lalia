//! Plaintext history inside a segment seal. A codec byte (0 raw, 1 zstd)
//! and big-endian u32 plaintext length precede the bytes or one zstd frame.

use super::MAX_SEGMENT;
use std::io;
use zeroize::Zeroizing;
use zstd::zstd_safe::{self, FrameHeaderStatus, FrameType};

const RAW: u8 = 0;
const ZSTD: u8 = 1;
const HEADER: usize = 5;

/// Maximum input to the seal, including the history header.
pub const MAX_FRAME: usize = HEADER + MAX_SEGMENT;

/// Pack at most [`MAX_SEGMENT`] bytes of history before sealing.
pub fn encode(plain: &[u8]) -> io::Result<Vec<u8>> {
    if plain.len() > MAX_SEGMENT {
        return Err(io::Error::other("archive plaintext too large"));
    }
    let length = u32::try_from(plain.len()).map_err(io::Error::other)?;
    let compressed = Zeroizing::new(zstd::bulk::compress(plain, 3)?);
    let (codec, payload) = if plain.len() < compressed.len() {
        (RAW, plain)
    } else {
        (ZSTD, compressed.as_slice())
    };
    let mut frame = Vec::with_capacity(HEADER + payload.len());
    frame.push(codec);
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(payload);
    Ok(frame)
}

/// Unpack exactly one authenticated history frame after opening its seal.
pub fn decode(frame: &[u8]) -> io::Result<Vec<u8>> {
    decode_bounded(frame, MAX_SEGMENT)
}

/// A smaller embedded record can impose a tighter expansion and window
/// budget than the full history segment. Check it before allocating.
pub fn decode_bounded(frame: &[u8], limit: usize) -> io::Result<Vec<u8>> {
    let limit = limit.min(MAX_SEGMENT);
    let (&[codec, size @ ..], payload) = frame
        .split_first_chunk::<HEADER>()
        .ok_or_else(|| io::Error::other("truncated history header"))?;
    let length = usize::try_from(u32::from_be_bytes(size)).map_err(io::Error::other)?;
    if length > limit || frame.len() > MAX_FRAME {
        return Err(io::Error::other("history frame too large"));
    }
    match codec {
        RAW if payload.len() == length => Ok(payload.to_vec()),
        RAW => Err(io::Error::other("wrong raw history length")),
        ZSTD => decompress(payload, length, limit),
        _ => Err(io::Error::other("unknown history codec")),
    }
}

pub(crate) fn decompress(payload: &[u8], length: usize, limit: usize) -> io::Result<Vec<u8>> {
    // Bulk decoding can accept multiple frames and uses the destination
    // as its window. Check both framing and window before allocating it.
    let Ok(FrameHeaderStatus::Complete(header)) = zstd_safe::get_frame_header(payload) else {
        return Err(io::Error::other("invalid zstd history header"));
    };
    if length > limit
        || header.frameType != FrameType::ZSTD_frame
        || header.dictID != 0
        || usize::try_from(header.windowSize).map_err(io::Error::other)? > limit
        || zstd_safe::find_frame_compressed_size(payload) != Ok(payload.len())
    {
        return Err(io::Error::other("invalid zstd history frame"));
    }
    let plain = zstd::bulk::decompress(payload, length)?;
    if plain.len() != length {
        return Err(io::Error::other("wrong zstd history length"));
    }
    Ok(plain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    #[test]
    fn an_embedded_frame_cannot_expand_past_its_own_budget() {
        for data in [vec![1, 2, 3], vec![7; 256 * 1024]] {
            let encoded = encode(&data).unwrap();
            assert!(decode_bounded(&encoded, data.len() - 1).is_err());
            assert_eq!(decode_bounded(&encoded, data.len()).unwrap(), data);
        }
    }

    #[hegel::test]
    fn arbitrary_and_repeated_bytes_round_trip_without_expansion(tc: TestCase) {
        let bytes = tc.draw(gs::binary().max_size(1024));
        let repeats = tc.draw(gs::integers::<usize>().min_value(1).max_value(64));
        let plain = bytes.repeat(repeats);
        let mut frame = encode(&plain).unwrap();
        assert!(frame.len() <= HEADER + plain.len());
        assert_eq!(decode(&frame).unwrap(), plain);
        let cut = tc.draw(gs::integers::<usize>().max_value(frame.len() - 1));
        assert!(decode(&frame[..cut]).is_err());
        frame.push(0);
        assert!(decode(&frame).is_err());
    }

    #[test]
    fn raw_framing_and_unknown_codecs() {
        assert_eq!(encode(b"").unwrap(), [0; 5]);
        assert_eq!(encode(b"abc").unwrap(), b"\0\0\0\0\x03abc");
        assert!(decode(b"\x02\0\0\0\x03abc").is_err());
        assert!(decode(b"\0\0\0\0\x02abc").is_err());
        assert!(decode(b"\0\0\0\0\x04abc").is_err());
    }

    #[test]
    fn full_size_compressible_and_incompressible_history() {
        let mut plain = vec![0; MAX_SEGMENT];
        let compressed = encode(&plain).unwrap();
        assert_eq!(compressed[0], ZSTD);
        assert!(compressed.len() < plain.len());
        assert_eq!(decode(&compressed).unwrap(), plain);

        blake3::Hasher::new().finalize_xof().fill(&mut plain);
        let raw = encode(&plain).unwrap();
        assert_eq!(raw[0], RAW);
        assert_eq!(raw.len(), MAX_FRAME);
        assert_eq!(decode(&raw).unwrap(), plain);
    }

    #[test]
    fn reject_oversize_history_even_when_compressed_to_a_small_frame() {
        let plain = vec![0; MAX_SEGMENT + 1];
        assert!(encode(&plain).is_err());
        let payload = zstd::bulk::compress(&plain, 3).unwrap();
        for length in [MAX_SEGMENT, MAX_SEGMENT + 1] {
            let size = u32::try_from(length).unwrap().to_be_bytes();
            assert!(decode(&[&[ZSTD][..], &size, &payload].concat()).is_err());
        }
    }

    // zstd CLI 1.5.7 -3 -c, b"history\n" repeated 32 times on stdin.
    // Includes a checksum but no content size, so the outer bound matters.
    const STREAM: &[u8] =
        b"\x28\xb5\x2f\xfd\x04\x58\x7d\0\0\x40history\n\x01\0\xf5\x51\x85\x0b\xac\x2a\x30\x83";
    const PREFIX: &[u8] = b"\x01\0\0\x01\0";

    #[test]
    fn enforce_output_size_window_and_checksum_on_streaming_input() {
        let mut frame = [PREFIX, STREAM].concat();
        assert_eq!(decode(&frame).unwrap(), b"history\n".repeat(32));
        assert!(decode(&[&b"\x01\0\0\0\xff"[..], STREAM].concat()).is_err());
        assert!(decode(&[&b"\x01\0\0\x01\x01"[..], STREAM].concat()).is_err());
        frame[HEADER + 5] = 0x68; // 8 MiB window, otherwise valid.
        assert!(decode(&frame).is_err());
        frame[HEADER + 5] = 0x58;
        *frame.last_mut().unwrap() ^= 1;
        assert!(decode(&frame).is_err());
    }

    #[test]
    fn reject_extra_and_skippable_frames_even_with_matching_output_size() {
        let skip = b"\x50\x2a\x4d\x18\0\0\0\0";
        assert!(decode(&[&b"\x01\0\0\0\0"[..], skip].concat()).is_err());
        assert!(decode(&[PREFIX, skip, STREAM].concat()).is_err());
        assert!(decode(&[PREFIX, STREAM, skip].concat()).is_err());
        assert!(decode(&[&b"\x01\0\0\x02\0"[..], STREAM, STREAM].concat()).is_err());
    }
}
