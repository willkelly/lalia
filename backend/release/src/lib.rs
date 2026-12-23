//! What the owner says about a release of the app, and the check that it was he who said it.
//! See `doc/design/releases.md`.

mod answer;
mod built;
mod keys;
mod manifest;
mod signature;

#[cfg(test)]
mod answer_tests;
#[cfg(test)]
mod manifest_tests;
#[cfg(test)]
mod signature_tests;

pub use answer::Answer;
pub use built::Built;
pub use keys::{BadKeys, Keys};
pub use manifest::{File, Manifest, Unreadable};
pub use signature::{Refused, open};
