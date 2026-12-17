use super::*;
use retention::REPLAY_GUARD;

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn grant(seed: u8) -> PostGrant {
    PostGrant {
        membership: [50; 32],
        account: [seed + 10; 32],
        device: [seed; 32],
        signing_key: key(seed).verifying_key().to_bytes(),
    }
}

fn room() -> Channel {
    Channel::new([40; 32], [41; 32], (1..=3).map(grant).collect()).unwrap()
}

fn post(id: &str) -> Envelope {
    Envelope {
        chat: SAFE_CHAT.into(),
        id: id.into(),
        text: format!("Café 🎵 {id}"),
        ts: Some(-1),
        reply: None,
        extensions: BTreeMap::new(),
    }
}

fn receive(room: &mut Channel, wire: Wire) -> Id {
    receive_at(room, wire, 0)
}

fn receive_at(room: &mut Channel, wire: Wire, now: i64) -> Id {
    let admission = room.stage(wire, now, |_, _, _| true).unwrap();
    let event = admission.id();
    admission.install();
    event
}

fn send(room: &mut Channel, seed: u8, id: &str) -> Id {
    let wire = room.compose(&grant(seed), &key(seed), &post(id)).unwrap();
    receive(room, wire)
}

fn send_at(room: &mut Channel, seed: u8, id: &str, now: i64) -> Id {
    let mut post = post(id);
    post.ts = Some(now);
    let wire = room.compose(&grant(seed), &key(seed), &post).unwrap();
    receive_at(room, wire, now)
}

fn amend(wire: &Wire, amend: impl FnOnce(&mut [Value])) -> Wire {
    let Array(mut parts) = signed::decode(&wire.bytes().unwrap()).unwrap() else {
        panic!()
    };
    amend(&mut parts);
    Wire::wrap(&signed::encode(&Array(parts)).unwrap()).unwrap()
}

pub(super) fn resign(wire: &Wire, seed: u8, edit: impl FnOnce(&mut [Value], &mut Value)) -> Wire {
    amend(wire, |parts| {
        let [_, Bytes(record), Array(objects)] = parts else {
            panic!()
        };
        let verified = signed::verify(record, &[grant(seed).signing_key], &[]).unwrap();
        let mut fields = verified.fields().unwrap().to_vec();
        edit(&mut fields, &mut objects[0]);
        fields[10] = bytes(signed::hash("body", &objects[0]).unwrap());
        *record = signed::sign(verified.kind(), &fields, &[&key(seed)]).unwrap();
    })
}

#[test]
fn couriers_do_not_become_authors_and_all_arrival_orders_prove_the_same_history() {
    let (mut alice, mut bob, mut carol) = (room(), room(), room());
    let a = send(&mut alice, 1, "local");
    let c = send(&mut carol, 3, "local");
    receive(&mut bob, alice.packet(&a).unwrap().clone());
    receive(&mut bob, carol.packet(&c).unwrap().clone());
    let b = send(&mut bob, 2, "after both");
    for (device, event) in [(1, a), (3, c)] {
        let mut restored = room();
        receive(&mut restored, bob.packet(&b).unwrap().clone());
        assert_eq!(restored.rows().unwrap().len(), 3);
        assert_eq!(
            restored.rows().unwrap()[2].message,
            Some(([2; 32], post("after both")))
        );
        let other = if event == a { c } else { a };
        for id in [other, event, b, other] {
            receive(&mut restored, bob.packet(&id).unwrap().clone());
        }
        let rows = restored.rows().unwrap();
        assert_eq!(
            rows.iter().map(|r| r.slot.key.event()).collect::<Vec<_>>(),
            [a.min(c), a.max(c), b]
        );
        assert_eq!(rows[2].slot.key.depth(), Some(2));
        assert_eq!(rows[2].message, Some(([2; 32], post("after both"))));
        let original = restored.packet(&event).unwrap().bytes().unwrap();
        assert_eq!(original, bob.packet(&event).unwrap().bytes().unwrap());
        // Replaying a recovered own submission must not fork or re-author it.
        assert_eq!(send(&mut restored, device, "local"), event);
        let next = send(&mut restored, device, "again");
        assert_eq!(restored.rows().unwrap()[3].slot.key.event(), next);
        assert_eq!(restored.rows().unwrap()[3].slot.key.depth(), Some(3));
    }
}

#[test]
fn every_detached_part_and_the_removal_cut_matter_even_on_replay() {
    let mut alice = room();
    let id = send(&mut alice, 1, "original");
    let original = alice.packet(&id).unwrap();
    let mut receiver = room();
    assert!(
        receiver
            .stage(original.clone(), 0, |_, _, _| false)
            .is_err()
    );
    // The driver failed before publishing.
    drop(receiver.stage(original.clone(), 0, |_, _, _| true).unwrap());
    assert!(receiver.rows().unwrap().is_empty());
    assert!(receiver.packet(&id).is_none());
    let accepted = receiver
        .stage(original.clone(), 0, |g, event, sequence| {
            *g == grant(1) && *event == id && sequence == 1
        })
        .unwrap();
    accepted.install();
    for part in 0..3 {
        let changed = amend(original, |parts| {
            if part == 0 {
                parts[part] = bytes([2; 32]);
            } else if let Bytes(data) = &mut parts[part] {
                *data.last_mut().unwrap() ^= 1;
            } else if let Array(objects) = &mut parts[part] {
                objects[0] = Bytes(vec![]);
            }
        });
        assert!(receiver.stage(changed, 0, |_, _, _| true).is_err());
    }
    assert!(
        !receiver
            .stage(original.clone(), 0, |_, _, _| true)
            .unwrap()
            .fresh()
    );
    let mut other = Channel::new([42; 32], [41; 32], vec![grant(1)]).unwrap();
    assert!(other.stage(original.clone(), 0, |_, _, _| true).is_err());
    assert!(other.rows().unwrap().is_empty());
}

#[test]
fn reauthorization_matches_cold_replay_with_a_new_admission_and_removal_cut() {
    let mut live = room();
    let old = send_at(&mut live, 1, "old admission", 1);
    let renewed = PostGrant {
        membership: [51; 32],
        ..grant(1)
    };
    let mut grants = vec![grant(2), renewed.clone(), grant(3)];
    let mut both = grants.clone();
    both.push(grant(1));
    assert!(!live.reauthorize(both, |_, _, _| true).unwrap());
    let wire = live.compose(&renewed, &key(1), &post("renewed")).unwrap();
    let current = receive_at(&mut live, wire, 2);
    let witnessed = send_at(&mut live, 2, "witnessed", 3);
    let removed = send_at(&mut live, 2, "not witnessed", 4);
    let template = live.compose(&grant(3), &key(3), &post("future")).unwrap();
    let opaque = receive(
        &mut live,
        resign(&template, 3, |fields, _| {
            fields[11] = Array(vec![Text("future".into())]);
        }),
    );
    let last = send_at(&mut live, 3, "anchor", 5);
    let mut joined = Channel::new([40; 32], [41; 32], live.history.grants.clone()).unwrap();
    for id in [old, witnessed, removed, opaque, last, current] {
        let wire = live.packet(&id).unwrap();
        let packet = if id == last {
            amend(wire, |parts| parts[2] = Array(vec![]))
        } else {
            wire.clone()
        };
        receive_at(&mut joined, packet, live.received_ms(&id).unwrap());
        if id == witnessed || id == removed {
            joined.displayed(id, &key(3)).unwrap();
        }
    }
    let display = joined.save_display(&key(3)).unwrap();
    let permits = |g: &PostGrant, _: &Id, sequence| g.device != [2; 32] || sequence <= 1;
    grants.reverse();
    let mut cold = Channel::new([40; 32], [41; 32], grants.clone()).unwrap();
    cold.restore_display(&key(3), &display).unwrap();
    for id in joined.ids() {
        let wire = joined.packet(&id).unwrap().clone();
        let received = joined.received_ms(&id).unwrap();
        match cold.stage(wire, received, permits) {
            Ok(post) => post.install(),
            Err(Error::Unauthorized) => {
                assert!([old, removed].contains(&id));
                cold.remember_withdrawn_at(joined.packet(&id).unwrap(), received)
                    .unwrap();
            }
            Err(e) => panic!("{e:?}"),
        }
    }
    cold.expire(5);
    assert!(joined.reauthorize(grants.clone(), permits).unwrap());
    assert!(!joined.reauthorize(grants, permits).unwrap());
    assert_eq!(joined.authored_by(grant(1).account), [current]);
    assert_eq!(joined.authored_by(grant(2).account), [witnessed]);
    assert_eq!(joined.next_expiry(), cold.next_expiry());
    assert_eq!(joined.save_display(&key(3)), cold.save_display(&key(3)));
    assert_eq!(joined.history.project(), cold.history.project());
    assert!(joined.ids().eq(cold.ids()));
    for id in joined.ids() {
        assert_eq!(joined.received_ms(&id), cold.received_ms(&id));
        assert_eq!(
            joined.packet(&id).unwrap().bytes(),
            cold.packet(&id).unwrap().bytes()
        );
    }
    let rows = joined.rows().unwrap();
    assert_eq!(
        rows.iter().map(|r| r.slot.key.event()).collect::<Vec<_>>(),
        [old, current, witnessed, removed, opaque]
    );
    assert!(rows[1].late);
    assert_eq!(rows[4].slot.state, SlotState::Unsupported);
    assert!(rows[4].message.is_none());
    assert!(joined.needs_packet(&last, 5));
    assert_eq!(
        send_at(&mut joined, 3, "next", 6),
        send_at(&mut cold, 3, "next", 6)
    );
}

#[test]
fn reversible_withdrawals_preserve_insertion_labels_until_the_original_deadlines() {
    let mut source = room();
    let fast = send_at(&mut source, 1, "fast clock", 5);
    let slow = send_at(&mut source, 1, "slow clock", 1);
    let late = send_at(&mut source, 1, "late", 4);
    let hidden = send_at(&mut source, 1, "first offered while hidden", 6);
    let shown = send_at(&mut source, 2, "shown", 10);
    let next = send_at(&mut source, 2, "next", 11);
    let key = key(3);
    let deliver = |channel: &mut Channel, id, ms| {
        receive_at(channel, source.packet(&id).unwrap().clone(), ms);
    };
    let mut live = room();
    deliver(&mut live, fast, 0);
    deliver(&mut live, slow, 4);
    deliver(&mut live, shown, 10);
    live.displayed(shown, &key).unwrap();
    deliver(&mut live, late, 10);
    assert_eq!(live.history.project().unwrap().behind_prefix, [late].into());
    let grants = live.history.grants.clone();
    let pending = live.update_grants(vec![grant(2)], |_, _, _| true).unwrap();
    // This post is queued pending the missing grant, not withdrawn.
    assert!(
        live.stage_known(source.packet(&hidden).unwrap(), 11, |_, _, _| true)
            .unwrap()
            .is_none()
    );
    live.expire(11);
    deliver(&mut live, next, 11);
    let rows = live.rows().unwrap();
    let unseen = rows
        .iter()
        .find(|row| row.slot.key.event() == next)
        .unwrap();
    assert!(unseen.message.is_some());
    assert!(!unseen.late && !unseen.already_displayed);
    let checkpoint = live.displayed(next, &key).unwrap();
    let reopen = |now, restore_first| {
        let mut cold = room();
        if restore_first {
            cold.restore_display(&key, &checkpoint).unwrap();
        }
        deliver(&mut cold, next, 11);
        deliver(&mut cold, shown, 10);
        // Proofs and duplicates are not new receipts. A proof can also
        // precede the withdrawn body in the same journal.
        cold.remember_withdrawn(&source.header(&fast).unwrap())
            .unwrap();
        for (ms, wire) in &pending {
            cold.remember_withdrawn_at(wire, *ms).unwrap();
            cold.remember_withdrawn_at(wire, *ms + 100).unwrap();
        }
        cold.expire(now);
        if !restore_first {
            cold.restore_display(&key, &checkpoint).unwrap();
        }
        cold
    };
    for channel in [&mut live, &mut reopen(11, true), &mut reopen(11, false)] {
        assert_eq!(channel.save_display(&key).unwrap(), checkpoint);
        assert_eq!(channel.next_expiry(), Some(WEEK));
        assert!(!channel.needs_packet(&fast, 11));
        assert!(channel.needs_packet(&hidden, 11));
        channel.reauthorize(grants.clone(), |_, _, _| true).unwrap();
        for (ms, wire) in &pending {
            receive_at(channel, wire.clone(), *ms);
        }
        deliver(channel, hidden, 11);
        assert_eq!(
            channel.history.project().unwrap().behind_prefix,
            [late, hidden].into()
        );
        let displayed: BTreeSet<_> = channel
            .rows()
            .unwrap()
            .into_iter()
            .filter(|row| row.already_displayed)
            .map(|row| row.slot.key.event())
            .collect();
        assert_eq!(displayed, [fast, slow, shown, next].into());
    }
    let mut parked = reopen(11, false);
    for (now, remaining) in [
        (WEEK, BTreeSet::from([slow, late, hidden, shown, next])),
        (WEEK + 4, BTreeSet::from([late, hidden, shown, next])),
        (WEEK + 10, BTreeSet::from([hidden, next])),
    ] {
        live.expire(now);
        parked.expire(now);
        assert_eq!(
            live.history.bodies.keys().copied().collect::<BTreeSet<_>>(),
            remaining
        );
        // Expiry prunes the same IDs whether reinstated, parked, or
        // reopened with a stale display snapshot and expired bodies.
        let expected = live.save_display(&key).unwrap();
        for id in [fast, slow, shown, next] {
            assert_eq!(
                live.history.display.already_displayed(&id),
                remaining.contains(&id)
            );
        }
        assert_eq!(reopen(now, false).save_display(&key).unwrap(), expected);
        assert_eq!(parked.save_display(&key).unwrap(), expected);
    }
    assert_eq!(parked.next_expiry(), Some(WEEK + 11));
}

#[test]
fn a_replacement_grant_cannot_inherit_verified_packets() {
    for replacement in [
        PostGrant {
            membership: [99; 32],
            ..grant(1)
        },
        PostGrant {
            account: [99; 32],
            ..grant(1)
        },
        PostGrant {
            device: [99; 32],
            ..grant(1)
        },
        PostGrant {
            signing_key: grant(2).signing_key,
            ..grant(1)
        },
    ] {
        let mut live = room();
        let id = send(&mut live, 1, "original");
        let point = live.displayed(id, &key(1)).unwrap();
        assert!(
            live.reauthorize(vec![replacement], |_, _, _| panic!("wrong grant"))
                .unwrap()
        );
        assert!(live.packet(&id).is_none());
        assert!(live.rows().unwrap().is_empty());
        assert!(live.has_withdrawn_body(&id));
        // A permission change withdraws content, not a display position.
        assert_eq!(live.save_display(&key(1)).unwrap(), point);
        assert!(!live.reauthorize(vec![grant(1)], |_, _, _| true).unwrap());
        assert!(live.packet(&id).is_none());
    }
}

#[test]
fn withdrawing_a_fork_witness_keeps_the_authorized_branch_visible() {
    let mut live = room();
    let kept = send(&mut live, 1, "branch");
    let successor = send(&mut live, 1, "successor");
    let other = room().compose(&grant(1), &key(1), &post("fork")).unwrap();
    let fork = receive(&mut live, other);
    let rows = live.rows().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows[0].disputed && rows[1].disputed && !rows[2].disputed);
    assert!(
        live.reauthorize(vec![grant(1)], |_, id, _| *id != fork)
            .unwrap()
    );
    assert!(live.packet(&fork).is_none());
    assert_eq!(live.rows().unwrap().len(), 2);
    let mut cold = room();
    for id in [kept, successor] {
        receive(&mut cold, live.packet(&id).unwrap().clone());
    }
    for channel in [&live, &cold] {
        let rows = channel.rows().unwrap();
        assert!(rows.iter().all(|r| !r.disputed));
        assert_eq!(
            rows.iter().map(|r| r.slot.key.event()).collect::<Vec<_>>(),
            [kept, successor]
        );
    }
    assert!(live.witnesses().next().is_none());
}

#[test]
fn withdrawing_a_contradiction_keeps_the_original_bodies_private_until_expiry() {
    let mut source = room();
    let truth = send_at(&mut source, 2, "witness", 0);
    let original = send_at(&mut source, 1, "claim", 1);
    let lie = resign(source.packet(&original).unwrap(), 1, |fields, _| {
        fields[7] = Array(vec![Array(vec![
            bytes(grant(2).device),
            Unsigned(1),
            bytes(truth),
            Unsigned(7),
        ])]);
        fields[8] = Unsigned(8);
    });
    let mut live = room();
    let claim = receive_at(&mut live, lie.clone(), 1);
    let child = send_at(&mut live, 1, "suffix", 2);
    let suffix = live.relay(&child).unwrap().clone();
    let witness = source.packet(&truth).unwrap();
    receive(&mut live, witness.clone());
    assert!(live.relay(&claim).is_none() && live.relay(&child).is_none());
    let grants = vec![grant(1), grant(3)];
    let withdrawn = live.update_grants(grants.clone(), |_, _, _| true).unwrap();
    assert_eq!(withdrawn, [(0, witness.clone())]);
    let proof = source.header(&truth).unwrap();
    assert!(live.witnesses().eq([&proof]));

    // An interrupted recheck leaves a full packet in the old journal.
    // Compaction must work with just the private proof, in either order.
    let mut cold = Channel::new([40; 32], [41; 32], grants.clone()).unwrap();
    cold.remember_withdrawn(witness).unwrap();
    receive_at(&mut cold, suffix.clone(), 2);
    receive_at(&mut cold, lie.clone(), 1);
    cold.expire(WEEK);
    let mut compact = Channel::new([40; 32], [41; 32], grants).unwrap();
    for id in cold.ids() {
        receive_at(
            &mut compact,
            cold.packet(&id).unwrap().clone(),
            cold.received_ms(&id).unwrap(),
        );
    }
    for wire in cold.witnesses() {
        compact.remember_withdrawn(wire).unwrap();
    }
    for channel in [&mut live, &mut cold, &mut compact] {
        channel.expire(WEEK);
        assert!(channel.rows().unwrap().is_empty());
        assert!(channel.header(&truth).is_err());
        assert!(channel.signing_anchor(grant(2).device).unwrap().is_none());
        assert!(matches!(
            channel.signing_anchor(grant(1).device),
            Err(Error::ConflictingGrant)
        ));
        assert!(channel.witnesses().eq([&proof]));
        for (id, wire, received) in [(claim, &lie, 1), (child, &suffix, 2)] {
            assert_eq!(channel.packet(&id), Some(wire));
            assert_eq!(channel.received_ms(&id), Some(received));
            assert!(!channel.needs_packet(&id, WEEK));
            assert!(
                !channel
                    .stage(wire.clone(), WEEK, |_, _, _| true)
                    .unwrap()
                    .fresh()
            );
            assert!(channel.relay(&id).is_none());
            assert!(channel.displayed(id, &key(3)).is_err());
        }
        assert!(channel.expire(WEEK + 1));
        assert_eq!(
            channel.packet(&claim),
            Some(&channel.header(&claim).unwrap())
        );
        assert_eq!(channel.packet(&child), Some(&suffix));
        assert!(channel.relay(&child).is_none());
        assert!(channel.rows().unwrap().is_empty());
        let good = send_at(channel, 3, "unrelated", WEEK + 1);
        assert!(channel.relay(&good).is_some());
        assert_eq!(channel.rows().unwrap().len(), 1);
    }
}

#[test]
fn a_withdrawn_invalid_header_keeps_its_proof_through_refill_and_reinstatement() {
    let mut source = room();
    let first = send_at(&mut source, 1, "first", 0);
    let second = send_at(&mut source, 1, "second", 1);
    let lie = resign(source.packet(&second).unwrap(), 1, |fields, _| {
        fields[6] = Array(vec![bytes(first), Unsigned(7)]);
        fields[8] = Unsigned(8);
    });
    let mut live = room();
    let witness = source.packet(&first).unwrap();
    receive(&mut live, witness.clone());
    let stripped = amend(&lie, |parts| parts[2] = Array(vec![]));
    let id = receive_at(&mut live, stripped, 1);
    live.reauthorize(vec![grant(1)], |_, event, _| *event != first)
        .unwrap();
    assert!(live.needs_packet(&id, 2));
    receive_at(&mut live, lie.clone(), 2);
    assert!(live.relay(&id).is_none());
    assert_eq!(live.packet(&id), Some(&lie));
    let withdrawn = live.update_grants(vec![], |_, _, _| false).unwrap();
    assert_eq!(withdrawn, [(1, lie.clone())]);
    live.expire(WEEK);
    assert_eq!(live.witnesses().count(), 2);
    let mut cold = room();
    for wire in live.witnesses() {
        cold.remember_withdrawn(wire).unwrap();
    }
    for (received, wire) in &withdrawn {
        cold.remember_withdrawn_at(wire, *received).unwrap();
    }
    cold.expire(WEEK);
    receive_at(&mut cold, lie.clone(), 1);
    assert!(cold.rows().unwrap().is_empty());
    assert!(cold.relay(&id).is_none());
    receive(&mut cold, witness.clone());
    assert!(cold.witnesses().next().is_none());
    assert_eq!(cold.relay(&first), Some(witness));
    assert_eq!(cold.packet(&id), Some(&lie));
    assert!(cold.relay(&id).is_none());
    assert_eq!(cold.rows().unwrap().len(), 1);
    assert!(live.expire(WEEK + 1));
    assert!(live.witnesses().next().is_none());
    assert!(!live.has_withdrawn_body(&id));
}

#[test]
fn conflicting_grants_leave_the_previous_channel_usable() {
    let mut live = room();
    let id = send(&mut live, 1, "original");
    let display = live.displayed(id, &key(1)).unwrap();
    let conflict = PostGrant {
        device: grant(1).device,
        ..grant(2)
    };
    assert_eq!(
        live.reauthorize(vec![grant(1), conflict], |_, _, _| false),
        Err(Error::ConflictingGrant)
    );
    assert_eq!(live.save_display(&key(1)).unwrap(), display);
    assert_eq!(send(&mut live, 1, "original"), id);
    let next = send(&mut live, 2, "next");
    assert_eq!(live.rows().unwrap()[1].slot.key.event(), next);
}

#[test]
fn unknown_semantics_can_pass_through_a_reader_without_disclosing_the_body() {
    let mut alice = room();
    let a = send(&mut alice, 1, "protected");
    let future = resign(alice.packet(&a).unwrap(), 1, |fields, _| {
        fields[11] = Array(vec![Text("future".into())]);
    });
    let mut bob = room();
    let opaque = receive(&mut bob, future.clone());
    let b = send(&mut bob, 2, "later");
    let mut carol = room();
    receive(&mut carol, bob.packet(&b).unwrap().clone());
    receive(&mut carol, bob.packet(&opaque).unwrap().clone());
    assert_eq!(carol.packet(&opaque).unwrap().bytes(), future.bytes());
    let rows = carol.rows().unwrap();
    assert_eq!(rows[0].slot.state, SlotState::Unsupported);
    assert!(rows[0].message.is_none());
    assert_eq!(rows[1].message, Some(([2; 32], post("later"))));
    assert!(carol.expire(WEEK));
    assert!(carol.rows().unwrap().is_empty());
}

#[test]
fn local_guards_suppress_replays_but_only_the_boundary_and_tip_are_offered() {
    let mut live = room();
    let old = send_at(&mut live, 1, "old", 0);
    let prev = send_at(&mut live, 1, "previous", 0);
    let active = send_at(&mut live, 1, "active", WEEK - 1);
    let first = live.packet(&old).unwrap().clone();
    let original = live.packet(&prev).unwrap().clone();
    assert_eq!(live.relay(&old), Some(&first));
    receive_at(&mut live, original.clone(), WEEK - 1);
    assert_eq!(live.received_ms(&prev), Some(0));
    assert_eq!(live.next_expiry(), Some(WEEK));
    assert!(!live.expire(WEEK - 1));
    assert!(live.expire(WEEK));
    assert!(!live.expire(WEEK));
    assert_eq!(live.next_expiry(), Some(2 * WEEK - 1));
    assert!(!live.has_body(&old));
    assert!(live.relay(&old).is_none());
    let anchor = live.packet(&prev).unwrap().clone();
    let stripped = amend(&original, |parts| parts[2] = Array(vec![]));
    assert_eq!(anchor.bytes(), stripped.bytes());
    assert_eq!(live.rows().unwrap().len(), 1);
    for order in [[old, prev, active], [active, prev, old]] {
        let mut joined = room();
        for id in order {
            receive_at(
                &mut joined,
                live.packet(&id).unwrap().clone(),
                live.received_ms(&id).unwrap(),
            );
        }
        joined.expire(WEEK);
        receive_at(&mut joined, original.clone(), WEEK);
        receive_at(&mut joined, first.clone(), WEEK);
        assert!(!joined.needs_packet(&old, WEEK));
        assert!(!joined.has_body(&old));
        assert!(joined.relay(&old).is_none());
        assert_eq!(joined.relay(&prev), Some(&stripped));
        assert_eq!(joined.packet(&prev).unwrap().bytes(), stripped.bytes());
        let rows = joined.rows().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].slot.key.event(), active);
        assert_eq!(rows[0].slot.key.depth(), Some(3));
        assert!(joined.expire(2 * WEEK - 1));
        assert!(joined.rows().unwrap().is_empty());
        assert!(joined.relay(&prev).is_none());
        assert!(joined.relay(&active).is_some());
        assert_eq!(joined.next_expiry(), Some(REPLAY_GUARD));
        assert!(joined.expire(REPLAY_GUARD));
        assert!(joined.needs_packet(&old, REPLAY_GUARD));
        assert_eq!(joined.ids().collect::<Vec<_>>(), [active]);
        assert_eq!(joined.next_expiry(), Some(REPLAY_GUARD + WEEK - 1));
        joined.expire(REPLAY_GUARD + WEEK - 1);
        assert_eq!(joined.next_expiry(), None);
        let next = send_at(&mut joined, 1, "next", REPLAY_GUARD + WEEK);
        let rows = joined.rows().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].slot.key.event(), next);
        assert_eq!(rows[0].slot.key.depth(), Some(4));
    }
}

#[test]
fn keeping_text_for_reading_cannot_restart_a_peers_expired_copy() {
    let mut helper = room();
    let first = send_at(&mut helper, 1, "first", 0);
    let tip = send_at(&mut helper, 1, "tip", 1);
    let mut reader = room();
    for id in [first, tip] {
        receive_at(&mut reader, helper.relay_at(&id, 1).unwrap().clone(), 1);
    }
    let end = 4 * WEEK;
    assert!(helper.relay_at(&first, end - 1).is_some());
    assert!(helper.relay_at(&first, end).is_none());
    assert!(helper.relay_at(&tip, end).is_some());
    for time in [8 * WEEK + 1, 16 * WEEK, 32 * WEEK] {
        reader.expire(time);
        assert!(reader.needs_packet(&first, time));
        assert!(helper.relay_at(&first, time).is_none());
        assert!(helper.relay_at(&tip, time).is_none());
        assert_eq!(helper.rows().unwrap().len(), 2);
    }
    // A device coming online for the first time must be able to hand
    // off its only copy even after a longer absence.
    helper.set_unsent(&first, true);
    assert!(helper.relay_at(&first, 32 * WEEK).is_some());
    helper.set_unsent(&first, false);
    assert!(helper.relay_at(&first, 32 * WEEK).is_none());
}

#[test]
fn staggered_peers_cannot_restart_an_expired_body_until_eight_weeks_from_receipt() {
    let mut author = room();
    let id = send_at(&mut author, 1, "old", i64::MIN);
    let tip = send_at(&mut author, 1, "tip", 0);
    let full = author.packet(&id).unwrap();
    let header = author.header(&id).unwrap();
    let mut local = room();
    let start = 137;
    receive_at(&mut local, author.packet(&tip).unwrap().clone(), start);
    receive_at(&mut local, full.clone(), start);
    let mut peer = room();
    receive_at(&mut peer, full.clone(), start);
    let tip_header = author.header(&tip).unwrap();
    let end = start + 8 * WEEK;
    for week in 1..=8 {
        // Each new peer receives a body just before its courier loses it.
        let mut next = room();
        let handoff = start + week * (WEEK - 1);
        peer.expire(handoff);
        receive_at(
            &mut next,
            peer.relay_at(&id, handoff).unwrap().clone(),
            handoff,
        );
        peer = next;
        let now = (start + week * WEEK).min(end - 1);
        local.expire(now);
        assert!(!local.needs_packet(&id, now));
        for wire in [&header, peer.relay_at(&id, now).unwrap()] {
            let replay = local.stage(wire.clone(), now, |_, _, _| true).unwrap();
            assert!(!replay.fresh());
            assert_eq!(replay.received_ms(), start);
            replay.install();
        }
        assert!(local.rows().unwrap().is_empty());
        assert_eq!(local.packet(&id), Some(&header));
        assert!(local.relay(&id).is_none());
        assert_eq!(local.relay(&tip), Some(&tip_header));
    }
    assert!(local.expire(end));
    assert!(local.needs_packet(&id, end));
    assert_eq!(local.packet(&id), None);
    assert_eq!(local.packet(&tip), Some(&tip_header));
    assert_eq!(
        receive_at(&mut local, peer.relay_at(&id, end).unwrap().clone(), end),
        id
    );
    assert_eq!(local.received_ms(&id), Some(end));
    assert_eq!(local.next_expiry(), Some(end + WEEK));
    assert_eq!(local.relay(&id), Some(full));
    assert_eq!(
        local.rows().unwrap()[0].message.as_ref().unwrap().1.ts,
        Some(i64::MIN)
    );
}

#[test]
fn a_restored_writer_can_continue_from_an_expired_peer_tip_without_reviving_text() {
    let mut restored = room();
    let mut peer = room();
    let first = send_at(&mut peer, 1, "one", 0);
    receive(&mut restored, peer.packet(&first).unwrap().clone());
    send_at(&mut peer, 1, "two", 0);
    let last = send_at(&mut peer, 1, "three", 0);
    peer.expire(WEEK);
    restored.expire(WEEK);
    receive_at(&mut restored, peer.relay(&last).unwrap().clone(), WEEK);
    restored.expire(WEEK);
    assert!(restored.rows().unwrap().is_empty());
    assert!(restored.needs_packet(&last, WEEK));
    assert!(restored.relay(&first).is_none());
    restored.expire(REPLAY_GUARD);
    assert_eq!(restored.ids().collect::<Vec<_>>(), [last]);
    let next = send_at(&mut restored, 1, "four", REPLAY_GUARD);
    assert_eq!(restored.history.headers[&next].previous, Some(last));
    assert_eq!(restored.history.headers[&next].head.sequence, 4);
}

#[test]
fn fast_clocks_are_forwarded_but_replays_cannot_restart_the_local_week() {
    let mut sender = room();
    let near = send_at(&mut sender, 1, "near", SKEW);
    let mut future = post("far");
    future.ts = Some(i64::MAX);
    let wire = sender.compose(&grant(1), &key(1), &future).unwrap();
    let far = receive_at(&mut sender, wire, SKEW);
    let next = send_at(&mut sender, 1, "next", SKEW);
    let mut local = room();
    for id in [near, far, next] {
        let wire = sender.packet(&id).unwrap();
        receive_at(&mut local, wire.clone(), 0);
        receive_at(&mut local, wire.clone(), WEEK - 1);
        assert_eq!(local.packet(&id).unwrap().bytes(), wire.bytes());
    }
    let rows = local.rows().unwrap();
    assert!(!rows[0].clock_skew);
    assert!(rows[1].clock_skew);
    assert_eq!(rows[1].message.as_ref().unwrap().1.ts, Some(i64::MAX));
    assert_eq!(local.next_expiry(), Some(WEEK));
    assert!(local.expire(WEEK));
    assert!(local.rows().unwrap().is_empty());
    assert_eq!(local.next_expiry(), Some(REPLAY_GUARD));
    let mut restored = room();
    for id in local.ids() {
        receive_at(
            &mut restored,
            local.packet(&id).unwrap().clone(),
            local.received_ms(&id).unwrap(),
        );
    }
    restored.expire(WEEK);
    for id in [near, far] {
        receive_at(&mut restored, sender.packet(&id).unwrap().clone(), WEEK);
        assert_eq!(restored.received_ms(&id), Some(0));
    }
    assert!(restored.rows().unwrap().is_empty());
    assert!(!restored.expire(REPLAY_GUARD - 1));
    assert!(restored.expire(REPLAY_GUARD));
    assert_eq!(restored.ids().collect::<Vec<_>>(), [next]);
    assert_eq!(restored.next_expiry(), None);
}

#[test]
fn late_offline_join_needs_no_prefix_and_replay_order_cannot_change_late_markers() {
    let mut source = room();
    let prefix = send_at(&mut source, 1, "prefix", 0);
    let sibling = send_at(&mut source, 2, "observed", 1);
    let last = send_at(&mut source, 1, "newest", 2);
    let mut joined = room();
    receive_at(&mut joined, source.packet(&last).unwrap().clone(), 10);
    let rows = joined.rows().unwrap();
    assert_eq!(rows.len(), 3);
    for (row, id) in rows.iter().zip([prefix, sibling]) {
        assert_eq!(row.slot.key.event(), id);
        assert_eq!(row.slot.state, SlotState::Missing);
        assert!(row.message.is_none());
    }
    assert_eq!(rows[2].message.as_ref().unwrap().1.id, "newest");
    let reply = send_at(&mut joined, 3, "independent", 11);
    assert_eq!(joined.rows().unwrap()[3].slot.key.depth(), Some(4));
    let display = joined.displayed(last, &key(3)).unwrap();
    receive_at(&mut joined, source.packet(&sibling).unwrap().clone(), 12);
    let mut replay = room();
    for id in [sibling, reply, last] {
        receive_at(
            &mut replay,
            joined.packet(&id).unwrap().clone(),
            joined.received_ms(&id).unwrap(),
        );
    }
    // Neither a receipt time nor restoring in a different order shows
    // anything to the user. Only the saved display proves a late arrival.
    assert!(!replay.rows().unwrap().iter().any(|row| row.late));
    replay.restore_display(&key(3), &display).unwrap();
    for channel in [&mut joined, &mut replay] {
        let rows = channel.rows().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].slot.state, SlotState::Missing);
        assert_eq!(rows[1].slot.key.event(), sibling);
        assert!(rows[1].late);
        assert!(rows[1].message.is_some());
        assert!(!rows[2].late);
        assert_eq!(rows[3].slot.key.event(), reply);
        channel.expire(WEEK + 10);
        let rows = channel.rows().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].slot.key.event(), prefix);
        assert_eq!(rows[0].slot.state, SlotState::Missing);
        assert_eq!(rows[1].slot.key.event(), sibling);
        assert!(rows[1].late);
        assert_eq!(rows[2].slot.key.event(), reply);
    }
}

#[test]
fn only_visible_messages_count_for_insertion_even_when_the_header_arrived_first() {
    let mut source = room();
    let present = send(&mut source, 1, "off screen");
    let missing = send(&mut source, 1, "detached");
    let shown = send(&mut source, 1, "shown");
    let full = source.packet(&missing).unwrap();
    let header = amend(full, |parts| parts[2] = Array(vec![]));
    let mut live = room();
    receive(&mut live, source.packet(&present).unwrap().clone());
    receive(&mut live, header.clone());
    receive(&mut live, source.packet(&shown).unwrap().clone());
    assert!(live.displayed(missing, &key(3)).is_err());
    let saved = live.displayed(shown, &key(3)).unwrap();
    let mut replay = room();
    replay.restore_display(&key(3), &saved).unwrap();
    for id in [shown, present, missing] {
        receive(&mut replay, live.packet(&id).unwrap().clone());
    }
    let template = room().compose(&grant(2), &key(2), &post("opaque")).unwrap();
    let unsupported = resign(&template, 2, |fields, _| {
        fields[11] = Array(vec![Text("future".into())]);
    });
    for channel in [&mut live, &mut replay] {
        assert!(channel.history.project().unwrap().behind_prefix.is_empty());
        receive(channel, full.clone());
        receive(channel, header.clone());
        receive(channel, unsupported.clone());
        let next = send(channel, 3, "next");
        channel.displayed(next, &key(3)).unwrap();
        let rows = channel.rows().unwrap();
        assert_eq!(
            rows.iter()
                .filter(|r| r.late)
                .map(|r| r.slot.key.event())
                .collect::<Vec<_>>(),
            [missing]
        );
        assert_eq!(
            channel.history.project().unwrap().behind_prefix,
            [missing].into()
        );
    }
}

#[test]
fn a_new_week_forgets_the_messages_but_not_the_displayed_position() {
    let mut live = room();
    send_at(&mut live, 1, "old", 0);
    let shown = send_at(&mut live, 1, "shown", 0);
    let saved = live.displayed(shown, &key(3)).unwrap();
    assert!(live.expire(WEEK));
    let mut replay = room();
    receive_at(&mut replay, live.packet(&shown).unwrap().clone(), 0);
    replay.expire(WEEK);
    replay.restore_display(&key(3), &saved).unwrap();
    let mut pruned = room();
    pruned.expire(WEEK);
    pruned.restore_display(&key(3), &saved).unwrap();
    // Removing bodies does not undo a display. The point costs constant
    // space; all other IDs must roll off even on a stale snapshot restore.
    let compact = live.save_display(&key(3)).unwrap();
    assert!(compact.len() < saved.len());
    for channel in [&mut live, &mut replay, &mut pruned] {
        assert_eq!(channel.save_display(&key(3)).unwrap(), compact);
        assert!(channel.displayed(shown, &key(3)).is_err());
        let fresh = send_at(channel, 2, "fresh", WEEK);
        let rows = channel.rows().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].slot.key.event(), fresh);
        assert!(rows[0].late);
    }
}

#[test]
fn expiry_and_advancing_the_display_preserve_both_old_and_new_insertions() {
    let mut source = room();
    let above = send_at(&mut source, 1, "above", 1);
    let shown = send_at(&mut source, 1, "shown", 1);
    let below = send_at(&mut source, 1, "below", 1);
    let offscreen = send_at(&mut source, 1, "offscreen", 1);
    let expired = send_at(&mut source, 1, "expired", 0);
    let mut live = room();
    for id in [shown, offscreen] {
        receive_at(&mut live, source.packet(&id).unwrap().clone(), 1);
    }
    receive(&mut live, source.packet(&expired).unwrap().clone());
    live.displayed(shown, &key(3)).unwrap();
    let saved = live.displayed(expired, &key(3)).unwrap();
    receive_at(&mut live, source.packet(&below).unwrap().clone(), 1);
    assert_eq!(
        live.history.project().unwrap().behind_prefix,
        [below].into()
    );
    assert!(live.expire(WEEK));
    let mut replay = room();
    replay.restore_display(&key(3), &saved).unwrap();
    for id in live.ids() {
        receive_at(
            &mut replay,
            live.packet(&id).unwrap().clone(),
            live.received_ms(&id).unwrap(),
        );
    }
    replay.expire(WEEK);
    for channel in [&mut live, &mut replay] {
        // The late row between the two displayed positions must not lose
        // its label just because the deeper display has left the window.
        assert_eq!(
            channel.history.project().unwrap().behind_prefix,
            [below].into()
        );
        receive_at(channel, source.packet(&above).unwrap().clone(), WEEK);
        let next = send_at(channel, 1, "next", WEEK);
        channel.displayed(next, &key(3)).unwrap();
        assert_eq!(
            channel.history.project().unwrap().behind_prefix,
            [above, below].into()
        );
    }
}

#[test]
fn a_fork_cannot_undo_a_display_or_change_prior_late_labels() {
    let mut source = room();
    let first = send(&mut source, 1, "first");
    let shown = send(&mut source, 1, "shown");
    let mut live = room();
    receive(&mut live, source.packet(&shown).unwrap().clone());
    let saved = live.displayed(shown, &key(3)).unwrap();
    let late = receive(
        &mut live,
        room().compose(&grant(2), &key(2), &post("late")).unwrap(),
    );
    let fork = resign(source.packet(&shown).unwrap(), 1, |fields, _| {
        fields[12] = Map(vec![("fork".into(), Unsigned(1))]);
    });
    let sibling = receive(&mut live, fork);
    live.displayed(shown, &key(3)).unwrap();
    let mut restored = room();
    for id in live.ids() {
        receive(&mut restored, live.packet(&id).unwrap().clone());
    }
    restored.restore_display(&key(3), &saved).unwrap();
    for channel in [&mut live, &mut restored] {
        let mut markers = BTreeSet::from([late]);
        if sibling < shown {
            markers.insert(sibling);
        }
        assert_eq!(channel.history.project().unwrap().behind_prefix, markers);
        receive(channel, source.packet(&first).unwrap().clone());
        markers.insert(first);
        assert_eq!(channel.history.project().unwrap().behind_prefix, markers);
    }
}

#[test]
fn extreme_depths_cannot_poison_current_or_restored_display_evidence() {
    use ed25519_dalek::Signer;

    fn snapshot(prefix: impl serde::Serialize, on_time: &[Id]) -> Vec<u8> {
        let mut bytes = b"lalia/local-display\0".to_vec();
        bytes.extend([40; 32]);
        bytes.extend([41; 32]);
        serde_json::to_writer(&mut bytes, &(prefix, on_time)).unwrap();
        bytes.extend(key(3).sign(&bytes).to_bytes());
        bytes
    }

    let mut source = room();
    let base = send(&mut source, 1, "base");
    for sequence in [1, 2] {
        let depth = u64::MAX / 2 + sequence;
        let inflated = resign(source.packet(&base).unwrap(), 1, |fields, _| {
            if sequence > 1 {
                fields[5] = Unsigned(sequence);
                fields[6] = Array(vec![bytes([1; 32]), Unsigned(depth - 1)]);
            }
            fields[7] = Array(vec![Array(vec![
                bytes(grant(2).device),
                Unsigned(1),
                bytes([0; 32]),
                Unsigned(u64::MAX / 2),
            ])]);
            fields[8] = Unsigned(depth);
        });
        let mut live = room();
        let normal = send(&mut live, 3, "normal");
        let prior = live.displayed(normal, &key(3)).unwrap();
        let poison = receive(&mut live, inflated);
        assert_eq!(live.displayed(poison, &key(3)).unwrap(), prior);
        // A signed ID list can recover the safe position. A historical
        // point with just the extreme depth supplies no such fallback.
        let mut replay = room();
        for id in live.ids() {
            receive(&mut replay, live.packet(&id).unwrap().clone());
        }
        replay
            .restore_display(&key(3), &snapshot([normal, poison], &[normal]))
            .unwrap();
        assert_eq!(replay.save_display(&key(3)).unwrap(), prior);
        let mut empty = room();
        empty
            .restore_display(&key(3), &snapshot((depth, poison), &[poison]))
            .unwrap();
        assert_eq!(
            empty.save_display(&key(3)).unwrap(),
            room().save_display(&key(3)).unwrap()
        );
        let next = send(&mut live, 3, "next");
        assert!(
            !live
                .history
                .project()
                .unwrap()
                .behind_prefix
                .contains(&next)
        );
    }
}

#[test]
fn restart_settles_old_late_rows_but_new_gap_fills_are_late() {
    let mut source = room();
    let first = send(&mut source, 1, "first");
    let second = send(&mut source, 1, "second");
    let last = send(&mut source, 1, "last");
    let deliver = |channel: &mut Channel, id| receive(channel, source.packet(&id).unwrap().clone());
    let mut live = room();
    deliver(&mut live, last);
    live.record_display(last).unwrap();
    deliver(&mut live, second);
    assert_eq!(
        live.history.project().unwrap().behind_prefix,
        [second].into()
    );
    let mut reopened = room();
    deliver(&mut reopened, second);
    deliver(&mut reopened, last);
    reopened.restore_bookmark(live.bookmark().unwrap()).unwrap();
    assert!(reopened.history.project().unwrap().behind_prefix.is_empty());
    deliver(&mut reopened, first);
    assert_eq!(
        reopened.history.project().unwrap().behind_prefix,
        [first].into()
    );
    assert_eq!(reopened.bookmark(), live.bookmark());
}

#[hegel::test(test_cases = 16)]
fn late_means_inserted_above_an_earlier_display(tc: hegel::TestCase) {
    use hegel::generators as gs;
    use std::collections::BTreeSet;

    let mut source = room();
    let mut order = Vec::new();
    for i in 0..5 {
        let time = if tc.draw(gs::booleans()) { 0 } else { 1 };
        order.push(send_at(&mut source, 1, &i.to_string(), time));
    }
    let mut live = room();
    let mut pending: Vec<_> = (0..order.len()).collect();
    let mut displayed = Vec::new();
    let mut late = BTreeSet::new();
    let mut saved = live.save_display(&key(3)).unwrap();
    while !pending.is_empty() {
        let i = pending.remove(tc.draw(gs::integers::<usize>().max_value(pending.len() - 1)));
        let id = order[i];
        receive_at(
            &mut live,
            source.packet(&id).unwrap().clone(),
            source.received_ms(&id).unwrap(),
        );
        if displayed.iter().any(|&earlier| i < earlier) {
            late.insert(id);
        }
        if tc.draw(gs::booleans()) {
            saved = live.displayed(id, &key(3)).unwrap();
            displayed.push(i);
        }
        assert_eq!(live.history.project().unwrap().behind_prefix, late);
    }
    live.expire(WEEK);
    late.retain(|id| source.received_ms(id) == Some(1));
    let mut restored = room();
    let before = tc.draw(gs::booleans());
    if before {
        restored.restore_display(&key(3), &saved).unwrap();
    }
    for id in live.ids() {
        receive_at(
            &mut restored,
            live.packet(&id).unwrap().clone(),
            live.received_ms(&id).unwrap(),
        );
    }
    restored.expire(WEEK);
    if !before {
        restored.restore_display(&key(3), &saved).unwrap();
    }
    for channel in [&live, &restored] {
        assert_eq!(channel.history.project().unwrap().behind_prefix, late);
    }
}

#[test]
fn posting_after_a_backward_step_keeps_both_original_receipts() {
    let mut local = room();
    let before = send_at(&mut local, 1, "before", 3 * WEEK);
    assert!(!local.expire(0));
    let after = send_at(&mut local, 1, "after", 0);
    assert_eq!(local.received_ms(&before), Some(3 * WEEK));
    assert_eq!(local.received_ms(&after), Some(0));
    assert_eq!(local.rows().unwrap().len(), 2);
    assert_eq!(local.next_expiry(), Some(WEEK));
    assert!(local.expire(WEEK));
    assert!(local.has_body(&before));
    assert!(!local.has_body(&after));
    assert_eq!(local.next_expiry(), Some(4 * WEEK));
}

#[test]
fn a_corrected_clock_allows_refill_only_during_the_original_week() {
    let mut source = room();
    let first = send_at(&mut source, 1, "fast", 3 * WEEK);
    let second = send_at(&mut source, 1, "faster", 3 * WEEK);
    let mut joined = room();
    for id in [first, second] {
        receive_at(&mut joined, source.packet(&id).unwrap().clone(), 2 * WEEK);
    }
    let saved = joined.displayed(second, &key(3)).unwrap();
    assert!(!joined.expire(0));
    assert_eq!(joined.received_ms(&first), Some(2 * WEEK));
    assert_eq!(joined.next_expiry(), Some(3 * WEEK));
    assert!(!joined.expire(2 * WEEK));
    assert_eq!(joined.rows().unwrap().len(), 2);
    assert!(joined.expire(3 * WEEK));
    let mut replay = room();
    replay.restore_display(&key(3), &saved).unwrap();
    for id in joined.ids() {
        receive_at(
            &mut replay,
            joined.packet(&id).unwrap().clone(),
            joined.received_ms(&id).unwrap(),
        );
    }
    replay.expire(3 * WEEK);
    for channel in [&mut joined, &mut replay] {
        let end = 3 * WEEK;
        assert!(!channel.needs_packet(&first, end));
        assert!(channel.needs_packet(&first, end - 1));
        receive_at(channel, source.packet(&first).unwrap().clone(), end - 1);
        assert_eq!(channel.rows().unwrap().len(), 1);
        assert_eq!(channel.received_ms(&first), Some(2 * WEEK));
        assert_eq!(channel.next_expiry(), Some(end));
        assert!(channel.expire(end));
        receive_at(channel, source.packet(&first).unwrap().clone(), end);
        assert!(channel.rows().unwrap().is_empty());
        assert!(channel.history.project().unwrap().behind_prefix.is_empty());
    }
}

#[test]
fn a_slow_clock_post_gets_a_full_local_week_even_when_the_header_arrives_first() {
    let mut source = room();
    let id = send_at(&mut source, 1, "slow clock", i64::MIN);
    let child = send_at(&mut source, 1, "current", 0);
    let wire = source.packet(&id).unwrap();
    for first in [wire.clone(), source.header(&id).unwrap()] {
        let mut channel = room();
        receive_at(&mut channel, first, WEEK);
        receive_at(&mut channel, source.header(&child).unwrap(), WEEK);
        assert_eq!(channel.needs_packet(&id, WEEK), !channel.has_body(&id));
        if !channel.has_body(&id) {
            // A newly received bare non-tip is wanted, not offered.
            assert!(channel.relay(&id).is_none());
        }
        receive_at(&mut channel, wire.clone(), 2 * WEEK - 1);
        assert_eq!(channel.relay(&id), Some(wire));
        assert_eq!(channel.next_expiry(), Some(2 * WEEK));
        assert!(!channel.expire(2 * WEEK - 1));
        let rows = channel.rows().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].message.as_ref().unwrap().1.ts, Some(i64::MIN));
        assert!(channel.expire(2 * WEEK));
        assert!(!channel.needs_packet(&id, 2 * WEEK));
        assert!(channel.relay(&id).is_none());
    }
}

#[test]
fn expiry_keeps_a_warning_only_on_the_surviving_conflicting_row() {
    let mut live = room();
    let first = send_at(&mut live, 1, "first", 0);
    let mut other = room();
    receive(&mut other, live.packet(&first).unwrap().clone());
    let fork = send_at(&mut other, 1, "fork", 0);
    let shown = send_at(&mut live, 1, "shown", 1);
    send_at(&mut live, 1, "suffix", 1);
    let saved = live.displayed(shown, &key(3)).unwrap();
    receive(&mut live, other.packet(&fork).unwrap().clone());
    let honest = send_at(&mut live, 2, "honest", 2);
    assert_eq!(
        live.rows().unwrap().iter().filter(|r| r.disputed).count(),
        2
    );
    assert!(live.expire(WEEK));
    let mut replay = room();
    for id in live.ids() {
        receive_at(
            &mut replay,
            live.packet(&id).unwrap().clone(),
            live.received_ms(&id).unwrap(),
        );
    }
    replay.expire(WEEK);
    replay.restore_display(&key(3), &saved).unwrap();
    for channel in [&live, &replay] {
        let rows = channel.rows().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].slot.key.event(), shown);
        assert!(rows[0].disputed);
        assert_eq!(rows[2].slot.key.event(), honest);
        assert!(rows.iter().all(|r| !r.late));
        assert!(!rows[1].disputed && !rows[2].disputed);
    }
}

#[test]
fn expiry_keeps_the_contradiction_that_disproved_a_predecessor() {
    let mut source = room();
    let first = send_at(&mut source, 1, "first", 0);
    let second = send_at(&mut source, 1, "second", 0);
    let lie = resign(source.packet(&second).unwrap(), 1, |fields, _| {
        fields[6] = Array(vec![bytes(first), Unsigned(7)]);
        fields[8] = Unsigned(8);
    });
    let mut live = room();
    receive(&mut live, lie);
    send_at(&mut live, 1, "suffix", 1);
    receive(&mut live, source.packet(&first).unwrap().clone());
    assert_eq!(live.rows().unwrap().len(), 1);
    assert!(live.expire(WEEK));
    assert!(live.rows().unwrap().is_empty());
}

#[test]
fn couriers_cannot_suppress_bodies_or_relay_unsigned_padding() {
    let mut source = room();
    let id = send(&mut source, 1, "text");
    let original = source.packet(&id).unwrap();
    let stripped = amend(original, |parts| parts[2] = Array(vec![]));
    let mut joined = room();
    receive_at(&mut joined, stripped.clone(), 1);
    let Array(mut parts) = signed::decode(&original.bytes().unwrap()).unwrap() else {
        panic!()
    };
    let Array(objects) = &mut parts[2] else {
        panic!()
    };
    objects.insert(0, Bytes(vec![5; 10000]));
    parts.push(Text("unsigned".into()));
    let padded = Wire::wrap(&signed::encode(&Array(parts)).unwrap()).unwrap();
    let admission = joined.stage(padded, 2, |_, _, _| true).unwrap();
    assert!(admission.fresh());
    assert_eq!(admission.wire().bytes(), original.bytes());
    admission.install();
    receive_at(&mut joined, stripped, 3);
    assert_eq!(joined.received_ms(&id), Some(1));
    assert_eq!(joined.packet(&id).unwrap().bytes(), original.bytes());
    assert!(joined.rows().unwrap()[0].message.is_some());
}

#[test]
fn malformed_committed_content_is_opaque_and_creation_is_mandatory() {
    let mut source = room();
    let mut missing = post("no time");
    missing.ts = None;
    assert!(source.compose(&grant(1), &key(1), &missing).is_err());
    let a = send(&mut source, 1, "ordinary");
    let wire = source.packet(&a).unwrap();
    let invalid = resign(wire, 1, |fields, _| fields[9] = Null);
    let mut receiver = room();
    assert!(receiver.stage(invalid, 0, |_, _, _| true).is_err());
    let opaque = resign(wire, 1, |fields, body| {
        fields[12] = Map(vec![("optional".into(), Unsigned(12))]);
        *body = Bytes(vec![0xff]);
    });
    let event = receive(&mut receiver, opaque.clone());
    assert_eq!(receiver.packet(&event).unwrap().bytes(), opaque.bytes());
    let rows = receiver.rows().unwrap();
    assert_eq!(rows[0].slot.state, SlotState::Unsupported);
    assert!(rows[0].message.is_none());
    assert!(receiver.expire(WEEK));
    assert!(receiver.rows().unwrap().is_empty());
}

#[test]
fn unsupported_header_requirements_do_not_block_unrelated_posts() {
    use ed25519_dalek::Signer;

    let template = room().compose(&grant(1), &key(1), &post("old")).unwrap();
    // The regular signer refuses malformed requirements. Sign the exact
    // statement here to exercise admission independently of that check.
    let malformed = amend(&template, |parts| {
        let Bytes(record) = &mut parts[1] else {
            panic!()
        };
        let Array(mut outer) = signed::decode(record).unwrap() else {
            panic!()
        };
        let mut fields = event_fields(record).unwrap();
        fields[11] = Null;
        outer[3] = Bytes(signed::encode(&Array(fields)).unwrap());
        let mut statement = vec![Text("lalia/history/sign".into())];
        statement.extend_from_slice(&outer[..4]);
        let signature = key(1).sign(&signed::encode(&Array(statement)).unwrap());
        outer[4] = Array(vec![Bytes(signature.to_bytes().to_vec())]);
        *record = signed::encode(&Array(outer)).unwrap();
        parts[2] = Array(vec![]);
    });
    let mut live = room();
    assert!(matches!(
        live.stage(malformed, 0, |_, _, _| true),
        Err(Error::Record(signed::Error::InvalidRecord))
    ));
    let future = resign(&template, 1, |fields, _| {
        fields[11] = Array(vec![Text("future".into())]);
    });
    let header = amend(&future, |parts| parts[2] = Array(vec![]));
    let id = receive(&mut live, header);
    assert!(live.compose(&grant(1), &key(1), &post("old")).is_err());
    let next = send(&mut live, 1, "new");
    assert_eq!(live.history.headers[&next].previous, Some(id));
    assert_eq!(live.history.headers[&next].head.sequence, 2);
}

#[test]
fn exhausted_counters_are_refused_before_they_can_become_signing_positions() {
    let mut source = room();
    let id = send(&mut source, 1, "phantom");
    let inflated = resign(source.packet(&id).unwrap(), 1, |fields, _| {
        fields[7] = Array(vec![Array(vec![
            bytes(grant(2).device),
            Unsigned(1),
            bytes([0; 32]),
            Unsigned(u64::MAX - 1),
        ])]);
        fields[8] = Unsigned(u64::MAX);
    });
    let exhausted = resign(source.packet(&id).unwrap(), 1, |fields, _| {
        fields[5] = Unsigned(u64::MAX);
        fields[6] = Array(vec![bytes([0; 32]), Unsigned(u64::MAX - 1)]);
        fields[8] = Unsigned(u64::MAX);
    });
    for wire in [inflated, exhausted] {
        let mut receiver = room();
        let header = amend(&wire, |parts| parts[2] = Array(vec![]));
        for packet in [wire, header] {
            assert!(matches!(
                receiver.stage(packet, 0, |_, _, _| true),
                Err(Error::Malformed)
            ));
        }
        assert!(receiver.signing_anchor(grant(1).device).unwrap().is_none());
        let honest = send(&mut receiver, 1, "works");
        let rows = receiver.rows().unwrap();
        assert_eq!(rows[0].slot.key.event(), honest);
        assert_eq!(rows[0].slot.key.depth(), Some(1));
    }
}

#[test]
fn a_late_predecessor_disproves_a_false_claim_without_moving_honest_rows() {
    let mut source = room();
    let first = send(&mut source, 1, "first");
    let second = send(&mut source, 1, "second");
    let lie = resign(source.packet(&second).unwrap(), 1, |fields, _| {
        fields[6] = Array(vec![bytes(first), Unsigned(7)]);
        fields[8] = Unsigned(8);
    });
    let mut joined = room();
    receive(&mut joined, lie);
    assert_eq!(joined.rows().unwrap()[1].slot.key.depth(), Some(8));
    receive(&mut joined, source.packet(&first).unwrap().clone());
    let rows = joined.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].slot.key.event(), first);
    assert_eq!(rows[0].slot.key.depth(), Some(1));
}

#[test]
fn a_burst_of_opaque_posts_does_not_block_the_next_message_or_extend_retention() {
    let mut channel = room();
    let template = channel
        .compose(&grant(1), &key(1), &post("opaque"))
        .unwrap();
    // A burst of large opaque posts must not block the next ordinary post.
    let mut events = Vec::new();
    for sequence in 1..=264 {
        let wire = resign(&template, 1, |fields, body| {
            fields[5] = Unsigned(sequence);
            if let Some(&id) = events.last() {
                fields[6] = Array(vec![bytes(id), Unsigned(sequence - 1)]);
            }
            fields[8] = Unsigned(sequence);
            *body = Bytes(vec![0xff; 32000]);
        });
        events.push(receive(&mut channel, wire));
    }
    let next = send_at(&mut channel, 1, "next", 1);
    let rows = channel.rows().unwrap();
    assert_eq!(rows.len(), events.len() + 1);
    for (row, event) in rows.iter().zip(&events) {
        assert_eq!(row.slot.key.event(), *event);
        assert_eq!(row.slot.state, SlotState::Unsupported);
        assert!(row.message.is_none());
        assert!(channel.relay_at(event, WEEK - 1).is_some());
    }
    assert!(channel.expire(WEEK));
    assert_eq!(channel.next_expiry(), Some(WEEK + 1));
    for id in events {
        assert!(!channel.has_body(&id));
        assert!(!channel.needs_packet(&id, WEEK));
    }
    let rows = channel.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].slot.key.event(), next);
    assert!(rows[0].message.is_some());
}

#[test]
fn withdrawn_unsent_bodies_survive_replay_and_release_on_acknowledgment() {
    let first = grant(1);
    let second = PostGrant {
        account: first.account,
        ..grant(2)
    };
    let grants = vec![first.clone(), second.clone()];
    let mut receiver = Channel::new([40; 32], [41; 32], grants.clone()).unwrap();
    let id = send_at(&mut receiver, 1, "offline", 7);
    let header = receiver.header(&id).unwrap();
    receiver.set_unsent(&id, true);
    let pending = receiver
        .update_grants(vec![second.clone()], |_, _, _| true)
        .unwrap();
    let [(received, wire)] = pending.as_slice() else {
        panic!()
    };
    assert_eq!(*received, 7);
    let mut replay = Channel::new([40; 32], [41; 32], vec![second.clone()]).unwrap();
    assert!(
        replay
            .restore_withdrawn(wire, *received, |device, event| {
                *device == first.device && *event == id
            })
            .unwrap()
    );
    for channel in [&mut receiver, &mut replay] {
        let now = 10 * WEEK;
        channel.expire(now);
        assert!(channel.has_withdrawn_body(&id));
        assert!(!channel.needs_packet(&id, now));
        assert!(channel.relay_at(&id, now).is_none());
        assert_eq!(channel.next_expiry(), None);
        let another = channel.compose(&second, &key(2), &post("another")).unwrap();
        let other = receive_at(channel, another, now);
        channel.reauthorize(grants.clone(), |_, _, _| true).unwrap();
        // A bare header can precede the private body on reinstatement.
        receive_at(channel, header.clone(), now);
        assert!(channel.has_withdrawn_body(&id));
        receive_at(channel, wire.clone(), now);
        channel.expire(now);
        assert!(!channel.has_withdrawn_body(&id));
        assert_eq!(channel.received_ms(&id), Some(7));
        assert_eq!(channel.relay_at(&id, now), Some(wire));
        channel.set_unsent(&id, false);
        assert_eq!(channel.next_expiry(), Some(WEEK + 7));
        assert!(channel.expire(now));
        assert!(!channel.has_body(&id));
        assert!(channel.has_body(&other));
    }
}

#[test]
fn observations_survive_reordered_recovery_across_the_old_checkpoint_boundary() {
    let mut live = room();
    let mut order = vec![];
    for i in 0..66 {
        if i == 0 || i == 33 {
            order.push(send(&mut live, 2, &format!("remote{i}")));
        }
        order.push(send(&mut live, 1, &format!("local{i}")));
    }
    let mut recovered = room();
    for event in order.iter().rev() {
        receive(&mut recovered, live.packet(event).unwrap().clone());
    }
    let rows = recovered.rows().unwrap();
    assert_eq!(rows.len(), order.len());
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row.slot.key.event(), order[i]);
        assert_eq!(row.slot.state, SlotState::Event);
        assert_eq!(row.slot.key.depth(), Some(i as u64 + 1));
    }
}

#[test]
fn the_257th_observed_device_cannot_shrink_the_message_limit_at_sequence_65() {
    let devices: Vec<_> = (1_u32..=258)
        .map(|i| {
            let mut device = [0; 32];
            device[..4].copy_from_slice(&i.to_be_bytes());
            let key = SigningKey::from_bytes(&device);
            (
                PostGrant {
                    device,
                    signing_key: key.verifying_key().to_bytes(),
                    ..grant(1)
                },
                key,
            )
        })
        .collect();
    let mut live = Channel::new(
        [40; 32],
        [41; 32],
        devices.iter().map(|(g, _)| g.clone()).collect(),
    )
    .unwrap();
    for (grant, key) in &devices[1..] {
        let sender = Channel::new([40; 32], [41; 32], vec![grant.clone()]).unwrap();
        receive(
            &mut live,
            sender.compose(grant, key, &post("first")).unwrap(),
        );
    }
    let (grant, key) = &devices[0];
    for i in 1..=65 {
        let mut message = post(&i.to_string());
        if i >= 64 {
            message.text = "é".repeat(MAX_TEXT / 2);
            let mut too_big = message.clone();
            too_big.text.push('x');
            assert!(live.compose(grant, key, &too_big).is_err());
        }
        let packet = live.compose(grant, key, &message).unwrap();
        receive(&mut live, packet);
    }
    let rows = live.rows().unwrap();
    assert_eq!(rows.len(), 257 + 65);
    assert_eq!(rows.last().unwrap().slot.key.depth(), Some(66));
    assert!(rows.iter().all(|r| r.message.is_some()));
}
