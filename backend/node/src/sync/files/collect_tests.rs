//! A damaged file is noted first and forgotten by the store later. Only here
//! can a test hold the end where the store asks, and so say when it forgets.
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
    let store = files.store().await.unwrap();
    store.sync_db().await.unwrap();
    store.shutdown().await.unwrap();
}

/// As the app does it. None if the store has lost the file meanwhile.
async fn add(files: &Files, bytes: &[u8]) -> Option<BlobHash> {
    let store = files.store().await.unwrap();
    let added = store.blobs().add_bytes(bytes.to_vec()).temp_tag().await;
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
        .settings(Settings::new().test_cases(150))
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
