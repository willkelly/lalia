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
            .grant_app(
                chat,
                [[7; 32].as_slice(), b"list"].concat(),
                1,
                [peers::device(1)].into(),
            )
            .unwrap()
    };
    let old = install();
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
            let current = install();
            for n in 0..31 {
                let mut click = pin!(current.click(n.to_string(), Start));
                assert!(
                    poll_fn(|cx| Poll::Ready(click.as_mut().poll(cx)))
                        .await
                        .is_pending()
                );
            }
            current
        })
        .await
        .unwrap();
    node.barrier().await.unwrap();
    let ids = node
        .observe_snapshot()
        .unwrap()
        .accepted_ids(chat, 32)
        .unwrap();
    assert_eq!(
        ids.len(),
        30,
        "queued clicks crossed revocation or the limit"
    );
    assert!(matches!(
        current.click("29".into(), Start).await.unwrap(),
        Done { replayed: true, .. }
    ));
    let limited = Refused(CommandRefusal::Feature(AppRefuse::Limited));
    for id in ["late", "30"] {
        assert_eq!(
            current.click(id.into(), Start).await.unwrap(),
            limited,
            "signed {id}"
        );
    }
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
