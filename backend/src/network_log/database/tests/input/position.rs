use super::*;
use crate::network_log::general_fixture as fixture;

#[test]
fn resolution_detects_slot_cause_and_fork_drift_after_packet_comparison() -> io::Result<()> {
    use crate::network_log::database::input::position;
    use lalia_core::history::{Projection, SlotState};

    let roster = fixture::roster();
    let posts = fixture::branch(&roster);
    compare(&roster, &posts, |db, log, archive| {
        db.stage_general_positions(log, &roster, archive)?;
        let mut room = General::open(&roster).unwrap();
        for post in &posts {
            room.restore(post, 11).unwrap().install();
        }
        let oracle = room.audit_positions(&roster).unwrap();
        let tx = db.db.unchecked_transaction().unwrap();
        let audit =
            |projection: &Projection| position::audit(&tx, &room, &roster, archive, projection);
        let expected = audit(&oracle)?;
        expected.compare_indexes(&tx)?;
        // The rejected grandchild is above every usable sibling. Removing
        // it from the local maximum changes no verified slot or fork.
        let change_high =
            |admitted| {
                assert_eq!(tx.execute(
                "UPDATE general_event SET admitted=? WHERE sequence=? AND cause IS NOT NULL",
                (admitted, 4u64.to_be_bytes()),
            ).unwrap(), 1);
            };
        change_high(false);
        assert!(expected.compare_indexes(&tx).is_err());
        change_high(true);
        expected.compare_indexes(&tx)?;
        for state in [SlotState::Event, SlotState::MissingBody] {
            let mut changed = oracle.clone();
            let slot = changed
                .slots
                .iter_mut()
                .find(|slot| slot.state == SlotState::Unsupported)
                .unwrap();
            slot.state = state;
            assert!(audit(&changed).is_err());
        }
        let mut changed = oracle.clone();
        changed
            .causes
            .remove(changed.invalid.first().unwrap())
            .unwrap();
        assert!(audit(&changed).is_err());
        let mut changed = oracle.clone();
        changed.text_conflicts.pop_first().unwrap();
        assert!(audit(&changed).is_err());
        // Give the first post a spurious parent conflict with its successors.
        // All records and the depth order remain untouched. Exercise the
        // resolver directly, bypassing the earlier row-by-row comparison.
        tx.execute(
            "UPDATE general_event SET previous=NULL WHERE sequence=?",
            [2u64.to_be_bytes()],
        )
        .unwrap();
        // Only the window's conflict bit differs in the index comparison.
        assert!(expected.compare_indexes(&tx).is_err());
        assert!(audit(&oracle).is_err());
        Ok(())
    })
}

#[test]
fn authentic_older_indexes_cannot_hide_claims_or_verified_slots() -> io::Result<()> {
    for (index, query, count) in [
        (
            "general_referrer",
            "SELECT count(target) FROM general_claim @",
            1,
        ),
        (
            "verified_order",
            "SELECT count(event) FROM general_event @ WHERE slot IS NOT NULL",
            2,
        ),
    ] {
        older_index(index, query, count)?;
    }
    Ok(())
}

fn older_index(index: &str, query: &str, expected: i64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;

    let roster = fixture::roster();
    let author = key(41);
    let endpoint = key(21).verifying_key().to_bytes();
    let scope = Scope::member(&roster, endpoint, &author)?;
    let archive = Archive::fresh()?;
    let mut room = General::open(&roster).unwrap();
    let src = private_dir()?;
    let mut log = Log::open(src.path(), endpoint, roster.controls())?;
    for post in &fixture::branch(&roster)[..2] {
        log.append(&save(&mut room, &roster, &archive, post)?)?;
    }
    let tmp = private_dir()?;
    let id = create(tmp.path(), &scope)?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    let (page, size): (u32, String) = db
        .db
        .query_row(
            "SELECT rootpage,page_size FROM sqlite_schema,pragma_page_size WHERE name=?",
            [index],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let size = size.parse::<u32>().unwrap();
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(tmp.path().join(DATABASE))?;
    let offset = u64::from(page - 1) * u64::from(size);
    let mut empty = vec![0; usize::try_from(size).unwrap()];
    file.read_exact_at(&mut empty, offset)?;
    db.stage_controls(&roster)?;
    db.stage_general(&log, &roster, &archive)?;
    db.stage_general_positions(&log, &roster, &archive)?;
    db.close()?;
    file.write_all_at(&empty, offset)?;
    file.sync_all()?;
    let db = reopen(tmp.path(), &scope, id)?;
    let primary = if index == "verified_order" {
        "INDEXED BY general_order"
    } else {
        "NOT INDEXED"
    };
    for (hint, count) in [
        (primary, expected),
        (format!("INDEXED BY {index}").as_str(), 0),
    ] {
        let rows: i64 = db
            .db
            .query_row(&query.replace('@', hint), [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, count);
    }
    assert!(db.audit_general(&log, &roster, &archive).is_err());
    Ok(())
}

fn compare(
    roster: &Roster,
    posts: &[Vec<u8>],
    check: impl FnOnce(&mut Candidate, &Log, &Archive) -> io::Result<()>,
) -> io::Result<()> {
    let author = key(41);
    let endpoint = key(21).verifying_key().to_bytes();
    let scope = Scope::member(roster, endpoint, &author)?;
    let archive = Archive::fresh()?;
    let mut room = General::open(roster).unwrap();
    let src = private_dir()?;
    let mut log = Log::open(src.path(), endpoint, roster.controls())?;
    let records = posts
        .iter()
        .map(|wire| save(&mut room, roster, &archive, wire))
        .collect::<io::Result<Vec<_>>>()?;
    log.replace(records.iter())?;
    let tmp = private_dir()?;
    let id = create(tmp.path(), &scope)?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_controls(roster)?;
    db.stage_general(&log, roster, &archive)?;
    db.close()?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.audit_general(&log, roster, &archive)?;
    check(&mut db, &log, &archive)
}

#[test]
fn detached_tips_reach_only_their_own_first_gap() -> io::Result<()> {
    let left = fixture::roster();
    let right = fixture::founder()
        .invite(&key(41), fixture::account(3))
        .unwrap()
        .invite(&key(43), fixture::account(2))
        .unwrap();
    let (a, one) = fixture::remove(&left, "one", 4);
    let (b, two) = fixture::remove(&right, "two", 3);
    let decision = |base: &Roster, cut: &Roster| {
        let mut added = cut.controls().iter().filter(|id| !base.has_control(id));
        let result = *added.next().unwrap();
        assert!(added.next().is_none());
        result
    };
    let first = decision(&left, &a);
    let second = decision(&right, &b);
    assert_ne!(first, second);
    let both = a.merge(b.directory()).unwrap();
    let room = General::open(&both).unwrap();
    let event = |wire: &[u8]| room.inspect(wire).unwrap().event;
    let device = left
        .active(&key(22).verifying_key().to_bytes())
        .unwrap()
        .device;
    // Neither tip is held. Only the left path can follow a packet from
    // sequence three. Sequence one is present but unreachable on both.
    let mut expected = [
        (device, 4, event(&one[3]), first),
        (device, 3, event(&one[2]), first),
        (device, 2, event(&one[1]), first),
        (device, 3, event(&two[2]), second),
        (device, 2, event(&two[1]), second),
    ];
    expected.sort_unstable();
    let posts = [one[0].clone(), two[0].clone(), one[2].clone()];
    compare(&both, &posts, |db, log, archive| {
        db.stage_general_positions(log, &both, archive)?;
        let paths = {
            let mut read = db
                .db
                .prepare(
                    "SELECT device,sequence,event,decision FROM general_run
                 ORDER BY device,sequence,event,decision",
                )
                .unwrap();
            read.query_map([], |r| {
                Ok((
                    r.get::<_, Id>(0)?,
                    u64::from_be_bytes(r.get(1)?),
                    r.get::<_, Id>(2)?,
                    r.get::<_, Id>(3)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
        };
        assert_eq!(paths, expected);
        let gap = event(&one[1]);
        assert_eq!(
            db.db
                .execute("DELETE FROM general_run WHERE event=?", [gap])
                .unwrap(),
            1
        );
        assert!(db.audit_general_positions(log, &both, archive).is_err());
        db.stage_general_positions(log, &both, archive)?;
        assert_eq!(db.db.execute(
            "UPDATE general_run SET decision=CASE decision WHEN ? THEN ? ELSE ? END WHERE sequence=?",
            (first, second, first, 2u64.to_be_bytes())
        ).unwrap(), 2);
        assert!(db.audit_general_positions(log, &both, archive).is_err());
        Ok(())
    })
}

#[test]
fn only_an_exact_witnessed_parent_can_reopen_a_removed_branch() -> io::Result<()> {
    for (cut, posts) in fixture::disputed_parents() {
        let tip = General::open(&cut)
            .unwrap()
            .inspect(&posts[2])
            .unwrap()
            .event;
        for order in [[0, 1, 2], [2, 0, 1]] {
            compare(
                &cut,
                &order.map(|i| posts[i].clone()),
                |db, log, archive| {
                    db.stage_general_positions(log, &cut, archive)?;
                    db.audit_general_positions(log, &cut, archive)?;
                    let mut permitted = db
                        .db
                        .prepare("SELECT event FROM general_event WHERE admitted=1 OR service=1")
                        .unwrap();
                    let mut rows = permitted.query([]).unwrap();
                    assert_eq!(rows.next().unwrap().unwrap().get::<_, Id>(0).unwrap(), tip);
                    assert!(rows.next().unwrap().is_none());
                    Ok(())
                },
            )?;
        }
    }
    Ok(())
}

#[test]
fn a_late_contradiction_withdraws_an_entire_fork_and_drains_work() -> io::Result<()> {
    let roster = fixture::roster();
    let branch = fixture::branch(&roster);
    let mut room = General::open(&roster).unwrap();
    room.restore(&branch[2], 10).unwrap().install();
    let mut posts = vec![branch[2].clone()];
    for n in 0..257 {
        posts.push(fixture::post(&room, &roster, 1, &format!("child-{n}")));
    }
    posts.push(branch[0].clone());
    for (prefix, count) in [(&posts[..258], 258), (&posts[..], 1)] {
        compare(&roster, prefix, |db, log, archive| {
            db.stage_general_positions(log, &roster, archive)?;
            db.audit_general_positions(log, &roster, archive)?;
            let visible: i64 = db
                .db
                .query_row(
                    "SELECT count(*) FROM general_event WHERE slot IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(visible, count);
            db.db
                .execute(
                    "INSERT INTO general_work SELECT depth,event FROM general_event LIMIT 1",
                    [],
                )
                .unwrap();
            assert!(db.audit_general_positions(log, &roster, archive).is_err());
            db.stage_general_positions(log, &roster, archive)?;
            db.audit_general_positions(log, &roster, archive)
        })?;
    }
    Ok(())
}

#[hegel::test(test_cases = 24)]
fn random_first_arrivals_and_retries_match_independent_prefix_replay(tc: TestCase) {
    let roster = fixture::roster();
    let mut posts = fixture::branch(&roster);
    posts.sort_by_cached_key(|_| tc.draw(gs::integers::<u8>()));
    posts.truncate(tc.draw(gs::integers::<usize>().min_value(1).max_value(posts.len())));
    posts.push(posts[0].clone());
    compare(&roster, &posts, |db, log, archive| {
        db.stage_general_positions(log, &roster, archive)?;
        db.audit_general_positions(log, &roster, archive)?;
        db.stage_general_positions(log, &roster, archive)?;
        db.audit_general_positions(log, &roster, archive)
    })
    .unwrap();
}

#[test]
fn verified_siblings_straddle_the_same_depth_window_boundary() -> io::Result<()> {
    let roster = fixture::roster();
    let room = General::open(&roster).unwrap();
    let mut posts: Vec<_> = (0..101)
        .map(|n| fixture::post(&room, &roster, 1, &format!("twin-{n}")))
        .collect();
    posts.extend(fixture::branch(&roster));
    compare(&roster, &posts, |db, log, archive| {
        let audit = |db: &Candidate| db.audit_general_positions(log, &roster, archive);
        assert!(audit(db).is_err());
        db.stage_general_positions(log, &roster, archive)?;
        audit(db)?;
        for drift in [
            "UPDATE general_event SET service=1-service",
            "UPDATE general_event SET cause=CASE cause WHEN 'delta' THEN 'predecessor' ELSE 'delta' END WHERE cause IS NOT NULL",
            "UPDATE general_event SET slot='event' WHERE slot='unsupported'",
            "UPDATE general_event SET slot=NULL,admitted=0 WHERE slot='event'",
            "INSERT INTO general_run VALUES(zeroblob(32),zeroblob(8),zeroblob(32),zeroblob(32))",
        ] {
            assert!(db.db.execute(drift, []).unwrap() > 0);
            assert!(audit(db).is_err(), "{drift}");
            db.stage_general_positions(log, &roster, archive)?;
        }
        audit(db)
    })
}

#[hegel::test(test_cases = 20)]
fn interrupted_resolution_selects_only_a_whole_projection(tc: TestCase) {
    let roster = fixture::roster();
    let mut posts = fixture::branch(&roster);
    posts.sort_by_cached_key(|_| tc.draw(gs::integers::<u8>()));
    let stop = tc.draw(gs::integers::<usize>().max_value(STEPS.len() - 1));
    let mut step = 0;
    let author = key(41);
    let endpoint = key(21).verifying_key().to_bytes();
    let scope = Scope::member(&roster, endpoint, &author).unwrap();
    let tmp = private_dir().unwrap();
    let id = create(tmp.path(), &scope).unwrap();
    let archive = Archive::fresh().unwrap();
    let src = private_dir().unwrap();
    let mut log = Log::open(src.path(), endpoint, roster.controls()).unwrap();
    let mut room = General::open(&roster).unwrap();
    for wire in posts {
        log.append(&save(&mut room, &roster, &archive, &wire).unwrap())
            .unwrap();
    }
    let mut db = reopen(tmp.path(), &scope, id).unwrap();
    db.stage_controls(&roster).unwrap();
    db.stage_general(&log, &roster, &archive).unwrap();
    let interrupted = db.resolve_positions(&log, &roster, &archive, |at| {
        assert_eq!(STEPS[step], at);
        if step == stop {
            return Err(io::ErrorKind::Interrupted.into());
        }
        step += 1;
        Ok(())
    });
    assert_eq!(interrupted.unwrap_err().kind(), io::ErrorKind::Interrupted);
    drop(db);
    let db = reopen(tmp.path(), &scope, id).unwrap();
    db.audit_general(&log, &roster, &archive).unwrap();
    assert_eq!(
        db.audit_general_positions(&log, &roster, &archive).is_ok(),
        STEPS[..=stop].contains(&Boundary::Committed)
    );
}

#[test]
fn duplicate_targets_remain_distinct_and_every_edge_is_audited() -> io::Result<()> {
    let roster = fixture::roster();
    let branch = fixture::branch(&roster);
    // The same ID is cited by two different devices' signed head
    // claims. The repeated frame must not append another pair.
    let posts = [branch[6].clone(), branch[6].clone(), branch[0].clone()];
    for drift in [
        "DELETE FROM general_claim WHERE ordinal=1",
        "UPDATE general_claim SET target=zeroblob(32) WHERE ordinal=0",
        "UPDATE general_claim SET ordinal=2 WHERE ordinal=1",
        "INSERT INTO general_claim SELECT source,2,target FROM general_claim WHERE ordinal=1",
        "UPDATE general_event SET previous=NULL",
        "UPDATE general_event SET depth=zeroblob(8)",
        "UPDATE general_event SET record=(SELECT record FROM general_event ORDER BY first LIMIT 1)",
    ] {
        compare(&roster, &posts, |db, log, archive| {
            let targets: (i64, i64) = db
                .db
                .query_row(
                    "SELECT count(*),count(DISTINCT target) FROM general_claim",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(targets, (2, 1));
            db.db.execute_batch(drift).unwrap();
            assert!(db.audit_general(log, &roster, archive).is_err(), "{drift}");
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn exact_decisions_survive_concurrent_removals_gaps_and_late_links() -> io::Result<()> {
    // Sign the same two cuts and seal the same packets just once. Only
    // arrival order and the gap vary. Each prefix gets an independent
    // journal and a private copy of the closed, controls-only database.
    let left = fixture::roster();
    let right = fixture::founder()
        .invite(&key(41), fixture::account(3))
        .unwrap()
        .invite(&key(43), fixture::account(2))
        .unwrap();
    let (a, mut posts) = fixture::remove(&left, "left", 5);
    let (b, other) = fixture::remove(&right, "right", 3);
    let (_, unseen) = fixture::remove(&left, "unseen", 2);
    let both = a.merge(b.directory()).unwrap();
    posts.extend(other);
    posts.extend(unseen);
    posts.push(posts[2].clone());
    let author = key(41);
    let endpoint = key(21).verifying_key().to_bytes();
    let scope = Scope::member(&both, endpoint, &author)?;
    let archive = Archive::fresh()?;
    let mut room = General::open(&both).unwrap();
    let records = posts
        .iter()
        .map(|wire| save(&mut room, &both, &archive, wire))
        .collect::<io::Result<Vec<_>>>()?;
    let base = private_dir()?;
    let id = create(base.path(), &scope)?;
    let mut db = reopen(base.path(), &scope, id)?;
    db.stage_controls(&both)?;
    db.close()?;
    let check = |prefix: &[usize]| -> io::Result<()> {
        let src = private_dir()?;
        let mut log = Log::open(src.path(), endpoint, both.controls())?;
        log.replace(prefix.iter().map(|&i| &records[i]))?;
        let tmp = private_dir()?;
        for name in [DATABASE, ENVELOPE, WITNESS] {
            fs::copy(base.path().join(name), tmp.path().join(name))?;
        }
        let mut db = reopen(tmp.path(), &scope, id)?;
        db.stage_general(&log, &both, &archive)?;
        db.close()?;
        let mut db = reopen(tmp.path(), &scope, id)?;
        assert!(db.audit_general(&log, &a, &archive).is_err());
        // Resolution begins with full, independent input replay.
        db.stage_general_positions(&log, &both, &archive)?;
        db.audit_general_positions(&log, &both, &archive)?;
        assert!(db.db.execute("DELETE FROM general_run", []).unwrap() > 0);
        assert!(db.audit_general_positions(&log, &both, &archive).is_err());
        Ok(())
    };
    let indices = (0..records.len()).collect::<Vec<_>>();
    hegel::Hegel::new(|tc| {
        let order = tc.draw(gs::permutations(&indices));
        let cut = tc.draw(gs::integers::<usize>().max_value(order.len() - 1));
        check(&order[..cut]).unwrap();
        check(&order).unwrap();
    })
    .settings(hegel::Settings::new().test_cases(20))
    .run();
    Ok(())
}
