//! One package call sees one original and its direct changes. Only the
//! host knows the signed identities, dates, presence and action targets.
use super::*;
use lalia_node::{AudienceId, DeviceId, EventId};
use std::sync::Arc;

const BUDGET: usize = 8 << 20;
type Key = (AudienceId, DeviceId, EventId, EntryHash);

fn key(id: Root) -> Key {
    (id.audience, id.device, id.event, id.hash)
}

fn decode(op: &Operation) -> Option<(Option<Root>, Value)> {
    body(op.item.body.as_deref()?).ok()
}

pub(crate) fn target(op: &Operation) -> Option<Root> {
    decode(op)?.0
}

#[derive(Clone)]
struct Record {
    links: Box<[Option<EntryHash>]>,
    author: ChatAuthorId,
    id: Root,
    stamp: i64,
    kind: u32,
    value: Value,
}

impl Record {
    fn order(&self) -> (i64, DeviceId, EventId) {
        (self.stamp, self.id.device, self.id.event)
    }

    fn read(op: &Operation) -> Option<(Option<Root>, Self)> {
        let (target, value) = decode(op)?;
        Some((
            target,
            Self {
                links: op.links.iter().map(|link| link.map(|id| id.hash)).collect(),
                author: op.item.author,
                id: op.id,
                stamp: op.item.stamp_ms,
                kind: op.item.kind,
                value,
            },
        ))
    }

    fn charge(&self) -> usize {
        256 + std::mem::size_of_val(&*self.links)
            + match &self.value {
                Value::Text(t) => t.len(),
                Value::None | Value::Checked(_) => 0,
            }
    }
}

pub(crate) type Indices = Vec<(usize, bool)>;

/// Parse the whole answer before indexing any input or retaining a change.
pub(crate) fn check(bytes: &[u8], sent: usize) -> Result<Indices, Error> {
    if bytes.len() > 64 << 10 || !(1..=CHILDREN).contains(&sent) {
        return Err(Error::Invalid);
    }
    let mut d = Decoder::new(bytes);
    let n = usize::try_from(array(&mut d)?).map_err(|_| Error::Invalid)?;
    if n > sent {
        return Err(Error::Invalid);
    }
    let mut kept = Vec::with_capacity(n);
    let mut first_drawn = false;
    let mut previous = None;
    for _ in 0..n {
        if array(&mut d)? != 2 {
            return Err(Error::Invalid);
        }
        let i = usize::from(d.u8()?);
        let draw = d.bool()?;
        if i >= sent || previous.is_some_and(|last| last >= i) {
            return Err(Error::Invalid);
        }
        if i == 0 {
            first_drawn = draw;
        } else if previous.is_none() || draw && !first_drawn {
            return Err(Error::Invalid);
        }
        previous = Some(i);
        kept.push((i, draw));
    }
    if d.position() != bytes.len() {
        return Err(Error::Invalid);
    }
    Ok(kept)
}

fn request(records: &[Record], authors: &Authors) -> Result<Vec<u8>, Error> {
    let mut e = Encoder::new(Vec::new());
    e.array(2).unwrap().str("home").unwrap();
    e.array(records.len().try_into().unwrap()).unwrap();
    for record in records {
        let (author, mine) = authors.identify(record.author)?;
        e.array(4).unwrap().u32(record.kind).unwrap();
        encode_value(&mut e, &record.value);
        e.u32(author).unwrap().bool(mine).unwrap();
    }
    Ok(e.into_writer())
}

#[derive(Default)]
struct Incoming {
    original: Option<Record>,
    arrived: bool,
    changes: Vec<Record>,
}

enum Group {
    Pending(Box<[Record]>),
    Kept(Box<[(Record, bool)]>),
}

impl Group {
    fn charge(&self) -> usize {
        // Include the full key, B-tree slack, Arc and boxed slice.
        512 + match self {
            Self::Pending(items) => items.iter().map(Record::charge).sum::<usize>(),
            Self::Kept(items) => items.iter().map(|(op, _)| op.charge()).sum(),
        }
    }
}

/// Copy only the directory before a read. Replace affected groups in the
/// candidate; a cancelled question cannot move the published cursor.
#[derive(Clone, Default)]
pub(crate) struct Fold {
    pub(crate) authors: Authors,
    kinds: Option<std::collections::BTreeSet<u32>>,
    groups: BTreeMap<Key, Arc<Group>>,
    // A lookup may precede the original's own page. If the package
    // returns [], even that later page must not resurrect the group.
    dropped: std::collections::BTreeSet<Key>,
    bytes: usize,
    missing: usize,
}

impl Fold {
    #[cfg(feature = "installed-extensions")]
    pub(crate) fn new(authors: Authors, kinds: std::collections::BTreeSet<u32>) -> Self {
        Self {
            authors,
            kinds: Some(kinds),
            ..Self::default()
        }
    }

    pub(crate) fn finish(self: &mut Arc<Self>) {
        if !self.dropped.is_empty() {
            Arc::make_mut(self).dropped.clear();
        }
    }

    pub(crate) fn full(&self, target: Root) -> bool {
        matches!(self.groups.get(&key(target)).map(Arc::as_ref),
            Some(Group::Kept(records)) if records.len() == CHILDREN)
    }

    fn check_budget(&self) -> Result<(), Error> {
        if self.bytes + self.dropped.len() * 512 > BUDGET {
            return Err(Error::TooMuch);
        }
        Ok(())
    }

    fn insert(&mut self, id: Key, group: Group) -> Result<(), Error> {
        self.bytes += group.charge();
        self.check_budget()?;
        self.groups.insert(id, Arc::new(group));
        Ok(())
    }

    pub(crate) async fn extend<F: Future<Output = Result<Indices, Error>>>(
        &mut self,
        changes: Vec<Operation>,
        targets: Vec<Operation>,
        mut ask: impl FnMut(Vec<u8>, usize) -> F,
    ) -> Result<(), Error> {
        let mut batch = BTreeMap::<Key, Incoming>::new();
        let read = |op: &Operation| {
            if self
                .kinds
                .as_ref()
                .is_some_and(|k| !k.contains(&op.item.kind))
            {
                None
            } else {
                Record::read(op)
            }
        };
        let mut indirect = std::collections::BTreeSet::new();
        // A lookup can find the target before its ordinary page. Never
        // fold that original twice or count a lookup as an arrival.
        for op in targets {
            match read(&op) {
                Some((None, original)) => {
                    batch.entry(key(op.id)).or_default().original = Some(original)
                }
                _ => {
                    indirect.insert(key(op.id));
                }
            }
        }
        for op in changes {
            match read(&op) {
                Some((None, original)) => {
                    let incoming = batch.entry(key(op.id)).or_default();
                    incoming.original = Some(original);
                    incoming.arrived = true;
                }
                other => {
                    // This arrival can never serve as an original. Earlier
                    // dependents stay counted, but no longer need storage.
                    if let Some(old) = self.groups.remove(&key(op.id)) {
                        self.bytes -= old.charge();
                    }
                    if let Some((Some(id), change)) = other
                        && !indirect.contains(&key(id))
                    {
                        batch.entry(key(id)).or_default().changes.push(change);
                    } else {
                        self.missing += 1;
                    }
                }
            }
        }
        for (id, mut incoming) in batch {
            if incoming.arrived && self.dropped.remove(&id) && incoming.changes.is_empty() {
                continue;
            }
            let mut records = Vec::new();
            if let Some(old) = self.groups.remove(&id) {
                self.bytes -= old.charge();
                match &*old {
                    Group::Pending(waiting) => {
                        self.missing -= waiting.len();
                        incoming.changes.extend_from_slice(waiting);
                    }
                    Group::Kept(kept) => {
                        if incoming.changes.is_empty() {
                            self.bytes += old.charge();
                            self.groups.insert(id, old);
                            continue;
                        }
                        records.extend(kept.iter().map(|(op, _)| op.clone()));
                    }
                }
            }
            if records.is_empty() {
                let Some(original) = incoming.original else {
                    self.missing += incoming.changes.len();
                    self.insert(id, Group::Pending(incoming.changes.into()))?;
                    continue;
                };
                records.push(original);
            }
            let mut new = incoming.changes.into_iter();
            loop {
                let room = CHILDREN - records.len();
                if room == 0 {
                    return Err(Error::TooMuch);
                }
                records.extend(new.by_ref().take(room));
                records[1..].sort_by_key(Record::order);
                let indices = ask(request(&records, &self.authors)?, records.len()).await?;
                if new.len() == 0 {
                    if !indices.is_empty() {
                        let kept = indices
                            .into_iter()
                            .map(|(i, draw)| (records[i].clone(), draw))
                            .collect();
                        self.insert(id, Group::Kept(kept))?;
                    } else if !incoming.arrived {
                        self.dropped.insert(id);
                        self.check_budget()?;
                    }
                    break;
                }
                if indices.is_empty() {
                    // As at a page boundary: a further change brings its
                    // exact original back, even if no changes survived.
                    records.truncate(1);
                } else {
                    records = indices
                        .into_iter()
                        .map(|(i, _)| records[i].clone())
                        .collect();
                }
            }
        }
        Ok(())
    }
}

impl Preview {
    pub(crate) fn reduced(&mut self, fold: &Fold) -> Result<usize, Error> {
        self.clear();
        let mut visible = Vec::new();
        let mut count = 0;
        for group in fold.groups.values() {
            if let Group::Kept(kept) = &**group
                && kept[0].1
            {
                count += kept.iter().filter(|(_, draw)| *draw).count();
                if count > CHILDREN {
                    return Err(Error::TooMuch);
                }
                visible.push(kept);
            }
        }
        let needed = visible
            .iter()
            .flat_map(|group| group.iter())
            .filter(|(_, draw)| *draw)
            .flat_map(|(op, _)| {
                std::iter::once(op.id.hash).chain(op.links.iter().flatten().copied())
            })
            .filter(|hash| !self.numbers.contains_key(hash))
            .collect::<std::collections::BTreeSet<_>>();
        if self.numbers.len() + needed.len() > RUN_IDS {
            return Err(Error::TooMuch);
        }
        visible.sort_by_key(|group| group[0].0.order());
        for group in visible {
            let mut target = 0;
            for (op, draw) in group.iter() {
                if !draw {
                    continue;
                }
                let id = self.number(op.id.hash)?;
                let links = op
                    .links
                    .iter()
                    .map(|link| link.map(|hash| self.number(hash)).transpose())
                    .collect::<Result<_, _>>()?;
                self.log.push(Change {
                    links,
                    author: fold.authors.identify(op.author)?,
                    original: op.id,
                    id,
                    kind: op.kind,
                    target,
                    value: op.value.clone(),
                });
                if target == 0 {
                    target = id;
                }
            }
        }
        Ok(fold.missing)
    }
}

#[cfg(test)]
#[cfg(feature = "highlight-trial")]
mod tests {
    use super::super::tests::{entry, original};
    use super::*;
    use lalia_highlight_desktop::Worker;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn both_questions_use_the_accepted_author_and_current_viewer() {
        let original = entry(1, 1, b"\x61X".to_vec());
        let mut edit = set(2, original.id, true);
        edit.id.device = [8; 32].into();
        let member = original.item.author;
        edit.item.author = member;
        let mut other = set(3, original.id, false);
        other.item.author = ChatAuthorId::Device(other.id.device);
        let linked = super::super::tests::original(4);
        other.links = vec![Some(linked), None];
        // Even after a roster change the viewer may change, never the saved authors.
        for viewer in [member, other.item.author] {
            let mut fold = Fold::default();
            fold.authors.viewer = Some(viewer);
            fold.kinds = Some([1, 2].into());
            let undeclared = entry(5, 7, b"\x61Y".to_vec());
            let mine = viewer == member;
            let expected = [(1, mine), (1, mine), (2, !mine)];
            let check = |bytes: Vec<u8>, n| {
                let mut d = Decoder::new(&bytes);
                assert_eq!(d.array().unwrap(), Some(2));
                d.skip().unwrap();
                assert_eq!(d.array().unwrap(), Some(3));
                for author in expected {
                    assert_eq!(d.array().unwrap(), Some(4));
                    d.skip().unwrap();
                    d.skip().unwrap();
                    assert_eq!((d.u32().unwrap(), d.bool().unwrap()), author);
                }
                std::future::ready(Ok((0..n).map(|i| (i, true)).collect()))
            };
            let mut split = fold.clone();
            let mut changes = vec![original.clone(), edit.clone(), other.clone(), undeclared];
            fold.extend(changes.clone(), vec![], check).await.unwrap();
            let last = changes.split_off(3);
            split.extend(changes, last.clone(), check).await.unwrap();
            assert_eq!(split.missing, 0, "a lookup is not an arrival");
            split
                .extend(last, vec![], |_, _| async {
                    panic!("undeclared kind reached the guest")
                })
                .await
                .unwrap();
            assert_eq!(split.missing, fold.missing);
            let mut pane = Preview::default();
            assert_eq!(pane.reduced(&fold), Ok(1));
            assert_eq!(
                pane.log.iter().map(|op| op.author).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(pane.log[2].links, [Some(4), None]);
            pane.expose(
                1,
                Some(View {
                    width: 100,
                    height: 100,
                    scale: 1000,
                    dark: false,
                    focused: true,
                }),
            );
            let request = pane.request().unwrap();
            assert_eq!(request.ids, [1, 2, 3], "a link cannot authorize an action");
            assert!(request.bytes.ends_with(&[0x82, 4, 0xf6]));
        }
    }

    #[test]
    fn reject_the_whole_reply() {
        assert_eq!(check(&[0x80], 1), Ok(vec![]));
        let pairs = |a, b, draw| [0x82, 0x82, a, draw, 0x82, b, draw];
        let good = pairs(0, 2, 0xf5);
        assert_eq!(check(&good, 3), Ok(vec![(0, true), (2, true)]));
        assert_eq!(
            check(&pairs(0, 1, 0xf4), 2),
            Ok(vec![(0, false), (1, false)])
        );
        for (bytes, n) in [
            (good.as_slice(), 2),
            (&pairs(0, 1, 0xf5), 1),
            (&pairs(0, 0, 0xf5), 2),
            (&pairs(1, 2, 0xf4), 3),
            (&pairs(0, 1, 1), 2),
            (&[0x83, 0x82, 0, 0xf5, 0x82, 2, 0xf5, 0x82, 1, 0xf5], 3),
            (&[0x82, 0x82, 0, 0xf4, 0x82, 1, 0xf5], 2),
            (&[0x81, 0x82, 1, 0xf5], 2),
            (&[0x81, 0x83, 0, 0xf5, 0], 2),
            (&[0x81, 0x82, 0x20, 0xf4], 2),
            (&[0x9f, 0xff], 2),
            (&[0x80, 0], 1),
            (&[0x80], 256),
            (&[0x80], 0),
        ] {
            assert_eq!(check(bytes, n), Err(Error::Invalid), "{bytes:?} sent={n}");
        }
        for len in 0..good.len() {
            assert_eq!(check(&good[..len], 3), Err(Error::Invalid));
        }
    }

    fn set(n: u8, target: Root, checked: bool) -> Operation {
        let mut e = Encoder::new(Vec::new());
        e.encode((target, checked)).unwrap();
        entry(n, 2, e.into_writer())
    }

    fn worker() -> Worker {
        let path = std::path::PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        Worker::reducing(
            &path,
            include_bytes!("../../../../../../experiments/highlights/reducing-list.wat"),
        )
        .unwrap()
    }

    async fn apply(
        fold: &mut Fold,
        worker: &mut Worker,
        ops: Vec<Operation>,
        targets: Vec<Operation>,
    ) {
        fold.extend(ops, targets, |bytes, n| {
            let answer = worker
                .reduce(bytes, Instant::now() + Duration::from_secs(5))
                .unwrap();
            std::future::ready(check(&answer, n))
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn late_targets_and_changes_on_changes_keep_exact_counts() {
        let mut worker = worker();
        let mut fold = Fold::default();
        let mut pane = Preview::default();
        let add = entry(8, 1, b"\x63Tea".to_vec());
        let mut wrong = add.id;
        wrong.device = [7; 32].into();
        let child = set(2, add.id, true);
        let indirect = set(3, child.id, false);
        assert_eq!(target(&add), None);
        assert_eq!(target(&child), Some(add.id));
        assert_eq!(target(&indirect), Some(child.id));
        apply(
            &mut fold,
            &mut worker,
            vec![indirect, set(1, wrong, true)],
            vec![],
        )
        .await;
        assert_eq!(pane.reduced(&fold), Ok(2));
        apply(&mut fold, &mut worker, vec![child.clone()], vec![]).await;
        assert_eq!(pane.reduced(&fold), Ok(3));
        assert!(pane.log.is_empty());
        apply(&mut fold, &mut worker, vec![add.clone()], vec![]).await;
        assert_eq!(pane.reduced(&fold), Ok(2));
        assert_eq!(pane.log.len(), 2);
        assert_eq!(pane.log[0].original, add.id);
        assert_eq!(pane.log[1].original, child.id);
        let control = pane.log[0].id;
        let mut cold = Fold::default();
        apply(
            &mut cold,
            &mut worker,
            vec![set(1, wrong, true), child.clone(), set(3, child.id, false)],
            vec![child.clone(), add.clone()],
        )
        .await;
        apply(&mut cold, &mut worker, vec![add.clone()], vec![]).await;
        assert_eq!(pane.reduced(&cold), Ok(2));
        assert_eq!(pane.log[0].id, control);
        let mut tree = Tree::default();
        tree.enabled.insert(9, (Role::Checkbox, 2, pane.log[1].id));
        pane.expose(
            1,
            Some(View {
                width: 320,
                height: 240,
                scale: 1000,
                dark: false,
                focused: true,
            }),
        );
        let revision = pane.revision;
        let action = || Action {
            action_id: "click".into(),
            exposure: 1,
            revision,
            list: None,
            control: 9,
            text: None,
            checked: Some(false),
        };
        assert!(pane.activate(original(0), &tree, action()).is_none());
        tree.enabled.insert(9, (Role::Checkbox, 2, control));
        assert!(matches!(pane.activate(original(0), &tree, action()),
            Some(AppAction::Apply {target:Some(t), ..}) if *t == add.id));
    }

    #[tokio::test]
    async fn dropping_a_group_also_drops_its_later_original_page() {
        let add = entry(9, 1, b"\x63Tea".to_vec());
        let mut fold = Arc::new(Fold::default());
        let drop_group = |_: Vec<u8>, n| {
            assert_eq!(n, 2);
            std::future::ready(Ok(vec![]))
        };
        Arc::make_mut(&mut fold)
            .extend(vec![set(1, add.id, true)], vec![add.clone()], drop_group)
            .await
            .unwrap();
        Arc::make_mut(&mut fold)
            .extend(vec![add.clone()], vec![], |_, _| async {
                panic!("offered the original twice");
            })
            .await
            .unwrap();
        Arc::make_mut(&mut fold)
            .extend(vec![set(2, add.id, false)], vec![add], drop_group)
            .await
            .unwrap();
        fold.finish();
        assert!(fold.groups.is_empty() && fold.dropped.is_empty());
        assert_eq!(fold.missing, 0);
    }

    #[tokio::test]
    async fn all_inputs_may_survive_but_never_send_a_prefix() {
        let add = entry(1, 1, b"\x63Tea".to_vec());
        let changes = (2..=255).map(|i| set(i, add.id, false)).collect();
        let keep = |_: Vec<u8>, n: usize| {
            let pairs: Vec<_> = (0..n).map(|i| (u8::try_from(i).unwrap(), true)).collect();
            let mut e = Encoder::new(Vec::new());
            e.encode(&pairs).unwrap();
            std::future::ready(check(&e.into_writer(), n))
        };
        let mut fold = Fold::default();
        fold.extend(changes, vec![add.clone()], keep).await.unwrap();
        assert!(fold.full(add.id));
        assert!(!fold.full(original(0)));
        let mut pane = Preview::default();
        assert_eq!(pane.reduced(&fold), Ok(0));
        assert_eq!(pane.log.len(), 255);
        let mut near_limit = Preview::default();
        for n in 0..RUN_IDS - 1 {
            let mut hash = [42; 32];
            hash[..8].copy_from_slice(&n.to_be_bytes());
            near_limit.number(hash.into()).unwrap();
        }
        assert_eq!(near_limit.reduced(&fold), Err(Error::TooMuch));
        assert!(near_limit.log.is_empty());
        assert_eq!(near_limit.numbers.len(), RUN_IDS - 1);
        let mut small = Fold::default();
        small.extend(vec![add.clone()], vec![], keep).await.unwrap();
        assert_eq!(near_limit.reduced(&small), Ok(0));
        assert_eq!(near_limit.reduced(&small), Ok(0));
        assert_eq!(near_limit.log[0].id, u32::try_from(RUN_IDS).unwrap());
        let mut pending = Fold::default();
        let unknown = set(5, original(6), true);
        let many = vec![unknown; BUDGET / 256 + 1];
        assert_eq!(
            pending.extend(many, vec![], keep).await,
            Err(Error::TooMuch)
        );
        let extra = set(0, add.id, true);
        assert_eq!(
            fold.clone()
                .extend(vec![extra], vec![add], |_, _| async {
                    panic!("offered a partial group");
                })
                .await,
            Err(Error::TooMuch)
        );
        let mut many = fold.clone();
        many.extend(vec![entry(0, 1, b"\x61X".to_vec())], vec![], keep)
            .await
            .unwrap();
        assert_eq!(pane.reduced(&many), Err(Error::TooMuch));
        assert!(pane.log.is_empty());
        assert_eq!(pane.reduced(&fold), Ok(0));
        assert_eq!(pane.log.len(), 255);
    }

    #[tokio::test]
    async fn every_cut_with_an_early_or_late_original_matches_one_full_fold() {
        let mut worker = worker();
        let add = entry(9, 1, b"\x63Tea".to_vec());
        let mut e = Encoder::new(Vec::new());
        e.array(2).unwrap().encode(add.id).unwrap().null().unwrap();
        let remove = entry(2, 3, e.into_writer());
        // Same event, different winning envelope. No Remove survives the
        // second history and all Sets have an earlier clock than the Add.
        let mut replacement = set(2, add.id, false);
        replacement.id.hash = [99; 32].into();
        replacement.item.stamp_ms = 4;
        let survivors = |fold: &Fold| {
            let Group::Kept(kept) = &*fold.groups[&key(add.id)] else {
                panic!("unresolved Add")
            };
            kept.iter()
                .map(|(op, draw)| (op.id, *draw))
                .collect::<Vec<_>>()
        };
        for winner in [remove, replacement] {
            let changes = [
                add.clone(),
                set(1, add.id, true),
                winner,
                set(3, add.id, true),
            ];
            let mut full = Fold::default();
            apply(&mut full, &mut worker, changes.to_vec(), vec![add.clone()]).await;
            let expected = survivors(&full);
            let visible = changes[2].item.kind == 2;
            assert_eq!(expected, [(add.id, visible), (changes[2].id, visible)]);
            for mut order in 0..24 {
                let mut left = changes.to_vec();
                let mut arrival = Vec::new();
                while !left.is_empty() {
                    let n = left.len();
                    arrival.push(left.remove(order % n));
                    order /= n;
                }
                for cuts in 0..8 {
                    let mut fold = Fold::default();
                    let mut start = 0;
                    for end in 0..4 {
                        if end == 3 || cuts & (1 << end) != 0 {
                            let batch = arrival[start..=end].to_vec();
                            let known = arrival[..=end].contains(&add);
                            let targets = if known && batch.iter().any(|op| target(op).is_some()) {
                                vec![add.clone()]
                            } else {
                                vec![]
                            };
                            apply(&mut fold, &mut worker, batch, targets).await;
                            assert_eq!(fold.missing, if known { 0 } else { end + 1 });
                            start = end + 1;
                        }
                    }
                    assert_eq!(survivors(&fold), expected, "{arrival:?} cuts={cuts}");
                }
            }
        }
    }

    #[tokio::test]
    async fn long_list_matches_full_fold_after_late_changes_removal_and_repair() {
        let mut worker = worker();
        let add = entry(1, 1, b"\x63Tea".to_vec());
        let toggles: Vec<_> = (1..=1024_u32)
            .map(|i| {
                let mut op = set(2, add.id, i % 2 == 0);
                op.id.event = u128::from(i + 100).to_be_bytes().into();
                let mut hash = [0; 32];
                hash[..4].copy_from_slice(&i.to_be_bytes());
                op.id.hash = hash.into();
                op.item.stamp_ms = i64::from(i / 3);
                op
            })
            .collect();
        let mut e = Encoder::new(Vec::new());
        e.array(2).unwrap().encode(add.id).unwrap().null().unwrap();
        let remove = entry(3, 3, e.into_writer());
        let mut pane = Preview::default();
        let mut key = None;
        for width in [1, 2, 253, 254, 255, 256, 512, 1024] {
            let mut fold = Fold::default();
            for batch in toggles.rchunks(width) {
                apply(&mut fold, &mut worker, batch.to_vec(), vec![add.clone()]).await;
                assert_eq!(pane.reduced(&fold), Ok(0));
                assert_eq!(pane.log.len(), 2);
                assert_eq!(pane.log[1].original, toggles.last().unwrap().id);
                assert_eq!(pane.log[1].value, Value::Checked(true));
                assert_eq!(pane.log[0].id, *key.get_or_insert(pane.log[0].id));
            }
            assert!(fold.bytes < 2048);
            let intact = fold.clone();
            apply(
                &mut fold,
                &mut worker,
                vec![remove.clone(), set(6, add.id, false)],
                vec![add.clone()],
            )
            .await;
            assert_eq!(pane.reduced(&fold), Ok(0));
            assert!(pane.log.is_empty());
            // Rebuild without the removal and the winning Set, then restore both.
            let mut rebuilt = Fold::default();
            apply(
                &mut rebuilt,
                &mut worker,
                toggles[..1023].to_vec(),
                vec![add.clone()],
            )
            .await;
            assert_eq!(pane.reduced(&rebuilt), Ok(0));
            assert_eq!(pane.log[1].original, toggles[1022].id);
            assert_eq!(pane.log[1].value, Value::Checked(false));
            apply(
                &mut rebuilt,
                &mut worker,
                vec![toggles[1023].clone()],
                vec![add.clone()],
            )
            .await;
            assert_eq!(pane.reduced(&rebuilt), Ok(0));
            assert_eq!(pane.log[1].original, toggles[1023].id);
            assert_eq!(rebuilt.bytes, intact.bytes);
            apply(
                &mut rebuilt,
                &mut worker,
                vec![remove.clone()],
                vec![add.clone()],
            )
            .await;
            assert_eq!(pane.reduced(&rebuilt), Ok(0));
            assert!(pane.log.is_empty());
        }
    }
}
