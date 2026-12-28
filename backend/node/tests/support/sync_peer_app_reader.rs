//! A later writer sends ordinary signed entries. The expected references
//! come from the records at signing, before either reader opens a window.
use super::*;
use features::{AppWrite, Shape};
use lalia_node::search::{Place, Words};
use lalia_node::sync::app_reader::{Preview, View, observe::Step};
use lalia_node::{AppFeature, FeatureLabel, WindowRow};
use lalia_proto::app::Root;
use std::sync::mpsc;

type Reply = tokio::sync::oneshot::Receiver<anyhow::Result<Preview>>;

/// A waker may run synchronously when the answer is published or
/// superseded. It must be able to ask the node another question.
struct Caller {
    node: Arc<Node>,
    view: std::sync::Weak<View>,
    woke: mpsc::Sender<(bool, bool)>,
}

impl std::task::Wake for Caller {
    fn wake(self: Arc<Self>) {
        let view = self.view.upgrade().unwrap();
        let held = (self.node.is_held(), view.queue_held());
        self.woke.send(held).ok();
    }
}

fn listen(node: &Arc<Node>, view: &Arc<View>, answer: &mut Reply) -> mpsc::Receiver<(bool, bool)> {
    let (send, woke) = mpsc::channel();
    let waker = std::task::Waker::from(Arc::new(Caller {
        node: node.clone(),
        view: Arc::downgrade(view),
        woke: send,
    }));
    let mut cx = std::task::Context::from_waker(&waker);
    assert!(std::pin::Pin::new(answer).poll(&mut cx).is_pending());
    woke
}

/// A question that cannot finish until the test lets it. Even Closed
/// is before the writer is taken again.
struct Hold {
    release: mpsc::Sender<()>,
    steps: mpsc::Receiver<Step>,
    answer: Reply,
}

impl Hold {
    fn at(view: &View, root: Root, at: Step) -> Self {
        let (release, wait) = mpsc::channel();
        let (visit, steps) = mpsc::channel();
        let answer = view.ask_observed(root, move |step| {
            if visit.send(step).is_ok() && step == at {
                wait.recv().ok();
            }
        });
        while steps.recv().unwrap() != at {}
        Self {
            release,
            steps,
            answer,
        }
    }

    async fn finish(self) -> anyhow::Result<Preview> {
        self.release.send(()).unwrap();
        self.answer.await.unwrap()
    }
}

impl History {
    /// The store is available again. The timer alone must tell the
    /// caller when to try again, even if there are no further commits.
    async fn preview_retry(&self, peer: &Peer) {
        let node = &peer.node;
        let commits = peer.commits();
        let woken = node.watch_state();
        let due = node.store_due().expect("no retry for failed preview");
        let mut asked = peer.route.asked.subscribe();
        while !peer.route.dues().contains(&due) {
            asked.changed().await.unwrap();
        }
        peer.route.advance(due - 1);
        self.quiet().await;
        assert!(!woken.has_changed().unwrap(), "early preview retry");
        let mut moves = Moves::new([node]);
        peer.route.advance(due);
        while node.store_due() == Some(due) {
            moves.changed().await;
        }
        assert!(woken.has_changed().unwrap(), "missed preview retry");
        assert_eq!(peer.commits(), commits);
    }

    pub(super) async fn send_app(
        &mut self,
        i: usize,
        room: Room,
        op: AppWrite,
        totals: &mut Seen,
    ) -> Root {
        let event = self.next_event();
        let (hash, written, _) = self
            .send(i, room, Some(event), Ask::App(op), totals)
            .await
            .unwrap();
        self.features.signed_app(written.fact.id, hash);
        Root {
            audience: room.a(),
            device: id(self.peers[i].seed),
            event,
            hash,
        }
    }

    // A restored writer signs the same event again before the original
    // can come back over the Link. The caller checks both ends before
    // releasing the held delivery.
    async fn replace_app(&mut self, i: usize, old: Root, op: AppWrite, totals: &mut Seen) -> Root {
        let chat = Channel.a();
        assert_eq!((old.audience, old.device), (chat, id(self.peers[i].seed)));
        self.hold = true;
        self.connect().await;
        let pending = self.peers[i].node.app_preview(chat, old).unwrap();
        assert_eq!(pending, Preview::Pending);
        let message = self.peers[i].message(old.event);
        self.features.sends_again(Some((chat, message)));
        let sent = self
            .send(i, Channel, Some(old.event), Ask::App(op), totals)
            .await
            .unwrap();
        self.features.sends_again(None);
        let new = Root {
            hash: sent.0,
            ..old
        };
        assert_ne!(new, old);
        let post = (Channel, old.device, old.event);
        self.replacement(i, post, Some(old.hash), sent, true);
        new
    }
}

fn check(node: &Node, root: Root, expected: &[(Root, AppWrite)]) {
    check_root(node, root, START, expected);
}

fn check_root(node: &Node, root: Root, start: AppWrite, expected: &[(Root, AppWrite)]) {
    let answer = node.app_preview(root.audience, root).unwrap();
    let Preview::Read {
        root: first,
        children,
        oversized,
        overflow,
    } = answer
    else {
        panic!("missing preview: {answer:?}");
    };
    assert_eq!(first.id, root, "exact signed root");
    assert_eq!(first.item, start.shown(root.device), "exact App root body");
    let mut all = expected.to_vec();
    all.sort_by_key(|(id, op)| (op.stamp, id.device, id.event));
    assert_eq!(overflow, all.len() >= 256, "App overflow");
    let large = start.size > 1024 || all.iter().any(|(_, op)| op.size > 1024);
    assert_eq!(oversized, large, "oversized App operation");
    all.truncate(255);
    assert_eq!(children.len(), all.len(), "only matching App children");
    for (actual, (id, op)) in children.iter().zip(all) {
        assert_eq!(actual.id, id, "App signed order");
        assert_eq!(op.root, Some(root));
        assert_eq!(actual.item, op.shown(id.device), "exact App child body");
    }
}

const START: AppWrite = AppWrite {
    stamp: 3_600_000,
    root: None,
    // A complete UTF-8 word catches accidental indexing of text bodies.
    size: b"appsecretword".len(),
    shape: Shape::Plain,
};

// Exercise the generator used by commands_loss_and_restart. These draws
// choose a writer and its first writable room. Nothing in this history
// writes an App record directly or credits the long history.
#[test]
fn later_versions_deliver_app_pairs() {
    evidence::histories("app-later", 4, |tc, trace| {
        let first = usize::from(tc.draw(gs::booleans()));
        let skew = tc.draw(gs::integers::<i64>().min_value(1).max_value(500));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            // The two devices sign in different hours if a later writer
            // mistakenly asks the slower one for the faster one's time.
            let clocks = [START.stamp + skew, START.stamp - skew];
            let mut h = History::new(dir.path(), clocks, false).await;
            let totals = &mut Seen::default();
            for i in [first, 1 - first] {
                h.later(features::Pick(u32::try_from(i).unwrap()), totals)
                    .await;
            }
            h.connect().await;
            h.drain(first).await;
            h.disconnect(trace).await;
            // Each writer sent a root and answered the other's root.
            // Check both deliveries before the omitted-registry replay.
            for (i, p) in h.peers.iter().enumerate() {
                h.features.count(p, h.posts.values().map(|(w, _)| w));
                let cells = ["App root received", "App child received"];
                h.features.seen.check(cells.map(String::from).into());
                for cell in cells {
                    assert_eq!(h.features.seen.of(cell), i + 1, "{cell} on peer {i}");
                }
            }
            h.features
                .without(&h.dir, &h.peers[0], h.head.signed(), FeatureLabel::App)
                .await;
            let required = features::required().into_iter();
            let required = required.filter(|cell| cell.starts_with("App "));
            h.features.seen.check(required.collect());
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "later", "receive pair", "read");
        });
    });
}

#[test]
fn independent_app_entries() {
    evidence::histories("app-entries", 8, |tc, trace| {
        let i = usize::from(tc.draw(gs::booleans()));
        let j = 1 - i;
        let time = tc.draw(gs::integers::<i64>().min_value(1).max_value(100));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
            let totals = &mut Seen::default();
            let chat = Channel.a();
            let root = h.send_app(i, Channel, START, totals).await;
            // Check the public result before relay or a rebuild can change it.
            let node = &h.peers[i].node;
            let page = node.window::<AppFeature>(chat, None, 1).unwrap();
            let [WindowRow::Item { view, .. }] = page.rows.as_slice() else {
                panic!("missing App root in the window");
            };
            assert_eq!((view.unread, view.count), (0, None), "App counted");
            let mut query = node
                .new_search(Words::new("appsecretword"), Place::Both, &[chat])
                .unwrap();
            let hits = search::all::<AppFeature>(node, &mut query);
            assert!(hits.is_empty(), "App root in search");
            assert!(view.text.is_none(), "App root indexed");
            let mut child = AppWrite {
                root: Some(root),
                stamp: START.stamp - time,
                size: 1023,
                shape: Shape::Ignorable,
            };
            let early = h.send_app(j, Channel, child, totals).await;
            let other = &h.peers[j].node;
            assert_eq!(other.app_preview(chat, root).unwrap(), Preview::Pending);
            assert!(other.app_preview(Bridged.a(), root).is_err());
            let mut expected = vec![(early, child)];
            for (writer, size, shape) in [
                (i, 1024, Shape::UnknownKind),
                (j, 1025, Shape::Plain),
                (i, 1, Shape::OtherPublisher),
                (j, 2, Shape::OtherFormat),
            ] {
                child.size = size;
                child.shape = shape;
                let id = h.send_app(writer, Channel, child, totals).await;
                if size >= 1024 {
                    expected.push((id, child));
                }
            }
            let wrong = Root {
                hash: early.hash,
                ..root
            };
            let elsewhere = Root {
                audience: Bridged.a(),
                ..root
            };
            for reference in [wrong, elsewhere, early] {
                child.root = Some(reference);
                child.shape = Shape::Plain;
                h.send_app(i, Channel, child, totals).await;
            }
            h.post_text(i, Channel, "chatcontrolword".into(), totals)
                .await;
            h.connect().await;
            h.drain(i).await;
            h.disconnect(trace).await;
            h.restart(j, trace).await;
            h.finish(&[i, j]).await;
            for p in &h.peers {
                h.features.count(p, h.posts.values().map(|(w, _)| w));
                h.features.check(p, Personal.a(), &[chat], &BTreeSet::new());
                let node = &p.node;
                check(node, root, &expected);
                for missing in [early, wrong] {
                    assert_eq!(node.app_preview(chat, missing).unwrap(), Preview::Pending);
                }
                for (word, count) in [("appsecretword", 0), ("chatcontrolword", 1)] {
                    let mut query = node
                        .new_search(Words::new(word), Place::Both, &[chat])
                        .unwrap();
                    let hits = search::all::<ChatFeature>(node, &mut query);
                    assert_eq!(hits.len(), count, "search {word}");
                    let mut query = node
                        .new_search(Words::new(word), Place::Both, &[chat])
                        .unwrap();
                    let hits = search::all::<AppFeature>(node, &mut query);
                    assert!(hits.is_empty(), "App text in search: {word}");
                }
            }
            h.features
                .without(&h.dir, &h.peers[0], h.head.signed(), FeatureLabel::App)
                .await;
            let required: BTreeSet<_> = features::required()
                .into_iter()
                .filter(|cell| cell.starts_with("App "))
                .collect();
            let cells = [
                "App root received",
                "App child received",
                "App checked",
                "App older",
                "App foreign child checked",
                "App different author checked",
                "App reopened opaque",
                "App partial upgrade",
                "App upgraded preview",
                "App forwarded preview",
            ];
            assert_eq!(required, cells.map(String::from).into_iter().collect());
            h.features.seen.check(required.into_iter().collect());
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
                assert!(p.node.app_preview(chat, root).is_err());
            }
            trace.observed("N", "App", "pending", "receive root", "read");
        });
    });
}

#[test]
fn unattributed_app_notices() {
    evidence::histories("app-notices", 2, |tc, trace| {
        let i = usize::from(tc.draw(gs::booleans()));
        let j = 1 - i;
        let offset = tc.draw(gs::integers::<i64>().min_value(1).max_value(100));
        for shape in [
            Shape::Required,
            Shape::Reserved,
            Shape::BadPackage,
            Shape::Duplicate,
            Shape::Trailing,
            Shape::BrokenArray,
            Shape::BrokenMap,
            Shape::NoStamp,
        ] {
            let dir = tempfile::tempdir().unwrap();
            worker::run(async {
                let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
                let totals = &mut Seen::default();
                let chat = Channel.a();
                let root = h.send_app(i, Channel, START, totals).await;
                h.connect().await;
                h.drain(i).await;
                h.disconnect(trace).await;
                check(&h.peers[i].node, root, &[]);
                // A broken map supplies no stamp, even if it contains key 0.
                let unknown = AppWrite {
                    shape,
                    stamp: match shape {
                        Shape::Required | Shape::Reserved | Shape::BadPackage => {
                            START.stamp + offset
                        }
                        Shape::Duplicate
                        | Shape::Trailing
                        | Shape::BrokenArray
                        | Shape::BrokenMap
                        | Shape::NoStamp => 0,
                        Shape::Plain
                        | Shape::Ignorable
                        | Shape::UnknownKind
                        | Shape::OtherFormat
                        | Shape::OtherPublisher => unreachable!(),
                    },
                    ..START
                };
                let id = h.send_app(i, Channel, unknown, totals).await;
                let node = &h.peers[i].node;
                let raw = node.record(chat, id.hash).unwrap().unwrap();
                assert_eq!(raw.status, Status::Admitted);
                assert_eq!(node.app_preview(chat, id).unwrap(), Preview::Incomplete);
                let answer = node.app_preview(chat, root).unwrap();
                assert_eq!(
                    answer,
                    Preview::Incomplete,
                    "unattributed App notice {shape:?}"
                );
                h.features
                    .check(&h.peers[i], Personal.a(), &[chat], &BTreeSet::new());
                check(&h.peers[j].node, root, &[]);
                h.connect().await;
                h.drain(j).await;
                h.disconnect(trace).await;
                h.restart(j, trace).await;
                h.finish(&[i, j]).await;
                for p in &h.peers {
                    h.features.check(p, Personal.a(), &[chat], &BTreeSet::new());
                    assert_eq!(p.node.record(chat, id.hash).unwrap().unwrap().raw, raw.raw);
                }
                h.features
                    .without(&h.dir, &h.peers[0], h.head.signed(), FeatureLabel::App)
                    .await;
                for p in &h.peers {
                    p.node.shutdown().await.unwrap();
                }
                trace.observed("N", "App", "read", "notice", "incomplete");
            });
        }
    });
}

#[test]
fn app_read_discovers_damage_and_waits_for_exact_repair() {
    evidence::histories("app-repair", 4, |tc, trace| {
        let i = usize::from(tc.draw(gs::booleans()));
        let j = 1 - i;
        let size = tc.draw(gs::integers::<usize>().max_value(1024));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
            let totals = &mut Seen::default();
            let chat = Channel.a();
            let root = h.send_app(i, Channel, START, totals).await;
            let op = AppWrite {
                size,
                root: Some(root),
                ..START
            };
            let child = h.send_app(i, Channel, op, totals).await;
            let local = h.peers[j].seed;
            h.connect().await;
            h.drain(i).await;
            h.disconnect(trace).await;
            // A transient SQLite error inside the snapshot must not
            // become a partial answer, a withdrawal or a rebuild.
            h.files_done().await;
            let peer = &h.peers[j];
            let path = peer.core.path.as_deref().unwrap();
            corrupt_open_store(path, DiskCorruption::HideSent(true)).unwrap();
            let error = peer.node.app_preview(chat, root).unwrap_err();
            corrupt_open_store(path, DiskCorruption::HideSent(false)).unwrap();
            assert!(matches!(
                error.downcast_ref::<lalia_node::WindowReadError>(),
                Some(lalia_node::WindowReadError::Store(why)) if why.contains("sent")
            ));
            assert!(!peer.node.rebuilt_after_read(chat));
            h.preview_retry(peer).await;
            for hash in [root.hash, child.hash] {
                check(&h.peers[j].node, root, &[(child, op)]);
                let bytes = h.corrupt(j, chat, hash).await;
                h.quiet.missing = Some((local, Channel, hash));
                let node = &h.peers[j].node;
                let bad = node.record(chat, hash).unwrap().unwrap();
                assert_eq!((bad.raw, bad.damage), (bytes, None));
                let view = node.app_view(chat);
                let stale = Hold::at(&view, root, Step::Closed);
                let other = node.app_view(chat);
                let duplicate = Hold::at(&other, root, Step::Closed);
                let error = node.app_preview(chat, root).unwrap_err();
                assert!(matches!(
                    error.downcast_ref::<lalia_node::WindowReadError>(),
                    Some(lalia_node::WindowReadError::StoreIntegrity(_))
                ));
                assert!(node.record(chat, hash).unwrap().unwrap().damage.is_some());
                assert_eq!(duplicate.finish().await.unwrap(), Preview::Incomplete);
                assert!(
                    !node.rebuilt_after_read(chat),
                    "duplicate started a rebuild"
                );
                assert_eq!(node.app_preview(chat, root).unwrap(), Preview::Incomplete);
                let ready = node.window::<ChatFeature>(chat, None, 1).unwrap().status;
                assert!(matches!(ready, lalia_node::ChatStatus::Ready { .. }));
                h.peers[j].model.saved.remove(&(Channel, hash));
                h.hole(local, Channel, hash);
                h.connect().await;
                h.settle_edges(&[1], &[]).await;
                h.quiet.missing = None;
                h.drain(j).await;
                h.disconnect(trace).await;
                let node = &h.peers[j].node;
                let repaired = node.record(chat, hash).unwrap().unwrap();
                assert!(repaired.damage.is_none() && repaired.origin.is_some());
                assert_eq!(stale.finish().await.unwrap(), Preview::Incomplete);
                assert!(
                    !node.rebuilt_after_read(chat),
                    "stale read started a rebuild"
                );
                let mut saved = node.observe_snapshot().unwrap();
                while let Some(page) = saved.next_page(1000).unwrap() {
                    assert!(page.store_damage.is_empty(), "obsolete damage warning");
                }
                check(node, root, &[(child, op)]);
            }
            let view = h.peers[1].node.app_view(chat);
            let earlier = Hold::at(&view, root, Step::Page(0));
            let late_view = h.peers[1].node.app_view(chat);
            let later = Hold::at(&late_view, root, Step::Open);
            let expected = h.peers[1].node.app_preview(chat, root).unwrap();
            let mut head = h.head.next();
            head.barred = Some((Channel, 2));
            h.service(head).await;
            assert_eq!(earlier.finish().await.unwrap(), expected);
            assert!(later.finish().await.is_err(), "access lost before snapshot");
            let denied = h.peers[1]
                .node
                .app_preview_observed(chat, root, |_| panic!("revoked read opened the file"));
            assert!(denied.is_err());
            check(&h.peers[0].node, root, &[(child, op)]);
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "damaged", "repair", "read");
        });
    });
}

#[test]
fn a_blind_holder_relays_app_originals_after_restart() {
    evidence::histories("app-blind", 4, |tc, trace| {
        let writer = 1 + usize::from(tc.draw(gs::booleans()));
        let reader = 3 - writer;
        let size = tc.draw(gs::integers::<usize>().max_value(1024));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = discovery::fresh(dir.path(), [START.stamp; 3]).await;
            let totals = &mut Seen::default();
            let chat = Channel.a();
            let root = h.send_app(writer, Channel, START, totals).await;
            let op = AppWrite {
                root: Some(root),
                size,
                shape: Shape::Ignorable,
                ..START
            };
            let child = h.send_app(writer, Channel, op, totals).await;
            let originals = [root, child].map(|id| {
                let n = &h.peers[writer].node;
                (id.hash, n.record(chat, id.hash).unwrap().unwrap().raw)
            });
            h.only(writer).await;
            h.settle_edges(&[writer], &[]).await;
            h.cut(writer, trace).await;
            h.restart(0, trace).await;
            h.finish(&[0]).await;
            let holder = &h.peers[0].node;
            assert!(holder.app_preview(chat, root).is_err());
            for (hash, raw) in &originals {
                let row = holder.record(chat, *hash).unwrap().unwrap();
                assert_eq!(row.status, Status::Blind);
                assert_eq!(&row.raw, raw);
                assert!(h.peers[reader].node.record(chat, *hash).unwrap().is_none());
            }

            // No contact with the author, even for the sender key.
            h.only(reader).await;
            h.settle_edges(&[reader], &[]).await;
            h.cut(reader, trace).await;
            let n = &h.peers[reader].node;
            for (hash, raw) in originals {
                let row = n.record(chat, hash).unwrap().unwrap();
                assert_eq!(row.origin.unwrap().peer, h.peers[0].node.device_id());
                assert_eq!(row.status, Status::Admitted);
                assert_eq!(row.raw, raw);
            }
            check(n, root, &[(child, op)]);
            let source = &h.peers[writer].node;
            assert_eq!(source.unconfirmed(chat).unwrap(), 2);
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "blind", "relay", "read");
        });
    });
}

#[test]
fn a_new_device_waits_for_the_private_app_key() {
    evidence::histories("app-key", 4, |tc, trace| {
        let later = START.stamp + tc.draw(gs::integers::<i64>().min_value(1).max_value(500));
        let back = tc.draw(gs::integers::<i64>().min_value(1).max_value(500));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
            let totals = &mut Seen::default();
            let chat = Group.a();
            let root = h.send_app(0, Group, START, totals).await;
            let original = h.peers[0].node.record(chat, root.hash).unwrap().unwrap();
            // Add a device to an existing member without granting it the
            // private sender key. A full walk can finish with a locked root.
            h.unconfirmed = Some((0, 0));
            h.add_peer(0, later).await;
            h.finish(&[0, 2]).await;
            h.only(2).await;
            h.await_key(2, Group).await;
            let reader = &h.peers[2].node;
            let locked = reader.record(chat, root.hash).unwrap().unwrap();
            assert_eq!(locked.status, Status::Key);
            assert_eq!(locked.raw, original.raw);
            assert_eq!(reader.app_preview(chat, root).unwrap(), Preview::Pending);
            assert_eq!(h.confirm(0, Group, 3).await, Confirmation::Saved);
            h.resume(2, Group, trace).await;
            h.settle_edges(&[2], &[]).await;
            let reader = &h.peers[2].node;
            let admitted = reader.record(chat, root.hash).unwrap().unwrap();
            assert_eq!(admitted.status, Status::Admitted);
            assert_eq!(admitted.raw, original.raw);
            check(reader, root, &[]);

            // Eligibility is checked at admission. This new device can
            // sign a time earlier than either its join or the root.
            let op = AppWrite {
                root: Some(root),
                stamp: START.stamp - back,
                ..START
            };
            let child = h.send_app(2, Group, op, totals).await;
            h.settle_edges(&[2], &[]).await;
            h.cut(2, trace).await;
            for i in [0, 2] {
                check(&h.peers[i].node, root, &[(child, op)]);
            }
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "locked", "share key", "read");
        });
    });
}

struct Late {
    root: Root,
    child: Root,
    op: AppWrite,
    post: EntryHash,
}

impl Late {
    // The hub admits both records while the third device is offline.
    async fn send(h: &mut History, room: Room, writer: usize, size: usize, t: &mut Trace) -> Self {
        let totals = &mut Seen::default();
        h.connect().await;
        h.add_peer(0, START.stamp).await;
        h.settle_edges(&[1, 2], &[]).await;
        let root = h.send_app(writer, room, START, totals).await;
        h.settle_edges(&[1, 2], &[]).await;
        h.disconnect(t).await;
        let op = AppWrite {
            root: Some(root),
            size,
            ..START
        };
        h.only(writer).await;
        let child = h.send_app(writer, room, op, totals).await;
        h.post_text(writer, room, "sealcontrol".into(), totals)
            .await;
        let (post, _, _) = h.last_post(writer, room);
        h.settle_edges(&[writer], &[]).await;
        let offline = &h.peers[3 - writer].node;
        check(offline, root, &[]);
        for hash in [child.hash, post] {
            assert!(offline.record(room.a(), hash).unwrap().is_none());
        }
        Self {
            root,
            child,
            op,
            post,
        }
    }

    fn check(&self, h: &History, reader: usize, admitted: bool) {
        let chat = self.root.audience;
        let expected = [(self.child, self.op)];
        check(&h.peers[0].node, self.root, &expected);
        let node = &h.peers[reader].node;
        let record = |hash| node.record(chat, hash).unwrap().unwrap();
        assert_eq!(record(self.root.hash).status, Status::Admitted);
        for hash in [self.child.hash, self.post] {
            let row = record(hash);
            let original = h.peers[0].node.record(chat, hash).unwrap().unwrap();
            assert_eq!(row.raw, original.raw);
            if admitted {
                assert_eq!((row.status, row.charge), (Status::Admitted, 0));
            } else {
                assert_eq!(row.status, Status::HeldSeal);
                let env = SignedEnvelope::from_bytes(&original.raw).unwrap();
                let size = lalia_proto::seal::signed_content_len(&env);
                assert_eq!(row.charge, i64::try_from(size).unwrap());
            }
        }
        check(node, self.root, &expected[..usize::from(admitted)]);
        let mut query = node
            .new_search(Words::new("sealcontrol"), Place::Texts, &[chat])
            .unwrap();
        let hits = search::all::<ChatFeature>(node, &mut query);
        assert_eq!(hits.len(), usize::from(admitted));
    }
}

#[test]
fn late_app_and_chat_wait_for_their_seal() {
    evidence::histories("app-seal", 4, |tc, trace| {
        let writer = 1 + usize::from(tc.draw(gs::booleans()));
        let reader = 3 - writer;
        let size = tc.draw(gs::integers::<usize>().max_value(1024));
        for room in [Channel, Group] {
            let dir = tempfile::tempdir().unwrap();
            worker::run(async {
                let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
                let late = Late::send(&mut h, room, writer, size, trace).await;
                h.cut(writer, trace).await;
                let signer = h.peers[writer].seed;
                h.service(h.head.next().revoke(signer)).await;
                h.finish(&[reader]).await;
                // Reopen the hub's rooms but hold its seal job until
                // the relay has finished, as in the limits histories.
                while ROOMS.iter().any(|&r| h.shares(0, r)) {
                    assert!(h.step(0).await);
                }
                h.only(reader).await;
                h.settle_edges(&[reader], &[0]).await;
                late.check(&h, reader, false);
                h.settle_edges(&[reader], &[]).await;
                late.check(&h, reader, true);
                h.cut(reader, trace).await;
                for p in &h.peers {
                    p.node.shutdown().await.unwrap();
                }
                trace.observed("N", "App", "held", "seal", "read");
            });
        }
    });
}

#[test]
fn a_group_departure_does_not_require_a_seal() {
    evidence::histories("app-departure", 4, |tc, trace| {
        let size = tc.draw(gs::integers::<usize>().max_value(1024));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
            // The other two devices are both the remaining member's.
            let late = Late::send(&mut h, Group, 1, size, trace).await;
            let chat = Group.a();
            let writer = &h.peers[1].node;
            let left = writer.leave(chat, stream::request()).await.unwrap();
            assert!(writer.app_preview(chat, late.root).is_err());
            let hub = &h.peers[0].node;
            let mut progress = Moves::new([hub]);
            while hub.record(chat, left.id).unwrap().is_none() {
                progress.changed().await;
            }
            h.only(2).await;
            h.departed(1, left.id).await;
            h.settle_edges(&[1, 2], &[]).await;
            let reader = &h.peers[2].node;
            let trust = reader.trust().unwrap();
            assert!(!trust.rights(late.root.device, chat).writes);
            assert!(!trust.needs_seal(chat, late.root.device));
            late.check(&h, 2, true);
            h.disconnect(trace).await;
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "departed", "relay", "read");
        });
    });
}

#[test]
fn a_replacement_does_not_inherit_the_first_roots_children() {
    use restore::Step::{Copy, PutBack};
    evidence::histories("app-replacement", 4, |tc, trace| {
        let i = usize::from(tc.draw(gs::booleans()));
        let j = 1 - i;
        let posts = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
            let totals = &mut Seen::default();
            let chat = Channel.a();
            h.post_text(i, Channel, "before copy".into(), totals).await;
            h.restore(Copy(i), trace, totals).await;
            let old = h.send_app(i, Channel, START, totals).await;
            h.connect().await;
            h.drain(i).await;
            h.disconnect(trace).await;
            let op = AppWrite {
                root: Some(old),
                ..START
            };
            let child = h.send_app(j, Channel, op, totals).await;
            h.restore(PutBack(i), trace, totals).await;
            // The restored device will sign with a higher sequence. Chat
            // traffic on either side cannot invalidate an App preview.
            for n in 0..posts {
                for k in [i, j] {
                    h.post_text(k, Channel, format!("after copy {n}"), totals)
                        .await;
                    check(&h.peers[j].node, old, &[(child, op)]);
                }
            }
            let changed = AppWrite { size: 1, ..START };
            let new = h.replace_app(i, old, changed, totals).await;
            check_root(&h.peers[i].node, new, changed, &[]);
            check(&h.peers[j].node, old, &[(child, op)]);
            h.features.held.take().unwrap().release.cancel();
            h.drain(i).await;
            h.disconnect(trace).await;
            for p in &h.peers {
                assert_eq!(p.node.app_preview(chat, old).unwrap(), Preview::Pending);
                check_root(&p.node, new, changed, &[]);
                for hash in [old.hash, new.hash, child.hash] {
                    assert!(p.node.record(chat, hash).unwrap().is_some());
                }
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "old root", "late original", "displaced");
        });
    });
}

#[test]
fn a_replaced_child_moves_between_roots() {
    use restore::Step::{Copy, PutBack};
    evidence::histories("app-move", 4, |tc, trace| {
        let i = usize::from(tc.draw(gs::booleans()));
        let j = 1 - i;
        let size = tc.draw(gs::integers::<usize>().max_value(1024));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
            let totals = &mut Seen::default();
            let from = h.send_app(i, Channel, START, totals).await;
            let to = h.send_app(j, Channel, START, totals).await;
            h.connect().await;
            h.drain(i).await;
            h.disconnect(trace).await;
            h.restore(Copy(i), trace, totals).await;
            let first = AppWrite {
                root: Some(from),
                size: 1025,
                ..START
            };
            let old = h.send_app(i, Channel, first, totals).await;
            h.connect().await;
            h.drain(i).await;
            h.disconnect(trace).await;
            h.restore(PutBack(i), trace, totals).await;
            // Advance the writer's sequence past the old version.
            h.post_text(i, Channel, "after copy".into(), totals).await;
            let moved = AppWrite {
                root: Some(to),
                size,
                ..START
            };
            let new = h.replace_app(i, old, moved, totals).await;
            check(&h.peers[i].node, from, &[]);
            check(&h.peers[i].node, to, &[(new, moved)]);
            check(&h.peers[j].node, from, &[(old, first)]);
            check(&h.peers[j].node, to, &[]);
            let view = h.peers[j].node.app_view(Channel.a());
            let held = Hold::at(&view, from, Step::Page(0));
            let expected = h.peers[j].node.app_preview(Channel.a(), from).unwrap();
            h.features.held.take().unwrap().release.cancel();
            h.drain(j).await;
            h.disconnect(trace).await;
            assert_eq!(held.finish().await.unwrap(), expected, "mixed snapshots");
            check(&h.peers[j].node, to, &[(new, moved)]);
            h.restart(j, trace).await;
            h.finish(&[i, j]).await;
            for p in &h.peers {
                check(&p.node, from, &[]);
                check(&p.node, to, &[(new, moved)]);
                for hash in [old.hash, new.hash] {
                    assert!(p.node.record(Channel.a(), hash).unwrap().is_some());
                }
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "oversized child", "replace", "moved");
        });
    });
}

#[test]
fn a_preview_rechecks_one_unmarked_original_at_a_time() {
    evidence::histories("app-three-damaged", 2, |tc, trace| {
        let i = usize::from(tc.draw(gs::booleans()));
        let j = 1 - i;
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
            let totals = &mut Seen::default();
            let chat = Channel.a();
            let root = h.send_app(i, Channel, START, totals).await;
            let op = AppWrite {
                root: Some(root),
                stamp: START.stamp - 2,
                ..START
            };
            let a = h.send_app(i, Channel, op, totals).await;
            let b = h.send_app(i, Channel, op, totals).await;
            // Keep the third failure past the first page regardless of ties.
            let between = AppWrite {
                stamp: START.stamp - 1,
                ..START
            };
            for _ in 0..32 {
                h.send_app(i, Channel, between, totals).await;
            }
            let later = AppWrite {
                stamp: START.stamp,
                ..op
            };
            let c = h.send_app(i, Channel, later, totals).await;
            h.connect().await;
            h.drain(i).await;
            h.disconnect(trace).await;
            h.peers[j].node.shutdown().await.unwrap();
            let path = h.peers[j].core.path.as_deref().unwrap();
            for child in [a, b, c] {
                let fault = DiskCorruption::CorruptSyncRecord {
                    audience_id: chat,
                    id: child.hash,
                    bytes: vec![0xff],
                };
                assert_eq!(apply_disk_corruption(path, fault).unwrap(), 1);
            }
            h.reopen(j, None).await;
            // The writer finds the same damage but cannot commit the
            // withdrawal. Without any new traffic, the timer must wake
            // the reader before its next attempt.
            h.files_done().await;
            let peer = &h.peers[j];
            let node = &peer.node;
            let failures = peer.failures();
            peer.fail(0, 1);
            let refused = node.app_preview(chat, root).unwrap_err();
            assert!(matches!(
                refused.downcast_ref::<lalia_node::WindowReadError>(),
                Some(lalia_node::WindowReadError::Store(_))
            ));
            assert_eq!(peer.failures(), failures + 1);
            h.preview_retry(peer).await;
            for n in 0..=3 {
                let damaged = |child: &Root| {
                    node.record(chat, child.hash)
                        .unwrap()
                        .unwrap()
                        .damage
                        .is_some()
                };
                let count = [a, b, c].into_iter().filter(damaged).count();
                assert_eq!(count, n, "withdrawals");
                if n < 3 {
                    assert!(node.app_preview(chat, root).is_err());
                }
            }
            assert_eq!(node.app_preview(chat, root).unwrap(), Preview::Incomplete);
            // In the other copy one link is missing and another names
            // an intact record for the wrong event. Neither can be
            // withdrawn. Look past both for a repairable item.
            h.peers[i].node.shutdown().await.unwrap();
            let path = h.peers[i].core.path.as_deref().unwrap();
            let missing = DiskCorruption::DeleteSyncWinner {
                audience_id: chat,
                device: a.device,
                event_id: a.event,
                id: a.hash,
            };
            assert_eq!(apply_disk_corruption(path, missing).unwrap(), 1);
            let wrong = DiskCorruption::MisdirectSyncWinner {
                audience_id: chat,
                id: b.hash,
                other: a.hash,
            };
            assert_eq!(apply_disk_corruption(path, wrong).unwrap(), 1);
            let broken = DiskCorruption::CorruptSyncRecord {
                audience_id: chat,
                id: c.hash,
                bytes: vec![0xff],
            };
            h.reopen(i, Some(broken)).await;
            let node = &h.peers[i].node;
            assert!(node.app_preview(chat, root).is_err());
            let last = node.record(chat, c.hash).unwrap().unwrap();
            assert!(
                last.damage.is_some(),
                "missing winner hid a broken original"
            );
            assert!(!node.rebuilt_after_read(chat));
            // Only now should we spend the one rebuild on the links.
            assert!(node.app_preview(chat, root).is_err());
            assert!(node.rebuilt_after_read(chat));
            while node.turn().await.unwrap().is_some() {}
            let ready = node.window::<ChatFeature>(chat, None, 1).unwrap().status;
            assert!(matches!(ready, lalia_node::ChatStatus::Ready { .. }));
            assert_eq!(node.app_preview(chat, root).unwrap(), Preview::Incomplete);
            for intact in [a, b] {
                let record = node.record(chat, intact.hash).unwrap().unwrap();
                assert!(record.damage.is_none());
            }
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "three damaged", "read thrice", "all marked");
        });
    });
}

#[test]
fn only_the_latest_question_in_a_view_is_answered() {
    evidence::histories("app-supersede", 2, |tc, trace| {
        let i = usize::from(tc.draw(gs::booleans()));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
            let totals = &mut Seen::default();
            let first = h.send_app(i, Channel, START, totals).await;
            for _ in 0..64 {
                h.send_app(i, Channel, START, totals).await;
            }
            let last = h.send_app(i, Channel, START, totals).await;
            // Observe the locks with the other drivers idle and no Links.
            h.files_done().await;
            h.quiet().await;
            let node = &h.peers[i].node;
            let view = Arc::new(node.app_view(Channel.a()));
            let expected = node.app_preview(Channel.a(), last).unwrap();
            let mut publishing = Hold::at(&view, last, Step::Closed);
            let woke = listen(node, &view, &mut publishing.answer);
            publishing.release.send(()).unwrap();
            let (writer, queue) = woke.recv().unwrap();
            assert!(!writer, "published under writer");
            assert!(!queue, "published under queue");
            assert_eq!(publishing.answer.try_recv().unwrap().unwrap(), expected);
            for at in [Step::Root, Step::Page(0), Step::Page(1)] {
                let mut held = Hold::at(&view, first, at);
                let mut waiting = view.ask(first);
                assert!(matches!(
                    held.answer.try_recv(),
                    Err(tokio::sync::oneshot::error::TryRecvError::Closed)
                ));
                let woke = listen(node, &view, &mut waiting);
                let latest = view.ask(last);
                let (writer, queue) = woke.try_recv().unwrap();
                assert!(!writer, "cancelled under writer");
                assert!(!queue, "cancelled under queue");
                assert!(matches!(
                    waiting.try_recv(),
                    Err(tokio::sync::oneshot::error::TryRecvError::Closed)
                ));
                held.release.send(()).unwrap();
                assert_eq!(held.steps.into_iter().collect::<Vec<_>>(), [Step::Closed]);
                let result = latest.await.unwrap();
                assert!(result.is_ok(), "new question lost to an earlier read");
                assert_eq!(result.unwrap(), expected);
            }
            let mut held = Hold::at(&view, first, Step::Closed);
            let latest = view.ask(last);
            assert!(matches!(
                held.answer.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed)
            ));
            held.release.send(()).unwrap();
            assert_eq!(latest.await.unwrap().unwrap(), expected);
            let held = Hold::at(&view, first, Step::Root);
            drop(held.answer);
            held.release.send(()).unwrap();
            assert_eq!(held.steps.into_iter().collect::<Vec<_>>(), [Step::Closed]);
            let held = Hold::at(&view, first, Step::Page(0));
            drop(view);
            held.release.send(()).unwrap();
            assert!(held.answer.await.is_err());
            assert_eq!(held.steps.into_iter().collect::<Vec<_>>(), [Step::Closed]);
            let view = node.app_view(Channel.a());
            let held = Hold::at(&view, last, Step::Closed);
            let reading = node.app_view(Channel.a());
            let page = Hold::at(&reading, last, Step::Page(1));
            let (opened, starts) = mpsc::channel();
            let waiting = reading.ask_observed(first, move |step| {
                opened.send(step).unwrap();
            });
            // Even a wrong-chat request must be cancelled before validation.
            let other = node.app_view(Channel.a());
            let busy = Hold::at(&other, last, Step::Root);
            let wrong = Root {
                audience: Bridged.a(),
                ..first
            };
            let invalid = other.ask(wrong);
            let alone = node.app_view(Channel.a());
            let active = Hold::at(&alone, first, Step::Page(0));
            node.stop().await.unwrap();
            let mut after = view.ask(first);
            assert!(matches!(
                after.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed)
            ));
            // One worker has closed its file and three hold transactions.
            // Neither waiting question may open another connection.
            let mut closing = std::pin::pin!(node.shutdown());
            tokio::select! {
                biased;
                _ = &mut closing => panic!("shutdown passed active views"),
                count = node.closing_readers() => assert_eq!(count, 4, "active views"),
            }
            held.release.send(()).unwrap();
            assert!(held.answer.await.is_err(), "answer after stop");
            page.release.send(()).unwrap();
            assert!(page.answer.await.is_err());
            assert!(waiting.await.is_err());
            assert_eq!(starts.into_iter().next(), None, "waiting view ran");
            assert_eq!(page.steps.into_iter().collect::<Vec<_>>(), [Step::Closed]);
            busy.release.send(()).unwrap();
            assert!(busy.answer.await.is_err());
            assert!(invalid.await.is_err(), "validated a question after stop");
            active.release.send(()).unwrap();
            assert!(active.answer.await.is_err());
            assert_eq!(active.steps.into_iter().collect::<Vec<_>>(), [Step::Closed]);
            closing.await.unwrap();
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "queued", "supersede", "latest only");
        });
    });
}

#[test]
fn app_preview_limits() {
    evidence::histories("app-preview", 3, |tc, trace| {
        let back = tc.draw(gs::integers::<i64>().min_value(1).max_value(500));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
            let totals = &mut Seen::default();
            let root = h.send_app(0, Channel, START, totals).await;
            let mut expected = Vec::new();
            for n in 1..=256 {
                let op = AppWrite {
                    root: Some(root),
                    stamp: START.stamp - if n == 256 { back } else { 0 },
                    size: if n == 255 { 1025 } else { 1024 },
                    ..START
                };
                let id = h.send_app(0, Channel, op, totals).await;
                expected.push((id, op));
                if n >= 254 {
                    check(&h.peers[0].node, root, &expected);
                }
            }
            // Fill the remaining pages with unrelated roots. Even the
            // last unexamined row could hold a matching child.
            let large = AppWrite {
                size: 1025,
                ..START
            };
            let other = h.send_app(0, Channel, large, totals).await;
            check_root(&h.peers[0].node, other, large, &[]);
            for _ in 259..=512 {
                h.send_app(0, Channel, START, totals).await;
            }
            check(&h.peers[0].node, root, &expected);
            h.send_app(0, Channel, START, totals).await;
            let due = h.peers[0].node.retry_due();
            assert_eq!(due, None);
            let answer = h.peers[0].node.app_preview(Channel.a(), root).unwrap();
            assert_eq!(answer, Preview::Incomplete, "App page budget");
            assert_eq!(h.peers[0].node.retry_due(), due, "budget scheduled a retry");
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "full", "backdated child", "overflow");
        });
    });
}
