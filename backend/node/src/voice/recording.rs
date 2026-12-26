//! Our side of the recording of the app that I share. The other side runs in
//! the app, in a thread of its own (`backend/voice/shared.rs`). It ends when
//! this is dropped. Nothing here waits.
use std::io;
use std::num::NonZeroU64;

use lalia_voice::wire::{Lane, Message, Packet, Reader};
use tokio::io::Interest;

use super::socket::{AppSocket, Socket};
use super::worker::{Now, now};

#[expect(
    clippy::large_enum_variant,
    reason = "one at a time, and it is read at once"
)]
pub(super) enum Said {
    Sound(Packet),
    /// `plays` has changed.
    Plays,
}

pub(super) struct Recording {
    /// Of the choice.
    pub number: u64,
    /// The app has a stream now.
    pub plays: bool,
    socket: Socket,
    reader: Reader,
}

impl Recording {
    /// And the end for the app.
    pub fn open(number: u64) -> io::Result<(Self, AppSocket)> {
        let (socket, far) = Socket::pair()?;
        let new = Self {
            number,
            plays: false,
            socket,
            reader: Reader::new(Lane::Shared),
        };
        Ok((new, far.into_std()?))
    }

    /// Until there may be something for `next`.
    pub async fn ready(&self) -> io::Result<()> {
        self.socket.ready(Interest::READABLE).await.map(drop)
    }

    /// None if it would wait. After an error the recording is gone.
    pub fn next(&mut self) -> io::Result<Option<Said>> {
        let Some(frame) = now(self.reader.read(Now(&self.socket)))? else {
            return Ok(None);
        };
        if Some(frame.generation) != NonZeroU64::new(self.number) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Message::Shared(packet) = frame.message {
            return Ok(Some(Said::Sound(packet)));
        }
        let Message::Plays(plays) = frame.message else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        self.plays = plays;
        Ok(Some(Said::Plays))
    }
}
