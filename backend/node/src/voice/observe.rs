//! A receipt goes through the queue it observes. The driver takes the
//! next item only after settling and publishing the preceding turn.
use super::{Arc, View, watch};
#[cfg(feature = "test-support")]
use tokio::sync::{mpsc, oneshot};

pub(super) enum Input<T> {
    Event(T),
    #[cfg(feature = "test-support")]
    Heard(oneshot::Sender<()>),
}

impl<T> Input<T> {
    pub(super) fn take(self) -> Option<T> {
        match self {
            Self::Event(input) => Some(input),
            #[cfg(feature = "test-support")]
            Self::Heard(answer) => {
                answer.send(()).ok();
                None
            }
        }
    }
}

#[cfg(feature = "test-support")]
fn heard<T>(queue: Option<&mpsc::UnboundedSender<Input<T>>>) -> oneshot::Receiver<()> {
    let (answer, heard) = oneshot::channel();
    if let Some(queue) = queue {
        queue.send(Input::Heard(answer)).ok();
    }
    heard
}

/// Only view numbers, never the values to expect on reopening.
#[derive(Clone, Default)]
pub(super) struct Probe {
    #[cfg(feature = "test-support")]
    views: std::sync::Arc<std::sync::Mutex<Views>>,
}

#[cfg(feature = "test-support")]
#[derive(Default)]
struct Views {
    changed: u64,
    saved: u64,
    refused: bool,
}

impl Probe {
    #[cfg(feature = "test-support")]
    pub(super) fn publishing(&self, view: &watch::Sender<Arc<View>>, next: &View) {
        if super::choices(&view.borrow()) != super::choices(next) {
            self.views.lock().unwrap().changed = next.number;
        }
    }

    #[cfg(not(feature = "test-support"))]
    pub(super) fn publishing(&self, _: &watch::Sender<Arc<View>>, _: &View) {}

    #[cfg(feature = "test-support")]
    pub(super) fn saved(&self, number: u64) {
        self.views.lock().unwrap().saved = number;
    }

    #[cfg(not(feature = "test-support"))]
    pub(super) fn saved(&self, _: u64) {}
}

impl super::Voice {
    pub(crate) fn last_save_failed(&self) {
        #[cfg(feature = "test-support")]
        {
            self.probe.views.lock().unwrap().refused = true;
        }
    }
}

#[cfg(feature = "test-support")]
impl super::Voice {
    /// Answers even for a click that changed nothing. Closes without an
    /// answer if the driver stopped taking clicks.
    pub fn clicks_heard(&self) -> oneshot::Receiver<()> {
        heard(self.commands.lock().unwrap().as_ref())
    }

    pub fn notes_heard(&self) -> oneshot::Receiver<()> {
        heard(Some(&self.lines.events))
    }

    /// Last change of choice, and only if shutdown failed to save it,
    /// the view of the last successful save. Zero means the initial state.
    pub fn choice_views(&self) -> (u64, Option<u64>) {
        let views = self.probe.views.lock().unwrap();
        (views.changed, views.refused.then_some(views.saved))
    }
}
