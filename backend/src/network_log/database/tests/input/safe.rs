use super::*;
use crate::network_log::general_fixture::resign;
use crate::network_log::safe::{
    FORWARDED, HELD, POST, PRIVATE_WITNESS, STREAM, UNVERIFIED, WITHDRAWN,
};
use lalia_core::signed::Value::{Array, Bytes, Text, Unsigned};
use lalia_core::{SAFE_CHAT, history::channel::Channel, safe::Wire};

fn post(room: &Channel, roster: &Roster, name: &str) -> Wire {
    room.compose(
        &roster.active(&local()).unwrap(),
        &key(4),
        &Envelope {
            id: name.into(),
            chat: SAFE_CHAT.into(),
            text: name.into(),
            ts: Some(5),
            reply: None,
            extensions: Default::default(),
        },
    )
    .unwrap()
}

fn record(tag: u8, packet: &Wire) -> Vec<u8> {
    let mut bytes = vec![tag];
    if tag != PRIVATE_WITNESS {
        bytes.extend(10i64.to_be_bytes());
    }
    if tag == FORWARDED {
        bytes.extend([33; 32]);
    }
    bytes.extend(packet.bytes().unwrap());
    bytes
}

#[test]
fn only_an_exact_body_free_checkpoint_and_journaled_position_can_pass() -> io::Result<()> {
    let secret = key(4);
    let roster = founder(&secret);
    let archive = Archive::fresh()?;
    let mut room = Channel::from_roster(&roster).unwrap();
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.checkpoint()?;
    let path = src.path().join(STREAM);
    let verify = |log: &Log, room: &Channel| -> io::Result<bool> {
        let (_tmp, db) = floor::candidate(log, &roster, &archive)?;
        Ok(db.verify_safe_floor(log, &roster, &archive, room).is_ok())
    };
    assert!(!verify(&log, &room)?);
    let unused = secret.verifying_key().to_bytes();
    crate::publication::stage(&path, &unused)?.persist(&path)?;
    let (_tmp, db) = floor::candidate(&log, &roster, &archive)?;
    db.verify_safe_floor(&log, &roster, &archive, &room)?;
    let first = post(&room, &roster, "first");
    let accepted = room.stage(first.clone(), 10, |_, _, _| true).unwrap();
    let header = record(POST, &accepted.anchor().unwrap());
    accepted.install();
    let full = record(POST, &first);
    fs::write(&path, &header)?;
    assert!(db.audit_general(&log, &roster, &archive).is_err());
    assert!(!verify(&log, &room)?);
    log.append(&full)?;
    assert!(verify(&log, &room)?);
    let mut wrong_time = header.clone();
    wrong_time[8] ^= 1;
    for bytes in [&full[..], &wrong_time, &unused, &header[..header.len() - 1]] {
        fs::write(&path, bytes)?;
        assert!(!verify(&log, &room)?);
        assert_eq!(fs::read(&path)?, bytes);
    }
    fs::write(&path, &header)?;
    log.replace([&header])?;
    assert!(room.expire(i64::MAX));
    assert!(verify(&log, &room)?);
    Ok(())
}

#[test]
fn only_a_signed_position_can_fence_reuse_even_outside_the_active_set() -> io::Result<()> {
    let roster = founder(&key(4));
    let archive = Archive::fresh()?;
    let mut room = Channel::from_roster(&roster).unwrap();
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let first = post(&room, &roster, "first");
    let accepted = room.stage(first.clone(), 10, |_, _, _| true).unwrap();
    let header = record(POST, &accepted.anchor().unwrap());
    accepted.install();
    let path = src.path().join(STREAM);
    crate::publication::stage(&path, &header)?.persist(&path)?;
    let later = post(&room, &roster, "later");
    let second = room
        .stage(later.clone(), 10, |_, _, _| true)
        .unwrap()
        .anchor()
        .unwrap();
    let full = record(POST, &first);
    for tag in [
        POST,
        WITHDRAWN,
        HELD,
        UNVERIFIED,
        FORWARDED,
        PRIVATE_WITNESS,
    ] {
        let hidden = record(
            tag,
            if tag == PRIVATE_WITNESS {
                &second
            } else {
                &later
            },
        );
        log.replace([&full, &hidden])?;
        let (_tmp, db) = floor::candidate(&log, &roster, &archive)?;
        assert!(
            db.verify_safe_floor(&log, &roster, &archive, &room)
                .is_err(),
            "{tag}"
        );
    }
    // A courier's copy of a real signature with a mismatched detached
    // body still proves non-reuse. A forged signature is merely a hint.
    let mut tampered = record(FORWARDED, &later);
    *tampered.last_mut().unwrap() ^= 1;
    log.replace([&full, &tampered])?;
    let (_tmp, db) = floor::candidate(&log, &roster, &archive)?;
    assert!(
        db.verify_safe_floor(&log, &roster, &archive, &room)
            .is_err()
    );
    let bytes = later.bytes().unwrap();
    let changed =
        |index| Wire::wrap(&resign(&bytes, 4, |f| f[index] = Bytes(vec![99; 32]))).unwrap();
    // Losing the admission or altering the unsigned framing cannot undo
    // a genuine signature. Different signed scopes cannot fence this one.
    let Array(mut parts) = signed::decode(&bytes).unwrap() else {
        unreachable!()
    };
    parts[0] = Text("unknown".into());
    let retagged = Wire::wrap(&signed::encode(&Array(parts)).unwrap()).unwrap();
    for (wire, passes) in [
        (retagged, false),
        (changed(2), false),
        (changed(0), true),
        (changed(1), true),
        (changed(4), true),
    ] {
        log.replace([&full, &record(FORWARDED, &wire)])?;
        let (_tmp, db) = floor::candidate(&log, &roster, &archive)?;
        assert_eq!(
            db.verify_safe_floor(&log, &roster, &archive, &room).is_ok(),
            passes
        );
    }
    let mut forged = record(FORWARDED, &second);
    let signature = forged.len() - 2; // Before the empty objects array.
    forged[signature] ^= 1;
    log.replace([&full, &forged])?;
    let (_tmp, db) = floor::candidate(&log, &roster, &archive)?;
    db.verify_safe_floor(&log, &roster, &archive, &room)
}

// The independent stream and a partial replay can agree on the wrong
// sibling. SQL must also reconstruct the usable choice from all originals.
fn siblings(order: &[usize], selected: usize, omit: Option<usize>) -> io::Result<bool> {
    let roster = founder(&key(4));
    let device = roster.active(&local()).unwrap().device;
    let archive = Archive::fresh()?;
    let mut writer = Channel::from_roster(&roster).unwrap();
    let first = post(&writer, &roster, "parent");
    let accepted = writer.stage(first.clone(), 10, |_, _, _| true).unwrap();
    let parent = accepted.id();
    accepted.install();
    let second = post(&writer, &roster, "child");
    let bytes = second.bytes().unwrap();
    let lie = resign(&bytes, 4, |f| {
        f[6] = Array(vec![Bytes(parent.to_vec()), Unsigned(7)]);
        f[8] = Unsigned(8);
    });
    let future = resign(&bytes, 4, |f| f[11] = Array(vec![Text("future".into())]));
    let packets = [
        first,
        second,
        Wire::wrap(&lie).unwrap(),
        Wire::wrap(&future).unwrap(),
    ];
    let mut replay = Channel::from_roster(&roster).unwrap();
    let mut records = Vec::new();
    let mut winner = None;
    let mut tip = None;
    for &i in order {
        let wire = &packets[i];
        let post = writer.stage(wire.clone(), 10, |_, _, _| true).unwrap();
        let position = (post.sequence(), post.id());
        if i == selected {
            tip = Some((position, record(POST, &post.anchor().unwrap())));
        }
        // The only bad claim is the invented parent depth in packet 2.
        if i != 2 || !order.contains(&0) {
            winner = winner.max(Some(position));
        }
        records.push(record(POST, wire));
        if Some(i) != omit {
            replay
                .stage(wire.clone(), 10, |_, _, _| true)
                .unwrap()
                .install();
        }
    }
    let (position, checkpoint) = tip.unwrap();
    let expected = winner == Some(position)
        && (position.0 == 2 || order.iter().all(|&i| i == 0))
        && matches!(replay.signing_anchor(device), Ok(Some(a)) if (a.sequence, a.id) == position);
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.replace(records.iter())?;
    let path = src.path().join(STREAM);
    crate::publication::stage(&path, &checkpoint)?.persist(&path)?;
    let (_tmp, db) = floor::candidate(&log, &roster, &archive)?;
    let actual = db.verify_safe_floor(&log, &roster, &archive, &replay);
    assert_eq!(
        actual.is_ok(),
        expected,
        "{order:?}, tip {selected}, omitted {omit:?}: {actual:?}"
    );
    Ok(expected)
}

#[test]
fn a_late_parent_disproves_a_claim_without_freeing_its_position() -> io::Result<()> {
    assert!(siblings(&[2], 2, None)?);
    assert!(!siblings(&[2, 0], 2, Some(0))?);
    assert!(!siblings(&[0, 2], 0, Some(2))?);
    assert!(siblings(&[2, 0, 3], 3, None)?);
    assert_ne!(
        siblings(&[3, 1, 0], 3, Some(1))?,
        siblings(&[0, 1, 3], 1, Some(3))?
    );
    Ok(())
}

#[hegel::test(test_cases = 24)]
fn safe_floor_replays_forks_gaps_and_unsupported_siblings(tc: TestCase) {
    let mut order = [0, 1, 2, 3];
    order.sort_by_cached_key(|_| tc.draw(gs::integers::<u8>()));
    let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(order.len()));
    let selected = order[tc.draw(gs::integers::<usize>().max_value(n - 1))];
    siblings(&order[..n], selected, None).unwrap();
}

#[test]
fn private_proof_can_disqualify_only_the_greater_sibling() -> io::Result<()> {
    let roster = founder(&key(4));
    let archive = Archive::fresh()?;
    let device = roster.active(&local()).unwrap().device;
    // Both branches exaggerate their missing parent's depth. Reveal only
    // the parent of the greater child, as negative evidence, never a POST.
    let branch = |name| {
        let mut writer = Channel::from_roster(&roster).unwrap();
        let parent = post(&writer, &roster, name);
        let accepted = writer.stage(parent.clone(), 10, |_, _, _| true).unwrap();
        let previous = accepted.id();
        let proof = accepted.anchor().unwrap();
        accepted.install();
        let child = post(&writer, &roster, "child").bytes().unwrap();
        let child = Wire::wrap(&resign(&child, 4, |fields| {
            fields[6] = Array(vec![Bytes(previous.to_vec()), Unsigned(7)]);
            fields[8] = Unsigned(8);
        }))
        .unwrap();
        let packet = writer.stage(child.clone(), 10, |_, _, _| true).unwrap();
        (
            packet.id(),
            record(POST, &packet.anchor().unwrap()),
            child,
            parent,
            proof,
        )
    };
    let mut branches = [branch("left"), branch("right")];
    branches.sort_by_key(|b| b.0);
    let [
        (smaller, good, left, _, _),
        (greater, bad, right, parent, proof),
    ] = branches;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let path = src.path().join(STREAM);
    for tag in [PRIVATE_WITNESS, WITHDRAWN, HELD] {
        let mut replay = Channel::from_roster(&roster).unwrap();
        for wire in [&left, &right] {
            replay
                .stage(wire.clone(), 10, |_, _, _| true)
                .unwrap()
                .install();
        }
        assert_eq!(replay.signing_anchor(device).unwrap().unwrap().id, greater);
        let negative = if tag == PRIVATE_WITNESS {
            replay.remember_withdrawn(&proof).unwrap();
            record(tag, &proof)
        } else {
            replay
                .restore_withdrawn(&parent, 10, |_, _| tag == HELD)
                .unwrap();
            record(tag, &parent)
        };
        assert_eq!(replay.signing_anchor(device).unwrap().unwrap().id, smaller);
        log.replace([negative, record(POST, &left), record(POST, &right)])?;
        for (checkpoint, expected) in [(&good, true), (&bad, false)] {
            crate::publication::stage(&path, checkpoint)?.persist(&path)?;
            let (_tmp, db) = floor::candidate(&log, &roster, &archive)?;
            assert_eq!(
                db.verify_safe_floor(&log, &roster, &archive, &replay)
                    .is_ok(),
                expected
            );
        }
    }
    Ok(())
}
