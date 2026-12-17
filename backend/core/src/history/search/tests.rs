use super::*;
use hegel::{TestCase, generators as gs};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn a_miss_yields_progress_and_only_exhaustion_can_complete() {
    let mut scan = Scan::new([1; 32], Some(4096));
    for i in 0..1024 {
        let offer = scan.visit(4096 - i, 1, Decision::Miss).unwrap();
        assert_eq!(offer.is_some(), i == 1023);
    }
    let zero = scan.offer().unwrap();
    assert_eq!(scan.resume(), None);
    assert_eq!(scan.visit(3072, 1, Decision::Hit), Err(Error::NotReading));
    let slice = scan.consume(zero).unwrap();
    assert!(slice.hits.is_empty());
    assert_eq!(slice.checked, 1024);
    assert_eq!(slice.coverage, Coverage::More);
    assert_eq!(scan.resume(), Some(Bound::Excluded(3073)));
    for stale in [3073, 4097] {
        assert_eq!(scan.visit(stale, 1, Decision::Hit), Err(Error::OutOfOrder));
    }
    assert!(
        scan.visit(3072, BYTES - 1, Decision::Unavailable)
            .unwrap()
            .is_none()
    );
    let bytes = scan.visit(3071, 2, Decision::Miss).unwrap().unwrap();
    assert!(scan.consume(zero).is_none());
    assert_eq!(scan.consume(bytes).unwrap().unavailable, 1);
    let first = scan.visit(3070, 1, Decision::Hit).unwrap().unwrap();
    assert_eq!(scan.consume(first).unwrap().hits, [3070]);
    for i in 0..100 {
        let offer = scan.visit(3069 - i, 1, Decision::Hit).unwrap();
        assert_eq!(offer.is_some(), i == 99);
    }
    let page = scan.offer().unwrap();
    assert_eq!(scan.consume(page).unwrap().hits.len(), 100);
    let end = scan.finish(End::Exhausted).unwrap();
    assert!(scan.consume(page).is_none());
    assert_eq!(scan.consume(end).unwrap().coverage, Coverage::Partial);
    assert_eq!(scan.invalidate(0), Change::Recheck);
    assert!(scan.resume().is_none());
}

#[test]
fn cancellation_replacement_and_damage_never_publish_an_empty_success() {
    let mut old = Scan::new([0; 32], Some(1));
    let stale = old.visit(1, 1, Decision::Hit).unwrap().unwrap();
    old.cancel();
    assert!(old.consume(stale).is_none());
    assert_eq!(old.invalidate(1), Change::Outside);
    let mut scan = Scan::new([1; 32], Some(1));
    let offer = scan.visit(1, 1, Decision::Hit).unwrap().unwrap();
    assert!(scan.consume(stale).is_none());
    assert_eq!(scan.invalidate(1), Change::Recheck);
    assert!(scan.consume(offer).unwrap().hits.is_empty());
    let next = scan.visit(0, 1, Decision::Hit).unwrap().unwrap();
    assert_eq!(scan.consume(next).unwrap().hits, [0]);
    scan.cancel();
    assert_eq!(scan.finish(End::Exhausted), Err(Error::NotReading));
    let mut failed = Scan::new([2; 32], Some(1));
    let partial = failed.finish(End::Unavailable).unwrap();
    assert_eq!(failed.consume(partial).unwrap().coverage, Coverage::Partial);
    let mut empty = Scan::<i32>::new([3; 32], None);
    let offer = empty.offer().unwrap();
    assert_eq!(empty.consume(offer).unwrap().coverage, Coverage::Complete);
}

#[hegel::test(test_cases = 500)]
fn each_consumed_prefix_matches_the_current_view_despite_edits(tc: TestCase) {
    // A gap at every other key permits late arrivals on both sides of
    // the cursor. Insert continuously above the upper bound as well.
    let mut rows = BTreeMap::new();
    for key in (2..=32).step_by(2) {
        rows.insert(key, tc.draw(gs::booleans()));
    }
    let mut scan = Scan::new([4; 32], Some(32));
    let mut shown = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut cursor = None;
    for round in 1..=34 {
        let offer = loop {
            let bound = scan.resume().unwrap();
            let Some((&key, &hit)) = rows.range((Bound::Unbounded, bound)).next_back() else {
                break scan.finish(End::Exhausted).unwrap();
            };
            assert!(visited.insert(key));
            cursor = Some(key);
            let decision = if hit { Decision::Hit } else { Decision::Miss };
            if let Some(offer) = scan.visit(key, BYTES / 3, decision).unwrap() {
                break offer;
            }
        };
        rows.insert(32 + round, true);
        assert_eq!(scan.invalidate(32 + round), Change::Outside);
        for _ in 0..2 {
            let key = tc.draw(gs::integers::<i32>().min_value(0).max_value(32));
            let hit = tc.draw(gs::booleans());
            rows.insert(key, hit);
            if scan.invalidate(key) == Change::Recheck {
                shown.remove(&key);
                if hit {
                    shown.insert(key);
                }
            }
        }
        let slice = scan.consume(offer).unwrap();
        assert!(slice.hits.windows(2).all(|pair| pair[0] > pair[1]));
        for hit in slice.hits {
            assert!(shown.insert(hit));
        }
        let done = slice.coverage == Coverage::Complete;
        let lower = if done { 0 } else { cursor.unwrap() };
        let expected: BTreeSet<_> = rows
            .range(lower..=32)
            .filter_map(|(&key, &hit)| hit.then_some(key))
            .collect();
        assert_eq!(shown, expected);
        if done {
            return;
        }
    }
    panic!("appends starved the bounded search");
}
