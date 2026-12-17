//! Exercise the received directory, bypassing the local sign-in builder.
use super::*;

// Sign every layer with the indicated keys, including a fresh outer
// signature over the actual grant. Each case has valid individual wires.
fn receive(view: &Roster, service: u8, issued_for: u8, bound_to: u8) -> Result<Roster, Error> {
    let receipt = |attempt| {
        let request = Request::new(
            view,
            revision(view),
            public(&key(86)),
            &device(view, 2),
            [attempt; 32],
        )
        .unwrap();
        let fields = [
            request.scope.clone(),
            Unsigned(ISSUED),
            Unsigned(END),
            Array(vec![]),
            Map(vec![]),
        ];
        let wire = signed::sign(RECEIPT, &fields, &[&key(service)]).unwrap();
        signed::verify(&wire, &[public(&key(service))], &[]).unwrap();
        (request, wire)
    };
    let (request, receipt) = receipt(issued_for);
    let grant = signed::verify(&receipt, &[public(&key(service))], &[])
        .unwrap()
        .id();
    let action = Action::SignIn {
        device: request.device,
        request: request.request,
        admission: view.pin.genesis,
        evidence: Box::new(Evidence {
            grant,
            attempt: [bound_to; 32],
            receipt,
        }),
    };
    let parents = view.history_frontier();
    let issuers = vec![request.revision];
    let statement = Statement::control(
        view.network(),
        &parents,
        &issuers,
        &view.members[&request.revision],
        &action,
    )
    .unwrap();
    let wire = statement.sign(&[&key(42)]).unwrap();
    let id = statement.verify(&wire, &[public(&key(42))]).unwrap();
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
fn only_the_enrolled_service_can_authorize_the_exact_attempt() {
    let (base, _, _) = enrolled();
    for service in [42, 70, 87] {
        assert_eq!(
            receive(&base, service, 3, 3).unwrap_err(),
            Error::Record(signed::Error::InvalidSigners)
        );
    }
    for (left, right) in [(3, 5), (5, 3)] {
        let good = receive(&base, 86, left, left).unwrap();
        assert!(good.active(&public(&key(22))).is_some());
        assert_eq!(
            receive(&base, 86, left, right).unwrap_err(),
            Error::InvalidProof
        );
    }
}

#[test]
fn the_genesis_pin_survives_a_conflicting_device_claim_but_its_successor_does_not() {
    let (base, _, _) = enrolled();
    let founder = base.active(&public(&key(21))).unwrap();
    // Model a received invitation in which a guest also proves possession
    // of the pinned key as an endpoint. Local invitation would refuse it.
    let claim = |endpoint| {
        let guest = Account::certify_recipients(
            base.network(),
            &key(5),
            &[Device {
                incarnation: [5; 32],
                endpoint: &key(endpoint),
                signing_key: &key(45),
            }],
            None,
            &[recipient(5)],
            recipient(15),
        )
        .unwrap()
        .pin_recovery(base.network(), &key(5), &key(75), recipient(75), [75; 80])
        .unwrap();
        let member = guest.member(base.network()).unwrap();
        let action = Action::Invite {
            device: founder.device,
            proof: guest,
        };
        let issued = base
            .extend(
                &[&key(41)],
                vec![founder.account],
                vec![base.pin.genesis],
                &member,
                action,
            )
            .unwrap();
        base.merge(issued.directory()).unwrap()
    };
    let conflict = claim(1);
    assert!(conflict.disputed.contains(&base.pin.initial_key));
    assert!(conflict.active(&base.pin.initial_key).is_none());
    assert_eq!(
        conflict.account_root(&founder.account),
        Some(base.pin.initial_key)
    );
    let added = receive(&conflict, 86, 3, 3).unwrap();
    assert!(added.active(&public(&key(22))).is_some());
    assert!(added.active(&base.pin.initial_key).is_none());

    let rotated = base
        .rotate_root(founder.account, &key(1), &key(87))
        .unwrap();
    let disputed = rotated.merge(claim(87).directory()).unwrap();
    assert!(disputed.account_root(&founder.account).is_none());
    assert!(
        Request::new(
            &disputed,
            founder.account,
            public(&key(86)),
            &device(&base, 2),
            [3; 32],
        )
        .is_err()
    );
}
