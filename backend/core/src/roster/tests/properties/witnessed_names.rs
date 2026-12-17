use super::*;

fn target() -> Id {
    live(&BASE, 5).account
}

fn named(roster: &Roster, signer: u8, text: &str) -> CurrentNames {
    CurrentNames::default()
        .set(roster, target(), &key(signer), text)
        .unwrap()
}

fn quorum(roster: &Roster, views: [&CurrentNames; 3]) -> (Proposal, [Contribution; 3]) {
    let proposal = request(roster, Decision::Remove(target()));
    let review = roster.review(&proposal).unwrap();
    let votes = std::array::from_fn(|i| {
        assert_eq!(
            roster.proposal_name(&proposal, views[i]).unwrap(),
            views[i].get(roster, &target())
        );
        roster
            .contribute_with_names(&key([2, 3, 4][i]), &proposal, review, vec![], views[i])
            .unwrap()
    });
    (proposal, votes)
}

fn reopen(roster: &Roster) -> Roster {
    let mut dir: Directory =
        serde_json::from_slice(&serde_json::to_vec(roster.directory()).unwrap()).unwrap();
    dir.changes.reverse();
    let replay = dir.verify(&roster.pin(), roster.tip()).unwrap();
    assert_same(roster, &replay);
    replay
}

#[hegel::test(test_cases = 48, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn trustee_snapshots_outlive_later_gossip_and_arrival_order(tc: TestCase) {
    let id = target();
    let first = named(&BASE, 5, "First");
    let second = first.set(&BASE, id, &key(5), "Second").unwrap();
    let later = second.set(&BASE, id, &key(5), "Unwitnessed").unwrap();
    let views = [
        CurrentNames::default(),
        first,
        second,
        named(&BASE, 5, "Sibling"),
    ];
    let draw = || &views[tc.draw(gs::integers::<usize>().max_value(3))];
    let choices = [draw(), draw(), draw()];
    let winner = choices
        .iter()
        .filter_map(|v| v.get(&BASE, &id))
        .max_by_key(|n| (n.counter(), n.id()))
        .map(AccountName::name);
    let (proposal, mut votes) = quorum(&BASE, choices);
    let removed = BASE.combine(&proposal, &votes).unwrap();
    assert_eq!(removed.display_name(&id), winner);
    votes.rotate_left(tc.draw(gs::integers::<usize>().max_value(2)));
    if tc.draw(gs::booleans()) {
        votes.reverse();
    }
    let shuffled = BASE.combine(&proposal, &votes).unwrap();
    assert_eq!(shuffled.tip(), removed.tip());
    let proof = removed.control(&added(&BASE, &removed)).unwrap();
    let fresh = BASE.append(&proof).unwrap();
    for view in [&removed, &fresh, &reopen(&shuffled)] {
        assert_eq!(view.display_name(&id), winner);
        assert!(later.get(view, &id).is_none());
        assert!(
            later
                .merge(view, id, later.get(&BASE, &id).unwrap().wire())
                .is_err()
        );
    }
    let founder = draw();
    let concurrent = BASE.remove_with_names(&key(1), id, &[], founder).unwrap();
    let best = choices
        .into_iter()
        .chain([founder])
        .filter_map(|v| v.get(&BASE, &id))
        .max_by_key(|n| (n.counter(), n.id()))
        .map(AccountName::name);
    assert_eq!(converge(&removed, &concurrent).display_name(&id), best);
}

#[test]
fn a_name_cannot_be_substituted_shared_forward_or_stripped() {
    let id = target();
    let first = named(&BASE, 5, "First");
    let other = named(&BASE, 5, "Other");
    let (proposal, votes) = quorum(&BASE, [&first, &first, &other]);
    let removed = BASE.combine(&proposal, &votes).unwrap();
    let mut changed = serde_json::to_value(&votes[0]).unwrap();
    changed["name"] = serde_json::to_value(&votes[2]).unwrap()["name"].take();
    let vote = serde_json::from_value(changed).unwrap();
    assert!(BASE.check_contribution(&proposal, &vote).is_err());
    let control = added(&BASE, &removed);
    let mut change = removed.change(&control).unwrap().clone();
    let Action::Remove { names, .. } = &mut change.action else {
        unreachable!()
    };
    let original = names.clone();
    let expected = first.get(&BASE, &id).unwrap().id();
    let full = original
        .iter()
        .position(|n| matches!(n, NameWitness::Record { id, .. } if *id == expected))
        .unwrap();
    let shared = original
        .iter()
        .position(|n| matches!(n, NameWitness::Shared(_)))
        .unwrap();
    assert!(full < shared);
    let mut reversed = original.clone();
    reversed.swap(full, shared);
    let mut repeated = original.clone();
    repeated[shared] = repeated[full].clone();
    let mut corrupt = original.clone();
    let NameWitness::Record { wire, .. } = &mut corrupt[full] else {
        unreachable!()
    };
    *wire.last_mut().unwrap() ^= 1;
    let mut swapped = original.clone();
    swapped.swap(full, 3 - full - shared);
    for bad in [
        vec![],
        reversed,
        repeated,
        corrupt,
        swapped,
        vec![NameWitness::Absent; 3],
    ] {
        let mut altered = change.clone();
        let Action::Remove { names, .. } = &mut altered.action else {
            unreachable!()
        };
        *names = bad;
        let proof = serde_json::to_vec(&Proof::Change(altered)).unwrap();
        assert!(BASE.append(&proof).is_err());
        assert!(removed.append(&proof).is_err());
    }
    let alternate = quorum(&BASE, [&other, &first, &first]).1;
    assert_ne!(
        BASE.combine(&proposal, &alternate).unwrap().tip(),
        removed.tip()
    );
    // A legacy vote commits to a byte string, not an explicit null.
    let mut mixed = votes;
    mixed[0] = BASE
        .contribute(&key(2), &proposal, BASE.review(&proposal).unwrap(), vec![])
        .unwrap();
    let combined = BASE.combine(&proposal, &mixed).unwrap();
    assert_eq!(
        reopen(&combined).display_name(&id),
        removed.display_name(&id)
    );
    assert_ne!(combined.tip(), removed.tip());
}

#[test]
fn three_maximum_envelopes_fit_and_survive_relay_byte_for_byte() {
    let id = target();
    let proposal = request(&BASE, Decision::Remove(id));
    let approved = BASE.review(&proposal).unwrap();
    let envelopes = [2, 3, 4].map(|seed| {
        // Distinct large tips use almost the entire remaining transfer
        // budget. Each voter selects without seeing either other vote.
        let mut held = Channel::from_roster(&BASE).unwrap();
        for n in 1..=22 {
            let tip = head_with_extensions(
                &live(&BASE, 5),
                5,
                n,
                vec![("padding".into(), Bytes(vec![seed; 31_000]))],
            );
            held.stage_roster(&BASE, &tip.header, 0, false)
                .unwrap()
                .unwrap()
                .install();
        }
        assert_eq!(
            BASE.removal_heads(id, &[&held], Some(&proposal))
                .unwrap()
                .0
                .len(),
            22
        );
        let (heads, skipped) = BASE
            .removal_heads_with_names(id, &[&held], Some(&proposal))
            .unwrap();
        assert_eq!(skipped.values().sum::<usize>(), 1);
        assert_eq!(heads.len(), 21);
        let names = named(&BASE, 5, &format!("Name {seed}"));
        let pad = |len| {
            resign(names.get(&BASE, &id).unwrap().wire(), 5, |f| {
                f[8] = Map(vec![("extra".into(), Bytes(vec![255; len]))]);
            })
        };
        let size = MAX_ACCOUNT_NAME_BYTES + 512 - pad(512).len();
        let wire = pad(size);
        assert_eq!(wire.len(), MAX_ACCOUNT_NAME_BYTES);
        assert_eq!(
            BASE.verify_account_name(id, &pad(size + 1)),
            Err(Error::Record(signed::Error::Limit))
        );
        let snapshot = CurrentNames::from_records(&BASE, [(id, wire.as_slice())]).unwrap();
        let vote = BASE
            .contribute_with_names(&key(seed), &proposal, approved, heads, &snapshot)
            .unwrap();
        (wire, vote)
    });
    let votes = envelopes.each_ref().map(|(_, v)| v.clone());
    let removed = BASE.combine(&proposal, &votes).unwrap();
    let change = added(&BASE, &removed);
    let proof = removed.control(&change).unwrap();
    assert!(proof.len() < 4 * 1024 * 1024);
    let fresh = BASE.append(&proof).unwrap();
    let Action::Remove { names, .. } = &fresh.change(&change).unwrap().action else {
        unreachable!()
    };
    for (expected, _) in envelopes {
        assert!(
            names
                .iter()
                .any(|n| matches!(n, NameWitness::Record {wire, ..} if *wire == expected))
        );
    }
    assert_eq!(fresh.control(&change).unwrap(), proof);
}

#[test]
fn witness_authority_is_checked_at_the_decision_even_when_combined_late() {
    let id = target();
    let old = named(&BASE, 5, "Before");
    let (proposal, votes) = quorum(&BASE, [&old; 3]);
    let rotated = BASE.rotate_root(id, &key(5), &key(75)).unwrap();
    let new = named(&rotated, 75, "After");
    assert!(rotated.proposal_name(&proposal, &new).unwrap().is_none());
    let delayed = rotated.combine(&proposal, &votes).unwrap();
    assert_eq!(reopen(&delayed).display_name(&id), Some("Before"));
    let founder = BASE.remove_with_names(&key(1), id, &[], &old).unwrap();
    let (new_proposal, new_votes) = quorum(&rotated, [&new; 3]);
    let successor = rotated.combine(&new_proposal, &new_votes).unwrap();
    assert_eq!(
        converge(&founder, &successor).display_name(&id),
        Some("After")
    );
    let rival = BASE.rotate_root(id, &key(5), &key(76)).unwrap();
    let other = named(&rival, 76, "Other");
    let preferred = rival.remove_with_names(&key(1), id, &[], &other).unwrap();
    assert_eq!(
        converge(&successor, &preferred).display_name(&id),
        Some("Other")
    );
    let (p, v) = quorum(&rival, [&other; 3]);
    let competing = rival.combine(&p, &v).unwrap();
    let expect = if added(&rotated, &successor) > added(&rival, &competing) {
        "After"
    } else {
        "Other"
    };
    assert_eq!(
        converge(&successor, &competing).display_name(&id),
        Some(expect)
    );
}

fn witnessed(view: &Roster, name: NameWitness) -> Change {
    accounts::issue(
        view,
        1,
        Action::Remove {
            account: target(),
            heads: vec![vec![]],
            names: vec![name],
        },
    )
}

fn opaque(edit: impl FnOnce(&mut [Value])) -> NameWitness {
    let names = named(&BASE, 5, "Future");
    let wire = resign(names.get(&BASE, &target()).unwrap().wire(), 5, |fields| {
        fields[7] = Array(vec![Text("future".into())]);
        fields[8] = Map(vec![("future".into(), Bytes(vec![255]))]);
        edit(fields);
    });
    let id = signed::verify(&wire, &[public(&key(5))], &[]).unwrap().id();
    NameWitness::Record { id, wire }
}

fn reject(view: &Roster, name: NameWitness) {
    let change = witnessed(view, name);
    assert!(view.apply_local(change.clone()).is_err());
    assert!(
        view.append(&serde_json::to_vec(&Proof::Change(change)).unwrap())
            .is_err()
    );
}

#[test]
fn unknown_account_or_name_features_hide_only_the_text() {
    let id = target();
    let names = named(&BASE, 5, "Before");
    let freeze = Proof::Change(accounts::control(&BASE, 5, "add", true));
    let frozen = BASE.append(&serde_json::to_vec(&freeze).unwrap()).unwrap();
    let future = opaque(|_| {});
    for (view, name) in [
        (&*BASE, future.clone()),
        (&frozen, NameWitness::observe(names.get(&BASE, &id))),
        (&frozen, future),
    ] {
        let change = witnessed(view, name);
        let decision = change.id;
        let local = view.apply_local(change.clone()).unwrap();
        let proof = serde_json::to_vec(&Proof::Change(change)).unwrap();
        let received = view.append(&proof).unwrap();
        assert_same(&local, &received);
        let later = received.trust(&key(1), live(&BASE, 6).account).unwrap();
        let replay = reopen(&later);
        assert_eq!(replay.control(&decision).unwrap(), proof);
        assert_eq!(
            replay.members[&id].removal.as_ref().unwrap().notice,
            decision
        );
        assert_eq!(replay.display_name(&id), None);
        assert!(replay.active(&endpoint(5)).is_none());
    }
    // A concurrent freeze was not part of the signed observation.
    let prior = BASE.remove_with_names(&key(1), id, &[], &names).unwrap();
    assert_eq!(converge(&prior, &frozen).display_name(&id), Some("Before"));
}

#[test]
fn shared_opaque_votes_do_not_hide_another_trustees_name() {
    use ed25519_dalek::Signer;

    let known = named(&BASE, 5, "Known");
    let (proposal, mut votes) = quorum(&BASE, [&known; 3]);
    let future = opaque(|fields| fields[5] = Unsigned(u64::MAX));
    let mut roots = [2, 3, 4].map(|seed| public(&key(seed)));
    roots.sort_unstable();
    let statement = Statement::control(
        NET,
        &proposal.parents,
        &proposal.trustees,
        &BASE.members[&target()],
        &Action::Remove {
            account: target(),
            heads: vec![],
            names: vec![],
        },
    )
    .unwrap()
    .with_positions(vec![future.observation(&[]).unwrap()]);
    let id = signed::hash("record", &Array(statement.unsigned(&roots).unwrap())).unwrap();
    let message = signed::encode(&Array(vec![
        Text("lalia/history/trustee-approval".into()),
        bytes(id),
    ]))
    .unwrap();
    for (vote, seed) in votes.iter_mut().zip([2, 3]) {
        let mut json = serde_json::to_value(&*vote).unwrap();
        json["name"] = serde_json::to_value(&future).unwrap();
        json["signature"] =
            serde_json::to_value(key(seed).sign(&message).to_bytes().to_vec()).unwrap();
        *vote = serde_json::from_value(json).unwrap();
    }
    let removed = BASE.combine(&proposal, &votes).unwrap();
    assert_eq!(reopen(&removed).display_name(&target()), Some("Known"));
}

#[test]
fn unknown_features_cannot_hide_a_wrong_binding_or_signature() {
    let freeze = Proof::Change(accounts::control(&BASE, 5, "add", true));
    let frozen = BASE.append(&serde_json::to_vec(&freeze).unwrap()).unwrap();
    for index in 0..=4 {
        reject(&frozen, opaque(|fields| fields[index] = bytes([0; 32])));
    }
    reject(&frozen, opaque(|fields| fields[5] = Unsigned(0)));
    reject(&frozen, opaque(|fields| fields[6] = Text(String::new())));
    let NameWitness::Record { mut id, mut wire } = opaque(|_| {}) else {
        unreachable!()
    };
    *wire.last_mut().unwrap() ^= 1;
    reject(
        &frozen,
        NameWitness::Record {
            id,
            wire: wire.clone(),
        },
    );
    *wire.last_mut().unwrap() ^= 1;
    id[0] ^= 1;
    reject(&frozen, NameWitness::Record { id, wire });
}

#[test]
fn even_a_founder_cannot_sign_a_disputed_or_displaced_claim() {
    let id = target();
    let names = named(&BASE, 5, "Before");
    let rival = genesis().1.invite(&key(41), devices(5, &[8])).unwrap();
    let disputed = converge(&BASE, &rival);
    let rotated = BASE.rotate_root(id, &key(5), &key(75)).unwrap();
    let fork = converge(&rotated, &BASE.rotate_root(id, &key(5), &key(76)).unwrap());
    for view in [&disputed, &rotated, &fork] {
        let removed = view.remove_with_names(&key(1), id, &[], &names).unwrap();
        assert_eq!(reopen(&removed).display_name(&id), None);
        reject(view, NameWitness::observe(names.get(&BASE, &id)));
        reject(view, opaque(|_| {}));
    }
}

#[test]
fn a_successor_dispute_matters_only_if_observed_by_the_remover() {
    let id = target();
    let rotated = BASE.rotate_root(id, &key(5), &key(75)).unwrap();
    let names = named(&rotated, 75, "Successor");
    let prior = rotated.remove_with_names(&key(1), id, &[], &names).unwrap();
    let rival = BASE.invite(&key(41), devices(75, &[8])).unwrap();
    let later = converge(&prior, &rival);
    assert_eq!(later.display_name(&id), Some("Successor"));
    let disputed = converge(&rotated, &rival);
    assert!(disputed.account_authority(&id).is_none());
    let forged = accounts::issue(
        &disputed,
        1,
        Action::Remove {
            account: id,
            heads: vec![vec![]],
            names: vec![NameWitness::observe(names.get(&rotated, &id))],
        },
    );
    assert_eq!(
        disputed
            .append(&serde_json::to_vec(&Proof::Change(forged)).unwrap())
            .unwrap_err(),
        Error::Unauthorized
    );
}
