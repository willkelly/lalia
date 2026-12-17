use super::*;

fn recovered(log: &mut Salvage) -> io::Result<Vec<Vec<u8>>> {
    let mut records = Vec::new();
    log.replay(|wire| {
        records.push(wire.to_vec());
        Ok(())
    })?;
    Ok(records)
}

#[test]
fn newer_evidence_excludes_legacy_initialization_and_repair() -> io::Result<()> {
    let tmp = tempdir()?;
    let dir = tmp.path();
    let local = dir.join("network.local");
    let refused = || -> io::Result<()> {
        for error in [
            Log::open(dir, LOCAL, &IDS).err(),
            Log::salvage(dir, LOCAL, &IDS).err(),
            ProfileLock::acquire(dir)?.recover(LOCAL, &IDS).err(),
        ] {
            assert_eq!(error.unwrap().kind(), io::ErrorKind::Unsupported);
        }
        Ok(())
    };
    for name in [
        "network.local",
        "profile.db",
        "profile.db-wal",
        "profile.db-shm",
        "profile.db-journal",
        "profile.key",
        "profile.witness",
    ] {
        let path = dir.join(name);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("missing", &path)?;
            refused()?;
            fs::remove_file(&path)?;
        }
        fs::write(&path, b"preserve")?;
        refused()?;
        assert_eq!(fs::read(&path)?, b"preserve");
        fs::remove_file(path)?;
    }
    fs::create_dir(&local)?;
    refused()?;
    assert!(!dir.join(HEAD).exists() && !dir.join(JOURNAL).exists());
    fs::remove_dir(&local)?;
    Log::open(dir, LOCAL, &IDS)?.append(b"confirmed")?;
    let journal = dir.join(JOURNAL);
    let head = fs::read(dir.join(HEAD))?;
    let mut data = fs::read(&journal)?;
    fs::create_dir(&local)?;
    refused()?;
    *data.last_mut().unwrap() ^= 1;
    fs::write(&journal, &data)?;
    fs::write(local.join("head"), b"interrupted")?;
    refused()?;
    assert_eq!(fs::read(dir.join(HEAD))?, head);
    assert_eq!(fs::read(journal)?, data);
    assert_eq!(fs::read(local.join("head"))?, b"interrupted");
    Ok(())
}

#[test]
fn only_an_exact_proof_can_reconstruct_the_selector_end_or_hash() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let head = path.join(HEAD);
    let mut log = Log::open(path, LOCAL, &IDS)?;
    log.append(b"old")?;
    let old = fs::read(path.join(JOURNAL))?;
    log.replace([b"kept"])?;
    let mut original = fs::read(&head)?;
    log.append(b"unpublished")?;
    drop(log);
    fs::write(path.join(JOURNAL), old)?;
    for index in 0..original.len() {
        original[index] ^= 1;
        fs::write(&head, &original)?;
        assert!(Log::open(path, LOCAL, &IDS).is_err());
        assert!(Log::salvage(path, LOCAL, &IDS[..2]).is_err());
        assert!(Log::salvage(path, [9; 32], &IDS).is_err());
        let result = Log::salvage(path, LOCAL, &IDS);
        if index < 41 {
            assert_eq!(recovered(&mut result?)?, [b"kept"]);
        } else {
            assert!(result.is_err());
        }
        original[index] ^= 1;
    }
    // Even a different *valid* selector must be corrected by the proof.
    original[40] = b'A';
    fs::write(&head, &original)?;
    let mut inspect = Log::salvage(path, LOCAL, &IDS)?;
    assert!(
        inspect
            .log()?
            .import_prefix(LOCAL, &IDS, |_, _| unreachable!())
            .is_err()
    );
    let records = recovered(&mut inspect)?;
    let mut log = inspect.repair(records.into_iter().map(Ok), 0)?;
    assert_eq!(packets(&mut log)?, [b"kept"]);
    drop(log);
    assert_eq!(packets(&mut Log::open(path, LOCAL, &IDS)?)?, [b"kept"]);
    let mut salvage = Log::salvage(path, LOCAL, &IDS)?;
    assert!(
        salvage
            .log()?
            .import_prefix(LOCAL, &IDS, |_, _| unreachable!())
            .is_err()
    );
    Ok(())
}

#[test]
fn a_different_intact_history_at_the_same_offsets_is_not_salvage() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let mut log = Log::open(path, LOCAL, &IDS)?;
    log.append(b"old")?;
    let previous = fs::read(path.join(JOURNAL))?;
    log.replace([b"new"])?;
    drop(log);
    fs::write(path.join(ALTERNATE), previous)?;
    assert!(Log::open(path, LOCAL, &IDS).is_err());
    assert!(Log::salvage(path, LOCAL, &IDS).is_err());
    Ok(())
}

#[test]
fn a_damaged_control_can_be_proven_but_never_omitted() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let journal = path.join(JOURNAL);
    let mut log = Log::open(path, LOCAL, &IDS[..2])?;
    log.append(b"first")?;
    let start = fs::read(&journal)?.len();
    log.adopt(&IDS)?;
    let end = fs::read(&journal)?.len();
    log.append(b"last")?;
    drop(log);
    let mut bytes = fs::read(&journal)?;
    for index in start..end {
        bytes[index] ^= 1;
        fs::write(&journal, &bytes)?;
        assert!(Log::open(path, LOCAL, &IDS).is_err());
        assert!(Log::salvage(path, LOCAL, &IDS[..2]).is_err());
        assert!(Log::salvage(path, LOCAL, &[IDS[0], IDS[1], [5; 32]]).is_err());
        let mut inspect = Log::salvage(path, LOCAL, &IDS)?;
        assert_eq!(recovered(&mut inspect)?, [b"first".as_slice(), b"last"]);
        bytes[index] ^= 1;
    }
    let mut inspect = Log::salvage(path, LOCAL, &IDS)?;
    let records = recovered(&mut inspect)?;
    drop(inspect.repair(records.into_iter().map(Ok), 0)?);
    assert!(Log::open(path, LOCAL, &IDS[..2]).is_err());
    assert_eq!(
        packets(&mut Log::open(path, LOCAL, &IDS)?)?,
        [b"first".as_slice(), b"last"]
    );
    Ok(())
}

#[test]
fn truncated_tail_is_read_only_and_exclusive() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let open = || Log::open(path, LOCAL, &IDS);
    let salvage = || Log::salvage(path, LOCAL, &IDS);
    let journal = path.join(JOURNAL);
    let head = path.join(HEAD);
    assert!(salvage().is_err());
    let mut log = open()?;
    log.append(b"one")?;
    let first = fs::read(&journal)?;
    log.append(b"two")?;
    assert!(salvage().is_err());
    drop(log);
    let published = fs::read(&head)?;
    let complete = fs::read(&journal)?;
    fs::write(path.join(ALTERNATE), &complete)?;
    for cut in [first.len(), first.len() + 1, complete.len() - 1] {
        fs::write(&journal, &complete[..cut])?;
        assert!(open().is_err());
        let Access::ReadOnly(mut inspect) = ProfileLock::acquire(path)?.recover(LOCAL, &IDS)?
        else {
            panic!("a truncated journal must not grant write access");
        };
        assert!(salvage().is_err());
        assert!(open().is_err());
        assert_eq!(recovered(&mut inspect)?, [b"one"]);
        drop(inspect);
        assert_eq!(fs::read(&head)?, published);
        assert_eq!(fs::read(&journal)?, &complete[..cut]);
        assert_eq!(fs::read(path.join(ALTERNATE))?, complete);
    }
    fs::write(&journal, &complete)?;
    assert_eq!(packets(&mut open()?)?, [b"one", b"two"]);
    Ok(())
}

#[test]
fn every_part_of_a_bad_frame_can_be_skipped_but_never_replayed() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let mut log = Log::open(path, LOCAL, &IDS)?;
    log.replace([b"first"])?;
    let journal = path.join(ALTERNATE);
    let first = fs::read(&journal)?.len();
    log.append(b"middle LLJR\x03\0\0\0bad")?;
    let last = fs::read(&journal)?.len();
    log.append(b"last")?;
    let head = fs::read(path.join(HEAD))?;
    log.append(b"unpublished")?;
    drop(log);
    fs::write(path.join(HEAD), head)?;
    let mut bytes = fs::read(&journal)?;
    for index in first..last {
        bytes[index] ^= 1;
        fs::write(&journal, &bytes)?;
        assert!(Log::open(path, LOCAL, &IDS).is_err());
        let mut log = Log::salvage(path, LOCAL, &IDS)?;
        assert_eq!(recovered(&mut log)?, [b"first".as_slice(), b"last"]);
        bytes[index] ^= 1;
    }
    Ok(())
}

#[test]
fn resynchronize_across_buffers_and_propagate_verifier_failure() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let journal = path.join(JOURNAL);
    let mut log = Log::open(path, LOCAL, &IDS[..1])?;
    let wire = vec![42; MAX_WIRE];
    log.append(&wire)?;
    log.append(&wire)?;
    log.append(&wire)?;
    log.append(b"last")?;
    drop(log);
    let mut bytes = fs::read(&journal)?;
    bytes[MAX_WIRE + 300] ^= 1;
    fs::write(&journal, bytes)?;
    let mut log = Log::salvage(path, LOCAL, &IDS[..1])?;
    assert!(
        log.replay(|_| Err(io::Error::other("bad signature")))
            .is_err()
    );
    assert_eq!(recovered(&mut log)?, [&wire[..], &wire[..], b"last"]);
    Ok(())
}

#[test]
fn damaged_packets_cannot_hide_scope_or_control_rollback() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let journal = path.join(JOURNAL);
    let mut log = Log::open(path, LOCAL, &IDS[..2])?;
    log.append(b"bad")?;
    let first = fs::read(&journal)?;
    log.adopt(&IDS)?;
    log.append(b"good")?;
    drop(log);
    let mut bytes = fs::read(&journal)?;
    bytes[first.len() - 1] ^= 1;
    fs::write(&journal, &bytes)?;
    let [genesis, a, b] = IDS;
    let salvage = |ids: &[[u8; 32]]| Log::salvage(path, LOCAL, ids);
    assert!(Log::salvage(path, [9; 32], &IDS).is_err());
    assert!(salvage(&[]).is_err());
    assert!(salvage(&[[8; 32], a, b]).is_err());
    assert!(salvage(&[genesis, a]).is_err());
    assert!(salvage(&[genesis, b]).is_err());
    assert_eq!(
        recovered(&mut salvage(&[genesis, b, [9; 32], a])?)?,
        [b"good"]
    );

    // The fence must survive loss of the control itself, even if the
    // supplied directory is rolled back to exactly the remaining IDs.
    bytes[first.len()] ^= 1;
    fs::write(&journal, &bytes)?;
    assert!(salvage(&[genesis, a]).is_err());
    assert!(salvage(&IDS).is_err());
    fs::write(&journal, &first)?;
    assert!(salvage(&[genesis, a]).is_err());
    fs::write(&journal, [])?;
    assert!(salvage(&[genesis]).is_err());
    Ok(())
}

#[test]
fn only_the_proven_scope_position_and_committed_extent_are_eligible() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let ids = &IDS[..1];
    let journal = path.join(JOURNAL);
    let head = path.join(HEAD);
    let mut log = Log::open(path, LOCAL, ids)?;
    log.append(b"one")?;
    let first = fs::read(&journal)?;
    log.append(b"two")?;
    log.append(b"end")?;
    drop(log);
    let other = tempdir()?;
    Log::open(other.path(), [9; 32], ids)?.append(b"bad")?;
    let foreign = fs::read(other.path().join(JOURNAL))?;
    let mut bytes = fs::read(&journal)?;
    bytes[..first.len()].copy_from_slice(&foreign);
    bytes[first.len()..2 * first.len()].copy_from_slice(&first);
    fs::write(&journal, bytes)?;
    let salvage = || Log::salvage(path, LOCAL, ids);
    assert_eq!(recovered(&mut salvage()?)?, [b"end"]);
    assert!(Log::salvage(path, [9; 32], ids).is_err());
    assert!(Log::salvage(path, LOCAL, &[[8; 32]]).is_err());

    let mut published = fs::read(&head)?;
    for index in 0..published.len() {
        published[index] ^= 1;
        fs::write(&head, &published)?;
        assert!(salvage().is_err());
        published[index] ^= 1;
    }
    fs::remove_file(&head)?;
    assert!(salvage().is_err());
    Ok(())
}

#[test]
fn torn_empty_head_cannot_pass_as_legacy() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let ids = &IDS[..1];
    Log::open(path, LOCAL, ids)?.checkpoint()?;
    let head = path.join(HEAD);
    let published = fs::read(&head)?;
    fs::write(head, &published[..40])?;
    assert!(Log::open(path, LOCAL, ids).is_err());
    assert!(Log::salvage(path, LOCAL, ids).is_err());
    Ok(())
}

#[test]
fn legacy_journal_needs_its_whole_checksum_until_the_next_write() -> io::Result<()> {
    for alternate in [false, true] {
        let dir = tempdir()?;
        let path = dir.path();
        let legacy = path.join(if alternate { ALTERNATE } else { JOURNAL });
        let upgraded = path.join(if alternate { JOURNAL } else { ALTERNATE });
        let control = [b"\0\0\0\0".as_slice(), &IDS[1]].concat();
        let packet = b"\x03\0\0\0old";
        let bytes = [control.as_slice(), packet].concat();
        let scope = digest(&[&IDS[0], &LOCAL]);
        let rolling = digest(&[&digest(&[&scope, &control]), packet]);
        let mut head = 43_u64.to_le_bytes().to_vec();
        if alternate {
            head.extend(digest(&[&rolling, b"B"]));
            head.push(b'B');
        } else {
            head.extend(rolling);
        }
        fs::write(path.join(HEAD), &head)?;
        fs::write(&legacy, &bytes[..bytes.len() - 1])?;
        assert!(Log::salvage(path, LOCAL, &IDS).is_err());
        fs::write(&legacy, &bytes)?;
        assert!(Log::salvage(path, LOCAL, &IDS[..1]).is_err());
        assert_eq!(recovered(&mut Log::salvage(path, LOCAL, &IDS)?)?, [b"old"]);
        let pinned = Log::open(path, LOCAL, &IDS[..2])?;
        let expected = [Frame::Control(&IDS[1]), Frame::Packet(b"old")];
        assert_eq!(
            pinned.import_prefix(LOCAL, &IDS[..2], |n, frame| {
                assert_eq!(frame, expected[n as usize]);
                Ok(())
            })?,
            2
        );
        drop(pinned);
        let mut log = Log::open(path, LOCAL, &IDS)?;
        assert!(
            log.import_prefix(LOCAL, &IDS, |_, _| unreachable!())
                .is_err()
        );
        assert_eq!(packets(&mut log)?, [b"old"]);
        assert_eq!(fs::read(path.join(HEAD))?, head);
        log.append(b"new")?;
        drop(log);
        assert!(!legacy.exists());
        assert!(Log::open(path, LOCAL, &IDS[..2]).is_err());
        assert_eq!(
            packets(&mut Log::open(path, LOCAL, &IDS)?)?,
            [b"old", b"new"]
        );
        let mut framed = fs::read(&upgraded)?;
        framed.pop();
        fs::write(upgraded, framed)?;
        assert_eq!(recovered(&mut Log::salvage(path, LOCAL, &IDS)?)?, [b"old"]);
    }
    Ok(())
}
