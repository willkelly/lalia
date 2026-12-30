//! Paint the changes to a little canvas ourselves. Give only the encoded
//! rectangles to the decoder and compare every turn, including after a cut.
use std::io::Cursor;

use hegel::TestCase;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use lalia_pictures::{Frame, decode, picture};

#[allow(dead_code)]
mod camera;
use camera::{below, chunk, riff};

const COLOURS: [[u8; 4]; 4] = [[0; 4], [255, 0, 0, 255], [0, 0, 255, 255], [255; 4]];

// GIF's smallest codes are three bits long. Clearing the dictionary
// before each pixel means the codes never need more bits.
fn gif_pixels(indices: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let (mut bits, mut n) = (0u16, 0);
    for code in indices.iter().flat_map(|&i| [4, i]).chain([5]) {
        bits |= u16::from(code) << n;
        n += 3;
        if n >= 8 {
            bytes.push(bits.to_le_bytes()[0]);
            bits >>= 8;
            n -= 8;
        }
    }
    if n > 0 {
        bytes.push(bits.to_le_bytes()[0]);
    }
    let mut data = vec![2, u8::try_from(bytes.len()).unwrap()];
    data.extend(bytes);
    data.push(0);
    data
}

fn check(frame: Frame, expected: &RgbaImage, delay: u32) {
    assert_eq!(frame.delay_ms, if delay <= 10 { 100 } else { delay });
    assert_eq!(frame.pixels.shape.width, expected.width());
    assert_eq!(frame.pixels.shape.height, expected.height());
    assert_eq!(&frame.pixels.rgba, expected.as_raw());
}

fn pixels(paint: &RgbaImage) -> Vec<u8> {
    let mut encoded = Cursor::new(Vec::new());
    paint.write_to(&mut encoded, ImageFormat::WebP).unwrap();
    encoded.into_inner().split_off(12)
}

#[test]
fn a_full_width_blend_keeps_the_red_pixel_beside_a_disposed_rectangle() {
    let mut bytes = b"WEBP".to_vec();
    bytes.extend(riff(b"VP8X", &[0x12, 0, 0, 0, 1, 0, 0, 0, 0, 0]));
    bytes.extend(riff(b"ANIM", &[0, 0, 0, 0, 1, 0]));
    for (width, colour, dispose) in [(2, 1, 0), (1, 2, 1), (2, 0, 0)] {
        let mut part = [0; 16];
        part[6] = width - 1;
        part[15] = dispose;
        let paint = RgbaImage::from_pixel(width.into(), 1, Rgba(COLOURS[colour]));
        bytes.extend(riff(b"ANMF", &[&part[..], &pixels(&paint)].concat()));
    }
    let (_, motion) = picture(riff(b"RIFF", &bytes), 2).unwrap();
    let motion = motion.unwrap();
    assert_eq!(
        motion.advance().unwrap().pixels.rgba,
        [COLOURS[2], COLOURS[1]].concat()
    );
    assert_eq!(
        motion.advance().unwrap().pixels.rgba,
        [COLOURS[0], COLOURS[1]].concat()
    );
    assert!(motion.advance().is_none());
}

#[test]
fn the_area_of_the_original_canvas_limits_movement_even_in_a_thumbnail() {
    for (width, height, moves) in [(4320u16, 1920u16, true), (4320, 1921, false)] {
        let mut bytes = b"GIF89a".to_vec();
        bytes.extend(width.to_le_bytes());
        bytes.extend(height.to_le_bytes());
        bytes.extend([0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
        for pixel in [0, 1] {
            bytes.extend([0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0]);
            bytes.extend(gif_pixels(&[pixel]));
        }
        bytes.push(0x3b);
        let (frame, motion) = picture(bytes, 1).unwrap();
        assert_eq!(frame.pixels.rgba.len(), 4);
        assert_eq!(motion.is_some(), moves);
    }
}

#[hegel::test(test_cases = 400)]
fn rectangles_repeat_only_after_the_last_frame(tc: TestCase) {
    let draw = |n| u8::try_from(below(&tc, usize::from(n))).unwrap();
    let webp = draw(2) == 1;
    let (w, h) = (1 + draw(12), 1 + draw(12));
    let count = 1 + draw(7);
    let loops = draw(4);
    let mut bytes = if webp {
        let mut head = b"WEBP".to_vec();
        head.extend(riff(b"VP8X", &[0x12, 0, 0, 0, w - 1, 0, 0, h - 1, 0, 0]));
        head.extend(riff(b"ANIM", &[0, 0, 0, 0, loops, 0]));
        head
    } else {
        let mut head = b"GIF89a".to_vec();
        head.extend([w, 0, h, 0, 0x81, 0, 0]);
        for colour in COLOURS {
            head.extend(&colour[..3]);
        }
        head.extend(b"\x21\xff\x0bNETSCAPE2.0\x03\x01");
        head.extend([loops, 0, 0]);
        head
    };
    let mut canvas = RgbaImage::new(w.into(), h.into());
    let mut expected = Vec::new();
    for _ in 0..count {
        let (x, y) = (draw(w) & !1, draw(h) & !1);
        let (a, b) = (1 + draw(w - x), 1 + draw(h - y));
        let indices: Vec<_> = (0..a * b).map(|_| draw(4)).collect();
        let paint = RgbaImage::from_fn(a.into(), b.into(), |i, j| {
            Rgba(COLOURS[usize::from(indices[(i + j * u32::from(a)) as usize])])
        });
        let delay = if webp { draw(32) } else { 10 * draw(9) };
        let dispose = 1 + draw(if webp { 2 } else { 3 });
        let replace = webp && draw(2) != 0;
        if webp {
            let mut part = vec![
                x / 2,
                0,
                0,
                y / 2,
                0,
                0,
                a - 1,
                0,
                0,
                b - 1,
                0,
                0,
                delay,
                0,
                0,
                dispose - 1 + 2 * u8::from(replace),
            ];
            part.extend(pixels(&paint));
            bytes.extend(riff(b"ANMF", &part));
        } else {
            bytes.extend([0x21, 0xf9, 4, 1 + 4 * dispose, delay / 10, 0, 0, 0]);
            bytes.extend([0x2c, x, 0, y, 0, a, 0, b, 0, 0]);
            bytes.extend(gif_pixels(&indices));
        }
        let previous = canvas.clone();
        for (i, j, pixel) in paint.enumerate_pixels() {
            if replace || pixel[3] != 0 {
                canvas.put_pixel(i + u32::from(x), j + u32::from(y), *pixel);
            }
        }
        expected.push((canvas.clone(), u32::from(delay)));
        if dispose == 2 {
            for i in x..x + a {
                for j in y..y + b {
                    canvas.put_pixel(i.into(), j.into(), Rgba([0; 4]));
                }
            }
        } else if dispose == 3 {
            canvas = previous;
        }
    }
    if webp {
        bytes = riff(b"RIFF", &bytes);
    } else {
        bytes.push(0x3b);
    }
    let plays = if count == 1 {
        1
    } else if loops == 0 {
        3
    } else {
        loops + u8::from(!webp)
    };
    let side = u32::from(1 + draw(13));
    let mut damaged = bytes.clone();
    damaged[below(&tc, bytes.len())] ^= 1 << draw(8);
    assert_eq!(
        picture(damaged.clone(), side).is_some(),
        decode(&damaged, side).is_some()
    );
    for (length, bound) in [
        (bytes.len(), 12),
        (bytes.len(), side),
        (below(&tc, bytes.len()), 12),
    ] {
        let cut = length < bytes.len();
        let shown = picture(bytes[..length].to_vec(), bound);
        let still = decode(&bytes[..length], bound);
        assert_eq!(shown.is_some(), still.is_some());
        let Some((first, motion)) = shown else {
            assert!(cut);
            continue;
        };
        if cut && first.delay_ms == 0 {
            assert!(motion.is_none());
            assert_eq!(first.pixels, still.unwrap());
            continue;
        }
        if !cut {
            assert_eq!(motion.is_some(), count > 1);
        }
        let mut ready = Some(first);
        for (image, delay) in expected.iter().cycle().take(usize::from(count * plays)) {
            let Some(frame) = ready.take().or_else(|| motion.as_ref()?.advance()) else {
                assert!(cut);
                break;
            };
            if image.width().max(image.height()) > bound {
                let small = DynamicImage::from(image.clone()).thumbnail(bound, bound);
                check(frame, &small.into_rgba8(), *delay);
            } else {
                check(frame, image, *delay);
            }
        }
        if loops > 0
            && !cut
            && let Some(motion) = motion
        {
            assert!(motion.advance().is_none());
            assert!(motion.advance().is_none());
        }
    }
}

#[hegel::test(test_cases = 60)]
fn apng_uses_the_number_of_plays_and_fractional_seconds(tc: TestCase) {
    let count = 2 + below(&tc, 5) as u32;
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend(chunk(b"IHDR", &[0, 0, 0, 2, 0, 0, 0, 1, 8, 6, 0, 0, 0]));
    bytes.extend(chunk(
        b"acTL",
        &[count.to_be_bytes(), 1u32.to_be_bytes()].concat(),
    ));
    let mut expected = Vec::new();
    for i in 0..count {
        let paint = RgbaImage::from_pixel(2, 1, Rgba(COLOURS[below(&tc, 4)]));
        let delay = 1 + below(&tc, 6) as u8;
        let mut header = (i * 2).saturating_sub(1).to_be_bytes().to_vec();
        header.extend([
            0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, delay, 0, 120, 0, 0,
        ]);
        bytes.extend(chunk(b"fcTL", &header));
        let mut encoded = Cursor::new(Vec::new());
        paint.write_to(&mut encoded, ImageFormat::Png).unwrap();
        let png = encoded.into_inner();
        assert_eq!(&png[37..41], b"IDAT");
        let body = &png[41..png.len() - 16];
        if i == 0 {
            bytes.extend(chunk(b"IDAT", body));
        } else {
            bytes.extend(chunk(b"fdAT", &[&(i * 2).to_be_bytes()[..], body].concat()));
        }
        expected.push((paint, (1000 * u32::from(delay)).div_ceil(120)));
    }
    bytes.extend(chunk(b"IEND", &[]));
    let (first, motion) = picture(bytes, 2).unwrap();
    let motion = motion.unwrap();
    let mut first = Some(first);
    for (image, delay) in expected {
        check(
            first.take().unwrap_or_else(|| motion.advance().unwrap()),
            &image,
            delay,
        );
    }
    assert!(motion.advance().is_none());
}
