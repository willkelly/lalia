//! Call the same native exports as the player.
pub use transport::{read, take};

#[cfg(not(all(target_os = "macos", feature = "mac-films")))]
mod transport {
    use std::io::{Read, Write};
    use std::os::fd::{FromRawFd, OwnedFd, RawFd};
    use std::os::unix::net::UnixStream;

    unsafe extern "C" {
        safe fn lalia_take_film(session: u64, film: u32) -> RawFd;
    }

    pub fn take(session: u64, film: u32) -> Option<UnixStream> {
        let socket = lalia_take_film(session, film);
        // SAFETY: a socket is given to its first caller only, which is this one.
        let socket = (socket >= 0).then(|| unsafe { OwnedFd::from_raw_fd(socket) })?;
        let player = UnixStream::from(socket);
        player.set_nonblocking(false).unwrap();
        Some(player)
    }

    pub fn read(player: &mut UnixStream, offset: u64, len: u32) -> std::io::Result<Vec<u8>> {
        player.write_all(&[offset.to_le_bytes().as_slice(), &len.to_le_bytes()].concat())?;
        let mut piece = vec![0; len as usize];
        player.read_exact(&mut piece).map(|()| piece)
    }
}

#[cfg(all(target_os = "macos", feature = "mac-films"))]
mod transport {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct Stream {
        state: *mut c_void,
        request: unsafe extern "C" fn(*mut c_void, u64, u32) -> bool,
        receive_exact: unsafe extern "C" fn(*mut c_void, *mut u8, u32) -> bool,
        interrupt: unsafe extern "C" fn(*mut c_void),
        release: unsafe extern "C" fn(*mut c_void),
    }

    unsafe extern "C" {
        safe fn lalia_take_film_stream(session: u64, film: u32) -> Stream;
    }

    pub fn take(session: u64, film: u32) -> Option<Stream> {
        let stream = lalia_take_film_stream(session, film);
        (!stream.state.is_null()).then_some(stream)
    }

    pub fn read(player: &mut Stream, offset: u64, len: u32) -> std::io::Result<Vec<u8>> {
        let mut piece = vec![0; len as usize];
        // SAFETY: exclusive access until drop, with len bytes for the answer.
        let ok = unsafe {
            (player.request)(player.state, offset, len)
                && (player.receive_exact)(player.state, piece.as_mut_ptr(), len)
        };
        ok.then_some(piece)
            .ok_or_else(|| std::io::Error::other("film closed"))
    }

    impl Drop for Stream {
        fn drop(&mut self) {
            if !self.state.is_null() {
                // SAFETY: the player has finished all its reads.
                unsafe {
                    (self.interrupt)(self.state);
                    (self.release)(self.state);
                }
            }
        }
    }
}
