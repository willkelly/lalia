use super::*;
use crate::voice::room::records::*;

fn from_secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

#[test]
fn replaying_a_compacted_parent_cannot_settle_a_new_reservation_or_reset_its_penalty() {
    let w = World::new(12);
    let (mut a, mut b) = (w.node(7), w.node(4));
    let mut history = vec![];
    for inc in 1..=2 {
        history.push(b.join(&w, &mut a, inc, NOW));
        let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
        a.hear(&w, 4, &leave, NOW).unwrap();
    }
    a.room.compact();
    let req = b.request(&w, 3, from_secs(60));
    a.offer(&w, 4, &req, from_secs(60)).unwrap();
    assert_eq!(a.hear(&w, 13, &history[0], from_secs(60)), Ok(true));
    assert_eq!(a.room.deadline(), Some(from_secs(90)));
    assert_eq!(a.room.expire(from_secs(90)).len(), 1);
    a.room.compact();
    assert_eq!(a.hear(&w, 13, &history[0], from_secs(90)), Ok(true));
    assert_eq!(
        a.offer(&w, 4, &req, from_secs(104)).err(),
        Some(Error::Busy)
    );
    a.offer(&w, 4, &req, from_secs(105)).unwrap();
}

#[test]
fn a_late_confirmation_settles_its_exact_slot_even_after_a_higher_mark() {
    let w = World::new(12);
    let (mut a, mut guest, mut moved) = (w.node(7), w.node(4), w.node(10));
    let admission = guest.join(&w, &mut a, 1, NOW);
    moved.hear(&w, 4, &admission, NOW).unwrap();
    // A partition moves the original caller to device 10 twice, with
    // different ordinals. The issuer sees the first one leave.
    let early = super::merging::handover(&w, &mut w.node(7), &mut moved, 1, 2);
    guest.hear(&w, 7, &early, NOW).unwrap();
    let leave = moved.room.leave(&w.roster, &moved.sign()).unwrap();
    guest.hear(&w, 10, &leave, NOW).unwrap();
    let request = moved.request(&w, 3, NOW);
    let offer = guest.offer(&w, 10, &request, NOW).unwrap();
    let proof = moved.confirm(&w, 4, &offer, NOW).unwrap();
    let mut other = w.node(10);
    let late = super::merging::handover(&w, &mut w.node(7), &mut other, 3, 4);
    guest.hear(&w, 7, &late, NOW).unwrap();
    // Advance one hop further so the late departure unambiguously
    // supersedes the first, independently of record ID tie breaking.
    let mut last = w.node(247);
    last.hear(&w, 7, &late, NOW).unwrap();
    let onward = super::merging::handover(&w, &mut other, &mut last, 1, 5);
    guest.hear(&w, 10, &onward, NOW).unwrap();
    let leave = last.room.leave(&w.roster, &last.sign()).unwrap();
    guest.hear(&w, 247, &leave, NOW).unwrap();
    assert!(guest.room.deadline().is_some());
    guest.hear(&w, 10, &proof, NOW).unwrap();
    assert_eq!(guest.room.deadline(), None);
    assert_eq!(guest.projection(&w), [(endpoint(4), endpoint(4))]);
}

#[test]
fn late_confirmation_uses_the_fourth_credit_and_settles_a_newer_slot() {
    let w = World::new(12);
    let (mut issuer, mut original) = (w.node(7), w.node(4));
    let req = original.request(&w, 1, NOW);
    let first = issuer.offer(&w, 4, &req, NOW).unwrap();
    let proof = original.confirm(&w, 7, &first, NOW).unwrap();
    let mut next = w.node(4);
    for (inc, t) in [(2, 45), (3, 105), (4, 195)] {
        assert_eq!(issuer.room.expire(issuer.room.deadline().unwrap()).len(), 1);
        let req = next.request(&w, inc, from_secs(t));
        issuer.offer(&w, 4, &req, from_secs(t)).unwrap();
    }
    let now = from_secs(195);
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
        issuer
            .verifier
            .verify(&w.roster, root.author(), root.wire(), &[], now)
            .unwrap();
    }
    assert_eq!(issuer.hear(&w, 4, &proof, now), Ok(true));
    assert_eq!(issuer.room.deadline(), None);
    let leave = original.room.leave(&w.roster, &original.sign()).unwrap();
    issuer.hear(&w, 4, &leave, now).unwrap();
    let req = original.request(&w, 5, from_secs(210));
    issuer.offer(&w, 4, &req, from_secs(210)).unwrap();
    issuer.room.expire(from_secs(240));
    // Confirmation must have restarted the penalty ladder at 15 seconds.
    issuer.offer(&w, 4, &req, from_secs(255)).unwrap();
}

#[test]
fn a_quiet_interval_resets_backoff_and_expiry_needs_no_signer() {
    let w = World::new(12);
    let (mut a, mut b, mut c) = (w.node(7), w.node(4), w.node(13));
    let req = b.request(&w, 1, NOW);
    a.offer(&w, 4, &req, NOW).unwrap();
    a.room.expire(from_secs(30));
    let mut proposals = BTreeMap::new();
    for node in [&mut b, &mut c] {
        let req = node.request(&w, 2, from_secs(630));
        let offer = a.offer(&w, node.endpoint, &req, from_secs(630)).unwrap();
        proposals.insert(endpoint(node.endpoint), offer);
    }
    let releases = a.room.expire(from_secs(660));
    assert_eq!(releases.len(), 2);
    assert!(a.room.deadline().is_none());
    assert!(a.room.expire(from_secs(660)).is_empty());
    for release in releases {
        let node = if release.endpoint == endpoint(4) {
            &b
        } else {
            &c
        };
        let proposal = &proposals[&release.endpoint];
        let record = release
            .for_peer(&a.room, w.peer(&w.link(7, node.endpoint), from_secs(660)))
            .unwrap();
        let link = w.link(node.endpoint, 7);
        let on_time = w.peer(&link, from_secs(659));
        assert_eq!(node.room.abandoned(on_time, &record, proposal), Ok(()));
        let other = if node.endpoint == 4 { 13 } else { 4 };
        assert!(
            node.room
                .abandoned(on_time, &record, &proposals[&endpoint(other)])
                .is_err()
        );
        assert_eq!(
            node.room
                .abandoned(w.peer(&link, from_secs(660)), &record, proposal),
            Err(Error::Expired)
        );
    }
    let req = b.request(&w, 3, from_secs(675));
    assert_eq!(
        a.offer(&w, 4, &req, from_secs(674)).err(),
        Some(Error::Busy)
    );
    a.offer(&w, 4, &req, from_secs(675)).unwrap();
}

#[test]
fn hearing_history_before_join_does_not_create_a_succession() {
    let w = World::new(15);
    let (mut a, mut b, mut c, mut d) = (w.node(7), w.node(4), w.node(13), w.node(16));
    let first = b.join(&w, &mut a, 1, NOW);
    c.hear(&w, 4, &first, NOW).unwrap();
    let _ = c.join(&w, &mut a, 2, NOW);
    let request = d.request(&w, 3, NOW);
    let offer = c.offer(&w, 16, &request, NOW).unwrap();
    let checked = offer.check(&w.roster, w.root.id(), PROPOSE).unwrap();
    assert_eq!(checked.body[2], Unsigned(0));
    let down = c.contact(&w, 7, false, NOW).unwrap();
    a.hear(&w, 13, &down, NOW).unwrap();
    let leave = b.room.leave(&w.roster, &b.sign()).unwrap();
    c.hear(&w, 4, &leave, NOW).unwrap();
    let request = b.request(&w, 4, NOW);
    let offer = c.offer(&w, 4, &request, NOW).unwrap();
    assert_eq!(
        offer.check(&w.roster, w.root.id(), PROPOSE).unwrap().body[2],
        Unsigned(1)
    );
}
