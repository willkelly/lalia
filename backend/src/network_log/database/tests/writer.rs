use super::*;
use crate::network_log::database::writer::{Boundary, controls};

pub(super) const STEPS: [Boundary; 7] = {
    use Boundary::*;
    [
        Reserved, Applied, Committed, Written, Synced, Renamed, Durable,
    ]
};

pub(in crate::network_log::database) fn invite(roster: &Roster, n: u8) -> Roster {
    let guest = Account::certify(
        roster.network(),
        &key(n),
        &[Device {
            incarnation: [n; 32],
            endpoint: &key(n + 1),
            signing_key: &key(n + 2),
        }],
    )
    .unwrap();
    roster.invite(&key(4), guest).unwrap()
}

pub(super) fn setup(secret: &SigningKey) -> io::Result<(TempDir, Scope<'_>, Id, Roster)> {
    let tmp = private_dir()?;
    let roster = founder(secret);
    let scope = Scope::member(&roster, key(2).verifying_key().to_bytes(), secret)?;
    let id = create(tmp.path(), &scope)?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    assert!(db.verify_controls(&roster).is_err());
    db.stage_controls(&roster)?;
    db.close()?;
    Ok((tmp, scope, id, roster))
}

#[test]
fn retain_concurrent_branches_and_never_rewrite_an_exact_retry() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, founder) = setup(&secret)?;
    let a = invite(&founder, 10);
    let b = invite(&founder, 20);
    let union = a.merge(b.directory()).unwrap();
    let dir = tmp.path();
    let mut db = reopen(dir, &scope, id)?;
    db.stage_controls(&a)?;
    let selected = fs::read(dir.join(WITNESS))?;
    db.stage_controls(&a)?;
    assert!(db.stage_controls(&b).is_err());
    assert!(db.stage_controls(&founder).is_err());
    assert_eq!(fs::read(dir.join(WITNESS))?, selected);
    db.verify_controls(&a)?;
    db.stage_controls(&union)?;
    drop(db);
    let mut db = reopen(dir, &scope, id)?;
    db.verify_controls(&union)?;
    // The primary key orders the rollback set, not the parent graph. Pass
    // the actual saved bundles back to core, including the genesis proof.
    let mut proofs = Vec::new();
    controls(&db.db, |_, wire| {
        proofs.push(wire.to_vec());
        Ok(())
    })?;
    let rebuilt = founder
        .append_all(proofs.iter().map(Vec::as_slice))
        .unwrap();
    assert_eq!(rebuilt.controls(), union.controls());
    assert_eq!(rebuilt.tip(), union.tip());
    db.verify_controls(&rebuilt)?;
    for stale in [&a, &b, &founder] {
        assert!(db.verify_controls(stale).is_err());
        assert!(db.stage_controls(stale).is_err());
    }
    db.close()
}

#[hegel::test(test_cases = 24)]
fn recovered_controls_match_set_inclusion_across_competing_updates(tc: TestCase) {
    let secret = key(4);
    let (tmp, scope, id, base) = setup(&secret).unwrap();
    let left = invite(&base, 10);
    let right = invite(&base, 20);
    let union = left.merge(right.directory()).unwrap();
    let versions = [base, left, right, union];
    // Two independent invitations; bits denote the proofs present.
    let mut known = 0;
    for _ in 0..8 {
        let proposed = tc.draw(gs::integers::<usize>().max_value(3));
        // Zero completes normally; other values interrupt each boundary.
        let cut = tc.draw(gs::integers::<usize>().max_value(STEPS.len()));
        let mut db = reopen(tmp.path(), &scope, id).unwrap();
        db.verify_controls(&versions[known]).unwrap();
        let mut step = 0;
        let result = db.stage_roster(&versions[proposed], |at| {
            assert_eq!(at, STEPS[step]);
            step += 1;
            if step == cut {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        if known & proposed != known {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        } else if known == proposed || cut == 0 {
            result.unwrap();
            known = proposed;
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
            if STEPS[..cut].contains(&Boundary::Committed) {
                known = proposed;
            }
        }
    }
    reopen(tmp.path(), &scope, id)
        .unwrap()
        .verify_controls(&versions[known])
        .unwrap();
}

#[test]
fn every_interrupted_batch_selects_exactly_old_or_final_and_fences_the_handle() -> io::Result<()> {
    use Boundary::*;
    let secret = key(4);
    let old = founder(&secret);
    let middle = invite(&old, 10);
    let new = invite(&middle, 20);
    for stop in 0..STEPS.len() {
        let (tmp, scope, id, _) = setup(&secret)?;
        let dir = tmp.path();
        let mut db = reopen(dir, &scope, id)?;
        let mut step = 0;
        let mut committed = false;
        let result = db.stage_roster(&new, |at| {
            assert_eq!(at, STEPS[step]);
            committed |= at == Committed;
            if step == stop {
                return Err(io::ErrorKind::StorageFull.into());
            }
            step += 1;
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::StorageFull);
        assert!(db.stage_controls(&new).is_err());
        assert!(db.verify_controls(&old).is_err());
        assert!(db.verify_controls(&new).is_err());
        assert!(db.close().is_err());
        let mut db = reopen(dir, &scope, id)?;
        db.verify_controls(if committed { &new } else { &old })?;
        assert!(db.verify_controls(&middle).is_err());
        assert_eq!(
            fs::metadata(dir.join(WITNESS))?.len(),
            (OVERHEAD + 32) as u64
        );
        db.stage_controls(&new)?;
        db.close()?;
        reopen(dir, &scope, id)?.verify_controls(&new)?;
    }
    Ok(())
}

#[test]
fn damaged_or_missing_committed_wal_cannot_resurrect_an_older_roster() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, old) = setup(&secret)?;
    let dir = tmp.path();
    let mut db = reopen(dir, &scope, id)?;
    let new = invite(&old, 10);
    db.stage_controls(&new)?;
    drop(db);
    let wal = fs::read(dir.join(WAL))?;
    assert!(wal.len() > 4096);
    for len in [0, 31, wal.len() / 2, wal.len() - 1, wal.len()] {
        let copy = private_dir()?;
        let path = copy.path();
        for name in [DATABASE, ENVELOPE, WITNESS] {
            fs::copy(dir.join(name), path.join(name))?;
        }
        let main = fs::read(path.join(DATABASE))?;
        let mut broken = wal[..len].to_vec();
        if len == wal.len() {
            broken[len - 1] ^= 1;
        }
        if len > 0 {
            let mut file = File::options()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(path.join(WAL))?;
            file.write_all(&broken)?;
        }
        assert!(reopen(path, &scope, id).is_err());
        assert_eq!(fs::read(path.join(DATABASE))?, main);
        if len > 0 {
            assert_eq!(fs::read(path.join(WAL))?, broken);
        }
    }
    reopen(dir, &scope, id)?.verify_controls(&new)
}

#[test]
fn recovery_refuses_skipped_checkpoints_and_incomplete_successors() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, old) = setup(&secret)?;
    let dir = tmp.path();
    let a = invite(&old, 10);
    let b = invite(&a, 20);
    let path = dir.join(WITNESS);
    let initial = fs::read(&path)?;
    let mut db = reopen(dir, &scope, id)?;
    db.stage_controls(&a)?;
    db.stage_controls(&b)?;
    db.close()?;
    let settled = fs::read(&path)?;
    fs::write(&path, &initial)?;
    assert!(reopen(dir, &scope, id).is_err());
    assert_eq!(fs::read(&path)?, initial);
    fs::write(&path, settled)?;
    let db = reopen(dir, &scope, id)?;
    db.db
        .execute_batch("UPDATE head SET previous=NULL, expected=NULL")
        .unwrap();
    drop(db);
    assert!(reopen(dir, &scope, id).is_err());
    Ok(())
}

#[test]
fn recovery_does_not_advance_the_checkpoint_past_missing_proofs() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, old) = setup(&secret)?;
    let dir = tmp.path();
    let path = dir.join(WITNESS);
    let previous = fs::read(&path)?;
    let b = invite(&old, 10);
    let mut db = reopen(dir, &scope, id)?;
    db.stage_controls(&b)?;
    db.db
        .execute("DELETE FROM controls WHERE id=?", [b.controls()[1]])
        .unwrap();
    drop(db);
    fs::write(&path, &previous)?;
    assert!(reopen(dir, &scope, id).is_err());
    assert_eq!(fs::read(&path)?, previous);
    Ok(())
}

#[test]
fn actual_sqlite_full_leaves_the_previous_selection_recoverable() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, old) = setup(&secret)?;
    let dir = tmp.path();
    let mut db = reopen(dir, &scope, id)?;
    // SQLite cannot lower the limit below its current page count. Even
    // one additional overflow page must now fail with SQLITE_FULL.
    db.db.execute_batch("PRAGMA max_page_count=1").unwrap();
    let new = invite(&invite(&old, 10), 20);
    assert_eq!(
        db.stage_controls(&new).unwrap_err().kind(),
        io::ErrorKind::StorageFull
    );
    drop(db);
    let mut db = reopen(dir, &scope, id)?;
    db.verify_controls(&old)?;
    db.stage_controls(&new)?;
    db.verify_controls(&new)
}

fn second_connection(dir: &Path, scope: &Scope<'_>, id: Id) -> io::Result<Connection> {
    let wrapped = read_seal(&dir.join(ENVELOPE))?;
    let key = scope
        .key(WRAP_KEY)
        .unwrap(Aad::from(scope.binding(id)?), &wrapped)?;
    connect(dir, &key, false)
}

#[test]
fn a_profile_marker_excludes_candidate_reopen_and_further_staging() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, old) = setup(&secret)?;
    let dir = tmp.path();
    let new = invite(&old, 10);
    let witness = fs::read(dir.join(WITNESS))?;
    for name in ["network.json", "holder.json", "peer.json"] {
        let mut db = reopen(dir, &scope, id)?;
        let marker = dir.join(name);
        fs::write(&marker, br#"{"local_history":"sqlite"}"#)?;
        assert!(db.stage_controls(&new).is_err());
        drop(db);
        assert!(reopen(dir, &scope, id).is_err());
        assert_eq!(fs::read(dir.join(WITNESS))?, witness);
        fs::remove_file(marker)?;
    }
    reopen(dir, &scope, id)?.verify_controls(&old)
}

#[test]
fn a_busy_writer_leaves_the_witness_and_handle_ready() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, old) = setup(&secret)?;
    let dir = tmp.path();
    let mut db = reopen(dir, &scope, id)?;
    let new = invite(&old, 10);
    let other = second_connection(dir, &scope, id)?;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let witness = fs::read(dir.join(WITNESS))?;
    assert_eq!(
        db.stage_controls(&new).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(
        fs::read(dir.join(WITNESS))? == witness,
        "busy writer changed the witness"
    );
    db.verify_controls(&old)?;
    other.execute_batch("ROLLBACK").unwrap();
    drop(other);
    db.stage_controls(&new)?;
    db.close()?;
    reopen(dir, &scope, id)?.verify_controls(&new)
}

#[test]
fn a_pinned_wal_stops_admission_before_the_next_batch() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, old) = setup(&secret)?;
    let dir = tmp.path();
    let mut db = reopen(dir, &scope, id)?;
    let new = invite(&old, 10);
    let reader = second_connection(dir, &scope, id)?;
    reader
        .execute_batch("BEGIN; SELECT id FROM controls;")
        .unwrap();
    // A single in-flight transaction can cross the threshold while this
    // reader pins a previous snapshot. Use real encrypted pages.
    db.db
        .execute_batch(
            "BEGIN IMMEDIATE;
         CREATE TABLE pressure(data BLOB) STRICT;
         INSERT INTO pressure VALUES(zeroblob(16777216));
         COMMIT;",
        )
        .unwrap();
    let size = connection::wal_len(dir)?;
    assert!(size >= 16 << 20);
    let witness = fs::read(dir.join(WITNESS))?;
    assert_eq!(
        db.stage_controls(&new).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(fs::read(dir.join(WITNESS))?, witness);
    assert_eq!(connection::wal_len(dir)?, size);
    db.verify_controls(&old)?;
    drop(reader);
    db.stage_controls(&new)?;
    assert!(connection::wal_len(dir)? < 16 << 20);
    db.close()?;
    reopen(dir, &scope, id)?.verify_controls(&new)
}

#[test]
fn never_settle_across_lost_custody() -> io::Result<()> {
    let secret = key(4);
    for name in [WITNESS, ENVELOPE] {
        let (tmp, scope, id, old) = setup(&secret)?;
        let dir = tmp.path();
        let mut db = reopen(dir, &scope, id)?;
        let new = invite(&old, 10);
        let path = dir.join(name);
        let result = db.stage_roster(&new, |at| {
            if at == Boundary::Committed {
                fs::remove_file(&path)?;
            }
            Ok(())
        });
        assert!(result.is_err());
        assert!(!path.exists());
        assert!(db.verify_controls(&new).is_err());
        drop(db);
        assert!(reopen(dir, &scope, id).is_err());
        assert!(!path.exists());
    }
    Ok(())
}
