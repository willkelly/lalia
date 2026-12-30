//! The trusted desktop side of the trial. No Wasm engine or app types.
pub mod profile;

#[cfg(all(feature = "installed", any(test, windows)))]
mod policy;

#[cfg(any(feature = "developer", feature = "installed"))]
mod launcher;
#[cfg(any(feature = "developer", feature = "installed"))]
pub use launcher::*;

/// Across all installed sessions, from preparation through confirmed cleanup.
pub use profile::WORKER_LIMIT;
