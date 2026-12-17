use super::*;
use crate::voice::room::membership::StorageCounts;
use crate::voice::{Effect, EndReason, Event, Phase, Route};

fn participant(w: &World, node: &Node) -> Option<Id> {
    node.room
        .members(&w.roster)
        .into_iter()
        .find(|m| m.seat.account() == stable(&w.roster, 7))
        .map(|m| m.seat.endpoint())
}

fn stored(
    tenures: usize,
    withdrawals: usize,
    retirements: usize,
    departures: usize,
) -> StorageCounts {
    StorageCounts {
        tenures,
        withdrawals,
        retirements,
        departures,
        sides: 0,
        queued: 0,
        opaque_accounts: 0,
        opaque_records: 0,
        pending_attempt: false,
        paid_move: false,
        reservations: 0,
        penalties: 0,
        paid_accounts: 0,
        paid_credits: 0,
    }
}

// Count distinct signed bytes, including the root. A retirement can
// appear both on its own and as part of a completed replacement.
fn signed_size(room: &Room) -> (usize, usize) {
    let mut records = BTreeSet::from([room.root_record().wire]);
    for update in room.inventory().into_values() {
        match update {
            Update::Admission {
                request,
                proposal,
                confirmation,
            } => {
                records.extend([request.wire, proposal.wire, confirmation.wire]);
            }
            Update::Replacement {
                retirement,
                acceptance,
            } => {
                records.extend([retirement.wire, acceptance.wire]);
            }
            Update::Retirement(r)
            | Update::Withdrawal(r)
            | Update::Contact(r)
            | Update::Opaque(r) => {
                records.insert(r.wire);
            }
        }
    }
    (
        records.len(),
        records.iter().map(|record| record.len()).sum(),
    )
}

// Characterization: every completed move remains in the live origin's
// replacement chain, including its signed retirement.
#[hegel::test(test_cases = 4)]
fn repeated_completed_handovers_keep_the_live_origin_chain(tc: TestCase) {
    let w = World::new(15);
    let (mut a, mut b, mut observer, mut reader) = (w.node(7), w.node(10), w.node(13), w.node(16));
    let moves = tc.draw(gs::integers::<u8>().min_value(20).max_value(32));
    let stride = tc.draw(gs::integers::<u8>().min_value(1).max_value(5));
    for n in 1..=moves {
        let (from, to) = if n % 2 == 1 {
            (&mut a, &mut b)
        } else {
            (&mut b, &mut a)
        };
        let update = super::merging::handover(&w, from, to, u64::from(n), n);
        assert_eq!(
            from.hear(
                &w,
                to.endpoint,
                &update,
                Duration::from_secs(15 * u64::from(n))
            ),
            Ok(true)
        );
        observer
            .hear(
                &w,
                to.endpoint,
                &update,
                Duration::from_secs(15 * u64::from(n)),
            )
            .unwrap();
        if n == 20 {
            observer.room.compact();
            assert_eq!(signed_size(&observer.room), (41, 16_056));
            super::gossiping::cold_reader(&w, &observer, 16);
        }
        if n % stride == 0 {
            for node in [&mut a, &mut b, &mut observer] {
                node.room.compact();
                assert_eq!(
                    node.room.storage_counts(),
                    stored(usize::from(n) + 1, 0, usize::from(n), 1)
                );
                assert_eq!(
                    participant(&w, node),
                    Some(endpoint(if n % 2 == 1 { 10 } else { 7 }))
                );
            }
        }
        if n % 2 == 0 {
            observer.room.compact();
            super::gossiping::exchange(
                &w,
                &observer,
                &mut reader,
                Duration::from_secs(15 * u64::from(n)),
            );
            reader.room.compact();
            assert_eq!(
                reader.room.storage_counts(),
                stored(usize::from(n) + 1, 0, usize::from(n), 1)
            );
            assert_eq!(reader.projection(&w), observer.projection(&w));
        }
    }
    for node in [&mut a, &mut b, &mut observer] {
        node.room.compact();
        assert_eq!(
            node.room.storage_counts(),
            stored(usize::from(moves) + 1, 0, usize::from(moves), 1)
        );
    }
    assert_eq!(a.room.digest(), b.room.digest());
    assert_eq!(a.room.digest(), observer.room.digest());
    super::gossiping::exchange(&w, &observer, &mut reader, Duration::from_secs(1000));
    reader.room.compact();
    assert_eq!(
        reader.room.storage_counts(),
        stored(usize::from(moves) + 1, 0, usize::from(moves), 1)
    );
    assert_eq!(reader.room.digest(), observer.room.digest());
    assert!(
        super::gossiping::exchange(&w, &a, &mut observer, Duration::from_secs(1000)).is_empty()
    );
    assert!(
        super::gossiping::exchange(&w, &observer, &mut b, Duration::from_secs(1000)).is_empty()
    );
}

// Characterization: each independent rejoin is the next admission's
// historical issuer, so the signed parent chain grows even after leaves.
#[hegel::test(test_cases = 4)]
fn alternating_issuers_keep_the_signed_parent_chain(tc: TestCase) {
    let w = World::new(15);
    let (mut a, mut b, mut observer, mut reader) = (w.node(7), w.node(4), w.node(13), w.node(16));
    let steps = tc.draw(gs::integers::<u8>().min_value(20).max_value(32));
    let stride = tc.draw(gs::integers::<u8>().min_value(1).max_value(6));
    for n in 1..=steps {
        let now = Duration::from_secs(15 * u64::from(n));
        let (joiner, issuer) = if n % 2 == 1 {
            (&mut b, &mut a)
        } else {
            (&mut a, &mut b)
        };
        let admission = joiner.join(&w, issuer, n, now);
        observer.hear(&w, joiner.endpoint, &admission, now).unwrap();
        let leave = issuer.room.leave(&w.roster, &issuer.sign()).unwrap();
        joiner.hear(&w, issuer.endpoint, &leave, now).unwrap();
        observer.hear(&w, issuer.endpoint, &leave, now).unwrap();
        if n == 20 {
            observer.room.compact();
            assert_eq!(signed_size(&observer.room), (63, 21_148));
            super::gossiping::cold_reader(&w, &observer, 16);
        }
        if n % stride == 0 {
            for node in [&mut a, &mut b, &mut observer] {
                node.room.compact();
                let mut expected = stored(usize::from(n) + 1, 1, 0, usize::from(n.min(2)));
                expected.paid_accounts =
                    usize::from(node.endpoint == 7 || (node.endpoint == 4 && n >= 2));
                assert_eq!(node.room.storage_counts(), expected);
                assert_eq!(
                    node.projection(&w),
                    [(
                        endpoint(if n % 2 == 1 { 4 } else { 7 }),
                        endpoint(if n % 2 == 1 { 4 } else { 7 })
                    )]
                );
            }
        }
        if n % 2 == 0 {
            observer.room.compact();
            super::gossiping::exchange(&w, &observer, &mut reader, now);
            reader.room.compact();
            assert_eq!(
                reader.room.storage_counts(),
                stored(usize::from(n) + 1, 1, 0, 2)
            );
            assert_eq!(reader.projection(&w), observer.projection(&w));
        }
    }
    for node in [&mut a, &mut b, &mut observer] {
        node.room.compact();
        let mut expected = stored(usize::from(steps) + 1, 1, 0, 2);
        expected.paid_accounts = usize::from(node.endpoint != 13);
        assert_eq!(node.room.storage_counts(), expected);
    }
    assert_eq!(a.room.digest(), b.room.digest());
    assert_eq!(a.room.digest(), observer.room.digest());
    super::gossiping::exchange(&w, &observer, &mut reader, Duration::from_secs(1000));
    reader.room.compact();
    assert_eq!(
        reader.room.storage_counts(),
        stored(usize::from(steps) + 1, 1, 0, 2)
    );
    assert_eq!(reader.room.digest(), observer.room.digest());
    assert!(
        super::gossiping::exchange(&w, &a, &mut observer, Duration::from_secs(1000)).is_empty()
    );
    assert!(
        super::gossiping::exchange(&w, &observer, &mut b, Duration::from_secs(1000)).is_empty()
    );
}

#[test]
fn stale_higher_ordinal_cannot_retire_a_fresher_claim_or_its_returning_successor() {
    let w = World::new(18);
    let (mut root, mut issuer) = (w.node(7), w.node(4));
    let sponsor = issuer.join(&w, &mut root, 1, NOW);
    let first = root.room.leave(&w.roster, &root.sign()).unwrap();
    issuer.hear(&w, 7, &first, NOW).unwrap();
    let prepare = |n| {
        let mut node = w.node(n);
        for proof in [&sponsor, &first] {
            node.hear(&w, 4, proof, NOW).unwrap();
        }
        node
    };
    let mut stale = prepare(10);
    for n in 2..4 {
        stale.request(&w, n, NOW);
        stale.room.cancel();
    }
    let old = stale.join(&w, &mut prepare(4), 4, NOW);
    let leave = stale.room.leave(&w.roster, &stale.sign()).unwrap();
    let next = root.join(&w, &mut issuer, 5, NOW);
    let second = root.room.leave(&w.roster, &root.sign()).unwrap();
    issuer.hear(&w, 7, &second, NOW).unwrap();
    let mut fresh = prepare(10);
    let mut other = prepare(247);
    for node in [&mut fresh, &mut other] {
        node.hear(&w, 7, &next, NOW).unwrap();
        node.hear(&w, 7, &second, NOW).unwrap();
    }
    let now = Duration::from_secs(60);
    let current = fresh.join(&w, &mut issuer, 6, now);
    other.hear(&w, 4, &current, now).unwrap();
    let out = super::merging::handover(&w, &mut fresh, &mut other, 1, 7);
    fresh.hear(&w, 247, &out, now).unwrap();
    let back = super::merging::handover(&w, &mut other, &mut fresh, 2, 8);
    let mut replicas = [prepare(13), prepare(16)];
    for (reader, early) in replicas.iter_mut().zip([true, false]) {
        for proof in [&next, &second] {
            reader.hear(&w, 7, proof, NOW).unwrap();
        }
        if early {
            reader.hear(&w, 4, &old, now).unwrap();
            reader.hear(&w, 4, &leave, now).unwrap();
            reader.room.compact();
        }
        for (proof, device) in [(&current, 10), (&out, 247), (&back, 10)] {
            reader.hear(&w, 4, proof, now).unwrap();
            reader.room.compact();
            assert_eq!(participant(&w, reader), Some(endpoint(device)));
        }
        if !early {
            let Update::Withdrawal(record) = &first else {
                unreachable!()
            };
            assert_eq!(
                reader.hear(&w, 4, &old, now),
                Err(Error::MissingProof(record.verified_id(&w.roster).unwrap()))
            );
            assert_eq!(participant(&w, reader), Some(endpoint(10)));
            reader.hear(&w, 4, &first, now).unwrap();
            for proof in [&old, &leave] {
                reader.hear(&w, 4, proof, now).unwrap();
                assert_eq!(participant(&w, reader), Some(endpoint(10)));
            }
        }
        reader.room.compact();
    }
    assert_eq!(replicas[0].room.digest(), replicas[1].room.digest());
    assert_eq!(replicas[0].projection(&w), replicas[1].projection(&w));
    for reader in &replicas {
        assert_eq!(reader.room.tenures.len(), 6);
        assert_eq!(reader.room.terminal_counts(), (1, 2, 2));
        assert!(reader.room.sides.is_empty() && reader.room.queued.is_empty());
    }
    // A page hint has only an ordinal, not the signed prefix. It must
    // not hide the fresh admission behind the stale device's leave.
    let mut lagging = prepare(19);
    for proof in [&next, &second, &old, &leave] {
        lagging.hear(&w, 4, proof, now).unwrap();
    }
    super::gossiping::exchange(&w, &issuer, &mut lagging, Duration::from_secs(120));
    assert_eq!(participant(&w, &lagging), Some(endpoint(10)));
    super::gossiping::exchange(&w, &replicas[0], &mut lagging, Duration::from_secs(180));
    lagging.room.compact();
    assert_eq!(lagging.room.digest(), replicas[0].room.digest());
    assert_eq!(lagging.projection(&w), replicas[0].projection(&w));
    assert!(
        super::gossiping::exchange(&w, &lagging, &mut replicas[1], Duration::from_secs(180))
            .is_empty()
    );
}

#[hegel::test(test_cases = 64)]
fn a_later_departure_cannot_reopen_a_crashed_sibling_while_its_prefix_is_missing(tc: TestCase) {
    let w = World::new(18);
    let mut devices = [10, 244, 247];
    devices.sort_by_key(|&n| w.roster.active(&endpoint(n)).unwrap().device);
    let [high, low, last] = devices;
    let mut root = w.node(7);
    let mut issuer = w.node(4);
    let sponsor = issuer.join(&w, &mut root, 1, NOW);
    let first = root.room.leave(&w.roster, &root.sign()).unwrap();
    issuer.hear(&w, 7, &first, NOW).unwrap();
    let prepare = |n| {
        let mut node = w.node(n);
        for proof in [&sponsor, &first] {
            node.hear(&w, 7, proof, NOW).unwrap();
        }
        node
    };
    let mut h = prepare(high);
    let h1 = h.join(&w, &mut issuer, 2, NOW);
    let h1_end = h.room.leave(&w.roster, &h.sign()).unwrap();
    issuer.hear(&w, high, &h1_end, NOW).unwrap();
    let stale = [low, last].map(|n| prepare(n).join(&w, &mut prepare(4), n, NOW));
    let now = Duration::from_secs(60);
    let g2 = root.join(&w, &mut issuer, 3, now);
    let g2_end = root.room.leave(&w.roster, &root.sign()).unwrap();
    issuer.hear(&w, 7, &g2_end, now).unwrap();
    for proof in [&g2, &g2_end] {
        h.hear(&w, 7, proof, now).unwrap();
    }
    let h2 = h.join(&w, &mut issuer, 4, now);
    let h2_end = h.room.leave(&w.roster, &h.sign()).unwrap();
    issuer.hear(&w, high, &h2_end, now).unwrap();
    // The same higher-priority device can start a new, independent turn
    // after its departure. A permanently hidden account would be wrong.
    let later = Duration::from_secs(120);
    let rejoin = h.join(&w, &mut issuer, 5, later);
    for (reader, order) in [
        (13, vec![2, 3, 0, 1]),
        (16, tc.draw(gs::permutations(&[0usize, 1, 2, 3]))),
    ] {
        let mut observer = prepare(reader);
        for proof in tc.draw(gs::permutations(&[0usize, 1])) {
            observer.hear(&w, 4, &stale[proof], NOW).unwrap();
        }
        observer.hear(&w, 4, &h1, NOW).unwrap();
        observer.hear(&w, 4, &h1_end, NOW).unwrap();
        assert_eq!(participant(&w, &observer), None);
        let mut deferred = Vec::new();
        for i in order {
            let proof = [&g2, &g2_end, &h2, &h2_end][i];
            match observer.hear(&w, 4, proof, now) {
                Ok(true) => {}
                Err(Error::MissingProof(_)) => deferred.push((i, proof)),
                _ => panic!("unexpected result for {i}"),
            }
            if tc.draw(gs::booleans()) {
                observer.room.compact();
            }
            assert!(
                ![Some(endpoint(low)), Some(endpoint(last))].contains(&participant(&w, &observer))
            );
        }
        // The new admission needs g2_end and its leave needs the admission.
        deferred.sort_by_key(|&(i, _)| i);
        for (_, proof) in deferred {
            observer.hear(&w, 4, proof, now).unwrap();
            assert!(
                ![Some(endpoint(low)), Some(endpoint(last))].contains(&participant(&w, &observer))
            );
        }
        assert_eq!(participant(&w, &observer), None);
        observer.hear(&w, 4, &rejoin, later).unwrap();
        assert_eq!(participant(&w, &observer), Some(endpoint(high)));
    }
}

#[hegel::test(test_cases = 64)]
fn withdrawing_a_hidden_branch_does_not_end_a_later_sibling(tc: TestCase) {
    let w = World::new(18);
    let mut devices = [10, 247];
    devices.sort_by_key(|&n| w.roster.active(&endpoint(n)).unwrap().device);
    let [middle, low] = devices;
    let mut top = w.node(7);
    let mut issuer = w.node(4);
    let guest = issuer.join(&w, &mut top, 1, NOW);
    let initial = top.room.leave(&w.roster, &top.sign()).unwrap();
    issuer.hear(&w, 7, &initial, NOW).unwrap();
    let prepare = |n| {
        let mut node = w.node(n);
        node.hear(&w, 7, &guest, NOW).unwrap();
        node.hear(&w, 7, &initial, NOW).unwrap();
        node
    };
    let mut displaced = prepare(middle);
    let hidden = displaced.join(&w, &mut prepare(4), 3, NOW);
    let tenure = displaced.room.local_tenure(&w.roster).unwrap();
    let winning = top.join(&w, &mut issuer, 4, NOW);
    displaced.hear(&w, 7, &winning, NOW).unwrap();
    assert_eq!(participant(&w, &displaced), Some(endpoint(7)));
    let end = top.room.leave(&w.roster, &top.sign()).unwrap();
    let mut active = prepare(low);
    active.hear(&w, 7, &winning, NOW).unwrap();
    for node in [&mut issuer, &mut active, &mut displaced] {
        node.hear(&w, 7, &end, NOW).unwrap();
    }
    let fresh = active.join(&w, &mut issuer, 2, NOW);
    displaced.hear(&w, 4, &fresh, NOW).unwrap();
    assert_eq!(participant(&w, &displaced), Some(endpoint(low)));
    let late = displaced
        .room
        .leave_tenure(&w.roster, &displaced.sign(), tenure)
        .unwrap();
    assert_eq!(participant(&w, &displaced), Some(endpoint(low)));

    for n in [13, 16] {
        let mut reader = prepare(n);
        reader.hear(&w, 7, &winning, NOW).unwrap();
        let mut applied = [false; 4];
        let mut order = tc.draw(gs::permutations(&[0usize, 1, 2, 3]));
        let i = order.iter().position(|&i| i == 3).unwrap();
        let j = order.iter().position(|&i| i == 0).unwrap();
        if i < j {
            order.swap(i, j);
        }
        let id = |update: &Update| match update {
            Update::Withdrawal(r) => r.verified_id(&w.roster).unwrap(),
            _ => unreachable!(),
        };
        let mut missing = false;
        let mut initial_retained = true;
        for i in order {
            let result = reader.hear(&w, 4, [&hidden, &end, &fresh, &late][i], NOW);
            let needed = match i {
                0 if !initial_retained => Some(id(&initial)),
                2 if !applied[1] => Some(id(&end)),
                3 if !applied[0] => Some(tenure),
                _ => None,
            };
            if let Some(parent) = needed {
                assert_eq!(result, Err(Error::MissingProof(parent)));
                missing = true;
            } else {
                result.unwrap();
                applied[i] = true;
            }
            if tc.draw(gs::booleans()) {
                reader.room.compact();
                initial_retained = !applied[1] || applied[0];
            }
            let expected = if !applied[1] {
                Some(endpoint(7))
            } else {
                applied[2].then(|| endpoint(low))
            };
            assert_eq!(participant(&w, &reader), expected, "{applied:?}");
        }
        if missing {
            super::gossiping::exchange(&w, &displaced, &mut reader, Duration::from_secs(60));
        }
        assert_eq!(participant(&w, &reader), Some(endpoint(low)));
        assert_eq!(reader.room.digest(), displaced.room.digest());
    }
}

#[test]
fn alternating_siblings_keep_the_exact_previous_turn_only_while_cited() {
    let w = World::new(15);
    let (mut a, mut b, mut issuer) = (w.node(7), w.node(10), w.node(4));
    let sponsor = issuer.join(&w, &mut a, 1, NOW);
    b.hear(&w, 4, &sponsor, NOW).unwrap();
    let first = a.room.leave(&w.roster, &a.sign()).unwrap();
    issuer.hear(&w, 7, &first, NOW).unwrap();
    b.hear(&w, 7, &first, NOW).unwrap();
    let mut sizes = [None, None];
    for n in 1..=200u8 {
        let now = Duration::from_secs(15 * u64::from(n));
        let (joiner, other) = if n % 2 == 0 {
            (&mut a, &mut b)
        } else {
            (&mut b, &mut a)
        };
        let joined = joiner.join(&w, &mut issuer, if n == 42 { 255 } else { n }, now);
        let end = joiner.room.leave(&w.roster, &joiner.sign()).unwrap();
        issuer.hear(&w, joiner.endpoint, &end, now).unwrap();
        for proof in [&joined, &end] {
            other.hear(&w, joiner.endpoint, proof, now).unwrap();
        }
        for node in [&mut a, &mut b, &mut issuer] {
            node.room.compact();
            assert_eq!(participant(&w, node), None);
        }
        assert_eq!(a.room.digest(), issuer.room.digest());
        assert_eq!(b.room.digest(), issuer.room.digest());
        if n >= 190 {
            let size = signed_size(&issuer.room);
            assert_eq!(*sizes[usize::from(n % 2)].get_or_insert(size), size);
        }
    }
    super::gossiping::cold_reader(&w, &issuer, 16);
    assert_eq!(signed_size(&issuer.room), (16, 5_275));
}

// Both issuers know the original caller left. Neither knows about the
// other partition's new claim. Use certificate order, not proposal order,
// as the oracle for two different devices of the same account.
#[hegel::test(test_cases = 32)]
fn a_crashed_loser_cannot_return_as_a_ghost_after_the_winner_leaves(tc: TestCase) {
    let w = World::new(18);
    let mut root = w.node(7);
    let mut one = w.node(4);
    let mut two = w.node(13);
    let first = one.join(&w, &mut root, 1, NOW);
    let second = two.join(&w, &mut root, 2, NOW);
    let leave = root.room.leave(&w.roster, &root.sign()).unwrap();
    let prepare = |n| {
        let mut node = w.node(n);
        for update in [&first, &second, &leave] {
            node.hear(&w, 7, update, NOW).unwrap();
        }
        node
    };
    let mut devices = [10, 247];
    devices.sort_by_key(|&n| w.roster.active(&endpoint(n)).unwrap().device);
    let [high, low] = devices;
    let (mut winner, mut loser) = (prepare(high), prepare(low));
    let (mut left, mut right) = (prepare(4), prepare(13));
    if tc.draw(gs::booleans()) {
        std::mem::swap(&mut left, &mut right);
    }
    let winning = winner.join(&w, &mut left, 3, NOW);
    let losing = loser.join(&w, &mut right, 4, NOW);
    let pinned = loser.room.local_tenure(&w.roster).unwrap();
    let end = winner.room.leave(&w.roster, &winner.sign()).unwrap();
    left.hear(&w, high, &end, NOW).unwrap();
    left.room.compact();
    // No withdrawal ever arrives from the losing device in this replica.
    left.hear(&w, low, &losing, NOW).unwrap();
    assert_eq!(participant(&w, &left), None);
    right.hear(&w, high, &winning, NOW).unwrap();
    assert_eq!(participant(&w, &right), Some(endpoint(high)));
    if tc.draw(gs::booleans()) {
        right.room.compact();
    }
    right.hear(&w, high, &end, NOW).unwrap();
    assert_eq!(participant(&w, &right), None);
    left.room.compact();
    right.room.compact();
    assert_eq!(left.room.digest(), right.room.digest());
    assert_eq!(left.room.terminal_counts(), (2, 0, 2));
    assert_eq!(left.room.terminal_counts(), right.room.terminal_counts());
    for reader in [&left, &right] {
        assert_eq!(reader.room.tenures.len(), 5);
        assert_eq!(reader.room.inventory().len(), 6);
    }

    let mut call = Call::default();
    for event in [
        Event::Join,
        Event::SeatConfirmed,
        Event::RouteChanged(Route::Headphones),
        Event::Unmute,
    ] {
        let _ = call.step(call.generation(), event, NOW);
    }
    let Phase::Preparing(mic) = call.phase() else {
        panic!()
    };
    let generation = call.generation();
    assert_eq!(
        call.step(generation, Event::MicReady(mic), NOW),
        [Effect::OpenCapture(mic)]
    );
    // No remote transition can reach the partitioned endpoint yet.
    assert_eq!(loser.room.loss(&w.roster, pinned), None);
    assert!(call.permits_capture(mic));
    loser.hear(&w, high, &winning, NOW).unwrap();
    if tc.draw(gs::booleans()) {
        loser.hear(&w, high, &end, NOW).unwrap();
    }
    let reason = loser.room.loss(&w.roster, pinned).unwrap();
    assert_eq!(reason, EndReason::Replaced);
    assert_eq!(
        call.step(generation, Event::End(reason), NOW),
        [Effect::Close(reason)]
    );
    assert!(!call.permits_capture(mic));
    let hidden = loser
        .room
        .leave_tenure(&w.roster, &loser.sign(), pinned)
        .unwrap();
    loser.hear(&w, high, &end, NOW).unwrap();
    right.hear(&w, low, &hidden, NOW).unwrap();
    assert!(call.step(generation, Event::MicReady(mic), NOW).is_empty());
    assert_eq!(call.phase(), Phase::Idle);

    let fresh = loser.join(&w, &mut right, 5, NOW);
    assert_eq!(participant(&w, &right), Some(endpoint(low)));
    // A lagging replica receives the new request before the watermark.
    let mut behind = prepare(16);
    assert!(matches!(
        behind.hear(&w, low, &fresh, NOW),
        Err(Error::MissingProof(_))
    ));
    assert_eq!(participant(&w, &behind), None);
    behind.room.compact();
    behind.hear(&w, high, &winning, NOW).unwrap();
    behind.hear(&w, high, &end, NOW).unwrap();
    assert_eq!(participant(&w, &behind), None);
    behind.hear(&w, low, &fresh, NOW).unwrap();
    assert_eq!(participant(&w, &behind), Some(endpoint(low)));
    assert_eq!(call.phase(), Phase::Idle);
    assert!(!call.permits_capture(mic));

    // Once the higher-priority device sees this seat it cannot make
    // another independent claim here. A later call is a different root.
    winner.hear(&w, low, &fresh, NOW).unwrap();
    assert!(matches!(
        winner.room.request(&w.roster, &winner.sign(), [6; 32], NOW),
        Err(Error::Ineligible)
    ));
    let other = Evidence::start(
        &w.roster,
        endpoint(high),
        &winner.sign(),
        Audience::General,
        [8; 32],
        [9; 32],
    )
    .unwrap();
    let unrelated = Room::new(other, endpoint(high))
        .unwrap()
        .leave(&w.roster, &winner.sign())
        .unwrap();
    for order in [[&fresh, &unrelated], [&unrelated, &fresh]] {
        let mut reader = prepare(19);
        for proof in [&winning, &end] {
            reader.hear(&w, high, proof, NOW).unwrap();
        }
        for update in order {
            let result = reader.hear(&w, high, update, NOW);
            if matches!(update, Update::Withdrawal(_)) {
                assert_eq!(result, Err(Error::Invalid));
            } else {
                assert_eq!(result, Ok(true));
            }
        }
        assert_eq!(participant(&w, &reader), Some(endpoint(low)));
    }
}

#[hegel::test(test_cases = 4)]
fn hundreds_of_turns_need_only_the_last_departure_to_suppress_a_late_claim(tc: TestCase) {
    let w = World::new(15);
    let (mut caller, mut guest, mut rival) = (
        w.node(7),
        w.node(4),
        w.node(tc.draw(gs::sampled_from(&[10, 247]))),
    );
    let admission = guest.join(&w, &mut caller, 1, NOW);
    let leave = caller.room.leave(&w.roster, &caller.sign()).unwrap();
    let mut fork = w.node(4);
    for node in [&mut fork, &mut rival] {
        node.hear(&w, 7, &admission, NOW).unwrap();
        node.hear(&w, 7, &leave, NOW).unwrap();
    }
    guest.hear(&w, 7, &leave, NOW).unwrap();
    let stale = rival.join(&w, &mut fork, 2, NOW);
    let turns = tc.draw(gs::integers::<u8>().min_value(200).max_value(240));
    let stride = tc.draw(gs::integers::<u8>().min_value(1).max_value(16));
    let bounded = |node: &Node| {
        let mut expected = stored(3, 1, 0, 1); // root, sponsor, latest
        expected.paid_accounts = 1;
        assert_eq!(node.room.storage_counts(), expected);
    };
    for n in 1..=turns {
        let now = Duration::from_secs(15 * u64::from(n));
        caller.join(&w, &mut guest, if n == 42 { 255 } else { n }, now);
        let end = caller.room.leave(&w.roster, &caller.sign()).unwrap();
        guest.hear(&w, 7, &end, now).unwrap();
        caller.room.compact();
        bounded(&caller);
        if n == 200 {
            assert_eq!(signed_size(&caller.room), (8, 2_829));
            super::gossiping::cold_reader(&w, &caller, 16);
        }
        if n % stride == 0 {
            guest.room.compact();
            bounded(&guest);
        }
    }
    guest.room.compact();
    bounded(&guest);
    assert_eq!(guest.room.inventory().len(), 3); // two admissions and the last leave
    let now = Duration::from_secs(4000);
    assert!(matches!(
        guest.hear(&w, rival.endpoint, &stale, now),
        Err(Error::MissingProof(_))
    ));
    assert_eq!(participant(&w, &guest), None);
    super::gossiping::exchange(&w, &rival, &mut guest, now);
    assert_eq!(participant(&w, &guest), None);
    super::gossiping::exchange(&w, &guest, &mut rival, now);
    assert_eq!(participant(&w, &rival), None);
    assert_eq!(guest.room.digest(), rival.room.digest());
    assert!(super::gossiping::exchange(&w, &rival, &mut guest, now).is_empty());
    rival.room.compact();
    guest.room.compact();
    assert_eq!(guest.room.digest(), rival.room.digest());
    let mut expected = stored(4, 1, 0, 1); // rival origin and its two side stubs
    expected.sides = 2;
    assert_eq!(rival.room.storage_counts(), expected);
    expected.paid_accounts = 1;
    assert_eq!(guest.room.storage_counts(), expected);
    assert!(super::gossiping::exchange(&w, &guest, &mut rival, now).is_empty());
}
