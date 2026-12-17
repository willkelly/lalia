use super::*;
use curve25519_dalek::edwards::CompressedEdwardsY;

#[test]
fn holder_roles_exclude_members_and_equivalent_recipient_keys() {
    let (pin, base) = genesis();
    let id = live(&base, 1).account;
    for endpoint in [public(&key(1)), public(&key(21)), public(&key(41))] {
        assert_eq!(
            base.grant_holder(&key(1), endpoint).unwrap_err(),
            Error::IdentityConflict
        );
    }
    let holder = endpoint(2);
    let granted = base.grant_holder(&key(1), holder).unwrap();
    let retired = granted.retire_holder(&key(1), holder).unwrap();
    for view in [&granted, &retired] {
        assert_eq!(
            view.invite(&key(41), account(2)).unwrap_err(),
            Error::IdentityConflict
        );
        assert_eq!(
            view.pair_device(&key(1), id, pairing::request(pin, id, 2))
                .unwrap_err(),
            Error::IdentityConflict
        );
        assert_eq!(
            view.rotate_root(id, &key(1), &key(22)).unwrap_err(),
            Error::IdentityConflict
        );
    }
    let recipient = CompressedEdwardsY(holder)
        .decompress()
        .unwrap()
        .to_montgomery()
        .to_bytes();
    let request = DeviceRequest::new(
        pin,
        id,
        &Device {
            incarnation: [8; 32],
            endpoint: &key(28),
            signing_key: &key(48),
        },
        recipient,
    )
    .unwrap();
    assert_eq!(
        granted
            .pair_device(&key(1), id, request.clone())
            .unwrap_err(),
        Error::IdentityConflict
    );
    let paired = base.pair_device(&key(1), id, request).unwrap();
    assert_eq!(
        paired.grant_holder(&key(1), holder).unwrap_err(),
        Error::IdentityConflict
    );
    let merged = paired.merge(granted.directory()).unwrap();
    assert_same(&merged, &granted.merge(paired.directory()).unwrap());
    assert_eq!(
        merged.holders().collect::<Vec<_>>(),
        [(holder, Holder::Conflict(id))]
    );
    assert!(!merged.permits_holder(&holder));
    assert_eq!(merged.grants(), paired.grants());
}

#[hegel::test(test_cases = 256, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn holder_union_is_order_independent_and_changes_no_member_rights(tc: TestCase) {
    let (_, base) = genesis();
    let mut members = base.invite(&key(41), account(2)).unwrap();
    let revision = live(&members, 2).account;
    let mut occupied = vec![endpoint(2)];
    if tc.draw(gs::booleans()) {
        members = pairing::pair(&members, 2, 3);
        occupied.push(endpoint(3));
    }
    if tc.draw(gs::booleans()) {
        members = members
            .remove(&key(1), live(&members, 2).account, &[])
            .unwrap();
    }
    let mut expected = BTreeMap::new();
    let mut proofs = Vec::new();
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(2).max_value(9)) {
        let peer = endpoint(tc.draw(gs::integers::<u8>().min_value(2).max_value(6)));
        let branch = if tc.draw(gs::booleans()) {
            expected.insert(peer, Holder::Retired);
            base.retire_holder(&key(1), peer)
        } else {
            expected.entry(peer).or_insert(if occupied.contains(&peer) {
                Holder::Conflict(revision)
            } else {
                Holder::Designated
            });
            base.grant_holder(&key(1), peer)
        }
        .unwrap();
        proofs.push(branch.control(&added(&base, &branch)).unwrap());
    }
    let after = members
        .append_all(proofs.iter().map(Vec::as_slice))
        .unwrap();
    let before = base
        .append_all(proofs.iter().rev().map(Vec::as_slice))
        .unwrap();
    let reverse = before.merge(members.directory()).unwrap();
    assert_same(&after, &reverse);
    assert!(after.holders().eq(reverse.holders()));
    assert_eq!(after.grants(), members.grants());
    assert_eq!(after.holders().collect::<BTreeMap<_, _>>(), expected);
    for (peer, state) in expected {
        assert_eq!(after.permits_holder(&peer), state == Holder::Designated);
        if state == Holder::Designated {
            assert!(after.active(&peer).is_none());
        }
    }
}
