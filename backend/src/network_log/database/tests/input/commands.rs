use super::*;
use crate::network_commands::{FILE, STAGING};
use std::collections::BTreeMap;

type Map = BTreeMap<String, Vec<u8>>;

fn entry(text: &str, target: &str) -> Map {
    Map::from([
        ("text".into(), text.as_bytes().to_vec()),
        ("target".into(), target.as_bytes().to_vec()),
    ])
}

fn encoded(extensions: &Map, rows: &[Map]) -> Vec<u8> {
    let mut bytes = b"\0lalia/commands\0".to_vec();
    postcard::to_io(&(extensions, rows), &mut bytes).unwrap();
    bytes
}

fn chain(key: &Archive, genesis: Id, frames: &[Vec<u8>]) -> io::Result<Vec<u8>> {
    let mut previous = [0; 32];
    let mut bytes = b"\0lalia/command-log\0".to_vec();
    for frame in frames {
        let sealed = key.seal_local_frame(genesis, previous, frame)?;
        previous = *blake3::hash(&sealed).as_bytes();
        bytes.extend(u32::try_from(sealed.len()).unwrap().to_be_bytes());
        bytes.extend(sealed);
    }
    Ok(bytes)
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(name);
    crate::publication::stage(&path, bytes)?.persist(path)?;
    Ok(())
}

#[test]
fn retain_bound_commands_hidden_rows_and_extensions_without_indexing_them() -> io::Result<()> {
    let secret = key(4);
    let roster = founder(&secret);
    let genesis = roster.pin().genesis;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.append(&[255])?;
    let archive = Archive::fresh()?;
    let device = Archive::command_history(&secret);
    let mut rows = (0..1000)
        .map(|n| entry(&format!("/me {n}"), ""))
        .collect::<Vec<_>>();
    let mut hidden = entry("/msg Sam missing target", "@wrong");
    hidden.remove("target");
    rows.insert(1, hidden.clone());
    let mut extension = entry("/query Zoë", "@first");
    extension.insert("next".into(), vec![1, 2, 3]);
    let global = Map::from([("future".into(), vec![255, 4])]);
    let frames = [
        encoded(&global, &rows),
        encoded(
            &Map::new(),
            &[extension.clone(), entry("/query Zoë", "@second")],
        ),
    ];
    let encrypted = chain(&device, genesis, &frames)?;
    write(src.path(), FILE, &encrypted)?;
    let (_tmp, mut db) = floor::candidate(&log, &roster, &archive)?;
    let audit = |db: &Candidate| db.audit_commands(&log, &roster, &archive, &secret);
    assert!(audit(&db).is_err());
    assert!(db.stage_commands(&log, &roster, &archive, &key(5)).is_err());
    db.stage_commands(&log, &roster, &archive, &secret)?;
    audit(&db)?;
    let stored = |ordinal| {
        db.db
            .query_row(
                "SELECT fields FROM command WHERE ordinal=?",
                [ordinal],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .unwrap()
    };
    assert_eq!(stored(0), postcard::to_stdvec(&hidden).unwrap());
    assert_eq!(stored(1), postcard::to_stdvec(&entry("/me 2", "")).unwrap());
    assert_eq!(stored(999), postcard::to_stdvec(&extension).unwrap());
    assert_eq!(
        stored(1000),
        postcard::to_stdvec(&entry("/query Zoë", "@second")).unwrap()
    );
    let counts: (i64, i64, i64) = db
        .db
        .query_row(
            "SELECT count(*),sum(visible),(SELECT count(*) FROM search_doc) FROM command",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(counts, (1001, 1000, 0));
    for drift in [
        "UPDATE command SET visible=1 WHERE ordinal=0",
        "DELETE FROM command WHERE ordinal=0",
        "UPDATE command SET fields=(SELECT fields FROM command WHERE ordinal=1000) WHERE ordinal=999",
        "INSERT INTO command SELECT 1001,visible,fields FROM command WHERE ordinal=0",
        "UPDATE command_head SET extensions=x'00'",
        "DELETE FROM command_head",
    ] {
        assert_eq!(db.db.execute(drift, []).unwrap(), 1);
        assert!(audit(&db).is_err(), "{drift}");
        db.stage_commands(&log, &roster, &archive, &secret)?;
    }
    audit(&db)?;
    assert!(fs::read(src.path().join(FILE))? == encrypted);
    // A valid re-seal, even of identical history, changes the selected source.
    write(src.path(), FILE, &chain(&device, genesis, &frames)?)?;
    assert!(audit(&db).is_err());
    assert!(db.stage_commands(&log, &roster, &archive, &secret).is_err());
    Ok(())
}

#[test]
fn refuse_torn_damaged_unsupported_or_unpublished_input_without_repair() -> io::Result<()> {
    let secret = key(4);
    let roster = founder(&secret);
    let genesis = roster.pin().genesis;
    let device = Archive::command_history(&secret);
    let archive = Archive::fresh()?;
    let base = encoded(&Map::new(), &[entry("/help", "")]);
    let mut torn = chain(&device, genesis, &[base.clone(), base.clone()])?;
    torn.pop();
    let critical = encoded(&Map::from([("requires".into(), vec![1])]), &[]);
    for (name, bytes, unsupported) in [
        (FILE, torn, false),
        (FILE, vec![4, 5, 6], false),
        (FILE, device.seal_direct(genesis, &critical)?, true),
        (FILE, device.seal_direct([1; 32], &base)?, false),
        (STAGING, device.seal_direct(genesis, &base)?, false),
    ] {
        let src = private_dir()?;
        let dir = src.path();
        let mut log = Log::open(dir, local(), roster.controls())?;
        log.append(&[255])?;
        write(dir, "network.commands.unreadable", b"preserved quarantine")?;
        write(dir, name, &bytes)?;
        let snapshot = || -> io::Result<BTreeMap<_, _>> {
            fs::read_dir(dir)?
                .map(|item| {
                    let file = item?;
                    Ok((file.file_name(), fs::read(file.path())?))
                })
                .collect()
        };
        let before = snapshot()?;
        let result = floor::candidate(&log, &roster, &archive)
            .and_then(|(_tmp, mut db)| db.stage_commands(&log, &roster, &archive, &secret));
        let kind = if unsupported {
            io::ErrorKind::Unsupported
        } else {
            io::ErrorKind::InvalidData
        };
        assert_eq!(result.unwrap_err().kind(), kind);
        assert!(snapshot()? == before);
    }
    Ok(())
}

#[test]
fn changed_or_aliased_recall_cannot_complete_an_import() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, roster) = setup(&secret)?;
    let src = private_dir()?;
    let dir = src.path();
    let mut log = Log::open(dir, local(), roster.controls())?;
    log.append(&[255])?;
    let archive = Archive::fresh()?;
    let seal = || {
        Archive::command_history(&secret).seal_direct(
            roster.pin().genesis,
            &encoded(&Map::new(), &[entry("/help", "")]),
        )
    };
    let path = dir.join(FILE);
    let original = seal()?;
    write(dir, FILE, &original)?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_general(&log, &roster, &archive)?;
    let alias = dir.join("alias");
    fs::hard_link(&path, &alias)?;
    assert!(db.audit_general(&log, &roster, &archive).is_err());
    fs::remove_file(&path)?;
    symlink(&alias, &path)?;
    assert!(db.audit_general(&log, &roster, &archive).is_err());
    fs::remove_file(&path)?;
    fs::rename(alias, &path)?;
    let staging = dir.join(STAGING);
    symlink("missing", &staging)?;
    assert!(db.audit_general(&log, &roster, &archive).is_err());
    assert!(staging.is_symlink());
    fs::remove_file(staging)?;
    db.audit_general(&log, &roster, &archive)?;
    for change in [Boundary::Reserved, Boundary::Committed] {
        let mut changed = false;
        let result = db.copy_commands(&log, &roster, &archive, &secret, |step| {
            if step == change && !changed {
                write(dir, FILE, &seal()?)?;
                changed = true;
            }
            Ok(())
        });
        assert!(changed);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        drop(db);
        db = reopen(tmp.path(), &scope, id)?;
        assert!(db.audit_commands(&log, &roster, &archive, &secret).is_err());
        write(dir, FILE, &original)?;
        db.audit_general(&log, &roster, &archive)?;
        assert_eq!(
            db.audit_commands(&log, &roster, &archive, &secret).is_ok(),
            change == Boundary::Committed
        );
    }
    Ok(())
}

#[test]
fn absence_and_a_legacy_list_are_distinct_atomic_imports() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, roster) = setup(&secret)?;
    let genesis = roster.pin().genesis;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.append(&[255])?;
    let archive = Archive::fresh()?;
    let (_empty, mut empty) = floor::candidate(&log, &roster, &archive)?;
    empty.stage_commands(&log, &roster, &archive, &secret)?;
    empty.audit_commands(&log, &roster, &archive, &secret)?;
    let original = vec![("/msg Zoë synthetic", Some("@account")), ("/help", None)];
    let bytes = Archive::command_history(&secret)
        .seal_direct(genesis, &postcard::to_stdvec(&original).unwrap())?;
    write(src.path(), FILE, &bytes)?;
    assert!(
        empty
            .audit_commands(&log, &roster, &archive, &secret)
            .is_err()
    );
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_general(&log, &roster, &archive)?;
    for stop in [Boundary::Applied, Boundary::Committed] {
        let result = db.copy_commands(&log, &roster, &archive, &secret, |at| {
            if at == stop {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok(())
            }
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(db.audit_commands(&log, &roster, &archive, &secret).is_err());
        drop(db);
        db = reopen(tmp.path(), &scope, id)?;
        assert_eq!(
            db.audit_commands(&log, &roster, &archive, &secret).is_ok(),
            stop == Boundary::Committed
        );
    }
    assert_eq!(
        db.db
            .query_row("SELECT count(*) FROM command WHERE visible=1", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert!(fs::read(src.path().join(FILE))? == bytes);
    Ok(())
}
