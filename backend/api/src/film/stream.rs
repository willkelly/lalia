//! The player can give up a question while its streaming thread
//! waits for the answer. Only that thread (or the header probe) may block.
use std::ffi::c_void;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};

use tokio::io::{AsyncReadExt, AsyncWrite, DuplexStream, ReadHalf, WriteHalf};
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

pub(crate) struct Endpoint {
    reader: Mutex<ReadHalf<DuplexStream>>,
    writer: Mutex<WriteHalf<DuplexStream>>,
    runtime: Handle,
    closed: AtomicBool,
    answer: AbortHandle,
}

impl Endpoint {
    pub(super) fn new(stream: DuplexStream, answer: AbortHandle) -> Self {
        let (reader, writer) = tokio::io::split(stream);
        Self {
            reader: Mutex::new(reader),
            writer: Mutex::new(writer),
            runtime: Handle::current(),
            closed: AtomicBool::new(false),
            answer,
        }
    }

    fn request(&self, offset: u64, length: u32) -> bool {
        let mut frame = [0; 12];
        frame[..8].copy_from_slice(&offset.to_le_bytes());
        frame[8..].copy_from_slice(&length.to_le_bytes());
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        // The player serializes requests. At most a late cancellation, one
        // question and its cancellation need to fit. Never wait for room
        // on the flush thread, or leave the server with half a question.
        let mut cx = Context::from_waker(Waker::noop());
        if !matches!(
            Pin::new(&mut *writer).poll_write(&mut cx, &frame),
            Poll::Ready(Ok(12))
        ) {
            self.interrupt();
            return false;
        }
        !self.closed.load(Ordering::Acquire)
    }

    fn receive_exact(&self, out: &mut [u8]) -> bool {
        let mut reader = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        if self.runtime.block_on(reader.read_exact(out)).is_err() {
            self.interrupt();
            return false;
        }
        // The peer may have left a complete answer in the buffer.
        !self.closed.load(Ordering::Acquire)
    }

    fn interrupt(&self) {
        self.closed.store(true, Ordering::Release);
        // Even if the registry has already given away the join handle.
        // Dropping the peer wakes a blocked reader; take neither lock here.
        self.answer.abort();
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        // Also covers a film that the player never took.
        self.interrupt();
    }
}

/// `LaliaFilmStream` in film.h. The player owns the boxed endpoint until
/// release, which must follow the last use on every thread.
#[repr(C)]
pub struct RawFilmStream {
    state: *mut c_void,
    request: unsafe extern "C" fn(*mut c_void, u64, u32) -> bool,
    receive_exact: unsafe extern "C" fn(*mut c_void, *mut u8, u32) -> bool,
    interrupt: unsafe extern "C" fn(*mut c_void),
    release: unsafe extern "C" fn(*mut c_void),
}

impl RawFilmStream {
    fn new(endpoint: Option<Endpoint>) -> Self {
        Self {
            state: endpoint.map_or(std::ptr::null_mut(), |e| Box::into_raw(Box::new(e)).cast()),
            request,
            receive_exact,
            interrupt,
            release,
        }
    }
}

unsafe extern "C" fn request(state: *mut c_void, offset: u64, length: u32) -> bool {
    // SAFETY: state is a live endpoint until release.
    unsafe { &*state.cast::<Endpoint>() }.request(offset, length)
}

unsafe extern "C" fn receive_exact(state: *mut c_void, out: *mut u8, length: u32) -> bool {
    // SAFETY: state is live and the player lends us length writable bytes.
    // GStreamer need not have initialized them; read_exact needs a slice.
    let (endpoint, out) = unsafe {
        out.write_bytes(0, length as usize);
        (
            &*state.cast::<Endpoint>(),
            std::slice::from_raw_parts_mut(out, length as usize),
        )
    };
    endpoint.receive_exact(out)
}

unsafe extern "C" fn interrupt(state: *mut c_void) {
    // SAFETY: state is a live endpoint until release.
    unsafe { &*state.cast::<Endpoint>() }.interrupt();
}

unsafe extern "C" fn release(state: *mut c_void) {
    // SAFETY: the player returns the box exactly once after the last call.
    drop(unsafe { Box::from_raw(state.cast::<Endpoint>()) });
}

#[cfg(any(windows, all(target_os = "macos", feature = "mac-films")))]
#[unsafe(no_mangle)]
pub extern "C" fn lalia_take_film_stream(session: u64, film: u32) -> RawFilmStream {
    RawFilmStream::new(crate::api::files::take_film(session, film))
}

#[cfg(test)]
mod tests;
