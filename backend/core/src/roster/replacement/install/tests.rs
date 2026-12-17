use super::*;
use crate::roster::replacement::fixture::*;

// Assemble an incoming control independently of the installation command.
// Even a holder of the replacement key can neither invent approvals nor
// reuse them for another backup or view.
fn fields(request: &Request) -> Vec<signed::Value> {
    let wraps = [recipient(11).as_slice(), &[71; 80]].concat();
    replacement_fields(request, 1, 71, wraps)
}

fn replacement_fields(request: &Request, root: u8, code: u8, wraps: Vec<u8>) -> Vec<signed::Value> {
    let start = 100;
    let due = start + 7 * DAY_MS;
    let pending = key(86).sign(&request.notice(b"pending", start, due, start));
    let mut notice = request.notice(b"finalized", start, due, due);
    notice.extend(pending.to_bytes());
    let mut signatures = vec![];
    for phase in [b"begin".as_slice(), b"finalize"] {
        let mut message = [
            b"lalia/recovery/".as_slice(),
            phase,
            b"\0",
            &request.binding(),
        ]
        .concat();
        if phase == b"finalize" {
            message.extend(pending.to_bytes());
        }
        for seed in [41, code, root] {
            signatures.extend(key(seed).sign(&message).to_bytes());
        }
    }
    signatures.extend(pending.to_bytes());
    signatures.extend(key(86).sign(&notice).to_bytes());
    vec![
        Bytes(request.device.to_vec()),
        Bytes(request.replacement.to_vec()),
        Bytes(request.recipient.to_vec()),
        Bytes(wraps),
        Unsigned(1),
        Unsigned(start),
        Unsigned(due),
        Bytes(signatures),
    ]
}

fn receive(
    base: &Roster,
    account: Id,
    fields: Vec<signed::Value>,
    signer: u8,
) -> Result<Roster, Error> {
    let payload = signed::encode(&Array(fields))?;
    receive_control(base, account, "replaceRecovery", payload, signer)
}

fn receive_control(
    base: &Roster,
    account: Id,
    feature: &str,
    payload: Vec<u8>,
    signer: u8,
) -> Result<Roster, Error> {
    let action = Action::Account {
        effect: "replace".into(),
        feature: feature.into(),
        critical: true,
        payload,
    };
    let parents = base.history_frontier();
    let issuers = vec![account];
    let statement = Statement::control(
        base.network(),
        &parents,
        &issuers,
        &base.members[&account],
        &action,
    )?;
    let wire = statement.sign(&[&key(signer)])?;
    let id = statement.verify(&wire, &[public(&key(signer))])?;
    let proof = Proof::Change(Change {
        id,
        issuers,
        parents,
        action,
        wire,
    });
    base.append(&serde_json::to_vec(&proof).unwrap())
}

fn reset(roster: &Roster, request: &Request) -> AccountReset {
    // Keep the initiating device so a retirement cannot explain a freeze.
    AccountReset {
        parent: roster.tip(),
        public: recipient(12),
        wraps: BTreeMap::from([(request.device, [12; 80])]),
        past: BTreeMap::from([((request.device, recipient(11)), [11; 80])]),
        recovery: Recovery {
            signing: public(&key(72)),
            recipient: recipient(72),
            wraps: BTreeMap::from([(recipient(11), [72; 80]), (recipient(12), [72; 80])]),
        },
        heads: vec![],
    }
}

#[test]
fn only_witnessed_logins_survive_replacement_and_the_service_can_add_another() {
    use crate::roster::signin::tests::add;
    let (base, request, _) = enrolled();
    let added = add(&base, 2, 3);
    let replaced = receive(&base, request.account, fields(&request), 71).unwrap();
    let recovered = base
        .recover_account(
            request.account,
            &key(70),
            &key(8),
            &key(72),
            reset(&base, &request),
        )
        .unwrap();
    for branch in [&replaced, &recovered] {
        for merged in [
            branch.merge(added.directory()).unwrap(),
            added.merge(branch.directory()).unwrap(),
        ] {
            assert!(merged.active(&public(&key(22))).is_none());
            assert_eq!(
                merged.active(&public(&key(21))),
                base.active(&public(&key(21)))
            );
        }
    }
    let updated = add(&replaced, 3, 4);
    assert!(updated.active(&public(&key(23))).is_some());
    let next = added
        .replacement_request(
            &public(&key(21)),
            replaced.recovery(&request.account).unwrap(),
            1,
        )
        .unwrap();
    let witnessed = receive(&added, request.account, fields(&next), 71).unwrap();
    assert_eq!(
        witnessed.active(&public(&key(22))),
        added.active(&public(&key(22)))
    );
}

#[test]
fn current_names_keep_their_term_when_only_the_recovery_code_changes() {
    let (base, request, _) = enrolled();
    let id = request.account;
    let names = crate::roster::CurrentNames::default()
        .set(&base, id, &key(1), "First")
        .unwrap();
    let replaced = receive(&base, id, fields(&request), 71).unwrap();
    assert_eq!(names.revalidated(&replaced), names);
    let next = names.set(&replaced, id, &key(1), "Second").unwrap();
    let winner = next.get(&replaced, &id).unwrap();
    assert_eq!((winner.term(), winner.counter()), (id, 2));
}

#[test]
fn finalized_replacement_and_concurrent_old_code_reset_freeze_in_either_order() {
    let (base, request, _) = enrolled();
    let account = request.account;
    let endpoint = public(&key(21));
    let replaced = receive(&base, account, fields(&request), 71).unwrap();
    let plan = reset(&base, &request);
    let recovered = base
        .recover_account(account, &key(70), &key(2), &key(72), plan.clone())
        .unwrap();
    assert_eq!(
        replaced.recovery(&account).unwrap().signing,
        request.replacement
    );
    assert_eq!(recovered.recovery(&account), Some(&plan.recovery));
    let grant = base.active(&endpoint).unwrap();
    let forward = replaced.merge(recovered.directory()).unwrap();
    let reverse = recovered.merge(replaced.directory()).unwrap();
    assert_eq!(forward.tip(), reverse.tip());
    for union in [&forward, &reverse] {
        assert!(union.recovery_conflicts().eq([account]));
        assert!(!union.permits_recovery(&account));
        assert!(union.recovery_devices(&account).is_empty());
        assert_eq!(union.recovery(&account), None);
        assert_eq!(union.account_root(&account), None);
        assert_eq!(union.history_key(&account), None);
        assert_eq!(union.active(&endpoint), None);
        assert_eq!(union.latest_history_reset(&account), None);
        assert_eq!(union.history_reset(&account, &plan.public), Some(&plan));
        for branch in [&replaced, &recovered] {
            let frontier = branch.history_frontier();
            let decision = &frontier[0];
            assert_eq!(union.control(decision), branch.control(decision));
            let snapshot = union.history_view(&frontier).unwrap();
            assert_eq!(snapshot.recovery(&account), branch.recovery(&account));
            assert_eq!(snapshot.active(&endpoint), Some(grant.clone()));
        }
    }
}

#[test]
fn a_reset_that_observes_finalization_requires_the_replacement_code() {
    let (base, request, _) = enrolled();
    let account = request.account;
    let replaced = receive(&base, account, fields(&request), 71).unwrap();
    let plan = reset(&replaced, &request);
    let recover =
        |seed| replaced.recover_account(account, &key(seed), &key(2), &key(72), plan.clone());
    assert_eq!(recover(70).unwrap_err(), Error::Unauthorized);
    let recovered = recover(71).unwrap();
    assert!(recovered.recovery_conflicts().next().is_none());
    assert_eq!(recovered.latest_history_reset(&account), Some(&plan));
    assert_eq!(recovered.recovery(&account), Some(&plan.recovery));

    // Bypass the writer's authority check. All incoming controls cite the
    // finalized frontier and carry a valid acceptance by the new root and code.
    let incoming = |previous, signer| {
        let root = public(&key(2));
        let code = plan.recovery.signing;
        let fields = [
            Bytes(replaced.pin().genesis.to_vec()),
            Bytes(account.to_vec()),
            Bytes(plan.parent.to_vec()),
            Bytes(public(&key(previous)).to_vec()),
            Bytes(root.to_vec()),
            Bytes(code.to_vec()),
            Bytes(plan.public.to_vec()),
            Bytes(rekey::wraps::pack(&plan.wraps)),
            Bytes(plan.recovery.recipient.to_vec()),
            Bytes(rekey::wraps::pack(&plan.recovery.wraps)),
            Bytes(vec![]),
            Array(vec![]),
            signed::Value::Map(vec![(
                "survivorHistory".into(),
                Bytes(plan.past[&(request.device, recipient(11))].to_vec()),
            )]),
        ];
        let mut payload = [root, code].concat();
        payload.extend(signed::sign("netAcceptRecovery", &fields, &[&key(2), &key(72)]).unwrap());
        receive_control(&replaced, account, "recoverAccount", payload, signer)
    };
    for previous in [70, 71] {
        assert_eq!(
            incoming(previous, 70).unwrap_err(),
            Error::Record(signed::Error::InvalidSigners)
        );
    }
    assert_eq!(incoming(70, 71).unwrap_err(), Error::InvalidProof);
    assert_eq!(incoming(71, 71).unwrap().tip(), recovered.tip());
}

#[test]
fn another_replacement_on_the_reset_branch_cannot_settle_the_conflict() {
    let (base, request, _) = enrolled();
    let account = request.account;
    let endpoint = public(&key(21));
    let replaced = receive(&base, account, fields(&request), 71).unwrap();
    let recovered = base
        .recover_account(account, &key(70), &key(2), &key(72), reset(&base, &request))
        .unwrap();
    let backup = Recovery {
        signing: public(&key(73)),
        recipient: recipient(73),
        wraps: BTreeMap::from([(recipient(11), [73; 80]), (recipient(12), [73; 80])]),
    };
    let request = |r: &Roster| r.replacement_request(&endpoint, &backup, 1);
    let next = request(&recovered).unwrap();
    let frozen = recovered.merge(replaced.directory()).unwrap();
    assert_eq!(request(&frozen).unwrap_err(), Error::Unauthorized);
    let sign = |r: &Request| replacement_fields(r, 2, 73, rekey::wraps::pack(&backup.wraps));
    let later = receive(&recovered, account, sign(&next), 73).unwrap();
    assert_eq!(later.recovery(&account), Some(&backup));

    // Bypass the writer and sign fresh approvals for both parents, still
    // claiming the reset's code as the sole authority. Even the service
    // cannot make that choice for a reader that has seen both branches.
    assert_eq!(frozen.history_frontier().len(), 2);
    let both = Request {
        tip: frozen.tip(),
        ..next
    };
    assert_eq!(
        receive(&frozen, account, sign(&both), 73).unwrap_err(),
        Error::IdentityConflict
    );

    for union in [
        frozen.merge(later.directory()).unwrap(),
        later.merge(replaced.directory()).unwrap(),
    ] {
        assert!(union.recovery_conflicts().eq([account]));
        assert_eq!(union.recovery(&account), None);
        assert_eq!(union.active(&endpoint), None);
        assert!(union.has_control(&later.history_frontier()[0]));
    }
}

#[test]
fn readers_check_every_approval_and_field_even_with_a_fresh_valid_outer_signature() {
    let (base, request, _) = enrolled();
    let account = request.account;
    let valid = fields(&request);
    let accepted = receive(&base, account, valid.clone(), 71).unwrap();
    assert_eq!(
        accepted.recovery(&account).unwrap().signing,
        request.replacement
    );
    assert_eq!(accepted.account_root(&account), base.account_root(&account));
    assert_eq!(
        accepted.recovery_devices(&account),
        base.recovery_devices(&account)
    );
    assert!(receive(&base, account, valid.clone(), 1).is_err());
    for index in 0..7 {
        let mut altered = valid.clone();
        let mut signer = 71;
        match &mut altered[index] {
            Bytes(bytes) if index == 1 => {
                signer = 72;
                *bytes = public(&key(signer)).to_vec();
            }
            Bytes(bytes) if index == 2 => *bytes = recipient(72).to_vec(),
            Bytes(bytes) => *bytes.last_mut().unwrap() ^= 1,
            Unsigned(n) => *n += 1,
            _ => unreachable!(),
        }
        assert!(
            receive(&base, account, altered, signer).is_err(),
            "field {index}"
        );
    }
    for index in 0..8 {
        let mut altered = valid.clone();
        let Bytes(signatures) = &mut altered[7] else {
            unreachable!()
        };
        signatures[64 * index] ^= 1;
        assert!(
            receive(&base, account, altered, 71).is_err(),
            "signature {index}"
        );
    }
    // Keep the authorizing root and device identical. Only the frontier changes.
    let device = DeviceRequest::new(
        base.pin(),
        account,
        &Device {
            incarnation: [2; 32],
            endpoint: &key(22),
            signing_key: &key(42),
        },
        recipient(2),
    )
    .unwrap();
    let paired = base.pair_device(&key(1), account, device).unwrap();
    assert!(receive(&paired, account, valid, 71).is_err());
    let combined = paired.merge(accepted.directory()).unwrap();
    assert_eq!(combined.recovery(&account), accepted.recovery(&account));
    assert!(combined.active(&public(&key(22))).is_some());
}
