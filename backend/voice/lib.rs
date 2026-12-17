//! Shared 48 kHz voice processing. All clocks here count mono samples.

pub const RATE: usize = 48_000;
pub const BLOCK: usize = RATE / 100;
pub const FRAME: usize = 2 * BLOCK;

#[cfg(feature = "opus")]
mod capture;
#[cfg(feature = "opus")]
pub mod codec;
#[cfg(feature = "opus")]
mod engine;
#[cfg(feature = "opus")]
pub mod jitter;
pub mod mix;
pub mod rate;
pub mod wire;
