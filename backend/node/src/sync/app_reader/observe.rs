//! Where a test can stop a read.
pub use super::steps::Step;
use super::{Applied, AudienceId, Chunk, Node, Preview, Result, Root, Selection, View, oneshot};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Probe {
    visit: Option<Box<dyn Fn(Step) + Send>>,
}

impl Probe {
    pub(super) fn at(&self, step: Step) {
        if let Some(visit) = &self.visit {
            visit(step);
        }
    }
}

impl View {
    pub fn queue_held(&self) -> bool {
        self.queue.try_lock().is_err()
    }

    pub fn ask_observed(
        &self,
        root: Root,
        visit: impl Fn(Step) + Send + 'static,
    ) -> oneshot::Receiver<Result<Preview>> {
        let probe = Probe {
            visit: Some(Box::new(visit)),
        };
        self.submit(root, probe)
    }
}

impl View<Chunk> {
    pub fn records_observed(
        &self,
        revision: u64,
        package: Vec<u8>,
        format: u32,
        selection: Selection,
        previous: Option<Arc<Applied>>,
        visit: impl Fn(Step) + Send + 'static,
    ) -> oneshot::Receiver<Result<Chunk>> {
        self.records_with(
            revision,
            package,
            format,
            selection,
            previous,
            Probe {
                visit: Some(Box::new(visit)),
            },
        )
    }
}

impl Node {
    /// On a healthy node, once shutdown has closed the trackers.
    pub async fn closing_readers(&self) -> usize {
        self.tasks.closing_readers().await
    }

    /// During shutdown, after all the node's own tasks have ended.
    pub async fn remaining_readers(&self) -> usize {
        self.tasks.remaining_readers().await
    }

    /// Synchronous question on the caller's thread, for peer histories.
    pub fn app_preview(&self, chat: AudienceId, root: Root) -> Result<Preview> {
        self.app_preview_observed(chat, root, |_| true)
    }

    pub fn app_preview_observed(
        &self,
        chat: AudienceId,
        root: Root,
        current: impl Fn(Step) -> bool,
    ) -> Result<Preview> {
        self.read_preview(chat, root, current)
    }
}
