//! The films of one session, between the app that asks and the player that
//! reads. The app holds only a number: a socket is given to the player once,
//! and a second answer to the same number is "nothing".
use std::collections::BTreeMap;
use std::os::fd::{IntoRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;

use lalia_node::FileKey;
use lalia_node::film::{FilmSource, Loaded, serve};
use tokio::sync::watch;
use tokio::task::JoinHandle;

struct Film {
    /// Until the player takes it.
    socket: Option<UnixStream>,
    /// Ends once nobody reads the film any more.
    read: Option<(FileKey, JoinHandle<()>)>,
    loaded: watch::Receiver<Loaded>,
    size: u64,
}

#[derive(Default)]
pub(crate) struct Films(Mutex<(u32, BTreeMap<u32, Film>)>);

impl Films {
    fn with<T>(&self, run: impl FnOnce(&mut u32, &mut BTreeMap<u32, Film>) -> T) -> T {
        let mut films = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (last, open) = &mut *films;
        run(last, open)
    }

    /// Call this inside the runtime.
    pub fn add(&self, key: FileKey, source: impl FilmSource) -> std::io::Result<u32> {
        let (loaded, size) = (source.loaded(), source.size());
        let (socket, read) = serve(source)?;
        Ok(self.with(|last, open| {
            *last += 1;
            let film = Film {
                socket: Some(socket),
                read: Some((key, read)),
                loaded,
                size,
            };
            open.insert(*last, film);
            *last
        }))
    }

    pub fn take(&self, id: u32) -> Option<UnixStream> {
        self.with(|_, open| open.get_mut(&id)?.socket.take())
    }

    /// Once: whoever waits for the end of a film waits for all of it.
    pub fn read(&self, id: u32) -> Option<(FileKey, JoinHandle<()>)> {
        self.with(|_, open| open.get_mut(&id)?.read.take())
    }

    /// What of a film is here, and its size.
    pub fn loaded(&self, id: u32) -> Option<(watch::Receiver<Loaded>, u64)> {
        self.with(|_, open| {
            let film = open.get(&id)?;
            Some((film.loaded.clone(), film.size))
        })
    }

    pub fn forget(&self, id: u32) {
        self.with(|_, open| open.remove(&id));
    }
}

/// The player in the app takes the socket of a film. It is the player's from
/// here on. -1 if it is gone already.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_take_film(session: u64, film: u32) -> RawFd {
    crate::api::files::take_film(session, film).map_or(-1, IntoRawFd::into_raw_fd)
}
