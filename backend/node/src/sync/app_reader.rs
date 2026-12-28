//! One passive preview, from one snapshot. An entry's signed timestamp
//! can move it into the preview, but cannot remove any other original.
use super::*;
use crate::{AppFeature, AppItem};
use lalia_contract::{ItemStatus, NotShown, WindowRow, decode_default_item_key, default_item_key};
use lalia_core::sync::windows::{Snapshot, Windows};
use lalia_proto::app::Root;
use lalia_proto::sync_gate::{FeatureLabel, read_stored_envelope};
use lalia_proto::wire::decode;
use std::sync::{Mutex, Weak};

#[cfg(any(test, feature = "test-support"))]
pub mod observe;
#[cfg(not(any(test, feature = "test-support")))]
mod observe {
    #[derive(Default)]
    pub(super) struct Probe {}

    impl Probe {
        pub(super) fn at(&self, _: super::Step) {}
    }
}
use observe::Probe;
use steps::Step;

mod steps {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Step {
        Open,
        Root,
        Page(usize),
        Closed,
    }
}

const PAGE: usize = 32;
const PAGES: usize = 16;
const CHILDREN: usize = 255;

#[derive(Debug, PartialEq, Eq)]
pub struct Operation {
    pub id: Root,
    pub item: AppItem,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Preview {
    /// The exact root is absent, displaced, or itself a child.
    Pending,
    /// The scan could not establish the whole local set.
    Incomplete,
    /// Only the outer records are understood. No application has run.
    Read {
        root: Box<Operation>,
        children: Vec<Operation>,
        overflow: bool,
        oversized: bool,
    },
}

/// `From` includes the cursor. The next cursor names the first unreturned
/// place. Equal places are fine inside a page, but across the boundary a
/// device prefix collision could cause a repeat or omission.
fn continuous(
    from: Option<&WindowCursor>,
    places: &[WindowCursor],
    more: bool,
    next: Option<&WindowCursor>,
) -> bool {
    from.is_none_or(|start| places.first() == Some(start))
        && places.is_sorted()
        && more == next.is_some()
        && next.is_none_or(|end| places.last().is_some_and(|last| last < end))
}

/// One chat view can have a read in progress and one waiting question.
/// Dropping the view or a reply cancels work at the next page boundary.
pub struct View {
    node: Weak<Node>,
    chat: AudienceId,
    queue: Arc<Mutex<Option<Question>>>,
}

// While the worker reads, only the sender stays in the slot. A new
// question replaces it and leaves work for that same worker.
struct Question {
    work: Option<(Root, Probe)>,
    reply: oneshot::Sender<Result<Preview>>,
}

// An unwinding read must not leave a sender waiting for a worker
// that has exited. Disarm before another worker can own the slot.
struct Reading<'a>(&'a Mutex<Option<Question>>);

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let question = self.0.lock().unwrap().take();
            drop(question);
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let question = self.queue.lock().unwrap().take();
        drop(question);
    }
}

impl View {
    /// Superseding a pending question closes its receiver. A finished
    /// answer can race a new question or stop. Use it only if the same
    /// session and question are still current at the caller.
    pub fn ask(&self, root: Root) -> oneshot::Receiver<Result<Preview>> {
        self.submit(root, Probe::default())
    }

    fn submit(&self, root: Root, probe: Probe) -> oneshot::Receiver<Result<Preview>> {
        let (reply, answer) = oneshot::channel();
        let Some(node) = self.node.upgrade() else {
            return answer;
        };
        // Register before checking for closure. Stop takes this same
        // state lock, so no new worker can be scheduled behind it.
        let Some(reader) = node.tasks.reader() else {
            return answer;
        };
        let Ok(state) = node.state.lock() else {
            return answer;
        };
        if state.stopped {
            return answer;
        }
        let mut queue = self.queue.lock().unwrap();
        let previous = queue.replace(Question {
            work: Some((root, probe)),
            reply,
        });
        if previous.is_none() {
            let shared = self.queue.clone();
            let chat = self.chat;
            let worker = node.clone();
            drop(node.tasks.blocking(move || {
                Self::run(&worker, chat, &shared);
            }));
        }
        drop(queue);
        drop(state);
        drop(reader);
        drop(previous);
        answer
    }

    fn run(node: &Node, chat: AudienceId, shared: &Mutex<Option<Question>>) {
        loop {
            let work = shared.lock().unwrap().as_mut().and_then(|q| q.work.take());
            let Some((root, probe)) = work else { return };
            let reading = Reading(shared);
            let current = |step| {
                probe.at(step);
                let queue = shared.lock().unwrap();
                queue
                    .as_ref()
                    .is_some_and(|q| q.work.is_none() && !q.reply.is_closed())
            };
            let result = node.read_preview(chat, root, current);
            drop(reading);
            let mut queue = shared.lock().unwrap();
            if queue.as_ref().is_some_and(|q| q.work.is_some()) {
                continue;
            }
            // Clear the slot before waking the caller. Even a synchronous
            // new question now gets a worker of its own.
            let done = queue.take();
            drop(queue);
            if let Some(question) = done
                && !result.as_ref().is_err_and(|e| e.is::<AfterStop>())
            {
                drop(question.reply.send(result));
            }
            return;
        }
    }
}

impl Node {
    pub fn app_view(self: &Arc<Self>, chat: AudienceId) -> View {
        View {
            node: Arc::downgrade(self),
            chat,
            queue: Arc::default(),
        }
    }

    fn read_preview(
        &self,
        chat: AudienceId,
        root: Root,
        current: impl Fn(Step) -> bool,
    ) -> Result<Preview> {
        let _reader = self.tasks.reader().ok_or(AfterStop("closing"))?;
        let (source, network, stop) = {
            let mut s = self.state.lock()?;
            ensure!(!s.stopped, AfterStop("writer stopped"));
            ensure!(root.audience == chat, "App root outside the chosen chat");
            let reads = s.app_read(|s| Ok(s.store.sync()?.trust().rights(s.local, chat).reads))?;
            ensure!(reads, "App chat is not readable");
            let source = s.app_read(|s| s.store.window_source())?;
            (source, s.network, s.readers.clone())
        };
        let active = |step| current(step) && !stop.is_cancelled() && self.ended().is_none();
        ensure!(active(Step::Open), AfterStop("preview cancelled"));
        let mut suspect = None;
        let answer = source.read(chat, |windows| match windows {
            Windows::Denied => Ok(None),
            Windows::Preparing => Ok(Some(Preview::Incomplete)),
            Windows::Ready(snapshot) => Scan {
                snapshot,
                network,
                suspect: &mut suspect,
            }
            .preview(chat, root, &active)
            .map(Some),
        });
        // File and transaction are gone. Health takes precedence even over
        // cancellation. Never report damage straight from an old snapshot.
        let publish = active(Step::Closed);
        let mut s = self.state.lock()?;
        if answer.as_ref().is_err_and(lalia_core::Unreadable::is_in) {
            s.store.distrust();
            bail!(Ended::Unreadable);
        }
        ensure!(!s.stopped, AfterStop("writer stopped"));
        let preview = match answer {
            Ok(value) => value.context("App chat is not readable")?,
            Err(error) => return s.app_read(|s| s.checked(Err(error))),
        };
        if let Some((device, event)) = suspect {
            // Another reader may already have withdrawn this item. Only
            // a fresh failure on the writer may publish a warning. Even
            // a successful repair cannot complete the old snapshot.
            if !s.app_read(|s| s.store.sync()?.withdrawn(chat, device, event))? {
                let key = default_item_key(device, event);
                s.window_page::<AppFeature>(chat, Some(&key), WindowPart::Newest, 1)?;
            }
        }
        ensure!(publish, AfterStop("preview cancelled"));
        Ok(preview)
    }
}

impl State {
    // Window reads already do this. A failure reading an original or
    // checking the chat must also wake the reader after recovery.
    fn app_read<T>(&mut self, read: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let result = read(self);
        if result.is_err() {
            self.work.read_failed = true;
            self.retry.fault();
        }
        result
    }
}

struct Scan<'a> {
    snapshot: Snapshot<'a>,
    network: NetworkId,
    suspect: &'a mut Option<(DeviceId, EventId)>,
}

impl Scan<'_> {
    /// Prefer bytes a peer can replace. A missing link, a link to a
    /// different intact record or a broken view can call for a rebuild,
    /// but must not keep hiding a later broken original.
    fn damage(&mut self, rows: &[WindowRow]) -> Result<bool> {
        for row in rows {
            let WindowRow::NotShown {
                why: NotShown::Damaged,
                item_key,
                ..
            } = row
            else {
                continue;
            };
            let Some((device, event)) = decode_default_item_key(item_key) else {
                continue;
            };
            if self.snapshot.winner_withdrawn(device, event)? == Some(true) {
                continue;
            }
            if let Some(hash) = self.snapshot.winner(device, event)?
                && let Err(error) = self.snapshot.verified_entry(hash)
            {
                if !error.is::<Damaged>() {
                    return Err(error);
                }
                *self.suspect = Some((device, event));
                return Ok(true);
            }
            self.suspect.get_or_insert((device, event));
        }
        Ok(false)
    }

    fn operation(&self, chat: AudienceId, row: WindowRow) -> Result<Option<Operation>> {
        let WindowRow::Item {
            item_key,
            view,
            entry: Some((device, event)),
            author: Some(author),
            place,
            ..
        } = row
        else {
            return Ok(None);
        };
        if item_key != default_item_key(device, event) || view.status != ItemStatus::Shown {
            return Ok(None);
        }
        let Ok(item) = decode::<AppItem>(&view.data) else {
            return Ok(None);
        };
        if item.author != author || item.stamp_ms != place || view.stamp != place {
            return Ok(None);
        }
        let Some(hash) = self.snapshot.winner(device, event)? else {
            return Ok(None);
        };
        let Some(env) = self.snapshot.verified_entry(hash)? else {
            return Ok(None);
        };
        let Ok(body) = read_stored_envelope(&env, self.network, chat, device, event) else {
            return Ok(None);
        };
        if body.feature != Some(FeatureLabel::App) {
            return Ok(None);
        }
        let id = Root {
            audience: chat,
            device,
            event,
            hash,
        };
        Ok(Some(Operation { id, item }))
    }

    fn preview(
        &mut self,
        chat: AudienceId,
        wanted: Root,
        active: &impl Fn(Step) -> bool,
    ) -> Result<Preview> {
        if !active(Step::Root) {
            return Ok(Preview::Incomplete);
        }
        let key = default_item_key(wanted.device, wanted.event);
        let mut page = self
            .snapshot
            .page::<AppFeature>(Some(&key), WindowPart::Newest, 1)?;
        self.damage(&page.rows)?;
        let Some(row) = page.rows.pop() else {
            let hash = self.snapshot.winner(wanted.device, wanted.event)?;
            return Ok(if hash == Some(wanted.hash) {
                Preview::Incomplete
            } else {
                Preview::Pending
            });
        };
        let Some(root) = self.operation(chat, row)? else {
            return Ok(Preview::Incomplete);
        };
        if root.id != wanted || root.item.root.is_some() {
            return Ok(Preview::Pending);
        }

        let mut oversized = root.item.body.is_none();
        let mut overflow = false;
        let mut incomplete = false;
        let mut children = BTreeMap::new();
        let mut cursor = WindowCursor {
            place: i64::MIN,
            damage: false,
            tie: Vec::new(),
        };
        for index in 0..PAGES {
            if !active(Step::Page(index)) {
                return Ok(Preview::Incomplete);
            }
            let part = WindowPart::From(&cursor);
            let page = self.snapshot.page::<AppFeature>(None, part, PAGE)?;
            // A split tie prevents further paging, but cannot hide an
            // exact damaged item we have already seen.
            if self.damage(&page.rows)?
                || page.places.len() != page.rows.len()
                || !continuous(
                    (index > 0).then_some(&cursor),
                    &page.places,
                    page.has_more,
                    page.newer_cursor.as_ref(),
                )
            {
                return Ok(Preview::Incomplete);
            }
            for row in page.rows {
                let Some(op) = self.operation(chat, row)? else {
                    // Even one unidentifiable row could belong to this root.
                    // Keep looking past withdrawn entries for a new failure,
                    // including on a later page. Recheck at most one.
                    incomplete = true;
                    continue;
                };
                if op.item.root != Some(wanted)
                    || op.item.package != root.item.package
                    || op.item.format != root.item.format
                {
                    continue;
                }
                oversized |= op.item.body.is_none();
                let order = (op.item.stamp_ms, op.id.device, op.id.event);
                if children.insert(order, op).is_some() {
                    return Ok(Preview::Incomplete);
                }
                if children.len() > CHILDREN {
                    overflow = true;
                    children.pop_last();
                }
            }
            let Some(next) = page.newer_cursor else {
                if incomplete {
                    return Ok(Preview::Incomplete);
                }
                return Ok(Preview::Read {
                    root: Box::new(root),
                    children: children.into_values().collect(),
                    overflow,
                    oversized,
                });
            };
            cursor = next;
        }
        Ok(Preview::Incomplete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    #[hegel::test]
    fn equal_places_must_stay_on_one_page(tc: TestCase) {
        let place = tc.draw(gs::integers::<i64>());
        let prefix = tc.draw(gs::integers::<u32>()).to_be_bytes();
        let event = tc.draw(gs::integers::<u64>()).to_be_bytes();
        let at = |suffix: u8, n: u64| {
            let mut device = [suffix; 32];
            device[..4].copy_from_slice(&prefix);
            WindowCursor {
                place,
                damage: false,
                tie: [&device[..4], &event, &n.to_be_bytes()].concat(),
            }
        };
        let (a, b, c, d) = (at(1, 1), at(1, 2), at(2, 2), at(1, 3));
        let first = [a.clone(), b.clone()];
        let last = [b.clone(), c.clone(), d.clone()];
        assert!(continuous(None, &first, true, Some(&d)));
        assert!(continuous(Some(&b), &last, false, None));
        assert!(!continuous(None, &first, true, Some(&c)), "split tie");
        assert!(!continuous(None, &first, true, Some(&a)), "backwards");
        assert!(!continuous(None, &first, true, None), "missing cursor");
        assert!(!continuous(Some(&a), &last, false, None), "skipped row");
        assert!(!continuous(Some(&a), &[], true, Some(&a)), "no progress");
    }
}
