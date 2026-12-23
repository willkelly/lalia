//! Lifetime of work owned by a node, including work spawned by another task.
use std::sync::Arc;

use tokio::runtime::{Builder, Handle, Runtime};
use tokio::task::JoinHandle;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

// Reuse the executor's threads and allocator arenas across node lifetimes.
static RUNTIME: tokio::sync::OnceCell<Runtime> = tokio::sync::OnceCell::const_new();

#[derive(Debug)]
pub(crate) struct NodeTasks {
    handle: Handle,
    tracker: TaskTracker,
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

    /// A running blocking job cannot be aborted with its async parent.
    pub(crate) fn blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> JoinHandle<T> {
        self.tracker.spawn_blocking_on(job, &self.handle)
    }

    pub(crate) async fn shutdown(&self) {
        self.tracker.close();
        self.stop.cancel();
        self.tracker.wait().await;
    }
}
