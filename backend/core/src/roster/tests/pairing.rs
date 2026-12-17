use super::*;
use crate::{
    Envelope, GENERAL_CHAT, SAFE_CHAT,
    history::channel::{Channel, General},
};
use curve25519_dalek::{constants::X25519_BASEPOINT, scalar::Scalar};

pub(super) mod revocation;

fn recipient(seed: u8) -> Id {
    (X25519_BASEPOINT * Scalar::from(seed)).to_bytes()
}

fn request_with(
    pin: Pin,
    revision: Id,
    incarnation: u8,
    route: u8,
    signing: u8,
    recipient: Id,
) -> Result<DeviceRequest, Error> {
    DeviceRequest::new(
        pin,
        revision,
        &Device {
            incarnation: [incarnation; 32],
            endpoint: &key(route),
            signing_key: &key(signing),
        },
        recipient,
    )
}

pub(super) fn request(pin: Pin, revision: Id, seed: u8) -> DeviceRequest {
    request_with(pin, revision, seed, seed + 20, seed + 40, recipient(seed)).unwrap()
}

pub(super) fn pair(base: &Roster, root: u8, seed: u8) -> Roster {
    let revision = live(base, root).account;
    base.pair_device(&key(root), revision, request(base.pin(), revision, seed))
        .unwrap()
}

#[test]
fn comparison_commits_to_both_signers_recipient_incarnation_pin_and_revision() {
    let (pin, base) = genesis();
    let id = live(&base, 1).account;
    let proof = request(pin, id, 2);
    let digest = proof.verify(pin, id).unwrap();
    let json = serde_json::to_value(&proof).unwrap();
    let received: DeviceRequest = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(received.endpoint(), endpoint(2));
    assert_eq!(received.signing_key(), public(&key(42)));
    assert_eq!(received.recipient(), recipient(2));
    assert_eq!(received.verify(pin, id), Ok(digest));
    for other in [
        Pin {
            genesis: NET,
            ..pin
        },
        Pin {
            network: SAFE,
            ..pin
        },
        Pin {
            safe_conversation: NET,
            ..pin
        },
        Pin {
            initial_key: endpoint(1),
            ..pin
        },
    ] {
        assert!(received.verify(other, id).is_err());
    }
    assert!(received.verify(pin, pin.genesis).is_err());
    let other = serde_json::to_value(request(pin, id, 3)).unwrap();
    for field in [
        "incarnation",
        "endpoint",
        "signing_key",
        "recipient",
        "wire",
    ] {
        let mut changed = json.clone();
        changed[field] = other[field].clone();
        let changed: DeviceRequest = serde_json::from_value(changed).unwrap();
        assert!(changed.verify(pin, id).is_err());
        assert!(base.pair_device(&key(1), id, changed).is_err());
    }
    let wire: Vec<u8> = serde_json::from_value(json["wire"].clone()).unwrap();
    let Array(record) = signed::decode(&wire).unwrap() else {
        panic!()
    };
    for i in 0..2 {
        let mut broken = record.clone();
        let Array(signatures) = &mut broken[4] else {
            panic!()
        };
        let Bytes(sig) = &mut signatures[i] else {
            panic!()
        };
        sig[0] ^= 1;
        let mut changed = json.clone();
        changed["wire"] = serde_json::json!(signed::encode(&Array(broken)).unwrap());
        let changed: DeviceRequest = serde_json::from_value(changed).unwrap();
        assert_eq!(
            changed.verify(pin, id),
            Err(Error::Record(signed::Error::InvalidSignature))
        );
    }
    assert_eq!(
        base.pair_device(&key(41), id, proof.clone()).unwrap_err(),
        Error::Unauthorized
    );
    let paired = base.pair_device(&key(1), id, proof).unwrap();
    let retry = paired.pair_device(&key(1), id, received.clone()).unwrap();
    properties::assert_same(&paired, &retry);
    let invited = paired.invite(&key(42), account(3)).unwrap();
    let target = live(&invited, 3).account;
    assert!(invited.trust(&key(1), target).is_ok());
    for signer in [22, 42] {
        assert_eq!(
            paired
                .pair_device(&key(signer), id, received.clone())
                .unwrap_err(),
            Error::Unauthorized
        );
        assert!(invited.trust(&key(signer), target).is_err());
        assert!(invited.remove(&key(signer), target, &[]).is_err());
    }
    let grant = live(&paired, 2);
    assert_eq!(grant.device, digest);
    assert_eq!(grant.account, id);
    assert_eq!(grant.membership, pin.genesis);
    let control = &paired.directory.changes[0];
    assert_eq!(control.parents, [pin.genesis]);
    assert_eq!(
        signed::verify(&control.wire, &[pin.initial_key], FEATURES)
            .unwrap()
            .kind(),
        "netDevice"
    );
    let mut forged = paired.directory.clone();
    *forged.changes[0].wire.last_mut().unwrap() ^= 1;
    assert!(paired.merge(&forged).is_err());
    let mut substituted = paired.directory.clone();
    let replacement = request(pin, id, 3);
    substituted.changes[0].action = Action::Device {
        device: replacement.verify(pin, id).unwrap(),
        request: replacement,
    };
    assert!(substituted.verify(&pin, pin.genesis).is_err());
}

#[test]
fn pairing_preserves_account_keys_identity_admission_and_one_trust_term() {
    let (pin, founder) = genesis();
    let original = Account::certify_recipients(
        NET,
        &key(2),
        &[Device {
            incarnation: [2; 32],
            endpoint: &key(22),
            signing_key: &key(42),
        }],
        Some("Alice"),
        &[recipient(2)],
        recipient(12),
    )
    .unwrap();
    let revision = original.verify(NET).unwrap();
    let mut base = founder
        .invite(&key(41), original)
        .unwrap()
        .trust(&key(1), revision)
        .unwrap();
    for seed in 3..=5 {
        base = base.invite(&key(41), account(seed)).unwrap();
        if seed < 5 {
            base = base.trust(&key(1), live(&base, seed).account).unwrap();
        }
    }
    let paired = pair(&base, 2, 6);
    let grant = live(&paired, 6);
    assert_eq!(grant.account, revision);
    assert_eq!(grant.membership, live(&base, 2).membership);
    assert_eq!(live(&paired, 2), live(&base, 2));
    assert_eq!(paired.revisions().count(), base.revisions().count());
    assert_eq!(
        paired.stable_account(&revision),
        base.stable_account(&revision)
    );
    assert_eq!(paired.display_name(&revision), Some("Alice"));
    assert_eq!(paired.history_key(&revision), Some(recipient(12)));
    assert_eq!(paired.recipient_key(&grant.device), Some(recipient(6)));
    assert_eq!(
        paired.members[&revision].trust,
        base.members[&revision].trust
    );
    assert!(paired.remove(&key(1), revision, &[]).is_err());
    let target = live(&base, 5).account;
    assert!(
        paired
            .trust_together([&key(46), &key(3), &key(4)], target)
            .is_err()
    );
    let voted = paired
        .trust_together([&key(2), &key(3), &key(4)], target)
        .unwrap();
    properties::assert_same(&voted, &voted.directory.verify(&pin, voted.tip()).unwrap());
    for seed in [2, 6, 12] {
        let reused = request_with(pin, revision, 7, 27, 47, recipient(seed)).unwrap();
        assert_eq!(
            paired.pair_device(&key(2), revision, reused).unwrap_err(),
            Error::IdentityConflict
        );
    }
}

#[test]
fn exact_pairing_precedes_invitation_and_is_indispensable_even_with_other_paths() {
    let (pin, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let author = live(&base, 2);
    let paired = pair(&base, 2, 3);
    let grant = live(&paired, 3);
    let control = *paired.relay_order().last().unwrap();
    assert_eq!(
        paired.change(&control).unwrap().parents,
        [author.membership]
    );
    let invited = paired.invite(&key(43), account(4)).unwrap();
    let invitation = live(&invited, 4).membership;
    assert_eq!(invited.change(&invitation).unwrap().parents, [control]);
    let child = invited.control(&invitation).unwrap();
    let pair = invited.control(&control).unwrap();
    let parent = invited.control(&author.membership).unwrap();
    assert_eq!(base.append(&child).unwrap_err(), Error::MissingParent);
    assert_eq!(founder.append(&pair).unwrap_err(), Error::MissingParent);
    let replay = founder
        .append_all([child.as_slice(), &pair, &pair, &parent])
        .unwrap();
    properties::assert_same(&invited, &replay);
    assert_eq!(
        replay.relay_order(),
        [author.membership, control, invitation]
    );
    assert_eq!(
        replay
            .history_view(&[author.membership])
            .unwrap()
            .active(&endpoint(3)),
        None
    );
    assert_eq!(live(&replay.history_view(&[control]).unwrap(), 3), grant);
    assert!(receive_invitation(&paired, &grant, 43, account(5)).is_err());
    let other = founder
        .invite(&key(41), account(5))
        .unwrap()
        .invite(&key(45), account(2))
        .unwrap();
    let union = converge(&paired, &other);
    let alternate = PostGrant {
        membership: live(&other, 2).membership,
        ..grant.clone()
    };
    assert_ne!(grant.membership, alternate.membership);
    assert_eq!(live(&union, 3), grant);
    let retry = union
        .pair_device(&key(2), author.account, request(pin, author.account, 3))
        .unwrap();
    properties::assert_same(&union, &retry);
    assert!(!union.permits_general(&alternate));
    assert!(!union.permits(&alternate, 1));
    assert!(!union.historical_grants().contains(&alternate));
    assert!(
        union
            .remove(&key(1), grant.account, &[head(&alternate, 3, 1)])
            .is_err()
    );
    let other = other
        .pair_device(&key(2), author.account, request(pin, author.account, 3))
        .unwrap();
    let both = converge(&paired, &other);
    assert!(both.permits_general(&grant) && both.permits_general(&alternate));
    assert_eq!(both.historical_endpoints(&author.account).len(), 2);

    // Both admissions were already visible at removal. The same device's
    // other pairing was not, so it cannot supply a predecessor on this run.
    let removed = union
        .remove(&key(1), grant.account, &[head(&grant, 3, 2)])
        .unwrap();
    let witnessed = converge(&removed, &other);
    assert!(witnessed.permits(&grant, 1));
    assert!(!witnessed.permits(&alternate, 1));
}

#[test]
fn independent_pairs_are_additive_but_a_different_admission_cannot_authorize_one() {
    let (pin, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let left = pair(&base, 2, 3);
    let right = pair(&base, 2, 4);
    let merged = converge(&left, &right);
    for (seed, branch) in [(2, &base), (3, &left), (4, &right)] {
        let grant = live(branch, seed);
        assert_eq!(live(&merged, seed), grant);
        assert!(merged.permits(&grant, 1));
        assert!(merged.permits_general(&grant));
    }
    let target = live(&base, 2);
    let mut change = left
        .change(left.relay_order().last().unwrap())
        .unwrap()
        .clone();
    change.parents = vec![pin.genesis];
    let statement = Statement::control(
        NET,
        &change.parents,
        &change.issuers,
        &base.members[&target.account],
        &change.action,
    )
    .unwrap();
    change.wire = statement.sign(&[&key(2)]).unwrap();
    change.id = statement.verify(&change.wire, &[public(&key(2))]).unwrap();
    let mut forged = base.directory.clone();
    forged.changes.push(change);
    assert_eq!(
        forged.verify(&pin, pin.genesis).unwrap_err(),
        Error::Unauthorized
    );
}

#[test]
fn parked_admission_does_not_delegate_to_a_pair_on_an_independent_path() {
    let (_, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let branch = base.invite(&key(42), account(3)).unwrap();
    let paired = pair(&branch, 3, 4).invite(&key(44), account(5)).unwrap();
    let other = base
        .remove(&key(1), live(&base, 2).account, &[])
        .unwrap()
        .invite(&key(41), account(3))
        .unwrap();
    let merged = converge(&paired, &other);
    assert_eq!(live(&merged, 3), live(&other, 3));
    let grant = live(&paired, 4);
    assert_eq!(merged.historical_account(&endpoint(4)), Some(grant.account));
    assert_eq!(merged.active(&endpoint(4)), None);
    assert_eq!(merged.active(&endpoint(5)), None);
    assert!(!merged.permits_general(&grant));
    assert!(!merged.permits(&grant, 1));
    assert_eq!(
        merged
            .pair_device(
                &key(3),
                grant.account,
                request(merged.pin(), grant.account, 4)
            )
            .unwrap_err(),
        Error::Unauthorized
    );
    assert!(merged.invite(&key(44), account(6)).is_err());
}

#[test]
fn reused_keys_or_incarnations_fail_locally_and_concurrent_conflicts_converge() {
    let (pin, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let revision = live(&base, 2).account;
    for (route, signer, recipient) in [
        (23, 23, recipient(3)),
        (23, 43, public(&key(43))),
        (23, 43, [0; 32]),
    ] {
        assert!(request_with(pin, revision, 3, route, signer, recipient).is_err());
    }
    for (incarnation, route, signer) in [
        (3, 2, 43),
        (3, 23, 22),
        (3, 42, 43),
        (3, 1, 43),
        (2, 23, 43),
    ] {
        let proof = request_with(pin, revision, incarnation, route, signer, recipient(3)).unwrap();
        assert_eq!(
            base.pair_device(&key(2), revision, proof).unwrap_err(),
            Error::IdentityConflict
        );
    }
    let left = pair(&base, 2, 3).invite(&key(43), account(6)).unwrap();
    for (incarnation, route, signer, recipient_seed) in [
        (4, 24, 43, 4),
        (4, 23, 44, 4),
        (4, 43, 44, 4),
        (4, 24, 44, 3),
        (3, 24, 44, 4),
    ] {
        let proof = request_with(
            pin,
            revision,
            incarnation,
            route,
            signer,
            recipient(recipient_seed),
        )
        .unwrap();
        assert_eq!(
            left.pair_device(&key(2), revision, proof.clone())
                .unwrap_err(),
            Error::IdentityConflict
        );
        let right = base.pair_device(&key(2), revision, proof).unwrap();
        let union = converge(&left, &right);
        assert_eq!(live(&union, 2), live(&base, 2));
        assert_eq!(live(&union, 6), live(&left, 6));
        for grant in [live(&left, 3), right.active(&public(&key(route))).unwrap()] {
            assert_eq!(union.active(&union.endpoint(&grant.device).unwrap()), None);
            assert!(!union.permits_general(&grant));
            assert!(!union.permits(&grant, 1));
            assert!(union.retains(&grant, 1));
            assert!(union.historical_grants().contains(&grant));
            assert!(!union.grants().contains(&grant));
        }
        assert!(union.invite(&key(43), account(7)).is_err());
    }
    let rival = founder.invite(&key(41), devices(2, &[7])).unwrap();
    let disputed = converge(&left, &rival);
    assert!(
        disputed
            .pair_device(&key(2), revision, request(pin, revision, 8))
            .is_err()
    );
    assert_eq!(disputed.active(&endpoint(3)), None);
    assert!(!disputed.permits_general(&live(&left, 3)));
    assert!(disputed.invite(&key(43), account(8)).is_err());
}

#[test]
fn trust_and_invite_use_only_key_claims_in_their_signed_past() {
    let (pin, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let revision = live(&base, 2).account;
    let before = base.invite(&key(42), account(3)).unwrap();
    let trusted = before.trust(&key(1), live(&before, 3).account).unwrap();
    // The other replica signs a pairing that reuses the trustee's root.
    let proof = request_with(pin, revision, 4, 24, 3, recipient(4)).unwrap();
    let paired = base.pair_device(&key(2), revision, proof).unwrap();
    let both = converge(&trusted, &paired);
    let trustee = live(&before, 3).account;
    assert_eq!(
        both.members[&trustee].trust,
        trusted.members[&trustee].trust
    );
    assert_eq!(both.active(&endpoint(3)), None);
    assert_eq!(both.active(&endpoint(4)), None);
    assert_eq!(live(&both, 2), live(&base, 2));
    let withdrawn = both.withdraw_trust(&key(1), trustee).unwrap();
    assert!(withdrawn.trust(&key(1), trustee).is_err());
    properties::assert_same(
        &withdrawn,
        &withdrawn.directory.verify(&pin, withdrawn.tip()).unwrap(),
    );
}

pub(super) fn message(chat: &str, id: &str) -> Envelope {
    Envelope {
        chat: chat.into(),
        id: id.into(),
        text: "paired post".into(),
        ts: Some(0),
        reply: None,
        extensions: Default::default(),
    }
}

#[test]
fn both_conversations_require_pairing_and_only_witnessed_runs_survive_removal() {
    let (pin, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let paired = pair(&base, 2, 3);
    let grant = live(&paired, 3);
    let authorization = *paired.relay_order().last().unwrap();
    let mut safe = Channel::from_roster(&paired).unwrap();
    let mut general = General::open(&paired).unwrap();
    let safe_post = safe
        .compose(&grant, &key(43), &message(SAFE_CHAT, "safe"))
        .unwrap();
    let general_post = general
        .compose(&paired, &grant, &key(43), &message(GENERAL_CHAT, "general"))
        .unwrap();
    assert!(
        Channel::from_roster(&base)
            .unwrap()
            .stage_roster(&base, &safe_post, 0, false)
            .unwrap()
            .is_none()
    );
    assert!(
        General::open(&base)
            .unwrap()
            .stage(&base, &general_post, 0)
            .is_err()
    );
    safe.stage_roster(&paired, &safe_post, 0, false)
        .unwrap()
        .unwrap()
        .install();
    general.stage(&paired, &general_post, 0).unwrap().install();
    let later = safe
        .compose(&grant, &key(43), &message(SAFE_CHAT, "later"))
        .unwrap();
    let later_general = general
        .compose(
            &paired,
            &grant,
            &key(43),
            &message(GENERAL_CHAT, "also later"),
        )
        .unwrap();
    let (heads, skipped) = paired
        .removal_heads(grant.account, &[&safe, general.history()], None)
        .unwrap();
    assert_eq!(heads.len(), 2);
    assert!(skipped.is_empty());
    let invited = paired.invite(&key(43), account(4)).unwrap();
    let removed = invited.remove(&key(1), grant.account, &heads).unwrap();
    let notice = removed.removal_notice(&endpoint(3)).unwrap();
    assert!(notice.contains(&authorization));
    let proofs: Vec<_> = notice
        .iter()
        .rev()
        .map(|id| removed.control(id).unwrap())
        .collect();
    let replay = founder
        .append_all(proofs.iter().map(Vec::as_slice))
        .unwrap();
    properties::assert_same(&removed, &replay);
    assert_eq!(replay.active(&endpoint(2)), None);
    assert_eq!(replay.active(&endpoint(3)), None);
    assert_eq!(replay.historical_account(&endpoint(3)), Some(grant.account));
    assert_eq!(replay.endpoint(&grant.device), Some(endpoint(3)));
    assert_eq!(replay.recipient_key(&grant.device), Some(recipient(3)));
    assert_eq!(live(&replay, 4), live(&invited, 4));
    assert!(
        replay
            .pair_device(&key(2), grant.account, request(pin, grant.account, 5))
            .is_err()
    );
    assert!(replay.invite(&key(43), account(5)).is_err());
    assert!(!replay.permits_general(&grant));
    let mut reader = Channel::from_roster(&replay).unwrap();
    reader
        .stage_roster(&replay, &safe_post, 1, false)
        .unwrap()
        .unwrap()
        .install();
    assert!(reader.stage_roster(&replay, &later, 1, false).is_err());
    let mut room = General::open(&replay).unwrap();
    room.stage(&replay, &general_post, 1).unwrap().install();
    assert!(room.stage(&replay, &later_general, 1).is_err());
    let concurrent = base.remove(&key(1), grant.account, &[]).unwrap();
    let cut = converge(&concurrent, &invited);
    assert_eq!(cut.active(&endpoint(3)), None);
    assert_eq!(cut.active(&endpoint(4)), None);
    assert!(!cut.retains(&grant, 1));
}

#[test]
fn a_removal_cannot_borrow_a_concurrent_pairing_even_if_it_knows_the_admission() {
    let (pin, mut base) = genesis();
    base = base.invite(&key(41), account(2)).unwrap();
    let trustees = [4, 5, 6].map(|seed| {
        base = base.invite(&key(41), account(seed)).unwrap();
        let id = live(&base, seed).account;
        base = base.trust(&key(1), id).unwrap();
        id
    });
    let revision = live(&base, 2).account;
    let proposal = base.propose(trustees, Decision::Remove(revision)).unwrap();
    let paired = pair(&base, 2, 3);
    let grant = live(&paired, 3);
    let mut channel = Channel::from_roster(&paired).unwrap();
    let wire = channel
        .compose(&grant, &key(43), &message(SAFE_CHAT, "outside"))
        .unwrap();
    channel
        .stage_roster(&paired, &wire, 0, false)
        .unwrap()
        .unwrap()
        .install();
    let heads = paired.heads(revision, &channel).unwrap();
    assert_eq!(heads.len(), 1);
    assert!(
        paired
            .proposal_heads(&proposal, &channel)
            .unwrap()
            .is_empty()
    );
    let approved = paired.review(&proposal).unwrap();
    assert!(
        paired
            .contribute(&key(4), &proposal, approved, heads.clone())
            .is_err()
    );
    let action = Action::Remove {
        account: revision,
        heads: vec![heads],
        names: vec![],
    };
    let issuers = vec![live(&base, 1).account];
    let parents = base.history_frontier();
    let statement =
        Statement::control(NET, &parents, &issuers, &base.members[&revision], &action).unwrap();
    let wire = statement.sign(&[&key(1)]).unwrap();
    let id = statement.verify(&wire, &[pin.initial_key]).unwrap();
    let mut forged = paired.directory.clone();
    forged.changes.push(Change {
        id,
        issuers,
        parents,
        action,
        wire,
    });
    assert!(forged.verify(&pin, pin.genesis).is_err());
}
