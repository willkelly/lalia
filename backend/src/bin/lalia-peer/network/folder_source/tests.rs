use super::*;
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

const GENESIS: Id = [11; 32];
const ENDPOINT: Id = [12; 32];

impl Source {
    // Wait for a watch event or a worker result, consuming progress along the way.
    async fn next(&mut self) {
        while !self.update().await {
            assert!(self.busy());
            assert!(self.view().is_none());
            assert!(self.visible().is_none());
            assert!(self.progress().is_some());
        }
    }
}

fn key() -> SigningKey {
    SigningKey::from_bytes(&[13; 32])
}

async fn choose(dir: &Path) -> Source {
    let root = dir.join("Books");
    fs::create_dir_all(root.join("fiction")).unwrap();
    fs::write(root.join("fiction/story"), b"draft").unwrap();
    let mut source = Source::default();
    source.load(dir, GENESIS, ENDPOINT, &key());
    source.choose(root).unwrap();
    source.next().await;
    assert!(source.view().is_some());
    source
}

fn confirm(source: &mut Source, dir: &Path, auto: bool) {
    let id = source.view().unwrap()["id"].as_str().unwrap().to_owned();
    if auto {
        source
            .confirm_with_auto(&id, true, dir, GENESIS, ENDPOINT, &key())
            .unwrap();
    } else {
        source.confirm(&id, dir, GENESIS, ENDPOINT, &key()).unwrap();
    }
    assert_eq!(source.auto_publish(), auto);
    assert!(source.view().is_none());
}

fn refresh(source: &mut Source, dir: &Path) {
    source.publish_if_ready(dir, GENESIS, ENDPOINT, &key());
}

async fn restart(dir: &Path) -> Source {
    let mut source = Source::default();
    source.load(dir, GENESIS, ENDPOINT, &key());
    assert!(source.busy());
    source.next().await;
    refresh(&mut source, dir);
    source
}

#[hegel::test]
fn live_files_are_the_approved_intersection_after_every_review(tc: hegel::TestCase) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(review_history(tc));
}

async fn review_history(tc: hegel::TestCase) {
    use hegel::generators as gs;
    use std::collections::BTreeMap;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut source = choose(dir).await;
    assert!(source.visible().is_none());
    confirm(&mut source, dir, false);
    // Model only paths and plaintext, independently of keys, ordering,
    // scan indexes and the diff used for the review.
    let mut disk = BTreeMap::from([("fiction/story", *b"draft")]);
    let mut approved = disk.clone();
    let mut stale: Option<String> = None;
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(8)) {
        let name = ["fiction/story", "fiction/other", "fiction!"]
            [tc.draw(gs::integers::<usize>().max_value(2))];
        let path = dir.join("Books").join(name);
        if disk.contains_key(name) && tc.draw(gs::booleans()) {
            fs::remove_file(path).unwrap();
            disk.remove(name);
        } else {
            let bytes = if tc.draw(gs::booleans()) {
                *b"draft"
            } else {
                *b"final"
            };
            fs::write(path, bytes).unwrap();
            disk.insert(name, bytes);
        }
        assert!(source.visible().is_none());
        if tc.draw(gs::booleans()) {
            drop(source);
            source = restart(dir).await;
        } else {
            source.rescan().unwrap();
            assert!(source.visible().is_none());
            source.next().await;
        }
        if let Some(id) = stale.take() {
            assert!(source.confirm(&id, dir, GENESIS, ENDPOINT, &key()).is_err());
        }
        let review = source.view();
        assert_eq!(review.is_some(), approved != disk);
        if let Some(view) = review {
            stale = Some(view["id"].as_str().unwrap().to_owned());
            if tc.draw(gs::booleans()) {
                confirm(&mut source, dir, false);
                approved = disk.clone();
            } else if tc.draw(gs::booleans()) {
                source.cancel();
            }
        }
        let expected = disk
            .iter()
            .filter(|(name, bytes)| approved.get(*name) == Some(*bytes))
            .map(|(&name, bytes)| (name, *blake3::hash(bytes).as_bytes()))
            .collect::<BTreeMap<_, _>>();
        let listing = source.visible().unwrap();
        assert_eq!(listing.entries.len(), expected.len());
        for entry in &listing.entries {
            assert_eq!(expected.get(entry.path.as_str()), Some(&entry.digest));
        }
    }
}

#[test]
fn index_failures_are_distinct_from_watch_exhaustion() {
    use io::ErrorKind::*;
    for (kind, expected) in [
        (StorageFull, INDEX_FULL),
        (QuotaExceeded, INDEX_FULL),
        (ReadOnlyFilesystem, INDEX_READ_ONLY),
        (Unsupported, INDEX_UNSUPPORTED),
        (InvalidData, SCAN_ERROR),
    ] {
        let error = io::Error::from(kind);
        assert!(!tree::watch_limit(&error));
        assert_eq!(index_error(error), expected);
    }
}

#[tokio::test]
async fn component_order_during_scan_preserves_inline_wire_order() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Books");
    fs::create_dir_all(root.join("a")).unwrap();
    fs::write(root.join("a/b"), b"nested").unwrap();
    fs::write(root.join("a!"), b"sibling").unwrap();
    let mut source = choose(tmp.path()).await;
    let paths = source
        .current
        .as_ref()
        .unwrap()
        .snapshot
        .files()
        .map(|r| r.unwrap().1)
        .collect::<Vec<_>>();
    assert_eq!(paths, ["a/b", "a!", "fiction/story"]);
    confirm(&mut source, tmp.path(), true);
    let published = source.visible().unwrap();
    assert_eq!(published.entries[0].path, "a!");
    assert_eq!(published.entries[1].path, "a/b");
    drop(source);
    let fresh = restart(tmp.path()).await;
    assert_eq!(fresh.visible().unwrap(), published);
    assert!(fresh.view().is_none());
}

#[test]
fn archived_measurements_follow_stamps_when_ordinals_shift() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("Books");
    fs::create_dir_all(root.join("a"))?;
    let kept = root.join("a/kept");
    let edited = root.join("a!");
    fs::write(&kept, b"kept")?;
    fs::write(&edited, b"old!")?;
    let indexes = ReviewIndexes::new(tmp.path());
    let run = |cache, measured: &mut Vec<String>| {
        let Ok((scan, Some(review))) = scan(
            &indexes,
            &root,
            None,
            None,
            cache,
            || false,
            &mut |progress| {
                if progress.phase == "measure" && measured.last() != Some(&progress.path) {
                    measured.push(progress.path);
                }
            },
        ) else {
            panic!("expected a complete private review")
        };
        (scan, review.listing)
    };
    let (small, original) = run(Cache::default(), &mut Vec::new());
    let watch = inotify::init(CreateFlags::CLOEXEC)?;
    inotify::add_watch(&watch, &kept, WatchFlags::ACCESS)?;
    // Empty directories also consume snapshot ordinals. Neither their
    // presence nor a different flat wire order may reassign a measurement.
    fs::create_dir(root.join("0"))?;
    for i in 0..MEMORY_FILES - 2 {
        fs::write(root.join(format!("b{i:04}")), i.to_le_bytes())?;
    }
    let mut measured = Vec::new();
    let (full, _) = run(small.into_cache(), &mut measured);
    assert_eq!(measured.len(), MEMORY_FILES - 2);
    assert_eq!(full.snapshot.count, 1024);
    assert!(matches!(full.sources.data, Records::Memory(_)));
    fs::write(root.join("z"), b"extra")?;
    measured.clear();
    let (large, before) = run(full.into_cache(), &mut measured);
    assert_eq!(measured, ["z"]);
    assert_eq!(large.snapshot.count, 1025);
    assert!(matches!(large.sources.data, Records::Disk(_)));
    assert_eq!(&before.entries[..2], original.entries.as_slice());
    fs::remove_dir(root.join("0"))?;
    fs::remove_file(root.join("b0000"))?;
    fs::remove_file(root.join("z"))?;
    fs::write(root.join("a/first"), b"more")?;
    fs::write(&edited, b"new!")?;
    measured.clear();
    let (next, after) = run(large.into_cache(), &mut measured);
    assert_eq!(measured, ["a/first", "a!"]);
    assert_eq!(after.entries[0].digest, *blake3::hash(b"new!").as_bytes());
    assert_eq!(after.entries[2], original.entries[1]);
    assert_eq!(next.snapshot.count, 1024);
    assert_eq!(after.entries[3..], before.entries[3..1024]);
    for entry in &after.entries {
        let (i, _) = next.snapshot.stamp(&entry.path)?.unwrap();
        let source = next.sources.get(i)?.unwrap();
        assert_eq!(source.object(), &entry.file);
        assert_eq!(source.digest(), entry.digest);
    }
    assert_eq!(rustix::io::ioctl_fionread(&watch)?, 0);
    Ok(())
}

#[test]
fn progress_counts_each_file_once_across_reuse_and_same_size_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Books");
    fs::create_dir_all(root.join("fiction")).unwrap();
    let story = root.join("fiction/story");
    let size = 3 * 1024 * 1024 + 1;
    fs::File::create(&story).unwrap().set_len(size).unwrap();
    fs::write(root.join("index"), b"index").unwrap();
    fs::write(root.join(".private"), b"skip").unwrap();

    let mut approved = None;
    let mut cache = Cache::default();
    let indexes = ReviewIndexes::new(tmp.path());
    for pass in 0..3 {
        if pass == 2 {
            // A same-size edit needs a fresh seal after the digest check.
            fs::OpenOptions::new()
                .write(true)
                .open(&story)
                .unwrap()
                .write_all(b"edit")
                .unwrap();
        }
        let mut reports = Vec::new();
        let Ok((result, review)) = scan(
            &indexes,
            &root,
            approved.as_ref(),
            None,
            cache,
            || false,
            &mut |p| {
                reports.push(json!(p));
            },
        ) else {
            panic!("scan failed")
        };
        assert!(
            reports
                .iter()
                .any(|p| p["phase"] == "discover" && p["path"] == "fiction")
        );
        let mut bytes = Vec::new();
        for p in reports.iter().filter(|p| p["phase"] == "measure") {
            assert_eq!(p["name"], "Books");
            assert_eq!(p["bytes"], size + 5);
            assert_eq!(p["count"], 2);
            if p["path"] == "fiction/story" {
                assert_eq!(p["done"], u64::from(pass == 2));
                bytes.push(p["done_bytes"].as_u64().unwrap());
            } else {
                assert_eq!(p["path"], "index");
                assert_eq!(p["done"], 1);
                assert_ne!(pass, 2);
            }
        }
        let cached = if pass == 2 { 5 } else { 0 };
        assert_eq!(bytes[0], cached);
        assert!(bytes.is_sorted());
        assert!(bytes.iter().any(|&n| n > cached && n < cached + size / 2));
        assert!(
            bytes
                .iter()
                .any(|&n| n > cached + size / 2 && n < cached + size)
        );
        assert_eq!(bytes.last(), Some(&(cached + size)));
        if pass == 1 {
            assert!(review.is_none());
            cache = result.into_cache();
        } else {
            let listing = review.unwrap().listing;
            assert_eq!(listing.entries.len(), 2);
            assert_eq!(
                listing.entries[0].digest,
                *blake3::hash(&fs::read(&story).unwrap()).as_bytes()
            );
            approved = Some(listing);
            cache = Cache::default();
        }
    }
}

#[test]
fn estimates_require_a_sample_and_round_up_without_overflow() {
    assert_eq!(estimate(Duration::ZERO, 0, 10, 30), None);
    assert_eq!(estimate(Duration::from_secs(1), 20, 20, 40), None);
    assert_eq!(estimate(Duration::from_secs(2), 21, 20, 40), None);
    assert_eq!(estimate(Duration::from_secs(2), 10, 41, 40), None);
    assert_eq!(estimate(Duration::from_secs(3), 500, 510, 531), Some(7));
    assert_eq!(
        estimate(Duration::from_secs(10), 0, 1 << 61, 3 << 61),
        Some(20)
    );
}

#[tokio::test]
async fn verification_failure_is_not_an_automatic_edit() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut source = choose(dir).await;
    confirm(&mut source, dir, true);
    let config = dir.join(CONFIG);
    let saved = fs::read(&config).unwrap();
    let revision = source.revision;
    // Simulate an inconsistent verification result on the second pass.
    // The original bytes still match the approved plaintext digest.
    source.current = None;
    Arc::make_mut(source.approved.as_mut().unwrap()).entries[0]
        .file
        .ciphertext[0] ^= 1;
    source.rescan().unwrap();
    source.next().await;
    refresh(&mut source, dir);
    assert_eq!(source.problem, Some(SCAN_ERROR));
    assert!(source.view().is_none());
    assert!(source.visible().is_none());
    assert_eq!(source.revision, revision);
    assert_eq!(fs::read(config).unwrap(), saved);
}

#[tokio::test]
async fn excessive_depth_reports_the_limit_instead_of_offering_a_partial_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Books");
    fs::create_dir_all(root.join("part/".repeat(33))).unwrap();
    fs::write(root.join("index"), b"private").unwrap();
    let mut source = Source::default();
    source.load(tmp.path(), GENESIS, ENDPOINT, &key());
    source.choose(root).unwrap();
    source.next().await;
    assert_eq!(source.problem, Some(SCAN_LIMIT));
    assert!(source.progress().is_none());
    assert!(source.view().is_none());
    assert!(source.visible().is_none());
}

#[tokio::test]
async fn opt_in_covers_watched_and_offline_changes_only_until_disabled_or_stopped() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut source = choose(dir).await;
    assert!(!source.auto_publish());
    assert!(
        source
            .set_auto_publish(true, dir, GENESIS, ENDPOINT, &key())
            .is_err()
    );
    refresh(&mut source, dir);
    assert!(source.revision.is_none());
    confirm(&mut source, dir, true);
    let first = source.revision.unwrap();
    let path = dir.join("Books/fiction/story");
    fs::write(&path, b"final").unwrap();
    source.next().await; // watch -> worker
    refresh(&mut source, dir);
    assert!(source.busy());
    assert_eq!(source.revision, Some(first));
    source.next().await;
    refresh(&mut source, dir);
    let second = source.revision.unwrap();
    assert_ne!(first, second);
    let entry = &source.approved.as_ref().unwrap().entries[0];
    assert_eq!(entry.digest, *blake3::hash(b"final").as_bytes());
    assert!(source.open(first, entry).is_none());
    assert!(source.open(second, entry).is_some());
    drop(source);

    fs::remove_file(&path).unwrap();
    let mut source = restart(dir).await;
    assert!(source.auto_publish());
    assert!(source.approved.as_ref().unwrap().entries.is_empty());
    let third = source.revision.unwrap();
    assert_ne!(third, second);
    fs::write(&path, b"private").unwrap();
    source.next().await;
    source
        .set_auto_publish(false, dir, GENESIS, ENDPOINT, &key())
        .unwrap();
    source.next().await;
    refresh(&mut source, dir);
    assert_eq!(source.revision, Some(third));
    assert_eq!(source.view().unwrap()["added"], 1);
    drop(source);

    let mut source = restart(dir).await;
    assert!(!source.auto_publish());
    assert_eq!(source.revision, Some(third));
    source
        .set_auto_publish(true, dir, GENESIS, ENDPOINT, &key())
        .unwrap();
    assert!(source.busy());
    source.next().await;
    refresh(&mut source, dir);
    assert_ne!(source.revision, Some(third));
    assert!(source.view().is_none());
    source.stopped(dir).unwrap();
    assert!(!source.auto_publish());
    assert!(!dir.join(CONFIG).exists());
    source.choose(dir.join("Books")).unwrap();
    source.next().await;
    refresh(&mut source, dir);
    assert!(source.revision.is_none());
}

#[tokio::test]
async fn consent_requires_the_signed_mode_path_and_directory_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut source = choose(dir).await;
    confirm(&mut source, dir, false);
    let config = dir.join(CONFIG);
    let mut manual: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    manual["policy"]["auto_publish"] = true.into();
    source
        .set_auto_publish(true, dir, GENESIS, ENDPOINT, &key())
        .unwrap();
    let saved: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    let mut redirected = saved.clone();
    redirected["root"] = json!(dir.join("elsewhere/Books"));
    let mut replaced = saved.clone();
    replaced["policy"]["root_id"] = json!([0_u8; 32].as_slice());
    let mut stripped = saved.clone();
    stripped.as_object_mut().unwrap().remove("policy");
    for bad in [manual, redirected, replaced, stripped] {
        fs::write(&config, bad.to_string()).unwrap();
        let mut loaded = Source::default();
        loaded.load(dir, GENESIS, ENDPOINT, &key());
        assert!(!loaded.auto_publish());
        assert!(loaded.approved.is_none());
        assert!(!loaded.busy());
        assert!(loaded.problem.is_some());
    }
    fs::write(&config, saved.to_string()).unwrap();
    let root = dir.join("Books");
    fs::rename(&root, dir.join("original")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("private"), "secret").unwrap();
    let loaded = restart(dir).await;
    assert_eq!(loaded.revision, source.revision);
    assert_eq!(loaded.problem, Some(ROOT_CHANGED));
    assert!(loaded.view().is_none());
    assert!(
        loaded
            .open(
                loaded.revision.unwrap(),
                &loaded.approved.as_ref().unwrap().entries[0]
            )
            .is_none()
    );
}

#[tokio::test]
async fn path_only_approvals_are_manual_and_page_changes_before_unchanged_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut source = choose(dir).await;
    let root = dir.join("Books");
    for i in 0..PAGE {
        fs::write(root.join(format!("fiction/{i:02}")), [0]).unwrap();
    }
    fs::write(root.join("gone"), b"old").unwrap();
    source.rescan().unwrap();
    source.next().await;
    confirm(&mut source, dir, false);
    let legacy = folders::approve(
        &key(),
        GENESIS,
        ENDPOINT,
        blake3::derive_key("lalia/local/folder", root.as_os_str().as_encoded_bytes()),
        source.approved.as_ref().unwrap(),
    )
    .unwrap();
    fs::write(
        dir.join(CONFIG),
        json!({"root":root, "approval":hex::encode(legacy)}).to_string(),
    )
    .unwrap();
    fs::write(root.join("fiction/story"), b"updated").unwrap();
    fs::write(root.join("new"), b"!").unwrap();
    fs::remove_file(root.join("gone")).unwrap();
    let mut loaded = restart(dir).await;
    assert_eq!(loaded.revision, source.revision);
    assert!(!loaded.auto_publish());
    let page = loaded.view().unwrap();
    assert_eq!(page["total"], PAGE + 3);
    assert_eq!(page["bytes"], PAGE + 8);
    assert_eq!(page["entries"][0]["change"], "changed");
    assert_eq!(page["entries"][1]["change"], "added");
    assert_eq!(
        page["entries"][2],
        json!({"change":"removed","path":"gone","size":3})
    );
    loaded.page(page["id"].as_str().unwrap(), PAGE).unwrap();
    let page = loaded.view().unwrap();
    let tail = page["entries"].as_array().unwrap();
    assert_eq!(tail.len(), 3);
    assert!(tail.iter().all(|row| row["change"] == "unchanged"));
    assert_eq!(tail[2]["path"], "fiction/24");
}

#[tokio::test]
async fn stale_incomplete_or_unwritable_scans_cannot_replace_an_approval() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut source = choose(dir).await;
    confirm(&mut source, dir, true);
    let first = source.revision;
    let file = dir.join("Books/new");
    fs::write(&file, b"first").unwrap();
    source.rescan().unwrap();
    source.next().await;
    fs::write(&file, b"second").unwrap();
    refresh(&mut source, dir);
    assert_eq!(source.revision, first);
    assert!(source.busy());
    source.next().await;
    refresh(&mut source, &dir.join("missing"));
    assert_eq!(source.revision, first);
    assert!(source.problem.is_some());
    refresh(&mut source, dir);
    assert_eq!(source.revision, first);
    fs::remove_dir_all(dir.join("Books")).unwrap();
    source.rescan().unwrap();
    source.next().await;
    refresh(&mut source, dir);
    assert_eq!(source.revision, first);
    assert!(source.problem.is_some());
    assert!(source.view().is_none());
    source
        .set_auto_publish(false, dir, GENESIS, ENDPOINT, &key())
        .unwrap();
    assert!(!restart(dir).await.auto_publish());
}

#[tokio::test]
async fn a_failed_consent_write_never_enables_or_keeps_automatic_updates_running() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut source = choose(dir).await;
    let missing = dir.join("missing");
    let id = source.view().unwrap()["id"].as_str().unwrap().to_owned();
    assert!(
        source
            .confirm_with_auto(&id, true, &missing, GENESIS, ENDPOINT, &key())
            .is_err()
    );
    assert!(!source.auto_publish());
    assert!(source.approved.is_none());
    confirm(&mut source, dir, false);
    let first = source.revision;
    assert!(
        source
            .set_auto_publish(true, &missing, GENESIS, ENDPOINT, &key())
            .is_err()
    );
    assert!(!source.auto_publish());
    source
        .set_auto_publish(true, dir, GENESIS, ENDPOINT, &key())
        .unwrap();
    assert!(
        source
            .set_auto_publish(false, &missing, GENESIS, ENDPOINT, &key())
            .is_err()
    );
    fs::write(dir.join("Books/private"), b"private").unwrap();
    source.rescan().unwrap();
    source.next().await;
    refresh(&mut source, dir);
    assert!(!source.auto_publish());
    assert_eq!(source.revision, first);
    assert_eq!(source.view().unwrap()["added"], 1);
}

#[tokio::test]
async fn dirty_and_unverified_roots_withdraw_then_show_only_the_approved_intersection() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let root = dir.join("Books");
    let mut source = choose(dir).await;
    assert!(source.visible().is_none());
    fs::write(root.join("gone"), b"soon").unwrap();
    fs::write(root.join("keep"), b"forever").unwrap();
    source.rescan().unwrap();
    source.next().await;
    confirm(&mut source, dir, false);
    let first = source.revision.unwrap();
    let baseline = source.approved.clone().unwrap();
    assert!(Arc::ptr_eq(&baseline, &source.visible().unwrap()));
    let kept = &baseline.entries[2];
    assert_eq!(kept.path, "keep");
    assert!(source.open(first, kept).is_some());

    fs::write(root.join("fiction/story"), b"rewritten").unwrap();
    fs::remove_file(root.join("gone")).unwrap();
    fs::write(root.join("new"), b"private").unwrap();
    // A queued event blocks new offers and opens before next() sees it.
    assert!(source.visible().is_none());
    assert!(source.open(first, kept).is_none());
    source.next().await;
    assert!(source.busy());
    assert!(source.visible().is_none());
    source.next().await;
    let visible = source.visible().unwrap();
    assert_eq!(visible.entries.as_slice(), std::slice::from_ref(kept));
    assert_eq!(source.revision, Some(first));
    assert_eq!(source.approved.as_ref().unwrap().entries.len(), 3);
    assert!(source.open(first, kept).is_some());
    assert!(source.open(first, &baseline.entries[0]).is_none());
    source.cancel();
    assert!(source.view().is_none());
    assert!(Arc::ptr_eq(&visible, &source.visible().unwrap()));
    drop(source);

    let mut loaded = Source::default();
    loaded.load(dir, GENESIS, ENDPOINT, &key());
    assert!(loaded.visible().is_none());
    loaded.next().await;
    assert_eq!(loaded.visible().unwrap(), visible);
    assert_eq!(loaded.view().unwrap()["removed"], 1);
    confirm(&mut loaded, dir, false);
    assert!(Arc::ptr_eq(
        &loaded.visible().unwrap(),
        loaded.approved.as_ref().unwrap()
    ));
    fs::remove_dir_all(root).unwrap();
    loaded.rescan().unwrap();
    loaded.next().await;
    assert!(loaded.problem.is_some());
    assert!(loaded.visible().is_none());
}

#[tokio::test]
async fn interrupted_scans_reuse_only_verified_files_and_stop_reading_on_a_write() {
    // Metadata traversal and lease checks open files but don't read them.
    // Observe actual reads, including any redundant hashes of approved data.
    fn watch(path: &Path, flags: WatchFlags) -> impl Fn() -> bool + use<> {
        let fd = inotify::init(CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(&fd, path, flags).unwrap();
        move || rustix::io::ioctl_fionread(&fd).unwrap() != 0
    }

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let root = dir.join("Books");
    let mut source = choose(dir).await;
    confirm(&mut source, dir, true);
    let before = source.revision;
    let approved = source.approved.clone();
    let expected = source.policy.map(|p| p.root_id);
    let kept = root.join("fiction/story");
    let read_kept = watch(&kept, WatchFlags::ACCESS);
    source.rescan().unwrap();
    source.next().await;
    assert!(!read_kept());

    let completed = root.join("a");
    let changed = root.join("b");
    let interrupted = root.join("c");
    let last = root.join("d");
    fs::write(&completed, b"new").unwrap();
    fs::write(&changed, b"draft").unwrap();
    fs::File::create(&interrupted)
        .unwrap()
        .set_len(3 << 20)
        .unwrap();
    fs::write(&last, b"later").unwrap();
    assert!(source.visible().is_none());

    let cache = source.current.take().unwrap().into_cache();
    let read_completed = watch(&completed, WatchFlags::ACCESS);
    let read_interrupted = watch(&interrupted, WatchFlags::ACCESS);
    let read_last = watch(&last, WatchFlags::ACCESS);
    let result = scan(
        source.indexes.as_ref().unwrap(),
        &root,
        approved.as_ref(),
        expected,
        cache,
        || {
            if read_interrupted() {
                fs::write(&changed, b"updated").unwrap();
            }
            false
        },
        &mut |_| {},
    );
    let Err(ScanError::Dirty(cache)) = result else {
        panic!("expected a write during measurement");
    };
    assert!(read_completed());
    assert!(read_interrupted());
    assert!(!read_last());

    // Interrupt the next metadata traversal too, before it has a snapshot.
    let reread_completed = watch(&completed, WatchFlags::ACCESS);
    let reread_interrupted = watch(&interrupted, WatchFlags::ACCESS);
    let reread_changed = watch(&changed, WatchFlags::ACCESS);
    let opened = watch(&kept, WatchFlags::OPEN);
    let indexes = source.indexes.clone().unwrap();
    source.worker = Some(Worker {
        progress: watch::channel(None).1,
        pace: tokio::time::interval(Duration::from_millis(250)),
        task: tokio::task::spawn_blocking(move || {
            scan(
                &indexes,
                &root,
                approved.as_ref(),
                expected,
                cache,
                || {
                    if opened() {
                        fs::write(&changed, b"finished").unwrap();
                    }
                    false
                },
                &mut |_| {},
            )
        }),
    });
    source.next().await;
    refresh(&mut source, dir);
    assert!(source.busy());
    assert!(source.visible().is_none());
    assert!(source.view().is_none());
    assert_eq!(source.revision, before);
    source.next().await;
    refresh(&mut source, dir);
    assert_ne!(source.revision, before);
    let visible = source.visible().unwrap();
    assert_eq!(visible.entries.len(), 5);
    assert_eq!(
        visible.entries[1].digest,
        *blake3::hash(b"finished").as_bytes()
    );
    assert!(!read_kept());
    assert!(!reread_completed());
    assert!(reread_changed());
    assert!(reread_interrupted());
    assert!(read_last());
}

#[tokio::test]
async fn an_open_writer_cannot_publish_a_paused_prefix_and_close_wakes_the_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut source = choose(dir).await;
    confirm(&mut source, dir, true);
    let before = source.revision;
    let mut file = fs::File::create(dir.join("Books/fiction/story")).unwrap();
    file.write_all(b"prefix").unwrap();
    source.next().await;
    source.next().await;
    refresh(&mut source, dir);
    assert_eq!(source.revision, before);
    assert_eq!(source.problem, Some(WRITING));
    assert!(source.visible().unwrap().entries.is_empty());
    file.write_all(b" and end").unwrap();
    drop(file);
    source.next().await;
    assert!(source.visible().is_none());
    source.next().await;
    refresh(&mut source, dir);
    assert_ne!(source.revision, before);
    assert_eq!(
        source.visible().unwrap().entries[0].digest,
        *blake3::hash(b"prefix and end").as_bytes()
    );
}

#[tokio::test]
async fn directory_sync_failure_restores_the_old_approval_except_when_revoking() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join(CONFIG);
    let fail = || Err(io::Error::other("directory sync failed"));
    let replace = |bytes: &[u8], revoking| {
        assert!(install(&path, stage(&path, bytes).unwrap(), revoking, fail).is_err());
    };
    replace(b"new", false);
    assert!(!path.exists());
    let mut source = choose(dir).await;
    confirm(&mut source, dir, false);
    let manual = fs::read(&path).unwrap();
    source
        .set_auto_publish(true, dir, GENESIS, ENDPOINT, &key())
        .unwrap();
    let automatic = fs::read(&path).unwrap();
    replace(b"new", false);
    assert_eq!(fs::read(&path).unwrap(), automatic);
    assert!(restart(dir).await.auto_publish());
    replace(&manual, true);
    assert!(!restart(dir).await.auto_publish());
    replace(&automatic, false);
    assert!(!restart(dir).await.auto_publish());
}
