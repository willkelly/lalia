use super::*;
use crate::safe::Wire;

#[test]
fn replay_rechecks_each_trustees_header_even_for_a_known_removal() {
    let target = live(&BASE, 5);
    let removed = BASE
        .remove_together(
            [&key(2), &key(3), &key(4)],
            target.account,
            &[head(&target, 5, 2)],
        )
        .unwrap();
    let id = added(&BASE, &removed);

    // The receiver also knows a genuine admission outside the signed snapshot.
    let (_, founder) = genesis();
    let other = founder
        .invite(&key(41), account(6))
        .unwrap()
        .invite(&key(46), account(5))
        .unwrap();
    let alternate = live(&other, 5);
    let current = BASE.merge(other.directory()).unwrap();
    assert!(current.permits(&alternate, 2));
    let accepted = current.append(&removed.control(&id).unwrap()).unwrap();
    assert!(accepted.permits(&target, 2));
    assert!(!accepted.permits(&alternate, 2));

    // Keep every signed position and approval intact. Only the last
    // trustee's detached evidence changes, to another valid Safe header.
    for replacement in [head(&target, 5, 1), head(&alternate, 5, 2)] {
        let mut change = removed.change(&id).unwrap().clone();
        let Action::Remove { heads, .. } = &mut change.action else {
            panic!()
        };
        heads[2][0].header = replacement.header;
        let proof = serde_json::to_vec(&Proof::Change(change)).unwrap();
        for receiver in [&current, &accepted] {
            assert_eq!(receiver.append(&proof).unwrap_err(), Error::InvalidProof);
        }
    }
}

#[test]
fn replay_enforces_the_safe_frame_limit_on_detached_witnesses() {
    let target = live(&BASE, 5);
    let witness = head(&target, 5, 1);
    let Array(frame) = signed::decode(&witness.header.bytes().unwrap()).unwrap() else {
        panic!()
    };
    let Bytes(record) = &frame[1] else { panic!() };
    let opaque = |size| {
        let mut frame = frame.clone();
        frame[1] = Bytes(resign(record, 45, |fields| {
            fields[11] = Array(vec![Text("future".into())]);
            fields[12] = Map(vec![("payload".into(), Bytes(vec![0; size]))]);
        }));
        signed::encode(&Array(frame)).unwrap()
    };
    // Measure framing overhead with the same CBOR length widths as the limit.
    let overhead = opaque(1024).len() - 1024;
    let limit = (crate::MAX_ENVELOPE - br#"{"safe":""}"#.len()) / 2;
    // The event ID is now signed by the remover. Sign the boundary case
    // itself, then substitute an oversized frame on the receiving side.
    let exact = opaque(limit - overhead);
    let Array(parts) = signed::decode(&exact).unwrap() else {
        panic!()
    };
    let Bytes(record) = &parts[1] else { panic!() };
    let witness = Head {
        event: signed::verify(record, &[target.signing_key], &[])
            .unwrap()
            .id(),
        header: Wire::wrap(&exact).unwrap(),
        ..witness
    };
    let removed = BASE.remove(&key(1), target.account, &[witness]).unwrap();
    let id = added(&BASE, &removed);
    let replay = |size| {
        let bytes = opaque(size - overhead);
        assert_eq!(bytes.len(), size);
        // Received JSON can contain a frame too large for Wire::wrap.
        let header: Wire = serde_json::from_value(serde_json::json!({
            "safe": data_encoding::HEXLOWER.encode(&bytes)
        }))
        .unwrap();
        let mut change = removed.change(&id).unwrap().clone();
        let Action::Remove { heads, .. } = &mut change.action else {
            panic!()
        };
        heads[0][0].header = header;
        BASE.append(&serde_json::to_vec(&Proof::Change(change)).unwrap())
    };
    assert!(replay(limit).unwrap().permits(&target, 1));
    assert_eq!(replay(limit + 1).unwrap_err(), Error::InvalidProof);
}
