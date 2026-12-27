use ed25519_dalek::SigningKey;
use lalia_proto::ids::{DeviceId, MemberId, NetworkId, X25519Public};
use lalia_proto::roster::sign_device_enrollment;
use lalia_proto::service::{BridgeLine, Change, HouseLine, Refusal, Request};

fn request(network: NetworkId, seed: u8) -> Request {
    let signing = SigningKey::from_bytes(&[seed; 32]);
    let device = DeviceId::from_bytes(signing.verifying_key().to_bytes());
    let member = HouseLine::member(network, device);
    let point = curve25519_dalek::MontgomeryPoint::mul_base_clamped([seed; 32]);
    let key = X25519Public::from_bytes(point.to_bytes());
    Request {
        name: "House".into(),
        device,
        key,
        proof: sign_device_enrollment(&signing, network, member, key).unwrap(),
    }
}

#[test]
fn a_house_line_checks_both_the_copy_and_the_enrollment() {
    let network = NetworkId::from_bytes([7; 32]);
    let other = NetworkId::from_bytes([8; 32]);
    let one = request(network, 1);
    let two = request(network, 2);
    let member = HouseLine::member(network, one.device);
    assert_ne!(member, HouseLine::member(other, one.device));
    assert_ne!(member, HouseLine::member(network, two.device));
    let line = |network, request| HouseLine::new(network, request).to_string();
    let good = line(network, one.clone());
    let read = HouseLine::read(&good).unwrap();
    assert_eq!(read.to_string(), good);
    assert_eq!(read.network(), network);
    assert_eq!(read.change(other), Err(Refusal::Wrong));
    assert_eq!(
        read.change(network).unwrap(),
        Change::LetHouseIn {
            device: one.device,
            key: one.key,
            proof: one.proof.clone(),
        }
    );
    assert!(BridgeLine::read(&good).is_none());
    let bridge = BridgeLine::Bridge(one.device, one.key).to_string();
    assert!(HouseLine::read(&bridge).is_none());
    assert!(HouseLine::read(&good[1..]).is_none());
    assert!(HouseLine::read(&good[..good.len() - 1]).is_none());
    assert!(HouseLine::read(&format!("{good}0")).is_none());
    assert!(HouseLine::read(&line(other, one.clone())).is_none());
    // All of these have the right checksum.
    let mut changed = one.clone();
    changed.key = two.key;
    assert!(HouseLine::read(&line(network, changed)).is_none());
    let mut changed = one.clone();
    changed.name = "Friend".into();
    assert!(HouseLine::read(&line(network, changed)).is_none());
    let mut changed = one;
    changed.proof = sign_device_enrollment(
        &SigningKey::from_bytes(&[1; 32]),
        network,
        MemberId::from_bytes([4; 32]),
        changed.key,
    )
    .unwrap();
    assert!(HouseLine::read(&line(network, changed)).is_none());
}
