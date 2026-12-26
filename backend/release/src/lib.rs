//! What the owner says about a release of the app, and the check that it was he who said it.
//! See `doc/design/releases.md`.

mod answer;
mod built;
mod keys;
mod manifest;
mod signature;
#[cfg(unix)]
mod versions;

#[cfg(test)]
mod answer_tests;
#[cfg(test)]
mod manifest_tests;
#[cfg(test)]
mod signature_tests;
#[cfg(unix)]
#[cfg(test)]
mod versions_tests;

pub use answer::Answer;
pub use built::Built;
pub use keys::{BadKeys, Keys};
pub use manifest::{File, Manifest, Unreadable};
pub use signature::{Refused, open};
#[cfg(unix)]
pub use versions::{Failed, Versions, no_way_back};

/// Only the Linux download has a starter that goes back.
#[cfg(not(unix))]
pub fn no_way_back() -> std::io::Result<()> {
    Ok(())
}
