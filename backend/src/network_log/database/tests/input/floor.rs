use super::*;
use crate::network_log::general_fixture;
use crate::network_seal::direct;

pub(super) fn candidate(
    log: &Log,
    roster: &Roster,
    archive: &Archive,
) -> io::Result<(TempDir, Candidate)> {
    let secret = key(4);
    let (tmp, scope, id, _) = setup(&secret)?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_controls(roster)?;
    db.stage_general(log, roster, archive)?;
    db.stage_general_positions(log, roster, archive)?;
    db.close()?;
    let db = reopen(tmp.path(), &scope, id)?;
    Ok((tmp, db))
}

fn checkpoint(dir: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(STREAM);
    crate::publication::stage(&path, bytes)?.persist(path)?;
    Ok(())
}

#[test]
fn personal_history_ignores_member_parcels_but_refuses_operator_custody() -> io::Result<()> {
    let roster = founder(&key(4));
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.checkpoint()?;
    let archive = Archive::fresh()?;
    let (_stage, db) = candidate(&log, &roster, &archive)?;
    let spool = src.path().join(crate::courier::spool::MEMBER_DIR);
    fs::create_dir(&spool)?;
    fs::set_permissions(&spool, fs::Permissions::from_mode(0o700))?;
    std::os::unix::fs::symlink("unavailable", spool.join(".pending"))?;
    db.audit_general(&log, &roster, &archive)?;
    assert!(spool.join(".pending").is_symlink());
    for name in [
        "holder.key",
        "holder.json",
        "holder.courier",
        "inventory",
        "objects",
    ] {
        let path = src.path().join(name);
        std::os::unix::fs::symlink("missing", &path)?;
        assert!(db.audit_general(&log, &roster, &archive).is_err());
        fs::remove_file(path)?;
    }
    db.audit_general(&log, &roster, &archive)?;
    Ok(())
}

#[test]
fn a_new_chain_from_zero_requires_replacing_every_old_private_frame() -> io::Result<()> {
    let secret = key(4);
    let roster = founder(&secret);
    let archive = Archive::fresh()?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let path = src.path().join(direct::HEAD);
    let genesis = roster.pin().genesis;
    let frames = Archive::direct(&secret);
    let fresh = |data| frames.seal_local_frame(genesis, [0; 32], data);
    let old = [&[direct::PRIVATE], fresh(b"archived")?.as_slice()].concat();
    let new = [&[direct::PRIVATE], fresh(b"replacement")?.as_slice()].concat();
    let saved =
        Archive::direct_head(&secret).seal_direct(genesis, &direct::next([0; 32], &new[1..]))?;
    crate::publication::stage(&path, &saved)?.persist(&path)?;
    let public = [255, 0];
    log.replace([old.as_slice(), &public, &new])?;
    let (_tmp, mixed) = candidate(&log, &roster, &archive)?;
    assert!(
        mixed
            .verify_private_floor(&log, &roster, &archive, &secret, [old.as_slice(), &new])
            .is_err()
    );
    log.replace([public.as_slice(), &new])?;
    let (_tmp, replaced) = candidate(&log, &roster, &archive)?;
    replaced.verify_private_floor(&log, &roster, &archive, &secret, [new.as_slice()])
}

#[test]
fn a_sealed_empty_replacement_is_not_a_missing_or_pending_private_head() -> io::Result<()> {
    let secret = key(4);
    let roster = founder(&secret);
    let archive = Archive::fresh()?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.checkpoint()?;
    let path = src.path().join(direct::HEAD);
    let anchor = Archive::direct_head(&secret);
    let genesis = roster.pin().genesis;
    let verify = |db: &Candidate| db.verify_private_floor(&log, &roster, &archive, &secret, []);
    let (_tmp, absent) = candidate(&log, &roster, &archive)?;
    assert!(verify(&absent).is_err());
    assert!(!path.try_exists()?);
    let saved = anchor.seal_direct(genesis, &[0; 32])?;
    crate::publication::stage(&path, &saved)?.persist(&path)?;
    assert!(absent.audit_general(&log, &roster, &archive).is_err());
    let (_tmp, empty) = candidate(&log, &roster, &archive)?;
    verify(&empty)?;
    assert!(
        empty
            .verify_private_floor(&log, &roster, &archive, &key(5), [])
            .is_err()
    );
    for bytes in [
        anchor.seal_direct(genesis, &[b"first-frame\0".as_slice(), &[3; 32]].concat())?,
        anchor.seal_direct(
            genesis,
            &[b"block-import\0".as_slice(), &[0; 32], &[1; 64]].concat(),
        )?,
        anchor.seal_direct(genesis, &[1; 32])?,
        anchor.seal_direct([3; 32], &[0; 32])?,
        Archive::direct_head(&key(5)).seal_direct(genesis, &[0; 32])?,
        saved[..saved.len() - 1].to_vec(),
    ] {
        fs::write(&path, &bytes)?;
        let (_tmp, changed) = candidate(&log, &roster, &archive)?;
        assert!(verify(&changed).is_err());
        assert_eq!(fs::read(&path)?, bytes);
    }
    Ok(())
}

#[test]
fn a_matching_private_tip_requires_each_original_frame_to_authenticate() -> io::Result<()> {
    // The entire input space is only 35 cases. Exercise every position,
    // sharing the encrypted database setup for each distinct chain length.
    for count in 2..=8 {
        private_chain(count)?;
    }
    Ok(())
}

fn private_chain(count: usize) -> io::Result<()> {
    let secret = key(4);
    let roster = founder(&secret);
    let archive = Archive::fresh()?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let path = src.path().join(direct::HEAD);
    let frames = Archive::direct(&secret);
    let anchor = Archive::direct_head(&secret);
    let genesis = roster.pin().genesis;
    let mut tip = [0; 32];
    let mut packets = vec![];
    for n in 0..count {
        let ciphertext = frames.seal_local_frame(genesis, tip, &n.to_be_bytes())?;
        tip = direct::next(tip, &ciphertext);
        packets.push([&[direct::PRIVATE], ciphertext.as_slice()].concat());
    }
    let opaque = [255, direct::PRIVATE];
    log.replace(packets.iter().flat_map(|p| [p.as_slice(), &opaque]))?;
    let saved = anchor.seal_direct(genesis, &tip)?;
    crate::publication::stage(&path, &saved)?.persist(&path)?;
    let (_tmp, db) = candidate(&log, &roster, &archive)?;
    let originals = || packets.iter().map(Vec::as_slice);
    db.verify_private_floor(&log, &roster, &archive, &secret, originals())?;
    for at in 0..count {
        assert!(
            db.verify_private_floor(&log, &roster, &archive, &secret, originals().take(at))
                .is_err()
        );
    }
    assert!(
        db.verify_private_floor(&log, &roster, &archive, &secret, originals().rev())
            .is_err()
    );
    assert!(
        db.verify_private_floor(
            &log,
            &roster,
            &archive,
            &secret,
            originals().chain(originals())
        )
        .is_err()
    );
    // Even a new valid seal over the same tip changes the frozen source.
    let other = anchor.seal_direct(genesis, &tip)?;
    let mut changed = false;
    let during = originals().inspect(|_| {
        if !changed {
            fs::write(&path, &other).unwrap();
            changed = true;
        }
    });
    assert!(
        db.verify_private_floor(&log, &roster, &archive, &secret, during)
            .is_err()
    );
    assert!(changed);

    // Supply a valid head committing to a corrupted frame. The digest
    // alone matches; only opening the chained AEAD proves the damage.
    for at in 0..count {
        packets[at][1] ^= 1;
        let changed = packets
            .iter()
            .fold([0; 32], |prev, frame| direct::next(prev, &frame[1..]));
        log.replace(&packets)?;
        fs::write(&path, anchor.seal_direct(genesis, &changed)?)?;
        let (_tmp, corrupt) = candidate(&log, &roster, &archive)?;
        assert!(
            corrupt
                .verify_private_floor(
                    &log,
                    &roster,
                    &archive,
                    &secret,
                    packets.iter().map(Vec::as_slice)
                )
                .is_err()
        );
        packets[at][1] ^= 1;
    }
    Ok(())
}

#[test]
fn missing_is_not_unused_and_a_changed_stream_requires_a_new_snapshot() -> io::Result<()> {
    let roster = founder(&key(4));
    let archive = Archive::fresh()?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.checkpoint()?;
    let path = src.path().join(STREAM);
    let (_tmp, missing) = candidate(&log, &roster, &archive)?;
    assert!(
        missing
            .verify_general_floor(&log, &roster, &archive)
            .is_err()
    );
    assert!(!path.try_exists()?);
    let marker = key(4).verifying_key().to_bytes();
    checkpoint(src.path(), &marker)?;
    assert!(missing.audit_general(&log, &roster, &archive).is_err());
    let (_tmp, unused) = candidate(&log, &roster, &archive)?;
    unused.verify_general_floor(&log, &roster, &archive)?;
    for bytes in [vec![], vec![0; 32], vec![255; 500]] {
        checkpoint(src.path(), &bytes)?;
        assert!(unused.audit_general(&log, &roster, &archive).is_err());
        let (_tmp, damaged) = candidate(&log, &roster, &archive)?;
        assert!(
            damaged
                .verify_general_floor(&log, &roster, &archive)
                .is_err()
        );
        assert!(fs::read(&path)? == bytes);
    }
    checkpoint(src.path(), &marker)?;
    let alias = src.path().join("other");
    fs::hard_link(&path, &alias)?;
    assert!(
        unused
            .verify_general_floor(&log, &roster, &archive)
            .is_err()
    );
    fs::remove_file(&path)?;
    symlink(&alias, &path)?;
    assert!(
        unused
            .verify_general_floor(&log, &roster, &archive)
            .is_err()
    );
    fs::remove_file(&path)?;
    fs::rename(&alias, &path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    assert!(
        unused
            .verify_general_floor(&log, &roster, &archive)
            .is_err()
    );
    Ok(())
}

#[test]
fn an_interrupted_send_and_its_original_deposit_must_survive_migration() -> io::Result<()> {
    let roster = founder(&key(4));
    let archive = Archive::fresh()?;
    let [bare, original, alternate, wrong] = copies(&roster, &archive)?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.checkpoint()?;
    checkpoint(src.path(), &original)?;
    for records in [vec![], vec![&bare], vec![&bare, &alternate]] {
        log.replace(records)?;
        let (_tmp, db) = candidate(&log, &roster, &archive)?;
        assert!(db.verify_general_floor(&log, &roster, &archive).is_err());
        assert!(fs::read(src.path().join(STREAM))? == original);
    }
    log.append(&original)?;
    let (_tmp, db) = candidate(&log, &roster, &archive)?;
    db.verify_general_floor(&log, &roster, &archive)?;
    for invalid in [wrong, key(4).verifying_key().to_bytes().to_vec()] {
        checkpoint(src.path(), &invalid)?;
        assert!(db.verify_general_floor(&log, &roster, &archive).is_err());
        let (_tmp, changed) = candidate(&log, &roster, &archive)?;
        assert!(
            changed
                .verify_general_floor(&log, &roster, &archive)
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn a_previous_audit_cannot_authorize_an_older_derived_page() -> io::Result<()> {
    let roster = founder(&key(4));
    let archive = Archive::fresh()?;
    let [bare, original, later, _] = copies(&roster, &archive)?;
    let event = stored(&original)?.id;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    checkpoint(src.path(), &original)?;
    log.append_batch(&[&bare, &original, &later, &[&[RECEIPT][..], &event].concat()])?;
    let (_tmp, db) = candidate(&log, &roster, &archive)?;
    db.verify_general_floor(&log, &roster, &archive)?;
    db.db
        .execute("UPDATE general_event SET slot='unsupported'", [])
        .unwrap();
    assert!(db.verify_general_floor(&log, &roster, &archive).is_err());
    db.db
        .execute("UPDATE general_event SET slot='event'", [])
        .unwrap();
    db.verify_general_floor(&log, &roster, &archive)?;
    db.db
        .execute_batch("UPDATE general_event SET deposit=NULL")
        .unwrap();
    assert!(db.verify_general_floor(&log, &roster, &archive).is_err());
    db.db
        .execute_batch("UPDATE general_event SET deposit=1")
        .unwrap();
    db.verify_general_floor(&log, &roster, &archive)?;
    db.db.execute_batch("DELETE FROM general_receipt").unwrap();
    assert!(db.verify_general_floor(&log, &roster, &archive).is_err());
    Ok(())
}

fn check_fork(records: &[usize], tip: usize) -> io::Result<bool> {
    let roster = general_fixture::roster();
    let archive = Archive::fresh()?;
    let author = key(41);
    let endpoint = key(21).verifying_key().to_bytes();
    let scope = Scope::member(&roster, endpoint, &author)?;
    let mut room = General::open(&roster).unwrap();
    let genesis = roster.pin().genesis;
    let branch = general_fixture::branch(&roster);
    // Compute the oracle from the original unwrapped posts, before
    // introducing either storage format or the independent checkpoint.
    let device = roster.active(&endpoint).unwrap().device;
    let mut highest = 0;
    for &i in records {
        let evidence = room.inspect(&branch[i]).unwrap();
        if evidence.grant.device == device {
            highest = highest.max(evidence.sequence);
        }
        room.restore(&branch[i], 11).unwrap().install();
    }
    room.recheck(&roster).unwrap();
    let event = room.inspect(&branch[tip]).unwrap().event;
    let expected = records.contains(&tip)
        && matches!(room.history().signing_anchor(device),
            Ok(Some(anchor)) if anchor.sequence == highest && anchor.id == event);
    let packets = branch
        .iter()
        .map(|wire| {
            let id = room.inspect(wire).unwrap().event;
            let packet = Object::seal(genesis, id, wire)?.wrap(&archive)?;
            let (bare, _) = Sealed::open(genesis, id, &archive, &packet, None)?;
            record(&bare, 11, &archive)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), endpoint, roster.controls())?;
    log.replace(records.iter().map(|&i| &packets[i]))?;
    checkpoint(src.path(), &packets[tip])?;
    let tmp = private_dir()?;
    let id = create(tmp.path(), &scope)?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_controls(&roster)?;
    db.stage_general(&log, &roster, &archive)?;
    if expected {
        assert!(db.verify_general_floor(&log, &roster, &archive).is_err());
    }
    db.stage_general_positions(&log, &roster, &archive)?;
    let actual = db.verify_general_floor(&log, &roster, &archive);
    assert_eq!(
        actual.is_ok(),
        expected,
        "records {records:?}, checkpoint {tip}: {actual:?}"
    );
    Ok(expected)
}

#[test]
fn removing_a_device_cannot_free_its_unwitnessed_successor() -> io::Result<()> {
    let base = general_fixture::roster();
    let (cut, posts) = general_fixture::remove(&base, "retained", 2);
    let author = key(42);
    let endpoint = key(22).verifying_key().to_bytes();
    let device = base.active(&endpoint).unwrap().device;
    let scope = Scope::member(&cut, endpoint, &author)?;
    let mut room = General::open(&base).unwrap();
    let archive = Archive::fresh()?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), endpoint, cut.controls())?;
    let first = save(&mut room, &base, &archive, &posts[0])?;
    let second = save(&mut room, &base, &archive, &posts[1])?;
    let next = general_fixture::post(&room, &base, 2, "unwitnessed");
    let third = save(&mut room, &base, &archive, &next)?;
    room.recheck(&cut).unwrap();
    assert_eq!(
        room.history()
            .signing_anchor(device)
            .unwrap()
            .unwrap()
            .sequence,
        2
    );
    // With only the witnessed prefix the lower checkpoint matches. Once
    // the third signature exists neither checkpoint can authorize reuse.
    let verify = |log: &Log, tip: &[u8]| -> io::Result<bool> {
        checkpoint(src.path(), tip)?;
        let tmp = private_dir()?;
        let id = create(tmp.path(), &scope)?;
        let mut db = reopen(tmp.path(), &scope, id)?;
        db.stage_controls(&cut)?;
        db.stage_general(log, &cut, &archive)?;
        db.stage_general_positions(log, &cut, &archive)?;
        db.audit_general_positions(log, &cut, &archive)?;
        Ok(db.verify_general_floor(log, &cut, &archive).is_ok())
    };
    log.replace([&first, &second])?;
    assert!(verify(&log, &second)?);
    log.append(&third)?;
    assert!(!verify(&log, &second)?);
    assert!(!verify(&log, &third)?);
    Ok(())
}

#[test]
fn late_contradictions_and_unsupported_siblings_preserve_the_signed_floor() -> io::Result<()> {
    // The signed depth claim is usable without its parent. Arrival of
    // the real parent disproves it, but does not free sequence two.
    assert!(check_fork(&[2], 2)?);
    assert!(!check_fork(&[2, 0], 2)?);
    assert!(!check_fork(&[2, 0], 0)?);
    assert!(check_fork(&[2, 0, 7], 7)?);
    assert!(!check_fork(&[0, 1], 0)?);
    assert!(!check_fork(&[0, 1, 5], 5)?); // same network, another author
    let roster = general_fixture::roster();
    let room = General::open(&roster).unwrap();
    let branch = general_fixture::branch(&roster);
    let greater = room.inspect(&branch[1]).unwrap().event > room.inspect(&branch[7]).unwrap().event;
    for order in [&[0, 1, 7][..], &[7, 1, 0][..]] {
        assert_eq!(check_fork(order, 1)?, greater);
        assert_eq!(check_fork(order, 7)?, !greater);
    }
    Ok(())
}

#[hegel::test(test_cases = 40)]
fn signed_floor_matches_core_across_subsets_and_permutations(tc: TestCase) {
    let mut order: Vec<_> = (0..9).collect();
    order.sort_by_cached_key(|_| tc.draw(gs::integers::<u8>()));
    let tip = order[0];
    order.retain(|&i| i == tip || tc.draw(gs::booleans()));
    let offset = tc.draw(gs::integers::<usize>().max_value(order.len() - 1));
    order.rotate_left(offset);
    check_fork(&order, tip).unwrap();
}
