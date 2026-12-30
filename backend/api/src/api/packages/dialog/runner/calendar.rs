//! Reduce a complete records view before selecting the local period.
//! Only the native editor can construct a signed change.
use super::{
    Failure, Page, Preview, Question, Runner, State, dated, dates, editor, records, runtime,
};
use crate::api::extension_window::{
    ExtensionCalendarActionDto as Action, ExtensionCalendarDto, ExtensionCalendarPressDto as Press,
    ExtensionDrawingDto, ExtensionDrawingErrorDto as Error, ExtensionEventDto,
    ExtensionEventValueDto, ExtensionFieldDto, ExtensionUnreadableEventDto,
};
use lalia_node::CommandOutcome;
use lalia_node::sync::Node;
use lalia_node::sync::app_reader::Body;
use lalia_node::sync::app_reader::dated::{Change, Entry, Interval, Month, Page as Read};
use lalia_node::sync::readers::ReaderKind;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Pane {
    pub(super) rules: Vec<dated::Field>,
    pub(super) period: Option<dates::Period>,
    loaded: Option<Month>,
    events: Vec<ExtensionEventDto>,
    unreadable: Vec<ExtensionUnreadableEventDto>,
    order: Option<Vec<usize>>,
    pub(super) error: Option<Error>,
    notice: Option<String>,
    overflow: bool,
}

impl Pane {
    pub(super) fn reset(&mut self, keep: bool) {
        let period = self.period;
        *self = Self::default();
        if keep {
            self.period = period;
        }
    }

    pub(super) fn clear(&mut self) {
        self.loaded = None;
        self.events.clear();
        self.unreadable.clear();
        self.order = None;
        self.error = None;
        self.overflow = false;
    }

    pub(super) fn drawn(&mut self, order: Vec<usize>) {
        self.order = Some(order);
    }

    pub(super) fn status(&self, preview: &Preview) -> Option<ExtensionDrawingDto> {
        preview.view?;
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
            exposure: preview.exposure,
            revision: preview.revision(),
            rows: Vec::new(),
            error: self.error,
            records: None,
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
                    if self.overflow {
                        return Some(records::OVERFLOW.into());
                    }
                    self.loaded
                        .as_ref()?
                        .events()
                        .iter()
                        .any(|e| e.links.contains(&None))
                        .then(|| records::MISSING_LINK.into())
                }),
            }),
        })
    }

    fn prepare(
        &mut self,
        node: &Node,
        month: Month,
        pane: &mut records::Pane,
    ) -> Option<dated::Request> {
        let view = pane.preview.view?;
        let directory = node.directory().ok()?;
        self.overflow = pane.fold.as_ref()?.records.overflowed(None);
        let mut rows = Vec::new();
        for event in month.events() {
            let entry = Entry::read(&event.body, self.rules.len())?;
            let charge = Body::data_limit(0) - Body::data_limit(event.links.len());
            let Interval {
                all_day,
                start,
                end,
            } = entry.interval;
            rows.push(dated::Row {
                author: pane
                    .fold
                    .as_ref()?
                    .authors
                    .identify(event.revision_author)
                    .ok()?,
                id: pane.preview.number(event.revision.hash).ok()?,
                data: &event.body,
                links: event
                    .links
                    .iter()
                    .map(|link| match link {
                        Some(root) => pane.preview.number(root.hash).ok().map(Some),
                        None => Some(None),
                    })
                    .collect::<Option<_>>()?,
                local_start: dates::local(start, all_day)?,
                local_end: dates::local(end, all_day)?,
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
                budget: editor::budget(self.rules.len(), Some(&entry))?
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

impl Page {
    pub(super) fn show_month(&mut self, shared: &records::Shared, read: Result<Read, Error>) {
        let pane = &mut self.calendar;
        pane.error = match read {
            Ok(Read::Ready(month)) => {
                let Some(request) = shared
                    .node
                    .upgrade()
                    .and_then(|node| pane.prepare(&node, month, &mut self.pane))
                else {
                    pane.clear();
                    pane.error = Some(Error::Invalid);
                    return;
                };
                self.questions.push((
                    Question::Calendar(request, pane.rules.clone()),
                    State::Waiting,
                ));
                None
            }
            Ok(Read::Preparing) => None,
            Ok(Read::TooMuch) => Some(Error::TooMuch),
            Err(error) => Some(error),
        };
    }
}

impl Runner {
    pub(crate) fn calendar_press(
        self: &Arc<Self>,
        instance: u64,
        press: Press,
    ) -> Result<(), Failure> {
        let mut page = self.page.lock().unwrap();
        let shared = self.check_pane(&page, instance)?;
        let preview = &page.pane.preview;
        if !self.saved.choices.rights.local_date
            || !self.records_current(&page)
            || press.exposure != preview.exposure
            || press.revision != preview.revision()
            || !preview.view.is_some_and(|v| v.focused)
            || page.pane.saving
        {
            return Err(Failure::Changed);
        }
        let Page {
            calendar: pane,
            pane: records,
            reading,
            ..
        } = &mut *page;
        let reading = *reading;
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
            records.cancel();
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
        let cache = records.fold.as_ref().ok_or(Failure::Changed)?;
        if target.is_some_and(|root| cache.records.full(root)) {
            pane.notice = Some("This event is full.".into());
            records.cancel();
            self.refresh(&mut page);
            return Err(Failure::Changed);
        }
        let month = pane.loaded.take().ok_or(Failure::Changed)?;
        records.cancel();
        pane.clear();
        records.saving = true;
        pane.notice = None;
        records.full = false;
        drop(page);
        (self.wake)();
        let answer = runtime().block_on(async {
            if press.action == Action::CreateAnyway {
                let node = shared.node.upgrade().ok_or(Failure::Changed)?;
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
        self.check_pane(&page, instance)?;
        page.pane.saving = false;
        super::schedule::wake();
        (self.wake)();
        let result = match answer {
            Ok(CommandOutcome::Done { .. }) => Ok(()),
            Ok(CommandOutcome::Refused(reason)) => {
                let (full, notice) = records::refusal(reason);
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
