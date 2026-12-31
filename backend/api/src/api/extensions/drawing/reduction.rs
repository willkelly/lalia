//! One package call sees one original and its direct changes. Only the
//! host knows the signed identities, dates, presence and action targets.
use super::*;
use lalia_node::sync::app_reader::fold::{self, Record};
use lalia_node::{DeviceId, EventId};
use std::collections::BTreeSet;

pub(crate) use wire::Reduction as Indices;

/// Parse the whole answer before indexing any input or retaining a change.
pub(crate) fn check(bytes: &[u8], sent: usize) -> Result<Indices, Error> {
    wire::reduction(bytes, sent).map_err(Into::into)
}

fn request(records: &[Record], authors: &Authors) -> Result<Vec<u8>, Error> {
    let mut e = wire::group(records[0].format, records.len());
    for record in records {
        wire::change(
            &mut e,
            record.kind,
            &record.data,
            authors.identify(record.author)?,
        );
    }
    Ok(e.into_writer())
}

impl From<fold::Error> for Error {
    fn from(error: fold::Error) -> Self {
        match error {
            fold::Error::TooMuch => Self::TooMuch,
            fold::Error::Invalid => Self::Invalid,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Fold {
    pub(crate) authors: Authors,
    pub(crate) records: fold::Fold,
}

impl Fold {
    pub(crate) fn new(authors: Authors, kinds: BTreeSet<u32>, cleanup: bool, dated: bool) -> Self {
        Self {
            authors,
            records: fold::Fold::new(kinds, cleanup, dated),
        }
    }

    pub(crate) async fn extend<F: Future<Output = Result<Indices, Error>>>(
        &mut self,
        changes: Vec<Operation>,
        targets: Vec<Operation>,
        mut ask: impl FnMut(Vec<u8>, usize) -> F,
    ) -> Result<(), Error> {
        self.records
            .extend(changes, targets, |group| {
                let question = request(group, &self.authors).map(|bytes| ask(bytes, group.len()));
                async move {
                    question
                        .map_err(|_| fold::Error::TooMuch)?
                        .await
                        .map_err(|_| fold::Error::Invalid)
                }
            })
            .await
            .map_err(Into::into)
    }
}

pub(crate) type Order = (Option<wire::Key>, (i64, DeviceId, EventId));

pub(crate) struct Window {
    pub(crate) missing: usize,
    pub(crate) more: Option<Order>,
}

impl Preview {
    /// Page the selected groups after sorting. Repeat the pinned group on
    /// every page so its handles are never borrowed from another drawing.
    pub(crate) fn window(
        &mut self,
        fold: &Fold,
        after: Option<Order>,
    ) -> Result<Option<Window>, Error> {
        self.clear();
        let pin = match self.selection {
            Some(Selection::Linked(id)) => Some(id),
            _ => None,
        };
        let mut pinned = None;
        let mut groups = Vec::new();
        for kept in fold.records.kept() {
            let (first, true) = &kept[0] else { continue };
            let order = (first.sort, first.order());
            if Some(first.id) == pin {
                pinned = Some(kept);
            } else if after.is_none_or(|cursor| order > cursor) {
                groups.push((order, kept));
            }
        }
        if pin.is_some() && pinned.is_none() {
            return Ok(None);
        }
        groups.sort_unstable_by_key(|&(order, _)| order);

        let mut count = 0;
        let mut bytes = 0;
        let mut charge = |group: &[(Record, bool)]| {
            for (record, shown) in group {
                if *shown {
                    count += 1;
                    bytes += record.data.len();
                }
            }
            (count, bytes)
        };
        if let Some(group) = pinned {
            charge(group);
        }
        let mut visible: Vec<_> = pinned.into_iter().collect();
        let mut last = None;
        let mut more = None;
        for (index, (order, group)) in groups.into_iter().enumerate() {
            let (count, bytes) = charge(group);
            if index == 48 || count > CHILDREN || (index > 0 && bytes > 16 << 10) {
                more = Some(last.ok_or(Error::TooMuch)?);
                break;
            }
            visible.push(group);
            last = Some(order);
        }
        let needed = visible
            .iter()
            .flat_map(|group| group.iter())
            .filter(|(_, draw)| *draw)
            .flat_map(|(op, _)| {
                std::iter::once(op.id.hash).chain(op.links.iter().flatten().map(|id| id.hash))
            })
            .filter(|hash| !self.numbers.contains_key(hash))
            .collect::<std::collections::BTreeSet<_>>();
        if self.numbers.len() + needed.len() > RUN_IDS {
            return Err(Error::TooMuch);
        }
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
                    .map(|link| link.map(|id| self.number(id.hash)).transpose())
                    .collect::<Result<_, _>>()?;
                self.log.push(Change {
                    links,
                    author: fold.authors.identify(op.author)?,
                    original: op.id,
                    id,
                    kind: op.kind,
                    target,
                    data: op.data.clone(),
                    format: op.format,
                    caption: (op.author, op.stamp),
                });
                if target == 0 {
                    target = id;
                }
            }
        }
        Ok(Some(Window {
            missing: fold.records.missing(),
            more,
        }))
    }
}

#[cfg(test)]
#[cfg(feature = "highlight-trial")]
mod tests {
    use super::super::tests::{VIEW, entry, entry_with_links, original, press};
    use super::*;
    use lalia_highlight_desktop::Worker;
    use minicbor::{Decoder, Encoder};
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn both_questions_use_the_accepted_author_and_current_viewer() {
        let original = entry(1, 1, b"\x61X".to_vec());
        let mut edit = set(2, original.id, true);
        edit.id.device = [8; 32].into();
        let member = original.item.author;
        edit.item.author = member;
        let linked = super::super::tests::original(4);
        let missing = super::super::tests::original(6);
        let mut other = entry_with_links(3, 2, &[0xf4], &[linked, missing]);
        other.item.root = Some(original.id);
        other.item.author = ChatAuthorId::Device(other.id.device);
        other.links[1] = None;
        // Even after a roster change the viewer may change, never the saved authors.
        for viewer in [member, other.item.author] {
            let mut fold = Fold::default();
            fold.authors.viewer = Some(viewer);
            fold.records = fold::Fold::new([1, 2].into(), false, false);
            let undeclared = entry(5, 7, b"\x61Y".to_vec());
            let mine = viewer == member;
            let expected = [(1, mine), (1, mine), (2, !mine)];
            let check = |bytes: Vec<u8>, n| {
                let mut d = Decoder::new(&bytes);
                assert_eq!(d.array().unwrap(), Some(2));
                assert_eq!(d.u32().unwrap(), 1);
                assert_eq!(d.array().unwrap(), Some(3));
                for (author, (kind, data)) in
                    expected
                        .into_iter()
                        .zip([(1, b"\x61X".as_slice()), (2, b"\xf5"), (2, b"\xf4")])
                {
                    assert_eq!(d.array().unwrap(), Some(4));
                    assert_eq!(d.u32().unwrap(), kind);
                    assert_eq!(d.bytes().unwrap(), data);
                    assert_eq!((d.u32().unwrap(), d.bool().unwrap()), author);
                }
                assert_eq!(d.position(), bytes.len());
                std::future::ready(Ok(Indices {
                    keep: (0..n).map(|i| (i, true, None)).collect(),
                    free: vec![],
                }))
            };
            let mut split = fold.clone();
            let mut changes = vec![original.clone(), edit.clone(), other.clone(), undeclared];
            fold.extend(changes.clone(), vec![], check).await.unwrap();
            let last = changes.split_off(3);
            split.extend(changes, last.clone(), check).await.unwrap();
            assert_eq!(split.records.missing(), 0, "a lookup is not an arrival");
            split
                .extend(last, vec![], |_, _| async {
                    panic!("undeclared kind reached the guest")
                })
                .await
                .unwrap();
            assert_eq!(split.records.missing(), fold.records.missing());
            let mut pane = Preview::default();
            assert_eq!(pane.reduced(&fold), Ok(1));
            assert_eq!(
                pane.log.iter().map(|op| op.author).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(pane.log[2].links, [Some(4), None]);
            pane.expose(1, Some(VIEW));
            let request = pane.request().unwrap();
            assert_eq!(request.ids, [1], "a link cannot authorize an action");
            assert!(
                request
                    .bytes
                    .ends_with(b"\x82\x04\xf6\x01\x00\x40\x81\x82\x04\xf6\xf6")
            );
        }
    }

    #[tokio::test]
    async fn opaque_records_bind_only_current_originals_and_links() {
        let record = |n, root, data: &[u8], links: &[Root]| {
            let mut op = entry_with_links(n, u32::from(n), data, links);
            op.item.format = 6;
            op.item.root = root;
            op
        };
        let add = record(5, None, &[0xff, 0xfe], &[]);
        let link = record(8, None, &[0x80], &[]);
        let mut edit = record(6, Some(add.id), &[0xf4, 0xff], &[link.id]);
        edit.item.author = ChatAuthorId::Device(edit.id.device);
        let mut foreign = add.id;
        foreign.device = [9; 32].into();
        let wrong = record(7, Some(foreign), &[0], &[]);
        let mut fold = Fold::default();
        fold.authors.viewer = Some(add.item.author);
        fold.extend(vec![wrong, edit, add.clone()], vec![], |bytes, n| {
            assert_eq!(n, 2);
            assert_eq!(
                bytes,
                b"\x82\x06\x82\x84\x05\x42\xff\xfe\x01\xf5\x84\x06\x42\xf4\xff\x02\xf4"
            );
            std::future::ready(check(b"\x82\x82\x82\x00\xf5\x82\x01\xf5\x80", n))
        })
        .await
        .unwrap();
        let mut pane = Preview::default();
        pane.expose(1, Some(VIEW));
        assert_eq!(pane.reduced(&fold), Ok(1), "only the exact root resolves");
        let before = pane.request().unwrap();
        assert_eq!(before.ids, [1]);
        assert!(before.bytes.ends_with(
            b"\x82\x88\x01\x05\x00\x42\xff\xfe\x01\xf5\x80\x06\
              \x88\x02\x06\x01\x42\xf4\xff\x02\xf4\x81\x03\x06\x00\x40\x81\x82\x04\xf6\xf6"
        ));
        let save = b"\x83\x81\x81\x82\x88\x01\x02\x61N\xf5\x08\x00\x41\xf6\x80\
                     \x88\x01\x01\x61S\xf5\x07\x01\x42\xff\x00\x81\x03\x40\xf6";
        let bind =
            |req: &Request, bytes: &[u8]| Tree::bind(bytes, &req.ids, &req.captions, |_| true);
        assert_eq!(
            bind(&before, save).err(),
            Some(Error::Invalid),
            "link alone"
        );

        let mut with_link = fold.clone();
        with_link
            .extend(vec![link.clone()], vec![], |_, n| {
                std::future::ready(check(b"\x82\x81\x82\x00\xf5\x80", n))
            })
            .await
            .unwrap();
        assert_eq!(pane.reduced(&with_link), Ok(1));
        let request = pane.request().unwrap();
        assert_eq!(request.ids, [1, 3]);
        let tree = bind(&request, save).unwrap();
        assert_eq!(tree.leaf(1).unwrap().creates, None);
        assert_eq!(tree.leaf(2).unwrap().creates, Some(true));
        let limit = lalia_node::sync::app_reader::Body::data_limit(1);
        for size in [limit - 1, limit, limit + 1] {
            let mut e = Encoder::new(Vec::new());
            e.array(3)
                .unwrap()
                .array(1)
                .unwrap()
                .array(1)
                .unwrap()
                .array(1)
                .unwrap();
            e.array(8)
                .unwrap()
                .u8(1)
                .unwrap()
                .u8(1)
                .unwrap()
                .str("S")
                .unwrap();
            e.bool(true).unwrap().u8(7).unwrap().u8(1).unwrap();
            e.bytes(&vec![0; size]).unwrap().encode([3]).unwrap();
            e.bytes(&[]).unwrap().null().unwrap();
            assert_eq!(bind(&request, &e.into_writer()).is_ok(), size <= limit);
        }
        for handle in [0, 1, 2, 4] {
            let mut changed = *save;
            changed[save.len() - 3] = handle;
            let now = bind(&request, &changed);
            assert_eq!(
                now.err(),
                Some(Error::Invalid),
                "zero, parent, change or foreign link"
            );
        }
        let mut unlinked = save[..save.len() - 4].to_vec();
        unlinked.extend_from_slice(b"\x80\x40\xf6");
        let now = bind(&request, &unlinked).unwrap();
        assert!(!pane.recheck(&mut press(1, pane.revision), &tree, &now));
        let revision = pane.revision;
        assert_eq!(
            pane.activate(&tree, press(1, revision)),
            Some(AppAction::Record {
                root: Some(add.id),
                kind: 7,
                data: vec![0xff, 0],
                links: vec![link.id],
            })
        );
        assert!(pane.activate(&tree, press(1, revision)).is_none());
        assert_eq!(
            pane.activate(&tree, press(2, pane.revision)),
            Some(AppAction::Record {
                root: None,
                kind: 8,
                data: vec![0xf6],
                links: vec![],
            })
        );
        assert_eq!(pane.reduced(&fold), Ok(1));
        assert!(
            pane.activate(&tree, press(1, pane.revision)).is_none(),
            "stale link"
        );
    }

    #[test]
    fn reject_the_whole_reply() {
        let empty = [0x82, 0x80, 0x80];
        assert_eq!(check(&empty, 1), Ok(Indices::default()));
        let pairs = |a, b, draw| [0x82, 0x82, 0x82, a, draw, 0x82, b, draw, 0x80];
        let good = pairs(0, 2, 0xf5);
        assert_eq!(
            check(&good, 3),
            Ok(Indices {
                keep: vec![(0, true, None), (2, true, None)],
                free: vec![],
            })
        );
        assert_eq!(
            check(&pairs(0, 1, 0xf4), 2),
            Ok(Indices {
                keep: vec![(0, false, None), (1, false, None)],
                free: vec![],
            })
        );
        for (bytes, n) in [
            (good.as_slice(), 2),
            (&pairs(0, 1, 0xf5), 1),
            (&pairs(0, 0, 0xf5), 2),
            (&pairs(1, 2, 0xf4), 3),
            (&pairs(0, 1, 1), 2),
            (
                &[
                    0x82, 0x83, 0x82, 0, 0xf5, 0x82, 2, 0xf5, 0x82, 1, 0xf5, 0x80,
                ],
                3,
            ),
            (&[0x82, 0x82, 0x82, 0, 0xf4, 0x82, 1, 0xf5, 0x80], 2),
            (&[0x82, 0x81, 0x82, 1, 0xf5, 0x80], 2),
            (&[0x82, 0x81, 0x84, 0, 0xf5, 0, 0, 0x80], 2),
            (&[0x82, 0x81, 0x82, 0x20, 0xf4, 0x80], 2),
            (&[0x82, 0x9f, 0xff, 0x80], 2),
            (&[0x82, 0x80, 0x9f, 0xff], 2),
            (&[0x80], 1),
            (&[0x82, 0x80, 0x80, 0], 1),
            (&empty, 256),
            (&empty, 0),
        ] {
            assert_eq!(check(bytes, n), Err(Error::Invalid), "{bytes:?} sent={n}");
        }
        for len in 0..good.len() {
            assert_eq!(check(&good[..len], 3), Err(Error::Invalid));
        }
    }

    #[test]
    fn signed_keys_intervals_and_cleanup_indices() {
        use wire::Key::{Interval, Sort};
        assert_eq!(
            check(
                &[
                    0x82, 0x82, 0x83, 0, 0xf5, 0x21, 0x83, 2, 0xf4, 0x82, 0x20, 3, 0x81, 1
                ],
                4
            ),
            Ok(Indices {
                keep: vec![(0, true, Some(Sort(-2))), (2, false, Some(Interval(-1, 3)))],
                free: vec![1], // Only a subset of the dropped changes.
            })
        );
        assert_eq!(
            check(&[0x82, 0x81, 0x83, 0, 0xf4, 0, 0x82, 0, 2], 3),
            Ok(Indices {
                keep: vec![(0, false, Some(Sort(0)))],
                free: vec![0, 2],
            })
        );
        assert_eq!(
            check(&[0x82, 0x80, 0x81, 2], 3),
            Ok(Indices {
                keep: vec![],
                free: vec![2],
            })
        );
        for bytes in [
            &[0x82, 0x81, 0x83, 0, 0xf5, 0xf6, 0x80][..],
            &[0x82, 0x81, 0x83, 0, 0xf5, 0x81, 1, 0x80],
            &[0x82, 0x81, 0x83, 0, 0xf5, 0x82, 1, 1, 0x80],
            &[0x82, 0x81, 0x83, 0, 0xf5, 0x82, 2, 1, 0x80],
            &[0x82, 0x80, 0x81, 3], // Beyond the inputs.
            &[0x82, 0x80, 0x81, 0x19, 1, 0],
            &[0x82, 0x80, 0x82, 1, 1],
            &[0x82, 0x80, 0x82, 2, 1],
            &[0x82, 0x80, 0x81, 0],                // Absent original.
            &[0x82, 0x81, 0x82, 0, 0xf5, 0x81, 0], // Visible original.
            &[0x82, 0x82, 0x82, 0, 0xf5, 0x82, 1, 0xf4, 0x81, 1], // Retained change.
        ] {
            assert_eq!(check(bytes, 3), Err(Error::Invalid), "{bytes:?}");
        }
    }

    #[tokio::test]
    async fn all_declared_kinds_share_the_same_group_and_cleanup_rules() {
        let add = entry(9, 0, b"\x61A".to_vec());
        let mut edit = entry(2, u32::MAX, b"\x61B".to_vec());
        edit.item.root = Some(add.id);
        let mut fold = Fold::new(Authors::default(), [0, 2, u32::MAX].into(), true, false);
        fold.extend(
            vec![set(3, add.id, true), add.clone(), edit],
            vec![],
            |bytes, n| {
                let mut d = Decoder::new(&bytes);
                assert_eq!(n, 3);
                assert_eq!(d.array().unwrap(), Some(2));
                assert_eq!(d.u32().unwrap(), 1);
                assert_eq!(d.array().unwrap(), Some(3));
                for (kind, data) in [(0, b"\x61A".as_slice()), (u32::MAX, b"\x61B"), (2, b"\xf5")] {
                    assert_eq!(d.array().unwrap(), Some(4));
                    assert_eq!(d.u32().unwrap(), kind);
                    assert_eq!(d.bytes().unwrap(), data);
                    d.skip().unwrap();
                    d.skip().unwrap();
                }
                std::future::ready(check(b"\x82\x82\x82\x00\xf5\x82\x02\xf5\x81\x01", n))
            },
        )
        .await
        .unwrap();
        assert_eq!(fold.records.offers(), [original(2)]);
        let mut pane = Preview::default();
        assert_eq!(pane.reduced(&fold), Ok(0));
        assert_eq!(pane.log.len(), 2);
        assert_eq!(pane.log[0].original, add.id);
        assert_eq!(pane.log[1].original, original(3));
        fold.extend(vec![set(4, add.id, false)], vec![], |_, n| {
            assert_eq!(n, 3);
            std::future::ready(check(b"\x82\x81\x82\x00\xf4\x81\x00", n))
        })
        .await
        .unwrap();
        assert!(fold.records.offers().contains(&add.id));
        assert_eq!(pane.reduced(&fold), Ok(0));
        assert!(pane.log.is_empty());
    }

    #[tokio::test]
    async fn the_calendar_checks_the_winning_revision_before_filtering() {
        let mut start = entry(9, 0, vec![]);
        start.item.format = 2;
        let mut edit = entry(2, 1, b"\x84\xf5\x00\x01\x81\x61X".to_vec());
        edit.item.format = 2;
        edit.item.root = Some(start.id);
        for end in [1, 2] {
            let mut fold = Fold::new(Authors::default(), [0, 1, 2].into(), false, true);
            fold.extend(vec![edit.clone(), start.clone()], vec![], |_, n| {
                std::future::ready(check(
                    &[0x82, 0x82, 0x82, 0, 0xf5, 0x83, 1, 0xf5, 0x82, 0, end, 0x80],
                    n,
                ))
            })
            .await
            .unwrap();
            assert_eq!(fold.records.finish().is_ok(), end == 1);
        }
    }

    #[tokio::test]
    async fn only_declared_cleanup_can_offer_exact_records_and_prevent_revival() {
        let add = entry(8, 1, b"\x61A".to_vec());
        let changes = || vec![add.clone(), set(2, add.id, true), set(1, add.id, false)];
        let free = |_, n| std::future::ready(check(b"\x82\x81\x82\x00\xf4\x82\x00\x02", n));
        let mut fold = Fold::default();
        assert_eq!(
            fold.extend(changes(), vec![], free).await,
            Err(Error::Invalid)
        );
        assert!(fold.records.offers().is_empty());
        let mut fold = Fold::new(Authors::default(), [1, 2].into(), true, false);
        fold.extend(changes(), vec![], free).await.unwrap();
        assert_eq!(fold.records.offers(), [original(2), add.id]);
        assert_eq!(
            fold.extend(vec![set(3, add.id, true)], vec![], |_, n| {
                std::future::ready(check(b"\x82\x81\x82\x00\xf5\x80", n))
            })
            .await,
            Err(Error::Invalid)
        );
    }

    fn set(n: u8, target: Root, checked: bool) -> Operation {
        let mut op = entry(n, 2, minicbor::to_vec(checked).unwrap());
        op.item.root = Some(target);
        op
    }

    fn worker() -> Worker {
        let path = std::path::PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        Worker::start(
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
        pane.expose(1, Some(VIEW));
        let revision = pane.revision;
        let action = || Action {
            checked: Some(false),
            ..press(9, revision)
        };
        assert!(pane.activate(&tree, action()).is_none());
        tree.enabled.insert(9, (Role::Checkbox, 2, control));
        assert_eq!(
            pane.activate(&tree, action()),
            Some(AppAction::Record {
                root: Some(add.id),
                kind: 2,
                data: vec![0xf4],
                links: vec![],
            })
        );
    }

    #[tokio::test]
    async fn dropping_a_group_also_drops_its_later_original_page() {
        let add = entry(9, 1, b"\x63Tea".to_vec());
        let mut fold = Fold::default();
        let drop_group = |_: Vec<u8>, n| {
            assert_eq!(n, 2);
            std::future::ready(Ok(Indices::default()))
        };
        fold.extend(vec![set(1, add.id, true)], vec![add.clone()], drop_group)
            .await
            .unwrap();
        fold.extend(vec![add.clone()], vec![], |_, _| async {
            panic!("offered the original twice");
        })
        .await
        .unwrap();
        fold.extend(vec![set(2, add.id, false)], vec![add], drop_group)
            .await
            .unwrap();
        fold.records.finish().unwrap();
        assert!(fold.records.kept().next().is_none());
        assert_eq!(fold.records.missing(), 0);
    }

    #[tokio::test]
    async fn all_inputs_may_survive_but_a_page_never_splits_a_group() {
        let add = entry(1, 1, b"\x63Tea".to_vec());
        let changes = (2..=255).map(|i| set(i, add.id, false)).collect();
        let keep = |_: Vec<u8>, n: usize| {
            let pairs: Vec<_> = (0..n).map(|i| (u8::try_from(i).unwrap(), true)).collect();
            let mut e = Encoder::new(Vec::new());
            e.array(2)
                .unwrap()
                .encode(&pairs)
                .unwrap()
                .array(0)
                .unwrap();
            std::future::ready(check(&e.into_writer(), n))
        };
        let mut fold = Fold::default();
        fold.extend(changes, vec![add.clone()], keep).await.unwrap();
        assert!(fold.records.full(add.id));
        assert!(!fold.records.full(original(0)));
        let mut pane = Preview::default();
        assert_eq!(pane.reduced(&fold), Ok(0));
        assert_eq!(pane.log.len(), 255);
        let mut near_limit = Preview::default();
        let authors = Authors::default();
        for n in 1..=65_535_u32 {
            let mut hash = [42; 32];
            hash[..4].copy_from_slice(&n.to_be_bytes());
            assert_eq!(near_limit.number(hash.into()), Ok(n));
            assert_eq!(
                authors.identify(ChatAuthorId::Member(hash.into())),
                Ok((n, false))
            );
        }
        assert_eq!(near_limit.reduced(&fold), Err(Error::TooMuch));
        assert!(near_limit.log.is_empty());
        assert_eq!(near_limit.numbers.len(), 65_535);
        let mut small = Fold::default();
        small.extend(vec![add.clone()], vec![], keep).await.unwrap();
        assert_eq!(near_limit.reduced(&small), Ok(0));
        assert_eq!(authors.identify(add.item.author), Ok((65_536, false)));
        assert_eq!(near_limit.number(original(2).hash), Err(Error::TooMuch));
        assert_eq!(
            authors.identify(ChatAuthorId::Device(add.id.device)),
            Err(Error::TooMuch)
        );
        assert_eq!(authors.identify(add.item.author), Ok((65_536, false)));
        assert_eq!(near_limit.reduced(&small), Ok(0));
        assert_eq!(near_limit.log[0].id, 65_536);
        // Pending changes share one 512-byte group. The first 8,191
        // cost 1 KiB each; 256 bytes of the last KiB pay for the record.
        let pending = |size| {
            let mut op = entry(5, 2, vec![0; size]);
            op.item.root = Some(original(6));
            op
        };
        for size in [255, 256, 257] {
            let mut many = vec![pending(768); 8191];
            many.push(pending(size));
            let result = Fold::default().extend(many, vec![], keep).await;
            assert_eq!(
                result,
                if size <= 256 {
                    Ok(())
                } else {
                    Err(Error::TooMuch)
                }
            );
        }
        let mut many = fold.clone();
        many.extend(vec![entry(0, 1, b"\x61X".to_vec())], vec![], keep)
            .await
            .unwrap();
        let first = pane.window(&many, None).unwrap().unwrap();
        assert_eq!(first.missing, 0);
        assert_eq!(pane.log.len(), 1);
        assert_eq!(pane.log[0].original, original(0));
        let next = first.more.expect("the full group must start on a new page");
        let second = pane.window(&many, Some(next)).unwrap().unwrap();
        assert_eq!(second.more, None);
        assert_eq!(pane.log.len(), 255);
        assert_eq!(pane.log[0].original, original(1));
        assert_eq!(pane.log[254].original, original(255));
        assert_eq!(pane.reduced(&fold), Ok(0));
        assert_eq!(pane.log.len(), 255);
        pane.selection = Some(Selection::Linked(original(0)));
        assert_eq!(pane.reduced(&many), Err(Error::TooMuch));
        assert!(pane.log.is_empty());
        pane.selection = Some(Selection::Kind(1));
        assert_eq!(pane.reduced(&many), Ok(0));
        assert_eq!(pane.log[0].original, original(0));
    }

    fn keep_all(_: Vec<u8>, n: usize) -> std::future::Ready<Result<Indices, Error>> {
        std::future::ready(Ok(Indices {
            keep: (0..n).map(|i| (i, true, None)).collect(),
            free: vec![],
        }))
    }

    #[tokio::test]
    async fn concurrent_changes_past_the_limit_omit_only_their_own_group() {
        let add = entry(1, 1, vec![]);
        let other = entry(0, 1, vec![]);
        let mut history = vec![add.clone()];
        history.extend((2..=254).map(|i| set(i, add.id, false)));
        let left = set(255, add.id, true);
        let mut right = left.clone();
        right.id.device = [2; 32].into();
        right.id.hash = [33; 32].into();
        let mut later = right.clone();
        later.id.event = [0; 16].into();
        later.id.hash = [34; 32].into();
        let mut base = Fold::default();
        base.extend(history.clone(), vec![], keep_all)
            .await
            .unwrap();
        for (first, second) in [(left.clone(), right.clone()), (right, left)] {
            let mut local = base.clone();
            local
                .extend(vec![first.clone()], vec![add.clone()], keep_all)
                .await
                .unwrap();
            assert!(local.records.full(add.id));
            assert!(!local.records.overflowed(None));
            let mut all = history.clone();
            all.extend([first, second, other.clone()]);
            for split in 0..=all.len() {
                let mut fold = Fold::default();
                for part in [&all[..split], &all[split..]] {
                    if !part.is_empty() {
                        fold.extend(part.to_vec(), vec![add.clone()], keep_all)
                            .await
                            .unwrap();
                    }
                }
                fold.records.finish().unwrap();
                let mut pane = Preview::default();
                for after in [false, true] {
                    if after {
                        fold.extend(vec![later.clone()], vec![add.clone()], |_, _| async {
                            panic!("restarted an overflowing group")
                        })
                        .await
                        .unwrap();
                    }
                    assert!(fold.records.overflowed(None));
                    assert!(fold.records.overflowed(Some(add.id)));
                    assert!(!fold.records.overflowed(Some(other.id)));
                    assert!(fold.records.offers().is_empty());
                    pane.selection = Some(Selection::All);
                    assert_eq!(pane.reduced(&fold), Ok(0));
                    assert_eq!(pane.log.len(), 1);
                    assert_eq!(pane.log[0].original, other.id);
                    pane.selection = Some(Selection::Linked(add.id));
                    assert!(pane.window(&fold, None).unwrap().is_none());
                    assert!(pane.log.is_empty());
                }
            }
        }
    }

    #[tokio::test]
    async fn page_bytes_exclude_wire_overhead() {
        for last in [383, 384, 385] {
            let mut ops: Vec<_> = (1..=16).map(|i| entry(i, 1, vec![0; 1000])).collect();
            ops.push(entry(17, 1, vec![0; last]));
            let mut fold = Fold::default();
            fold.extend(ops, vec![], keep_all).await.unwrap();
            let mut pane = Preview::default();
            let first = pane.window(&fold, None).unwrap().unwrap();
            assert_eq!(pane.log.len(), if last > 384 { 16 } else { 17 });
            assert_eq!(first.more.is_some(), last > 384);
        }
    }

    #[tokio::test]
    async fn the_byte_budget_counts_the_pin_and_never_strands_a_large_group() {
        let mut fold = Fold::default();
        let mut ops: Vec<_> = (1..=17).map(|i| entry(i, 1, vec![0; 1000])).collect();
        let mut long = (18..=35)
            .map(|i| {
                let mut op = entry(i, 2, vec![0; 1000]);
                op.item.root = Some(original(17));
                op
            })
            .collect::<Vec<_>>();
        ops.append(&mut long);
        ops.push(entry(36, 1, vec![]));
        fold.extend(ops, vec![], keep_all).await.unwrap();
        let mut pane = Preview {
            selection: Some(Selection::Linked(original(1))),
            ..Preview::default()
        };
        let first = pane.window(&fold, None).unwrap().unwrap();
        assert_eq!(pane.log.len(), 16);
        let second = pane
            .window(&fold, Some(first.more.unwrap()))
            .unwrap()
            .unwrap();
        assert_eq!(pane.log.len(), 20);
        assert_eq!(pane.log[1].original, original(17));
        let last = pane
            .window(&fold, Some(second.more.unwrap()))
            .unwrap()
            .unwrap();
        assert_eq!(last.more, None);
        assert_eq!(pane.log.len(), 2);
        assert_eq!(pane.log[1].original, original(36));
    }

    #[tokio::test]
    async fn pages_follow_group_order_and_repeat_only_the_exact_linked_original() {
        let mut fold = Fold::default();
        let pin = original(49);
        let mut ops: Vec<_> = (1..=50)
            .rev()
            .map(|n| {
                if n == 49 {
                    entry(n, 1, vec![])
                } else {
                    entry_with_links(n, 1, &[], &[pin])
                }
            })
            .collect();
        ops.push(set(51, pin, true));
        fold.extend(ops, vec![], keep_all).await.unwrap();
        let mut pane = Preview::default();
        let first = pane.window(&fold, None).unwrap().unwrap();
        assert_eq!(pane.log.len(), 48);
        assert_eq!(pane.log[0].original, original(1));
        assert_eq!(pane.log[47].original, original(48));
        let after = first.more.expect("more than forty-eight groups");
        let last = pane.window(&fold, Some(after)).unwrap().unwrap();
        assert_eq!(last.more, None);
        let visible = |pane: &Preview| pane.log.iter().map(|op| op.original).collect::<Vec<_>>();
        assert_eq!(visible(&pane), [original(49), original(51), original(50)]);
        let handle = pane.log[0].id;
        pane.selection = Some(Selection::Linked(pin));
        // Displace this pane on the second page. On return the pin will
        // be the first record, but its field must keep its draft key.
        assert_ne!(handle, 1);
        pane.expose(1, Some(VIEW));
        let stale = press(handle, pane.revision);
        assert!(pane.accepts(&stale));
        let mut pane = pane.resume();
        assert!(!pane.accepts(&stale));
        assert!(pane.original(handle).is_none());
        let first = pane.window(&fold, None).unwrap().unwrap();
        assert_eq!(pane.log[0].id, handle);
        assert_eq!(pane.log[1].target, handle);
        let after = first.more.expect("linked groups span pages");
        let last = pane.window(&fold, Some(after)).unwrap().unwrap();
        assert_eq!(last.more, None);
        assert_eq!(pane.log[0].id, handle);
        assert_eq!(pane.log[1].target, handle);
        assert_eq!(pane.log.last().unwrap().original, original(50));
        let mut wrong = pin;
        wrong.device = [9; 32].into();
        pane.selection = Some(Selection::Linked(wrong));
        assert!(pane.window(&fold, None).unwrap().is_none());
        assert!(pane.log.is_empty());
    }

    #[tokio::test]
    async fn every_cut_with_an_early_or_late_original_matches_one_full_fold() {
        let mut worker = worker();
        let add = entry(9, 1, b"\x63Tea".to_vec());
        let mut remove = entry(2, 3, vec![0xf6]);
        remove.item.root = Some(add.id);
        // Same event, different winning envelope. No Remove survives the
        // second history and all Sets have an earlier clock than the Add.
        let mut replacement = set(2, add.id, false);
        replacement.id.hash = [99; 32].into();
        replacement.item.stamp_ms = 4;
        let survivors = |fold: &Fold| {
            fold.records
                .kept()
                .find(|group| group[0].0.id == add.id)
                .unwrap()
                .iter()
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
                            let edits = batch.iter().any(|op| op.item.root.is_some());
                            let targets = if known && edits {
                                vec![add.clone()]
                            } else {
                                vec![]
                            };
                            apply(&mut fold, &mut worker, batch, targets).await;
                            assert_eq!(fold.records.missing(), if known { 0 } else { end + 1 });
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
        let mut remove = entry(3, 3, vec![0xf6]);
        remove.item.root = Some(add.id);
        let mut pane = Preview::default();
        let mut key = None;
        for width in [1, 2, 253, 254, 255, 256, 512, 1024] {
            let mut fold = Fold::default();
            for batch in toggles.rchunks(width) {
                apply(&mut fold, &mut worker, batch.to_vec(), vec![add.clone()]).await;
                assert_eq!(pane.reduced(&fold), Ok(0));
                assert_eq!(pane.log.len(), 2);
                assert_eq!(pane.log[1].original, toggles.last().unwrap().id);
                assert_eq!(pane.log[1].data, [0xf5]);
                assert_eq!(pane.log[0].id, *key.get_or_insert(pane.log[0].id));
            }
            assert_eq!(fold.records.kept().next().unwrap().len(), 2);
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
            assert_eq!(pane.log[1].data, [0xf4]);
            apply(
                &mut rebuilt,
                &mut worker,
                vec![toggles[1023].clone()],
                vec![add.clone()],
            )
            .await;
            assert_eq!(pane.reduced(&rebuilt), Ok(0));
            assert_eq!(pane.log[1].original, toggles[1023].id);
            assert_eq!(
                rebuilt.records.kept().count(),
                intact.records.kept().count()
            );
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
