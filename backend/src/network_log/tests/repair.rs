use super::*;

const WEEK: i64 = 7 * 24 * 60 * 60 * 1000;

fn archives(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in path.read_dir()? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("network.damaged-")
        {
            dirs.push(entry.path());
        }
    }
    Ok(dirs)
}

#[test]
fn repair_archives_both_slots_and_transfers_exclusivity() -> io::Result<()> {
    for alternate in [false, true] {
        let dir = tempdir()?;
        let path = dir.path();
        let (active, inactive) = if alternate {
            (ALTERNATE, JOURNAL)
        } else {
            (JOURNAL, ALTERNATE)
        };
        let mut log = Log::open(path, LOCAL, &IDS[..2])?;
        if alternate {
            log.replace([b"keep"])?;
        } else {
            log.append(b"keep")?;
        }
        log.append(b"lost")?;
        let end = fs::metadata(path.join(active))?.len();
        log.append(b"omit")?;
        let head = fs::read(path.join(HEAD))?;
        log.append(b"never committed")?;
        drop(log);
        fs::write(path.join(HEAD), &head)?;
        let mut damaged = fs::read(path.join(active))?;
        damaged[usize::try_from(end).unwrap() - 1] ^= 1;
        fs::write(path.join(active), &damaged)?;
        fs::write(path.join(inactive), b"abandoned rewrite")?;
        let open = || Log::open(path, LOCAL, &IDS);
        let salvage = || Log::salvage(path, LOCAL, &IDS);
        assert!(open().is_err());
        let mut inspect = salvage()?;
        let mut recovered = vec![];
        inspect.replay(|record| {
            recovered.push(record.to_vec());
            Ok(())
        })?;
        assert_eq!(recovered, [b"keep", b"omit"]);
        recovered.pop();
        let mut log = inspect.repair(
            recovered.into_iter().map(|record| {
                assert!(salvage().is_err());
                Ok(record)
            }),
            123,
        )?;
        assert_eq!(log.next_archive_expiry(), Some(123 + WEEK));
        assert!(inspect.repair([], 0).is_err());
        assert!(inspect.replay(|_| Ok(())).is_err());
        assert!(open().is_err());
        assert!(salvage().is_err());
        assert_eq!(packets(&mut log)?, [b"keep"]);
        assert!(!path.join(active).exists());
        drop(log);

        // Simulate stopping after the head switch but before the unlink.
        fs::write(path.join(active), &damaged)?;
        assert!(Log::open(path, LOCAL, &IDS[..2]).is_err());
        assert!(Log::salvage(path, LOCAL, &[IDS[0], IDS[2]]).is_err());
        assert!(Log::open(path, [9; 32], &IDS).is_err());
        let mut log = open()?;
        assert_eq!(packets(&mut log)?, [b"keep"]);
        log.append(b"more")?;
        log.replace([b"more"])?;
        log.replace([b"next"])?;
        drop(log);
        let mut log = open()?;
        log.expire_archives(123 + WEEK - 1)?;
        assert_eq!(log.next_archive_expiry(), Some(123 + WEEK));
        let saved = archives(path)?;
        assert_eq!(saved.len(), 1);
        assert_eq!(fs::read(saved[0].join(HEAD))?, head);
        assert_eq!(fs::read(saved[0].join(active))?, damaged);
        assert_eq!(fs::read(saved[0].join(inactive))?, b"abandoned rewrite");
        log.expire_archives(123 + WEEK)?;
        assert_eq!(log.next_archive_expiry(), None);
        assert!(archives(path)?.is_empty());
        assert_eq!(packets(&mut log)?, [b"next"]);
    }
    Ok(())
}

#[test]
fn separate_repairs_keep_their_deadlines_even_while_offline() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let mut log = Log::open(path, LOCAL, &IDS)?;
    log.append(b"first")?;
    let log = log.into_read_only().repair([Ok(b"second".to_vec())], 10)?;
    let first = archives(path)?.pop().unwrap();
    let log = log.into_read_only().repair([Ok(b"third".to_vec())], 20)?;
    assert_eq!(log.next_archive_expiry(), Some(WEEK + 10));
    drop(log);

    let mut offline = Log::salvage(path, LOCAL, &IDS)?;
    offline.expire_archives(WEEK + 10)?;
    assert!(!first.exists());
    assert_eq!(archives(path)?.len(), 1);
    assert_eq!(offline.next_archive_expiry(), Some(WEEK + 20));
    offline.expire_archives(WEEK + 20)?;
    assert!(archives(path)?.is_empty());
    assert_eq!(offline.next_archive_expiry(), None);
    assert!(Log::open(path, LOCAL, &IDS).is_err());
    drop(offline);
    assert_eq!(packets(&mut Log::open(path, LOCAL, &IDS)?)?, [b"third"]);
    Ok(())
}

#[test]
fn failed_archive_does_not_block_cleanup_or_future_deadlines() -> io::Result<()> {
    let dir = tempdir()?;
    let mut log = Log::open(dir.path(), LOCAL, &IDS)?;
    let missing = log.create_archive(0)?;
    let due = log.create_archive(1)?;
    let first = log.create_archive(10)?;
    let second = log.create_archive(20)?;
    for archive in [&due, &first, &second] {
        fs::write(archive.join(HEAD), b"original")?;
    }

    // Simulate the first directory disappearing after enumeration. Force it
    // to precede the others regardless of the filesystem's listing order.
    let mut entries = dir.path().read_dir()?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.path() != missing);
    fs::remove_dir(missing)?;
    let entries = entries
        .into_iter()
        .map(Ok)
        .chain([Err(io::Error::other("later"))]);
    let error = log.sweep_archives(WEEK + 1, entries).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(!due.exists());
    assert!(first.exists() && second.exists());
    assert_eq!(log.next_archive_expiry(), Some(WEEK + 10));

    log.expire_archives(WEEK + 10)?;
    assert!(!first.exists());
    assert!(second.exists());
    assert_eq!(log.next_archive_expiry(), Some(WEEK + 20));
    log.expire_archives(WEEK + 20)?;
    assert!(!second.exists());
    assert_eq!(log.next_archive_expiry(), None);
    Ok(())
}

#[test]
fn failed_listing_keeps_only_a_future_wakeup() -> io::Result<()> {
    let dir = tempdir()?;
    let profile = dir.path().join("profile");
    fs::create_dir(&profile)?;
    let mut log = Log::open(&profile, LOCAL, &IDS)?;
    log.append(b"original")?;
    let mut log = log.into_read_only().repair([], 10)?;
    fs::rename(&profile, dir.path().join("moved"))?;
    assert!(log.expire_archives(WEEK).is_err());
    assert_eq!(log.next_archive_expiry(), Some(WEEK + 10));
    assert!(log.expire_archives(WEEK + 10).is_err());
    assert_eq!(log.next_archive_expiry(), None);
    Ok(())
}

#[test]
fn restart_cleans_interrupted_copies_and_staging_under_the_lock() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let mut log = Log::open(path, LOCAL, &IDS)?;
    log.append(b"original")?;
    let original = fs::read(path.join(JOURNAL))?;
    let log = log.into_read_only().repair([], 100)?;
    let complete = archives(path)?.pop().unwrap();
    // Stop just before installing a replacement, or mid-copy, before the
    // archive head can be published. Both can contain plaintext.
    fs::write(complete.join(archive::STAGED), b"unpublished")?;
    let partial = log.create_archive(101)?;
    for name in [archive::STAGED, JOURNAL, ALTERNATE, archive::PARTIAL_HEAD] {
        fs::write(partial.join(name), b"torn")?;
    }
    drop(log);

    let mut offline = Log::salvage(path, LOCAL, &IDS)?;
    assert!(partial.exists());
    assert!(Log::open(path, LOCAL, &IDS).is_err());
    offline.expire_archives(102)?;
    assert!(!partial.exists());
    assert!(!complete.join(archive::STAGED).exists());
    assert_eq!(fs::read(complete.join(JOURNAL))?, original);
    assert_eq!(offline.next_archive_expiry(), Some(100 + WEEK));
    drop(offline);

    // And after a crash halfway through discarding the expired archive.
    fs::remove_file(complete.join(HEAD))?;
    let mut log = Log::open(path, LOCAL, &IDS)?;
    log.expire_archives(100 + WEEK)?;
    assert!(archives(path)?.is_empty());
    assert!(packets(&mut log)?.is_empty());
    Ok(())
}

#[test]
fn cleanup_only_removes_owned_archive_files() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let foreign = Log::open(path, [9; 32], &IDS)?.create_archive(50)?;
    fs::write(foreign.join(HEAD), b"foreign")?;
    let backup = path.join("network.damaged-backup");
    fs::create_dir(&backup)?;
    let mut log = Log::open(path, LOCAL, &IDS)?;
    log.append(b"private")?;
    let mut log = log.into_read_only().repair([], 1)?;
    log.create_archive(30)?;
    let owned = archives(path)?
        .into_iter()
        .find(|p| *p != foreign && p.join(HEAD).is_file())
        .unwrap();
    let nested = owned.join("notes");
    fs::create_dir(&nested)?;
    let note = owned.join("personal");
    fs::write(&note, b"mine")?;
    for other in [&backup, &foreign, &nested] {
        fs::write(other.join(JOURNAL), b"mine")?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = log.create_archive(2)?;
        fs::remove_dir(&link)?;
        symlink(&backup, &link)?;
        symlink(&note, owned.join(ALTERNATE))?;
        log.expire_archives(WEEK + 2)?;
        assert!(link.is_symlink());
        assert!(owned.join(ALTERNATE).is_symlink());
    }
    log.expire_archives(i64::MAX)?;
    assert_eq!(log.next_archive_expiry(), None);
    assert!(!owned.join(HEAD).exists());
    assert!(!owned.join(JOURNAL).exists());
    assert_eq!(fs::read(note)?, b"mine");
    for other in [&backup, &foreign, &nested] {
        assert_eq!(fs::read(other.join(JOURNAL))?, b"mine");
    }
    Ok(())
}

#[test]
fn failed_repair_keeps_all_evidence_and_the_lock_until_retry() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let mut log = Log::open(path, LOCAL, &IDS)?;
    log.append(b"keep")?;
    let truncated = fs::read(path.join(JOURNAL))?;
    log.append(b"lost")?;
    drop(log);
    let head = fs::read(path.join(HEAD))?;
    fs::write(path.join(JOURNAL), &truncated)?;
    fs::write(path.join(ALTERNATE), b"partial")?;
    let salvage = || Log::salvage(path, LOCAL, &IDS);
    let mut inspect = salvage()?;
    assert!(
        inspect
            .repair(
                [Ok(b"keep".to_vec()), Err(io::Error::other("conversion"))],
                0
            )
            .is_err()
    );
    assert!(inspect.repair([Ok(vec![])], 0).is_err());
    assert!(salvage().is_err());
    assert_eq!(fs::read(path.join(ALTERNATE))?, b"partial");
    fs::remove_file(path.join(ALTERNATE))?;
    fs::create_dir(path.join(ALTERNATE))?;
    assert!(inspect.repair([Ok(b"keep".to_vec())], 0).is_err());
    assert!(path.join(ALTERNATE).is_dir());
    assert_eq!(fs::read(path.join(HEAD))?, head);
    assert_eq!(fs::read(path.join(JOURNAL))?, truncated);
    assert!(archives(path)?.is_empty());
    assert!(salvage().is_err());
    inspect.replay(|wire| {
        assert_eq!(wire, b"keep");
        Ok(())
    })?;
    drop(inspect);

    // An interrupted attempt left a complete but unpublished replacement.
    fs::remove_dir(path.join(ALTERNATE))?;
    fs::write(path.join(ALTERNATE), &truncated)?;
    let mut inspect = salvage()?;
    let mut log = inspect.repair([], 0)?;
    assert!(packets(&mut log)?.is_empty());
    drop(log);
    assert!(Log::open(path, LOCAL, &IDS[..2]).is_err());
    assert!(packets(&mut Log::open(path, LOCAL, &IDS)?)?.is_empty());
    Ok(())
}

#[test]
fn repair_cannot_overwrite_a_changed_control_commitment() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let mut log = Log::open(path, LOCAL, &IDS[..2])?;
    log.append(b"keep")?;
    let old = fs::read(path.join(HEAD))?;
    log.adopt(&IDS)?;
    drop(log);
    let current = fs::read(path.join(HEAD))?;
    fs::write(path.join(HEAD), old)?;
    let mut inspect = Log::salvage(path, LOCAL, &IDS[..2])?;
    fs::write(path.join(HEAD), &current)?;
    assert!(inspect.repair([], 0).is_err());
    assert_eq!(fs::read(path.join(HEAD))?, current);
    drop(inspect);
    assert!(Log::open(path, LOCAL, &IDS[..2]).is_err());
    assert_eq!(packets(&mut Log::open(path, LOCAL, &IDS)?)?, [b"keep"]);
    Ok(())
}
