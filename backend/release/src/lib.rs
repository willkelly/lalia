//! Signed releases of the app and, separately, signed extension packages.
//! See `doc/design/releases.md` and `doc/design/extension-packages.md`.

mod answer;
mod built;
mod choice;
mod keys;
mod manifest;
pub mod package;
mod signature;
pub mod update;
mod versions;

#[cfg(test)]
mod answer_tests;
#[cfg(unix)]
#[cfg(test)]
mod choice_tests;
#[cfg(test)]
mod manifest_tests;
#[cfg(test)]
mod package_tests;
#[cfg(test)]
mod signature_tests;
#[cfg(unix)]
#[cfg(test)]
mod trust_tests;
#[cfg(test)]
mod update_tests;
#[cfg(unix)]
#[cfg(test)]
mod versions_tests;

pub use answer::Answer;
pub use built::Built;
pub use choice::{Address, Choice, Damaged, Forget, Trust};
pub use keys::{BadKeys, Keys};
pub use manifest::{File, Manifest, Unreadable};
pub use signature::{Refused, open};
pub use versions::{Failed, Versions, no_way_back};
