//! An end of a line to the sound (`backend/voice/line.rs`), for a task that
//! waits for it.
use std::sync::Arc;

use lalia_voice::line::End;
use tokio::sync::Notify;

pub struct Near {
    end: End,
    woken: Arc<Notify>,
}

impl From<End> for Near {
    fn from(end: End) -> Self {
        let woken = Arc::new(Notify::new());
        let wake = Arc::clone(&woken);
        end.wakes(Some(Box::new(move || wake.notify_one())));
        Self { end, woken }
    }
}

impl Near {
    pub fn end(&self) -> &End {
        &self.end
    }

    /// Until a read, or also a write, has something to say. Only one task
    /// waits here.
    pub async fn ready(&self, write: bool) {
        while !self.end.ready(write) {
            self.changed().await;
        }
    }

    /// After a write would block, wait for news even if there are also
    /// unread bytes. A wake between the write and this call is remembered.
    pub async fn changed(&self) {
        self.woken.notified().await;
    }
}
