//! Lalia clean-slate protocol core (Docs 0–11).
//!
//! Pure, zero-I/O state machines and additive `minicbor` wire records.

pub mod chat;
pub mod dm;
#[cfg(feature = "keys")]
pub mod files;
pub mod ids;
#[cfg(feature = "keys")]
pub mod link;
#[cfg(feature = "keys")]
pub mod note;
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
