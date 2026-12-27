//! The system picker supplies the filter. Never enumerate the desktop.
use moq_video::capture::picker::{self, Refusal};

use crate::portal::Open;
use crate::{Capture, IoFuture, PickedSource, Refused, Source};

#[cfg(test)]
mod tests;

#[cfg(target_os = "macos")]
pub struct MacSource;

#[cfg(target_os = "macos")]
impl Source for MacSource {
    fn open(self: Box<Self>) -> IoFuture<'static, Result<Box<dyn Capture>, Refused>> {
        self.opening().0
    }

    fn opening(self: Box<Self>) -> (crate::desk::Opening, Option<crate::PickedSound>) {
        let rate = moq_video::FrameRate::new(crate::Setting::NORMAL.per_second, 1).unwrap();
        let (request, sound) = picker::Request::present_with_sound(rate, |id| {
            PickedSource::new(move || picker::sound_changed(id))
        });
        (Box::new(Choice(request)).open(), Some(sound))
    }
}

impl picker::Sound for PickedSource {
    fn replace(&self, name: Option<&str>) {
        self.replace(name);
    }

    fn wanted(&self) -> Option<u64> {
        self.wanted()
    }

    fn push(&self, id: u64, pairs: &[[f32; 2]]) {
        self.push(id, pairs);
    }

    fn fail(&self, id: u64) {
        self.fail(id);
    }
}

struct Choice(picker::Request);

impl Source for Choice {
    fn open(self: Box<Self>) -> IoFuture<'static, Result<Box<dyn Capture>, Refused>> {
        Box::pin(async move {
            let opened: Result<Box<dyn Capture>, _> = match self.0.open().await {
                Ok(stream) => Ok(Box::new(Open(stream))),
                Err(Refusal::Cancelled) => Err(Refused::Cancelled),
                Err(Refusal::Ended) => Err(Refused::Ended),
                Err(Refusal::Picker) => Err(Refused::Failed(
                    "macOS did not open the dialog for choosing a screen or window. Try again"
                        .into(),
                )),
                Err(Refusal::Stream) => Err(Refused::Failed(
                    "macOS could not start sharing the screen or window".into(),
                )),
            };
            Ok(opened)
        })
    }
}
