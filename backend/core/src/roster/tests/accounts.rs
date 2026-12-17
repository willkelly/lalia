use super::*;
use crate::{
    GENERAL_CHAT, SAFE_CHAT,
    history::channel::{Channel, General},
};
use pairing::{message, request};
use signed::Value::Bool;

// Independent writer: the envelope must be stable even when this reader
// cannot decode a single byte of the account-specific payload.
fn sign(change: &mut Change, signer: u8) {
    let Action::Account {
        effect,
        critical,
        feature,
        payload,
    } = &change.action
    else {
        panic!()
    };
    let fields = [
        bytes(NET),
        bytes(records::set_root("parents", &change.parents).unwrap()),
        bytes(change.issuers[0]),
        Text(effect.clone()),
        Bool(*critical),
        Text(feature.clone()),
        Bytes(payload.clone()),
        Array(vec![]),
        Map(vec![]),
    ];
    change.wire = signed::sign("netAccount", &fields, &[&key(signer)]).unwrap();
    change.id = signed::verify(&change.wire, &[public(&key(signer))], &[])
        .unwrap()
        .id();
}

pub(super) fn control(base: &Roster, seed: u8, effect: &str, critical: bool) -> Change {
    let mut change = Change {
        id: [0; 32],
        issuers: vec![base.historical_account(&endpoint(seed)).unwrap()],
        parents: base.history_frontier(),
        action: Action::Account {
            effect: effect.into(),
            critical,
            feature: "future".into(),
            payload: vec![0xff, 0, 0],
        },
        wire: vec![],
    };
    sign(&mut change, seed);
    change
}

fn proof(change: Change) -> Vec<u8> {
    serde_json::to_vec(&Proof::Change(change)).unwrap()
}

// A writer which understands the account operation may keep signing.
// Exercise the receiving path without using this reader's local policy.
pub(super) fn issue(base: &Roster, seed: u8, action: Action) -> Change {
    let issuer = base.historical_account(&endpoint(seed)).unwrap();
    let mut change = Change {
        id: [0; 32],
        issuers: vec![issuer],
        parents: base.history_frontier(),
        action,
        wire: vec![],
    };
    let target = change.governed().unwrap_or(issuer);
    let statement = Statement::control(
        NET,
        &change.parents,
        &change.issuers,
        &base.members[&target],
        &change.action,
    )
    .unwrap();
    change.wire = statement.sign(&[&key(seed)]).unwrap();
    change.id = statement
        .verify(&change.wire, &[public(&key(seed))])
        .unwrap();
    change
}

fn reopen(roster: &Roster) -> Roster {
    let bytes = serde_json::to_vec(roster.directory()).unwrap();
    let directory: Directory = serde_json::from_slice(&bytes).unwrap();
    let reopened = directory.verify(&roster.pin(), roster.tip()).unwrap();
    properties::assert_same(roster, &reopened);
    reopened
}

#[test]
fn names_are_optional_current_root_claims_not_new_accounts() {
    let (_, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let id = live(&base, 2).account;
    for signer in [1, 22, 42] {
        assert_eq!(
            base.set_display_name(id, &key(signer), "Jo").unwrap_err(),
            Error::Unauthorized
        );
    }
    for bad in ["", "A  B", "a\u{2069}b", &"é".repeat(65)] {
        assert!(base.set_display_name(id, &key(2), bad).is_err());
    }
    let named = reopen(&base.set_display_name(id, &key(2), "Jose\u{301}").unwrap());
    assert_eq!(named.display_name(&id), Some("José"));
    assert_eq!(named.grants(), base.grants());
    assert_eq!(
        named.set_display_name(id, &key(2), "José").unwrap().tip(),
        named.tip()
    );
    assert_eq!(
        named
            .history_view(&base.history_frontier())
            .unwrap()
            .display_name(&id),
        base.display_name(&id)
    );

    let mut claim = control(&base, 2, "add", false);
    let Action::Account {
        feature, payload, ..
    } = &mut claim.action
    else {
        unreachable!()
    };
    *feature = "displayName".into();
    *payload = "José".as_bytes().to_vec();
    sign(&mut claim, 2);
    assert_eq!(named.control(&claim.id), Some(proof(claim.clone())));
    claim.parents = named.history_frontier();
    for bad in [vec![0xff], b"x\ny".to_vec()] {
        let Action::Account { payload, .. } = &mut claim.action else {
            unreachable!()
        };
        *payload = bad;
        sign(&mut claim, 2);
        let peer = reopen(&named.append(&proof(claim.clone())).unwrap());
        assert_eq!(peer.display_name(&id), Some("José"));
        assert_eq!(peer.control(&claim.id), Some(proof(claim.clone())));
        assert!(!peer.account_requires_update(&id));
    }
}

#[test]
fn names_follow_causality_and_only_witnessed_branches_survive_cuts() {
    let (_, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let id = live(&base, 2).account;
    let rename = |r: &Roster, name| r.set_display_name(id, &key(2), name).unwrap();
    let first = rename(&base, "First");
    let a = rename(&first, "A");
    let b = rename(&first, "B");
    let merged = converge(&a, &b);
    let winner = if a.history_frontier() > b.history_frontier() {
        "A"
    } else {
        "B"
    };
    assert_eq!(merged.display_name(&id), Some(winner));
    let final_name = reopen(&rename(&merged, "Final"));
    assert_eq!(final_name.display_name(&id), Some("Final"));
    let removed = first.remove(&key(1), id, &[]).unwrap();
    let frozen = first
        .append(&proof(control(&first, 2, "add", true)))
        .unwrap();
    let rotated = first.rotate_root(id, &key(2), &key(75)).unwrap();
    for cut in [&removed, &frozen, &rotated] {
        let union = converge(&final_name, cut);
        assert_eq!(union.display_name(&id), Some("First"));
        assert!(union.set_display_name(id, &key(2), "No").is_err());
    }
    let next = rotated.set_display_name(id, &key(75), "New root").unwrap();
    assert_eq!(
        converge(&next, &final_name).display_name(&id),
        Some("New root")
    );
}

#[test]
fn only_the_revision_root_can_assert_the_exact_signed_fields_even_on_replay() {
    let (_, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let member = live(&base, 2);
    for critical in [true, false] {
        let mut original = control(&base, 2, "add", critical);
        original.wire = resign(&original.wire, 2, |fields| {
            fields[8] = Map(vec![("trustedCapabilities".into(), Text("remove".into()))]);
        });
        original.id = signed::verify(&original.wire, &[public(&key(2))], &[])
            .unwrap()
            .id();
        let wire = proof(original.clone());
        let peer = reopen(&base.append(&wire).unwrap());
        assert_eq!(peer.control(&original.id), Some(wire.clone()));
        assert_eq!(peer.account_requires_update(&member.account), critical);
        assert!(peer.members[&member.account].trust.is_empty());
        assert!(!peer.requires_update());
        for (name, value) in [
            ("critical", serde_json::json!(!critical)),
            ("effect", serde_json::json!("retire")),
            ("feature", serde_json::json!("other")),
            ("payload", serde_json::json!([])),
        ] {
            let mut changed: serde_json::Value = serde_json::from_slice(&wire).unwrap();
            changed["Change"]["action"]["Account"][name] = value;
            let bytes = serde_json::to_vec(&changed).unwrap();
            for reader in [&base, &peer] {
                assert_eq!(reader.append(&bytes).unwrap_err(), Error::InvalidProof);
            }
        }
        for signer in [1, 22, 42] {
            let mut changed = original.clone();
            sign(&mut changed, signer);
            assert_eq!(
                peer.append(&proof(changed)).unwrap_err(),
                Error::Record(signed::Error::InvalidSigners)
            );
        }
        let mut extra = original.clone();
        extra.issuers.push(live(&base, 1).account);
        assert_eq!(peer.append(&proof(extra)).unwrap_err(), Error::Unauthorized);
        for (index, value) in [
            (0, bytes(SAFE)),
            (1, bytes(NET)),
            (2, bytes(live(&base, 1).account)),
            (7, Array(vec![Text("channel-roles".into())])),
        ] {
            let mut changed = original.clone();
            changed.wire = resign(&changed.wire, 2, |fields| fields[index] = value);
            changed.id = signed::verify(&changed.wire, &[public(&key(2))], FEATURES)
                .unwrap()
                .id();
            assert!(peer.append(&proof(changed)).is_err());
        }
        let mut forged = original;
        *forged.wire.last_mut().unwrap() ^= 1;
        assert_eq!(
            peer.append(&proof(forged)).unwrap_err(),
            Error::Record(signed::Error::InvalidSignature)
        );
    }
}

#[test]
fn opaque_addition_uses_the_exact_frontier_and_stays_within_the_relay_budget() {
    let (_, base) = genesis();
    let id = live(&base, 1).account;
    let mut change = control(&base, 1, "add", false);
    let issue = |change: &Change| {
        base.extend(
            &[&key(1)],
            vec![id],
            change.parents.clone(),
            &base.members[&id],
            change.action.clone(),
        )
    };
    for (effect, feature, size) in [
        ("add", "", 0),
        ("add", &"x".repeat(65), 0),
        (&"x".repeat(65), "future", 0),
        ("add", "future", 262145),
    ] {
        change.action = Action::Account {
            effect: effect.into(),
            feature: feature.into(),
            critical: false,
            payload: vec![255; size],
        };
        sign(&mut change, 1);
        assert!(issue(&change).is_err());
        assert!(base.append(&proof(change.clone())).is_err());
    }
    change.action = Action::Account {
        effect: "add".into(),
        feature: "x".repeat(64),
        critical: false,
        payload: vec![255; 256 * 1024],
    };
    sign(&mut change, 1);
    let local = issue(&change).unwrap();
    let bytes = proof(change.clone());
    assert!(bytes.len() < 4 * 1024 * 1024);
    assert_eq!(local.control(&change.id), Some(bytes.clone()));
    let peer = base.append(&bytes).unwrap();
    properties::assert_same(&local, &peer);
    assert_eq!(peer.grants(), base.grants());
    assert_eq!(peer.history_frontier(), [change.id]);
    assert_ne!(peer.tip(), base.tip());
    assert!(!peer.account_requires_update(&id));
    let mut parents: Vec<_> = (0..20000).map(numbered).collect();
    parents.sort_unstable();
    let statement =
        Statement::control(NET, &parents, &[id], &base.members[&id], &change.action).unwrap();
    let wire = statement.sign(&[&key(1)]).unwrap();
    assert_eq!(
        statement.verify(&wire, &[base.pin().initial_key]),
        Err(Error::Record(signed::Error::Limit))
    );
}

#[test]
fn eligibility_is_checked_at_the_signed_frontier_never_against_a_concurrent_cut_or_dispute() {
    let (pin, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let member = live(&base, 2);
    let change = control(&base, 2, "add", true);
    let branch = base.append(&proof(change.clone())).unwrap();
    let cut = base.remove(&key(1), member.account, &[]).unwrap();
    let rival = founder.invite(&key(41), devices(2, &[3])).unwrap();
    let disputed = converge(&base, &rival);
    for other in [&cut, &disputed] {
        let union = converge(&branch, other);
        assert!(union.account_requires_update(&member.account));
        assert_eq!(
            union.accounts_requiring_update().collect::<Vec<_>>(),
            [member.account]
        );
        assert_eq!(
            union
                .history_view(&branch.history_frontier())
                .unwrap()
                .tip(),
            branch.tip()
        );
        let mut late = change.clone();
        late.parents = other.history_frontier();
        sign(&mut late, 2);
        assert_eq!(other.append(&proof(late)).unwrap_err(), Error::Unauthorized);
    }
    for mut parents in [vec![pin.genesis], vec![pin.genesis, member.membership]] {
        parents.sort_unstable();
        let mut changed = change.clone();
        changed.parents = parents;
        sign(&mut changed, 2);
        assert!(base.append(&proof(changed)).is_err());
    }
    let invited = base.invite(&key(42), account(4)).unwrap();
    let parked = converge(&cut, &invited);
    assert_eq!(
        parked
            .append(&proof(control(&parked, 4, "add", false)))
            .unwrap_err(),
        Error::Unauthorized
    );
}

#[test]
fn freeze_blocks_new_links_and_posts_but_keeps_verified_history_and_unrelated_writers() {
    let (_, founder) = genesis();
    let base = founder
        .invite(&key(41), account(2))
        .unwrap()
        .invite(&key(41), account(3))
        .unwrap();
    let writer = live(&base, 2);
    let mut safe = Channel::from_roster(&base).unwrap();
    let mut general = General::open(&base).unwrap();
    let old = safe
        .compose(&writer, &key(42), &message(SAFE_CHAT, "old"))
        .unwrap();
    safe.stage_roster(&base, &old, 0, false)
        .unwrap()
        .unwrap()
        .install();
    let post = message(GENERAL_CHAT, "old");
    let old_general = general.compose(&base, &writer, &key(42), &post).unwrap();
    general.stage(&base, &old_general, 0).unwrap().install();
    let late = safe
        .compose(&writer, &key(42), &message(SAFE_CHAT, "late"))
        .unwrap();
    let later = message(GENERAL_CHAT, "late");
    let late_general = general.compose(&base, &writer, &key(42), &later).unwrap();
    let change = control(&base, 2, "replace", false);
    let frozen = base.append(&proof(change.clone())).unwrap();
    assert!(!frozen.requires_update());
    assert!(frozen.account_requires_update(&writer.account));
    assert_eq!(frozen.active(&endpoint(2)), None);
    assert!(!frozen.grants().contains(&writer));
    assert_eq!(frozen.historical_grants(), base.historical_grants());
    assert!(safe.update_roster(&frozen).unwrap().is_empty());
    assert!(safe.stage_roster(&frozen, &late, 1, false).is_err());
    general.recheck(&frozen).unwrap();
    assert_eq!(general.history().held_positions().count(), 1);
    assert!(general.compose(&frozen, &writer, &key(42), &later).is_err());
    assert!(general.stage(&frozen, &late_general, 1).is_err());
    for seed in [1, 3] {
        let author = live(&frozen, seed);
        let wire = general
            .compose(&frozen, &author, &key(seed + 40), &later)
            .unwrap();
        general.stage(&frozen, &wire, 1).unwrap().install();
        let wire = safe
            .compose(&author, &key(seed + 40), &message(SAFE_CHAT, "new"))
            .unwrap();
        safe.stage_roster(&frozen, &wire, 1, false)
            .unwrap()
            .unwrap()
            .install();
    }
    let opaque = control(&frozen, 2, "add", false);
    let extended = frozen
        .append(&proof(opaque.clone()))
        .unwrap()
        .invite(&key(43), account(5))
        .unwrap();
    assert!(extended.account_requires_update(&writer.account));
    assert!(extended.has_control(&opaque.id));
    assert_eq!(
        live(&extended.history_view(&base.history_frontier()).unwrap(), 2),
        writer
    );
    let notice = extended.removal_notice(&endpoint(2)).unwrap();
    assert_eq!(notice.last(), Some(&change.id));
    let proofs: Vec<_> = notice
        .iter()
        .rev()
        .map(|id| extended.control(id).unwrap())
        .collect();
    let notified = founder
        .append_all(proofs.iter().map(Vec::as_slice))
        .unwrap();
    properties::assert_same(&frozen, &notified);
    let removed = extended.remove(&key(1), writer.account, &[]).unwrap();
    assert!(!removed.retains(&writer, 1));
    assert_eq!(
        removed.removal_notice(&endpoint(2)).unwrap().last(),
        removed.relay_order().last()
    );
    properties::assert_same(
        &removed,
        &removed
            .directory
            .verify(&base.pin(), removed.tip())
            .unwrap(),
    );
}

#[test]
fn founder_freeze_preserves_observed_grants_without_authorizing_stale_upgrades() {
    let base = text_only_general()
        .invite(&key(41), account(2))
        .unwrap()
        .enable_general_notes(&key(1))
        .unwrap();
    let frozen = base.append(&proof(control(&base, 1, "add", true))).unwrap();
    assert!(frozen.enable_general_files(&key(1)).is_err());
    let stale = base.enable_general_files(&key(1)).unwrap();
    let union = converge(&frozen, &stale);
    assert!(!union.requires_update());
    assert!(union.general_notes());
    assert!(!union.general_files());
    assert!(union.permits_general(&live(&base, 2)));
    assert!(union.active(&endpoint(1)).is_none());
    let other = base.append(&proof(control(&base, 2, "add", true))).unwrap();
    let both = converge(&union, &other);
    let mut expected = [1, 2].map(|seed| live(&base, seed).account);
    expected.sort_unstable();
    assert_eq!(
        both.accounts_requiring_update().collect::<Vec<_>>(),
        expected
    );
}

#[test]
fn stale_pairings_invitations_and_votes_cannot_delegate_frozen_authority() {
    let (pin, mut base) = genesis();
    for seed in 2..=5 {
        base = base.invite(&key(41), account(seed)).unwrap();
        if seed != 5 {
            base = base.trust(&key(1), live(&base, seed).account).unwrap();
        }
    }
    base = base.invite(&key(42), account(6)).unwrap();
    let [a, b, c, target] = [2, 3, 4, 5].map(|seed| live(&base, seed).account);
    let keys = [key(2), key(3), key(4)];
    let req = request(pin, a, 7);
    let stale = base
        .pair_device(&key(2), a, req.clone())
        .unwrap()
        .invite(&key(47), account(8))
        .unwrap()
        .invite(&key(42), account(9))
        .unwrap()
        .trust_together(keys.each_ref(), target)
        .unwrap();
    let change = control(&base, 2, "add", true);
    let frozen = base
        .extend(
            &[&key(2)],
            vec![a],
            base.history_frontier(),
            &base.members[&a],
            change.action,
        )
        .unwrap();
    assert!(frozen.pair_device(&key(2), a, req).is_err());
    assert!(frozen.invite(&key(42), account(9)).is_err());
    assert!(frozen.trust_together(keys.each_ref(), target).is_err());
    let parked = receive_trust(&frozen, [a, b, c], &keys, target).unwrap();
    assert_eq!(parked.controls().len(), frozen.controls().len() + 1);
    assert!(parked.trust(&key(1), target).is_ok());
    let merged = converge(&frozen, &stale);
    for seed in [2, 7, 8, 9] {
        assert_eq!(merged.active(&endpoint(seed)), None);
    }
    assert_eq!(live(&merged, 6), live(&base, 6));
    assert!(merged.trust(&key(1), target).is_ok());
    assert!(merged.remove(&key(1), a, &[]).is_err());
    let ordinary = merged.withdraw_trust(&key(1), a).unwrap();
    assert!(ordinary.trust(&key(1), a).is_err());
    let renewed = issue(&ordinary, 1, Action::Trust(a));
    let parked = ordinary.append(&proof(renewed.clone())).unwrap();
    assert!(parked.has_control(&renewed.id));
    let removed = parked.remove(&key(1), a, &[]).unwrap();
    properties::assert_same(
        &removed,
        &removed.directory.verify(&pin, removed.tip()).unwrap(),
    );
}

#[test]
fn parked_governance_keeps_its_proofs_and_ancestors_for_independent_decisions() {
    let (_, mut base) = genesis();
    for seed in 2..=6 {
        base = base.invite(&key(41), account(seed)).unwrap();
        if seed <= 4 {
            base = base.trust(&key(1), live(&base, seed).account).unwrap();
        }
    }
    let [trustee, target, other] = [2, 5, 6].map(|seed| live(&base, seed).account);
    let frozen = base
        .append(&proof(control(&base, 1, "replace", false)))
        .unwrap();
    let mut peer = frozen.clone();
    for action in [
        Action::Trust(target),
        Action::WithdrawTrust(trustee),
        Action::Remove {
            account: other,
            heads: vec![vec![]],
            names: vec![],
        },
    ] {
        let change = issue(&peer, 1, action);
        let wire = proof(change.clone());
        peer = peer.append(&wire).unwrap();
        assert_eq!(peer.control(&change.id), Some(wire));
        assert_eq!(peer.history_frontier(), [change.id]);
        assert_eq!(peer.members[&trustee].trust, base.members[&trustee].trust);
        assert!(peer.members[&target].trust.is_empty());
        assert_eq!(live(&peer, 6), live(&base, 6));

        let mut forged = change.clone();
        *forged.wire.last_mut().unwrap() ^= 1;
        assert_eq!(
            peer.append(&proof(forged)).unwrap_err(),
            Error::Record(signed::Error::InvalidSignature)
        );
        let mut substituted = change;
        substituted.action = Action::Trust(trustee);
        assert_eq!(
            peer.append(&proof(substituted)).unwrap_err(),
            Error::InvalidProof
        );
    }
    // A vote using only the parked grant is itself relay-only, even if
    // the same trustee receives an independent grant later.
    let voters = [3, 4, 5];
    let ids = voters.map(|seed| live(&base, seed).account);
    let peer = receive_trust(&peer, ids, &voters.map(key), other).unwrap();
    assert!(peer.members[&other].trust.is_empty());
    // The trustees' grants precede the entire parked chain. None of its
    // actions can exclude a signer or sneak in an earlier grant.
    let extended = peer
        .trust_together([&key(2), &key(3), &key(4)], target)
        .unwrap();
    let saved = reopen(&extended);
    assert_eq!(saved.members[&target].trust.len(), 1);
    assert!(saved.members[&other].trust.is_empty());
    let fresh = saved
        .trust_together([&key(3), &key(4), &key(5)], other)
        .unwrap();
    assert_eq!(reopen(&fresh).members[&other].trust.len(), 1);
    properties::assert_same(
        &peer,
        &saved.history_view(&peer.history_frontier()).unwrap(),
    );
    let batch: Vec<_> = saved
        .relay_order()
        .iter()
        .rev()
        .map(|id| saved.control(id).unwrap())
        .collect();
    properties::assert_same(
        &saved,
        &base.append_all(batch.iter().map(Vec::as_slice)).unwrap(),
    );

    let unseen = base
        .trust(&key(1), target)
        .unwrap()
        .withdraw_trust(&key(1), trustee)
        .unwrap()
        .remove(&key(1), other, &[])
        .unwrap();
    let merged = converge(&unseen, &frozen);
    assert_eq!(merged.members[&trustee].trust, base.members[&trustee].trust);
    assert!(merged.members[&target].trust.is_empty());
    assert_eq!(live(&merged, 6), live(&base, 6));
    properties::assert_same(
        &unseen,
        &merged.history_view(&unseen.history_frontier()).unwrap(),
    );
}

#[test]
fn an_unseen_freeze_prevents_a_new_trust_term_even_across_a_root_dispute() {
    let (_, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let id = live(&base, 2).account;
    let frozen = base.append(&proof(control(&base, 2, "add", true))).unwrap();
    let granted = base.trust(&key(1), id).unwrap();
    let merged = converge(&frozen, &granted);
    assert!(merged.members[&id].trust.is_empty());
    let withdrawal = issue(&merged, 1, Action::WithdrawTrust(id));
    let merged = merged.append(&proof(withdrawal)).unwrap();
    let rival = founder.invite(&key(41), devices(2, &[3])).unwrap();
    let disputed = converge(&merged, &rival);
    let later = control(&disputed, 2, "add", false);
    let saved = reopen(&disputed.append(&proof(later)).unwrap());
    assert!(saved.account_requires_update(&id));
    assert!(saved.active(&endpoint(2)).is_none());
    assert!(saved.active(&endpoint(3)).is_none());
    assert!(saved.remove(&key(1), id, &[]).is_ok());
}

#[test]
fn a_parked_rotation_and_pairing_cannot_admit_an_invitation_or_its_descendants() {
    let (pin, founder) = genesis();
    let recipient = |seed| {
        curve25519_dalek::constants::X25519_BASEPOINT
            .mul_clamped([seed; 32])
            .to_bytes()
    };
    let member = Account::certify_recipients(
        NET,
        &key(2),
        &[Device {
            incarnation: [2; 32],
            endpoint: &key(22),
            signing_key: &key(42),
        }],
        None,
        &[recipient(2)],
        recipient(12),
    )
    .unwrap();
    let id = member.verify(NET).unwrap();
    let base = founder
        .invite(&key(41), member)
        .unwrap()
        .pair_device(&key(2), id, request(pin, id, 3))
        .unwrap()
        .invite(&key(41), account(7))
        .unwrap();
    let original = live(&base, 2);
    let retired = live(&base, 3);
    let frozen = base.append(&proof(control(&base, 2, "add", true))).unwrap();
    for start in [&base, &frozen] {
        let revoke = issue(
            start,
            2,
            Action::Revoke {
                rekey: HistoryRekey {
                    parent: start.tip(),
                    device: retired.device,
                    public: recipient(13),
                    wraps: BTreeMap::from([(original.device, [2; 80])]),
                },
                heads: vec![],
                sign_in: None,
            },
        );
        let rotated = start.append(&proof(revoke.clone())).unwrap();
        let request = request(pin, id, 4);
        let device = request.verify(pin, id).unwrap();
        let pair = issue(
            &rotated,
            2,
            Action::DeviceAfter {
                device,
                request,
                admission: original.membership,
            },
        );
        let paired = rotated.append(&proof(pair.clone())).unwrap();
        let mut substituted = pair.clone();
        let Action::DeviceAfter {
            device: other,
            request: req,
            ..
        } = &mut substituted.action
        else {
            unreachable!()
        };
        *req = pairing::request(pin, id, 8);
        *other = req.verify(pin, id).unwrap();
        assert_eq!(
            paired.append(&proof(substituted)).unwrap_err(),
            Error::InvalidProof
        );
        let signer = PostGrant {
            membership: pair.id,
            account: id,
            device,
            signing_key: public(&key(44)),
        };
        let invited = receive_invitation(&paired, &signer, 44, account(5)).unwrap();
        let child = PostGrant {
            membership: *invited.relay_order().last().unwrap(),
            ..live(&founder.invite(&key(41), account(5)).unwrap(), 5)
        };
        let branch = receive_invitation(&invited, &child, 45, account(6)).unwrap();
        if start.tip() == base.tip() {
            assert_eq!(branch.history_key(&id), Some(recipient(13)));
            assert!(branch.active(&endpoint(6)).is_some());
        }
        let union = converge(&branch, &frozen);
        let unrelated = live(&base, 7).account;
        let saved = reopen(&union.trust(&key(1), unrelated).unwrap());
        assert!(saved.has_control(&revoke.id));
        assert!(saved.has_control(&pair.id));
        assert_eq!(saved.history_generations(&id), [recipient(12)]);
        assert!(saved.history_rekeys(&id).is_empty());
        assert_eq!(saved.endpoint(&signer.device), Some(endpoint(4)));
        let stale = PostGrant {
            membership: original.membership,
            ..signer
        };
        assert!(saved.remove(&key(1), id, &[head(&stale, 4, 1)]).is_err());
        assert_eq!(saved.members[&unrelated].trust.len(), 1);
        for seed in 2..=6 {
            assert!(saved.active(&endpoint(seed)).is_none());
        }
    }
}
