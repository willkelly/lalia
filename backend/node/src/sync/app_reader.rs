//! One bounded preview or a live selection. An entry's signed timestamp
//! can move it into the preview, but cannot remove any other original.
use super::*;
use crate::{AppFeature, AppItem};
use lalia_contract::{ItemStatus, NotShown, WindowRow, decode_default_item_key, default_item_key};
use lalia_core::sync::windows::{Snapshot, Windows};
pub use lalia_proto::app::{Body, Root};
use lalia_proto::sync_gate::{FeatureLabel, read_stored_envelope};
use lalia_proto::wire::decode;
use std::sync::{Mutex, Weak};

pub mod dated;
mod lists;
pub(super) mod pool;
pub use lists::{Applied, Chunk, Lists, Order, Resume, Selection, Start, Update};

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
        /// Entry numbers visited and exact App lookups in one delta page.
        Arrivals(usize, usize),
        Closed,
    }
}

const PAGE: usize = 32;
const PAGES: usize = 16;
const CHILDREN: usize = 255;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    pub id: Root,
    pub item: AppItem,
    /// One slot per link, in signed order. None means Missing. No linked
    /// body or authority crosses into this operation.
    pub links: Vec<Option<Root>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Preview {
    /// The exact root is absent, displaced, or itself a child.
    Pending,
    /// The owner erased this Start. Do not wait for it to arrive.
    Erased,
    /// A live view waits for the channel rebuild to finish.
    Preparing,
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
pub struct View<T = Preview> {
    node: Weak<Node>,
    chat: AudienceId,
    queue: Arc<Mutex<Option<Question<T>>>>,
    last: Arc<Mutex<Option<ReadingAt>>>,
    lane: Option<ReadLane>,
}

/// A client can share a fair read budget across views. Clones of one
/// lane serialize even when a cancelled view is replaced before its
/// transaction has closed. Ordinary independent readers have no lane.
#[derive(Clone)]
pub struct ReadLane {
    budget: Arc<tokio::sync::Semaphore>,
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl ReadLane {
    pub fn new(budget: Arc<tokio::sync::Semaphore>) -> Self {
        Self {
            budget,
            turn: Arc::default(),
        }
    }

    fn read<T>(
        &self,
        stop: &tokio_util::sync::CancellationToken,
        read: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        // This is the blocking reader task, never the caller or writer.
        // Acquire the local turn first so a second view of the same data
        // cannot take a place away from somebody else.
        let _guards = tokio::runtime::Handle::current().block_on(async {
            tokio::select! {
                _ = stop.cancelled() => Err(AfterStop("closing")),
                permit = async {
                    let turn = self.turn.lock().await;
                    let permit = self.budget.acquire().await.map_err(|_| AfterStop("closing"))?;
                    Ok((turn, permit))
                } => permit,
            }
        })?;
        read()
    }
}

#[derive(Clone)]
pub(in crate::sync) struct Stamp {
    pub(super) warning: readers::ReaderKind,
    node: Weak<Node>,
    chat: AudienceId,
    package: Vec<u8>,
    at: ReadingAt,
}

impl Stamp {
    pub(in crate::sync) fn current(
        &self,
        state: &State,
        node: &Weak<Node>,
        chat: AudienceId,
        package: &[u8],
    ) -> Result<bool> {
        Ok(self.node.ptr_eq(node)
            && self.chat == chat
            && self.package == package
            && self.at.current(state, chat)?)
    }
}

#[derive(Clone, Copy)]
struct ReadingAt {
    history: u64,
    head: Option<[u8; 32]>,
    through: i64,
    revision: u64,
}

impl ReadingAt {
    fn current(&self, state: &State, chat: AudienceId) -> Result<bool> {
        let store = &state.store;
        Ok(self.history == store.history_token(chat)
            && self.head == store.sync()?.trust().roster().body_hash()
            && !store.arrived(chat, FeatureLabel::App, self.through, store.arrival()?)?)
    }
}

// While the worker reads, only the sender stays in the slot. A new
// question replaces it and leaves work for that same worker.
type Work<T> = Box<dyn FnOnce(&Node, AudienceId, &dyn Fn(Step) -> bool) -> Result<T> + Send>;
struct Question<T> {
    work: Option<(Work<T>, Probe)>,
    reply: oneshot::Sender<Result<T>>,
}

// An unwinding read must not leave a sender waiting for a worker
// that has exited. Disarm before another worker can own the slot.
struct Reading<'a, T>(&'a Mutex<Option<Question<T>>>);

impl<T> Drop for Reading<'_, T> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let question = self.0.lock().unwrap().take();
            drop(question);
        }
    }
}

impl<T> Drop for View<T> {
    fn drop(&mut self) {
        let question = self.queue.lock().unwrap().take();
        drop(question);
    }
}

impl<T: Send + 'static> View<T> {
    pub fn in_lane(mut self, lane: ReadLane) -> Self {
        self.lane = Some(lane);
        self
    }

    /// Compare within this view, before asking and again before using an
    /// answer. Follow `Node::watch_state` while exposed. Ordinary arrivals
    /// advance the cursor even when the drawing can stay as it is.
    pub fn revision(&self) -> Result<u64> {
        let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
        Ok(Self::at(&node, self.chat, &self.last, false)?.revision)
    }

    /// A new exposure has no drawing to validate. Do not search arrivals
    /// since the last exposure, which may be arbitrarily far behind.
    pub fn baseline(&self) -> Result<u64> {
        let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
        Ok(Self::at(&node, self.chat, &self.last, true)?.revision)
    }

    fn at(
        node: &Node,
        chat: AudienceId,
        last: &Mutex<Option<ReadingAt>>,
        fresh: bool,
    ) -> Result<ReadingAt> {
        let mut state = node.state.lock()?;
        ensure!(!state.stopped, AfterStop("writer stopped"));
        let sync = state.store.sync()?;
        let trust = sync.trust();
        ensure!(
            trust.rights(state.local, chat).reads,
            "App chat is not readable"
        );
        let head = trust.roster().body_hash();
        let history = state.store.history_token(chat);
        let mut last = last.lock().unwrap();
        state.app_read(|s| {
            let through = s.store.arrival()?;
            let revision = if let Some(old) = last.as_ref() {
                let changed = fresh
                    || old.history != history
                    || old.head != head
                    || through != old.through
                        && s.store
                            .arrived(chat, FeatureLabel::App, old.through, through)?;
                old.revision.wrapping_add(u64::from(changed))
            } else {
                1
            };
            let at = ReadingAt {
                history,
                head,
                through,
                revision,
            };
            *last = Some(at);
            Ok(at)
        })
    }

    fn enqueue(&self, work: Work<T>, probe: Probe) -> oneshot::Receiver<Result<T>> {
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
        let work: Work<T> = if let Some(lane) = self.lane.clone() {
            let stop = state.readers.clone();
            Box::new(move |node, chat, current| lane.read(&stop, || work(node, chat, current)))
        } else {
            work
        };
        let previous = queue.replace(Question {
            work: Some((work, probe)),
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

    fn run(node: &Node, chat: AudienceId, shared: &Mutex<Option<Question<T>>>) {
        loop {
            let work = shared.lock().unwrap().as_mut().and_then(|q| q.work.take());
            let Some((read, probe)) = work else { return };
            let reading = Reading(shared);
            let current = |step| {
                probe.at(step);
                let queue = shared.lock().unwrap();
                queue
                    .as_ref()
                    .is_some_and(|q| q.work.is_none() && !q.reply.is_closed())
            };
            let result = read(node, chat, &current);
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

impl View {
    /// Superseding a pending question closes its receiver. A finished
    /// answer can race a new question or stop. Use it only if the same
    /// session and question are still current at the caller.
    pub fn ask(&self, root: Root) -> oneshot::Receiver<Result<Preview>> {
        self.submit(root, Probe::default())
    }

    fn submit(&self, root: Root, probe: Probe) -> oneshot::Receiver<Result<Preview>> {
        self.enqueue(
            Box::new(move |node, chat, current| node.read_preview(chat, root, current)),
            probe,
        )
    }
}

impl Node {
    /// The second total includes this device. Only Settings asks for it.
    pub fn app_space(
        &self,
        chat: AudienceId,
        package: &[u8],
        everyone: bool,
    ) -> Result<(u64, u64)> {
        self.app_snapshot(chat, None, &|_| true, |scan, active| {
            let Some(scan) = scan else { return Ok(None) };
            scan.snapshot
                .app_space(self.local, package, everyone, || active(Step::Root))
                .map(Some)
        })?
        .context("App history is incomplete")
    }

    pub fn app_view(self: &Arc<Self>, chat: AudienceId) -> View {
        self.view(chat)
    }

    fn view<T>(self: &Arc<Self>, chat: AudienceId) -> View<T> {
        View {
            node: Arc::downgrade(self),
            chat,
            queue: Arc::default(),
            last: Arc::default(),
            lane: None,
        }
    }

    fn read_preview(
        &self,
        chat: AudienceId,
        root: Root,
        current: impl Fn(Step) -> bool,
    ) -> Result<Preview> {
        self.app_snapshot(chat, Some(root), &current, |scan, active| match scan {
            None => Ok(Preview::Incomplete),
            Some(mut scan) => scan.preview(chat, root, active),
        })
    }

    fn app_snapshot<T>(
        &self,
        chat: AudienceId,
        root: Option<Root>,
        current: &dyn Fn(Step) -> bool,
        read: impl FnOnce(Option<Scan<'_>>, &dyn Fn(Step) -> bool) -> Result<T>,
    ) -> Result<T> {
        let _reader = self.tasks.reader().ok_or(AfterStop("closing"))?;
        let (source, network, stop) = {
            let mut s = self.state.lock()?;
            ensure!(!s.stopped, AfterStop("writer stopped"));
            ensure!(
                root.is_none_or(|r| r.audience == chat),
                "App root outside the chosen chat"
            );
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
            Windows::Preparing => read(None, &active).map(Some),
            Windows::Ready(snapshot) => read(
                Some(Scan {
                    snapshot,
                    network,
                    suspect: &mut suspect,
                    last_parent: None,
                }),
                &active,
            )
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
    last_parent: Option<(Root, bool)>,
}

struct Signed {
    op: Operation,
    protected: bool,
    bytes: usize,
}

enum Batch {
    Complete,
    Next(Walk),
    Incomplete,
}

enum Walk {
    Signed(Option<WindowCursor>),
    Arrivals(i64),
}

#[derive(Clone, Default)]
struct Children {
    kept: BTreeMap<Order, Operation>,
    overflow: bool,
    oversized: bool,
}

impl Children {
    fn add(&mut self, op: Operation) -> bool {
        self.oversized |= op.item.body.is_none();
        let order = (op.item.stamp_ms, op.id.device, op.id.event);
        if self.kept.insert(order, op).is_some() {
            return false;
        }
        if self.kept.len() > CHILDREN {
            self.overflow = true;
            self.kept.pop_last();
        }
        true
    }

    fn finish(self, root: Box<Operation>) -> Preview {
        Preview::Read {
            oversized: self.oversized || root.item.body.is_none(),
            root,
            children: self.kept.into_values().collect(),
            overflow: self.overflow,
        }
    }
}

impl Scan<'_> {
    fn links(&mut self, op: &mut Operation) -> Result<()> {
        let Some(body) = op.item.body.as_ref().and_then(|bytes| Body::read(bytes)) else {
            return Ok(());
        };
        op.links.clear();
        for id in body.links {
            let available = id.audience == op.id.audience
                && Some(id) != op.item.root
                && id != op.id
                && self
                    .exact(id.audience, id.device, id.event)?
                    .is_some_and(|other| {
                        other.id == id
                            && other.item.root.is_none()
                            && other.item.package == op.item.package
                            && other
                                .item
                                .body
                                .as_ref()
                                .and_then(|bytes| Body::read(bytes))
                                .is_some()
                    });
            op.links.push(available.then_some(id));
        }
        Ok(())
    }

    // A missing Start or Add normally means the reader should wait.
    // Only the effective signed erase can turn that into a final absence.
    fn obsolete(&mut self, chat: AudienceId, op: &Operation) -> Result<bool> {
        let Some(parent) = op.item.root else {
            return Ok(false);
        };
        if parent.audience != chat {
            return Ok(false);
        }
        let erased = match self.last_parent {
            Some((id, erased)) if id == parent => erased,
            _ => {
                let gone = self.snapshot.erased(parent)?;
                self.last_parent = Some((parent, gone));
                gone
            }
        };
        if erased {
            return Ok(true);
        }
        if op.item.format == 1
            && let Some(body) = op.item.body.as_deref()
            && let Some((Some(target), _)) = app_writer::AppValue::read(body)
            && target.audience == chat
        {
            return self.snapshot.erased(target);
        }
        Ok(false)
    }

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
        Ok(self.signed(chat, row)?.map(|s| s.op))
    }

    fn signed(&self, chat: AudienceId, row: WindowRow) -> Result<Option<Signed>> {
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
        Ok(Some(Signed {
            op: Operation {
                id,
                item,
                links: vec![],
            },
            protected: body.erase.present(),
            bytes: lalia_proto::seal::signed_content_len(&env),
        }))
    }

    fn preview(
        &mut self,
        chat: AudienceId,
        wanted: Root,
        active: &dyn Fn(Step) -> bool,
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
            } else if self.snapshot.erased(wanted)? {
                Preview::Erased
            } else {
                Preview::Pending
            });
        };
        let Some(mut root) = self.operation(chat, row)? else {
            return Ok(Preview::Incomplete);
        };
        if root.id != wanted || root.item.root.is_some() {
            return Ok(if self.snapshot.erased(wanted)? {
                Preview::Erased
            } else {
                Preview::Pending
            });
        }

        let mut children = Children::default();
        let batch = self.pages(chat, active, None, false, |op| {
            if op.item.root != Some(wanted)
                || op.item.package != root.item.package
                || op.item.format != root.item.format
            {
                return true;
            }
            children.add(op)
        })?;
        Ok(match batch {
            Batch::Complete => {
                for op in std::iter::once(&mut root).chain(children.kept.values_mut()) {
                    self.links(op)?;
                }
                children.finish(Box::new(root))
            }
            Batch::Next(_) | Batch::Incomplete => Preview::Incomplete,
        })
    }

    fn pages(
        &mut self,
        chat: AudienceId,
        active: &dyn Fn(Step) -> bool,
        from: Option<WindowCursor>,
        live: bool,
        mut take: impl FnMut(Operation) -> bool,
    ) -> Result<Batch> {
        self.walk(chat, active, from, live, |scan, signed| {
            Ok(scan.obsolete(chat, &signed.op)? || take(signed.op))
        })
    }

    fn walk(
        &mut self,
        chat: AudienceId,
        active: &dyn Fn(Step) -> bool,
        from: Option<WindowCursor>,
        live: bool,
        mut take: impl FnMut(&mut Self, Signed) -> Result<bool>,
    ) -> Result<Batch> {
        let mut incomplete = false;
        let continuing = from.is_some();
        let mut cursor = from.unwrap_or(WindowCursor {
            place: i64::MIN,
            damage: false,
            tie: Vec::new(),
        });
        for index in 0..PAGES {
            if !active(Step::Page(index)) {
                return Ok(Batch::Incomplete);
            }
            let part = WindowPart::From(&cursor);
            let page = self.snapshot.page::<AppFeature>(None, part, PAGE)?;
            // A split tie prevents further paging, but cannot hide an
            // exact damaged item we have already seen.
            if self.damage(&page.rows)?
                || page.places.len() != page.rows.len()
                || !continuous(
                    (continuing || index > 0).then_some(&cursor),
                    &page.places,
                    page.has_more,
                    page.newer_cursor.as_ref(),
                )
            {
                return Ok(Batch::Incomplete);
            }
            for row in page.rows {
                let Some(op) = self.signed(chat, row)? else {
                    // The passive preview is strict. In a live view, skip
                    // unknown or withdrawn rows. A reference to one stays
                    // unresolved. Only fresh damage requires a writer check.
                    incomplete |= !live || self.suspect.is_some();
                    continue;
                };
                if !take(self, op)? {
                    return Ok(Batch::Incomplete);
                }
            }
            let Some(next) = page.newer_cursor else {
                return Ok(if incomplete {
                    Batch::Incomplete
                } else {
                    Batch::Complete
                });
            };
            cursor = next;
        }
        Ok(if incomplete {
            Batch::Incomplete
        } else {
            Batch::Next(Walk::Signed(Some(cursor)))
        })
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
