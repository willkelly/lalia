//! Monotonic time for retry and handshake deadlines. Wall-clock corrections
//! affect Hello samples only. The keeper waits for one earliest deadline.
use std::pin::Pin;
use std::time::Duration;
#[cfg(target_os = "linux")]
use tokio::io::unix::AsyncFd;
use tokio::time::Instant;

#[cfg(any(windows, target_os = "macos"))]
mod sleep;
#[cfg(not(any(windows, target_os = "macos")))]
#[cfg(test)]
mod sleep;

pub trait LinkClock: Send + Sync {
    fn now(&self) -> u64;
    fn until(&self, due_ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
    fn jitter(&self) -> u8;
    /// In microseconds, since any moment. A player that shows a film counts on
    /// the same clock.
    fn micros(&self) -> i64 {
        i64::try_from(self.now())
            .unwrap_or(i64::MAX)
            .saturating_mul(1000)
    }
    /// How long the computer has slept since it started. No signal is needed
    /// for it, so it also shows a sleep that nobody announced.
    fn slept(&self) -> Duration {
        Duration::ZERO
    }
    /// Ends when the computer wakes, or for less. It waits from this call
    /// on, not from the first poll.
    fn woken(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::pending())
    }
}

pub(crate) struct System {
    epoch: Instant,
    seed: [u8; 32],
    sequence: std::sync::atomic::AtomicU64,
    #[cfg(any(windows, target_os = "macos"))]
    sleep: sleep::Sleep,
}

impl System {
    pub(crate) fn new() -> anyhow::Result<Self> {
        Ok(Self {
            epoch: Instant::now(),
            seed: crate::os_bytes()?,
            sequence: Default::default(),
            #[cfg(any(windows, target_os = "macos"))]
            sleep: sleep::Sleep::new(),
        })
    }
}

impl LinkClock for System {
    fn now(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn until(&self, due_ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(tokio::time::sleep_until(
            self.epoch + Duration::from_millis(due_ms),
        ))
    }

    fn jitter(&self) -> u8 {
        let index = self
            .sequence
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        blake3::keyed_hash(&self.seed, &index.to_le_bytes()).as_bytes()[0]
    }

    // Player::emit timestamps positions with GLib's g_get_monotonic_time.
    // Use its origin too: elapsed time since opening the profile would
    // make every picture look late. Only the time since joining goes out.
    #[cfg(target_os = "linux")]
    fn micros(&self) -> i64 {
        use rustix::time::{ClockId, clock_gettime};
        let now = clock_gettime(ClockId::Monotonic);
        now.tv_sec * 1_000_000 + now.tv_nsec / 1000
    }

    #[cfg(target_os = "macos")]
    fn micros(&self) -> i64 {
        // CLOCK_UPTIME_RAW is mach_absolute_time in nanoseconds.
        i64::try_from(sleep::awake_ns() / 1000).unwrap()
    }

    #[cfg(windows)]
    fn micros(&self) -> i64 {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn QueryPerformanceCounter(counter: *mut i64) -> i32;
            fn QueryPerformanceFrequency(frequency: *mut i64) -> i32;
        }
        let (mut ticks, mut frequency) = (0, 0);
        // SAFETY: each output is a writable LARGE_INTEGER. Windows XP and
        // later guarantee the counter and its frequency are available.
        unsafe {
            assert_ne!(QueryPerformanceFrequency(&mut frequency), 0);
            assert_ne!(QueryPerformanceCounter(&mut ticks), 0);
        }
        i64::try_from(i128::from(ticks) * 1_000_000 / i128::from(frequency)).unwrap()
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn slept(&self) -> Duration {
        self.sleep.slept()
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn woken(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.sleep.woken())
    }

    #[cfg(target_os = "linux")]
    fn slept(&self) -> Duration {
        use rustix::time::{ClockId, clock_gettime};
        let [with, without] = [ClockId::Boottime, ClockId::Monotonic]
            .map(|clock| Duration::try_from(clock_gettime(clock)).unwrap_or_default());
        with.saturating_sub(without)
    }

    #[cfg(target_os = "linux")]
    fn woken(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let timer = wake_timer();
        Box::pin(async move {
            match timer {
                Ok(timer) if timer.readable().await.is_ok() => {}
                Ok(_) => std::future::pending().await,
                Err(error) => {
                    tracing::warn!(%error, "a sleep of the computer shows only later");
                    std::future::pending().await
                }
            }
        })
    }
}

/// Linux ends a wait for the time of day when that jumps against the time
/// awake. It does after each sleep, and when somebody sets the clock.
#[cfg(target_os = "linux")]
fn wake_timer() -> std::io::Result<AsyncFd<std::os::fd::OwnedFd>> {
    use rustix::time::*;
    let timer = timerfd_create(
        TimerfdClockId::Realtime,
        TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC,
    )?;
    let at = |tv_sec| Timespec { tv_sec, tv_nsec: 0 };
    let never = Itimerspec {
        it_interval: at(0),
        it_value: at(i64::MAX),
    };
    let flags = TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET;
    timerfd_settime(&timer, flags, &never)?;
    let readable = tokio::io::Interest::READABLE;
    // SAFETY: the timer is ours alone and stays open for as long as this.
    // Tokio calls its form without `unsafe` unsound.
    Ok(unsafe { AsyncFd::register_with_interest(timer, readable) }?)
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use super::*;

    /// A test cannot put the computer to sleep. This only shows that Linux
    /// takes the timer and that nothing ends it at once.
    #[tokio::test]
    async fn no_wake_without_a_sleep() {
        let timer = wake_timer().unwrap();
        let ready = timer.readable();
        tokio::select! {
            biased;
            _ = ready => panic!("nobody slept"),
            () = tokio::task::yield_now() => {}
        }
    }
}
