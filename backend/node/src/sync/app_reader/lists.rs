//! The installed package's roots and one exact selection. A cursor here
//! orders the choices by signed time, independently of SQLite's page ties.
use super::*;
use lalia_features::app::{AppAction, AppValue};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::EntryHash;

const CHOICES: usize = 8;
pub type Order = (i64, DeviceId, EventId);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    pub id: Root,
    pub title: Option<String>,
    pub author: AuthorId,
    pub stamp_ms: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Lists {
    pub selected: Preview,
    pub title: Option<String>,
    pub choices: Vec<Start>,
    pub more: Option<Order>,
    /// A chosen Start, or the Start of the only changes here, is absent.
    pub waiting: bool,
}

/// A selection belongs to one pane. On first open, ask without a
/// selection, then open the first choice. A child can precede its root
/// by an arbitrary distance, so never assume it is safe to skip a page.
#[derive(Clone, PartialEq, Eq)]
pub struct Selection {
    pub package: Vec<u8>,
    pub format: u32,
    /// The native title editor is available when the package declares Rename.
    pub named: bool,
    pub open: Option<Root>,
    pub after: Option<Order>,
}

/// A completed selection and its continuation travel together. Only the
/// caller knows whether the pane still wants this answer when it arrives.
pub type Update = (Lists, Option<Arc<Applied>>);

/// Tied to this view (and hence its node and chat), even across a restart
/// that happens to see the same roster, history counter and arrival number.
pub struct Applied {
    node: Weak<Node>,
    chat: AudienceId,
    view: Weak<Mutex<Option<ReadingAt>>>,
    want: Selection,
    at: ReadingAt,
    found: Found,
}

/// At most one reader turn's changes. Only a completed walk supplies a
/// publishable answer. Discard all accumulated work on reset or error.
pub struct Chunk {
    pub reset: bool,
    pub changes: Vec<Operation>,
    pub targets: Vec<Operation>,
    pub result: Result<Update, Box<Resume>>,
}

/// No transaction, connection or worker is held while the package folds.
pub struct Resume {
    pending: Applied,
    walk: Walk,
}

type Target = fn(&Operation) -> Option<Root>;

enum Read {
    Start(u64, Box<Selection>, Option<Arc<Applied>>, Option<Target>),
    More(Box<Resume>),
}

impl Read {
    fn revision(&self) -> u64 {
        match self {
            Self::Start(revision, ..) => *revision,
            Self::More(next) => next.pending.at.revision,
        }
    }
}

impl Applied {
    /// Native picker positions name only originals in the approved page.
    /// Keep their exact references until the writer checks the snapshot.
    pub(in crate::sync) fn prepare(
        &self,
        format: u32,
        kind: u32,
        data: Vec<u8>,
        handles: &[u32],
    ) -> Result<(Stamp, AppAction)> {
        ensure!(
            format == self.want.format && handles.len() <= Body::LINKS,
            "Invalid record"
        );
        let root = self.found.root.as_ref().map(|op| op.id);
        ensure!(root == self.want.open, "Missing original");
        let links = handles
            .iter()
            .map(|&handle| {
                let index = usize::try_from(handle)?;
                self.found
                    .starts
                    .values()
                    .nth(index)
                    .map(|start| start.id)
                    .context("Missing link")
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((
            Stamp {
                warning: readers::ReaderKind::Lists,
                node: self.node.clone(),
                chat: self.chat,
                package: self.want.package.clone(),
                at: self.at,
            },
            AppAction::Record {
                root,
                kind,
                data,
                links,
            },
        ))
    }

    fn update(self) -> Update {
        let lists = self.found.clone().finish(&self.want);
        (lists, Some(Arc::new(self)))
    }
}

impl Lists {
    fn unavailable(selected: Preview) -> Self {
        Self {
            selected,
            title: None,
            choices: vec![],
            waiting: false,
            more: None,
        }
    }
}

impl Node {
    pub fn app_lists(self: &Arc<Self>, chat: AudienceId) -> View<Lists> {
        self.view(chat)
    }

    pub fn app_updates(self: &Arc<Self>, chat: AudienceId) -> View<Update> {
        self.view(chat)
    }

    pub fn app_chunks(self: &Arc<Self>, chat: AudienceId) -> View<Chunk> {
        self.view(chat)
    }
}

impl View<Chunk> {
    /// Supply a format's target decoder only for packages that reduce.
    /// In that case fold `changes` outside the snapshot, using `targets`
    /// for exact originals that may appear later in the walk.
    pub fn begin(
        &self,
        revision: u64,
        want: Selection,
        previous: Option<Arc<Applied>>,
        target: Option<fn(&Operation) -> Option<Root>>,
    ) -> oneshot::Receiver<Result<Chunk>> {
        self.begin_with(revision, want, previous, target, Probe::default())
    }

    pub(super) fn begin_with(
        &self,
        revision: u64,
        want: Selection,
        previous: Option<Arc<Applied>>,
        target: Option<Target>,
        probe: Probe,
    ) -> oneshot::Receiver<Result<Chunk>> {
        self.read_parts(
            Read::Start(revision, Box::new(want), previous, target),
            probe,
            std::convert::identity,
        )
    }

    pub fn resume(&self, next: Box<Resume>) -> oneshot::Receiver<Result<Chunk>> {
        self.read_parts(Read::More(next), Probe::default(), std::convert::identity)
    }
}

impl View<Lists> {
    /// Every continuation opens a fresh snapshot, only for unchanged App
    /// history. A changed revision closes the receiver. The caller checks
    /// again before publishing (the answer can sit in the channel).
    pub fn select(&self, revision: u64, want: Selection) -> oneshot::Receiver<Result<Lists>> {
        self.read_lists(revision, want, None, Probe::default(), |(lists, _)| lists)
    }
}

impl View<Update> {
    /// Pass the last *published* answer for this exposure. A new baseline
    /// (e.g. a click) changes the wake revision, not the applied interval.
    pub fn follow(
        &self,
        revision: u64,
        want: Selection,
        previous: Option<Arc<Applied>>,
    ) -> oneshot::Receiver<Result<Update>> {
        self.read_lists(
            revision,
            want,
            previous,
            Probe::default(),
            std::convert::identity,
        )
    }
}

impl<T: Send + 'static> View<T> {
    pub(super) fn read_lists(
        &self,
        revision: u64,
        want: Selection,
        previous: Option<Arc<Applied>>,
        probe: Probe,
        finish: fn(Update) -> T,
    ) -> oneshot::Receiver<Result<T>> {
        self.read_parts(
            Read::Start(revision, Box::new(want), previous, None),
            probe,
            move |part| {
                finish(
                    part.result
                        .unwrap_or_else(|_| unreachable!("whole selection")),
                )
            },
        )
    }

    fn read_parts(
        &self,
        read: Read,
        probe: Probe,
        finish: impl FnOnce(Chunk) -> T + Send + 'static,
    ) -> oneshot::Receiver<Result<T>> {
        let last = self.last.clone();
        let owner = self.node.clone();
        self.enqueue(
            Box::new(move |node, chat, current| {
                let revision = read.revision();
                let check = || {
                    let at = Self::at(node, chat, &last, false)?;
                    ensure!(at.revision == revision, AfterStop("old selection"));
                    Ok::<_, anyhow::Error>(at)
                };
                // Capture once. A Chat arrival may advance the wake cursor
                // between pages without changing this question's revision.
                let now = check()?;
                let view = Arc::downgrade(&last);
                let (mut pending, mut walk, reset) = match read {
                    Read::More(next) => {
                        ensure!(next.pending.view.ptr_eq(&view), "different App view");
                        (next.pending, next.walk, false)
                    }
                    Read::Start(_, want, previous, target) => {
                        let want = *want;
                        let previous = previous.filter(|old| {
                            old.view.ptr_eq(&view)
                                && !old.found.linked
                                && old.want == want
                                && old.at.history == now.history
                                && old.at.head == now.head
                                && old.at.through <= now.through
                                && old.found.target.is_some() == target.is_some()
                                && (target.is_none()
                                    || want.open.is_none()
                                    || old.found.root.is_some())
                        });
                        let reset = previous.is_none();
                        let (mut found, walk) = match previous {
                            Some(old) => (old.found.clone(), Walk::Arrivals(old.at.through)),
                            None => (Found::default(), Walk::Signed(None)),
                        };
                        found.target = target;
                        (
                            Applied {
                                node: owner,
                                chat,
                                view,
                                want,
                                at: now,
                                found,
                            },
                            walk,
                            reset,
                        )
                    }
                };
                let want = &pending.want;
                let found = &mut pending.found;
                let mut targets = Vec::new();
                loop {
                    let batch = node.app_snapshot(chat, want.open, current, |scan, active| {
                        scan.map(|mut scan| -> Result<Batch> {
                            let batch = match walk {
                                Walk::Arrivals(nr) => {
                                    if let Some(root) = &found.root
                                        && (!active(Step::Root)
                                            || scan
                                                .exact(chat, root.id.device, root.id.event)?
                                                .as_ref()
                                                != Some(root))
                                    {
                                        return Ok(Batch::Incomplete);
                                    }
                                    scan.extend(chat, active, nr, pending.at.through, |op| {
                                        found.add(want, op)
                                    })?
                                }
                                Walk::Signed(from) => {
                                    scan.pages(chat, active, from, true, |op| {
                                        if found.titles_only {
                                            found.rename(want, &op);
                                            true
                                        } else {
                                            found.add(want, op)
                                        }
                                    })?
                                }
                            };
                            if !matches!(batch, Batch::Incomplete)
                                && !found.chunk.is_empty()
                                && !scan.references(chat, want, found, &mut targets)?
                            {
                                return Ok(Batch::Incomplete);
                            }
                            if matches!(batch, Batch::Complete)
                                && found.root.is_none()
                                && let Some(id) = want.open
                            {
                                found.erased = scan.snapshot.erased(id)?;
                            }
                            if !matches!(batch, Batch::Incomplete) {
                                for op in found.chunk.iter_mut().chain(&mut targets) {
                                    scan.links(op)?;
                                    found.linked |= !op.links.is_empty();
                                }
                                if matches!(batch, Batch::Complete) {
                                    for op in found
                                        .root
                                        .as_deref_mut()
                                        .into_iter()
                                        .chain(found.children.kept.values_mut())
                                    {
                                        scan.links(op)?;
                                        found.linked |= !op.links.is_empty();
                                    }
                                }
                            }
                            Ok(batch)
                        })
                        .transpose()
                    })?;
                    check()?;
                    let changes = std::mem::take(&mut found.chunk);
                    let result = match batch {
                        Some(Batch::Complete) if found.new_choices => {
                            // A rename may have arrived before its Start, even
                            // before this incremental read. Revisit just the
                            // names, retaining at most one per visible root.
                            found.new_choices = false;
                            found.titles_only = true;
                            walk = Walk::Signed(None);
                            if changes.is_empty() {
                                continue;
                            }
                            Err(Box::new(Resume { pending, walk }))
                        }
                        Some(Batch::Complete) => {
                            found.titles_only = false;
                            Ok(pending.update())
                        }
                        Some(Batch::Next(next)) if changes.is_empty() => {
                            walk = next;
                            continue;
                        }
                        Some(Batch::Next(walk)) => Err(Box::new(Resume { pending, walk })),
                        Some(Batch::Incomplete) => {
                            Ok((Lists::unavailable(Preview::Incomplete), None))
                        }
                        None => Ok((Lists::unavailable(Preview::Preparing), None)),
                    };
                    return Ok(finish(Chunk {
                        reset,
                        changes,
                        targets,
                        result,
                    }));
                }
            }),
            probe,
        )
    }
}

impl Scan<'_> {
    fn references(
        &mut self,
        chat: AudienceId,
        want: &Selection,
        found: &mut Found,
        targets: &mut Vec<Operation>,
    ) -> Result<bool> {
        let Some(root) = want.open else {
            return Ok(false);
        };
        // A backdated change may precede both its Start and its target.
        // Do not disclose it to a package until the Start is verified.
        if found.root.is_none()
            && !self
                .exact(chat, root.device, root.event)?
                .is_some_and(|op| op.id == root && op.item.root.is_none() && want.accepts(&op))
        {
            found.chunk.clear();
            return Ok(self.suspect.is_none());
        }
        let mut seen = BTreeSet::new();
        for id in found.chunk.iter().filter_map(found.target.unwrap()) {
            if id.audience == chat
                && seen.insert((id.device, id.event, id.hash))
                && let Some(op) = self.exact(chat, id.device, id.event)?
                && op.id == id
                && op.item.root == want.open
                && want.accepts(&op)
                // A reference cannot turn a native title into a guest item.
                && !(want.named && op.item.kind == AppAction::RENAME)
            {
                targets.push(op);
            }
            if self.suspect.is_some() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // Use the ordinary window verification for both the selected Start
    // and each new event. The arrival index itself grants no authority.
    pub(super) fn exact(
        &mut self,
        chat: AudienceId,
        device: DeviceId,
        event: EventId,
    ) -> Result<Option<Operation>> {
        let key = default_item_key(device, event);
        let mut page = self
            .snapshot
            .page::<AppFeature>(Some(&key), WindowPart::Newest, 1)?;
        self.damage(&page.rows)?;
        match page.rows.pop() {
            Some(row) => self.operation(chat, row),
            None => Ok(None),
        }
    }

    pub(super) fn extend(
        &mut self,
        chat: AudienceId,
        active: &dyn Fn(Step) -> bool,
        mut after: i64,
        through: i64,
        mut take: impl FnMut(Operation) -> bool,
    ) -> Result<Batch> {
        for index in 0..PAGES {
            if after == through {
                break;
            }
            if !active(Step::Page(index)) {
                return Ok(Batch::Incomplete);
            }
            let page = self.snapshot.arrivals::<AppFeature>(after, through, PAGE)?;
            let lookups = page.entries.len();
            for (device, event) in page.entries {
                if let Some(op) = self.exact(chat, device, event)?
                    && !self.obsolete(chat, &op)?
                    && !take(op)
                {
                    return Ok(Batch::Incomplete);
                }
            }
            if self.suspect.is_some() || !active(Step::Arrivals(page.checked, lookups)) {
                return Ok(Batch::Incomplete);
            }
            after = page.through;
        }
        Ok(if after == through {
            Batch::Complete
        } else {
            Batch::Next(Walk::Arrivals(after))
        })
    }
}

#[derive(Clone, Default)]
struct Found {
    target: Option<Target>,
    chunk: Vec<Operation>,
    starts: BTreeMap<Order, Start>,
    renames: BTreeMap<(DeviceId, EventId, EntryHash), (Order, String)>,
    new_choices: bool,
    titles_only: bool,
    more: bool,
    root: Option<Box<Operation>>,
    children: Children,
    changes: bool,
    has_start: bool,
    // An arrival outside the selected group can supply a missing link.
    linked: bool,
    erased: bool,
}

impl Selection {
    fn accepts(&self, op: &Operation) -> bool {
        op.item.package.as_slice() == self.package && op.item.format == self.format
    }
}

fn title(op: &Operation) -> Option<String> {
    let (None, AppValue::Text(text)) = AppValue::read(op.item.body.as_ref()?.as_slice())? else {
        return None;
    };
    AppAction::valid_title(&text).then_some(text)
}

impl Found {
    fn rename(&mut self, want: &Selection, op: &Operation) {
        if op.item.kind != AppAction::RENAME || !want.accepts(op) {
            return;
        }
        let Some(root) = op.item.root else { return };
        if Some(root) != want.open && !self.starts.values().any(|s| s.id == root) {
            return;
        }
        let key = (root.device, root.event, root.hash);
        let order = (op.item.stamp_ms, op.id.device, op.id.event);
        if self.renames.get(&key).is_none_or(|(old, _)| *old < order)
            && let Some(name) = title(op)
        {
            self.renames.insert(key, (order, name));
        }
    }

    fn add(&mut self, want: &Selection, op: Operation) -> bool {
        let item = &op.item;
        if !want.accepts(&op) {
            return true;
        }
        if let Some(root) = item.root {
            self.changes = true;
            if want.named && item.kind == AppAction::RENAME {
                self.rename(want, &op);
                return true;
            }
            if Some(root) == want.open {
                if self.target.is_some() {
                    self.chunk.push(op);
                    return true;
                }
                return self.children.add(op);
            }
        } else if Some(op.id) == want.open {
            return self.root.replace(Box::new(op)).is_none();
        } else {
            self.has_start = true;
            let order = (item.stamp_ms, op.id.device, op.id.event);
            if want.after.is_none_or(|after| order > after) {
                let start = Start {
                    id: op.id,
                    title: if want.named { title(&op) } else { None },
                    author: item.author,
                    stamp_ms: item.stamp_ms,
                };
                if self.starts.insert(order, start).is_some() {
                    return false;
                }
                let mut visible = true;
                if self.starts.len() > CHOICES {
                    self.more = true;
                    let (_, last) = self.starts.pop_last().unwrap();
                    let id = last.id;
                    visible = id != op.id;
                    self.renames.remove(&(id.device, id.event, id.hash));
                }
                self.new_choices |= want.named && visible;
            }
        }
        true
    }

    fn finish(mut self, want: &Selection) -> Lists {
        let open = want.open;
        let rename = |id: Root| {
            self.renames
                .get(&(id.device, id.event, id.hash))
                .map(|(_, s)| s.clone())
        };
        for start in self.starts.values_mut() {
            if let Some(name) = rename(start.id) {
                start.title = Some(name);
            }
        }
        let more = self.more.then(|| *self.starts.last_key_value().unwrap().0);
        Lists {
            title: self
                .root
                .as_ref()
                .filter(|_| want.named)
                .and_then(|op| rename(op.id).or_else(|| title(op))),
            waiting: !self.erased
                && self.root.is_none()
                && (open.is_some() || !self.has_start && self.changes),
            choices: self.starts.into_values().collect(),
            more,
            selected: match self.root {
                Some(root) => self.children.finish(root),
                None if self.erased => Preview::Erased,
                None => Preview::Pending,
            },
        }
    }
}
