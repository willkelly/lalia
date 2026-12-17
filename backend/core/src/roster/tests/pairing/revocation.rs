use super::*;

mod reactions;
mod recovery;

pub(in crate::roster::tests) fn certified(seed: u8) -> Account {
    Account::certify_recipients(
        NET,
        &key(seed),
        &[Device {
            incarnation: [seed; 32],
            endpoint: &key(seed + 20),
            signing_key: &key(seed + 40),
        }],
        Some("Alice"),
        &[recipient(seed)],
        recipient(12),
    )
    .unwrap()
}

fn paired() -> Roster {
    let (_, founder) = genesis();
    let base = founder.invite(&key(41), certified(2)).unwrap();
    let trusted = base.trust(&key(1), live(&base, 2).account).unwrap();
    pair(&pair(&trusted, 2, 3), 2, 4)
}

fn wraps(roster: &Roster, survivors: &[u8]) -> BTreeMap<Id, [u8; 80]> {
    survivors
        .iter()
        .map(|&seed| (live(roster, seed).device, [seed; 80]))
        .collect()
}

pub(in crate::roster::tests) fn revoke(
    roster: &Roster,
    seed: u8,
    generation: u8,
    survivors: &[u8],
    heads: &[Head],
) -> Roster {
    let grant = live(roster, seed);
    roster
        .revoke_device(
            &key(2),
            grant.account,
            grant.device,
            recipient(generation),
            wraps(roster, survivors),
            heads,
        )
        .unwrap()
}

#[test]
fn concurrent_reactions_from_paired_devices_converge_and_obey_revocation() {
    use crate::history::channel::Reaction;

    let base = paired();
    let mut writer = General::open(&base).unwrap();
    let post = writer
        .compose(
            &base,
            &live(&base, 1),
            &key(41),
            &message(GENERAL_CHAT, "post"),
        )
        .unwrap();
    let staged = writer.stage(&base, &post, 1).unwrap();
    let target = staged.id();
    staged.install();
    let change = |roster: &Roster, seed, want| {
        writer.compose_reaction(
            roster,
            &live(&base, seed),
            &key(40 + seed),
            &Envelope {
                text: "reaction".into(),
                ..message(GENERAL_CHAT, "same-id")
            },
            Reaction {
                target,
                emoji: "👩‍💻".into(),
                want,
            },
        )
    };
    let add = change(&base, 3, true).unwrap();
    let remove = change(&base, 4, false).unwrap();
    let id = |wire: &[u8]| {
        let mut room = General::open(&base).unwrap();
        room.stage(&base, wire, 2).unwrap().id()
    };
    let added = id(&add);
    let removed = id(&remove);
    let winner = added > removed;
    let (retired, survivor) = if winner { (3, 4) } else { (4, 3) };
    let cut = revoke(&base, retired, 13, &[2, survivor], &[]);
    assert!(change(&cut, retired, true).is_err());
    let account = base.stable_account(&live(&base, 2).account).unwrap();
    for order in [
        [&post, &add, &remove],
        [&post, &remove, &add],
        [&add, &post, &remove],
        [&remove, &post, &add],
        [&add, &remove, &post],
        [&remove, &add, &post],
    ] {
        let mut room = General::open(&base).unwrap();
        for wire in order {
            room.stage(&base, wire, 3).unwrap().install();
        }
        for (r, want) in [(&base, winner), (&cut, !winner)] {
            room.recheck(r).unwrap();
            let view = room.reactions(r).unwrap();
            let states: Vec<_> = view
                .for_post(&target)
                .flat_map(|(_, states)| states.map(|s| (s.account, s.want)))
                .collect();
            assert_eq!(states, [(account, want)]);
            assert_eq!(room.rows().unwrap().len(), 1);
        }
    }
}

#[test]
fn pairing_survives_either_admission_being_vetoed_before_or_after_rotation() {
    let (_, founder) = genesis();
    let base = founder
        .invite(&key(41), account(3))
        .unwrap()
        .invite(&key(41), account(4))
        .unwrap();
    let [left, right] = [43, 44].map(|signer| base.invite(&key(signer), certified(2)).unwrap());
    let admitted = converge(&left, &right);
    let rotated = revoke(&pair(&admitted, 2, 5), 5, 13, &[2], &[]);
    for before in [&admitted, &rotated] {
        let paired = pair(before, 2, 6);
        assert_eq!(paired.controls().len(), before.controls().len() + 2);
        properties::assert_same(&paired, &pair(&paired, 2, 6));
        let first = live(&paired, 6);
        let invited = paired.invite(&key(46), account(7)).unwrap();
        let [a, b] = [&left, &right].map(|path| PostGrant {
            membership: live(path, 2).membership,
            ..first.clone()
        });
        for (veto, lost, kept) in [(3, &a, &b), (4, &b, &a)] {
            let cut = base
                .remove(&key(1), live(&base, veto).account, &[])
                .unwrap();
            let merged = converge(&invited, &cut);
            assert_eq!(&live(&merged, 6), kept);
            assert!(merged.permits_general(kept));
            assert!(merged.permits(kept, 1));
            assert!(!merged.permits_general(lost));
            assert!(!merged.permits(lost, 1));
            properties::assert_same(&merged, &pair(&merged, 2, 6));

            // An invitation cites one exact pairing. A new invitation can
            // use the surviving proof without needing the other pairing.
            assert_eq!(merged.active(&endpoint(7)).is_some(), &first == kept);
            let later = merged.invite(&key(46), account(8)).unwrap();
            let child = live(&later, 8);
            let view = later.history_view(&[child.membership]).unwrap();
            assert_eq!(live(&view, 8), child);
            assert_eq!(&live(&view, 6), kept);
            assert!(!view.permits_general(lost));
        }
    }
}

#[test]
fn account_freeze_preserves_old_generations_but_disables_new_wraps() {
    let base = paired();
    let id = live(&base, 2).account;
    let before = revoke(&base, 3, 13, &[2, 4], &[]);
    let freeze = |roster: &Roster| {
        let proof = Proof::Change(accounts::control(roster, 2, "add", true));
        roster.append(&serde_json::to_vec(&proof).unwrap())
    };
    let frozen = freeze(&before).unwrap();
    assert_eq!(frozen.history_key(&id), None);
    assert_eq!(
        frozen.history_generations(&id),
        [recipient(12), recipient(13)]
    );
    assert_eq!(frozen.history_rekeys(&id), before.history_rekeys(&id));
    for seed in [2, 3, 4] {
        assert!(frozen.active(&endpoint(seed)).is_none());
        assert!(frozen.removal_notice(&endpoint(seed)).is_some());
    }
    let device = live(&before, 4).device;
    assert!(frozen.revocation_heads(id, device, &[]).is_err());
    assert!(
        frozen
            .revoke_device(
                &key(2),
                id,
                device,
                recipient(14),
                wraps(&before, &[2]),
                &[]
            )
            .is_err()
    );
    let rival = revoke(&base, 4, 14, &[2, 3], &[]);
    let fork = converge(&before, &rival);
    assert_eq!(freeze(&fork).unwrap_err(), Error::Unauthorized);
    assert!(converge(&rival, &frozen).account_requires_update(&id));
}

#[test]
fn rekey_frontier_includes_opaque_features_without_changing_the_audience() {
    let original = paired();
    let addition = controls::future(&original);
    let proof = serde_json::to_vec(&Proof::Change(addition.clone())).unwrap();
    let before = original.append(&proof).unwrap();
    assert_eq!(before.grants(), original.grants());
    let revoked = revoke(&before, 3, 13, &[2, 4], &[]);
    let decision = revoked
        .control(revoked.relay_order().last().unwrap())
        .unwrap();
    assert_eq!(
        original.append(&decision).unwrap_err(),
        Error::MissingParent
    );
    let replay = original.append_all([decision.as_slice(), &proof]).unwrap();
    assert_eq!(replay.tip(), revoked.tip());
    assert!(replay.active(&endpoint(3)).is_none());
    assert_eq!(live(&replay, 4), live(&original, 4));
    let parent = replay.history_view(&before.history_frontier()).unwrap();
    assert_eq!(parent.tip(), before.tip());
    assert_eq!(parent.control(&addition.id), Some(proof));
    assert_eq!(live(&parent, 3), live(&original, 3));
}

#[test]
fn device_cut_preserves_membership_and_only_witnessed_invitations() {
    let before = paired().invite(&key(43), account(5)).unwrap();
    let stale = before
        .invite(&key(43), account(6))
        .unwrap()
        .invite(&key(46), account(7))
        .unwrap();
    let original = live(&before, 2);
    let retired = live(&before, 3);
    let id = retired.account;
    let cut = revoke(&before, 3, 13, &[2, 4], &[]);
    let merged = converge(&stale, &cut);
    assert_eq!(live(&merged, 2), original);
    assert_eq!(live(&merged, 4), live(&before, 4));
    assert_eq!(live(&merged, 5), live(&before, 5));
    assert_eq!(merged.members[&id].trust, before.members[&id].trust);
    assert_eq!(merged.stable_account(&id), before.stable_account(&id));
    assert_eq!(merged.display_name(&id), Some("Alice"));
    for seed in [3, 6, 7] {
        assert!(merged.active(&endpoint(seed)).is_none());
    }
    assert!(!merged.permits_general(&retired));
    assert!(!merged.retains(&retired, 1));
    assert!(!merged.grants().contains(&retired));
    assert!(merged.historical_grants().contains(&retired));
    assert!(merged.invite(&key(43), account(8)).is_err());
    assert!(merged.invite(&key(44), account(8)).is_ok());
    assert!(
        merged
            .pair_device(&key(2), id, request(merged.pin(), id, 3))
            .is_err()
    );
    assert_eq!(
        merged.history_generations(&id),
        [recipient(12), recipient(13)]
    );
    assert_eq!(merged.history_key(&id), Some(recipient(13)));
    assert_eq!(
        merged.history_rekeys(&id),
        &[HistoryRekey {
            parent: before.tip(),
            device: retired.device,
            public: recipient(13),
            wraps: wraps(&before, &[2, 4]),
        }]
    );
    let old = merged.history_view(&before.history_frontier()).unwrap();
    properties::assert_same(&before, &old);
    assert_eq!(old.history_key(&id), Some(recipient(12)));
    let later = merged.invite(&key(42), account(8)).unwrap();
    assert!(later.removal_notice(&endpoint(4)).is_none());
    let notice = later.removal_notice(&endpoint(3)).unwrap();
    assert_eq!(notice.last(), cut.relay_order().last());
    let proofs: Vec<_> = notice
        .iter()
        .rev()
        .map(|id| later.control(id).unwrap())
        .collect();
    let replay = genesis()
        .1
        .append_all(proofs.iter().map(Vec::as_slice))
        .unwrap();
    properties::assert_same(&cut, &replay);
}

#[test]
fn sequential_rotations_and_new_pairings_follow_authority_not_id_order() {
    let base = paired();
    let id = live(&base, 2).account;
    let first = revoke(&base, 3, 17, &[4, 2], &[]);
    let after = pair(&first, 2, 5).invite(&key(45), account(6)).unwrap();
    let second = revoke(&after, 4, 14, &[5, 2], &[]);
    let last = revoke(&second, 5, 13, &[2], &[]);
    let mut shuffled = last.directory.clone();
    shuffled.changes.reverse();
    let replay = shuffled.verify(&last.pin(), last.tip()).unwrap();
    properties::assert_same(&last, &replay);
    assert_eq!(
        replay.history_generations(&id),
        [12, 17, 14, 13].map(recipient)
    );
    assert_eq!(replay.history_key(&id), Some(recipient(13)));
    assert_eq!(
        replay
            .history_rekeys(&id)
            .iter()
            .map(|r| r.parent)
            .collect::<Vec<_>>(),
        [base.tip(), after.tip(), second.tip()]
    );
    assert_eq!(live(&replay, 6), live(&after, 6));
    for seed in [3, 4, 5] {
        assert!(replay.active(&endpoint(seed)).is_none());
    }
    for view in [&base, &first, &after, &second] {
        let snapshot = replay.history_view(&view.history_frontier()).unwrap();
        properties::assert_same(view, &snapshot);
    }
    for used in [3, 4, 5, 12, 17, 14, 13] {
        let req = request_with(last.pin(), id, 7, 27, 47, recipient(used)).unwrap();
        assert_eq!(
            last.pair_device(&key(2), id, req).unwrap_err(),
            Error::IdentityConflict
        );
    }
}

#[test]
fn concurrent_pairing_is_not_a_reader_or_inviter_and_forks_have_no_winner() {
    let before = paired();
    let id = live(&before, 2).account;
    let extra = pair(&before, 2, 5).invite(&key(45), account(6)).unwrap();
    let left = revoke(&before, 3, 13, &[2, 4], &[]);
    let union = converge(&left, &extra);
    assert_eq!(union.history_key(&id), Some(recipient(13)));
    assert_eq!(union.history_rekeys(&id), left.history_rekeys(&id));
    assert_eq!(union.active(&endpoint(5)), None);
    assert_eq!(union.active(&endpoint(6)), None);
    // Only the explicit cut authorizes deleting held courier copies.
    let retired: BTreeSet<_> = union.retired_direct_devices().collect();
    assert!(retired.contains(&endpoint(3)));
    assert!(!retired.contains(&endpoint(5)));
    assert!(!retired.contains(&endpoint(6)));
    assert!(!union.permits_general(&live(&extra, 5)));
    assert!(!union.grants().contains(&live(&extra, 5)));
    assert!(union.invite(&key(45), account(7)).is_err());
    assert_eq!(
        union
            .pair_device(&key(2), id, request(union.pin(), id, 5))
            .unwrap_err(),
        Error::Unauthorized
    );
    let next = revoke(&union, 4, 14, &[2], &[]);
    properties::assert_same(
        &next,
        &next.directory.verify(&next.pin(), next.tip()).unwrap(),
    );
    assert_eq!(next.history_rekeys(&id)[1].wraps, wraps(&before, &[2]));
    for right in [
        revoke(&before, 4, 14, &[2, 3], &[]),
        revoke(&before, 3, 14, &[2, 4], &[]),
        pair(&before, 2, 13),
    ] {
        let fork = converge(&left, &right);
        assert_eq!(fork.history_key(&id), None);
        assert!(fork.history_rekeys(&id).is_empty());
        assert!(!fork.grants().iter().any(|g| g.account == id));
        for seed in [2, 3, 4] {
            assert_eq!(fork.active(&endpoint(seed)), None);
            assert!(!fork.permits_general(&live(&before, seed)));
            assert!(fork.invite(&key(seed + 40), account(7)).is_err());
        }
        for branch in [&left, &right] {
            properties::assert_same(
                branch,
                &fork.history_view(&branch.history_frontier()).unwrap(),
            );
        }
    }
}

#[test]
fn a_disputed_survivor_only_gets_a_wrap_if_active_at_the_signed_frontier() {
    let before = paired().invite(&key(44), account(6)).unwrap();
    let grant = live(&before, 3);
    let early = before.history_view(&[grant.membership]).unwrap();
    let rival = request_with(before.pin(), grant.account, 5, 25, 45, recipient(4)).unwrap();
    let collision = early.pair_device(&key(2), grant.account, rival).unwrap();
    let after = converge(&before, &collision);
    assert!(after.active(&endpoint(4)).is_none());
    assert!(after.active(&endpoint(5)).is_none());
    assert!(
        after
            .revoke_device(
                &key(2),
                grant.account,
                grant.device,
                recipient(13),
                wraps(&before, &[2, 4]),
                &[]
            )
            .is_err()
    );
    let without = revoke(&after, 3, 13, &[2], &[]);
    properties::assert_same(
        &without,
        &without
            .directory
            .verify(&before.pin(), without.tip())
            .unwrap(),
    );
    let with = converge(&revoke(&before, 3, 14, &[2, 4], &[]), &collision);
    assert_eq!(
        with.history_rekeys(&grant.account)[0].wraps,
        wraps(&before, &[2, 4])
    );
    for roster in [&with, &without] {
        assert_eq!(live(roster, 6), live(&before, 6));
        assert_eq!(roster.active(&endpoint(4)), None);
    }
}

#[test]
fn only_the_accounts_root_can_retire_a_live_paired_device_with_a_fresh_key() {
    let base = paired();
    let grant = live(&base, 3);
    let id = grant.account;
    let try_cut = |key_seed, device, new, recipients: &[u8]| {
        base.revoke_device(
            &key(key_seed),
            id,
            device,
            new,
            wraps(&base, recipients),
            &[],
        )
    };
    for seed in [1, 22, 23, 42, 43, 44] {
        assert_eq!(
            try_cut(seed, grant.device, recipient(13), &[2, 4]).unwrap_err(),
            Error::Unauthorized
        );
    }
    for seed in [1, 2] {
        assert_eq!(
            try_cut(2, live(&base, seed).device, recipient(13), &[3, 4]).unwrap_err(),
            Error::Unauthorized
        );
    }
    for new in [
        recipient(12),
        recipient(2),
        recipient(3),
        recipient(4),
        [0; 32],
        public(&key(43)),
    ] {
        assert!(try_cut(2, grant.device, new, &[2, 4]).is_err());
    }
    for recipients in [&[][..], &[2], &[2, 3], &[2, 4, 3], &[2, 4, 1]] {
        assert!(try_cut(2, grant.device, recipient(13), recipients).is_err());
    }
    assert!(
        base.revoke_device(
            &key(2),
            id,
            grant.device,
            recipient(13),
            wraps(&base, &[2, 4]),
            &[head(&live(&base, 4), 4, 1)]
        )
        .is_err()
    );
    let cut = revoke(&base, 3, 13, &[2, 4], &[]);
    assert!(
        cut.revoke_device(
            &key(2),
            id,
            grant.device,
            recipient(14),
            wraps(&base, &[2, 4]),
            &[]
        )
        .is_err()
    );
    for used in [12, 3, 13] {
        assert!(
            cut.revoke_device(
                &key(2),
                id,
                live(&cut, 4).device,
                recipient(used),
                wraps(&base, &[2]),
                &[]
            )
            .is_err()
        );
    }
    let (pin, directory) = Directory::genesis(NET, SAFE, &key(1), certified(1)).unwrap();
    let founder = pair(&directory.verify(&pin, pin.genesis).unwrap(), 1, 2);
    let first = live(&founder, 1);
    let retired = founder
        .revoke_device(
            &key(1),
            first.account,
            live(&founder, 2).device,
            recipient(13),
            wraps(&founder, &[1]),
            &[],
        )
        .unwrap();
    assert_eq!(live(&retired, 1), first);
    properties::assert_same(
        &retired,
        &retired.directory.verify(&pin, retired.tip()).unwrap(),
    );
}

#[test]
fn replay_checks_the_signed_snapshot_audience_and_detached_wraps() {
    let base = paired();
    let grant = live(&base, 3);
    let cut = revoke(&base, 3, 13, &[2, 4], &[]);
    let proof = cut.change(cut.relay_order().last().unwrap()).unwrap();
    assert_eq!(proof.parents, base.history_frontier());
    let rejected = |change: &Change| {
        let bytes = serde_json::to_vec(&Proof::Change(change.clone())).unwrap();
        assert!(base.append(&bytes).is_err());
    };
    let resign = |change: &mut Change, signer| {
        let statement = Statement::control(
            NET,
            &change.parents,
            &change.issuers,
            &base.members[&grant.account],
            &change.action,
        )
        .unwrap();
        change.wire = statement.sign(&[&key(signer)]).unwrap();
        change.id = statement
            .verify(&change.wire, &[public(&key(signer))])
            .unwrap();
    };
    let mut wrong = proof.clone();
    resign(&mut wrong, 43);
    rejected(&wrong);
    for field in 0..7 {
        let mut changed = proof.clone();
        let Action::Revoke { rekey, .. } = &mut changed.action else {
            panic!()
        };
        match field {
            0 => rekey.parent = base.pin().genesis,
            1 => rekey.device = live(&base, 2).device,
            2 => rekey.public = recipient(12),
            3 => rekey.wraps = wraps(&base, &[2]),
            4 => rekey.wraps = wraps(&base, &[2, 3, 4]),
            5 => rekey.wraps = wraps(&base, &[1, 2]),
            _ => rekey.wraps.values_mut().next().unwrap()[79] ^= 1,
        }
        rejected(&changed);
        if field < 6 {
            resign(&mut changed, 2);
            rejected(&changed);
        }
    }
    let value = serde_json::to_value(Proof::Change(proof.clone())).unwrap();
    for malformed in 0..3 {
        let mut json = value.clone();
        let bytes = json["Change"]["action"]["Revoke"]["rekey"]["wraps"]
            .as_array_mut()
            .unwrap();
        match malformed {
            0 => bytes.rotate_left(112),
            1 => {
                bytes.pop();
            }
            _ => {
                let copy = bytes[..112].to_vec();
                bytes[112..].clone_from_slice(&copy);
            }
        }
        assert!(base.append(&serde_json::to_vec(&json).unwrap()).is_err());
    }
    // A valid signature cannot use a concurrent pairing as its target.
    let earlier = base.history_view(&[live(&base, 2).membership]).unwrap();
    let mut changed = proof.clone();
    changed.parents = earlier.history_frontier();
    let Action::Revoke { rekey, .. } = &mut changed.action else {
        panic!()
    };
    rekey.parent = earlier.tip();
    rekey.wraps = wraps(&earlier, &[2]);
    resign(&mut changed, 2);
    rejected(&changed);
}

#[test]
fn only_exact_witnessed_runs_survive_per_conversation_and_device() {
    let base = paired();
    let retired = live(&base, 3);
    let surviving = live(&base, 4);
    let mut safe = Channel::from_roster(&base).unwrap();
    let mut general = General::open(&base).unwrap();
    let first = safe
        .compose(&retired, &key(43), &message(SAFE_CHAT, "first"))
        .unwrap();
    let fork = safe
        .compose(&retired, &key(43), &message(SAFE_CHAT, "sibling"))
        .unwrap();
    safe.stage_roster(&base, &first, 0, false)
        .unwrap()
        .unwrap()
        .install();
    let second = safe
        .compose(&retired, &key(43), &message(SAFE_CHAT, "second"))
        .unwrap();
    safe.stage_roster(&base, &second, 0, false)
        .unwrap()
        .unwrap()
        .install();
    let sibling = safe
        .compose(&surviving, &key(44), &message(SAFE_CHAT, "survivor"))
        .unwrap();
    safe.stage_roster(&base, &sibling, 0, false)
        .unwrap()
        .unwrap()
        .install();
    let old = general
        .compose(
            &base,
            &retired,
            &key(43),
            &message(GENERAL_CHAT, "ordinary"),
        )
        .unwrap();
    general.stage(&base, &old, 0).unwrap().install();
    let new = general
        .compose(&base, &retired, &key(43), &message(GENERAL_CHAT, "late"))
        .unwrap();
    let (heads, skipped) = base
        .revocation_heads(retired.account, retired.device, &[&safe, general.history()])
        .unwrap();
    assert_eq!(heads.len(), 2);
    assert!(heads.iter().all(|h| h.device == retired.device));
    assert!(skipped.is_empty());
    let cut = revoke(&base, 3, 13, &[2, 4], &heads);
    let replay = cut.directory.verify(&cut.pin(), cut.tip()).unwrap();
    let mut reader = Channel::from_roster(&replay).unwrap();
    for packet in [&first, &second, &sibling] {
        reader
            .stage_roster(&replay, packet, 1, false)
            .unwrap()
            .unwrap()
            .install();
    }
    assert!(reader.stage_roster(&replay, &fork, 1, true).is_err());
    let mut room = General::open(&replay).unwrap();
    room.stage(&replay, &old, 1).unwrap().install();
    assert!(room.stage(&replay, &new, 1).is_err());
    let safe_only: Vec<_> = heads
        .into_iter()
        .filter(|head| head.link().unwrap().0 == SAFE)
        .collect();
    let limited = revoke(&base, 3, 13, &[2, 4], &safe_only);
    assert!(
        General::open(&limited)
            .unwrap()
            .stage(&limited, &old, 1)
            .is_err()
    );
    let withdrawn = replay.withdraw_trust(&key(1), retired.account).unwrap();
    let removed = withdrawn.remove(&key(1), retired.account, &[]).unwrap();
    assert_eq!(
        removed.removal_notice(&endpoint(3)),
        replay.removal_notice(&endpoint(3))
    );
    assert!(
        General::open(&removed)
            .unwrap()
            .stage(&removed, &old, 1)
            .is_ok()
    );
}
