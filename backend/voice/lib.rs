//! Shared 48 kHz voice processing. All clocks here count mono samples.

pub const RATE: usize = 48_000;
pub const BLOCK: usize = RATE / 100;
pub const FRAME: usize = 2 * BLOCK;
/// Bytes in a packet with the sound of a shared app.
pub const SHARED: usize = 320;

#[cfg(feature = "opus")]
pub mod codec;
#[cfg(feature = "opus")]
mod engine;
#[cfg(feature = "opus")]
pub mod jitter;
pub mod line;
pub mod mix;
pub mod noise;
pub mod rate;
#[cfg(feature = "opus")]
mod reference;
#[cfg(feature = "opus")]
mod shared;
pub mod wire;
