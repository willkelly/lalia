use super::*;
use curve25519_dalek::constants::X25519_BASEPOINT;

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn vectors() -> Value {
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../../../../doc/vectors/recovery-service.json"
    ))
    .unwrap();
    assert_eq!(fixtures["service"], hex(public(&key(1))));
    fixtures["cases"].clone()
}

fn request(original: bool) -> Request {
    Request {
        network: [10; 32],
        account: [11; 32],
        authority: public(&key(2)),
        device: [if original { 12 } else { 13 }; 32],
        tip: [14; 32],
        signer: public(&key(if original { 6 } else { 7 })),
        root: original.then(|| public(&key(3))),
        replacement: public(&key(4)),
        recipient: X25519_BASEPOINT.mul_clamped([5; 32]).to_bytes(),
        wraps: [15; 32],
        attempt: 1,
    }
}

#[test]
fn worker_and_peer_agree_on_both_waits_and_every_signature() {
    let cases = vectors();
    let service = public(&key(1));
    for original in [true, false] {
        let case = &cases[usize::from(!original)];
        let device = key(if original { 6 } else { 7 });
        let root = original.then(|| key(3));
        let request = request(original);
        assert_eq!(request.public_fields(), case["request"]);
        assert_eq!(hex(request.binding()), case["binding"]);
        let begin = request
            .approve(&device, root.as_ref(), &key(4), None)
            .unwrap();
        assert_eq!(begin.signatures(), case["begin"]);
        let Notice::Pending(pending) = request
            .verify_notice(&service, &case["pending"], None)
            .unwrap()
        else {
            panic!("expected a pending notice");
        };
        let due = request.verify_pending(&service, &pending).unwrap();
        for (by, signer, id) in [
            ("old_code", &key(2), None),
            ("signed_in_device", &device, Some(request.device)),
        ] {
            let mut expected = json!({
                "kind":"cancel", "by":by, "request":case["request"],
                "signature":case["cancel"][by],
            });
            if let Some(id) = id {
                expected["device"] = hex(id).into();
            }
            assert_eq!(request.cancel_body(signer, id, &pending), expected);
        }
        let other = &case["cancel"]["other"];
        assert_eq!(other["signer"], hex(public(&key(8))));
        assert_eq!(
            request.cancel_body(&key(8), Some(bytes(&other["device"]).unwrap()), &pending)["signature"],
            other["signature"]
        );
        assert_eq!(
            due,
            pending.started + if original { 7 } else { 14 } * DAY_MS
        );
        let finalize = request
            .approve(&device, root.as_ref(), &key(4), Some((&service, &pending)))
            .unwrap();
        assert_eq!(finalize.signatures(), case["finalize"]);
        let Notice::Finalized { changed, signature } = request
            .verify_notice(&service, &case["finalized"], Some(&pending))
            .unwrap()
        else {
            panic!("expected a finalized notice");
        };
        let proof = Finalized {
            pending,
            begin,
            finalize,
            changed,
            signature,
        };
        request.verify_finalized(&service, &proof).unwrap();
        assert!(request.verify_finalized(&public(&key(2)), &proof).is_err());
        let mut replay = proof.clone();
        replay.finalize = replay.begin.clone();
        assert!(request.verify_finalized(&service, &replay).is_err());
        let mut shortened = proof.clone();
        shortened.changed = due - 1;
        // A valid service signature alone cannot bypass the minimum wait.
        let mut early = request.notice(b"finalized", proof.pending.started, due, due - 1);
        early.extend(proof.pending.signature.to_bytes());
        shortened.signature = key(1).sign(&early);
        assert!(request.verify_finalized(&service, &shortened).is_err());
        let (_, mut bundle) = bundles(case);
        bundle["finalized"]["row"]["changed"] = shortened.changed.into();
        bundle["finalized"]["signature"] = HEXLOWER.encode(&shortened.signature.to_bytes()).into();
        assert!(request.verify_evidence(&service, &bundle).is_err());
        let mut changed = request.clone();
        changed.wraps[31] ^= 1;
        assert!(changed.verify_finalized(&service, &proof).is_err());
        for field in [
            "account",
            "device",
            "attempt",
            "authorizer",
            "eligible",
            "phase",
        ] {
            let mut wrong = case["pending"].clone();
            wrong["row"][field] = Value::Null;
            assert!(request.verify_notice(&service, &wrong, None).is_err());
        }
    }
}

fn bundles(case: &Value) -> (Value, Value) {
    let pending = json!({
        "request": case["request"], "begin": case["begin"], "pending": case["pending"],
    });
    let mut complete = pending.clone();
    complete["finalize"] = case["finalize"].clone();
    complete["finalized"] = case["finalized"].clone();
    (pending, complete)
}

#[test]
fn peer_accepts_both_worker_bundles_for_each_wait() {
    let cases = vectors();
    let service = public(&key(1));
    for original in [true, false] {
        let request = request(original);
        let case = &cases[usize::from(!original)];
        let (pending, complete) = bundles(case);
        let Evidence::Pending(notice) = request.verify_evidence(&service, &pending).unwrap() else {
            panic!("expected pending evidence");
        };
        let Evidence::Finalized(proof) = request.verify_evidence(&service, &complete).unwrap()
        else {
            panic!("expected finalized evidence");
        };
        assert_eq!(proof.pending.started, notice.started);
        assert_eq!(proof.pending.signature, notice.signature);
        assert_eq!(proof.begin.signatures(), case["begin"]);
        assert_eq!(proof.finalize.signatures(), case["finalize"]);
        assert_eq!(proof.changed, case["finalized"]["row"]["changed"]);
        request.verify_finalized(&service, &proof).unwrap();
    }
}

#[test]
fn evidence_requires_exact_bundles_and_all_approvals() {
    let cases = vectors();
    let service = public(&key(1));
    for original in [true, false] {
        let request = request(original);
        let case = &cases[usize::from(!original)];
        let (pending, complete) = bundles(case);
        for field in complete.as_object().unwrap().keys() {
            let mut partial = complete.clone();
            partial.as_object_mut().unwrap().remove(field);
            assert!(
                request.verify_evidence(&service, &partial).is_err(),
                "{field}"
            );
        }
        for path in [
            "",
            "/request",
            "/begin",
            "/pending",
            "/pending/row",
            "/finalize",
            "/finalized",
            "/finalized/row",
        ] {
            let mut extra = complete.clone();
            extra.pointer_mut(path).unwrap()["extra"] = Value::Null;
            assert!(request.verify_evidence(&service, &extra).is_err(), "{path}");
        }
        for (bundle, phase, replay) in [
            (&pending, "begin", "finalize"),
            (&complete, "begin", "finalize"),
            (&complete, "finalize", "begin"),
        ] {
            let mut wrong = bundle.clone();
            if original {
                wrong[phase].as_object_mut().unwrap().remove("root");
            } else {
                wrong[phase]["root"] = cases[0][phase]["root"].clone();
            }
            assert!(request.verify_evidence(&service, &wrong).is_err());
            for role in case[phase].as_object().unwrap().keys() {
                let mut wrong = bundle.clone();
                wrong[phase][role] = case[replay][role].clone();
                assert!(
                    request.verify_evidence(&service, &wrong).is_err(),
                    "{phase} {role}"
                );
            }
        }
    }
}

#[test]
fn evidence_rejects_request_and_notice_mixups() {
    let cases = vectors();
    let service = public(&key(1));
    let request = request(true);
    let (pending, complete) = bundles(&cases[0]);
    let mut next = request.clone();
    next.attempt += 1;
    for bundle in [&pending, &complete] {
        assert!(request.verify_evidence(&public(&key(2)), bundle).is_err());
        assert!(next.verify_evidence(&service, bundle).is_err());
        let mut wrong = bundle.clone();
        wrong["request"]["wraps"] = hex([16; 32]).into();
        assert!(request.verify_evidence(&service, &wrong).is_err());
    }
    for phase in ["pending", "finalized"] {
        let mut wrong = complete.clone();
        wrong[phase]["signature"] = cases[1][phase]["signature"].clone();
        assert!(request.verify_evidence(&service, &wrong).is_err());
        for field in ["binding", "authorizer", "eligible"] {
            let mut wrong = complete.clone();
            wrong[phase]["row"][field] = cases[1][phase]["row"][field].clone();
            assert!(
                request.verify_evidence(&service, &wrong).is_err(),
                "{phase} {field}"
            );
        }
    }
}
