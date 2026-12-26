use super::{Ended, Node, WriterName};
use crate::ChatFeature;
use std::sync::Arc;
use tokio::sync::watch;

impl Node {
    /// Subscribe before asking. Changes to any of the requested answers,
    /// including loss of access and completion of a walk, advance this revision.
    pub fn watch_writer_names(&self) -> watch::Receiver<u64> {
        let mut watch = self.watch_writer_names.clone();
        watch.mark_unchanged();
        watch
    }

    /// The writers visible now, replacing the previous request. Returns one
    /// answer per ID, in order, without reading the disk. Pass [] to stop.
    pub fn writer_names(&self, writers: &[u64]) -> Result<Vec<WriterName>, Ended> {
        let mut state = self.state.lock()?;
        let answers = state.store.writer_names(writers);
        if answers.contains(&WriterName::Pending) && !state.work.writers_failed {
            state.work.writers.notify_one();
        }
        Ok(answers)
    }

    pub(super) fn start_writer_names(self: &Arc<Self>) {
        let Ok(state) = self.state.lock() else { return };
        let asked = state.work.writers.clone();
        drop(state);
        let mut changed = self.watch_writer_names();
        let weak = Arc::downgrade(self);
        self.tasks.spawn(async move {
            loop {
                tokio::select! {
                    () = asked.notified() => {}
                    result = changed.changed() => if result.is_err() { return },
                }
                // Rejoin the back of the writer queue for each page.
                loop {
                    let Some(node) = weak.upgrade() else { return };
                    let more = node.input(read_page).await;
                    match more {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(_) => return,
                    }
                }
            }
        });
    }
}

fn read_page(s: &mut super::State) -> anyhow::Result<bool> {
    if s.work.writers_failed {
        return Ok(false);
    }
    match s
        .store
        .step_writer_names::<ChatFeature>(&s.worker, s.network)
    {
        Ok(more) => Ok(more),
        Err(error) => {
            tracing::warn!(?error, "could not read writer names");
            s.work.writers_failed = true;
            s.retry.fault();
            Ok(false)
        }
    }
}
