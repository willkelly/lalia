//! The first frame and, only if there is a second one, how to read the rest.
use std::sync::mpsc::{SyncSender, sync_channel};

use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::metadata::LoopCount;
use image::{AnimationDecoder, Delay, Pixel, Rgba, RgbaImage};

use super::*;

// Every built view can retain a whole canvas between requests, even when
// the row shows only a thumbnail. Keep larger pictures as stills.
const MAX_MOVING_PIXELS: u64 = 3840 * 2160;

#[derive(Debug)]
pub struct Frame {
    pub pixels: Pixels,
    pub delay_ms: u32,
}

/// `image::Frames` cannot move between threads. Its thread owns the file and
/// sleeps on the request channel between frames. Dropping the handle closes
/// that channel, including when the first answer is no longer wanted.
#[derive(Debug)]
pub struct Motion(SyncSender<SyncSender<Frame>>);

impl Motion {
    /// A single frame. None ends this opening, including on a decoding error.
    pub fn advance(&self) -> Option<Frame> {
        let (send, receive) = sync_channel(0);
        self.0.send(send).ok()?;
        receive.recv().ok()
    }
}

/// At most `side` wide and high. A broken second frame leaves a still picture.
pub fn picture(
    file: impl AsRef<[u8]> + Send + 'static,
    side: u32,
) -> Option<(Frame, Option<Motion>)> {
    let bytes = file.as_ref();
    if u64::try_from(bytes.len()).ok()? > MAX_BYTES {
        return None;
    }
    // Use the same admission check as a photograph. Even if the animation
    // header or its first rectangle is broken, this frame can be readable.
    let (pixels, canvas) = first_frame(bytes, side)?;
    let still = Frame {
        pixels,
        delay_ms: 0,
    };
    if u64::from(canvas.width) * u64::from(canvas.height) > MAX_MOVING_PIXELS {
        return Some((still, None));
    }
    let kind = guarded(|| {
        let input = Cursor::new(bytes);
        match format(bytes) {
            Some(ImageFormat::Gif) => Some(Kind::Gif),
            Some(ImageFormat::Png) => PngDecoder::with_limits(input, limits())
                .ok()?
                .is_apng()
                .ok()?
                .then_some(Kind::Png),
            Some(ImageFormat::WebP) => WebPDecoder::new(input)
                .ok()?
                .has_animation()
                .then_some(Kind::WebP),
            _ => None,
        }
    });
    let Some(kind) = kind else {
        return Some((still, None));
    };
    let (send, first) = sync_channel(0);
    let worker = std::thread::Builder::new()
        .name("picture".into())
        .spawn(move || {
            let Some(mut film) = guarded(|| Film::open(file.as_ref(), kind, side)) else {
                return;
            };
            let Some(start) = film.read() else { return };
            // Never count another pass through a one-frame file as movement.
            let Some(second) = film.read() else {
                drop(send.send((start, None)));
                return;
            };
            let (ask, requests) = sync_channel(0);
            if send.send((start, Some(Motion(ask)))).is_err() {
                return;
            }
            let mut ready = Some(second);
            for reply in requests {
                let Some(frame) = ready.take().or_else(|| film.advance()) else {
                    break;
                };
                if reply.send(frame).is_err() {
                    break;
                }
            }
        });
    Some(
        worker
            .ok()
            .and_then(|_| first.recv().ok())
            .unwrap_or((still, None)),
    )
}

#[derive(Clone, Copy)]
enum Kind {
    Gif,
    Png,
    WebP,
}

struct Film<'a> {
    bytes: &'a [u8],
    kind: Kind,
    side: u32,
    turn: Orientation,
    frames: Frames<'a>,
    repeats: Option<u32>,
}

impl<'a> Film<'a> {
    fn open(bytes: &'a [u8], kind: Kind, side: u32) -> Option<Self> {
        let input = Cursor::new(bytes);
        let (turn, count, frames) = match kind {
            Kind::Gif => {
                let (mut decoder, _, turn) = checked(GifDecoder::new(input).ok()?)?;
                decoder.set_limits(limits()).ok()?;
                (
                    turn,
                    decoder.loop_count(),
                    Frames::Image(decoder.into_frames()),
                )
            }
            Kind::WebP => {
                let (decoder, shape, turn) = checked(WebPDecoder::new(input).ok()?)?;
                let frames = Frames::WebP {
                    rest: place::riff(bytes)?.0.body.strip_prefix(b"WEBP")?,
                    canvas: RgbaImage::new(shape.width, shape.height),
                };
                (turn, decoder.loop_count(), frames)
            }
            Kind::Png => {
                let (decoder, _, turn) = checked(PngDecoder::with_limits(input, limits()).ok()?)?;
                let decoder = decoder.apng().ok()?;
                (
                    turn,
                    decoder.loop_count(),
                    Frames::Image(decoder.into_frames()),
                )
            }
        };
        // GIF counts returns to the start. WebP and PNG count whole plays.
        let repeats = match count {
            LoopCount::Infinite => None,
            LoopCount::Finite(n) if matches!(kind, Kind::Gif) => Some(n.get()),
            LoopCount::Finite(n) => Some(n.get() - 1),
        };
        Some(Self {
            bytes,
            kind,
            side,
            turn,
            frames,
            repeats,
        })
    }

    fn frame(&self, frame: image::Frame) -> Option<Frame> {
        let (n, d) = frame.delay().numer_denom_ms();
        let delay_ms = if u64::from(n) <= 10 * u64::from(d) {
            100
        } else {
            n.div_ceil(d)
        };
        let pixels = scaled(frame.into_buffer().into(), self.side, self.turn)?;
        Some(Frame { pixels, delay_ms })
    }

    fn read(&mut self) -> Option<Frame> {
        guarded(|| {
            let frame = self.frames.read()??;
            self.frame(frame)
        })
    }

    fn advance(&mut self) -> Option<Frame> {
        guarded(|| {
            if let Some(frame) = self.frames.read()? {
                return self.frame(frame);
            }
            if let Some(left) = &mut self.repeats {
                *left = left.checked_sub(1)?;
            }
            self.frames = Self::open(self.bytes, self.kind, self.side)?.frames;
            self.read()
        })
    }
}

enum Frames<'a> {
    Image(image::Frames<'a>),
    WebP { rest: &'a [u8], canvas: RgbaImage },
}

impl Frames<'_> {
    /// Only a clean end (Some(None)) may start another turn.
    fn read(&mut self) -> Option<Option<image::Frame>> {
        match self {
            Self::Image(frames) => frames.next().transpose().ok(),
            Self::WebP { rest, canvas } => {
                while !rest.is_empty() {
                    let (part, tail) = place::riff(rest)?;
                    *rest = tail;
                    if part.kind == b"ANMF" {
                        return Some(Some(webp(canvas, part.body)?));
                    }
                }
                Some(None)
            }
        }
    }
}

// image-webp 0.2.5 clears the whole canvas after a partial disposal if
// the *next* frame fills it. Decode the rectangle with image and dispose
// it here before reading the next one, even when it will be transparent.
fn webp(canvas: &mut RgbaImage, body: &[u8]) -> Option<image::Frame> {
    let (header, data) = body.split_at_checked(16)?;
    let field = |i: usize| u32::from_le_bytes([header[i], header[i + 1], header[i + 2], 0]);
    let (x, y) = (2 * field(0), 2 * field(3));
    let (w, h) = (1 + field(6), 1 + field(9));
    if x + w > canvas.width() || y + h > canvas.height() {
        return None;
    }
    // A still WebP of just these pixels. Separate alpha needs an extended
    // header; a simple lossy or lossless bitstream needs none.
    let mut file = b"RIFF\0\0\0\0WEBP".to_vec();
    let (part, rest) = place::riff(data)?;
    if part.kind == b"ALPH" {
        if place::riff(rest)?.0.kind != b"VP8 " {
            return None;
        }
        file.extend(b"VP8X\x0a\0\0\0\x10\0\0\0");
        file.extend(&header[6..12]);
    } else if !matches!(part.kind, b"VP8 " | b"VP8L") {
        return None;
    }
    file.extend(data);
    let len = u32::try_from(file.len() - 8).ok()?;
    file[4..8].copy_from_slice(&len.to_le_bytes());
    let (decoder, shape, _) = open(&file, ImageFormat::WebP)?;
    if (shape.width, shape.height) != (w, h) {
        return None;
    }
    let patch = DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
    for (i, j, pixel) in patch.enumerate_pixels() {
        let target = canvas.get_pixel_mut(x + i, y + j);
        if header[15] & 2 == 0 {
            target.blend(pixel);
        } else {
            *target = *pixel;
        }
    }
    drop(patch);
    let frame = image::Frame::from_parts(
        canvas.clone(),
        0,
        0,
        Delay::from_numer_denom_ms(field(12), 1),
    );
    if header[15] & 1 != 0 {
        for j in y..y + h {
            for i in x..x + w {
                canvas.put_pixel(i, j, Rgba([0; 4]));
            }
        }
    }
    Some(frame)
}
