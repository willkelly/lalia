//! The state of a node. A panic while it is held leaves it half changed, so
//! nobody may use it again: the program must be started again
//! (`core-tables.md`, PINNED 2026-12-23). The poisoned lock is that fact.
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, MutexGuard, PoisonError};

use tokio::sync::watch;

use super::State;
use crate::tasks::{NodeLock, NodeTasks};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ended;

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Lalia has to be started again")
    }
}

impl std::error::Error for Ended {}

pub(crate) struct Shared {
    state: NodeLock<State>,
    tasks: Arc<NodeTasks>,
    ended: watch::Sender<()>,
}

impl Shared {
    pub(super) fn new(state: State, tasks: Arc<NodeTasks>) -> Self {
        Self {
            state: NodeLock::new(state),
            tasks,
            ended: watch::Sender::new(()),
        }
    }

    pub(crate) fn lock(&self) -> Result<Held<'_>, Ended> {
        let state = self.state.lock().map_err(|_| Ended)?;
        Ok(Held {
            shared: self,
            unwinding: std::thread::panicking(),
            state: Some(state),
        })
    }

    pub(super) fn has_ended(&self) -> bool {
        self.state.is_poisoned()
    }

    pub(super) fn watch_ended(&self) -> watch::Receiver<()> {
        self.ended.subscribe()
    }

    /// Closing must free the profile in every case. The transaction that ran
    /// was rolled back, so the store itself is whole.
    pub(super) fn release_writer(&self) -> anyhow::Result<()> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .store
            .release_writer()
    }
}

pub(crate) struct Held<'a> {
    shared: &'a Shared,
    unwinding: bool,
    state: Option<MutexGuard<'a, State>>,
}

impl Deref for Held<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        self.state.as_deref().expect("held until dropped")
    }
}

impl DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.state.as_deref_mut().expect("held until dropped")
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        // First the lock, so that whoever wakes finds it poisoned.
        self.state = None;
        if std::thread::panicking() && !self.unwinding {
            self.shared.tasks.end();
            self.shared.ended.send_replace(());
        }
    }
}
