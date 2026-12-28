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

#[cfg(not(any(test, feature = "test-support")))]
mod observe {
    #[derive(Debug, Default)]
    pub(super) struct Panics;

    impl Panics {
        pub(super) fn watch<F>(&self, job: F) -> F {
            job
        }

        pub(super) fn blocking<F>(&self, job: F) -> F {
            job
        }

        pub(super) fn check(&self) {}
    }
}

#[cfg(any(test, feature = "test-support"))]
mod observe {
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};

    /// The executors serve many tests. Remember failures with the node, even
    /// when the caller dropped the handle. Keep no completed jobs alive.
    #[derive(Clone, Debug, Default)]
    pub(super) struct Panics(Arc<Mutex<Vec<String>>>);

    impl Panics {
        fn run<T>(&self, job: impl FnOnce() -> T) -> T {
            catch_unwind(AssertUnwindSafe(job)).unwrap_or_else(|why| {
                let text = why
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| why.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("non-text panic");
                self.0.lock().unwrap().push(text.to_owned());
                resume_unwind(why)
            })
        }

        pub(super) fn watch<F: Future>(&self, job: F) -> impl Future<Output = F::Output> + use<F> {
            Watched {
                panics: self.clone(),
                job: Some(Box::pin(job)),
            }
        }

        pub(super) fn blocking<T, F>(&self, job: F) -> impl FnOnce() -> T + use<T, F>
        where
            F: FnOnce() -> T,
        {
            let panics = self.clone();
            move || panics.run(job)
        }

        pub(super) fn check(&self) {
            let errors = std::mem::take(&mut *self.0.lock().unwrap());
            assert!(errors.is_empty(), "node tasks panicked: {errors:?}");
        }
    }

    // An aborted network task need never be polled again. Check the drop
    // as well, even when the caller has already given up its handle.
    struct Watched<F> {
        panics: Panics,
        job: Option<Pin<Box<F>>>,
    }

    impl<F: Future> Future for Watched<F> {
        type Output = F::Output;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
            let Self { panics, job } = self.get_mut();
            panics.run(|| job.as_mut().unwrap().as_mut().poll(cx))
        }
    }

    impl<F> Drop for Watched<F> {
        fn drop(&mut self) {
            self.panics.run(|| drop(self.job.take()));
        }
    }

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
    panics: observe::Panics,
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
            panics: Default::default(),
        });
        tasks.handle.spawn(start(Arc::clone(&tasks))).await?
    }

    fn track<F: Future>(&self, job: F) -> impl Future<Output = F::Output> + use<F> {
        // Record the failure before the tracker releases the shutdown waiter.
        self.tracker.track_future(self.panics.watch(job))
    }

    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        // Register before checking for closure, so a racing shutdown either
        // waits for this task or prevents it from starting.
        let tracked = self.track(self.stop.clone().run_until_cancelled_owned(task));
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
        AbortOnDropHandle::new(network().spawn(self.track(job)))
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
        let tracked = self.track(job);
        let started = (!self.tracker.is_closed()).then(|| self.handle.spawn(tracked));
        async move { Ok(started.ok_or(crate::sync::AfterStop("closing"))?.await?) }
    }

    /// A running blocking job cannot be aborted with its async parent.
    pub(crate) fn blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> JoinHandle<T> {
        self.tracker
            .spawn_blocking_on(self.panics.blocking(job), &self.handle)
    }

    /// A caller on its own thread can open a second connection. Register
    /// first, as for `spawn`, and keep this token until the file is closed.
    pub(crate) fn reader(&self) -> Option<impl Drop + use<>> {
        let token = self.readers.token();
        (!self.readers.is_closed() && !self.stop.is_cancelled()).then_some(token)
    }

    /// Drops every task at its next turn. `drain` still waits for them.
    pub(crate) fn end(&self) {
        self.stop.cancel();
    }

    pub(crate) async fn drain(&self) {
        self.readers.close();
        self.tracker.close();
        self.stop.cancel();
        self.tracker.wait().await;
        // All workers have returned. Only a thread outside the runtime
        // can still have the database open on behalf of this node.
        self.readers.wait().await;
    }

    pub(crate) fn check_panics(&self) {
        self.panics.check();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Poll;

    impl NodeTasks {
        pub(crate) async fn shutdown(&self) {
            self.drain().await;
            self.check_panics();
        }
    }

    fn tasks() -> NodeTasks {
        NodeTasks {
            handle: Handle::current(),
            tracker: TaskTracker::new(),
            readers: TaskTracker::new(),
            stop: CancellationToken::new(),
            panics: Default::default(),
        }
    }

    #[tokio::test]
    async fn an_external_reader_alone_holds_shutdown() {
        let tasks = tasks();
        let reader = tasks.reader().unwrap();
        let mut closing = std::pin::pin!(tasks.shutdown());
        let first = std::future::poll_fn(|cx| Poll::Ready(closing.as_mut().poll(cx))).await;
        assert!(first.is_pending(), "shutdown passed the only reader");
        assert!(tasks.reader().is_none(), "late reader");
        drop(reader);
        closing.await;
        assert!(tasks.reader().is_none());
    }

    #[tokio::test]
    async fn only_the_owning_node_reports_panics_after_handles_are_dropped() {
        use n0_future::FutureExt;
        use std::future::pending;
        use std::panic::AssertUnwindSafe;

        struct Fault;
        impl Drop for Fault {
            fn drop(&mut self) {
                panic!("fault on cancellation");
            }
        }

        let (owner, other) = (tasks(), tasks());
        let (started, ready) = oneshot::channel();
        owner.spawn(async move {
            started.send(()).unwrap();
            panic!("detached fault");
        });
        ready.await.unwrap();
        drop(owner.node(async { panic!("node fault") }));
        let fault = Fault;
        drop(owner.network(async move {
            let _fault = fault;
            pending::<()>().await;
        }));
        drop(other.network(pending::<()>()));
        other.spawn(pending());
        other.shutdown().await;
        let error = AssertUnwindSafe(owner.shutdown())
            .catch_unwind()
            .await
            .expect_err("lost task failures");
        let text = error.downcast::<String>().unwrap();
        for fault in ["detached fault", "node fault", "fault on cancellation"] {
            assert!(text.contains(fault), "{text}");
        }
    }
}
