//! One session grant for the exact signed example. The worker thread owns
//! the pipes. The frame reader replaces a bounded set of questions.
use super::{Details, Dialog, Library, installation::PIN};
use lalia_highlight_desktop::{Filters, Preparation, Running, Startup, cleanup};
use lalia_node::AudienceId;
use lalia_node::sync::AccessWatch;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Owner {
    current: Mutex<Option<Arc<Runner>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Off,
    Starting,
    On,
    Stopping,
    Failed(Reason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Cleanup,
    MissingWorker,
    InvalidWorker,
    DamagedCopy,
    Unavailable,
    Crashed,
    TooSlow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub item: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rights {
    pub read: bool,
    pub mark: bool,
}

pub struct Status<T = Message> {
    /// Monotone across grants and restarts. Never persist across processes.
    pub instance: u64,
    pub copy: Details,
    pub channel: String,
    pub rights: Rights,
    pub phase: Phase,
    pub pending: usize,
    pub dispatched: u64,
    pub marks: Vec<T>,
}

enum State {
    Waiting,
    Retry,
    Asked(Arc<()>),
    Judged(bool),
}

struct Page {
    instance: u64,
    phase: Phase,
    startup: Startup,
    revoked: bool,
    looking: Option<u64>,
    dispatched: u64,
    rows: Vec<(Message, State)>,
}

pub(crate) struct Runner {
    pub(crate) copy: Details,
    pub(crate) chat: AudienceId,
    rights: Rights,
    library: Arc<Library>,
    access: AccessWatch,
    page: Mutex<Page>,
    next: Condvar,
    wake: Box<dyn Fn() + Send + Sync>,
    looking: Box<dyn Fn(u64) -> bool + Send + Sync>,
    task: Mutex<Option<JoinHandle<io::Result<()>>>>,
    watcher: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

fn expired() -> io::Error {
    io::Error::other("extension permission expired")
}

fn instance() -> io::Result<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| expired())
}

impl Owner {
    pub(crate) fn current(&self) -> Option<Arc<Runner>> {
        self.current.lock().unwrap().clone()
    }

    pub(crate) fn open(&self, dir: &std::path::Path) -> io::Result<Dialog> {
        let Some(run) = self.current() else {
            return Dialog::open(dir);
        };
        Ok(Dialog {
            window: None,
            library: run.library.clone(),
            reading: None,
            pending: None,
        })
    }

    pub(crate) fn grant(
        &self,
        dialog: &Dialog,
        choice: (AudienceId, Rights, Details),
        access: AccessWatch,
        runtime: &tokio::runtime::Runtime,
        wake: impl Fn() + Send + Sync + 'static,
        looking: impl Fn(u64) -> bool + Send + Sync + 'static,
    ) -> io::Result<Arc<Runner>> {
        let mut current = self.current.lock().unwrap();
        if current.is_some() || !access.current() {
            return Err(expired());
        }
        let runner = Arc::new(Runner {
            chat: choice.0,
            rights: choice.1,
            copy: choice.2,
            access: access.clone(),
            library: dialog.library.clone(),
            page: Mutex::new(Page {
                instance: instance()?,
                phase: Phase::Off,
                startup: Startup::default(),
                revoked: false,
                looking: None,
                dispatched: 0,
                rows: vec![],
            }),
            next: Condvar::new(),
            wake: Box::new(wake),
            looking: Box::new(looking),
            task: Mutex::default(),
            watcher: Mutex::default(),
        });
        let weak = Arc::downgrade(&runner);
        *runner.watcher.lock().unwrap() = Some(runtime.spawn(async move {
            access.invalidated().await;
            if let Some(runner) = weak.upgrade() {
                runner.cancel(true);
            }
        }));
        *current = Some(runner.clone());
        (runner.wake)();
        Ok(runner)
    }

    /// Keep the grant and its library lock until successful reap, even
    /// on a refusal. A failed cleanup cannot restore permission.
    pub(crate) fn retire(&self, run: &Arc<Runner>) -> io::Result<()> {
        run.stop(true)?;
        self.current
            .lock()
            .unwrap()
            .take_if(|r| Arc::ptr_eq(r, run));
        Ok(())
    }

    pub(crate) fn end(&self) {
        if let Some(run) = self.current()
            && self.retire(&run).is_err()
        {
            eprintln!("Lalia: extension cleanup is incomplete");
        }
    }
}

impl Runner {
    pub(crate) fn status<T>(&self, mark: impl Fn(&Message) -> T) -> io::Result<Status<T>> {
        let page = self.page.lock().unwrap();
        if page.revoked || !self.access.current() {
            return Err(expired());
        }
        let mut answer = Status {
            instance: page.instance,
            copy: self.copy.clone(),
            channel: hex::encode(self.chat.as_bytes()),
            rights: self.rights,
            phase: page.phase,
            pending: 0,
            dispatched: page.dispatched,
            marks: vec![],
        };
        for (row, state) in &page.rows {
            match state {
                State::Waiting | State::Retry | State::Asked(_) => answer.pending += 1,
                State::Judged(true) => answer.marks.push(mark(row)),
                State::Judged(false) => {}
            }
        }
        Ok(answer)
    }

    pub(crate) fn offer(&self, looking: Option<u64>, rows: impl Iterator<Item = Message>) {
        let mut page = self.page.lock().unwrap();
        if page.phase != Phase::On {
            return;
        }
        let mut before = std::mem::take(&mut page.rows);
        page.looking = looking;
        for row in rows.take(64) {
            if let Some(i) = before.iter().position(|(old, _)| *old == row) {
                page.rows.push(before.swap_remove(i));
            } else if looking.is_some() {
                page.rows.push((row, State::Waiting));
            }
        }
        if looking.is_some() {
            self.next.notify_one();
        }
    }

    fn phase(&self, page: &mut Page, phase: Phase) {
        page.phase = phase;
        page.rows.clear();
        (self.wake)();
        self.next.notify_one();
    }

    pub(crate) fn cancel(&self, revoke: bool) {
        let mut page = self.page.lock().unwrap();
        page.revoked |= revoke;
        if matches!(page.phase, Phase::Starting | Phase::On) {
            page.startup.cancel();
            self.phase(&mut page, Phase::Stopping);
        } else if revoke {
            (self.wake)();
        }
    }

    fn join(task: &mut Option<JoinHandle<io::Result<()>>>) -> io::Result<()> {
        if let Some(thread) = task.take() {
            thread
                .join()
                .map_err(|_| io::Error::other("worker thread failed"))??;
        }
        cleanup()
    }

    pub(crate) fn stop(&self, revoke: bool) -> io::Result<()> {
        self.cancel(revoke);
        let mut task = self.task.lock().unwrap();
        self.cancel(revoke);
        if let Err(error) = Self::join(&mut task) {
            self.phase(
                &mut self.page.lock().unwrap(),
                Phase::Failed(Reason::Cleanup),
            );
            return Err(error);
        }
        let mut page = self.page.lock().unwrap();
        if page.phase == Phase::Stopping {
            self.phase(&mut page, Phase::Off);
        }
        Ok(())
    }

    pub(crate) fn start(self: &Arc<Self>) -> io::Result<()> {
        let mut task = self
            .task
            .try_lock()
            .map_err(|_| io::ErrorKind::WouldBlock)?;
        {
            let mut page = self.page.lock().unwrap();
            if page.revoked
                || !self.rights.read
                || !self.rights.mark
                || !self.access.current()
                || !matches!(page.phase, Phase::Off | Phase::Failed(_))
            {
                return Err(expired());
            }
            page.instance = instance()?;
            page.startup = Startup::default();
            self.phase(&mut page, Phase::Starting);
        }
        let run = self.clone();
        if let Err(error) = Self::join(&mut task) {
            self.phase(
                &mut self.page.lock().unwrap(),
                Phase::Failed(Reason::Cleanup),
            );
            return Err(error);
        }
        let result = thread::Builder::new().spawn(move || {
            let result = run.drive();
            let mut page = run.page.lock().unwrap();
            if matches!(page.phase, Phase::Starting | Phase::On) {
                // Publish failure only as this thread's last action. Turn on
                // can now join and retry cleanup without replaying the error.
                run.phase(&mut page, Phase::Failed(result.unwrap_or(Reason::Cleanup)));
                return Ok(());
            }
            // A concurrent Off or removal must see its own cleanup failure.
            result.map(|_| ())
        });
        match result {
            Ok(thread) => {
                *task = Some(thread);
                Ok(())
            }
            Err(e) => {
                self.phase(
                    &mut self.page.lock().unwrap(),
                    Phase::Failed(Reason::Unavailable),
                );
                Err(e)
            }
        }
    }

    fn worker(&self) -> Result<Running, Reason> {
        let startup = self.page.lock().unwrap().startup.clone();
        let example = self
            .library
            .installed(&self.copy.name)
            .map_err(|_| Reason::DamagedCopy)?;
        let package = example.details();
        if package.pin != self.copy.pin || hex::encode(package.pin) != PIN {
            return Err(Reason::DamagedCopy);
        }
        if !self.access.current() {
            return Err(Reason::Unavailable);
        }
        let image = Filters::reserve(1)
            .map_err(|_| Reason::Unavailable)?
            .prepare_for(startup)
            .map_err(|error| match error {
                Preparation::Missing => Reason::MissingWorker,
                Preparation::Refused(_) => Reason::InvalidWorker,
            })?;
        if !matches!(self.page.lock().unwrap().phase, Phase::Starting | Phase::On)
            || !self.access.current()
        {
            return Err(Reason::Unavailable);
        }
        let worker = image
            .start(package.component)
            .map_err(|_| Reason::Crashed)?;
        if !self.access.current()
            || !self
                .library
                .installed(&self.copy.name)
                .is_ok_and(|p| p.bytes == example.bytes)
        {
            worker.shutdown().map_err(|_| Reason::Cleanup)?;
            return Err(Reason::DamagedCopy);
        }
        Ok(worker)
    }

    fn drive(&self) -> io::Result<Reason> {
        let mut worker = match self.worker() {
            Ok(worker) => worker,
            Err(reason) => return Ok(reason),
        };
        {
            let mut page = self.page.lock().unwrap();
            if page.phase != Phase::Starting || !self.access.current() {
                drop(page);
                return worker.shutdown().map(|()| Reason::Unavailable);
            }
            page.dispatched = 0;
            self.phase(&mut page, Phase::On);
        }
        let mut slow = 0;
        loop {
            let Some((ticket, text, retried)) = self.take() else {
                return worker.shutdown().map(|()| Reason::Unavailable);
            };
            let deadline = Instant::now() + Duration::from_millis(50);
            let reply = worker.filter(text, false, false, deadline);
            let timed_out = reply
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::TimedOut);
            let disconnected = reply.as_ref().is_err_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
                )
            });
            if !matches!(reply, Ok(0 | 3)) && !timed_out && (!disconnected || retried) {
                return worker.shutdown().map(|()| Reason::Crashed);
            }
            if !disconnected {
                slow = if timed_out { slow + 1 } else { 0 };
            }
            {
                let mut page = self.page.lock().unwrap();
                if page.phase != Phase::On || !self.access.current() {
                    drop(page);
                    return worker.shutdown().map(|()| Reason::Unavailable);
                }
                if slow == 3 {
                    drop(page);
                    return worker.shutdown().map(|()| Reason::TooSlow);
                }
                for (_, state) in &mut page.rows {
                    if matches!(state, State::Asked(q) if Arc::ptr_eq(q, &ticket)) {
                        if disconnected {
                            // An idle child may have died before seeing this
                            // row. Retry once, only while the question lives.
                            *state = State::Retry;
                        } else {
                            *state = State::Judged(matches!(reply, Ok(3)));
                            (self.wake)();
                        }
                        break;
                    }
                }
            }
            if timed_out || disconnected {
                worker.shutdown()?;
                if self.page.lock().unwrap().phase != Phase::On {
                    return Ok(Reason::Unavailable);
                }
                worker = match self.worker() {
                    Ok(worker) => worker,
                    Err(reason) => return Ok(reason),
                };
            }
        }
    }

    fn take(&self) -> Option<(Arc<()>, String, bool)> {
        let mut page = self.page.lock().unwrap();
        while page.phase == Phase::On && self.access.current() {
            if page.looking.is_some_and(&self.looking)
                && let Some((row, state)) = page
                    .rows
                    .iter_mut()
                    .find(|(_, s)| matches!(s, State::Waiting | State::Retry))
            {
                let ticket = Arc::new(());
                let retried = matches!(state, State::Retry);
                *state = State::Asked(ticket.clone());
                let text = row.text.clone();
                page.dispatched += 1;
                return Some((ticket, text, retried));
            }
            page = self.next.wait(page).unwrap();
        }
        None
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        if let Some(task) = self.watcher.get_mut().unwrap().take() {
            task.abort();
        }
    }
}
