//! H.264 in groups that each start with a keyframe. This is the only file that
//! knows the video library.
//!
//! An encoder and a decoder stay on the thread that made them.
use std::time::Duration;

use hang::catalog::{H264, VideoConfig};
use lalia_proto::live::{self, Quality};
use moq_net::{Timestamp, bandwidth::Rate};
use moq_video::{Color, Frame, FrameRate, I420, Output, Size, Surface, decode, encode};

use crate::{Feed, GROUP, Picture, Shown, raw::RawFrame};

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct Error(#[from] pub(crate) moq_video::Error);

/// A fixed choice, not a rate that follows the network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting {
    pub width: u32,
    pub height: u32,
    pub per_second: u32,
    pub kbit: u32,
}

impl Setting {
    pub const NORMAL: Self = Self {
        width: 1280,
        height: 720,
        per_second: 60,
        kbit: 5000,
    };
    /// Without a hardware encoder, or over a relay.
    pub const LIGHT: Self = Self {
        per_second: 30,
        kbit: 3000,
        ..Self::NORMAL
    };

    /// The same for a screen or window of another shape: the largest even size
    /// inside, never larger than the source itself. A side below the least that
    /// the encoder takes grows to that, which only stretches slivers.
    pub fn fit(self, width: u32, height: u32) -> Self {
        let (w, h) = (u64::from(width.max(1)), u64::from(height.max(1)));
        let (most_w, most_h) = (u64::from(self.width).min(w), u64::from(self.height).min(h));
        let (fit_w, fit_h) = if most_w * h <= most_h * w {
            (most_w, most_w * h / w)
        } else {
            (most_h * w / h, most_h)
        };
        let even = |side: u64| u32::try_from(side & !1).unwrap_or(u32::MAX).max(16);
        Self {
            width: even(fit_w),
            height: even(fit_h),
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// Hardware if there is any, else software.
    Any,
    Software,
}

/// One picture of a screen, before the encoder.
pub struct Image {
    frame: Frame,
    software_only: bool,
}

impl Image {
    /// Packed RGBA of an even size.
    pub fn rgba(at: Duration, width: u32, height: u32, rgba: &[u8]) -> Result<Self, Error> {
        let size = Size::new(width, height);
        let surface = I420::from_rgba(rgba, width * 4, size, Color::infer(size))?;
        let frame = Frame::new(time(at)?, Surface::I420(surface));
        Ok(Self::captured(frame))
    }

    pub(crate) fn captured(frame: Frame) -> Self {
        Self {
            frame,
            software_only: false,
        }
    }

    #[cfg(any(all(windows, feature = "capture"), test))]
    pub(crate) fn wgc(frame: Frame) -> Self {
        // Only WGC uses I420 to signal that the hardware path failed.
        Self {
            software_only: matches!(frame.surface, Surface::I420(_)),
            frame,
        }
    }

    pub(crate) fn codec(&self, wanted: Codec) -> Codec {
        if self.software_only {
            Codec::Software
        } else {
            wanted
        }
    }

    pub fn at(&self) -> Result<Duration, Error> {
        span(self.frame.timestamp)
    }

    pub fn size(&self) -> (u32, u32) {
        let size = self.frame.size();
        (size.width, size.height)
    }

    /// An encoder takes pictures of one shape only.
    pub(crate) fn shape(&self) -> (Size, Color) {
        (self.frame.size(), self.color())
    }

    /// The encoder must label the colours as the picture has them. They would
    /// else be guessed from the size, and a stream is smaller than its screen.
    fn color(&self) -> Color {
        let color = self.frame.surface.color();
        color.unwrap_or_else(|| Color::infer(self.frame.size()))
    }
}

fn time(at: Duration) -> Result<Timestamp, Error> {
    let micros = u64::try_from(at.as_micros()).unwrap_or(u64::MAX);
    Timestamp::from_micros(micros)
        .map_err(moq_video::Error::from)
        .map_err(Error)
}

fn span(at: Timestamp) -> Result<Duration, Error> {
    Duration::try_from(at)
        .map_err(moq_video::Error::from)
        .map_err(Error)
}

pub struct Encoder(encode::Encoder);

impl Encoder {
    /// For pictures like `first`, scaled to the setting.
    pub fn new(setting: Setting, codec: Codec, first: &Image) -> Result<Self, Error> {
        let rate = FrameRate::new(setting.per_second, 1).expect("a frame rate above zero");
        let mut config = encode::Config::new(setting.width, setting.height, rate);
        config.bitrate = Some(Rate::from_kbps(u64::from(setting.kbit)));
        config.join = GROUP;
        config.backend = match codec {
            Codec::Any => encode::Backend::Auto,
            Codec::Software => encode::Backend::Software,
        };
        config.resize = Some(Default::default());
        config.color = Some(first.color());
        Ok(Self(encode::Encoder::new(&config)?))
    }

    /// The best setting that this computer can keep up with.
    pub fn best(quality: Quality, codec: Codec, first: &Image) -> Result<(Self, Setting), Error> {
        let (width, height) = first.size();
        let [normal, light] = [Setting::NORMAL, Setting::LIGHT].map(|s| s.fit(width, height));
        if quality == Quality::Normal && !first.software_only {
            let encoder = Self::new(normal, codec, first)?;
            if !encoder.software() {
                return Ok((encoder, normal));
            }
        }
        Ok((Self::new(light, codec, first)?, light))
    }

    pub fn name(&self) -> &str {
        self.0.name()
    }

    pub(crate) fn software(&self) -> bool {
        self.name() == "openh264"
    }

    /// The next picture starts a group, for a viewer who has just come.
    pub fn start_group(&mut self) -> Result<(), Error> {
        Ok(self.0.cut()?)
    }

    /// The rate control may drop a picture, and hardware may hold one back.
    pub fn encode(&mut self, image: &Image) -> Result<Vec<Picture>, Error> {
        self.0.encode(&image.frame)?;
        let mut pictures = Vec::new();
        while let Some(unit) = self.0.receive()? {
            pictures.push(Picture {
                at: span(unit.timestamp)?,
                starts_group: unit.keyframe,
                data: unit.payload,
            });
        }
        Ok(pictures)
    }
}

pub struct Decoder(decode::Decoder);

/// A decoder never crosses threads. Its packed CPU planes can.
pub(crate) struct Planes {
    at: Duration,
    pixels: I420,
}

impl Planes {
    pub(crate) fn rgba(self) -> Result<Shown, Error> {
        let rgba = Surface::I420(self.pixels).to_rgba(&Default::default())?;
        Ok(Shown {
            at: self.at,
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_data(),
        })
    }

    /// The same colour defaults as Surface::to_rgba. Leave HDR to that
    /// converter until the display path can honour its transfer function.
    pub(crate) fn unpack(self) -> Result<RawFrame, Error> {
        use moq_video::color::{Matrix, Range, Transfer};
        let size = self.pixels.size();
        let color = self.pixels.color().unwrap_or_else(|| Color::infer(size));
        let matrix = match (color.transfer, color.matrix) {
            (Transfer::Bt709, Matrix::Bt601) => 601,
            (Transfer::Bt709, Matrix::Bt709) => 709,
            (Transfer::Bt709, Matrix::Bt2020) => 2020,
            _ => return self.rgba().map(RawFrame::from),
        };
        Ok(RawFrame::new(
            self.pixels.into_data(),
            size.width,
            size.height,
            matrix,
            color.range == Range::Full,
        ))
    }
}

impl Decoder {
    pub fn new(codec: Codec) -> Result<Self, Error> {
        // Every group carries its own parameters. These only have to admit
        // what our encoders write.
        let stream = VideoConfig::new(H264 {
            in_band: true,
            profile: 0x64,
            constraints: 0,
            level: 0x33,
        });
        let mut config = decode::Config::new();
        config.output = Output::Cpu;
        config.backend = match codec {
            Codec::Any => decode::Backend::Auto,
            Codec::Software => decode::Backend::Software,
        };
        Ok(Self(decode::Decoder::new(&stream, &config)?))
    }

    pub fn name(&self) -> &str {
        self.0.name()
    }

    /// Pictures before the first keyframe are dropped.
    pub fn decode(&mut self, picture: &Picture) -> Result<Vec<Shown>, Error> {
        self.planes(picture)?
            .into_iter()
            .map(Planes::rgba)
            .collect()
    }

    /// Leave conversion until the texture asks for the latest picture.
    pub fn decode_into(&mut self, picture: &Picture, feed: &Feed) -> Result<usize, Error> {
        let frames = self.planes(picture)?;
        let count = frames.len();
        for frame in frames {
            feed.put_planes(frame);
        }
        Ok(count)
    }

    fn planes(&mut self, picture: &Picture) -> Result<Vec<Planes>, Error> {
        self.0
            .decode(&picture.data, time(picture.at)?, picture.starts_group)?;
        let mut shown = Vec::new();
        while let Some(frame) = self.0.receive()? {
            let size = frame.size();
            if !live::shows(size.width, size.height) {
                let error = format!("a picture of {}x{}", size.width, size.height);
                return Err(moq_video::Error::UnsupportedConfig(error).into());
            }
            shown.push(Planes {
                at: span(frame.timestamp)?,
                pixels: frame.surface.into_i420()?,
            });
        }
        Ok(shown)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn decoded_samples(picture: &Picture) -> Vec<u8> {
        Decoder::new(Codec::Software)
            .unwrap()
            .planes(picture)
            .unwrap()
            .pop()
            .unwrap()
            .pixels
            .into_data()
    }

    #[test]
    fn only_wgc_cpu_pictures_require_the_light_software_encoder() {
        let rgba = vec![120; 1600 * 800 * 4];
        let drawn = Image::rgba(Duration::ZERO, 1600, 800, &rgba).unwrap();
        assert_eq!(drawn.codec(Codec::Any), Codec::Any);
        let image = Image::wgc(drawn.frame);
        let codec = image.codec(Codec::Any);
        assert_eq!(codec, Codec::Software);
        let (mut encoder, setting) = Encoder::best(Quality::Normal, codec, &image).unwrap();
        assert_eq!(encoder.name(), "openh264");
        assert_eq!((setting.width, setting.height), (1280, 640));
        assert_eq!((setting.per_second, setting.kbit), (30, 3000));
        assert!(encoder.encode(&image).unwrap()[0].starts_group);
    }
}
