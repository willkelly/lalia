use std::io::{self, Read, Write};
#[cfg(any(unix, feature = "developer"))]
use std::io::{PipeReader, PipeWriter};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[path = "../../pipe.rs"]
mod pipe;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Highlight,
    Drawing,
    Reducing,
}

enum Turn {
    Start,
    Filter(u8),
    Draw,
    Reduce,
}

#[cfg(feature = "installed")]
type Permit = std::sync::Arc<installed::Reservation>;

#[cfg(feature = "installed")]
#[path = "installed.rs"]
mod installed;
#[cfg(feature = "installed")]
pub use installed::{Filters, Installed, Owner, Place, Preparation, Running, Startup, cleanup};

#[cfg(all(windows, feature = "installed"))]
#[path = "space/mod.rs"]
mod space;
#[cfg(all(windows, feature = "installed"))]
pub use space::{Problem, Space, Store};

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(any(target_os = "linux", target_os = "macos"), path = "unix.rs")]
mod platform;

pub const STARTUP: Duration = Duration::from_secs(5);

/// The low-level connection is also used by the malformed input tests.
/// Dropping the process guard terminates and reaps the worker.
#[cfg(feature = "developer")]
pub fn spawn(path: &Path) -> io::Result<(platform::Process, PipeWriter, PipeReader)> {
    launch(path)
}

#[cfg(any(unix, feature = "developer"))]
fn launch(path: &Path) -> io::Result<(platform::Process, PipeWriter, PipeReader)> {
    let (input, send) = io::pipe()?;
    let (receive, output) = io::pipe()?;
    let process = platform::launch(path, input, output)?;
    Ok((process, send, receive))
}

struct Request {
    turn: Turn,
    data: Vec<u8>,
    deadline: Instant,
    reply: mpsc::Sender<io::Result<Vec<u8>>>,
}

pub struct Worker {
    connection: Option<Connection>,
    #[cfg(feature = "installed")]
    startup: Option<Startup>,
    #[cfg(feature = "installed")]
    failure: Option<io::Error>,
}

struct Connection {
    mode: Mode,
    // Drop in this order: kill the process (unblocks both pipes), close
    // the channel (unblocks an idle thread), then join the thread.
    process: platform::Process,
    send: Option<mpsc::SyncSender<Request>>,
    pump: Pump,
    #[cfg(feature = "installed")]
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
            #[cfg(feature = "installed")]
            startup: None,
            #[cfg(feature = "installed")]
            failure: None,
        }
    }

    #[cfg(feature = "developer")]
    pub fn start(path: &Path, component: &[u8]) -> io::Result<Self> {
        Self::launch(path, component, Mode::Highlight)
    }

    #[cfg(feature = "developer")]
    pub fn drawing(path: &Path, component: &[u8]) -> io::Result<Self> {
        Self::launch(path, component, Mode::Drawing)
    }

    #[cfg(feature = "developer")]
    pub fn reducing(path: &Path, component: &[u8]) -> io::Result<Self> {
        Self::launch(path, component, Mode::Reducing)
    }

    #[cfg(feature = "developer")]
    fn launch(path: &Path, component: &[u8], mode: Mode) -> io::Result<Self> {
        let mut worker = Self::empty();
        worker.connect(
            path,
            component,
            mode,
            Instant::now() + STARTUP,
            #[cfg(feature = "installed")]
            None,
            #[cfg(all(windows, feature = "installed"))]
            None,
        )?;
        Ok(worker)
    }

    fn connect(
        &mut self,
        path: &Path,
        component: &[u8],
        mode: Mode,
        deadline: Instant,
        #[cfg(feature = "installed")] reservation: Option<Permit>,
        #[cfg(all(windows, feature = "installed"))] image: Option<&Installed>,
    ) -> io::Result<()> {
        if component.len() > pipe::COMPONENT || mode != Mode::Highlight && component.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let (send, requests) = mpsc::sync_channel::<Request>(1);
        #[cfg(any(unix, not(feature = "installed")))]
        let (process, mut input, mut output) = launch(path)?;
        #[cfg(all(windows, feature = "installed"))]
        let (process, mut input, mut output) = match image {
            Some(image) => image.spawn(path)?,
            #[cfg(feature = "developer")]
            None => launch(path)?,
            #[cfg(not(feature = "developer"))]
            None => return Err(io::ErrorKind::PermissionDenied.into()),
        };
        #[cfg(all(windows, feature = "installed"))]
        let targets = process.targets();
        // Even a failure to start the pipe thread now has an owner.
        self.connection = Some(Connection {
            mode,
            process,
            send: Some(send),
            pump: Pump(None),
            #[cfg(feature = "installed")]
            reservation,
        });
        #[cfg(target_os = "macos")]
        let mut targets = self.connection.as_mut().unwrap().process.targets.take();
        #[cfg(all(unix, feature = "installed", feature = "developer"))]
        let mut trial = self.startup.clone();
        let task = thread::Builder::new().spawn(move || {
            for request in requests {
                let mut exchange = || -> io::Result<Vec<u8>> {
                    if Instant::now() >= request.deadline {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    if matches!(request.turn, Turn::Start) {
                        let mut ack = [0];
                        output.read_exact(&mut ack)?;
                        if ack != *b"A" {
                            return Err(io::ErrorKind::InvalidData.into());
                        }
                        #[cfg(all(unix, feature = "installed", feature = "developer"))]
                        if let Some(startup) = trial.take() {
                            startup.acknowledged();
                        }
                        #[cfg(target_os = "macos")]
                        targets.take().ok_or(io::ErrorKind::InvalidData)?.verify()?;
                        #[cfg(all(windows, feature = "installed"))]
                        if let Some(targets) = &targets {
                            targets.verify()?;
                        }
                        if Instant::now() >= request.deadline {
                            return Err(io::ErrorKind::TimedOut.into());
                        }
                    }
                    let mut size = u32::try_from(request.data.len()).unwrap();
                    match request.turn {
                        Turn::Start if mode == Mode::Drawing => size |= pipe::DRAWING,
                        Turn::Start if mode == Mode::Reducing => size |= pipe::REDUCING,
                        Turn::Reduce => size |= pipe::REDUCING,
                        Turn::Filter(flags) => input.write_all(&[flags])?,
                        _ => {}
                    }
                    input.write_all(&size.to_le_bytes())?;
                    input.write_all(&request.data)?;
                    if matches!(request.turn, Turn::Draw | Turn::Reduce) {
                        let mut length = [0; 4];
                        output.read_exact(&mut length)?;
                        pipe::frame(&mut output, u32::from_le_bytes(length), 1..=pipe::REPLY)
                    } else {
                        pipe::frame(&mut output, 1, 1..=1)
                    }
                };
                let result = exchange();
                let failed = result.is_err();
                if request.reply.send(result).is_err() || failed {
                    break;
                }
            }
        })?;
        self.connection.as_mut().unwrap().pump.0 = Some(task);
        let ready = match mode {
            Mode::Highlight => b'R',
            Mode::Drawing => b'D',
            Mode::Reducing => b'S',
        };
        if self.exchange(Turn::Start, component.to_vec(), deadline)? != [ready] {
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
        let reply = self.exchange(Turn::Filter(flags), text.into_bytes(), deadline)?;
        Ok(reply[0])
    }

    pub fn draw(&mut self, request: Vec<u8>, deadline: Instant) -> io::Result<Vec<u8>> {
        self.exchange(Turn::Draw, request, deadline)
    }

    pub fn reduce(&mut self, request: Vec<u8>, deadline: Instant) -> io::Result<Vec<u8>> {
        self.exchange(Turn::Reduce, request, deadline)
    }

    fn exchange(&mut self, turn: Turn, data: Vec<u8>, deadline: Instant) -> io::Result<Vec<u8>> {
        let connection = self.connection.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        let valid = match turn {
            Turn::Start => true,
            Turn::Filter(_) => connection.mode == Mode::Highlight,
            Turn::Draw => {
                connection.mode != Mode::Highlight && (1..=pipe::REQUEST).contains(&data.len())
            }
            Turn::Reduce => {
                connection.mode == Mode::Reducing && (1..=pipe::REQUEST).contains(&data.len())
            }
        };
        if !valid {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let (reply, answer) = mpsc::channel();
        #[cfg(feature = "installed")]
        let startup = self.startup.take();
        #[cfg(feature = "installed")]
        if let Some(startup) = &startup {
            startup.listen(&reply)?;
        }
        let sent = connection.send.as_ref().unwrap().try_send(Request {
            turn,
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
        #[cfg(feature = "installed")]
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
        #[cfg(feature = "installed")]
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
