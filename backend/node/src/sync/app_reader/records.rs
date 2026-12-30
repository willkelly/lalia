//! Read entire groups, deciding membership from the signed original even
//! when a change comes first or the original is outside this chunk.
use super::*;
use std::collections::btree_map::Entry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    All,
    Kind(u32),
    /// The pin itself and originals linking directly to it in any slot.
    Linked(Root),
}

#[derive(PartialEq, Eq)]
pub(super) struct Query {
    package: Vec<u8>,
    format: u32,
    selection: Selection,
}

impl Query {
    pub(super) fn accepts(&self, op: &Operation) -> bool {
        op.item.package.as_slice() == self.package && op.item.format == self.format
    }

    pub(super) fn includes(&self, original: &Operation) -> bool {
        match self.selection {
            Selection::All => true,
            Selection::Kind(kind) => original.item.kind == kind,
            Selection::Linked(pin) => {
                original.id == pin || original.body().is_some_and(|b| b.links.contains(&pin))
            }
        }
    }

    pub(super) fn original(
        &self,
        scan: &mut Scan<'_>,
        chat: AudienceId,
        id: Root,
    ) -> Result<Option<Operation>> {
        if id.audience != chat {
            return Ok(None);
        }
        Ok(scan
            .exact(chat, id.device, id.event)?
            .filter(|op| op.id == id && op.item.root.is_none() && self.accepts(op)))
    }

    pub(super) fn readable(&self, scan: &mut Scan<'_>, chat: AudienceId) -> Result<bool> {
        let Selection::Linked(pin) = self.selection else {
            return Ok(true);
        };
        Ok(self
            .original(scan, chat, pin)?
            .is_some_and(|op| op.body().is_some()))
    }
}

pub enum Update {
    Ready(Arc<Applied>),
    Preparing,
    Incomplete,
    /// The exact pin is no longer a readable original of this format.
    Missing,
}

/// Tied to this view (and hence its node and chat), even across a restart
/// that happens to see the same roster, history counter and arrival number.
pub struct Applied {
    node: Weak<Node>,
    chat: AudienceId,
    view: Weak<Mutex<Option<ReadingAt>>>,
    want: Query,
    at: ReadingAt,
    linked: bool,
    missing: usize,
    obsolete: pool::Oldest,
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

enum Read {
    New(Query, Option<Arc<Applied>>),
    More(Box<Resume>),
}

impl Applied {
    /// Add to the fold's missing count. Filtered reads count changes with
    /// unresolved originals here and discard their bodies. `All` sends them
    /// to the incremental fold and reports zero here.
    pub fn missing(&self) -> usize {
        self.missing
    }

    pub(super) fn selection(&self) -> Selection {
        self.want.selection
    }

    pub(in crate::sync) fn stamp(&self, format: u32) -> Result<Stamp> {
        ensure!(format == self.want.format, "Wrong record format");
        Ok(Stamp {
            warning: readers::ReaderKind::Records,
            node: self.node.clone(),
            chat: self.chat,
            package: self.want.package.clone(),
            at: self.at,
        })
    }

    pub(in crate::sync) fn cleanup(
        &self,
        node: &Arc<Node>,
        chat: AudienceId,
        package: &[u8],
        format: u32,
        offers: &[Root],
        current: impl Fn() -> bool,
    ) -> Result<pool::Plan> {
        ensure!(
            self.node.ptr_eq(&Arc::downgrade(node))
                && self.chat == chat
                && self.want.package == package
                && self.want.format == format,
            "Unrelated cleanup selection"
        );
        self.obsolete
            .clone()
            .plan(node, chat, &self.want, self.at, offers, current)
    }

    fn batch(
        &mut self,
        scan: &mut Scan<'_>,
        local: DeviceId,
        active: &dyn Fn(Step) -> bool,
        walk: Walk,
        changes: &mut Vec<Operation>,
        targets: &mut Vec<Operation>,
    ) -> Result<Batch> {
        enum Group {
            Included,
            Excluded,
            Missing,
        }
        // Bound the lookup cache to this snapshot. Each exact original
        // needed by a change goes to the fold just once per chunk.
        let mut groups = BTreeMap::new();
        let chat = self.chat;
        let want = &self.want;
        let take = |scan: &mut Scan<'_>, entry: Signed| {
            if !want.accepts(&entry.op) {
                return Ok(true);
            }
            if scan.erased_parent(chat, &entry.op)? {
                self.obsolete.consider(local, &entry);
                return Ok(true);
            }
            let mut op = entry.op;
            if let Some(id) = op.item.root {
                let key = (id.audience, id.device, id.event, id.hash);
                let group = match groups.entry(key) {
                    Entry::Occupied(old) => old.into_mut(),
                    Entry::Vacant(slot) => slot.insert(match want.original(scan, chat, id)? {
                        Some(mut original) if want.includes(&original) => {
                            scan.links(&mut original)?;
                            self.linked |= !original.links.is_empty();
                            targets.push(original);
                            Group::Included
                        }
                        Some(_) => Group::Excluded,
                        None => Group::Missing,
                    }),
                };
                match group {
                    Group::Excluded => return Ok(true),
                    Group::Missing if want.selection != Selection::All => {
                        self.missing += 1;
                        return Ok(true);
                    }
                    Group::Included | Group::Missing => {}
                }
            } else if !want.includes(&op) {
                return Ok(true);
            }
            scan.links(&mut op)?;
            self.linked |= !op.links.is_empty();
            changes.push(op);
            Ok(true)
        };
        match walk {
            Walk::Arrivals(nr) => scan.walk_arrivals(chat, active, nr, self.at.through, take),
            Walk::Signed(from) => scan.walk(chat, active, from, true, take),
        }
    }
}

impl Node {
    pub fn app_chunks(self: &Arc<Self>, chat: AudienceId) -> View<Chunk> {
        self.view(chat)
    }
}

impl View<Chunk> {
    /// Stream selected originals and changes in `changes`. `targets`
    /// supplies the exact originals of this chunk's changes, even when
    /// they come later in signed order or precede the cursor.
    pub fn records(
        &self,
        revision: u64,
        package: Vec<u8>,
        format: u32,
        selection: Selection,
        previous: Option<Arc<Applied>>,
    ) -> oneshot::Receiver<Result<Chunk>> {
        self.records_with(
            revision,
            package,
            format,
            selection,
            previous,
            Probe::default(),
        )
    }

    pub(super) fn records_with(
        &self,
        revision: u64,
        package: Vec<u8>,
        format: u32,
        selection: Selection,
        previous: Option<Arc<Applied>>,
        probe: Probe,
    ) -> oneshot::Receiver<Result<Chunk>> {
        let want = Query {
            package,
            format,
            selection,
        };
        self.read_parts(revision, Read::New(want, previous), probe)
    }

    pub fn resume(&self, next: Box<Resume>) -> oneshot::Receiver<Result<Chunk>> {
        self.read_parts(next.pending.at.revision, Read::More(next), Probe::default())
    }

    /// Every continuation opens a fresh snapshot, only for unchanged App
    /// history. A changed revision closes the receiver. The caller checks
    /// again before publishing (the answer can sit in the channel).
    fn read_parts(
        &self,
        revision: u64,
        read: Read,
        probe: Probe,
    ) -> oneshot::Receiver<Result<Chunk>> {
        let last = self.last.clone();
        let owner = self.node.clone();
        self.enqueue(
            Box::new(move |node, chat, current| {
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
                    Read::New(want, previous) => {
                        let previous = previous.filter(|old| {
                            old.view.ptr_eq(&view)
                                && old.want == want
                                && old.at.history == now.history
                                && old.at.head == now.head
                                && old.at.through <= now.through
                                // An arrival can supply a missing link or
                                // reveal the group of a filtered change.
                                && (old.at.revision == revision
                                    || want.selection == Selection::All && !old.linked)
                        });
                        let reset = previous.is_none();
                        let (linked, missing, obsolete, walk) = match previous {
                            Some(old) => (
                                old.linked,
                                old.missing,
                                old.obsolete.clone(),
                                Walk::Arrivals(old.at.through),
                            ),
                            None => (false, 0, pool::Oldest::default(), Walk::Signed(None)),
                        };
                        (
                            Applied {
                                node: owner,
                                chat,
                                view,
                                want,
                                at: now,
                                linked,
                                missing,
                                obsolete,
                            },
                            walk,
                            reset,
                        )
                    }
                };
                let mut changes = Vec::new();
                let mut targets = Vec::new();
                loop {
                    let batch = node.app_snapshot(chat, None, current, |scan, active| {
                        let Some(mut scan) = scan else {
                            return Ok(Err(Update::Preparing));
                        };
                        // Recheck the pin even on an empty delta or a resume.
                        if matches!(pending.selection(), Selection::Linked(_)) {
                            if !active(Step::Root) {
                                return Ok(Err(Update::Incomplete));
                            }
                            if !pending.want.readable(&mut scan, chat)? {
                                return Ok(Err(if scan.suspect.is_some() {
                                    Update::Incomplete
                                } else {
                                    Update::Missing
                                }));
                            }
                        }
                        let batch = pending.batch(
                            &mut scan,
                            node.local,
                            active,
                            walk,
                            &mut changes,
                            &mut targets,
                        )?;
                        Ok(Ok(if scan.suspect.is_some() {
                            Batch::Incomplete
                        } else {
                            batch
                        }))
                    })?;
                    check()?;
                    let result = match batch {
                        Ok(Batch::Complete) => Ok(Update::Ready(Arc::new(pending))),
                        Ok(Batch::Next(next)) if changes.is_empty() => {
                            walk = next;
                            continue;
                        }
                        Ok(Batch::Next(walk)) => Err(Box::new(Resume { pending, walk })),
                        Ok(Batch::Incomplete) => {
                            changes.clear();
                            targets.clear();
                            Ok(Update::Incomplete)
                        }
                        Err(update) => Ok(update),
                    };
                    return Ok(Chunk {
                        reset,
                        changes,
                        targets,
                        result,
                    });
                }
            }),
            probe,
        )
    }
}

impl Scan<'_> {
    // Use ordinary window verification for every lookup. The arrival
    // index and grouping references themselves grant no authority.
    pub(super) fn exact(
        &mut self,
        chat: AudienceId,
        device: DeviceId,
        event: EventId,
    ) -> Result<Option<Operation>> {
        Ok(self
            .exact_signed(chat, device, event)?
            .map(|entry| entry.op))
    }

    pub(super) fn exact_signed(
        &mut self,
        chat: AudienceId,
        device: DeviceId,
        event: EventId,
    ) -> Result<Option<Signed>> {
        let key = default_item_key(device, event);
        let mut page = self
            .snapshot
            .page::<AppFeature>(Some(&key), WindowPart::Newest, 1)?;
        self.damage(&page.rows)?;
        match page.rows.pop() {
            Some(row) => self.signed(chat, row),
            None => Ok(None),
        }
    }

    fn walk_arrivals(
        &mut self,
        chat: AudienceId,
        active: &dyn Fn(Step) -> bool,
        mut after: i64,
        through: i64,
        mut take: impl FnMut(&mut Self, Signed) -> Result<bool>,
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
                if let Some(entry) = self.exact_signed(chat, device, event)?
                    && !take(self, entry)?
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
