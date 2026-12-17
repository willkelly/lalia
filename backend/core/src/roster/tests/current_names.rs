use super::*;
use hegel::{TestCase, generators as gs};
use pairing::{
    pair,
    revocation::{certified, revoke},
};
use std::sync::LazyLock;

static BASE: LazyLock<Roster> =
    LazyLock::new(|| genesis().1.invite(&key(41), certified(2)).unwrap());

#[test]
fn carry_signs_the_signup_fallback_once_even_after_rotation() {
    let base = &*BASE;
    let id = live(base, 2).account;
    let empty = CurrentNames::default();
    assert_eq!(empty.set(base, id, &key(2), "Alice").unwrap(), empty);
    let first = empty.carry(base, id, &key(2), "Alice").unwrap();
    assert_eq!(first.carry(base, id, &key(2), "Other"), Err(Error::Stale));
    let next = base.rotate_root(id, &key(2), &key(75)).unwrap();
    assert_eq!(
        first.carry(&next, id, &key(2), "Alice"),
        Err(Error::Unauthorized)
    );
    let carried = first.carry(&next, id, &key(75), "Alice").unwrap();
    let name = carried.get(&next, &id).unwrap();
    assert_eq!(name.counter(), 1);
    assert_eq!(name.name(), "Alice");
    assert_ne!(name.term(), first.get(base, &id).unwrap().term());
    let removed = next.remove_with_names(&key(1), id, &[], &carried).unwrap();
    assert!(carried.carry(&removed, id, &key(75), "Alice").is_err());
    let legacy = base.set_display_name(id, &key(2), "Legacy").unwrap();
    let absent = legacy.remove_with_names(&key(1), id, &[], &empty).unwrap();
    assert_eq!(absent.display_name(&id), Some("Alice"));
    let replay = absent
        .directory()
        .verify(&absent.pin(), absent.tip())
        .unwrap();
    assert_eq!(replay.display_name(&id), Some("Alice"));
}

#[test]
fn alternating_names_replace_one_value_without_moving_any_grant() {
    let base = &*BASE;
    let revision = live(base, 2).account;
    let founder = live(base, 1).account;
    let before = (
        base.tip(),
        base.controls().to_vec(),
        base.history_frontier(),
        base.grants(),
    );
    let initial = CurrentNames::default()
        .set(base, founder, &key(1), "Host")
        .unwrap();
    assert_eq!(
        initial.set(base, revision, &key(2), "Alice").unwrap(),
        initial
    );
    let mut names = initial.clone();
    for i in 1..=128 {
        let text = if i % 2 == 1 { "Jose\u{301}" } else { "Alice" };
        names = names.set(base, revision, &key(2), text).unwrap();
        let winner = names.get(base, &revision).unwrap();
        assert_eq!(winner.counter(), i);
        assert_eq!(winner.name(), if i % 2 == 1 { "José" } else { "Alice" });
        assert_eq!(names.iter(base).count(), 2);
        assert_eq!(names.get(base, &founder), initial.get(base, &founder));
    }
    assert!(initial.get(base, &revision).is_none());
    assert_eq!(
        before,
        (
            base.tip(),
            base.controls().to_vec(),
            base.history_frontier(),
            base.grants()
        )
    );
    let paired = pair(base, 2, 3);
    let rekeyed = revoke(&paired, 3, 13, &[2], &[]);
    for view in [&paired, &rekeyed] {
        assert_eq!(names.revalidated(view), names);
        assert_eq!(names.set(view, revision, &key(2), "Alice").unwrap(), names);
        for seed in [1, 22, 42, 43] {
            assert_eq!(
                names.set(view, revision, &key(seed), "Alice"),
                Err(Error::Unauthorized)
            );
        }
    }
}

#[test]
fn the_signed_statement_binds_every_field_and_preserves_optional_bytes() {
    let base = &*BASE;
    let revision = live(base, 2).account;
    let names = CurrentNames::default()
        .set(base, revision, &key(2), "First")
        .unwrap();
    let first = names.get(base, &revision).unwrap();
    let fields = vec![
        bytes(NET),
        bytes(base.pin().genesis),
        bytes(base.stable_account(&revision).unwrap()),
        bytes(revision),
        bytes(revision),
        Unsigned(u64::MAX),
        Text("Last".into()),
        Array(vec![]),
        Map(vec![("future".into(), Bytes(vec![0, 255]))]),
    ];
    let wire = signed::sign("accountName", &fields, &[&key(2)]).unwrap();
    let last = names.merge(base, revision, &wire).unwrap();
    let winner = last.get(base, &revision).unwrap();
    assert_eq!(winner.wire(), wire);
    assert_eq!(
        CurrentNames::from_records(base, [(revision, winner.wire())]).unwrap(),
        last
    );
    assert_eq!(
        winner.id(),
        signed::verify(&wire, &[public(&key(2))], &[]).unwrap().id()
    );
    assert_eq!(last.set(base, revision, &key(2), "Last").unwrap(), last);
    assert_eq!(
        last.set(base, revision, &key(2), "Next"),
        Err(Error::Record(signed::Error::Limit))
    );
    let mut corrupt = wire.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    let mut bad = vec![
        corrupt,
        signed::sign("netAccount", &fields, &[&key(2)]).unwrap(),
        signed::sign("accountName", &fields, &[&key(42)]).unwrap(),
        signed::sign("accountName", &fields, &[&key(2), &key(42)]).unwrap(),
    ];
    for i in 0..5 {
        bad.push(resign(&wire, 2, |f| f[i] = bytes([0; 32])));
    }
    for invalid in ["", "a  b", "Jose\u{301}", &"é".repeat(65)] {
        bad.push(resign(&wire, 2, |f| f[6] = Text(invalid.into())));
    }
    bad.push(resign(&wire, 2, |f| f[5] = Unsigned(0)));
    bad.push(resign(&wire, 2, |f| f.insert(7, Null)));
    let required = resign(&wire, 2, |f| f[7] = Array(vec![Text("future".into())]));
    assert_eq!(
        names.merge(base, revision, &required),
        Err(Error::Unsupported)
    );
    for invalid in bad {
        assert!(names.merge(base, revision, &invalid).is_err());
        assert!(
            CurrentNames::from_records(base, [(revision, first.wire()), (revision, &invalid)])
                .is_err()
        );
    }
    let next = names.set(base, revision, &key(2), "Next").unwrap();
    assert_eq!(next.get(base, &revision).unwrap().counter(), 2);
}

#[test]
fn a_witness_uses_the_parent_view_and_a_cut_covers_rival_revisions() {
    let (_, founder) = genesis();
    let left = founder.invite(&key(41), account(2)).unwrap();
    let right = founder.invite(&key(41), devices(2, &[2, 3])).unwrap();
    let revision = live(&left, 2).account;
    let rival = live(&right, 2).account;
    let first = CurrentNames::default()
        .set(&left, revision, &key(2), "First")
        .unwrap();
    let witness = first.get(&left, &revision).unwrap();
    let removed = left.remove(&key(1), revision, &[]).unwrap();
    let joined = right.merge(removed.directory()).unwrap();
    let decision = joined.change(&removed.history_frontier()[0]).unwrap();
    let parents = joined.history_view(&decision.parents).unwrap();
    assert_eq!(
        &parents
            .verify_account_name(revision, witness.wire())
            .unwrap(),
        witness
    );
    assert!(right.verify_account_name(rival, witness.wire()).is_err());
    let other = CurrentNames::default()
        .set(&right, rival, &key(2), "Other")
        .unwrap();
    assert!(
        joined
            .verify_account_name(rival, other.get(&right, &rival).unwrap().wire())
            .is_err()
    );
    let freeze = Proof::Change(accounts::control(&left, 2, "add", true));
    let frozen = left.append(&serde_json::to_vec(&freeze).unwrap()).unwrap();
    let disputed = left.merge(right.directory()).unwrap();
    assert_eq!(
        CurrentNames::from_records(
            &disputed,
            [
                (revision, witness.wire()),
                (rival, other.get(&right, &rival).unwrap().wire())
            ],
        ),
        Err(Error::IdentityConflict)
    );
    for view in [&removed, &joined, &frozen, &disputed] {
        assert!(first.get(view, &revision).is_none());
        assert_eq!(first.iter(view).count(), 0);
        assert!(first.merge(view, revision, witness.wire()).is_err());
        assert!(first.set(view, revision, &key(2), "First").is_err());
    }
    for view in [&removed, &joined] {
        assert_eq!(first.revalidated(view), CurrentNames::default());
        assert!(CurrentNames::from_records(view, [(revision, witness.wire())]).is_err());
    }
    for view in [&frozen, &disputed] {
        assert_eq!(first.revalidated(view), first);
        assert_eq!(
            CurrentNames::from_records(view, [(revision, witness.wire())]).unwrap(),
            first
        );
    }
    let cut = frozen
        .remove_with_names(&key(1), revision, &[], &first)
        .unwrap();
    assert_eq!(cut.display_name(&revision), None);
}

#[test]
fn an_independent_invitation_restores_the_parked_terms_counter() {
    let base = &*BASE;
    let invited = base.invite(&key(42), account(3)).unwrap();
    let id = live(&invited, 3).account;
    let first = CurrentNames::default()
        .set(&invited, id, &key(3), "First")
        .unwrap();
    let old = first.get(&invited, &id).unwrap().wire();
    let high = resign(old, 3, |fields| fields[5] = Unsigned(50));
    let names = first.merge(&invited, id, &high).unwrap();

    // The inviter froze without witnessing this invitation.
    let freeze = Proof::Change(accounts::control(base, 2, "add", true));
    let parked = invited
        .append(&serde_json::to_vec(&freeze).unwrap())
        .unwrap();
    assert!(names.get(&parked, &id).is_none());
    assert!(names.merge(&parked, id, &high).is_err());
    assert!(names.carry(&parked, id, &key(3), "Other").is_err());
    let saved = names.revalidated(&parked);
    let restored = parked.invite(&key(41), account(3)).unwrap();
    let next = saved.set(&restored, id, &key(3), "New").unwrap();
    assert_eq!(next.get(&restored, &id).unwrap().counter(), 51);
    assert_eq!(next.merge(&restored, id, &high).unwrap(), next);
    assert_eq!(
        CurrentNames::from_records(&parked, [(id, high.as_slice()), (id, old)]).unwrap(),
        saved
    );
}

#[hegel::test(test_cases = 48, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn current_names_converge_after_forks_reordering_and_stale_restores(tc: TestCase) {
    let base = &*BASE;
    let revision = live(base, 2).account;
    let mut copies = [CurrentNames::default(), CurrentNames::default()];
    let mut records = vec![];
    let mut counters = [0u64; 2];
    for (i, side) in tc
        .draw(
            gs::vecs(gs::integers::<usize>().max_value(1))
                .min_size(2)
                .max_size(10),
        )
        .into_iter()
        .enumerate()
    {
        copies[side] = copies[side]
            .set(base, revision, &key(2), &format!("Name {i}"))
            .unwrap();
        counters[side] += 1;
        let record = copies[side].get(base, &revision).unwrap();
        assert_eq!(record.counter(), counters[side]);
        records.push(record.clone());
    }
    let winner = records
        .iter()
        .max_by_key(|n| (n.counter(), n.id()))
        .unwrap();
    let restored =
        CurrentNames::from_records(base, records.iter().rev().map(|r| (revision, r.wire())))
            .unwrap();
    assert_eq!(restored.get(base, &revision), Some(winner));
    for copy in &mut copies {
        for record in &records {
            *copy = copy.merge(base, revision, record.wire()).unwrap();
        }
        assert_eq!(*copy, restored);
    }
    let next = restored.set(base, revision, &key(2), "After").unwrap();
    assert_eq!(
        next.get(base, &revision).unwrap().counter(),
        winner.counter() + 1
    );
}

#[hegel::test(test_cases = 32, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn current_names_follow_the_unique_successor_not_the_highest_counter(tc: TestCase) {
    let mut roster = BASE.clone();
    let revision = live(&roster, 2).account;
    let mut signer = 2;
    let mut names = CurrentNames::default();
    for seed in 75..=tc.draw(gs::integers::<u8>().min_value(75).max_value(78)) {
        names = names
            .set(&roster, revision, &key(signer), &format!("Term {seed}"))
            .unwrap();
        let old = names.get(&roster, &revision).unwrap();
        let high = resign(old.wire(), signer, |fields| {
            fields[5] = Unsigned(tc.draw(gs::integers::<u64>().min_value(2)))
        });
        names = names.merge(&roster, revision, &high).unwrap();
        let rotated = roster
            .rotate_root(revision, &key(signer), &key(seed))
            .unwrap();
        assert_eq!(names.revalidated(&rotated), CurrentNames::default());
        assert!(CurrentNames::from_records(&rotated, [(revision, high.as_slice())]).is_err());
        let carried = names
            .set(
                &rotated,
                revision,
                &key(seed),
                names.get(&roster, &revision).unwrap().name(),
            )
            .unwrap();
        let new = carried.get(&rotated, &revision).unwrap();
        assert_eq!(
            (new.term(), new.counter()),
            (rotated.history_frontier()[0], 1)
        );
        assert!(carried.merge(&rotated, revision, &high).is_err());
        assert!(
            carried
                .set(&rotated, revision, &key(signer), new.name())
                .is_err()
        );
        let rival = roster
            .rotate_root(revision, &key(signer), &key(79))
            .unwrap();
        let fork = rotated.merge(rival.directory()).unwrap();
        assert!(carried.get(&fork, &revision).is_none());
        assert_eq!(carried.revalidated(&fork), CurrentNames::default());
        assert!(fork.verify_account_name(revision, new.wire()).is_err());
        signer = seed;
        roster = rotated;
        names = carried;
    }
}
