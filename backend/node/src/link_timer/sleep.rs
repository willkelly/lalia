//! A notice only prompts another reading. The two clocks must also work
//! before the notice gets here, or if the system never sends one.
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Notify;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as platform;
#[cfg(target_os = "macos")]
pub(super) use mac::awake_ns;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

#[derive(Default)]
struct Counter(AtomicU64);

impl Counter {
    fn read(
        &self,
        since_boot_ns: impl FnOnce() -> u64,
        awake_ns: impl FnOnce() -> u64,
    ) -> Duration {
        // A long preemption between calls must never add to time asleep.
        // In this order it can only underestimate it. Keep the best lower
        // bound across both the thread taking clicks and the one taking sound.
        let with = since_boot_ns();
        let without = awake_ns();
        let slept = with.saturating_sub(without);
        let previous = self.0.fetch_max(slept, Ordering::Relaxed);
        Duration::from_nanos(slept.max(previous))
    }
}

struct Wakes(Notify);

impl Wakes {
    fn wait(&self) -> impl Future<Output = ()> + Send + '_ {
        // notify_waiters counts from the creation of Notified. Making this
        // an async fn would lose a wake before the first poll.
        self.0.notified()
    }

    fn wake(&self) {
        self.0.notify_waiters();
    }
}

// Waking is common to every profile. A late callback can safely wake a
// newer wait: it carries no profile pointer and cannot declare a sleep.
#[cfg(any(windows, target_os = "macos"))]
static WAKES: Wakes = Wakes(Notify::const_new());

#[cfg(any(windows, target_os = "macos"))]
pub(super) struct Sleep {
    counter: Counter,
    _listener: Option<platform::Listener>,
}

#[cfg(any(windows, target_os = "macos"))]
impl Sleep {
    pub(super) fn new() -> Self {
        let listener = platform::listen()
            .inspect_err(|error| tracing::warn!(%error, "a sleep of the computer shows only later"))
            .ok();
        let sleep = Self {
            counter: Counter::default(),
            _listener: listener,
        };
        // Prime the lower bound before the first join takes a baseline.
        sleep.slept();
        sleep
    }

    pub(super) fn slept(&self) -> Duration {
        self.counter
            .read(platform::since_boot_ns, platform::awake_ns)
    }

    pub(super) fn woken(&self) -> impl Future<Output = ()> + Send + '_ {
        WAKES.wait()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia_proto::live::slept_between;
    use std::cell::Cell;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::task::{Context, Poll, Wake, Waker};

    #[test]
    fn sleep_counts_without_a_notice_and_only_once() {
        let clock = Counter::default();
        let second = 1_000_000_000;
        let baseline = clock.read(|| 80 * second, || 60 * second);
        assert_eq!(baseline, Duration::from_secs(20));
        // A long gap awake. Nobody has to sample the clocks regularly.
        assert_eq!(clock.read(|| 9080 * second, || 9060 * second), baseline);
        let short = clock.read(|| 9081 * second, || 9060 * second);
        assert!(!slept_between(baseline, short));
        let after = clock.read(|| 9081 * second + 1, || 9060 * second);
        assert!(slept_between(baseline, after));
        assert_eq!(clock.read(|| 9091 * second + 1, || 9070 * second), after);
        // An older sample finishing late must not undo the new baseline.
        assert_eq!(clock.read(|| 80 * second, || 60 * second), after);
        let again = clock.read(|| 9101 * second + 1, || 9080 * second);
        assert!(!slept_between(after, again));
        let second_sleep = clock.read(|| 9161 * second + 1, || 9080 * second);
        assert_eq!(second_sleep - after, Duration::from_secs(60));
        assert!(slept_between(again, second_sleep));
    }

    #[test]
    fn stopping_between_the_reads_is_not_a_sleep() {
        let clock = Counter::default();
        let now = Cell::new(10_000_000_000_u64);
        let tick = || now.replace(now.get() + 4_000_000_000);
        let baseline = clock.read(|| now.get(), || now.get() - 2_000_000_000);
        assert_eq!(clock.read(tick, || tick() - 2_000_000_000), baseline);
        assert_eq!(
            clock.read(|| now.get(), || now.get() - 2_000_000_000),
            baseline
        );
    }

    #[test]
    fn a_wake_reaches_every_current_wait_even_before_poll() {
        #[derive(Default)]
        struct Idle(AtomicBool);
        impl Wake for Idle {
            fn wake(self: Arc<Self>) {
                self.0.store(true, Ordering::Relaxed);
            }
        }

        let wakes = Wakes(Notify::new());
        let idle = Arc::new(Idle::default());
        let waker = Waker::from(idle.clone());
        let mut cx = Context::from_waker(&waker);
        let mut polled = std::pin::pin!(wakes.wait());
        assert_eq!(polled.as_mut().poll(&mut cx), Poll::Pending);
        let unpolled = std::pin::pin!(wakes.wait());
        {
            let cancelled = std::pin::pin!(wakes.wait());
            assert_eq!(cancelled.poll(&mut cx), Poll::Pending);
        }
        assert!(!idle.0.load(Ordering::Relaxed));
        wakes.wake();
        assert!(idle.0.load(Ordering::Relaxed));
        let mut next = std::pin::pin!(wakes.wait());
        assert_eq!(next.as_mut().poll(&mut cx), Poll::Pending);
        assert_eq!(unpolled.poll(&mut cx), Poll::Ready(()));
        assert_eq!(polled.poll(&mut cx), Poll::Ready(()));
        wakes.wake();
        assert_eq!(next.poll(&mut cx), Poll::Ready(()));
    }

    // Drive the actual callback without registering with the OS or putting
    // the machine to sleep. No connection exists to acknowledge here.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_resume_from_the_system_reaches_the_clock() {
        use std::ptr::null_mut;
        let sleep = Sleep {
            counter: Counter::default(),
            _listener: None,
        };
        let wait = std::pin::pin!(sleep.woken());
        #[cfg(windows)]
        windows::power(null_mut(), 0x12, null_mut());
        #[cfg(target_os = "macos")]
        mac::power(null_mut(), 0, 0xe000_0300, null_mut());
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(wait.poll(&mut cx), Poll::Ready(()));
        assert_eq!(std::pin::pin!(sleep.woken()).poll(&mut cx), Poll::Pending);
    }
}
