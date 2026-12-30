//! One projection follows the open pane. The guest can order the event
//! handles it sees. Only the native editor can construct a signed change.
use super::{Failure, Page, Phase, Question, Runner, State, dated, dates, editor, lists, runtime};
use crate::api::extension_window::{
    ExtensionCalendarActionDto as Action, ExtensionCalendarDto, ExtensionCalendarPressDto as Press,
    ExtensionDrawingDto, ExtensionDrawingErrorDto as Error, ExtensionEventDto,
    ExtensionEventValueDto, ExtensionFieldDto, ExtensionUnreadableEventDto, ExtensionViewDto,
};
use lalia_node::CommandOutcome;
use lalia_node::sync::Node;
use lalia_node::sync::app_reader::Body;
use lalia_node::sync::app_reader::dated::{Calendar, Change, Entry, Interval, Month, Page as Read};
use lalia_node::sync::readers::ReaderKind;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Pane {
    authors: crate::api::extensions::drawing::Authors,
    pub(super) rules: Vec<dated::Field>,
    source: Option<Calendar>,
    view: Option<ExtensionViewDto>,
    exposure: u64,
    revision: u64,
    period: Option<dates::Period>,
    at: Option<u64>,
    read: Option<tokio::task::JoinHandle<()>>,
    loaded: Option<Month>,
    events: Vec<ExtensionEventDto>,
    unreadable: Vec<ExtensionUnreadableEventDto>,
    order: Option<Vec<usize>>,
    error: Option<Error>,
    notice: Option<String>,
    pub(super) saving: bool,
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Pane {
    pub(super) fn reset(&mut self, keep: bool) {
        let period = self.period;
        *self = Self::default();
        if keep {
            self.period = period;
        }
    }

    fn clear(&mut self) {
        if let Some(task) = self.read.take() {
            task.abort();
        }
        self.at = None;
        self.loaded = None;
        self.events.clear();
        self.unreadable.clear();
        self.order = None;
        self.error = None;
        self.revision += 1;
    }

    pub(super) fn recover(&mut self) {
        if self.error == Some(Error::Invalid) {
            self.clear();
        }
    }

    pub(super) fn drawn(&mut self, order: Vec<usize>) {
        self.order = Some(order);
    }

    pub(super) fn status(&self) -> Option<ExtensionDrawingDto> {
        self.view?;
        let period = self.period?;
        let (year, month) = period.month;
        let events = match &self.order {
            Some(order) => order.iter().map(|&i| self.events[i].clone()).collect(),
            None if self.error.is_some() => Vec::new(),
            None => return None,
        };
        let rules = self
            .rules
            .iter()
            .map(|(label, multiline, required)| ExtensionFieldDto {
                label: label.clone(),
                multiline: *multiline,
                mandatory: *required,
            })
            .collect();
        Some(ExtensionDrawingDto {
            exposure: self.exposure,
            revision: self.revision,
            rows: Vec::new(),
            error: self.error,
            list: None,
            directory: None,
            calendar: Some(ExtensionCalendarDto {
                year,
                month,
                first_day: period.first,
                last_day: period.last,
                step: period.step,
                more: self.loaded.as_ref().is_some_and(Month::more),
                rules,
                events,
                unreadable: self.unreadable.clone(),
                more_unreadable: self.loaded.as_ref().is_some_and(Month::more_unreadable),
                budget: editor::budget(self.rules.len(), None)?,
                readers: None,
                notice: self.notice.clone().or_else(|| {
                    self.loaded
                        .as_ref()?
                        .events()
                        .iter()
                        .any(|e| e.links.contains(&None))
                        .then(|| "Missing linked record".into())
                }),
            }),
        })
    }

    fn prepare(&mut self, node: &Node, month: Month) -> Option<dated::Request> {
        let view = self.view?;
        let directory = node.directory().ok()?;
        self.authors.viewing(&directory);
        let mut rows = Vec::new();
        let entries = month
            .events()
            .iter()
            .map(|event| Entry::read(&event.body, self.rules.len()))
            .collect::<Option<Vec<_>>>()?;
        for (event, entry) in month.events().iter().zip(&entries) {
            let charge = Body::data_limit(0) - Body::data_limit(event.links.len());
            let Interval {
                all_day,
                start,
                end,
            } = entry.interval;
            rows.push(dated::Row {
                author: self.authors.identify(event.revision_author).ok()?,
                reference: lalia_node::os_bytes().ok()?,
                all_day,
                start,
                end,
                local_start: dates::local(start, all_day)?,
                local_end: dates::local(end, all_day)?,
                fields: &entry.fields,
            });
            self.events.push(ExtensionEventDto {
                target: hex::encode(event.create.hash.as_bytes()),
                version: hex::encode(event.revision.hash.as_bytes()),
                author: super::author_name(&directory, event.author),
                damaged: event.damaged,
                value: ExtensionEventValueDto {
                    all_day,
                    start,
                    end,
                    fields: entry.fields.iter().map(|s| (*s).to_owned()).collect(),
                },
                budget: editor::budget(self.rules.len(), Some(entry))?
                    .saturating_sub(charge.try_into().ok()?),
            });
        }
        let request = dated::Request::new(
            (view.width, view.height, view.scale, view.dark),
            self.period?.month,
            &rows,
        )
        .ok()?;
        self.unreadable = month
            .unreadable()
            .iter()
            .map(|(create, author)| ExtensionUnreadableEventDto {
                target: hex::encode(create.hash.as_bytes()),
                author: super::author_name(&directory, *author),
            })
            .collect();
        self.loaded = Some(month);
        Some(request)
    }
}

impl Runner {
    pub(super) fn calendar_current(&self, page: &Page) -> bool {
        page.phase == Phase::On
            && !page.revoked
            && self.current(page)
            && page.calendar.view.is_some()
            && page.calendar.at.is_some_and(|at| {
                page.calendar
                    .source
                    .as_ref()
                    .and_then(|c| c.revision().ok())
                    == Some(at)
            })
    }

    pub(super) fn expose_calendar(
        self: &Arc<Self>,
        instance: u64,
        exposure: u64,
        view: Option<ExtensionViewDto>,
    ) -> Result<(), Failure> {
        let mut page = self.page.lock().unwrap();
        if page.instance != instance
            || page.phase != Phase::On
            || page.revoked
            || !self.current(&page)
            || exposure <= page.calendar.exposure
            || view.is_some_and(|v| v.width == 0 || v.height == 0 || v.scale == 0)
        {
            return Err(Failure::Changed);
        }
        page.questions.clear();
        let pane = &mut page.calendar;
        if view.is_none() {
            pane.source = None;
        } else if pane.source.is_none() {
            let node = self.calendar_node().ok_or(Failure::Changed)?;
            pane.source = Some(
                node.dated_entries(
                    self.chat.ok_or(Failure::Changed)?,
                    self.copy.package.clone(),
                )
                .in_lane(self.lane.clone()),
            );
        }
        pane.clear();
        pane.exposure = exposure;
        pane.view = view;
        if pane.period.is_none() {
            pane.period = dates::Period::whole(dates::today());
        }
        self.refresh(&mut page);
        (self.wake)();
        Ok(())
    }

    fn calendar_node(&self) -> Option<Arc<Node>> {
        self.calendar.as_ref()?.upgrade()
    }

    pub(super) fn refresh_calendar(self: &Arc<Self>, page: &mut Page) {
        let pane = &mut page.calendar;
        if page.phase != Phase::On || pane.view.is_none() || pane.saving || page.revoked {
            return;
        }
        let Some(source) = &pane.source else { return };
        let at = source.revision().ok();
        if at == pane.at && (at.is_some() || pane.error.is_some()) {
            return;
        }
        page.questions.clear();
        pane.clear();
        pane.at = at;
        (self.wake)();
        let (Some(at), Some(range)) = (at, pane.period.and_then(dates::range)) else {
            pane.error = Some(Error::Invalid);
            return;
        };
        let Some(source) = &pane.source else { return };
        let answer = source.month(at, range);
        let weak = Arc::downgrade(self);
        let instance = page.instance;
        let revision = pane.revision;
        pane.read = Some(runtime().spawn(async move {
            let result = answer.await;
            let Some(run) = weak.upgrade() else { return };
            let mut page = run.page.lock().unwrap();
            if page.instance != instance || page.calendar.revision != revision {
                return;
            }
            page.calendar.read = None;
            if !run.calendar_current(&page) {
                run.refresh(&mut page);
                return;
            }
            let pane = &mut page.calendar;
            match result {
                Ok(Ok(Read::Ready(month))) => {
                    let request = run
                        .calendar_node()
                        .and_then(|node| pane.prepare(&node, month));
                    if let Some(request) = request {
                        let question = Question::Calendar(request, pane.rules.clone());
                        page.questions.push((question, State::Waiting));
                        run.next.notify_one();
                    } else {
                        pane.error = Some(Error::Invalid);
                    }
                }
                // A transition to Ready publishes a new history token.
                // The watch refreshes this pane at the new revision.
                Ok(Ok(Read::Preparing)) => {}
                Ok(Ok(Read::TooMuch)) => pane.error = Some(Error::TooMuch),
                Ok(Ok(Read::Incomplete)) | Ok(Err(_)) | Err(_) => pane.error = Some(Error::Invalid),
            }
            (run.wake)();
        }));
    }

    pub(crate) fn calendar_press(
        self: &Arc<Self>,
        instance: u64,
        press: Press,
    ) -> Result<(), Failure> {
        let mut page = self.page.lock().unwrap();
        if instance != page.instance || !self.calendar_current(&page) {
            return Err(Failure::Changed);
        }
        let reading = page.reading;
        let pane = &mut page.calendar;
        if press.exposure != pane.exposure
            || press.revision != pane.revision
            || !pane.view.is_some_and(|v| v.focused)
            || pane.saving
        {
            return Err(Failure::Changed);
        }
        if matches!(
            press.action,
            Action::Previous | Action::Next | Action::Today | Action::Narrow | Action::WholeMonth
        ) {
            if press.action_id.is_some()
                || press.value.is_some()
                || press.target.is_some()
                || pane.order.is_none() && pane.error.is_none()
                || press.action == Action::Narrow && pane.error != Some(Error::TooMuch)
            {
                return Err(Failure::Changed);
            }
            let period = pane
                .period
                .ok_or(Failure::Changed)?
                .navigate(press.action, dates::today)
                .ok_or(Failure::Changed)?;
            pane.clear();
            pane.period = Some(period);
            pane.notice = None;
            self.refresh(&mut page);
            return Ok(());
        }
        let writer = self.writer.as_ref().ok_or(Failure::Changed)?;
        let reading = reading.ok_or(Failure::Changed)?;
        let chat = self.chat.ok_or(Failure::Changed)?;
        let id = press.action_id.ok_or(Failure::Changed)?;
        let month = pane.loaded.as_ref().ok_or(Failure::Changed)?;
        let order = pane.order.as_ref().ok_or(Failure::Changed)?;
        let target = press
            .target
            .map(|target| {
                if press.action == Action::Remove
                    && let Some(i) = pane
                        .unreadable
                        .iter()
                        .position(|item| item.target == target)
                {
                    return Ok(month.unreadable()[i].0);
                }
                order
                    .iter()
                    .find(|&&i| pane.events[i].target == target)
                    .map(|&i| month.events()[i].create)
                    .ok_or(Failure::Changed)
            })
            .transpose()?;
        let fields;
        let change = match (press.action, target, &press.value) {
            (Action::Remove, Some(root), None) => Change::Remove(root),
            (Action::Create | Action::CreateAnyway, None, Some(value))
            | (Action::Edit, Some(_), Some(value)) => {
                fields = editor::validate(&pane.rules, value).ok_or(Failure::Changed)?;
                let interval = Interval {
                    all_day: value.all_day,
                    start: value.start,
                    end: value.end,
                };
                if dates::local(interval.start, interval.all_day).is_none()
                    || dates::local(interval.end, interval.all_day).is_none()
                {
                    return Err(Failure::Changed);
                }
                Change::Save {
                    create: target,
                    interval,
                    fields: &fields,
                }
            }
            _ => return Err(Failure::Changed),
        };
        let month = pane.loaded.take().ok_or(Failure::Changed)?;
        pane.clear();
        pane.saving = true;
        pane.notice = None;
        page.pane.full = false;
        drop(page);
        (self.wake)();
        let answer = runtime().block_on(async {
            if press.action == Action::CreateAnyway {
                let node = self.calendar_node().ok_or(Failure::Changed)?;
                node.acknowledge_readers(chat, ReaderKind::Dated)
                    .await
                    .map_err(|_| Failure::Changed)?;
            }
            writer
                .save_dated(reading, id, &month, change)
                .await
                .map(|(outcome, _)| outcome)
                .map_err(|_| Failure::Uncertain)
        });
        let mut page = self.page.lock().unwrap();
        if instance != page.instance
            || page.phase != Phase::On
            || page.revoked
            || !self.current(&page)
        {
            return Err(Failure::Changed);
        }
        page.calendar.saving = false;
        super::schedule::wake();
        (self.wake)();
        let result = match answer {
            Ok(CommandOutcome::Done { .. }) => Ok(()),
            Ok(CommandOutcome::Refused(reason)) => {
                let (full, notice) = lists::refusal(reason);
                page.pane.full = full;
                page.calendar.notice = notice;
                Err(Failure::Changed)
            }
            Err(why) => Err(why),
        };
        self.refresh(&mut page);
        result
    }
}
