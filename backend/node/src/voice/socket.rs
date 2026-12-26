//! The sockets between the core and the sound worker: ours, and the end that
//! the app takes.
#[cfg(unix)]
pub use std::os::unix::net::UnixStream as AppSocket;
#[cfg(unix)]
pub(super) use tokio::net::UnixStream as Socket;

#[cfg(not(unix))]
pub use absent::Socket as AppSocket;
#[cfg(not(unix))]
pub(super) use absent::Socket;

/// No app outside unix has a sound worker, so there is never a socket: every
/// join ends with `Notice::SoundFailed`.
#[cfg(not(unix))]
mod absent {
    use std::io;

    use tokio::io::{Interest, Ready};

    pub enum Socket {}

    impl Socket {
        pub(crate) fn pair() -> io::Result<(Self, Self)> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub(crate) fn into_std(self) -> io::Result<Self> {
            match self {}
        }

        pub(crate) async fn ready(&self, _: Interest) -> io::Result<Ready> {
            match *self {}
        }

        pub(crate) fn try_read(&self, _: &mut [u8]) -> io::Result<usize> {
            match *self {}
        }

        pub(crate) fn try_write(&self, _: &[u8]) -> io::Result<usize> {
            match *self {}
        }

        pub fn into_raw_fd(self) -> i32 {
            match self {}
        }
    }
}
