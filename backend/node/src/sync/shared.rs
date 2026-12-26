//! The state of a node. A panic while it is held leaves it half changed, so
//! nobody may use it again: the program must be started again
//! (`core-tables.md`, PINNED 2026-12-23). The poisoned lock is that fact.
//! The same end comes when the store turns out to be damaged (`sync-3h.md`).
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError};

use tokio::sync::watch;

use super::State;
use crate::tasks::{NodeLock, NodeTasks};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The program has a fault.
    Fault,
    /// The store cannot be trusted. The person decides what happens to it.
    Unreadable,
}

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fault => f.write_str("Lalia has to be started again"),
            Self::Unreadable => lalia_core::Unreadable.fmt(f),
        }
    }
}

impl std::error::Error for Ended {}

/// The node was stopped before this step. Only its end, so nobody logs it.
#[derive(Debug)]
pub(crate) struct AfterStop(pub(crate) &'static str);

impl std::fmt::Display for AfterStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for AfterStop {}

pub(crate) fn is_failure(error: &anyhow::Error) -> bool {
    !error.is::<AfterStop>()
}

pub(crate) struct Shared {
    state: NodeLock<State>,
    tasks: Arc<NodeTasks>,
    unreadable: AtomicBool,
    ended: watch::Sender<()>,
}

#[cfg(any(test, feature = "test-support"))]
mod observe {
    impl super::Shared {
        pub(in crate::sync) fn is_held(&self) -> bool {
            self.state.is_held()
        }
    }
}

impl Shared {
    pub(super) fn new(state: State, tasks: Arc<NodeTasks>) -> Self {
        Self {
            state: NodeLock::new(state),
            tasks,
            unreadable: AtomicBool::new(false),
            ended: watch::Sender::new(()),
        }
    }

    pub(crate) fn lock(&self) -> Result<Held<'_>, Ended> {
        let state = self.state.lock();
        // Set while the lock was held, so nobody comes in behind it.
        if let Some(ended) = self.ended() {
            return Err(ended);
        }
        let state = state.map_err(|_| Ended::Fault)?;
        Ok(Held {
            shared: self,
            unwinding: std::thread::panicking(),
            state: Some(state),
        })
    }

    pub(super) fn ended(&self) -> Option<Ended> {
        // Damage can also be what a fault came from.
        if self.unreadable.load(Ordering::Acquire) {
            Some(Ended::Unreadable)
        } else {
            (self.state.is_poisoned()).then_some(Ended::Fault)
        }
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
        // Whoever found the damage may not have passed it on: a rebuild reads
        // on, and a session only closes.
        let unreadable = (self.state.as_ref()).is_some_and(|s| s.store.is_unreadable());
        if unreadable {
            self.shared.unreadable.store(true, Ordering::Release);
        }
        // First the lock, so that whoever wakes finds it poisoned.
        self.state = None;
        if unreadable || std::thread::panicking() && !self.unwinding {
            self.shared.tasks.end();
            self.shared.ended.send_replace(());
        }
    }
}
