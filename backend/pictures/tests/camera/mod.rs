//! Pictures as a camera writes them, for the tests of this crate and of the
//! interface.
use std::io::Cursor;

use hegel::TestCase;
use hegel::generators as gs;
use image::{DynamicImage, ImageFormat, RgbaImage};

pub const SECRET: &[u8] = b"51.4778N 0.0015W";

pub fn below(tc: &TestCase, n: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(n - 1))
}

pub fn painted(tc: &TestCase, kind: ImageFormat) -> (RgbaImage, Vec<u8>) {
    let (width, height) = (1 + below(tc, 40) as u32, 1 + below(tc, 40) as u32);
    let seed = below(tc, 251) as u32;
    let paint = RgbaImage::from_fn(width, height, |x, y| {
        let c = |k: u32| ((x * 7 + y * 13 * k + seed) % 256) as u8;
        image::Rgba([c(1), c(2), c(3), 255])
    });
    let mut out = Vec::new();
    let picture = DynamicImage::from(paint.clone());
    let picture = if kind == ImageFormat::Jpeg {
        DynamicImage::from(picture.into_rgb8())
    } else {
        picture
    };
    picture.write_to(&mut Cursor::new(&mut out), kind).unwrap();
    (paint, out)
}

/// Exif with a place, and with a turn or without.
fn exif(turn: u8) -> Vec<u8> {
    let mut out = b"II\x2a\0\x08\0\0\0\x02\0".to_vec();
    out.extend([0x12, 1, 3, 0, 1, 0, 0, 0, turn, 0, 0, 0]);
    // The camera's name, which here is the place.
    out.extend([0x10, 1, 2, 0, SECRET.len() as u8, 0, 0, 0, 38, 0, 0, 0]);
    out.extend([0; 4]);
    out.extend(SECRET);
    out
}

pub fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0xff, marker];
    out.extend(u16::try_from(body.len() + 2).unwrap().to_be_bytes());
    out.extend(body);
    out
}

pub fn chunk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(body);
    out.extend(crc(&out[4..]).to_be_bytes());
    out
}

fn crc(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 * (crc & 1));
        }
    }
    !crc
}

pub fn riff(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = kind.to_vec();
    out.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
    out.extend(body);
    out.resize(out.len().next_multiple_of(2), 0);
    out
}

/// Put data of a camera into a plain picture, also behind its end. A GIF has
/// no Exif.
pub fn tagged(
    tc: &TestCase,
    kind: ImageFormat,
    plain: &[u8],
    size: (u32, u32),
    turn: Option<u8>,
) -> Vec<u8> {
    let exif = turn.map(exif);
    let more = below(tc, 8);
    let xmp = [b"http://ns.adobe.com/xap/1.0/\0".as_slice(), SECRET].concat();
    let mut out;
    if kind == ImageFormat::Jpeg {
        out = plain[..2].to_vec();
        if let Some(exif) = exif {
            out.extend(segment(0xe1, &[b"Exif\0\0".as_slice(), &exif].concat()));
        }
        for (bit, marker, body) in [
            (1, 0xe1, &xmp[..]),
            (2, 0xfe, SECRET),
            (4, 0xed, &[b"Photoshop 3.0\0".as_slice(), SECRET].concat()),
        ] {
            if more & bit != 0 {
                out.extend(segment(marker, body));
            }
        }
        out.extend(&plain[2..]);
    } else if kind == ImageFormat::Png {
        // After the signature and the header.
        out = plain[..33].to_vec();
        if let Some(exif) = exif {
            out.extend(chunk(b"eXIf", &exif));
        }
        for (bit, kind, body) in [
            (1, b"iTXt", &xmp[..]),
            (2, b"tEXt", &[b"Comment\0".as_slice(), SECRET].concat()),
            (4, b"prVt", SECRET),
        ] {
            if more & bit != 0 {
                out.extend(chunk(kind, body));
            }
        }
        out.extend(&plain[33..]);
    } else if kind == ImageFormat::Gif {
        // Behind the header and its colours.
        let colours = if plain[10] & 0x80 == 0 {
            0
        } else {
            3 * (2 << (plain[10] & 7))
        };
        let (head, frames) = plain.split_at(13 + colours);
        out = head.to_vec();
        let secret = [&[SECRET.len() as u8], SECRET, &[0]].concat();
        for (bit, start) in [(1, b"\x21\xff\x0bXMP DataXMP".as_slice()), (2, b"\x21\xfe")] {
            if more & bit != 0 {
                out.extend([start, &secret].concat());
            }
        }
        out.extend(frames);
    } else {
        let flags = if exif.is_some() { 8 } else { 0 } | ((more as u8 & 1) << 2) | 16;
        let mut head = vec![flags, 0, 0, 0];
        head.extend(&(size.0 - 1).to_le_bytes()[..3]);
        head.extend(&(size.1 - 1).to_le_bytes()[..3]);
        let mut body = b"WEBP".to_vec();
        body.extend(riff(b"VP8X", &head));
        body.extend(&plain[12..]);
        if let Some(exif) = exif {
            body.extend(riff(b"EXIF", &exif));
        }
        for (bit, kind) in [(1, b"XMP "), (2, b"prvt")] {
            if more & bit != 0 {
                body.extend(riff(kind, SECRET));
            }
        }
        out = riff(b"RIFF", &body);
    }
    if below(tc, 4) == 0 {
        // A phone's short film stands behind its picture.
        out.extend(SECRET);
    }
    out
}

pub fn holds(bytes: &[u8]) -> bool {
    bytes.windows(SECRET.len()).any(|w| w == SECRET)
}
