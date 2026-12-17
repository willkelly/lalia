use super::*;
mod gossiping;
mod merging;
mod reservations;
mod splits;

struct World {
    roster: Roster,
    root: Arc<Evidence>,
    call: Call,
    blocked: BTreeSet<Id>,
}

struct Node {
    endpoint: u8,
    room: Room,
    verifier: Verifier,
}

impl World {
    fn new(last: u8) -> Self {
        let mut roster = devices();
        for n in (12..=last).step_by(3) {
            roster = roster.invite(&key(5), account(n)).unwrap();
        }
        let root = start(&roster, Audience::General);
        Self {
            roster,
            root,
            call: Call::default(),
            blocked: BTreeSet::new(),
        }
    }

    fn node(&self, n: u8) -> Node {
        Node {
            endpoint: n,
            room: Room::new(self.root.clone(), endpoint(n)).unwrap(),
            verifier: Verifier::default(),
        }
    }

    fn link(&self, local: u8, remote: u8) -> Link {
        Link::new(
            [local ^ remote; 32],
            endpoint(local),
            endpoint(remote),
            1200,
        )
    }

    fn peer<'a>(&'a self, link: &'a Link, now: Duration) -> Peer<'a> {
        Peer {
            access: Access {
                call: &self.call,
                roster: &self.roster,
                blocked: &self.blocked,
                unrestricted: true,
            },
            link,
            now,
        }
    }
}

impl Node {
    fn sign(&self) -> SigningKey {
        key(self.endpoint + 1)
    }
    fn request(&mut self, w: &World, inc: u8, now: Duration) -> Record {
        self.room
            .request(&w.roster, &self.sign(), [inc; 32], now)
            .unwrap()
    }
    fn offer(
        &mut self,
        w: &World,
        remote: u8,
        request: &Record,
        now: Duration,
    ) -> Result<Record, Error> {
        let key = self.sign();
        self.room.propose(
            &mut self.verifier,
            w.peer(&w.link(self.endpoint, remote), now),
            &key,
            request,
        )
    }
    fn confirm(
        &mut self,
        w: &World,
        issuer: u8,
        offer: &Record,
        now: Duration,
    ) -> Result<Update, Error> {
        self.room.confirm(
            w.peer(&w.link(self.endpoint, issuer), now),
            &self.sign(),
            offer,
        )
    }
    fn hear(
        &mut self,
        w: &World,
        sender: u8,
        update: &Update,
        now: Duration,
    ) -> Result<bool, Error> {
        self.room.receive(
            &mut self.verifier,
            w.peer(&w.link(self.endpoint, sender), now),
            update,
            &[],
        )
    }
    fn join(&mut self, w: &World, issuer: &mut Node, inc: u8, now: Duration) -> Update {
        let request = self.request(w, inc, now);
        let offer = issuer.offer(w, self.endpoint, &request, now).unwrap();
        let update = self.confirm(w, issuer.endpoint, &offer, now).unwrap();
        assert_eq!(issuer.hear(w, self.endpoint, &update, now), Ok(true));
        update
    }
    fn contact(&mut self, w: &World, remote: u8, up: bool, now: Duration) -> Result<Update, Error> {
        let key = self.sign();
        self.room
            .contact(
                &mut self.verifier,
                w.peer(&w.link(self.endpoint, remote), now),
                &key,
                up,
            )
            .map(Update::Contact)
    }
    fn projection(&self, w: &World) -> Vec<(Id, Id)> {
        let rows = self.room.members(&w.roster);
        rows.iter()
            .map(|m| {
                (
                    m.seat.endpoint(),
                    rows.iter()
                        .find(|b| b.tenure == m.bookkeeper)
                        .unwrap()
                        .seat
                        .endpoint(),
                )
            })
            .collect()
    }
}

#[test]
fn only_a_live_request_can_confirm_and_a_crossing_confirmation_beats_abandonment() {
    let w = World::new(12);
    let (mut a, mut b, mut c) = (w.node(7), w.node(4), w.node(13));
    let req = b.request(&w, 1, NOW);
    let offer = a.offer(&w, 4, &req, NOW).unwrap();
    assert_eq!(a.projection(&w), [(endpoint(7), endpoint(7))]);
    assert_eq!(
        a.offer(&w, 4, &req, Duration::from_secs(29)).unwrap().wire,
        offer.wire
    );
    assert_eq!(a.room.deadline(), Some(Duration::from_secs(30)));
    assert_eq!(
        b.confirm(&w, 13, &offer, NOW).err(),
        Some(Error::Ineligible)
    );
    let replaced = Link::new([255; 32], endpoint(4), endpoint(7), 1200);
    assert_eq!(
        b.room
            .confirm(w.peer(&replaced, NOW), &b.sign(), &offer)
            .err(),
        Some(Error::Ineligible)
    );
    let confirmed = b.confirm(&w, 7, &offer, NOW).unwrap();
    assert_eq!(b.confirm(&w, 7, &offer, NOW).err(), Some(Error::Expired));
    let deadline = Duration::from_secs(30);
    assert_eq!(a.room.expire(deadline).len(), 1);
    let _ = c.join(&w, &mut a, 9, deadline);
    assert_eq!(a.hear(&w, 4, &confirmed, deadline), Ok(true));
    assert_eq!(a.hear(&w, 13, &confirmed, deadline), Ok(false));
    assert_eq!(a.projection(&w).len(), 3);
    let mut copy = confirmed.clone();
    let Update::Admission { confirmation, .. } = &mut copy else {
        panic!()
    };
    *Arc::make_mut(&mut confirmation.wire).last_mut().unwrap() ^= 1;
    assert_eq!(c.hear(&w, 7, &copy, deadline), Err(Error::Invalid));
    assert_eq!(c.projection(&w).len(), 2);
    assert_eq!(c.hear(&w, 7, &confirmed, deadline), Ok(true));
    assert_eq!(a.projection(&w), c.projection(&w));
}

#[hegel::test(test_cases = 16)]
fn incomplete_reservations_follow_the_credit_and_cooldown_model(tc: TestCase) {
    let w = World::new(12);
    let (mut a, mut b) = (w.node(7), w.node(4));
    let mut now = NOW;
    for (n, gap) in [15, 30, 60, 120, 120, 120].into_iter().enumerate() {
        let req = b.request(&w, u8::try_from(n).unwrap(), now);
        let offer = a.offer(&w, 4, &req, now).unwrap();
        let started = now;
        let seconds = tc.draw(gs::integers::<u64>().max_value(29));
        let midway = now + Duration::from_secs(seconds);
        assert_eq!(a.offer(&w, 4, &req, midway).unwrap().wire, offer.wire);
        let due = a.room.deadline().unwrap();
        assert_eq!(due - started, Duration::from_secs(30));
        let cancelled = tc.draw(gs::booleans());
        if cancelled {
            b.room.cancel();
        }
        assert_eq!(
            b.confirm(&w, 7, &offer, if cancelled { midway } else { due })
                .err(),
            Some(Error::Expired)
        );
        assert_eq!(a.room.expire(due).len(), 1);
        now = due + Duration::from_secs(gap);
        assert_eq!(
            a.offer(&w, 4, &req, now - Duration::from_nanos(1)).err(),
            Some(Error::Busy)
        );
        if n >= 3 {
            assert!((due - started) * 5 <= now - started);
        }
    }
    let _ = b.join(&w, &mut a, 99, now);
    // The confirmation was already paid for, leaving three tokens.
    for n in 0..4 {
        let fresh = Evidence::start(
            &w.roster,
            endpoint(4),
            &key(5),
            Audience::General,
            [n; 32],
            [33; 32],
        )
        .unwrap();
        let result = a
            .verifier
            .verify(&w.roster, fresh.author(), fresh.wire(), &[], now);
        assert_eq!(result.is_ok(), n < 3);
    }
    let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
    assert_eq!(a.hear(&w, 4, &leave, now), Ok(true));
    assert_eq!(a.projection(&w).len(), 1);
}

#[test]
fn admission_through_a_follower_survives_departure_removal_and_reordered_proofs() {
    let mut w = World::new(15);
    let (mut a, mut b, mut c, mut d) = (w.node(7), w.node(4), w.node(13), w.node(16));
    let first = b.join(&w, &mut a, 1, NOW);
    c.hear(&w, 4, &first, NOW).unwrap();
    let second = c.join(&w, &mut b, 2, NOW);
    assert!(matches!(
        d.hear(&w, 13, &second, NOW),
        Err(Error::MissingProof(_))
    ));
    let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
    let revision = w.roster.active(&endpoint(7)).unwrap().account;
    w.roster = w.roster.remove(&key(3), revision, &[]).unwrap();
    assert_eq!(d.hear(&w, 7, &first, NOW), Err(Error::Ineligible));
    d.hear(&w, 13, &first, NOW).unwrap();
    d.hear(&w, 13, &leave, NOW).unwrap();
    d.hear(&w, 13, &second, NOW).unwrap();
    assert_eq!(d.projection(&w), [(endpoint(13), endpoint(13))]);
    c.hear(&w, 4, &leave, NOW).unwrap();
    assert_eq!(d.projection(&w), c.projection(&w));
    let _ = d.join(&w, &mut c, 3, NOW);
    assert_eq!(
        d.projection(&w),
        [(endpoint(13), endpoint(13)), (endpoint(16), endpoint(13))]
    );
}

#[test]
fn retirement_immediately_stops_the_old_device_and_acceptance_inherits_its_place() {
    let w = World::new(12);
    let (mut a, mut b, mut next) = (w.node(7), w.node(4), w.node(10));
    let first = b.join(&w, &mut a, 1, NOW);
    next.hear(&w, 4, &first, NOW).unwrap();
    let ab = w.link(7, 10);
    let ba = w.link(10, 7);
    let request = next
        .room
        .request_move(w.peer(&ba, NOW), &next.sign(), w.root.id(), [22; 32])
        .unwrap();
    assert_eq!(a.room.local_tenure(&w.roster), Some(w.root.id()));
    let key = a.sign();
    let change = Update::Retirement(
        a.room
            .hand_over(&mut a.verifier, w.peer(&ab, NOW), &request.record())
            .unwrap()
            .retire(&key)
            .unwrap(),
    );
    assert_eq!(a.projection(&w), [(endpoint(4), endpoint(4))]);
    b.hear(&w, 7, &change, NOW).unwrap();
    assert_eq!(b.projection(&w), a.projection(&w));
    let Update::Retirement(ref retirement) = change else {
        panic!()
    };
    let key = next.sign();
    let complete = next
        .room
        .accept_move(
            &mut next.verifier,
            w.peer(&ba, NOW),
            &key,
            &request,
            retirement,
        )
        .unwrap();
    assert_eq!(b.hear(&w, 10, &complete, NOW), Ok(true));
    assert_eq!(b.hear(&w, 10, &change, NOW), Ok(false));
    assert_eq!(
        b.projection(&w),
        [(endpoint(10), endpoint(10)), (endpoint(4), endpoint(4))]
    );
    let x = next.contact(&w, 4, true, NOW).unwrap();
    let y = b.contact(&w, 10, true, NOW).unwrap();
    b.hear(&w, 10, &x, NOW).unwrap();
    next.hear(&w, 4, &y, NOW).unwrap();
    assert_eq!(
        b.projection(&w),
        [(endpoint(10), endpoint(10)), (endpoint(4), endpoint(10))]
    );
    assert_eq!(b.projection(&w), next.projection(&w));
}

#[test]
fn moving_requires_the_requested_sibling_link_and_live_local_consent() {
    let w = World::new(12);
    let (mut a, mut next, mut other) = (w.node(7), w.node(10), w.node(4));
    let ab = w.link(7, 10);
    let ba = w.link(10, 7);
    let later_ab = Link::new([88; 32], endpoint(7), endpoint(10), 1200);
    let later_ba = Link::new([88; 32], endpoint(10), endpoint(7), 1200);
    let old = w.root.id();
    assert!(
        other
            .room
            .request_move(w.peer(&w.link(4, 7), NOW), &other.sign(), old, [1; 32])
            .is_err()
    );
    let first = next
        .room
        .request_move(w.peer(&ba, NOW), &next.sign(), old, [2; 32])
        .unwrap();
    assert!(
        a.room
            .hand_over(&mut a.verifier, w.peer(&later_ab, NOW), &first.record())
            .is_err()
    );
    assert!(
        a.room
            .hand_over(
                &mut a.verifier,
                w.peer(&w.link(7, 247), NOW),
                &first.record()
            )
            .is_err()
    );
    let second = next
        .room
        .request_move(w.peer(&ba, NOW), &next.sign(), old, [3; 32])
        .unwrap();
    let sibling = w
        .node(247)
        .room
        .request_move(w.peer(&w.link(247, 7), NOW), &key(248), old, [4; 32])
        .unwrap();
    let signing = a.sign();
    let record = a
        .room
        .hand_over(&mut a.verifier, w.peer(&ab, NOW), &first.record())
        .unwrap()
        .retire(&signing)
        .unwrap();
    assert_eq!(
        a.room
            .hand_over(
                &mut a.verifier,
                w.peer(&w.link(7, 247), NOW),
                &sibling.record()
            )
            .err(),
        Some(Error::Ineligible)
    );
    let signing = next.sign();
    for (peer, request, expected) in [
        (w.peer(&later_ba, NOW), &first, Error::Ineligible),
        (w.peer(&ba, NOW), &second, Error::Ineligible),
        (w.peer(&ba, crate::voice::TIMEOUT), &first, Error::Expired),
    ] {
        assert_eq!(
            next.room
                .accept_move(&mut next.verifier, peer, &signing, request, &record)
                .err(),
            Some(expected)
        );
        assert_eq!(next.room.local_tenure(&w.roster), None);
    }
    assert_eq!(a.room.local_tenure(&w.roster), None);
    assert!(a.room.awaiting_successor(&w.roster, old));
    let mut leaving = w.node(7);
    let leave = leaving.room.leave(&w.roster, &leaving.sign()).unwrap();
    next.hear(&w, 7, &leave, NOW).unwrap();
    assert_eq!(
        next.room
            .accept_move(
                &mut next.verifier,
                w.peer(&ba, NOW),
                &signing,
                &first,
                &record
            )
            .err(),
        Some(Error::Ineligible)
    );
    assert!(next.projection(&w).is_empty());
}

#[test]
fn reunion_over_the_mesh_limit_preserves_every_tenure_and_only_blocks_new_proposals() {
    let w = World::new(57);
    let (mut a, mut b) = (w.node(7), w.node(4));
    let b_proof = b.join(&w, &mut a, 1, NOW);
    for device in (13..=49).step_by(3) {
        let update = w.node(device).join(&w, &mut a, device, NOW);
        b.hear(&w, 7, &update, NOW).unwrap();
    }
    let before = a.room.members(&w.roster);
    assert_eq!(before.len(), 15);
    let loss = b.contact(&w, 7, false, NOW).unwrap();
    a.hear(&w, 4, &loss, NOW).unwrap();
    assert_eq!(
        b.room.own(&w.roster).unwrap().bookkeeper,
        b.room.own(&w.roster).unwrap().tenure
    );
    let left = w.node(52).join(&w, &mut a, 52, NOW);
    let mut late = w.node(55);
    late.hear(&w, 4, &b_proof, NOW).unwrap();
    let right = late.join(&w, &mut b, 55, NOW);
    a.hear(&w, 4, &right, NOW).unwrap();
    b.hear(&w, 7, &left, NOW).unwrap();
    let up = b.contact(&w, 7, true, NOW).unwrap();
    a.hear(&w, 4, &up, NOW).unwrap();
    assert_eq!(a.hear(&w, 4, &loss, NOW), Ok(false));
    assert_eq!(a.projection(&w), b.projection(&w));
    let after = a.room.members(&w.roster);
    assert_eq!(after.len(), 17);
    assert!(after.iter().all(|m| m.bookkeeper == w.root.id()));
    assert!(
        before
            .iter()
            .all(|old| after.iter().any(|new| new.tenure == old.tenure))
    );
    let request = w.node(58).request(&w, 58, NOW);
    assert_eq!(a.offer(&w, 58, &request, NOW).err(), Some(Error::Full));
    assert_eq!(b.offer(&w, 58, &request, NOW).err(), Some(Error::Full));
}

#[hegel::test(test_cases = 32)]
fn component_elections_follow_reciprocal_contact_maxima_in_any_order(tc: TestCase) {
    let w = World::new(15);
    let (mut a, mut b, mut c, mut observer) = (w.node(7), w.node(4), w.node(13), w.node(16));
    let ab = b.join(&w, &mut a, 4, NOW);
    let ac = c.join(&w, &mut a, 13, NOW);
    b.hear(&w, 7, &ac, NOW).unwrap();
    c.hear(&w, 7, &ab, NOW).unwrap();
    for update in [&ac, &ab] {
        observer.hear(&w, 7, update, NOW).unwrap();
    }
    let mut nodes = [a, b, c];
    let endpoints = [7, 4, 13];
    let mut sides = [[None; 3]; 3];
    for (from, to) in [(0, 1), (0, 2), (1, 0), (2, 0)] {
        sides[from][to] = Some((0, true));
    }
    let mut reports = vec![];
    for n in 1..=18 {
        let from = tc.draw(gs::integers::<usize>().max_value(2));
        let to = (from + 1 + usize::from(tc.draw(gs::booleans()))) % 3;
        let up =
            tc.draw(gs::booleans()) || !reports.iter().any(|&(_, i, j, _, _)| i == from && j == to);
        let record = nodes[from].contact(&w, endpoints[to], up, NOW).unwrap();
        reports.push((n, from, to, up, record));
    }
    while !reports.is_empty() {
        let idx = tc.draw(gs::integers::<usize>().max_value(reports.len() - 1));
        let (n, i, j, up, report) = reports.swap_remove(idx);
        observer.hear(&w, 7, &report, NOW).unwrap();
        assert_eq!(observer.hear(&w, 4, &report, NOW), Ok(false));
        if sides[i][j].is_none_or(|(rank, _)| n > rank) {
            sides[i][j] = Some((n, up));
        }
        let edge = |i: usize, j: usize| {
            matches!(sides[i][j], Some((_, true))) && matches!(sides[j][i], Some((_, true)))
        };
        // Independent reachability oracle for three vertices: zero,
        // one or two hops suffice, even if a direct edge is missing.
        let expected: Vec<_> = (0..3)
            .map(|i| {
                let leader = (0..3)
                    .find(|&j| i == j || edge(i, j) || (0..3).any(|k| edge(i, k) && edge(k, j)))
                    .unwrap();
                (endpoint(endpoints[i]), endpoint(endpoints[leader]))
            })
            .collect();
        assert_eq!(observer.projection(&w), expected);
    }
}

#[hegel::test(test_cases = 16)]
fn replay_of_evicted_roots_costs_the_supplier_not_the_original_signer(tc: TestCase) {
    let w = World::new(12);
    let mut verifier = Verifier::default();
    let mut proofs = Vec::new();
    for i in 0..9 {
        let proof = Evidence::start(
            &w.roster,
            endpoint(7),
            &key(8),
            Audience::General,
            [i; 32],
            [22; 32],
        )
        .unwrap();
        verifier
            .verify(
                &w.roster,
                proof.author(),
                proof.wire(),
                &[],
                Duration::from_secs(15 * u64::from(i)),
            )
            .unwrap();
        proofs.push(proof);
    }
    let now = Duration::from_secs(180);
    let link = w.link(4, 13);
    let offset = tc.draw(gs::integers::<usize>().max_value(4));
    for i in 0..5 {
        let p = &proofs[(offset + i) % 5];
        assert_eq!(
            verifier
                .verify(&w.roster, p.author(), p.wire(), &[], now)
                .err(),
            Some(Error::Replay)
        );
        let result = verifier.recover(w.peer(&link, now), p.author(), p.wire(), &[]);
        if i == 4 {
            assert_eq!(
                result.err(),
                Some(Error::Backpressure {
                    account: stable(&w.roster, 13),
                    resume: now + Duration::from_secs(15)
                })
            );
        } else {
            assert_eq!(result.unwrap().id(), p.id());
        }
    }
    for n in 10..15 {
        let fresh = Evidence::start(
            &w.roster,
            endpoint(7),
            &key(8),
            Audience::General,
            [n; 32],
            [33; 32],
        )
        .unwrap();
        let result = verifier.verify(
            &w.roster,
            fresh.author(),
            fresh.wire(),
            &[],
            if n == 14 { NOW } else { now },
        );
        assert_eq!(result.is_ok(), n < 14);
    }
}
