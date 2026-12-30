//! Lalia clean-slate protocol core (Docs 0–11).
//!
//! Pure, zero-I/O state machines and additive `minicbor` wire records.

#[cfg(feature = "keys")]
pub mod app;
pub mod chat;
pub mod dm;
#[cfg(feature = "keys")]
pub mod files;
pub mod folders;
pub mod ids;
#[cfg(feature = "keys")]
pub mod link;
#[cfg(feature = "keys")]
pub mod live;
pub mod mirror;
#[cfg(feature = "keys")]
pub mod note;
pub mod notes;
pub mod origin;
#[cfg(feature = "keys")]
pub mod page;
#[cfg(feature = "keys")]
pub mod personal;
pub mod roster;
#[cfg(feature = "keys")]
pub mod seal;
#[cfg(feature = "keys")]
pub mod sender_keys;
pub mod service;
pub mod signer;
#[cfg(feature = "keys")]
pub mod sync;
#[cfg(feature = "keys")]
pub mod sync_gate;
#[cfg(feature = "keys")]
pub mod trust;
pub mod wire;

/// Both App operations and Chat attribution use the same package identity.
fn valid_package(bytes: &[u8]) -> bool {
    let Some(name) = bytes.get(32..) else {
        return false;
    };
    (1..=32).contains(&name.len())
        && name[0].is_ascii_lowercase()
        && name
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}
