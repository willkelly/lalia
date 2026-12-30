//! Pictures in the chat (`doc/design/files.md` 7): what counts as one, its
//! shape, its pixels, and its place and camera data. Pure functions over
//! bytes that may come from anybody.
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

mod motion;
mod place;

pub use motion::{Frame, Motion, picture};
pub use place::{Place, is_whole, named_like_a_place, without_place};

/// Larger files are never read into memory as pictures.
pub const MAX_BYTES: u64 = 64 << 20;
const MAX_SIDE: u32 = 32_768;
const MAX_PIXELS: u64 = 64 << 20;
/// What the pixels may take in memory, and as much again for the decoder. It
/// counts only its own part.
const MAX_MEMORY: u64 = 256 << 20;

/// Width and height as shown, after rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub width: u32,
    pub height: u32,
}

impl Shape {
    /// The claim of somebody else, if it can be true.
    pub fn new(width: u32, height: u32) -> Option<Self> {
        let sides = 1..=MAX_SIDE;
        let fits = sides.contains(&width)
            && sides.contains(&height)
            && u64::from(width) * u64::from(height) <= MAX_PIXELS;
        fits.then_some(Self { width, height })
    }
}

/// Red, green, blue and alpha, one byte each, row by row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixels {
    pub shape: Shape,
    pub rgba: Vec<u8>,
}

/// Judged by the bytes, never by a name.
fn format(bytes: &[u8]) -> Option<ImageFormat> {
    let shown = [
        ImageFormat::Jpeg,
        ImageFormat::Png,
        ImageFormat::WebP,
        ImageFormat::Gif,
    ];
    let format = image::guess_format(bytes).ok()?;
    shown.contains(&format).then_some(format)
}

/// The usual ending of a file with these bytes, if it is a picture.
pub fn ending(bytes: &[u8]) -> Option<&'static str> {
    format(bytes)?.extensions_str().first().copied()
}

/// A decoder must not end the app. What it leaves behind is dropped.
fn guarded<T>(run: impl FnOnce() -> Option<T>) -> Option<T> {
    catch_unwind(AssertUnwindSafe(run)).ok().flatten()
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_MEMORY);
    limits
}

fn open(bytes: &[u8], format: ImageFormat) -> Option<(impl ImageDecoder, Shape, Orientation)> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits());
    checked(reader.into_decoder().ok()?)
}

fn checked<D: ImageDecoder>(mut decoder: D) -> Option<(D, Shape, Orientation)> {
    let (width, height) = decoder.dimensions();
    let shape = Shape::new(width, height)?;
    if decoder.total_bytes() > MAX_MEMORY {
        return None;
    }
    let turn = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    Some((decoder, shape, turn))
}

fn turns(orientation: Orientation) -> bool {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => true,
        Orientation::NoTransforms
        | Orientation::Rotate180
        | Orientation::FlipHorizontal
        | Orientation::FlipVertical => false,
    }
}

/// The shape of a picture that we show. Only its head is read, so its pixels
/// may still turn out to be damaged.
pub fn shape(bytes: &[u8]) -> Option<Shape> {
    let format = format(bytes)?;
    guarded(|| {
        let (_, Shape { width, height }, turn) = open(bytes, format)?;
        if turns(turn) {
            Shape::new(height, width)
        } else {
            Shape::new(width, height)
        }
    })
}

/// The first frame, at most `side` wide and high, never enlarged.
pub fn decode(bytes: &[u8], side: u32) -> Option<Pixels> {
    Some(first_frame(bytes, side)?.0)
}

fn first_frame(bytes: &[u8], side: u32) -> Option<(Pixels, Shape)> {
    let format = format(bytes)?;
    guarded(|| {
        let (decoder, canvas, turn) = open(bytes, format)?;
        let pixels = scaled(DynamicImage::from_decoder(decoder).ok()?, side, turn)?;
        Some((pixels, canvas))
    })
}

fn scaled(mut picture: DynamicImage, side: u32, turn: Orientation) -> Option<Pixels> {
    let side = side.max(1);
    if picture.width() > side || picture.height() > side {
        picture = picture.thumbnail(side, side);
    }
    picture.apply_orientation(turn);
    let rgba = picture.into_rgba8();
    let shape = Shape::new(rgba.width(), rgba.height())?;
    Some(Pixels {
        shape,
        rgba: rgba.into_raw(),
    })
}

/// A picture from the clipboard as a file to be sent. Bare pixels, which
/// Windows has as BMP, become a PNG. Everything else stays as it is.
pub fn pasted(bytes: Vec<u8>) -> Vec<u8> {
    if !matches!(image::guess_format(&bytes), Ok(ImageFormat::Bmp)) {
        return bytes;
    }
    let png = guarded(|| {
        let (decoder, ..) = open(&bytes, ImageFormat::Bmp)?;
        let picture = DynamicImage::from_decoder(decoder).ok()?;
        let mut png = Vec::new();
        let made = picture.write_to(&mut Cursor::new(&mut png), ImageFormat::Png);
        made.ok().map(|()| png)
    });
    png.unwrap_or(bytes)
}
