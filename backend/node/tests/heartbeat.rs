//! The watch over the waits of every test, on real devices. All devices of a
//! process share one loop, so these tests have a process of their own and run
//! one after the other.
#[path = "support/sync_evidence.rs"]
#[allow(dead_code)]
mod evidence;
#[path = "support/sync_harness.rs"]
#[allow(dead_code)]
mod harness;
#[path = "support/saved_profile.rs"]
#[allow(dead_code)]
mod profile;
#[path = "support/worker.rs"]
#[allow(dead_code)]
mod worker;

use lalia_core::CoreConfig;
use lalia_node::sync::Node;
use std::future::pending;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;
use worker::waits;

const FAST: Duration = Duration::from_millis(50);

/// A test with such beats and one device.
fn run(every: Duration, test: impl AsyncFnOnce(Arc<Node>)) {
    static ONE: Mutex<()> = Mutex::new(());
    let _alone = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("1.sqlite"), lalia_node::builtin_features());
    worker::run_at(every, async {
        let node = harness::launch(&core).await;
        worker::watch(&node);
        test(node.clone()).await;
        node.shutdown().await.unwrap();
    });
}

/// The text of the failure that the watch ends it with.
fn fails(every: Duration, test: impl AsyncFnOnce(Arc<Node>)) -> String {
    let ends = catch_unwind(AssertUnwindSafe(|| run(every, test)));
    let why = ends.expect_err("it never ends by itself");
    why.downcast_ref::<String>().expect("a text").clone()
}

/// Ends at this beat. Another task counts, or the test itself would move.
async fn at(beat: u64) {
    let mut beats = worker::beats();
    let reached = async move { drop(beats.wait_for(|&now| now >= beat).await) };
    tokio::spawn(reached).await.unwrap();
}

/// Something holds the state of the device, which its writer needs, until the
/// sender is dropped.
fn hold(node: &Arc<Node>) -> mpsc::Sender<()> {
    let (node, (release, held)) = (node.clone(), mpsc::channel::<()>());
    let (holds, is_held) = mpsc::channel();
    std::thread::spawn(move || {
        node.while_locked(|| {
            holds.send(()).unwrap();
            held.recv().ok();
        });
    });
    is_held.recv().unwrap();
    release
}

#[test]
fn a_device_whose_state_is_held_is_locked() {
    let why = fails(FAST, async |node| {
        let _release = hold(&node);
        waits("a word", pending::<()>()).await;
    });
    let first = why.lines().next().unwrap();
    assert!(first.starts_with("LOCKED: waits for a word ("), "{why}");
    assert!(
        first.contains("DeviceId(") && first.contains("gives no answer: "),
        "{why}"
    );
    assert!(first.contains("the state is held at [\"device"), "{why}");
    #[cfg(target_os = "linux")]
    assert!(why.contains("lalia-node"), "names no threads: {why}");
    #[cfg(not(target_os = "linux"))]
    assert!(why.contains("Thread information is unavailable"), "{why}");
}

#[test]
fn a_word_that_nobody_says_is_waited_for_in_vain() {
    let why = fails(FAST, async |_node| {
        let missing = || "nobody says it".into();
        worker::waits_or("a word", missing, pending::<()>()).await;
    });
    let first = why.lines().next().unwrap();
    assert!(
        first.starts_with("WAITS IN VAIN: waits for a word ("),
        "{why}"
    );
    assert!(why.contains("nobody says it"), "{why}");
    assert!(why.contains("jobs"), "does not say what is owed: {why}");
}

/// Also if the verdict comes in the middle of a step, after the wait has
/// looked for it and before the test as a whole does.
#[test]
fn the_wait_inside_says_what_it_lacks() {
    let chat = profile::personal();
    let why = fails(FAST, async |node| {
        node.apply_roster(profile::roster(&[chat], 1, |_| false))
            .await
            .unwrap();
        node.rebuild(chat).await.unwrap();
        let missing = || "nobody says it".into();
        let word = worker::waits_or("a word", missing, pending::<()>());
        tokio::join!(word, async { worker::give_up() });
    });
    assert!(
        why.starts_with("WAITS IN VAIN: waits for a word ("),
        "{why}"
    );
    assert!(why.contains("nobody says it"), "{why}");
    assert!(
        why.contains(&format!("Rebuild {chat:?}: Preparing")),
        "{why}"
    );
}

#[test]
fn changes_without_end_are_named() {
    let why = fails(Duration::from_millis(10), async |node| {
        let mut limit = 1;
        loop {
            let changes = async {
                node.set_file_limit(Some(limit)).await.unwrap();
                let next = *worker::beats().borrow() + 1;
                at(next).await;
            };
            waits("a word", changes).await;
            limit = if limit == 1 { 2 } else { 1 };
        }
    });
    let first = why.lines().next().unwrap();
    assert!(first.starts_with("STILL BUSY: waits for "), "{why}");
    assert!(first.contains("there still move: device"), "{why}");
}

/// Neither a slow answer nor a long wait is a failure before its limit.
#[test]
fn what_ends_before_its_limit_is_no_failure() {
    run(FAST, async |node| {
        let release = hold(&node);
        waits("half of the limit for an answer", at(70)).await;
        assert!(!worker::all_answered(0), "it answers while it is held");
        drop(release);
        // More than the limit for an answer, and less than that of a wait.
        waits("most of the limit for a wait", at(300)).await;
        assert!(
            worker::all_answered(200),
            "not asked again after its answer"
        );
    });
}

/// The disk of a history fails by the number of its commit.
#[test]
fn a_question_changes_nothing_in_a_device() {
    let saves = |every, asked: bool| {
        let mut ends = Vec::new();
        run(every, async |node| {
            let commits = harness::commits(&node, Some(3));
            let mut watches = [node.watch_files(), node.watch_state()];
            if asked {
                // Until then it may still start.
                at(40).await;
                let progress = node.watch_progress().unwrap();
                watches.iter_mut().for_each(|w| w.mark_unchanged());
                let before = commits.load(SeqCst);
                at(100).await;
                assert!(worker::all_answered(80), "it was never asked");
                let moved = watches.iter().any(|w| w.has_changed().unwrap());
                assert!(!moved && !progress.has_changed().unwrap(), "it moves");
                assert_eq!(commits.load(SeqCst), before, "it commits");
            }
            for limit in 1..=6 {
                let saved = node.set_file_limit(Some(limit)).await.is_ok();
                ends.push((saved, commits.load(SeqCst)));
            }
        });
        ends
    };
    let asked = saves(FAST, true);
    assert!(
        asked.iter().any(|(saved, _)| !saved),
        "the disk never failed"
    );
    assert_eq!(asked, saves(Duration::from_secs(1), false));
}
