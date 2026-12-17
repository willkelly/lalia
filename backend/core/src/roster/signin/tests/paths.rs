use super::*;

fn endpoint(n: u8) -> Id {
    public(&key(n + 20))
}

fn unlinked(n: u8) -> Account {
    Account::certify(
        [91; 32],
        &key(n),
        &[Device {
            incarnation: [n; 32],
            endpoint: &key(n + 20),
            signing_key: &key(n + 40),
        }],
    )
    .unwrap()
}

fn cut(view: &Roster, n: u8) -> Roster {
    let device = view.active(&endpoint(n)).unwrap().device;
    let wraps = view
        .grants()
        .into_iter()
        .filter(|g| g.device != device)
        .map(|g| (g.device, [19; 80]))
        .collect();
    view.revoke_with_recovery(
        &key(1),
        revision(view),
        HistoryRekey {
            parent: view.tip(),
            public: recipient(19),
            device,
            wraps,
        },
        &[],
        [19; 80],
    )
    .unwrap()
}

fn remove(view: &Roster, by: u8, target: u8) -> Result<Roster, Error> {
    let notice = view
        .sign_in_notices(revision(view))
        .find(|n| n.endpoint == endpoint(target))
        .unwrap();
    let wraps = view
        .grants()
        .into_iter()
        .filter(|g| g.account == notice.revision && g.device != notice.device)
        .map(|g| (g.device, [28; 80]))
        .collect();
    view.remove_sign_in(
        &key(40 + by),
        notice.grant,
        HistoryRekey {
            parent: view.tip(),
            public: recipient(28),
            device: notice.device,
            wraps,
        },
        &[],
        [29; 80],
    )
}

#[test]
fn only_an_older_surviving_sibling_can_remove_an_exact_sign_in() {
    let (base, _, _) = enrolled();
    let older = add(&base, 2, 10);
    let later = add(&older, 3, 11);
    let concurrent = later.merge(add(&base, 4, 12).directory()).unwrap();
    for (by, target) in [(3, 2), (2, 2), (4, 3), (3, 4), (5, 2)] {
        assert!(remove(&concurrent, by, target).is_err(), "{by} -> {target}");
    }
    assert!(remove(&cut(&later, 2), 2, 3).is_err());
    let removed = remove(&concurrent, 2, 3).unwrap();
    let account = revision(&removed);
    let id = removed.history_frontier()[0];
    let proof = removed.control(&id).unwrap();
    let replayed = concurrent.append(&proof).unwrap();
    assert_eq!(replayed.tip(), removed.tip());
    assert_eq!(replayed.history_key(&account), Some(recipient(28)));
    assert_eq!(
        replayed.recovery(&account).unwrap().wraps[&recipient(28)],
        [29; 80]
    );
    assert!(replayed.active(&endpoint(3)).is_none());
    for n in [1, 2, 4] {
        assert_eq!(
            replayed.active(&endpoint(n)),
            concurrent.active(&endpoint(n))
        );
    }
    let change = removed
        .directory
        .changes
        .iter()
        .find(|c| c.id == id)
        .unwrap();
    let old = signed::verify(
        &change.wire,
        &[public(&key(42))],
        &["channel-roles", "network-trust", "witnessed-runs"],
    )
    .unwrap();
    assert!(old.fields().is_none());
    for mutation in 0..5 {
        let mut altered = change.clone();
        let Action::Revoke { sign_in, rekey, .. } = &mut altered.action else {
            unreachable!()
        };
        match mutation {
            0 => *sign_in = None,
            1 => sign_in.as_mut().unwrap().0[0] ^= 1,
            2 => sign_in.as_mut().unwrap().1 = concurrent.active(&endpoint(1)).unwrap().device,
            3 => rekey.device = concurrent.active(&endpoint(4)).unwrap().device,
            _ => {
                rekey.wraps.pop_first();
            }
        }
        let mut directory = removed.directory.clone();
        directory.changes.push(altered);
        assert!(directory.verify(&removed.pin, removed.pin.genesis).is_err());
    }
    for (by, target) in [(3, 2), (4, 3), (3, 3)] {
        assert_eq!(
            received_cut(&concurrent, by, target, target, 28).unwrap_err(),
            Error::Unauthorized
        );
    }
}

// Bypass local eligibility. Sign the actual parent, claimed grant and
// complete survivor list, including when the signer is no longer active.
fn received_cut(
    view: &Roster,
    by: u8,
    target: u8,
    grant_for: u8,
    generation: u8,
) -> Result<Roster, Error> {
    let account = revision(view);
    let id = |n| {
        view.members
            .values()
            .flat_map(|m| &m.devices)
            .find(|(_, cert)| cert.endpoint == endpoint(n))
            .unwrap()
            .0
    };
    let device = *id(target);
    let grant = view
        .sign_in_notices(account)
        .find(|n| n.endpoint == endpoint(grant_for))
        .unwrap()
        .grant;
    let wraps = view
        .grants()
        .into_iter()
        .filter(|g| g.account == account && g.device != device)
        .map(|g| (g.device, [generation; 80]))
        .collect();
    let action = Action::Revoke {
        rekey: HistoryRekey {
            parent: view.tip(),
            public: recipient(generation),
            device,
            wraps,
        },
        heads: vec![],
        sign_in: Some((grant, *id(by))),
    };
    let parents = view.history_frontier();
    let issuers = vec![account];
    let mut statement = Statement::control(
        view.network(),
        &parents,
        &issuers,
        &view.members[&account],
        &action,
    )
    .unwrap();
    statement
        .extensions()
        .push(("recoveryHistory".into(), Bytes(vec![29; 80])));
    let signer = key(40 + by);
    let wire = statement.sign(&[&signer]).unwrap();
    let id = statement.verify(&wire, &[public(&signer)]).unwrap();
    let change = Change {
        id,
        issuers,
        parents,
        action,
        wire,
    };
    view.append(&serde_json::to_vec(&Proof::Change(change)).unwrap())
}

#[test]
fn a_valid_signature_cannot_substitute_a_sibling_target_or_grant() {
    let (base, _, _) = enrolled();
    let paired = base
        .pair_device(&key(1), revision(&base), device(&base, 4))
        .unwrap();
    let parent = add(&paired, 2, 10);
    let both = add(&parent, 3, 11);
    assert_eq!(
        received_cut(&both, 4, 3, 3, 28).unwrap().tip(),
        remove(&both, 4, 3).unwrap().tip()
    );
    for (target, grant) in [(1, 3), (4, 3), (2, 3), (3, 2)] {
        assert_eq!(
            received_cut(&both, 1, target, grant, 28).unwrap_err(),
            Error::Unauthorized
        );
    }
    let disputed = both.merge(add(&paired, 5, 10).directory()).unwrap();
    for view in [cut(&both, 2), disputed] {
        assert!(view.active(&endpoint(2)).is_none());
        assert!(view.active(&endpoint(3)).is_some());
        assert_eq!(
            received_cut(&view, 2, 3, 3, 28).unwrap_err(),
            Error::Unauthorized
        );
    }
}

#[test]
fn concurrent_sibling_cuts_of_different_devices_retain_both_decisions() {
    let (base, _, _) = enrolled();
    let paired = base
        .pair_device(&key(1), revision(&base), device(&base, 4))
        .unwrap();
    let both = add(&add(&paired, 2, 10), 3, 11);
    let account = revision(&both);
    let left = received_cut(&both, 1, 2, 2, 28).unwrap();
    let right = received_cut(&both, 4, 3, 3, 29).unwrap();
    for view in [
        left.merge(right.directory()).unwrap(),
        right.merge(left.directory()).unwrap(),
    ] {
        assert!(view.history_key(&account).is_none());
        for n in [2, 3] {
            let id = both.active(&endpoint(n)).unwrap().device;
            assert!(view.members[&account].rotation.revoked.contains_key(&id));
        }
    }
}

#[test]
fn a_concurrent_account_freeze_preserves_the_signed_cut_for_replay() {
    let (base, _, _) = enrolled();
    let added = add(&base, 2, 10);
    let account = revision(&added);
    let removed = remove(&added, 1, 2).unwrap();
    let frozen = added
        .extend(
            &[&key(1)],
            vec![account],
            added.history_frontier(),
            &added.members[&account],
            Action::Account {
                effect: "replace".into(),
                critical: true,
                feature: "future".into(),
                payload: vec![],
            },
        )
        .unwrap();
    for view in [
        frozen.merge(removed.directory()).unwrap(),
        removed.merge(frozen.directory()).unwrap(),
    ] {
        assert!(view.account_requires_update(&account));
        assert!(view.active(&endpoint(2)).is_none());
        assert_eq!(
            view.history_view(&removed.history_frontier())
                .unwrap()
                .tip(),
            removed.tip()
        );
    }
}

#[test]
fn a_concurrent_sign_in_claiming_the_new_generation_suspends_the_account() {
    let (base, _, _) = enrolled();
    let added = add(&base, 2, 10);
    let account = revision(&added);
    let removed = remove(&added, 1, 2).unwrap();
    let claimant = add(&added, 28, 11);
    assert_eq!(removed.history_key(&account), Some(recipient(28)));
    for view in [
        removed.merge(claimant.directory()).unwrap(),
        claimant.merge(removed.directory()).unwrap(),
    ] {
        assert!(view.history_key(&account).is_none());
        assert!(view.active(&endpoint(28)).is_none());
        assert!(view.active(&endpoint(2)).is_none());
    }
}

#[test]
fn notices_follow_installation_order_not_arrival_order() {
    let (base, _, _) = enrolled();
    let first = add(&base, 2, 10);
    let later = add(&first, 3, 11);
    assert_eq!(later.sibling_notices(&endpoint(1)).len(), 2);
    let notices = later.sibling_notices(&endpoint(2));
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].endpoint, endpoint(3));
    assert!(later.sibling_notices(&endpoint(3)).is_empty());
    assert!(cut(&later, 3).sibling_notices(&endpoint(2)).is_empty());
    let other = add(&base, 4, 12);
    let joined = first.merge(other.directory()).unwrap();
    for (here, there) in [(2, 4), (4, 2)] {
        let notices = joined.sibling_notices(&endpoint(here));
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].endpoint, endpoint(there));
    }
    let conflict = first.merge(add(&base, 5, 10).directory()).unwrap();
    assert!(conflict.active(&endpoint(2)).is_none());
    assert_eq!(conflict.sibling_notices(&endpoint(1)).len(), 2);
}

#[test]
fn an_installation_replays_only_its_own_signed_result() {
    let (base, _, enrollment) = enrolled();
    let request = prepare(&base, 2);
    let receipt = issue(&fields(&base, enrollment.link));
    let (added, addition) = request.sign_device(&key(42), &receipt, ISSUED).unwrap();
    let bytes = serde_json::to_vec(&addition).unwrap();
    let saved = serde_json::from_slice(&bytes).unwrap();
    let resumed = request.resume_device(&saved).unwrap();
    assert_eq!(resumed.controls(), added.controls());
    assert_eq!(resumed.active(&endpoint(2)), added.active(&endpoint(2)));
    assert!(prepare(&base, 3).resume_device(&saved).is_err());
    let paired = base
        .pair_device(&key(1), revision(&base), device(&base, 4))
        .unwrap();
    assert!(prepare(&paired, 2).resume_device(&saved).is_err());
    for id in [1, 5] {
        let other = Request::new(
            &base,
            revision(&base),
            public(&key(86)),
            &device(&base, 2),
            [id; 32],
        )
        .unwrap();
        assert!(other.resume_device(&saved).is_err());
    }
    let mut damaged = serde_json::to_value(addition).unwrap();
    damaged[0]["wire"][0] = 0.into();
    let damaged = serde_json::from_value(damaged).unwrap();
    assert!(request.resume_device(&damaged).is_err());
}

#[test]
fn a_returning_sibling_can_verify_and_revoke_without_losing_its_own_path() {
    use crate::{Envelope, GENERAL_CHAT, history::channel::General};
    let (base, _, enrollment) = enrolled();
    let original = base.active(&endpoint(1)).unwrap();
    let request = prepare(&base, 2);
    let receipt = issue(&fields(&base, enrollment.link));
    for wrong in [1, 22, 41, 70, 86] {
        assert!(request.sign_device(&key(wrong), &receipt, ISSUED).is_err());
    }
    let added = request.sign_device(&key(42), &receipt, ISSUED).unwrap().0;
    let grant = added.active(&endpoint(2)).unwrap();
    let post = General::open(&added)
        .unwrap()
        .compose(
            &added,
            &grant,
            &key(42),
            &Envelope {
                chat: GENERAL_CHAT.into(),
                id: "first".into(),
                text: "from the new device".into(),
                ts: Some(1),
                reply: None,
                extensions: Default::default(),
            },
        )
        .unwrap();
    assert!(
        General::open(&base)
            .unwrap()
            .stage(&base, &post, 0)
            .is_err()
    );
    let control = added.control(&added.history_frontier()[0]).unwrap();
    let returning = base.append(&control).unwrap();
    assert_eq!(returning.active(&endpoint(1)), Some(original.clone()));
    assert_eq!(returning.active(&endpoint(2)), Some(grant.clone()));
    General::open(&returning)
        .unwrap()
        .stage(&returning, &post, 0)
        .unwrap()
        .install();
    assert_eq!(
        returning.history_key(&original.account),
        base.history_key(&original.account)
    );
    assert_eq!(
        returning.account_authority(&original.account),
        base.account_authority(&original.account)
    );
    assert_eq!(
        returning.recovery(&original.account),
        base.recovery(&original.account)
    );
    assert_eq!(returning.append(&control).unwrap().tip(), returning.tip());
    let revoked = cut(&returning, 2);
    let joined = added.merge(revoked.directory()).unwrap();
    assert_eq!(joined.active(&endpoint(1)), Some(original));
    assert!(joined.active(&endpoint(2)).is_none());
    assert!(!joined.permits_general(&grant));
    assert!(
        General::open(&joined)
            .unwrap()
            .stage(&joined, &post, 0)
            .is_err()
    );
    assert_eq!(
        joined
            .history_view(&added.history_frontier())
            .unwrap()
            .active(&endpoint(2)),
        Some(grant)
    );
    let again = add(&joined, 3, 8);
    assert!(again.active(&endpoint(3)).is_some());
    assert!(again.active(&endpoint(2)).is_none());
}

#[test]
fn a_device_cannot_resign_its_grant_over_another_frontier() {
    let (base, _, _) = enrolled();
    let added = add(&base, 2, 3);
    let paired = base
        .pair_device(&key(1), revision(&base), device(&base, 4))
        .unwrap();
    let mut old = added.directory.changes[0].clone();
    old.parents = paired.history_frontier();
    let statement = Statement::control(
        base.network(),
        &old.parents,
        &old.issuers,
        &base.members[&revision(&base)],
        &old.action,
    )
    .unwrap();
    old.wire = statement.sign(&[&key(42)]).unwrap();
    old.id = statement.verify(&old.wire, &[public(&key(42))]).unwrap();
    let mut directory = paired.directory.clone();
    directory.changes.push(old);
    assert_eq!(
        directory
            .verify(&paired.pin, paired.pin.genesis)
            .unwrap_err(),
        Error::InvalidProof
    );
}

#[test]
fn even_duplicate_controls_check_every_proof_and_detached_hint() {
    let (base, _, _) = enrolled();
    let added = add(&base, 2, 3);
    let good = &added.directory.changes[0];
    let signed = signed::verify(&good.wire, &[public(&key(42))], &[]).unwrap();
    assert!(
        signed.fields().is_none(),
        "an unsupported reader must not project this path"
    );
    for i in 0..9 {
        let mut duplicate = good.clone();
        let Action::SignIn {
            device,
            request,
            admission,
            evidence,
        } = &mut duplicate.action
        else {
            unreachable!()
        };
        match i {
            0 => duplicate.wire[0] ^= 1,
            1 => device[0] ^= 1,
            2 => *request = super::device(&base, 3),
            3 => *admission = good.id,
            4 => evidence.grant[0] ^= 1,
            5 => evidence.attempt[0] ^= 1,
            6 => duplicate.issuers.clear(),
            7 => evidence.receipt[0] ^= 1,
            _ => duplicate.wire.resize(MAX_PROOF + 1, 0),
        }
        for copy in [&base, &added] {
            let mut directory = copy.directory.clone();
            directory.changes.push(duplicate.clone());
            assert!(
                directory.verify(&base.pin, base.pin.genesis).is_err(),
                "mutation {i}"
            );
        }
    }
}

#[test]
fn two_admissions_share_one_grant_but_an_invitation_needs_its_exact_path() {
    let (linked, _, _) = enrolled();
    let (pin, directory) = Directory::genesis([91; 32], [93; 32], &key(5), unlinked(5)).unwrap();
    let base = directory
        .verify(&pin, pin.genesis)
        .unwrap()
        .invite(&key(45), unlinked(6))
        .unwrap();
    let linked = linked.directory.initial;
    let via = base.invite(&key(46), linked.clone()).unwrap();
    let independent = base.invite(&key(45), linked).unwrap();
    let both = via.merge(independent.directory()).unwrap();
    let added = add(&both, 2, 3);
    let request = prepare(&both, 2);
    let paths = added.history_frontier();
    assert_eq!(paths.len(), 2);
    let via_admission = via.active(&endpoint(1)).unwrap().membership;
    let mut grants = BTreeSet::new();
    let mut invited = None;
    for id in &paths {
        let path = both.append(&added.control(id).unwrap()).unwrap();
        assert!(remove(&path, 1, 2).is_err());
        assert_eq!(
            received_cut(&path, 1, 2, 2, 28).unwrap_err(),
            Error::Unauthorized
        );
        let single = path.directory.changes.iter().find(|c| c.id == *id).unwrap();
        for incomplete in [vec![single], vec![single, single]] {
            let saved = serde_json::from_value(serde_json::to_value(incomplete).unwrap()).unwrap();
            assert!(request.resume_device(&saved).is_err());
        }
        let Action::SignIn { evidence, .. } = &added
            .directory
            .changes
            .iter()
            .find(|c| c.id == *id)
            .unwrap()
            .action
        else {
            unreachable!()
        };
        grants.insert(evidence.grant);
        if path.active(&endpoint(2)).unwrap().membership == via_admission {
            invited = Some(path.invite(&key(42), unlinked(7)).unwrap());
        }
    }
    assert_eq!(grants.len(), 1);
    for (by, target) in [(5, 2), (1, 5)] {
        assert_eq!(
            received_cut(&added, by, target, 2, 28).unwrap_err(),
            Error::Unauthorized
        );
    }
    assert!(remove(&added, 1, 2).unwrap().active(&endpoint(2)).is_none());
    let account = revision(&added);
    let notice = Notice {
        grant: *grants.first().unwrap(),
        revision: account,
        device: added.active(&endpoint(2)).unwrap().device,
        endpoint: endpoint(2),
        issued_ms: ISSUED,
    };
    assert!(added.sign_in_notices(account).eq([notice]));
    assert!(
        added
            .sign_in_notices(base.active(&endpoint(5)).unwrap().account)
            .next()
            .is_none()
    );
    let veto = base
        .remove(&key(5), base.active(&endpoint(6)).unwrap().account, &[])
        .unwrap();
    let all = added.merge(invited.unwrap().directory()).unwrap();
    assert!(all.active(&endpoint(7)).is_some());
    for merged in [
        all.merge(veto.directory()).unwrap(),
        veto.merge(all.directory()).unwrap(),
    ] {
        assert_ne!(
            merged.active(&endpoint(2)).unwrap().membership,
            via_admission
        );
        assert!(merged.sign_in_notices(account).eq([notice]));
        assert!(merged.active(&endpoint(7)).is_none());
    }
}

#[test]
fn concurrent_cuts_and_root_changes_never_adopt_an_unseen_login() {
    let (base, _, _) = enrolled();
    let paired = base
        .pair_device(&key(1), revision(&base), device(&base, 4))
        .unwrap();
    let added = add(&paired, 2, 3);
    let changed = paired
        .rotate_root(revision(&base), &key(1), &key(87))
        .unwrap();
    for other in [cut(&paired, 4), changed] {
        for merged in [
            added.merge(other.directory()).unwrap(),
            other.merge(added.directory()).unwrap(),
        ] {
            assert!(merged.active(&endpoint(2)).is_none());
            assert!(merged.active(&endpoint(1)).is_some());
        }
    }
    let witnessed = added
        .rotate_root(revision(&base), &key(1), &key(87))
        .unwrap();
    assert_eq!(witnessed.active(&endpoint(2)), added.active(&endpoint(2)));
}

#[hegel::test]
fn independent_attempts_add_but_conflicting_attempts_suspend_both_paths(tc: TestCase) {
    static VIEWS: std::sync::OnceLock<[Roster; 4]> = std::sync::OnceLock::new();
    let [base, left, independent, conflict] = VIEWS.get_or_init(|| {
        let (base, _, _) = enrolled();
        [
            base.clone(),
            add(&base, 2, 3),
            add(&base, 3, 4),
            add(&base, 3, 3),
        ]
    });
    let reused = tc.draw(gs::booleans());
    let right = if reused { conflict } else { independent };
    let mut changes = vec![
        left.directory.changes[0].clone(),
        right.directory.changes[0].clone(),
    ];
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(3)) {
        changes.push(changes[usize::from(tc.draw(gs::booleans()))].clone());
    }
    if tc.draw(gs::booleans()) {
        changes.reverse();
    }
    let mut directory = base.directory.clone();
    directory.changes = changes;
    let view = directory
        .verify_extending_with_cache_words(&base.pin, &base.controls, 0)
        .unwrap();
    assert_eq!(view.active(&endpoint(1)), base.active(&endpoint(1)));
    for (n, branch) in [(2, left), (3, right)] {
        let grant = branch.active(&endpoint(n)).unwrap();
        assert_eq!(view.active(&endpoint(n)).is_some(), !reused);
        assert_eq!(view.permits_general(&grant), !reused);
        assert_eq!(
            view.history_view(&branch.history_frontier())
                .unwrap()
                .active(&endpoint(n)),
            Some(grant)
        );
    }
}
