//! What a caller hears whose action meets the end of the writer. Only here can
//! a test take a place in the queue before the end and use it afterwards.
use super::relays::tests::peers::{self, Time};
use super::*;
use crate::{CoreConfig, builtin_features};
use hegel::{Hegel, Settings, generators as gs};
use iroh::RelayMode;
use iroh::endpoint::presets;
use std::future::{Future, poll_fn};
use std::path::Path;
use std::pin::pin;
use std::task::Poll;

/// Every value that was ever saved stays in the file.
fn save(s: &mut State, value: u8) -> Result<()> {
    s.store.save_app_settings(&[value], true)
}

fn saved(path: &Path) -> BTreeSet<Vec<u8>> {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut rows = db
        .prepare("SELECT v FROM meta WHERE k='app_settings' OR k GLOB 'app_settings_unread_*'")
        .unwrap();
    let rows = rows.query_map([], |r| r.get(0)).unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

pub(super) async fn open(path: &Path) -> Arc<Node> {
    let builder = Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled);
    let builder = builder.secret_key(peers::secret(1));
    let endpoint = peers::loopback(builder).bind().await.unwrap();
    let store = CoreConfig::persistent(path, builtin_features());
    let setup = peers::setup(
        1,
        endpoint,
        peers::transport().0,
        store,
        Arc::new(Time::default()),
    );
    Node::open(setup).await.unwrap()
}

/// Saves on another thread until the writer has ended.
async fn keep_saving(node: Arc<Node>, first: u8) -> BTreeSet<Vec<u8>> {
    let mut done = BTreeSet::new();
    for value in (first..=u8::MAX).cycle() {
        match node.input(move |s| save(s, value)).await {
            Ok(()) => done.insert(vec![value]),
            Err(e) if e.is::<Ended>() || e.to_string() == "writer closed" => break,
            Err(_) => continue,
        };
    }
    done
}

#[tokio::test]
async fn reader_warnings_follow_direct_meetings_across_restart() {
    use super::readers::ReaderKind::{Dated, Groups, Records};
    use lalia_proto::{ids::MemberId, link::Capabilities};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("warnings.db");
    let node = open(&path).await;
    let mut devices = [
        (1, true),
        (2, true),
        (3, true),
        (4, true),
        (5, true),
        (6, true),
    ];
    let owner = |seed| match seed {
        4 | 5 => 2,
        6 => 1,
        _ => seed,
    };
    node.apply_roster(peers::roster_with_owners(1, &devices, &[1, 2, 3], owner))
        .await
        .unwrap();
    let chat = node
        .trust()
        .unwrap()
        .roster()
        .audience_ids()
        .into_iter()
        .find(|a| a.is_channel_id())
        .unwrap();
    let leo = MemberId::from_bytes([2; 32]);
    let mia = MemberId::from_bytes([3; 32]);
    let warn = || node.reader_warning(chat, Groups).unwrap();
    assert_eq!(warn().unknown, [leo, mia].into());
    let now = node.now_ms();
    let month = 30 * 86_400_000;
    let met = |at, list: Option<Capabilities>| {
        let mut state = node.state.lock().unwrap();
        let peer = peers::device(2);
        state.store.remember_hello(peer, at, list.as_ref()).unwrap();
        state.meetings.met(peer, at, list);
    };
    met(now - month - 1, None);
    assert_eq!(warn().unknown, [leo, mia].into(), "two devices never met");
    assert!(warn().old.is_empty());
    assert_eq!(warn().inline, [leo].into());
    met(now - month, None);
    assert_eq!(warn().old, [leo].into());
    assert_eq!(warn().unknown, [mia].into());
    met(now, None);
    let groups = Capabilities::decode(&[0x81, 0x82, 2, 1]).unwrap();
    let other = |at, list| {
        node.state
            .lock()
            .unwrap()
            .meetings
            .met(peers::device(4), at, list)
    };
    other(now - month, Some(groups.clone()));
    assert!(warn().old.is_empty());
    assert!(warn().inline.is_empty());
    assert_eq!(warn().unknown, [mia].into());
    other(now - month - 1, Some(groups.clone()));
    assert_eq!(warn().old, [leo].into());
    assert_eq!(warn().inline, [leo].into());
    other(now, Some(groups.clone()));
    assert!(warn().inline.is_empty());
    let dates = || node.reader_warning(chat, Dated).unwrap();
    assert_eq!(dates().old, [leo].into());
    assert_eq!(dates().inline, [leo].into());
    other(now, Capabilities::decode(&[0x82, 0x82, 2, 1, 0x82, 5, 1]));
    assert!(dates().old.is_empty());
    assert!(dates().inline.is_empty());
    assert_eq!(dates().unknown, [mia].into());
    let records = node.reader_warning(chat, Records).unwrap();
    assert_eq!(records.unknown, [leo, mia].into());
    assert!(records.old.is_empty() && records.inline.is_empty());
    other(now, None);
    assert_eq!(warn().old, [leo].into());
    other(now, Some(groups.clone()));
    devices[3].1 = false;
    node.apply_roster(peers::roster_with_owners(2, &devices, &[1, 2, 3], owner))
        .await
        .unwrap();
    assert_eq!(warn().old, [leo].into());
    node.acknowledge_readers(chat, Groups).await.unwrap();
    assert!(!warn().ask());
    assert_eq!(warn().inline, [leo].into());
    assert!(dates().ask());
    assert!(node.reader_warning(chat, Records).unwrap().ask());
    node.acknowledge_readers(chat, Records).await.unwrap();
    node.shutdown().await.unwrap();
    let node = open(&path).await;
    let warning = |kind| node.reader_warning(chat, kind).unwrap();
    assert!(!warning(Groups).ask());
    assert_eq!(warning(Groups).inline, [leo].into());
    assert!(!warning(Records).ask());
    assert_eq!(warning(Dated).inline, [leo].into());
    assert_eq!(warning(Dated).old, [leo].into());
    node.acknowledge_readers(chat, Dated).await.unwrap();
    assert!(!warning(Dated).ask());
    node.state
        .lock()
        .unwrap()
        .meetings
        .met(peers::device(2), now, Some(groups));
    assert!(warning(Groups).inline.is_empty());
    assert_eq!(warning(Dated).inline, [leo].into());
    node.apply_roster(peers::roster_with_owners(3, &devices, &[1, 3], owner))
        .await
        .unwrap();
    assert!(warning(Groups).inline.is_empty());
    assert!(warning(Dated).inline.is_empty());
    node.shutdown().await.unwrap();
}

pub(super) fn original() -> app_writer::AppAction {
    app_writer::AppAction::Record {
        root: None,
        kind: 0,
        data: vec![],
        links: vec![],
    }
}

#[tokio::test]
async fn queued_clicks_survive_the_caller_but_not_revocation() {
    use super::app_writer::AppRefuse;
    use crate::CommandOutcome::{Done, Refused};

    let dir = tempfile::tempdir().unwrap();
    let node = open(&dir.path().join("store.db")).await;
    node.apply_roster(peers::roster(1, &[(1, true)], &[1]))
        .await
        .unwrap();
    let chat = node
        .trust()
        .unwrap()
        .roster()
        .audience_ids()
        .into_iter()
        .find(|a| a.is_channel_id())
        .unwrap();
    let access = node.watch_access().unwrap();
    let install = move || {
        access
            .grant_app(chat, [[7; 32].as_slice(), b"board"].concat(), 1)
            .unwrap()
    };
    let old = install();
    let paused = old.clone();
    node.tasks
        .node(async move {
            let mut click = pin!(paused.click("paused".into(), original()));
            assert!(
                poll_fn(|cx| Poll::Ready(click.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            paused.cancel_pending().unwrap();
        })
        .await
        .unwrap();
    node.barrier().await.unwrap();
    assert!(
        node.observe_snapshot()
            .unwrap()
            .accepted_ids(chat, 1)
            .unwrap()
            .is_empty()
    );
    let current = node
        .tasks
        .node(async move {
            // As in the stop test, hold the node thread until all inputs
            // have been queued and every answer has been abandoned.
            let late = old.clone();
            let mut click = pin!(late.click("late".into(), original()));
            assert!(
                poll_fn(|cx| Poll::Ready(click.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            old.revoke().unwrap();
            install()
        })
        .await
        .unwrap();
    // The queue holds 64 inputs. Fill all but 30 places in the minute
    // before queuing a further 31 together.
    for n in 0..90 {
        assert!(matches!(
            current
                .click(format!("first-{n}"), original())
                .await
                .unwrap(),
            Done {
                replayed: false,
                ..
            }
        ));
    }
    let (current, publish, count) = node
        .tasks
        .node(async move {
            for n in 0..31 {
                let mut click = pin!(current.click(n.to_string(), original()));
                assert!(
                    poll_fn(|cx| Poll::Ready(click.as_mut().poll(cx)))
                        .await
                        .is_pending()
                );
            }
            // All 31 are pending when the snapshot is taken. Hold the
            // result until the writer has settled every reservation.
            let (closed, ready) = std::sync::mpsc::channel();
            let (publish, resume) = std::sync::mpsc::channel();
            let counting = current.clone();
            let count = std::thread::spawn(move || {
                counting.recount_observed(|| {
                    closed.send(()).unwrap();
                    resume.recv().unwrap();
                })
            });
            ready.recv().unwrap();
            (current, publish, count)
        })
        .await
        .unwrap();
    node.barrier().await.unwrap();
    publish.send(()).unwrap();
    count.join().unwrap().unwrap();
    let package = [[7; 32].as_slice(), b"board"].concat();
    let (used, total) = node.app_space(chat, &package, true).unwrap();
    assert_eq!(used, total);
    assert_eq!(current.used_bytes(), used);
    let ids = node
        .observe_snapshot()
        .unwrap()
        .accepted_ids(chat, 122)
        .unwrap();
    assert_eq!(
        ids.len(),
        120,
        "queued clicks crossed revocation or the limit"
    );
    assert!(matches!(
        current.click("29".into(), original()).await.unwrap(),
        Done { replayed: true, .. }
    ));
    let limited = Refused(CommandRefusal::Feature(AppRefuse::Limited));
    for id in ["paused", "late", "30"] {
        assert_eq!(
            current.click(id.into(), original()).await.unwrap(),
            limited,
            "signed {id}"
        );
    }
    // Queue a rebuild before a counted press in the same turn. An
    // incomplete history takes precedence over the rate limit.
    let caller = node.clone();
    let queued = current.clone();
    let answer = node
        .tasks
        .node(async move {
            let (rebuild, click) = tokio::join!(
                biased;
                caller.rebuild(chat),
                queued.click("changed".into(), original())
            );
            rebuild.unwrap();
            click.unwrap()
        })
        .await
        .unwrap();
    assert_eq!(
        answer,
        Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
    );
    current.revoke().unwrap();
    assert!(matches!(
        current.click("29".into(), original()).await.unwrap(),
        Done { replayed: true, .. }
    ));
    assert_eq!(
        current.click("31".into(), original()).await.unwrap(),
        Refused(CommandRefusal::NoAccess)
    );
    node.shutdown().await.unwrap();
}

async fn records(
    view: &app_reader::View<app_reader::Chunk>,
    package: &[u8],
    format: u32,
    previous: Option<Arc<app_reader::Applied>>,
) -> (Arc<app_reader::Applied>, Vec<app_reader::Operation>) {
    use super::app_reader::{Selection, Update};

    let mut reply = view.records(
        view.revision().unwrap(),
        package.to_vec(),
        format,
        Selection::All,
        previous,
    );
    let mut inputs = Vec::new();
    loop {
        let chunk = reply.await.unwrap().unwrap();
        inputs.extend(chunk.changes);
        match chunk.result {
            Ok(Update::Ready(page)) => return (page, inputs),
            Ok(Update::Preparing | Update::Incomplete | Update::Missing) => {
                panic!("expected a complete records page")
            }
            Err(next) => reply = view.resume(next),
        }
    }
}

#[tokio::test]
async fn cleanup_uses_distinct_exact_offers_then_proof_after_erasing_the_original() {
    use super::app_reader::{Applied, Root};
    use super::app_writer::{AppAction, AppRefuse, Limits};
    use super::readers::ReaderKind;
    use crate::CommandOutcome::{Done, Refused};

    let dir = tempfile::tempdir().unwrap();
    let node = open(&dir.path().join("store.db")).await;
    let devices = [(1, true), (2, true)];
    node.apply_roster(peers::roster(1, &devices, &[1]))
        .await
        .unwrap();
    let chat = node
        .trust()
        .unwrap()
        .roster()
        .audience_ids()
        .into_iter()
        .find(|a| a.is_channel_id())
        .unwrap();
    let package = [[7; 32].as_slice(), b"board"].concat();
    let install = |limits| {
        node.watch_access()
            .unwrap()
            .grant_limited(chat, package.clone(), 97, limits)
            .unwrap()
    };
    let grant = install(Limits::DEFAULT);
    let reading = grant.reading().unwrap();
    let original = AppAction::Record {
        root: None,
        kind: 70,
        data: vec![42; 900],
        links: vec![],
    };
    let (_, root) = grant
        .click_at(reading, "board".into(), original.clone())
        .await
        .unwrap();
    let root = root.unwrap();
    let view = node.app_chunks(chat);
    let read = |previous| records(&view, &package, 97, previous);
    let (mut page, _) = read(None).await;
    assert!(
        grant
            .save_visible(
                reading,
                "erase".into(),
                AppAction::Erase(vec![root]),
                &page,
                None
            )
            .await
            .is_err()
    );
    let (other_format, _) = records(&view, &package, 98, None).await;
    assert!(
        grant
            .save_visible(
                reading,
                "wrong page".into(),
                original.clone(),
                &other_format,
                None,
            )
            .await
            .is_err()
    );
    for i in 0..12 {
        let action = AppAction::Record {
            root: Some(root),
            kind: 71,
            data: vec![i; 900],
            links: vec![],
        };
        let (saved, _) = grant
            .save_visible(reading, format!("move-{i}"), action, &page, None)
            .await
            .unwrap();
        assert!(matches!(
            saved.outcome,
            Done {
                replayed: false,
                ..
            }
        ));
        page = read(Some(page)).await.0;
    }
    let (_, other) = grant
        .click_at(reading, "another".into(), original.clone())
        .await
        .unwrap();
    let other = other.unwrap();
    let (fresh, mut inputs) = read(None).await;
    inputs.sort_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event));
    let changes: Vec<_> = inputs
        .iter()
        .filter(|op| op.item.root == Some(root))
        .map(|op| op.id)
        .collect();
    assert_eq!(changes.len(), 12);
    let linked = |link| AppAction::Record {
        root: Some(root),
        kind: 72,
        data: vec![3],
        links: vec![link],
    };
    // Supplying IDs directly in the test actor still requires an original.
    let used = grant.used_bytes();
    assert_eq!(
        grant
            .click_at(reading, "child link".into(), linked(changes[0]))
            .await
            .unwrap(),
        (
            Refused(CommandRefusal::Feature(AppRefuse::Unavailable)),
            None
        )
    );
    assert_eq!(grant.used_bytes(), used);
    grant.revoke().unwrap();
    let grant = install(Limits { bytes: used });
    let press = async |name: &str, page: &Applied, link: Root, offers: &[Root]| {
        let (answer, _) = grant
            .save_visible(
                grant.reading().unwrap(),
                name.into(),
                linked(link),
                page,
                Some(offers),
            )
            .await
            .unwrap();
        assert_eq!(
            grant.used_bytes(),
            node.app_space(chat, &package, false).unwrap().0
        );
        answer
    };
    let wrong = Root {
        hash: other.hash,
        ..changes[0]
    };
    let stale = press("stale", &page, other, &changes).await;
    assert!(!stale.cleaned);
    assert_eq!(
        stale.outcome,
        Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
    );
    let (plain, _) = grant
        .save_visible(
            grant.reading().unwrap(),
            "stale without cleanup".into(),
            linked(other),
            &page,
            None,
        )
        .await
        .unwrap();
    assert_eq!(plain.outcome, stale.outcome);
    let full = Refused(CommandRefusal::Feature(AppRefuse::Full));
    for refused in [
        press("empty", &fresh, other, &[]).await,
        press("replaced", &fresh, other, &[wrong]).await,
        press("would erase link", &fresh, other, &[other]).await,
        press("would erase root", &fresh, other, &[root]).await,
        press("wrong link", &fresh, wrong, &changes).await,
        press("link to change", &fresh, changes[0], &changes[1..]).await,
    ] {
        assert!(!refused.cleaned);
        assert_eq!(refused.outcome, full);
    }
    assert_eq!(grant.used_bytes(), used);

    // Repeated offers cannot enlarge the quarter. The oldest change and
    // the latest one were never offered, even though all have the same kind.
    let offers = changes[1..11].repeat(5);
    let saved = press("move", &fresh, other, &offers).await;
    assert!(saved.cleaned);
    assert!(matches!(
        saved.outcome,
        Done {
            replayed: false,
            ..
        }
    ));
    let replay = press("move", &fresh, other, &offers).await;
    assert!(!replay.cleaned);
    assert!(matches!(replay.outcome, Done { replayed: true, .. }));
    let present = |id: Root| node.record(chat, id.hash).unwrap().is_some();
    assert!(present(changes[0]) && present(root) && present(other));
    assert!(changes[1..9].iter().all(|&id| !present(id)));
    assert!(changes[9..].iter().copied().all(present));

    // A new reader requires confirmation before either command can commit.
    node.apply_roster(peers::roster(2, &devices, &[1, 2]))
        .await
        .unwrap();
    // Position zero is an explicit offer. The unoffered changes must
    // wait until a subsequent read sees an applicable erase.
    grant.revoke().unwrap();
    let grant = install(Limits { bytes: 1 });
    let create = async |name: &str, page: &Applied, offers: &[Root]| {
        let (answer, _) = grant
            .save_visible(
                grant.reading().unwrap(),
                name.into(),
                original.clone(),
                page,
                Some(offers),
            )
            .await
            .unwrap();
        assert_eq!(answer.outcome, full);
        assert!(answer.cleaned);
    };
    let (page, inputs) = read(Some(fresh)).await;
    let last = inputs.iter().find(|op| op.item.kind == 72).unwrap();
    assert_eq!(last.item.root, Some(root));
    assert_eq!(last.links, [Some(other)]);
    let (warned, _) = grant
        .save_visible(
            grant.reading().unwrap(),
            "before confirmation".into(),
            original.clone(),
            &page,
            Some(&[root]),
        )
        .await
        .unwrap();
    assert_eq!(
        warned.outcome,
        Refused(CommandRefusal::Feature(AppRefuse::Readers))
    );
    assert!(!warned.cleaned && present(root));
    node.acknowledge_readers(chat, ReaderKind::Records)
        .await
        .unwrap();
    assert_eq!(
        grant
            .click("confirmed".into(), original.clone())
            .await
            .unwrap(),
        full,
        "the test actor must use the same reader acknowledgement"
    );
    create("over", &page, &[root]).await;
    assert!(!present(root) && present(changes[0]));
    let (page, inputs) = read(Some(page)).await;
    assert!(inputs.iter().all(|op| op.id == other));
    let (page, _) = read(Some(page)).await;
    create("proof", &page, &[]).await;
    assert!(changes.iter().all(|&id| !present(id)));
    assert!(!present(last.id));
    assert!(present(other));
    node.shutdown().await.unwrap();
}

fn revision(root: app_reader::Root, data: &str) -> app_writer::AppAction {
    app_writer::AppAction::Record {
        root: Some(root),
        kind: 1,
        data: data.as_bytes().to_vec(),
        links: vec![],
    }
}

// This test package offers every kind 1 revision except the last in signed order.
async fn revision_offers(
    view: &app_reader::View<app_reader::Chunk>,
    package: &[u8],
    root: app_reader::Root,
) -> (Arc<app_reader::Applied>, Vec<app_reader::Root>) {
    let (page, mut inputs) = records(view, package, 1, None).await;
    inputs.retain(|op| op.item.root == Some(root) && op.item.kind == 1);
    inputs.sort_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event));
    inputs.pop().unwrap();
    (page, inputs.into_iter().map(|op| op.id).collect())
}

#[tokio::test]
async fn record_cleanup_and_save_need_two_places_in_the_minute() {
    use super::app_writer::{AppRefuse, Limits};
    use crate::CommandOutcome::{Done, Refused};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let node = open(&path).await;
    node.apply_roster(peers::roster(1, &[(1, true)], &[1]))
        .await
        .unwrap();
    let chat = node
        .trust()
        .unwrap()
        .roster()
        .audience_ids()
        .into_iter()
        .find(|a| a.is_channel_id())
        .unwrap();
    let package = [[7; 32].as_slice(), b"board"].concat();
    let install = |node: &Arc<Node>, limits| {
        node.watch_access()
            .unwrap()
            .grant_limited(chat, package.clone(), 1, limits)
            .unwrap()
    };
    let initial = install(&node, Limits::DEFAULT);
    let (_, root) = initial
        .click_at(initial.reading().unwrap(), "start".into(), original())
        .await
        .unwrap();
    let root = root.unwrap();
    let first = initial.used_bytes();
    assert!(matches!(
        initial.click("sample".into(), original()).await.unwrap(),
        Done {
            replayed: false,
            ..
        }
    ));
    let unit = initial.used_bytes() - first;
    for id in ["first", "second"] {
        let action = revision(root, &id.repeat(40));
        assert!(matches!(
            initial.click(id.into(), action).await.unwrap(),
            Done {
                replayed: false,
                ..
            }
        ));
    }
    initial.revoke().unwrap();
    node.shutdown().await.unwrap();
    let limited = Refused(CommandRefusal::Feature(AppRefuse::Limited));
    for filled in [119, 118] {
        // Reopen the same history with a fresh in-memory minute. The four
        // setup saves and the first round would otherwise count too.
        let node = open(&path).await;
        let used = || node.app_space(chat, &package, false).unwrap().0;
        let ids = || {
            node.observe_snapshot()
                .unwrap()
                .accepted_ids(chat, 300)
                .unwrap()
        };
        // Enter the cleanup band with room in bytes for both commands.
        let limit = used() + 130 * unit;
        let grant = install(&node, Limits { bytes: limit });
        for i in 0..filled {
            let result = grant
                .click(format!("start-{filled}-{i}"), original())
                .await
                .unwrap();
            assert!(
                matches!(
                    result,
                    Done {
                        replayed: false,
                        ..
                    }
                ),
                "filled={filled}, i={i}: {result:?}"
            );
        }
        let before = ids();
        let bytes = used();
        assert!(bytes >= limit - limit / 5 && bytes < limit);
        let reading = grant.reading().unwrap();
        let (page, offers) = revision_offers(&node.app_chunks(chat), &package, root).await;
        let save = || {
            grant.save_visible(
                reading,
                format!("save-{filled}"),
                revision(root, "Sunday"),
                &page,
                Some(&offers),
            )
        };
        let (answer, _) = save().await.unwrap();
        assert!(matches!(
            answer.outcome,
            Done {
                replayed: false,
                ..
            }
        ));
        let after = ids();
        let removed = before.iter().filter(|id| !after.contains(id)).count();
        if filled == 119 {
            assert!(!answer.cleaned);
            assert_eq!(removed, 0);
            assert_eq!(after.len(), before.len() + 1);
            assert!(used() > bytes);
        } else {
            // The first press made another revision disposable.
            assert!(answer.cleaned);
            assert_eq!(removed, 2);
            assert_eq!(after.len(), before.len());
        }
        let (replay, _) = save().await.unwrap();
        assert!(!replay.cleaned);
        assert!(matches!(replay.outcome, Done { replayed: true, .. }));
        assert_eq!(ids(), after);
        assert_eq!(
            grant.click("over".into(), original()).await.unwrap(),
            limited
        );
        assert_eq!(grant.used_bytes(), used());
        grant.revoke().unwrap();
        drop(grant);
        let again = install(&node, Limits::DEFAULT);
        assert_eq!(
            again.click("again".into(), original()).await.unwrap(),
            limited
        );
        assert_eq!(ids(), after);
        again.revoke().unwrap();
        node.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn queued_record_cleanup_requires_the_same_history_and_permission() {
    use super::app_writer::{AppAction, AppRefuse, Limits};
    use crate::CommandOutcome::{Done, Refused};

    let dir = tempfile::tempdir().unwrap();
    let node = open(&dir.path().join("store.db")).await;
    node.apply_roster(peers::roster(1, &[(1, true)], &[1]))
        .await
        .unwrap();
    let chat = node
        .trust()
        .unwrap()
        .roster()
        .audience_ids()
        .into_iter()
        .find(|a| a.is_channel_id())
        .unwrap();
    let package = [[7; 32].as_slice(), b"board"].concat();
    let install = |limits| {
        node.watch_access()
            .unwrap()
            .grant_limited(chat, package.clone(), 1, limits)
            .unwrap()
    };
    let grant = install(Limits::DEFAULT);
    let (_, start) = grant
        .click_at(grant.reading().unwrap(), "start".into(), original())
        .await
        .unwrap();
    let root = start.unwrap();
    for id in ["first", "second"] {
        assert!(matches!(
            grant.click(id.into(), revision(root, id)).await.unwrap(),
            Done {
                replayed: false,
                ..
            }
        ));
    }
    // Leave room for four saves while inside the 80% band.
    for id in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        let add = AppAction::Record {
            root: Some(root),
            kind: 2,
            data: id.repeat(900).into_bytes(),
            links: vec![],
        };
        assert!(matches!(
            grant.click(id.into(), add).await.unwrap(),
            Done {
                replayed: false,
                ..
            }
        ));
    }
    let used = grant.used_bytes();
    grant.revoke().unwrap();
    let grant = install(Limits {
        bytes: used + used / 4,
    });
    let reading = grant.reading().unwrap();
    let ids = || {
        node.observe_snapshot()
            .unwrap()
            .accepted_ids(chat, 32)
            .unwrap()
    };
    let originals = ids();
    // One short losing revision costs more to erase than it frees.
    let view = node.app_chunks(chat);
    let (page, offers) = revision_offers(&view, &package, root).await;
    assert_eq!(offers.len(), 1);
    let (small, _) = grant
        .save_visible(
            reading,
            "small".into(),
            revision(root, "Friday"),
            &page,
            Some(&offers),
        )
        .await
        .unwrap();
    assert!(!small.cleaned);
    assert!(matches!(
        small.outcome,
        Done {
            replayed: false,
            ..
        }
    ));
    let first = ids();
    assert_eq!(first.len(), originals.len() + 1);
    assert!(originals.iter().all(|id| first.contains(id)));
    // Two losing revisions would free space. Without signed opt-in a
    // complete page still authorizes the save, but no cleanup.
    let (page, offers) = revision_offers(&view, &package, root).await;
    assert_eq!(offers.len(), 2);
    let (bounded, _) = grant
        .save_visible(
            reading,
            "bound".into(),
            revision(root, "Thursday"),
            &page,
            None,
        )
        .await
        .unwrap();
    assert!(!bounded.cleaned);
    assert!(matches!(
        bounded.outcome,
        Done {
            replayed: false,
            ..
        }
    ));
    let prior = ids();
    assert_eq!(prior.len(), first.len() + 1);
    assert!(first.iter().all(|id| prior.contains(id)));
    let queued = grant.clone();
    let (page, offers) = revision_offers(&view, &package, root).await;
    let key = package.clone();
    node.tasks
        .node(async move {
            // Both requests enter the queue in the same turn on the node
            // thread. The first changes the winner after the second's read.
            let (winner, stale) = tokio::join!(
                biased;
                queued.click("winner".into(), revision(root, "Sunday")),
                queued.save_visible(
                    reading,
                    "stale".into(),
                    revision(root, "Saturday"),
                    &page,
                    Some(&offers),
                ),
            );
            assert!(matches!(
                winner.unwrap(),
                Done {
                    replayed: false,
                    ..
                }
            ));
            let (save, _) = stale.unwrap();
            assert!(!save.cleaned);
            assert_eq!(
                save.outcome,
                Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
            );

            // The stale page authorized neither command. The same action
            // can be submitted from a fresh page without cleanup.
            let (page, offers) = revision_offers(&view, &key, root).await;
            assert_eq!(offers.len(), 4);
            let (save, _) = queued
                .save_visible(
                    reading,
                    "stale".into(),
                    revision(root, "Saturday"),
                    &page,
                    None,
                )
                .await
                .unwrap();
            assert!(!save.cleaned);
            assert!(matches!(
                save.outcome,
                Done {
                    replayed: false,
                    ..
                }
            ));

            let (page, offers) = revision_offers(&view, &key, root).await;
            let mut late = pin!(queued.save_visible(
                reading,
                "late".into(),
                revision(root, "Monday"),
                &page,
                Some(&offers),
            ));
            assert!(
                poll_fn(|cx| Poll::Ready(late.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            queued.cancel_pending().unwrap();
            let (save, _) = late.await.unwrap();
            assert!(!save.cleaned);
            assert_eq!(save.outcome, Refused(CommandRefusal::NoAccess));
        })
        .await
        .unwrap();
    let before = ids();
    assert_eq!(before.len(), prior.len() + 2);
    assert!(prior.iter().all(|id| before.contains(id)));
    assert_eq!(
        node.app_space(chat, &package, false).unwrap().0,
        grant.used_bytes()
    );
    grant.revoke().unwrap();
    let grant = install(Limits { bytes: 1 });
    let view = node.app_chunks(chat);
    let (page, offers) = revision_offers(&view, &package, root).await;
    assert_eq!(offers.len(), 5);
    let (partial, _) = grant
        .save_visible(
            grant.reading().unwrap(),
            "fresh".into(),
            revision(root, "July"),
            &page,
            Some(&offers),
        )
        .await
        .unwrap();
    assert!(partial.cleaned);
    assert_eq!(
        partial.outcome,
        Refused(CommandRefusal::Feature(AppRefuse::Full))
    );
    let after = ids();
    assert_eq!(after.len(), before.len() - 4);
    assert_eq!(before.iter().filter(|id| !after.contains(id)).count(), 5);
    let (_, mut inputs) = records(&view, &package, 1, None).await;
    inputs.retain(|op| op.item.root == Some(root) && op.item.kind == 1);
    let [winner] = inputs.as_slice() else {
        panic!("expected only the latest revision");
    };
    let body = app_reader::Body::read(winner.item.body.as_ref().unwrap()).unwrap();
    assert_eq!(body.data, b"Saturday");
    assert_eq!(
        node.app_space(chat, &package, false).unwrap().0,
        grant.used_bytes()
    );
    node.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_queued_stop_wakes_access_waiters_even_if_the_caller_leaves() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(&dir.path().join("store.db")).await;
    node.files_ready().await.unwrap();
    node.files_rest().await.unwrap();
    let access = node.watch_access().unwrap();
    let mut waiting = pin!(access.invalidated());
    assert!(
        poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    // Poll and drop on the single node thread. The writer cannot take
    // the queued input until this turn ends.
    let caller = node.clone();
    node.tasks
        .node(async move {
            let mut stop = pin!(caller.stop());
            assert!(
                poll_fn(|cx| Poll::Ready(stop.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
        })
        .await
        .unwrap();
    // The following input can only be refused once the stop has run.
    assert!(node.barrier().await.is_err());
    assert!(!access.current());
    let answer = poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx))).await;
    assert!(answer.is_ready(), "cancelled stop left the waiter asleep");
    node.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_test_that_waits_for_files_of_a_closed_node_hears_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(&dir.path().join("store.db")).await;
    let mut waits = pin!(node.files_linked(DeviceId::from_bytes([9; 32])));
    let first = poll_fn(|cx| Poll::Ready(waits.as_mut().poll(cx))).await;
    assert!(first.is_pending(), "nobody is there");
    node.shutdown().await.unwrap();
    // Everything has ended, so nothing would wake this later.
    let answer = poll_fn(|cx| Poll::Ready(waits.as_mut().poll(cx))).await;
    let Poll::Ready(Err(closed)) = answer else {
        panic!("{answer:?}")
    };
    assert_eq!(closed.to_string(), "the node is closed");
}

#[test]
fn an_action_that_meets_the_end_is_answered_with_what_happened() {
    use n0_future::FutureExt;
    use std::panic::AssertUnwindSafe;

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut seen = BTreeMap::new();
    Hegel::new(|tc| {
        let upto = |n: u8| tc.draw(gs::integers::<u8>().max_value(n));
        let (before, late, other) = (upto(4), upto(3), tc.draw(gs::booleans()));
        let broken = tc.draw(gs::booleans());
        runtime.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("store.db");
            let node = open(&path).await;
            let mut places = Vec::new();
            for _ in 0..late {
                places.push(node.inputs.reserve().await.unwrap());
            }
            let other = other.then(|| tokio::spawn(keep_saving(node.clone(), 100)));
            let mut expected = BTreeSet::new();
            for value in 0..before {
                if node.input(move |s| save(s, value)).await.is_ok() {
                    expected.insert(vec![value]);
                }
            }
            if broken {
                let broke = node.input::<()>(|_| panic!("a fault in the code")).await;
                assert!(broke.unwrap_err().is::<Ended>());
                node.inputs.closed().await;
                *seen.entry("after a fault").or_insert(0) += usize::from(late);
            } else {
                node.shutdown().await.unwrap();
            }
            for (value, place) in (50..).zip(places) {
                let mut asked = pin!(node.input_at(place, move |s| save(s, value)));
                // Everything has ended, so nothing would wake this later.
                let answer = poll_fn(|cx| Poll::Ready(asked.as_mut().poll(cx))).await;
                let Poll::Ready(answer) = answer else {
                    panic!("action {value} waits for ever")
                };
                let refused = answer.unwrap_err();
                assert_eq!(refused.is::<Ended>(), broken, "{refused}");
                *seen.entry("too late").or_insert(0) += 1;
            }
            if let Some(other) = other {
                let done = other.await.unwrap();
                *seen.entry("on another thread").or_insert(0) += done.len();
                expected.extend(done);
            }
            *seen.entry("saved").or_insert(0) += usize::from(before);
            if broken {
                // The writer has ended. Even though it answered every caller,
                // the test must also hear of the one planted panic.
                let fault = AssertUnwindSafe(node.shutdown())
                    .catch_unwind()
                    .await
                    .expect_err("lost the writer panic");
                assert_eq!(
                    *fault.downcast::<String>().unwrap(),
                    r#"node tasks panicked: ["a fault in the code"]"#
                );
                assert_eq!(saved(&path), expected);
            }
            node.shutdown().await.unwrap();
            drop(node);
            assert_eq!(saved(&path), expected);
        });
    })
    .settings(Settings::new().test_cases(100))
    .run();
    eprintln!("ended-input {seen:?}");
    assert!(seen.len() == 4 && seen.values().all(|&n| n > 0), "{seen:?}");
}
