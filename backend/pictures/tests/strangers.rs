//! A stranger in every spot where a picture can hold one. What nobody has
//! asked for leaves, and the plain picture is left, byte for byte.
// The other tests use the rest of it.
#[allow(dead_code)]
mod camera;

use std::collections::BTreeSet;

use camera::{SECRET, below, chunk, painted, riff, segment};
use hegel::{Hegel, Settings, TestCase};
use image::ImageFormat;
use lalia_pictures::{Place, decode, without_place};

type Seen = BTreeSet<&'static str>;

/// A part of a plain picture, and the same one with a stranger inside.
struct Part {
    plain: Vec<u8>,
    swollen: Option<(&'static str, Vec<u8>)>,
}

fn part(plain: Vec<u8>) -> Part {
    Part {
        plain,
        swollen: None,
    }
}

fn swells(plain: Vec<u8>, name: &'static str, swollen: Vec<u8>) -> Part {
    Part {
        plain,
        swollen: Some((name, swollen)),
    }
}

fn with_secret(body: &[u8]) -> Vec<u8> {
    [body, SECRET].concat()
}

/// The parts one after the other, plain and with strangers. Of those there are
/// up to two behind each part.
fn mixed(
    tc: &TestCase,
    seen: &mut Seen,
    gap: &'static str,
    parts: &[Part],
    strangers: &[Vec<u8>],
) -> (Vec<u8>, Vec<u8>) {
    let (mut plain, mut mixed) = (Vec::new(), Vec::new());
    for part in parts {
        plain.extend(&part.plain);
        match &part.swollen {
            Some((name, swollen)) if below(tc, 4) == 0 => {
                seen.insert(name);
                mixed.extend(swollen);
            }
            _ => mixed.extend(&part.plain),
        }
        for _ in 0..below(tc, 3) {
            seen.insert(gap);
            mixed.extend(&strangers[below(tc, strangers.len())]);
        }
    }
    (plain, mixed)
}

/// A second file can stand behind the first.
fn ended(tc: &TestCase, seen: &mut Seen, name: &'static str, mut mixed: Vec<u8>) -> Vec<u8> {
    if below(tc, 3) == 0 {
        seen.insert(name);
        mixed.extend(SECRET);
    }
    mixed
}

/// Exif that says nothing about a turn.
fn exif() -> Vec<u8> {
    with_secret(b"II\x2a\0\x08\0\0\0\0\0\0\0\0\0")
}

fn jpeg(tc: &TestCase, seen: &mut Seen) -> (Vec<u8>, Vec<u8>) {
    let (_, picture) = painted(tc, ImageFormat::Jpeg);
    let adobe = b"Adobe\0\x64\0\0\0\0\x01";
    let mut parts = vec![swells(
        segment(0xee, adobe),
        "jpeg: behind the Adobe header",
        segment(0xee, &with_secret(adobe)),
    )];
    let mut rest = &picture[2..];
    while rest[1] != 0xd9 {
        let mut len = 2 + usize::from(u16::from_be_bytes([rest[2], rest[3]]));
        if rest[1] == 0xda {
            // The scan goes up to the end of the picture.
            len = rest.len() - 2;
        }
        let (this, more) = rest.split_at(len);
        rest = more;
        parts.push(if this[1] == 0xe0 {
            // A thumbnail of two by three.
            let small = [&this[4..16], &[2, 3], SECRET, &[0, 0]].concat();
            swells(this.to_vec(), "jpeg: thumbnail", segment(0xe0, &small))
        } else {
            part(this.to_vec())
        });
    }
    let strangers = [
        segment(0xe1, &[b"Exif\0\0".as_slice(), &exif()].concat()),
        segment(0xe1, &with_secret(b"http://ns.adobe.com/xap/1.0/\0")),
        segment(0xe0, &with_secret(b"JFXX\0\x10")),
        segment(0xe2, &with_secret(b"MPF\0")),
        segment(0xe7, SECRET),
        segment(0xed, &with_secret(b"Photoshop 3.0\0")),
        segment(0xee, SECRET),
        segment(0xfe, SECRET),
        // Kept for later by the format.
        segment(0xc8, SECRET),
        segment(0xf0, SECRET),
    ];
    let (plain, tagged) = mixed(tc, seen, "jpeg: between the parts", &parts, &strangers);
    let whole = |parts: &[u8]| [&[0xff, 0xd8], parts, &[0xff, 0xd9]].concat();
    let tagged = ended(tc, seen, "jpeg: behind the end", whole(&tagged));
    (whole(&plain), tagged)
}

fn png(tc: &TestCase, seen: &mut Seen) -> (Vec<u8>, Vec<u8>) {
    let (_, picture) = painted(tc, ImageFormat::Png);
    let mut parts = Vec::new();
    let mut rest = &picture[8..];
    while &rest[4..8] != b"IEND" {
        let len = u32::from_be_bytes(*rest.first_chunk().unwrap());
        let (this, more) = rest.split_at(12 + usize::try_from(len).unwrap());
        rest = more;
        parts.push(part(this.to_vec()));
    }
    parts.insert(1, part(chunk(b"pHYs", &[0, 0, 1, 0, 0, 0, 1, 0, 1])));
    let strangers = [
        chunk(b"eXIf", &exif()),
        chunk(b"iTXt", &with_secret(b"XML:com.adobe.xmp\0\0\0\0\0")),
        chunk(b"tEXt", &with_secret(b"Comment\0")),
        chunk(b"zTXt", &with_secret(b"Comment\0\0")),
        chunk(b"tIME", SECRET),
        chunk(b"caBX", SECRET),
        chunk(b"prVt", SECRET),
    ];
    let (plain, tagged) = mixed(tc, seen, "png: between the parts", &parts, &strangers);
    let end = chunk(b"IEND", &[]);
    let whole = |parts: &[u8]| [&picture[..8], parts, &end].concat();
    let tagged = ended(tc, seen, "png: behind the end", whole(&tagged));
    (whole(&plain), tagged)
}

fn gif(tc: &TestCase, seen: &mut Seen) -> (Vec<u8>, Vec<u8>) {
    // One red and one blue pixel in two frames, which repeat.
    let head = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\0\xff".to_vec();
    let secret = [&[SECRET.len() as u8], SECRET].concat();
    let extension = |start: &[u8]| [b"\x21", start, &secret, &[0]].concat();
    let repeat = b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0";
    let shown = b"\x21\xf9\x04\0\x0a\0\0";
    let longer = |part: &[u8]| [part, &secret, &[0]].concat();
    let frame = |lzw: u8| part([b",\0\0\0\0\x01\0\x01\0\0\x02\x02", &[lzw, 1, 0][..]].concat());
    let timing = || {
        swells(
            [&shown[..], &[0]].concat(),
            "gif: behind the timing of a frame",
            longer(shown),
        )
    };
    let parts = [
        part(head),
        swells(
            [&repeat[..], &[0]].concat(),
            "gif: behind the repeats",
            longer(repeat),
        ),
        timing(),
        frame(0x44),
        timing(),
        frame(0x4c),
    ];
    let strangers = [
        extension(b"\xfe"),
        extension(b"\xff\x0bXMP DataXMP"),
        extension(b"\xff\x0bICCRGBG1012"),
        extension(b"\x01\x0c\0\0\0\0\x01\0\x01\0\x01\x01\0\0"),
        extension(b"\x42"),
    ];
    let (mut plain, mut tagged) = mixed(tc, seen, "gif: between the parts", &parts, &strangers);
    plain.push(b';');
    tagged.push(b';');
    (plain, ended(tc, seen, "gif: behind the end", tagged))
}

fn webp(tc: &TestCase, seen: &mut Seen) -> (Vec<u8>, Vec<u8>) {
    let moves = below(tc, 2) == 1;
    let strangers = [
        riff(b"EXIF", &exif()),
        riff(b"XMP ", SECRET),
        riff(b"prvt", SECRET),
    ];
    let size = |n: u32| (n - 1).to_le_bytes()[..3].to_vec();
    let (mut width, mut height) = (0, 0);
    let mut parts = Vec::new();
    for _ in 0..if moves { 1 + below(tc, 3) } else { 1 } {
        let (paint, picture) = painted(tc, ImageFormat::WebP);
        width = width.max(paint.width());
        height = height.max(paint.height());
        // After the name of the file it has one part, its pixels.
        let pixels = [part(picture[12..].to_vec())];
        if !moves {
            parts.extend(pixels);
            continue;
        }
        let place = [size(paint.width()), size(paint.height())].concat();
        let head = [&[0; 6][..], &place, &[100, 0, 0, 0]].concat();
        let frame = [part(head), pixels.into_iter().next().unwrap()];
        let (plain, tagged) = mixed(tc, seen, "webp: in a frame", &frame, &strangers);
        parts.push(Part {
            swollen: Some(("webp: a frame", riff(b"ANMF", &tagged))),
            plain: riff(b"ANMF", &plain),
        });
    }
    if moves {
        let start = swells(
            riff(b"ANIM", &[0; 6]),
            "webp: behind the repeats",
            riff(b"ANIM", &with_secret(&[0; 6])),
        );
        parts.insert(0, start);
    }
    let flags = if moves { 0x12 } else { 0x10 };
    let head = [vec![flags, 0, 0, 0], size(width), size(height)].concat();
    let start = swells(
        riff(b"VP8X", &head),
        "webp: behind the header",
        riff(b"VP8X", &with_secret(&head)),
    );
    parts.insert(0, start);
    let (plain, tagged) = mixed(tc, seen, "webp: between the parts", &parts, &strangers);
    let whole = |parts: &[u8]| riff(b"RIFF", &[b"WEBP", parts].concat());
    let tagged = ended(tc, seen, "webp: behind the end", whole(&tagged));
    (whole(&plain), tagged)
}

const SPOTS: [&str; 17] = [
    "gif: behind the end",
    "gif: behind the repeats",
    "gif: behind the timing of a frame",
    "gif: between the parts",
    "jpeg: behind the Adobe header",
    "jpeg: behind the end",
    "jpeg: between the parts",
    "jpeg: thumbnail",
    "png: behind the end",
    "png: between the parts",
    "webp: a frame",
    "webp: behind the end",
    "webp: behind the header",
    "webp: behind the repeats",
    "webp: between the parts",
    "webp: in a frame",
    "nothing",
];

#[test]
fn no_stranger_stays_in_any_spot() {
    let mut seen = Seen::new();
    Hegel::new(|tc| {
        let make = [jpeg, png, gif, webp][below(&tc, 4)];
        let (plain, tagged) = make(&tc, &mut seen);
        assert_eq!(without_place(&plain), Place::Clean);
        assert!(decode(&plain, 1000).is_some(), "{plain:?}");
        let expected = if tagged == plain {
            seen.insert("nothing");
            Place::Clean
        } else {
            Place::Removed(plain)
        };
        assert_eq!(without_place(&tagged), expected);
    })
    .settings(Settings::new().test_cases(2000))
    .run();
    assert_eq!(seen, SPOTS.into(), "spots that no draw reached");
}

/// The format allows no such part, so nobody can say what it is.
#[test]
fn a_png_with_a_part_that_is_too_long_is_not_sent_silently() {
    let kinds = [
        b"IHDR", b"PLTE", b"tRNS", b"cHRM", b"gAMA", b"sBIT", b"sRGB", b"cICP", b"mDCV", b"cLLI",
        b"bKGD", b"hIST", b"pHYs", b"acTL", b"fcTL", b"IEND",
    ];
    for kind in kinds {
        let long = chunk(kind, &with_secret(&[0; 768]));
        let end = chunk(b"IEND", &[]);
        let picture = [b"\x89PNG\r\n\x1a\n", &long[..], &end].concat();
        assert_eq!(without_place(&picture), Place::Unreadable, "{kind:?}");
    }
}
