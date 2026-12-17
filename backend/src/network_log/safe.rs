//! Safe journal framing shared by locked replay and migration. `HELD`
//! marks a withdrawn full local post without a delivery receipt. Its
//! device certificate may no longer be in the directory on reopen.
pub use super::tag::{
    FORWARDED, HELD, PRIVATE_WITNESS, SAFE_POST as POST, SAFE_RECEIPT as RECEIPT, UNVERIFIED,
    WITHDRAWN,
};
pub const STREAM: &str = "network.stream";
