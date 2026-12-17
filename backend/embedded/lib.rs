//! Private Linux simulator experiment. Only the owning Dart isolate calls
//! into a Session. The worker owns its own channels, never the FFI handle.
#![cfg(feature = "embedded-sim")]
mod port;
#[cfg(test)]
mod tests;

use std::{
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    ptr, slice,
    sync::Arc,
    thread,
};

use lalia::simulator::{JsonLines, Simulator};
use port::Port;
use tokio::{
    runtime,
    sync::{Semaphore, mpsc},
};

#[cfg(panic = "abort")]
compile_error!("the embedded worker requires unwinding");

const INPUTS: usize = 32;
const OUTPUTS: usize = 4;

struct Session {
    input: Option<mpsc::Sender<Vec<u8>>>,
    slots: Arc<Semaphore>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Also wakes a writer blocked on a port whose isolate went away.
        self.slots.close();
    }
}

struct Worker {
    input: mpsc::Receiver<Vec<u8>>,
    slots: Arc<Semaphore>,
}

impl Session {
    fn start(
        run: impl FnOnce(Worker) -> io::Result<()> + Send + 'static,
        ended: impl FnOnce(bool) + Send + 'static,
    ) -> io::Result<Self> {
        let (sender, input) = mpsc::channel(INPUTS);
        let slots = Arc::new(Semaphore::new(OUTPUTS));
        let worker = Worker {
            input,
            slots: slots.clone(),
        };
        // Join off the isolate thread. The single terminal message follows
        // all records and the destruction of the runtime and profile lock.
        thread::Builder::new().spawn(move || {
            let task = thread::Builder::new().spawn(move || {
                catch_unwind(AssertUnwindSafe(|| run(worker))).is_ok_and(|r| r.is_ok())
            });
            ended(task.is_ok_and(|t| t.join().unwrap_or(false)));
        })?;
        Ok(Self {
            input: Some(sender),
            slots,
        })
    }

    fn send(&self, bytes: &[u8]) -> bool {
        !bytes.contains(&b'\n')
            && self
                .input
                .as_ref()
                .is_some_and(|tx| tx.try_send(bytes.to_vec()).is_ok())
    }

    fn close(&mut self, cancel: bool) {
        if cancel {
            self.slots.close();
        }
        self.input.take();
    }
}

impl Worker {
    // Each permit represents one outstanding copied record in the Dart
    // port. Only the Dart reader returns permits; no polling or UI waits.
    async fn push(&self, record: String, post: impl FnOnce(&[u8]) -> bool) -> io::Result<()> {
        let slot = self.slots.acquire().await.map_err(io::Error::other)?;
        if !post(record.as_bytes()) {
            return Err(io::Error::other("port closed"));
        }
        slot.forget();
        Ok(())
    }

    async fn simulate(
        mut self,
        mut sim: JsonLines,
        credit: impl Fn(i64) -> bool,
        mut post: impl FnMut(&[u8]) -> bool,
    ) -> io::Result<()> {
        if !credit(INPUTS.try_into().unwrap()) {
            return Err(io::Error::other("port closed"));
        }
        while let Some(line) = self.input.recv().await {
            if self.slots.is_closed() {
                break;
            }
            if !credit(1) {
                return Err(io::Error::other("port closed"));
            }
            self.push(sim.send(&line)?, &mut post).await?;
        }
        Ok(())
    }
}

// SAFETY: path and input buffers are borrowed only for the call. Dart
// supplies non-null buffers even for empty records. No Rust allocation is
// ever freed by Dart. The post function belongs to the VM, not the isolate.
#[unsafe(no_mangle)]
unsafe extern "C" fn lalia_sim_start(
    post: Option<port::Post>,
    port: i64,
    mode: u8,
    path: *const u8,
    len: usize,
) -> *mut Session {
    catch_unwind(|| {
        let Some(post) = post else {
            return ptr::null_mut();
        };
        let port = Port { post, port };
        let path = match mode {
            0..=2 if len == 0 => None,
            3 if !path.is_null() && (1..=4096).contains(&len) => {
                let bytes = unsafe { slice::from_raw_parts(path, len) };
                Some(PathBuf::from(OsStr::from_bytes(bytes)))
            }
            _ => return ptr::null_mut(),
        };
        let result = Session::start(
            move |worker| {
                let sim = match path {
                    Some(path) => Simulator::open(&path)?,
                    None if mode == 1 => Simulator::setup(),
                    None if mode == 2 => Simulator::setup_other(),
                    None => Simulator::default(),
                };
                runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(worker.simulate(
                        JsonLines::new(sim),
                        |n| port.credit(n),
                        |bytes| port.record(bytes),
                    ))
            },
            move |ok| port.end(ok),
        );
        result.map_or(ptr::null_mut(), |s| Box::into_raw(Box::new(s)))
    })
    .unwrap_or(ptr::null_mut())
}

// SAFETY: the isolate serializes all operations on a live handle, detaches
// its finalizer before explicit release and never calls back after release.
#[unsafe(no_mangle)]
unsafe extern "C" fn lalia_sim_send(handle: *mut Session, data: *const u8, len: usize) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(session) = (unsafe { handle.as_ref() }) else {
            return false;
        };
        isize::try_from(len).is_ok()
            && !data.is_null()
            && session.send(unsafe { slice::from_raw_parts(data, len) })
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lalia_sim_ack(handle: *mut Session) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        unsafe { handle.as_ref() }.is_some_and(|session| {
            session.slots.add_permits(1);
            true
        })
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lalia_sim_close(handle: *mut Session, cancel: bool) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        unsafe { handle.as_mut() }.is_some_and(|session| {
            session.close(cancel);
            true
        })
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lalia_sim_release(handle: *mut Session) {
    if !handle.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(handle) })));
    }
}
