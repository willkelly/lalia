use super::*;
use crate::history::DisplayError;

#[test]
fn an_already_displayed_observer_held_open_across_a_cut_is_not_late() {
    let absent = post(1, 1, None, None);
    let pending = post(2, 1, Some(&absent), None);
    let mut bad = post(3, 2, None, Some(&pending));
    bad.head.depth = pending.head.depth;
    // Observing the rejection is valid, but the proof needs pending facts.
    let observer = observe(post(4, 3, None, None), &bad);
    let a = post(6, 4, None, None);
    let b = post(7, 4, Some(&a), None);
    let c = post(8, 4, Some(&b), None);
    let d = post(9, 4, Some(&c), None);
    let tie = post(5, 5, None, Some(&c));
    let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
    history.headers = batch([&pending, &bad, &observer, &a, &b, &c, &d]);
    history.bodies.insert(observer.head.event, [].into());
    let shown: Vec<_> = history
        .project()
        .unwrap()
        .slots
        .into_iter()
        .filter(|s| s.position_verified())
        .collect();
    assert_eq!(shown[2].state, SlotState::Event);
    history.record_displayed(&shown).unwrap();
    assert_eq!(history.advance(), Ok(Applied));
    let held = history.project().unwrap();
    assert_eq!(held.visible, [observer.head.event]);
    assert!(held.behind_prefix.is_empty());

    history.headers.insert(tie.head.event, tie.clone());
    let late = BTreeSet::from([tie.head.event]);
    assert_eq!(history.project().unwrap().behind_prefix, late);
    assert_eq!(history.advance(), Ok(Applied));
    assert_eq!(history.project().unwrap().behind_prefix, late);
    history.headers.insert(absent.head.event, absent);
    assert_eq!(history.advance(), Ok(Applied));
    assert!(
        !history
            .project()
            .unwrap()
            .behind_prefix
            .contains(&observer.head.event)
    );
}

#[test]
fn only_current_verified_slots_can_advance_local_display() {
    let a = post(1, 1, None, None);
    let b = post(2, 1, Some(&a), None);
    let unrelated = post(3, 2, None, None);
    let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
    history.headers = batch([&b, &unrelated]);
    let view = history.project().unwrap();
    for gap in view.slots.iter().filter(|s| !s.position_verified()) {
        assert_eq!(
            history.record_displayed(&[view.slots[0], *gap]),
            Err(DisplayError::StaleSlot(gap.key.event()))
        );
    }
    history.headers.insert(a.head.event, a.clone());
    let ready = history.project().unwrap();
    assert!(ready.behind_prefix.is_empty());
    let fork = post(4, 1, None, None);
    history.headers.insert(fork.head.event, fork);
    assert_eq!(
        history.record_displayed(&ready.slots),
        Err(DisplayError::StaleSlot(a.head.event))
    );
    assert!(history.project().unwrap().behind_prefix.is_empty());
}

#[test]
fn a_quarantined_maximum_depth_cannot_make_a_successor_late() {
    let root = post(1, 1, None, None);
    let mut bad = post(2, 2, None, None);
    bad.head.depth = u64::MAX;
    let next = post(3, 1, Some(&root), None);
    let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
    history.headers = batch([&root, &bad]);
    assert_eq!(history.advance(), Ok(Applied));
    history
        .record_displayed(&history.sealed_slots().unwrap())
        .unwrap();
    history.headers = batch([&next]);
    let view = history.project().unwrap();
    assert_eq!(view.causes[&bad.head.event], Cause::Depth);
    assert_eq!(view.visible, [next.head.event]);
    assert!(view.behind_prefix.is_empty());
    assert_eq!(history.advance(), Ok(Applied));
    assert!(history.project().unwrap().behind_prefix.is_empty());
}

#[test]
fn a_shallow_cut_does_not_lower_the_depth_seen_by_the_reader() {
    // The deepest position is acknowledged first in a single display batch.
    let a = post(3, 1, None, None);
    let b = post(2, 1, Some(&a), None);
    let c = post(1, 1, Some(&b), None);
    let x = post(4, 2, None, None);
    let y = post(5, 2, Some(&x), None);
    let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
    history.boundary = seal([&a, &b, &c]);
    let mut first = history.sealed_slots().unwrap();
    first.reverse();
    history.record_displayed(&first).unwrap();
    assert!(history.project().unwrap().behind_prefix.is_empty());
    history.headers = batch([&x]);
    assert_eq!(
        history.project().unwrap().behind_prefix,
        [x.head.event].into()
    );
    history
        .record_displayed(&history.project().unwrap().slots)
        .unwrap();
    assert_eq!(history.advance(), Ok(Applied));
    history.headers = batch([&y]);
    let late = BTreeSet::from([x.head.event, y.head.event]);
    assert_eq!(history.project().unwrap().behind_prefix, late);
    assert_eq!(history.advance(), Ok(Applied));
    assert_eq!(history.project().unwrap().behind_prefix, late);
}

#[test]
fn gaps_are_adjacent_to_their_anchor_even_at_key_limits() {
    let mut keys = Vec::new();
    for depth in [Some(0), Some(1), Some(u64::MAX), None] {
        for referrer in [[0; 32], [255; 32]] {
            for event in [[0; 32], [255; 32]] {
                let key = SortKey::Before {
                    referrer_depth: depth,
                    referrer,
                    event,
                };
                assert_eq!(key.event(), event);
                assert_eq!(key.depth(), None);
                keys.push(key);
            }
            keys.push(match depth {
                Some(depth) => SortKey::At {
                    depth,
                    event: referrer,
                },
                None => SortKey::Unplaced(referrer),
            });
        }
    }
    for (i, a) in keys.iter().enumerate() {
        for (j, b) in keys.iter().enumerate() {
            assert_eq!(a.cmp(b), i.cmp(&j));
        }
    }
}

#[hegel::test]
fn partial_deliveries_anchor_each_gap_once_without_permuting_held_rows(tc: TestCase) {
    let mut missing = post(0, 8, None, None);
    let mut a = post(8, 2, None, Some(&missing));
    let mut b = post(7, 3, None, Some(&missing));
    a.head.depth = tc.draw(gs::integers::<u64>().min_value(2).max_value(5));
    b.head.depth = tc.draw(gs::integers::<u64>().min_value(2).max_value(5));
    missing.head.sequence = tc.draw(gs::integers::<u64>().max_value(3));
    missing.head.depth = tc.draw(gs::integers::<u64>().min_value(1).max_value(4));
    let observer = observe(post(9, 4, None, None), &missing);
    let mut deliveries = vec![&a, &b, &observer];
    let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
    // Put a checked row immediately before each possible anchor depth.
    let mut stable = Vec::new();
    for n in 1..=5 {
        stable.push(post(n, 1, stable.last(), None));
    }
    history.headers = batch(&stable);
    let mut previous = history.project().unwrap().slots;
    let mut refs = Vec::new();
    while !deliveries.is_empty() {
        let at = tc.draw(gs::integers::<usize>().max_value(deliveries.len() - 1));
        let row = deliveries.remove(at);
        history.headers.insert(row.head.event, row.clone());
        refs.push((row.head.depth, row.head.event));
        let slots = history.project().unwrap().slots;
        let gaps: Vec<_> = slots
            .iter()
            .filter(|s| s.state == SlotState::Missing)
            .collect();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].key.event(), missing.head.event);
        let &(depth, first) = refs.iter().min().unwrap();
        let claim = missing.head;
        if refs.contains(&(observer.head.depth, observer.head.event))
            && claim.sequence > 0
            && claim.sequence <= claim.depth
            && claim.depth < depth
        {
            assert_eq!(
                gaps[0].key,
                SortKey::At {
                    depth: claim.depth,
                    event: claim.event
                }
            );
        } else {
            assert_eq!(
                gaps[0].key,
                SortKey::Before {
                    referrer_depth: Some(depth),
                    referrer: first,
                    event: claim.event,
                }
            );
            assert!(
                slots
                    .windows(2)
                    .any(|pair| &pair[0] == gaps[0] && pair[1].key.event() == first)
            );
        }
        let kept: Vec<_> = slots
            .iter()
            .copied()
            .filter(|s| s.state != SlotState::Missing && s.key.event() != row.head.event)
            .collect();
        assert_eq!(kept, previous);
        previous = slots
            .into_iter()
            .filter(|s| s.state != SlotState::Missing)
            .collect();
    }
}

#[test]
fn a_hint_must_fit_the_stream_and_sequence_of_a_known_successor() {
    let parent = post(1, 1, None, None);
    let mut child = post(2, 1, Some(&parent), None);
    child.head.depth = 3;
    for (device, sequence, depth) in [(1, 1, Some(2)), (2, 1, None), (1, 2, None)] {
        let mut claim = parent.clone();
        claim.head.device = [device; 32];
        claim.head.sequence = sequence;
        claim.head.depth = 2;
        let observer = observe(post(3, 3, None, None), &claim);
        let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
        history.headers = batch([&child, &observer]);
        let view = history.project().unwrap();
        assert_eq!(view.slots.len(), 3);
        let event = parent.head.event;
        let key = match depth {
            Some(depth) => SortKey::At { depth, event },
            None => SortKey::Before {
                referrer_depth: Some(3),
                referrer: child.head.event,
                event,
            },
        };
        assert_eq!(
            view.slots[0],
            Slot {
                key,
                state: SlotState::Missing
            }
        );
    }
}

#[test]
fn a_rechecked_sealed_row_uses_its_original_key_in_either_state() {
    let root = post(2, 1, None, None);
    let tip = post(3, 1, Some(&root), None);
    let tied = post(1, 2, None, Some(&root));
    let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
    history.boundary = seal([&root, &tip]);
    // A cut alone is not evidence of display.
    let view = history.project().unwrap();
    assert!(view.visible.is_empty());
    assert!(view.behind_prefix.is_empty());
    history
        .record_displayed(&history.sealed_slots().unwrap())
        .unwrap();
    history.headers = batch([&tied]);
    assert_eq!(
        history.project().unwrap().behind_prefix,
        [tied.head.event].into()
    );
    for state in [SlotState::Pending, SlotState::MissingBody] {
        let mut view = Projection::default();
        if state == SlotState::Pending {
            view.pending.insert(root.head.event);
        } else {
            view.visible.push(root.head.event);
        }
        history.place_slots(&mut view).unwrap();
        assert_eq!(
            view.slots,
            [Slot {
                key: root.head.key(),
                state
            }]
        );
    }
}

#[test]
fn a_partial_screen_neither_backdates_its_batch_nor_displays_offscreen_rows() {
    let first = post(1, 1, None, None);
    let shown = post(3, 2, None, None);
    let last = post(5, 3, None, None);
    let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
    history.headers = batch([&first, &shown, &last]);
    let initial = history.project().unwrap().slots;
    history.record_displayed(&initial[1..2]).unwrap();
    assert!(history.project().unwrap().behind_prefix.is_empty());
    let key = crate::signed::SigningKey::from_bytes(&[12; 32]);
    let saved = history.save_display(&key).unwrap();
    let mut history = Fixture::new([1; 32], [2; 32], vec![]).unwrap();
    history.restore_display(&key, &saved).unwrap();
    history.boundary = seal([&first, &shown, &last]);
    let above = post(2, 4, None, None);
    let below = post(4, 5, None, None);
    history.headers = batch([&above, &below]);
    assert_eq!(
        history.project().unwrap().behind_prefix,
        [above.head.event].into()
    );
    history.record_displayed(&initial).unwrap();
    assert_eq!(
        history.project().unwrap().behind_prefix,
        [above.head.event].into()
    );
}
