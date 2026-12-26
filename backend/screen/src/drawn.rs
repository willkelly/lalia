//! A screen that nobody has: invented pictures instead of the desktop's.
//! Tests, measurements and trials share it without a picker.
use std::time::Duration;

use tokio::time::{Interval, MissedTickBehavior, interval};

use crate::desk::{Capture, Refused, Source};
use crate::{Image, IoFuture};

/// A box moves over areas of colour, so every picture differs from the last.
#[derive(Clone, Copy, Debug)]
pub struct Drawn {
    pub width: u32,
    pub height: u32,
    pub per_second: u32,
}

impl Drawn {
    pub fn paint(&self, n: u32) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(self.width as usize * self.height as usize * 4);
        let side = self.height / 4;
        let left = (n * 4) % (self.width - side).max(1);
        for y in 0..self.height {
            for x in 0..self.width {
                let inside = (left..left + side).contains(&x) && y / side.max(1) == 1;
                let area = (x * 8 / self.width + y * 8 / self.height) % 5;
                let level = if inside { 230 } else { 40 + area * 30 };
                let level = u8::try_from(level).unwrap_or(u8::MAX);
                rgba.extend([level, level / 2 + 40, 200 - level / 2, 255]);
            }
        }
        rgba
    }
}

impl Source for Drawn {
    fn open(self: Box<Self>) -> IoFuture<'static, Result<Box<dyn Capture>, Refused>> {
        Box::pin(async move {
            let mut ticks = interval(Duration::from_secs(1) / self.per_second);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let started = tokio::time::Instant::now();
            Ok(Ok(Box::new(Open {
                drawn: *self,
                ticks,
                started,
            }) as Box<dyn Capture>))
        })
    }
}

struct Open {
    drawn: Drawn,
    ticks: Interval,
    started: tokio::time::Instant,
}

impl Capture for Open {
    fn size(&self) -> (u32, u32) {
        (self.drawn.width, self.drawn.height)
    }

    fn next(&mut self) -> IoFuture<'_, Option<Image>> {
        Box::pin(async {
            let at = self.ticks.tick().await - self.started;
            let n = at.as_millis() * u128::from(self.drawn.per_second) / 1000;
            let rgba = self.drawn.paint(u32::try_from(n).unwrap_or(0));
            Image::rgba(at, self.drawn.width, self.drawn.height, &rgba)
                .map(Some)
                .map_err(std::io::Error::other)
        })
    }
}
