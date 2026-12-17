use super::*;
use hegel::{TestCase, generators as gs};
use lalia_core::roster::{Account, Device, Directory};
use std::os::unix::fs::{PermissionsExt, symlink};
use tempfile::TempDir;

mod closure;
mod export;
mod input;
pub(super) mod writer;

pub(super) fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

pub(super) fn private_dir() -> io::Result<TempDir> {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
}

pub(super) fn founder(secret: &SigningKey) -> Roster {
    let genesis = [91; 32];
    let endpoint = key(2);
    let founder = Account::certify(
        genesis,
        &key(1),
        &[Device {
            incarnation: [3; 32],
            endpoint: &endpoint,
            signing_key: secret,
        }],
    )
    .unwrap();
    let (pin, directory) = Directory::genesis(genesis, [92; 32], &key(1), founder).unwrap();
    directory.verify(&pin, pin.genesis).unwrap()
}

pub(super) fn member(secret: &SigningKey) -> Scope<'_> {
    let roster = founder(secret);
    let local = key(2).verifying_key().to_bytes();
    assert!(Scope::member(&roster, local, &key(9)).is_err());
    assert!(Scope::member(&roster, [0; 32], secret).is_err());
    Scope::member(&roster, local, secret).unwrap()
}

fn create(dir: &Path, scope: &Scope<'_>) -> io::Result<Id> {
    Candidate::create(ProfileLock::acquire(dir)?, scope)
}

fn reopen(dir: &Path, scope: &Scope<'_>, id: Id) -> io::Result<Candidate> {
    Candidate::open(ProfileLock::acquire(dir)?, scope, id)
}

#[test]
fn only_the_selected_generation_and_installation_can_reopen() -> io::Result<()> {
    let secret = key(4);
    let member = member(&secret);
    let other = key(5);
    let tmp = private_dir()?;
    let dir = tmp.path();
    let id = create(dir, &member)?;
    let db = reopen(dir, &member, id)?;
    assert_eq!(
        ProfileLock::acquire(dir).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    db.close()?;
    let original = fs::read(dir.join(DATABASE))?;
    assert!(!original.starts_with(b"SQLite format 3"));
    assert!(!original.windows(id.len()).any(|part| part == id));
    assert!(reopen(dir, &member, [0; 32]).is_err());
    let wrong_secret = Scope {
        secret: &other,
        ..member.clone()
    };
    assert!(reopen(dir, &wrong_secret, id).is_err());
    let wrong_genesis = Scope {
        genesis: [0; 32],
        ..member.clone()
    };
    assert!(reopen(dir, &wrong_genesis, id).is_err());
    for index in 0..member.identity.len() {
        let mut changed = member.clone();
        changed.identity[index] = [0; 32];
        assert!(reopen(dir, &changed, id).is_err());
    }
    assert_eq!(fs::read(dir.join(DATABASE))?, original);
    reopen(dir, &member, id)?.close()
}

#[test]
fn interrupted_creation_never_initializes_over_debris() -> io::Result<()> {
    use Creation::*;
    let secret = key(5);
    let scope = member(&secret);
    for stop in [Wrapped, Reserved, Committed, Synced] {
        let tmp = private_dir()?;
        let dir = tmp.path();
        let mut selected = None;
        let result = Candidate::initialize(ProfileLock::acquire(dir)?, &scope, |step, id| {
            if step == stop {
                selected = Some(id);
                return Err(io::ErrorKind::StorageFull.into());
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::StorageFull);
        let envelope = fs::read(dir.join(ENVELOPE))?;
        assert_eq!(dir.join(DATABASE).exists(), stop != Wrapped);
        assert!(reopen(dir, &scope, selected.unwrap()).is_err());
        assert_eq!(
            create(dir, &scope).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(dir.join(ENVELOPE))?, envelope);
        assert!(!dir.join(WITNESS).exists());
    }
    Ok(())
}

#[test]
fn no_fresh_history_over_missing_or_truncated_custody() -> io::Result<()> {
    let secret = key(5);
    let scope = member(&secret);
    let tmp = private_dir()?;
    let dir = tmp.path();
    let id = create(dir, &scope)?;
    for name in [ENVELOPE, DATABASE, WITNESS] {
        let path = dir.join(name);
        let original = fs::read(&path)?;
        let saved = dir.join("original");
        fs::rename(&path, &saved)?;
        assert!(reopen(dir, &scope, id).is_err());
        assert!(create(dir, &scope).is_err());
        assert!(!path.exists());
        fs::rename(saved, &path)?;
        for len in [0, 1, original.len() / 2] {
            fs::write(&path, &original[..len])?;
            assert!(reopen(dir, &scope, id).is_err());
            assert!(create(dir, &scope).is_err());
            assert_eq!(fs::read(&path)?, &original[..len]);
        }
        fs::write(path, original)?;
    }
    reopen(dir, &scope, id)?.close()
}

#[test]
fn refuse_swapped_generations_even_with_identical_scope() -> io::Result<()> {
    let secret = key(5);
    let scope = member(&secret);
    let first = private_dir()?;
    let second = private_dir()?;
    let id = create(first.path(), &scope)?;
    let other = create(second.path(), &scope)?;
    assert_ne!(id, other);
    for name in [DATABASE, ENVELOPE, WITNESS] {
        let path = first.path().join(name);
        let original = fs::read(&path)?;
        let swapped = fs::read(second.path().join(name))?;
        assert_ne!(original, swapped);
        fs::write(&path, &swapped)?;
        for expected in [id, other] {
            assert!(reopen(first.path(), &scope, expected).is_err());
            assert_eq!(fs::read(&path)?, swapped);
        }
        fs::write(path, original)?;
    }
    reopen(first.path(), &scope, id)?.close()
}

#[hegel::test(test_cases = 32)]
fn changed_envelope_witness_or_first_page_never_selects_a_writer(tc: TestCase) {
    let secret = key(5);
    let scope = member(&secret);
    let tmp = private_dir().unwrap();
    let dir = tmp.path();
    let id = create(dir, &scope).unwrap();
    for name in [ENVELOPE, WITNESS, DATABASE] {
        let path = dir.join(name);
        let mut data = fs::read(&path).unwrap();
        let at = tc.draw(gs::integers::<usize>()) % data.len().min(4096);
        let mask = 1 << (tc.draw(gs::integers::<u8>()) % 8);
        data[at] ^= mask;
        fs::write(&path, &data).unwrap();
        assert!(reopen(dir, &scope, id).is_err());
        assert_eq!(fs::read(&path).unwrap(), data);
        data[at] ^= mask;
        fs::write(path, data).unwrap();
    }
    reopen(dir, &scope, id).unwrap().close().unwrap();
}

#[test]
fn refuse_aliases_visible_files_and_ambiguous_old_histories() -> io::Result<()> {
    let secret = key(5);
    let scope = member(&secret);
    let tmp = private_dir()?;
    let dir = tmp.path();
    let id = create(dir, &scope)?;
    for name in [ENVELOPE, DATABASE, WITNESS] {
        let path = dir.join(name);
        let alias = dir.join("alias");
        fs::hard_link(&path, &alias)?;
        assert!(reopen(dir, &scope, id).is_err());
        fs::remove_file(&alias)?;
        fs::rename(&path, &alias)?;
        symlink(&alias, &path)?;
        assert!(reopen(dir, &scope, id).is_err());
        fs::remove_file(&path)?;
        fs::rename(&alias, &path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(reopen(dir, &scope, id).is_err());
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    for name in [
        WAL,
        SHM,
        ROLLBACK,
        "network.local",
        "network.head",
        "network.journal",
        "network.journal-b",
    ] {
        let path = dir.join(name);
        symlink("missing", &path)?;
        assert!(reopen(dir, &scope, id).is_err());
        assert!(path.is_symlink());
        fs::remove_file(path)?;
    }
    for name in [WAL, SHM] {
        let path = dir.join(name);
        fs::write(&path, b"preserve")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
        assert!(reopen(dir, &scope, id).is_err());
        assert_eq!(fs::read(&path)?, b"preserve");
        fs::remove_file(path)?;
    }
    reopen(dir, &scope, id)?.close()
}

#[test]
fn authenticated_pages_do_not_excuse_scope_selection_or_fts_drift() -> io::Result<()> {
    let secret = key(5);
    let scope = member(&secret);
    for statement in [
        "UPDATE scope SET binding=x'00'",
        "UPDATE scope SET required=x'8100'",
        "UPDATE scope SET required=x'80'",
        "DROP TABLE note_copy",
        "UPDATE head SET selection=zeroblob(32)",
        "UPDATE head SET previous=zeroblob(32), expected=zeroblob(32)",
        "DELETE FROM head",
        "INSERT INTO search_fts(search_fts,rank) VALUES('secure-delete',0)",
        "DROP TABLE search_fts",
    ] {
        let tmp = private_dir()?;
        let dir = tmp.path();
        let id = create(dir, &scope)?;
        let db = reopen(dir, &scope, id)?;
        db.db.execute_batch(statement).unwrap();
        // Simulate loss of the writer without a clean checkpoint.
        drop(db);
        let main = fs::read(dir.join(DATABASE))?;
        let wal = fs::read(dir.join(WAL))?;
        assert!(!wal.is_empty());
        let error = reopen(dir, &scope, id).err().expect(statement);
        if statement.contains("required") {
            assert_eq!(error.kind(), io::ErrorKind::Unsupported);
            assert_eq!(
                error.to_string().contains("Register in a new folder"),
                statement.ends_with("x'80'")
            );
        } else if statement.starts_with("UPDATE") {
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
        assert_eq!(fs::read(dir.join(DATABASE))?, main);
        assert_eq!(fs::read(dir.join(WAL))?, wal);
    }
    Ok(())
}

#[test]
fn damaged_note_cannot_be_replaced_or_advance_a_lagging_witness() -> io::Result<()> {
    use crate::network_log::database::writer::Boundary;
    let secret = key(4);
    for damage in [
        "UPDATE note_copy SET sealed=x'22'",
        "UPDATE note_copy SET digest=zeroblob(32)",
        "UPDATE note_copy SET document='other'",
        "DELETE FROM note_copy",
    ] {
        let (tmp, scope, id, roster) = writer::setup(&secret)?;
        let dir = tmp.path();
        let mut db = reopen(dir, &scope, id)?;
        let before = fs::read(dir.join(WITNESS))?;
        let result = db.commit(
            db.ready()?,
            &roster,
            None,
            |at| {
                if at == Boundary::Committed {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            },
            |tx| note::replace(tx, "notes", &[1, 2, 3]),
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        db.db.execute_batch(damage).unwrap();
        if damage.contains("sealed") {
            assert!(note::read(&db.db, "notes").is_err());
            assert!(note::replace(&db.db, "notes", &[4]).is_err());
        }
        drop(db);
        assert!(reopen(dir, &scope, id).is_err(), "{damage}");
        assert_eq!(fs::read(dir.join(WITNESS))?, before);
    }
    Ok(())
}
