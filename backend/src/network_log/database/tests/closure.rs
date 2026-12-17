//! Exercise the private file protocol with synthetic live selectors.
//! No peer or candidate API can activate this test store.
use super::*;
use crate::network_log::database::{closure::pending, writer::Boundary};
use serde_json::json;

fn marker(id: Id) -> Vec<u8> {
    serde_json::to_vec(&json!({"local_history":"sqlite", "database_id":id})).unwrap()
}

fn setup(scope: &Scope<'_>) -> io::Result<(TempDir, Id)> {
    let tmp = private_dir()?;
    let dir = tmp.path();
    let id = create(dir, scope)?;
    publish(&ProfileLock::acquire(dir)?, "network.json", &marker(id))?;
    Ok((tmp, id))
}

fn acquire(dir: &Path, scope: &Scope<'_>, id: Id) -> io::Result<(Custody, Key)> {
    let (custody, key) = Custody::acquire(ProfileLock::acquire(dir)?, scope, id)?;
    if custody.selector.is_none() {
        return Err(invalid());
    }
    Ok((custody, key))
}

fn session(dir: &Path, scope: &Scope<'_>, id: Id) -> io::Result<Id> {
    let (mut custody, key) = acquire(dir, scope, id)?;
    let (db, selected) = custody.begin(key, |_| Ok(()))?;
    custody.finish(db, selected)?;
    Ok(selected)
}

#[test]
fn opening_and_draining_without_writes_never_replaces_the_checkpoint() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    let (tmp, id) = setup(&scope)?;
    let dir = tmp.path();
    let before = fs::read(dir.join(WITNESS))?;
    let selected = session(dir, &scope, id)?;
    assert!(reopen(dir, &scope, id).is_err());
    assert_eq!(fs::read(dir.join(WITNESS))?, before);
    for name in [WAL, SHM] {
        publish(&ProfileLock::acquire(dir)?, name, &[])?;
        assert_eq!(session(dir, &scope, id)?, selected);
        assert!(!dir.join(name).exists());
        assert_eq!(fs::read(dir.join(WITNESS))?, before);
    }
    Ok(())
}

#[test]
fn member_spool_stays_independent_of_selection_and_closure() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    let (tmp, id) = setup(&scope)?;
    let dir = tmp.path();
    let spool = dir.join(crate::courier::spool::MEMBER_DIR);
    fs::create_dir(&spool)?;
    fs::set_permissions(&spool, fs::Permissions::from_mode(0o700))?;
    let selected = session(dir, &scope, id)?;
    for name in [
        hex::encode([1; 32]),
        ".bad-0".into(),
        ".pending".into(),
        "unknown".into(),
    ] {
        let path = spool.join(name);
        fs::write(&path, b"private synthetic parcel")?;
        assert_eq!(session(dir, &scope, id)?, selected);
        assert_eq!(fs::read(&path)?, b"private synthetic parcel");
    }
    let (mut custody, key) = acquire(dir, &scope, id)?;
    let (db, _) = custody.begin(key, |_| Ok(()))?;
    fs::write(spool.join("late"), b"parcel")?;
    custody.finish(db, selected)?;
    assert_eq!(fs::read(spool.join("late"))?, b"parcel");
    let before = fs::read(dir.join(WITNESS))?;
    fs::create_dir(dir.join("holder.courier"))?;
    assert!(acquire(dir, &scope, id).is_err());
    assert_eq!(fs::read(dir.join(WITNESS))?, before);
    Ok(())
}

#[test]
fn only_the_settled_store_can_discard_pending_writes() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    let (tmp, id) = setup(&scope)?;
    let dir = tmp.path();
    let selected = session(dir, &scope, id)?;
    let path = dir.join(WITNESS);
    let bytes = fs::read(&path)?;
    let lock = ProfileLock::acquire(dir)?;
    let abandoned = |contents: &[u8]| -> io::Result<_> {
        let mut pending = pending(&lock)?;
        pending.write_all(contents)?;
        Ok(pending.keep()?.1)
    };
    let torn = abandoned(&bytes[..7])?;
    let complete = abandoned(&bytes)?;
    let empty = abandoned(&[])?;
    for name in [".tmp89K4zf", ".profile.witness.pending-unrelated"] {
        publish(&lock, name, b"unrelated")?;
    }
    fs::remove_file(&path)?;
    drop(lock);
    // Even a complete copy of the right checkpoint cannot replace the anchor.
    assert!(acquire(dir, &scope, id).is_err());
    assert!(!path.exists());
    publish(&ProfileLock::acquire(dir)?, WITNESS, &bytes)?;
    assert!(torn.exists() && complete.exists() && empty.exists());
    assert_eq!(session(dir, &scope, id)?, selected);
    assert!(!torn.exists() && !complete.exists() && !empty.exists());
    for name in [".tmp89K4zf", ".profile.witness.pending-unrelated"] {
        assert_eq!(fs::read(dir.join(name))?, b"unrelated");
    }
    Ok(())
}

#[test]
fn refuse_unknown_duplicate_or_wrong_role_selectors_before_opening() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    let (tmp, id) = setup(&scope)?;
    let dir = tmp.path();
    session(dir, &scope, id)?;
    let witness = fs::read(dir.join(WITNESS))?;
    let profile = dir.join("network.json");
    let bytes = serde_json::to_string(&id).unwrap();
    for malformed in [
        format!(r#"{{"local_history":"sqlite","local_history":"sqlite","database_id":{bytes}}}"#),
        format!(r#"{{"local_history":"sqlite","database_id":{bytes},"database_id":{bytes}}}"#),
        format!(r#"{{"local_history":"future","database_id":{bytes}}}"#),
        format!(r#"["sqlite",{bytes}]"#),
        r#"{"local_history":"sqlite"}"#.into(),
        String::from_utf8(marker([7; 32])).unwrap(),
    ] {
        fs::write(&profile, malformed)?;
        assert!(acquire(dir, &scope, id).is_err());
        assert!(reopen(dir, &scope, id).is_err());
        assert!(fs::read(dir.join(WITNESS))? == witness);
    }
    fs::write(&profile, marker(id))?;
    fs::rename(&profile, dir.join("holder.json"))?;
    assert!(acquire(dir, &scope, id).is_err());
    fs::remove_file(dir.join("holder.json"))?;
    assert!(acquire(dir, &scope, id).is_err());
    assert!(fs::read(dir.join(WITNESS))? == witness);
    assert!(!dir.join(WAL).exists());
    Ok(())
}

#[test]
fn reject_authenticated_unknown_tags_and_an_old_closed_selection() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    let (tmp, id) = setup(&scope)?;
    let dir = tmp.path();
    let selected = session(dir, &scope, id)?;
    for suffix in [&[0][..], &[2], &[1, 0]] {
        let mut plain = selected.to_vec();
        plain.extend(suffix);
        let bad = scope
            .key(WITNESS_KEY)
            .seal(Aad::from(scope.binding(id)?), &plain)?;
        fs::write(dir.join(WITNESS), &bad)?;
        let (mut custody, key) = acquire(dir, &scope, id)?;
        assert!(custody.begin(key, |_| panic!()).is_err());
        assert!(fs::read(dir.join(WITNESS))? == bad);
    }
    let wrong = [42; 32];
    let closed = scope
        .key(WITNESS_KEY)
        .seal(Aad::from(scope.binding(id)?), &[&wrong[..], &[1]].concat())?;
    fs::write(dir.join(WITNESS), &closed)?;
    let (mut custody, key) = acquire(dir, &scope, id)?;
    assert!(custody.begin(key, |_| Ok(())).is_err());
    drop(custody);
    assert_eq!(fs::read(dir.join(WITNESS))?, closed);
    Ok(())
}

#[test]
fn restoring_only_the_previous_clean_marker_forces_full_recovery() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, base) = writer::setup(&secret)?;
    let dir = tmp.path();
    let path = dir.join(WITNESS);
    let settled = fs::read(&path)?;
    let selector = dir.join("network.json");
    publish(&ProfileLock::acquire(dir)?, "network.json", &marker(id))?;
    let old = session(dir, &scope, id)?;
    let closed = scope
        .key(WITNESS_KEY)
        .seal(Aad::from(scope.binding(id)?), &[&old[..], &[1]].concat())?;
    fs::write(&path, &closed)?;
    assert_eq!(session(dir, &scope, id)?, old);
    assert_eq!(fs::read(&path)?, closed);

    // Build a real immediate successor without sidecars, then mix in
    // just the previous clean marker, as in an inconsistent file restore.
    fs::remove_file(&selector)?;
    assert!(reopen(dir, &scope, id).is_err());
    fs::write(&path, settled)?;
    let mut db = reopen(dir, &scope, id)?;
    db.stage_controls(&writer::invite(&base, 10))?;
    let new = db.selection()?;
    assert_ne!(old, new);
    db.close()?;
    publish(&ProfileLock::acquire(dir)?, "network.json", &marker(id))?;
    fs::write(&path, closed)?;
    assert_eq!(session(dir, &scope, id)?, new);
    assert_eq!(session(dir, &scope, id)?, new);
    Ok(())
}

#[test]
fn interrupted_marker_recovery_reopens_the_checkpointed_successor() -> io::Result<()> {
    let secret = key(4);
    for stop in [Boundary::Written, Boundary::Synced, Boundary::Renamed] {
        let (tmp, scope, id, base) = writer::setup(&secret)?;
        let dir = tmp.path();
        let next = writer::invite(&base, 10);
        let mut db = reopen(dir, &scope, id)?;
        let result = db.stage_roster(&next, |at| {
            if at == Boundary::Committed {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        drop(db);
        assert!(connection::wal_len(dir)? > 0);
        let (mut custody, key) = Custody::acquire(ProfileLock::acquire(dir)?, &scope, id)?;
        let result = custody.begin(key, |at| {
            if at == stop {
                assert_eq!(connection::wal_len(dir)?, 0);
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::Interrupted);
        drop(custody);
        let db = reopen(dir, &scope, id)?;
        db.verify_controls(&next)?;
        let selected = db.selection()?;
        db.close()?;
        assert_eq!(reopen(dir, &scope, id)?.selection()?, selected);
    }
    Ok(())
}

#[test]
fn matching_key_and_commitment_do_not_excuse_another_encrypted_generation() -> io::Result<()> {
    let secret = key(5);
    let scope = member(&secret);
    let (tmp, id) = setup(&scope)?;
    let dir = tmp.path();
    let selected = session(dir, &scope, id)?;
    let other = [33; 32];
    let (custody, key) = acquire(dir, &scope, id)?;
    drop(custody);
    // Even with valid outer seals for a different selector, and the
    // original key and exact commitment, the encrypted binding differs.
    let aad = Aad::from(scope.binding(other)?);
    let wrapped = scope.key(WRAP_KEY).seal(aad, &*key.0)?;
    let witness = scope
        .key(WITNESS_KEY)
        .seal(Aad::from(scope.binding(other)?), &selected)?;
    fs::write(dir.join("network.json"), marker(other))?;
    fs::write(dir.join(ENVELOPE), wrapped)?;
    fs::write(dir.join(WITNESS), witness)?;
    let (mut custody, key) = acquire(dir, &scope, other)?;
    assert!(custody.begin(key, |_| Ok(())).is_err());
    Ok(())
}

#[test]
fn idle_connections_also_prevent_clean_drain() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    let (tmp, id) = setup(&scope)?;
    let dir = tmp.path();
    let (mut custody, key) = acquire(dir, &scope, id)?;
    let idle = connect(dir, &key, false)?;
    let (db, selected) = custody.begin(key, |_| Ok(()))?;
    assert!(idle.is_autocommit());
    assert!(custody.finish(db, selected).is_err());
    assert!(dir.join(SHM).exists());
    drop(idle);
    assert_eq!(session(dir, &scope, id)?, selected);
    Ok(())
}

#[test]
fn unlink_cannot_recycle_the_pinned_inode_or_reseal_the_same_witness() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    for unlink in [false, true] {
        let (tmp, id) = setup(&scope)?;
        let dir = tmp.path();
        let selected = session(dir, &scope, id)?;
        let (mut custody, _) = acquire(dir, &scope, id)?;
        let result = custody.replace(selected, [7; 32], &mut |step| {
            if step == Boundary::Synced {
                if unlink {
                    let path = dir.join(DATABASE);
                    let bytes = fs::read(&path)?;
                    fs::remove_file(&path)?;
                    File::options()
                        .create_new(true)
                        .write(true)
                        .mode(0o600)
                        .open(&path)?
                        .write_all(&bytes)?;
                } else {
                    let sealed = scope
                        .key(WITNESS_KEY)
                        .seal(Aad::from(scope.binding(id)?), &selected)?;
                    fs::write(dir.join(WITNESS), sealed)?;
                }
            }
            Ok(())
        });
        assert!(result.is_err());
        assert!(!dir.join(WAL).exists());
        if unlink {
            assert_eq!(custody.main.metadata()?.nlink(), 0);
        }
        drop(custody);
        assert_eq!(session(dir, &scope, id)?, selected);
    }
    Ok(())
}

#[test]
fn a_pinned_snapshot_blocks_closure_and_forces_recovery() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    let (tmp, id) = setup(&scope)?;
    let dir = tmp.path();
    let selected = session(dir, &scope, id)?;
    let (mut custody, key) = acquire(dir, &scope, id)?;
    let (db, _) = custody.begin(key, |_| Ok(()))?;
    let wrapped = read_seal(&dir.join(ENVELOPE))?;
    let key = scope
        .key(WRAP_KEY)
        .unwrap(Aad::from(scope.binding(id)?), &wrapped)?;
    let pinned = connect(dir, &key, false)?;
    pinned
        .execute_batch("BEGIN; SELECT selection FROM head")
        .unwrap();
    db.execute_batch("CREATE TABLE scratch(n INTEGER) STRICT")
        .unwrap();
    let err = custody.finish(db, selected).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    drop(pinned);
    assert_eq!(session(dir, &scope, id)?, selected);
    Ok(())
}

#[test]
fn changed_selector_prevents_drain_without_replacing_the_marker() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    let (tmp, id) = setup(&scope)?;
    let dir = tmp.path();
    let before = fs::read(dir.join(WITNESS))?;
    let (mut custody, key) = acquire(dir, &scope, id)?;
    let (db, selected) = custody.begin(key, |_| Ok(()))?;
    fs::write(dir.join("network.json"), marker([23; 32]))?;
    assert!(custody.finish(db, selected).is_err());
    assert_eq!(fs::read(dir.join(WITNESS))?, before);
    Ok(())
}
