//! One session grant for the exact signed example. The worker thread owns
//! the pipes. The frame reader replaces a bounded set of questions.
use super::{Details, Dialog, Library};
use crate::api::extension_window::{
    ExtensionActionDto, ExtensionDrawingDto, ExtensionDrawingErrorDto,
    ExtensionFailureDto as Failure, ExtensionViewDto,
};
use crate::api::extensions::drawing::reduction::{self, Indices};
use crate::api::extensions::drawing::{Preview, Request, Tree};
use crate::api::runtime;
use lalia_highlight_desktop::{Filters, Preparation, Running, Startup, cleanup};
use lalia_node::AudienceId;
use lalia_node::sync::{AccessWatch, Node};
mod lists;
use lalia_release::package::Interface;
use lists::{Pane, Shared};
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
    pub pane: bool,
}

impl Rights {
    pub(crate) fn compatible(self, copy: &Details) -> bool {
        match copy.interface {
            Interface::Highlight => !self.pane,
            Interface::Drawing | Interface::Reducing => !self.read && !self.mark,
        }
    }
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
    pub drawing: Option<ExtensionDrawingDto>,
}

#[derive(Clone, PartialEq, Eq)]
enum Question {
    Highlight(Message),
    Draw(Request),
    Reduce(Vec<u8>, usize),
}

enum Reply {
    Mark(bool),
    Drawing(Result<Tree, ExtensionDrawingErrorDto>),
    Reduced(Indices),
}

impl Question {
    fn ask(self, worker: &mut Running, deadline: Instant) -> io::Result<Reply> {
        match self {
            Self::Highlight(row) => match worker.filter(row.text, false, false, deadline)? {
                0 => Ok(Reply::Mark(false)),
                3 => Ok(Reply::Mark(true)),
                _ => Err(io::ErrorKind::InvalidData.into()),
            },
            Self::Draw(request) => {
                let bytes = worker.draw(request.bytes, deadline)?;
                Ok(Reply::Drawing(Tree::read(&bytes, &request.ids)))
            }
            Self::Reduce(request, sent) => {
                let bytes = worker.reduce(request, deadline)?;
                reduction::check(&bytes, sent)
                    .map(Reply::Reduced)
                    .map_err(|_| io::ErrorKind::InvalidData.into())
            }
        }
    }
}

enum State {
    Waiting,
    Retry,
    Asked(Arc<()>),
    Judged(Reply),
}

struct Page {
    instance: u64,
    phase: Phase,
    startup: Startup,
    revoked: bool,
    reading: Option<u64>,
    looking: Option<u64>,
    dispatched: u64,
    questions: Vec<(Question, State)>,
    pane: Pane,
}

pub(crate) struct Runner {
    pub(crate) copy: Details,
    pub(crate) chat: AudienceId,
    rights: Rights,
    library: Arc<Library>,
    access: AccessWatch,
    shared: Option<Shared>,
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
        (node, trial): (&Arc<Node>, Option<&str>),
        wake: impl Fn() + Send + Sync + 'static,
        looking: impl Fn(u64) -> bool + Send + Sync + 'static,
    ) -> io::Result<Arc<Runner>> {
        let mut current = self.current.lock().unwrap();
        if current.is_some() || !access.current() {
            return Err(expired());
        }
        let shared = if choice.1.pane {
            Some(Shared::new(node, &access, choice.0, &choice.2, trial)?)
        } else {
            None
        };
        let runner = Arc::new(Runner {
            chat: choice.0,
            rights: choice.1,
            copy: choice.2,
            access: access.clone(),
            shared,
            library: dialog.library.clone(),
            page: Mutex::new(Page {
                instance: instance()?,
                phase: Phase::Off,
                startup: Startup::default(),
                revoked: false,
                reading: None,
                looking: None,
                dispatched: 0,
                questions: vec![],
                pane: Pane::default(),
            }),
            next: Condvar::new(),
            wake: Box::new(wake),
            looking: Box::new(looking),
            task: Mutex::default(),
            watcher: Mutex::default(),
        });
        let weak = Arc::downgrade(&runner);
        let mut changes = runner.shared.as_ref().map(|_| node.watch_state());
        *runner.watcher.lock().unwrap() = Some(runtime().spawn(async move {
            if let Some(changes) = &mut changes {
                while changes.changed().await.is_ok() {
                    let Some(run) = weak.upgrade() else { return };
                    run.changed();
                }
            } else {
                access.invalidated().await;
            }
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
    fn current(&self, page: &Page) -> bool {
        match &self.shared {
            None => self.access.current(),
            Some(shared) => page.reading.is_some() && shared.grant.reading() == page.reading,
        }
    }

    pub(crate) fn status<T>(
        self: &Arc<Self>,
        mark: impl Fn(&Message) -> T,
    ) -> io::Result<Status<T>> {
        let mut page = self.page.lock().unwrap();
        if page.revoked
            || (self.shared.is_none() || matches!(page.phase, Phase::On | Phase::Starting))
                && !self.current(&page)
        {
            return Err(expired());
        }
        self.refresh(&mut page);
        let mut answer = Status {
            instance: page.instance,
            copy: self.copy.clone(),
            channel: hex::encode(self.chat.as_bytes()),
            rights: self.rights,
            phase: page.phase,
            pending: 0,
            dispatched: page.dispatched,
            marks: vec![],
            drawing: page.pane.without_guest(),
        };
        for (question, state) in &page.questions {
            match (question, state) {
                (_, State::Waiting | State::Retry | State::Asked(_)) => answer.pending += 1,
                (Question::Highlight(row), State::Judged(Reply::Mark(true))) => {
                    answer.marks.push(mark(row));
                }
                (Question::Draw(_), State::Judged(Reply::Drawing(result))) => {
                    answer.drawing = Some(page.pane.display(result));
                }
                (_, State::Judged(_)) => {}
            }
        }
        if let Some(drawing) = &answer.drawing
            && drawing.error.is_none()
        {
            page.pane.last.clone_from(&drawing.rows);
        }
        Ok(answer)
    }

    pub(crate) fn offer(&self, looking: Option<u64>, rows: impl Iterator<Item = Message>) {
        if self.copy.interface != Interface::Highlight {
            return;
        }
        let mut page = self.page.lock().unwrap();
        if page.phase != Phase::On {
            return;
        }
        let mut before = std::mem::take(&mut page.questions);
        page.looking = looking;
        for question in rows.take(64).map(Question::Highlight) {
            if let Some(i) = before.iter().position(|(old, _)| *old == question) {
                page.questions.push(before.swap_remove(i));
            } else if looking.is_some() {
                page.questions.push((question, State::Waiting));
            }
        }
        if looking.is_some() {
            self.next.notify_one();
        }
    }

    fn phase(&self, page: &mut Page, phase: Phase) {
        page.phase = phase;
        page.questions.clear();
        page.pane = Pane::default();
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
        if revoke && let Some(shared) = &self.shared {
            shared.grant.revoke().map_err(io::Error::other)?;
        }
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
            let allowed = match self.copy.interface {
                Interface::Highlight => self.rights.read && self.rights.mark,
                Interface::Drawing | Interface::Reducing => self.rights.pane,
            };
            if page.revoked || !allowed || !matches!(page.phase, Phase::Off | Phase::Failed(_)) {
                return Err(expired());
            }
            page.reading = self.shared.as_ref().and_then(|s| s.grant.reading());
            if !self.current(&page) {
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
        if package.pin != self.copy.pin || !self.copy.pinned() {
            return Err(Reason::DamagedCopy);
        }
        if !self.current(&self.page.lock().unwrap()) {
            return Err(Reason::Unavailable);
        }
        let image = Filters::reserve(1)
            .map_err(|_| Reason::Unavailable)?
            .prepare_for(startup)
            .map_err(|error| match error {
                Preparation::Missing => Reason::MissingWorker,
                Preparation::Refused(_) => Reason::InvalidWorker,
            })?;
        {
            let page = self.page.lock().unwrap();
            if !matches!(page.phase, Phase::Starting | Phase::On) || !self.current(&page) {
                return Err(Reason::Unavailable);
            }
        }
        let worker = match package.interface {
            Interface::Highlight => image.start(package.component),
            Interface::Drawing => image.drawing(package.component),
            Interface::Reducing => image.reducing(package.component),
        }
        .map_err(|_| Reason::Crashed)?;
        if !self.current(&self.page.lock().unwrap())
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
            if page.phase != Phase::Starting || !self.current(&page) {
                drop(page);
                return worker.shutdown().map(|()| Reason::Unavailable);
            }
            page.dispatched = 0;
            self.phase(&mut page, Phase::On);
        }
        let mut slow = 0;
        loop {
            let Some((ticket, question, retried)) = self.take() else {
                return worker.shutdown().map(|()| Reason::Unavailable);
            };
            let deadline = Instant::now() + Duration::from_millis(50);
            let reply = question.ask(&mut worker, deadline);
            let timed_out = reply
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::TimedOut);
            let late_drawing = timed_out && self.copy.interface != Interface::Highlight;
            let disconnected = reply.as_ref().is_err_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
                )
            });
            if reply.is_err()
                && !timed_out
                && (!disconnected || retried || self.copy.interface != Interface::Highlight)
            {
                return worker.shutdown().map(|()| Reason::Crashed);
            }
            if !disconnected && !late_drawing {
                slow = if timed_out { slow + 1 } else { 0 };
            }
            {
                let mut page = self.page.lock().unwrap();
                if page.phase != Phase::On || !self.current(&page) {
                    drop(page);
                    return worker.shutdown().map(|()| Reason::Unavailable);
                }
                if slow == 3 {
                    drop(page);
                    return worker.shutdown().map(|()| Reason::TooSlow);
                }
                if let Some((_, state)) = page
                    .questions
                    .iter_mut()
                    .find(|(_, state)| matches!(state, State::Asked(q) if Arc::ptr_eq(q, &ticket)))
                {
                    if late_drawing && retried {
                        drop(page);
                        return worker.shutdown().map(|()| Reason::TooSlow);
                    }
                    if disconnected || late_drawing {
                        // A pure draw can run again on a fresh worker.
                        // Retry the question, never the action that made it.
                        *state = State::Retry;
                    } else if let Ok(Reply::Reduced(indices)) = reply {
                        page.questions.clear();
                        page.pane.reduced(indices);
                    } else {
                        *state = State::Judged(reply.unwrap_or(Reply::Mark(false)));
                        (self.wake)();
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

    fn take(&self) -> Option<(Arc<()>, Question, bool)> {
        let mut page = self.page.lock().unwrap();
        while page.phase == Phase::On && self.current(&page) {
            let visible = match self.copy.interface {
                Interface::Highlight => page.looking.is_some_and(&self.looking),
                Interface::Drawing | Interface::Reducing => self.rights.pane && !page.revoked,
            };
            if visible
                && let Some((question, state)) = page
                    .questions
                    .iter_mut()
                    .find(|(_, s)| matches!(s, State::Waiting | State::Retry))
            {
                let ticket = Arc::new(());
                let retried = matches!(state, State::Retry);
                *state = State::Asked(ticket.clone());
                let question = question.clone();
                page.dispatched += 1;
                return Some((ticket, question, retried));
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
