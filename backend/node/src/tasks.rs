//! Lifetime of work owned by a node, including work spawned by another task.
use std::cell::Cell;
use std::sync::{Arc, LockResult, Mutex, MutexGuard, OnceLock};

use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::{AbortOnDropHandle, TaskTracker};

// Reuse the executor's threads and allocator arenas across node lifetimes.
static RUNTIME: tokio::sync::OnceCell<Runtime> = tokio::sync::OnceCell::const_new();

thread_local! {
    static CARRIES_PACKETS: Cell<bool> = const { Cell::new(false) };
}

/// Wait for the answer to a question that was put into a queue. `closed` ends
/// when nobody takes from that queue any more: tokio then empties it, but a
/// question can still land in it afterwards, and nobody would ever drop it.
/// None says that there is no answer and that none will come.
///
/// The queue may end only when no question that was taken is still at work.
pub(crate) async fn answer<T>(
    mut reply: oneshot::Receiver<T>,
    closed: impl Future<Output = ()>,
) -> Option<T> {
    tokio::select! {
        biased;
        reply = &mut reply => reply.ok(),
        // It can have come just before the end.
        () = closed => reply.try_recv().ok(),
    }
}

/// Where endpoints and connections run: iroh keeps the work of each in the
/// runtime that made it. Tasks of a node wait here and there for its lock,
/// also while it commits. Packets must not wait with them, so nothing that is
/// spawned here may take that lock. `NodeLock` checks this.
pub(crate) fn network() -> &'static Handle {
    static NETWORK: OnceLock<Runtime> = OnceLock::new();
    NETWORK
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("lalia-network")
                .on_thread_start(|| CARRIES_PACKETS.set(true))
                .enable_all()
                .build()
                .expect("threads for the network")
        })
        .handle()
}

/// The other direction of the check in `NodeLock`: what carries packets must
/// not run on a thread that waits.
pub(crate) fn assert_network() {
    if !CARRIES_PACKETS.get() {
        crate::fault::wrong_thread("a connection was accepted on a thread that waits");
    }
}

/// The node's state, which stays locked during a commit.
pub(crate) struct NodeLock<T>(Mutex<T>);

impl<T> NodeLock<T> {
    pub(crate) fn new(state: T) -> Self {
        Self(Mutex::new(state))
    }

    pub(crate) fn lock(&self) -> LockResult<MutexGuard<'_, T>> {
        if CARRIES_PACKETS.get() {
            crate::fault::wrong_thread("the node's lock was taken on a network thread");
        }
        self.0.lock()
    }

    pub(crate) fn is_poisoned(&self) -> bool {
        self.0.is_poisoned()
    }
}

#[cfg(any(test, feature = "test-support"))]
mod observe {
    impl<T> super::NodeLock<T> {
        pub(crate) fn is_held(&self) -> bool {
            matches!(self.0.try_lock(), Err(std::sync::TryLockError::WouldBlock))
        }
    }

    impl super::NodeTasks {
        pub(crate) async fn closing_readers(&self) -> usize {
            self.stop.cancelled().await;
            assert!(self.readers.is_closed(), "node ended before shutdown");
            self.readers.len()
        }

        pub(crate) async fn remaining_readers(&self) -> usize {
            self.tracker.wait().await;
            self.readers.len()
        }
    }
}

#[derive(Debug)]
pub(crate) struct NodeTasks {
    handle: Handle,
    tracker: TaskTracker,
    readers: TaskTracker,
    stop: CancellationToken,
}

impl NodeTasks {
    pub(crate) async fn launch<T, F>(start: impl FnOnce(Arc<Self>) -> F) -> anyhow::Result<T>
    where
        T: Send + 'static,
        F: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let runtime = RUNTIME
            .get_or_try_init(|| async {
                Builder::new_multi_thread()
                    .worker_threads(1)
                    .thread_name("lalia-node")
                    .enable_all()
                    .build()
            })
            .await?;
        let tasks = Arc::new(Self {
            handle: runtime.handle().clone(),
            tracker: TaskTracker::new(),
            readers: TaskTracker::new(),
            stop: CancellationToken::new(),
        });
        tasks.handle.spawn(start(Arc::clone(&tasks))).await?
    }

    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        // Register before checking for closure, so a racing shutdown either
        // waits for this task or prevents it from starting.
        let tracked = self
            .tracker
            .track_future(self.stop.clone().run_until_cancelled_owned(task));
        if !self.tracker.is_closed() {
            self.handle.spawn(tracked);
        }
    }

    /// Run a job in the network runtime. Shutdown waits for its end, also
    /// when the handle was dropped before.
    pub(crate) fn network<T: Send + 'static>(
        &self,
        job: impl Future<Output = T> + Send + 'static,
    ) -> AbortOnDropHandle<T> {
        AbortOnDropHandle::new(network().spawn(self.tracker.track_future(job)))
    }

    /// The way back for what runs in the network runtime: a job that may take
    /// the node's lock. It goes on when nobody waits for it any more, because
    /// the end of a connection must not drop what is noted about it. Shutdown
    /// waits for its end. The router closes only after that wait, so an answer
    /// can still ask then: such a job does not start.
    pub(crate) fn node<T, F>(&self, job: F) -> impl Future<Output = anyhow::Result<T>> + use<T, F>
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        // Counted first, as in `spawn`.
        let tracked = self.tracker.track_future(job);
        let started = (!self.tracker.is_closed()).then(|| self.handle.spawn(tracked));
        async move { Ok(started.ok_or(crate::sync::AfterStop("closing"))?.await?) }
    }

    /// A running blocking job cannot be aborted with its async parent.
    pub(crate) fn blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> JoinHandle<T> {
        self.tracker.spawn_blocking_on(job, &self.handle)
    }

    /// A caller on its own thread can open a second connection. Register
    /// first, as for `spawn`, and keep this token until the file is closed.
    pub(crate) fn reader(&self) -> Option<impl Drop + use<>> {
        let token = self.readers.token();
        (!self.readers.is_closed() && !self.stop.is_cancelled()).then_some(token)
    }

    /// Drops every task at its next turn. `shutdown` still waits for them.
    pub(crate) fn end(&self) {
        self.stop.cancel();
    }

    pub(crate) async fn shutdown(&self) {
        self.readers.close();
        self.tracker.close();
        self.stop.cancel();
        self.tracker.wait().await;
        // All workers have returned. Only a thread outside the runtime
        // can still have the database open on behalf of this node.
        self.readers.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Poll;

    #[tokio::test]
    async fn an_external_reader_alone_holds_shutdown() {
        let tasks = NodeTasks {
            handle: Handle::current(),
            tracker: TaskTracker::new(),
            readers: TaskTracker::new(),
            stop: CancellationToken::new(),
        };
        let reader = tasks.reader().unwrap();
        let mut closing = std::pin::pin!(tasks.shutdown());
        let first = std::future::poll_fn(|cx| Poll::Ready(closing.as_mut().poll(cx))).await;
        assert!(first.is_pending(), "shutdown passed the only reader");
        assert!(tasks.reader().is_none(), "late reader");
        drop(reader);
        closing.await;
        assert!(tasks.reader().is_none());
    }
}
