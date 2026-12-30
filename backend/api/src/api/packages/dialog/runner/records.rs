//! A records pane follows one selection while exposed. A read, draw and click
//! each belong to that selection, even across a change of focus.
use super::*;
use crate::api::extension_window::{
    ExtensionDrawingErrorDto as Error, ExtensionRecordsActionDto as Button, ExtensionRecordsDto,
};
use crate::api::extensions::drawing::{Authors, uncertain_notice};
use lalia_node::sync::app_reader::{Applied, Chunk, Selection, Update, View};
use lalia_node::sync::app_writer::{AppAction, AppRefuse, CleanupCommitted};
use lalia_node::sync::readers::ReaderKind;
use lalia_node::{CommandOutcome, CommandRefusal};
use reduction::{Fold, Order};
use std::sync::Weak;
use tokio::sync::oneshot;

pub(super) const OVERFLOW: &str = "One item has too many changes to show.";
pub(super) const MISSING_LINK: &str = "Something this belongs to is missing.";

pub(super) struct Shared {
    pub(super) node: Weak<Node>,
    view: View<Chunk>,
}

impl Shared {
    pub(super) fn new(node: &Arc<Node>, chat: AudienceId, lane: ReadLane) -> Self {
        Self {
            node: Arc::downgrade(node),
            view: node.app_chunks(chat).in_lane(lane),
        }
    }
}

#[derive(Default)]
pub(super) struct Pane {
    initial: Option<u32>,
    authors: Authors,
    pub(super) preview: Preview,
    after: Option<Order>,
    more: Option<Order>,
    at: Option<u64>,
    // Survives cancel on a click. Only accepted answers move this cursor.
    applied: Option<Arc<Applied>>,
    pub(super) fold: Option<Arc<Fold>>,
    reducing: Option<oneshot::Sender<Indices>>,
    read: Option<tokio::task::JoinHandle<()>>,
    shown: Option<ExtensionRecordsDto>,
    native: Option<Result<Tree, Error>>,
    previous: Option<(u64, Tree)>,
    pressing: Option<oneshot::Sender<()>>,
    pub(super) last: Vec<Vec<crate::api::extension_window::ExtensionLeafDto>>,
    pub(super) saving: bool,
    pub(super) full: bool,
    notice: Option<String>,
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Pane {
    fn first(&self) -> Selection {
        self.initial.map_or(Selection::All, Selection::Kind)
    }

    pub(super) fn initial(&mut self, kind: Option<u32>) {
        self.initial = kind;
        let first = self.first();
        self.preview.selection.get_or_insert(first);
    }

    pub(super) fn reset(&mut self, keep: bool) {
        let mut next = Self::default();
        if keep {
            next.preview = self.preview.resume();
            next.after = self.after;
        }
        *self = next;
    }

    pub(super) fn reduced(&mut self, indices: Indices) {
        if let Some(reply) = self.reducing.take() {
            // A cancelled read has already dropped its receiver.
            drop(reply.send(indices));
        }
    }

    fn forget(&mut self) {
        self.applied = None;
        self.fold = None;
    }

    pub(super) fn cancel(&mut self) {
        self.previous = None;
        self.pressing = None;
        self.reducing = None;
        if let Some(read) = self.read.take() {
            read.abort();
        }
        self.at = None;
        self.shown = None;
        self.native = None;
    }

    pub(super) fn drawn(&mut self) {
        if let Some(press) = self.pressing.take() {
            // A cancelled press has already dropped its receiver.
            press.send(()).ok();
        }
    }

    pub(super) fn without_guest(&self) -> Option<ExtensionDrawingDto> {
        self.native.as_ref().map(|result| self.display(result))
    }

    pub(super) fn display(&self, result: &Result<Tree, Error>) -> ExtensionDrawingDto {
        let mut drawing = self.preview.display(result);
        drawing.records.clone_from(&self.shown);
        if drawing.error == Some(Error::TooMuch) && drawing.rows.is_empty() {
            drawing.rows.clone_from(&self.last);
        }
        drawing
    }

    fn load(
        &mut self,
        shared: &Shared,
        read: Result<Update, Error>,
    ) -> Result<Option<Request>, Error> {
        self.more = None;
        let back = self.after.is_some() || self.preview.selection != Some(self.first());
        let shown = self.shown.insert(ExtensionRecordsDto {
            readers: None,
            missing: 0,
            more: false,
            back,
            notice: self.notice.clone(),
        });
        let window = match read? {
            Update::Missing => None,
            Update::Ready(_) => self
                .preview
                .window(self.fold.as_ref().ok_or(Error::Invalid)?, self.after)?,
            Update::Preparing | Update::Incomplete => return Err(Error::Invalid),
        };
        let Some(window) = window else {
            self.last.clear();
            self.after = None;
            let overflow = matches!(self.preview.selection, Some(Selection::Linked(id))
                if self.fold.as_ref().is_some_and(|fold| fold.records.overflowed(Some(id))));
            shown.notice = Some(
                if overflow {
                    OVERFLOW
                } else {
                    "This is no longer here."
                }
                .into(),
            );
            shown.back = true;
            return Ok(None);
        };
        self.more = window.more;
        shown.more = self.more.is_some();
        shown.missing = (window.missing + self.applied.as_ref().ok_or(Error::Invalid)?.missing())
            .try_into()
            .map_err(|_| Error::TooMuch)?;
        if self
            .fold
            .as_ref()
            .is_some_and(|fold| fold.records.overflowed(None))
        {
            shown.notice.get_or_insert_with(|| OVERFLOW.into());
        } else if self.preview.missing_links() {
            shown.notice.get_or_insert_with(|| MISSING_LINK.into());
        }
        let directory = shared
            .node
            .upgrade()
            .ok_or(Error::Invalid)?
            .directory()
            .map_err(|_| Error::Invalid)?;
        self.preview
            .pane(|author| author_name(&directory, author))
            .map(Some)
            .ok_or(Error::Invalid)
    }
}

struct Ticket {
    run: Weak<Runner>,
    instance: u64,
    revision: u64,
    at: u64,
}

impl Ticket {
    fn current(&self, run: &Runner, page: &Page) -> bool {
        page.instance == self.instance
            && page.pane.preview.revision() == self.revision
            && page.phase == Phase::On
            && page.pane.at == Some(self.at)
            && run.current(page)
    }

    // A stale task must never supersede a newer read or worker question.
    fn with_page<T>(&self, f: impl FnOnce(&Runner, &mut Page, &Shared) -> T) -> Result<T, Error> {
        let run = self.run.upgrade().ok_or(Error::Invalid)?;
        let mut page = run.page.lock().unwrap();
        let shared = run.shared.as_ref().unwrap();
        if !self.current(&run, &page) || shared.view.revision().ok() != Some(self.at) {
            return Err(Error::Invalid);
        }
        Ok(f(&run, &mut page, shared))
    }

    async fn ask(&self, bytes: Vec<u8>, sent: usize) -> Result<Indices, Error> {
        let answer = self.with_page(|run, page, _| {
            let (send, receive) = oneshot::channel();
            page.pane.reducing = Some(send);
            page.questions
                .push((Question::Reduce(bytes, sent), State::Waiting));
            run.next.notify_one();
            receive
        })?;
        answer.await.map_err(|_| Error::Invalid)
    }

    async fn collect(
        &self,
        mut chunk: Chunk,
        mut fold: Option<Arc<Fold>>,
    ) -> Result<(Update, Option<Arc<Fold>>), Error> {
        if chunk.reset {
            let fresh = self.with_page(|run, page, shared| {
                let directory = shared.node.upgrade()?.directory().ok()?;
                page.pane.authors.viewing(&directory);
                let kinds = run.copy.request.formats.get(&run.saved.format)?.clone();
                Some(Fold::new(
                    page.pane.authors.clone(),
                    kinds,
                    run.copy.request.cleanup,
                    run.saved.choices.rights.local_date,
                ))
            })?;
            fold = Some(Arc::new(fresh.ok_or(Error::Invalid)?));
        }
        let mut changed = false;
        loop {
            if let Ok(done @ (Update::Missing | Update::Preparing | Update::Incomplete)) =
                chunk.result
            {
                return Ok((done, None));
            }
            let cache = fold.as_mut().ok_or(Error::Invalid)?;
            if !chunk.changes.is_empty() {
                Arc::make_mut(cache)
                    .extend(chunk.changes, chunk.targets, |bytes, sent| {
                        self.ask(bytes, sent)
                    })
                    .await?;
                changed = true;
            }
            let next = match chunk.result {
                Ok(update) => {
                    if changed {
                        Arc::make_mut(cache).records.finish()?;
                    }
                    return Ok((update, fold));
                }
                Err(next) => next,
            };
            chunk = self
                .with_page(|_, _, shared| shared.view.resume(next))?
                .await
                .map_err(|_| Error::Invalid)?
                .map_err(|_| Error::Invalid)?;
        }
    }
}

impl Runner {
    pub(super) fn changed(self: &Arc<Self>) {
        if self.access.has_changed().is_err() {
            self.lost_access();
            return;
        }
        let mut page = self.page.lock().unwrap();
        if matches!(page.phase, Phase::On | Phase::Starting) && !self.current(&page) {
            // The worker publishes its final state after reaping. Expire
            // everything visible now, even when two roster wakes coalesced.
            page.startup.cancel();
            page.questions.clear();
            page.pane = Pane::default();
            page.calendar = calendar::Pane::default();
            self.next.notify_one();
            (self.wake)();
            return;
        }
        // A failed store read gets a recovery wake even when there are
        // no new entries. Never retry it merely because we sent a frame.
        if matches!(page.pane.native, Some(Err(Error::Invalid)))
            || page.calendar.error == Some(Error::Invalid)
        {
            page.pane.at = None;
        }
        self.refresh(&mut page);
    }

    pub(super) fn refresh(self: &Arc<Self>, page: &mut Page) {
        let Some(shared) = &self.shared else { return };
        let pane = &mut page.pane;
        if page.phase != Phase::On || page.revoked || !pane.preview.visible() || pane.saving {
            return;
        }
        let revision = if pane.at.is_none() && pane.applied.is_none() {
            shared.view.baseline()
        } else {
            shared.view.revision()
        }
        .ok();
        if revision.is_some() && revision == pane.at {
            return;
        }
        let previous = match page.questions.pop() {
            Some((Question::Draw(_), State::Judged(Reply::Drawing(Ok(tree))))) => {
                Some((pane.preview.revision(), tree))
            }
            _ => None,
        };
        page.questions.clear();
        pane.cancel();
        pane.previous = previous;
        pane.preview.clear();
        let calendar = self.saved.choices.rights.local_date;
        if calendar {
            page.calendar.clear();
        }
        let Some(at) = revision else {
            pane.forget();
            if calendar {
                page.calendar.error = Some(Error::Invalid)
            } else {
                pane.native = Some(Err(Error::Invalid));
            }
            self.revision.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let fold = pane.fold.clone();
        let answer = shared.view.records(
            at,
            self.copy.package.clone(),
            self.saved.format,
            pane.preview.selection.unwrap_or(Selection::All),
            pane.applied.clone(),
        );
        let range = page.calendar.period.and_then(dates::range);
        let ticket = Ticket {
            run: Arc::downgrade(self),
            instance: page.instance,
            revision: pane.preview.revision(),
            at,
        };
        pane.at = Some(at);
        pane.read = Some(runtime().spawn(async move {
            let result = match answer.await {
                Ok(Ok(chunk)) => ticket.collect(chunk, fold).await,
                _ => Err(Error::Invalid),
            };
            let month = calendar.then(|| match &result {
                Ok((Update::Ready(cursor), Some(fold))) => fold
                    .records
                    .month(cursor, range.ok_or(Error::Invalid)?)
                    .map_err(Into::into),
                Ok((Update::Preparing, _)) => {
                    Ok(lalia_node::sync::app_reader::dated::Page::Preparing)
                }
                Ok(_) => Err(Error::Invalid),
                Err(e) => Err(*e),
            });
            let Some(run) = ticket.run.upgrade() else {
                return;
            };
            let mut page = run.page.lock().unwrap();
            if !ticket.current(&run, &page) {
                return;
            }
            page.pane.read = None;
            let shared = run.shared.as_ref().unwrap();
            if shared.view.revision().ok() != Some(at) {
                run.refresh(&mut page);
                return;
            }
            let pane = &mut page.pane;
            pane.forget();
            let read = result.map(|(update, fold)| {
                if let Update::Ready(cursor) = &update {
                    pane.applied = Some(cursor.clone());
                }
                pane.fold = fold;
                update
            });
            if let Some(month) = month {
                page.show_month(shared, month);
                run.next.notify_one();
                (run.wake)();
                return;
            }
            // Wait for the rebuild's history change. No partial drawing.
            if matches!(read, Ok(Update::Preparing)) {
                pane.pressing = None;
                pane.previous = None;
                return;
            }
            match pane.load(shared, read) {
                Ok(Some(request)) => {
                    page.questions
                        .push((Question::Draw(request), State::Waiting));
                    run.next.notify_one();
                }
                other => {
                    pane.native = Some(other.map(|_| Tree::default()));
                    pane.drawn();
                }
            }
            (run.wake)();
        }));
        (self.wake)();
    }

    pub(super) fn records_current(&self, page: &Page) -> bool {
        self.shared.as_ref().is_some_and(|shared| {
            !page.revoked
                && page.pane.preview.visible()
                && page
                    .pane
                    .at
                    .is_some_and(|at| shared.view.revision().ok() == Some(at))
        })
    }

    pub(super) fn check_pane(&self, page: &Page, instance: u64) -> Result<&Shared, Failure> {
        if page.instance != instance
            || page.phase != Phase::On
            || page.revoked
            || !self.current(page)
        {
            return Err(Failure::Changed);
        }
        self.shared.as_ref().ok_or(Failure::Changed)
    }

    pub(crate) fn expose(
        self: &Arc<Self>,
        instance: u64,
        exposure: u64,
        view: Option<ExtensionViewDto>,
    ) -> Result<(), Failure> {
        if self.saved.choices.rights.sources.is_some() {
            return self.expose_directory(instance, exposure, view);
        }
        let mut page = self.page.lock().unwrap();
        self.check_pane(&page, instance)?;
        if !page.pane.preview.expose(exposure, view) {
            return Err(Failure::Changed);
        }
        page.questions.clear();
        page.pane.cancel();
        if self.saved.choices.rights.local_date && page.calendar.period.is_none() {
            page.calendar.period = dates::Period::whole(dates::today());
        }
        if !page.pane.preview.visible() {
            page.pane.forget();
        }
        self.refresh(&mut page);
        (self.wake)();
        Ok(())
    }

    pub(crate) fn activate(
        self: &Arc<Self>,
        instance: u64,
        mut action: ExtensionActionDto,
    ) -> Result<(), Failure> {
        let mut page = self.page.lock().unwrap();
        let shared = self.check_pane(&page, instance)?;
        if self.saved.choices.rights.local_date {
            return Err(Failure::Changed);
        }
        self.refresh(&mut page);
        if !page.pane.preview.accepts(&action) {
            // Join the one redraw already under way. Cancellation, another
            // revision or loss of focus drops the sender and expires the press.
            if action.records.is_some()
                || page.pane.previous.as_ref().map(|p| p.0) != Some(action.revision)
                || page.pane.pressing.is_some()
            {
                return Err(Failure::Changed);
            }
            if page.pane.read.is_some()
                || matches!(page.questions.as_slice(), [(Question::Draw(_), state)] if !matches!(state, State::Judged(_)))
            {
                let (send, receive) = oneshot::channel();
                page.pane.pressing = Some(send);
                drop(page);
                // Join one redraw. Its history scan can ask several
                // reduction questions. Each worker question keeps its
                // own deadline and restart bound. Never repeat a press.
                receive.blocking_recv().map_err(|_| Failure::Changed)?;
                page = self.page.lock().unwrap();
                self.check_pane(&page, instance)?;
                self.refresh(&mut page);
            }
            let (revision, old) = page.pane.previous.take().ok_or(Failure::Changed)?;
            let [(_, State::Judged(Reply::Drawing(Ok(now))))] = page.questions.as_slice() else {
                return Err(Failure::Changed);
            };
            if revision != action.revision || !page.pane.preview.recheck(&mut action, &old, now) {
                return Err(Failure::Changed);
            }
        }
        let reading = page.reading;
        let Page {
            questions, pane, ..
        } = &mut *page;
        if pane.shown.is_none() || pane.saving || !pane.preview.accepts(&action) {
            return Err(Failure::Changed);
        }
        let result = match questions.as_slice() {
            [(_, State::Judged(Reply::Drawing(result)))] => result,
            [] => pane.native.as_ref().ok_or(Failure::Changed)?,
            _ => return Err(Failure::Changed),
        };
        let action_id = std::mem::take(&mut action.action_id);
        let confirmed = action.records == Some(Button::CreateAnyway);
        if let Some(button @ (Button::More | Button::First)) = action.records {
            if action.text.is_some() || action.checked.is_some() || action.control != 0 {
                return Err(Failure::Changed);
            }
            match button {
                Button::More => pane.after = Some(pane.more.ok_or(Failure::Changed)?),
                Button::First if pane.shown.as_ref().is_some_and(|records| records.back) => {
                    if pane.after.take().is_none() {
                        pane.preview.selection = Some(pane.first());
                    }
                }
                Button::First | Button::CreateAnyway => return Err(Failure::Changed),
            }
            pane.preview.reset_state();
            pane.last.clear();
            pane.notice = None;
            pane.cancel();
            questions.clear();
            self.refresh(&mut page);
            return Ok(());
        }
        let tree = result.as_ref().map_err(|_| Failure::Changed)?;
        let selection = pane.preview.selection;
        if pane.preview.page(tree, &action) {
            if pane.preview.selection != selection {
                pane.after = None;
            }
            pane.last.clear();
            pane.notice = None;
            pane.cancel();
            questions.clear();
            self.refresh(&mut page);
            return Ok(());
        }
        let kind = tree
            .action_kind(action.control, confirmed)
            .ok_or(Failure::Changed)?;
        let writer = self.writer.as_ref().ok_or(Failure::Changed)?;
        if !self.copy.request.formats[&self.saved.format].contains(&kind) {
            return Err(Failure::Changed);
        }
        let cursor = pane.applied.clone().ok_or(Failure::Changed)?;
        action.records = None;
        let command = pane
            .preview
            .activate(tree, action)
            .ok_or(Failure::Changed)?;
        pane.notice = None;
        pane.full = false;
        pane.cancel();
        questions.clear();
        if let AppAction::Record { root: Some(id), .. } = &command
            && pane
                .fold
                .as_ref()
                .is_some_and(|fold| fold.records.full(*id))
        {
            pane.notice = Some("This item is full.".into());
            self.refresh(&mut page);
            return Err(Failure::Changed);
        }
        let reading = reading.ok_or(Failure::Changed)?;
        let node = shared.node.upgrade().ok_or(Failure::Changed)?;
        let chat = self.chat.ok_or(Failure::Changed)?;
        let offers = pane
            .fold
            .as_ref()
            .filter(|_| self.copy.request.cleanup)
            .map(|fold| fold.records.offers());
        pane.saving = true;
        drop(page);
        (self.wake)();
        let answer = runtime().block_on(async {
            if confirmed
                && node
                    .acknowledge_readers(chat, ReaderKind::Records)
                    .await
                    .is_err()
            {
                let reason = CommandRefusal::Feature(AppRefuse::Unavailable);
                return Ok((CommandOutcome::Refused(reason), false));
            }
            writer
                .save_visible(reading, action_id, command, &cursor, offers.as_deref())
                .await
                .map(|(save, _)| (save.outcome, save.cleaned))
        });
        let mut page = self.page.lock().unwrap();
        self.check_pane(&page, instance)?;
        page.pane.saving = false;
        schedule::wake();
        (self.wake)();
        let result = match answer {
            Ok((CommandOutcome::Done { .. }, _)) => Ok(()),
            Ok((CommandOutcome::Refused(reason), cleaned)) => {
                let (full, notice) = refusal(reason);
                page.pane.full = full;
                page.pane.notice = notice;
                if cleaned {
                    let reason = page.pane.notice.take().unwrap_or_default();
                    page.pane.notice = Some(
                        format!("Cleaned up old entries. Your change wasn’t saved. {reason}")
                            .trim_end()
                            .to_owned(),
                    );
                }
                Err(Failure::Changed)
            }
            Err(error) => {
                page.pane.notice = Some(uncertain_notice(error.is::<CleanupCommitted>()));
                Err(Failure::Uncertain)
            }
        };
        self.refresh(&mut page);
        result
    }
}

pub(super) fn refusal(reason: CommandRefusal<AppRefuse>) -> (bool, Option<String>) {
    let notice = if matches!(
        reason,
        CommandRefusal::NotFound
            | CommandRefusal::Feature(AppRefuse::Unavailable | AppRefuse::Readers)
    ) {
        None
    } else if reason == CommandRefusal::NoAccess {
        Some("Can’t save in this channel right now.".into())
    } else if reason == CommandRefusal::Feature(AppRefuse::Full) {
        return (true, None);
    } else {
        Some(crate::api::refusal::command(&reason).1)
    };
    (false, notice)
}
