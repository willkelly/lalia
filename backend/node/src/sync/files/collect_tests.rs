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

/// The store moves the new bytes to the old name, opens them and then
/// records them. Let a real run take them at that name. Give the result of
/// the open, or the tag if the open already succeeded, to the same code as
/// a chosen file.
async fn taken_while_adding(opened: bool) {
    let dir = tempfile::tempdir().unwrap();
    let (files, mut asked) = open(dir.path());
    let bytes = vec![7; 1 << 16];
    let hash = add(&files, &bytes).await;
    let size = u64::try_from(bytes.len()).unwrap();
    let path = files.copy_path(hash, size).unwrap();
    asked.recv().await.unwrap().send(None).unwrap();
    let sweep = asked.recv().await.unwrap();
    let store = files.store().await.unwrap();
    let tag = store.tags().temp_tag(blob(hash)).await.unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let file = opened.then(|| std::fs::File::open(&path).unwrap());
    sweep.send(Some(Default::default())).unwrap();
    let next = asked.recv().await.unwrap();
    assert_eq!(files.whole(hash).await.unwrap(), None);
    let added = if opened {
        drop(file);
        Ok(tag)
    } else {
        drop(tag);
        let error = std::fs::File::open(path).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
        Err(error.into())
    };
    let source = pictures::Source::Content(bytes.clone().into());
    let (tag, kept) = source.finish(&files, "", added).await.unwrap();
    assert_eq!((tag.hash(), kept), (blob(hash), size));
    next.send(Some(Default::default())).unwrap();
    let later = asked.recv().await.unwrap();
    later.send(Some(Default::default())).unwrap();
    asked.recv().await.unwrap().send(None).unwrap();
    assert_eq!(files.stored(hash).await.unwrap(), Some(size));
    drop(tag);
    close(files).await;
    let (files, _asked) = open(dir.path());
    let blobs = files.store().await.unwrap().blobs();
    assert_eq!(blobs.get_bytes(blob(hash)).await.unwrap(), bytes);
    close(files).await;
}

#[tokio::test]
async fn adding_again_when_the_store_cannot_open_the_new_copy() {
    taken_while_adding(false).await;
}

#[tokio::test]
async fn adding_again_when_the_store_loses_the_open_copy() {
    taken_while_adding(true).await;
}

#[tokio::test]
async fn adding_again_reports_a_second_loss() {
    let dir = tempfile::tempdir().unwrap();
    let (files, _asked) = open(dir.path());
    let bytes = vec![7; 1 << 16];
    let path = dir.path().join("note.txt");
    std::fs::write(&path, &bytes).unwrap();
    let hash = BlobHash::from_bytes(*iroh_blobs::Hash::new(&bytes).as_bytes());
    let source = pictures::Source::File(path, hash);
    let copy = files.copy_path(hash, 1 << 16).unwrap();
    let lost = std::fs::File::open(&copy).unwrap_err();
    files.after_next_copy(Box::new(move || std::fs::remove_file(copy).unwrap()));
    let result = source.finish(&files, "", Err(lost.into())).await;
    let error = result.unwrap_err();
    assert_eq!(
        error.to_string(),
        "read the file: the store lost the second copy"
    );
    close(files).await;
}

#[tokio::test]
async fn adding_again_keeps_the_list_of_a_shared_folder() {
    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    let bytes = vec![3; 1 << 16];
    let hash = BlobHash::from_bytes(*iroh_blobs::Hash::new(&bytes).as_bytes());
    let path = node.files.copy_path(hash, 1 << 16).unwrap();
    node.after_next_copy(move || std::fs::remove_file(path).unwrap());
    let (tag, size) = node.keep_list(bytes.clone()).await.unwrap();
    assert_eq!((tag.hash(), size), (blob(hash), 1 << 16));
    let blobs = node.files.store().await.unwrap().blobs();
    assert_eq!(blobs.get_bytes(blob(hash)).await.unwrap(), bytes);
    drop(tag);
    node.shutdown().await.unwrap();
}

#[tokio::test]
async fn adding_again_rejects_a_change_beyond_the_start_of_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    let size = lalia_pictures::MAX_BYTES + 2;
    let path = dir.path().join("film.mkv");
    let film = std::fs::File::create(&path).unwrap();
    film.set_len(size).unwrap();
    let mut hash = blake3::Hasher::new();
    hash.update_reader(std::fs::File::open(&path).unwrap())
        .unwrap();
    let hash = BlobHash::from_bytes(*hash.finalize().as_bytes());
    let copy = node.files.copy_path(hash, size).unwrap();
    node.after_next_copy(move || {
        std::fs::remove_file(copy).unwrap();
        film.set_len(size - 1).unwrap();
    });
    let chat = AudienceId::from_bytes([1; 32]);
    let number = node.next_draft_file().await.unwrap();
    let add = node.add_draft_file(number, chat, FeatureLabel::Chat, path, false);
    assert_eq!(add.await.unwrap_err().to_string(), in_place::CHANGED);
    assert!(node.file_table().unwrap().is_empty());
    node.shutdown().await.unwrap();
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

async fn add(files: &Files, bytes: &[u8]) -> BlobHash {
    let source = pictures::Source::Content(bytes.to_vec().into());
    let (tag, size) = source.copy(files, "").await.unwrap();
    assert_eq!(size, u64::try_from(bytes.len()).unwrap());
    BlobHash::from_bytes(*tag.hash().as_bytes())
}

/// The disk can refuse to read a file that is there. Whoever took that for a
/// loss would forget a person's own file.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_cannot_be_read_now_is_not_lost() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (files, _asked) = open(dir.path());
    let hash = add(&files, &[7; 1 << 16]).await;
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
    let hash = add(&files, &bytes).await;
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
        assert_eq!(add(&files, &bytes).await, hash);
        // The store protects by itself what was added since its run began.
        // So that run has to end first.
        asked.recv().await.unwrap().send(None).unwrap();
    }
    // The run has read the tags. Only the file already added is whole.
    let answer = asked.recv().await.unwrap();
    let forgets = files.to_forget().contains(&hash);
    assert_eq!(forgets, again != Again::BeforeTheRun);
    assert!(!locked(&files.view).collection.holds_back(&hash));
    let keep = [hash].into_iter().filter(|_| !forgets);
    answer.send(Some(keep.map(blob).collect())).unwrap();
    if again == Again::DuringTheRun {
        assert_eq!(add(&files, &bytes).await, hash);
    }
    // The run is over when the one after it begins.
    asked.recv().await.unwrap().send(None).unwrap();
    if again == Again::Never {
        assert_eq!(add(&files, &bytes).await, hash);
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

/// A draft can come and go before either change has been shown. Seeing the
/// same empty table again does not mean the intervening read has finished.
#[tokio::test]
async fn files_loaded_waits_for_changes_that_cancel_each_other() {
    use n0_future::future::poll_once;

    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.files_ready().await.unwrap();
    node.files_rest().await.unwrap();
    let gate = node.files.probe.table_gate.lock().await;
    let chat = AudienceId::from_bytes([1; 32]);
    let number = node.next_draft_file().await.unwrap();
    let name = "note.txt".into();
    let bytes = b"a pasted file".to_vec();
    node.add_draft_picture(number, chat, FeatureLabel::Chat, name, bytes)
        .await
        .unwrap();
    node.files.stop("no room");
    let mut added = std::pin::pin!(node.files_loaded());
    assert!(poll_once(&mut added).await.is_none());
    node.files.go_on();
    node.remove_draft_file(number).await.unwrap();
    assert!(node.file_table().unwrap().is_empty());
    assert!(node.files(&[chat]).is_empty());
    let mut removed = std::pin::pin!(node.files_loaded());
    assert!(poll_once(&mut removed).await.is_none());
    drop(gate);
    removed.await.unwrap();
    added.await.unwrap();
    assert!(node.files(&[chat]).is_empty());
    node.shutdown().await.unwrap();
}

/// A message with a file waits until the store has been looked at. The
/// device can close or the database can fail before that.
#[tokio::test]
async fn whoever_waits_for_the_store_hears_the_end_of_the_node() {
    use n0_future::future::poll_once;

    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.files_ready().await.unwrap();
    node.files_rest().await.unwrap();
    let _held = node.hold_file_driver().await;
    locked(&node.files.view).checked = false;
    let mut waiting = std::pin::pin!(node.files_ready());
    assert!(poll_once(&mut waiting).await.is_none());
    node.files.stop("inventory failed");
    let fresh = poll_once(node.files_ready())
        .await
        .expect("waited for recovery");
    assert_eq!(fresh.unwrap_err().to_string(), "inventory failed");
    assert_eq!(waiting.await.unwrap_err().to_string(), "inventory failed");
    node.files.go_on();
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
#[cfg(any(unix, windows))]
#[tokio::test(flavor = "multi_thread")]
async fn an_open_film_that_is_deleted_or_barred_lets_the_store_rest() {
    use super::super::relays::tests::peers;
    use crate::film::FilmSource;
    use crate::film::matroska::Available;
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
    let (one, _) = node
        .add_draft_file(number, chat, FeatureLabel::Chat, path, false)
        .await
        .unwrap()
        .unwrap();
    let outcome = node
        .command_with::<ChatFeature>(
            CommandRequest {
                chat,
                action_id: "post-one".into(),
                base_nr: None,
                base_fingerprint: None,
                explicit_event_id: None,
                command: ChatCommand::Post {
                    label: Default::default(),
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
            },
            vec![number],
        )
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
        .film_when_here(&key, 1)
        .await
        .unwrap()
        .expect("film opens");
    assert_eq!(film.read(0, 5).await.unwrap().as_ref(), b"first");
    let index = film.index().unwrap();
    let loaded = film.loaded();
    let aims = node.files.aims.subscribe();
    assert_eq!(index.read_at(6, 4).await.unwrap().as_ref(), b"film");
    assert_eq!(loaded.borrow().at, 5);
    assert!(!loaded.borrow().waits);
    assert!(!aims.has_changed().unwrap());
    let deleted = node
        .command::<ChatFeature>(CommandRequest {
            chat,
            action_id: "delete-one".into(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: ChatCommand::Delete {
                for_good: false,
                target: MessageRef { device, event_id },
            },
        })
        .await
        .unwrap();
    assert!(
        matches!(deleted, CommandOutcome::Done { .. }),
        "{deleted:?}"
    );
    assert!(index.read_at(6, 4).await.is_none());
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
    let (two, _) = node
        .add_draft_file(number, chat, FeatureLabel::Chat, path, false)
        .await
        .unwrap()
        .unwrap();
    let outcome = node
        .command_with::<ChatFeature>(
            CommandRequest {
                chat,
                action_id: "post-two".into(),
                base_nr: None,
                base_fingerprint: None,
                explicit_event_id: None,
                command: ChatCommand::Post {
                    label: Default::default(),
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
            },
            vec![number],
        )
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
        .film_when_here(&key, 1)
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
    let index = film.index().unwrap();
    assert_eq!(index.read_at(0, 6).await.unwrap().as_ref(), b"second");
    node.apply_roster(peers::roster(2, &[(1, true)], &[]))
        .await
        .unwrap();
    assert!(index.read_at(0, 6).await.is_none());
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

/// The file that still does not fit may look just the same, but whoever
/// advances the clock needs to hear that there is a next try.
#[tokio::test]
async fn a_new_folder_deadline_wakes_file_readers() {
    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.files_rest().await.unwrap();
    node.lists_read().await.unwrap();
    let mut files = node.watch_files();
    assert_eq!(node.files_due(), None);
    node.folder_failed().await;
    let due = node.files_due().unwrap();
    assert!(files.has_changed().unwrap(), "no sign of the next try");
    files.borrow_and_update();
    node.folder_failed().await;
    assert_eq!(node.files_due(), Some(due));
    assert!(!files.has_changed().unwrap(), "the same try woke readers");
    node.folder_worked(0).await;
    assert_eq!(node.files_due(), None);
    assert!(files.has_changed().unwrap(), "no sign that the wait ended");
    node.shutdown().await.unwrap();
}

/// A source has answered. Somebody looking now sees Waiting. The fetch
/// itself may never answer, so its start must be visible on its own.
#[tokio::test]
async fn the_start_of_a_fetch_wakes_file_readers() {
    use super::super::relays::tests::peers;
    use lalia_proto::files::Note;
    use lalia_proto::ids::AUDIENCE_TAG_CHANNEL;

    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.apply_roster(peers::roster(1, &[(1, true), (2, true)], &[1, 2]))
        .await
        .unwrap();
    node.files_ready().await.unwrap();
    let mut channel = [1; 32];
    channel[0] = AUDIENCE_TAG_CHANNEL;
    let file = FileId {
        chat: AudienceId::from_bytes(channel),
        hash: BlobHash::from_bytes([1; 32]),
    };
    // One step on the node's thread, before the fetch gets a turn.
    let here = node.clone();
    let told = node
        .tasks
        .node(async move {
            let files = &here.files;
            let peer = peers::device(2);
            let link = {
                let mut exchange = files.exchange();
                let link = exchange.link_up(peer);
                exchange.set_wanted(vec![(file, 1, Turn::First)]);
                assert!(exchange.note(link, Note::Answer(file, true)));
                assert_eq!(exchange.moment(file), Moment::Waiting);
                link
            };
            let changed = here.watch_files();
            let revision = locked(&files.view).revision;
            files.step(&here, revision, false).await;
            assert_eq!(files.exchange().moment(file), Moment::Fetching(peer));
            files.exchange().link_down(link);
            changed.has_changed().unwrap()
        })
        .await
        .unwrap();
    node.shutdown().await.unwrap();
    assert!(told, "the fetch woke nobody");
}

/// The store asks what to keep even when all the files stay as they are.
/// That alone must not set the readers of shared folders to work.
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_collection_leaves_the_files_quiet() {
    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.files_ready().await.unwrap();
    node.files.store().await.unwrap();
    node.files_rest().await.unwrap();
    node.lists_read().await.unwrap();
    let mut files = node.watch_files();
    assert_eq!(node.stored_files().await.unwrap(), Some(BTreeSet::new()));
    assert!(!files.has_changed().unwrap(), "an idle run woke readers");

    let chat = AudienceId::from_bytes([1; 32]);
    let number = node.next_draft_file().await.unwrap();
    node.add_draft_picture(number, chat, FeatureLabel::Chat, "note.txt".into(), vec![1])
        .await
        .unwrap();
    node.files_rest().await.unwrap();
    assert!(files.has_changed().unwrap(), "a new draft woke nobody");
    files.borrow_and_update();
    assert_eq!(node.stored_files().await.unwrap().unwrap().len(), 1);
    assert!(
        !files.has_changed().unwrap(),
        "keeping a draft woke readers"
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

/// The writer can stop or resume between two rows even while the reader
/// holds the exchange and the view. Only the next answer should change.
#[test]
fn one_answer_has_one_database_fault() {
    let dir = tempfile::tempdir().unwrap();
    let (files, _asked) = open(dir.path());
    let exchange = files.exchange();
    let view = locked(&files.view);
    let wanted = |n| FileRow {
        key: FileKey {
            chat: AudienceId::from_bytes([1; 32]),
            feature: FeatureLabel::Chat,
            item: vec![n],
            part: 0,
        },
        file: FileRef {
            hash: BlobHash::from_bytes([n; 32]),
            size: 1,
            name: "note".into(),
            shape: None,
        },
        bytes: Bytes::Wanted,
        stored: false,
        lies: None,
        given: false,
        save: Save::No,
        place: None,
        original_known: false,
    };
    let (a, b) = (wanted(1), wanted(2));
    let answer = || files.states(&view, &exchange);
    let before = answer();
    let first = before(&a);
    files.stop("no room");
    let second = before(&b);
    let stopped = answer();
    let third = stopped(&a);
    files.go_on();
    let fourth = stopped(&b);
    let after = answer();
    let fault = FileState::StoreFault("no room".into());
    assert_ne!(first, fault);
    assert_eq!([after(&a), after(&b)], [first.clone(), first.clone()]);
    assert_eq!([second, third, fourth], [first, fault.clone(), fault]);
}

/// Seed 145, batch 18, history 7. The first run forgets an unused path
/// after deciding what to keep. Only the second can give up the partial
/// file, and only the third knows that its bytes are gone.
#[tokio::test]
async fn files_rest_after_the_last_path_and_its_partial_file_are_gone() {
    use n0_future::future::poll_once;

    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.files_ready().await.unwrap();
    node.set_files_stay(true);
    let path = dir.path().join("one.txt");
    std::fs::write(&path, b"one").unwrap();
    let left = node.leave_files(vec![path]).await.unwrap();
    let hash = left.files[0].as_ref().unwrap().hash;
    let chat = AudienceId::from_bytes([1; 32]);
    node.input(move |s| s.store.set_file_reached(chat, hash, 1))
        .await
        .unwrap();
    drop(left);
    node.files_rest().await.unwrap();

    // Run the collections ourselves, without a real-time interval.
    let mut options = Options::new(dir.path());
    options.gc = None;
    let store = FsStore::load_with_opts(dir.path().join("blobs.db"), options)
        .await
        .unwrap();
    assert!(node.files.store.set(store).is_ok());
    let mut rest = std::pin::pin!(node.files_rest());
    assert!(poll_once(&mut rest).await.is_none());
    node.files.collect(&node).await;
    let reached = || node.input(move |s| s.store.file_reached(chat, hash));
    assert_eq!(reached().await.unwrap(), 1);

    // Hold the second run before it can ask the writer.
    let places = node
        .inputs
        .reserve_many(node.inputs.max_capacity())
        .await
        .unwrap();
    let mut second = std::pin::pin!(node.files.collect(&node));
    assert!(poll_once(&mut second).await.is_none());
    let early = poll_once(&mut rest).await;
    drop(places);
    assert!(early.is_none(), "the second run has only started");
    second.await;
    assert_eq!(locked(&node.files.view).collection.leaving, [hash].into());
    assert!(poll_once(&mut rest).await.is_none());
    node.files.collect(&node).await;
    assert_eq!(reached().await.unwrap(), 0);
    node.files.collect(&node).await;
    assert!(poll_once(&mut rest).await.transpose().unwrap().is_some());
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
    let (file, _) = node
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

/// A collection has let go of a file, but a reader still holds its bytes.
/// While the writer is stopped no collection can finish that deletion.
#[tokio::test(flavor = "multi_thread")]
async fn files_rest_while_a_failed_database_waits() {
    use n0_future::future::poll_once;

    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.files_ready().await.unwrap();
    let chat = AudienceId::from_bytes([1; 32]);
    let number = node.next_draft_file().await.unwrap();
    let (name, bytes) = ("note.txt".into(), b"a pasted file".to_vec());
    let (file, _) = node
        .add_draft_picture(number, chat, FeatureLabel::Chat, name, bytes)
        .await
        .unwrap();
    let store = node.files.store().await.unwrap();
    let tag = store.tags().temp_tag(blob(file.hash)).await.unwrap();
    node.remove_draft_file(number).await.unwrap();
    node.files_loaded().await.unwrap();
    let leaving = || locked(&node.files.view).collection.leaving.clone();
    assert_eq!(node.stored_files().await.unwrap(), Some([file.hash].into()));
    assert_eq!(leaving(), [file.hash].into());

    node.files.stop("no room for this file");
    // Let the last collection that could sweep finish with the tag.
    assert_eq!(node.stored_files().await.unwrap(), Some([file.hash].into()));
    drop(tag);
    store.sync_db().await.unwrap();
    assert_eq!(node.files_move(), None);
    // While stopped, two starts suffice: neither can decide what to keep.
    let mut rest = std::pin::pin!(node.files_rest());
    let early = poll_once(&mut rest).await.transpose().unwrap();
    assert_eq!(node.stored_files().await.unwrap(), Some([file.hash].into()));
    let rested = early.is_some() || poll_once(&mut rest).await.transpose().unwrap().is_some();
    assert_eq!(leaving(), [file.hash].into());
    node.files.go_on();
    node.files_rest().await.unwrap();
    assert!(leaving().is_empty());
    assert_eq!(node.stored_files().await.unwrap(), Some(BTreeSet::new()));
    node.shutdown().await.unwrap();
    assert!(rested, "nothing moves until the database resumes");
}

/// The person sees how far a chosen file is read, and can leave it out.
#[tokio::test]
async fn a_chosen_file_says_how_far_it_is_read_and_ends_when_it_is_left_out() {
    use lalia_proto::files::SMALL;
    use std::task::{Context, Waker};

    const SIZE: u64 = 10_000_000;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("film.mkv");
    std::fs::write(&path, vec![7; usize::try_from(SIZE).unwrap()]).unwrap();
    let read = |files: &Arc<Files>, ends_at: Option<u64>| {
        let mut film = ReadingFile::new(5);
        film.may_have_place = true;
        locked(&files.view).reading.insert(5, film);
        let mut said = Vec::new();
        let seen = std::cell::RefCell::new(&mut said);
        let goes_on = files.reads(5);
        let taken = in_place::take_in(
            path.to_str().unwrap().into(),
            String::new(),
            None,
            |done, size| {
                assert_eq!(size, SIZE);
                if ends_at.is_some_and(|end| done >= end) {
                    locked(&files.view).reading.remove(&5);
                }
                let before = *files.changed.borrow();
                let goes_on = goes_on(done, size);
                let told = *files.changed.borrow() - before;
                seen.borrow_mut().push((done, told, goes_on));
                goes_on
            },
        );
        (taken, said)
    };
    let files = Arc::new(open(dir.path()).0);
    // Check the two reads can start together without timing either disk.
    let film = files.choose_turn("disk", SMALL + 1).await;
    let mut cx = Context::from_waker(Waker::noop());
    let mut photo = std::pin::pin!(files.choose_turn("disk", SMALL));
    let photo = photo.as_mut().poll(&mut cx);
    assert!(photo.is_ready(), "a photo waits for a film");
    for size in [1, SMALL + 1] {
        let mut next = std::pin::pin!(files.choose_turn("disk", size));
        assert!(next.as_mut().poll(&mut cx).is_pending(), "a third read");
    }
    drop((film, photo));
    let (taken, said) = read(&files, None);
    assert_eq!(taken.unwrap().unwrap().at.size, SIZE);
    assert!(locked(&files.view).reading[&5].may_have_place);
    // Each percent is told once, though there are more pieces.
    let told = said.iter().filter(|(_, told, _)| *told > 0);
    let told: Vec<_> = told
        .map(|&(done, told, _)| (done * 100 / SIZE, told))
        .collect();
    let percents = said.last().unwrap().0 * 100 / SIZE;
    assert!(percents >= 99 && said.len() > 101, "{} pieces", said.len());
    assert_eq!(told, (0..=percents).map(|n| (n, 1)).collect::<Vec<_>>());

    let (taken, said) = read(&files, Some(SIZE / 2));
    assert!(taken.is_err());
    let (last, before) = said.split_last().unwrap();
    assert!(
        !last.2
            && before
                .iter()
                .all(|(done, _, goes_on)| *goes_on && *done < SIZE / 2)
    );
    assert!(locked(&files.view).reading.is_empty(), "it came back");
}
