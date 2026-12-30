//! Place and camera data in JPEG, PNG, WebP and GIF. The parts that make the
//! picture are copied as they are, and every other part is left out, also one
//! that nobody has heard of yet. A part that is longer than it has to be is
//! cut, or the picture counts as unreadable. Rotation and colour profile stay.
use image::ImageFormat;
use image::metadata::Orientation;

use crate::{MAX_BYTES, ending, shape};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// Nothing to remove, or plain text.
    Clean,
    /// The same picture without it.
    Removed(Vec<u8>),
    /// A kind that is known to carry such data, and that we cannot clean.
    MayHold,
    /// The bytes do not say what it is.
    Unknown,
    /// A picture of a kind that we clean, but this one cannot be read.
    Unreadable,
}

pub fn without_place(bytes: &[u8]) -> Place {
    let cleaned = match image::guess_format(bytes) {
        // Only the start of such a file is ever read.
        Ok(_) if ending(bytes).is_some() && too_large(bytes) => None,
        Ok(ImageFormat::Jpeg) => jpeg(bytes),
        Ok(ImageFormat::Png) => png(bytes),
        Ok(ImageFormat::WebP) => webp(bytes),
        Ok(ImageFormat::Gif) => gif(bytes),
        _ if is_text(bytes) => return Place::Clean,
        _ if carries_a_place(bytes) => return Place::MayHold,
        _ => return Place::Unknown,
    };
    match cleaned {
        None => Place::Unreadable,
        Some(clean) if clean == bytes => Place::Clean,
        // Then it was not understood. A picture that cannot be shown before
        // has no shape to compare: cleaning may just have repaired it.
        Some(clean) if shape(bytes).is_some_and(|old| shape(&clean) != Some(old)) => {
            Place::Unreadable
        }
        Some(clean) => Place::Removed(clean),
    }
}

/// Whether this is a JPEG, PNG or WebP of which nothing is cut off: its parts
/// follow each other up to the end that it names. Nothing is decoded.
pub fn is_whole(bytes: &[u8]) -> bool {
    match image::guess_format(bytes) {
        Ok(ImageFormat::Jpeg) => jpeg(bytes),
        Ok(ImageFormat::Png) => png(bytes),
        Ok(ImageFormat::WebP) => webp(bytes),
        _ => None,
    }
    .is_some()
}

fn too_large(bytes: &[u8]) -> bool {
    u64::try_from(bytes.len()).is_ok_and(|n| n > MAX_BYTES)
}

/// Phones, cameras or recorders write a place into these by themselves, or it
/// stays in them when a photo is converted.
fn carries_a_place(bytes: &[u8]) -> bool {
    const STARTS: [&[u8]; 17] = [
        // TIFF, and the photos of most cameras.
        b"II\x2a\0",
        b"MM\0\x2a",
        b"II\x2b\0",
        b"MM\0\x2b",
        b"IIRO",
        b"IIRS",
        b"MMOR",
        b"IIU\0",
        b"II\x1a\0\0\0HEAPCCDR",
        b"FUJIFILMCCD-RAW",
        b"FOVb",
        b"\0MRM",
        // JPEG XL, JPEG 2000, Photoshop.
        b"\0\0\0\x0cJXL ",
        b"\0\0\0\x0cjP  ",
        b"8BPS",
        // Matroska and WebM, and then AVI and WAV.
        b"\x1a\x45\xdf\xa3",
        b"RIFF",
    ];
    // MP4, MOV, HEIC and their relatives. Old films begin without `ftyp`.
    const BOXES: [&[u8]; 6] = [b"ftyp", b"moov", b"mdat", b"wide", b"free", b"skip"];
    // The packets of a camcorder, with four bytes in front of each or none.
    let packets =
        |first: usize, each: usize| (0..3).all(|n| bytes.get(first + n * each) == Some(&0x47));
    STARTS.iter().any(|start| bytes.starts_with(start))
        || packets(0, 188)
        || packets(4, 192)
        || bytes.get(4..8).is_some_and(|kind| BOXES.contains(&kind))
}

/// The same by the name, for a file whose bytes do not say what it is.
pub fn named_like_a_place(name: &str) -> bool {
    const ENDINGS: &str = "heic heif hif avif mp4 m4v mov qt 3gp 3g2 mkv webm avi mts m2ts m4a wav \
        tif tiff dng nef nrw arw sr2 srf cr2 cr3 crw orf rw2 raf x3f mrw pef srw 3fr iiq erf dcr kdc \
        rwl gpr jxl jp2 psd psb";
    let Some((_, ending)) = name.rsplit_once('.') else {
        return false;
    };
    let ending = ending.to_lowercase();
    ENDINGS.split_whitespace().any(|known| known == ending)
}

/// A person can read all of it. The last letter can be cut off, because of a
/// large file only the start is judged.
fn is_text(bytes: &[u8]) -> bool {
    let text = match str::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) if e.error_len().is_none() => {
            str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or_default()
        }
        Err(_) => return false,
    };
    !text.contains(|c: char| c.is_control() && !"\t\n\r\x0c".contains(c))
}

/// Exif that says how to turn the picture and nothing else. None if it is
/// already the right way up.
fn turn_only(exif: &[u8]) -> Option<Vec<u8>> {
    let turn = Orientation::from_exif_chunk(exif)?;
    if turn == Orientation::NoTransforms {
        return None;
    }
    // Big endian, one directory at 8 with one entry: Orientation, a short.
    let mut out = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    out.extend([turn.to_exif(), 0, 0, 0, 0, 0, 0]);
    Some(out)
}

const EXIF: &[u8] = b"Exif\0\0";

fn jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    const START: u8 = 0xd8;
    const END: u8 = 0xd9;
    const SCAN: u8 = 0xda;
    let mut rest = bytes.strip_prefix(&[0xff, START])?;
    let mut out = vec![0xff, START];
    let mut turned = false;
    loop {
        // A marker may have any number of 0xff in front.
        rest = rest.strip_prefix(&[0xff])?;
        while let Some(more) = rest.strip_prefix(&[0xff]) {
            rest = more;
        }
        let (&marker, after) = rest.split_first()?;
        if marker == END {
            // What follows is another file: a film, or a second picture.
            out.extend([0xff, END]);
            return Some(out);
        }
        let len = usize::from(u16::from_be_bytes(*after.first_chunk()?));
        let segment = after.get(..len)?;
        let body = segment.get(2..)?;
        rest = &after[len..];
        let kept = match marker {
            // Tables, frames and scans.
            0xc0..=0xc7 | 0xc9..=0xcf | 0xda..=0xdd => Some(body.to_vec()),
            // Without its small copy of the picture, which has a width and a
            // height of its own.
            0xe0 if body.starts_with(b"JFIF\0") => Some([body.get(..12)?, &[0, 0]].concat()),
            0xe1 if !turned => {
                let turn = body.strip_prefix(EXIF).and_then(turn_only);
                turned = turn.is_some();
                turn.map(|turn| [EXIF, &turn].concat())
            }
            0xe2 if body.starts_with(b"ICC_PROFILE\0") => Some(body.to_vec()),
            0xee if body.starts_with(b"Adobe") => Some(body.get(..12)?.to_vec()),
            _ => None,
        };
        if let Some(kept) = kept {
            out.extend([0xff, marker]);
            out.extend(u16::try_from(2 + kept.len()).ok()?.to_be_bytes());
            out.extend(kept);
        }
        if marker == SCAN {
            let mut at = 0;
            loop {
                at += rest.get(at..)?.iter().position(|&b| b == 0xff)?;
                match rest.get(at + 1)? {
                    // A data byte of 0xff, or a restart.
                    0 | 0xd0..=0xd7 => at += 2,
                    _ => break,
                }
            }
            out.extend(&rest[..at]);
            rest = &rest[at..];
        }
    }
}

fn png(bytes: &[u8]) -> Option<Vec<u8>> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    let mut rest = bytes.strip_prefix(SIGNATURE)?;
    let mut out = SIGNATURE.to_vec();
    let mut turned = false;
    loop {
        let len = usize::try_from(u32::from_be_bytes(*rest.first_chunk()?)).ok()?;
        let chunk = rest.get(..len.checked_add(12)?)?;
        rest = &rest[chunk.len()..];
        let kind: &[u8; 4] = chunk[4..].first_chunk()?;
        // The longest body that the format allows.
        let most = match kind {
            b"IEND" => 0,
            b"sRGB" => 1,
            b"cICP" | b"gAMA" | b"sBIT" => 4,
            b"bKGD" => 6,
            b"acTL" | b"cLLI" => 8,
            b"pHYs" => 9,
            b"IHDR" => 13,
            b"mDCV" => 24,
            b"fcTL" => 26,
            b"cHRM" => 32,
            b"tRNS" => 256,
            b"hIST" => 512,
            b"PLTE" => 768,
            _ => usize::MAX,
        };
        if len > most {
            return None;
        }
        match kind {
            b"IHDR" | b"PLTE" | b"IDAT" | b"tRNS" | b"cHRM" | b"gAMA" | b"iCCP" | b"sBIT"
            | b"sRGB" | b"cICP" | b"mDCV" | b"cLLI" | b"bKGD" | b"hIST" | b"pHYs" | b"acTL"
            | b"fcTL" | b"fdAT" => out.extend(chunk),
            b"eXIf" if !turned => {
                if let Some(exif) = turn_only(&chunk[8..8 + len]) {
                    turned = true;
                    let mut body = b"eXIf".to_vec();
                    body.extend(exif);
                    out.extend(u32::try_from(body.len() - 4).ok()?.to_be_bytes());
                    out.extend(&body);
                    out.extend(crc(&body).to_be_bytes());
                }
            }
            b"IEND" => {
                out.extend(chunk);
                return Some(out);
            }
            _ => {}
        }
    }
}

/// CRC-32 as PNG has it.
fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |c, _| {
            if c & 1 == 1 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            }
        })
    })
}

fn gif(bytes: &[u8]) -> Option<Vec<u8>> {
    // How many bytes a table of colours has, by the flags in front of it.
    let table = |flags: u8| match flags & 0x80 {
        0 => 0,
        _ => 3 << ((flags & 7) + 1),
    };
    // A chain of blocks, each with its length, up to an empty one.
    let chain = |bytes: &[u8]| {
        let mut at = 0;
        loop {
            let len = usize::from(*bytes.get(at)?);
            at += 1 + len;
            if len == 0 {
                return Some(at);
            }
        }
    };
    let head = 13 + table(*bytes.get(10)?);
    let mut out = bytes.get(..head)?.to_vec();
    let mut rest = &bytes[head..];
    // Many writers leave out the end.
    while let Some(&kind) = rest.first() {
        // How much of it is kept. The end of a chain that is cut is added.
        let (len, kept) = match kind {
            0x3b => {
                out.push(kind);
                break;
            }
            // A frame: its place, its colours, one byte and its pixels.
            0x2c => {
                let pixels = 11 + table(*rest.get(9)?);
                let len = pixels + chain(rest.get(pixels..)?)?;
                (len, len)
            }
            0x21 => {
                let body = rest.get(2..)?;
                // How a frame is shown, and how often all of them repeat. Both
                // have a known length, and other blocks can follow in the chain.
                let kept = if rest[1] == 0xf9 && body.starts_with(&[4]) {
                    7
                } else if rest[1] == 0xff && body.starts_with(b"\x0bNETSCAPE2.0\x03\x01") {
                    18
                } else {
                    0
                };
                (2 + chain(body)?, kept)
            }
            _ => return None,
        };
        let part = rest.get(..len)?;
        out.extend(part.get(..kept)?);
        if kept > 0 && kind == 0x21 {
            out.push(0);
        }
        rest = &rest[len..];
    }
    Some(out)
}

/// A part of a WebP file, or of a frame in it.
pub(super) struct Riff<'a> {
    pub(super) kind: &'a [u8; 4],
    pub(super) body: &'a [u8],
    /// All of it, with its filling byte.
    whole: &'a [u8],
}

/// The first part, and what follows it.
pub(super) fn riff(bytes: &[u8]) -> Option<(Riff<'_>, &[u8])> {
    let kind = bytes.first_chunk()?;
    let len = usize::try_from(u32::from_le_bytes(*bytes.get(4..)?.first_chunk()?)).ok()?;
    let body = bytes.get(8..)?.get(..len)?;
    // Some writers leave out the last filling byte.
    let (whole, rest) = bytes.split_at((8 + len + len % 2).min(bytes.len()));
    Some((Riff { kind, body, whole }, rest))
}

/// One frame of a moving picture: 16 bytes of place and time, and then parts
/// like those of a picture that stands still.
fn webp_frame(frame: &[u8]) -> Option<Vec<u8>> {
    let (head, mut rest) = frame.split_at_checked(16)?;
    let mut out = head.to_vec();
    while !rest.is_empty() {
        let (part, more) = riff(rest)?;
        rest = more;
        if matches!(part.kind, b"VP8 " | b"VP8L" | b"ALPH") {
            out.extend(part.whole);
            out.resize(out.len().next_multiple_of(2), 0);
        }
    }
    Some(out)
}

fn webp(bytes: &[u8]) -> Option<Vec<u8>> {
    const HAS_EXIF: u8 = 0x08;
    const HAS_XMP: u8 = 0x04;
    let len = usize::try_from(u32::from_le_bytes(*bytes.get(4..)?.first_chunk()?)).ok()?;
    let mut rest = bytes
        .get(..len.checked_add(8)?)?
        .strip_prefix(b"RIFF")?
        .get(4..)?
        .strip_prefix(b"WEBP")?;
    let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
    let mut flags = None;
    let mut turned = false;
    while !rest.is_empty() {
        let (part, more) = riff(rest)?;
        rest = more;
        match part.kind {
            b"VP8X" => {
                flags = Some(out.len() + 8);
                out.extend(b"VP8X\x0a\0\0\0");
                out.extend(part.body.get(..10)?);
            }
            b"ANIM" => {
                out.extend(b"ANIM\x06\0\0\0");
                out.extend(part.body.get(..6)?);
            }
            b"VP8 " | b"VP8L" | b"ALPH" | b"ICCP" => out.extend(part.whole),
            b"ANMF" => {
                let frame = webp_frame(part.body)?;
                out.extend(b"ANMF");
                out.extend(u32::try_from(frame.len()).ok()?.to_le_bytes());
                out.extend(frame);
            }
            b"EXIF" if !turned => {
                let exif = part.body.strip_prefix(EXIF).unwrap_or(part.body);
                if let Some(exif) = turn_only(exif) {
                    turned = true;
                    out.extend(b"EXIF");
                    out.extend(u32::try_from(exif.len()).ok()?.to_le_bytes());
                    out.extend(exif);
                }
            }
            _ => {}
        }
        if out.len() % 2 == 1 {
            out.push(0);
        }
    }
    if let Some(flags) = flags.and_then(|at| out.get_mut(at)) {
        *flags &= !(HAS_EXIF | HAS_XMP);
        if turned {
            *flags |= HAS_EXIF;
        }
    }
    let len = u32::try_from(out.len() - 8).ok()?;
    out[4..8].copy_from_slice(&len.to_le_bytes());
    Some(out)
}
