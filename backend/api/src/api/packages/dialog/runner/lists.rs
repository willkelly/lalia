//! A pane follows one selection while exposed. A read, draw and click
//! each belong to that selection, even across a change of focus.
use super::*;
use crate::api::extension_window::{
    ExtensionDrawingErrorDto as Error, ExtensionListActionDto as Button, ExtensionListDto,
    ExtensionStartDto,
};
use crate::api::extensions::drawing::uncertain_notice;
use lalia_node::sync::app_reader::{
    Applied, Chunk, Lists, Order, Preview as Read, Root, Selection, Update, View,
};
use lalia_node::sync::app_writer::{AppAction, AppRefuse, CleanupCommitted, ListSave};
use lalia_node::{ChatAuthorId, CommandOutcome, CommandRefusal};
use reduction::Fold;
use std::sync::Weak;
use tokio::sync::oneshot;

pub(super) struct Shared {
    named: bool,
    node: Weak<Node>,
    view: View<Chunk>,
}

impl Shared {
    pub(super) fn new(node: &Arc<Node>, chat: AudienceId, copy: &Details, lane: ReadLane) -> Self {
        Self {
            named: matches!(copy.interface, Interface::Named { .. }),
            node: Arc::downgrade(node),
            view: node.app_chunks(chat).in_lane(lane),
        }
    }
}

#[derive(Default)]
pub(super) struct Pane {
    preview: Preview,
    open: Option<Root>,
    after: Option<Order>,
    more: Option<Order>,
    choices: Vec<Root>,
    at: Option<u64>,
    // Survives cancel on a click. Only accepted answers move this cursor.
    applied: Option<Arc<Applied>>,
    fold: Option<Arc<Fold>>,
    reducing: Option<oneshot::Sender<Indices>>,
    read: Option<tokio::task::JoinHandle<()>>,
    shown: Option<ExtensionListDto>,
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
    pub(super) fn reset(&mut self, keep: bool) {
        let selection = (self.open, self.after);
        *self = Self::default();
        if keep {
            (self.open, self.after) = selection;
        }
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

    fn cancel(&mut self) {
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

    fn choose(&mut self, open: Option<Root>) {
        self.forget();
        self.last.clear();
        self.open = open;
        self.after = None;
    }

    pub(super) fn without_guest(&self) -> Option<ExtensionDrawingDto> {
        self.native.as_ref().map(|result| self.display(result))
    }

    pub(super) fn display(&self, result: &Result<Tree, Error>) -> ExtensionDrawingDto {
        let mut drawing = self.preview.display(result);
        drawing.list.clone_from(&self.shown);
        if drawing.error == Some(Error::TooMuch) && drawing.rows.is_empty() {
            drawing.rows.clone_from(&self.last);
        }
        drawing
    }

    fn load(&mut self, shared: &Shared, lists: Lists) -> Result<Option<Request>, Error> {
        let directory = shared
            .node
            .upgrade()
            .ok_or(Error::Invalid)?
            .directory()
            .map_err(|_| Error::Invalid)?;
        self.more = lists.more;
        self.choices = lists.choices.iter().map(|start| start.id).collect();
        let caption = |author, stamp_ms, title| {
            let author = match author {
                ChatAuthorId::Member(id) => {
                    directory.member_name(id).unwrap_or("Unknown").to_owned()
                }
                ChatAuthorId::Device(id) => directory.device_name(id),
            };
            ExtensionStartDto {
                author,
                stamp_ms,
                title,
            }
        };
        let opened = match &lists.selected {
            Read::Read { root, .. } => shared
                .named
                .then(|| caption(root.item.author, root.item.stamp_ms, lists.title)),
            Read::Pending | Read::Erased | Read::Preparing | Read::Incomplete => None,
        };
        let choices = lists
            .choices
            .into_iter()
            .map(|start| caption(start.author, start.stamp_ms, start.title))
            .collect();
        let shown = self.shown.insert(ExtensionListDto {
            readers: None,
            opened,
            named: shared.named,
            selected: matches!(lists.selected, Read::Read { .. }),
            waiting: lists.waiting,
            missing: 0,
            choices,
            more: self.more.is_some(),
            back: self.after.is_some(),
            notice: self.notice.clone(),
        });
        match lists.selected {
            Read::Pending | Read::Erased => {
                self.last.clear();
                Ok(None)
            }
            Read::Preparing | Read::Incomplete => Err(Error::Invalid),
            Read::Read { overflow: true, .. } => Err(Error::TooMuch),
            Read::Read { children, .. } => {
                let missing = match &self.fold {
                    Some(fold) => self.preview.reduced(fold)?,
                    None => self.preview.load(children)?,
                };
                shown.missing = missing.try_into().map_err(|_| Error::TooMuch)?;
                Ok(self.preview.request())
            }
        }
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
        if chunk.reset && fold.is_some() {
            fold = Some(Arc::default());
        }
        let mut full = false;
        loop {
            if matches!(chunk.result, Ok((_, None))) {
                fold = None;
            } else if let Some(cache) = &mut fold
                && !chunk.changes.is_empty()
            {
                match Arc::make_mut(cache)
                    .extend(chunk.changes, chunk.targets, |bytes, sent| {
                        self.ask(bytes, sent)
                    })
                    .await
                {
                    Ok(()) => {}
                    Err(Error::TooMuch) => {
                        // Finish the directory so Open and New list remain
                        // available. Never publish this partial fold or cursor.
                        full = true;
                        fold = None;
                    }
                    Err(error) => return Err(error),
                }
            }
            let next = match chunk.result {
                Ok((mut lists, _)) if full => {
                    if let Read::Read { overflow, .. } = &mut lists.selected {
                        *overflow = true;
                    }
                    return Ok(((lists, None), None));
                }
                Ok(update) => {
                    if let Some(cache) = &mut fold {
                        cache.finish();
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
        if page.pane.shown.is_none() && page.pane.native.is_some() {
            page.pane.at = None;
        }
        page.calendar.recover();
        self.refresh(&mut page);
    }

    pub(super) fn refresh(self: &Arc<Self>, page: &mut Page) {
        if self.calendar.is_some() {
            return self.refresh_calendar(page);
        }
        let Some(shared) = &self.shared else { return };
        let pane = &mut page.pane;
        if page.phase != Phase::On || !pane.preview.visible() || pane.saving {
            return;
        }
        let revision = if pane.at.is_none() {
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
        let Some(at) = revision else {
            pane.forget();
            pane.native = Some(Err(Error::Invalid));
            self.revision.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let want = Selection {
            package: self.copy.package.clone(),
            format: FORMAT,
            named: shared.named,
            open: pane.open,
            after: pane.after,
        };
        let reducing = matches!(
            self.copy.interface,
            Interface::Reducing | Interface::Named { .. }
        );
        let fold = reducing.then(|| pane.fold.clone().unwrap_or_default());
        let answer = shared.view.begin(
            at,
            want,
            pane.applied.clone(),
            if reducing {
                Some(reduction::target)
            } else {
                None
            },
        );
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
            let read = match result {
                // Wait for the rebuild's history change, with the previous
                // drawing disabled and no actions or partial choices.
                Ok(((lists, applied), fold)) => {
                    pane.applied = applied;
                    pane.fold = fold;
                    if lists.selected == Read::Preparing {
                        pane.pressing = None;
                        pane.previous = None;
                        return;
                    }
                    if pane.open.is_none()
                        && let Some(first) = lists.choices.first()
                    {
                        pane.choose(Some(first.id));
                        pane.cancel();
                        run.refresh(&mut page);
                        return;
                    }
                    pane.load(shared, lists)
                }
                Err(error) => {
                    pane.forget();
                    Err(error)
                }
            };
            match read {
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

    fn check_pane(&self, page: &Page, instance: u64) -> Result<&Shared, Failure> {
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
        if self.calendar.is_some() {
            return self.expose_calendar(instance, exposure, view);
        }
        let mut page = self.page.lock().unwrap();
        self.check_pane(&page, instance)?;
        if !page.pane.preview.expose(exposure, view) {
            return Err(Failure::Changed);
        }
        page.questions.clear();
        page.pane.cancel();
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
        self.refresh(&mut page);
        if !page.pane.preview.accepts(&action) {
            // Join the one redraw already under way. Cancellation, another
            // revision or loss of focus drops the sender and expires the press.
            if action.list.is_some()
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
        let reading = page.reading.ok_or(Failure::Changed)?;
        let writer = self.writer.as_ref().ok_or(Failure::Changed)?;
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
        let confirmed = action.list == Some(Button::StartAnyway);
        let command = if let Some(button) = action.list {
            let title = shared.named
                && matches!(button, Button::Start | Button::StartAnyway | Button::Rename);
            if action.text.is_some() != title
                || action
                    .text
                    .as_deref()
                    .is_some_and(|text| !AppAction::valid_title(text))
                || action.checked.is_some()
                || button != Button::Open && action.control != 0
            {
                return Err(Failure::Changed);
            }
            match button {
                Button::Start | Button::StartAnyway => {
                    Some(action.text.map_or(AppAction::Start, AppAction::NamedStart))
                }
                Button::Rename => {
                    let root = pane.open.ok_or(Failure::Changed)?;
                    if !pane.shown.as_ref().is_some_and(|list| list.selected) {
                        return Err(Failure::Changed);
                    }
                    Some(
                        AppAction::rename(root, action.text.ok_or(Failure::Changed)?)
                            .ok_or(Failure::Changed)?,
                    )
                }
                Button::Open => {
                    let index = usize::try_from(action.control).map_err(|_| Failure::Changed)?;
                    pane.choose(Some(*pane.choices.get(index).ok_or(Failure::Changed)?));
                    None
                }
                Button::More => {
                    pane.after = Some(pane.more.ok_or(Failure::Changed)?);
                    None
                }
                Button::First => {
                    pane.after.take().ok_or(Failure::Changed)?;
                    None
                }
            }
        } else {
            let tree = result.as_ref().map_err(|_| Failure::Changed)?;
            if shared.named && tree.reserved_action(action.control) {
                return Err(Failure::Changed);
            }
            let root = pane.open.ok_or(Failure::Changed)?;
            let command = pane
                .preview
                .activate(root, tree, action)
                .ok_or(Failure::Changed)?;
            if let AppAction::Apply {
                target: Some(id), ..
            } = &command
                && pane.fold.as_ref().is_some_and(|fold| fold.full(**id))
            {
                // Expire the click, retaining the draft. The other controls
                // can work again as soon as the new revision arrives.
                pane.notice = Some("This item is full.".into());
                pane.cancel();
                questions.clear();
                self.refresh(&mut page);
                return Err(Failure::Changed);
            }
            Some(command)
        };
        pane.notice = None;
        pane.full = false;
        pane.cancel();
        questions.clear();
        let Some(command) = command else {
            self.refresh(&mut page);
            return Ok(());
        };
        pane.saving = true;
        drop(page);
        (self.wake)();
        let start = command.starts();
        let answer = runtime().block_on(async {
            let plain = |outcome, root| {
                (
                    ListSave {
                        outcome,
                        cleaned: false,
                    },
                    root,
                )
            };
            if confirmed {
                let changed = || {
                    Ok(plain(
                        CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable)),
                        None,
                    ))
                };
                let Some(node) = shared.node.upgrade() else {
                    return changed();
                };
                let Some(chat) = self.chat else {
                    return changed();
                };
                if node
                    .acknowledge_readers(chat, lalia_node::sync::readers::ReaderKind::Lists)
                    .await
                    .is_err()
                {
                    return changed();
                }
            }
            if matches!(self.copy.interface, Interface::Named { clean_list: true }) {
                writer.save_list(reading, action_id, command).await
            } else {
                writer
                    .click_at(reading, action_id, command)
                    .await
                    .map(|(outcome, root)| plain(outcome, root))
            }
        });
        let mut page = self.page.lock().unwrap();
        self.check_pane(&page, instance)?;
        page.pane.saving = false;
        schedule::wake();
        (self.wake)();
        let result = match answer {
            Ok((
                ListSave {
                    outcome: CommandOutcome::Done { .. },
                    ..
                },
                chosen,
            )) => {
                if start {
                    page.pane.choose(chosen);
                }
                Ok(())
            }
            Ok((
                ListSave {
                    outcome: CommandOutcome::Refused(reason),
                    cleaned,
                },
                _,
            )) => {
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
