use super::*;
use hegel::{TestCase, generators as gs};
use lalia_core::roster::direct::MAX_WIRE;
use lalia_core::roster::{Account, Device, Directory};
use lalia_core::signed::SigningKey;

mod custody;

const NETWORK: Id = [90; 32];
const NOW: u64 = 10_000;

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

fn endpoint(n: u8) -> Id {
    key(n + 20).verifying_key().to_bytes()
}

fn secret(n: u8) -> hpke::Secret {
    hpke::Secret::from_bytes([n; 32])
}

fn account(root: u8, devices: &[u8]) -> Account {
    let keys: Vec<_> = devices
        .iter()
        .map(|&n| (n, key(n + 20), key(n + 40)))
        .collect();
    let certs: Vec<_> = keys
        .iter()
        .map(|(n, endpoint, signing_key)| Device {
            incarnation: [*n; 32],
            endpoint,
            signing_key,
        })
        .collect();
    let recipients: Vec<_> = devices.iter().map(|&n| secret(n).public()).collect();
    Account::certify_recipients(
        NETWORK,
        &key(root),
        &certs,
        None,
        &recipients,
        secret(root + 60).public(),
    )
    .unwrap()
}

fn roster() -> Roster {
    let (pin, directory) =
        Directory::genesis(NETWORK, [91; 32], &key(1), account(1, &[1])).unwrap();
    let mut roster = directory.verify(&pin, pin.genesis).unwrap();
    for guest in [account(2, &[2, 3]), account(4, &[4]), account(5, &[5])] {
        roster = roster.invite(&key(41), guest).unwrap();
    }
    roster
}

fn text(route: &Route<'_>, message: &str) -> Vec<u8> {
    route
        .roster
        .sign_direct(&route.writer, &key(41), route.account, "row", message, 1000)
        .unwrap()
}

#[test]
fn shared_body_has_independent_device_wraps_and_only_one_courier() {
    let roster = roster();
    let route = |reader, courier| {
        Route::new(&roster, endpoint(1), endpoint(reader), endpoint(courier)).unwrap()
    };
    let a = route(2, 4);
    let b = route(3, 4);
    let other = route(2, 5);
    let wrong_account = route(5, 4);
    for (length, bucket) in [(40, 1024), (1024, 4096), (4096, 16384), (16384, 20480)] {
        let message = "x".repeat(length);
        let wire = text(&a, &message);
        let sealed = a.seal(&wire, NOW).unwrap();
        assert_eq!(sealed.body().len(), bucket + 30);
        assert_ne!(sealed.body(), other.seal(&wire, NOW).unwrap().body());
        let issue = |route: &Route<'_>| route.ticket(&sealed).unwrap();
        let ticket = issue(&a);
        assert!(ticket.len() <= MAX_RECORD);
        assert!(wrong_account.seal(&wire, NOW).is_err());
        assert!(wrong_account.ticket(&sealed).is_err());
        assert!(other.ticket(&sealed).is_err());
        for bytes in [sealed.body(), &ticket] {
            assert!(!bytes.windows(length).any(|s| s == message.as_bytes()));
            assert!(!bytes.windows(32).any(|s| s == sealed.event()));
        }
        assert!(b.verify(&ticket, NOW).is_none());
        assert!(other.verify(&ticket, NOW).is_none());
        assert!(a.verify(&ticket, NOW + TTL_MS).is_none());
        assert!(a.verify(&ticket, NOW - 1).is_some());
        let incoming = Route::incoming(&roster, endpoint(1), endpoint(4), &ticket).unwrap();
        assert_eq!(incoming.reader, endpoint(2));
        assert!(incoming.verify(&ticket, NOW).is_some());
        let pickup = Route::pickup(&roster, endpoint(2), endpoint(4), &ticket).unwrap();
        assert_eq!(pickup.writer, endpoint(1));
        assert!(pickup.verify(&ticket, NOW).is_some());
        let imposter = Route::incoming(&roster, endpoint(5), endpoint(4), &ticket).unwrap();
        assert!(imposter.verify(&ticket, NOW).is_none());
        let first = a.verify(&ticket, NOW).unwrap();
        let second = b.verify(&issue(&b), NOW).unwrap();
        assert_eq!(first.handle(), second.handle());
        assert_ne!(first.id(), second.id());
        assert!(first.matches(sealed.body()));
        for n in [1, 3, 4, 5, 62] {
            assert_eq!(
                first.open(&secret(n), sealed.body()).unwrap_err(),
                OpenError::Key
            );
        }
        let (post, recovered) = first.open(&secret(2), sealed.body()).unwrap();
        assert_eq!(post.event, sealed.event());
        assert_eq!(post.text(), message);
        assert_eq!(*recovered, wire);
        assert_eq!(*second.open(&secret(3), sealed.body()).unwrap().1, wire);
    }
}

#[test]
fn current_grants_and_distinct_accounts_are_required_for_every_hop() {
    let roster = roster();
    for (writer, reader, relay) in [(1, 2, 3), (1, 2, 1), (2, 3, 4), (1, 2, 9)] {
        assert!(Route::new(&roster, endpoint(writer), endpoint(reader), endpoint(relay)).is_none());
    }
    for device in [2, 4] {
        let removed = roster
            .remove(
                &key(1),
                roster.active(&endpoint(device)).unwrap().account,
                &[],
            )
            .unwrap();
        assert!(Route::new(&removed, endpoint(1), endpoint(2), endpoint(4)).is_none());
        assert!(Route::new(&removed, endpoint(2), endpoint(1), endpoint(4)).is_none());
    }
}

#[test]
fn a_courier_cannot_substitute_any_route_field_or_extension() {
    let roster = roster();
    let route = Route::new(&roster, endpoint(1), endpoint(2), endpoint(4)).unwrap();
    let sealed = route.seal(&text(&route, "only for Bob"), NOW).unwrap();
    let ticket = route.ticket(&sealed).unwrap();
    let deposit = route.verify(&ticket, NOW).unwrap();
    let mut body = sealed.body().to_vec();
    body[17] ^= 1;
    assert!(!deposit.matches(&body));
    let Array(original) = signed::decode(&ticket).unwrap() else {
        panic!()
    };
    for index in 0..=17 {
        let mut fields = original.clone();
        match index {
            0 => fields[0] = Text("other".into()),
            1..=8 | 11 => fields[index] = bytes([99; 32]),
            9 => fields[index] = Unsigned(NOW + 101),
            10 => fields[index] = bytes(body_hash(&body).unwrap()),
            12 => fields[index] = Bytes(vec![0; 80]),
            13 => fields[index] = Array(vec![Text("required".into())]),
            14 => fields[index] = Map(vec![("detail".into(), Unsigned(1))]),
            15 => fields[14] = Map(vec![("prekey".into(), Unsigned(1))]),
            16 => fields[12] = Bytes(vec![0; 79]),
            _ => fields[9] = Unsigned(NOW + TTL_MS + SKEW_MS + 1),
        }
        let changed = signed::encode(&Array(fields)).unwrap();
        let result = route.verify(&changed, NOW);
        match index {
            0..=2 | 4..=8 | 13 | 16 | 17 => assert!(result.is_none()),
            11 | 15 => assert_eq!(
                result.unwrap().open(&secret(2), sealed.body()).unwrap_err(),
                OpenError::UnsupportedWrap
            ),
            _ => {
                let body = if index == 10 {
                    &body[..]
                } else {
                    sealed.body()
                };
                assert_eq!(
                    result.unwrap().open(&secret(2), body).unwrap_err(),
                    OpenError::Wrap
                );
            }
        }
    }
}

#[hegel::test(test_cases = 1_000)]
fn arbitrary_text_and_single_byte_damage(tc: TestCase) {
    static ROSTER: std::sync::OnceLock<Roster> = std::sync::OnceLock::new();
    let route = Route::new(
        ROSTER.get_or_init(roster),
        endpoint(1),
        endpoint(2),
        endpoint(4),
    )
    .unwrap();
    let mut message = format!("x{}", tc.draw(gs::text().max_size(128)));
    let len = tc.draw(gs::integers::<usize>().max_value(16384));
    message.push_str(&"x".repeat(len.saturating_sub(message.len())));
    let wire = text(&route, &message);
    let sealed = route.seal(&wire, NOW).unwrap();
    let mut ticket = route.ticket(&sealed).unwrap();
    let opened = route.verify(&ticket, NOW).unwrap();
    assert_eq!(*opened.open(&secret(2), sealed.body()).unwrap().1, wire);
    let mut body = sealed.body().to_vec();
    for data in [&mut ticket, &mut body] {
        let index = tc.draw(gs::integers::<usize>().max_value(data.len() - 1));
        data[index] ^= tc.draw(gs::integers::<u8>().min_value(1));
    }
    assert_eq!(
        opened.open(&secret(2), &body).unwrap_err(),
        OpenError::BodyHash
    );
    if let Some(changed) = route.verify(&ticket, NOW) {
        assert!(changed.open(&secret(2), sealed.body()).is_err());
    }
}

#[test]
fn every_ticket_byte_is_bound_before_admission() {
    let roster = roster();
    let route = Route::new(&roster, endpoint(1), endpoint(2), endpoint(4)).unwrap();
    let sealed = route.seal(&text(&route, "every byte"), NOW).unwrap();
    let ticket = route.ticket(&sealed).unwrap();
    for i in 0..ticket.len() {
        let mut changed = ticket.clone();
        changed[i] ^= 1;
        if let Some(parsed) = route.verify(&changed, NOW) {
            assert!(
                matches!(
                    parsed.open(&secret(2), sealed.body()),
                    Err(OpenError::BodyHash | OpenError::Wrap | OpenError::UnsupportedWrap)
                ),
                "byte {i}"
            );
        }
    }
}

#[test]
fn boundary_lengths_and_authenticated_malformed_payloads() {
    let roster = roster();
    let route = Route::new(&roster, endpoint(1), endpoint(2), endpoint(4)).unwrap();
    let overhead = text(&route, &"x".repeat(512)).len() - 512;
    for edge in [1024, 4096, 16384] {
        for len in [edge - 1, edge, edge + 1] {
            let wire = text(&route, &"x".repeat(len - overhead));
            assert_eq!(wire.len(), len);
            let sealed = route.seal(&wire, NOW).unwrap();
            assert_eq!(sealed.body.len(), bucket(len).unwrap() + OVERHEAD);
            let ticket = route.ticket(&sealed).unwrap();
            let opened = route
                .verify(&ticket, NOW)
                .unwrap()
                .open(&secret(2), sealed.body())
                .unwrap();
            assert_eq!(*opened.1, wire);
        }
    }
    // Fill the wire limit with an optional signed extension, keeping
    // both the client ID and text within their independent limits.
    let base = text(&route, &"x".repeat(16_384));
    let record = signed::verify(&base, &[route.author.signing_key], &[]).unwrap();
    let mut fields = record.fields().unwrap().to_vec();
    let mut extended = |size| {
        *fields.last_mut().unwrap() = Map(vec![("detail".into(), Bytes(vec![9; size]))]);
        signed::sign("directText", &fields, &[&key(41)]).unwrap()
    };
    let fixed = extended(1024).len() - 1024;
    for len in [20_479, 20_480, 20_481] {
        let wire = extended(len - fixed);
        assert_eq!(wire.len(), len);
        if len > MAX_WIRE {
            assert!(bucket(len).is_none());
            assert!(route.seal(&wire, NOW).is_err());
            continue;
        }
        let sealed = route.seal(&wire, NOW).unwrap();
        let ticket = route.ticket(&sealed).unwrap();
        let (_, recovered) = route
            .verify(&ticket, NOW)
            .unwrap()
            .open(&secret(2), sealed.body())
            .unwrap();
        assert_eq!(*recovered, wire);
    }
    let wire = text(&route, "valid");
    for fault in 0..5 {
        // Create a correctly wrapped malformed body as a faulty writer
        // could. A flipped byte alone would stop at the outer digest.
        let mut sealed = route.seal(&wire, NOW).unwrap();
        let mut padded = u16::try_from(wire.len()).unwrap().to_be_bytes().to_vec();
        padded.extend_from_slice(&wire);
        padded.resize(if fault == 2 { 4098 } else { 1026 }, 0);
        match fault {
            0 => padded[1025] = 1,
            1 => padded[0] = 0xff,
            3 => padded[wire.len() + 1] ^= 1,
            _ => {}
        }
        let nonce = random().unwrap();
        cipher(&sealed.key)
            .unwrap()
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                route.aad(sealed.handle).unwrap(),
                &mut padded,
            )
            .unwrap();
        if fault == 4 {
            padded[0] ^= 1;
        }
        sealed.body = [nonce.as_slice(), &padded].concat();
        sealed.hash = body_hash(&sealed.body).unwrap();
        let ticket = route.ticket(&sealed).unwrap();
        let result = route
            .verify(&ticket, NOW)
            .unwrap()
            .open(&secret(2), sealed.body());
        assert_eq!(
            result.unwrap_err(),
            match fault {
                3 => OpenError::Statement,
                4 => OpenError::Ciphertext,
                _ => OpenError::Padding,
            }
        );
    }
}
