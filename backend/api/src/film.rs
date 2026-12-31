//! The films of one session, between the app that asks and the player that
//! reads. The app holds only a number: a stream is given to the player once,
//! and a second answer to the same number is "nothing".
use std::collections::BTreeMap;
#[cfg(all(unix, not(all(target_os = "macos", feature = "mac-films"))))]
use std::os::fd::{IntoRawFd, RawFd};
#[cfg(all(unix, not(all(target_os = "macos", feature = "mac-films"))))]
pub(crate) use std::os::unix::net::UnixStream as Endpoint;
use std::sync::{Arc, Mutex, MutexGuard};

use lalia_node::film::{FilmIndex, FilmSource, Loaded};
use lalia_node::sync::files::FilmClick;
use lalia_node::{BlobHash, FileKey};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

#[cfg(any(windows, test, all(target_os = "macos", feature = "mac-films")))]
mod stream;
#[cfg(any(windows, all(target_os = "macos", feature = "mac-films")))]
pub(crate) use stream::Endpoint;
mod subtitles;
pub(crate) use subtitles::Subtitles;

pub(crate) struct Reading {
    pub key: FileKey,
    pub content: Option<(BlobHash, u64)>,
    pub task: JoinHandle<()>,
}

struct Film {
    /// Until the player takes it.
    endpoint: Option<Endpoint>,
    /// Ends once nobody reads the film any more.
    read: Option<Reading>,
    /// Independent of the one caller waiting for the end of the film.
    index: Option<watch::Sender<Arc<FilmIndex>>>,
    loaded: watch::Receiver<Loaded>,
    size: u64,
}

pub(crate) struct Films<T = FilmClick>(Mutex<Table<T>>);

/// A number moves from prepared to waiting to ready, never back. Dropping
/// one number never cancels another opening of the same file.
struct Table<T> {
    closed: bool,
    last: u32,
    prepared: BTreeMap<u32, T>,
    waiting: BTreeMap<u32, oneshot::Sender<()>>,
    ready: BTreeMap<u32, Film>,
}

impl<T> Default for Films<T> {
    fn default() -> Self {
        Self(Mutex::new(Table {
            closed: false,
            last: 0,
            prepared: BTreeMap::new(),
            waiting: BTreeMap::new(),
            ready: BTreeMap::new(),
        }))
    }
}

pub(crate) struct Opening<'a, T> {
    films: &'a Films<T>,
    id: u32,
    pub dropped: oneshot::Receiver<()>,
}

impl<T> Films<T> {
    fn table(&self) -> MutexGuard<'_, Table<T>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn prepare(&self, click: impl FnOnce(u32) -> T) -> Result<u32, String> {
        let mut table = self.table();
        if table.closed {
            return Err("the session has closed".into());
        }
        let id = table.last.checked_add(1).ok_or("too many films")?;
        table.last = id;
        table.prepared.insert(id, click(id));
        Ok(id)
    }

    pub fn claim(&self, id: u32) -> Result<(T, Opening<'_, T>), String> {
        let mut table = self.table();
        let play = table.prepared.remove(&id).ok_or("unknown film opening")?;
        let (send, dropped) = oneshot::channel();
        table.waiting.insert(id, send);
        Ok((
            play,
            Opening {
                films: self,
                id,
                dropped,
            },
        ))
    }

    pub fn close(&self) {
        let mut table = self.table();
        table.closed = true;
        table.prepared.clear();
        table.waiting.clear();
        table.ready.clear();
    }

    pub fn release(&self, id: u32) {
        let mut table = self.table();
        table.prepared.remove(&id);
        // Dropping the sender wakes do_film even before the first byte.
        table.waiting.remove(&id);
        if table
            .ready
            .get(&id)
            .is_some_and(|film| film.endpoint.is_some())
        {
            table.ready.remove(&id);
        }
    }

    pub fn take(&self, id: u32) -> Option<Endpoint> {
        self.table().ready.get_mut(&id)?.endpoint.take()
    }

    /// Once: whoever waits for the end of a film waits for all of it.
    pub fn read(&self, id: u32) -> Option<Reading> {
        self.table().ready.get_mut(&id)?.read.take()
    }

    /// What of a film is here, and its size.
    pub fn loaded(&self, id: u32) -> Option<(watch::Receiver<Loaded>, u64)> {
        let table = self.table();
        let film = table.ready.get(&id)?;
        Some((film.loaded.clone(), film.size))
    }

    pub fn forget(&self, id: u32) {
        self.table().ready.remove(&id);
    }
}

fn wait_line(ms: u128, ended: bool) -> Option<String> {
    (ms >= 100).then(|| format!("film: waited_ms={ms} ended={}", u8::from(ended)))
}

impl<T> Opening<'_, T> {
    /// Did the failure reach the table before the player closed?
    pub fn stopped(self) -> bool {
        self.films.table().waiting.remove(&self.id).is_some()
    }

    /// Publish under the same lock as release, inside the runtime.
    pub fn ready(self, key: FileKey, mut source: impl FilmSource) -> std::io::Result<bool> {
        let mut table = self.films.table();
        if table.waiting.remove(&self.id).is_none() {
            return Ok(false);
        }
        source.on_wait(|waited, ended| {
            if let Some(text) = wait_line(waited.as_millis(), ended) {
                crate::log::line("rust", &text);
            }
        });
        let (loaded, size) = (source.loaded(), source.size());
        let content = source.content();
        let index = source.index().map(Arc::new).map(watch::Sender::new);
        #[cfg(all(target_os = "macos", feature = "mac-films"))]
        let (endpoint, read) = lalia_node::film::serve_in_memory(source);
        #[cfg(not(all(target_os = "macos", feature = "mac-films")))]
        let (endpoint, read) = lalia_node::film::serve(source)?;
        #[cfg(any(windows, all(target_os = "macos", feature = "mac-films")))]
        let endpoint = Endpoint::new(endpoint, read.abort_handle());
        table.ready.insert(
            self.id,
            Film {
                endpoint: Some(endpoint),
                read: Some(Reading {
                    key,
                    content,
                    task: read,
                }),
                index,
                loaded,
                size,
            },
        );
        Ok(true)
    }
}

impl<T> Drop for Opening<'_, T> {
    fn drop(&mut self) {
        // The bridge can drop the future without asking for its answer.
        self.films.table().waiting.remove(&self.id);
    }
}

/// The player in the app takes the socket of a film. It is the player's from
/// here on. -1 if it is gone already.
#[cfg(all(unix, not(all(target_os = "macos", feature = "mac-films"))))]
#[unsafe(no_mangle)]
pub extern "C" fn lalia_take_film(session: u64, film: u32) -> RawFd {
    crate::api::files::take_film(session, film).map_or(-1, IntoRawFd::into_raw_fd)
}
