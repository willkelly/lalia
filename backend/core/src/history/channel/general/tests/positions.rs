use super::*;
use crate::history::Cause;
use hegel::{TestCase, generators as gs};

// The eager projection remains the oracle. Recreate it from the exact
// prefix each time; don't derive the expected decisions from cold facts.
fn compare(roster: &Roster, wires: &[&[u8]]) {
    let mut eager = General::open(roster).unwrap();
    let cold = General::open(roster).unwrap();
    let mut records = BTreeMap::new();
    for &wire in wires {
        let post = eager.restore(wire, 12).unwrap();
        let id = post.id();
        let evidence = cold.inspect(wire).unwrap();
        assert_eq!(post.record(), evidence.record);
        post.install();
        let position = cold.inspect_position(&evidence.record).unwrap();
        assert_eq!(position.event(), id);
        assert_eq!(position.grant(), &evidence.grant);
        assert_eq!(position.sequence(), evidence.sequence);
        assert_eq!(position.depth(), evidence.depth);
        assert_eq!(position.previous(), evidence.previous);
        assert!(position.claims().eq(evidence.claims));
        records.insert(id, evidence.record);
    }
    eager.recheck(roster).unwrap();
    let oracle = eager.channel.history.project().unwrap();
    let mut order: Vec<_> = records
        .values()
        .map(|r| cold.inspect_position(r).unwrap())
        .collect();
    order.sort_by_key(|p| (p.depth(), p.event()));
    let mut invalid = BTreeMap::new();
    for position in order {
        let mut reads = BTreeSet::new();
        let cause = position
            .contradiction(|id| {
                assert!(reads.insert(id));
                Ok::<_, ()>(records.get(&id).map(|record| {
                    (
                        cold.inspect_position(record).unwrap(),
                        invalid.contains_key(&id),
                    )
                }))
            })
            .unwrap();
        assert_eq!(reads, position.claims().collect());
        if let Some(cause) = cause {
            invalid.insert(position.event(), cause);
        }
    }
    assert_eq!(invalid, oracle.causes);
    assert_eq!(
        invalid.keys().copied().collect::<BTreeSet<_>>(),
        oracle.invalid
    );
}

fn posts(roster: &Roster) -> [Vec<u8>; 5] {
    let mut writer = General::open(roster).unwrap();
    let grant_a = grant(roster, 1);
    let compose = |room: &General, id| {
        room.compose(roster, &grant_a, &key(41), &message(id, 10))
            .unwrap()
    };
    let first = compose(&writer, "first");
    let post = writer.restore(&first, 11).unwrap();
    let parent = post.id();
    post.install();
    let sibling = compose(&writer, "second");
    let lie = resign(&Wire::wrap(&sibling).unwrap(), 41, |fields, _| {
        fields[6] = Array(vec![bytes(parent), Unsigned(7)]);
        fields[8] = Unsigned(8);
    })
    .bytes()
    .unwrap();
    let mut branch = General::open(roster).unwrap();
    branch.restore(&lie, 11).unwrap().install();
    let child = compose(&branch, "child");
    let citation = branch
        .compose(
            roster,
            &grant(roster, 2),
            &key(42),
            &message("citation", 10),
        )
        .unwrap();
    [first, sibling, lie, child, citation]
}

#[hegel::test]
fn cold_decisions_match_full_replay_at_every_arrival(tc: TestCase) {
    let roster = founder().invite(&key(41), account(2, 2)).unwrap();
    let wires = posts(&roster);
    let mut order: Vec<_> = wires
        .iter()
        .map(|wire| (tc.draw(gs::integers::<u8>()), wire))
        .collect();
    order.sort_by_key(|(rank, _)| *rank);
    let mut prefix = vec![];
    for (_, wire) in order {
        prefix.push(wire.as_slice());
        compare(&roster, &prefix);
    }
}

#[test]
fn unavailable_is_not_absent_and_only_predecessors_propagate_invalidity() {
    let roster = founder().invite(&key(41), account(2, 2)).unwrap();
    let room = General::open(&roster).unwrap();
    let [first, sibling, lie, child, citation] = posts(&roster);
    let position = |wire: &[u8]| {
        room.inspect_position(&room.inspect(wire).unwrap().record)
            .unwrap()
    };
    let bad = position(&lie);
    assert_eq!(bad.previous(), Some(position(&first).event()));
    assert_eq!(bad.contradiction(|_| Ok::<_, ()>(None)), Ok(None));
    assert_eq!(
        bad.contradiction(|_| Err("damaged")),
        Err(PositionError::Read("damaged"))
    );
    assert_eq!(
        bad.contradiction(|_| Ok::<_, ()>(Some((position(&sibling), false)))),
        Err(PositionError::Mismatch)
    );
    assert_eq!(
        bad.contradiction(|_| Ok::<_, ()>(Some((position(&first), false)))),
        Ok(Some(Cause::Delta))
    );
    let poisoned = |_| Ok::<_, ()>(Some((position(&lie), true)));
    assert_eq!(
        position(&child).contradiction(poisoned),
        Ok(Some(Cause::InvalidPredecessor(bad.event())))
    );
    assert_eq!(position(&citation).contradiction(poisoned), Ok(None));
    let mut damaged = room.inspect(&lie).unwrap().record;
    *damaged.last_mut().unwrap() ^= 1;
    assert!(room.inspect_position(&damaged).is_err());
    assert!(
        General::open(&founder())
            .unwrap()
            .inspect_position(&room.inspect(&citation).unwrap().record)
            .is_err()
    );
}

#[test]
fn one_lookup_checks_every_claim_about_the_same_event() {
    let roster = founder().invite(&key(41), account(2, 2)).unwrap();
    let room = General::open(&roster).unwrap();
    let [first, sibling, ..] = posts(&roster);
    let parent = room.inspect(&first).unwrap();
    // The predecessor cites the right device. A second claim about the
    // same ID under another device contradicts it once the parent arrives.
    let twin = resign(&Wire::wrap(&sibling).unwrap(), 41, |fields, _| {
        fields[7] = Array(vec![Array(vec![
            bytes(grant(&roster, 2).device),
            Unsigned(1),
            bytes(parent.event),
            Unsigned(1),
        ])]);
    })
    .bytes()
    .unwrap();
    let fact = room
        .inspect_position(&room.inspect(&twin).unwrap().record)
        .unwrap();
    assert_eq!(fact.claims().collect::<Vec<_>>(), [parent.event; 2]);
    let mut reads = 0;
    let result = fact.contradiction(|id| {
        assert_eq!(id, parent.event);
        reads += 1;
        Ok::<_, ()>(Some((
            room.inspect_position(&parent.record).unwrap(),
            false,
        )))
    });
    assert_eq!(reads, 1);
    assert_eq!(result, Ok(Some(Cause::Delta)));
    compare(&roster, &[&twin, &first]);
}
