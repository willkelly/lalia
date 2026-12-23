//! Lalia clean-slate protocol core (Docs 0–11).
//!
//! Pure, zero-I/O state machines and additive `minicbor` wire records.

pub mod chat;
pub mod dm;
pub mod ids;
pub mod link;
pub mod note;
pub mod personal;
pub mod roster;
pub mod seal;
pub mod sender_keys;
pub mod signer;
pub mod sync;
pub mod sync_gate;
pub mod trust;
pub mod wire;
