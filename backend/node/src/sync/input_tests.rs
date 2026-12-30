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
    use super::readers::ReaderKind::{Dated, Groups, Lists};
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
    let warn = || node.reader_warning(chat, Lists).unwrap();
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
    let lists = Capabilities::decode(&[0x81, 0x82, 1, 1]).unwrap();
    let other = |at, list| {
        node.state
            .lock()
            .unwrap()
            .meetings
            .met(peers::device(4), at, list)
    };
    other(now - month, Some(lists.clone()));
    assert!(warn().old.is_empty());
    assert!(warn().inline.is_empty());
    assert_eq!(warn().unknown, [mia].into());
    other(now - month - 1, Some(lists.clone()));
    assert_eq!(warn().old, [leo].into());
    assert_eq!(warn().inline, [leo].into());
    other(now, Some(lists.clone()));
    assert!(warn().inline.is_empty());
    let dates = || node.reader_warning(chat, Dated).unwrap();
    assert_eq!(dates().old, [leo].into());
    assert_eq!(dates().inline, [leo].into());
    other(now, Some(Capabilities::lists_and_dates()));
    assert!(dates().old.is_empty());
    assert!(dates().inline.is_empty());
    assert_eq!(dates().unknown, [mia].into());
    other(now, None);
    assert_eq!(warn().old, [leo].into());
    other(now, Some(lists.clone()));
    devices[3].1 = false;
    node.apply_roster(peers::roster_with_owners(2, &devices, &[1, 2, 3], owner))
        .await
        .unwrap();
    assert_eq!(warn().old, [leo].into());
    node.acknowledge_readers(chat, Lists).await.unwrap();
    assert!(!warn().ask());
    assert_eq!(warn().inline, [leo].into());
    assert!(dates().ask());
    node.acknowledge_readers(chat, Dated).await.unwrap();
    assert!(!dates().ask());
    node.shutdown().await.unwrap();
    let node = open(&path).await;
    let warning = |kind| node.reader_warning(chat, kind).unwrap();
    assert!(!warning(Lists).ask());
    assert_eq!(warning(Lists).inline, [leo].into());
    assert!(!warning(Dated).ask());
    assert_eq!(warning(Dated).inline, [leo].into());
    assert_eq!(warning(Groups).old, [leo].into());
    node.state
        .lock()
        .unwrap()
        .meetings
        .met(peers::device(2), now, Some(lists));
    assert!(warning(Lists).inline.is_empty());
    assert_eq!(warning(Dated).inline, [leo].into());
    assert_eq!(warning(Groups).inline, [leo].into());
    node.apply_roster(peers::roster_with_owners(3, &devices, &[1, 3], owner))
        .await
        .unwrap();
    assert!(warning(Groups).inline.is_empty());
    assert!(warning(Dated).inline.is_empty());
    node.shutdown().await.unwrap();
}

#[tokio::test]
async fn queued_clicks_survive_the_caller_but_not_revocation() {
    use super::app_writer::{AppAction::Start, AppRefuse};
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
            .grant_app(chat, [[7; 32].as_slice(), b"list"].concat(), 1)
            .unwrap()
    };
    let old = install();
    let paused = old.clone();
    node.tasks
        .node(async move {
            let mut click = pin!(paused.click("paused".into(), Start));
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
            let mut click = pin!(late.click("late".into(), Start));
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
            current.click(format!("first-{n}"), Start).await.unwrap(),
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
                let mut click = pin!(current.click(n.to_string(), Start));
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
    let package = [[7; 32].as_slice(), b"list"].concat();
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
        current.click("29".into(), Start).await.unwrap(),
        Done { replayed: true, .. }
    ));
    let limited = Refused(CommandRefusal::Feature(AppRefuse::Limited));
    for id in ["paused", "late", "30"] {
        assert_eq!(
            current.click(id.into(), Start).await.unwrap(),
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
                queued.click("changed".into(), Start)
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
        current.click("29".into(), Start).await.unwrap(),
        Done { replayed: true, .. }
    ));
    assert_eq!(
        current.click("31".into(), Start).await.unwrap(),
        Refused(CommandRefusal::NoAccess)
    );
    node.shutdown().await.unwrap();
}

#[tokio::test]
async fn list_cleanup_and_save_need_two_places_in_the_minute() {
    use super::app_writer::{AppAction, AppRefuse, Limits};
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
    let package = [[7; 32].as_slice(), b"list"].concat();
    let install = |node: &Arc<Node>, limits| {
        node.watch_access()
            .unwrap()
            .grant_limited(chat, package.clone(), 1, limits)
            .unwrap()
    };
    let initial = install(&node, Limits::DEFAULT);
    let (_, root) = initial
        .click_at(initial.reading().unwrap(), "start".into(), AppAction::Start)
        .await
        .unwrap();
    let root = root.unwrap();
    let first = initial.used_bytes();
    assert!(matches!(
        initial
            .click("sample".into(), AppAction::Start)
            .await
            .unwrap(),
        Done {
            replayed: false,
            ..
        }
    ));
    let unit = initial.used_bytes() - first;
    for title in ["first", "second"] {
        let rename = AppAction::rename(root, title.repeat(40)).unwrap();
        assert!(matches!(
            initial.click(title.into(), rename).await.unwrap(),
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
                .click(format!("start-{filled}-{i}"), AppAction::Start)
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
        let action = AppAction::rename(root, "Sunday".into()).unwrap();
        let save = || grant.save_press(reading, format!("save-{filled}"), action.clone(), true);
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
            // The first press made another title disposable.
            assert!(answer.cleaned);
            assert_eq!(removed, 2);
            assert_eq!(after.len(), before.len());
        }
        let (replay, _) = save().await.unwrap();
        assert!(!replay.cleaned);
        assert!(matches!(replay.outcome, Done { replayed: true, .. }));
        assert_eq!(ids(), after);
        assert_eq!(
            grant.click("over".into(), AppAction::Start).await.unwrap(),
            limited
        );
        assert_eq!(grant.used_bytes(), used());
        grant.revoke().unwrap();
        drop(grant);
        let again = install(&node, Limits::DEFAULT);
        assert_eq!(
            again.click("again".into(), AppAction::Start).await.unwrap(),
            limited
        );
        assert_eq!(ids(), after);
        again.revoke().unwrap();
        node.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn queued_list_cleanup_requires_the_same_history_and_permission() {
    use super::app_writer::{AppAction, AppRefuse, AppValue, Limits};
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
    let package = [[7; 32].as_slice(), b"list"].concat();
    let install = |limits| {
        node.watch_access()
            .unwrap()
            .grant_limited(chat, package.clone(), 1, limits)
            .unwrap()
    };
    let grant = install(Limits::DEFAULT);
    let (_, start) = grant
        .click_at(
            grant.reading().unwrap(),
            "start".into(),
            AppAction::titled("Picnic".into()).unwrap(),
        )
        .await
        .unwrap();
    let root = start.unwrap();
    let rename = move |s: &str| AppAction::rename(root, s.into()).unwrap();
    for id in ["first", "second"] {
        assert!(matches!(
            grant.click(id.into(), rename(id)).await.unwrap(),
            Done {
                replayed: false,
                ..
            }
        ));
    }
    // Leave room for four saves while inside the 80% band.
    for id in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        let add = AppAction::Apply {
            root,
            target: None,
            kind: 1,
            value: AppValue::Text(id.repeat(900)),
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
    // One short losing title costs more to erase than it frees.
    let (small, _) = grant
        .save_press(reading, "small".into(), rename("Friday"), true)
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
    // Two losing titles would free space, but even the first root is
    // over this scan's evidence bound. Keep both and save normally.
    let (bounded, _) = grant
        .save_press_with(reading, "bound".into(), rename("Thursday"), Some(0))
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
    node.tasks
        .node(async move {
            // Both requests enter the queue in the same turn on the node
            // thread. The first changes the winner after the second's scan.
            let (winner, stale) = tokio::join!(
                biased;
                queued.click("winner".into(), rename("Sunday")),
                queued.save_press(reading, "stale".into(), rename("Saturday"), true),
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
            assert!(matches!(
                save.outcome,
                Done {
                    replayed: false,
                    ..
                }
            ));

            let mut late = pin!(queued.save_press(reading, "late".into(), rename("Monday"), true));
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
    let (partial, _) = grant
        .save_press(
            grant.reading().unwrap(),
            "fresh".into(),
            rename("July"),
            true,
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
    let view = node.app_lists(chat);
    let lists = view
        .select(
            view.revision().unwrap(),
            app_reader::Selection {
                package: package.clone(),
                format: 1,
                named: true,
                open: Some(root),
                after: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lists.title.as_deref(), Some("Saturday"));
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
