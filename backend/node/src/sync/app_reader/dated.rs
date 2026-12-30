//! One calendar per open pane. Keep the winning interval even for an
//! event outside the displayed month, but fetch its text only on demand.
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
    Incomplete,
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
                        .context("Missing linked record")?,
                }
            }
        };
        Ok((self.stamp.clone(), action))
    }
}

#[derive(Default)]
struct EventState {
    author: Option<AuthorId>,
    winner: Option<(Order, Root, Interval)>,
    removed: bool,
    damaged: bool,
}

type Key = (DeviceId, EventId, EntryHash);

#[derive(Default)]
struct Projection {
    entries: HashMap<Key, EventState>,
}

#[derive(Default)]
struct Selected {
    events: BTreeMap<Order, (Root, AuthorId, Root, bool)>,
    unreadable: BTreeMap<(DeviceId, EventId), (Root, AuthorId)>,
    more_unreadable: bool,
    more: bool,
}

impl Projection {
    fn add(&mut self, package: &[u8], op: Operation) -> bool {
        let Operation { id, item, .. } = op;
        if item.format != dated::FORMAT || item.package.as_slice() != package {
            return true;
        }
        // A child without a matching Create waits. An unknown kind from
        // a newer editor cannot mark or remove an existing event.
        let create = match (item.kind, item.root) {
            (dated::CREATE, None) => id,
            (dated::EDIT | dated::REMOVE, Some(root)) if root.audience == id.audience => root,
            _ => return true,
        };
        let state = self
            .entries
            .entry((create.device, create.event, create.hash))
            .or_default();
        let body = item
            .body
            .as_ref()
            .and_then(|b| Body::read(b))
            .map(|b| b.data);
        if item.kind == dated::REMOVE {
            state.removed |= matches!(body, Some([]));
            return true;
        }
        if item.root.is_none() {
            state.author = Some(item.author);
        }
        let Some(span) = body.and_then(dated::bounds) else {
            state.damaged = true;
            return true;
        };
        let order = (item.stamp_ms, id.device, id.event);
        // Any readable Edit replaces the Create, even with an earlier clock.
        if state.winner.is_none_or(|(old, revision, _)| {
            revision == create || item.root.is_some() && order > old
        }) {
            state.winner = Some((order, id, span));
        }
        true
    }

    fn select(&self, chat: AudienceId, range: Range) -> Option<Selected> {
        let mut selected = Selected::default();
        let day = range.days.start.checked_add(1) == Some(range.days.end);
        for (&(device, event, hash), state) in &self.entries {
            let Some(author) = state.author else {
                continue;
            };
            if state.removed {
                continue;
            }
            let create = Root {
                audience: chat,
                device,
                event,
                hash,
            };
            let Some((_, revision, span)) = state.winner.filter(|(_, _, span)| {
                span.all_day || span.start >= range.years.start && span.end < range.years.end
            }) else {
                selected
                    .unreadable
                    .insert((device, event), (create, author));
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
                (create, author, revision, state.damaged),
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

pub struct Calendar {
    view: View<Page>,
    package: Vec<u8>,
    cache: Arc<Mutex<Option<(ReadingAt, Projection)>>>,
}

impl Node {
    pub fn dated_entries(self: &Arc<Self>, chat: AudienceId, package: Vec<u8>) -> Calendar {
        Calendar {
            view: self.view(chat),
            package,
            cache: Arc::default(),
        }
    }
}

impl Calendar {
    pub fn in_lane(mut self, lane: ReadLane) -> Self {
        self.view = self.view.in_lane(lane);
        self
    }

    pub fn revision(&self) -> Result<u64> {
        self.view.revision()
    }

    pub fn month(&self, revision: u64, range: Range) -> oneshot::Receiver<Result<Page>> {
        self.read_month(revision, range, Probe::default())
    }

    pub(super) fn read_month(
        &self,
        revision: u64,
        range: Range,
        probe: Probe,
    ) -> oneshot::Receiver<Result<Page>> {
        let last = self.view.last.clone();
        let owner = self.view.node.clone();
        let package = self.package.clone();
        let cache = self.cache.clone();
        self.view.enqueue(
            Box::new(move |node, chat, current| {
                ensure!(
                    range.days.all_day
                        && !range.instants.all_day
                        && !range.years.all_day
                        && range.years.start <= range.instants.start
                        && range.instants.end <= range.years.end
                        && range.days.start < range.days.end
                        && range.instants.start <= range.instants.end,
                    "Invalid month"
                );
                let check = || {
                    let at = View::<Page>::at(node, chat, &last, false)?;
                    ensure!(at.revision == revision, AfterStop("old month"));
                    Ok::<_, anyhow::Error>(at)
                };
                let now = check()?;
                // The queue has one reader. Move its cache instead of copying
                // a large calendar for each month. Discard any unfinished walk.
                let previous = cache.lock().unwrap().take().filter(|(at, _)| {
                    at.history == now.history && at.head == now.head && at.through <= now.through
                });
                let (mut projection, mut walk) = match previous {
                    Some((at, old)) => (old, Walk::Arrivals(at.through)),
                    None => (Projection::default(), Walk::Signed(None)),
                };
                loop {
                    let batch = node.app_snapshot(chat, None, current, |scan, active| {
                        let Some(mut scan) = scan else {
                            return Ok(None);
                        };
                        let take = |op| projection.add(&package, op);
                        match walk {
                            Walk::Signed(from) => scan.pages(chat, active, from, true, take),
                            Walk::Arrivals(after) => {
                                scan.extend(chat, active, after, now.through, take)
                            }
                        }
                        .map(Some)
                    })?;
                    check()?;
                    match batch {
                        Some(Batch::Next(next)) => walk = next,
                        Some(Batch::Complete) => break,
                        Some(Batch::Incomplete) => return Ok(Page::Incomplete),
                        None => return Ok(Page::Preparing),
                    }
                }
                let selected = projection.select(chat, range);
                *cache.lock().unwrap() = Some((now, projection));
                let Some(selected) = selected else {
                    return Ok(Page::TooMuch);
                };
                let visible: Vec<_> = selected.events.into_values().collect();
                let mut events = Vec::with_capacity(visible.len());
                for group in visible.chunks(PAGE) {
                    let result = node.app_snapshot(chat, None, current, |scan, active| {
                        let Some(mut scan) = scan else {
                            return Ok(Some(Page::Preparing));
                        };
                        for &(create, author, revision, damaged) in group {
                            if !active(Step::Root) {
                                return Ok(Some(Page::Incomplete));
                            }
                            let Some(mut op) = scan.exact(chat, revision.device, revision.event)?
                            else {
                                return Ok(Some(Page::Incomplete));
                            };
                            if op.id != revision || scan.suspect.is_some() {
                                return Ok(Some(Page::Incomplete));
                            }
                            scan.links(&mut op)?;
                            let Some(body) = op.item.body.as_ref().and_then(|b| Body::read(b))
                            else {
                                return Ok(Some(Page::Incomplete));
                            };
                            events.push(Event {
                                create,
                                author,
                                revision,
                                revision_author: op.item.author,
                                links: op.links,
                                damaged,
                                body: body.data.to_vec(),
                            });
                        }
                        Ok(None)
                    })?;
                    check()?;
                    if let Some(page) = result {
                        return Ok(page);
                    }
                }
                check()?;
                Ok(Page::Ready(Month {
                    events,
                    unreadable: selected.unreadable.into_values().collect(),
                    more_unreadable: selected.more_unreadable,
                    more: selected.more,
                    stamp: Stamp {
                        warning: readers::ReaderKind::Dated,
                        node: owner,
                        chat,
                        package,
                        at: now,
                    },
                }))
            }),
            probe,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGE: &[u8] = b"01234567890123456789012345678901dates";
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

    fn op(n: u16, parent: Option<Root>, stamp_ms: i64, when: Option<Interval>) -> Operation {
        let id = root(n);
        let kind = match (parent, when) {
            (_, None) => dated::REMOVE,
            (Some(_), Some(_)) => dated::EDIT,
            (None, Some(_)) => dated::CREATE,
        };
        let bytes = when
            .map(|span| draft(span, &["Event"], None).unwrap())
            .unwrap_or_default();
        Operation {
            links: vec![],
            id,
            item: AppItem {
                author: AuthorId::Device(id.device),
                stamp_ms,
                package: PACKAGE.to_vec().into(),
                format: FORMAT,
                kind,
                root: parent,
                size: u64::try_from(bytes.len()).unwrap(),
                body: Some(Body::encode(&bytes, &[]).unwrap().into()),
            },
        }
    }

    #[test]
    fn exact_create_and_greatest_edit_determine_the_month_in_every_order() {
        let create = root(1);
        let range = january();
        let outside = Interval {
            all_day: true,
            start: 31,
            end: 60,
        };
        let entries = [
            op(1, None, 12, Some(outside)),
            op(2, Some(create), 5, Some(outside)),
            op(3, Some(create), 5, Some(range.days)),
            op(4, Some(create), 4, Some(outside)),
        ];
        let wrong = Root {
            hash: EntryHash::from_bytes([99; 32]),
            ..create
        };
        for a in 0..4 {
            for b in (0..4).filter(|&i| i != a) {
                for c in (0..4).filter(|&i| i != a && i != b) {
                    let mut state = Projection::default();
                    let mut seen = [false; 4];
                    assert!(state.add(PACKAGE, op(5, Some(wrong), 20, None)));
                    for i in [a, b, c, 6 - a - b - c] {
                        assert!(state.add(PACKAGE, entries[i].clone()));
                        seen[i] = true;
                        let chosen = state.select(create.audience, range).unwrap();
                        if seen[0] && seen[2] {
                            assert_eq!(
                                chosen.events.into_values().collect::<Vec<_>>(),
                                [(create, entries[0].item.author, root(3), false)]
                            );
                        } else {
                            assert!(chosen.events.is_empty());
                        }
                    }
                    assert!(state.add(PACKAGE, op(6, Some(create), 1, None)));
                    assert!(state.add(PACKAGE, op(7, Some(create), 30, Some(range.days))));
                    assert!(
                        state
                            .select(create.audience, range)
                            .unwrap()
                            .events
                            .is_empty()
                    );
                }
            }
        }
    }

    #[test]
    fn a_full_month_is_never_truncated_or_used_to_hide_damage() {
        let range = january();
        let mut state = Projection::default();
        let chat = root(1).audience;
        for n in 1..=255 {
            assert!(state.add(PACKAGE, op(n, None, 0, Some(range.days))));
        }
        assert_eq!(state.select(chat, range).unwrap().events.len(), 255);
        assert!(state.add(PACKAGE, op(256, None, 0, Some(range.days))));
        assert!(state.select(chat, range).is_none());
        let edge = Interval {
            all_day: false,
            start: range.years.start,
            end: range.years.start + 1,
        };
        assert!(state.add(PACKAGE, op(257, None, 0, Some(edge))));
        let western = Range {
            years: Interval {
                start: edge.start + 1,
                ..range.years
            },
            ..range
        };
        assert!(state.select(chat, western).is_none());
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
        let shown = state.select(chat, day).unwrap();
        assert!(shown.more);
        assert_eq!(shown.events.len(), 255);
        assert_eq!(shown.events.values().last().unwrap().0, root(255));
        assert_eq!(shown.unreadable.values().next().unwrap().0, root(257));
        // A spanning event comes first even when its event ID sorts last.
        let earlier = Interval {
            start: -1,
            ..range.days
        };
        assert!(state.add(PACKAGE, op(260, Some(root(256)), 1, Some(earlier))));
        let earlier = state.select(chat, day).unwrap();
        assert_eq!(earlier.events.values().next().unwrap().0, root(256));
        assert_eq!(earlier.events.values().last().unwrap().0, root(254));
        assert!(state.add(PACKAGE, op(258, Some(root(256)), 1, None)));
        let again = state.select(chat, day).unwrap();
        assert!(!again.more);
        assert_eq!(again.events.values().last().unwrap().0, root(255));
        assert_eq!(state.select(chat, range).unwrap().events.len(), 255);
        let mut bad = op(259, None, 0, Some(range.days));
        bad.item.body = Some(vec![0xff].into());
        assert!(state.add(b"another package", bad.clone()));
        assert!(state.select(chat, range).unwrap().unreadable.is_empty());
        assert!(state.add(PACKAGE, bad));
        let page = state.select(chat, range).unwrap();
        assert_eq!(page.events.len(), 255);
        assert_eq!(page.unreadable.values().next().unwrap().0, root(259));
        assert_eq!(state.select(chat, western).unwrap().unreadable.len(), 2);
    }

    #[test]
    fn damage_is_local_and_remove_is_final_in_every_order() {
        let range = january();
        let create = root(1);
        let good = op(2, Some(create), 1, Some(range.days));
        let mut bad = op(3, Some(create), 99, Some(range.days));
        bad.item.body = None;
        let mut future = bad.clone();
        future.item.kind = 30;
        let mut start = op(1, None, 5, Some(range.days));
        start.item.body = Some(vec![0xff].into());
        let entries = [start, good, bad, op(4, Some(create), 0, None)];
        for a in 0..4 {
            for b in (0..4).filter(|&i| i != a) {
                for c in (0..4).filter(|&i| i != a && i != b) {
                    let mut state = Projection::default();
                    let mut seen = [false; 4];
                    assert!(state.add(PACKAGE, op(5, None, 1, Some(range.days))));
                    future.item.root = Some(root(5));
                    assert!(state.add(PACKAGE, future.clone()));
                    for i in [a, b, c, 6 - a - b - c] {
                        assert!(state.add(PACKAGE, entries[i].clone()));
                        seen[i] = true;
                        let page = state.select(create.audience, range).unwrap();
                        let mut events = page.events.into_values();
                        let present = seen[0] && !seen[3];
                        if present && seen[1] {
                            assert_eq!(
                                events.next(),
                                Some((create, entries[0].item.author, root(2), true))
                            );
                        }
                        assert_eq!(
                            events.collect::<Vec<_>>(),
                            [(root(5), entries[0].item.author, root(5), false)]
                        );
                        assert_eq!(page.unreadable.len(), usize::from(present && !seen[1]));
                    }
                }
            }
        }
    }
}
