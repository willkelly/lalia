//! The trusted desktop side of the trial. No Wasm engine or app types.
pub mod profile;

#[cfg(any(feature = "developer", all(unix, feature = "installed")))]
mod launcher;
#[cfg(any(feature = "developer", all(unix, feature = "installed")))]
pub use launcher::*;

/// Across all installed sessions, from preparation through confirmed cleanup.
pub use profile::WORKER_LIMIT;
