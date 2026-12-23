//! Monotonic time for retry and handshake deadlines. Wall-clock corrections
//! affect Hello samples only. The keeper waits for one earliest deadline.
use std::pin::Pin;
use std::time::Duration;
use tokio::time::Instant;

pub trait LinkClock: Send + Sync {
    fn now(&self) -> u64;
    fn until(&self, due_ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
    fn jitter(&self) -> u8;
}

pub(crate) struct System {
    epoch: Instant,
    seed: [u8; 32],
    sequence: std::sync::atomic::AtomicU64,
}

impl System {
    pub(crate) fn new() -> anyhow::Result<Self> {
        Ok(Self {
            epoch: Instant::now(),
            seed: crate::os_bytes()?,
            sequence: Default::default(),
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
}
