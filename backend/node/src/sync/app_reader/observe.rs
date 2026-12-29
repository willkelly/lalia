//! Where a test can stop a read.
pub use super::steps::Step;
use super::{
    Applied, AudienceId, Chunk, Lists, Node, Operation, Preview, Result, Root, Selection, Update,
    View, oneshot,
};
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

impl super::dated::Calendar {
    pub fn month_observed(
        &self,
        revision: u64,
        range: super::dated::Range,
        visit: impl Fn(Step) + Send + 'static,
    ) -> oneshot::Receiver<Result<super::dated::Page>> {
        self.read_month(
            revision,
            range,
            Probe {
                visit: Some(Box::new(visit)),
            },
        )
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

impl View<Lists> {
    pub fn select_observed(
        &self,
        revision: u64,
        want: Selection,
        visit: impl Fn(Step) + Send + 'static,
    ) -> oneshot::Receiver<Result<Lists>> {
        self.read_lists(
            revision,
            want,
            None,
            Probe {
                visit: Some(Box::new(visit)),
            },
            |(lists, _)| lists,
        )
    }
}

impl View<Update> {
    pub fn follow_observed(
        &self,
        revision: u64,
        want: Selection,
        previous: Option<Arc<Applied>>,
        visit: impl Fn(Step) + Send + 'static,
    ) -> oneshot::Receiver<Result<Update>> {
        self.read_lists(
            revision,
            want,
            previous,
            Probe {
                visit: Some(Box::new(visit)),
            },
            std::convert::identity,
        )
    }
}

impl View<Chunk> {
    pub fn begin_observed(
        &self,
        revision: u64,
        want: Selection,
        previous: Option<Arc<Applied>>,
        target: fn(&Operation) -> Option<Root>,
        visit: impl Fn(Step) + Send + 'static,
    ) -> oneshot::Receiver<Result<Chunk>> {
        self.begin_with(
            revision,
            want,
            previous,
            Some(target),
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
