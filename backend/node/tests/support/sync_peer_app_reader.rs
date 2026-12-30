//! A later writer sends ordinary signed entries. The expected references
//! come from the records at signing, before either reader opens a window.
use super::*;
use features::{AppBody, AppWrite, Shape};
use lalia_node::search::{Place, Words};
use lalia_node::sync::app_reader::{
    Applied, Chunk, Lists, Operation, Preview, ReadLane, Selection, Update, View, observe::Step,
};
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
struct Hold<T = Preview> {
    release: mpsc::Sender<()>,
    steps: mpsc::Receiver<Step>,
    answer: Reply<T>,
}

impl Hold {
    fn at(view: &View, root: Root, at: Step) -> Self {
        Self::pause(at, |visit| view.ask_observed(root, visit))
    }
}

impl Hold<Lists> {
    fn open(view: &View<Lists>, root: Root, at: Step) -> Self {
        Self::pause(at, |visit| {
            view.select_observed(view.revision().unwrap(), selection(Some(root)), visit)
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

fn set_target(op: &Operation) -> Option<Root> {
    let bytes = lalia_proto::app::Body::read(op.item.body.as_ref()?)?.data;
    let (target, _): (Root, bool) = lalia_proto::wire::decode(bytes).ok()?;
    Some(target)
}

fn set(root: Root, target: Root) -> AppWrite {
    AppWrite {
        root: Some(root),
        body: Some(AppBody::Set(target)),
        stamp: START.stamp - 1,
        ..START
    }
}

fn selection(open: Option<Root>) -> Selection {
    Selection {
        package: [[7; 32].as_slice(), b"a-1"].concat(),
        format: 1,
        named: false,
        open,
        after: None,
    }
}

async fn lists(view: &View<Lists>, want: Selection) -> Lists {
    let revision = view.revision().unwrap();
    let answer = view.select(revision, want).await.unwrap().unwrap();
    assert_eq!(view.revision().unwrap(), revision);
    answer
}

/// Keep the pane alive across the history, but rebuild the reference
/// answer from the first signed page every time.
struct Following {
    live: View<Update>,
    cold: View<Lists>,
    previous: Option<Arc<Applied>>,
}

// A package that keeps every input. Compare the streamed selection with
// the cold reader after a winner changes, disappears or comes back.
struct Keeping {
    view: View<Chunk>,
    applied: Option<Arc<Applied>>,
    kept: Vec<Operation>,
}

impl Keeping {
    fn new(node: &Arc<Node>) -> Self {
        Self {
            view: node.app_chunks(Channel.a()),
            applied: None,
            kept: vec![],
        }
    }

    async fn read(&mut self, root: Root) -> Chunk {
        let at = self.view.revision().unwrap();
        let chunk = self
            .view
            .begin(
                at,
                selection(Some(root)),
                self.applied.take(),
                Some(set_target),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(at, self.view.revision().unwrap());
        self.applied = chunk.result.as_ref().ok().expect("small history").1.clone();
        chunk
    }

    async fn check(&mut self, cold: &View<Lists>, root: Root) {
        let want = selection(Some(root));
        let at = self.view.revision().unwrap();
        let chunk = self.read(root).await;
        if chunk.reset {
            self.kept.clear();
        }
        let (mut answer, _) = chunk.result.ok().unwrap();
        self.kept.extend(chunk.changes);
        self.kept
            .sort_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event));
        if let Preview::Read {
            children,
            oversized,
            ..
        } = &mut answer.selected
        {
            *oversized |= self.kept.iter().any(|op| op.item.body.is_none());
            children.clone_from(&self.kept);
        } else {
            assert!(self.kept.is_empty());
        }
        assert_eq!(answer, lists(cold, want).await);
        assert_eq!(at, self.view.revision().unwrap());
    }
}

impl Following {
    fn new(node: &Arc<Node>) -> Self {
        Self::in_chat(node, Channel.a())
    }

    fn in_chat(node: &Arc<Node>, chat: AudienceId) -> Self {
        Self {
            live: node.app_updates(chat),
            cold: node.app_lists(chat),
            previous: None,
        }
    }

    async fn compare(&mut self, want: Selection) -> Vec<Step> {
        let revision = self.live.revision().unwrap();
        let (send, steps) = mpsc::channel();
        let (answer, next) = self
            .live
            .follow_observed(revision, want.clone(), self.previous.clone(), move |step| {
                send.send(step).unwrap();
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(answer, lists(&self.cold, want).await);
        assert_eq!(revision, self.live.revision().unwrap());
        assert_eq!(
            next.is_none(),
            matches!(answer.selected, Preview::Preparing | Preview::Incomplete)
        );
        self.previous = next;
        steps.into_iter().collect()
    }

    async fn check(&mut self, root: Root) -> Vec<Step> {
        self.compare(selection(Some(root))).await
    }

    fn hold(&self, want: Selection, at: Step) -> Hold<Update> {
        Hold::pause(at, |visit| {
            self.live.follow_observed(
                self.live.revision().unwrap(),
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
fn list_cleanup_runs_once_on_a_saving_press_and_keeps_the_winning_title() {
    use lalia_node::sync::app_writer::{AppAction, AppRefuse, AppValue, Limits};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let h = History::new(dir.path(), [START.stamp; 2], false).await;
        let node = &h.peers[0].node;
        let chat = Channel.a();
        let package = selection(None).package;
        let install = |bytes| {
            node.watch_access()
                .unwrap()
                .grant_limited(chat, package.clone(), 1, Limits { bytes })
                .unwrap()
        };
        let grant = install(1_000_000);
        node.acknowledge_readers(chat, ReaderKind::Lists)
            .await
            .unwrap();
        let (_, chosen) = grant
            .click_at(
                grant.reading().unwrap(),
                "start".into(),
                AppAction::titled("Picnic".into()).unwrap(),
            )
            .await
            .unwrap();
        let root = chosen.unwrap();
        let add = |text: String| AppAction::Apply {
            root,
            target: None,
            kind: 1,
            value: AppValue::Text(text),
        };
        let original = |outcome| {
            let CommandOutcome::Done {
                device,
                event_id,
                replayed: false,
                ..
            } = outcome
            else {
                panic!("expected a fresh write: {outcome:?}");
            };
            let raw = node
                .observe_snapshot()
                .unwrap()
                .accepted_envelope(chat, device, event_id)
                .unwrap()
                .unwrap();
            Root {
                audience: chat,
                device,
                event: event_id,
                hash: entry_envelope_hash(&SignedEnvelope::from_bytes(&raw).unwrap()),
            }
        };
        let mut adds = Vec::new();
        let mut removes = Vec::new();
        let mut titles = Vec::new();
        for i in 0..25 {
            // Put the two losing names after the first eight Add/Remove
            // pairs, so the third cleanup has to choose them both.
            if i == 8 {
                for title in ["First", "Second", "Saturday"] {
                    let rename = AppAction::rename(root, title.into()).unwrap();
                    titles.push(original(grant.click(title.into(), rename).await.unwrap()));
                }
            }
            let id = original(
                grant
                    .click(format!("add{i}"), add("x".repeat(900)))
                    .await
                    .unwrap(),
            );
            adds.push(id);
            let remove = AppAction::Apply {
                root,
                target: Some(Box::new(id)),
                kind: 3,
                value: AppValue::None,
            };
            removes.push(original(
                grant.click(format!("remove{i}"), remove).await.unwrap(),
            ));
        }
        let cold = node.app_lists(chat);
        let want = Selection {
            named: true,
            ..selection(Some(root))
        };
        let present = |id: Root| node.record(chat, id.hash).unwrap().is_some();
        let used = grant.used_bytes();
        grant.revoke().unwrap();
        // At 80%, reading may not sign. Of 27 candidates the first
        // eight are Adds. Their Removes have to wait.
        let grant = install(used + used / 4);
        let reading = grant.reading().unwrap();
        assert_eq!(
            lists(&cold, want.clone()).await.title.as_deref(),
            Some("Saturday")
        );
        assert_eq!(grant.used_bytes(), used);
        assert!(adds.iter().chain(&removes).copied().all(present));
        let action = add("bread".into());
        let (saved, _) = grant
            .save_press(reading, "press".into(), action.clone(), true)
            .await
            .unwrap();
        assert!(saved.cleaned);
        let bread = original(saved.outcome);
        assert!(present(bread));
        assert!(adds[..8].iter().all(|&id| !present(id)));
        assert!(
            adds[8..]
                .iter()
                .chain(&removes)
                .chain(&titles)
                .copied()
                .all(present)
        );
        let after = grant.used_bytes();
        assert_eq!(node.app_space(chat, &package, false).unwrap().0, after);
        assert!(after < used);
        grant.revoke().unwrap();
        // A recovered press at a full allowance cannot clean a second batch.
        let grant = install(1);
        let save =
            |id: &str, action| grant.save_press(grant.reading().unwrap(), id.into(), action, true);
        let (replay, _) = save("press", action).await.unwrap();
        assert!(matches!(
            replay.outcome,
            CommandOutcome::Done { replayed: true, .. }
        ));
        assert!(!replay.cleaned);
        assert_eq!(grant.used_bytes(), after);
        assert!(removes.iter().copied().all(present));
        let (partial, _) = save("more", add("tea".into())).await.unwrap();
        assert!(partial.cleaned);
        assert_eq!(
            partial.outcome,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full))
        );
        assert!(removes[..8].iter().all(|&id| !present(id)));
        assert!(removes[8..].iter().chain(&adds[8..]).copied().all(present));
        assert!(grant.used_bytes() < after);
        assert_eq!(
            grant.used_bytes(),
            node.app_space(chat, &package, false).unwrap().0
        );
        assert_eq!(
            lists(&cold, want.clone()).await.title.as_deref(),
            Some("Saturday")
        );
        assert!(titles.iter().copied().all(present));
        let choices = Selection {
            open: None,
            ..want.clone()
        };
        let mut picker = Following::new(node);
        let mut pane = Following::new(node);
        picker.compare(choices.clone()).await;
        pane.compare(want.clone()).await;
        let before_titles = grant.used_bytes();
        let (partial, _) = save("next", add("milk".into())).await.unwrap();
        assert!(partial.cleaned);
        assert_eq!(
            partial.outcome,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full))
        );
        assert!(!present(titles[0]) && !present(titles[1]));
        assert!(present(titles[2]) && present(root) && present(bread));
        assert!(adds[8..14].iter().all(|&id| !present(id)));
        assert!(adds[14..].iter().chain(&removes[8..]).copied().all(present));
        assert!(grant.used_bytes() < before_titles);
        assert_eq!(
            grant.used_bytes(),
            node.app_space(chat, &package, false).unwrap().0
        );
        picker.compare(choices.clone()).await;
        pane.compare(want.clone()).await;
        let starts = lists(&cold, choices).await.choices;
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0].id, root);
        assert_eq!(starts[0].title.as_deref(), Some("Saturday"));
        assert_eq!(lists(&cold, want).await.title, starts[0].title);
        // With room for both, a disk refusal on the first commit must
        // stop the press. A refusal on the second leaves the first intact.
        let before = grant.used_bytes();
        grant.revoke().unwrap();
        let grant = install(before + before / 4);
        for index in [0, 1] {
            let commits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            node.set_store_fault(lalia_node::StoreFault::CommitHook {
                fail_at: Some(index),
                counter: commits.clone(),
            });
            let rename = AppAction::rename(root, "Sunday".into()).unwrap();
            let (failed, _) = grant
                .save_press(
                    grant.reading().unwrap(),
                    format!("disk{index}"),
                    rename,
                    true,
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
                assert!(adds[14..].iter().chain(&removes[8..]).copied().all(present));
            }
        }
        assert!(
            removes[8..14]
                .iter()
                .chain(&adds[14..16])
                .all(|&id| !present(id))
        );
        assert!(
            adds[16..]
                .iter()
                .chain(&removes[14..])
                .copied()
                .all(present)
        );
        assert!(grant.used_bytes() < before);
        assert_eq!(
            grant.used_bytes(),
            node.app_space(chat, &package, false).unwrap().0
        );
        let check = Selection {
            named: true,
            ..selection(Some(root))
        };
        assert_eq!(
            lists(&cold, check.clone()).await.title.as_deref(),
            Some("Saturday")
        );
        pane.compare(check).await;
        grant.revoke().unwrap();
        for peer in h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn named_start_and_renames_agree_in_the_picker_and_open_list() {
    use lalia_node::sync::app_writer::{AppAction, AppRefuse};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let chat = Channel.a();
        let named = |open| Selection {
            named: true,
            ..selection(open)
        };
        let author = h.peers[0].node.clone();
        let friend = h.peers[1].node.clone();
        let grant = |node: &Arc<Node>| {
            node.watch_access()
                .unwrap()
                .grant_app(chat, named(None).package, 1)
                .unwrap()
        };
        let owner = grant(&author);
        let start = |name: &str| AppAction::titled(name.into()).unwrap();
        assert_eq!(
            owner.click("one".into(), start("Picnic")).await.unwrap(),
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Readers))
        );
        author
            .acknowledge_readers(chat, ReaderKind::Lists)
            .await
            .unwrap();
        for bad in ["", "   ", "one\ntwo", "one\u{2028}two", &"é".repeat(129)] {
            assert!(AppAction::titled(bad.into()).is_none());
        }
        let reading = owner.reading().unwrap();
        let (_, chosen) = owner
            .click_at(reading, "one".into(), start("Picnic"))
            .await
            .unwrap();
        let root = chosen.unwrap();
        let mut picker = Following::new(&author);
        let mut pane = Following::new(&author);
        picker.compare(named(None)).await;
        pane.compare(named(Some(root))).await;
        assert_eq!(
            lists(&picker.cold, named(None)).await.choices[0]
                .title
                .as_deref(),
            Some("Picnic")
        );
        assert_eq!(
            lists(&pane.cold, named(Some(root))).await.title.as_deref(),
            Some("Picnic")
        );
        assert!(AppAction::rename(root, " ".into()).is_none());
        h.connect().await;
        stream::settle(&h, |_| true).await;
        h.disconnect(&mut Trace::default()).await;
        let other = grant(&friend);
        // Both members rename offline. Signed order on both readers
        // determines the winner, irrespective of the order of delivery.
        for (writer, name) in [(&other, "Tuesday"), (&owner, "Saturday")] {
            let action = AppAction::rename(root, name.into()).unwrap();
            assert!(matches!(
                writer.click("title".into(), action).await.unwrap(),
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ));
        }
        picker.compare(named(None)).await;
        pane.compare(named(Some(root))).await;
        h.connect().await;
        stream::settle(&h, |_| true).await;
        let Preview::Read { children, .. } = author.app_preview(chat, root).unwrap() else {
            panic!("missing raw list")
        };
        assert_eq!(children.len(), 2);
        let name = |op: &Operation| {
            if op.id.device == root.device {
                "Saturday"
            } else {
                "Tuesday"
            }
        };
        for winner in [1, 0] {
            picker.compare(named(None)).await;
            pane.compare(named(Some(root))).await;
            for node in [&author, &friend] {
                let cold = node.app_lists(chat);
                let choices = lists(&cold, named(None)).await.choices;
                assert_eq!(choices.len(), 1);
                assert_eq!(choices[0].id, root);
                assert_eq!(choices[0].title.as_deref(), Some(name(&children[winner])));
                let open = lists(&cold, named(Some(root))).await;
                assert_eq!(open.title, choices[0].title);
                assert!(
                    matches!(open.selected,Preview::Read { children, .. } if children.is_empty())
                );
                assert_eq!(lists(&cold, selection(None)).await.choices[0].title, None);
            }
            let target = children[winner].id;
            let writer = if target.device == root.device {
                &owner
            } else {
                &other
            };
            let answer = writer
                .erase_at(writer.reading().unwrap(), "erase".into(), vec![target])
                .await
                .unwrap();
            assert!(matches!(
                answer.outcome,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ));
            stream::settle(&h, |_| true).await;
        }
        picker.compare(named(None)).await;
        pane.compare(named(Some(root))).await;
        assert_eq!(
            lists(&pane.cold, named(Some(root))).await.title.as_deref(),
            Some("Picnic")
        );
        owner.revoke().unwrap();
        other.revoke().unwrap();
        author.shutdown().await.unwrap();
        friend.shutdown().await.unwrap();
    });
}

use lalia_node::sync::app_reader::dated::{Calendar, Change, Month, Page, Range};
use lalia_proto::app::dated::{FORMAT, Interval};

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

async fn observed(view: &Calendar, first: i64, next: i64) -> (Month, Vec<Step>) {
    let (send, steps) = mpsc::channel();
    let read = view.month_observed(view.revision().unwrap(), range(first, next), move |step| {
        send.send(step).unwrap();
    });
    let Page::Ready(month) = read.await.unwrap().unwrap() else {
        panic!("expected a complete dated page")
    };
    (month, steps.into_iter().collect())
}

async fn show(view: &Calendar, first: i64, next: i64) -> Month {
    observed(view, first, next).await.0
}

#[test]
fn dated_damage_leaves_the_other_events_editable_on_both_peers() {
    use lalia_proto::app::dated::{CREATE, EDIT, Entry};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let chat = Channel.a();
        let package = || [[8; 32].as_slice(), b"dates"].concat();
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
        let local = author.dated_entries(chat, package());
        let remote = friend.dated_entries(chat, package());
        for view in [&local, &remote] {
            let month = show(view, 0, 31).await;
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
            .grant_app(chat, package(), FORMAT)
            .unwrap();
        let reading = grant.reading().unwrap();
        let edit = |create| Change::Save {
            create: Some(create),
            interval: range(1, 2).days,
            fields: &["Coffee"],
        };
        let before = show(&remote, 0, 31).await;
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
        let after = show(&remote, 0, 31).await;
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
        let latest = show(&remote, 0, 31).await;
        assert!(
            grant
                .save_dated(reading, "again".into(), &latest, Change::Remove(damaged))
                .await
                .is_err()
        );
        h.connect().await;
        stream::settle(&h, |_| true).await;
        for (node, view) in [(&author, &local), (&friend, &remote)] {
            let cold = node.dated_entries(chat, package());
            for calendar in [view, &cold] {
                let month = show(calendar, 0, 31).await;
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
    use lalia_node::sync::app_writer::{AppAction, AppRefuse};
    use lalia_proto::app::dated::Entry;

    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let chat = Channel.a();
        let author = h.peers[0].node.clone();
        let friend = h.peers[1].node.clone();
        let package = || [[8; 32].as_slice(), b"dates"].concat();
        let grant = |node: &Arc<Node>| {
            node.watch_access()
                .unwrap()
                .grant_app(chat, package(), FORMAT)
                .unwrap()
        };
        let owner = grant(&author);
        let reading = owner.reading().unwrap();
        let view = author.dated_entries(chat, package());
        let (january, cold) = observed(&view, 0, 31).await;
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
            .acknowledge_readers(chat, ReaderKind::Lists)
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
        let unrelated = author.dated_entries(chat, [[9; 32].as_slice(), b"dates"].concat());
        let wrong = show(&unrelated, 0, 31).await;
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
        assert!(
            owner
                .click_at(
                    reading,
                    "raw".into(),
                    AppAction::Record {
                        root: Some(root),
                        kind: 2,
                        data: vec![],
                        links: vec![]
                    }
                )
                .await
                .is_err()
        );
        assert!(matches!(
            owner
                .save_dated(reading, "one".into(), &january, add())
                .await
                .unwrap()
                .0,
            CommandOutcome::Done { replayed: true, .. }
        ));
        assert_eq!(owner.used_bytes(), size);
        let (jan, arrivals) = observed(&view, 0, 31).await;
        assert!(arrivals.contains(&Step::Arrivals(1, 1)));
        assert_eq!(jan.events()[0].create, root);
        let (february, steps) = observed(&view, 31, 59).await;
        assert_eq!(february.events(), jan.events());
        assert!(!steps.contains(&Step::Page(0)));
        assert_eq!(steps.iter().filter(|&&s| s == Step::Root).count(), 1);
        // Cancel a read while it fetches the displayed fields. The next
        // month can reuse the projection without reading this event again.
        let at = view.revision().unwrap();
        let held = Hold::pause(Step::Root, |visit| {
            view.month_observed(at, range(0, 31), visit)
        });
        let (send, steps) = mpsc::channel();
        let march = view.month_observed(at, range(59, 90), move |step| {
            send.send(step).unwrap();
        });
        assert!(held.answer.await.is_err());
        held.release.send(()).unwrap();
        assert!(matches!(march.await.unwrap().unwrap(), Page::Ready(m) if m.events().is_empty()));
        assert!(
            !steps
                .into_iter()
                .any(|s| matches!(s, Step::Root | Step::Page(_)))
        );
        h.connect().await;
        stream::settle(&h, |_| true).await;
        h.disconnect(&mut Trace::default()).await;
        // Sync advanced the author's history even though the event is
        // unchanged. An old drawing cannot authorize the offline edit.
        let offline = show(&view, 0, 31).await;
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
        let remote = friend.dated_entries(chat, package());
        let their_jan = show(&remote, 0, 31).await;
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
        assert!(show(&remote, 0, 31).await.events().is_empty());
        let feb = show(&remote, 31, 59).await;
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
        for (node, live) in [(&author, &view), (&friend, &remote)] {
            let cold = node.dated_entries(chat, package());
            for calendar in [live, &cold] {
                assert!(show(calendar, 0, 31).await.events().is_empty());
                assert!(show(calendar, 31, 59).await.events().is_empty());
            }
            let Preview::Read { children, .. } = node.app_preview(chat, root).unwrap() else {
                panic!("Remove must keep the signed history")
            };
            assert_eq!(children.len(), 3);
        }
        owner.revoke().unwrap();
        other.revoke().unwrap();
        let latest = show(&view, 0, 31).await;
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
fn named_renames_stay_out_of_reduction_even_when_targeted() {
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let root = h.send_app(0, Channel, START, totals).await;
        let rename = AppWrite {
            body: Some(AppBody::Title("Saturday")),
            root: Some(root),
            ..START
        };
        let title = h.send_app(0, Channel, rename, totals).await;
        let change = h.send_app(0, Channel, set(root, title), totals).await;
        for named in [false, true] {
            let stream = h.peers[0].node.app_chunks(Channel.a());
            let want = Selection {
                named,
                ..selection(Some(root))
            };
            let chunk = stream
                .begin(stream.revision().unwrap(), want, None, Some(set_target))
                .await
                .unwrap()
                .unwrap();
            let (lists, _) = chunk.result.ok().unwrap();
            let changes: Vec<_> = chunk.changes.iter().map(|op| op.id).collect();
            let targets: Vec<_> = chunk.targets.iter().map(|op| op.id).collect();
            if named {
                assert_eq!(lists.title.as_deref(), Some("Saturday"));
                assert_eq!(changes, [change]);
                assert!(targets.is_empty());
            } else {
                assert_eq!(lists.title, None);
                assert_eq!(changes, [change, title]);
                assert_eq!(targets, [title]);
            }
        }
        for peer in h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn named_picker_finds_backdated_titles_on_each_page() {
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let mut picker = Following::new(&h.peers[0].node);
        let mut want = Selection {
            named: true,
            ..selection(None)
        };
        picker.compare(want.clone()).await;
        let mut roots = Vec::new();
        for n in 0..10 {
            let start = AppWrite {
                body: Some(AppBody::Title("Picnic")),
                stamp: START.stamp + n,
                ..START
            };
            roots.push(h.send_app(0, Channel, start, totals).await);
        }
        let rename = |id, name, offset| AppWrite {
            root: Some(id),
            body: Some(AppBody::Title(name)),
            stamp: START.stamp - offset,
            ..START
        };
        // All renames precede every Start in signed order. The two rows
        // on either side of the page boundary have different names.
        for op in [
            rename(roots[7], "Saturday", 2),
            rename(roots[8], "Sunday", 2),
            rename(roots[8], "Older", 3),
            rename(roots[7], "\n", 1),
            rename(
                Root {
                    hash: roots[8].hash,
                    ..roots[7]
                },
                "Wrong version",
                1,
            ),
        ] {
            h.send_app(0, Channel, op, totals).await;
        }
        picker.compare(want.clone()).await;
        let first = lists(&picker.cold, want.clone()).await;
        assert_eq!(
            first.choices.iter().map(|s| s.id).collect::<Vec<_>>(),
            roots[..8]
        );
        assert!(
            first.choices[..7]
                .iter()
                .all(|s| s.title.as_deref() == Some("Picnic"))
        );
        assert_eq!(first.choices[7].title.as_deref(), Some("Saturday"));
        want.after = Some(first.more.unwrap());
        picker.compare(want.clone()).await;
        let last = lists(&picker.cold, want.clone()).await;
        assert_eq!(
            last.choices.iter().map(|s| s.id).collect::<Vec<_>>(),
            roots[8..]
        );
        assert!(last.more.is_none());
        assert_eq!(last.choices[0].title.as_deref(), Some("Sunday"));
        assert_eq!(last.choices[1].title.as_deref(), Some("Picnic"));
        // A new arrival changes the title on the visible page in place.
        h.send_app(0, Channel, rename(roots[8], "Monday", 1), totals)
            .await;
        picker.compare(want.clone()).await;
        assert_eq!(
            lists(&picker.cold, want.clone()).await.choices[0]
                .title
                .as_deref(),
            Some("Monday")
        );
        want.open = Some(roots[7]);
        assert_eq!(
            lists(&picker.cold, want).await.title.as_deref(),
            Some("Saturday")
        );
        for p in h.peers {
            p.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn accepted_authorship_survives_a_rename_removal_and_restart() {
    use lalia_proto::roster::{RosterBody, sign_roster};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let item = AppWrite {
            body: Some(AppBody::Title("Expense")),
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
fn offline_links_become_available_only_for_the_same_signed_original() {
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let title = AppWrite {
            body: Some(AppBody::Title("Expense")),
            ..START
        };
        let late = h.send_app(1, Channel, title, totals).await;
        let group = h.send_app(0, Channel, title, totals).await;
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
        let mut records = vec![];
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
            records.push(h.send_app(0, Channel, item, totals).await);
        }
        let mut pane = Following::new(&h.peers[0].node);
        for joined in [false, true] {
            if joined {
                h.connect().await;
                h.drain(0).await;
            }
            pane.check(group).await;
            let Preview::Read { children, .. } =
                lists(&pane.cold, selection(Some(group))).await.selected
            else {
                panic!("settlements must not wait for expenses")
            };
            assert_eq!(children.len(), records.len());
            for child in children {
                assert!(records.contains(&child.id));
                let expected = if child.id == records[5] {
                    Some(different_format)
                } else {
                    (joined && child.id == records[0]).then_some(late)
                };
                assert_eq!(child.links, [expected]);
            }
        }
        for peer in h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn links_follow_exact_originals_without_joining_groups() {
    use lalia_node::sync::app_writer::AppAction;
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let h = History::new(dir.path(), [START.stamp; 2], false).await;
        let node = h.peers[0].node.clone();
        let chat = Channel.a();
        node.acknowledge_readers(chat, ReaderKind::Lists)
            .await
            .unwrap();
        let grant = node
            .watch_access()
            .unwrap()
            .grant_app(chat, selection(None).package, 1)
            .unwrap();
        let reading = grant.reading().unwrap();
        let mut originals = Vec::new();
        for n in 0..2 {
            originals.push(
                grant
                    .click_at(reading, format!("start-{n}"), AppAction::Start)
                    .await
                    .unwrap()
                    .1
                    .unwrap(),
            );
        }
        let mut pane = Following::new(&node);
        pane.compare(selection(None)).await;
        let picker = pane.previous.clone().unwrap();
        let choices = lists(&pane.cold, selection(None)).await.choices;
        let first = choices[0].id;
        let second = choices[1].id;
        assert!(originals.contains(&first) && originals.contains(&second));
        let save = |id: &str| grant.save_record(reading, id.into(), &picker, 71, vec![5], &[1, 0]);
        for bad in [&[2][..], &[0; 9]] {
            assert!(
                grant
                    .save_record(reading, "bad".into(), &picker, 71, vec![], bad)
                    .await
                    .is_err()
            );
        }
        let other = node
            .watch_access()
            .unwrap()
            .grant_app(chat, [[7; 32].as_slice(), b"other"].concat(), 1)
            .unwrap();
        assert!(matches!(
            other
                .save_record(
                    other.reading().unwrap(),
                    "foreign".into(),
                    &picker,
                    71,
                    vec![],
                    &[0]
                )
                .await
                .unwrap()
                .0,
            CommandOutcome::Refused(_)
        ));
        assert_eq!(other.used_bytes(), 0);
        other.revoke().unwrap();
        let linked = save("settle").await.unwrap().1.unwrap();
        assert!(matches!(
            save("stale").await.unwrap().0,
            CommandOutcome::Refused(_)
        ));
        assert!(matches!(
            save("settle").await.unwrap().0,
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
        pane.check(linked).await;
        let erased = grant
            .erase_at(reading, "gone".into(), vec![second])
            .await
            .unwrap();
        assert!(matches!(erased.outcome, CommandOutcome::Done { .. }));
        check(
            view.ask(linked).await.unwrap().unwrap(),
            vec![None, Some(first)],
        );
        pane.check(linked).await;
        grant.revoke().unwrap();
        for peer in h.peers {
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn a_click_is_bound_to_one_install_permission() {
    use lalia_node::sync::app_writer::{AppAction, AppRefuse, AppValue};
    use lalia_proto::app::{self, Cause};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let node = h.peers[1].node.clone();
        let access = node.watch_access().unwrap();
        let chat = Channel.a();
        let package = [[7; 32].as_slice(), b"list"].concat();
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
        let warning = || node.reader_warning(chat, ReaderKind::Lists).unwrap();
        assert_eq!(warning().unknown.len(), 1);
        assert_eq!(
            grant.click("one".into(), AppAction::Start).await.unwrap(),
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Readers))
        );
        assert!(warning().ask());
        assert_eq!(grant.used_bytes(), 0);
        node.acknowledge_readers(chat, ReaderKind::Lists)
            .await
            .unwrap();
        assert!(!warning().ask());
        assert!(node.reader_warning(chat, ReaderKind::Groups).unwrap().ask());
        assert!(
            node.reader_warning(Bridged.a(), ReaderKind::Lists)
                .unwrap()
                .ask()
        );
        assert!(
            h.peers[0]
                .node
                .reader_warning(chat, ReaderKind::Lists)
                .unwrap()
                .ask()
        );
        let (started, chosen) = grant
            .click_at(reading, "one".into(), AppAction::Start)
            .await
            .unwrap();
        let CommandOutcome::Done {
            device,
            event_id,
            replayed: false,
            ..
        } = started
        else {
            panic!("Start: {started:?}");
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
        assert_eq!(chosen, Some(root), "selected the wrong Start");
        let mut pane = Following::new(&node);
        let want = Selection {
            package: package.clone(),
            ..selection(Some(root))
        };
        pane.compare(want.clone()).await;
        let add = |text: String| AppAction::Apply {
            root,
            kind: 1,
            target: None,
            value: AppValue::Text(text),
        };
        let large = grant
            .click("two".into(), add("a".repeat(1022)))
            .await
            .unwrap();
        assert_eq!(
            large,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::TooLarge))
        );
        pane.compare(want.clone()).await;
        let cancelled = pane.hold(want.clone(), Step::Closed);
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
        let unpublished = pane.hold(want.clone(), Step::Closed);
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
        assert!(
            pane.compare(want.clone())
                .await
                .contains(&Step::Arrivals(1, 1))
        );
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
            .click_at(reading, "one".into(), AppAction::Start)
            .await
            .unwrap();
        assert_eq!(chosen, None, "exposed a Start after revocation");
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
        pane.compare(want.clone()).await;
        let mut head = h.head.next();
        head.barred = Some((Channel, 2));
        h.peers[1].hear(&head).await;
        assert!(pane.live.revision().is_err());
        assert!(
            matches!(
                again.click("four".into(), AppAction::Start).await.unwrap(),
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
                .click_at(before, "four".into(), AppAction::Start)
                .await
                .unwrap(),
            (denied, None),
            "a click crossed loss and restoration of read access"
        );
        assert!(!access.current());
        assert!(install().is_err(), "renewed obsolete observation");
        assert!(
            matches!(
                again.click("four".into(), AppAction::Start).await.unwrap(),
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
    use lalia_node::sync::app_writer::AppAction;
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
                .grant_app(chat, [[7; 32].as_slice(), b"list"].concat(), 1)
        };
        assert!(bridge.trust().unwrap().rights(id(4), chat).writes);
        assert!(install(&bridge).is_err(), "gave bridge a local writer");
        let warning = member.reader_warning(chat, ReaderKind::Lists).unwrap();
        assert_eq!(warning.unknown.len(), 1, "included the bridge");
        member
            .acknowledge_readers(chat, ReaderKind::Lists)
            .await
            .unwrap();
        let grant = install(&member).unwrap();
        let start = grant.click("start".into(), AppAction::Start).await.unwrap();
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
            grant.click("later".into(), AppAction::Start).await.unwrap(),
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
    use lalia_node::sync::app_writer::{AppAction, AppRefuse, Grant};
    async fn save(grant: &Arc<Grant>, id: String) {
        let result = grant.click(id, AppAction::Start).await.unwrap();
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
            node.acknowledge_readers(chat, ReaderKind::Lists)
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
        let package = [[7; 32].as_slice(), b"list"].concat();
        let a = access.grant_app(here, package.clone(), 1).unwrap();
        let b = access.grant_app(there, package.clone(), 1).unwrap();
        let c = access
            .grant_app(here, [[7; 32].as_slice(), b"other"].concat(), 1)
            .unwrap();
        let d = access
            .grant_app(here, [[8; 32].as_slice(), b"list"].concat(), 1)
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
            a.click("left".into(), AppAction::Start),
            b.click("right".into(), AppAction::Start)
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
            fresh.click("again".into(), AppAction::Start).await.unwrap(),
            limited
        );
        assert!(matches!(
            fresh
                .click("press-0".into(), AppAction::Start)
                .await
                .unwrap(),
            CommandOutcome::Done { replayed: true, .. }
        ));
        fresh.revoke().unwrap();
        let next = access.grant_app(there, package.clone(), 2).unwrap();
        assert_eq!(next.used_bytes(), usage(there));
        assert_eq!(
            next.click("format".into(), AppAction::Start).await.unwrap(),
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
    use lalia_node::sync::app_writer::{AppAction, AppRefuse};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let h = History::new(dir.path(), [START.stamp; 2], false).await;
        let p = &h.peers[0];
        let chat = Channel.a();
        let grant = p
            .node
            .watch_access()
            .unwrap()
            .grant_app(chat, [[7; 32].as_slice(), b"list"].concat(), 1)
            .unwrap();
        let time = START.stamp;
        p.node
            .acknowledge_readers(chat, ReaderKind::Lists)
            .await
            .unwrap();
        let click = |n: usize| grant.click(n.to_string(), AppAction::Start);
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
                .reader_warning(chat, ReaderKind::Lists)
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
    use lalia_node::sync::app_writer::{AppAction, AppRefuse, Limits};
    use restore::Step::{Copy, PutBack};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let trace = &mut Trace::default();
        let chat = Channel.a();
        let package = selection(None).package;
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
        node.acknowledge_readers(chat, ReaderKind::Lists)
            .await
            .unwrap();
        assert_eq!(
            grant.click("new".into(), AppAction::Start).await.unwrap(),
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
        let package = selection(None).package;
        let root = h.send_app(0, Channel, START, totals).await;
        let item = AppWrite {
            root: Some(root),
            size: 970,
            ..START
        };
        let add = h.send_app(0, Channel, item, totals).await;
        let change = h.send_app(0, Channel, set(root, add), totals).await;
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
        // A lone small Start buys less than the signed cleanup costs.
        assert_eq!(
            erase(vec![root]).await.unwrap().outcome,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full))
        );
        assert_eq!(grant.used_bytes(), before);
        let cold = node.app_lists(chat);
        let mut streaming = Keeping::new(node);
        streaming.check(&cold, root).await;
        assert_eq!(streaming.kept.len(), 2);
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
        streaming.check(&cold, root).await;
        assert!(streaming.kept.is_empty(), "waiting for an erased Add");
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
        let open = lists(&cold, selection(Some(root))).await;
        assert_eq!(open.selected, Preview::Erased);
        assert!(!open.waiting);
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
            .grant_app(chat, selection(None).package, 1)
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
        let add = h
            .send_app(
                0,
                Channel,
                AppWrite {
                    root: Some(open),
                    ..START
                },
                totals,
            )
            .await;
        // The offline reader already has two changes but neither parent.
        // Another writer sends changes for those same parents after reunion.
        let mut children = Vec::new();
        for writer in [1, 0] {
            let child = AppWrite {
                root: Some(root),
                ..START
            };
            children.push(h.send_app(writer, Channel, child, totals).await);
            children.push(h.send_app(writer, Channel, set(open, add), totals).await);
        }
        let reader = &h.peers[1].node;
        let mut following = Following::new(reader);
        let mut streaming = Keeping::new(reader);
        following.check(root).await;
        let missing = lists(&following.cold, selection(Some(root))).await;
        assert!(missing.waiting);
        assert_eq!(missing.selected, Preview::Pending);
        streaming.check(&following.cold, open).await;
        assert_eq!(streaming.kept.len(), 1);
        assert_eq!(streaming.kept[0].id, children[1]);
        let at = following.live.revision().unwrap();

        let clean = async |node: &Arc<Node>| {
            let package = selection(None).package;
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
        following.check(root).await;
        streaming.check(&following.cold, open).await;
        assert!(streaming.kept.is_empty());
        for peer in &h.peers {
            let node = &peer.node;
            let result = lists(&node.app_lists(chat), selection(Some(root))).await;
            assert!(!result.waiting);
            assert_eq!(result.selected, Preview::Erased);
            assert_eq!(result.choices.len(), 1);
            assert_eq!(result.choices[0].id, open);
            assert_eq!(node.app_preview(chat, root).unwrap(), Preview::Erased);
            check(node, open, &[]);
            for id in [root, add] {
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
    use lalia_node::sync::app_writer::{AppAction, AppRefuse, AppValue, Limits as Allowance};
    use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody, Erase, sign_encrypted_entry};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let chat = Channel.a();
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let totals = &mut Seen::default();
        let open = h.send_app(0, Channel, START, totals).await;
        let start = h.send_app(0, Channel, START, totals).await;
        let item = AppWrite {
            root: Some(open),
            body: Some(AppBody::Add),
            ..START
        };
        let add = h.send_app(0, Channel, item, totals).await;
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
        let (target, second) = delayed(add, item);
        let child = AppWrite {
            root: Some(root),
            ..START
        };
        let change = set(open, target);
        let early = h.send_app(1, Channel, child, totals).await;
        let remove = AppWrite {
            body: Some(AppBody::Remove(target)),
            stamp: change.stamp - 1,
            ..change
        };
        let removed = h.send_app(1, Channel, remove, totals).await;
        let reader = &h.peers[1].node;
        assert!(reader.record(chat, removed.hash).unwrap().is_some());
        assert!(reader.record(chat, target.hash).unwrap().is_none());
        // A full allowance makes the second write impossible. The first
        // must leave the Remove alone while the Add is merely missing.
        let cleaner = reader
            .watch_access()
            .unwrap()
            .grant_limited(chat, selection(None).package, 1, Allowance { bytes: 1 })
            .unwrap();
        let try_save = |name: &str| {
            cleaner.save_press(
                cleaner.reading().unwrap(),
                name.into(),
                AppAction::Apply {
                    root: open,
                    target: None,
                    kind: 1,
                    value: AppValue::Text("bread".into()),
                },
                true,
            )
        };
        let full = CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full));
        let (before, _) = try_save("before").await.unwrap();
        assert_eq!(before.outcome, full);
        assert!(!before.cleaned);
        assert!(reader.record(chat, removed.hash).unwrap().is_some());
        // Both Sets precede the protected parent. Only the cleaner's
        // own Set can be discarded with its Remove.
        let before_set = cleaner.used_bytes();
        let local = h.send_app(1, Channel, change, totals).await;
        // The target is still missing, so this synthetic Set bypassed
        // the grant. Include its signed bytes before offering any credit.
        cleaner.recount_observed(|| {}).unwrap();
        assert!(cleaner.used_bytes() > before_set);
        let tick = h.send_app(0, Channel, change, totals).await;
        let grant = h.peers[0]
            .node
            .watch_access()
            .unwrap()
            .grant_app(chat, selection(None).package, 1)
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
        let mut following = Following::new(reader);
        let mut stream = Keeping::new(reader);
        following.check(root).await;
        assert_eq!(reader.app_preview(chat, root).unwrap(), Preview::Erased);
        stream.check(&following.cold, open).await;
        assert!(stream.kept.is_empty());
        check(reader, open, &[]);
        // The effective erase has arrived before the Add. Only now may
        // the other author discard the Remove for that exact reference.
        let (after, _) = try_save("after").await.unwrap();
        assert_eq!(after.outcome, full);
        assert!(after.cleaned);
        cleaner.revoke().unwrap();
        h.connect().await;
        stream::settle(&h, |_| true).await;
        h.disconnect(&mut Trace::default()).await;
        for peer in &h.peers {
            assert!(peer.node.record(chat, removed.hash).unwrap().is_none());
            assert!(peer.node.record(chat, local.hash).unwrap().is_none());
            assert!(peer.node.record(chat, tick.hash).unwrap().is_some());
            check(&peer.node, open, &[]);
        }
        stream.check(&following.cold, open).await;
        assert!(stream.kept.is_empty());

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
        following.check(root).await;
        stream.check(&following.cold, open).await;
        assert_eq!(stream.kept.len(), 2);
        assert!(
            stream.kept.iter().any(|op| op.id == target),
            "protected Add did not reappear"
        );
        for peer in &h.peers {
            check(&peer.node, root, &[(early, child)]);
            check(&peer.node, open, &[(target, item), (tick, change)]);
            let mut live = Keeping::new(&peer.node);
            live.check(&peer.node.app_lists(chat), open).await;
            assert_eq!(live.kept, stream.kept);
            assert!(peer.node.record(chat, removed.hash).unwrap().is_none());
            peer.node.shutdown().await.unwrap();
        }
    });
}

#[test]
fn signed_space_survives_replacement_restart_and_reinstall() {
    use lalia_node::sync::app_writer::{AppAction::Start, AppRefuse, Limits};
    let dir = tempfile::tempdir().unwrap();
    fixed_writer(async {
        let mut h = History::new(dir.path(), [START.stamp; 2], false).await;
        let install = |node: &Arc<Node>, publisher, format, bytes| {
            node.watch_access().unwrap().grant_limited(
                Channel.a(),
                [[publisher; 32].as_slice(), b"list"].concat(),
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
        node.acknowledge_readers(Channel.a(), ReaderKind::Lists)
            .await
            .unwrap();
        assert!(install(node, 7, 1, 0).is_err());
        let old = install(node, 7, 1, 10_000).unwrap();
        let publish = counting(&old);
        let (answer, root) = old
            .click_at(old.reading().unwrap(), "first".into(), Start)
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
        fresh(other.click("other".into(), Start).await.unwrap());
        other.revoke().unwrap();
        let update = install(node, 7, 2, 2 * size - 1).unwrap();
        assert_eq!(update.used_bytes(), size);
        assert_eq!(update.click("second".into(), Start).await.unwrap(), limited);
        assert_eq!(update.used_bytes(), size);
        assert!(update.allow_more(Limits { bytes: size }).is_err());
        update.allow_more(Limits { bytes: 2 * size }).unwrap();
        fresh(update.click("second".into(), Start).await.unwrap());
        assert_eq!(update.used_bytes(), 2 * size);
        assert!(matches!(
            update.click("second".into(), Start).await.unwrap(),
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
                .reader_warning(Channel.a(), ReaderKind::Lists)
                .unwrap()
                .ask()
        );
        assert_eq!(resumed.used_bytes(), 2 * size);
        assert_eq!(resumed.click("third".into(), Start).await.unwrap(), limited);
        resumed.revoke().unwrap();
        p.clock.set_ms(START.stamp + 86_399_999);
        let reinstall = install(&p.node, 7, 1, 2 * size).unwrap();
        assert_eq!(
            reinstall.click("third".into(), Start).await.unwrap(),
            limited
        );
        reinstall.revoke().unwrap();
        p.clock.set_ms(START.stamp + 3 * 86_400_000);
        let forward = install(&p.node, 7, 1, 2 * size).unwrap();
        p.clock.set_ms(START.stamp);
        assert_eq!(
            forward.click("rollback".into(), Start).await.unwrap(),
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
            assert_eq!(grant.click("full".into(), Start).await.unwrap(), limited);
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
            withdrawn.click("full".into(), Start).await.unwrap(),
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
            follow.compare(selection(None)).await;
            for i in [first, 1 - first] {
                h.later(features::Pick(u32::try_from(i).unwrap()), totals)
                    .await;
                follow.compare(selection(None)).await;
            }
            h.connect().await;
            h.drain(first).await;
            h.disconnect(trace).await;
            follow.compare(selection(None)).await;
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
            let choices = h.peers[i].node.app_lists(chat);
            let old = choices.revision().unwrap();
            let none = lists(&choices, selection(None)).await;
            assert!(none.choices.is_empty() && !none.waiting);
            let mut follow = Following::new(&h.peers[i].node);
            follow.compare(selection(None)).await;
            let root = h.send_app(i, Channel, START, totals).await;
            follow.compare(selection(None)).await;
            follow.check(root).await;
            let mut next_run = Following::new(&h.peers[i].node);
            next_run.previous = follow.previous.clone();
            let steps = next_run.check(root).await;
            assert!(steps.contains(&Step::Page(0)) && !steps.contains(&Step::Root));
            let mut different = selection(Some(root));
            different.format += 1;
            next_run.compare(different).await;
            next_run.check(root).await;
            let mut different = selection(Some(root));
            different.package.push(b'b');
            next_run.compare(different).await;
            let opened = live.revision().unwrap();
            assert_ne!(opened, empty, "missed App arrival");
            assert!(
                choices.select(old, selection(None)).await.is_err(),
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
            let showing = choices.baseline().unwrap();
            let grant = node
                .watch_access()
                .unwrap()
                .grant_app(chat, selection(None).package, 1)
                .unwrap();
            let counted = counting(&grant);
            node.rebuild(chat).await.unwrap();
            follow.check(root).await;
            let rebuilding = choices.revision().unwrap();
            assert_ne!(rebuilding, showing, "missed rebuild");
            use lalia_node::sync::app_writer::{AppAction, AppRefuse};
            assert_eq!(
                grant
                    .click("during".into(), AppAction::Start)
                    .await
                    .unwrap(),
                CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable)),
                "a failed count has a definite answer"
            );
            assert_eq!(
                lists(&choices, selection(Some(root))).await.selected,
                Preview::Preparing,
                "published a partial list"
            );
            let state = node.watch_state();
            h.finish(&[i]).await;
            counted().unwrap();
            assert_eq!(
                grant.used_bytes(),
                h.peers[i]
                    .node
                    .app_space(chat, &selection(None).package, false)
                    .unwrap()
                    .0
            );
            grant.revoke().unwrap();
            follow.check(root).await;
            assert!(state.has_changed().unwrap(), "no wake after rebuild");
            let done = choices.revision().unwrap();
            assert_ne!(done, rebuilding, "missed end of rebuild");
            assert_eq!(lists(&choices, selection(None)).await.choices[0].id, root);
            assert_ne!(choices.baseline().unwrap(), done, "old exposure");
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
            waiting.check(root).await;
            assert_eq!(other.app_preview(chat, root).unwrap(), Preview::Pending);
            let missing = lists(&other.app_lists(chat), selection(None)).await;
            assert!(missing.choices.is_empty() && missing.waiting);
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
                follow.check(root).await;
                waiting.check(root).await;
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
                follow.check(root).await;
            }
            let current = live.revision().unwrap();
            assert_ne!(current, opened, "missed backdated changes");
            // Hiding drops the receiver and the last published continuation.
            let hidden = follow.hold(selection(Some(root)), Step::Root);
            drop(hidden.answer);
            follow.previous = None;
            hidden.release.send(()).unwrap();
            follow.live.baseline().unwrap();
            let reopened = follow.check(root).await;
            assert!(reopened.contains(&Step::Page(0)) && !reopened.contains(&Step::Root));
            let held = Hold::open(&choices, root, Step::Page(0));
            for word in ["ordinary", "chatcontrolword"] {
                h.post_text(i, Channel, word.into(), totals).await;
                assert!(follow.check(root).await.contains(&Step::Arrivals(1, 0)));
                assert_eq!(live.revision().unwrap(), current, "rescanned after Chat");
                let n = h.features.seen.of("repeated");
                h.features.repeat(&h.peers[i], 0).await;
                follow.check(root).await;
                assert_eq!(h.features.seen.of("repeated"), n + 1);
                assert_eq!(live.revision().unwrap(), current, "rescanned after receipt");
            }
            held.release.send(()).unwrap();
            assert_eq!(
                held.answer.await.unwrap().unwrap().selected,
                h.peers[i].node.app_preview(chat, root).unwrap()
            );
            assert_eq!(held.steps.into_iter().collect::<Vec<_>>(), [Step::Closed]);
            let stale = Hold::open(&choices, root, Step::Closed);
            let node = h.peers[i].node.clone();
            let package = selection(None).package;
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
            follow.check(root).await;
            waiting.check(root).await;
            h.restart(j, trace).await;
            h.finish(&[i, j]).await;
            for p in &h.peers {
                h.features.count(p, h.posts.values().map(|(w, _)| w));
                h.features.check(p, Personal.a(), &[chat], &BTreeSet::new());
                let node = &p.node;
                check(node, root, &expected);
                let pane = node.app_lists(chat);
                let first = lists(&pane, selection(None)).await;
                assert_eq!(first.choices.len(), 1);
                assert_eq!(first.choices[0].id, root);
                let open = lists(&pane, selection(Some(root))).await;
                assert!(open.choices.is_empty());
                assert_eq!(open.selected, node.app_preview(chat, root).unwrap());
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
                follow.check(root).await;
                let id = h.send_app(i, Channel, unknown, totals).await;
                follow.check(root).await;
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
                let live = node.app_lists(chat);
                let first = lists(&live, selection(None)).await;
                assert_eq!(first.choices.len(), 1, "unreadable row hid a list");
                assert_eq!(first.choices[0].id, root);
                let open = lists(&live, selection(Some(root))).await;
                assert!(matches!(open.selected, Preview::Read { root: r, .. } if r.id == root));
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
            let package = selection(None).package;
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
            let mut keeping = Keeping::new(&peer.node);
            keeping.check(&follow.cold, root).await;
            follow.check(root).await;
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
                    keeping = Keeping::new(&h.peers[j].node);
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
                follow.check(root).await;
                keeping.check(&follow.cold, root).await;
                let pane = node.app_lists(chat);
                let open = lists(&pane, selection(Some(root))).await;
                if hash == root.hash {
                    assert!(open.waiting);
                    assert_eq!(open.selected, Preview::Pending);
                } else {
                    assert!(
                        matches!(open.selected, Preview::Read { children, .. } if children.is_empty())
                    );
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
                follow.check(root).await;
                keeping.check(&follow.cold, root).await;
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
            allowed.check(root).await;
            view.revision().unwrap();
            let earlier = Hold::at(&view, root, Step::Page(0));
            let late_view = h.peers[1].node.app_view(chat);
            let later = Hold::at(&late_view, root, Step::Open);
            let expected = h.peers[1].node.app_preview(chat, root).unwrap();
            let mut head = h.head.next();
            head.barred = Some((Channel, 2));
            h.service(head).await;
            let fresh = allowed.check(root).await;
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
            assert!(holder.app_updates(chat).baseline().is_err());
            let mut follow = Following::new(&h.peers[reader].node);
            follow.check(root).await;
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
            follow.check(root).await;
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
            follow.check(root).await;
            assert_eq!(h.confirm(0, Group, 3).await, Confirmation::Saved);
            h.resume(2, Group, trace).await;
            h.settle_edges(&[2], &[]).await;
            let reader = &h.peers[2].node;
            let admitted = reader.record(chat, root.hash).unwrap().unwrap();
            assert_eq!(admitted.status, Status::Admitted);
            assert_eq!(admitted.raw, original.raw);
            check(reader, root, &[]);
            follow.check(root).await;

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
            follow.check(root).await;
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
                follow.check(late.root).await;
                h.cut(writer, trace).await;
                let signer = h.peers[writer].seed;
                h.service(h.head.next().revoke(signer)).await;
                h.finish(&[reader]).await;
                follow.check(late.root).await;
                // Reopen the hub's rooms but hold its seal job until
                // the relay has finished, as in the limits histories.
                while ROOMS.iter().any(|&r| h.shares(0, r)) {
                    assert!(h.step(0).await);
                }
                h.only(reader).await;
                h.settle_edges(&[reader], &[0]).await;
                late.check(&h, reader, false);
                follow.check(late.root).await;
                h.settle_edges(&[reader], &[]).await;
                late.check(&h, reader, true);
                follow.check(late.root).await;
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
            follow.check(late.root).await;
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
            follow.check(late.root).await;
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
                    body: Some(AppBody::Title("Expense")),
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
                let package = selection(None).package;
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
                    body: Some(AppBody::Title("Replacement")),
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
            let from = h.send_app(i, Channel, START, totals).await;
            let to = h.send_app(j, Channel, START, totals).await;
            // A program on i has the references but not the signed Start.
            let third = h.send_app(j, Channel, START, totals).await;
            let original = AppWrite {
                root: Some(third),
                ..START
            };
            let item = h.send_app(i, Channel, original, totals).await;
            let early = h.send_app(i, Channel, set(third, item), totals).await;
            let mut waiting = Keeping::new(&h.peers[i].node);
            let pending = waiting.read(third).await;
            assert!(pending.changes.is_empty(), "disclosed before Start");
            assert!(pending.targets.is_empty(), "target before Start");
            let (answer, _) = pending.result.ok().unwrap();
            assert_eq!(answer.selected, Preview::Pending);
            h.connect().await;
            h.drain(i).await;
            h.disconnect(trace).await;
            let ready = waiting.read(third).await;
            assert!(ready.reset);
            assert!(ready.changes.iter().any(|op| op.id == early));
            let expected = Operation {
                links: vec![],
                id: item,
                item: original.shown(item.device),
            };
            assert_eq!(ready.targets, [expected]);
            h.restore(Copy(i), trace, totals).await;
            let first = AppWrite {
                root: Some(from),
                size: 1025,
                ..START
            };
            let old = h.send_app(i, Channel, first, totals).await;
            let mut source = Following::new(&h.peers[j].node);
            let mut dest = Following::new(&h.peers[j].node);
            let mut before_move = Keeping::new(&h.peers[j].node);
            let mut after_move = Keeping::new(&h.peers[j].node);
            source.check(from).await;
            dest.check(to).await;
            h.connect().await;
            h.drain(i).await;
            h.disconnect(trace).await;
            source.check(from).await;
            dest.check(to).await;
            before_move.check(&source.cold, from).await;
            after_move.check(&dest.cold, to).await;
            h.restore(PutBack(i), trace, totals).await;
            // Advance the writer's sequence past the old version.
            h.post_text(i, Channel, "after copy".into(), totals).await;
            let moved = AppWrite {
                root: Some(to),
                size,
                ..START
            };
            let (new, release) = h.replace_app(i, old, Ask::App(&moved), totals).await;
            check(&h.peers[i].node, from, &[]);
            check(&h.peers[i].node, to, &[(new, moved)]);
            check(&h.peers[j].node, from, &[(old, first)]);
            check(&h.peers[j].node, to, &[]);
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
            before_move.check(&source.cold, from).await;
            after_move.check(&dest.cold, to).await;
            check(&h.peers[j].node, to, &[(new, moved)]);
            h.restart(j, trace).await;
            h.finish(&[i, j]).await;
            for p in &h.peers {
                check(&p.node, from, &[]);
                check(&p.node, to, &[(new, moved)]);
                for hash in [old.hash, new.hash] {
                    assert!(p.node.record(Channel.a(), hash).unwrap().is_some());
                }
            }
            let mut reader = Keeping::new(&h.peers[j].node);
            reader
                .check(&h.peers[j].node.app_lists(Channel.a()), to)
                .await;
            let foreign = Root {
                audience: Bridged.a(),
                ..new
            };
            let other_package = AppWrite {
                shape: Shape::OtherPublisher,
                ..moved
            };
            let other_format = AppWrite {
                shape: Shape::OtherFormat,
                ..moved
            };
            let publisher = h.send_app(j, Channel, other_package, totals).await;
            let format = h.send_app(j, Channel, other_format, totals).await;
            for (target, why) in [
                (old, "displaced hash"),
                (item, "another Start"),
                (publisher, "another package"),
                (format, "another format"),
                (foreign, "another chat"),
            ] {
                let change = h.send_app(j, Channel, set(to, target), totals).await;
                let part = reader.read(to).await;
                assert!(!part.reset);
                assert_eq!(part.changes.len(), 1);
                assert_eq!(part.changes[0].id, change);
                assert_eq!(set_target(&part.changes[0]), Some(target));
                assert!(part.targets.is_empty(), "unexpected target: {why}");
            }
            // A reference in another chat must not consume the local
            // target's place in this turn's set of visited originals.
            for target in [foreign, new, new] {
                h.send_app(j, Channel, set(to, target), totals).await;
            }
            let part = reader.read(to).await;
            assert!(!part.reset);
            let targets: Vec<_> = part.changes.iter().map(set_target).collect();
            assert_eq!(targets, [Some(foreign), Some(new), Some(new)]);
            let exact = Operation {
                links: vec![],
                id: new,
                item: moved.shown(new.device),
            };
            assert_eq!(part.targets, [exact], "one exact target");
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
            let live = node.app_lists(chat);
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
            follow.check(first).await;
            for _ in 0..64 {
                h.send_app(i, Channel, START, totals).await;
                follow.check(first).await;
            }
            let last = h.send_app(i, Channel, START, totals).await;
            let held = follow.hold(selection(Some(first)), Step::Closed);
            let latest = follow.live.follow(
                follow.live.revision().unwrap(),
                selection(Some(last)),
                follow.previous.clone(),
            );
            held.release.send(()).unwrap();
            assert!(held.answer.await.is_err());
            let (answer, applied) = latest.await.unwrap().unwrap();
            assert_eq!(answer, lists(&follow.cold, selection(Some(last))).await);
            follow.previous = applied;
            follow.check(last).await;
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
            follow.check(root).await;
            delayed.check(root).await;
            for n in 1..=256 {
                let op = AppWrite {
                    root: Some(root),
                    stamp: START.stamp - if n == 256 { back } else { 0 },
                    size: if n == 255 { 1025 } else { 1024 },
                    ..START
                };
                let id = h.send_app(0, Channel, op, totals).await;
                let steps = follow.check(root).await;
                assert!(steps.contains(&Step::Arrivals(1, 1)), "child {n}");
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
            follow.check(root).await;
            check_root(&h.peers[0].node, other, large, &[]);
            let mut roots = vec![other];
            for _ in 259..=512 {
                roots.push(h.send_app(0, Channel, START, totals).await);
                let steps = follow.check(root).await;
                assert!(steps.contains(&Step::Arrivals(1, 1)), "unrelated Start");
            }
            check(&h.peers[0].node, root, &expected);
            let earlier = AppWrite {
                stamp: START.stamp - back,
                ..START
            };
            let first = h.send_app(0, Channel, earlier, totals).await;
            follow.check(root).await;
            let due = h.peers[0].node.retry_due();
            assert_eq!(due, None);
            let answer = h.peers[0].node.app_preview(Channel.a(), root).unwrap();
            assert_eq!(answer, Preview::Incomplete, "App page budget");
            assert_eq!(h.peers[0].node.retry_due(), due, "budget scheduled a retry");
            let pane = h.peers[0].node.app_lists(Channel.a());
            let mut want = selection(Some(root));
            let old = Hold::open(&pane, root, Step::Closed);
            roots.push(h.send_app(0, Channel, START, totals).await);
            follow.check(root).await;
            let steps = delayed.check(root).await;
            assert_eq!(steps.iter().filter(|s| **s == Step::Open).count(), 2);
            assert!(steps.contains(&Step::Arrivals(32, 32)));
            old.release.send(()).unwrap();
            assert!(old.answer.await.is_err(), "mixed pages after change");
            assert!(
                old.steps.into_iter().next().is_none(),
                "continued stale read"
            );
            let page = lists(&pane, selection(Some(root))).await;
            assert!(
                matches!(page.selected, Preview::Read { root: selected, overflow: true, .. } if selected.id == root)
            );
            let stream = h.peers[0].node.app_chunks(Channel.a());
            let read = || {
                stream.begin(
                    stream.revision().unwrap(),
                    selection(Some(root)),
                    None,
                    Some(set_target),
                )
            };
            let mut chunk = read().await.unwrap().unwrap();
            assert!(chunk.reset);
            let mut delivered = BTreeSet::new();
            let (_, applied) = loop {
                for op in chunk.changes {
                    assert!(delivered.insert(op.id.hash), "duplicate across chunks");
                }
                match chunk.result {
                    Ok(answer) => break answer,
                    Err(next) => {
                        chunk = stream.resume(next).await.unwrap().unwrap();
                        assert!(!chunk.reset);
                    }
                }
            };
            assert_eq!(delivered, expected.iter().map(|(id, _)| id.hash).collect());
            let at = stream.revision().unwrap();
            let unchanged = stream
                .begin(at, selection(Some(root)), applied, Some(set_target))
                .await
                .unwrap()
                .unwrap();
            assert!(!unchanged.reset && unchanged.changes.is_empty());
            let stale = read().await.unwrap().unwrap().result.err().unwrap();
            stream.baseline().unwrap();
            assert!(
                stream.resume(stale).await.is_err(),
                "resumed after cancellation"
            );
            roots.sort_by_key(|r| (r.device, r.event));
            roots.insert(0, first);
            assert_eq!(page.choices.len(), 8);
            for (choice, id) in page.choices.iter().zip(&roots) {
                assert_eq!(&choice.id, id);
            }
            want.after = Some(page.more.unwrap());
            follow.compare(want.clone()).await;
            let next = lists(&pane, want).await;
            assert_eq!(next.choices[0].id, roots[8]);
            let later = *roots.last().unwrap();
            follow.check(later).await;
            let open = lists(&pane, selection(Some(later))).await;
            assert!(
                matches!(open.selected, Preview::Read { root, overflow: false, .. } if root.id == later)
            );
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            trace.observed("N", "App", "full", "backdated child", "overflow");
        });
    });
}
