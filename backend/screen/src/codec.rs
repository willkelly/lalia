//! H.264 in groups that each start with a keyframe. This is the only file that
//! knows the video library.
//!
//! An encoder and a decoder stay on the thread that made them.
use std::time::Duration;

use hang::catalog::{H264, VideoConfig};
use lalia_proto::live::{self, Quality};
use moq_net::{Timestamp, bandwidth::Rate};
use moq_video::{Color, Frame, FrameRate, I420, Output, Size, Surface, decode, encode};

use crate::{GROUP, Picture, Shown};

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
pub struct Image(Frame);

impl Image {
    /// Packed RGBA of an even size.
    pub fn rgba(at: Duration, width: u32, height: u32, rgba: &[u8]) -> Result<Self, Error> {
        let size = Size::new(width, height);
        let surface = I420::from_rgba(rgba, width * 4, size, Color::infer(size))?;
        Ok(Self(Frame::new(time(at)?, Surface::I420(surface))))
    }

    #[cfg(any(
        feature = "capture",
        all(feature = "mac-picker", any(target_os = "macos", test))
    ))]
    pub(crate) fn captured(frame: Frame) -> Self {
        Self(frame)
    }

    pub fn at(&self) -> Result<Duration, Error> {
        span(self.0.timestamp)
    }

    pub fn size(&self) -> (u32, u32) {
        let size = self.0.size();
        (size.width, size.height)
    }

    /// An encoder takes pictures of one shape only.
    pub(crate) fn shape(&self) -> (Size, Color) {
        (self.0.size(), self.color())
    }

    /// The encoder must label the colours as the picture has them. They would
    /// else be guessed from the size, and a stream is smaller than its screen.
    fn color(&self) -> Color {
        let color = self.0.surface.color();
        color.unwrap_or_else(|| Color::infer(self.0.size()))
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
        if quality == Quality::Normal {
            let encoder = Self::new(normal, codec, first)?;
            if encoder.name() != "openh264" {
                return Ok((encoder, normal));
            }
        }
        Ok((Self::new(light, codec, first)?, light))
    }

    pub fn name(&self) -> &str {
        self.0.name()
    }

    /// The next picture starts a group, for a viewer who has just come.
    pub fn start_group(&mut self) -> Result<(), Error> {
        Ok(self.0.cut()?)
    }

    /// The rate control may drop a picture, and hardware may hold one back.
    pub fn encode(&mut self, image: &Image) -> Result<Vec<Picture>, Error> {
        self.0.encode(&image.0)?;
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
        self.0
            .decode(&picture.data, time(picture.at)?, picture.starts_group)?;
        let mut shown = Vec::new();
        while let Some(frame) = self.0.receive()? {
            let size = frame.size();
            if !live::shows(size.width, size.height) {
                let error = format!("a picture of {}x{}", size.width, size.height);
                return Err(moq_video::Error::UnsupportedConfig(error).into());
            }
            let rgba = frame.surface.to_rgba(&Default::default())?;
            shown.push(Shown {
                at: span(frame.timestamp)?,
                width: size.width,
                height: size.height,
                rgba: rgba.into_data(),
            });
        }
        Ok(shown)
    }
}
