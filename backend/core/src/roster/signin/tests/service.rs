use super::*;
use data_encoding::HEXLOWER;
use ed25519_dalek::Signer;
use replacement::{certification::certify_json, hex};
use serde_json::{Value as Json, json};

fn operation(view: &Roster, n: u8, attempt: u8) -> Json {
    let start = Request::new(
        view,
        revision(view),
        public(&key(86)),
        &device(view, n),
        [attempt; 32],
    )
    .unwrap();
    let packet = start.packet();
    json!({
        "kind": "sign_in", "phase":"issue", "request":packet,
        "issued":ISSUED, "expires":END,
    })
}

fn input(view: &Roster) -> Json {
    json!({
        "service":hex(public(&key(86))), "saved":view.history_frontier(),
        "proof":{"pin":view.pin(), "directory":view.directory()},
        "operation":operation(view, 2, 3),
    })
}

fn certify(input: &Json) -> Json {
    certify_json(&serde_json::to_vec(input).unwrap()).unwrap()
}

fn decode(value: &Json) -> Vec<u8> {
    HEXLOWER.decode(value.as_str().unwrap().as_bytes()).unwrap()
}

// Supply the actual tip so a stale snapshot cannot mask ineligibility.
pub(in crate::roster) fn check_review(base: &Roster, view: &Roster, eligible: bool) {
    let id = revision(base);
    let service = public(&key(86));
    let device = device(base, 2);
    let attempt = [3; 32];
    let request = Request::new(view, id, service, &device, attempt);
    assert_eq!(request.is_ok(), eligible);
    let checked = certify(&json!({
        "service":hex(service), "saved":view.history_frontier(),
        "proof":{"pin":view.pin(), "directory":view.directory()},
        "operation":{"kind":"sign_in","phase":"issue","issued":ISSUED,"expires":END,"request":{
            "network":hex(view.pin.genesis), "account":hex(id), "tip":hex(view.tip()),
            "attempt":hex(attempt), "device":device,
        }},
    }));
    assert_eq!(checked["current_tip"], hex(view.tip()));
    assert_eq!(checked["certified"].is_object(), eligible);
}

#[test]
fn no_native_or_service_review_for_reused_keys_or_forked_history() {
    let (base, _, _) = enrolled();
    let account = revision(&base);
    let pair = |n| {
        base.pair_device(&key(1), account, device(&base, n))
            .unwrap()
    };
    check_review(&base, &base, true);
    check_review(&base, &pair(2), false);
    let paired = pair(3);
    check_review(&base, &paired, true);
    let cut = |generation| {
        let original = base.active(&public(&key(21))).unwrap();
        let retired = paired.active(&public(&key(23))).unwrap();
        paired
            .revoke_with_recovery(
                &key(1),
                account,
                HistoryRekey {
                    parent: paired.tip(),
                    public: recipient(generation),
                    device: retired.device,
                    wraps: [(original.device, [generation; 80])].into(),
                },
                &[],
                [generation; 80],
            )
            .unwrap()
    };
    let fork = cut(15).merge(cut(16).directory()).unwrap();
    assert!(fork.history_key(&account).is_none());
    assert_eq!(fork.recovery(&account).unwrap().wraps.len(), 3);
    check_review(&base, &fork, false);
}

#[test]
fn external_signature_is_the_exact_receipt_accepted_by_the_native_device() {
    let (view, _, enrollment) = enrolled();
    let mut input = input(&view);
    let facts = certify(&input);
    assert_eq!(facts["enrollment"]["revision"], hex(enrollment.revision));
    assert_ne!(facts["account"], hex(enrollment.revision));
    let output = &facts["certified"];
    assert_eq!(output["endpoint"], hex(public(&key(22))));
    let mut receipt = decode(&output["prefix"]);
    receipt.extend(key(86).sign(&decode(&output["message"])).to_bytes());
    assert_eq!(receipt, issue(&fields(&view, enrollment.link)));
    let current = prepare(&view, 2);
    let added = current.sign_device(&key(42), &receipt, ISSUED).unwrap().0;
    assert!(added.active(&public(&key(22))).is_some());

    input["operation"]["phase"] = "check".into();
    input["operation"]["receipt"] = HEXLOWER.encode(&receipt).into();
    let checked = certify(&input);
    assert_eq!(checked["certified"]["checked"], true);
    assert!(checked["certified"].get("message").is_none());
    for wrong in [
        device(&view, 2).wire().to_vec(),
        signed::sign(RECEIPT, &fields(&view, enrollment.link), &[&key(42)]).unwrap(),
    ] {
        let mut swapped = input.clone();
        swapped["operation"]["receipt"] = HEXLOWER.encode(&wrong).into();
        assert!(certify(&swapped)["certified"].is_null());
    }
    input["operation"]["expires"] = (END - 1).into();
    assert!(certify(&input)["certified"].is_null());
}

#[test]
fn no_signing_result_for_mismatched_device_or_clock_window() {
    let (view, _, _) = enrolled();
    let input = input(&view);
    for (path, value) in [
        ("/request/tip", hex([0; 32]).into()),
        ("/request/device/endpoint", json!([0, 1, 2])),
        ("/issued", END.into()),
        ("/issued", (-1).into()),
        ("/expires", (END + 1).into()),
        ("/expires", (MAX_SAFE + 1).into()),
        ("/request/device/wire", json!(vec![0; MAX_PROOF + 1])),
    ] {
        let mut crossed = input.clone();
        *crossed["operation"].pointer_mut(path).unwrap() = value;
        assert!(certify(&crossed)["certified"].is_null(), "{path}");
    }
    for field in ["message", "scope", "prefix", "receipt"] {
        let mut extra = input.clone();
        extra["operation"][field] = "00".into();
        assert!(certify(&extra)["certified"].is_null());
    }
}

#[test]
fn only_the_saved_current_view_can_produce_a_signing_result() {
    let (base, _, _) = enrolled();
    let mut old = input(&base);
    let next = base.rotate_root(revision(&base), &key(1), &key(9)).unwrap();
    let mut new = input(&next);
    assert!(certify(&new)["certified"]["message"].is_string());
    old["saved"] = new["saved"].clone();
    assert!(certify_json(&serde_json::to_vec(&old).unwrap()).is_none());
    for frontier in [vec![], base.history_frontier()] {
        new["saved"] = json!(frontier);
        let denied = certify(&new);
        assert!(denied["certified"].is_null());
        assert_eq!(denied["current_tip"], hex(next.tip()));
    }
    new["saved"] = json!(next.history_frontier());
    new["operation"] = old["operation"].clone();
    assert!(certify(&new)["certified"].is_null());
    new["proof"]["frontier"] = json!(base.history_frontier());
    assert!(certify(&new)["certified"].is_null());
    new["operation"]["kind"] = "receipt".into();
    assert!(certify(&new)["certified"].is_null());
}

#[test]
#[ignore = "writes the opt-in LALIA_SIGN_IN fixture for WebCrypto"]
fn sign_in_fixture() {
    let (view, _, enrollment) = enrolled();
    let out = std::fs::File::create_new(std::env::var_os("LALIA_SIGN_IN").unwrap()).unwrap();
    serde_json::to_writer(
        out,
        &json!({
            "input":input(&view),
            "expected":HEXLOWER.encode(&issue(&fields(&view,enrollment.link))),
        }),
    )
    .unwrap();
}
