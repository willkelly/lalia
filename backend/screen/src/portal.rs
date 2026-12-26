//! A screen or a window that the person picks in their desktop's own dialog.
use std::io;

use moq_video::{FrameRate, capture};

use crate::desk::{Capture, Refused, Source};
use crate::{Image, IoFuture, Setting, window_process};

/// Each one asks. A saved permission is never used, so nothing opens without
/// a click.
pub struct Portal;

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

struct Open(capture::Stream);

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
            let frame = self.0.read().await.map_err(io::Error::other)?;
            Ok(frame.map(Image::captured))
        })
    }

    fn window(&self) -> Option<IoFuture<'static, Option<u32>>> {
        let node = self.0.window()?;
        Some(Box::pin(async move {
            // The portal does not say it, and only niri's socket does.
            Ok(match std::env::var_os("NIRI_SOCKET") {
                Some(socket) => window_process(socket.as_ref(), node).await,
                None => None,
            })
        }))
    }
}
