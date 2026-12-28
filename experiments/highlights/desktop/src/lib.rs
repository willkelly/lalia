//! The trusted desktop side of the trial. No Wasm engine or app types.
#![cfg(any(feature = "developer", all(target_os = "linux", feature = "installed")))]

use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(all(target_os = "linux", feature = "installed"))]
type Permit = std::sync::Arc<installed::Reservation>;

#[cfg(all(target_os = "linux", feature = "installed"))]
mod installed;
#[cfg(all(target_os = "linux", feature = "installed"))]
pub use installed::{Filters, Installed, Preparation, Running, Startup, cleanup};

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(any(target_os = "linux", target_os = "macos"), path = "unix.rs")]
mod platform;

/// The low-level connection is also used by the malformed input tests.
/// Dropping the process guard terminates and reaps the worker.
#[cfg(feature = "developer")]
pub fn spawn(path: &Path) -> io::Result<(platform::Process, PipeWriter, PipeReader)> {
    launch(path)
}

fn launch(path: &Path) -> io::Result<(platform::Process, PipeWriter, PipeReader)> {
    let (input, send) = io::pipe()?;
    let (receive, output) = io::pipe()?;
    let process = platform::launch(path, input, output)?;
    Ok((process, send, receive))
}

struct Request {
    flags: Option<u8>,
    data: Vec<u8>,
    deadline: Instant,
    reply: mpsc::Sender<io::Result<u8>>,
}

pub struct Worker {
    connection: Option<Connection>,
    #[cfg(all(target_os = "linux", feature = "installed"))]
    startup: Option<Startup>,
    #[cfg(all(target_os = "linux", feature = "installed"))]
    failure: Option<io::Error>,
}

struct Connection {
    // Drop in this order: kill the process (unblocks both pipes), close
    // the channel (unblocks an idle thread), then join the thread.
    process: platform::Process,
    send: Option<mpsc::SyncSender<Request>>,
    pump: Pump,
    #[cfg(all(target_os = "linux", feature = "installed"))]
    reservation: Option<Permit>,
}

struct Pump(Option<thread::JoinHandle<()>>);

impl Drop for Pump {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            drop(task.join());
        }
    }
}

impl Worker {
    fn empty() -> Self {
        Self {
            connection: None,
            #[cfg(all(target_os = "linux", feature = "installed"))]
            startup: None,
            #[cfg(all(target_os = "linux", feature = "installed"))]
            failure: None,
        }
    }

    #[cfg(feature = "developer")]
    pub fn start(path: &Path, component: &[u8]) -> io::Result<Self> {
        let mut worker = Self::empty();
        worker.connect(
            path,
            component,
            #[cfg(all(target_os = "linux", feature = "installed"))]
            None,
        )?;
        Ok(worker)
    }

    fn connect(
        &mut self,
        path: &Path,
        component: &[u8],
        #[cfg(all(target_os = "linux", feature = "installed"))] reservation: Option<Permit>,
    ) -> io::Result<()> {
        if component.len() > 1 << 20 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let (send, requests) = mpsc::sync_channel::<Request>(1);
        let (process, mut input, mut output) = launch(path)?;
        // Even a failure to start the pipe thread now has an owner.
        self.connection = Some(Connection {
            process,
            send: Some(send),
            pump: Pump(None),
            #[cfg(all(target_os = "linux", feature = "installed"))]
            reservation,
        });
        let task = thread::Builder::new().spawn(move || {
            for request in requests {
                let mut exchange = || -> io::Result<u8> {
                    if Instant::now() >= request.deadline {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    if let Some(flags) = request.flags {
                        input.write_all(&[flags])?;
                    }
                    let size = u32::try_from(request.data.len()).unwrap();
                    input.write_all(&size.to_le_bytes())?;
                    input.write_all(&request.data)?;
                    let mut result = [0];
                    output.read_exact(&mut result)?;
                    Ok(result[0])
                };
                let result = exchange();
                let failed = result.is_err();
                if request.reply.send(result).is_err() || failed {
                    break;
                }
            }
        })?;
        self.connection.as_mut().unwrap().pump.0 = Some(task);
        let deadline = Instant::now() + Duration::from_secs(5);
        if self.exchange(None, component.to_vec(), deadline)? != b'R' {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    pub fn filter(
        &mut self,
        text: String,
        names: bool,
        answers: bool,
        deadline: Instant,
    ) -> io::Result<u8> {
        if text.len() > (256 << 10) - 5 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let flags = u8::from(names) | u8::from(answers) << 1;
        self.exchange(Some(flags), text.into_bytes(), deadline)
    }

    fn exchange(&mut self, flags: Option<u8>, data: Vec<u8>, deadline: Instant) -> io::Result<u8> {
        let connection = self.connection.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        let (reply, answer) = mpsc::channel();
        #[cfg(all(target_os = "linux", feature = "installed"))]
        let startup = self.startup.take();
        #[cfg(all(target_os = "linux", feature = "installed"))]
        if let Some(startup) = &startup {
            startup.listen(&reply)?;
        }
        let sent = connection.send.as_ref().unwrap().try_send(Request {
            flags,
            data,
            reply,
            deadline,
        });
        let result = if sent.is_err() {
            Err(io::ErrorKind::BrokenPipe.into())
        } else {
            match answer.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(reply) if Instant::now() < deadline => reply,
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::ErrorKind::BrokenPipe.into()),
                _ => Err(io::ErrorKind::TimedOut.into()),
            }
        };
        #[cfg(all(target_os = "linux", feature = "installed"))]
        if let Some(startup) = startup {
            startup.finished();
        }
        if result.is_err() {
            // An outstanding read or write must stop even if the caller
            // retains the Worker. The protocol has no request IDs.
            self.stop();
        }
        result
    }

    fn stop(&mut self) {
        let Some(connection) = self.connection.take() else {
            return;
        };
        #[cfg(all(target_os = "linux", feature = "installed"))]
        if connection.reservation.is_some() {
            self.failure = installed::finish(connection).err();
            return;
        }
        drop(connection.process);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}
