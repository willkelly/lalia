//! One live grant for the exact signed example. The worker thread owns
//! the pipes. The frame reader replaces a bounded set of questions.
pub use super::super::permissions::Rights;
use super::super::permissions::{Choices, FORMAT, Saved};
use super::{Details, Dialog, Library};
use crate::api::extension_window::{
    ExtensionActionDto, ExtensionDrawingDto, ExtensionDrawingErrorDto,
    ExtensionFailureDto as Failure, ExtensionSpaceDto, ExtensionViewDto,
};
use crate::api::extensions::drawing::reduction::{self, Indices};
use crate::api::extensions::drawing::{Preview, Request, Tree};
use crate::api::runtime;
use lalia_highlight_desktop::{Filters, Preparation, Running, Startup, cleanup};
use lalia_node::AudienceId;
use lalia_node::sync::app_writer::Grant;
use lalia_node::sync::{AccessWatch, Node};
mod calendar;
pub(super) mod dated;
mod dates;
pub(super) mod directory;
mod editor;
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
    waiting: Mutex<Option<crate::api::extension_window::ExtensionRunDto>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Off,
    Starting,
    On,
    Stopping,
    Failed(Reason),
}

pub use crate::api::extension_window::ExtensionStopDto as Reason;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub item: String,
    pub text: String,
}

pub struct Status<T = Message> {
    /// Monotone across grants and restarts. Never persist across processes.
    pub instance: u64,
    pub copy: Details,
    pub channel: String,
    pub rights: Rights,
    pub limits: lalia_node::sync::app_writer::Limits,
    pub space: Option<ExtensionSpaceDto>,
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
    Directory(directory::Request),
    Calendar(dated::Request, Vec<dated::Field>),
    Reduce(Vec<u8>, usize),
}

enum Reply {
    Mark(bool),
    Drawing(Result<Tree, ExtensionDrawingErrorDto>),
    Directory(Result<Vec<usize>, ExtensionDrawingErrorDto>),
    Calendar(Vec<usize>),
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
            Self::Directory(request) => Ok(Reply::Directory(request.ask(worker, deadline)?)),
            Self::Calendar(request, rules) => {
                let (_, order) = request.ask(|bytes| worker.draw(bytes, deadline), Some(&rules))?;
                Ok(Reply::Calendar(order))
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
    directory: directory::Pane,
    calendar: calendar::Pane,
}

pub(crate) struct Runner {
    pub(crate) copy: Details,
    pub(crate) chat: Option<AudienceId>,
    saved: Saved,
    library: Arc<Library>,
    access: tokio::sync::watch::Receiver<()>,
    authority: AccessWatch,
    writer: Option<Arc<Grant>>,
    shared: Option<Shared>,
    calendar: Option<std::sync::Weak<Node>>,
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
    pub(crate) fn waiting(&self) -> Option<crate::api::extension_window::ExtensionRunDto> {
        self.waiting.lock().unwrap().clone()
    }

    pub(crate) fn clear_waiting(&self) -> bool {
        self.waiting.lock().unwrap().take().is_some()
    }

    pub(crate) fn wait_for(
        &self,
        copy: &Details,
        choices: Choices,
        phase: crate::api::extension_window::ExtensionPhaseDto,
    ) -> io::Result<bool> {
        let mut waiting = self.waiting.lock().unwrap();
        if let Some(status) = waiting.as_mut() {
            let changed = status.phase != phase;
            status.phase = phase;
            return Ok(changed);
        }
        *waiting = Some(crate::api::extension_window::ExtensionRunDto {
            instance: instance()?,
            copy: copy.clone().into(),
            choices: choices.into(),
            phase,
            reason: None,
            space: None,
            marked: vec![],
            drawing: None,
        });
        Ok(true)
    }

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
        (copy, saved): (Details, Saved),
        access: AccessWatch,
        node: &Arc<Node>,
        wake: impl Fn() + Send + Sync + 'static,
        looking: impl Fn(u64) -> bool + Send + Sync + 'static,
    ) -> io::Result<Arc<Runner>> {
        // The dialog serializes grants. Keep frame readers out of the
        // potentially long scan of signed originals.
        if self.current().is_some() || !access.current() {
            return Err(expired());
        }
        let choices = saved.choices;
        let writer = if choices.rights.writes() {
            let chat = choices.chat.ok_or_else(expired)?;
            Some(
                access
                    .grant_limited(chat, copy.package.clone(), saved.format, choices.limits())
                    .map_err(io::Error::other)?,
            )
        } else {
            None
        };
        let shared = if choices.rights.pane {
            Some(Shared::new(node, choices.chat.ok_or_else(expired)?, &copy))
        } else {
            None
        };
        let authority = access;
        let calendar = choices
            .rights
            .dated
            .filter(|rights| rights.read)
            .map(|_| Arc::downgrade(node));
        let mut access = authority
            .extension_read(choices.chat)
            .map_err(io::Error::other)?;
        let runner = Arc::new(Runner {
            chat: choices.chat,
            saved,
            copy,
            access: access.clone(),
            authority,
            writer,
            shared,
            calendar,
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
                directory: directory::Pane::default(),
                calendar: calendar::Pane::default(),
            }),
            next: Condvar::new(),
            wake: Box::new(wake),
            looking: Box::new(looking),
            task: Mutex::default(),
            watcher: Mutex::default(),
        });
        let weak = Arc::downgrade(&runner);
        let mut changes = node.watch_state();
        *runner.watcher.lock().unwrap() = Some(runtime().spawn(async move {
            loop {
                tokio::select! {
                    _ = access.changed() => break,
                    changed = changes.changed() => if changed.is_err() { return },
                }
                if choices.rights.pane || choices.rights.dated.is_some() {
                    let Some(run) = weak.upgrade() else { return };
                    run.changed();
                }
            }
            if let Some(runner) = weak.upgrade() {
                runner.lost_access();
            }
        }));
        *self.current.lock().unwrap() = Some(runner.clone());
        self.clear_waiting();
        (runner.wake)();
        Ok(runner)
    }

    /// Keep the grant and its library lock until successful reap, even
    /// on a refusal. A failed cleanup cannot restore permission.
    pub(crate) fn retire(&self, run: &Arc<Runner>) -> io::Result<()> {
        run.finish()?;
        self.current
            .lock()
            .unwrap()
            .take_if(|r| Arc::ptr_eq(r, run));
        Ok(())
    }

    pub(crate) fn end(&self) {
        self.clear_waiting();
        if let Some(run) = self.current() {
            run.lost_access();
            let result = run.retire_with(&|| Ok(()));
            if self.retire(&run).is_err() || result.is_err() {
                eprintln!("Lalia: extension cleanup is incomplete");
            }
        }
    }
}

impl Runner {
    fn saved(&self) -> Saved {
        let mut saved = self.saved.clone();
        if let Some(writer) = &self.writer {
            saved.choices.space_bytes = writer.limits().bytes;
        }
        saved
    }

    pub(crate) fn allow_more(&self, record: [u8; 32], saved: &Saved) -> io::Result<()> {
        let mut page = self.page.lock().unwrap();
        self.check_switch(&page, Some(record))?;
        let writer = self.writer.as_ref().ok_or_else(expired)?;
        let mut expected = self.saved();
        let limits = saved.choices.limits();
        if page.phase != Phase::On
            || !self.current(&page)
            || !saved.choices.on
            || limits.bytes <= expected.choices.space_bytes
        {
            return Err(expired());
        }
        expected.choices.space_bytes = limits.bytes;
        if !expected.same_grant(saved) || !self.library.matches(&self.copy) {
            return Err(expired());
        }
        if let Err(error) = self.library.save(&self.copy, saved) {
            self.cancel(&mut page, true);
            writer.revoke().map_err(io::Error::other)?;
            return Err(error);
        }
        writer.allow_more(limits).map_err(io::Error::other)?;
        page.pane.full = false;
        (self.wake)();
        Ok(())
    }

    pub(crate) fn matches(&self, saved: Option<&Saved>) -> bool {
        let page = self.page.lock().unwrap();
        saved.is_some_and(|record| {
            self.saved().same_grant(record)
                && (record.choices.on || !matches!(page.phase, Phase::On | Phase::Starting))
        })
    }

    fn current(&self, page: &Page) -> bool {
        self.access.has_changed().is_ok()
            && self
                .writer
                .as_ref()
                .is_none_or(|writer| page.reading.is_some() && writer.reading() == page.reading)
    }

    fn lost_access(&self) {
        let mut page = self.page.lock().unwrap();
        if !page.revoked && self.access.has_changed().is_err() {
            page.startup.cancel();
            self.phase(&mut page, Phase::Failed(Reason::AccessLost));
        }
    }

    fn check_switch(&self, page: &Page, record: Option<[u8; 32]>) -> io::Result<()> {
        if page.revoked || record.is_some() && record != self.library.record_id(&self.copy.name) {
            return Err(expired());
        }
        Ok(())
    }

    pub(crate) fn turn_off(&self, record: Option<[u8; 32]>) -> io::Result<()> {
        let mut task = self.task.lock().unwrap();
        let result = {
            let mut page = self.page.lock().unwrap();
            self.check_switch(&page, record)?;
            let result = self.saved().switch(&self.library, &self.copy, false, None);
            self.cancel(&mut page, false);
            if let Some(writer) = &self.writer {
                writer.cancel_pending().map_err(io::Error::other)?;
            }
            result
        };
        self.reap(&mut task)?;
        result
    }

    pub(crate) fn status<T>(
        self: &Arc<Self>,
        mark: impl Fn(&Message) -> T,
    ) -> io::Result<Status<T>> {
        let mut page = self.page.lock().unwrap();
        if page.revoked
            || (self.writer.is_none() || matches!(page.phase, Phase::On | Phase::Starting))
                && !self.current(&page)
        {
            return Err(expired());
        }
        self.refresh(&mut page);
        let limits = self.saved().choices.limits();
        let mut answer = Status {
            instance: page.instance,
            copy: self.copy.clone(),
            channel: self
                .chat
                .map(|id| hex::encode(id.as_bytes()))
                .unwrap_or_default(),
            rights: self.saved.choices.rights,
            limits,
            space: self.writer.as_ref().and_then(|writer| {
                let used = writer.used_bytes();
                let limit = limits.bytes;
                if page.pane.full || used >= limit {
                    Some(ExtensionSpaceDto::Full)
                } else if used >= limit - limit / 5 {
                    Some(ExtensionSpaceDto::Near)
                } else {
                    None
                }
            }),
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
        if page.phase == Phase::On && answer.rights.sources.is_some() {
            answer.drawing = page.directory.status(&self.authority);
        }
        if page.phase == Phase::On && self.calendar.is_some() {
            answer.drawing = page.calendar.status();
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
        page.phase = match phase {
            Phase::Failed(reason) if !page.revoked => {
                let why = if self.access.has_changed().is_err() {
                    Reason::AccessLost
                } else {
                    reason
                };
                let saved = self
                    .saved()
                    .switch(&self.library, &self.copy, false, Some(why));
                // The worker and the access watcher can see the loss in
                // either order. Retire under the same lock as the save.
                if why == Reason::AccessLost {
                    page.revoked = true;
                    if let Some(writer) = &self.writer
                        && writer.revoke().is_err()
                    {
                        eprintln!("Lalia: could not retire the extension grant");
                    }
                }
                if saved.is_err() {
                    Phase::Failed(Reason::SaveFailed)
                } else {
                    Phase::Failed(why)
                }
            }
            Phase::Off | Phase::Starting | Phase::On | Phase::Stopping | Phase::Failed(_) => phase,
        };
        page.questions.clear();
        page.pane = Pane::default();
        page.directory = directory::Pane::default();
        page.calendar = calendar::Pane::default();
        (self.wake)();
        self.next.notify_one();
    }

    /// Serialize the durable decision with switches and worker failure.
    /// Even if the disk failed, stop admitting input locally. Joining a
    /// worker waits until after the caller releases the dialog lock.
    pub(crate) fn retire_with(&self, save: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
        let mut page = self.page.lock().unwrap();
        let result = save();
        self.cancel(&mut page, true);
        if let Some(writer) = &self.writer {
            writer.revoke().map_err(io::Error::other)?;
        }
        result
    }

    fn cancel(&self, page: &mut Page, revoke: bool) {
        page.revoked |= revoke;
        if matches!(page.phase, Phase::Starting | Phase::On) {
            page.startup.cancel();
            self.phase(page, Phase::Stopping);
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

    fn finish(&self) -> io::Result<()> {
        self.reap(&mut self.task.lock().unwrap())
    }

    fn reap(&self, task: &mut Option<JoinHandle<io::Result<()>>>) -> io::Result<()> {
        if let Err(error) = Self::join(task) {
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

    pub(crate) fn launch(
        self: &Arc<Self>,
        switch: bool,
        record: Option<[u8; 32]>,
    ) -> io::Result<()> {
        let mut task = self
            .task
            .try_lock()
            .map_err(|_| io::ErrorKind::WouldBlock)?;
        {
            let mut page = self.page.lock().unwrap();
            self.check_switch(&page, record)?;
            let allowed = self.saved.choices.rights.enabled();
            if !allowed || !matches!(page.phase, Phase::Off | Phase::Failed(_)) {
                return Err(expired());
            }
            page.reading = self.writer.as_ref().and_then(|writer| writer.reading());
            if !self.current(&page) {
                return Err(expired());
            }
            if switch {
                self.saved().switch(&self.library, &self.copy, true, None)?;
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
            Interface::Drawing | Interface::Directory(_) | Interface::Dated { .. } => {
                image.drawing(package.component)
            }
            Interface::Reducing | Interface::Named { .. } => image.reducing(package.component),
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
        // The signed component and the empty installation question are
        // identical on restart. Never let a month redefine the editor.
        let rules = if self.calendar.is_some() {
            let deadline = Instant::now() + Duration::from_millis(50);
            match dated::Request::empty()?.ask(|bytes| worker.draw(bytes, deadline), None) {
                Ok((rules, _)) => rules,
                Err(_) => return worker.shutdown().map(|()| Reason::Crashed),
            }
        } else {
            Vec::new()
        };
        {
            let mut page = self.page.lock().unwrap();
            if page.phase != Phase::Starting || !self.current(&page) {
                drop(page);
                return worker.shutdown().map(|()| Reason::Unavailable);
            }
            page.dispatched = 0;
            self.phase(&mut page, Phase::On);
            page.calendar.rules = rules;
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
                    } else if let Ok(Reply::Directory(order)) = reply {
                        page.questions.clear();
                        page.directory.drawn(order);
                        (self.wake)();
                    } else if let Ok(Reply::Calendar(order)) = reply {
                        page.questions.clear();
                        page.calendar.drawn(order);
                        (self.wake)();
                    } else {
                        *state = State::Judged(reply.unwrap_or(Reply::Mark(false)));
                        page.pane.drawn();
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
                Interface::Directory(_) => self.directory_current(&page),
                Interface::Dated { .. } => self.calendar_current(&page),
                Interface::Drawing | Interface::Reducing | Interface::Named { .. } => {
                    self.saved.choices.rights.pane && !page.revoked
                }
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
