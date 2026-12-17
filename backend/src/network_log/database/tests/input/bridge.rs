use super::*;
use crate::network_discord::fixture::{
    Page, alternatives, carrier, deleted, message, observations, pack, page, roster,
};

mod window;

fn endpoint() -> Id {
    key(3).verifying_key().to_bytes()
}

#[test]
fn charge_whole_pages_even_on_retry_or_failed_scope_and_resume_at_the_boundary() -> io::Result<()> {
    let roster = roster();
    let secret = key(4);
    let scope = Scope::member(&roster, endpoint(), &secret)?;
    let archive = Archive::fresh()?;
    let mut room = General::open(&roster).unwrap();
    let rows = (1..=64).map(deleted).collect::<Vec<_>>();
    let (_, signed) = page(&roster, 10, &rows);
    let (wrong, _) = page(&roster, 11, &[message(1)]);
    let payload = pack((wrong, signed));
    let post = carrier(&room, &roster, 4, 1, payload.clone());
    let packet = save(&mut room, &roster, &archive, &post)?;
    let malformed = carrier(&room, &roster, 4, 2, vec![1]);
    let last = save(&mut room, &roster, &archive, &malformed)?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), endpoint(), roster.controls())?;
    // 63 copies plus one opaque record leave 63 units. The next page
    // cannot be split. A malformed claim then costs exactly one unit.
    let mut packets = vec![packet.as_slice(); 63];
    packets.extend([&[255][..], &packet, &last]);
    log.append_batch(&packets)?;
    let tmp = private_dir()?;
    let id = create(tmp.path(), &scope)?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_controls(&roster)?;
    let stop = db.copy_general(&log, &roster, &archive, |at| {
        if at == Boundary::Committed {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    });
    assert_eq!(stop.unwrap_err().kind(), io::ErrorKind::Interrupted);
    drop(db);
    let mut db = reopen(tmp.path(), &scope, id)?;
    assert_eq!(Head::read(&db.db)?.unwrap().next, 64);
    assert!(db.audit_general(&log, &roster, &archive).is_err());
    db.stage_general(&log, &roster, &archive)?;
    let counts: (i64, i64, i64) = db
        .db
        .query_row(
            "SELECT count(*),sum(units),sum(digest=?) FROM general_carrier",
            [blake3::hash(&payload).as_bytes()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(counts, (65, 4097, 64));
    db.db
        .execute_batch("CREATE TEMP TABLE original AS SELECT * FROM general_carrier")
        .unwrap();
    for drift in [
        "DELETE FROM general_carrier WHERE ordinal=64",
        "UPDATE general_carrier SET units=1 WHERE ordinal=1",
        "UPDATE general_carrier SET digest=zeroblob(32) WHERE ordinal=65",
        "UPDATE general_carrier SET event=(SELECT event FROM general_carrier WHERE ordinal=65) WHERE ordinal=0",
        "INSERT INTO general_carrier SELECT 63,event,digest,units FROM general_carrier WHERE ordinal=1",
    ] {
        db.db.execute_batch(drift).unwrap();
        assert_eq!(
            db.audit_general(&log, &roster, &archive)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData,
            "{drift}"
        );
        db.db
            .execute_batch(
                "DELETE FROM general_carrier; INSERT INTO general_carrier SELECT * FROM original",
            )
            .unwrap();
    }
    db.stage_general_positions(&log, &roster, &archive)?;
    let rejected: (i64, i64, i64) = db.db.query_row(
        "SELECT count(*), count(guild), (SELECT count(*) FROM bridge_revision) FROM bridge_page",
        [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))
    ).unwrap();
    assert_eq!(rejected, (2, 0, 0));
    db.audit_general_positions(&log, &roster, &archive)
}

fn journal(src: &Path, roster: &Roster, archive: &Archive, wires: &[Vec<u8>]) -> io::Result<Log> {
    let mut room = General::open(roster).unwrap();
    let mut log = Log::open(src, endpoint(), roster.controls())?;
    let packets = wires
        .iter()
        .map(|wire| save(&mut room, roster, archive, wire))
        .collect::<io::Result<Vec<_>>>()?;
    log.replace(packets.iter())?;
    Ok(log)
}

#[test]
fn a_late_parent_withdraws_a_carrier_but_a_rejected_page_keeps_its_place() -> io::Result<()> {
    use lalia_core::discord;
    use serde_json::json;
    let roster = roster();
    let secret = key(4);
    let scope = Scope::member(&roster, endpoint(), &secret)?;
    let archive = Archive::fresh()?;
    let mut wires = alternatives(&roster);
    let room = General::open(&roster).unwrap();
    let mut high = message(u64::MAX);
    high["channel_id"] = json!("9");
    let (grant, signed) = page(&roster, 10, &[high]);
    let title = discord::sign_title(
        &key(10),
        roster.pin().genesis,
        &json!({
            "guild_id":"7", "channel_id":"9", "observed_ms":5, "channel_name":"synthetic"
        }),
    )
    .unwrap();
    wires.push(carrier(&room, &roster, 4, 5, pack((grant.clone(), title))));
    wires.push(carrier(&room, &roster, 4, 6, pack((grant, signed))));
    let src = private_dir()?;
    let log = journal(src.path(), &roster, &archive, &wires)?;
    let tmp = private_dir()?;
    let id = create(tmp.path(), &scope)?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_controls(&roster)?;
    db.stage_general(&log, &roster, &archive)?;
    db.stage_general_positions(&log, &roster, &archive)?;
    db.close()?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    let audit = |db: &Candidate| db.audit_general_positions(&log, &roster, &archive);
    audit(&db)?;
    let pages = db.db.prepare(
        "SELECT p.first,p.channel,r.message FROM bridge_page p LEFT JOIN bridge_revision r USING(first)
         ORDER BY p.first,r.row_number"
    ).unwrap().query_map([], |r| Ok((
        r.get::<_,i64>(0)?,
        r.get::<_,Option<[u8;8]>>(1)?.map(u64::from_be_bytes),
        r.get::<_,Option<[u8;8]>>(2)?.map(u64::from_be_bytes),
    ))).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
    // 0 was disproved by 1, 5 repeats 2. Retain both observations of
    // snowflake 1, including the deletion, but no row for a title.
    assert_eq!(
        pages,
        [
            (1, Some(8), Some(1)),
            (2, Some(8), Some(2)),
            (3, None, None),
            (4, Some(8), Some(1)),
            (6, Some(9), None),
            (7, Some(9), Some(u64::MAX))
        ]
    );
    for drift in [
        "DELETE FROM bridge_page WHERE first=3",
        "INSERT INTO bridge_page VALUES(0,NULL,NULL)",
        "INSERT INTO bridge_page SELECT 5,guild,channel FROM bridge_page WHERE first=2",
        "UPDATE bridge_page SET guild=NULL,channel=NULL WHERE first=6",
        "DELETE FROM bridge_revision WHERE first=4",
        "UPDATE bridge_revision SET row_number=1 WHERE first=1",
        "UPDATE bridge_revision SET channel=x'0000000000000008' WHERE first=7",
        "UPDATE bridge_revision SET message=x'0000000000000001' WHERE first=2",
        "INSERT INTO bridge_revision SELECT 3,row_number,guild,channel,message FROM bridge_revision WHERE first=1",
    ] {
        assert_eq!(db.db.execute(drift, []).unwrap(), 1);
        assert_eq!(
            audit(&db).unwrap_err().kind(),
            io::ErrorKind::InvalidData,
            "{drift}"
        );
        db.stage_general_positions(&log, &roster, &archive)?;
    }
    audit(&db)
}

#[hegel::test(test_cases = 20)]
fn carrier_and_revision_selection_is_atomic_across_reordered_retries(tc: TestCase) {
    let roster = roster();
    let secret = key(4);
    let scope = Scope::member(&roster, endpoint(), &secret).unwrap();
    let archive = Archive::fresh().unwrap();
    let mut wires = alternatives(&roster);
    wires.sort_by_cached_key(|_| tc.draw(gs::integers::<u8>()));
    let src = private_dir().unwrap();
    let log = journal(src.path(), &roster, &archive, &wires).unwrap();
    let tmp = private_dir().unwrap();
    let id = create(tmp.path(), &scope).unwrap();
    let mut db = reopen(tmp.path(), &scope, id).unwrap();
    db.stage_controls(&roster).unwrap();
    db.stage_general(&log, &roster, &archive).unwrap();
    let stop = tc.draw(gs::integers::<usize>().max_value(STEPS.len() - 1));
    let mut step = 0;
    let result = db.resolve_positions(&log, &roster, &archive, |at| {
        assert_eq!(STEPS[step], at);
        if step == stop {
            return Err(io::ErrorKind::Interrupted.into());
        }
        step += 1;
        Ok(())
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    drop(db);
    let mut db = reopen(tmp.path(), &scope, id).unwrap();
    let committed = STEPS[..=stop].contains(&Boundary::Committed);
    let counts: (i64, i64) = db
        .db
        .query_row(
            "SELECT (SELECT count(*) FROM bridge_page),count(*) FROM bridge_revision",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, if committed { (4, 3) } else { (0, 0) });
    assert_eq!(
        db.audit_general_positions(&log, &roster, &archive).is_ok(),
        committed
    );
    db.stage_general_positions(&log, &roster, &archive).unwrap();
    db.audit_general_positions(&log, &roster, &archive).unwrap();
}

fn winners(
    order: &[usize],
    check: impl FnOnce(&mut Candidate, &Log, &Roster, &Archive) -> io::Result<()>,
) -> io::Result<()> {
    let roster = roster();
    let pages = observations(&roster);
    audited(&roster, order.iter().map(|&i| pages[i].clone()), check)
}

fn audited(
    roster: &Roster,
    pages: impl IntoIterator<Item = Page>,
    check: impl FnOnce(&mut Candidate, &Log, &Roster, &Archive) -> io::Result<()>,
) -> io::Result<()> {
    let room = General::open(roster).unwrap();
    let wires = (1u64..)
        .zip(pages)
        .map(|(n, page)| carrier(&room, roster, 4, n, pack(page)))
        .collect::<Vec<_>>();
    let secret = key(4);
    let scope = Scope::member(roster, endpoint(), &secret)?;
    let src = private_dir()?;
    let archive = Archive::fresh()?;
    let log = journal(src.path(), roster, &archive, &wires)?;
    let tmp = private_dir()?;
    let id = create(tmp.path(), &scope)?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_controls(roster)?;
    db.stage_general(&log, roster, &archive)?;
    db.stage_general_positions(&log, roster, &archive)?;
    db.close()?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.audit_general_positions(&log, roster, &archive)?;
    check(&mut db, &log, roster, &archive)
}

#[hegel::test(test_cases = 24)]
fn edits_deletes_and_title_ties_match_eager_replay_in_every_arrival_order(tc: TestCase) {
    let order = tc.draw(gs::permutations(&[0usize, 1, 2, 3, 4, 5, 6, 7, 8]));
    winners(&order, |db, _, _, _| {
        let at = |i| i64::try_from(order.iter().position(|&n| n == i).unwrap()).unwrap();
        let select = "SELECT message,channel,first,row_number,identity_disputed,text_disputed
                      FROM bridge_winner ORDER BY message,guild,channel";
        let rows = db
            .db
            .prepare(select)
            .unwrap()
            .query_map([], |r| {
                Ok((
                    u64::from_be_bytes(r.get(0)?),
                    u64::from_be_bytes(r.get(1)?),
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, bool>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                (9, 8, Some(at(2)), Some(0), true, true),
                (9, 11, Some(at(4)), Some(0), false, false),
                (10, 8, None, None, false, false),
                (12, 8, Some(at(0).min(at(8))), Some(2), false, false),
            ]
        );
        let source: (i64, String) = db
            .db
            .query_row(
                "SELECT positions,title FROM bridge_source WHERE channel=?",
                [8u64.to_be_bytes()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(source, (3, "music".into()));
        Ok(())
    })
    .unwrap();
}

#[test]
fn even_an_equivalent_later_locator_cannot_replace_the_first_winner() -> io::Result<()> {
    winners(&[0, 1, 2, 3, 4, 5, 6, 7, 8], |db, log, roster, archive| {
        db.rebuild_general_search(log, roster, archive)?;
        assert!(
            db.fixture_matches(log, roster, archive, GENERAL_CHAT, "discordMirror")?
                .is_empty()
        );
        for drift in [
            "UPDATE bridge_winner SET first=8 WHERE first=0",
            "UPDATE bridge_winner SET first=0,row_number=1 WHERE first IS NULL",
            "UPDATE bridge_winner SET first=1 WHERE first=2",
            "UPDATE bridge_winner SET identity_disputed=0 WHERE identity_disputed=1",
            "UPDATE bridge_winner SET text_disputed=0 WHERE text_disputed=1",
            "UPDATE bridge_winner SET origin=x'80' WHERE first IS NULL",
            "UPDATE bridge_source SET title='lobby' WHERE title IS NOT NULL",
            "UPDATE bridge_source SET positions=2 WHERE positions=3",
            "DELETE FROM bridge_winner WHERE first IS NULL",
        ] {
            assert_eq!(db.db.execute(drift, []).unwrap(), 1, "{drift}");
            assert_eq!(
                db.audit_general_positions(log, roster, archive)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData,
                "{drift}"
            );
            db.stage_general_positions(log, roster, archive)?;
        }
        db.audit_general_positions(log, roster, archive)
    })
}
