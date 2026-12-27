//! A screen or a window that the person picks in their desktop's own dialog.
use std::io;

#[cfg(feature = "capture")]
use moq_video::FrameRate;
use moq_video::capture;

use crate::desk::Capture;
#[cfg(feature = "capture")]
use crate::desk::{Refused, Source};
#[cfg(windows)]
use crate::program::wgc_failure;
use crate::{Image, IoFuture, Setting};

/// Each one asks. A saved permission is never used, so nothing opens without
/// a click.
#[cfg(all(feature = "capture", target_os = "linux"))]
pub struct Portal;

#[cfg(all(feature = "capture", target_os = "linux"))]
impl Source for Portal {
    fn open(self: Box<Self>) -> IoFuture<'static, Result<Box<dyn Capture>, Refused>> {
        Box::pin(async {
            // A desktop that has no windows to give offers its screens only.
            let picked = capture::portal::Kind::ScreenOrWindow;
            let picked = capture::portal::Selection::new(picked);
            let mut config = capture::Config::default();
            config.source = capture::Source::Portal(picked);
            config.framerate = FrameRate::new(Setting::NORMAL.per_second, 1).ok();
            Ok(match capture::open(&config).await {
                Ok(stream) => Ok(Box::new(Open(stream)) as Box<dyn Capture>),
                // The library keeps the portal's answer only in the text.
                Err(moq_video::Error::PermissionDenied(why)) => {
                    if why.ends_with("was cancelled") {
                        Err(Refused::Cancelled)
                    } else {
                        tracing::warn!(why, "the desktop refused");
                        Err(Refused::Failed("the desktop refused".into()))
                    }
                }
                Err(error) => Err(Refused::Failed(error.to_string())),
            })
        })
    }
}

/// The Windows picker returns the item itself. It gives neither a window
/// handle nor a process, so never guess whose sound to share from its title.
#[cfg(all(feature = "capture", windows))]
pub struct Wgc;

#[cfg(all(feature = "capture", windows))]
impl Source for Wgc {
    fn open(self: Box<Self>) -> IoFuture<'static, Result<Box<dyn Capture>, Refused>> {
        Box::pin(async {
            let rate = FrameRate::new(Setting::NORMAL.per_second, 1).map_err(io::Error::other)?;
            let owner = std::env::var(crate::program::PICKER_OWNER)
                .ok()
                .and_then(|value| {
                    let (pid, window) = value.split_once(':')?;
                    Some((pid.parse().ok()?, window.parse().ok()?))
                });
            let picked = capture::open_picked(rate, owner).await;
            Ok(match picked.map_err(wgc_failure)? {
                Some(stream) => Ok(Box::new(Open(stream)) as Box<dyn Capture>),
                None => Err(Refused::Cancelled),
            })
        })
    }
}

pub(super) struct Open(pub(super) capture::Stream);

impl Capture for Open {
    fn size(&self) -> (u32, u32) {
        match (self.0.width(), self.0.height()) {
            // The desktop did not tell it, or there is nothing to see yet.
            (0 | 1, _) | (_, 0 | 1) => (Setting::NORMAL.width, Setting::NORMAL.height),
            told => told,
        }
    }

    fn next(&mut self) -> IoFuture<'_, Option<Image>> {
        Box::pin(async {
            let frame = self.0.read().await;
            #[cfg(windows)]
            return Ok(frame.map_err(wgc_failure)?.map(Image::wgc));
            #[cfg(not(windows))]
            Ok(frame.map_err(io::Error::other)?.map(Image::captured))
        })
    }

    #[cfg(all(feature = "capture", target_os = "linux"))]
    fn window(&self) -> Option<IoFuture<'static, Option<u32>>> {
        let node = self.0.window()?;
        Some(Box::pin(async move {
            // The portal does not say it, and only niri's socket does.
            Ok(match std::env::var_os("NIRI_SOCKET") {
                Some(socket) => crate::window_process(socket.as_ref(), node).await,
                None => None,
            })
        }))
    }
}
