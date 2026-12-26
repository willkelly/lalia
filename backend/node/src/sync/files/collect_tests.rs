//! A damaged file is noted first and forgotten by the store later. Only here
//! can a test hold the end where the store asks, and so say when it forgets.
use super::super::input_tests;
use super::*;
use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_proto::ids::NetworkId;
use std::time::Duration;

fn open(dir: &Path) -> (Files, KeepAsked) {
    let id = DeviceId::from_bytes([1; 32]);
    let trust = Trust::new(NetworkId::from_bytes([2; 32]), id, id);
    let files = Files::new(Some(&dir.join("db")), id, Arc::new(trust));
    let asked = locked(&files.asks.1).take().unwrap();
    (files, asked)
}

async fn close(files: Files) {
    files.store().await.unwrap().sync_db().await.unwrap();
    files.close_store().await;
}

/// A device can stop while its store is being opened, and start again at once.
/// The store empties its folder for unfinished files while it already holds the
/// lock of its database, so many of them keep it there.
#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_was_just_opening_can_be_opened_again() {
    const UNFINISHED: usize = 20_000;
    let dir = tempfile::tempdir().unwrap();
    let (files, _asked) = open(dir.path());
    let unfinished = Options::new(files.dir.as_ref().unwrap()).path.temp_path;
    std::fs::create_dir_all(&unfinished).unwrap();
    for i in 0..UNFINISHED {
        std::fs::write(unfinished.join(i.to_string()), []).unwrap();
    }
    let left = || std::fs::read_dir(&unfinished).unwrap().count();
    let holds_the_lock = async {
        while left() == UNFINISHED {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        biased;
        _ = files.store() => panic!("opened before it could be broken off"),
        () = holds_the_lock => {}
    }
    files.close_store().await;
    let (files, _asked) = open(dir.path());
    if let Err(error) = files.store().await {
        panic!("not opened again: {error:#}");
    }
    files.close_store().await;
}

/// As the app does it. None if the store has lost the file meanwhile.
async fn add(files: &Files, bytes: &[u8]) -> Option<BlobHash> {
    let store = files.store().await.unwrap();
    let added = store.blobs().add_bytes(bytes.to_vec()).temp_tag().await;
    if added.as_ref().is_err_and(pictures::is_gone) {
        return None;
    }
    let hash = BlobHash::from_bytes(*added.unwrap().hash().as_bytes());
    store.sync_db().await.unwrap();
    let size = files.whole(hash).await.unwrap()?;
    assert_eq!(size, u64::try_from(bytes.len()).unwrap());
    Some(hash)
}

/// The next run of the store. True if it forgets the file. As in the app, that
/// is decided when the run has begun: the store itself protects only what is
/// added from then on.
async fn run(files: &Files, asked: &mut KeepAsked, hash: BlobHash) -> bool {
    let answer = asked.recv().await.unwrap();
    let forgets = files.to_forget().contains(&hash);
    assert!(!locked(&files.view).collection.holds_back(&hash));
    let keep = [hash].into_iter().filter(|_| !forgets);
    answer.send(Some(keep.map(blob).collect())).unwrap();
    // It is over when the one after it begins.
    asked.recv().await.unwrap().send(None).unwrap();
    forgets
}

/// The disk can refuse to read a file that is there. Whoever took that for a
/// loss would forget a person's own file.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_cannot_be_read_now_is_not_lost() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (files, _asked) = open(dir.path());
    let hash = add(&files, &[7; 1 << 16]).await.unwrap();
    let path = files.copy_path(hash, 1 << 16).unwrap();
    close(files).await;
    let rights = |mode| {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    rights(0);
    let (files, _asked) = open(dir.path());
    let look = async |files: &Files| files.look(&[hash].into()).await;
    assert_eq!(look(&files).await, (vec![], vec![hash]), "(lost, unread)");
    assert!(!locked(&files.view).collection.holds_back(&hash));
    close(files).await;
    rights(0o600);
    let (files, _asked) = open(dir.path());
    assert_eq!(look(&files).await, (vec![], vec![]), "it can be read again");
    close(files).await;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Again {
    Never,
    BeforeTheRun,
    DuringTheRun,
}

#[test]
fn a_damaged_file_is_forgotten_and_what_is_added_again_stays() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut seen = BTreeSet::new();
    Hegel::new(|tc| seen.extend(rt.block_on(history(&tc))))
        .settings(Settings::new().test_cases(400))
        .run();
    // Each of the three times to add it again must have been drawn, also the
    // one during a run, with four kinds of damage (a small file can have two).
    assert_eq!(seen.len(), 3 * (4 + 2), "{seen:?}");
}

async fn history(tc: &TestCase) -> Option<(bool, bool, bool, Again)> {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let large = below(2) == 1;
    let of_hashes = large && below(2) == 1;
    let cut = below(2) == 1;
    let again = [Again::Never, Again::BeforeTheRun, Again::DuringTheRun][below(3)];
    // Only a large one has its hashes in a file of their own.
    let bytes = vec![7; if large { 5 << 20 } else { 1 << 16 }];
    let dir = tempfile::tempdir().unwrap();
    let (files, _asked) = open(dir.path());
    let hash = add(&files, &bytes).await.unwrap();
    let path = Options::new(files.dir.as_ref().unwrap()).path;
    close(files).await;
    let path = match of_hashes {
        true => path.outboard_path(&blob(hash)),
        false => path.data_path(&blob(hash)),
    };
    if cut {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_len(file.metadata().unwrap().len() - 1).unwrap();
    } else {
        std::fs::remove_file(path).unwrap();
    }

    let (files, mut asked) = open(dir.path());
    assert_eq!(files.stored(hash).await.unwrap(), None);
    assert!(locked(&files.view).collection.holds_back(&hash));
    if again == Again::BeforeTheRun {
        assert_eq!(add(&files, &bytes).await, Some(hash));
        // The store protects by itself what was added since its run began.
        // So that run has to end first.
        asked.recv().await.unwrap().send(None).unwrap();
    }
    let mut here = again == Again::BeforeTheRun;
    if again == Again::DuringTheRun {
        let wait = |n: usize| Duration::from_micros(u64::try_from(n * 100).unwrap());
        let (first, second) = (wait(below(40)), wait(below(40)));
        let ((), added) = tokio::join!(
            async {
                tokio::time::sleep(first).await;
                run(&files, &mut asked, hash).await;
            },
            async {
                tokio::time::sleep(second).await;
                add(&files, &bytes).await
            }
        );
        here = added.is_some();
    } else {
        let forgets = run(&files, &mut asked, hash).await;
        assert_eq!(forgets, again != Again::BeforeTheRun);
    }
    if !here {
        // The person chooses it once more, or a fetch brings it.
        assert_eq!(add(&files, &bytes).await, Some(hash));
    }
    // What was said is true of the disk, not only of a file that is open.
    close(files).await;
    let (files, _asked) = open(dir.path());
    let size = u64::try_from(bytes.len()).unwrap();
    assert_eq!(files.stored(hash).await.unwrap(), Some(size));
    let blobs = files.store().await.unwrap().blobs();
    assert_eq!(blobs.get_bytes(blob(hash)).await.unwrap(), bytes);
    close(files).await;
    Some((large, of_hashes, cut, again))
}

/// A message with a file waits until the store has been looked at. The
/// device can close before that.
#[tokio::test]
async fn whoever_waits_for_the_store_hears_the_end_of_the_node() {
    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.files_ready().await.unwrap();
    locked(&node.files.view).checked = false;
    let waits = async {
        let ready = tokio::time::timeout(Duration::from_secs(60), node.files_ready());
        ready.await.expect("waits for a closed device")
    };
    let (ready, closed) = tokio::join!(waits, node.shutdown());
    closed.unwrap();
    ready.unwrap_err();
}

/// An open film keeps its bytes through `Files::films` while the item stays
/// and this device may read the chat, not through a store tag that outlives
/// deletion or lost access.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_open_film_that_is_deleted_or_barred_lets_the_store_rest() {
    use super::super::relays::tests::peers;
    use crate::film::FilmSource;
    use crate::{ChatCommand, ChatFeature, CommandOutcome, CommandRequest};
    use lalia_proto::chat::{AttachmentRef, MessageRef};
    use lalia_proto::ids::AUDIENCE_TAG_CHANNEL;

    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    let mut channel = [1; 32];
    channel[0] = AUDIENCE_TAG_CHANNEL;
    let chat = AudienceId::from_bytes(channel);
    node.apply_roster(peers::roster(1, &[(1, true)], &[1]))
        .await
        .unwrap();
    node.files_ready().await.unwrap();

    // Case 1: the message of an open film is deleted.
    let path = dir.path().join("one.mp4");
    std::fs::write(&path, b"first film").unwrap();
    let number = node.next_draft_file().await.unwrap();
    let one = node
        .add_draft_file(number, chat, FeatureLabel::Chat, path, false)
        .await
        .unwrap()
        .unwrap();
    let outcome = node
        .command::<ChatFeature>(CommandRequest {
            chat,
            action_id: "post-one".into(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: ChatCommand::Post {
                text: "one".into(),
                reply_to: None,
                requested_ms: None,
                attachments: Some(vec![AttachmentRef {
                    blob_hash: one.hash,
                    size: one.size,
                    name: one.name.clone(),
                    mime: None,
                    blind_ref: None,
                    width: None,
                    height: None,
                }]),
                link_preview: None,
                mentioned_member_ids: None,
                poll: None,
            },
        })
        .await
        .unwrap();
    let CommandOutcome::Done {
        device, event_id, ..
    } = outcome
    else {
        panic!("expected Done, got {outcome:?}");
    };
    let key = node
        .file_table()
        .unwrap()
        .into_iter()
        .find(|row| row.file.hash == one.hash)
        .unwrap()
        .key;
    let mut film = node
        .film_when_here(&key)
        .await
        .unwrap()
        .expect("film opens");
    assert_eq!(film.read(0, 5).await.unwrap().as_ref(), b"first");
    let deleted = node
        .command::<ChatFeature>(CommandRequest {
            chat,
            action_id: "delete-one".into(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: ChatCommand::Delete {
                target: MessageRef { device, event_id },
            },
        })
        .await
        .unwrap();
    assert!(
        matches!(deleted, CommandOutcome::Done { .. }),
        "{deleted:?}"
    );
    tokio::time::timeout(Duration::from_secs(10), node.files_rest())
        .await
        .expect("files rest after deleting an open film")
        .unwrap();
    let stored = node.stored_files().await.unwrap().unwrap();
    assert!(
        !stored.contains(&one.hash),
        "deleted film stayed: {stored:?}"
    );
    assert_eq!(
        film.read(0, 5).await.err().unwrap().kind(),
        ErrorKind::NotFound
    );

    // Case 2: a non-own open film is kept under a 0-byte limit while readable,
    // and collected once access to its chat is lost.
    let path = dir.path().join("two.mp4");
    std::fs::write(&path, b"second film").unwrap();
    let number = node.next_draft_file().await.unwrap();
    let two = node
        .add_draft_file(number, chat, FeatureLabel::Chat, path, false)
        .await
        .unwrap()
        .unwrap();
    let outcome = node
        .command::<ChatFeature>(CommandRequest {
            chat,
            action_id: "post-two".into(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: ChatCommand::Post {
                text: "two".into(),
                reply_to: None,
                requested_ms: None,
                attachments: Some(vec![AttachmentRef {
                    blob_hash: two.hash,
                    size: two.size,
                    name: two.name.clone(),
                    mime: None,
                    blind_ref: None,
                    width: None,
                    height: None,
                }]),
                link_preview: None,
                mentioned_member_ids: None,
                poll: None,
            },
        })
        .await
        .unwrap();
    assert!(
        matches!(outcome, CommandOutcome::Done { .. }),
        "{outcome:?}"
    );
    let key = node
        .file_table()
        .unwrap()
        .into_iter()
        .find(|row| row.file.hash == two.hash)
        .unwrap()
        .key;
    // The person lost it and stopped its return, so nothing says any more that
    // it is an own one. Then a click brings it like a file of somebody else,
    // and the limit applies.
    let (hash, again) = (two.hash, key.clone());
    node.input(move |s| {
        s.store.file_lost(hash)?;
        s.store.cancel_file(&again)?;
        s.store.files_deleted(&[hash].into())?;
        let asked = s.store.want_file(&again, None, None)?;
        assert_eq!(asked, lalia_core::Asked::Done);
        s.store.file_arrived(chat, hash, two.size)
    })
    .await
    .unwrap();
    let mut film = node
        .film_when_here(&key)
        .await
        .unwrap()
        .expect("film opens");
    node.set_file_limit(Some(0)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), node.files_rest())
        .await
        .expect("files rest while open film stays")
        .unwrap();
    assert!(
        node.stored_files()
            .await
            .unwrap()
            .unwrap()
            .contains(&two.hash),
        "open film was evicted while still readable"
    );
    assert_eq!(film.read(0, 6).await.unwrap().as_ref(), b"second");
    node.apply_roster(peers::roster(2, &[(1, true)], &[]))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), node.files_rest())
        .await
        .expect("files rest after barring an open film")
        .unwrap();
    let stored = node.stored_files().await.unwrap().unwrap();
    assert!(
        !stored.contains(&two.hash),
        "barred film stayed: {stored:?}"
    );
    assert_eq!(
        film.read(0, 6).await.err().unwrap().kind(),
        ErrorKind::NotFound
    );

    node.shutdown().await.unwrap();
}

/// A blob written to the store whose note was never saved (for example after a
/// failed commit) must still be collected once the first collection run is
/// already over.
#[tokio::test(flavor = "multi_thread")]
async fn an_unnoted_blob_is_collected_after_the_first_run() {
    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.files_ready().await.unwrap();
    // Open the store and wait for initial collection runs to finish.
    let store = node.files.store().await.unwrap();
    assert_eq!(node.stored_files().await.unwrap(), Some(BTreeSet::new()));

    // Put a blob in the store without any `files` or `file_bytes` row.
    let added = store
        .blobs()
        .add_bytes(b"unnoted".to_vec())
        .temp_tag()
        .await
        .unwrap();
    let hash = BlobHash::from_bytes(*added.hash().as_bytes());
    drop(added);
    store.sync_db().await.unwrap();

    tokio::time::timeout(Duration::from_secs(10), node.files_rest())
        .await
        .expect("files rest after collecting an unnoted blob")
        .unwrap();
    let stored = node.stored_files().await.unwrap().unwrap();
    assert!(!stored.contains(&hash), "unnoted blob stayed: {stored:?}");

    node.shutdown().await.unwrap();
}

/// Something can still be leaving when the store fails. Until the timer no run
/// looks at it, so nothing moves, and whoever waits for that must hear it.
#[tokio::test(flavor = "multi_thread")]
async fn files_rest_while_a_failed_store_waits() {
    let limit = Duration::from_secs(10);
    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.files_ready().await.unwrap();
    let chat = AudienceId::from_bytes([1; 32]);
    let number = node.next_draft_file().await.unwrap();
    let (name, bytes) = ("note.txt".into(), b"a pasted file".to_vec());
    let file = node
        .add_draft_picture(number, chat, FeatureLabel::Chat, name, bytes)
        .await
        .unwrap();
    {
        // No timer runs for this one, so only the test ends it.
        let faults = &mut locked(&node.files.view).faults;
        faults.store = Some("no disk".into());
        faults.waits = true;
    }
    // A run can be under way and still decide. It is over after this.
    let stored = node.stored_files().await.unwrap();
    assert_eq!(stored, Some([file.hash].into()));
    node.remove_draft_file(number).await.unwrap();
    // As if the last run before the fault had given it up.
    let leaving = || locked(&node.files.view).collection.leaving.clone();
    locked(&node.files.view)
        .collection
        .leaving
        .insert(file.hash);
    let rest = tokio::time::timeout(limit, node.files_rest()).await;
    rest.expect("files rest while the store has failed")
        .unwrap();
    assert_eq!(leaving(), [file.hash].into(), "a run went on");
    let stored = node.stored_files().await.unwrap();
    assert_eq!(stored, Some([file.hash].into()), "a run deleted it");

    // That the timer ends such a fault is shown by `refused_file` in the peer
    // history.
    {
        let faults = &mut locked(&node.files.view).faults;
        faults.store = None;
        faults.waits = false;
    }
    let rest = tokio::time::timeout(limit, node.files_rest()).await;
    rest.expect("files rest after the fault").unwrap();
    assert_eq!(leaving(), BTreeSet::new());
    assert_eq!(node.stored_files().await.unwrap(), Some(BTreeSet::new()));
    node.shutdown().await.unwrap();
}
