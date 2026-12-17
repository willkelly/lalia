use super::*;
use crate::voice::room::records::*;

// Sign all three statements, including the bad proposal. A refusal must
// come from the causal or position check, not a stale signature.
fn signed_admission(w: &World, view: &Roster, issuer: &Node, joiner: u8, revision: u64) -> Update {
    admission_at(w, view, view.tip(), issuer, joiner, revision, Null)
}

fn admission_at(
    w: &World,
    view: &Roster,
    requested: Id,
    issuer: &Node,
    joiner: u8,
    revision: u64,
    departures: Value,
) -> Update {
    let sponsor = issuer.room.own(&w.roster).unwrap();
    let seat = Seat::current(view, endpoint(joiner), [23; 32]).unwrap();
    let key = key(joiner + 1);
    let request = Record::sign(
        w.root.id(),
        JOIN,
        &seat,
        &key,
        vec![seat_fields(&seat, 1), bytes(&requested), departures],
    )
    .unwrap();
    let proposal = Record::sign(
        w.root.id(),
        PROPOSE,
        &sponsor.seat,
        &issuer.sign(),
        vec![
            bytes(&request.authenticate(view).unwrap().id()),
            bytes(&sponsor.tenure),
            Unsigned(0),
            Unsigned(revision),
            frontier_field(view),
            bytes(&[4; 32]),
        ],
    )
    .unwrap();
    let confirmation = Record::sign(
        w.root.id(),
        CONFIRM,
        &seat,
        &key,
        vec![bytes(&proposal.authenticate(view).unwrap().id())],
    )
    .unwrap();
    Update::Admission {
        request,
        proposal,
        confirmation,
    }
}

#[test]
fn a_missing_sibling_terminal_neither_takes_a_seat_nor_blocks_other_proofs() {
    use crate::voice::room::gossip::{Ask, Entry, Incoming, Page};
    use sha2::{Digest, Sha256};
    let w = World::new(18);
    let mut siblings = [10, 247];
    siblings.sort_by_key(|&n| w.roster.active(&endpoint(n)).unwrap().device);
    let [high, low] = siblings;
    let (mut root, mut issuer, mut active, mut reader, mut mover) =
        (w.node(7), w.node(4), w.node(low), w.node(16), w.node(244));
    let sponsor = issuer.join(&w, &mut root, 1, NOW);
    let end = root.room.leave(&w.roster, &root.sign()).unwrap();
    issuer.hear(&w, 7, &end, NOW).unwrap();
    for node in [&mut active, &mut reader, &mut mover] {
        for proof in [&sponsor, &end] {
            node.hear(&w, 4, proof, NOW).unwrap();
        }
    }
    let joined = active.join(&w, &mut issuer, 2, NOW);
    reader.hear(&w, 4, &joined, NOW).unwrap();
    mover.hear(&w, 4, &joined, NOW).unwrap();
    let missing = [33; 32];
    let claim = |prefix| admission_at(&w, &w.roster, w.roster.tip(), &issuer, high, 99, prefix);
    let forged = claim(Array(vec![bytes(&missing)]));
    let baseline = reader.room.digest();
    let before = reader.projection(&w);
    let counts = reader.room.storage_counts();
    assert_eq!(
        reader.hear(&w, 19, &forged, NOW),
        Err(Error::MissingProof(missing))
    );
    let Update::Withdrawal(end) = end else {
        unreachable!()
    };
    let terminal = end.verified_id(&w.roster).unwrap();
    // Even an authentic final ID cannot vouch for a fabricated prefix.
    let bad = claim(Array(vec![bytes(&missing), bytes(&terminal)]));
    assert_eq!(reader.hear(&w, 19, &bad, NOW), Err(Error::Invalid));
    let Update::Admission { request, .. } = &forged else {
        unreachable!()
    };
    assert_eq!(
        issuer.offer(&w, high, request, NOW).err(),
        Some(Error::Reconcile)
    );
    assert_eq!(issuer.room.storage_counts().reservations, 0);
    assert_eq!(reader.room.digest(), baseline);
    assert_eq!(reader.projection(&w), before);
    assert_eq!(reader.room.storage_counts(), counts);

    let moved = handover(&w, &mut active, &mut mover, 1, 3);
    // Neither the same origin's new claim nor a higher sibling's
    // withdrawal can displace this branch, before or after its move.
    for signer in [low, high] {
        let claim = admission_at(
            &w,
            &w.roster,
            w.roster.tip(),
            &issuer,
            signer,
            99,
            Array(vec![bytes(&missing)]),
        );
        let Update::Admission { confirmation, .. } = &claim else {
            unreachable!()
        };
        let tenure = confirmation.verified_id(&w.roster).unwrap();
        let seat = Seat::current(&w.roster, endpoint(signer), [23; 32]).unwrap();
        let leave = Update::Withdrawal(
            Record::sign(
                w.root.id(),
                LEAVE,
                &seat,
                &key(signer + 1),
                vec![bytes(&tenure)],
            )
            .unwrap(),
        );
        for order in [[&claim, &leave], [&leave, &claim]] {
            for node in [&mut reader, &mut mover] {
                node.room.compact();
                let digest = node.room.digest();
                let live = node.projection(&w);
                for proof in order {
                    let dependency = if matches!(proof, Update::Withdrawal(_)) {
                        tenure
                    } else {
                        missing
                    };
                    assert_eq!(
                        node.hear(&w, 19, proof, NOW),
                        Err(Error::MissingProof(dependency))
                    );
                    node.room.compact();
                    assert_eq!(node.room.digest(), digest);
                    assert_eq!(node.projection(&w), live);
                }
            }
        }
    }
    let unrelated = signed_admission(&w, &w.roster, &issuer, 13, 7);
    let mut items = BTreeMap::new();
    for proof in [forged, moved, unrelated] {
        let parts = match proof {
            Update::Admission {
                confirmation,
                proposal,
                request,
            } => vec![confirmation, proposal, request],
            Update::Replacement {
                acceptance,
                retirement,
            } => vec![acceptance, retirement],
            _ => unreachable!(),
        };
        items.insert(parts[0].verified_id(&w.roster).unwrap(), parts);
    }
    let mut hash = Sha256::new()
        .chain_update(b"lalia/voice/inventory\0")
        .chain_update(w.root.id());
    for key in items.keys() {
        hash.update(key);
    }
    let link = w.link(16, 19);
    let peer = w.peer(&link, NOW);
    let mut incoming = Incoming::default();
    let mut next = incoming
        .advertised(&reader.room, peer, hash.finalize().into())
        .unwrap();
    let mut deferred = vec![];
    while let Some(cursor) = next {
        let page = match cursor.ask {
            Ask::Range(None) => Page::Range(
                items
                    .keys()
                    .map(|&key| Entry { key, tenure: None })
                    .collect(),
                true,
            ),
            Ask::Statement { key, part: 0 } if key == missing => Page::Absent,
            Ask::Statement { key, part } => Page::Statement(items[&key][usize::from(part)].clone()),
            ask => panic!("unexpected fetch: {ask:?}"),
        };
        let progress = incoming
            .receive(&mut reader.room, &mut reader.verifier, peer, cursor, page)
            .unwrap();
        deferred.extend(progress.deferred);
        next = progress.next;
        reader.room.compact_with([&incoming].into_iter());
        assert!(!reader.projection(&w).iter().any(|p| p.0 == endpoint(high)));
    }
    assert_eq!(deferred, [Error::MissingProof(missing)]);
    assert_eq!(
        reader
            .verifier
            .budget(&w.roster, stable(&w.roster, 19))
            .debt,
        Budget::PERIOD
    );
    // The real admission and handover each consumed one signer credit.
    assert_eq!(
        reader
            .verifier
            .budget(&w.roster, stable(&w.roster, high))
            .debt,
        Budget::PERIOD * 2
    );
    assert_eq!(
        reader
            .projection(&w)
            .into_iter()
            .map(|p| p.0)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([endpoint(4), endpoint(244), endpoint(13)])
    );
}

// The model uses only fixture identities, signed-past labels and delivery
// events. In particular it never asks a projection which sponsor is live.
// A room departure or a roster removal hides *that* seat, not the evidence
// which established its authority to issue earlier admissions.
#[hegel::test(test_cases = 256)]
fn seats_follow_the_signed_past_and_current_roster_at_every_delivery(tc: TestCase) {
    use Action::*;
    #[derive(Clone, Copy, Debug)]
    enum Action {
        Admit(usize),
        Leave(usize),
        RemoveSponsor,
        // No second tenures here; actual evictions are exercised by
        // gossiping::a_delayed_move_cannot_revive_a_compacted_withdrawal.
        Compact,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum Cut {
        Early,
        Current,
        Removed,
    }
    use Cut::*;
    #[derive(Clone, Copy, Debug)]
    struct Claim {
        issuer: usize,
        revision: u64,
        cut: Cut,
        requested: Cut,
    }

    let mut w = World::new(24);
    let early = w.roster.clone();
    w.roster = early.invite(&key(5), account(27)).unwrap();
    let current = w.roster.clone();
    let removed = current
        .remove(&key(3), current.active(&endpoint(13)).unwrap().account, &[])
        .unwrap();
    let view = |cut| match cut {
        Early => &early,
        Current => &current,
        Removed => &removed,
    };
    // The first four signers form a tree. Devices 10 and 247 compete
    // with the root for one account. Other leaves can lie about their
    // signing past, or claim a position before their sponsor's.
    let devices = [7, 13, 16, 19, 10, 247, 22, 25];
    let accounts = devices.map(|d| stable(&current, d));
    let mut claims = vec![Claim {
        issuer: 0,
        revision: 0,
        cut: Early,
        requested: Early,
    }];
    for i in 1..devices.len() {
        let issuer = if i <= 3 {
            tc.draw(gs::integers::<usize>().max_value(i - 1))
        } else {
            tc.draw(gs::integers::<usize>().min_value(1).max_value(3))
        };
        let parent = claims[issuer].revision;
        let mut claim = Claim {
            issuer,
            revision: parent + tc.draw(gs::integers::<u64>().min_value(1).max_value(5)),
            cut: Current,
            requested: Current,
        };
        if i == 6 {
            // Isolate the position violation: every other condition is
            // valid, so losing this check would actually grant a seat.
            claim.revision = tc.draw(gs::integers::<u64>().min_value(1).max_value(parent));
        } else if i == 7 {
            claim.cut = tc.draw(gs::sampled_from(&[Early, Current, Removed]));
            claim.requested = if tc.draw(gs::booleans()) {
                claim.cut
            } else {
                Early
            };
        }
        claims.push(claim);
    }
    let mut signers = devices.map(|d| w.node(d));
    let mut admissions = Vec::new();
    let mut leaves = vec![withdrawal(&w, &signers[0])];
    let Update::Withdrawal(leave) = &leaves[0] else {
        unreachable!()
    };
    let terminal = leave.authenticate(&current).unwrap().id();
    let departure = Array(vec![bytes(&terminal)]);
    let observed: Vec<_> = (0..devices.len())
        .map(|i| matches!(i, 4 | 5) && tc.draw(gs::booleans()))
        .collect();
    for (i, c) in claims.iter().enumerate().skip(1) {
        let proof = admission_at(
            &w,
            view(c.cut),
            view(c.requested).tip(),
            &signers[c.issuer],
            devices[i],
            c.revision,
            if observed[i] { departure.clone() } else { Null },
        );
        if i <= 3 {
            for prior in &admissions {
                signers[i].hear(&w, 4, prior, NOW).unwrap();
            }
            signers[i].hear(&w, 4, &proof, NOW).unwrap();
            leaves.push(withdrawal(&w, &signers[i]));
        } else if i <= 5 {
            let Update::Admission { confirmation, .. } = &proof else {
                unreachable!()
            };
            let tenure = confirmation.authenticate(&current).unwrap().id();
            let seat = Seat::current(&current, endpoint(devices[i]), [23; 32]).unwrap();
            leaves.push(Update::Withdrawal(
                Record::sign(
                    w.root.id(),
                    LEAVE,
                    &seat,
                    &signers[i].sign(),
                    vec![bytes(&tenure)],
                )
                .unwrap(),
            ));
        }
        admissions.push(proof);
    }

    let mut events = vec![RemoveSponsor, Compact];
    events.extend((1..devices.len()).map(Admit));
    for i in 0..leaves.len() {
        if (i == 0 && observed.contains(&true)) || tc.draw(gs::booleans()) {
            events.push(Leave(i));
        }
    }
    let mut replicas = [w.node(4), w.node(28)];
    for observer in &mut replicas {
        w.roster = current.clone();
        let mut established = BTreeSet::from([0]);
        let mut gone = BTreeSet::new();
        let mut revoked = false;
        let mut order = tc.draw(gs::permutations(&events));
        // Probe missing dependencies in shuffled order. After the first
        // pass, deliver only deferred records, in this replica's own
        // priority order. No common replay of the accepted set.
        let supplier = if observer.endpoint == 4 { 28 } else { 4 };
        let mut deferred = Vec::new();
        while !order.is_empty() || !deferred.is_empty() {
            let action = order.pop().unwrap_or_else(|| {
                let index = deferred
                    .iter()
                    .position(|a| match *a {
                        Admit(i) => {
                            established.contains(&claims[i].issuer)
                                && (!observed[i] || gone.contains(&0))
                        }
                        Leave(i) => established.contains(&i),
                        _ => unreachable!(),
                    })
                    .unwrap();
                deferred.remove(index)
            });
            match action {
                RemoveSponsor => {
                    revoked = true;
                    w.roster = removed.clone();
                    observer.room.refresh(&w.roster);
                }
                Compact => observer.room.compact(),
                Admit(i) => {
                    let proof = &admissions[i - 1];
                    if revoked {
                        assert_eq!(observer.hear(&w, 13, proof, NOW), Err(Error::Ineligible));
                    }
                    let result = observer.hear(&w, supplier, proof, NOW);
                    let c = claims[i];
                    let parent = claims[c.issuer];
                    if !established.contains(&c.issuer) {
                        assert!(matches!(result, Err(Error::MissingProof(_))));
                        deferred.push(action);
                    } else if c.revision <= parent.revision {
                        assert_eq!(result, Err(Error::Invalid), "{c:?} after {parent:?}");
                    } else if observed[i] && !gone.contains(&0) {
                        assert_eq!(result, Err(Error::MissingProof(terminal)));
                        deferred.push(action);
                    } else if c.cut == Removed && !revoked {
                        assert_eq!(result, Err(Error::MissingControls));
                        deferred.push(action);
                    } else if c.requested != c.cut {
                        assert_eq!(result, Err(Error::Reconcile));
                    } else if c.cut < parent.cut || (c.cut == Removed && devices[c.issuer] == 13) {
                        assert_eq!(result, Err(Error::Ineligible));
                    } else {
                        assert_eq!(result, Ok(established.insert(i)));
                    }
                }
                Leave(i) => {
                    let result = observer.hear(&w, supplier, &leaves[i], NOW);
                    if established.contains(&i) {
                        assert_eq!(result, Ok(gone.insert(i)));
                    } else {
                        assert!(matches!(result, Err(Error::MissingProof(_))));
                        deferred.push(action);
                    }
                }
            }
            let mut winners = BTreeMap::new();
            for &i in established.difference(&gone) {
                if i != 0 && accounts[i] == accounts[0] {
                    let device =
                        |index: usize| current.active(&endpoint(devices[index])).unwrap().device;
                    let higher_left =
                        (4..=5).any(|j| device(j) < device(i) && observed[j] && gone.contains(&j));
                    if !observed[i] || !gone.contains(&0) || higher_left {
                        continue;
                    }
                }
                if revoked && devices[i] == 13 {
                    continue;
                }
                let rank = (
                    current.active(&endpoint(devices[i])).unwrap().device,
                    claims[i].revision,
                    accounts[i],
                    endpoint(devices[i]),
                );
                let winner = winners.entry(accounts[i]).or_insert(rank);
                *winner = rank.min(*winner);
            }
            let mut expected: Vec<_> = winners
                .into_values()
                .map(|(_, rev, account, device)| (rev, account, device))
                .collect();
            expected.sort_unstable();
            let expected: Vec<_> = expected.into_iter().map(|(_, a, d)| (a, d)).collect();
            let actual: Vec<_> = observer
                .room
                .members(&w.roster)
                .iter()
                .map(|m| (m.seat.account(), m.seat.endpoint()))
                .collect();
            assert_eq!(actual, expected, "after {action:?} in {claims:?}");
        }
    }
    assert_eq!(replicas[0].projection(&w), replicas[1].projection(&w));
}

#[test]
fn independently_signed_proposals_require_distinct_accounts_and_an_eligible_established_issuer() {
    let mut w = World::new(15);
    let past = w.roster.clone();
    w.roster = w.roster.invite(&key(5), account(18)).unwrap();
    let (mut a, mut b, mut observer) = (w.node(7), w.node(13), w.node(16));
    let first = b.join(&w, &mut a, 1, NOW);
    observer.hear(&w, 4, &first, NOW).unwrap();
    let removed = w
        .roster
        .remove(
            &key(3),
            w.roster.active(&endpoint(13)).unwrap().account,
            &[],
        )
        .unwrap();
    let cases = [
        (signed_admission(&w, &past, &b, 4, 2), Error::Ineligible),
        (signed_admission(&w, &removed, &b, 4, 2), Error::Ineligible),
        (
            signed_admission(&w, &w.roster, &a, 10, 2),
            Error::Ineligible,
        ),
        (signed_admission(&w, &w.roster, &b, 4, 1), Error::Invalid),
        (
            signed_admission(&w, &w.roster, &b, 4, u64::MAX),
            Error::Invalid,
        ),
    ];
    let valid = signed_admission(&w, &w.roster, &b, 4, 2);
    w.roster = removed;
    for (proof, error) in cases {
        assert_eq!(observer.hear(&w, 7, &proof, NOW), Err(error));
    }
    assert_eq!(observer.hear(&w, 7, &valid, NOW), Ok(true));
    assert_eq!(
        observer.projection(&w),
        [(endpoint(7), endpoint(7)), (endpoint(4), endpoint(4))]
    );
}

#[test]
fn equal_contact_counters_and_duplicate_tenures_converge_in_both_orders() {
    let w = World::new(12);
    let (mut a, mut b) = (w.node(7), w.node(4));
    let early = b.join(&w, &mut a, 1, NOW);
    let later = signed_admission(&w, &w.roster, &a, 4, 2);
    let mut other = w.node(4);
    other.hear(&w, 7, &early, NOW).unwrap();
    let up = b.contact(&w, 7, true, NOW).unwrap();
    let down = other.contact(&w, 7, false, NOW).unwrap();
    let rank = |update: &Update| {
        let Update::Contact(r) = update else { panic!() };
        r.authenticate(&w.roster).unwrap().id()
    };
    let leader = if rank(&up) > rank(&down) { 7 } else { 4 };
    for order in [[&early, &later, &up, &down], [&later, &early, &down, &up]] {
        let mut observer = w.node(13);
        for u in order {
            observer.hear(&w, 7, u, NOW).unwrap();
        }
        assert_eq!(
            observer.room.members(&w.roster)[1].seat.incarnation(),
            [1; 32]
        );
        assert_eq!(observer.projection(&w)[1].1, endpoint(leader));
    }
}

fn withdrawal(w: &World, node: &Node) -> Update {
    let m = node.room.own(&w.roster).unwrap();
    Update::Withdrawal(
        Record::sign(
            w.root.id(),
            LEAVE,
            &m.seat,
            &node.sign(),
            vec![bytes(&m.tenure)],
        )
        .unwrap(),
    )
}

pub(super) fn handover(w: &World, from: &mut Node, to: &mut Node, ordinal: u64, inc: u8) -> Update {
    let old = from.room.local_tenure(&w.roster).unwrap();
    let now = Duration::from_secs(15 * ordinal);
    let ab = w.link(from.endpoint, to.endpoint);
    let ba = w.link(to.endpoint, from.endpoint);
    let request = loop {
        let request = to
            .room
            .request_move(w.peer(&ba, now), &to.sign(), old, [inc; 32])
            .unwrap();
        let checked = request
            .record()
            .check(&w.roster, w.root.id(), MOVE)
            .unwrap();
        let (_, actual) = parse_seat(&w.roster, &checked.body[1]).unwrap();
        assert!(actual <= ordinal);
        if actual == ordinal {
            break request;
        }
    };
    let key = from.sign();
    let retirement = from
        .room
        .hand_over(&mut from.verifier, w.peer(&ab, now), &request.record())
        .unwrap()
        .retire(&key)
        .unwrap();
    let key = to.sign();
    to.room
        .accept_move(
            &mut to.verifier,
            w.peer(&ba, now),
            &key,
            &request,
            &retirement,
        )
        .unwrap()
}

#[test]
fn competing_retirements_need_one_compaction_in_either_order() {
    let w = World::new(12);
    let retire = |inc| {
        let Update::Replacement { retirement, .. } =
            handover(&w, &mut w.node(7), &mut w.node(10), 1, inc)
        else {
            unreachable!()
        };
        Update::Retirement(retirement)
    };
    let (a, b) = (retire(1), retire(2));
    let mut replicas = [w.node(4), w.node(13)];
    for (node, [first, second]) in replicas.iter_mut().zip([[&a, &b], [&b, &a]]) {
        assert_eq!(node.hear(&w, 7, first, NOW), Ok(true));
        assert_eq!(node.hear(&w, 7, first, NOW), Ok(false));
        assert_eq!(node.room.extra_terminals(), 0);
        node.hear(&w, 7, second, NOW).unwrap();
        assert_eq!(node.room.extra_terminals(), 1);
        for proof in [first, second] {
            assert_eq!(node.hear(&w, 7, proof, NOW), Ok(false));
            assert_eq!(node.room.extra_terminals(), 1);
        }
        let digest = node.room.digest();
        node.room.compact();
        assert_eq!(node.room.extra_terminals(), 0);
        assert_eq!(node.room.digest(), digest);
    }
    assert_eq!(replicas[0].room.digest(), replicas[1].room.digest());
}

#[test]
fn a_move_must_match_the_current_room_tenure_tip_and_sibling_before_spending_credit() {
    use crate::roster::{Account, Device, DeviceRequest, Directory};
    use curve25519_dalek::{constants::X25519_BASEPOINT, scalar::Scalar};
    let recipient = |n: u8| (X25519_BASEPOINT * Scalar::from(n)).to_bytes();
    let mut w = World::new(12);
    // Only paired installations can be revoked individually.
    let (pin, dir) = Directory::genesis([1; 32], [2; 32], &key(3), account(3)).unwrap();
    let account_cert = Account::certify_recipients(
        pin.network,
        &key(6),
        &[Device {
            incarnation: [1; 32],
            endpoint: &key(7),
            signing_key: &key(8),
        }],
        None,
        &[recipient(7)],
        recipient(8),
    )
    .unwrap();
    let base = dir
        .verify(&pin, pin.genesis)
        .unwrap()
        .invite(&key(5), account_cert)
        .unwrap();
    let revision = base.active(&endpoint(7)).unwrap().account;
    let pairing = DeviceRequest::new(
        pin,
        revision,
        &Device {
            incarnation: [2; 32],
            endpoint: &key(10),
            signing_key: &key(11),
        },
        recipient(10),
    )
    .unwrap();
    w.roster = base.pair_device(&key(6), revision, pairing).unwrap();
    w.root = start(&w.roster, Audience::General);
    let mut caller = w.node(7);
    let mut next = w.node(10);
    let ab = w.link(7, 10);
    let ba = w.link(10, 7);
    let old = w.root.id();
    let request = next
        .room
        .request_move(w.peer(&ba, NOW), &key(11), old, [33; 32])
        .unwrap();
    let record = request.record();
    let fields = record.check(&w.roster, old, MOVE).unwrap().body;
    let successor = Seat::current(&w.roster, endpoint(10), [33; 32]).unwrap();
    let mut stale = fields.clone();
    stale[0] = bytes(&[7; 32]);
    let mut damaged = record.clone();
    *Arc::make_mut(&mut damaged.wire).last_mut().unwrap() ^= 1;
    for (bad, error) in [
        (
            Record::sign([1; 32], MOVE, &successor, &key(11), fields).unwrap(),
            Error::Invalid,
        ),
        (
            Record::sign(old, MOVE, &successor, &key(11), stale).unwrap(),
            Error::Ineligible,
        ),
        (damaged, Error::Invalid),
    ] {
        assert_eq!(
            caller
                .room
                .hand_over(&mut caller.verifier, w.peer(&ab, NOW), &bad)
                .err(),
            Some(error)
        );
    }
    let prior = w.roster.clone();
    w.roster = prior.invite(&key(5), account(15)).unwrap();
    assert_eq!(
        caller
            .room
            .hand_over(&mut caller.verifier, w.peer(&ab, NOW), &record)
            .err(),
        Some(Error::Ineligible)
    );
    let grant = prior.active(&endpoint(10)).unwrap();
    let wraps = BTreeMap::from([(prior.active(&endpoint(7)).unwrap().device, [7; 80])]);
    w.roster = prior
        .revoke_device(
            &key(6),
            grant.account,
            grant.device,
            recipient(85),
            wraps,
            &[],
        )
        .unwrap();
    assert!(w.roster.active(&endpoint(10)).is_none());
    assert_eq!(
        caller
            .room
            .hand_over(&mut caller.verifier, w.peer(&ab, NOW), &record)
            .err(),
        Some(Error::Ineligible)
    );
    assert!(caller.verifier.accounts.is_empty());
    w.roster = prior;
    let account = stable(&w.roster, 7);
    for n in 1..=4 {
        let mut other = w.node(7);
        let intent = next
            .room
            .request_move(w.peer(&ba, NOW), &key(11), old, [n; 32])
            .unwrap();
        other
            .room
            .hand_over(&mut caller.verifier, w.peer(&ab, NOW), &intent.record())
            .unwrap()
            .retire(&key(8))
            .unwrap();
    }
    assert_eq!(
        caller
            .room
            .hand_over(&mut caller.verifier, w.peer(&ab, NOW), &record)
            .err(),
        Some(Error::Backpressure {
            account,
            resume: Duration::from_secs(15)
        })
    );
    assert_eq!(caller.room.local_tenure(&w.roster), Some(old));
}

#[test]
fn a_split_winner_displaces_a_moving_claim_before_retirement_or_after_acceptance() {
    let w = World::new(12);
    let mut root = w.node(7);
    let mut issuer = w.node(4);
    let sponsor = issuer.join(&w, &mut root, 1, NOW);
    let leave = root.room.leave(&w.roster, &root.sign()).unwrap();
    issuer.hear(&w, 7, &leave, NOW).unwrap();
    let prepare = |n| {
        let mut node = w.node(n);
        for proof in [&sponsor, &leave] {
            node.hear(&w, 7, proof, NOW).unwrap();
        }
        node
    };
    let mut from = prepare(10);
    let mut to = prepare(247);
    let low = from.join(&w, &mut prepare(4), 2, NOW);
    to.hear(&w, 10, &low, NOW).unwrap();
    let old = from.room.local_tenure(&w.roster).unwrap();
    let ab = w.link(10, 247);
    let ba = w.link(247, 10);
    let request = to
        .room
        .request_move(w.peer(&ba, NOW), &key(248), old, [3; 32])
        .unwrap();
    let winner = root.join(&w, &mut issuer, 4, NOW);
    let mut healed = prepare(10);
    healed.hear(&w, 4, &low, NOW).unwrap();
    healed.hear(&w, 4, &winner, NOW).unwrap();
    assert_eq!(
        healed
            .room
            .hand_over(&mut healed.verifier, w.peer(&ab, NOW), &request.record())
            .err(),
        Some(Error::Ineligible)
    );
    let retirement = from
        .room
        .hand_over(&mut from.verifier, w.peer(&ab, NOW), &request.record())
        .unwrap()
        .retire(&key(11))
        .unwrap();
    to.room
        .accept_move(
            &mut to.verifier,
            w.peer(&ba, NOW),
            &key(248),
            &request,
            &retirement,
        )
        .unwrap();
    let successor = to.room.local_tenure(&w.roster).unwrap();
    to.hear(&w, 7, &winner, NOW).unwrap();
    assert_eq!(
        to.room.loss(&w.roster, successor),
        Some(crate::voice::EndReason::Replaced)
    );
    to.room
        .leave_tenure(&w.roster, &key(248), successor)
        .unwrap();
    assert_eq!(to.projection(&w), healed.projection(&w));
}

#[hegel::test(test_cases = 20)]
fn withdrawal_at_any_step_dominates_the_handover_in_either_merge_order(tc: TestCase) {
    let w = World::new(18);
    let (mut a, mut b, mut c) = (w.node(7), w.node(10), w.node(247));
    let mut guest = w.node(4);
    let admission = guest.join(&w, &mut a, 55, NOW);
    let contact = guest.contact(&w, 7, false, NOW).unwrap();
    let guest_leave = tc.draw(gs::booleans()).then(|| withdrawal(&w, &guest));
    let leave_a = withdrawal(&w, &a);
    let ab = handover(&w, &mut a, &mut b, 1, 5);
    a.hear(&w, 10, &ab, NOW).unwrap();
    let leave_b = withdrawal(&w, &b);
    let ba = handover(&w, &mut b, &mut a, 2, 6);
    c.hear(&w, 7, &ab, NOW).unwrap();
    c.hear(&w, 7, &ba, NOW).unwrap();
    let leave_returning = withdrawal(&w, &a);
    let ac = handover(&w, &mut a, &mut c, 1, 7);
    let moves = [ab, ba, ac];
    let departures = [Some(leave_a), Some(leave_b), Some(leave_returning), None];
    for (cut, departure) in departures.iter().enumerate() {
        let mut replicas = [w.node(13), w.node(16)];
        let before = tc.draw(gs::booleans());
        for (index, node) in replicas.iter_mut().enumerate() {
            let insert_at = tc.draw(gs::integers::<usize>().max_value(3));
            let early = (index == 0) == before;
            for step in 0..=3 {
                if step == insert_at {
                    node.hear(&w, 4, &admission, NOW).unwrap();
                    node.hear(&w, 4, &contact, NOW).unwrap();
                    if let Some(leave) = &guest_leave {
                        node.hear(&w, 4, leave, NOW).unwrap();
                    }
                }
                if early
                    && step == cut
                    && let Some(leave) = departure
                {
                    node.hear(&w, 4, leave, NOW).unwrap();
                }
                if let Some(change) = moves.get(step) {
                    node.hear(&w, 4, change, NOW).unwrap();
                }
            }
            if !early && let Some(leave) = departure {
                node.hear(&w, 4, leave, NOW).unwrap();
            }
            if tc.draw(gs::booleans()) {
                node.room.compact();
            }
            // Only an uninterrupted three-move chain can seat C. No
            // self-withdrawal by the host ends a guest's independent seat.
            let mut expected = vec![];
            if departure.is_none() {
                expected.push((endpoint(247), endpoint(247)));
            }
            if guest_leave.is_none() {
                expected.push((endpoint(4), endpoint(4)));
            }
            assert_eq!(node.projection(&w), expected);
        }
        assert_eq!(replicas[0].room.digest(), replicas[1].room.digest());
        let mut reader = w.node(19);
        super::gossiping::exchange(&w, &replicas[0], &mut reader, NOW);
        assert_eq!(reader.projection(&w), replicas[0].projection(&w));
        assert_eq!(reader.room.digest(), replicas[0].room.digest());
        if let Some(Update::Withdrawal(leave)) = departure {
            let Update::Replacement { retirement, .. } = &moves[cut] else {
                panic!()
            };
            let inventory = reader.room.inventory();
            for proof in [leave, retirement] {
                assert!(inventory.contains_key(&proof.authenticate(&w.roster).unwrap().id()));
            }
        }
    }
}

#[test]
fn competing_handovers_choose_the_lower_retirement_and_never_promote_a_loser() {
    let w = World::new(15);
    let mut left = w.node(10);
    let mut right = w.node(247);
    let x = handover(&w, &mut w.node(7), &mut left, 1, 1);
    let y = handover(&w, &mut w.node(7), &mut right, 1, 2);
    let rank = |update: &Update| {
        let Update::Replacement { retirement, .. } = update else {
            panic!()
        };
        signed::verify(&retirement.wire, &[endpoint(8)], &[])
            .unwrap()
            .id()
    };
    let (mut winner, winning_proof) = if rank(&x) < rank(&y) {
        (left, &x)
    } else {
        (right, &y)
    };
    let mut guest = w.node(4);
    let admission = guest.join(&w, &mut w.node(7), 3, NOW);
    winner.hear(&w, 4, &admission, NOW).unwrap();
    guest.hear(&w, 7, winning_proof, NOW).unwrap();
    let first_leave = winner.room.leave(&w.roster, &winner.sign()).unwrap();
    guest.hear(&w, 7, &first_leave, NOW).unwrap();
    let rejoin = winner.join(&w, &mut guest, 4, NOW);
    let second_leave = withdrawal(&w, &winner);
    for order in [[&x, &y], [&y, &x]] {
        let mut observer = w.node(4);
        for change in order {
            observer.hear(&w, 13, change, NOW).unwrap();
        }
        observer.room.compact();
        assert_eq!(
            observer.projection(&w),
            [(endpoint(winner.endpoint), endpoint(winner.endpoint))]
        );
        observer.hear(&w, 13, &first_leave, NOW).unwrap();
        assert!(observer.projection(&w).is_empty());
        for proof in [&admission, &rejoin, &second_leave] {
            observer.hear(&w, 13, proof, NOW).unwrap();
        }
        // The later mark supersedes the winning successor's mark. Only
        // the winner traversal now keeps the loser out of the room.
        observer.room.compact();
        let mut reader = w.node(16);
        super::gossiping::exchange(&w, &observer, &mut reader, NOW);
        for node in [&observer, &reader] {
            assert_eq!(node.projection(&w), [(endpoint(4), endpoint(4))]);
        }
    }
}

#[test]
fn equivocation_evidence_keeps_the_largest_record_of_each_kind() {
    let w = World::new(15);
    let mut records = Vec::new();
    let mut expected = BTreeSet::new();
    for kind in [RETIRE, LEAVE] {
        let mut ids = Vec::new();
        for n in 1..=2 {
            let mut body = vec![bytes(&w.root.id())];
            if kind == RETIRE {
                let seat = Seat::current(&w.roster, endpoint(10), [n; 32]).unwrap();
                body.extend([
                    seat_fields(&seat, 1),
                    frontier_field(&w.roster),
                    bytes(&[n; 32]),
                ]);
            }
            let record = Record {
                author: w.root.author(),
                wire: signed::sign(
                    kind,
                    &[
                        bytes(&w.root.id()),
                        Array(body),
                        Array(vec![]),
                        Map(vec![("extra".into(), Unsigned(u64::from(n)))]),
                    ],
                    &[&key(8)],
                )
                .unwrap()
                .into(),
            };
            ids.push(record.authenticate(&w.roster).unwrap().id());
            records.push(if kind == RETIRE {
                Update::Retirement(record)
            } else {
                Update::Withdrawal(record)
            });
        }
        expected.insert(ids[0].max(ids[1]));
    }
    for _ in 0..2 {
        let mut reader = w.node(4);
        for update in &records {
            reader.hear(&w, 13, update, NOW).unwrap();
        }
        reader.room.compact();
        assert_eq!(
            reader.room.inventory().into_keys().collect::<BTreeSet<_>>(),
            expected
        );
        records.reverse();
    }
}

#[test]
fn historical_admissions_share_the_signers_root_budget_across_devices_and_relays() {
    let mut w = World::new(21);
    w.root = Evidence::start(
        &w.roster,
        endpoint(4),
        &key(5),
        Audience::General,
        [41; 32],
        [42; 32],
    )
    .unwrap();
    let signer = stable(&w.roster, 7);
    let other_room = start(&w.roster, Audience::General);
    // Two partitions have different views of the directory. Neither
    // contains the later removal that the reader already knows about.
    let branch = |w: &World, device| {
        let (mut host, mut guest) = (w.node(4), w.node(device));
        (1..=4)
            .map(|n| {
                let now = Duration::from_secs(u64::from(n) * 15);
                let join = guest.join(w, &mut host, n, now);
                let leave = guest.room.leave(&w.roster, &guest.sign()).unwrap();
                host.hear(w, device, &leave, now).unwrap();
                (join, leave)
            })
            .collect::<Vec<_>>()
    };
    let early = branch(&w, 7);
    w.roster = w.roster.invite(&key(5), account(24)).unwrap();
    let late = branch(&w, 10);
    let unrelated = w.node(22).join(&w, &mut w.node(4), 1, NOW);
    w.roster = w
        .roster
        .remove(&key(3), w.roster.active(&endpoint(7)).unwrap().account, &[])
        .unwrap();

    let mut reader = w.node(13);
    reader
        .verifier
        .recover(
            w.peer(&w.link(13, 16), NOW),
            other_room.author(),
            other_room.wire(),
            &[],
        )
        .unwrap();
    let mut now = NOW;
    let deliveries = late
        .iter()
        .zip(&early)
        .flat_map(|(a, b)| [(19, a), (16, b)]);
    for (i, (relay, (join, leave))) in deliveries.enumerate() {
        // The other room already spent the first of four credits.
        if i >= 3 {
            let resume = now + Duration::from_secs(15);
            let previous = reader.verifier.past.as_ref().unwrap().1.tip();
            for (sender, at) in [
                (16, now),
                (19, now),
                (relay, resume - Duration::from_nanos(1)),
            ] {
                assert_eq!(
                    reader.hear(&w, sender, join, at),
                    Err(Error::Backpressure {
                        account: signer,
                        resume
                    })
                );
                assert_eq!(reader.verifier.past.as_ref().unwrap().1.tip(), previous);
            }
            now = resume;
        }
        assert_eq!(reader.hear(&w, relay, join, now), Ok(true));
        assert_eq!(reader.hear(&w, relay, join, now), Ok(false));
        assert_eq!(reader.hear(&w, relay, leave, now), Ok(true));
        if i == 2 {
            assert_eq!(reader.hear(&w, relay, &unrelated, now), Ok(true));
        }
    }
    assert_eq!(
        reader.projection(&w),
        [(endpoint(4), endpoint(4)), (endpoint(22), endpoint(4))]
    );
}

#[test]
fn exhausted_tenure_budget_does_not_delay_the_retirement_half_of_replacement() {
    let w = World::new(12);
    let update = handover(&w, &mut w.node(7), &mut w.node(10), 1, 21);
    let mut observer = w.node(4);
    for n in 0..4 {
        let root = Evidence::start(
            &w.roster,
            endpoint(7),
            &key(8),
            Audience::General,
            [n; 32],
            [88; 32],
        )
        .unwrap();
        observer
            .verifier
            .verify(&w.roster, root.author(), root.wire(), &[], NOW)
            .unwrap();
    }
    assert!(matches!(
        observer.hear(&w, 13, &update, NOW),
        Err(Error::Backpressure { .. })
    ));
    assert!(observer.projection(&w).is_empty());
    observer
        .hear(&w, 13, &update, Duration::from_secs(15))
        .unwrap();
    assert_eq!(observer.projection(&w), [(endpoint(10), endpoint(10))]);
}

#[test]
fn losing_the_allocator_splits_the_election_until_both_new_contacts_arrive() {
    let w = World::new(12);
    let (mut a, mut b) = (w.node(7), w.node(4));
    b.join(&w, &mut a, 1, NOW);
    let sync = |node: &mut Node, link: Option<&Link>| {
        let key = node.sign();
        assert_eq!(
            node.room.sync_contacts(
                &mut node.verifier,
                &w.roster,
                &key,
                link.into_iter().map(|l| w.peer(l, NOW)),
                NOW,
            ),
            Ok(None)
        );
    };
    let original = a.room.digest();
    sync(&mut a, Some(&w.link(7, 4)));
    assert_eq!(original, a.room.digest());
    sync(&mut a, None);
    assert_eq!(a.projection(&w)[1].1, endpoint(4));
    let down = a.room.digest();
    sync(&mut a, None);
    assert_eq!(down, a.room.digest());
    let next = Link::new([99; 32], endpoint(7), endpoint(4), 1200);
    sync(&mut a, Some(&next));
    assert_eq!(a.projection(&w)[1].1, endpoint(4));
    let reverse = Link::new([99; 32], endpoint(4), endpoint(7), 1200);
    let report = b
        .room
        .contact(&mut b.verifier, w.peer(&reverse, NOW), &key(5), true)
        .unwrap();
    a.hear(&w, 4, &Update::Contact(report), NOW).unwrap();
    assert_eq!(a.projection(&w)[1].1, endpoint(7));
}

#[test]
fn contact_churn_coalesces_and_reconnect_needs_the_same_connection_on_both_sides() {
    let w = World::new(12);
    let (mut a, mut b) = (w.node(7), w.node(4));
    let _ = b.join(&w, &mut a, 1, NOW);
    let first = w.link(7, 4);
    let later = Link::new([99; 32], endpoint(4), endpoint(7), 1200);
    let report = b
        .room
        .contact(&mut b.verifier, w.peer(&later, NOW), &key(5), true)
        .unwrap();
    a.hear(&w, 4, &Update::Contact(report), NOW).unwrap();
    assert_eq!(a.projection(&w)[1].1, endpoint(4));
    for _ in 0..64 {
        a.contact(&w, 4, true, NOW).unwrap();
    }
    let next = Link::new([99; 32], endpoint(7), endpoint(4), 1200);
    let due = Duration::from_micros(31_250);
    for (link, up) in [(&first, false), (&next, true)] {
        assert_eq!(
            a.room
                .contact(&mut a.verifier, w.peer(link, NOW), &key(8), up)
                .err(),
            Some(Error::Backpressure {
                account: stable(&w.roster, 7),
                resume: due
            })
        );
    }
    assert_eq!(
        a.room
            .resume_contacts(&mut a.verifier, &w.roster, NOW)
            .unwrap(),
        Some(due)
    );
    assert_eq!(
        a.room
            .resume_contacts(&mut a.verifier, &w.roster, due)
            .unwrap(),
        None
    );
    assert_eq!(a.projection(&w)[1].1, endpoint(7));
    assert_eq!(a.contact(&w, 4, false, due).err(), Some(Error::Expired));
}
