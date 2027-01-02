//! A later writer sends ordinary signed entries. The expected references
//! come from the records at signing, before either reader opens a window.
use super::*;
use features::{AppBody, AppWrite, Shape};
use lalia_node::search::{Place, Words};
use lalia_node::sync::app_reader::{
    Applied, Chunk, Operation, Preview, ReadLane, Selection, Update, View, observe::Step,
};
use lalia_node::sync::app_writer::AppAction;
use lalia_node::sync::readers::ReaderKind;
use lalia_node::{AppFeature, FeatureLabel, WindowRow};
use lalia_proto::app::Root;
use std::sync::mpsc;

type Reply<T = Preview> = tokio::sync::oneshot::Receiver<anyhow::Result<T>>;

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
pub(super) struct Hold<T = Preview> {
    release: mpsc::Sender<()>,
    steps: mpsc::Receiver<Step>,
    answer: Reply<T>,
}

impl Hold {
    pub(super) fn at(view: &View, root: Root, at: Step) -> Self {
        Self::pause(at, |visit| view.ask_observed(root, visit))
    }
}

impl Hold<Chunk> {
    fn open(view: &View<Chunk>, at: Step) -> Self {
        Self::pause(at, |visit| {
            view.records_observed(
                view.revision().unwrap(),
                package(),
                1,
                Selection::All,
                None,
                visit,
            )
        })
    }
}

impl<T> Hold<T> {
    fn pause(at: Step, ask: impl FnOnce(Box<dyn Fn(Step) + Send>) -> Reply<T>) -> Self {
        let (release, wait) = mpsc::channel();
        let (visit, steps) = mpsc::channel();
        let answer = ask(Box::new(move |step| {
            if visit.send(step).is_ok() && step == at {
                wait.recv().ok();
            }
        }));
        while steps.recv().unwrap() != at {}
        Self {
            release,
            steps,
            answer,
        }
    }

    async fn finish(self) -> anyhow::Result<T> {
        self.release.send(()).unwrap();
        self.answer.await.unwrap()
    }
}

impl History {
    pub(super) async fn click_app(&mut self, mut pick: Pick, totals: &mut Seen) {
        let i = pick.next(self.peers.len());
        let room = CHANNELS[pick.next(CHANNELS.len())];
        let p = &self.peers[i];
        if !p.model.writes(room, p.seed) || p.model.head.kind(p.seed).member().is_none() {
            return;
        }
        first::target(i, format_args!("App click"));
        if let Some((hash, written, _)) = self.send(i, room, None, Ask::Click(pick), totals).await {
            self.features.signed_app(written.fact.id, hash);
        }
    }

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
            .send(i, room, Some(event), Ask::App(&op), totals)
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
    async fn replace_app(
        &mut self,
        i: usize,
        old: Root,
        ask: Ask<'_>,
        totals: &mut Seen,
    ) -> (Root, CancellationToken) {
        let chat = Channel.a();
        assert_eq!((old.audience, old.device), (chat, id(self.peers[i].seed)));
        self.hold = true;
        self.connect().await;
        // An ordinary Chat command would otherwise release the Link as
        // soon as it commits, before we can inspect the other reader.
        let release = self.features.held.take().unwrap().release;
        let pending = self.peers[i].node.app_preview(chat, old).unwrap();
        assert_eq!(pending, Preview::Pending);
        let message = self.peers[i].message(old.event);
        self.features.sends_again(Some((chat, message)));
        let sent = self
            .send(i, Channel, Some(old.event), ask, totals)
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
        (new, release)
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
    body: None,
    // A complete UTF-8 word catches accidental indexing of text bodies.
    size: b"appsecretword".len(),
    shape: Shape::Plain,
};

fn package() -> Vec<u8> {
    [[7; 32].as_slice(), b"a-1"].concat()
}

fn original() -> AppAction {
    AppAction::Record {
        root: None,
        kind: 0,
        data: vec![],
        links: vec![],
    }
}

fn ids(ops: &[Operation]) -> Vec<Root> {
    ops.iter().map(|op| op.id).collect()
}

fn ready(chunk: Chunk) -> Arc<Applied> {
    let Ok(Update::Ready(page)) = chunk.result else {
        panic!("expected a complete records page");
    };
    page
}

async fn records(
    view: &View<Chunk>,
    selection: Selection,
    previous: Option<Arc<Applied>>,
) -> Chunk {
    view.records(view.revision().unwrap(), package(), 1, selection, previous)
        .await
        .unwrap()
        .unwrap()
}

/// Keep the published inputs across arrivals. A fresh view walks the
/// signed history from the beginning at each comparison.
struct Following {
    live: View<Chunk>,
    cold: View<Chunk>,
    previous: Option<Arc<Applied>>,
    kept: Vec<Operation>,
}

async fn collect(view: &View<Chunk>, mut chunk: Chunk, kept: &mut Vec<Operation>) -> Update {
    if chunk.reset {
        kept.clear();
    }
    loop {
        kept.extend(chunk.changes);
        match chunk.result {
            Ok(update) => {
                if matches!(update, Update::Ready(_)) {
                    kept.sort_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event));
                } else {
                    kept.clear();
                }
                return update;
            }
            Err(next) => chunk = view.resume(next).await.unwrap().unwrap(),
        }
        assert!(!chunk.reset);
    }
}

impl Following {
    fn new(node: &Arc<Node>) -> Self {
        Self::in_chat(node, Channel.a())
    }

    fn in_chat(node: &Arc<Node>, chat: AudienceId) -> Self {
        Self {
            live: node.app_chunks(chat),
            cold: node.app_chunks(chat),
            previous: None,
            kept: vec![],
        }
    }

    async fn read(&mut self, want: Selection) -> (Chunk, Vec<Step>) {
        let revision = self.live.revision().unwrap();
        let (send, steps) = mpsc::channel();
        let chunk = self
            .live
            .records_observed(
                revision,
                package(),
                1,
                want,
                self.previous.take(),
                move |step| {
                    send.send(step).unwrap();
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(revision, self.live.revision().unwrap());
        (chunk, steps.into_iter().collect())
    }

    // Check each individual arrival in the long history without walking
    // hundreds of old pages again between every pair of writes.
    async fn arrival(&mut self, id: Root, op: AppWrite) {
        let (mut chunk, steps) = self.read(Selection::All).await;
        assert!(steps.contains(&Step::Arrivals(1, 1)));
        assert!(!chunk.reset);
        assert_eq!(ids(&chunk.changes), [id]);
        assert_eq!(chunk.changes[0].item, op.shown(id.device));
        assert_eq!(ids(&chunk.targets), op.root.as_slice());
        self.kept.append(&mut chunk.changes);
        self.previous = Some(ready(chunk));
    }

    async fn compare(&mut self, want: Selection) -> Vec<Step> {
        let revision = self.live.revision().unwrap();
        let (chunk, steps) = self.read(want).await;
        let update = collect(&self.live, chunk, &mut self.kept).await;
        let mut expected = vec![];
        let cold = records(&self.cold, want, None).await;
        assert!(cold.reset);
        let reference = collect(&self.cold, cold, &mut expected).await;
        self.previous = match update {
            Update::Ready(page) => {
                let Update::Ready(fresh) = reference else {
                    panic!("only the incremental read was ready");
                };
                assert_eq!(page.missing(), fresh.missing());
                Some(page)
            }
            Update::Missing => {
                assert!(matches!(want, Selection::Linked(_)));
                assert!(matches!(reference, Update::Missing));
                None
            }
            Update::Preparing => {
                assert!(matches!(reference, Update::Preparing));
                None
            }
            Update::Incomplete => panic!("incomplete records history"),
        };
        assert_eq!(self.kept, expected);
        assert_eq!(revision, self.live.revision().unwrap());
        steps
    }

    async fn check(&mut self, root: Root) -> Vec<Step> {
        self.compare(Selection::Linked(root)).await
    }

    fn hold(&self, want: Selection, at: Step) -> Hold<Chunk> {
        Hold::pause(at, |visit| {
            self.live.records_observed(
                self.live.revision().unwrap(),
                package(),
                1,
                want,
                self.previous.clone(),
                visit,
            )
        })
    }
}

fn fixed_writer(test: impl Future<Output = ()>) {
    evidence::fixed(|| worker::run(test));
}

fn count_history(node: &Arc<Node>) -> u64 {
    node.watch_access()
        .unwrap()
        .extension_ready(Channel.a(), true)
        .unwrap()
        .unwrap()
        .0
}

// Pause after the read transaction closes, before publication. The
// writer must be able to advance while this answer is outstanding.
fn counting(
    grant: &Arc<lalia_node::sync::app_writer::Grant>,
) -> impl FnOnce() -> anyhow::Result<()> + use<> {
    let grant = grant.clone();
    let (closed, ready) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let task = std::thread::spawn(move || {
        grant.recount_observed(|| {
            closed.send(()).unwrap();
            wait.recv().ok();
        })
    });
    ready.recv().unwrap();
    move || {
        resume.send(()).unwrap();
        task.join().unwrap()
    }
}

#[test]
fn record_cleanup_spends_one_batch_per_press_even_across_reinstall_and_disk_errors() {
    use lalia_node::sync::app_writer::{AppRefuse, Limits};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let h = History::new(dir.path(), [START.stamp; 2], false).await;
        let node = &h.peers[0].node;
        let chat = Channel.a();
        let install = |bytes| {
            node.watch_access()
                .unwrap()
                .grant_limited(chat, package(), 1, Limits { bytes })
                .unwrap()
        };
        let grant = install(1_000_000);
        node.acknowledge_readers(chat, ReaderKind::Records)
            .await
            .unwrap();
        let (_, root) = grant
            .click_at(grant.reading().unwrap(), "new".into(), original())
            .await
            .unwrap();
        let root = root.unwrap();
        let edit = |i| AppAction::Record {
            root: Some(root),
            kind: 1,
            data: vec![i; 900],
            links: vec![],
        };
        for i in 0..25 {
            assert!(matches!(
                grant.click(format!("edit-{i}"), edit(i)).await.unwrap(),
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ));
        }
        let used = grant.used_bytes();
        grant.revoke().unwrap();
        let mut pane = Following::new(node);
        let present = |id: Root| node.record(chat, id.hash).unwrap().is_some();
        let grant = install(used + used / 4);
        pane.compare(Selection::All).await;
        let offers: Vec<_> = pane
            .kept
            .iter()
            .filter(|op| op.item.root == Some(root))
            .map(|op| op.id)
            .collect();
        assert_eq!(offers.len(), 25);
        assert_eq!(grant.used_bytes(), used);
        assert!(offers.iter().copied().all(present));
        let page = pane.previous.clone().unwrap();
        let (saved, _) = grant
            .save_visible(
                grant.reading().unwrap(),
                "press".into(),
                edit(25),
                &page,
                Some(&offers),
            )
            .await
            .unwrap();
        assert!(saved.cleaned);
        assert!(matches!(
            saved.outcome,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        let after = grant.used_bytes();
        assert!(after < used);
        assert_eq!(node.app_space(chat, &package(), false).unwrap().0, after);
        assert!(offers[..8].iter().all(|&id| !present(id)));
        assert!(offers[8..].iter().copied().all(present));
        grant.revoke().unwrap();

        // A receipt takes precedence over both a stale page and a full grant.
        let grant = install(1);
        let reading = grant.reading().unwrap();
        let (replay, _) = grant
            .save_visible(reading, "press".into(), edit(25), &page, Some(&offers))
            .await
            .unwrap();
        assert!(matches!(
            replay.outcome,
            CommandOutcome::Done { replayed: true, .. }
        ));
        assert!(!replay.cleaned);
        let (stale, _) = grant
            .save_visible(reading, "stale".into(), edit(26), &page, Some(&offers[8..]))
            .await
            .unwrap();
        assert!(!stale.cleaned);
        assert_eq!(
            stale.outcome,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
        );
        pane.compare(Selection::All).await;
        assert_eq!(pane.kept.len(), 19);
        let page = pane.previous.as_ref().unwrap();
        let full = CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full));
        let (plain, _) = grant
            .save_visible(reading, "plain".into(), edit(26), page, None)
            .await
            .unwrap();
        assert!(!plain.cleaned);
        assert_eq!(plain.outcome, full);
        assert_eq!(grant.used_bytes(), after);
        let (partial, _) = grant
            .save_visible(reading, "more".into(), edit(26), page, Some(&offers[8..]))
            .await
            .unwrap();
        assert!(partial.cleaned);
        assert_eq!(partial.outcome, full);
        assert!(offers[8..16].iter().all(|&id| !present(id)));
        assert!(offers[16..].iter().copied().all(present));
        let before = grant.used_bytes();
        assert!(before < after);
        assert_eq!(node.app_space(chat, &package(), false).unwrap().0, before);
        grant.revoke().unwrap();

        // A refusal on the first commit stops the press. A refusal on the
        // second leaves the separately committed cleanup intact.
        let grant = install(before + before / 4);
        for index in [0, 1] {
            pane.compare(Selection::All).await;
            let commits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            node.set_store_fault(lalia_node::StoreFault::CommitHook {
                fail_at: Some(index),
                counter: commits.clone(),
            });
            let (failed, _) = grant
                .save_visible(
                    grant.reading().unwrap(),
                    format!("disk{index}"),
                    edit(26),
                    pane.previous.as_ref().unwrap(),
                    Some(&offers[16..]),
                )
                .await
                .unwrap();
            node.set_store_fault(lalia_node::StoreFault::None);
            assert_eq!(commits.load(std::sync::atomic::Ordering::SeqCst), index + 1);
            assert_eq!(failed.cleaned, index == 1);
            assert!(matches!(
                failed.outcome,
                CommandOutcome::Refused(CommandRefusal::StoreError(_))
            ));
            if index == 0 {
                assert_eq!(grant.used_bytes(), before);
                assert!(offers[16..].iter().copied().all(present));
            }
        }
        assert!(offers[16..24].iter().all(|&id| !present(id)));
        assert!(present(offers[24]) && present(root));
        assert!(grant.used_bytes() < before);
        assert_eq!(
            grant.used_bytes(),
            node.app_space(chat, &package(), false).unwrap().0
        );
        pane.compare(Selection::All).await;
        assert_eq!(pane.kept.len(), 3);
        grant.revoke().unwrap();
        for peer in h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

use lalia_node::sync::app_reader::dated::{Change, Month, Page, Range};
use lalia_node::sync::app_reader::fold::{Fold, Key, Record, Reduction};
use lalia_proto::app::dated::{self, CREATE, EDIT, Entry, FORMAT, Interval, REMOVE};

fn dates_package() -> Vec<u8> {
    [[8; 32].as_slice(), b"dates"].concat()
}

fn range(first: i64, next: i64) -> Range {
    Range {
        days: Interval {
            all_day: true,
            start: first,
            end: next,
        },
        instants: Interval {
            all_day: false,
            start: first * 86_400_000,
            end: next * 86_400_000,
        },
        years: Interval {
            all_day: false,
            start: -719_162 * 86_400_000,
            end: 2_932_897 * 86_400_000,
        },
    }
}

// Stand in for kit/calendar. The fold supplies the exact original first,
// then its changes in signed order, and checks the returned interval.
fn reduce_dates(records: &[Record]) -> Reduction {
    let mut result = Reduction::default();
    if records[0].kind != CREATE {
        return result;
    }
    if let Some(i) = records
        .iter()
        .rposition(|op| op.kind == REMOVE && op.data.is_empty())
    {
        result.keep = vec![(0, false, None), (i, false, None)];
        return result;
    }
    for (i, op) in records.iter().enumerate().rev() {
        if i != 0 && op.kind != EDIT {
            continue;
        }
        let Some(span) = dated::bounds(&op.data) else {
            continue;
        };
        if i != 0 {
            result.keep.push((0, true, None));
        }
        let key = Key::Interval(span.start, span.end);
        result.keep.push((i, true, Some(key)));
        break;
    }
    result
}

struct Dates {
    view: View<Chunk>,
    package: Vec<u8>,
    previous: Option<Arc<Applied>>,
    fold: Fold,
}

impl Dates {
    fn new(node: &Arc<Node>, package: Vec<u8>) -> Self {
        Self {
            view: node.app_chunks(Channel.a()),
            package,
            previous: None,
            fold: Self::empty(),
        }
    }

    fn empty() -> Fold {
        Fold::new([CREATE, EDIT, REMOVE].into(), false, true)
    }

    fn read(&self, visit: impl Fn(Step) + Send + 'static) -> Reply<Chunk> {
        self.view.records_observed(
            self.view.revision().unwrap(),
            self.package.clone(),
            FORMAT,
            Selection::All,
            self.previous.clone(),
            visit,
        )
    }

    async fn observed(&mut self, first: i64, next: i64) -> (Month, Vec<Step>) {
        let (send, steps) = mpsc::channel();
        let mut chunk = self
            .read(move |step| send.send(step).unwrap())
            .await
            .unwrap()
            .unwrap();
        if chunk.reset {
            self.fold = Self::empty();
        }
        let mut changed = chunk.reset;
        let applied = loop {
            changed |= !chunk.changes.is_empty();
            self.fold
                .extend(chunk.changes, chunk.targets, |records| {
                    std::future::ready(Ok(reduce_dates(records)))
                })
                .await
                .unwrap();
            match chunk.result {
                Ok(Update::Ready(applied)) => break applied,
                Ok(_) => panic!("expected a complete dated history"),
                Err(more) => chunk = self.view.resume(more).await.unwrap().unwrap(),
            }
            assert!(!chunk.reset);
        };
        if changed {
            self.fold.finish().unwrap();
        }
        let Page::Ready(month) = self.fold.month(&applied, range(first, next)).unwrap() else {
            panic!("expected a complete dated page")
        };
        self.previous = Some(applied);
        (month, steps.into_iter().collect())
    }

    async fn show(&mut self, first: i64, next: i64) -> Month {
        self.observed(first, next).await.0
    }
}

#[test]
fn dated_edits_wait_for_the_exact_create_and_win_in_signed_order() {
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let tea = AppWrite {
            body: Some(AppBody::Dated(CREATE, b"\x84\xf5\x00\x01\x81\x63Tea")),
            ..START
        };
        let create = h.send_app(0, Channel, tea, totals).await;
        let edit = AppWrite {
            root: Some(create),
            stamp: START.stamp - 1,
            body: Some(AppBody::Dated(EDIT, b"\x84\xf5\x01\x02\x81\x63Tea")),
            ..START
        };
        let winner = h.send_app(1, Channel, edit, totals).await;
        // Both edits predate the Create. The second edit is older still.
        let earlier = AppWrite {
            stamp: edit.stamp - 1,
            body: Some(AppBody::Dated(EDIT, b"\x84\xf5\x00\x01\x81\x63Tea")),
            ..edit
        };
        h.send_app(1, Channel, earlier, totals).await;
        // Matching device and event alone cannot authorize a Remove.
        let wrong = AppWrite {
            root: Some(Root {
                hash: winner.hash,
                ..create
            }),
            body: Some(AppBody::Dated(REMOVE, &[])),
            ..START
        };
        h.send_app(1, Channel, wrong, totals).await;
        let mut local = Dates::new(&h.peers[0].node, dates_package());
        let mut remote = Dates::new(&h.peers[1].node, dates_package());
        assert_eq!(local.show(0, 2).await.events()[0].revision, create);
        assert!(remote.show(0, 2).await.events().is_empty());
        h.connect().await;
        stream::settle(&h, |_| true).await;
        for (peer, live) in h.peers.iter().zip([&mut local, &mut remote]) {
            let mut cold = Dates::new(&peer.node, dates_package());
            for view in [live, &mut cold] {
                assert!(view.show(0, 1).await.events().is_empty());
                let day = view.show(1, 2).await;
                let [event] = day.events() else {
                    panic!("expected one edited event")
                };
                assert_eq!((event.create, event.revision), (create, winner));
            }
        }
        for peer in h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn dated_damage_leaves_the_other_events_editable_on_both_peers() {
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let chat = Channel.a();
        let write = |root, kind, body: &'static [u8]| AppWrite {
            root,
            body: Some(AppBody::Dated(kind, body)),
            ..START
        };
        let tea = write(None, CREATE, b"\x84\xf5\x00\x01\x81\x63Tea");
        let damaged = h
            .send_app(0, Channel, write(None, CREATE, &[0xff]), totals)
            .await;
        let fallback = h.send_app(0, Channel, tea, totals).await;
        let good = h.send_app(0, Channel, tea, totals).await;
        h.send_app(0, Channel, write(Some(fallback), EDIT, &[0xff]), totals)
            .await;
        h.send_app(0, Channel, write(Some(good), 77, &[0xff]), totals)
            .await;
        h.connect().await;
        stream::settle(&h, |_| true).await;
        h.disconnect(&mut Trace::default()).await;
        let author = h.peers[0].node.clone();
        let friend = h.peers[1].node.clone();
        let mut local = Dates::new(&author, dates_package());
        let mut remote = Dates::new(&friend, dates_package());
        for view in [&mut local, &mut remote] {
            let month = view.show(0, 31).await;
            assert_eq!(month.events().len(), 2);
            for event in month.events() {
                assert_eq!(event.create, event.revision);
                assert_eq!(event.create, if event.damaged { fallback } else { good });
                assert_eq!(month.unreadable(), [(damaged, event.author)]);
            }
        }
        let grant = friend
            .watch_access()
            .unwrap()
            .grant_app(chat, dates_package(), FORMAT)
            .unwrap();
        let reading = grant.reading().unwrap();
        let edit = |create| Change::Save {
            create: Some(create),
            interval: range(1, 2).days,
            fields: &["Coffee"],
        };
        let before = remote.show(0, 31).await;
        assert!(
            grant
                .save_dated(reading, "bad".into(), &before, edit(damaged))
                .await
                .is_err()
        );
        assert!(matches!(
            grant
                .save_dated(reading, "edit".into(), &before, edit(good))
                .await
                .unwrap()
                .0,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        let after = remote.show(0, 31).await;
        let removed = grant
            .save_dated(reading, "remove".into(), &after, Change::Remove(damaged))
            .await
            .unwrap()
            .0;
        assert!(
            matches!(
                removed,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ),
            "{removed:?}"
        );
        let latest = remote.show(0, 31).await;
        assert!(
            grant
                .save_dated(reading, "again".into(), &latest, Change::Remove(damaged))
                .await
                .is_err()
        );
        h.connect().await;
        stream::settle(&h, |_| true).await;
        for (node, view) in [(&author, &mut local), (&friend, &mut remote)] {
            let mut cold = Dates::new(node, dates_package());
            for calendar in [view, &mut cold] {
                let month = calendar.show(0, 31).await;
                assert!(month.unreadable().is_empty());
                assert_eq!(month.events().len(), 2);
                for event in month.events() {
                    let expected = if event.create == good {
                        "Coffee"
                    } else {
                        "Tea"
                    };
                    assert_eq!(Entry::read(&event.body, 1).unwrap().fields, [expected]);
                }
            }
        }
        grant.revoke().unwrap();
        author.shutdown().await.unwrap();
        friend.shutdown().await.unwrap();
    });
}

#[test]
fn dated_edits_keep_newer_fields_and_removal_survives_an_offline_edit() {
    use lalia_node::sync::app_writer::AppRefuse;

    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let chat = Channel.a();
        let author = h.peers[0].node.clone();
        let friend = h.peers[1].node.clone();
        let grant = |node: &Arc<Node>| {
            node.watch_access()
                .unwrap()
                .grant_app(chat, dates_package(), FORMAT)
                .unwrap()
        };
        let owner = grant(&author);
        let reading = owner.reading().unwrap();
        let mut view = Dates::new(&author, dates_package());
        let (january, cold) = view.observed(0, 31).await;
        assert!(january.events().is_empty());
        assert!(cold.contains(&Step::Page(0)));
        let interval = Interval {
            all_day: true,
            start: -2,
            end: 32,
        };
        let add = || Change::Save {
            create: None,
            interval,
            fields: &["Picnic", "Park", "North gate"],
        };
        author
            .acknowledge_readers(chat, ReaderKind::Records)
            .await
            .unwrap();
        assert_eq!(
            owner
                .save_dated(reading, "one".into(), &january, add())
                .await
                .unwrap()
                .0,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Readers))
        );
        assert_eq!(owner.used_bytes(), 0);
        author
            .acknowledge_readers(chat, ReaderKind::Dated)
            .await
            .unwrap();
        // The other package has the same channel, revision and empty month.
        let mut unrelated = Dates::new(&author, [[9; 32].as_slice(), b"dates"].concat());
        let wrong = unrelated.show(0, 31).await;
        assert_eq!(
            owner
                .save_dated(reading, "wrong".into(), &wrong, add())
                .await
                .unwrap()
                .0,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
        );
        assert_eq!(owner.used_bytes(), 0);
        let (_, root) = owner
            .save_dated(reading, "one".into(), &january, add())
            .await
            .unwrap();
        let root = root.unwrap();
        let size = owner.used_bytes();
        assert!(size > 0);
        // A conflicting receipt also takes precedence over a stale month.
        let changed = Change::Save {
            create: None,
            interval,
            fields: &["Another event"],
        };
        assert!(matches!(
            owner
                .save_dated(reading, "one".into(), &january, changed)
                .await
                .unwrap()
                .0,
            CommandOutcome::Refused(CommandRefusal::Conflict(_))
        ));
        assert!(matches!(
            owner
                .save_dated(reading, "one".into(), &january, add())
                .await
                .unwrap()
                .0,
            CommandOutcome::Done { replayed: true, .. }
        ));
        assert_eq!(owner.used_bytes(), size);
        let (jan, arrivals) = view.observed(0, 31).await;
        assert!(arrivals.contains(&Step::Arrivals(1, 1)));
        assert_eq!(jan.events()[0].create, root);
        let (february, steps) = view.observed(31, 59).await;
        assert_eq!(february.events(), jan.events());
        assert!(
            !steps
                .iter()
                .any(|s| matches!(s, Step::Root | Step::Page(_)))
        );
        // Supersede the completed snapshot before publication. March can
        // reuse February's cursor and projection without fetching the event.
        let held = Hold::pause(Step::Closed, |visit| view.read(visit));
        let ((march, steps), ()) = tokio::join!(view.observed(59, 90), async {
            assert!(held.answer.await.is_err());
            held.release.send(()).unwrap();
        });
        assert!(march.events().is_empty());
        assert!(
            !steps
                .iter()
                .any(|s| matches!(s, Step::Root | Step::Page(_)))
        );
        h.connect().await;
        stream::settle(&h, |_| true).await;
        h.disconnect(&mut Trace::default()).await;
        // Sync advanced the author's history even though the event is
        // unchanged. An old drawing cannot authorize the offline edit.
        let offline = view.show(0, 31).await;
        assert_eq!(offline.events(), jan.events());
        assert_eq!(
            owner
                .save_dated(reading, "pre-sync".into(), &jan, Change::Remove(root))
                .await
                .unwrap()
                .0,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
        );
        assert_eq!(owner.used_bytes(), size);
        let other = grant(&friend);
        let before = other.reading().unwrap();
        let mut remote = Dates::new(&friend, dates_package());
        let their_jan = remote.show(0, 31).await;
        assert_eq!(their_jan.events(), jan.events());
        assert_eq!(
            other
                .save_dated(before, "borrowed".into(), &jan, Change::Remove(root))
                .await
                .unwrap()
                .0,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
        );
        assert_eq!(other.used_bytes(), 0);
        let change = Change::Save {
            create: Some(root),
            interval: Interval {
                start: 31,
                ..interval
            },
            fields: &["Lunch", "Cafe"],
        };
        assert!(matches!(
            other
                .save_dated(before, "move".into(), &their_jan, change)
                .await
                .unwrap()
                .0,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        assert!(remote.show(0, 31).await.events().is_empty());
        let feb = remote.show(31, 59).await;
        let event = &feb.events()[0];
        assert_eq!(event.author, jan.events()[0].author);
        assert_ne!(event.author, event.revision_author);
        assert_ne!(event.revision, root);
        assert_eq!(
            Entry::read(&event.body, 3).unwrap().fields,
            ["Lunch", "Cafe", "North gate"]
        );
        let used = other.used_bytes();
        assert_eq!(
            other
                .save_dated(before, "stale".into(), &their_jan, Change::Remove(root))
                .await
                .unwrap()
                .0,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
        );
        assert_eq!(other.used_bytes(), used);
        assert!(matches!(
            other
                .save_dated(before, "remove".into(), &feb, Change::Remove(root))
                .await
                .unwrap()
                .0,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        let late = Change::Save {
            create: Some(root),
            interval,
            fields: &["Dinner", "Home"],
        };
        assert!(matches!(
            owner
                .save_dated(reading, "late".into(), &offline, late)
                .await
                .unwrap()
                .0,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        h.connect().await;
        stream::settle(&h, |_| true).await;
        for (node, live) in [(&author, &mut view), (&friend, &mut remote)] {
            let mut cold = Dates::new(node, dates_package());
            for calendar in [live, &mut cold] {
                assert!(calendar.show(0, 31).await.events().is_empty());
                assert!(calendar.show(31, 59).await.events().is_empty());
            }
            let Preview::Read { children, .. } = node.app_preview(chat, root).unwrap() else {
                panic!("Remove must keep the signed history")
            };
            assert_eq!(children.len(), 3);
        }
        owner.revoke().unwrap();
        other.revoke().unwrap();
        let latest = view.show(0, 31).await;
        assert_eq!(
            owner
                .save_dated(reading, "revoked".into(), &latest, add())
                .await
                .unwrap()
                .0,
            CommandOutcome::Refused(CommandRefusal::NoAccess)
        );
        author.shutdown().await.unwrap();
        friend.shutdown().await.unwrap();
    });
}

#[test]
fn accepted_authorship_survives_a_rename_removal_and_restart() {
    use lalia_proto::roster::{RosterBody, sign_roster};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let item = AppWrite {
            body: Some(AppBody::Record(70)),
            ..START
        };
        let original = h.send_app(1, Channel, item, &mut Seen::default()).await;
        h.connect().await;
        h.drain(1).await;
        h.disconnect(&mut Trace::default()).await;
        let reader = &h.peers[0].node;
        let who = seed_member(2);
        let check = |node: &Node| {
            let Preview::Read { root, .. } = node.app_preview(Channel.a(), original).unwrap()
            else {
                panic!("lost the accepted original")
            };
            assert_eq!(root.item.author, lalia_node::ChatAuthorId::Member(who));
        };
        check(reader);
        let renamed = h.head.next();
        for (head, active) in [(renamed.clone(), true), (renamed.next().revoke(2), false)] {
            let mut body: RosterBody = lalia_proto::wire::decode(&head.signed().payload).unwrap();
            let member = body
                .members
                .iter_mut()
                .find(|m| m.member_id == who)
                .unwrap();
            member.display_name = Some("Jo".into());
            member.active = active;
            reader
                .apply_roster(sign_roster(&seed_sk(SERVICE), &body).unwrap())
                .await
                .unwrap();
            assert_eq!(
                reader.trust().unwrap().roster().is_member_active(who),
                active
            );
            if active {
                assert_eq!(reader.directory().unwrap().member_name(who), Some("Jo"));
            }
            check(reader);
        }
        for peer in h.peers {
            peer.node.shutdown().await.unwrap();
        }
        let reopened = History::open(dir.path(), 1, START.stamp).await;
        check(&reopened.node);
        reopened.node.shutdown().await.unwrap();
    });
}

#[test]
fn offline_record_changes_survive_until_their_authors_erase_them() {
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let chat = Channel.a();
        let author = h.peers[0].node.clone();
        let friend = h.peers[1].node.clone();
        let install = |node: &Arc<Node>| {
            node.watch_access()
                .unwrap()
                .grant_app(chat, package(), 1)
                .unwrap()
        };
        author
            .acknowledge_readers(chat, ReaderKind::Records)
            .await
            .unwrap();
        let owner = install(&author);
        let root = owner
            .click_at(owner.reading().unwrap(), "new".into(), original())
            .await
            .unwrap()
            .1
            .unwrap();
        h.connect().await;
        stream::settle(&h, |_| true).await;
        h.disconnect(&mut Trace::default()).await;
        let other = install(&friend);
        let mut local = Following::new(&author);
        let mut remote = Following::new(&friend);
        for (pane, writer, value) in [(&mut local, &owner, 1), (&mut remote, &other, 2)] {
            pane.compare(Selection::All).await;
            assert_eq!(ids(&pane.kept), [root]);
            let edit = AppAction::Record {
                root: Some(root),
                kind: u32::MAX,
                data: vec![value],
                links: vec![],
            };
            let (saved, _) = writer
                .save_visible(
                    writer.reading().unwrap(),
                    "edit".into(),
                    edit,
                    pane.previous.as_ref().unwrap(),
                    None,
                )
                .await
                .unwrap();
            assert!(matches!(
                saved.outcome,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ));
            pane.compare(Selection::All).await;
            assert_eq!(pane.kept.len(), 2);
        }
        h.connect().await;
        stream::settle(&h, |_| true).await;
        let Preview::Read { mut children, .. } = author.app_preview(chat, root).unwrap() else {
            panic!("lost record group")
        };
        assert_eq!(children.len(), 2);
        assert_ne!(children[0].id.device, children[1].id.device);
        loop {
            for pane in [&mut local, &mut remote] {
                pane.compare(Selection::All).await;
                let edits: Vec<_> = pane
                    .kept
                    .iter()
                    .filter(|op| op.item.root == Some(root))
                    .cloned()
                    .collect();
                assert_eq!(edits, children);
            }
            assert_eq!(local.kept, remote.kept);
            let Some(last) = children.pop() else { break };
            let writer = if last.id.device == root.device {
                &owner
            } else {
                &other
            };
            let erased = writer
                .erase_at(writer.reading().unwrap(), "erase".into(), vec![last.id])
                .await
                .unwrap();
            assert!(matches!(
                erased.outcome,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ));
            stream::settle(&h, |_| true).await;
        }
        assert_eq!(ids(&local.kept), [root]);
        owner.revoke().unwrap();
        other.revoke().unwrap();
        author.shutdown().await.unwrap();
        friend.shutdown().await.unwrap();
    });
}

#[test]
fn a_full_initial_fold_leaves_smaller_selections_chat_and_other_packages_usable() {
    use lalia_node::sync::app_reader::fold::Error;
    use lalia_node::sync::app_writer::{EraseRefusal, Grant};
    use lalia_proto::app::Body;

    // Every group is a single visible original. Compare signed identities
    // and their data before and after overflow, independent of arrival order.
    async fn read(
        node: &Arc<Node>,
        name: Vec<u8>,
        selection: Selection,
    ) -> Result<BTreeMap<EntryHash, Vec<u8>>, Error> {
        let view = node.app_chunks(Channel.a());
        let mut next = view.records(view.revision().unwrap(), name, 1, selection, None);
        let mut fold = Fold::new([0, 1, 2, 3].into(), false, false);
        loop {
            let chunk = next.await.unwrap().unwrap();
            fold.extend(chunk.changes, chunk.targets, |group| {
                assert_eq!(group.len(), 1);
                std::future::ready(Ok(Reduction {
                    keep: vec![(0, true, None)],
                    free: vec![],
                }))
            })
            .await?;
            match chunk.result {
                Err(more) => next = view.resume(more),
                Ok(Update::Ready(cursor)) => {
                    assert_eq!(cursor.missing(), 0);
                    break;
                }
                Ok(_) => panic!("incomplete selection {selection:?}"),
            }
        }
        fold.finish()?;
        assert_eq!(fold.missing(), 0);
        assert!(!fold.overflowed(None));
        Ok(fold
            .kept()
            .map(|group| {
                let (op, shown) = &group[0];
                assert!(*shown);
                (op.id.hash, op.data.clone())
            })
            .collect())
    }

    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let chat = Channel.a();
        let [a, b] = [0, 1].map(|i| h.peers[i].node.clone());
        // Fill offline, then exchange the history once. Each singleton costs
        // 512 for its group, 256 for its record, plus data and link slots.
        const COUNT: usize = 4692;
        const DATA: usize = Body::data_limit(0);
        const LINKED: usize = Body::data_limit(1);
        const BASE: usize = 512 + 256;
        // At the boundary add the pin, one linked item and an empty local original.
        const PAD: usize = (8 << 20)
            - COUNT * (BASE + DATA)
            - 3 * BASE
            - LINKED
            - std::mem::size_of::<Option<Root>>();
        let events: Vec<_> = (1..=u64::try_from(COUNT).unwrap())
            .map(seed_event)
            .collect();
        AppWrite {
            body: Some(AppBody::Data(2, &[7; DATA])),
            ..START
        }
        .send_batch(&a, chat, &events)
        .await;
        for node in [&a, &b] {
            node.acknowledge_readers(chat, ReaderKind::Records)
                .await
                .unwrap();
        }
        let grant = |node: &Arc<Node>, name| {
            node.watch_access()
                .unwrap()
                .grant_app(chat, name, 1)
                .unwrap()
        };
        let owner = grant(&a, package());
        let friend = grant(&b, package());
        let save = async |writer: &Arc<Grant>, id: &str, kind, data, links| {
            let action = AppAction::Record {
                root: None,
                kind,
                data,
                links,
            };
            writer
                .click_at(writer.reading().unwrap(), id.into(), action)
                .await
                .unwrap()
                .1
                .unwrap()
        };
        let pin = save(&owner, "pin", 0, vec![8; PAD], vec![]).await;
        let item = save(&owner, "linked", 1, vec![9; LINKED], vec![pin]).await;
        let all = async |node: &Arc<Node>| read(node, package(), Selection::All).await;
        let before = all(&a).await.unwrap();
        assert_eq!(before.len(), COUNT + 2);
        assert_eq!(
            before.values().filter(|data| data.len() == DATA).count(),
            COUNT
        );
        let local = save(&owner, "local", 3, vec![], vec![]).await;
        let mut at_limit = all(&a).await.expect("exactly 8 MiB must fit");
        assert_eq!(at_limit.remove(&local.hash), Some(vec![]));
        assert!(at_limit == before);
        drop(at_limit);
        let remote = save(&friend, "remote", 3, vec![1], vec![]).await;
        h.connect().await;
        stream::settle(&h, |_| true).await;
        let charge = a.app_space(chat, &package(), true).unwrap();
        assert!(matches!(all(&a).await, Err(Error::TooMuch)));
        assert_eq!(
            read(&a, package(), Selection::Kind(0)).await.unwrap(),
            [(pin.hash, vec![8; PAD])].into()
        );
        assert_eq!(
            read(&a, package(), Selection::Linked(pin)).await.unwrap(),
            [(pin.hash, vec![8; PAD]), (item.hash, vec![9; LINKED])].into()
        );

        chat_command::command(
            &a,
            chat,
            seed_event(10_000),
            chat_command::native("Tea".into(), None),
        )
        .await
        .unwrap();
        let sibling = [[7; 32].as_slice(), b"other"].concat();
        let other = grant(&a, sibling.clone());
        let saved = save(&other, "other", 0, vec![5], vec![]).await;
        stream::settle(&h, |_| true).await;
        let check_other = async |node: &Arc<Node>| {
            let page = node.window::<ChatFeature>(chat, None, 1).unwrap();
            assert!(
                matches!(page.rows.as_slice(), [WindowRow::Item { view, .. }]
                if view.text.as_deref() == Some("Tea"))
            );
            assert_eq!(
                read(node, sibling.clone(), Selection::All).await.unwrap(),
                [(saved.hash, vec![5])].into()
            );
        };
        check_other(&b).await;
        let mixed = owner
            .erase_at(
                owner.reading().unwrap(),
                "mixed".into(),
                vec![local, remote],
            )
            .await
            .unwrap();
        assert!(matches!(mixed.outcome, CommandOutcome::Refused(_)));
        assert_eq!(mixed.refused, [(remote, EraseRefusal::NotYours)]);
        assert_eq!(a.app_space(chat, &package(), true).unwrap(), charge);
        assert_eq!(
            read(&a, package(), Selection::Kind(3)).await.unwrap(),
            [(local.hash, vec![]), (remote.hash, vec![1])].into()
        );
        for (writer, target) in [(&owner, local), (&friend, remote)] {
            let erased = writer
                .erase_at(writer.reading().unwrap(), "erase".into(), vec![target])
                .await
                .unwrap();
            assert!(matches!(
                erased.outcome,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ));
            stream::settle(&h, |_| true).await;
            if target == local {
                // The remote original costs one byte more than the local one.
                assert!(matches!(all(&b).await, Err(Error::TooMuch)));
            }
        }
        for node in [&a, &b] {
            assert!(
                all(node).await.unwrap() == before,
                "lost or changed a surviving original"
            );
        }
        a.shutdown().await.unwrap();
        b.shutdown().await.unwrap();
        drop((h, a, b));
        let reopened = History::open(dir.path(), 1, START.stamp).await;
        assert!(all(&reopened.node).await.unwrap() == before);
        check_other(&reopened.node).await;
        reopened.node.shutdown().await.unwrap();
    });
}

#[test]
fn a_late_original_brings_earlier_changes_into_kind_and_linked_selections() {
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let pin = h
            .send_app(
                0,
                Channel,
                AppWrite {
                    body: Some(AppBody::Record(70)),
                    ..START
                },
                totals,
            )
            .await;
        let linked = AppWrite {
            stamp: START.stamp + 1,
            body: Some(AppBody::Link(pin)),
            ..START
        };
        let group = h.send_app(1, Channel, linked, totals).await;
        let change = AppWrite {
            root: Some(group),
            stamp: START.stamp - 1,
            body: Some(AppBody::Record(70)),
            ..START
        };
        let early = h.send_app(0, Channel, change, totals).await;
        let wrong = Root {
            hash: pin.hash,
            ..group
        };
        h.send_app(
            0,
            Channel,
            AppWrite {
                root: Some(wrong),
                ..change
            },
            totals,
        )
        .await;

        let mut kind = Following::new(&h.peers[0].node);
        let mut pane = Following::new(&h.peers[0].node);
        kind.compare(Selection::Kind(1)).await;
        assert_eq!(kind.previous.as_ref().unwrap().missing(), 2);
        assert!(kind.kept.is_empty());
        pane.check(pin).await;
        assert_eq!(ids(&pane.kept), [pin]);
        for missing in [group, wrong, early] {
            let part = records(&pane.cold, Selection::Linked(missing), None).await;
            assert!(matches!(part.result, Ok(Update::Missing)));
            assert!(part.changes.is_empty() && part.targets.is_empty());
        }
        h.connect().await;
        stream::settle(&h, |_| true).await;
        h.disconnect(&mut Trace::default()).await;
        kind.compare(Selection::Kind(1)).await;
        assert_eq!(ids(&kind.kept), [early, group]);
        assert_eq!(kind.previous.as_ref().unwrap().missing(), 1);
        pane.check(pin).await;
        assert_eq!(ids(&pane.kept), [early, pin, group]);
        for peer in &h.peers {
            let view = peer.node.app_chunks(Channel.a());
            let part = records(&view, Selection::Linked(pin), None).await;
            assert_eq!(ids(&part.changes), [early, pin, group]);
            assert_eq!(ids(&part.targets), [group]);
            assert_eq!(part.targets[0].item, linked.shown(group.device));
            assert_eq!(part.targets[0].links, [Some(pin)]);
            // The earlier change itself has kind 70. Its group has kind 1.
            let other = records(&view, Selection::Kind(70), Some(ready(part))).await;
            assert!(other.reset);
            assert_eq!(ids(&other.changes), [pin]);
            assert!(other.targets.is_empty());
            let exact = records(&view, Selection::Linked(group), Some(ready(other))).await;
            assert_eq!(ids(&exact.changes), [early, group]);
            assert!(matches!(exact.result, Ok(Update::Ready(_))));
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn offline_links_become_available_only_for_the_same_signed_original() {
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let original = AppWrite {
            body: Some(AppBody::Record(70)),
            ..START
        };
        let late = h.send_app(1, Channel, original, totals).await;
        let group = h.send_app(0, Channel, original, totals).await;
        let different_format = h
            .send_app(
                0,
                Channel,
                AppWrite {
                    body: Some(AppBody::OtherFormat),
                    ..START
                },
                totals,
            )
            .await;
        let other = h
            .send_app(
                0,
                Channel,
                AppWrite {
                    body: Some(AppBody::Dated(0, &[])),
                    ..START
                },
                totals,
            )
            .await;
        let mut changes = vec![];
        for link in [
            late,
            Root {
                hash: group.hash,
                ..late
            },
            Root {
                audience: Direct.a(),
                ..late
            },
            other,
            group,
            different_format,
        ] {
            let item = AppWrite {
                root: Some(group),
                body: Some(AppBody::Link(link)),
                ..START
            };
            changes.push(h.send_app(0, Channel, item, totals).await);
        }
        let mut pane = Following::new(&h.peers[0].node);
        for joined in [false, true] {
            if joined {
                h.connect().await;
                h.drain(0).await;
            }
            pane.check(group).await;
            assert_eq!(pane.kept.len(), changes.len() + 1);
            for child in pane.kept.iter().filter(|op| op.id != group) {
                assert!(changes.contains(&child.id));
                let expected = if child.id == changes[5] {
                    Some(different_format)
                } else {
                    (joined && child.id == changes[0]).then_some(late)
                };
                assert_eq!(child.links, [expected]);
            }
        }
        for pin in [
            other,
            different_format,
            changes[0],
            Root {
                hash: group.hash,
                ..late
            },
            Root {
                audience: Direct.a(),
                ..late
            },
        ] {
            let missing = records(&pane.cold, Selection::Linked(pin), None).await;
            assert!(matches!(missing.result, Ok(Update::Missing)));
            assert!(missing.changes.is_empty() && missing.targets.is_empty());
        }
        for peer in h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn links_follow_exact_originals_without_joining_groups() {
    use lalia_node::sync::app_writer::AppRefuse;
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let h = History::new(dir.path(), [START.stamp; 2], false).await;
        let node = h.peers[0].node.clone();
        let chat = Channel.a();
        node.acknowledge_readers(chat, ReaderKind::Records)
            .await
            .unwrap();
        let grant = node
            .watch_access()
            .unwrap()
            .grant_app(chat, package(), 1)
            .unwrap();
        let reading = grant.reading().unwrap();
        let mut originals = Vec::new();
        for n in 0..2 {
            originals.push(
                grant
                    .click_at(reading, format!("start-{n}"), original())
                    .await
                    .unwrap()
                    .1
                    .unwrap(),
            );
        }
        let (first, second) = (originals[0], originals[1]);
        let before = grant.used_bytes();
        let invalid = AppAction::Record {
            root: None,
            kind: 71,
            data: vec![],
            links: vec![first; 9],
        };
        assert_eq!(
            grant.click("too many".into(), invalid).await.unwrap(),
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::TooLarge))
        );
        assert_eq!(grant.used_bytes(), before);
        let mut pane = Following::new(&node);
        pane.compare(Selection::All).await;
        let page = pane.previous.clone().unwrap();
        let action = AppAction::Record {
            root: None,
            kind: 71,
            data: vec![5],
            links: vec![second, first],
        };
        let other = node
            .watch_access()
            .unwrap()
            .grant_app(chat, [[7; 32].as_slice(), b"other"].concat(), 1)
            .unwrap();
        let (foreign, _) = other
            .save_visible(
                other.reading().unwrap(),
                "foreign".into(),
                action.clone(),
                &page,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            foreign.outcome,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
        );
        assert_eq!(other.used_bytes(), 0);
        other.revoke().unwrap();
        let save =
            |name: &str| grant.save_visible(reading, name.into(), action.clone(), &page, None);
        let linked = save("settle").await.unwrap().1.unwrap();
        assert_eq!(save("stale").await.unwrap().0.outcome, foreign.outcome);
        assert!(matches!(
            save("settle").await.unwrap().0.outcome,
            CommandOutcome::Done { replayed: true, .. }
        ));
        let view = node.app_view(chat);
        let check = |answer: Preview, expected: Vec<Option<Root>>| {
            let Preview::Read { root, children, .. } = answer else {
                panic!("lost settlement")
            };
            assert_eq!(root.id, linked);
            assert_eq!(root.links, expected);
            assert!(children.is_empty());
        };
        check(
            view.ask(linked).await.unwrap().unwrap(),
            vec![Some(second), Some(first)],
        );
        // A link in the second slot selects the entire group. Neither
        // a change's link nor a link through this group selects another.
        let write = async |id: &str, root, links| {
            let action = AppAction::Record {
                root,
                links,
                kind: 72,
                data: vec![],
            };
            let (outcome, chosen) = grant.click_at(reading, id.into(), action).await.unwrap();
            let CommandOutcome::Done {
                event_id,
                replayed: false,
                ..
            } = outcome
            else {
                panic!("record refused: {outcome:?}");
            };
            (event_id, chosen)
        };
        let (edit, _) = write("edit", Some(linked), vec![]).await;
        write("change only", Some(second), vec![first]).await;
        let indirect = write("indirect", None, vec![linked]).await.1.unwrap();
        pane.check(first).await;
        assert_eq!(pane.kept.len(), 3);
        assert!(ids(&pane.kept).contains(&first));
        assert!(ids(&pane.kept).contains(&linked));
        assert!(
            pane.kept
                .iter()
                .any(|op| op.id.event == edit && op.item.root == Some(linked))
        );
        pane.check(linked).await;
        assert_eq!(pane.kept.len(), 3);
        assert!(ids(&pane.kept).contains(&indirect));
        pane.check(second).await;
        assert_eq!(pane.kept.len(), 4);
        let erased = grant
            .erase_at(reading, "gone".into(), vec![second])
            .await
            .unwrap();
        assert!(matches!(erased.outcome, CommandOutcome::Done { .. }));
        let missing = records(&pane.live, Selection::Linked(second), pane.previous.take()).await;
        assert!(matches!(missing.result, Ok(Update::Missing)));
        assert!(missing.changes.is_empty() && missing.targets.is_empty());
        let Preview::Read { root, children, .. } = view.ask(linked).await.unwrap().unwrap() else {
            panic!("lost group after link erasure")
        };
        assert_eq!(root.links, [None, Some(first)]);
        assert_eq!(children.len(), 1);
        pane.check(first).await;
        assert_eq!(pane.kept.len(), 3);
        assert_eq!(
            pane.kept.iter().find(|op| op.id == linked).unwrap().links,
            root.links
        );
        grant.revoke().unwrap();
        for peer in h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn a_click_is_bound_to_one_install_permission() {
    use lalia_node::sync::app_writer::AppRefuse;
    use lalia_proto::app::{self, Cause};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let node = h.peers[1].node.clone();
        let access = node.watch_access().unwrap();
        let chat = Channel.a();
        let package = [[7; 32].as_slice(), b"a-1"].concat();
        let install = || access.grant_app(chat, package.clone(), 1);
        for private in [Home(2), Direct] {
            assert!(
                access.grant_app(private.a(), package.clone(), 1).is_err(),
                "granted a private chat"
            );
        }
        let grant = install().unwrap();
        assert!(install().is_err(), "second live grant");
        let reading = grant.reading().unwrap();
        let warning = || node.reader_warning(chat, ReaderKind::Records).unwrap();
        assert_eq!(warning().unknown.len(), 1);
        assert_eq!(
            grant.click("one".into(), original()).await.unwrap(),
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Readers))
        );
        assert!(warning().ask());
        assert_eq!(grant.used_bytes(), 0);
        node.acknowledge_readers(chat, ReaderKind::Records)
            .await
            .unwrap();
        assert!(!warning().ask());
        assert!(node.reader_warning(chat, ReaderKind::Groups).unwrap().ask());
        assert!(
            node.reader_warning(Bridged.a(), ReaderKind::Records)
                .unwrap()
                .ask()
        );
        assert!(
            h.peers[0]
                .node
                .reader_warning(chat, ReaderKind::Records)
                .unwrap()
                .ask()
        );
        let (started, chosen) = grant
            .click_at(reading, "one".into(), original())
            .await
            .unwrap();
        let CommandOutcome::Done {
            device,
            event_id,
            replayed: false,
            ..
        } = started
        else {
            panic!("new record: {started:?}");
        };
        let raw = node
            .observe_snapshot()
            .unwrap()
            .accepted_envelope(chat, device, event_id)
            .unwrap()
            .unwrap();
        let root = Root {
            audience: chat,
            device,
            event: event_id,
            hash: entry_envelope_hash(&SignedEnvelope::from_bytes(&raw).unwrap()),
        };
        assert_eq!(chosen, Some(root), "selected the wrong original");
        let mut pane = Following::new(&node);
        let want = Selection::All;
        pane.compare(want).await;
        let add = |text: String| AppAction::Record {
            root: Some(root),
            kind: 1,
            data: text.into_bytes(),
            links: vec![],
        };
        let large = grant
            .click("two".into(), add("a".repeat(1022)))
            .await
            .unwrap();
        assert_eq!(
            large,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::TooLarge))
        );
        pane.compare(want).await;
        let cancelled = pane.hold(want, Step::Closed);
        let added = grant.click("two".into(), add("Tea".into())).await.unwrap();
        assert!(matches!(
            added,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        pane.live.baseline().unwrap();
        cancelled.release.send(()).unwrap();
        assert!(cancelled.answer.await.is_err(), "published across a click");
        // The unpublished read has now seen Tea. Another click (even one
        // that is refused) invalidates its question, not the previous cache.
        let unpublished = pane.hold(want, Step::Closed);
        assert_eq!(
            grant
                .click("over".into(), add("a".repeat(1022)))
                .await
                .unwrap(),
            large
        );
        pane.live.baseline().unwrap();
        unpublished.release.send(()).unwrap();
        assert!(unpublished.answer.await.is_err());
        assert!(pane.compare(want).await.contains(&Step::Arrivals(1, 1)));
        let mut snapshot = node.observe_snapshot().unwrap();
        let mut kinds = vec![];
        while let Some(page) = snapshot.next_page(1000).unwrap() {
            for entry in page.entries {
                if entry.feature != i64::from(FeatureLabel::App.to_tag()) {
                    continue;
                }
                let app::Read::Known(op) = app::read(&entry.payload) else {
                    panic!("unreadable App entry");
                };
                assert_eq!(op.package, package, "wrong publisher or package");
                assert_eq!(op.cause, Some(Cause::Click), "missing native cause");
                assert_eq!(op.format, 1);
                assert_eq!(op.root, (op.kind == 1).then_some(root));
                kinds.push(op.kind);
            }
        }
        drop(snapshot);
        kinds.sort();
        assert_eq!(kinds, [0, 1]);
        grant.revoke().unwrap();
        let again = install().unwrap();
        grant.revoke().unwrap();
        assert!(!warning().ask(), "replacement asked again");
        let denied = CommandOutcome::Refused(CommandRefusal::NoAccess);
        let late = grant
            .click("three".into(), add("late".into()))
            .await
            .unwrap();
        assert_eq!(late, denied, "a new grant revived an old click");
        let (receipt, chosen) = grant
            .click_at(reading, "one".into(), original())
            .await
            .unwrap();
        assert_eq!(chosen, None, "exposed an original after revocation");
        assert!(
            matches!(receipt, CommandOutcome::Done { replayed: true, .. }),
            "lost receipt"
        );
        let other = again
            .click("three".into(), add("Apples".into()))
            .await
            .unwrap();
        assert!(
            matches!(
                other,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ),
            "late revoke"
        );
        let before = again.reading().unwrap();
        pane.compare(want).await;
        let mut head = h.head.next();
        head.barred = Some((Channel, 2));
        h.peers[1].hear(&head).await;
        assert!(pane.live.revision().is_err());
        assert!(
            matches!(
                again.click("four".into(), original()).await.unwrap(),
                CommandOutcome::Refused(CommandRefusal::NoAccess)
            ),
            "barred writer saved a click"
        );
        let mut restored = head.next();
        restored.barred = None;
        h.peers[1].hear(&restored).await;
        assert_ne!(again.reading().unwrap(), before);
        let restored = pane.compare(want).await;
        assert!(restored.contains(&Step::Page(0)) && !restored.contains(&Step::Root));
        assert_eq!(
            again
                .click_at(before, "four".into(), original())
                .await
                .unwrap(),
            (denied, None),
            "a click crossed loss and restoration of read access"
        );
        assert!(!access.current());
        assert!(install().is_err(), "renewed obsolete observation");
        assert!(
            matches!(
                again.click("four".into(), original()).await.unwrap(),
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ),
            "temporary refusal ended the permission"
        );
        for p in &h.peers {
            p.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn a_bridge_can_read_but_cannot_install_a_writer() {
    use lalia_proto::roster::{RosterBody, sign_roster};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let head = Head::new().with(4, Bridge);
        let member = History::open(dir.path(), 1, START.stamp).await.node;
        let bridge = History::open(dir.path(), 4, START.stamp).await.node;
        for node in [&member, &bridge] {
            node.apply_roster(head.signed()).await.unwrap();
        }
        let chat = Bridged.a();
        let install = |node: &Arc<Node>| {
            node.watch_access()
                .unwrap()
                .grant_app(chat, [[7; 32].as_slice(), b"a-1"].concat(), 1)
        };
        assert!(bridge.trust().unwrap().rights(id(4), chat).writes);
        assert!(install(&bridge).is_err(), "gave bridge a local writer");
        let warning = member.reader_warning(chat, ReaderKind::Records).unwrap();
        assert_eq!(warning.unknown.len(), 1, "included the bridge");
        member
            .acknowledge_readers(chat, ReaderKind::Records)
            .await
            .unwrap();
        let grant = install(&member).unwrap();
        let start = grant.click("start".into(), original()).await.unwrap();
        assert!(
            matches!(
                start,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ),
            "{start:?}"
        );
        let mut body: RosterBody =
            lalia_proto::wire::decode(&head.next().signed().payload).unwrap();
        body.audiences
            .iter_mut()
            .find(|a| a.audience_id == chat)
            .unwrap()
            .archived = Some(true);
        member
            .apply_roster(sign_roster(&seed_sk(SERVICE), &body).unwrap())
            .await
            .unwrap();
        assert_eq!(
            grant.click("later".into(), original()).await.unwrap(),
            CommandOutcome::Refused(CommandRefusal::NoAccess),
            "saved in archived channel"
        );
        grant.revoke().unwrap();
        assert!(install(&member).is_err(), "granted archived channel");
        bridge.shutdown().await.unwrap();
        member.shutdown().await.unwrap();
    });
}

#[test]
fn parallel_grants_share_a_minute_but_only_with_the_same_package() {
    use lalia_node::sync::app_writer::{AppRefuse, Grant};
    async fn save(grant: &Arc<Grant>, id: String) {
        let result = grant.click(id, original()).await.unwrap();
        assert!(
            matches!(
                result,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ),
            "fresh save: {result:?}"
        );
    }

    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let h = History::new(dir.path(), [START.stamp; 2], false).await;
        let node = &h.peers[0].node;
        let here = Channel.a();
        let there = Bridged.a();
        for chat in [here, there] {
            node.acknowledge_readers(chat, ReaderKind::Records)
                .await
                .unwrap();
        }
        let access = node.watch_access().unwrap();
        let reads = |chat| access.extension_read(chat).unwrap();
        let first = reads(Some(here));
        let second = reads(Some(here));
        let other = reads(Some(there));
        let directory = reads(None);
        for watch in [&first, &second, &other, &directory] {
            assert_eq!(watch.has_changed().ok(), Some(false));
        }
        let package = [[7; 32].as_slice(), b"a-1"].concat();
        let a = access.grant_app(here, package.clone(), 1).unwrap();
        let b = access.grant_app(there, package.clone(), 1).unwrap();
        let c = access
            .grant_app(here, [[7; 32].as_slice(), b"other"].concat(), 1)
            .unwrap();
        let d = access
            .grant_app(here, [[8; 32].as_slice(), b"a-1"].concat(), 1)
            .unwrap();
        assert!(access.grant_app(here, package.clone(), 2).is_err());
        let before = b.reading().unwrap();
        let outside = c.reading().unwrap();
        a.cancel_pending().unwrap();
        assert_eq!(b.reading(), Some(before));
        assert_eq!(c.reading(), Some(outside));
        for i in 0..119 {
            save(if i % 3 == 0 { &a } else { &b }, format!("press-{i}")).await;
        }
        let limited = CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Limited));
        let (left, right) = tokio::join!(
            a.click("left".into(), original()),
            b.click("right".into(), original())
        );
        let outcomes = [left.unwrap(), right.unwrap()];
        assert!(outcomes.contains(&limited), "{outcomes:?}");
        assert!(outcomes.iter().any(|o| matches!(
            o,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        )));
        let usage = |chat| node.app_space(chat, &package, false).unwrap().0;
        assert_eq!(a.used_bytes(), usage(here));
        assert_eq!(b.used_bytes(), usage(there));
        assert!(a.used_bytes() < b.used_bytes());
        a.revoke().unwrap();
        b.revoke().unwrap();
        drop((a, b));
        let fresh = access.grant_app(here, package.clone(), 1).unwrap();
        assert_eq!(fresh.used_bytes(), usage(here));
        assert_eq!(
            fresh.click("again".into(), original()).await.unwrap(),
            limited
        );
        assert!(matches!(
            fresh.click("press-0".into(), original()).await.unwrap(),
            CommandOutcome::Done { replayed: true, .. }
        ));
        fresh.revoke().unwrap();
        let next = access.grant_app(there, package.clone(), 2).unwrap();
        assert_eq!(next.used_bytes(), usage(there));
        assert_eq!(
            next.click("format".into(), original()).await.unwrap(),
            limited
        );
        save(&c, "other-name".into()).await;
        save(&d, "other-publisher".into()).await;

        let c_before = c.reading().unwrap();
        let d_before = d.reading().unwrap();
        let next_before = next.reading().unwrap();
        let mut lost = h.head.next();
        lost.barred = Some((Channel, 1));
        let mut restored = lost.next();
        restored.barred = None;
        node.apply_roster(lost.signed()).await.unwrap();
        node.apply_roster(restored.signed()).await.unwrap();
        assert!(first.has_changed().is_err() && second.has_changed().is_err());
        assert!(!other.has_changed().unwrap() && !directory.has_changed().unwrap());
        assert_ne!(c.reading().unwrap(), c_before);
        assert_ne!(d.reading().unwrap(), d_before);
        assert_eq!(next.reading(), Some(next_before));
        for p in &h.peers {
            p.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn the_memory_guard_counts_only_fresh_saves_and_ignores_wall_time() {
    use lalia_node::sync::app_writer::AppRefuse;
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let h = History::new(dir.path(), [START.stamp; 2], false).await;
        let p = &h.peers[0];
        let chat = Channel.a();
        let grant = p
            .node
            .watch_access()
            .unwrap()
            .grant_app(chat, [[7; 32].as_slice(), b"a-1"].concat(), 1)
            .unwrap();
        let time = START.stamp;
        p.node
            .acknowledge_readers(chat, ReaderKind::Records)
            .await
            .unwrap();
        let click = |n: usize| grant.click(n.to_string(), original());
        let limited = CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Limited));
        let fresh = |result| {
            assert!(
                matches!(
                    result,
                    CommandOutcome::Done {
                        replayed: false,
                        ..
                    }
                ),
                "expected fresh click: {result:?}"
            )
        };
        p.node
            .set_store_fault(lalia_node::StoreFault::FailNextCommit("rollback".into()));
        assert!(matches!(
            click(0).await.unwrap(),
            CommandOutcome::Refused(CommandRefusal::StoreError(_))
        ));
        assert_eq!(grant.used_bytes(), 0);
        fresh(click(0).await.unwrap());
        let first = grant.used_bytes();
        assert!(first > 0);
        assert!(matches!(
            click(0).await.unwrap(),
            CommandOutcome::Done { replayed: true, .. }
        ));
        assert_eq!(grant.used_bytes(), first);
        let before = grant.reading().unwrap();
        let access = p
            .node
            .watch_access()
            .unwrap()
            .extension_read(Some(chat))
            .unwrap();
        let joined = h.head.next().with(4, Member(2));
        p.node.apply_roster(joined.signed()).await.unwrap();
        assert!(!access.has_changed().unwrap());
        assert_eq!(
            grant.reading(),
            Some(before),
            "an unrelated join ended the run"
        );
        fresh(click(1).await.unwrap());
        assert!(
            !p.node
                .reader_warning(chat, ReaderKind::Records)
                .unwrap()
                .ask()
        );
        let mut lost = joined.next();
        lost.barred = Some((Channel, 1));
        let mut restored = lost.next();
        restored.barred = None;
        p.node.apply_roster(lost.signed()).await.unwrap();
        p.node.apply_roster(restored.signed()).await.unwrap();
        assert_ne!(grant.reading().unwrap(), before, "coalesced read loss");
        assert!(
            access.has_changed().is_err(),
            "restored an expired permission"
        );
        for i in 2..120 {
            fresh(click(i).await.unwrap());
        }
        p.clock.set_ms(1);
        assert_eq!(click(120).await.unwrap(), limited);
        p.clock.set_ms(time + 86_400_000);
        assert_eq!(click(120).await.unwrap(), limited);
        assert!(
            matches!(
                click(119).await.unwrap(),
                CommandOutcome::Done { replayed: true, .. }
            ),
            "lost last receipt"
        );
        let ids = p
            .node
            .observe_snapshot()
            .unwrap()
            .accepted_ids(chat, 121)
            .unwrap();
        assert_eq!(ids.len(), 120);
        for peer in &h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn directory_follows_membership_and_checks_each_channel_separately() {
    use lalia_node::sync::app_writer::can_read;
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let h = History::new(dir.path(), [START.stamp; 2], false).await;
        let p = &h.peers[1];
        let local = p.node.device_id();
        let observe = || p.node.watch_access().unwrap().extension_read(None);
        let current = observe().unwrap();
        let mut barred = h.head.next();
        barred.barred = Some((Channel, 2));
        p.node.apply_roster(barred.signed()).await.unwrap();
        let trust = p.node.trust().unwrap();
        assert!(!can_read(&trust, local, Some(Channel.a())));
        assert!(can_read(&trust, local, None));
        assert!(!current.has_changed().unwrap());
        let removed = barred.next().revoke(2);
        p.node.apply_roster(removed.signed()).await.unwrap();
        assert!(observe().is_err());
        p.node
            .apply_roster(removed.next().with(2, Member(2)).signed())
            .await
            .unwrap();
        assert!(current.has_changed().is_err());
        assert!(!observe().unwrap().has_changed().unwrap());
        for peer in &h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn restored_own_original_spends_space_before_the_next_click() {
    use lalia_node::sync::app_writer::{AppRefuse, Limits};
    use restore::Step::{Copy, PutBack};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let trace = &mut Trace::default();
        let chat = Channel.a();
        let package = package();
        h.post_text(0, Channel, "before copy".into(), totals).await;
        h.restore(Copy(0), trace, totals).await;
        let root = h.send_app(0, Channel, START, totals).await;
        let size = h.peers[0].node.app_space(chat, &package, false).unwrap().0;
        assert!(size > 0);
        h.connect().await;
        h.drain(0).await;
        h.disconnect(trace).await;
        h.restore(PutBack(0), trace, totals).await;
        let node = h.peers[0].node.clone();
        let grant = node
            .watch_access()
            .unwrap()
            .grant_limited(chat, package, 1, Limits { bytes: size })
            .unwrap();
        assert_eq!(grant.used_bytes(), 0);
        let publish = counting(&grant);
        h.connect().await;
        h.drain(1).await;
        h.disconnect(trace).await;
        check(&node, root, &[]);
        publish().unwrap();
        assert_eq!(grant.used_bytes(), size, "missed the restored original");
        node.acknowledge_readers(chat, ReaderKind::Records)
            .await
            .unwrap();
        assert_eq!(
            grant.click("new".into(), original()).await.unwrap(),
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full))
        );
        assert_eq!(grant.used_bytes(), size);
        for peer in &h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn cleanup_is_atomic_and_spends_only_the_net_signed_bytes() {
    use lalia_node::sync::app_writer::{AppRefuse, EraseRefusal::*, Limits};
    use lalia_proto::seal::signed_content_len;
    use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let chat = Channel.a();
        let package = package();
        let root = h.send_app(0, Channel, START, totals).await;
        let item = AppWrite {
            root: Some(root),
            size: 970,
            ..START
        };
        let add = h.send_app(0, Channel, item, totals).await;
        let change = h
            .send_app(0, Channel, AppWrite { size: 12, ..item }, totals)
            .await;
        let later = h
            .send_app(
                0,
                Channel,
                AppWrite {
                    shape: Shape::OtherFormat,
                    ..START
                },
                totals,
            )
            .await;
        let other = h
            .send_app(
                0,
                Channel,
                AppWrite {
                    shape: Shape::OtherPublisher,
                    ..START
                },
                totals,
            )
            .await;
        let foreign = h.send_app(1, Channel, START, totals).await;
        h.connect().await;
        h.drain(1).await;
        h.disconnect(&mut Trace::default()).await;
        let node = &h.peers[0].node;
        let envelope = |id: Root| {
            SignedEnvelope::from_bytes(&node.record(chat, id.hash).unwrap().unwrap().raw).unwrap()
        };
        let size = |id| u64::try_from(signed_content_len(&envelope(id))).unwrap();
        let before = size(root) + size(add) + size(change) + size(later);
        let retained = size(root) + size(change);
        let install = |bytes| {
            node.watch_access()
                .unwrap()
                .grant_limited(chat, package.clone(), 1, Limits { bytes })
                .unwrap()
        };
        let grant = install(before);
        let reading = grant.reading().unwrap();
        let erase = |ids| grant.erase_at(reading, "one cleanup".into(), ids);
        assert_eq!(grant.used_bytes(), before);
        let wrong_hash = Root {
            hash: add.hash,
            ..root
        };
        let wrong_chat = Root {
            audience: Bridged.a(),
            ..change
        };
        let mixed = erase(vec![add, other, foreign, wrong_hash, wrong_chat])
            .await
            .unwrap();
        assert!(matches!(mixed.outcome, CommandOutcome::Refused(_)));
        assert_eq!(
            mixed.refused,
            [
                (other, NotYours),
                (foreign, NotYours),
                (wrong_hash, Changed),
                (wrong_chat, NotYours)
            ]
        );
        for batch in [vec![], vec![add, add], vec![root; 257]] {
            assert_eq!(
                erase(batch).await.unwrap().outcome,
                CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Invalid))
            );
        }
        // A lone small original buys less than the signed cleanup costs.
        assert_eq!(
            erase(vec![root]).await.unwrap().outcome,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full))
        );
        assert_eq!(grant.used_bytes(), before);
        let mut streaming = Following::new(node);
        streaming.compare(Selection::All).await;
        assert_eq!(streaming.kept.len(), 4);
        let publish = counting(&grant);
        let answer = erase(vec![add, later]).await.unwrap();
        assert!(answer.refused.is_empty());
        let CommandOutcome::Done {
            device,
            event_id,
            replayed: false,
            ..
        } = answer.outcome
        else {
            panic!("cleanup refused: {:?}", answer.outcome);
        };
        publish().unwrap();
        let raw = node
            .observe_snapshot()
            .unwrap()
            .accepted_envelope(chat, device, event_id)
            .unwrap()
            .unwrap();
        let env = SignedEnvelope::from_bytes(&raw).unwrap();
        let body: EncryptedEntryBody = env.verify_and_decode(DOMAIN_ENTRY).unwrap();
        let marker = Root {
            audience: chat,
            device,
            event: event_id,
            hash: entry_envelope_hash(&env),
        };
        let mut names = [(add.device, add.event), (later.device, later.event)];
        names.sort();
        assert_eq!(body.erase.names().unwrap(), names);
        let after = retained + size(marker);
        assert!(after < before);
        assert_eq!(grant.used_bytes(), after);
        assert_eq!(
            node.app_space(chat, &package, true).unwrap(),
            (after, after + size(foreign))
        );
        assert!(node.record(chat, add.hash).unwrap().is_none());
        assert!(node.record(chat, later.hash).unwrap().is_none());
        for id in [root, change, other, foreign, marker] {
            assert!(node.record(chat, id.hash).unwrap().is_some());
        }
        streaming.compare(Selection::All).await;
        assert_eq!(streaming.kept.len(), 3);
        assert!(ids(&streaming.kept).contains(&change));
        let replay = erase(vec![add, later]).await.unwrap();
        assert!(matches!(
            replay.outcome,
            CommandOutcome::Done { replayed: true, .. }
        ));
        assert!(replay.refused.is_empty());
        assert!(matches!(
            erase(vec![add, root]).await.unwrap().outcome,
            CommandOutcome::Refused(CommandRefusal::Conflict(_))
        ));
        let refused = grant
            .erase_at(reading, "second".into(), vec![root, add, marker])
            .await
            .unwrap();
        assert_eq!(refused.refused, [(add, Gone), (marker, NotYours)]);
        assert_eq!(grant.used_bytes(), after);
        grant.revoke().unwrap();
        let resumed = install(1);
        assert_eq!(resumed.used_bytes(), after);
        assert_eq!(
            grant
                .erase_at(reading, "late".into(), vec![root, change])
                .await
                .unwrap()
                .outcome,
            CommandOutcome::Refused(CommandRefusal::NoAccess)
        );
        let result = resumed
            .erase_at(
                resumed.reading().unwrap(),
                "erase root".into(),
                vec![root, change],
            )
            .await
            .unwrap();
        assert!(matches!(
            result.outcome,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        assert!(resumed.used_bytes() < after);
        assert_eq!(
            node.app_space(chat, &package, false).unwrap().0,
            resumed.used_bytes()
        );
        streaming.compare(Selection::All).await;
        assert_eq!(ids(&streaming.kept), [foreign]);
        assert_eq!(node.app_preview(chat, root).unwrap(), Preview::Erased);
        for peer in &h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn damaged_cleanup_target_refuses_the_whole_press_without_hiding_a_receipt() {
    use lalia_node::sync::app_writer::EraseRefusal;
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let chat = Channel.a();
        let first = h.send_app(0, Channel, START, totals).await;
        let damaged = h.send_app(0, Channel, START, totals).await;
        let intact = h.send_app(0, Channel, START, totals).await;
        let p = &h.peers[0];
        let node = &p.node;
        let grant = node
            .watch_access()
            .unwrap()
            .grant_app(chat, package(), 1)
            .unwrap();
        let reading = grant.reading().unwrap();
        let erase = |name: &str, ids| grant.erase_at(reading, name.into(), ids);
        let saved = erase("first", vec![first]).await.unwrap();
        assert!(matches!(
            saved.outcome,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        let before = grant.used_bytes();
        let fault = DiskCorruption::CorruptSyncRecord {
            audience_id: chat,
            id: damaged.hash,
            bytes: vec![0xff],
        };
        assert_eq!(
            corrupt_open_store(p.core.path.as_deref().unwrap(), fault).unwrap(),
            1
        );
        let conflict = erase("first", vec![damaged]).await.unwrap();
        assert!(matches!(
            conflict.outcome,
            CommandOutcome::Refused(CommandRefusal::Conflict(_))
        ));
        assert!(conflict.refused.is_empty());
        let denied = erase("second", vec![intact, damaged, first]).await.unwrap();
        assert!(matches!(denied.outcome, CommandOutcome::Refused(_)));
        assert_eq!(
            denied.refused,
            [
                (damaged, EraseRefusal::Changed),
                (first, EraseRefusal::Gone)
            ]
        );
        assert_eq!(grant.used_bytes(), before);
        assert!(
            node.record(chat, damaged.hash)
                .unwrap()
                .unwrap()
                .damage
                .is_some()
        );
        assert!(node.record(chat, intact.hash).unwrap().is_some());
        let replay = erase("first", vec![first]).await.unwrap();
        assert!(matches!(
            replay.outcome,
            CommandOutcome::Done { replayed: true, .. }
        ));
        assert!(replay.refused.is_empty());
        for peer in &h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn erase_reaches_a_reader_before_either_missing_parent() {
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let chat = Channel.a();
        let open = h.send_app(0, Channel, START, totals).await;
        h.connect().await;
        h.drain(0).await;
        h.disconnect(&mut Trace::default()).await;
        let root = h.send_app(0, Channel, START, totals).await;
        let add = h.send_app(0, Channel, START, totals).await;
        // Both peers have changes for the same two originals. Only the
        // writer of the erase has ever seen those originals.
        let mut children = Vec::new();
        for writer in [1, 0] {
            for parent in [root, add] {
                let op = AppWrite {
                    root: Some(parent),
                    ..START
                };
                children.push(h.send_app(writer, Channel, op, totals).await);
            }
        }
        let mut following = Following::new(&h.peers[1].node);
        following.compare(Selection::Kind(3)).await;
        assert_eq!(ids(&following.kept), [open]);
        assert_eq!(following.previous.as_ref().unwrap().missing(), 2);
        let mut all = Following::new(&h.peers[1].node);
        all.compare(Selection::All).await;
        assert_eq!(all.kept.len(), 3);
        assert_eq!(all.previous.as_ref().unwrap().missing(), 0);
        let at = following.live.revision().unwrap();

        let clean = async |node: &Arc<Node>| {
            let package = package();
            let grant = node
                .watch_access()
                .unwrap()
                .grant_app(chat, package.clone(), 1)
                .unwrap();
            let answer = grant
                .erase_at(grant.reading().unwrap(), "clean".into(), vec![root, add])
                .await
                .unwrap();
            assert!(answer.refused.is_empty());
            assert_eq!(
                grant.used_bytes(),
                node.app_space(chat, &package, false).unwrap().0
            );
            (answer.outcome, grant.used_bytes())
        };
        let (first, bytes) = clean(&h.peers[0].node).await;
        let CommandOutcome::Done {
            event_id,
            replayed: false,
            ..
        } = first
        else {
            panic!("cleanup refused: {first:?}");
        };
        h.peers[0].node.shutdown().await.unwrap();
        h.reopen(0, None).await;
        let (again, counted) = clean(&h.peers[0].node).await;
        assert!(
            matches!(again, CommandOutcome::Done {event_id: e, replayed: true, ..} if e == event_id)
        );
        assert_eq!(counted, bytes);
        h.connect().await;
        stream::settle(&h, |_| true).await;
        assert_ne!(at, following.live.revision().unwrap());
        following.compare(Selection::Kind(3)).await;
        assert_eq!(following.previous.as_ref().unwrap().missing(), 0);
        assert_eq!(ids(&following.kept), [open]);
        all.compare(Selection::All).await;
        assert_eq!(all.kept, following.kept);
        for peer in &h.peers {
            let node = &peer.node;
            let page = records(&node.app_chunks(chat), Selection::All, None).await;
            assert_eq!(ids(&page.changes), [open]);
            assert!(page.targets.is_empty());
            assert!(matches!(page.result, Ok(Update::Ready(_))));
            check(node, open, &[]);
            for id in [root, add] {
                assert_eq!(node.app_preview(chat, id).unwrap(), Preview::Erased);
                assert!(node.record(chat, id.hash).unwrap().is_none());
            }
            for id in &children {
                assert!(node.record(chat, id.hash).unwrap().is_some());
            }
        }
        for peer in &h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn protected_parents_bring_back_earlier_changes_on_live_readers() {
    use lalia_core::sync::{Action, Config, Incoming, Plaintext};
    use lalia_node::sync::app_writer::{AppRefuse, Limits as Allowance};
    use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody, Erase, sign_encrypted_entry};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let chat = Channel.a();
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let start = h.send_app(0, Channel, START, totals).await;
        let add = h.send_app(0, Channel, START, totals).await;
        // Another version of each parent is protected. Both repeat names
        // already erased by the first delivery, so neither adds a new name.
        let delayed = |original: Root, op: AppWrite| {
            let peer = &h.peers[0];
            let raw = peer.node.record(chat, original.hash).unwrap().unwrap().raw;
            let env = SignedEnvelope::from_bytes(&raw).unwrap();
            let mut body: EncryptedEntryBody = env.verify_and_decode(DOMAIN_ENTRY).unwrap();
            body.erase =
                Erase::new([(start.device, start.event), (add.device, add.event)]).unwrap();
            let envelope = sign_encrypted_entry(&seed_sk(peer.seed), &body).unwrap();
            let id = Root {
                hash: entry_envelope_hash(&envelope),
                ..original
            };
            assert_ne!(id, original);
            (
                id,
                Incoming {
                    envelope,
                    plaintext: Some(Plaintext::Opened(op.payload())),
                },
            )
        };
        let (root, first) = delayed(start, START);
        let (target, second) = delayed(add, START);
        let child = AppWrite {
            root: Some(root),
            stamp: START.stamp - 1,
            ..START
        };
        let change = AppWrite {
            root: Some(target),
            ..child
        };
        let early = h.send_app(1, Channel, child, totals).await;
        let foreign = h.send_app(0, Channel, child, totals).await;
        let reader = &h.peers[1].node;
        reader
            .acknowledge_readers(chat, ReaderKind::Records)
            .await
            .unwrap();
        let cleaner = reader
            .watch_access()
            .unwrap()
            .grant_limited(chat, package(), 1, Allowance { bytes: 1 })
            .unwrap();
        let mut following = Following::new(reader);
        let try_save = async |name: &str, page: &Applied| {
            let (saved, _) = cleaner
                .save_visible(
                    cleaner.reading().unwrap(),
                    name.into(),
                    original(),
                    page,
                    Some(&[]),
                )
                .await
                .unwrap();
            assert_eq!(
                saved.outcome,
                CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full))
            );
            saved.cleaned
        };
        // A missing original supplies no proof of erasure.
        following.compare(Selection::All).await;
        assert_eq!(ids(&following.kept), [early]);
        assert!(!try_save("before", following.previous.as_ref().unwrap()).await);
        assert!(reader.record(chat, early.hash).unwrap().is_some());
        let before = cleaner.used_bytes();
        let local = h.send_app(1, Channel, change, totals).await;
        cleaner.recount_observed(|| {}).unwrap();
        assert!(cleaner.used_bytes() > before);
        let tick = h.send_app(0, Channel, change, totals).await;
        let grant = h.peers[0]
            .node
            .watch_access()
            .unwrap()
            .grant_app(chat, package(), 1)
            .unwrap();
        let answer = grant
            .erase_at(grant.reading().unwrap(), "clean".into(), vec![start, add])
            .await
            .unwrap();
        assert!(matches!(
            answer.outcome,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        grant.revoke().unwrap();
        h.connect().await;
        stream::settle(&h, |_| true).await;
        h.disconnect(&mut Trace::default()).await;
        let reader = &h.peers[1].node;
        following.compare(Selection::All).await;
        assert!(following.kept.is_empty());
        for id in [root, target] {
            assert_eq!(reader.app_preview(chat, id).unwrap(), Preview::Erased);
        }
        // The erase proves both groups obsolete. Only this device's own
        // changes may be cleaned, even with no explicit offers.
        assert!(try_save("after", following.previous.as_ref().unwrap()).await);
        cleaner.revoke().unwrap();
        h.connect().await;
        stream::settle(&h, |_| true).await;
        h.disconnect(&mut Trace::default()).await;
        for peer in &h.peers {
            for id in [early, local] {
                assert!(peer.node.record(chat, id.hash).unwrap().is_none());
            }
            for id in [foreign, tick] {
                assert!(peer.node.record(chat, id.hash).unwrap().is_some());
            }
        }
        following.compare(Selection::All).await;
        assert!(following.kept.is_empty());

        let Peer {
            seed,
            core,
            model,
            node,
            now,
            ..
        } = h.peers.remove(0);
        node.shutdown().await.unwrap();
        drop(node);
        let mut store = lalia_core::CoreStore::open(
            core.clone(),
            Config {
                network: network(),
                service: seed_dev(SERVICE),
                local: id(seed),
                limits: Limits::default(),
            },
        )
        .unwrap();
        let committed = store
            .commit_tx_plan(&lalia_core::TxPlan {
                sync: Some(Action::Record {
                    audience: chat,
                    origin: None,
                    records: vec![first, second],
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            committed.sync.outcomes,
            [lalia_proto::sync::Outcome::Stored; 2]
        );
        store.release_writer().unwrap();
        drop(store);
        let mut peer = Peer::open(seed, core, now).await;
        peer.model = model;
        h.peers.insert(0, peer);
        h.connect().await;
        stream::settle(&h, |_| true).await;
        following.compare(Selection::All).await;
        assert_eq!(following.kept.len(), 4);
        for peer in &h.peers {
            check(&peer.node, root, &[(foreign, child)]);
            check(&peer.node, target, &[(tick, change)]);
            let page = records(&peer.node.app_chunks(chat), Selection::All, None).await;
            assert_eq!(page.targets.len(), 2);
            for id in [root, target] {
                assert!(ids(&page.targets).contains(&id));
            }
            assert!(matches!(page.result, Ok(Update::Ready(_))));
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn signed_space_survives_replacement_restart_and_reinstall() {
    use lalia_node::sync::app_writer::{AppRefuse, Limits};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let install = |node: &Arc<Node>, publisher, format, bytes| {
            node.watch_access().unwrap().grant_limited(
                Channel.a(),
                [[publisher; 32].as_slice(), b"a-1"].concat(),
                format,
                Limits { bytes },
            )
        };
        let limited = CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full));
        let fresh = |answer| {
            assert!(
                matches!(
                    answer,
                    CommandOutcome::Done {
                        replayed: false,
                        ..
                    }
                ),
                "{answer:?}"
            )
        };
        let node = &h.peers[0].node;
        node.acknowledge_readers(Channel.a(), ReaderKind::Records)
            .await
            .unwrap();
        assert!(install(node, 7, 1, 0).is_err());
        let old = install(node, 7, 1, 10_000).unwrap();
        let publish = counting(&old);
        let (answer, root) = old
            .click_at(old.reading().unwrap(), "first".into(), original())
            .await
            .unwrap();
        fresh(answer);
        publish().unwrap();
        let root = root.unwrap();
        let raw = node
            .observe_snapshot()
            .unwrap()
            .accepted_envelope(Channel.a(), root.device, root.event)
            .unwrap()
            .unwrap();
        let size = u64::try_from(lalia_proto::seal::signed_content_len(
            &SignedEnvelope::from_bytes(&raw).unwrap(),
        ))
        .unwrap();
        assert_eq!(old.used_bytes(), size);
        old.revoke().unwrap();
        let other = install(node, 8, 1, size).unwrap();
        assert_eq!(other.used_bytes(), 0);
        fresh(other.click("other".into(), original()).await.unwrap());
        other.revoke().unwrap();
        let update = install(node, 7, 2, 2 * size - 1).unwrap();
        assert_eq!(update.used_bytes(), size);
        assert_eq!(
            update.click("second".into(), original()).await.unwrap(),
            limited
        );
        assert_eq!(update.used_bytes(), size);
        assert!(update.allow_more(Limits { bytes: size }).is_err());
        update.allow_more(Limits { bytes: 2 * size }).unwrap();
        fresh(update.click("second".into(), original()).await.unwrap());
        assert_eq!(update.used_bytes(), 2 * size);
        assert!(matches!(
            update.click("second".into(), original()).await.unwrap(),
            CommandOutcome::Done { replayed: true, .. }
        ));
        assert_eq!(update.used_bytes(), 2 * size);
        node.shutdown().await.unwrap();
        h.reopen(0, None).await;
        let p = &h.peers[0];
        p.clock.set_ms(START.stamp - 1);
        let resumed = install(&p.node, 7, 2, 2 * size).unwrap();
        assert!(
            !p.node
                .reader_warning(Channel.a(), ReaderKind::Records)
                .unwrap()
                .ask()
        );
        assert_eq!(resumed.used_bytes(), 2 * size);
        assert_eq!(
            resumed.click("third".into(), original()).await.unwrap(),
            limited
        );
        resumed.revoke().unwrap();
        p.clock.set_ms(START.stamp + 86_399_999);
        let reinstall = install(&p.node, 7, 1, 2 * size).unwrap();
        assert_eq!(
            reinstall.click("third".into(), original()).await.unwrap(),
            limited
        );
        reinstall.revoke().unwrap();
        p.clock.set_ms(START.stamp + 3 * 86_400_000);
        let forward = install(&p.node, 7, 1, 2 * size).unwrap();
        p.clock.set_ms(START.stamp);
        assert_eq!(
            forward.click("rollback".into(), original()).await.unwrap(),
            limited
        );
        forward.revoke().unwrap();
        let fault = DiskCorruption::CorruptSyncRecord {
            audience_id: Channel.a(),
            id: root.hash,
            bytes: vec![0xff],
        };
        assert_eq!(
            corrupt_open_store(p.core.path.as_deref().unwrap(), fault).unwrap(),
            1
        );
        // An unreadable local save counts in full, even against a
        // package that never signed anything.
        for (publisher, expected) in [(7, 2 * size), (8, 2 * size), (9, size)] {
            let grant = install(&p.node, publisher, 1, expected).unwrap();
            assert_eq!(grant.used_bytes(), expected);
            assert_eq!(
                grant.click("full".into(), original()).await.unwrap(),
                limited
            );
            grant.revoke().unwrap();
        }
        // A count cannot publish damage. The ordinary verified reader can.
        assert!(matches!(
            p.node
                .app_preview(Channel.a(), root)
                .unwrap_err()
                .downcast_ref::<lalia_node::WindowReadError>(),
            Some(lalia_node::WindowReadError::StoreIntegrity(_))
        ));
        assert_eq!(
            p.node.app_preview(Channel.a(), root).unwrap(),
            Preview::Incomplete
        );
        assert!(
            p.node
                .record(Channel.a(), root.hash)
                .unwrap()
                .unwrap()
                .damage
                .is_some()
        );
        let withdrawn = install(&p.node, 7, 1, 2).unwrap();
        assert_eq!(withdrawn.used_bytes(), 2 * size, "forgot a withdrawn save");
        assert_eq!(
            withdrawn.click("full".into(), original()).await.unwrap(),
            limited
        );
        for peer in &h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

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
            let mut follow = Following::new(&h.peers[first].node);
            follow.compare(Selection::All).await;
            for i in [first, 1 - first] {
                h.later(features::Pick(u32::try_from(i).unwrap()), totals)
                    .await;
                follow.compare(Selection::All).await;
            }
            h.connect().await;
            h.drain(first).await;
            h.disconnect(trace).await;
            follow.compare(Selection::All).await;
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
            let live = h.peers[i].node.app_view(chat);
            let empty = live.revision().unwrap();
            let stream = h.peers[i].node.app_chunks(chat);
            let old = stream.revision().unwrap();
            let mut follow = Following::new(&h.peers[i].node);
            follow.compare(Selection::All).await;
            assert!(follow.kept.is_empty() && follow.previous.is_some());
            let root = h.send_app(i, Channel, START, totals).await;
            follow.compare(Selection::All).await;
            assert_eq!(ids(&follow.kept), [root]);
            let mut next_run = Following::new(&h.peers[i].node);
            next_run.previous = follow.previous.clone();
            let steps = next_run.compare(Selection::All).await;
            assert!(steps.contains(&Step::Page(0)) && !steps.contains(&Step::Root));
            let mut different = package();
            different.push(b'b');
            for (name, format) in [(package(), 2), (different, 1)] {
                let part = next_run
                    .live
                    .records(
                        next_run.live.revision().unwrap(),
                        name,
                        format,
                        Selection::All,
                        next_run.previous.take(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert!(part.reset && part.changes.is_empty() && part.targets.is_empty());
                next_run.previous = Some(ready(part));
                next_run.compare(Selection::All).await;
                assert_eq!(ids(&next_run.kept), [root]);
            }
            let opened = live.revision().unwrap();
            assert_ne!(opened, empty, "missed App arrival");
            assert!(
                stream
                    .records(old, package(), 1, Selection::All, None)
                    .await
                    .is_err(),
                "old question"
            );
            assert_eq!(live.revision().unwrap(), opened, "unchanged state");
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
            // The node here advances its rebuild only as the history runs
            // its jobs. An exposed pane must wait and then wake on completion.
            let showing = stream.baseline().unwrap();
            let grant = node
                .watch_access()
                .unwrap()
                .grant_app(chat, package(), 1)
                .unwrap();
            let counted = counting(&grant);
            node.rebuild(chat).await.unwrap();
            follow.compare(Selection::All).await;
            let rebuilding = stream.revision().unwrap();
            assert_ne!(rebuilding, showing, "missed rebuild");
            let preparing = records(&stream, Selection::All, None).await;
            assert!(matches!(preparing.result, Ok(Update::Preparing)));
            assert!(preparing.changes.is_empty() && preparing.targets.is_empty());
            use lalia_node::sync::app_writer::AppRefuse;
            assert_eq!(
                grant.click("during".into(), original()).await.unwrap(),
                CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable)),
                "a failed count has a definite answer"
            );
            let state = node.watch_state();
            h.finish(&[i]).await;
            counted().unwrap();
            assert_eq!(
                grant.used_bytes(),
                h.peers[i]
                    .node
                    .app_space(chat, &package(), false)
                    .unwrap()
                    .0
            );
            grant.revoke().unwrap();
            follow.compare(Selection::All).await;
            assert!(state.has_changed().unwrap(), "no wake after rebuild");
            let done = stream.revision().unwrap();
            assert_ne!(done, rebuilding, "missed end of rebuild");
            assert_eq!(ids(&follow.kept), [root]);
            assert_ne!(stream.baseline().unwrap(), done, "old exposure");
            let opened = live.revision().unwrap();
            let mut child = AppWrite {
                root: Some(root),
                body: None,
                stamp: START.stamp - time,
                size: 1023,
                shape: Shape::Ignorable,
            };
            let early = h.send_app(j, Channel, child, totals).await;
            let other = &h.peers[j].node;
            let mut waiting = Following::new(other);
            waiting.compare(Selection::Kind(3)).await;
            assert!(waiting.kept.is_empty());
            assert_eq!(waiting.previous.as_ref().unwrap().missing(), 1);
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
                follow.compare(Selection::All).await;
                waiting.compare(Selection::Kind(3)).await;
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
                follow.compare(Selection::All).await;
            }
            let current = live.revision().unwrap();
            assert_ne!(current, opened, "missed backdated changes");
            // Hiding drops the receiver and the last published continuation.
            let hidden = follow.hold(Selection::Linked(root), Step::Root);
            drop(hidden.answer);
            follow.previous = None;
            hidden.release.send(()).unwrap();
            follow.live.baseline().unwrap();
            let reopened = follow.compare(Selection::All).await;
            assert!(reopened.contains(&Step::Page(0)) && !reopened.contains(&Step::Root));
            let held = Hold::open(&stream, Step::Page(0));
            for word in ["ordinary", "chatcontrolword"] {
                h.post_text(i, Channel, word.into(), totals).await;
                assert!(
                    follow
                        .compare(Selection::All)
                        .await
                        .contains(&Step::Arrivals(1, 0))
                );
                assert_eq!(live.revision().unwrap(), current, "rescanned after Chat");
                let n = h.features.seen.of("repeated");
                h.features.repeat(&h.peers[i], 0).await;
                follow.compare(Selection::All).await;
                assert_eq!(h.features.seen.of("repeated"), n + 1);
                assert_eq!(live.revision().unwrap(), current, "rescanned after receipt");
            }
            held.release.send(()).unwrap();
            let mut answer = held.answer.await.unwrap().unwrap();
            assert!(matches!(answer.result, Ok(Update::Ready(_))));
            answer
                .changes
                .sort_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event));
            assert_eq!(answer.changes, follow.kept);
            assert_eq!(ids(&answer.targets), [root]);
            assert_eq!(held.steps.into_iter().collect::<Vec<_>>(), [Step::Closed]);
            let stale = Hold::open(&stream, Step::Closed);
            let node = h.peers[i].node.clone();
            let package = package();
            let grant = node
                .watch_access()
                .unwrap()
                .grant_app(chat, package.clone(), 1)
                .unwrap();
            let before = node.app_space(chat, &package, true).unwrap();
            assert_eq!(before.0, grant.used_bytes());
            let token = count_history(&node);
            let publish = counting(&grant);
            h.connect().await;
            h.drain(i).await;
            assert_eq!(
                count_history(&node),
                token,
                "foreign arrivals invalidated our count"
            );
            publish().unwrap();
            let after = node.app_space(chat, &package, true).unwrap();
            assert!(after.1 > before.1);
            assert_eq!(before.0, after.0);
            assert_eq!(after.0, grant.used_bytes());
            grant.revoke().unwrap();
            assert_ne!(live.revision().unwrap(), current, "missed foreign changes");
            stale.release.send(()).unwrap();
            assert!(
                stale.answer.await.is_err(),
                "published after foreign arrival"
            );
            h.disconnect(trace).await;
            follow.compare(Selection::All).await;
            waiting.compare(Selection::Kind(3)).await;
            h.restart(j, trace).await;
            h.finish(&[i, j]).await;
            for p in &h.peers {
                h.features.count(p, h.posts.values().map(|(w, _)| w));
                h.features.check(p, Personal.a(), &[chat], &BTreeSet::new());
                let node = &p.node;
                check(node, root, &expected);
                let page = records(&node.app_chunks(chat), Selection::Kind(3), None).await;
                assert_eq!(ids(&page.targets), [root]);
                assert_eq!(page.targets[0].item, START.shown(root.device));
                assert_eq!(page.changes.len(), expected.len() + 1);
                for &(id, op) in &expected {
                    let actual = page.changes.iter().find(|op| op.id == id).unwrap();
                    assert_eq!(actual.item, op.shown(id.device));
                }
                assert_eq!(ready(page).missing(), 3);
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
                let mut follow = Following::new(&h.peers[i].node);
                follow.compare(Selection::All).await;
                let id = h.send_app(i, Channel, unknown, totals).await;
                follow.compare(Selection::All).await;
                assert_eq!(ids(&follow.kept), [root], "unreadable row hid an original");
                let node = &h.peers[i].node;
                let raw = node.record(chat, id.hash).unwrap().unwrap();
                assert_eq!(raw.status, Status::Admitted);
                let other = [[8; 32].as_slice(), b"unrelated"].concat();
                let bytes = u64::try_from(lalia_proto::seal::signed_content_len(
                    &SignedEnvelope::from_bytes(&raw.raw).unwrap(),
                ))
                .unwrap();
                let grant = node
                    .watch_access()
                    .unwrap()
                    .grant_app(chat, other.clone(), 1)
                    .unwrap();
                assert_eq!(grant.used_bytes(), bytes, "{shape:?}");
                assert_eq!(node.app_space(chat, &other, true).unwrap(), (bytes, bytes));
                grant.revoke().unwrap();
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
                assert_eq!(
                    h.peers[j].node.app_space(chat, &other, true).unwrap(),
                    (0, 0)
                );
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
            let package = package();
            let length = |id: Root| {
                let record = h.peers[i].node.record(chat, id.hash).unwrap().unwrap();
                u64::try_from(lalia_proto::seal::signed_content_len(
                    &SignedEnvelope::from_bytes(&record.raw).unwrap(),
                ))
                .unwrap()
            };
            let (start_bytes, child_bytes) = (length(root), length(child));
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
            let mut follow = Following::new(&peer.node);
            follow.compare(Selection::Kind(3)).await;
            for (hash, restart) in [
                (root.hash, true),
                (child.hash, true),
                (root.hash, false),
                (child.hash, false),
            ] {
                check(&h.peers[j].node, root, &[(child, op)]);
                let bytes = if restart {
                    let bytes = h.corrupt(j, chat, hash).await;
                    assert!(follow.live.revision().is_err(), "followed a closed node");
                    follow = Following::new(&h.peers[j].node);
                    bytes
                } else {
                    let path = h.peers[j].core.path.as_deref().unwrap();
                    let bytes = vec![0xff];
                    let fault = DiskCorruption::CorruptSyncRecord {
                        audience_id: chat,
                        id: hash,
                        bytes: bytes.clone(),
                    };
                    assert_eq!(corrupt_open_store(path, fault).unwrap(), 1);
                    bytes
                };
                h.quiet.missing = Some((local, Channel, hash));
                let node = &h.peers[j].node;
                let bad = node.record(chat, hash).unwrap().unwrap();
                assert_eq!((bad.raw, bad.damage), (bytes, None));
                let remaining = if hash == root.hash {
                    child_bytes
                } else {
                    start_bytes
                };
                let grant = node
                    .watch_access()
                    .unwrap()
                    .grant_app(chat, package.clone(), 1)
                    .unwrap();
                assert_eq!(grant.used_bytes(), 0);
                assert_eq!(
                    node.app_space(chat, &package, true).unwrap(),
                    (0, remaining)
                );
                let view = node.app_view(chat);
                let good = view.revision().unwrap();
                let stale = Hold::at(&view, root, Step::Closed);
                let other = node.app_view(chat);
                let duplicate = Hold::at(&other, root, Step::Closed);
                let error = node.app_preview(chat, root).unwrap_err();
                assert!(matches!(
                    error.downcast_ref::<lalia_node::WindowReadError>(),
                    Some(lalia_node::WindowReadError::StoreIntegrity(_))
                ));
                assert!(node.record(chat, hash).unwrap().unwrap().damage.is_some());
                assert_eq!(
                    node.app_space(chat, &package, true).unwrap(),
                    (0, remaining)
                );
                let damaged = view.revision().unwrap();
                assert_ne!(damaged, good, "missed damage");
                assert_eq!(duplicate.finish().await.unwrap(), Preview::Incomplete);
                assert_eq!(view.revision().unwrap(), damaged, "duplicate damage");
                assert!(
                    !node.rebuilt_after_read(chat),
                    "duplicate started a rebuild"
                );
                assert_eq!(node.app_preview(chat, root).unwrap(), Preview::Incomplete);
                follow.compare(Selection::Kind(3)).await;
                if hash == root.hash {
                    assert!(follow.kept.is_empty());
                    assert_eq!(follow.previous.as_ref().unwrap().missing(), 1);
                } else {
                    assert_eq!(ids(&follow.kept), [root]);
                    assert_eq!(follow.previous.as_ref().unwrap().missing(), 0);
                }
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
                assert_eq!(
                    node.app_space(chat, &package, true).unwrap(),
                    (0, start_bytes + child_bytes)
                );
                grant.revoke().unwrap();
                assert_ne!(view.revision().unwrap(), damaged, "missed repair");
                follow.compare(Selection::Kind(3)).await;
                assert_eq!(follow.previous.as_ref().unwrap().missing(), 0);
                assert_eq!(follow.kept.len(), 2);
                assert!(ids(&follow.kept).contains(&child));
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
            // This time damage the author's copy. Restoring it must
            // release the conservative charge on the unrelated package.
            let other = [[8; 32].as_slice(), b"unrelated"].concat();
            let author = h.peers[i].seed;
            h.corrupt(i, chat, root.hash).await;
            h.quiet.missing = Some((author, Channel, root.hash));
            let node = &h.peers[i].node;
            assert!(matches!(
                node.app_preview(chat, root)
                    .unwrap_err()
                    .downcast_ref::<lalia_node::WindowReadError>(),
                Some(lalia_node::WindowReadError::StoreIntegrity(_))
            ));
            let grant = node
                .watch_access()
                .unwrap()
                .grant_app(chat, other.clone(), 1)
                .unwrap();
            assert_eq!(grant.used_bytes(), start_bytes);
            assert_eq!(
                node.app_space(chat, &package, true).unwrap(),
                (start_bytes + child_bytes, start_bytes + child_bytes)
            );
            h.peers[i].model.saved.remove(&(Channel, root.hash));
            h.hole(author, Channel, root.hash);
            h.connect().await;
            h.settle_edges(&[1], &[]).await;
            h.quiet.missing = None;
            h.drain(i).await;
            h.disconnect(trace).await;
            let node = &h.peers[i].node;
            check(node, root, &[(child, op)]);
            assert_eq!(node.app_space(chat, &other, true).unwrap(), (0, 0));
            grant.recount_observed(|| {}).unwrap();
            assert_eq!(grant.used_bytes(), 0);
            grant.revoke().unwrap();
            let view = h.peers[1].node.app_view(chat);
            let mut allowed = Following::new(&h.peers[0].node);
            allowed.compare(Selection::All).await;
            view.revision().unwrap();
            let earlier = Hold::at(&view, root, Step::Page(0));
            let late_view = h.peers[1].node.app_view(chat);
            let later = Hold::at(&late_view, root, Step::Open);
            let expected = h.peers[1].node.app_preview(chat, root).unwrap();
            let mut head = h.head.next();
            head.barred = Some((Channel, 2));
            h.service(head).await;
            let fresh = allowed.compare(Selection::All).await;
            assert!(fresh.contains(&Step::Page(0)) && !fresh.contains(&Step::Root));
            assert!(
                view.revision().is_err(),
                "old revision after loss of access"
            );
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
            assert!(holder.app_chunks(chat).baseline().is_err());
            let mut follow = Following::new(&h.peers[reader].node);
            follow.compare(Selection::All).await;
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
            follow.compare(Selection::All).await;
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
            let mut follow = Following::in_chat(reader, chat);
            follow.compare(Selection::All).await;
            assert_eq!(h.confirm(0, Group, 3).await, Confirmation::Saved);
            h.resume(2, Group, trace).await;
            h.settle_edges(&[2], &[]).await;
            let reader = &h.peers[2].node;
            let admitted = reader.record(chat, root.hash).unwrap().unwrap();
            assert_eq!(admitted.status, Status::Admitted);
            assert_eq!(admitted.raw, original.raw);
            check(reader, root, &[]);
            follow.compare(Selection::All).await;

            // Eligibility is checked at admission. This new device can
            // sign a time earlier than either its join or the root.
            let op = AppWrite {
                root: Some(root),
                stamp: START.stamp - back,
                ..START
            };
            let child = h.send_app(2, Group, op, totals).await;
            // Signing rotates this device's key. Let the connected peers
            // finish the resulting writes before comparing two snapshots.
            h.settle_edges(&[2], &[]).await;
            h.cut(2, trace).await;
            follow.compare(Selection::All).await;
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
                let mut follow = Following::in_chat(&h.peers[reader].node, room.a());
                follow.compare(Selection::All).await;
                h.cut(writer, trace).await;
                let signer = h.peers[writer].seed;
                h.service(h.head.next().revoke(signer)).await;
                h.finish(&[reader]).await;
                follow.compare(Selection::All).await;
                // Reopen the hub's rooms but hold its seal job until
                // the relay has finished, as in the limits histories.
                while ROOMS.iter().any(|&r| h.shares(0, r)) {
                    assert!(h.step(0).await);
                }
                h.only(reader).await;
                h.settle_edges(&[reader], &[0]).await;
                late.check(&h, reader, false);
                follow.compare(Selection::All).await;
                h.settle_edges(&[reader], &[]).await;
                late.check(&h, reader, true);
                follow.compare(Selection::All).await;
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
            let mut follow = Following::in_chat(&h.peers[2].node, chat);
            follow.compare(Selection::All).await;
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
            follow.compare(Selection::All).await;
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
        for as_chat in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            worker::run(async {
                let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
                let totals = &mut Seen::default();
                let chat = Channel.a();
                h.post_text(i, Channel, "before copy".into(), totals).await;
                h.restore(Copy(i), trace, totals).await;
                let start = AppWrite {
                    body: Some(AppBody::Record(70)),
                    ..START
                };
                let old = h.send_app(i, Channel, start, totals).await;
                h.connect().await;
                h.drain(i).await;
                h.disconnect(trace).await;
                let op = AppWrite {
                    root: Some(old),
                    ..START
                };
                let child = h.send_app(j, Channel, op, totals).await;
                let group = h.send_app(j, Channel, start, totals).await;
                let settlement = AppWrite {
                    root: Some(group),
                    body: Some(AppBody::Link(old)),
                    ..START
                };
                h.send_app(j, Channel, settlement, totals).await;
                let check_link = |node: &Node, expected| {
                    let Preview::Read { children, .. } = node.app_preview(chat, group).unwrap()
                    else {
                        panic!("missing settlement")
                    };
                    assert_eq!(children.len(), 1);
                    assert_eq!(children[0].links, [expected]);
                };
                check_link(&h.peers[j].node, Some(old));
                let mut follow = Following::new(&h.peers[j].node);
                follow.check(old).await;
                assert_eq!(follow.kept.len(), 2);
                assert!(ids(&follow.kept).contains(&child));
                let package = package();
                let space = |node: &Node| node.app_space(chat, &package, true).unwrap();
                let (local, both) = space(&h.peers[j].node);
                assert!(both > local && local > 0);
                let grant = h.peers[j]
                    .node
                    .watch_access()
                    .unwrap()
                    .grant_app(chat, package.clone(), 1)
                    .unwrap();
                let token = count_history(&h.peers[j].node);
                let publish = counting(&grant);
                let live = h.peers[j].node.app_view(chat);
                let before = live.revision().unwrap();
                h.restore(PutBack(i), trace, totals).await;
                // The restored device will sign with a higher sequence. Chat
                // traffic on either side cannot invalidate an App preview.
                for n in 0..posts {
                    for k in [i, j] {
                        h.post_text(k, Channel, format!("after copy {n}"), totals)
                            .await;
                        check_root(&h.peers[j].node, old, start, &[(child, op)]);
                        follow.check(old).await;
                    }
                }
                let changed = AppWrite {
                    body: Some(AppBody::Record(71)),
                    ..START
                };
                let post = features::post((chat, h.peers[i].message(old.event)), "instead".into());
                let ask = if as_chat {
                    Ask::Again(&post, false)
                } else {
                    Ask::App(&changed)
                };
                let (new, release) = h.replace_app(i, old, ask, totals).await;
                if !as_chat {
                    check_root(&h.peers[i].node, new, changed, &[]);
                }
                check_root(&h.peers[j].node, old, start, &[(child, op)]);
                check_link(&h.peers[j].node, Some(old));
                assert_eq!(live.revision().unwrap(), before, "ordinary arrivals");
                release.cancel();
                h.drain(i).await;
                h.disconnect(trace).await;
                assert_ne!(live.revision().unwrap(), before, "missed replacement");
                assert_eq!(
                    count_history(&h.peers[j].node),
                    token,
                    "foreign displacement invalidated our count"
                );
                publish().unwrap();
                assert_eq!(grant.used_bytes(), local, "foreign displacement");
                grant.revoke().unwrap();
                follow.check(old).await;
                assert!(follow.kept.is_empty() && follow.previous.is_none());
                let missing = records(&follow.cold, Selection::Linked(old), None).await;
                assert!(matches!(missing.result, Ok(Update::Missing)));
                follow.compare(Selection::All).await;
                assert!(ids(&follow.kept).contains(&child));
                assert!(!ids(&follow.kept).contains(&old));
                if !as_chat {
                    follow.check(new).await;
                    assert_eq!(ids(&follow.kept), [new]);
                    assert_eq!(follow.previous.as_ref().unwrap().missing(), 1);
                }
                let (replaced, total) = space(&h.peers[j].node);
                assert_eq!(replaced, local);
                assert_eq!(total, local + space(&h.peers[i].node).0);
                assert_eq!(total == local, as_chat);
                for p in &h.peers {
                    check_link(&p.node, None);
                    assert_eq!(p.node.app_preview(chat, old).unwrap(), Preview::Pending);
                    if !as_chat {
                        check_root(&p.node, new, changed, &[]);
                    }
                    for hash in [old.hash, new.hash, child.hash] {
                        assert!(p.node.record(chat, hash).unwrap().is_some());
                    }
                    p.node.shutdown().await.unwrap();
                }
                trace.observed("N", "App", "old root", "late original", "displaced");
            });
        }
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
            let start = AppWrite {
                body: Some(AppBody::Record(70)),
                ..START
            };
            let from = h.send_app(i, Channel, start, totals).await;
            let to = h.send_app(j, Channel, start, totals).await;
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
            let mut source = Following::new(&h.peers[j].node);
            let mut dest = Following::new(&h.peers[j].node);
            source.check(from).await;
            dest.check(to).await;
            assert_eq!(ids(&source.kept), [from]);
            assert_eq!(ids(&dest.kept), [to]);
            h.connect().await;
            h.drain(i).await;
            h.disconnect(trace).await;
            source.check(from).await;
            dest.check(to).await;
            assert_eq!(source.kept.len(), 2);
            assert!(
                source
                    .kept
                    .iter()
                    .any(|op| op.id == old && op.item.body.is_none())
            );
            assert_eq!(ids(&dest.kept), [to]);
            h.restore(PutBack(i), trace, totals).await;
            // Advance the writer's sequence past the old version.
            h.post_text(i, Channel, "after copy".into(), totals).await;
            let moved = AppWrite {
                root: Some(to),
                size,
                ..START
            };
            let (new, release) = h.replace_app(i, old, Ask::App(&moved), totals).await;
            check_root(&h.peers[i].node, from, start, &[]);
            check_root(&h.peers[i].node, to, start, &[(new, moved)]);
            check_root(&h.peers[j].node, from, start, &[(old, first)]);
            check_root(&h.peers[j].node, to, start, &[]);
            let view = h.peers[j].node.app_view(Channel.a());
            let before = view.revision().unwrap();
            let held = Hold::at(&view, from, Step::Page(0));
            let expected = h.peers[j].node.app_preview(Channel.a(), from).unwrap();
            release.cancel();
            h.drain(j).await;
            h.disconnect(trace).await;
            assert_eq!(held.finish().await.unwrap(), expected, "mixed snapshots");
            assert_ne!(view.revision().unwrap(), before, "missed move");
            source.check(from).await;
            dest.check(to).await;
            assert_eq!(ids(&source.kept), [from]);
            assert_eq!(dest.kept.len(), 2);
            assert!(ids(&dest.kept).contains(&new));
            check_root(&h.peers[j].node, to, start, &[(new, moved)]);
            h.restart(j, trace).await;
            h.finish(&[i, j]).await;
            for p in &h.peers {
                check_root(&p.node, from, start, &[]);
                check_root(&p.node, to, start, &[(new, moved)]);
                let page = records(&p.node.app_chunks(Channel.a()), Selection::All, None).await;
                assert_eq!(ids(&page.targets), [to]);
                assert_eq!(page.targets[0].item, start.shown(to.device));
                assert!(ids(&page.changes).contains(&new));
                assert!(!ids(&page.changes).contains(&old));
                assert!(matches!(page.result, Ok(Update::Ready(_))));
                for hash in [old.hash, new.hash] {
                    assert!(p.node.record(Channel.a(), hash).unwrap().is_some());
                }
            }
            for p in &h.peers {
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
            let live = node.app_chunks(chat);
            let before = live.revision().unwrap();
            peer.fail(0, 1);
            let refused = node.app_preview(chat, root).unwrap_err();
            assert!(matches!(
                refused.downcast_ref::<lalia_node::WindowReadError>(),
                Some(lalia_node::WindowReadError::Store(_))
            ));
            assert_eq!(peer.failures(), failures + 1);
            // Reporting damage invalidates a drawing immediately. The
            // failed withdrawal must still leave all three records intact.
            assert_ne!(live.revision().unwrap(), before, "missed read damage");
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
                    let previous = live.revision().unwrap();
                    assert!(node.app_preview(chat, root).is_err());
                    assert_ne!(live.revision().unwrap(), previous, "withdrawal committed");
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
            let mut follow = Following::new(&h.peers[i].node);
            follow.compare(Selection::All).await;
            for _ in 0..64 {
                h.send_app(i, Channel, START, totals).await;
                follow.compare(Selection::All).await;
            }
            let last = h.send_app(i, Channel, START, totals).await;
            let held = follow.hold(Selection::All, Step::Closed);
            let latest = follow.live.records(
                follow.live.revision().unwrap(),
                package(),
                1,
                Selection::Kind(3),
                follow.previous.clone(),
            );
            held.release.send(()).unwrap();
            assert!(held.answer.await.is_err());
            let answer = latest.await.unwrap().unwrap();
            assert!(answer.reset);
            assert_eq!(answer.changes.len(), 66);
            assert!(ids(&answer.changes).contains(&last));
            let update = collect(&follow.live, answer, &mut follow.kept).await;
            let Update::Ready(applied) = update else {
                panic!("superseding records query failed")
            };
            follow.previous = Some(applied);
            follow.compare(Selection::Kind(3)).await;
            // Observe the locks with the other drivers idle and no Links.
            h.files_done().await;
            h.quiet().await;
            let node = &h.peers[i].node;
            let view = Arc::new(node.app_view(Channel.a()));
            let expected = node.app_preview(Channel.a(), last).unwrap();
            // A dropped receiver cannot release a transaction that is still
            // on the reader thread. Its replacement shares the same lane.
            let budget = Arc::new(tokio::sync::Semaphore::new(2));
            let lane = ReadLane::new(budget.clone());
            let a = node.app_view(Channel.a()).in_lane(lane.clone());
            let b = node
                .app_view(Channel.a())
                .in_lane(ReadLane::new(budget.clone()));
            let cancelled = Hold::at(&a, first, Step::Root);
            drop(a);
            assert!(cancelled.answer.await.is_err());
            assert_eq!(budget.available_permits(), 1);
            let other = Hold::at(&b, last, Step::Root);
            assert_eq!(budget.available_permits(), 0);
            let replacement = node.app_view(Channel.a()).in_lane(lane);
            let mut queued = replacement.ask(last);
            assert_eq!(other.finish().await.unwrap(), expected);
            // Both places are now accounted for by the original transaction
            // and this independent reader. The replacement cannot pass them.
            let other = Hold::at(&b, first, Step::Root);
            assert!(matches!(
                queued.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ));
            cancelled.release.send(()).unwrap();
            assert_eq!(queued.await.unwrap().unwrap(), expected);
            other.finish().await.unwrap();
            assert_eq!(budget.available_permits(), 2);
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
            let mut follow = Following::new(&h.peers[0].node);
            let mut delayed = Following::new(&h.peers[0].node);
            follow.compare(Selection::All).await;
            delayed.compare(Selection::All).await;
            for n in 1..=256 {
                let op = AppWrite {
                    root: Some(root),
                    stamp: START.stamp - if n == 256 { back } else { 0 },
                    size: if n == 255 { 1025 } else { 1024 },
                    ..START
                };
                let id = h.send_app(0, Channel, op, totals).await;
                follow.arrival(id, op).await;
                expected.push((id, op));
                if n >= 254 {
                    follow.compare(Selection::All).await;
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
            follow.compare(Selection::All).await;
            check_root(&h.peers[0].node, other, large, &[]);
            let mut roots = vec![other];
            for _ in 259..=512 {
                let id = h.send_app(0, Channel, START, totals).await;
                roots.push(id);
                follow.arrival(id, START).await;
            }
            follow.compare(Selection::All).await;
            check(&h.peers[0].node, root, &expected);
            let earlier = AppWrite {
                stamp: START.stamp - back,
                ..START
            };
            let first = h.send_app(0, Channel, earlier, totals).await;
            follow.compare(Selection::All).await;
            let due = h.peers[0].node.retry_due();
            assert_eq!(due, None);
            let answer = h.peers[0].node.app_preview(Channel.a(), root).unwrap();
            assert_eq!(answer, Preview::Incomplete, "App page budget");
            assert_eq!(h.peers[0].node.retry_due(), due, "budget scheduled a retry");
            let pane = h.peers[0].node.app_chunks(Channel.a());
            let stale = records(&pane, Selection::All, None)
                .await
                .result
                .err()
                .unwrap();
            let old = Hold::open(&pane, Step::Closed);
            roots.push(h.send_app(0, Channel, START, totals).await);
            follow.compare(Selection::All).await;
            let steps = delayed.compare(Selection::All).await;
            assert!(steps.contains(&Step::Arrivals(32, 32)));
            assert_eq!(delayed.kept, follow.kept);
            assert_eq!(follow.kept.len(), 514);
            old.release.send(()).unwrap();
            assert!(old.answer.await.is_err(), "mixed pages after change");
            assert!(
                old.steps.into_iter().next().is_none(),
                "continued stale read"
            );
            assert!(
                pane.resume(stale).await.is_err(),
                "resumed after an arrival"
            );
            let mut chunk = records(&pane, Selection::All, None).await;
            assert!(chunk.reset && chunk.result.is_err());
            let mut delivered = BTreeSet::new();
            let applied = loop {
                for op in chunk.changes {
                    assert!(delivered.insert(op.id.hash), "duplicate across chunks");
                }
                match chunk.result {
                    Ok(Update::Ready(page)) => break page,
                    Ok(Update::Preparing | Update::Incomplete | Update::Missing) => {
                        panic!("incomplete records history")
                    }
                    Err(next) => {
                        chunk = pane.resume(next).await.unwrap().unwrap();
                        assert!(!chunk.reset);
                    }
                }
            };
            roots.extend([first, root]);
            roots.extend(expected.iter().map(|(id, _)| *id));
            assert_eq!(delivered, roots.iter().map(|id| id.hash).collect());
            let unchanged = records(&pane, Selection::All, Some(applied)).await;
            assert!(
                !unchanged.reset && unchanged.changes.is_empty() && unchanged.targets.is_empty()
            );
            assert!(matches!(unchanged.result, Ok(Update::Ready(_))));
            let stale = records(&pane, Selection::All, None)
                .await
                .result
                .err()
                .unwrap();
            pane.baseline().unwrap();
            assert!(
                pane.resume(stale).await.is_err(),
                "resumed after cancellation"
            );

            // The first change is in the first chunk, its original beyond
            // the first turn. Supply the exact target now and stream the
            // original once in its own position, with no unrelated groups.
            let start = AppWrite {
                stamp: START.stamp + 1,
                body: Some(AppBody::Record(70)),
                ..START
            };
            let selected = h.send_app(0, Channel, start, totals).await;
            let edit = AppWrite {
                stamp: earlier.stamp - 1,
                root: Some(selected),
                body: Some(AppBody::Record(71)),
                ..START
            };
            let changed = h.send_app(0, Channel, edit, totals).await;
            for want in [Selection::Kind(70), Selection::Linked(selected)] {
                let first = records(&pane, want, None).await;
                assert!(first.reset);
                assert_eq!(ids(&first.changes), [changed]);
                assert_eq!(ids(&first.targets), [selected]);
                assert_eq!(first.targets[0].item, start.shown(selected.device));
                let last = pane
                    .resume(first.result.err().unwrap())
                    .await
                    .unwrap()
                    .unwrap();
                assert!(!last.reset);
                assert_eq!(last.changes, first.targets);
                assert!(last.targets.is_empty());
                assert_eq!(ready(last).missing(), 0);
            }
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "full", "backdated child", "overflow");
        });
    });
}
