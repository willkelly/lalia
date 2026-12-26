//! A detached worker panic can otherwise leave a test waiting indefinitely
//! for a state change, or let it pass after a failed shutdown.
use std::backtrace::Backtrace;
use std::cell::RefCell;
use std::sync::Once;
use std::time::Duration;
use tokio::sync::watch;

// Far more than any test needs. One that waits for nothing must still fail.
const LIMIT: Duration = Duration::from_secs(1800);

thread_local! {
    // The test that this thread works for.
    static OWNER: RefCell<Option<watch::Sender<()>>> = const { RefCell::new(None) };
}

pub async fn shutdown(node: &lalia_node::sync::Node, role: &str) {
    eprintln!("{role}: shutdown begins");
    node.shutdown().await.unwrap();
    eprintln!("{role}: shutdown returned");
}

/// `what` must not wait for anything that the test holds back. If it does, only
/// a limit can tell, and it is far more than this ever needs.
pub async fn ends<T>(what: &str, future: impl Future<Output = T>) -> T {
    let ended = tokio::time::timeout(LIMIT / 15, future).await;
    ended.unwrap_or_else(|_| panic!("no end: {what}"))
}

/// Tests run side by side, so a panic must reach only the test whose runtime
/// owns the thread. No thread outside a runtime may do work for a test.
pub fn run(test: impl Future<Output = ()>) {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            previous(info);
            // Hegel keeps the message of a panic on its own thread to itself.
            eprintln!("{info}\n{}", Backtrace::force_capture());
            let owned = OWNER.try_with(|o| {
                let owner = o.try_borrow().ok()?;
                owner.as_ref().map(|tx| tx.send(()).is_ok())
            });
            if !matches!(owned, Ok(Some(_))) && std::thread::current().name().is_none() {
                eprintln!("a thread without an owner panicked");
                std::process::abort();
            }
        }));
    });
    let (tx, mut panics) = watch::channel(());
    OWNER.set(Some(tx.clone()));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .on_thread_start(move || OWNER.set(Some(tx.clone())))
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::select! {
            biased;
            _ = panics.changed() => panic!("worker panicked; see backtrace above"),
            () = test => {}
            () = tokio::time::sleep(LIMIT) => panic!("no end after {LIMIT:?}"),
        }
    });
    drop(runtime);
    assert!(
        !panics.has_changed().unwrap(),
        "worker panicked during teardown"
    );
}
