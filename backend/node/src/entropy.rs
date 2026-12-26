//! Where a node takes the random bytes of its keys and names from. A build
//! for people knows only the operating system. Our tests can fix the bytes,
//! so that a seed makes the same records again.
use anyhow::Result;
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Entropy(Source);

enum Source {
    System,
    #[cfg(any(test, feature = "test-support"))]
    Fixed {
        seed: [u8; 32],
        taken: AtomicU64,
    },
}

impl Entropy {
    pub fn system() -> Self {
        Self(Source::System)
    }

    /// Never the same seed twice: a key or nonce would come again. So each
    /// opening of a node needs its own.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixed(seed: [u8; 32]) -> Self {
        Self(Source::Fixed {
            seed,
            taken: AtomicU64::new(0),
        })
    }

    pub(crate) fn bytes<const N: usize>(&self) -> Result<[u8; N]> {
        match &self.0 {
            Source::System => crate::os_bytes(),
            // The mark stands where the bytes are made, so no build can
            // have one without the other.
            #[cfg(any(test, feature = "test-support"))]
            Source::Fixed { seed, taken } => {
                let n = taken.fetch_add(1, Ordering::Relaxed);
                let (_, seed) = std::hint::black_box((lalia_core::fault::TEST_SUPPORT, seed));
                let mut bytes = [0; N];
                let mut hasher = blake3::Hasher::new_keyed(seed);
                hasher.update(&n.to_le_bytes());
                hasher.finalize_xof().fill(&mut bytes);
                Ok(bytes)
            }
        }
    }
}
