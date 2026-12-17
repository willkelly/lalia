use super::*;

mod reset;

#[test]
fn enrollment_binds_the_service_to_one_signup_before_the_code_is_pinned() {
    use data_encoding::HEXLOWER;
    use ed25519_dalek::{Signature, Signer};
    let account = certified(2);
    let revision = account.verify(NET).unwrap();
    let root = public(&key(2));
    let service = public(&key(86));
    let link = [97; 32];
    let nonce = [88; 32];
    let request = account
        .enrollment_request(NET, &key(2), service, nonce, link)
        .unwrap();
    let signed = [
        b"lalia/recovery/enroll\0".as_slice(),
        &NET,
        &root,
        &revision,
        &service,
        &nonce,
        &link,
    ]
    .concat();
    let raw = HEXLOWER
        .decode(request["signature"].as_str().unwrap().as_bytes())
        .unwrap();
    signed::verify_signature(&root, &signed, &Signature::from_slice(&raw).unwrap()).unwrap();
    assert!(
        account
            .enrollment_request(NET, &key(3), service, nonce, link)
            .is_err()
    );
    for reserved in [
        root,
        endpoint(2),
        public(&key(42)),
        recipient(2),
        recipient(12),
    ] {
        assert!(
            account
                .enrollment_request(NET, &key(2), reserved, nonce, link)
                .is_err()
        );
    }
    let mut receipt = request;
    receipt.as_object_mut().unwrap().remove("nonce");
    let message = [
        b"lalia/recovery/enrolled\0".as_slice(),
        &NET,
        &root,
        &revision,
        &service,
        &link,
    ]
    .concat();
    receipt["link"] = HEXLOWER.encode(&link).into();
    receipt["signature"] = HEXLOWER.encode(&key(86).sign(&message).to_bytes()).into();
    let accept = |pin, response: &serde_json::Value| {
        account
            .clone()
            .with_enrollment(NET, &key(2), pin, link, response)
    };
    assert!(accept(public(&key(87)), &receipt).is_err());
    for field in [
        "network",
        "root",
        "revision",
        "service",
        "link",
        "signature",
        "extra",
    ] {
        let mut changed = receipt.clone();
        changed[field] = HEXLOWER.encode(&[17; 32]).into();
        assert!(accept(service, &changed).is_err(), "{field}");
    }
    let mut substituted = receipt.clone();
    substituted["signature"] = HEXLOWER.encode(&key(2).sign(&message).to_bytes()).into();
    assert!(accept(service, &substituted).is_err());
    let linked = accept(service, &receipt).unwrap();
    assert!(
        linked
            .enrollment_request(NET, &key(2), service, nonce, link)
            .is_err()
    );
    let scope = linked.recovery_context(NET).unwrap();
    assert_ne!(scope.1, revision);
    let anchor = |signer| {
        linked
            .clone()
            .pin_recovery(NET, &key(2), &key(signer), recipient(70), [70; 80])
    };
    assert!(anchor(86).is_err());
    let pinned = anchor(70).unwrap();
    assert!(
        pinned
            .enrollment_request(NET, &key(2), service, nonce, link)
            .is_err()
    );
    let (_, founder) = genesis();
    let roster = founder.invite(&key(41), pinned).unwrap();
    let id = live(&roster, 2).account;
    let expected = Some(Enrollment {
        service,
        link,
        revision,
    });
    assert_eq!(roster.recovery_context(&id), Some(scope));
    assert_eq!(roster.recovery_enrollment(&id), expected);
    assert!(roster.rotate_root(id, &key(2), &key(86)).is_err());
    let rotated = pair(&roster, 2, 3)
        .rotate_root(id, &key(2), &key(87))
        .unwrap();
    let reopened = rotated
        .directory()
        .verify(&rotated.pin(), rotated.tip())
        .unwrap();
    assert_eq!(reopened.recovery_enrollment(&id), expected);
    assert_eq!(
        reopened.recovery_enrollment(&live(&roster, 1).account),
        None
    );
}

#[test]
fn a_protected_network_refuses_even_a_signed_invitation_without_an_anchor() {
    let founder = certified(1)
        .pin_recovery(NET, &key(1), &key(70), recipient(70), [70; 80])
        .unwrap();
    let (pin, directory) = Directory::genesis(NET, SAFE, &key(1), founder).unwrap();
    let roster = directory.verify(&pin, pin.genesis).unwrap();
    let unprotected = account(2);
    assert_eq!(unprotected.verify_signup(NET), Err(Error::Unauthorized));
    assert_eq!(
        roster.invite(&key(41), unprotected.clone()).unwrap_err(),
        Error::Unauthorized
    );
    assert_eq!(
        receive_invitation(&roster, &live(&roster, 1), 41, unprotected).unwrap_err(),
        Error::Unauthorized
    );
}

#[test]
fn initial_authority_cannot_be_replaced_by_replaying_the_root() {
    let account = certified(2);
    let context = account.recovery_context(NET).unwrap();
    assert_eq!(context.1, account.verify(NET).unwrap());
    let anchor = |signer| {
        account
            .clone()
            .pin_recovery(NET, &key(2), &key(signer), recipient(70), [70; 80])
    };
    let pinned = anchor(70).unwrap();
    assert!(anchor(42).is_err());
    assert!(
        pinned
            .clone()
            .pin_recovery(NET, &key(2), &key(71), recipient(71), [71; 80])
            .is_err()
    );
    let (_, founder) = genesis();
    let admitted = founder.invite(&key(41), pinned).unwrap();
    let base = pair(&admitted, 2, 3);
    let id = live(&base, 2).account;
    assert_ne!(id, context.1);
    assert_ne!(id, anchor(71).unwrap().verify(NET).unwrap());
    assert_eq!(base.recovery_context(&id), Some(context));
    assert!(
        base.enroll_recovery(
            &key(2),
            id,
            &key(71),
            recipient(71),
            BTreeMap::from([(recipient(12), [71; 80])])
        )
        .is_err()
    );
    assert!(
        base.revoke_device(
            &key(2),
            id,
            live(&base, 3).device,
            recipient(13),
            wraps(&base, &[2]),
            &[]
        )
        .is_err()
    );
    let stolen = request_with(base.pin(), id, 4, 24, 44, recipient(70)).unwrap();
    assert!(base.pair_device(&key(2), id, stolen).is_err());
    // Re-signing a new enrollment over a pre-pairing frontier must also
    // fail on receipt, even though the new code signs its own payload.
    let rival = Recovery {
        signing: public(&key(71)),
        recipient: recipient(71),
        wraps: BTreeMap::from([(recipient(12), [71; 80])]),
    };
    let parents = admitted.history_frontier();
    let payload = rival
        .payload(admitted.pin().genesis, id, &parents, &key(71))
        .unwrap();
    let action = Action::Account {
        effect: "add".into(),
        critical: true,
        feature: "recovery".into(),
        payload,
    };
    let statement = Statement::control(NET, &parents, &[id], &base.members[&id], &action).unwrap();
    let wire = statement.sign(&[&key(2)]).unwrap();
    let change = Change {
        id: statement.verify(&wire, &[public(&key(2))]).unwrap(),
        issuers: vec![id],
        parents,
        action,
        wire,
    };
    assert_eq!(
        base.append(&serde_json::to_vec(&Proof::Change(change)).unwrap())
            .unwrap_err(),
        Error::IdentityConflict
    );
    let rotated = retire(&base, 3, 13, &[2]);
    let mut directory = rotated.directory.clone();
    directory.changes.reverse();
    let reopened = directory.verify(&rotated.pin(), rotated.tip()).unwrap();
    assert_eq!(reopened.recovery_context(&id), Some(context));
    let recovery = reopened.recovery(&id).unwrap();
    assert_eq!(recovery.signing, public(&key(70)));
    assert_eq!(
        recovery.wraps,
        BTreeMap::from([(recipient(12), [70; 80]), (recipient(13), [13; 80])])
    );
}

fn enroll(roster: &Roster, seed: u8) -> Roster {
    let id = live(roster, 2).account;
    let slots = roster
        .history_generations(&id)
        .into_iter()
        .map(|p| (p, [seed; 80]))
        .collect();
    roster
        .enroll_recovery(&key(2), id, &key(seed), recipient(seed), slots)
        .unwrap()
}

fn retire(base: &Roster, victim: u8, generation: u8, survivors: &[u8]) -> Roster {
    let revoked = live(base, victim);
    let change = HistoryRekey {
        parent: base.tip(),
        device: revoked.device,
        public: recipient(generation),
        wraps: wraps(base, survivors),
    };
    base.revoke_with_recovery(&key(2), revoked.account, change, &[], [generation; 80])
        .unwrap()
}

#[test]
fn root_transfer_preserves_recovery_and_does_not_reopen_a_concurrent_cut() {
    let base = enroll(&paired(), 70);
    let id = live(&base, 2).account;
    assert!(base.rotate_root(id, &key(2), &key(70)).is_err());
    let transfer = base.rotate_root(id, &key(2), &key(71)).unwrap();
    let retired = retire(&base, 3, 13, &[2, 4]);
    let union = converge(&transfer, &retired);
    assert_eq!(union.recovery(&id), retired.recovery(&id));
    assert_eq!(union.account_root(&id), Some(public(&key(71))));
    assert_eq!(union.history_key(&id), Some(recipient(13)));
    assert!(union.active(&endpoint(3)).is_none());
    let change = HistoryRekey {
        parent: union.tip(),
        device: live(&union, 4).device,
        public: recipient(14),
        wraps: wraps(&union, &[2]),
    };
    assert!(
        union
            .revoke_with_recovery(&key(2), id, change.clone(), &[], [14; 80])
            .is_err()
    );
    let next = union
        .revoke_with_recovery(&key(71), id, change, &[], [14; 80])
        .unwrap();
    assert_eq!(next.recovery(&id).unwrap().wraps.len(), 3);
    assert_eq!(next.history_key(&id), Some(recipient(14)));
    assert_eq!(next.recovery_context(&id), base.recovery_context(&id));
}

#[test]
fn covers_prior_and_subsequent_rotations_but_not_another_revision() {
    let base = paired();
    let first = revoke(&base, 3, 13, &[2, 4], &[]);
    let account = live(&first, 2).account;
    let enrolled = enroll(&first, 70);
    let latest = retire(&enrolled, 4, 14, &[2]);
    assert!(latest.active(&endpoint(4)).is_none());
    assert_eq!(latest.history_key(&account), Some(recipient(14)));
    let expected = Recovery {
        signing: public(&key(70)),
        recipient: recipient(70),
        wraps: BTreeMap::from([
            (recipient(12), [70; 80]),
            (recipient(13), [70; 80]),
            (recipient(14), [14; 80]),
        ]),
    };
    let mut directory = latest.directory.clone();
    directory.changes.reverse();
    let reopened = directory.verify(&latest.pin(), latest.tip()).unwrap();
    for roster in [&latest, &reopened] {
        assert_eq!(roster.recovery(&account), Some(&expected));
        assert!(roster.recovery(&live(roster, 1).account).is_none());
        assert!(!roster.account_requires_update(&account));
        assert_eq!(live(roster, 2), live(&base, 2));
        let old = roster.history_view(&first.history_frontier()).unwrap();
        assert!(old.recovery(&account).is_none());
        let view = roster.history_view(&enrolled.history_frontier()).unwrap();
        assert_eq!(view.recovery(&account).unwrap().wraps.len(), 2);
    }
    // A root that saw the enrollment cannot sign a naked generation.
    assert!(
        enrolled
            .revoke_device(
                &key(2),
                account,
                live(&enrolled, 4).device,
                recipient(14),
                wraps(&enrolled, &[2]),
                &[]
            )
            .is_err()
    );
}

#[test]
fn enrollment_needs_both_authorities_fresh_keys_and_exact_wraps() {
    let base = paired();
    let account = live(&base, 2).account;
    let good = BTreeMap::from([(recipient(12), [70; 80])]);
    let enroll_as = |root, signer, recipient, wraps| {
        base.enroll_recovery(&key(root), account, &key(signer), recipient, wraps)
    };
    for (root, signer, key) in [
        (1, 70, recipient(70)),
        (42, 70, recipient(70)),
        (2, 2, recipient(70)),
        (2, 43, recipient(70)),
        (2, 70, recipient(3)),
        (2, 70, recipient(12)),
        (2, 70, [0; 32]),
    ] {
        assert!(enroll_as(root, signer, key, good.clone()).is_err());
    }
    for wraps in [BTreeMap::new(), BTreeMap::from([(recipient(11), [1; 80])])] {
        assert!(enroll_as(2, 70, recipient(70), wraps).is_err());
    }
    let enrolled = enroll(&base, 70);
    assert!(
        enrolled
            .enroll_recovery(&key(2), account, &key(71), recipient(71), good)
            .is_err()
    );
    let id = *enrolled.relay_order().last().unwrap();
    let mut change = enrolled.change(&id).unwrap().clone();
    let Action::Account { payload, .. } = &mut change.action else {
        panic!()
    };
    *payload.last_mut().unwrap() ^= 1;
    // Even a new valid root signature cannot repair the code signature.
    let statement = Statement::control(
        NET,
        &change.parents,
        &change.issuers,
        &base.members[&account],
        &change.action,
    )
    .unwrap();
    change.wire = statement.sign(&[&key(2)]).unwrap();
    change.id = statement.verify(&change.wire, &[public(&key(2))]).unwrap();
    assert!(
        base.append(&serde_json::to_vec(&Proof::Change(change)).unwrap())
            .is_err()
    );
}

#[test]
fn simultaneous_enrollments_and_uncovered_rotations_do_not_choose_by_arrival() {
    let base = paired();
    let id = live(&base, 2).account;
    let enrolled = enroll(&base, 70);
    let sibling = enroll(&base, 71);
    let conflict = converge(&enrolled, &sibling);
    assert!(conflict.recovery(&id).is_none());
    assert!(conflict.active(&endpoint(2)).is_none());
    assert!(conflict.history_key(&id).is_none());
    let uncovered = revoke(&base, 3, 13, &[2, 4], &[]);
    let conflict = converge(&enrolled, &uncovered);
    assert!(conflict.history_key(&id).is_none());
    assert!(conflict.active(&endpoint(2)).is_none());
    let a = retire(&enrolled, 3, 13, &[2, 4]);
    let b = retire(&enrolled, 4, 14, &[2, 3]);
    for merged in [
        a.merge(b.directory()).unwrap(),
        b.merge(a.directory()).unwrap(),
    ] {
        assert!(merged.history_key(&id).is_none());
        let recovery = merged.recovery(&id).unwrap();
        assert_eq!(recovery.wraps.len(), 3);
        assert_eq!(recovery.wraps[&recipient(13)], [13; 80]);
        assert_eq!(recovery.wraps[&recipient(14)], [14; 80]);
    }
}
