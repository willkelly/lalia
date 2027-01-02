//! Only launch the worker shipped with this executable.
use super::{Connection, Worker};
use crate::WORKER_LIMIT;
#[cfg(unix)]
use rustix::fs::{self, Mode, OFlags};
#[cfg(target_os = "linux")]
use rustix::fs::{Access, AtFlags, MemfdFlags, SealFlags};
use sha2::{Digest, Sha256};
use std::fs::File;
#[cfg(unix)]
use std::fs::Metadata;
#[cfg(target_os = "linux")]
use std::io::Seek;
use std::io::{self, Read};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

type Answer = Sender<io::Result<Vec<u8>>>;

/// One run's cancellation signal. Stop can interrupt both image verification
/// and the five-second compilation handshake without owning the child.
#[derive(Clone, Default)]
pub struct Startup(Arc<Signal>);

#[derive(Default)]
struct Signal {
    cancelled: AtomicBool,
    waiting: Mutex<Option<Answer>>,
    #[cfg(all(unix, feature = "developer"))]
    digest: std::sync::OnceLock<std::time::Duration>,
    #[cfg(all(unix, feature = "developer"))]
    ack: std::sync::OnceLock<Instant>,
}

impl Startup {
    #[cfg(all(unix, feature = "developer"))]
    pub(super) fn acknowledged(&self) {
        let _ = self.0.ack.set(Instant::now());
    }

    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        if let Some(reply) = self.0.waiting.lock().unwrap().take() {
            let _ = reply.send(Err(io::ErrorKind::Interrupted.into()));
        }
    }

    pub(super) fn check(&self) -> io::Result<()> {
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

struct Reading<'a, R>(&'a Startup, Instant, R);

impl<R: Read> Read for Reading<'_, R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        // io::copy retries Interrupted, so use a terminal error here.
        self.0.check().map_err(|_| io::Error::other("cancelled"))?;
        if Instant::now() >= self.1 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.2.read(bytes)
    }
}

impl<R: Read> Reading<'_, R> {
    fn copy(
        mut self,
        target: &mut impl io::Write,
        failure: &'static str,
    ) -> Result<u64, Preparation> {
        let copied = io::copy(&mut self, target);
        if self.0.check().is_err() {
            return Err(Preparation::Cancelled);
        }
        if Instant::now() >= self.1
            || copied
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::TimedOut)
        {
            return Err(Preparation::Late);
        }
        copied.map_err(|_| Preparation::Refused(failure))
    }
}

#[derive(Debug)]
pub enum Preparation {
    Missing,
    Late,
    Cancelled,
    Refused(&'static str),
}

#[test]
fn a_late_or_cancelled_image_is_not_damaged() {
    let startup = Startup::default();
    let read = |deadline| Reading(&startup, deadline, &b"image"[..]).copy(&mut io::sink(), DAMAGED);
    assert!(matches!(read(Instant::now()), Err(Preparation::Late)));
    startup.cancel();
    assert!(matches!(
        read(Instant::now() + super::STARTUP),
        Err(Preparation::Cancelled)
    ));
}

impl Preparation {
    pub fn message(self) -> &'static str {
        match self {
            Self::Missing => "The worker is missing or unreadable.",
            Self::Late => "The worker startup deadline expired.",
            Self::Cancelled => "Start cancelled.",
            Self::Refused(why) => why,
        }
    }
}

const DAMAGED: &str = "The worker does not match this build.";
#[cfg(unix)]
const CHANGED: &str = "The worker changed before startup.";
#[cfg(target_os = "linux")]
const BLOCKED: &str = "Linux could not prepare a sealed executable.";
const LIMIT: u64 = 128 << 20;

#[cfg(unix)]
#[test]
fn worker_size_is_checked_before_copying() -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    // As in the installed trial, use the build volume: TMPDIR can be noexec.
    let path = std::env::current_exe()?.with_extension(format!("{}.image", std::process::id()));
    let file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&path)?;
    let limit = 128 << 20;
    let sizes = [0, 1, limit - 1, limit, limit + 1];
    let opened = sizes.map(|size| file.set_len(size).map(|()| source(&path).is_ok()));
    std::fs::remove_file(path)?;
    for (size, result) in sizes.into_iter().zip(opened) {
        assert_eq!(result?, (1..=limit).contains(&size), "{size}");
    }
    Ok(())
}

static CHECK: AtomicBool = AtomicBool::new(false);
static WORKERS: AtomicUsize = AtomicUsize::new(0);
static AVAILABLE: Mutex<Option<fn()>> = Mutex::new(None);
static PENDING: Mutex<Vec<Connection>> = Mutex::new(Vec::new());
static CLEANING: Mutex<()> = Mutex::new(());

pub(super) enum Reservation {
    Check,
    Worker(Weak<Mutex<()>>),
}

impl Drop for Reservation {
    fn drop(&mut self) {
        match self {
            Self::Check => CHECK.store(false, Ordering::Release),
            Self::Worker(_) => {
                WORKERS.fetch_sub(1, Ordering::AcqRel);
                let wake = AVAILABLE.lock().unwrap().take();
                if let Some(wake) = wake {
                    wake();
                }
            }
        }
    }
}

/// Reserve all requested places together. Each preparation consumes one
/// and transfers it to its own image, worker and any pending cleanup.
pub struct Filters {
    remaining: Vec<Reservation>,
}

impl Filters {
    pub fn reserve(count: usize) -> Result<Self, &'static str> {
        Self::take(count, Weak::new())
    }

    fn take(count: usize, owner: Weak<Mutex<()>>) -> Result<Self, &'static str> {
        if !(1..=WORKER_LIMIT).contains(&count) {
            return Err("Invalid worker count.");
        }
        WORKERS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                (used + count <= WORKER_LIMIT).then_some(used + count)
            })
            .map_err(|_| "Other extensions are busy.")?;
        Ok(Self {
            remaining: (0..count)
                .map(|_| Reservation::Worker(owner.clone()))
                .collect(),
        })
    }

    pub fn prepare(&mut self) -> Result<Installed, &'static str> {
        self.prepare_for(Startup::default())
            .map_err(Preparation::message)
    }

    pub fn prepare_for(&mut self, startup: Startup) -> Result<Installed, Preparation> {
        let place = self
            .remaining
            .pop()
            .ok_or(Preparation::Refused("No filter reserved."))?;
        Installed::open(Arc::new(place), startup, Instant::now())
    }
}

/// Keep one owner across restarts of a runner. Waiting for its failed
/// shutdown must never wait for an unrelated installation or worker.
#[derive(Default)]
pub struct Owner(Arc<Mutex<()>>);

/// Keep one place through a pure-question restart. A pending connection
/// owns a reference until cleanup, so it cannot be reused prematurely.
pub struct Place(Arc<Reservation>);

impl Place {
    pub fn prepare_for(&mut self, startup: Startup) -> Result<Installed, Preparation> {
        self.prepare_since(startup, Instant::now())
    }

    /// The scheduler's turn includes the time taken to wake this thread.
    pub fn prepare_since(
        &mut self,
        startup: Startup,
        began: Instant,
    ) -> Result<Installed, Preparation> {
        if Arc::strong_count(&self.0) != 1 {
            return Err(Preparation::Refused("The worker is busy."));
        }
        Installed::open(self.0.clone(), startup, began)
    }
}

impl Owner {
    pub fn reserve(&self) -> Result<Filters, &'static str> {
        Filters::take(1, Arc::downgrade(&self.0))
    }

    /// The process has one scheduler. Register its next wake atomically
    /// with finding no room, including when a different session exits.
    pub fn place(&self, wake: fn()) -> Option<Place> {
        let mut available = AVAILABLE.lock().unwrap();
        match self.reserve() {
            Ok(mut set) => Some(Place(Arc::new(set.remaining.pop().unwrap()))),
            Err(_) => {
                *available = Some(wake);
                None
            }
        }
    }

    pub fn cleanup(&self) -> io::Result<()> {
        let owner = Arc::downgrade(&self.0);
        collect(
            &self.0,
            |r| matches!(r, Reservation::Worker(who) if who.ptr_eq(&owner)),
        )
    }
}

/// A single launch. Keep the original open to prevent inode reuse.
pub struct Installed {
    startup: Startup,
    deadline: Instant,
    path: PathBuf,
    _original: File,
    #[cfg(unix)]
    before: Metadata,
    #[cfg(windows)]
    space: Option<super::Space>,
    #[cfg(target_os = "linux")]
    image: File,
    reservation: Arc<Reservation>,
}

impl Installed {
    /// Reserve the single synthetic installation check before opening a file.
    pub fn prepare() -> Result<Self, Preparation> {
        if CHECK.swap(true, Ordering::AcqRel) {
            return Err(Preparation::Refused("The worker is busy."));
        }
        Self::open(
            Arc::new(Reservation::Check),
            Startup::default(),
            Instant::now(),
        )
    }

    fn open(
        reservation: Arc<Reservation>,
        startup: Startup,
        began: Instant,
    ) -> Result<Self, Preparation> {
        let deadline = began + super::STARTUP;
        if Instant::now() >= deadline {
            return Err(Preparation::Late);
        }
        let host = std::env::current_exe().map_err(|_| Preparation::Missing)?;
        #[cfg(target_os = "linux")]
        let path = host.with_file_name("lalia-highlight-worker");
        #[cfg(target_os = "macos")]
        let path = helper(&host)?;
        #[cfg(windows)]
        let path = host.with_file_name("lalia-highlight-worker.exe");
        #[cfg(unix)]
        let (original, before) = source(&path)?;
        #[cfg(windows)]
        let original = super::space::source(&path, LIMIT).map_err(|_| Preparation::Missing)?;
        #[cfg(target_os = "linux")]
        let image = verified(&original, &startup, deadline)?;
        #[cfg(any(windows, target_os = "macos"))]
        verify_hash(&original, &startup, deadline)?;
        Ok(Self {
            startup,
            deadline,
            path,
            _original: original,
            #[cfg(unix)]
            before,
            #[cfg(windows)]
            space: None,
            #[cfg(target_os = "linux")]
            image,
            reservation,
        })
    }

    #[cfg(windows)]
    pub fn in_space(mut self, space: &super::Space) -> Self {
        self.space = Some(space.clone());
        self
    }

    #[cfg(windows)]
    pub(super) fn spawn(
        &self,
        path: &Path,
    ) -> io::Result<(super::platform::Process, io::PipeWriter, io::PipeReader)> {
        let space = self.space.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
        space.launch(
            path,
            &self._original,
            &self.startup,
            self.deadline,
            self.reservation.clone(),
        )
    }

    /// Disposable installation trial only. Include the final identity
    /// check in launch and the host's checks after A in compilation.
    #[cfg(all(unix, feature = "developer"))]
    pub fn timed_start(
        self,
        component: &[u8],
        report: impl FnOnce([Option<u128>; 3]),
    ) -> io::Result<Running> {
        // Only prepare() guarantees a fresh signal for this single start.
        if !matches!(*self.reservation, Reservation::Check) {
            return Err(io::Error::other("Timing requires an installation check."));
        }
        let signal = self.startup.0.clone();
        let spawn = Instant::now();
        let running = self.start(component);
        let ready = running.is_ok().then(Instant::now);
        let ack = signal.ack.get().copied();
        report([
            signal.digest.get().map(std::time::Duration::as_micros),
            ack.map(|a| (a - spawn).as_micros()),
            ack.zip(ready).map(|(a, r)| (r - a).as_micros()),
        ]);
        running
    }

    /// A refused computer is an error that [`super::refusal`] knows.
    pub fn start(self, component: &[u8]) -> io::Result<Running> {
        if Instant::now() >= self.deadline {
            return Err(io::Error::other(Preparation::Late.message()));
        }
        #[cfg(target_os = "macos")]
        if self
            .path
            .canonicalize()
            .map_err(|_| io::Error::other(CHANGED))?
            != self.path
        {
            return Err(io::Error::other(CHANGED));
        }
        #[cfg(unix)]
        {
            let now = self
                .path
                .symlink_metadata()
                .map_err(|_| io::Error::other(CHANGED))?;
            if identity(&now) != identity(&self.before) {
                return Err(io::Error::other(CHANGED));
            }
        }
        let mut worker = Worker::empty();
        self.startup
            .check()
            .map_err(|_| io::Error::other("Start cancelled."))?;
        worker.startup = Some(self.startup.clone());
        // Linux launches only the sealed image. On Mac the application
        // bundle is trusted; require the same fixed, link-free path.
        #[cfg(target_os = "linux")]
        let path = &descriptor(&self.image);
        #[cfg(any(windows, target_os = "macos"))]
        let path = &self.path;
        let result = worker.connect(
            path,
            component,
            self.deadline,
            Some(self.reservation.clone()),
            #[cfg(windows)]
            Some(&self),
        );
        remember(&result);
        if let Err(error) = result {
            worker.stop();
            return Err(if super::refusal(&error).is_some() {
                error
            } else if worker.failure.is_some() {
                io::Error::other("The worker could not start and still needs cleanup.")
            } else {
                io::Error::other("The confined worker could not start.")
            });
        }
        Ok(Running(worker))
    }
}

static REFUSED: AtomicU8 = AtomicU8::new(0);

/// Why workers refuse this computer, until one starts here after all. It
/// concerns every extension and profile alike.
pub fn unprotected() -> Option<u8> {
    Some(REFUSED.load(Ordering::Acquire)).filter(|&code| code != 0)
}

/// Another failure says nothing about the locks.
fn remember(result: &io::Result<()>) {
    let code = match result {
        Ok(()) => Some(0),
        Err(error) => super::refusal(error),
    };
    if let Some(code) = code {
        REFUSED.store(code, Ordering::Release);
    }
}

#[test]
fn a_refusal_stays_known_until_a_worker_starts() {
    for code in 91..=93 {
        remember(&Err(super::answered(code)));
        assert_eq!(unprotected(), Some(code));
        for other in [
            super::answered(90),
            super::answered(94),
            super::answered(b'S'),
            io::ErrorKind::TimedOut.into(),
        ] {
            remember(&Err(other));
            assert_eq!(unprotected(), Some(code));
        }
        remember(&Ok(()));
        assert_eq!(unprotected(), None);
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
        let reply = self.draw(super::beside(&text, names, answers)?, deadline)?;
        super::mark(&reply)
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
    collect(&CLEANING, |r| match r {
        Reservation::Check => true,
        Reservation::Worker(owner) => owner.strong_count() == 0,
    })
}

fn collect(lock: &Mutex<()>, belongs: impl Fn(&Reservation) -> bool) -> io::Result<()> {
    let _guard = lock.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
    let pending: Vec<_> = PENDING
        .lock()
        .unwrap()
        .extract_if(.., |c| c.reservation.as_deref().is_some_and(&belongs))
        .collect();
    let mut result = Ok(());
    for connection in pending {
        result = result.and(finish(connection));
    }
    result
}

#[cfg(unix)]
fn identity(meta: &Metadata) -> (u64, u64, i64, i64) {
    (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
}

#[cfg(target_os = "macos")]
fn helper(host: &Path) -> Result<PathBuf, Preparation> {
    let host = host.canonicalize().map_err(|_| Preparation::Missing)?;
    let dir = host.parent().ok_or(Preparation::Missing)?;
    let contents = dir.parent().ok_or(Preparation::Missing)?;
    if !dir.ends_with("MacOS") || !contents.ends_with("Contents") {
        return Err(Preparation::Missing);
    }
    let path = contents.join("Helpers/lalia-highlight-worker");
    if path.canonicalize().map_err(|_| Preparation::Missing)? != path {
        return Err(Preparation::Refused(CHANGED));
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
fn descriptor(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(unix)]
fn source(path: &Path) -> Result<(File, Metadata), Preparation> {
    let flags =
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = File::from(fs::open(path, flags, Mode::empty()).map_err(|_| Preparation::Missing)?);
    let meta = file.metadata().map_err(|_| Preparation::Missing)?;
    if !meta.is_file() || !(1..=LIMIT).contains(&meta.len()) {
        return Err(Preparation::Refused(DAMAGED));
    }
    // Check the open file itself. rustix accessat rejects AT_EMPTY_PATH.
    #[cfg(target_os = "linux")]
    fs::accessat(
        fs::CWD,
        descriptor(&file),
        Access::EXEC_OK,
        AtFlags::EACCESS,
    )
    .map_err(|_| Preparation::Refused("The worker is not executable."))?;
    Ok((file, meta))
}

#[cfg(target_os = "linux")]
fn verified(file: &File, startup: &Startup, deadline: Instant) -> Result<File, Preparation> {
    let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::EXEC;
    let mut image = File::from(
        fs::memfd_create("lalia-highlight-worker", flags)
            .map_err(|_| Preparation::Refused(BLOCKED))?,
    );
    let length = Reading(startup, deadline, file.take(LIMIT + 1)).copy(&mut image, BLOCKED)?;
    if length > LIMIT {
        return Err(Preparation::Refused(DAMAGED));
    }
    let seals =
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::EXEC | SealFlags::SEAL;
    fs::fcntl_add_seals(&image, seals).map_err(|_| Preparation::Refused(BLOCKED))?;
    image.rewind().map_err(|_| Preparation::Refused(BLOCKED))?;
    verify_hash(&image, startup, deadline)?;
    Ok(image)
}

/// tool/desktop-pack.py looks for these bytes in the library. A plain constant
/// can be split into instructions, as on Apple silicon.
#[used]
static WORKER_PIN: Option<&str> = option_env!("LALIA_BUILD_WORKER_SHA256");

fn verify_hash(file: &File, startup: &Startup, deadline: Instant) -> Result<(), Preparation> {
    let pin = WORKER_PIN.ok_or(Preparation::Refused("This build has no worker pin."))?;
    #[cfg(all(unix, feature = "developer"))]
    let began = Instant::now();
    let mut hash = Sha256::new();
    let n = Reading(startup, deadline, file.take(LIMIT + 1)).copy(&mut hash, DAMAGED)?;
    if n > LIMIT || format!("{:x}", hash.finalize()) != pin {
        return Err(Preparation::Refused(DAMAGED));
    }
    #[cfg(all(unix, feature = "developer"))]
    let _ = startup.0.digest.set(began.elapsed());
    Ok(())
}
