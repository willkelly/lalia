//! Use only the worker shipped beside the running Linux executable.
use super::{Connection, Worker};
use rustix::fs::{self, Access, AtFlags, MemfdFlags, Mode, OFlags, SealFlags};
use sha2::{Digest, Sha256};
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

type Answer = Sender<io::Result<Vec<u8>>>;

/// One run's cancellation signal. Stop can interrupt both image verification
/// and the five-second compilation handshake without owning the child.
#[derive(Clone, Default)]
pub struct Startup(Arc<Signal>);

#[derive(Default)]
struct Signal {
    cancelled: AtomicBool,
    waiting: Mutex<Option<Answer>>,
}

impl Startup {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        if let Some(reply) = self.0.waiting.lock().unwrap().take() {
            let _ = reply.send(Err(io::ErrorKind::Interrupted.into()));
        }
    }

    fn check(&self) -> io::Result<()> {
        if self.0.cancelled.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    }

    pub(super) fn listen(&self, reply: &Answer) -> io::Result<()> {
        let mut waiting = self.0.waiting.lock().unwrap();
        self.check()?;
        if waiting.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        *waiting = Some(reply.clone());
        Ok(())
    }

    pub(super) fn finished(&self) {
        self.0.waiting.lock().unwrap().take();
    }
}

struct Reading<'a, R>(&'a Startup, R);

impl<R: Read> Read for Reading<'_, R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        // io::copy retries Interrupted, so use a terminal error here.
        self.0.check().map_err(|_| io::Error::other("cancelled"))?;
        self.1.read(bytes)
    }
}

#[derive(Debug)]
pub enum Preparation {
    Missing,
    Refused(&'static str),
}

impl Preparation {
    pub fn message(self) -> &'static str {
        match self {
            Self::Missing => "The worker is missing or unreadable.",
            Self::Refused(why) => why,
        }
    }
}

const DAMAGED: &str = "The worker does not match this build.";
const CHANGED: &str = "The worker changed before startup.";
const BLOCKED: &str = "Linux could not prepare a sealed executable.";
const LIMIT: u64 = 128 << 20;

static CHECK: AtomicBool = AtomicBool::new(false);
static FILTERS: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Vec<Connection>> = Mutex::new(Vec::new());
static CLEANING: Mutex<()> = Mutex::new(());

pub(super) struct Reservation(&'static AtomicBool);

impl Reservation {
    fn take(slot: &'static AtomicBool) -> Result<Arc<Self>, &'static str> {
        if slot.swap(true, Ordering::AcqRel) {
            return Err("The worker is busy.");
        }
        Ok(Arc::new(Self(slot)))
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// One set across the process. Each preparation uses up one place.
/// The last image, worker or pending cleanup keeps the reservation.
pub struct Filters {
    reservation: Arc<Reservation>,
    remaining: usize,
}

impl Filters {
    pub fn reserve(count: usize) -> Result<Self, &'static str> {
        if !(1..=4).contains(&count) {
            return Err("Choose one to four filters.");
        }
        Ok(Self {
            reservation: Reservation::take(&FILTERS)?,
            remaining: count,
        })
    }

    pub fn prepare(&mut self) -> Result<Installed, &'static str> {
        self.prepare_for(Startup::default())
            .map_err(Preparation::message)
    }

    pub fn prepare_for(&mut self, startup: Startup) -> Result<Installed, Preparation> {
        if self.remaining == 0 {
            return Err(Preparation::Refused("No filter reserved."));
        }
        self.remaining -= 1;
        Installed::open(self.reservation.clone(), startup)
    }
}

/// A single launch. Keep the original open to prevent inode reuse.
pub struct Installed {
    startup: Startup,
    path: PathBuf,
    _original: File,
    before: Metadata,
    image: File,
    reservation: Arc<Reservation>,
}

impl Installed {
    /// Reserve the single synthetic installation check before opening a file.
    pub fn prepare() -> Result<Self, Preparation> {
        Self::open(
            Reservation::take(&CHECK).map_err(Preparation::Refused)?,
            Startup::default(),
        )
    }

    fn open(reservation: Arc<Reservation>, startup: Startup) -> Result<Self, Preparation> {
        let path = std::env::current_exe()
            .map_err(|_| Preparation::Missing)?
            .with_file_name("lalia-highlight-worker");
        let (original, before) = source(&path)?;
        let image = verified(&original, &startup).map_err(Preparation::Refused)?;
        Ok(Self {
            startup,
            path,
            _original: original,
            before,
            image,
            reservation,
        })
    }

    pub fn start(self, component: &[u8]) -> Result<Running, &'static str> {
        self.launch(component, super::Mode::Highlight)
    }

    pub fn drawing(self, component: &[u8]) -> Result<Running, &'static str> {
        self.launch(component, super::Mode::Drawing)
    }

    pub fn reducing(self, component: &[u8]) -> Result<Running, &'static str> {
        self.launch(component, super::Mode::Reducing)
    }

    fn launch(self, component: &[u8], mode: super::Mode) -> Result<Running, &'static str> {
        let now = self.path.symlink_metadata().map_err(|_| CHANGED)?;
        if identity(&now) != identity(&self.before) {
            return Err(CHANGED);
        }
        // A rename after that check cannot change the image we execute.
        let mut worker = Worker::empty();
        self.startup.check().map_err(|_| "Start cancelled.")?;
        worker.startup = Some(self.startup.clone());
        let path = descriptor(&self.image);
        let permit = self.reservation.clone();
        if worker
            .connect(&path, component, mode, Some(permit))
            .is_err()
        {
            worker.stop();
            return Err(if worker.failure.is_some() {
                "The worker could not start and still needs cleanup."
            } else {
                "The confined worker could not start."
            });
        }
        Ok(Running(worker))
    }
}

pub struct Running(Worker);

impl Running {
    pub fn reduce(
        &mut self,
        request: Vec<u8>,
        deadline: std::time::Instant,
    ) -> io::Result<Vec<u8>> {
        self.0.reduce(request, deadline)
    }

    pub fn draw(&mut self, request: Vec<u8>, deadline: std::time::Instant) -> io::Result<Vec<u8>> {
        self.0.draw(request, deadline)
    }

    pub fn filter(
        &mut self,
        text: String,
        names: bool,
        answers: bool,
        deadline: std::time::Instant,
    ) -> io::Result<u8> {
        self.0.filter(text, names, answers, deadline)
    }

    /// Require this result before publication. A prior timeout may
    /// already have stopped the process or handed it to cleanup.
    pub fn shutdown(mut self) -> io::Result<()> {
        self.0.stop();
        self.0.failure.take().map_or(Ok(()), Err)
    }
}

pub(super) fn finish(mut connection: Connection) -> io::Result<()> {
    // Close admission before waiting. Never join a pipe thread while a
    // live child could be holding it in a blocking read or write.
    connection.send.take();
    let result = connection.process.stop().and_then(|()| {
        if let Some(task) = connection.pump.0.take() {
            task.join()
                .map_err(|_| io::Error::other("pipe thread failed"))?;
        }
        Ok(())
    });
    if result.is_err() {
        PENDING.lock().unwrap().push(connection);
    }
    result
}

/// One explicit cleanup pass outside the frame lock. A joined thread
/// that panicked has already exited. Its original check stays failed.
pub fn cleanup() -> io::Result<()> {
    let _guard = CLEANING.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
    let pending = std::mem::take(&mut *PENDING.lock().unwrap());
    let mut result = Ok(());
    for connection in pending {
        result = result.and(finish(connection));
    }
    result
}

fn identity(meta: &Metadata) -> (u64, u64, i64, i64) {
    (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
}

fn descriptor(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn source(path: &Path) -> Result<(File, Metadata), Preparation> {
    let flags =
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = File::from(fs::open(path, flags, Mode::empty()).map_err(|_| Preparation::Missing)?);
    let meta = file.metadata().map_err(|_| Preparation::Missing)?;
    if !meta.is_file() || !(1..=LIMIT).contains(&meta.len()) {
        return Err(Preparation::Refused(DAMAGED));
    }
    // Check the open file itself. rustix accessat rejects AT_EMPTY_PATH.
    fs::accessat(
        fs::CWD,
        descriptor(&file),
        Access::EXEC_OK,
        AtFlags::EACCESS,
    )
    .map_err(|_| Preparation::Refused("The worker is not executable."))?;
    Ok((file, meta))
}

fn verified(file: &File, startup: &Startup) -> Result<File, &'static str> {
    let pin = option_env!("LALIA_BUILD_WORKER_SHA256").ok_or("This build has no worker pin.")?;
    let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::EXEC;
    let mut image =
        File::from(fs::memfd_create("lalia-highlight-worker", flags).map_err(|_| BLOCKED)?);
    let mut input = Reading(startup, file.take(LIMIT + 1));
    let length = io::copy(&mut input, &mut image).map_err(|_| BLOCKED)?;
    if length > LIMIT {
        return Err(DAMAGED);
    }
    let seals =
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::EXEC | SealFlags::SEAL;
    fs::fcntl_add_seals(&image, seals).map_err(|_| BLOCKED)?;
    image.rewind().map_err(|_| BLOCKED)?;
    let mut hash = Sha256::new();
    io::copy(&mut Reading(startup, &mut image), &mut hash).map_err(|_| BLOCKED)?;
    if format!("{:x}", hash.finalize()) != pin {
        return Err(DAMAGED);
    }
    Ok(image)
}
