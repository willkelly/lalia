//! The films of one session, between the app that asks and the player that
//! reads. The app holds only a number: a stream is given to the player once,
//! and a second answer to the same number is "nothing".
use std::collections::BTreeMap;
#[cfg(all(unix, not(all(target_os = "macos", feature = "mac-films"))))]
use std::os::fd::{IntoRawFd, RawFd};
#[cfg(all(unix, not(all(target_os = "macos", feature = "mac-films"))))]
pub(crate) use std::os::unix::net::UnixStream as Endpoint;
use std::sync::Mutex;

use lalia_node::FileKey;
use lalia_node::film::{FilmSource, Loaded};
use tokio::sync::watch;
use tokio::task::JoinHandle;

#[cfg(any(windows, test, all(target_os = "macos", feature = "mac-films")))]
mod stream;
#[cfg(any(windows, all(target_os = "macos", feature = "mac-films")))]
pub(crate) use stream::Endpoint;

struct Film {
    /// Until the player takes it.
    endpoint: Option<Endpoint>,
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
        #[cfg(all(target_os = "macos", feature = "mac-films"))]
        let (endpoint, read) = lalia_node::film::serve_in_memory(source);
        #[cfg(not(all(target_os = "macos", feature = "mac-films")))]
        let (endpoint, read) = lalia_node::film::serve(source)?;
        #[cfg(any(windows, all(target_os = "macos", feature = "mac-films")))]
        let endpoint = Endpoint::new(endpoint, read.abort_handle());
        Ok(self.with(|last, open| {
            *last += 1;
            let film = Film {
                endpoint: Some(endpoint),
                read: Some((key, read)),
                loaded,
                size,
            };
            open.insert(*last, film);
            *last
        }))
    }

    pub fn take(&self, id: u32) -> Option<Endpoint> {
        self.with(|_, open| open.get_mut(&id)?.endpoint.take())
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
#[cfg(all(unix, not(all(target_os = "macos", feature = "mac-films"))))]
#[unsafe(no_mangle)]
pub extern "C" fn lalia_take_film(session: u64, film: u32) -> RawFd {
    crate::api::files::take_film(session, film).map_or(-1, IntoRawFd::into_raw_fd)
}
