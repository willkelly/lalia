//! The only deadline at a viewer: it changes a word on the screen and nothing
//! else.
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::time::{Instant, Sleep, sleep};

/// A still screen sends four pictures a second.
pub const PATIENCE: Duration = Duration::from_secs(1);

pub(crate) struct Patience(Pin<Box<Sleep>>);

impl Patience {
    pub fn start() -> Self {
        Self(Box::pin(sleep(PATIENCE)))
    }

    pub fn restart(&mut self) {
        self.0.as_mut().reset(Instant::now() + PATIENCE);
    }
}

impl Future for Patience {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.0.as_mut().poll(cx)
    }
}
