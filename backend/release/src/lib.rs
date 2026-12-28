//! Signed releases of the app and, separately, signed extension packages.
//! See `doc/design/releases.md` and `doc/design/extension-packages.md`.

mod answer;
mod built;
mod keys;
mod manifest;
pub mod package;
mod signature;
#[cfg(unix)]
mod versions;

#[cfg(test)]
mod answer_tests;
#[cfg(test)]
mod manifest_tests;
#[cfg(test)]
mod package_tests;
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
