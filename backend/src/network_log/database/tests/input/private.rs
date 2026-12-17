use super::*;
use crate::network_seal::direct;

mod blocks;
mod courier;
mod transcript;

fn anchor(dir: &Path, key: &SigningKey, genesis: Id, tip: Id) -> io::Result<()> {
    let path = dir.join(direct::HEAD);
    let sealed = Archive::direct_head(key).seal_direct(genesis, &tip)?;
    crate::publication::stage(&path, &sealed)?.persist(path)?;
    Ok(())
}

#[test]
fn empty_replacement_requires_both_the_external_and_indexed_zero_tips() -> io::Result<()> {
    let secret = key(4);
    let roster = founder(&secret);
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.checkpoint()?;
    let archive = Archive::fresh()?;
    let stage = |db: &mut Candidate| db.stage_private_frames(&log, &roster, &archive, &secret, []);
    let audit = |db: &Candidate| db.audit_private_frames(&log, &roster, &archive, &secret, []);
    let (_tmp, mut absent) = floor::candidate(&log, &roster, &archive)?;
    assert!(stage(&mut absent).is_err());
    assert!(!src.path().join(direct::HEAD).exists());
    anchor(src.path(), &secret, roster.pin().genesis, [0; 32])?;
    assert!(stage(&mut absent).is_err());
    let (_tmp, mut db) = floor::candidate(&log, &roster, &archive)?;
    assert!(audit(&db).is_err());
    stage(&mut db)?;
    audit(&db)?;
    assert_eq!(
        db.db
            .execute("DELETE FROM private_head WHERE tip=zeroblob(32)", [])
            .unwrap(),
        1
    );
    assert!(audit(&db).is_err());
    Ok(())
}

#[test]
fn private_ordinal_gaps_and_predecessors_survive_restart_and_detect_drift() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, roster) = setup(&secret)?;
    let genesis = roster.pin().genesis;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let archive = Archive::fresh()?;
    let frames = Archive::direct(&secret);
    let mut tip = [0; 32];
    let mut packets = vec![];
    for data in [b"same".as_slice(), b"opaque", b"same"] {
        log.append(&[255, direct::PRIVATE])?;
        let sealed = frames.seal_local_frame(genesis, tip, data)?;
        tip = direct::next(tip, &sealed);
        let wire = [&[direct::PRIVATE], sealed.as_slice()].concat();
        log.append(&wire)?;
        packets.push(wire);
    }
    anchor(src.path(), &secret, genesis, tip)?;
    let originals = || packets.iter().map(Vec::as_slice);
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_general(&log, &roster, &archive)?;
    let audit =
        |db: &Candidate| db.audit_private_frames(&log, &roster, &archive, &secret, originals());
    for stop in [Boundary::Applied, Boundary::Committed] {
        let result = db.copy_private(&log, &roster, &archive, &secret, originals(), |at| {
            if at == stop {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok(())
            }
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(audit(&db).is_err());
        drop(db);
        db = reopen(tmp.path(), &scope, id)?;
        assert_eq!(audit(&db).is_ok(), stop == Boundary::Committed);
    }
    let stored: Vec<(i64, Id)> = db
        .db
        .prepare("SELECT ordinal,previous FROM private_frame ORDER BY ordinal")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let first = direct::next([0; 32], &packets[0][1..]);
    assert_eq!(
        stored,
        [
            (1, [0; 32]),
            (3, first),
            (5, direct::next(first, &packets[1][1..]))
        ]
    );
    assert!(
        db.audit_private_frames(&log, &roster, &archive, &secret, originals().rev())
            .is_err()
    );
    for drift in [
        "DELETE FROM private_frame WHERE ordinal=3",
        "UPDATE private_frame SET ordinal=0 WHERE ordinal=1;
         UPDATE private_frame SET ordinal=1 WHERE ordinal=3;
         UPDATE private_frame SET ordinal=3 WHERE ordinal=0",
        "INSERT INTO private_frame VALUES(4,randomblob(32))",
        "UPDATE private_head SET tip=zeroblob(32)",
    ] {
        db.db.execute_batch(drift).unwrap();
        assert!(audit(&db).is_err(), "{drift}");
        db.stage_private_frames(&log, &roster, &archive, &secret, originals())?;
        audit(&db)?;
    }
    Ok(())
}

#[test]
fn identical_ciphertext_cannot_follow_two_different_predecessors() -> io::Result<()> {
    let secret = key(4);
    let roster = founder(&secret);
    let genesis = roster.pin().genesis;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let archive = Archive::fresh()?;
    let sealed = Archive::direct(&secret).seal_local_frame(genesis, [0; 32], b"once")?;
    let packet = [&[direct::PRIVATE], sealed.as_slice()].concat();
    let originals = [packet.as_slice(); 2];
    log.replace(originals)?;
    // The external anchor matches both occurrences. Only checking the
    // AEAD with the second predecessor detects the invalid repetition.
    let tip = direct::next(direct::next([0; 32], &sealed), &sealed);
    anchor(src.path(), &secret, genesis, tip)?;
    let (_tmp, mut db) = floor::candidate(&log, &roster, &archive)?;
    assert!(
        db.stage_private_frames(&log, &roster, &archive, &secret, originals)
            .is_err()
    );
    assert_eq!(
        db.db
            .query_row("SELECT count(*) FROM private_frame", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    Ok(())
}
