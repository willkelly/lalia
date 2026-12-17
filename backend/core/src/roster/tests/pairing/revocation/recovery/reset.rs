use super::*;

fn setup() -> (Roster, Id) {
    let (_, founder) = genesis();
    let account = certified(2)
        .pin_recovery(NET, &key(2), &key(70), recipient(70), [70; 80])
        .unwrap();
    let base = founder.invite(&key(41), account).unwrap();
    let id = live(&base, 2).account;
    let base = base.trust(&key(1), id).unwrap();
    (pair(&pair(&base, 2, 3), 2, 4), id)
}

fn plan(base: &Roster, id: Id, seed: u8, survivors: &[Id]) -> AccountReset {
    let generation = recipient(seed + 10);
    let mut slots = base.recovery(&id).unwrap().wraps.clone();
    let mut past = BTreeMap::new();
    for &device in survivors {
        for &public in slots.keys() {
            past.insert((device, public), [device[0] ^ public[0]; 80]);
        }
    }
    slots.insert(generation, [seed; 80]);
    slots.values_mut().for_each(|slot| *slot = [seed; 80]);
    AccountReset {
        parent: base.tip(),
        public: generation,
        wraps: survivors.iter().map(|&dev| (dev, [seed; 80])).collect(),
        past,
        recovery: Recovery {
            signing: public(&key(seed)),
            recipient: recipient(seed),
            wraps: slots,
        },
        heads: vec![],
    }
}

#[cfg(feature = "chat")]
#[hegel::test(test_cases = 12)]
fn voice_tenures_never_span_account_recovery(tc: hegel::TestCase) {
    use crate::voice::{
        Call, Event,
        pair::{Access, Link, Pair, Scope, Seat},
        room::{Audience, Error as AdmissionError, Evidence, Peer, Room, Verifier},
    };
    use hegel::generators as gs;
    use std::time::Duration;
    let (base, id) = setup();
    let kept = live(&base, 2);
    let recover = |seed| {
        base.recover_account(
            id,
            &key(70),
            &key(seed + 20),
            &key(seed),
            plan(&base, id, seed, &[kept.device]),
        )
        .unwrap()
    };
    let after = recover(71);
    assert_eq!(live(&after, 2), kept);
    let other = recover(72);
    let conflict = if tc.draw(gs::booleans()) {
        after.merge(other.directory())
    } else {
        other.merge(after.directory())
    }
    .unwrap();
    let rotated = base.rotate_root(id, &key(2), &key(90)).unwrap();
    let now = Duration::from_secs(tc.draw(gs::integers::<u64>().max_value(60)));
    let blocked = BTreeSet::new();
    let mut call = Call::default();
    for event in [Event::Join, Event::SeatConfirmed] {
        let _ = call.step(call.generation(), event, now);
    }
    let peer = |roster, link| Peer {
        access: Access {
            call: &call,
            roster,
            blocked: &blocked,
            unrestricted: true,
        },
        link,
        now,
    };
    let a = Link::new([42; 32], endpoint(1), endpoint(2), 1200);
    let b = Link::new([42; 32], endpoint(2), endpoint(1), 1200);
    let before = Seat::current(&base, endpoint(2), [2; 32]).unwrap();
    let pair = |roster| {
        Pair::new(
            peer(roster, &a).access,
            [1; 32],
            Scope::Direct,
            Seat::current(&base, endpoint(1), [3; 32]).unwrap(),
            before.clone(),
        )
    };
    assert!(pair(&base).is_some() && pair(&rotated).is_some());
    assert!(pair(&after).is_none() && pair(&conflict).is_none());
    let recipient = base.stable_account(&live(&base, 1).account).unwrap();
    let root = Evidence::start(
        &base,
        endpoint(2),
        &key(42),
        Audience::Direct { recipient },
        [1; 32],
        [2; 32],
    )
    .unwrap();
    let caller = |roster| root.root().unwrap().caller(peer(roster, &a).access, &a);
    assert!(caller(&base).is_some() && caller(&rotated).is_some());
    assert!(caller(&after).is_none() && caller(&conflict).is_none());
    let mut issuer = Room::new(root.clone(), endpoint(2)).unwrap();
    let mut reader = Room::new(root, endpoint(1)).unwrap();
    let request = reader.request(&base, &key(41), [3; 32], now).unwrap();
    let mut verifier = Verifier::default();
    let proposal = issuer
        .propose(&mut verifier, peer(&base, &b), &key(42), &request)
        .unwrap();
    assert_eq!(
        reader.confirm(peer(&after, &a), &key(41), &proposal).err(),
        Some(AdmissionError::Reconcile)
    );
    assert!(issuer.members(&after).is_empty());
    assert!(issuer.members(&conflict).is_empty());
    // An independent group seat confirmed in the old view survives even
    // when the first update observed by a reader already includes recovery.
    let group = Evidence::start(
        &base,
        endpoint(2),
        &key(42),
        Audience::General,
        [4; 32],
        [5; 32],
    )
    .unwrap();
    let mut issuer = Room::new(group.clone(), endpoint(2)).unwrap();
    let mut reader = Room::new(group.clone(), endpoint(1)).unwrap();
    let request = reader.request(&base, &key(41), [6; 32], now).unwrap();
    let proposal = issuer
        .propose(&mut verifier, peer(&base, &b), &key(42), &request)
        .unwrap();
    let proof = reader
        .confirm(peer(&base, &a), &key(41), &proposal)
        .unwrap();
    let delivery = if tc.draw(gs::booleans()) {
        &after
    } else {
        &base
    };
    issuer
        .receive(&mut verifier, peer(delivery, &b), &proof, &[])
        .unwrap();
    assert_eq!(issuer.members(&after).len(), 1);
    assert_eq!(issuer.members(&after)[0].seat.endpoint(), endpoint(1));
    // The old caller's departure may arrive after recovery. A freshly
    // provisioned device must not inherit a frontier from that old term.
    let retired = issuer.leave(&base, &key(42)).unwrap();
    let provisioned = after
        .pair_device(&key(91), id, self::request(after.pin(), id, 5))
        .unwrap();
    assert_ne!(live(&provisioned, 5).device, kept.device);
    let outbound = Link::new([62; 32], endpoint(5), endpoint(1), 1200);
    let incoming = Link::new([62; 32], endpoint(1), endpoint(5), 1200);
    let mut replacement = Room::new(group, endpoint(5)).unwrap();
    replacement
        .receive(&mut verifier, peer(&provisioned, &outbound), &proof, &[])
        .unwrap();
    let join = replacement
        .request(&provisioned, &key(45), [18; 32], now)
        .unwrap();
    let offer = reader
        .propose(
            &mut verifier,
            peer(&provisioned, &incoming),
            &key(41),
            &join,
        )
        .unwrap();
    let fresh = replacement
        .confirm(peer(&provisioned, &outbound), &key(45), &offer)
        .unwrap();
    let records = if tc.draw(gs::booleans()) {
        [&fresh, &retired]
    } else {
        [&retired, &fresh]
    };
    for record in records {
        reader
            .receive(&mut verifier, peer(&provisioned, &incoming), record, &[])
            .unwrap();
        reader.compact();
    }
    assert_eq!(
        reader
            .members(&provisioned)
            .iter()
            .map(|m| m.seat.endpoint())
            .collect::<Vec<_>>(),
        [endpoint(1), endpoint(5)]
    );
    // Both competing decisions keep the same device and signing key.
    // Neither endpoint 2's original tenure nor one it minted in either
    // branch can survive the union, regardless of proof delivery order.
    for branch in [&after, &other] {
        let fresh = Evidence::start(
            branch,
            endpoint(2),
            &key(42),
            Audience::General,
            [10; 32],
            [11; 32],
        )
        .unwrap();
        let mut fresh = Room::new(fresh, endpoint(2)).unwrap();
        assert_eq!(fresh.members(branch).len(), 1);
        fresh.refresh(&conflict);
        assert!(fresh.members(&conflict).is_empty());
    }
    for node in [&mut issuer, &mut reader] {
        node.refresh(&conflict);
        node.compact();
        let survivors: Vec<_> = node
            .members(&conflict)
            .into_iter()
            .map(|m| m.seat.endpoint())
            .collect();
        assert_eq!(survivors, [endpoint(1)]);
    }

    let group = Evidence::start(
        &base,
        endpoint(1),
        &key(41),
        Audience::General,
        [7; 32],
        [8; 32],
    )
    .unwrap();
    let mut issuer = Room::new(group.clone(), endpoint(1)).unwrap();
    let mut joining = Room::new(group, endpoint(2)).unwrap();
    assert_eq!(
        joining.request(&conflict, &key(42), [9; 32], now).err(),
        Some(AdmissionError::Ineligible)
    );
    for (request_view, proposal_view) in [(&base, &after), (&after, &base)] {
        let req = joining
            .request(request_view, &key(42), [9; 32], now)
            .unwrap();
        assert_eq!(
            issuer
                .propose(&mut verifier, peer(proposal_view, &a), &key(41), &req)
                .err(),
            Some(AdmissionError::Reconcile)
        );
        joining.cancel();
    }
    let req = joining.request(&after, &key(42), [10; 32], now).unwrap();
    let proposal = issuer
        .propose(&mut verifier, peer(&after, &a), &key(41), &req)
        .unwrap();
    joining
        .confirm(peer(&after, &b), &key(42), &proposal)
        .unwrap();
    assert_eq!(joining.members(&after).len(), 2);
}

#[test]
fn current_names_restart_at_the_reset_and_stop_on_a_conflict() {
    let (base, id) = setup();
    let names = CurrentNames::default()
        .set(&base, id, &key(2), "First")
        .unwrap()
        .set(&base, id, &key(2), "Second")
        .unwrap();
    let before = names.get(&base, &id).unwrap();
    let reset = |seed| {
        base.recover_account(
            id,
            &key(70),
            &key(seed + 20),
            &key(seed),
            plan(&base, id, seed, &[]),
        )
        .unwrap()
    };
    let left = reset(71);
    assert!(names.get(&left, &id).is_none());
    assert!(left.verify_account_name(id, before.wire()).is_err());
    let carried = names.set(&left, id, &key(91), before.name()).unwrap();
    let current = carried.get(&left, &id).unwrap();
    assert_eq!(
        (current.term(), current.counter()),
        (left.history_frontier()[0], 1)
    );
    let conflict = converge(&left, &reset(72));
    assert_eq!(carried.revalidated(&conflict), CurrentNames::default());
    assert!(conflict.verify_account_name(id, current.wire()).is_err());
}

#[test]
fn removal_names_prefer_a_causally_later_reset_over_a_higher_counter() {
    let (base, id) = setup();
    let base = base.withdraw_trust(&key(1), id).unwrap();
    let first = base
        .recover_account(id, &key(70), &key(91), &key(71), plan(&base, id, 71, &[]))
        .unwrap();
    let names = CurrentNames::default()
        .set(&first, id, &key(91), "First")
        .unwrap()
        .set(&first, id, &key(91), "Second")
        .unwrap();
    let before = first.remove_with_names(&key(1), id, &[], &names).unwrap();
    let second = first
        .recover_account(id, &key(71), &key(92), &key(72), plan(&first, id, 72, &[]))
        .unwrap();
    let current = names.set(&second, id, &key(92), "Recovered").unwrap();
    let after = second
        .remove_with_names(&key(1), id, &[], &current)
        .unwrap();
    assert_eq!(
        converge(&before, &after).display_name(&id),
        Some("Recovered")
    );
}

fn protected_founder() -> Roster {
    let account = certified(1)
        .pin_recovery(NET, &key(1), &key(70), recipient(70), [70; 80])
        .unwrap();
    let (pin, directory) = Directory::genesis(NET, SAFE, &key(1), account).unwrap();
    directory.verify(&pin, pin.genesis).unwrap()
}

#[hegel::test(test_cases = 256, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn holder_branches_require_an_unambiguous_current_signing_term(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let base = protected_founder();
    let founder = live(&base, 1);
    let mut terms = vec![(1, base.clone())];
    let mut rotations = vec![];
    let mut resets = vec![];
    for seed in 71..=72 {
        let root = seed + 20;
        let branch = match tc.draw(gs::sampled_from(&[0, 1, 2])) {
            0 => continue,
            1 => {
                rotations.push(root);
                base.rotate_root(founder.account, &key(1), &key(root))
            }
            _ => {
                resets.push(root);
                base.recover_account(
                    founder.account,
                    &key(70),
                    &key(root),
                    &key(seed),
                    plan(&base, founder.account, seed, &[founder.device]),
                )
            }
        }
        .unwrap();
        terms.push((root, branch));
    }
    // An independent code reset fences unseen root rotations. Two
    // concurrent decisions at the winning strength leave no authority.
    let current = match (resets.as_slice(), rotations.as_slice()) {
        ([root], _) | ([], [root]) => Some(*root),
        ([], []) => Some(1),
        _ => None,
    };
    let mut expected = BTreeMap::new();
    let mut proofs = vec![];
    for (root, mut branch) in terms {
        for seed in 5..=7 {
            let peer = public(&key(seed));
            match tc.draw(gs::sampled_from(&[0, 1, 1, 2])) {
                0 => continue,
                1 => {
                    branch = branch.grant_holder(&key(root), peer).unwrap();
                    let state = expected.entry(peer).or_insert(Holder::Lapsed);
                    if Some(root) == current && *state != Holder::Retired {
                        *state = Holder::Designated;
                    }
                }
                _ => {
                    branch = branch.retire_holder(&key(root), peer).unwrap();
                    expected.insert(peer, Holder::Retired);
                }
            }
        }
        for id in &branch.controls()[1..] {
            let position = tc.draw(gs::integers::<usize>().max_value(proofs.len()));
            proofs.insert(position, branch.control(id).unwrap());
        }
    }
    let union = base.append_all(proofs.iter().map(Vec::as_slice)).unwrap();
    let reverse = base
        .append_all(proofs.iter().rev().map(Vec::as_slice))
        .unwrap();
    for roster in [union, reverse] {
        assert_eq!(roster.holders().collect::<BTreeMap<_, _>>(), expected);
        for (&peer, &state) in &expected {
            assert_eq!(roster.permits_holder(&peer), state == Holder::Designated);
        }
    }
}

#[test]
fn founder_recovery_requires_fresh_holder_grants_but_keeps_unseen_retirements() {
    let base = protected_founder();
    let holder = public(&key(5));
    let founder = live(&base, 1);
    assert!(base.grant_holder(&key(1), public(&key(70))).is_err());
    let seen = base.grant_holder(&key(1), holder).unwrap();
    let reset = plan(&seen, founder.account, 71, &[founder.device]);
    let recovered = seen
        .recover_account(founder.account, &key(70), &key(91), &key(71), reset)
        .unwrap();
    assert!(!recovered.permits_holder(&holder));
    let renewed = recovered.grant_holder(&key(91), holder).unwrap();
    assert!(renewed.permits_holder(&holder));
    let cut = seen.retire_holder(&key(1), holder).unwrap();
    let merged = renewed.merge(cut.directory()).unwrap();
    assert!(!merged.permits_holder(&holder));
    assert!(merged.grant_holder(&key(91), holder).is_err());
}

#[test]
fn founder_recovery_keeps_witnessed_bridge_cuts_and_fences_the_old_root() {
    let account = certified(1)
        .pin_recovery(NET, &key(1), &key(70), recipient(70), [70; 80])
        .unwrap();
    let (pin, directory) = Directory::genesis(NET, SAFE, &key(1), account).unwrap();
    let base = directory.verify(&pin, pin.genesis).unwrap();
    let founder = live(&base, 1);
    let [retired, other] = [5, 6].map(|seed| public(&key(seed)));
    let seen = base.revoke_discord(&key(1), retired).unwrap();
    let reset = plan(&seen, founder.account, 71, &[founder.device]);
    let recovered = seen
        .recover_account(founder.account, &key(70), &key(91), &key(71), reset)
        .unwrap();
    let unseen = seen.revoke_discord(&key(1), other).unwrap();
    for merged in [
        unseen.merge(recovered.directory()).unwrap(),
        recovered.merge(unseen.directory()).unwrap(),
    ] {
        assert!(merged.discord_revoked(retired));
        assert!(!merged.discord_revoked(other));
        assert!(merged.revoke_discord(&key(1), other).is_err());
        assert!(
            merged
                .revoke_discord(&key(91), other)
                .unwrap()
                .discord_revoked(other)
        );
    }
}

#[test]
fn only_a_recovery_that_kept_the_signup_device_makes_it_revocable() {
    let (base, id) = setup();
    let original = live(&base, 2);
    let other = live(&base, 3);
    let cut = |roster: &Roster, seed, survivors: &[u8]| {
        roster.revoke_with_recovery(
            &key(seed),
            id,
            HistoryRekey {
                parent: roster.tip(),
                device: original.device,
                public: recipient(13),
                // Both conflicting snapshots can still name their intended
                // survivors even when the merged view has no active device.
                wraps: wraps(&base, survivors),
            },
            &[head(&original, 2, 7)],
            [13; 80],
        )
    };
    assert!(cut(&base, 2, &[3, 4]).is_err());
    let rotated = base.rotate_root(id, &key(2), &key(91)).unwrap();
    assert!(cut(&rotated, 91, &[3, 4]).is_err());
    let reset = plan(&base, id, 71, &[original.device, other.device]);
    let recovered = base
        .recover_account(id, &key(70), &key(91), &key(71), reset)
        .unwrap();
    let omitted = base
        .recover_account(
            id,
            &key(70),
            &key(92),
            &key(72),
            plan(&base, id, 72, &[other.device]),
        )
        .unwrap();
    assert!(cut(&omitted, 92, &[3]).is_err());
    let sibling = base
        .recover_account(
            id,
            &key(70),
            &key(93),
            &key(73),
            plan(&base, id, 73, &[original.device]),
        )
        .unwrap();
    let conflict = converge(&recovered, &sibling);
    assert!(conflict.revocation_heads(id, original.device, &[]).is_err());
    assert!(matches!(cut(&conflict, 91, &[3]), Err(Error::Unauthorized)));
    assert!(matches!(cut(&conflict, 93, &[]), Err(Error::Unauthorized)));
    assert!(cut(&recovered, 2, &[3]).is_err());
    let revoked = cut(&recovered, 91, &[3]).unwrap();
    let mut directory = revoked.directory.clone();
    directory.changes.reverse();
    let reopened = directory.verify(&base.pin(), revoked.tip()).unwrap();
    assert!(reopened.active(&endpoint(2)).is_none());
    assert_eq!(live(&reopened, 3), other);
    assert!(reopened.permits(&original, 7));
    assert!(!reopened.permits(&original, 8));
    assert_eq!(reopened.history_key(&id), Some(recipient(13)));
}

#[test]
fn recovery_can_retire_the_original_and_keep_exactly_one_paired_device() {
    let (base, id) = setup();
    let original = live(&base, 2);
    let keep = live(&base, 3);
    let retired = live(&base, 4);
    let mut reset = plan(&base, id, 71, &[keep.device]);
    reset.heads = vec![head(&original, 2, 7), head(&retired, 4, 3)];
    reset.heads.sort_by_key(Head::position);
    let recovered = base
        .recover_account(id, &key(70), &key(91), &key(71), reset.clone())
        .unwrap();
    assert_eq!(recovered.stable_account(&id), base.stable_account(&id));
    assert_eq!(recovered.members[&id].trust, base.members[&id].trust);
    assert_eq!(recovered.recovery(&id), Some(&reset.recovery));
    assert_eq!(recovered.history_reset(&id, &reset.public), Some(&reset));
    assert_eq!(recovered.account_root(&id), Some(public(&key(91))));
    assert_eq!(
        recovered.recovery_devices(&id),
        BTreeMap::from([(keep.device, endpoint(3))])
    );
    assert_eq!(live(&recovered, 3), keep);
    for (grant, seed, limit) in [(&original, 2, 7), (&retired, 4, 3)] {
        assert!(recovered.active(&endpoint(seed)).is_none());
        assert!(recovered.removal_notice(&endpoint(seed)).is_some());
        assert!(recovered.permits(grant, limit));
        assert!(!recovered.permits(grant, limit + 1));
        assert!(recovered.invite(&key(seed + 40), account(9)).is_err());
    }
    let request = request(base.pin(), id, 5);
    assert!(recovered.pair_device(&key(2), id, request.clone()).is_err());
    let paired = recovered.pair_device(&key(91), id, request).unwrap();
    assert_eq!(live(&paired, 5).account, id);
    let rekey = HistoryRekey {
        parent: paired.tip(),
        device: keep.device,
        public: recipient(13),
        wraps: wraps(&paired, &[5]),
    };
    let revoked = paired
        .revoke_with_recovery(&key(91), id, rekey, &[], [13; 80])
        .unwrap();
    assert_eq!(
        revoked.history_generations(&id),
        [recipient(12), reset.public, recipient(13)]
    );
    assert_eq!(revoked.recovery(&id).unwrap().wraps.len(), 3);
    assert_eq!(revoked.latest_history_reset(&id), Some(&reset));
    let next = plan(&revoked, id, 72, &[]);
    assert!(
        revoked
            .recover_account(id, &key(70), &key(92), &key(72), next.clone())
            .is_err()
    );
    let twice = revoked
        .recover_account(id, &key(71), &key(92), &key(72), next.clone())
        .unwrap();
    assert_eq!(twice.recovery(&id), Some(&next.recovery));
    assert_eq!(twice.latest_history_reset(&id), Some(&next));
    assert!(twice.recovery_devices(&id).is_empty());
    assert_eq!(twice.account_root(&id), Some(public(&key(92))));
    let mut directory = twice.directory.clone();
    directory.changes.reverse();
    let reopened = directory.verify(&base.pin(), twice.tip()).unwrap();
    assert_eq!(reopened.history_key(&id), Some(next.public));
    assert!(reopened.permits(&original, 7));
    assert!(!reopened.permits(&original, 8));
}

#[test]
fn pinned_code_beats_unobserved_old_root_branches_in_both_orders() {
    let (base, id) = setup();
    let kept = live(&base, 3);
    let reset = plan(&base, id, 71, &[kept.device]);
    let recovered = base
        .recover_account(id, &key(70), &key(91), &key(71), reset.clone())
        .unwrap();
    let old = base.rotate_root(id, &key(2), &key(90)).unwrap();
    let stale = old
        .pair_device(&key(90), id, request(base.pin(), id, 6))
        .unwrap();
    let stale = stale.invite(&key(46), account(7)).unwrap();
    let stale_cut = retire(&base, 3, 14, &[2, 4]);
    let stale = converge(&stale, &stale_cut);
    let merged = converge(&recovered, &stale);
    assert_eq!(merged.account_root(&id), Some(public(&key(91))));
    assert_eq!(merged.recovery(&id), Some(&reset.recovery));
    assert_eq!(
        merged.history_generations(&id),
        [recipient(12), reset.public]
    );
    assert_eq!(live(&merged, 3), kept);
    for seed in [2, 4, 6, 7] {
        assert!(merged.active(&endpoint(seed)).is_none());
    }
    let next = merged
        .pair_device(&key(91), id, request(base.pin(), id, 8))
        .unwrap();
    assert_eq!(live(&next, 8).account, id);
    let reopened = next.directory().verify(&base.pin(), next.tip()).unwrap();
    assert_eq!(live(&reopened, 8).account, id);
    let again = plan(&reopened, id, 72, &[kept.device]);
    let twice = reopened
        .recover_account(id, &key(71), &key(92), &key(72), again)
        .unwrap();
    assert_eq!(live(&twice, 3), kept);
    for seed in [2, 4, 6, 7, 8] {
        assert!(twice.active(&endpoint(seed)).is_none());
    }
}

#[test]
fn later_backup_cannot_claim_an_account_and_a_displaced_root_cannot_freeze_it() {
    let unpinned = enroll(&paired(), 70);
    let id = live(&unpinned, 2).account;
    assert!(!unpinned.recovery_anchored(&id));
    assert!(
        unpinned
            .recover_account(
                id,
                &key(70),
                &key(91),
                &key(71),
                plan(&unpinned, id, 71, &[])
            )
            .is_err()
    );

    let (base, id) = setup();
    assert!(base.recovery_anchored(&id));
    let freeze = accounts::control(&base, 2, "replace", true);
    let frozen = base
        .append(&serde_json::to_vec(&Proof::Change(freeze)).unwrap())
        .unwrap();
    assert!(frozen.account_requires_update(&id));
    let keep = live(&base, 3);
    assert!(frozen.recovery_devices(&id).contains_key(&keep.device));
    let from_frozen = frozen
        .recover_account(
            id,
            &key(70),
            &key(91),
            &key(71),
            plan(&frozen, id, 71, &[keep.device]),
        )
        .unwrap();
    assert!(!from_frozen.account_requires_update(&id));
    assert_eq!(live(&from_frozen, 3), keep);
    assert!(
        from_frozen
            .history_view(&frozen.history_frontier())
            .unwrap()
            .account_requires_update(&id)
    );
    let paired = from_frozen
        .pair_device(&key(91), id, request(base.pin(), id, 8))
        .unwrap();
    assert_eq!(
        live(
            &paired
                .directory()
                .verify(&base.pin(), paired.tip())
                .unwrap(),
            8
        )
        .account,
        id
    );
    let recovered = base
        .recover_account(id, &key(70), &key(91), &key(71), plan(&base, id, 71, &[]))
        .unwrap();
    let merged = converge(&frozen, &recovered);
    assert!(!merged.account_requires_update(&id));
    let paired = merged
        .pair_device(&key(91), id, request(base.pin(), id, 8))
        .unwrap();
    assert_eq!(
        live(
            &paired
                .directory()
                .verify(&base.pin(), paired.tip())
                .unwrap(),
            8
        )
        .account,
        id
    );
    assert!(paired.rotate_root(id, &key(91), &key(71)).is_err());
}

#[test]
fn replacement_requests_bind_the_certified_device_and_every_history_wrap() {
    let (base, id) = setup();
    let rotated = retire(&base, 4, 13, &[2, 3]);
    let mut next = Recovery {
        signing: public(&key(71)),
        recipient: recipient(71),
        wraps: BTreeMap::from([(recipient(12), [1; 80]), (recipient(13), [2; 80])]),
    };
    let request = |seed, backup: &Recovery, attempt| {
        rotated.replacement_request(&endpoint(seed), backup, attempt)
    };
    let owner = request(2, &next, 1).unwrap();
    let paired = request(3, &next, 1).unwrap();
    assert_ne!(owner.binding(), paired.binding());
    assert!(
        owner
            .approve(&key(42), Some(&key(2)), &key(71), None)
            .is_ok()
    );
    assert!(owner.approve(&key(42), None, &key(71), None).is_err());
    assert!(paired.approve(&key(43), None, &key(71), None).is_ok());
    assert!(
        paired
            .approve(&key(43), Some(&key(2)), &key(71), None)
            .is_err()
    );
    assert!(paired.approve(&key(43), None, &key(70), None).is_err());
    assert!(request(4, &next, 1).is_err());
    assert!(request(2, &next, 0).is_err());
    assert_ne!(request(2, &next, 2).unwrap().binding(), owner.binding());
    assert!(request(2, rotated.recovery(&id).unwrap(), 1).is_err());
    for public in [recipient(12), recipient(13)] {
        next.wraps.get_mut(&public).unwrap()[79] ^= 1;
        assert_ne!(request(2, &next, 1).unwrap().binding(), owner.binding());
        next.wraps.get_mut(&public).unwrap()[79] ^= 1;
    }
    next.wraps.remove(&recipient(12));
    assert!(request(2, &next, 1).is_err());
}

#[test]
fn replacement_rechecks_roles_but_cancellation_can_outlive_the_initiator() {
    use ed25519_dalek::Signer;
    use replacement::{Canceller, Pending};

    let (base, id) = setup();
    let next = Recovery {
        signing: public(&key(71)),
        recipient: recipient(71),
        wraps: BTreeMap::from([(recipient(12), [1; 80])]),
    };
    let request = base.replacement_request(&endpoint(3), &next, 1).unwrap();
    let pause = controls::causal(&base, true);
    let paused = base
        .append(&serde_json::to_vec(&Proof::Change(pause)).unwrap())
        .unwrap();
    assert!(paused.requires_update());
    let resume = |view: &Roster, device| {
        view.resume_replacement(&base.history_frontier(), &endpoint(device), &next, 1)
    };
    assert_eq!(resume(&paused, 3).unwrap(), request);
    let owner = resume(&paused, 2).unwrap();
    assert!(owner.requires_root());
    assert!(!request.requires_root());
    let rotated = base.rotate_root(id, &key(2), &key(90)).unwrap();
    assert!(resume(&rotated, 2).is_err());
    assert!(
        rotated
            .resume_replacement(&paused.history_frontier(), &endpoint(3), &next, 1)
            .is_err()
    );

    let service = key(95);
    let message = [
        b"lalia/recovery/pending\0".as_slice(),
        &request.binding(),
        &1u64.to_be_bytes(),
        &(1u64 + 14 * 86_400_000).to_be_bytes(),
        &1u64.to_be_bytes(),
    ]
    .concat();
    let pending = Pending {
        started: 1,
        signature: service.sign(&message),
    };
    let cancel = |current: &Roster, by: Canceller<'_>| {
        request.cancellation(&public(&service), &pending, current, by)
    };
    let retired = retire(&base, 3, 13, &[2, 4]);
    assert!(resume(&retired, 3).is_err());
    assert!(resume(&retired, 2).is_err());
    assert!(cancel(&retired, Canceller::OldCode(&key(70))).is_ok());
    assert!(cancel(&retired, Canceller::OldCode(&key(71))).is_err());
    for (device, signer, allowed) in [
        (4, 44, true),
        (4, 43, false),
        (3, 43, false),
        (1, 41, false),
    ] {
        let result = cancel(
            &retired,
            Canceller::Device {
                endpoint: endpoint(device),
                signing: &key(signer),
            },
        );
        assert_eq!(result.is_ok(), allowed);
    }
    let survivor = live(&base, 4);
    let reset = base
        .recover_account(
            id,
            &key(70),
            &key(91),
            &key(72),
            plan(&base, id, 72, &[survivor.device]),
        )
        .unwrap();
    assert!(cancel(&reset, Canceller::OldCode(&key(70))).is_err());
    assert_eq!(live(&reset, 4), survivor);
    assert!(
        cancel(
            &reset,
            Canceller::Device {
                endpoint: endpoint(4),
                signing: &key(44)
            }
        )
        .is_err()
    );
    let another = base.replacement_request(&endpoint(3), &next, 2).unwrap();
    assert!(
        another
            .cancellation(
                &public(&service),
                &pending,
                &base,
                Canceller::OldCode(&key(70))
            )
            .is_err()
    );
    let mut changed = pending.clone();
    changed.signature = service.sign(b"unrelated notice");
    assert!(
        request
            .cancellation(
                &public(&service),
                &changed,
                &base,
                Canceller::OldCode(&key(70))
            )
            .is_err()
    );
    assert!(
        owner
            .cancellation(
                &public(&service),
                &pending,
                &base,
                Canceller::OldCode(&key(70))
            )
            .is_err()
    );
}

#[test]
fn concurrent_code_resets_keep_both_cuts_and_neither_authority() {
    let (base, id) = setup();
    let original = live(&base, 2);
    let kept = live(&base, 3);
    let branch = |seed, sequence| {
        let mut reset = plan(&base, id, seed, &[kept.device]);
        reset.heads.push(head(&original, 2, sequence));
        base.recover_account(id, &key(70), &key(seed + 20), &key(seed), reset)
            .unwrap()
    };
    let left = branch(71, 3);
    let right = branch(72, 7);
    let union = converge(&left, &right);
    assert!(union.recovery_conflicts().eq([id]));
    assert!(!union.permits_recovery(&id));
    // A completed reset establishes a new authority; only a conflict
    // prevents the survivor from preparing its next replacement.
    let mut backup = left.recovery(&id).unwrap().clone();
    backup.signing = public(&key(75));
    backup.recipient = recipient(75);
    assert!(left.permits_recovery(&id));
    let replacement = left.replacement_request(&endpoint(3), &backup, 1).unwrap();
    assert_eq!(
        replacement.public_fields()["authority"],
        data_encoding::HEXLOWER.encode(&public(&key(71)))
    );
    assert!(union.replacement_request(&endpoint(3), &backup, 1).is_err());
    assert!(union.recovery_devices(&id).is_empty());
    assert_eq!(union.account_root(&id), None);
    assert_eq!(union.recovery(&id), None);
    assert_eq!(union.history_key(&id), None);
    assert!(union.latest_history_reset(&id).is_none());
    assert!(union.active(&endpoint(3)).is_none());
    assert!(union.active(&endpoint(1)).is_some());
    for branch in [&left, &right] {
        let decision = branch.history_frontier()[0];
        assert!(union.witnessed_grant(&decision, &original));
        let snapshot = union.history_view(&[decision]).unwrap();
        assert!(snapshot.recovery_conflicts().next().is_none());
        assert_eq!(snapshot.history_key(&id), branch.history_key(&id));
        assert_eq!(live(&snapshot, 3), kept);
    }
    // A further recovery on one branch cannot resolve a fork it never saw.
    let later = left
        .recover_account(id, &key(71), &key(93), &key(73), plan(&left, id, 73, &[]))
        .unwrap();
    let again = converge(&later, &right);
    assert!(again.recovery_conflicts().eq([id]));
    assert!(again.recovery(&id).is_none());
    assert!(again.history_key(&id).is_none());
}

#[test]
fn a_reset_settles_observed_root_and_rekey_forks_without_reopening_cuts() {
    let (base, id) = setup();
    let left = retire(&base, 3, 13, &[2, 4]);
    let right = retire(&base, 4, 14, &[2, 3]);
    let fork = converge(&left, &right);
    assert_eq!(fork.history_key(&id), None);
    let reset = plan(&fork, id, 71, &[]);
    let invalid = plan(&fork, id, 71, &[live(&base, 3).device]);
    assert!(
        fork.recover_account(id, &key(70), &key(91), &key(71), invalid)
            .is_err()
    );
    let recovered = fork
        .recover_account(id, &key(70), &key(91), &key(71), reset.clone())
        .unwrap();
    assert_eq!(recovered.history_key(&id), Some(reset.public));
    assert_eq!(recovered.history_generations(&id).len(), 4);
    assert_eq!(recovered.recovery(&id), Some(&reset.recovery));
    assert!(recovered.recovery_devices(&id).is_empty());
    let paired = recovered
        .pair_device(&key(91), id, request(base.pin(), id, 5))
        .unwrap();
    assert_eq!(live(&paired, 5).account, id);
    assert!(paired.directory().verify(&base.pin(), paired.tip()).is_ok());
    let one = base.rotate_root(id, &key(2), &key(90)).unwrap();
    let two = base.rotate_root(id, &key(2), &key(89)).unwrap();
    let fork = converge(&one, &two);
    assert_eq!(fork.account_root(&id), None);
    let recovered = fork
        .recover_account(id, &key(70), &key(91), &key(71), plan(&fork, id, 71, &[]))
        .unwrap();
    assert_eq!(recovered.account_root(&id), Some(public(&key(91))));
}

#[test]
fn every_survivor_needs_exactly_one_slot_for_each_prior_generation() {
    let (base, id) = setup();
    let rotated = retire(&base, 4, 13, &[2, 3]);
    let first = live(&rotated, 2).device;
    let second = live(&rotated, 3).device;
    let retired = live(&base, 4).device;
    let reset = plan(&rotated, id, 71, &[first, second]);
    let attempt = |r| rotated.recover_account(id, &key(70), &key(91), &key(71), r);
    let recovered = attempt(reset.clone()).unwrap();
    assert_eq!(recovered.latest_history_reset(&id), Some(&reset));
    for replacement in [
        None,
        Some((retired, recipient(12))),
        Some((first, reset.public)),
        Some((first, recipient(14))),
    ] {
        let mut invalid = reset.clone();
        let slot = invalid.past.remove(&(first, recipient(12))).unwrap();
        if let Some(pair) = replacement {
            invalid.past.insert(pair, slot);
        }
        assert_eq!(attempt(invalid).unwrap_err(), Error::InvalidProof);
    }
    let mut extra = reset;
    extra.past.insert((retired, recipient(13)), [0; 80]);
    assert_eq!(attempt(extra).unwrap_err(), Error::InvalidProof);
    assert!(AccountReset::check_wrap_budget(64, 64).is_err());
    assert!(AccountReset::check_wrap_budget(2, usize::MAX).is_err());
}

#[test]
fn even_a_signed_reset_must_carry_the_exact_survivor_history() {
    use signed::Value::{Bytes, Map};

    let (base, id) = setup();
    let reset = plan(&base, id, 71, &[live(&base, 3).device]);
    let recovered = base
        .recover_account(id, &key(70), &key(91), &key(71), reset)
        .unwrap();
    let change = recovered
        .change(recovered.relay_order().last().unwrap())
        .unwrap();
    let (prefix, wire) = change.reset().unwrap().split_at(64);
    let proof = signed::verify(wire, &[public(&key(91)), public(&key(71))], &[]).unwrap();
    let verify = |payload: &[u8]| {
        AccountReset::verify(
            change,
            &base.pin(),
            public(&key(70)),
            payload,
            &recovered.ancestry,
        )
    };
    assert!(verify(change.reset().unwrap()).is_ok());
    for len in [0, 79, 81, 160] {
        let mut fields = proof.fields().unwrap().to_vec();
        *fields.last_mut().unwrap() = if len == 0 {
            Map(vec![])
        } else {
            Map(vec![("survivorHistory".into(), Bytes(vec![0; len]))])
        };
        let mut payload = prefix.to_vec();
        payload.extend(signed::sign(proof.kind(), &fields, &[&key(91), &key(71)]).unwrap());
        assert_eq!(verify(&payload).unwrap_err(), Error::InvalidProof);
    }
}

#[test]
fn require_fresh_keys_complete_coverage_and_surviving_membership() {
    let (base, id) = setup();
    let reset = plan(&base, id, 71, &[]);
    let attempt = |r: AccountReset, old, new, code| {
        base.recover_account(id, &key(old), &key(new), &key(code), r)
    };
    for (old, next, code) in [
        (2, 91, 71),
        (70, 2, 71),
        (70, 43, 71),
        (70, 91, 72),
        (70, 71, 71),
    ] {
        assert!(attempt(reset.clone(), old, next, code).is_err());
    }
    for case in 0..6 {
        let mut invalid = reset.clone();
        match case {
            0 => {
                invalid.recovery.wraps.remove(&recipient(12));
            }
            1 => {
                invalid.recovery.wraps.insert(recipient(15), [1; 80]);
            }
            2 => {
                invalid = plan(&base, id, 71, &[live(&base, 1).device]);
            }
            3 => invalid.recovery.recipient = recipient(70),
            4 => invalid.parent = [1; 32],
            _ => {
                invalid = plan(&base, id, 71, &[live(&base, 3).device]);
                invalid.heads.push(head(&live(&base, 3), 3, 1));
            }
        }
        assert!(attempt(invalid, 70, 91, 71).is_err());
    }
    let cut = base
        .withdraw_trust(&key(1), id)
        .unwrap()
        .remove(&key(1), id, &[])
        .unwrap();
    assert!(
        cut.recover_account(id, &key(70), &key(91), &key(71), plan(&cut, id, 71, &[]))
            .is_err()
    );
    let recovered = attempt(reset, 70, 91, 71).unwrap();
    let merged = converge(&cut, &recovered);
    assert_eq!(merged.account_root(&id), None);
    assert!(merged.recovery_devices(&id).is_empty());
}
