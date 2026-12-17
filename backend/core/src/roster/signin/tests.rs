use super::*;
use crate::roster::replacement::fixture::{enrolled, key, recipient};
use hegel::{TestCase, generators as gs};

mod paths;
mod received;
mod service;
pub(in crate::roster) use service::check_review;

pub(in crate::roster) fn add(view: &Roster, n: u8, attempt: u8) -> Roster {
    let request = Request::new(
        view,
        revision(view),
        public(&key(86)),
        &device(view, n),
        [attempt; 32],
    )
    .unwrap();
    let receipt = issue(&[
        request.scope.clone(),
        Unsigned(ISSUED),
        Unsigned(END),
        Array(vec![]),
        Map(vec![]),
    ]);
    request
        .sign_device(&key(n + 40), &receipt, ISSUED)
        .unwrap()
        .0
}

const ISSUED: u64 = 1_000_000;
const END: u64 = ISSUED + WINDOW_MS;

fn device(view: &Roster, n: u8) -> DeviceRequest {
    DeviceRequest::new(
        view.pin(),
        revision(view),
        &Device {
            incarnation: [n; 32],
            endpoint: &key(n + 20),
            signing_key: &key(n + 40),
        },
        recipient(n),
    )
    .unwrap()
}

fn revision(view: &Roster) -> Id {
    view.active(&public(&key(21))).unwrap().account
}

fn prepare(view: &Roster, n: u8) -> Request<'_> {
    Request::new(
        view,
        revision(view),
        public(&key(86)),
        &device(view, n),
        [3; 32],
    )
    .unwrap()
}

// Independently construct the service's public preimage for this
// one-admission, genesis-only directory.
fn fields(view: &Roster, link: Id) -> Vec<Value> {
    let pin = view.pin();
    let revision = revision(view);
    let scope = Array(vec![
        Text("https://auth.wilk.dev".into()),
        bytes(public(&key(86))),
        bytes(link),
        bytes(pin.genesis),
        bytes(revision),
        bytes(view.tip()),
        bytes(device(view, 2).verify(pin, revision).unwrap()),
        bytes([3; 32]),
    ]);
    vec![
        scope,
        Unsigned(ISSUED),
        Unsigned(END),
        Array(vec![]),
        Map(vec![]),
    ]
}

fn issue(fields: &[Value]) -> Vec<u8> {
    signed::sign("signInDevice", fields, &[&key(86)]).unwrap()
}

#[test]
fn signing_has_a_bounded_clock_window_but_historical_replay_has_none() {
    let (view, _, enrollment) = enrolled();
    let request = prepare(&view, 2);
    let receipt = issue(&fields(&view, enrollment.link));
    let complete = |now| request.sign_device(&key(42), &receipt, now).map(|_| ());
    assert_eq!(complete(ISSUED - SKEW_MS - 1), Err(Failure::ClockBehind));
    complete(ISSUED - SKEW_MS).unwrap();
    complete(END - 1).unwrap();
    assert_eq!(complete(END), Err(Failure::Expired));
    assert_eq!(complete(u64::MAX), Err(Failure::Expired));
    assert_eq!(request.checked(&receipt).unwrap().issued, ISSUED);
    assert!(request.checked(&[]).is_err());
    assert!(view.active(&public(&key(22))).is_none());
    for (start, end) in [
        (END, END),
        (END, ISSUED),
        (ISSUED, END + 1),
        (MAX_SAFE, MAX_SAFE + 1),
    ] {
        let mut changed = fields(&view, enrollment.link);
        changed[1] = Unsigned(start);
        changed[2] = Unsigned(end);
        assert!(request.checked(&issue(&changed)).is_err());
    }
}

#[test]
fn a_service_receipt_cannot_be_retargeted() {
    let (view, _, enrollment) = enrolled();
    let request = prepare(&view, 2);
    let mut fields = fields(&view, enrollment.link);
    let receipt = issue(&fields);
    assert!(prepare(&view, 3).checked(&receipt).is_err());
    let attempt = [3; 32];
    assert!(
        Request::new(
            &view,
            revision(&view),
            public(&key(87)),
            &device(&view, 2),
            attempt
        )
        .is_err()
    );
    let paired = view
        .pair_device(&key(1), revision(&view), device(&view, 2))
        .unwrap();
    assert!(
        Request::new(
            &paired,
            revision(&view),
            enrollment.service,
            &device(&view, 2),
            attempt
        )
        .is_err()
    );
    let rotated = view
        .rotate_root(revision(&view), &key(1), &key(87))
        .unwrap();
    assert!(prepare(&rotated, 2).checked(&receipt).is_err());
    for i in 0..8 {
        let mut changed = fields.clone();
        let Array(scope) = &mut changed[0] else {
            unreachable!()
        };
        scope[i] = if i == 0 {
            Text("https://other.invalid".into())
        } else {
            bytes([0; 32])
        };
        assert!(
            request.checked(&issue(&changed)).is_err(),
            "scope field {i}"
        );
    }
    fields[4] = Map(vec![("optional".into(), Unsigned(3))]);
    let extended = issue(&fields);
    assert!(request.checked(&extended).is_ok());
    assert_ne!(
        request.checked(&receipt).unwrap().grant,
        request.checked(&extended).unwrap().grant
    );
    fields[3] = Array(vec![Text("future".into())]);
    assert!(matches!(
        request.checked(&issue(&fields)),
        Err(Error::Unsupported)
    ));
    assert!(matches!(
        request.checked(&[0; MAX_PROOF + 1]),
        Err(Error::Record(signed::Error::Limit))
    ));
}

#[hegel::test]
fn any_changed_proof_byte_blocks_replay(tc: TestCase) {
    static PUBLIC: std::sync::OnceLock<(Roster, Vec<u8>)> = std::sync::OnceLock::new();
    let (view, receipt) = PUBLIC.get_or_init(|| {
        let (view, _, enrollment) = enrolled();
        let receipt = issue(&fields(&view, enrollment.link));
        (view, receipt)
    });
    let mut changed = receipt.clone();
    let index = tc.draw(gs::integers::<usize>().max_value(changed.len() - 1));
    changed[index] ^= tc.draw(gs::integers::<u8>().min_value(1));
    assert!(prepare(view, 2).checked(&changed).is_err());
}
