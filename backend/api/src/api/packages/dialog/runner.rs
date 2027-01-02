//! One live grant per installed package. Each worker thread owns
//! the pipes. The frame reader replaces a bounded set of questions.
pub use super::super::permissions::Rights;
use super::super::permissions::{Choices, Saved, Switch};
use super::{Details, Dialog, Library};
use crate::api::extension_window::{
    ExtensionActionDto, ExtensionDrawingDto, ExtensionDrawingErrorDto,
    ExtensionFailureDto as Failure, ExtensionFrameDto, ExtensionSpaceDto, ExtensionViewDto,
    ReaderWarningDto,
};
use crate::api::extensions::drawing::reduction::{self, Indices};
use crate::api::extensions::drawing::{Preview, Request, Tree, dated, wire};
use crate::api::extensions::notice::failed_start;
use crate::api::runtime;
use lalia_highlight_desktop::{Owner as WorkerOwner, Place, Preparation, Running, Startup};
use lalia_node::sync::app_reader::ReadLane;
use lalia_node::sync::app_writer::Grant;
use lalia_node::sync::{AccessWatch, Node};
use lalia_node::{AudienceId, ChatAuthorId};
mod admission;
mod calendar;
mod cards;
pub(super) mod command;
mod dates;
pub(super) mod directory;
mod editor;
mod records;
mod schedule;
mod timeouts;
use records::{Pane, Shared};
use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type Run = crate::api::extension_window::ExtensionRunDto;

fn author_name(directory: &lalia_node::sync::app::Directory, author: ChatAuthorId) -> String {
    match author {
        ChatAuthorId::Member(id) => directory.member_name(id).unwrap_or("Unknown").to_owned(),
        ChatAuthorId::Device(id) => directory.device_name(id),
    }
}

static READS: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(admission::reads);

#[derive(Default)]
struct Grants {
    draws: BTreeMap<[u8; 16], u64>,
    current: BTreeMap<Vec<u8>, Arc<Runner>>,
    waiting: BTreeMap<Vec<u8>, Arc<Waiting>>,
}

#[derive(Clone)]
pub(crate) struct Waiting {
    pub(crate) run: Run,
    pub(crate) revision: u64,
    pub(crate) access: Option<tokio::sync::watch::Receiver<()>>,
}

#[derive(Default)]
pub(crate) struct Owner(Mutex<Grants>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Off,
    Starting,
    On,
    Stopping,
    WaitingCapacity,
    WaitingOpen,
    Failed(Reason),
}

impl Phase {
    pub(crate) fn enabled(self) -> bool {
        matches!(
            self,
            Self::On | Self::Starting | Self::WaitingCapacity | Self::WaitingOpen
        )
    }
}

pub use crate::api::extension_window::ExtensionStopDto as Reason;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub item: String,
    pub text: String,
}

pub struct Status<T = Message> {
    pub grant: u64,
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
    Command([u8; 16], command::Request),
    Draw(Request),
    Directory(directory::Request),
    Calendar(dated::Request, Vec<dated::Field>),
    Reduce(Vec<u8>, usize),
}

enum Reply {
    Mark(bool),
    Command([u8; 16], command::Reply),
    Drawing(Result<Tree, ExtensionDrawingErrorDto>),
    Directory(Result<Vec<usize>, ExtensionDrawingErrorDto>),
    Calendar(Vec<usize>),
    Reduced(Indices),
}

impl Question {
    fn ask(self, worker: &mut Running, deadline: Instant, run: &Runner) -> io::Result<Reply> {
        match self {
            Self::Command(window, request) => request
                .ask(|bytes| worker.draw(bytes, deadline))
                .map(|answer| Reply::Command(window, answer)),
            Self::Highlight(row) => match worker.filter(row.text, false, false, deadline)? {
                0 => Ok(Reply::Mark(false)),
                3 => Ok(Reply::Mark(true)),
                _ => Err(io::ErrorKind::InvalidData.into()),
            },
            Self::Draw(request) => {
                let bytes = worker.draw(request.bytes, deadline)?;
                Ok(Reply::Drawing(Tree::bind(
                    &bytes,
                    &request.ids,
                    &request.captions,
                    |kind| run.copy.request.formats[&run.saved.format].contains(&kind),
                )))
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
    work: schedule::Work,
    grant: u64,
    readers: Option<ReaderWarningDto>,
    instance: u64,
    phase: Phase,
    startup: Startup,
    revoked: bool,
    reading: Option<u64>,
    looking: Option<u64>,
    dispatched: u64,
    questions: Vec<(Question, State)>,
    commands: cards::Windows,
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
    page: Mutex<Page>,
    worker_owner: WorkerOwner,
    #[cfg(windows)]
    home: Arc<super::super::worker_profile::Home>,
    revision: Arc<AtomicU64>,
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
    pub(crate) fn snapshot(&self) -> (Vec<Arc<Runner>>, Vec<Arc<Waiting>>) {
        let grants = self.0.lock().unwrap();
        (
            grants.current.values().cloned().collect(),
            grants.waiting.values().cloned().collect(),
        )
    }

    pub(crate) fn waiting(&self, copy: &Details) -> Option<Arc<Waiting>> {
        self.0.lock().unwrap().waiting.get(&copy.package).cloned()
    }

    pub(crate) fn clear_waiting(&self, name: Option<&str>) -> bool {
        let mut grants = self.0.lock().unwrap();
        let before = grants.waiting.len();
        grants
            .waiting
            .retain(|_, r| name.is_some_and(|n| n != r.run.copy.name));
        before != grants.waiting.len()
    }

    pub(crate) fn wait_for(
        &self,
        copy: &Details,
        choices: Choices,
        phase: crate::api::extension_window::ExtensionPhaseDto,
        access: Option<tokio::sync::watch::Receiver<()>>,
    ) -> io::Result<bool> {
        let mut grants = self.0.lock().unwrap();
        let choices = choices.into();
        if let Some(status) = grants.waiting.get_mut(&copy.package) {
            let status = Arc::make_mut(status);
            status.access = access;
            let changed = status.run.phase != phase || status.run.choices != choices;
            if changed {
                status.revision = status.revision.checked_add(1).ok_or_else(expired)?;
                status.run.phase = phase;
                status.run.choices = choices;
            }
            return Ok(changed);
        }
        let id = instance()?;
        grants.waiting.insert(
            copy.package.clone(),
            Arc::new(Waiting {
                access,
                revision: 0,
                run: Run {
                    instance: id,
                    grant: id,
                    copy: copy.clone().into(),
                    choices,
                    phase,
                    reason: None,
                    space: None,
                    marked: vec![],
                    drawing: None,
                },
            }),
        );
        Ok(true)
    }

    pub(crate) fn current(&self, copy: &Details) -> Option<Arc<Runner>> {
        self.0.lock().unwrap().current.get(&copy.package).cloned()
    }

    pub(crate) fn pane(&self, key: &str) -> Option<Arc<Runner>> {
        self.0
            .lock()
            .unwrap()
            .current
            .values()
            .find(|run| run.copy.pane.as_deref() == Some(key))
            .cloned()
    }

    pub(crate) fn open(&self, dir: &std::path::Path) -> io::Result<Dialog> {
        let library = self
            .0
            .lock()
            .unwrap()
            .current
            .values()
            .next()
            .map(|r| r.library.clone());
        let Some(library) = library else {
            return Dialog::open(dir);
        };
        Ok(Dialog {
            window: None,
            library,
            reading: None,
            pending: None,
        })
    }

    pub(crate) fn grant(
        &self,
        dialog: &Dialog,
        (copy, saved): (Details, Saved),
        access: AccessWatch,
        rt: &crate::api::SessionRuntime,
        wake: impl Fn() + Send + Sync + 'static,
        looking: impl Fn(u64) -> bool + Send + Sync + 'static,
    ) -> io::Result<Arc<Runner>> {
        // The dialog serializes grants. Keep frame readers out of the
        // potentially long scan of signed originals.
        if self.current(&copy).is_some() || !access.current() {
            return Err(expired());
        }
        let node = &rt.node;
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
        let shared = if choices.rights.reads_records() {
            Some(Shared::new(
                node,
                choices.chat.ok_or_else(expired)?,
                ReadLane::new(READS.clone()),
            ))
        } else {
            None
        };
        let authority = access;
        let mut access = authority
            .extension_read(choices.chat)
            .map_err(io::Error::other)?;
        let revision = Arc::new(AtomicU64::new(0));
        let version = revision.clone();
        let id = instance()?;
        let runner = Arc::new(Runner {
            chat: choices.chat,
            saved,
            copy,
            access: access.clone(),
            authority,
            writer,
            shared,
            library: dialog.library.clone(),
            worker_owner: WorkerOwner::default(),
            #[cfg(windows)]
            home: rt.extensions.as_ref().ok_or_else(expired)?.home.clone(),
            page: Mutex::new(Page {
                work: schedule::Work::default(),
                instance: id,
                grant: id,
                readers: None,
                phase: Phase::Off,
                startup: Startup::default(),
                revoked: false,
                reading: None,
                looking: None,
                dispatched: 0,
                questions: vec![],
                commands: cards::Windows::default(),
                pane: Pane::default(),
                directory: directory::Pane::default(),
                calendar: calendar::Pane::default(),
            }),
            next: Condvar::new(),
            revision,
            wake: Box::new(move || {
                version.fetch_add(1, Ordering::Relaxed);
                wake();
            }),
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
                if choices.rights.reads_records() {
                    let Some(run) = weak.upgrade() else { return };
                    run.changed();
                }
            }
            if let Some(runner) = weak.upgrade() {
                runner.lost_access();
            }
        }));
        {
            let mut grants = self.0.lock().unwrap();
            grants.waiting.remove(&runner.copy.package);
            grants
                .current
                .insert(runner.copy.package.clone(), runner.clone());
        }
        schedule::register(&runner);
        (runner.wake)();
        Ok(runner)
    }

    /// Keep the grant and its library lock until successful reap, even
    /// on a refusal. A failed cleanup cannot restore permission.
    pub(crate) fn retire(&self, run: &Arc<Runner>) -> io::Result<()> {
        run.finish()?;
        let mut grants = self.0.lock().unwrap();
        if grants
            .current
            .get(&run.copy.package)
            .is_some_and(|r| Arc::ptr_eq(r, run))
        {
            grants.current.remove(&run.copy.package);
        }
        Ok(())
    }

    pub(crate) fn end(&self) {
        self.clear_waiting(None);
        let (runs, _) = self.snapshot();
        for run in &runs {
            run.lost_access();
            if run.retire_with(&|| Ok(())).is_err() {
                eprintln!("Lalia: could not retire the extension grant");
            }
        }
        for run in runs {
            if self.retire(&run).is_err() {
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
        if !page.phase.enabled()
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
        let Some(record) = saved else { return false };
        if page.revoked || !self.saved().same_grant(record) {
            return false;
        }
        // The failure may have been published before the Off was restored.
        record.choices.on
            || match page.phase {
                Phase::Failed(_) => record.reason.is_some(),
                Phase::Off | Phase::Stopping => true,
                Phase::On | Phase::Starting | Phase::WaitingCapacity | Phase::WaitingOpen => false,
            }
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
        let _after = schedule::AfterSwitch;
        let mut task = self.task.lock().unwrap();
        let result = {
            let mut page = self.page.lock().unwrap();
            self.check_switch(&page, record)?;
            page.commands.clear();
            let result = self.saved().switch(&self.library, &self.copy, false, None);
            self.cancel(&mut page, false);
            if result.is_ok() && matches!(page.phase, Phase::Failed(_)) {
                self.phase(&mut page, Phase::Off);
            }
            if let Some(writer) = &self.writer {
                writer.cancel_pending().map_err(io::Error::other)?;
            }
            result.map(|_| ())
        };
        self.reap(&mut task)?;
        result
    }

    pub(crate) fn status<T>(
        self: &Arc<Self>,
        mark: impl Fn(&Message) -> T,
    ) -> io::Result<Status<T>> {
        let mut page = self.page.lock().unwrap();
        self.prepare_status(&mut page)?;
        Ok(self.describe(&mut page, mark))
    }

    pub(crate) fn frame(
        self: &Arc<Self>,
        previous: &BTreeMap<u64, u64>,
        node: &Node,
    ) -> io::Result<ExtensionFrameDto> {
        let mut page = self.page.lock().unwrap();
        self.prepare_status(&mut page)?;
        let readers = self
            .chat
            .filter(|_| self.copy.request.rights.read_own)
            .and_then(|chat| {
                let kind = if self.saved.choices.rights.local_date {
                    lalia_node::sync::readers::ReaderKind::Dated
                } else {
                    lalia_node::sync::readers::ReaderKind::Records
                };
                ReaderWarningDto::for_channel(node, chat, kind)
            });
        if page.readers != readers {
            page.readers = readers;
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        let revision = self.revision.load(Ordering::Relaxed);
        let instance = page.instance;
        let run = (previous.get(&instance) != Some(&revision)).then(|| {
            let mut status = self.describe(&mut page, |row| row.item.clone());
            if let Some(drawing) = &mut status.drawing {
                if let Some(records) = &mut drawing.records {
                    records.readers.clone_from(&page.readers);
                }
                if let Some(calendar) = &mut drawing.calendar {
                    calendar.readers.clone_from(&page.readers);
                }
            }
            status.into()
        });
        Ok(ExtensionFrameDto {
            instance,
            revision,
            run,
        })
    }

    fn prepare_status(self: &Arc<Self>, page: &mut Page) -> io::Result<()> {
        if page.revoked || (self.writer.is_none() || page.phase.enabled()) && !self.current(page) {
            return Err(expired());
        }
        self.refresh(page);
        Ok(())
    }

    fn describe<T>(&self, page: &mut Page, mark: impl Fn(&Message) -> T) -> Status<T> {
        let limits = self.saved().choices.limits();
        let mut answer = Status {
            grant: page.grant,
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
            phase: if page.phase == Phase::On && page.work.waiting() {
                Phase::Starting
            } else {
                page.phase
            },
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
        if page.phase == Phase::On && answer.rights.local_date {
            answer.drawing = page.calendar.status(&page.pane.preview);
        }
        answer
    }

    pub(crate) fn offer(&self, looking: Option<u64>, rows: impl Iterator<Item = Message>) {
        if !self.copy.request.beside {
            return;
        }
        let mut page = self.page.lock().unwrap();
        let mut rows = rows.peekable();
        if page.work.show(looking.is_some() && rows.peek().is_some()) {
            schedule::wake();
        }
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
        if before
            .iter()
            .any(|(_, state)| matches!(state, State::Judged(Reply::Mark(true))))
        {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        if looking.is_some() {
            self.next.notify_one();
        }
    }

    fn phase(&self, page: &mut Page, phase: Phase) {
        page.work.release();
        let keep = matches!(phase, Phase::WaitingOpen | Phase::WaitingCapacity)
            || matches!(page.phase, Phase::WaitingOpen | Phase::WaitingCapacity)
                && phase == Phase::Starting
            || phase == Phase::On;
        if !keep || self.saved.choices.rights.submit != Some(true) {
            page.questions.clear();
            page.commands.clear();
            if self.saved.choices.rights.submit == Some(true) {
                page.work.show(false);
            }
        }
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
                let superseded = matches!(saved, Ok(Switch::AlreadyOff));
                if why == Reason::AccessLost || superseded {
                    page.revoked = true;
                    if let Some(writer) = &self.writer
                        && writer.revoke().is_err()
                    {
                        eprintln!("Lalia: could not retire the extension grant");
                    }
                }
                if superseded {
                    Phase::Off
                } else if saved.is_err() {
                    Phase::Failed(Reason::SaveFailed)
                } else {
                    Phase::Failed(why)
                }
            }
            Phase::Off
            | Phase::Starting
            | Phase::On
            | Phase::Stopping
            | Phase::Failed(_)
            | Phase::WaitingOpen
            | Phase::WaitingCapacity => phase,
        };
        page.pane.reset(keep);
        page.directory = directory::Pane::default();
        page.calendar.reset(keep);
        (self.wake)();
        self.next.notify_one();
    }

    /// Serialize the durable decision with switches and worker failure.
    /// Even if the disk failed, stop admitting input locally. Joining a
    /// worker waits until after the caller releases the dialog lock.
    pub(crate) fn retire_with(&self, save: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
        let mut page = self.page.lock().unwrap();
        page.commands.clear();
        let result = save();
        self.cancel(&mut page, true);
        if let Some(writer) = &self.writer {
            writer.revoke().map_err(io::Error::other)?;
        }
        result
    }

    fn cancel(&self, page: &mut Page, revoke: bool) {
        page.revoked |= revoke;
        if page.phase.enabled() {
            page.startup.cancel();
            self.phase(page, Phase::Stopping);
        } else if revoke {
            (self.wake)();
        }
    }

    fn join(&self, task: &mut Option<JoinHandle<io::Result<()>>>) -> io::Result<()> {
        if let Some(thread) = task.take() {
            thread
                .join()
                .map_err(|_| io::Error::other("worker thread failed"))??;
        }
        self.worker_owner.cleanup()
    }

    fn finish(&self) -> io::Result<()> {
        self.reap(&mut self.task.lock().unwrap())
    }

    fn reap(&self, task: &mut Option<JoinHandle<io::Result<()>>>) -> io::Result<()> {
        if let Err(error) = self.join(task) {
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
        let _after = schedule::AfterSwitch;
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
            page.grant = page.instance;
            page.startup = Startup::default();
            // Commands need no worker while typing, opening Chat or reading help.
            let phase = if self.saved.choices.rights.submit == Some(true) {
                Phase::WaitingOpen
            } else {
                Phase::Starting
            };
            self.phase(&mut page, phase);
        }
        if let Err(error) = self.join(&mut task) {
            self.phase(
                &mut self.page.lock().unwrap(),
                Phase::Failed(Reason::Cleanup),
            );
            return Err(error);
        }
        Ok(())
    }

    fn start(
        self: &Arc<Self>,
        task: &mut Option<JoinHandle<io::Result<()>>>,
        place: Place,
    ) -> io::Result<()> {
        let run = self.clone();
        let result = thread::Builder::new().spawn(move || {
            let result = run.drive(place);
            let mut page = run.page.lock().unwrap();
            page.work.active = false;
            schedule::wake();
            if matches!(page.phase, Phase::WaitingOpen | Phase::WaitingCapacity) && result.is_err()
            {
                run.phase(&mut page, Phase::Failed(Reason::Cleanup));
                return Ok(());
            }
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
                let mut page = self.page.lock().unwrap();
                page.work.active = false;
                self.phase(&mut page, Phase::Failed(Reason::Unavailable));
                Err(e)
            }
        }
    }

    // Compare the grant and the durable record together. Allow more can
    // update both while a worker starts or restarts a pure question.
    fn check_start(&self) -> Result<(), Reason> {
        let page = self.page.lock().unwrap();
        if !self.saved().enabled(&self.library, &self.copy) {
            return Err(Reason::DamagedCopy);
        }
        if !self.current(&page) {
            return Err(Reason::Unavailable);
        }
        Ok(())
    }

    fn worker(&self, place: &mut Place) -> Result<Running, Reason> {
        let turn = self.turn()?;
        let startup = self.page.lock().unwrap().startup.clone();
        let installed = self
            .library
            .installed(&self.copy.name)
            .map_err(|_| Reason::DamagedCopy)?;
        let package = installed.details();
        if package.pin != self.copy.pin || !self.copy.supported() {
            return Err(Reason::DamagedCopy);
        }
        self.check_start()?;
        let image = place
            .prepare_since(startup, turn.began)
            .map_err(|error| match error {
                Preparation::Missing => Reason::MissingWorker,
                Preparation::Late => Reason::Crashed,
                Preparation::Cancelled => Reason::Unavailable,
                Preparation::Refused(_) => Reason::InvalidWorker,
            })?;
        #[cfg(windows)]
        let image = image.in_space(&self.home.space().map_err(|_| Reason::Unavailable)?);
        {
            let page = self.page.lock().unwrap();
            if !matches!(page.phase, Phase::Starting | Phase::On) || !self.current(&page) {
                return Err(Reason::Unavailable);
            }
        }
        let worker =
            super::installation::launch(image, &package).map_err(|why| failed_start(&why))?;
        drop(turn);
        if self.check_start().is_err()
            || !self
                .library
                .installed(&self.copy.name)
                .is_ok_and(|p| p.bytes == installed.bytes)
        {
            worker.shutdown().map_err(|_| Reason::Cleanup)?;
            return Err(Reason::DamagedCopy);
        }
        Ok(worker)
    }

    fn drive(&self, mut place: Place) -> io::Result<Reason> {
        let mut worker = match self.worker(&mut place) {
            Ok(worker) => worker,
            Err(reason) => return Ok(reason),
        };
        // The signed component and the empty installation question are
        // identical on restart. Never let a month redefine the editor.
        let rules = if self.saved.choices.rights.local_date {
            let deadline = Instant::now() + Duration::from_millis(50);
            match dated::Request::empty()?.ask(|bytes| worker.draw(bytes, deadline), None) {
                Ok((rules, _)) => rules,
                Err(_) => return worker.shutdown().map(|()| Reason::Crashed),
            }
        } else {
            Vec::new()
        };
        let initial = if self.shared.is_some() && !self.saved.choices.rights.local_date {
            let deadline = Instant::now() + Duration::from_millis(50);
            let kinds = &self.copy.request.formats[&self.saved.format];
            match wire::initial(kinds, |bytes| worker.draw(bytes, deadline)) {
                Ok(wire::Selection::Kind(kind)) => Some(kind),
                Ok(wire::Selection::All) => None,
                _ => return worker.shutdown().map(|()| Reason::Crashed),
            }
        } else {
            None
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
            page.pane.initial(initial);
        }
        let mut slow = timeouts::Timeouts::default();
        loop {
            let Some((ticket, question, retried)) = self.take() else {
                return worker.shutdown().map(|()| Reason::Unavailable);
            };
            let deadline = Instant::now() + Duration::from_millis(50);
            let reply = question.ask(&mut worker, deadline, self);
            let timed_out = reply
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::TimedOut);
            let late_drawing = timed_out && !self.copy.request.beside;
            let disconnected = reply.as_ref().is_err_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
                )
            });
            if reply.is_err()
                && !timed_out
                && (!disconnected || retried || !self.copy.request.beside)
            {
                return worker.shutdown().map(|()| Reason::Crashed);
            }
            if self.copy.request.beside && !disconnected {
                slow.record(timed_out);
            }
            {
                let mut page = self.page.lock().unwrap();
                if page.phase != Phase::On || !self.current(&page) {
                    drop(page);
                    return worker.shutdown().map(|()| Reason::Unavailable);
                }
                if slow.too_slow() {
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
                    } else if let Ok(Reply::Command(window, answer)) = reply {
                        page.answered(window, answer);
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
                        if let State::Judged(Reply::Drawing(Ok(tree))) = state {
                            let next = std::mem::take(&mut tree.state);
                            page.pane.preview.painted(next);
                        }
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
                worker = match self.worker(&mut place) {
                    Ok(worker) => worker,
                    Err(reason) => return Ok(reason),
                };
            }
        }
    }

    fn take(&self) -> Option<(Arc<()>, Question, bool)> {
        let mut page = self.page.lock().unwrap();
        while page.phase == Phase::On && self.current(&page) {
            let visible = match &self.copy.request {
                r if r.beside => page.looking.is_some_and(&self.looking),
                r if r.answer => {
                    if !page.questions.is_empty()
                        && (!self.saved().enabled(&self.library, &self.copy)
                            || !self.library.matches(&self.copy)
                            || !self.current(&page))
                    {
                        return None;
                    }
                    self.saved.choices.rights.submit == Some(true) && !page.revoked
                }
                r if r.rights.people || r.rights.channels => self.directory_current(&page),
                _ => self.records_current(&page),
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
