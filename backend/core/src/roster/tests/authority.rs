use super::*;

#[test]
fn both_roots_consent_and_only_the_successor_can_exercise_authority() {
    let (_, base) = genesis();
    let base = base.invite(&key(41), account(2)).unwrap();
    let founder = live(&base, 1);
    let alice = live(&base, 2);
    let before = base.trust(&key(1), alice.account).unwrap();
    for reused in [1, 2, 21, 42] {
        assert!(
            before
                .rotate_root(founder.account, &key(1), &key(reused))
                .is_err()
        );
    }
    assert!(
        before
            .rotate_root(founder.account, &key(2), &key(71))
            .is_err()
    );
    let after = before
        .rotate_root(founder.account, &key(1), &key(71))
        .unwrap();
    assert_eq!(after.account_root(&founder.account), Some(public(&key(71))));
    assert_eq!(live(&after, 1), founder);
    assert!(!after.account_requires_update(&founder.account));
    assert!(after.withdraw_trust(&key(1), alice.account).is_err());
    assert!(after.withdraw_trust(&key(71), alice.account).is_ok());
    assert!(
        after
            .rotate_root(founder.account, &key(71), &key(1))
            .is_err()
    );
    let twice = after
        .rotate_root(founder.account, &key(71), &key(72))
        .unwrap();
    let mut evidence = twice.directory.clone();
    evidence.changes.reverse();
    let reopened = evidence.verify(&twice.pin(), twice.tip()).unwrap();
    assert_eq!(
        reopened.account_root(&founder.account),
        Some(public(&key(72)))
    );
    let historical = reopened.history_view(&before.history_frontier()).unwrap();
    assert_eq!(
        historical.account_root(&founder.account),
        Some(public(&key(1)))
    );
    assert!(reopened.withdraw_trust(&key(71), alice.account).is_err());
    assert!(reopened.withdraw_trust(&key(72), alice.account).is_ok());

    let mut change = after
        .change(after.relay_order().last().unwrap())
        .unwrap()
        .clone();
    // A valid old-root signature cannot substitute for acceptance by the
    // designated new key. Nor can the acceptance move to an earlier tip.
    for tamper in [false, true] {
        if tamper {
            let Action::Account { payload, .. } = &mut change.action else {
                panic!()
            };
            *payload.last_mut().unwrap() ^= 1;
            change.parents = before.history_frontier();
        } else {
            change.parents = base.history_frontier();
        }
        let statement = Statement::control(
            NET,
            &change.parents,
            &change.issuers,
            &base.members[&founder.account],
            &change.action,
        )
        .unwrap();
        change.wire = statement.sign(&[&key(1)]).unwrap();
        change.id = statement.verify(&change.wire, &[public(&key(1))]).unwrap();
        assert!(
            before
                .append(&serde_json::to_vec(&Proof::Change(change.clone())).unwrap())
                .is_err()
        );
    }
}

#[test]
fn concurrent_root_actions_cannot_choose_a_winner_or_reinstate_spent_authority() {
    let (_, base) = genesis();
    let base = base.invite(&key(41), account(2)).unwrap();
    let founder = live(&base, 1).account;
    let alice = live(&base, 2).account;
    let first = base.rotate_root(founder, &key(1), &key(71)).unwrap();
    let sibling = base.rotate_root(founder, &key(1), &key(72)).unwrap();
    let both = converge(&first, &sibling);
    assert_eq!(both.account_root(&founder), None);
    assert!(both.active(&endpoint(1)).is_none());
    assert_eq!(live(&both, 2).account, alice);
    let stale = base.trust(&key(1), alice).unwrap();
    let union = converge(&first, &stale);
    assert!(union.members[&alice].trust.is_empty());
    assert!(union.trust(&key(71), alice).is_ok());
}

#[test]
fn pairing_after_rotation_preserves_admission_and_excludes_an_unseen_pairing() {
    let (_, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let id = live(&base, 2).account;
    let approved = base
        .pair_device(&key(2), id, pairing::request(base.pin(), id, 3))
        .unwrap();
    let stale = approved
        .pair_device(&key(2), id, pairing::request(base.pin(), id, 4))
        .unwrap();
    let rotated = approved.rotate_root(id, &key(2), &key(72)).unwrap();
    let request = pairing::request(base.pin(), id, 5);
    assert!(rotated.pair_device(&key(2), id, request.clone()).is_err());
    let paired = rotated.pair_device(&key(72), id, request).unwrap();
    let merged = converge(&paired, &stale);
    assert_eq!(live(&merged, 3), live(&approved, 3));
    assert!(merged.active(&endpoint(4)).is_none());
    assert_eq!(live(&merged, 5).membership, live(&base, 2).membership);
    assert_eq!(merged.stable_account(&id), base.stable_account(&id));
    assert!(merged.invite(&key(45), account(6)).is_ok());
}
