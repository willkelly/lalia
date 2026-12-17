use super::*;
use crate::voice::room::gossip::{Ask, Incoming, Outgoing, Page};

pub(super) fn exchange(w: &World, from: &Node, to: &mut Node, now: Duration) -> Vec<Ask> {
    let (requests, resume) = pass(w, from, to, now, &mut Incoming::default());
    assert_eq!(resume, None);
    requests
}

fn pass(
    w: &World,
    from: &Node,
    to: &mut Node,
    now: Duration,
    incoming: &mut Incoming,
) -> (Vec<Ask>, Option<Duration>) {
    let ab = w.link(from.endpoint, to.endpoint);
    let ba = w.link(to.endpoint, from.endpoint);
    let send = w.peer(&ab, now);
    let recv = w.peer(&ba, now);
    let mut outgoing = Outgoing::default();
    let digest = outgoing.advertise(&from.room, send).unwrap();
    let mut next = incoming.advertised(&to.room, recv, digest).unwrap();
    let mut requests = Vec::new();
    let mut resume = None;
    let mut visible = to.projection(w);
    while let Some(cursor) = next {
        requests.push(cursor.ask);
        let page = outgoing.answer(&from.room, send, cursor).unwrap();
        let progress = incoming
            .receive(&mut to.room, &mut to.verifier, recv, cursor, page)
            .unwrap();
        // The driver refreshes only on a change signal, even when a
        // retirement lands but acceptance has to wait for signer credit.
        if progress.changed {
            visible = to.projection(w);
        } else {
            assert_eq!(visible, to.projection(w));
        }
        match progress.deferred {
            Some(Error::Backpressure { resume: at, .. }) => {
                assert!(at > now);
                resume = Some(at.min(resume.unwrap_or(at)));
            }
            // A later child can depend on a proof parked earlier this pass.
            Some(Error::MissingProof(parent)) if resume.is_some() => {
                assert!(requests.contains(&Ask::Statement {
                    key: parent,
                    part: 0
                }));
            }
            Some(error) => panic!("unexpected deferral: {error:?}"),
            None => {}
        }
        assert_eq!(progress.finished, progress.next.is_none());
        next = progress.next;
    }
    if resume.is_none() {
        assert!(incoming.deadline().is_none());
    }
    (requests, resume)
}

// Start with just the root. Advance virtual time only on a signer's
// credit event, and require new retained evidence before every such wait.
pub(super) fn cold_reader(w: &World, from: &Node, endpoint: u8) {
    let mut reader = w.node(endpoint);
    let mut now = NOW;
    let wanted: BTreeSet<_> = from.room.inventory().into_keys().collect();
    let mut missing = wanted.len();
    let mut incoming = Incoming::default();
    loop {
        let (_, resume) = pass(w, from, &mut reader, now, &mut incoming);
        reader.room.compact_with([&incoming].into_iter());
        let have = reader.room.inventory();
        let remaining = wanted.iter().filter(|&id| !have.contains_key(id)).count();
        assert!(remaining < missing, "cold reader stopped making progress");
        missing = remaining;
        let Some(at) = resume else { break };
        now = at;
    }
    assert_eq!(missing, 0);
    assert_eq!(reader.projection(w), from.projection(w));
    assert_eq!(reader.room.digest(), from.room.digest());
    assert!(exchange(w, from, &mut reader, now).is_empty());
}

#[hegel::test(test_cases = 32)]
fn a_delayed_move_cannot_revive_a_compacted_withdrawal(tc: TestCase) {
    let w = World::new(15);
    let target = tc.draw(gs::sampled_from(&[10, 247]));
    let (mut a, mut guest, mut partition, mut next) =
        (w.node(7), w.node(4), w.node(7), w.node(target));
    let guest_proof = guest.join(&w, &mut a, 1, NOW);
    let root_leave = a.room.leave(&w.roster, &a.sign()).unwrap();
    guest.hear(&w, 7, &root_leave, NOW).unwrap();
    let first = a.join(&w, &mut guest, 2, NOW);
    for node in [&mut partition, &mut next] {
        for proof in [&guest_proof, &root_leave, &first] {
            node.hear(&w, 4, proof, NOW).unwrap();
        }
    }
    let moved = super::merging::handover(&w, &mut partition, &mut next, 1, 8);
    partition.hear(&w, target, &moved, NOW).unwrap();
    let first_leave = a.room.leave(&w.roster, &a.sign()).unwrap();
    guest.hear(&w, 7, &first_leave, NOW).unwrap();
    let second = a.join(&w, &mut guest, 3, NOW);
    let second_leave = a.room.leave(&w.roster, &a.sign()).unwrap();
    let now = Duration::from_secs(60);
    let mut replicas = [w.node(13), w.node(16)];
    let expected = [(endpoint(4), endpoint(4))];
    for (observer, early) in replicas.iter_mut().zip([true, false]) {
        let check = |node: &Node, active| {
            let actual: Vec<_> = node
                .room
                .members(&w.roster)
                .iter()
                .map(|m| (m.seat.account(), m.seat.endpoint()))
                .collect();
            let mut seats = vec![(stable(&w.roster, 4), endpoint(4))];
            if let Some(d) = active {
                seats.push((stable(&w.roster, 7), endpoint(d)));
            }
            assert_eq!(actual, seats);
        };
        for proof in [&guest_proof, &root_leave, &first] {
            observer.hear(&w, 4, proof, NOW).unwrap();
        }
        check(observer, Some(7));
        if early {
            observer.hear(&w, 4, &moved, NOW).unwrap();
            check(observer, Some(target));
        }
        for (proof, active) in [
            (&first_leave, None),
            (&second, Some(7)),
            (&second_leave, None),
        ] {
            observer.hear(&w, 4, proof, NOW).unwrap();
            if tc.draw(gs::booleans()) {
                observer.room.compact();
            }
            check(observer, active);
        }
        observer.room.compact();
        let Update::Admission { confirmation, .. } = &first else {
            panic!()
        };
        let parent = confirmation.authenticate(&w.roster).unwrap().id();
        // The newer independent claim supersedes the entire old branch
        // even when the move arrived first. Neither its parent nor its
        // withdrawal needs to stay in memory.
        assert!(observer.room.frontier(parent).is_none());
        assert_eq!(observer.room.terminal_counts(), (1, 0, 1));
        let digest = observer.room.digest();
        // Re-establishing the missing parent must not grant the delayed
        // successor even a transient seat before the leave is repeated.
        if tc.draw(gs::booleans()) {
            exchange(&w, &partition, observer, now);
        } else {
            assert_eq!(observer.hear(&w, 4, &first, now), Ok(true));
            check(observer, None);
            assert_eq!(observer.hear(&w, 4, &moved, now), Ok(true));
        }
        check(observer, None);
        assert_eq!(observer.room.digest(), digest);
        assert_eq!(observer.hear(&w, 4, &first_leave, now), Ok(true));
        observer.room.compact();
        assert_eq!(observer.room.digest(), digest);
        assert_eq!(observer.room.terminal_counts(), (1, 0, 1));
        check(observer, None);
    }
    assert_eq!(replicas[0].projection(&w), replicas[1].projection(&w));
    assert_eq!(replicas[0].room.digest(), replicas[1].room.digest());
    for mut observer in replicas {
        let mut reader = w.node(if observer.endpoint == 13 { 16 } else { 13 });
        exchange(&w, &observer, &mut reader, now);
        assert_eq!(observer.projection(&w), expected);
        assert_eq!(reader.projection(&w), expected);
        assert_eq!(observer.room.digest(), reader.room.digest());
        // The mover only knew the other partition's history.
        let mut mover = w.node(target);
        exchange(&w, &partition, &mut mover, now);
        exchange(&w, &reader, &mut mover, now);
        assert_eq!(mover.projection(&w), expected);
        assert!(exchange(&w, &mover, &mut observer, now).is_empty());
    }
}

#[test]
fn a_deferred_parent_skips_its_child_but_not_an_independent_admission() {
    let w = World::new(18);
    let (mut a, mut b, mut child, mut reader, mut other) =
        (w.node(7), w.node(4), w.node(13), w.node(16), w.node(19));
    let parent = b.join(&w, &mut a, 1, NOW);
    child.hear(&w, 4, &parent, NOW).unwrap();
    let admitted = child.join(&w, &mut b, 2, NOW);
    a.hear(&w, 13, &admitted, NOW).unwrap();
    let _ = other.join(&w, &mut a, 3, NOW);
    // Another device history at exactly the same ordinal is already
    // retired. Its ordinal cannot tell us the new proof's prefix.
    let mut duplicate = w.node(4);
    let old = duplicate.join(&w, &mut w.node(7), 4, NOW);
    reader.hear(&w, 4, &old, NOW).unwrap();
    let leave = duplicate.room.leave(&w.roster, &duplicate.sign()).unwrap();
    reader.hear(&w, 4, &leave, NOW).unwrap();
    for n in 0..3 {
        let root = Evidence::start(
            &w.roster,
            endpoint(4),
            &key(5),
            Audience::General,
            [n; 32],
            [11; 32],
        )
        .unwrap();
        reader
            .verifier
            .verify(&w.roster, root.author(), root.wire(), &[], NOW)
            .unwrap();
    }
    let ab = w.link(7, 16);
    let ba = w.link(16, 7);
    let mut send = Outgoing::default();
    let mut recv = Incoming::default();
    let digest = send.advertise(&a.room, w.peer(&ab, NOW)).unwrap();
    let mut next = recv
        .advertised(&reader.room, w.peer(&ba, NOW), digest)
        .unwrap();
    let mut fetched = vec![];
    let mut deferred = vec![];
    while let Some(cursor) = next {
        if let Ask::Statement { key, part: 0 } = cursor.ask {
            fetched.push(key);
        }
        let page = send.answer(&a.room, w.peer(&ab, NOW), cursor).unwrap();
        let progress = recv
            .receive(
                &mut reader.room,
                &mut reader.verifier,
                w.peer(&ba, NOW),
                cursor,
                page,
            )
            .unwrap();
        deferred.extend(progress.deferred);
        next = progress.next;
    }
    let id = |proof: &Update| {
        let Update::Admission { confirmation, .. } = proof else {
            panic!()
        };
        confirmation.authenticate(&w.roster).unwrap().id()
    };
    assert_eq!(fetched.len(), 3);
    assert!(
        fetched
            .windows(2)
            .any(|pair| pair == [id(&admitted), id(&parent)])
    );
    assert_eq!(
        deferred,
        [Error::Backpressure {
            account: stable(&w.roster, 4),
            resume: Duration::from_secs(15)
        }]
    );
    assert_eq!(
        reader.projection(&w),
        [(endpoint(7), endpoint(7)), (endpoint(19), endpoint(7))]
    );
    exchange(&w, &a, &mut reader, Duration::from_secs(15));
    assert_eq!(reader.projection(&w).len(), 3);
}

#[test]
fn a_stalled_incoming_pass_cannot_pin_an_old_admission() {
    let w = World::new(12);
    let (mut a, mut b) = (w.node(7), w.node(4));
    let first = b.join(&w, &mut a, 1, NOW);
    let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
    a.hear(&w, 4, &leave, NOW).unwrap();
    let mut incoming = Incoming::default();
    let link = w.link(7, 13);
    incoming
        .advertised(&a.room, w.peer(&link, NOW), [0; 32])
        .unwrap()
        .unwrap();
    let _ = b.join(&w, &mut a, 2, NOW);
    let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
    a.hear(&w, 4, &leave, NOW).unwrap();
    let Update::Admission { confirmation, .. } = first else {
        panic!()
    };
    let old = confirmation.authenticate(&w.roster).unwrap().id();
    a.room.compact();
    assert!(incoming.deadline().is_some());
    assert!(a.room.frontier(old).is_none());
}

#[test]
fn a_silent_reader_releases_compacted_proofs_at_its_own_deadline() {
    let w = World::new(12);
    let (mut a, mut b) = (w.node(7), w.node(4));
    let old = {
        let Update::Admission { confirmation, .. } = b.join(&w, &mut a, 1, NOW) else {
            panic!()
        };
        Arc::downgrade(&confirmation.wire)
    };
    let link = w.link(7, 13);
    let mut send = Outgoing::default();
    let digest = send.advertise(&a.room, w.peer(&link, NOW)).unwrap();
    let mut reader = Incoming::default();
    let ask = reader
        .advertised(&w.node(13).room, w.peer(&w.link(13, 7), NOW), digest)
        .unwrap()
        .unwrap();
    let first = send.deadline().unwrap();
    let later = first - Duration::from_secs(1);
    send.answer(&a.room, w.peer(&link, later), ask).unwrap();
    let renewed = send.deadline().unwrap();
    assert!(renewed > first);

    let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
    a.hear(&w, 4, &leave, later).unwrap();
    b.join(&w, &mut a, 2, later);
    let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
    a.hear(&w, 4, &leave, later).unwrap();
    drop(b);
    a.room.compact();
    send.expire(first);
    assert!(old.upgrade().is_some());
    send.expire(renewed);
    assert!(old.upgrade().is_none());
    assert!(send.deadline().is_none());
    assert!(matches!(
        send.answer(&a.room, w.peer(&link, renewed), ask),
        Ok(Page::Gone)
    ));
    assert_ne!(
        send.advertise(&a.room, w.peer(&link, renewed)).unwrap(),
        digest
    );
}

#[hegel::test(test_cases = 20)]
fn different_compaction_and_delivery_histories_eventually_stop_all_pages(tc: TestCase) {
    let w = World::new(18);
    let (mut a, mut b, mut c, mut d) = (w.node(7), w.node(4), w.node(13), w.node(16));
    let mut delivered = vec![];
    for n in 0..8 {
        let now = Duration::from_secs(15 * n);
        let proof = b.join(&w, &mut a, u8::try_from(n).unwrap(), now);
        let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
        a.hear(&w, 4, &leave, now).unwrap();
        delivered.push((proof, leave));
        if tc.draw(gs::booleans()) {
            a.room.compact();
        }
    }
    while !delivered.is_empty() {
        let i = tc.draw(gs::integers::<usize>().max_value(delivered.len() - 1));
        let (proof, leave) = delivered.swap_remove(i);
        let now = Duration::from_secs(15 * u64::try_from(8 - delivered.len()).unwrap());
        c.hear(&w, 7, &proof, now).unwrap();
        c.hear(&w, 7, &leave, now).unwrap();
        if tc.draw(gs::booleans()) {
            c.room.compact();
        }
    }
    assert_eq!(a.room.digest(), c.room.digest());
    a.room.compact();
    c.room.compact();
    assert_eq!(c.room.inventory().len(), 2);
    for node in [&a, &c] {
        assert_eq!(node.room.tenures.len(), 2); // root and latest admission
        assert_eq!(node.room.terminal_counts(), (1, 0, 1));
        assert!(node.room.sides.is_empty() && node.room.queued.is_empty());
    }
    let now = Duration::from_secs(180);
    assert!(exchange(&w, &c, &mut a, now).is_empty());
    assert!(exchange(&w, &a, &mut c, now).is_empty());
    assert!(!exchange(&w, &a, &mut d, now).is_empty());
    assert_eq!(a.room.digest(), d.room.digest());
    assert!(exchange(&w, &d, &mut c, now).is_empty());
}

#[test]
fn a_retired_issuer_proof_remains_reachable_for_an_active_child() {
    let w = World::new(15);
    let (mut a, mut b, mut c, mut d) = (w.node(7), w.node(4), w.node(13), w.node(16));
    let first = b.join(&w, &mut a, 1, NOW);
    c.hear(&w, 4, &first, NOW).unwrap();
    let child = c.join(&w, &mut b, 2, NOW);
    a.hear(&w, 13, &child, NOW).unwrap();
    for n in 2..6 {
        let now = Duration::from_secs(15 * n);
        let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
        a.hear(&w, 4, &leave, now).unwrap();
        let _ = b.join(&w, &mut a, u8::try_from(n).unwrap(), now);
        a.room.compact();
    }
    let asks = exchange(&w, &a, &mut d, Duration::from_secs(120));
    assert!(
        asks.iter()
            .any(|a| matches!(a, Ask::Statement { part: 2, .. }))
    );
    assert_eq!(a.projection(&w), d.projection(&w));
    assert_eq!(a.room.digest(), d.room.digest());
}

#[test]
fn a_second_link_can_compact_an_issuer_while_its_child_is_in_flight() {
    let w = World::new(15);
    let (mut host, mut issuer, mut child, mut reader) =
        (w.node(7), w.node(4), w.node(13), w.node(16));
    let old = issuer.join(&w, &mut host, 1, NOW);
    reader.hear(&w, 4, &old, NOW).unwrap();
    child.hear(&w, 4, &old, NOW).unwrap();
    let issued = child.join(&w, &mut issuer, 2, NOW);
    host.hear(&w, 13, &issued, NOW).unwrap();
    let mut later = Vec::new();
    for n in 3..=4 {
        let leave = issuer.room.leave(&w.roster, &issuer.sign()).unwrap();
        host.hear(&w, 4, &leave, NOW).unwrap();
        later.push(leave);
        later.push(issuer.join(&w, &mut host, n, NOW));
    }
    host.room.compact();
    let ab = w.link(7, 16);
    let ba = w.link(16, 7);
    let mut send = Outgoing::default();
    let mut recv = Incoming::default();
    let digest = send.advertise(&host.room, w.peer(&ab, NOW)).unwrap();
    let mut next = recv
        .advertised(&reader.room, w.peer(&ba, NOW), digest)
        .unwrap();
    // The other link supplies newer turns but not the dependent child.
    // With no further changes there will be no other advertisement.
    for proof in &later {
        reader.hear(&w, 4, proof, NOW).unwrap();
    }
    reader.room.compact();
    let Update::Admission { confirmation, .. } = old else {
        panic!()
    };
    let parent = confirmation.authenticate(&w.roster).unwrap().id();
    assert!(reader.room.frontier(parent).is_none());
    while let Some(cursor) = next {
        let page = send.answer(&host.room, w.peer(&ab, NOW), cursor).unwrap();
        let progress = recv
            .receive(
                &mut reader.room,
                &mut reader.verifier,
                w.peer(&ba, NOW),
                cursor,
                page,
            )
            .unwrap();
        assert_eq!(progress.deferred, None);
        // Let the other link finish a pass after every single page.
        // Once refetched, the issuer must survive until we use it.
        reader.room.compact_with([&recv].into_iter());
        next = progress.next;
    }
    reader.room.compact();
    assert_eq!(reader.projection(&w), host.projection(&w));
    assert_eq!(reader.room.digest(), digest);
}

#[test]
fn a_superseded_terminal_survives_a_credit_stop_only_for_its_historical_issuer() {
    let w = World::new(15);
    let (mut a, mut b, mut host, mut child, mut reader) =
        (w.node(7), w.node(10), w.node(4), w.node(13), w.node(16));
    let sponsor = host.join(&w, &mut a, 1, NOW);
    let first = a.room.leave(&w.roster, &a.sign()).unwrap();
    host.hear(&w, 7, &first, NOW).unwrap();
    for node in [&mut b, &mut child] {
        for proof in [&sponsor, &first] {
            node.hear(&w, 4, proof, NOW).unwrap();
        }
    }
    let old = b.join(&w, &mut host, 2, NOW);
    child.hear(&w, 4, &old, NOW).unwrap();
    let issued = child.join(&w, &mut b, 3, NOW);
    host.hear(&w, 13, &issued, NOW).unwrap();
    let left = b.room.leave(&w.roster, &b.sign()).unwrap();
    host.hear(&w, 10, &left, NOW).unwrap();
    let newer = a.join(&w, &mut host, 4, NOW);
    let second = a.room.leave(&w.roster, &a.sign()).unwrap();
    host.hear(&w, 7, &second, NOW).unwrap();
    for proof in [&newer, &second] {
        b.hear(&w, 4, proof, NOW).unwrap();
    }
    let recent = b.join(&w, &mut host, 5, NOW);
    let end = b.room.leave(&w.roster, &b.sign()).unwrap();
    host.hear(&w, 10, &end, NOW).unwrap();
    let current = b.join(&w, &mut host, 6, NOW);
    for proof in [&sponsor, &newer, &second, &recent, &end, &current] {
        reader.hear(&w, 4, proof, NOW).unwrap();
    }
    // Spend the fourth shared sibling credit in a different room.
    let other = Evidence::start(
        &w.roster,
        endpoint(7),
        &key(8),
        Audience::General,
        [9; 32],
        [8; 32],
    )
    .unwrap();
    reader
        .verifier
        .verify(&w.roster, other.author(), other.wire(), &[], NOW)
        .unwrap();
    host.room.compact();
    let Update::Withdrawal(first) = first else {
        unreachable!()
    };
    let id = first.verified_id(&w.roster).unwrap();
    let ask = Ask::Statement { key: id, part: 0 };
    let baseline = reader.room.digest();
    let mut incoming = Incoming::default();
    let (requests, resume) = pass(&w, &host, &mut reader, NOW, &mut incoming);
    assert_eq!(resume, Some(Budget::PERIOD));
    assert!(requests.contains(&ask));
    reader.room.compact_with([&incoming].into_iter());
    assert_eq!(reader.room.digest(), baseline);
    assert!(!reader.room.inventory().contains_key(&id));
    let (requests, resume) = pass(&w, &host, &mut reader, Budget::PERIOD, &mut incoming);
    assert!(!requests.contains(&ask));
    assert_eq!(resume, None);
    reader.room.compact();
    assert!(reader.room.inventory().contains_key(&id));
    assert_eq!(reader.room.digest(), host.room.digest());
    assert_eq!(reader.projection(&w), host.projection(&w));
}

#[test]
fn cold_reader_reaches_a_child_of_an_entirely_superseded_move_chain() {
    let w = World::new(15);
    let (mut a, mut b, mut host, mut child, mut reader) =
        (w.node(7), w.node(10), w.node(13), w.node(4), w.node(16));
    let sponsor = host.join(&w, &mut a, 1, NOW);
    reader.hear(&w, 13, &sponsor, NOW).unwrap();
    for n in 1..=6 {
        let (from, to) = if n % 2 == 1 {
            (&mut a, &mut b)
        } else {
            (&mut b, &mut a)
        };
        let now = Duration::from_secs(15 * n);
        let moved = super::merging::handover(&w, from, to, n, u8::try_from(n).unwrap());
        from.hear(&w, to.endpoint, &moved, now).unwrap();
        host.hear(&w, to.endpoint, &moved, now).unwrap();
        child.hear(&w, to.endpoint, &moved, now).unwrap();
    }
    let now = Duration::from_secs(120);
    let admitted = child.join(&w, &mut a, 7, now);
    host.hear(&w, 4, &admitted, now).unwrap();
    let end = a.room.leave(&w.roster, &a.sign()).unwrap();
    host.hear(&w, 7, &end, now).unwrap();
    // Only the child needs the old issuer now. The reader already
    // knows the two newer claims and the intervening withdrawal.
    let first = a.join(&w, &mut host, 8, now);
    let leave = a.room.leave(&w.roster, &a.sign()).unwrap();
    host.hear(&w, 7, &leave, now).unwrap();
    let last = a.join(&w, &mut host, 9, now);
    for update in [&first, &leave, &last] {
        reader.hear(&w, 13, update, now).unwrap();
    }
    host.room.compact();
    reader.room.compact();
    let current = reader.projection(&w);
    let digest = reader.room.digest();
    let baseline = reader.room.tenures.len();
    let mut incoming = Incoming::default();
    let mut now = Duration::from_secs(180);
    // Silence releases the historical proofs without starting a new pass.
    let (_, resume) = pass(&w, &host, &mut reader, now, &mut incoming);
    assert!(resume.is_some());
    reader.room.compact_with([&incoming].into_iter());
    assert_eq!(reader.room.tenures.len(), baseline + 4);
    assert!(!incoming.expire(incoming.deadline().unwrap()));
    reader.room.compact_with([&incoming].into_iter());
    assert_eq!(reader.room.tenures.len(), baseline);

    now += Duration::from_secs(60);
    // Full bucket, then one move per credit. Only the last move
    // establishes the issuer of the child's admission.
    for moves in 4..=6 {
        let (_, resume) = pass(&w, &host, &mut reader, now, &mut incoming);
        reader.room.compact_with([&incoming].into_iter());
        if moves == 6 {
            assert_eq!(resume, None);
        } else {
            assert_eq!(reader.room.tenures.len(), baseline + moves);
            assert_eq!(reader.projection(&w), current);
            assert_eq!(reader.room.digest(), digest);
            now = resume.unwrap();
        }
    }
    assert_eq!(reader.projection(&w), host.projection(&w));
    assert_eq!(reader.room.digest(), host.room.digest());
    assert!(exchange(&w, &host, &mut reader, now).is_empty());
}

#[test]
fn a_gone_snapshot_keeps_one_refresh_at_the_original_reader_deadline() {
    let w = World::new(12);
    let (mut host, mut guest, mut reader) = (w.node(7), w.node(4), w.node(13));
    guest.join(&w, &mut host, 1, NOW);
    let ab = w.link(7, 13);
    let ba = w.link(13, 7);
    let mut send = Outgoing::default();
    let mut recv = Incoming::default();
    let digest = send.advertise(&host.room, w.peer(&ab, NOW)).unwrap();
    let later = Duration::from_secs(10);
    let ask = recv
        .advertised(&reader.room, w.peer(&ba, later), digest)
        .unwrap()
        .unwrap();
    let due = recv.deadline().unwrap();
    let gone = send
        .answer(&host.room, w.peer(&ab, crate::voice::TIMEOUT), ask)
        .unwrap();
    let peer = w.peer(&ba, crate::voice::TIMEOUT);
    let p = recv
        .receive(&mut reader.room, &mut reader.verifier, peer, ask, gone)
        .unwrap();
    assert!(p.finished && p.next.is_none() && !p.changed);
    assert_eq!(p.deferred, Some(Error::Expired));
    assert_eq!(recv.deadline(), Some(due));
    assert!(!recv.expire(peer.now));
    assert!(recv.expire(due));
    assert!(!recv.expire(due));
    assert_eq!(recv.deadline(), None);
}

#[test]
fn cursor_is_link_and_digest_bound_and_stale_pages_cannot_extend_a_deadline() {
    let w = World::new(12);
    let (mut a, mut b, mut c) = (w.node(7), w.node(4), w.node(13));
    let _ = b.join(&w, &mut a, 1, NOW);
    let ab = w.link(7, 13);
    let ba = w.link(13, 7);
    let mut send = Outgoing::default();
    let digest = send.advertise(&a.room, w.peer(&ab, NOW)).unwrap();
    let mut recv = Incoming::default();
    let ask = recv
        .advertised(&c.room, w.peer(&ba, NOW), digest)
        .unwrap()
        .unwrap();
    let due = recv.deadline().unwrap();
    let page = send.answer(&a.room, w.peer(&ab, NOW), ask).unwrap();
    let p = recv
        .receive(&mut c.room, &mut c.verifier, w.peer(&ba, NOW), ask, page)
        .unwrap();
    let fetch = p.next.unwrap();
    let late = w.peer(&ba, Duration::from_secs(29));
    let dup = send.answer(&a.room, w.peer(&ab, NOW), ask).unwrap();
    assert!(
        recv.receive(&mut c.room, &mut c.verifier, late, ask, dup)
            .unwrap()
            .next
            .is_none()
    );
    assert_eq!(recv.deadline(), Some(due));
    let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
    a.hear(&w, 4, &leave, NOW).unwrap();
    a.room.compact();
    assert!(matches!(
        send.answer(&a.room, w.peer(&ab, NOW), fetch),
        Ok(Page::Statement(_))
    ));
    let new = send.advertise(&a.room, w.peer(&ab, NOW)).unwrap();
    assert!(recv.advertised(&c.room, late, [8; 32]).unwrap().is_none());
    assert!(recv.advertised(&c.room, late, new).unwrap().is_none());
    let gone = send.answer(&a.room, w.peer(&ab, NOW), fetch).unwrap();
    assert!(matches!(gone, Page::Gone));
    let restart = recv
        .receive(&mut c.room, &mut c.verifier, late, fetch, gone)
        .unwrap()
        .next
        .unwrap();
    assert_eq!(restart.digest, new);
    let expiry = recv.deadline().unwrap();
    assert_eq!(
        recv.receive(
            &mut c.room,
            &mut c.verifier,
            w.peer(&ba, expiry),
            restart,
            Page::Gone
        )
        .err(),
        Some(Error::Expired)
    );
    assert!(recv.deadline().is_none());
    let ask = recv
        .advertised(&c.room, w.peer(&ba, expiry), digest)
        .unwrap()
        .unwrap();
    let replacement = Link::new([77; 32], endpoint(13), endpoint(7), 1200);
    assert_eq!(
        recv.receive(
            &mut c.room,
            &mut c.verifier,
            w.peer(&replacement, expiry),
            ask,
            Page::Gone
        )
        .err(),
        Some(Error::Ineligible)
    );
    assert!(recv.deadline().is_none());
}

#[test]
fn paged_opaque_requirements_are_authenticated_but_never_seated() {
    let w = World::new(12);
    let (mut a, mut c) = (w.node(7), w.node(13));
    for n in 0..35 {
        let wire = signed::sign(
            "voiceConfirm",
            &[
                bytes(&w.root.id()),
                Array(vec![Unsigned(n)]),
                Array(vec![Text("future".into())]),
                Map(vec![]),
            ],
            &[&key(5)],
        )
        .unwrap();
        let record = Record {
            author: Author::of(&Seat::current(&w.roster, endpoint(4), [1; 32]).unwrap()),
            wire: wire.into(),
        };
        a.hear(&w, 4, &Update::Opaque(record), Duration::from_secs(n * 15))
            .unwrap();
    }
    let ab = w.link(7, 13);
    let ba = w.link(13, 7);
    let mut send = Outgoing::default();
    let mut recv = Incoming::default();
    let digest = send.advertise(&a.room, w.peer(&ab, NOW)).unwrap();
    let mut next = recv.advertised(&c.room, w.peer(&ba, NOW), digest).unwrap();
    let mut now = NOW;
    let mut ranges = 0;
    while let Some(cursor) = next {
        if matches!(cursor.ask, Ask::Range(_)) {
            ranges += 1;
        }
        let page = send.answer(&a.room, w.peer(&ab, now), cursor).unwrap();
        let progress = recv
            .receive(&mut c.room, &mut c.verifier, w.peer(&ba, now), cursor, page)
            .unwrap();
        assert_eq!(progress.deferred, None);
        next = progress.next;
        now += Duration::from_secs(15);
    }
    assert_eq!(ranges, 2);
    assert_eq!(a.room.digest(), c.room.digest());
    assert_eq!(c.projection(&w).len(), 1);
}

#[hegel::test(test_cases = 12)]
fn gossip_preserves_the_same_historical_sides_across_removal_and_handover(tc: TestCase) {
    let mut w = World::new(18);
    let (mut a, mut b, mut replacement, mut reader) =
        (w.node(7), w.node(13), w.node(10), w.node(16));
    let admission = b.join(&w, &mut a, 1, NOW);
    let side = b.contact(&w, 7, tc.draw(gs::booleans()), NOW).unwrap();
    a.hear(&w, 13, &side, NOW).unwrap();
    let future = Record::sign(
        w.root.id(),
        "voiceFuture",
        &b.room.own(&w.roster).unwrap().seat,
        &b.sign(),
        vec![],
    )
    .unwrap();
    a.hear(&w, 13, &Update::Opaque(future), NOW).unwrap();
    let before = tc.draw(gs::booleans());
    if before {
        exchange(&w, &a, &mut reader, NOW);
        assert_eq!(reader.room.inventory().len(), 3);
    }
    let revision = w.roster.active(&endpoint(13)).unwrap().account;
    w.roster = w.roster.remove(&key(3), revision, &[]).unwrap();
    a.room.refresh(&w.roster);
    reader.room.refresh(&w.roster);
    if !before {
        exchange(&w, &a, &mut reader, NOW);
    }
    assert_eq!(reader.projection(&w), [(endpoint(7), endpoint(7))]);
    assert_eq!(reader.room.inventory().len(), 2);
    assert!(exchange(&w, &a, &mut reader, NOW).is_empty());
    replacement.hear(&w, 7, &admission, NOW).unwrap();
    let change = super::merging::handover(&w, &mut a, &mut replacement, 1, 2);
    a.hear(&w, 10, &change, NOW).unwrap();
    if tc.draw(gs::booleans()) {
        a.room.compact();
    }
    exchange(&w, &a, &mut reader, NOW);
    reader.room.compact();
    // Only the new host survives. The retired host's contact is gone;
    // the removed guest proof, retirement and acceptance remain.
    let Update::Admission { confirmation, .. } = admission else {
        panic!()
    };
    let Update::Replacement {
        acceptance,
        retirement,
    } = change
    else {
        panic!()
    };
    let expected: BTreeSet<_> = [confirmation, acceptance, retirement]
        .iter()
        .map(|r| r.authenticate(&w.roster).unwrap().id())
        .collect();
    assert_eq!(
        reader.room.inventory().into_keys().collect::<BTreeSet<_>>(),
        expected
    );
    assert_eq!(reader.projection(&w), [(endpoint(10), endpoint(10))]);
    assert!(exchange(&w, &reader, &mut a, NOW).is_empty());
}

#[test]
fn forged_detached_heads_spend_the_supplier_budget_across_all_proof_kinds() {
    let mut w = World::new(201);
    let (mut a, mut b, mut successor) = (w.node(7), w.node(4), w.node(10));
    let admission = b.join(&w, &mut a, 1, NOW);
    let replacement = super::merging::handover(&w, &mut a, &mut successor, 1, 8);
    let heads = w.roster.history_frontier();
    w.roster = w.roster.invite(&key(5), account(204)).unwrap();
    let wrong = w.roster.history_frontier();
    let mut reader = w.node(13);
    let link = w.link(13, 16);
    let relay = w.peer(&link, NOW);
    let root = |v: &mut Verifier, peer, heads: &[Id]| {
        v.recover(peer, w.root.author(), w.root.wire(), heads)
            .map(|proof| proof.id())
    };
    for update in [&admission, &replacement] {
        assert_eq!(
            reader
                .room
                .receive(&mut reader.verifier, relay, update, &wrong),
            Err(Error::Invalid)
        );
    }
    for _ in 0..2 {
        assert_eq!(
            root(&mut reader.verifier, relay, &wrong),
            Err(Error::Invalid)
        );
    }
    assert_eq!(
        root(&mut reader.verifier, relay, &heads),
        Err(Error::Backpressure {
            account: stable(&w.roster, 16),
            resume: Duration::from_secs(15),
        })
    );
    // A different supplier can still deliver the real proofs immediately.
    let debt = |verifier: &mut Verifier, device| {
        verifier.budget(&w.roster, stable(&w.roster, device)).debt
    };
    for signer in [4, 7] {
        assert_eq!(debt(&mut reader.verifier, signer), Duration::ZERO);
    }
    let other = w.link(13, 19);
    let honest = w.peer(&other, NOW);
    assert_eq!(root(&mut reader.verifier, honest, &heads), Ok(w.root.id()));
    assert_eq!(debt(&mut reader.verifier, 7), Budget::PERIOD);
    for update in [&admission, &replacement] {
        assert_eq!(
            reader
                .room
                .receive(&mut reader.verifier, honest, update, &heads),
            Ok(true)
        );
    }
    assert_eq!(debt(&mut reader.verifier, 4), Budget::PERIOD);
    assert_eq!(debt(&mut reader.verifier, 7), Budget::PERIOD * 2);
    // All four supplier tokens survive valid relay work. Only the signer
    // pays for accepted records, even on a cached historical view.
    for _ in 0..4 {
        let account = stable(&w.roster, 19);
        reader
            .verifier
            .budget(&w.roster, account)
            .charge(account, NOW)
            .unwrap();
    }
}

#[test]
fn a_large_device_turnover_pages_the_exact_signed_prefix_and_charges_a_bad_supplier() {
    let mut devices: Vec<_> = (19..=160).step_by(3).collect();
    let mut certificates = devices.clone();
    certificates.push(7);
    let roster = with_devices(&certificates)
        .invite(&key(5), account(12))
        .unwrap();
    let mut w = World {
        root: start(&roster, Audience::General),
        roster,
        call: Call::default(),
        blocked: BTreeSet::new(),
    };
    devices.sort_by_key(|&n| w.roster.active(&endpoint(n)).unwrap().device);
    let (mut root, mut issuer, mut reader) = (w.node(7), w.node(4), w.node(13));
    let sponsor = issuer.join(&w, &mut root, 1, NOW);
    let first = root.room.leave(&w.roster, &root.sign()).unwrap();
    issuer.hear(&w, 7, &first, NOW).unwrap();
    let mut history = vec![(sponsor, NOW), (first, NOW)];
    let last = devices.pop().unwrap();
    for (index, device) in devices.into_iter().chain([last]).enumerate() {
        let mut node = w.node(device);
        for (proof, time) in &history {
            node.hear(&w, 4, proof, *time).unwrap();
        }
        let now = Duration::from_secs(15 * (index as u64 + 1));
        let proof = node.join(&w, &mut issuer, device, now);
        if device == last {
            break;
        }
        let end = node.room.leave(&w.roster, &node.sign()).unwrap();
        issuer.hear(&w, device, &end, now).unwrap();
        history.extend([(proof, now), (end, now)]);
    }
    let mut retired = w.node(13);
    for (proof, time) in history {
        reader.hear(&w, 4, &proof, time).unwrap();
        retired.hear(&w, 4, &proof, time).unwrap();
    }
    let now = Duration::from_secs(900);
    let (ab, ba) = (w.link(4, 13), w.link(13, 4));
    let mut send = Outgoing::default();
    let mut receive = Incoming::default();
    let digest = send.advertise(&issuer.room, w.peer(&ab, now)).unwrap();
    let mut next = receive
        .advertised(&reader.room, w.peer(&ba, now), digest)
        .unwrap()
        .unwrap();
    loop {
        let mut page = send.answer(&issuer.room, w.peer(&ab, now), next).unwrap();
        if let Page::Departures(items) = &mut page {
            items[0][0] ^= 1;
        }
        let result = receive.receive(
            &mut reader.room,
            &mut reader.verifier,
            w.peer(&ba, now),
            next,
            page,
        );
        if matches!(next.ask, Ask::Departures { offset: 32, .. }) {
            assert_eq!(result.err(), Some(Error::Invalid));
            break;
        }
        next = result.unwrap().next.unwrap();
    }
    assert_eq!(reader.room.members(&w.roster).len(), 1);
    let supplier = stable(&w.roster, 4);
    assert_eq!(
        reader.verifier.budget(&w.roster, supplier).debt,
        Budget::PERIOD
    );
    // A dropped frozen view cannot commit a partial prefix, or leave
    // the receiver waiting on a cursor that can no longer advance.
    let mut next = receive
        .advertised(&reader.room, w.peer(&ba, now), digest)
        .unwrap()
        .unwrap();
    loop {
        let gone = matches!(next.ask, Ask::Departures { offset: 32, .. });
        let page = if gone {
            Page::Gone
        } else {
            send.answer(&issuer.room, w.peer(&ab, now), next).unwrap()
        };
        let progress = receive
            .receive(
                &mut reader.room,
                &mut reader.verifier,
                w.peer(&ba, now),
                next,
                page,
            )
            .unwrap();
        if gone {
            assert_eq!(progress.deferred, Some(Error::Expired));
            assert!(progress.finished && progress.next.is_none());
            assert_eq!(receive.deadline(), Some(now + crate::voice::TIMEOUT));
            break;
        }
        next = progress.next.unwrap();
    }
    assert_eq!(reader.room.members(&w.roster).len(), 1);
    let offsets: Vec<_> = exchange(&w, &issuer, &mut reader, now)
        .into_iter()
        .filter_map(|ask| match ask {
            Ask::Departures { offset, .. } => Some(offset),
            _ => None,
        })
        .collect();
    assert_eq!(offsets, [0, 32]);
    assert_eq!(reader.room.digest(), digest);
    assert_eq!(
        reader.room.members(&w.roster)[1].seat.endpoint(),
        endpoint(last)
    );
    let account = w.roster.active(&endpoint(last)).unwrap().account;
    w.roster = w.roster.remove(&key(3), account, &[]).unwrap();
    assert!(w.roster.active(&endpoint(last)).is_none());
    assert_eq!(
        w.roster.certified_device_count(&account),
        certificates.len()
    );
    let asks = exchange(&w, &issuer, &mut retired, now);
    assert!(
        asks.iter()
            .any(|ask| matches!(ask, Ask::Departures { offset: 32, .. }))
    );
    assert_eq!(retired.room.digest(), digest);
    assert_eq!(retired.room.members(&w.roster).len(), 1);
}

#[test]
fn historical_admission_fetches_exactly_the_detached_frontier_pages() {
    let mut w = World::new(201);
    assert_eq!(w.roster.history_frontier().len(), 65);
    let (mut a, mut b, mut reader) = (w.node(7), w.node(4), w.node(13));
    let _ = b.join(&w, &mut a, 1, NOW);
    w.roster = w.roster.invite(&key(5), account(204)).unwrap();
    let asks = exchange(&w, &a, &mut reader, NOW);
    let offsets: Vec<_> = asks
        .iter()
        .filter_map(|ask| match ask {
            Ask::Frontier { offset, .. } => Some(*offset),
            _ => None,
        })
        .collect();
    assert_eq!(offsets, [0, 64]);
    assert_eq!(reader.projection(&w), a.projection(&w));
    assert_eq!(reader.room.digest(), a.room.digest());
}

#[test]
fn bad_ranges_fail_and_duplicate_requests_cannot_pin_either_replica() {
    use crate::voice::room::gossip::Entry;
    let w = World::new(12);
    let (mut a, mut b, mut c) = (w.node(7), w.node(4), w.node(13));
    let _ = b.join(&w, &mut a, 1, NOW);
    let ab = w.link(7, 13);
    let ba = w.link(13, 7);
    let mut send = Outgoing::default();
    let mut recv = Incoming::default();
    let digest = send.advertise(&a.room, w.peer(&ab, NOW)).unwrap();
    let entry = Entry {
        key: [3; 32],
        tenure: None,
    };
    for page in [
        Page::Range(vec![entry], false),
        Page::Range(vec![entry, entry], true),
        Page::Range(vec![], true),
        Page::Range(vec![entry; 33], true),
    ] {
        let ask = recv
            .advertised(&c.room, w.peer(&ba, NOW), digest)
            .unwrap()
            .unwrap();
        c.room.compact();
        assert_eq!(
            recv.receive(&mut c.room, &mut c.verifier, w.peer(&ba, NOW), ask, page)
                .err(),
            Some(Error::Invalid)
        );
        assert!(recv.deadline().is_none());
    }
    let ask = recv
        .advertised(&c.room, w.peer(&ba, NOW), digest)
        .unwrap()
        .unwrap();
    send.answer(&a.room, w.peer(&ab, NOW), ask).unwrap();
    let due = Duration::from_secs(30);
    send.answer(&a.room, w.peer(&ab, due - Duration::from_nanos(1)), ask)
        .unwrap();
    assert!(matches!(
        send.answer(&a.room, w.peer(&ab, due), ask),
        Ok(Page::Gone)
    ));
    assert!(recv.expire(due));
    assert!(recv.deadline().is_none());
}

#[test]
fn a_valid_but_unreferenced_proposal_stops_the_pass_before_fetching_its_request() {
    let w = World::new(15);
    let (mut a, mut b, mut reader) = (w.node(7), w.node(4), w.node(13));
    let _ = b.join(&w, &mut a, 1, NOW);
    let request = w.node(16).request(&w, 2, NOW);
    let wrong = a.offer(&w, 16, &request, NOW).unwrap();
    let ab = w.link(7, 13);
    let ba = w.link(13, 7);
    let mut send = Outgoing::default();
    let mut recv = Incoming::default();
    let digest = send.advertise(&a.room, w.peer(&ab, NOW)).unwrap();
    let mut cursor = recv
        .advertised(&reader.room, w.peer(&ba, NOW), digest)
        .unwrap()
        .unwrap();
    for _ in 0..2 {
        let page = send.answer(&a.room, w.peer(&ab, NOW), cursor).unwrap();
        cursor = recv
            .receive(
                &mut reader.room,
                &mut reader.verifier,
                w.peer(&ba, NOW),
                cursor,
                page,
            )
            .unwrap()
            .next
            .unwrap();
    }
    assert!(matches!(cursor.ask, Ask::Statement { part: 1, .. }));
    assert_eq!(
        recv.receive(
            &mut reader.room,
            &mut reader.verifier,
            w.peer(&ba, NOW),
            cursor,
            Page::Statement(wrong)
        )
        .err(),
        Some(Error::Invalid)
    );
    assert!(recv.deadline().is_none());
    assert!(reader.room.inventory().is_empty());
}

#[test]
fn unknown_statements_are_capped_per_eligible_account_and_never_cross_audience() {
    let mut w = World::new(15);
    let mut a = w.node(7);
    let author = Author::of(&Seat::current(&w.roster, endpoint(13), [5; 32]).unwrap());
    let opaque = |root, n| {
        Update::Opaque(Record {
            author,
            wire: signed::sign(
                "voiceFuture",
                &[
                    bytes(&root),
                    Array(vec![Unsigned(n)]),
                    Array(vec![]),
                    Map(vec![]),
                ],
                &[&key(14)],
            )
            .unwrap()
            .into(),
        })
    };
    let mut all = BTreeSet::new();
    let mut largest = None;
    for n in 0..70 {
        let update = opaque(a.room.id(), n);
        let Update::Opaque(record) = &update else {
            panic!()
        };
        let key = record.authenticate(&w.roster).unwrap().id();
        all.insert(key);
        if all.last() == Some(&key) {
            largest = Some(update.clone());
        }
        a.hear(&w, 4, &update, Duration::from_secs(15 * n)).unwrap();
    }
    assert_eq!(
        a.room.inventory().into_keys().collect::<Vec<_>>(),
        all.into_iter().take(64).collect::<Vec<_>>()
    );
    let largest = largest.unwrap();
    for _ in 0..8 {
        assert_eq!(
            a.hear(&w, 4, &largest, Duration::from_secs(1100)),
            Ok(false)
        );
    }
    let mut direct = w.node(7);
    direct.room = Room::new(
        start(
            &w.roster,
            Audience::Direct {
                recipient: stable(&w.roster, 4),
            },
        ),
        endpoint(7),
    )
    .unwrap();
    assert_eq!(
        direct.hear(&w, 4, &opaque(direct.room.id(), 0), NOW),
        Err(Error::Ineligible)
    );
    let mut b = w.node(4);
    let req = b.request(&w, 5, NOW);
    assert_eq!(
        a.hear(&w, 4, &Update::Opaque(req), NOW),
        Err(Error::Invalid)
    );
    w.roster = w.roster.remove(&key(3), author.revision, &[]).unwrap();
    a.room.refresh(&w.roster);
    assert!(a.room.inventory().is_empty());
}
