use super::*;
use hegel::{TestCase, generators as gs};

fn id(seq: u64) -> Id {
    let mut bytes = [0; 32];
    bytes[..8].copy_from_slice(&seq.to_be_bytes());
    bytes
}

fn claim(seq: u64) -> Position {
    Position {
        run: [1; 16],
        seq,
        prev: (seq > 1).then(|| id(seq - 1)),
    }
}

fn view(run: &Run) -> BTreeMap<Id, Notice> {
    let mut out = BTreeMap::new();
    run.notices(&mut out);
    out
}

#[test]
fn suppression_closes_a_slot_and_late_delivery_cannot_restore_its_notice() {
    let observation = |seq| Observation {
        sender: [3; 32],
        recipient: [4; 32],
        device: [5; 32],
        event: id(seq),
        position: claim(seq),
    };
    let mut gaps = Gaps::default();
    gaps.observe(observation(3), false);
    assert_eq!(gaps.notices()[&id(3)], Notice::Missing(2));
    gaps.suppress(observation(2));
    assert_eq!(
        gaps.notices(),
        &BTreeMap::from([(id(3), Notice::Missing(1))])
    );
    gaps.observe(observation(2), false);
    gaps.suppress(observation(3));
    assert!(gaps.notices().is_empty());
    gaps.observe(observation(5), false);
    assert_eq!(
        gaps.notices(),
        &BTreeMap::from([(id(5), Notice::Missing(2))])
    );
    gaps.observe(observation(1), false);
    assert_eq!(gaps.notices()[&id(5)], Notice::Missing(1));
    gaps.suppress(observation(4));
    assert!(gaps.notices().is_empty());
    gaps.suppress(observation(300));
    gaps.observe(observation(301), false);
    assert_eq!(gaps.notices()[&id(301)], Notice::Unavailable);
}

#[test]
fn conflict_follows_the_first_visible_sibling_or_successor() {
    for suppress_first in [false, true] {
        let mut run = Run::default();
        run.record(claim(1), id(1));
        run.record(claim(2), id(2));
        if suppress_first {
            run.suppressed.insert(id(1));
        }
        run.record(claim(1), id(3));
        run.suppressed.insert(id(1));
        run.record(claim(1), id(1));
        assert_eq!(view(&run), BTreeMap::from([(id(3), Notice::Conflict)]));
        run.suppressed.insert(id(3));
        run.record(claim(1), id(3));
        assert_eq!(view(&run), BTreeMap::from([(id(2), Notice::Conflict)]));
        run.suppressed.insert(id(2));
        run.record(claim(2), id(2));
        assert!(view(&run).is_empty());
        run.record(claim(3), id(3_000));
        assert_eq!(view(&run), BTreeMap::from([(id(3_000), Notice::Conflict)]));
    }
}

#[test]
fn sparse_extremes_and_late_prefixes() {
    let mut run = Run::default();
    run.record(claim(256), id(256));
    assert_eq!(view(&run)[&id(256)], Notice::Missing(255));
    run.record(claim(257), id(257));
    assert_eq!(view(&run)[&id(256)], Notice::Unavailable);
    run.record(claim(1), id(1));
    assert_eq!(view(&run)[&id(256)], Notice::Missing(254));
    for seq in 2..256 {
        run.record(claim(seq), id(seq));
    }
    assert!(view(&run).is_empty());
    for seq in [1 << 63, u64::MAX] {
        run.record(claim(seq), id(seq));
        assert_eq!(view(&run), BTreeMap::from([(id(seq), Notice::Unavailable)]));
    }
    assert_eq!(run.observed.len(), 259);
    assert!(claim(u64::MAX).next([0; 32]).is_none());
}

#[test]
fn forks_and_mismatched_links_do_not_depend_on_arrival_order() {
    let mut wrong_link = claim(2);
    wrong_link.prev = Some(id(3));
    for other in [(wrong_link, id(2)), (claim(1), id(4))] {
        for order in [[(claim(1), id(1)), other], [other, (claim(1), id(1))]] {
            let mut run = Run::default();
            for (position, event) in order {
                run.record(position, event);
            }
            assert_eq!(view(&run), BTreeMap::from([(id(1), Notice::Conflict)]));
        }
    }
}

#[hegel::test(test_cases = 1_000)]
fn every_partial_delivery_matches_a_sorted_ledger(tc: TestCase) {
    let mut run = Run::default();
    let mut received = BTreeSet::new();
    let mut hidden = BTreeSet::new();
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(4).max_value(50)) {
        let seq = tc.draw(gs::integers::<u64>().min_value(1).max_value(520));
        if tc.draw(gs::booleans()) {
            hidden.insert(seq);
            run.suppressed.insert(id(seq));
        }
        run.record(claim(seq), id(seq));
        received.insert(seq);

        // Independent oracle: count missing slots from one, in order.
        let high = *received.last().unwrap();
        let mut expected = BTreeMap::new();
        let mut missing = 0;
        let mut unavailable = false;
        for n in 1..=high {
            if !received.contains(&n) {
                missing += 1;
                unavailable |= high - n >= 256;
            } else if high - n < 256 && !hidden.contains(&n) {
                if unavailable {
                    expected.insert(id(n), Notice::Unavailable);
                } else if missing > 0 {
                    expected.insert(id(n), Notice::Missing(u8::try_from(missing).unwrap()));
                }
                (missing, unavailable) = (0, false);
            }
        }
        assert_eq!(view(&run), expected);
    }
}
