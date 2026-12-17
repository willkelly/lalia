use super::*;
use curve25519_dalek::constants::X25519_BASEPOINT;

pub(in crate::roster) fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

pub(in crate::roster) fn recipient(seed: u8) -> Id {
    X25519_BASEPOINT.mul_clamped([seed; 32]).to_bytes()
}

pub(in crate::roster) fn enrolled() -> (Roster, Request, Enrollment) {
    let network = [91; 32];
    let root = key(1);
    let service = public(&key(86));
    let link = [97; 32];
    let account = Account::certify_recipients(
        network,
        &root,
        &[Device {
            incarnation: [1; 32],
            endpoint: &key(21),
            signing_key: &key(41),
        }],
        Some("Alice"),
        &[recipient(1)],
        recipient(11),
    )
    .unwrap();
    let revision = account.verify(network).unwrap();
    let message = [
        b"lalia/recovery/enrolled\0".as_slice(),
        &network,
        &public(&root),
        &revision,
        &service,
        &link,
    ]
    .concat();
    let receipt = json!({
        "network": hex(network), "root": hex(public(&root)), "revision": hex(revision),
        "service": hex(service), "link": hex(link),
        "signature": HEXLOWER.encode(&key(86).sign(&message).to_bytes()),
    });
    let founder = account
        .with_enrollment(network, &root, service, link, &receipt)
        .unwrap()
        .pin_recovery(network, &root, &key(70), recipient(70), [70; 80])
        .unwrap();
    let (pin, directory) = Directory::genesis(network, [92; 32], &root, founder).unwrap();
    let roster = directory.verify(&pin, pin.genesis).unwrap();
    let next = Recovery {
        signing: public(&key(71)),
        recipient: recipient(71),
        wraps: BTreeMap::from([(recipient(11), [71; 80])]),
    };
    let request = roster
        .replacement_request(&public(&key(21)), &next, 1)
        .unwrap();
    let enrollment = Enrollment {
        service,
        link,
        revision,
    };
    (roster, request, enrollment)
}
