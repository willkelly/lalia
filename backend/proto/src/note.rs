//! One-way streams between two linked devices, beside sync. A stream begins
//! with a byte for its kind, and a kind that a reader does not know is
//! stopped and ignored.
//!
//! A stream of notes lasts as long as the Link. If it ends earlier or cannot
//! be read, the Link ends too and starts again, so neither side keeps an old
//! picture of the other.
use minicbor::Encode;

use crate::link::FrameError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Live,
    Files,
    /// A group of pictures of a shared screen. It is no stream of notes and
    /// may end at any time.
    Pictures,
}

impl Kind {
    pub fn code(self) -> u8 {
        match self {
            Self::Live => 0,
            Self::Files => 1,
            Self::Pictures => 2,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Live),
            1 => Some(Self::Files),
            2 => Some(Self::Pictures),
            _ => None,
        }
    }
}

/// Includes the prefix. Leaves room for fields of future senders.
pub const MAX_NOTE_BYTES: usize = 4096;

/// A note as it is sent: four bytes of length and the body.
pub fn frame(note: impl Encode<()>) -> Result<Vec<u8>, FrameError> {
    let mut raw = vec![0; 4];
    minicbor::encode(note, &mut raw)?;
    if raw.len() > MAX_NOTE_BYTES {
        return Err(FrameError::TooLarge);
    }
    let len = u32::try_from(raw.len() - 4).map_err(|_| FrameError::TooLarge)?;
    raw[..4].copy_from_slice(&len.to_be_bytes());
    Ok(raw)
}

/// Check the prefix before allocating or waiting for the body.
pub fn body_length(prefix: [u8; 4]) -> Result<usize, FrameError> {
    let len = usize::try_from(u32::from_be_bytes(prefix)).map_err(|_| FrameError::TooLarge)?;
    match len {
        0 => Err(FrameError::Malformed),
        _ if len > MAX_NOTE_BYTES - 4 => Err(FrameError::TooLarge),
        _ => Ok(len),
    }
}
