use super::*;
use crate::roster::replacement::fixture::*;

fn proof(roster: &Roster, frontier: &[Id]) -> DirectoryProof {
    serde_json::from_value(json!({
        "pin": roster.pin(), "directory": roster.directory(), "frontier": frontier,
    }))
    .unwrap()
}

// Generate only synthetic public data for the bounded Worker load test.
// Each guest joins independently, then adds four devices. This exercises
// a wide frontier, not just a chain of cheap single-signature controls.
#[test]
#[ignore = "writes the opt-in LALIA_RECOVERY_LOAD fixture for workerd"]
fn recovery_load_fixture() {
    use curve25519_dalek::constants::X25519_BASEPOINT;
    let (base, request, enrollment) = enrolled();
    let mut directory = base.directory.clone();
    for guest in 0..400u32 {
        let seed = |role: u8| -> Id {
            Sha256::new()
                .chain_update(guest.to_be_bytes())
                .chain_update([role])
                .finalize()
                .into()
        };
        let signing = |role| SigningKey::from_bytes(&seed(role));
        let recipient = |role| X25519_BASEPOINT.mul_clamped(seed(role)).to_bytes();
        let root = signing(0);
        let account = Account::certify_recipients(
            base.network(),
            &root,
            &[Device {
                incarnation: seed(1),
                endpoint: &signing(2),
                signing_key: &signing(3),
            }],
            Some("Example member"),
            &[recipient(4)],
            recipient(5),
        )
        .unwrap()
        .pin_recovery(base.network(), &root, &signing(6), recipient(7), [8; 80])
        .unwrap();
        let revision = account.verify_signup(base.network()).unwrap();
        let mut member = base.invite(&key(41), account).unwrap();
        for role in [10, 20, 30, 40] {
            let device = DeviceRequest::new(
                base.pin(),
                revision,
                &Device {
                    incarnation: seed(role),
                    endpoint: &signing(role + 1),
                    signing_key: &signing(role + 2),
                },
                recipient(role + 3),
            )
            .unwrap();
            member = member.pair_device(&root, revision, device).unwrap();
        }
        directory.changes.extend(member.directory.changes);
    }
    let pin = base.pin();
    let verified = directory.verify(&pin, pin.genesis).unwrap();
    // Withhold a leaf for a subsequent single-device upload.
    let leaf = directory
        .changes
        .iter()
        .rfind(|c| matches!(c.action, Action::Device { .. }))
        .unwrap();
    let mut before = verified
        .controls()
        .iter()
        .copied()
        .filter(|id| *id != leaf.id)
        .collect::<Vec<_>>();
    before.sort_unstable();
    let base_tip = records::set_root("network", &before).unwrap();
    let output =
        std::fs::File::create_new(std::env::var_os("LALIA_RECOVERY_LOAD").unwrap()).unwrap();
    serde_json::to_writer(
        output,
        &json!({
            "service":hex(enrollment.service), "network":hex(pin.genesis),
            "account":hex(request.account), "tip":hex(verified.tip()),
            "baseTip":hex(base_tip),
            "proof":{"pin":pin, "directory":directory},
        }),
    )
    .unwrap();
}

fn invited() -> (Roster, Request, Enrollment) {
    let (registered, request, enrollment) = enrolled();
    let network = registered.network();
    let founder = Account::certify(
        network,
        &key(3),
        &[Device {
            incarnation: [3; 32],
            endpoint: &key(23),
            signing_key: &key(43),
        }],
    )
    .unwrap();
    let (pin, directory) = Directory::genesis(network, [93; 32], &key(3), founder).unwrap();
    let member = directory
        .verify(&pin, pin.genesis)
        .unwrap()
        .invite(&key(43), registered.directory.initial)
        .unwrap();
    (member, request, enrollment)
}

#[test]
fn invited_signup_can_reserve_work_but_never_certifies_a_view() {
    let (member, request, enrollment) = invited();
    let grant = member.active(&public(&key(21))).unwrap();
    let query = json!({
        "kind":"bootstrap", "network":hex(member.pin.genesis), "account":hex(request.account),
        "membership":hex(grant.membership),
    });
    let mut proof = proof(&member, &[]);
    let facts = proof.certify(&enrollment.service, &[], &query).unwrap();
    assert_eq!(
        facts["bootstrap"],
        json!({
            "account":hex(grant.account), "network":hex(member.pin.genesis)
        })
    );
    assert!(facts.get("uploaders").is_none());
    assert!(facts.get("current_tip").is_none());
    assert!(facts.get("certified").is_none());
    assert!(
        proof
            .certify(&enrollment.service, &member.history_frontier(), &query)
            .is_err()
    );
    assert!(proof.certify(&public(&key(87)), &[], &query).is_err());
    for field in ["account", "membership", "network"] {
        let mut wrong = query.clone();
        wrong[field] = hex(member.pin.genesis).into();
        if field == "network" {
            wrong[field] = hex(grant.membership).into();
        }
        assert!(proof.certify(&enrollment.service, &[], &wrong).is_err());
    }
    proof.directory.genesis[0] ^= 1;
    assert!(proof.certify(&enrollment.service, &[], &query).is_err());
}

#[test]
fn a_former_member_cannot_retrieve_the_current_directory() {
    let (member, request, enrollment) = invited();
    let query = json!({
        "kind":"catch_up", "network":hex(member.pin.genesis), "account":hex(request.account),
    });
    let check = |view: &Roster| {
        proof(view, &[])
            .certify(&enrollment.service, &member.history_frontier(), &query)
            .unwrap()
    };
    assert_eq!(check(&member)["certified"]["read_directory"], true);
    let removed = member.remove(&key(3), request.account, &[]).unwrap();
    let denied = check(&removed);
    assert_eq!(denied["certified"], Value::Null);
    assert_eq!(denied["uploaders"], Value::Null);
    assert_eq!(denied["frontier"], json!(removed.history_frontier()));
}

#[test]
fn disputed_devices_and_ambiguous_roots_cannot_reserve_verification() {
    let (base, request, enrollment) = enrolled();
    let account = request.account;
    let pair = |id| {
        let device = DeviceRequest::new(
            base.pin(),
            account,
            &Device {
                incarnation: [id; 32],
                endpoint: &key(id),
                signing_key: &key(49),
            },
            recipient(id),
        )
        .unwrap();
        base.pair_device(&key(1), account, device).unwrap()
    };
    let index = |roster: &Roster| {
        let query = json!({
            "kind":"observe", "network":hex(request.network), "account":hex(account),
        });
        let mut view = proof(roster, &[])
            .certify(&enrollment.service, &[], &query)
            .unwrap();
        view["uploaders"].take()
    };
    let left = pair(22);
    let right = pair(23);
    for (branch, endpoint) in [(&left, 22), (&right, 23)] {
        let device = branch.active(&public(&key(endpoint))).unwrap().device;
        assert_eq!(index(branch)["devices"][hex(device)], hex(public(&key(49))));
    }
    let disputed = left.merge(right.directory()).unwrap();
    assert_eq!(index(&disputed), index(&base));
    let rotate = |id| base.rotate_root(account, &key(1), &key(id)).unwrap();
    let fork = rotate(2).merge(rotate(3).directory()).unwrap();
    assert_eq!(
        index(&fork),
        json!({"authority":hex(request.authority), "devices":{}})
    );
}

#[test]
fn enrolled_original_cannot_drop_the_root_or_change_certified_fields() {
    let (roster, request, enrollment) = enrolled();
    let frontier = roster.history_frontier();
    let proof = proof(&roster, &frontier);
    let begin = json!({"kind": "begin", "request": request.public_fields()});
    let view = proof.certify(&enrollment.service, &[], &begin).unwrap();
    let grant = roster.active(&public(&key(21))).unwrap();
    assert_eq!(
        view["certified"],
        json!({
            "network": hex(roster.pin().genesis), "account": hex(grant.account),
            "authority": hex(public(&key(70))), "tip": hex(roster.tip()),
            "device": hex(grant.device), "signer": hex(public(&key(41))),
            "root": hex(public(&key(1))),
        })
    );
    assert_eq!(
        proof.certify(&public(&key(87)), &[], &begin),
        Err(Error::Unauthorized)
    );

    // A zero root selects the paired-device delay without a root signature.
    let mut rejected = view;
    rejected["certified"] = Value::Null;
    for field in ["root", "signer", "authority", "tip"] {
        let mut changed = begin.clone();
        changed["request"][field] = hex([0; 32]).into();
        assert_eq!(
            roster.certify_actor(grant.account, &frontier, &changed),
            Err(Error::InvalidProof),
            "{field}"
        );
        assert_eq!(
            proof.certify(&enrollment.service, &[], &changed).unwrap(),
            rejected,
            "{field}"
        );
    }
}

#[test]
fn rejected_finalization_advances_the_saved_view_and_fences_replay() {
    let (original, request, enrollment) = enrolled();
    let account = request.account;
    let frontier = original.history_frontier();
    let finalize = json!({"kind": "finalize", "request": request.public_fields()});
    let prior = proof(&original, &frontier);
    let service = &enrollment.service;
    assert!(prior.certify(service, &[], &finalize).unwrap()["certified"].is_object());

    let rotated = original.rotate_root(account, &key(1), &key(2)).unwrap();
    let view = proof(&rotated, &frontier)
        .certify(service, &frontier, &finalize)
        .unwrap();
    assert_eq!(
        view,
        json!({
            "network": hex(rotated.pin().genesis), "account": hex(account),
            "current_tip": hex(rotated.tip()), "frontier": rotated.history_frontier(),
            "uploaders": {"authority": hex(request.authority), "devices": {
                (hex(request.device)): hex(request.signer)
            }},
            "enrollment": {
                "service": hex(*service), "link": hex(enrollment.link),
                "revision": hex(enrollment.revision),
            },
            "certified": null,
        })
    );
    let saved: Vec<Id> = serde_json::from_value(view["frontier"].clone()).unwrap();
    assert_eq!(prior.certify(service, &saved, &finalize), Err(Error::Stale));

    // The owner can recover the signed request and cancel it even though
    // the initiating root can no longer approve it.
    let receipt = json!({"kind":"receipt", "request": request.public_fields()});
    let check = |at: &[Id]| {
        proof(&rotated, at)
            .certify(service, &saved, &receipt)
            .unwrap()["certified"]
            .clone()
    };
    assert_eq!(
        check(&frontier),
        prior.certify(service, &[], &finalize).unwrap()["certified"]
    );
    assert!(check(&saved).is_null());

    let current = proof(&rotated, &[]);
    let observe =
        json!({"kind": "observe", "network": hex(request.network), "account": hex(account)});
    assert_eq!(current.certify(service, &frontier, &observe).unwrap(), view);
    let cancel = json!({"kind": "cancel", "by": "old_code", "request": request.public_fields()});
    assert_eq!(
        current.certify(service, &saved, &cancel).unwrap()["certified"],
        json!({
            "network": hex(request.network), "account": hex(account),
            "authority": hex(public(&key(70))),
        })
    );
}

#[test]
fn recover_requires_a_signed_reset_from_the_named_authority() {
    let (roster, request, enrollment) = enrolled();
    let recover = json!({
        "kind": "recover", "network": hex(request.network), "account": hex(request.account),
        "authority": hex(request.authority),
    });
    assert_eq!(
        roster.certify_actor(request.account, &[], &recover),
        Err(Error::Unauthorized)
    );
    let view = proof(&roster, &[])
        .certify(&enrollment.service, &[], &recover)
        .unwrap();
    assert_eq!(view.get("certified"), Some(&Value::Null));
    assert_eq!(view["frontier"], json!(roster.history_frontier()));

    let reset = AccountReset {
        parent: roster.tip(),
        public: recipient(12),
        wraps: BTreeMap::new(),
        past: BTreeMap::new(),
        recovery: Recovery {
            signing: public(&key(71)),
            recipient: recipient(71),
            wraps: BTreeMap::from([(recipient(11), [71; 80]), (recipient(12), [71; 80])]),
        },
        heads: vec![],
    };
    let recovered = roster
        .recover_account(request.account, &key(70), &key(2), &key(71), reset)
        .unwrap();
    let view = proof(&recovered, &[])
        .certify(&enrollment.service, &roster.history_frontier(), &recover)
        .unwrap();
    assert_eq!(view["certified"]["authority"], hex(request.authority));
    assert_eq!(view["certified"]["successor"], hex(public(&key(71))));

    // A receipt can authenticate its historical signer while refusing
    // that exact device as a current reader, in the same verification.
    let mut receipt = json!({
        "kind": "receipt", "request": request.public_fields(),
        "reader": { "kind": "cancel", "by": "signed_in_device", "device": hex(request.device) }
    });
    let at = roster.history_frontier();
    let check = |r: &Roster, body: &Value| {
        proof(r, &at)
            .certify(&enrollment.service, &at, body)
            .unwrap()
    };
    let before = check(&roster, &receipt);
    assert_eq!(before["reader"]["signer"], hex(request.signer));
    let after = check(&recovered, &receipt);
    assert_eq!(after["certified"]["signer"], hex(request.signer));
    assert_eq!(after.get("reader"), Some(&Value::Null));
    receipt["reader"] = json!({"kind":"cancel","by":"old_code"});
    assert_eq!(
        check(&recovered, &receipt)["reader"]["authority"],
        hex(public(&key(71)))
    );
}
