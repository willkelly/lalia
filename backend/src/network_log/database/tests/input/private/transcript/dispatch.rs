use super::*;
use crate::courier::TTL_MS;
use DispatchFact as F;

const FIRST: Id = [21; 32];
const OTHER: Id = [22; 32];
const TERM: Id = [23; 32];
const EXPIRY: u64 = 90 + TTL_MS;

fn page(event: Id, courier: Id, body: &[u8], tickets: &[u8], more: bool) -> Value {
    let wraps = tickets
        .iter()
        .map(|&n| {
            json!({
                "reader":vec![n;32], "ticket":vec![n+1;32], "data":hex::encode([n]),
            })
        })
        .collect::<Vec<_>>();
    json!({"dispatch":{
        "event":event,"courier":courier,"expires":EXPIRY,"holder_term":TERM,
        "body":hex::encode(body),"wraps":wraps,"more":more,
    }})
}

fn result(position: usize, ticket: u8, outcome: &str) -> Value {
    let ticket = [ticket; 32];
    json!({"deposit":{"peer":FIRST,"position":position,"ticket":ticket,"outcome":outcome}})
}

fn pending(roster: &Roster, secret: &SigningKey) -> (Replay, Vec<Value>) {
    let mut replay = Replay::new(roster, secret);
    let event = replay.post.event;
    replay.outbox = Outbox::default();
    replay.outbox.append(event, replay.post.recipient);
    replay.outbox.committed(&event, [1; 32], false).unwrap();
    let mut records = replay.records();
    // Local, mirror receipt, retry. No recipient acknowledgment.
    records.drain(3..5);
    records.push(json!({"couriers":{"op":"use_couriers","enabled":true,"disclosed":true}}));
    replay.disclosed = true;
    (replay, records)
}

fn check(roster: &Roster, replay: &mut Replay, records: &[Value]) -> io::Result<()> {
    let secret = key(4);
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    replay.write(&mut log, &secret, roster.pin().genesis, records.to_vec())?;
    let archive = Archive::fresh()?;
    let (_tmp, mut db) = floor::candidate(&log, roster, &archive)?;
    db.stage_private_frames(&log, roster, &archive, &secret, replay.originals())?;
    db.stage_direct(&log, roster, &archive, &secret, replay)?;
    db.audit_direct(&log, roster, &archive, &secret, replay)
}

fn choice(event: Id, courier: Id, positions: std::ops::Range<usize>, declined: bool) -> F {
    F::Choice {
        event,
        courier,
        term: Some(TERM),
        positions,
        declined,
        stored: false,
        withdrawn: false,
    }
}

fn job(event: Id, courier: Id, position: usize, body: u8, reader: u8) -> F {
    F::Job {
        event,
        courier,
        position,
        expires: EXPIRY,
        body: *blake3::hash(&[body]).as_bytes(),
        reader: [reader; 32],
        ticket: [reader + 1; 32],
        data: *blake3::hash(&[reader]).as_bytes(),
    }
}

#[test]
fn declines_free_capacity_but_never_refund_lifetime_exposures() -> io::Result<()> {
    let secret = key(4);
    let roster = invite(&founder(&secret), 10);
    let (mut replay, mut records) = pending(&roster, &secret);
    let event = replay.post.event;
    records.extend([
        page(event, FIRST, &[1], &[3, 5], false),
        page(event, OTHER, &[2], &[7], false),
        result(0, 4, "declined"),
    ]);
    replay.dispatch = vec![
        F::Deadline(EXPIRY, event),
        F::Waiting(EXPIRY, event),
        choice(event, FIRST, 0..2, true),
        choice(event, OTHER, 0..1, false),
        F::Next(FIRST, 2),
        F::Next(OTHER, 1),
        job(event, OTHER, 0, 2, 7),
    ];
    check(&roster, &mut replay, &records)?;
    let third = [24; 32];
    let fourth = [25; 32];
    for (peer, n) in [(third, 9), (fourth, 11)] {
        let mut decline = result(0, n + 1, "declined");
        decline["deposit"]["peer"] = json!(peer);
        records.extend([page(event, peer, &[n], &[n], false), decline]);
    }
    // Only one slot is occupied, but all four choices are spent.
    replay.dispatch = vec![
        F::Deadline(EXPIRY, event),
        choice(event, FIRST, 0..2, true),
        choice(event, OTHER, 0..1, false),
        choice(event, third, 0..1, true),
        choice(event, fourth, 0..1, true),
        F::Next(FIRST, 2),
        F::Next(OTHER, 1),
        F::Next(third, 1),
        F::Next(fourth, 1),
        job(event, OTHER, 0, 2, 7),
    ];
    check(&roster, &mut replay, &records)
}

#[test]
fn replacement_supersedes_partial_and_only_the_recipient_settles() -> io::Result<()> {
    let secret = key(4);
    let roster = invite(&founder(&secret), 10);
    let (mut replay, mut records) = pending(&roster, &secret);
    let event = replay.post.event;
    let mirror = records.remove(1);
    records.extend([
        page(event, OTHER, &[1], &[3], true),
        page(event, FIRST, &[2], &[5], false),
        mirror,
    ]);
    replay.dispatch = vec![
        F::Deadline(EXPIRY, event),
        F::Waiting(EXPIRY, event),
        choice(event, FIRST, 0..1, false),
        F::Next(FIRST, 1),
        job(event, FIRST, 0, 2, 5),
    ];
    check(&roster, &mut replay, &records)?;
    records.push(replay.records()[3].clone());
    assert_eq!(replay.outbox.committed(&event, [2; 32], true), Some(true));
    replay.dispatch = vec![F::Next(FIRST, 1)];
    check(&roster, &mut replay, &records)
}

#[test]
fn refusals_leave_holes_across_two_plans_on_one_courier() -> io::Result<()> {
    let secret = key(4);
    let roster = invite(&founder(&secret), 10);
    let (mut replay, mut records) = pending(&roster, &secret);
    let event = replay.post.event;
    let peer = replay.post.recipient;
    let wire = roster
        .sign_direct(&local(), &secret, peer, "second", "synthetic", 13)
        .unwrap();
    let post = roster
        .restore_local_direct(replay.post.revision, replay.post.device, &wire.into())
        .unwrap();
    let second = post.event;
    records.extend([
        page(event, FIRST, &[1], &[3, 5], false),
        result(1, 6, "refused"),
        json!({"text":{"origin":"local","received":90,"revision":post.revision,
              "device":post.device,"wire":hex::encode(&**post.local_wire().unwrap())}}),
        page(second, FIRST, &[2], &[7, 9], false),
        result(2, 8, "refused"),
    ]);
    replay.outbox.append(second, peer);
    replay.second = Some(post);
    let mut ordered = [event, second];
    ordered.sort();
    replay
        .dispatch
        .extend(ordered.map(|e| F::Deadline(EXPIRY, e)));
    replay
        .dispatch
        .extend(ordered.map(|e| F::Waiting(EXPIRY, e)));
    replay
        .dispatch
        .extend(ordered.map(|e| choice(e, FIRST, if e == event { 0..2 } else { 2..4 }, false)));
    replay.dispatch.extend([
        F::Next(FIRST, 4),
        job(event, FIRST, 0, 1, 3),
        job(second, FIRST, 3, 2, 9),
    ]);
    check(&roster, &mut replay, &records)
}

#[test]
fn a_withdrawn_copy_still_costs_a_slot_and_a_partial_tail_has_no_position() -> io::Result<()> {
    let secret = key(4);
    let roster = invite(&founder(&secret), 10);
    let (mut replay, mut records) = pending(&roster, &secret);
    let event = replay.post.event;
    records.extend([
        page(event, FIRST, &[1], &[3, 5], true),
        page(event, FIRST, &[], &[7], false),
        result(1, 6, "refused"),
        result(0, 4, "stored"),
        json!({"withdrawn":{"peer":FIRST}}),
        page(event, OTHER, &[2], &[9], true),
    ]);
    let digest = |n| *blake3::hash(&[n]).as_bytes();
    replay.dispatch = vec![
        F::Deadline(EXPIRY, event),
        F::Waiting(EXPIRY, event),
        F::Choice {
            event,
            courier: FIRST,
            term: Some(TERM),
            positions: 0..3,
            declined: false,
            stored: true,
            withdrawn: true,
        },
        F::Next(FIRST, 3),
        F::Job {
            courier: FIRST,
            position: 2,
            event,
            expires: EXPIRY,
            body: digest(1),
            reader: [7; 32],
            ticket: [8; 32],
            data: digest(7),
        },
        F::Partial {
            event,
            courier: OTHER,
            term: Some(TERM),
            expires: EXPIRY,
            body: digest(2),
        },
        F::Fragment {
            reader: [9; 32],
            ticket: [10; 32],
            data: digest(9),
        },
    ];
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    replay.write(&mut log, &secret, roster.pin().genesis, records)?;
    let archive = Archive::fresh()?;
    let (_stage, mut db) = floor::candidate(&log, &roster, &archive)?;
    db.stage_private_frames(&log, &roster, &archive, &secret, replay.originals())?;
    db.stage_direct(&log, &roster, &archive, &secret, &replay)?;
    for drift in [
        "UPDATE dispatch_deadline SET waiting=0",
        "UPDATE dispatch_deadline SET expires=zeroblob(8)",
        "UPDATE dispatch_queue SET next=2",
        "UPDATE dispatch_plan SET withdrawn=0 WHERE partial=0",
        "UPDATE dispatch_plan SET stored=0 WHERE partial=0",
        "UPDATE dispatch_plan SET stop=4 WHERE partial=0",
        "UPDATE dispatch_plan SET term=NULL WHERE partial=0",
        "UPDATE dispatch_plan SET digest=zeroblob(32) WHERE partial=1",
        "UPDATE dispatch_plan SET body=(SELECT min(ordinal) FROM private_frame) WHERE partial=0",
        "UPDATE dispatch_wrap SET position=1 WHERE partial=0",
        "UPDATE dispatch_wrap SET ordinal=(SELECT min(ordinal) FROM private_frame) WHERE partial=0",
        "UPDATE dispatch_wrap SET slot=1 WHERE partial=0",
        "UPDATE dispatch_wrap SET digest=zeroblob(32) WHERE partial=0",
        "DELETE FROM dispatch_wrap WHERE partial=1",
        "DELETE FROM dispatch_wrap WHERE partial=0",
    ] {
        assert_eq!(db.db.execute(drift, []).map_err(sql)?, 1);
        assert!(
            db.audit_direct(&log, &roster, &archive, &secret, &replay)
                .is_err(),
            "{drift}"
        );
        db.stage_direct(&log, &roster, &archive, &secret, &replay)?;
    }
    db.audit_direct(&log, &roster, &archive, &secret, &replay)?;
    db.stage_private_frames(&log, &roster, &archive, &secret, replay.originals())?;
    assert!(
        db.audit_direct(&log, &roster, &archive, &secret, &replay)
            .is_err()
    );
    Ok(())
}

#[test]
fn invalid_plans_and_results_fail_before_comparison_or_publication() -> io::Result<()> {
    let secret = key(4);
    let roster = invite(&founder(&secret), 10);
    let (mut replay, records) = pending(&roster, &secret);
    replay.expect_bad_dispatch = true;
    let event = replay.post.event;
    let start = page(event, FIRST, &[1], &[3], true);
    let tail = page(event, FIRST, &[], &[5], false);
    let complete = page(event, FIRST, &[1], &[3, 5], false);
    let mut wrong_term = tail.clone();
    wrong_term["dispatch"]["holder_term"] = Value::Null;
    let mut wrong_expiry = tail.clone();
    wrong_expiry["dispatch"]["expires"] = json!(EXPIRY + 1);
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let archive = Archive::fresh()?;
    for (label, suffix) in [
        ("missing first", vec![tail]),
        ("missing wraps", vec![page(event, FIRST, &[1], &[], false)]),
        ("oversize", vec![page(event, FIRST, &[1], &[3; 9], false)]),
        ("unrelated", vec![page(OTHER, FIRST, &[1], &[3], true)]),
        ("term", vec![start.clone(), wrong_term]),
        ("expiry", vec![start.clone(), wrong_expiry]),
        ("courier", vec![start, page(event, OTHER, &[], &[5], false)]),
        ("reused", vec![complete.clone(), complete.clone()]),
        (
            "third",
            vec![
                complete.clone(),
                page(event, OTHER, &[7], &[7], false),
                page(event, TERM, &[8], &[8], false),
            ],
        ),
        ("ticket", vec![complete.clone(), result(0, 6, "stored")]),
        (
            "hole",
            vec![
                complete.clone(),
                result(0, 4, "refused"),
                result(0, 4, "stored"),
            ],
        ),
        (
            "not first",
            vec![complete.clone(), result(1, 6, "declined")],
        ),
        (
            "stored",
            vec![
                complete.clone(),
                result(1, 6, "stored"),
                result(0, 4, "declined"),
            ],
        ),
    ] {
        let mut values = records.clone();
        values.extend(suffix);
        replay.write(&mut log, &secret, roster.pin().genesis, values)?;
        let (_stage, mut db) = floor::candidate(&log, &roster, &archive)?;
        db.stage_private_frames(&log, &roster, &archive, &secret, replay.originals())?;
        let before = db.ready()?;
        assert!(
            db.stage_direct(&log, &roster, &archive, &secret, &replay)
                .is_err(),
            "{label}"
        );
        assert_eq!(db.ready()?, before, "{label}");
    }
    Ok(())
}
