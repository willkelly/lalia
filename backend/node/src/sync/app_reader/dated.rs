//! Check the fold's winning intervals and resolve only the revisions
//! needed for the displayed period.
use super::*;
use app_writer::AppAction;
use lalia_proto::app::dated;
pub use lalia_proto::app::dated::{BODY_LIMIT, Entry, FORMAT, Interval, draft};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::EntryHash;
use std::collections::{BTreeMap, HashMap};

/// An all-day range in civil days and the same month in UTC instants.
/// Local midnight need not have a constant UTC offset across a month.
#[derive(Clone, Copy)]
pub struct Range {
    pub days: Interval,
    pub instants: Interval,
    /// Midnight at the start of years 1 and 10000 in this viewer's zone.
    pub years: Interval,
}

impl Range {
    fn valid(self) -> bool {
        self.days.all_day
            && !self.instants.all_day
            && !self.years.all_day
            && self.years.start <= self.instants.start
            && self.instants.end <= self.years.end
            && self.days.start < self.days.end
            && self.instants.start <= self.instants.end
    }

    fn includes(self, span: Interval) -> bool {
        if !span.all_day && self.instants.start == self.instants.end {
            // A zone change skipped the entire civil day.
            return false;
        }
        span.overlaps(if span.all_day {
            self.days
        } else {
            self.instants
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Event {
    pub create: Root,
    pub author: AuthorId,
    pub revision: Root,
    pub revision_author: AuthorId,
    pub links: Vec<Option<Root>>,
    /// Another version of this event could not be read.
    pub damaged: bool,
    pub body: Vec<u8>,
}

pub enum Page {
    Preparing,
    TooMuch,
    Ready(Month),
}

pub struct Month {
    events: Vec<Event>,
    unreadable: Vec<(Root, AuthorId)>,
    more_unreadable: bool,
    more: bool,
    stamp: Stamp,
}

pub enum Change<'a> {
    Save {
        create: Option<Root>,
        interval: Interval,
        fields: &'a [&'a str],
    },
    Remove(Root),
}

impl Month {
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Exact Creates with no displayable winner. Only Remove is available.
    pub fn unreadable(&self) -> &[(Root, AuthorId)] {
        &self.unreadable
    }

    pub fn more_unreadable(&self) -> bool {
        self.more_unreadable
    }

    /// Only a one-day page may return a bounded prefix.
    pub fn more(&self) -> bool {
        self.more
    }

    pub(in crate::sync) fn prepare(&self, change: Change<'_>) -> Result<(Stamp, AppAction)> {
        let find = |id| {
            self.events
                .iter()
                .find(|e| e.create == id)
                .context("Event is not in this month")
        };
        let action = match change {
            Change::Remove(id) => {
                if !self.unreadable.iter().any(|&(create, _)| create == id) {
                    find(id)?;
                }
                AppAction::Record {
                    root: Some(id),
                    kind: dated::REMOVE,
                    data: vec![],
                    links: vec![],
                }
            }
            Change::Save {
                create,
                interval,
                fields,
            } => {
                let previous = create.map(find).transpose()?;
                let old = previous
                    .map(|event| {
                        dated::Entry::read(&event.body, fields.len()).context("Invalid event")
                    })
                    .transpose()?;
                let body = dated::draft(interval, fields, old.as_ref()).context("Invalid draft")?;
                AppAction::Record {
                    root: create,
                    kind: if create.is_some() {
                        dated::EDIT
                    } else {
                        dated::CREATE
                    },
                    data: body,
                    links: previous
                        .into_iter()
                        .flat_map(|event| &event.links)
                        .copied()
                        .collect::<Option<Vec<_>>>()
                        .context("Something this belongs to is missing.")?,
                }
            }
        };
        Ok((self.stamp.clone(), action))
    }
}

struct EventState {
    author: AuthorId,
    winner: Option<(Root, Interval)>,
    damaged: bool,
}

/// Checked winning intervals, independent of the viewer's current month.
#[derive(Default)]
pub(super) struct Projection {
    entries: HashMap<(DeviceId, EventId, EntryHash), EventState>,
}

/// The installed reducer picks a signed revision. Its key must describe
/// exactly the same interval as the bytes the native editor will receive.
pub(super) struct Winner<'a> {
    pub(super) revision: Root,
    pub(super) bounds: (i64, i64),
    pub(super) data: &'a [u8],
}

#[derive(Default)]
struct Selected {
    events: BTreeMap<Order, (Root, AuthorId, Root, bool)>,
    unreadable: BTreeMap<(DeviceId, EventId), (Root, AuthorId)>,
    more_unreadable: bool,
    more: bool,
}

impl Projection {
    pub(super) fn reduced(
        &mut self,
        create: Root,
        author: AuthorId,
        damaged: bool,
        winner: Option<Winner<'_>>,
    ) -> Result<()> {
        let winner = if let Some(winner) = winner {
            let id = winner.revision;
            let span = dated::bounds(winner.data).context("Unreadable calendar winner")?;
            ensure!(
                id.audience == create.audience && (span.start, span.end) == winner.bounds,
                "Invalid calendar winner"
            );
            Some((id, span))
        } else {
            None
        };
        let key = (create.device, create.event, create.hash);
        let std::collections::hash_map::Entry::Vacant(slot) = self.entries.entry(key) else {
            bail!("Duplicate event");
        };
        slot.insert(EventState {
            author,
            winner,
            damaged,
        });
        Ok(())
    }

    fn select(&self, chat: AudienceId, range: Range) -> Option<Selected> {
        let mut selected = Selected::default();
        let day = range.days.start.checked_add(1) == Some(range.days.end);
        for (&(device, event, hash), state) in &self.entries {
            let create = Root {
                audience: chat,
                device,
                event,
                hash,
            };
            let Some((revision, span)) = state.winner.filter(|(_, span)| {
                span.all_day || span.start >= range.years.start && span.end < range.years.end
            }) else {
                selected
                    .unreadable
                    .insert((device, event), (create, state.author));
                if selected.unreadable.len() > CHILDREN {
                    selected.unreadable.pop_last();
                    selected.more_unreadable = true;
                }
                continue;
            };
            if !range.includes(span) {
                continue;
            }
            // Preserve the normal worker input order. On the last possible
            // subdivision retain the earliest starts in bounded space.
            let start = if !day {
                0
            } else if span.all_day {
                span.start * 86_400_000
            } else {
                span.start
            };
            selected.events.insert(
                (start, device, event),
                (create, state.author, revision, state.damaged),
            );
            if selected.events.len() > CHILDREN {
                if !day {
                    return None;
                }
                selected.events.pop_last();
                selected.more = true;
            }
        }
        Some(selected)
    }
}

impl Applied {
    /// Select only after reduction. Resolve the selected revisions from the
    /// same completed fold and carry its cursor through the native writer.
    pub(super) fn dated_month(
        &self,
        range: Range,
        projection: &Projection,
        mut resolve: impl FnMut(Root, Root, AuthorId, bool) -> Option<Event>,
    ) -> Result<Page> {
        ensure!(
            self.selection() == Selection::All && range.valid(),
            "Invalid month"
        );
        let mut stamp = self.stamp(FORMAT)?;
        stamp.warning = readers::ReaderKind::Dated;
        let Some(selected) = projection.select(stamp.chat, range) else {
            return Ok(Page::TooMuch);
        };
        let mut events = Vec::with_capacity(selected.events.len());
        for (create, author, revision, damaged) in selected.events.into_values() {
            let event = resolve(create, revision, author, damaged).context("Missing revision")?;
            ensure!(
                event.create == create && event.revision == revision,
                "Changed calendar revision"
            );
            events.push(event);
        }
        Ok(Page::Ready(Month {
            events,
            unreadable: selected.unreadable.into_values().collect(),
            more_unreadable: selected.more_unreadable,
            more: selected.more,
            stamp,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000;

    fn root(n: u16) -> Root {
        Root {
            audience: AudienceId::from_bytes([0; 32]),
            device: DeviceId::from_bytes([1; 32]),
            event: EventId::from_bytes(u128::from(n).to_be_bytes()),
            hash: EntryHash::from_bytes([2; 32]),
        }
    }

    fn january() -> Range {
        Range {
            days: Interval {
                all_day: true,
                start: 0,
                end: 31,
            },
            instants: Interval {
                all_day: false,
                start: 0,
                end: 31 * DAY,
            },
            years: Interval {
                all_day: false,
                start: -719_162 * DAY,
                end: 2_932_897 * DAY,
            },
        }
    }

    fn project(state: &mut Projection, n: u16, span: Interval) {
        let create = root(n);
        let winner = Winner {
            revision: create,
            bounds: (span.start, span.end),
            data: &draft(span, &["Event"], None).unwrap(),
        };
        state
            .reduced(create, AuthorId::Device(create.device), false, Some(winner))
            .unwrap();
    }

    #[test]
    fn reduced_intervals_are_checked_before_selecting_a_period() {
        let create = root(1);
        let author = AuthorId::Device(create.device);
        let range = january();
        let data = draft(range.days, &["Moved"], None).unwrap();
        let winner = || Winner {
            revision: root(2),
            bounds: (0, 31),
            data: &data,
        };
        let mut state = Projection::default();
        for invalid in [
            Winner {
                bounds: (31, 32),
                ..winner()
            },
            Winner {
                data: &[0xff],
                ..winner()
            },
            Winner {
                revision: Root {
                    audience: AudienceId::from_bytes([9; 32]),
                    ..root(2)
                },
                ..winner()
            },
        ] {
            assert!(state.reduced(create, author, false, Some(invalid)).is_err());
        }
        state.reduced(create, author, true, Some(winner())).unwrap();
        assert!(state.reduced(create, author, true, None).is_err());
        state.reduced(root(3), author, true, None).unwrap();
        let january = state.select(create.audience, range).unwrap();
        assert_eq!(
            january.events.into_values().collect::<Vec<_>>(),
            [(create, author, root(2), true)]
        );
        let next = Range {
            days: Interval {
                start: 31,
                end: 59,
                ..range.days
            },
            ..range
        };
        let february = state.select(create.audience, next).unwrap();
        assert!(february.events.is_empty());
        assert_eq!(
            february.unreadable.into_values().collect::<Vec<_>>(),
            [(root(3), author)]
        );
    }

    #[test]
    fn a_full_month_is_never_truncated_or_used_to_hide_damage() {
        let range = january();
        let mut state = Projection::default();
        let chat = root(1).audience;
        for n in 1..=255 {
            project(&mut state, n, range.days);
        }
        let edge = Interval {
            all_day: false,
            start: range.years.start,
            end: range.years.start + 1,
        };
        project(&mut state, 257, edge);
        let western = Range {
            years: Interval {
                start: edge.start + 1,
                ..range.years
            },
            ..range
        };
        let month = state.select(chat, range).unwrap();
        assert_eq!(month.events.len(), 255);
        assert!(month.unreadable.is_empty());
        let west = state.select(chat, western).unwrap();
        assert_eq!(west.events.len(), 255);
        assert_eq!(west.unreadable.values().next().unwrap().0, root(257));
        let day = Range {
            days: Interval {
                end: 1,
                ..western.days
            },
            instants: Interval {
                end: DAY,
                ..western.instants
            },
            ..western
        };
        let full = state.select(chat, day).unwrap();
        assert!(!full.more);
        assert_eq!(full.events.values().last().unwrap().0, root(255));

        // A spanning event comes first even when its event ID sorts last.
        let earlier = Interval {
            start: -1,
            ..range.days
        };
        project(&mut state, 256, earlier);
        assert!(state.select(chat, range).is_none());
        assert!(state.select(chat, western).is_none());
        let shown = state.select(chat, day).unwrap();
        assert!(shown.more);
        assert_eq!(shown.events.len(), 255);
        assert_eq!(shown.events.values().next().unwrap().0, root(256));
        assert_eq!(shown.events.values().last().unwrap().0, root(254));
        assert_eq!(shown.unreadable.values().next().unwrap().0, root(257));
    }

    #[test]
    fn unreadable_creates_have_their_own_limit() {
        let range = january();
        let mut state = Projection::default();
        let author = AuthorId::Device(root(1).device);
        project(&mut state, 257, range.days);
        for n in 2..=256 {
            state.reduced(root(n), author, true, None).unwrap();
        }
        let chat = root(1).audience;
        assert!(!state.select(chat, range).unwrap().more_unreadable);
        state.reduced(root(1), author, true, None).unwrap();
        let page = state.select(chat, range).unwrap();
        assert!(page.more_unreadable);
        assert_eq!(page.unreadable.len(), 255);
        assert_eq!(page.unreadable.values().next().unwrap().0, root(1));
        assert_eq!(page.unreadable.values().last().unwrap().0, root(255));
        assert!(!page.more);
        assert_eq!(page.events.values().next().unwrap().0, root(257));
    }
}
