//! Pictures of every kind with data of every kind around them.
use std::io::Cursor;

use hegel::TestCase;
use hegel::generators as gs;
use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat, RgbaImage};
mod camera;

use camera::{SECRET, below, chunk, holds, painted, riff, tagged};
use lalia_pictures::{
    Place, Shape, decode, ending, is_whole, named_like_a_place, pasted, shape, without_place,
};

const KINDS: [ImageFormat; 3] = [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP];

#[hegel::test(test_cases = 1000)]
fn the_place_goes_and_the_picture_stays(tc: TestCase) {
    let kind = KINDS[below(&tc, 3)];
    let (paint, plain) = painted(&tc, kind);
    assert_eq!(without_place(&plain), Place::Clean, "{kind:?}");
    let turn = [None, Some(1), Some(1 + below(&tc, 8) as u8)][below(&tc, 3)];
    let all = tagged(&tc, kind, &plain, paint.dimensions(), turn);
    let clean = match without_place(&all) {
        Place::Removed(clean) => clean,
        Place::Clean => {
            assert!(!holds(&all));
            all.clone()
        }
        other @ (Place::MayHold | Place::Unknown | Place::Unreadable) => panic!("{other:?}"),
    };
    assert!(!holds(&clean));
    assert_eq!(without_place(&clean), Place::Clean, "nothing is left");
    // An original can go back to exactly the picture that waited before it.
    if let Place::Removed(again) = without_place(&all) {
        assert!(again == clean);
    }
    let before = decode(&all, 1000).unwrap();
    assert_eq!(
        decode(&clean, 1000),
        Some(before.clone()),
        "{kind:?} {turn:?}"
    );
    assert_eq!(shape(&clean), Some(before.shape));
    let turned = turn.is_some_and(|turn| turn >= 5);
    let (width, height) = paint.dimensions();
    let shown = if turned {
        (height, width)
    } else {
        (width, height)
    };
    assert_eq!((before.shape.width, before.shape.height), shown);
    if kind != ImageFormat::Jpeg {
        let mut expected = DynamicImage::from(paint);
        expected.apply_orientation(Orientation::from_exif(turn.unwrap_or(1)).unwrap());
        assert_eq!(before.rgba, expected.into_rgba8().into_raw());
    }
}

/// A download that stopped, also one behind the end of a small picture inside.
#[hegel::test(test_cases = 300)]
fn a_picture_that_is_cut_short_is_not_whole(tc: TestCase) {
    let kind = KINDS[below(&tc, 3)];
    let plain = painted(&tc, kind).1;
    let small = painted(&tc, ImageFormat::Jpeg).1;
    let mut all = plain.clone();
    if kind == ImageFormat::Jpeg {
        let len = u16::try_from(2 + small.len()).unwrap().to_be_bytes();
        let inside = [&[0xff, 0xef], &len[..], &small].concat();
        all.splice(2..2, inside);
    }
    for picture in [&plain, &all] {
        assert!(is_whole(picture), "{kind:?}");
        // The last bytes are the most likely to be missed.
        for cut in [below(&tc, picture.len()), picture.len() - 1] {
            assert!(!is_whole(&picture[..cut]), "{kind:?} {cut}");
        }
    }
    assert!(!is_whole(b"GIF89a"));
}

/// Written by ImageMagick and FFmpeg: with many scans, and with restarts. Both
/// have a place and a small copy in their Exif, and one has a second picture
/// behind its end.
#[test]
fn what_other_programs_write_is_cleaned_too() {
    for all in [
        include_bytes!("camera/written/progressive.jpg").as_slice(),
        include_bytes!("camera/written/restarts.jpg"),
    ] {
        assert!(holds(all));
        let Place::Removed(clean) = without_place(all) else {
            panic!("not cleaned")
        };
        assert!(!holds(&clean));
        let starts = clean.windows(2).filter(|w| *w == [0xff, 0xd8]).count();
        assert_eq!(starts, 1, "one picture is left");
        let before = decode(all, 1000);
        assert!(before.is_some());
        assert_eq!(decode(&clean, 1000), before);
        assert_eq!(without_place(&clean), Place::Clean);
    }
}

#[hegel::test(test_cases = 3000)]
fn any_bytes_are_a_picture_within_the_limits_or_none(tc: TestCase) {
    let kind = KINDS[below(&tc, 3)];
    let (paint, plain) = painted(&tc, kind);
    let mut bytes = tagged(&tc, kind, &plain, paint.dimensions(), Some(6));
    for _ in 0..below(&tc, 6) {
        // Damage gathers at the front, where the sizes are.
        let at = below(&tc, bytes.len()).min(below(&tc, bytes.len()));
        match below(&tc, 3) {
            0 => bytes[at] = tc.draw(gs::integers()),
            1 => bytes.truncate(at.max(1)),
            _ => drop(bytes.remove(at)),
        }
        if bytes.len() < 2 {
            break;
        }
    }
    let side = 1 + below(&tc, 50) as u32;
    if let Some(found) = decode(&bytes, side) {
        let Shape { width, height } = found.shape;
        assert!((1..=side).contains(&width) && (1..=side).contains(&height));
        assert_eq!(found.rgba.len(), (width * height * 4) as usize);
        assert!(shape(&bytes).is_some());
    }
    if let Place::Removed(clean) = without_place(&bytes) {
        assert_eq!(without_place(&clean), Place::Clean);
        assert!(clean.len() <= bytes.len() + 64);
    }
}

#[test]
fn a_huge_claim_is_refused_before_its_pixels() {
    let mut head = Vec::new();
    for side in [32_768_u32, 32_769] {
        head = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut body = [side.to_be_bytes(), side.to_be_bytes()].concat();
        body.extend([8, 6, 0, 0, 0]);
        head.extend(chunk(b"IHDR", &body));
        head.extend(chunk(b"IDAT", &[]));
        assert_eq!(shape(&head), None);
        assert_eq!(decode(&head, 100), None);
    }
    assert_eq!(without_place(&head), Place::Unreadable);
    assert_eq!(Shape::new(0, 5), None);
    assert_eq!(
        Shape::new(8192, 8192),
        Some(Shape {
            width: 8192,
            height: 8192
        })
    );
    assert_eq!(Shape::new(8193, 8192), None);
}

/// A few bytes can claim any size, also in every way to write a pixel.
#[hegel::test(test_cases = 1000)]
fn a_claim_never_takes_more_than_its_share(tc: TestCase) {
    let side = || match below(&tc, 3) {
        0 => tc.draw(gs::integers::<u32>()),
        1 => 1 << below(&tc, 17),
        _ => 1 + below(&tc, 9000) as u32,
    };
    let (width, height) = (side(), side());
    let (depth, kind, channels) =
        [(8, 0, 1), (8, 2, 3), (8, 6, 4), (16, 2, 3), (16, 6, 4)][below(&tc, 5)];
    let mut head = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut body = [width.to_be_bytes(), height.to_be_bytes()].concat();
    body.extend([depth, kind, 0, 0, 0]);
    head.extend(chunk(b"IHDR", &body));
    head.extend(chunk(b"IDAT", &[]));
    let pixels = u64::from(width) * u64::from(height);
    let memory = u128::from(pixels) * channels * u128::from(depth / 8);
    let fits = Shape::new(width, height).is_some() && memory <= 256 << 20;
    assert_eq!(
        shape(&head).is_some(),
        fits,
        "{width} x {height}, {depth} bits"
    );
}

/// Each frame has parts of its own, and a stranger can stand between them.
#[hegel::test(test_cases = 300)]
fn strangers_leave_the_frames_of_a_moving_webp(tc: TestCase) {
    let frames: Vec<_> = (0..1 + below(&tc, 3))
        .map(|_| painted(&tc, ImageFormat::WebP))
        .collect();
    let size = |n: u32| (n - 1).to_le_bytes()[..3].to_vec();
    let width = frames.iter().map(|(paint, _)| paint.width()).max().unwrap();
    let height = frames.iter().map(|(paint, _)| paint.height()).max();
    let canvas = [size(width), size(height.unwrap())].concat();
    let start = [
        b"WEBP".to_vec(),
        riff(b"VP8X", &[vec![0x12, 0, 0, 0], canvas].concat()),
        riff(b"ANIM", &[0; 6]),
    ];
    let mut plain = start.concat();
    let mut tagged = plain.clone();
    let mut strangers = 0;
    for (paint, picture) in &frames {
        let mut head = vec![0; 6];
        head.extend([size(paint.width()), size(paint.height())].concat());
        head.extend([100, 0, 0, 0]);
        // After the name of the file it has one part, its pixels.
        let pixels = &picture[12..];
        plain.extend(riff(b"ANMF", &[&head, pixels].concat()));
        let mut stranger = || match below(&tc, 4) {
            0 => Vec::new(),
            n => {
                strangers += 1;
                riff([b"EXIF", b"XMP ", b"prvt"][n - 1], SECRET)
            }
        };
        let (before, after) = (stranger(), stranger());
        tagged.extend(riff(b"ANMF", &[&head, &before, pixels, &after].concat()));
    }
    let (plain, tagged) = (riff(b"RIFF", &plain), riff(b"RIFF", &tagged));
    assert_eq!(without_place(&plain), Place::Clean);
    assert!(decode(&plain, 1000).is_some());
    let expected = if strangers == 0 {
        Place::Clean
    } else {
        Place::Removed(plain)
    };
    assert_eq!(without_place(&tagged), expected);
}

#[test]
fn comments_leave_a_gif_and_its_frames_stay() {
    // One red and one blue pixel in two frames, which repeat.
    let start = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\0\xff";
    let repeat = b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0";
    let shown = b"\x21\xf9\x04\0\x0a\0\0\0";
    let frame = |lzw: u8| [b",\0\0\0\0\x01\0\x01\0\0\x02\x02", &[lzw, 1, 0][..]].concat();
    let (red, blue) = (frame(0x44), frame(0x4c));
    let len = u8::try_from(SECRET.len()).unwrap();
    let comment = [b"\x21\xfe", &[len][..], SECRET, &[0]].concat();
    let xmp = [b"\x21\xff\x0bXMP DataXMP", &[len][..], SECRET, &[0]].concat();
    let plain = [&start[..], repeat, shown, &red, shown, &blue, b";"].concat();
    assert_eq!(without_place(&plain), Place::Clean);
    assert_eq!(decode(&plain, 9).unwrap().rgba, [255, 0, 0, 255]);
    let tagged = [
        &start[..],
        &comment,
        repeat,
        shown,
        &red,
        &xmp,
        shown,
        &blue,
        &comment,
        b";",
        SECRET,
    ]
    .concat();
    assert_eq!(without_place(&tagged), Place::Removed(plain.clone()));
    let open = &plain[..plain.len() - 1];
    assert_eq!(without_place(open), Place::Clean, "without its end");
    assert_eq!(without_place(&open[..open.len() - 1]), Place::Unreadable);
}

#[test]
fn other_files_say_what_they_may_hold() {
    for (bytes, place) in [
        (&b"\0\0\0\x18ftypheic\0\0\0\0"[..], Place::MayHold),
        (b"\0\0\0\x18ftypisom\0\0\0\0", Place::MayHold),
        (b"\x1a\x45\xdf\xa3matroska", Place::MayHold),
        (b"II\x2a\0\x08\0\0\0", Place::MayHold),
        (b"\0\0\0\x0cJXL \r\n\x87\n", Place::MayHold),
        (b"8BPS\0\x01", Place::MayHold),
        (b"\0\0\0\x18ftypM4A \0\0\0\0", Place::MayHold),
        (b"\0\0\0\x08wide\0\0\0\0mdat", Place::MayHold),
        (b"RIFF\x24\0\0\0WAVEfmt ", Place::MayHold),
        (b"%PDF-1.7\n\x01\xff", Place::Unknown),
        (b"PK\x03\x04\x14\0", Place::Unknown),
        (b"a kind of tomorrow\0", Place::Unknown),
        (b"\x80 no text", Place::Unknown),
        (b"<svg xmlns='http://www.w3.org/2000/svg'/>", Place::Clean),
        (b"the last letter is cut off \xc3", Place::Clean),
        (b"GIF89a", Place::Unreadable),
        (b"", Place::Clean),
        (b"\xff\xd8\xff", Place::Unreadable),
    ] {
        assert_eq!(without_place(bytes), place, "{bytes:?}");
        assert_eq!(decode(bytes, 100), None);
    }
    for (first, each) in [(0, 188), (4, 192)] {
        let mut film = vec![0; 600];
        for n in 0..3 {
            assert_eq!(without_place(&film), Place::Unknown);
            film[first + n * each] = 0x47;
        }
        assert_eq!(without_place(&film), Place::MayHold);
    }
    for name in ["a.MTS", "b.heic", "c.tar.nef"] {
        assert!(named_like_a_place(name), "{name}");
    }
    for name in ["a.pdf", "mp4", "b.mp4.zip", "c.", ""] {
        assert!(!named_like_a_place(name), "{name}");
    }
}

#[test]
fn bare_pixels_from_the_clipboard_become_a_png() {
    let paint = RgbaImage::from_fn(5, 3, |x, y| image::Rgba([x as u8, y as u8, 9, 255]));
    let picture = DynamicImage::from(DynamicImage::from(paint.clone()).into_rgb8());
    let mut bmp = Vec::new();
    picture
        .write_to(&mut Cursor::new(&mut bmp), ImageFormat::Bmp)
        .unwrap();
    // Only in the clipboard: in a chat it is a plain file.
    assert_eq!(
        (ending(&bmp), shape(&bmp), decode(&bmp, 9)),
        (None, None, None)
    );
    let png = pasted(bmp);
    assert_eq!(ending(&png), Some("png"));
    assert_eq!(decode(&png, 9).unwrap().rgba, paint.into_raw());
    assert_eq!(pasted(png.clone()), png);
    // Anything else is left as it is.
    for other in [b"BM nothing".as_slice(), b"text"] {
        assert_eq!(pasted(other.to_vec()), other);
    }
}
