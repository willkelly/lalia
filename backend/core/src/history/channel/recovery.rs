use super::*;

fn key(device: u8) -> SigningKey {
    SigningKey::from_bytes(&[device; 32])
}

fn grant(device: u8) -> PostGrant {
    PostGrant {
        device: [device; 32],
        account: [device + 10; 32],
        signing_key: key(device).verifying_key().to_bytes(),
        membership: [20; 32],
    }
}

fn room() -> Channel {
    Channel::new([30; 32], [31; 32], vec![grant(1), grant(2)]).unwrap()
}

fn compose(room: &Channel, device: u8, id: &str, text: &str, now: i64) -> Result<Wire, Error> {
    let post = Envelope {
        chat: SAFE_CHAT.into(),
        id: id.into(),
        text: text.into(),
        ts: Some(now),
        reply: None,
        extensions: BTreeMap::new(),
    };
    room.compose(&grant(device), &key(device), &post)
}

fn receive(room: &mut Channel, wire: &Wire, now: i64) -> Id {
    let post = room.stage(wire.clone(), now, |_, _, _| true).unwrap();
    let id = post.id();
    post.install();
    id
}

#[test]
fn a_retry_fills_the_original_signed_position_even_after_a_new_post() {
    let mut writer = room();
    let first = compose(&writer, 1, "first", "one", 0).unwrap();
    receive(&mut writer, &first, 1);
    let full = compose(&writer, 1, "second", "Café 🎵", 2).unwrap();
    let original = writer.stage(full.clone(), 3, |_, _, _| true).unwrap();
    let id = original.id();
    let stripped = original.anchor().unwrap();
    original.install();
    receive(&mut writer, &full, 4);
    let anchor = writer.signing_anchor([1; 32]).unwrap().unwrap();
    assert_eq!((anchor.sequence, anchor.id, anchor.received_ms), (2, id, 3));
    assert_eq!(anchor.wire.bytes(), stripped.bytes());

    let mut restored = room();
    receive(&mut restored, &anchor.wire, anchor.received_ms);
    assert!(restored.rows().unwrap().is_empty());
    assert!(restored.signing_anchor([2; 32]).unwrap().is_none());
    let other = compose(&restored, 2, "second", "Café 🎵", 5).unwrap();
    assert_ne!(receive(&mut restored, &other, 5), id);
    // A header alone cannot reveal the client ID. Different text must
    // never be attributed to the recovered position.
    let changed = compose(&restored, 1, "second", "different", 6).unwrap();
    let staged = restored.stage(changed, 6, |_, _, _| true).unwrap();
    assert!(!staged.fills_gap());
    assert_ne!(staged.id(), id);
    drop(staged);
    let fresh = compose(&restored, 1, "third", "Café 🎵", 6).unwrap();
    let tip = receive(&mut restored, &fresh, 6);
    assert_eq!(restored.history.headers[&tip].previous, Some(id));
    assert!(restored.needs_packet(&id, 7));

    let retry = compose(&restored, 1, "second", "Café 🎵", 7).unwrap();
    assert_eq!(retry.bytes(), full.bytes());
    let fill = restored.stage(retry, 7, |_, _, _| true).unwrap();
    assert!(fill.fills_gap());
    assert_eq!((fill.id(), fill.sequence(), fill.received_ms()), (id, 2, 3));
    fill.install();
    assert!(!restored.needs_packet(&id, 7));
    assert!(compose(&restored, 1, "second", "different", 8).is_err());
    let last = restored.signing_anchor([1; 32]).unwrap().unwrap();
    assert_eq!((last.sequence, last.id), (3, tip));
    let row = restored
        .rows()
        .unwrap()
        .into_iter()
        .find(|row| row.slot.key.event() == id)
        .unwrap();
    assert_eq!(row.message.unwrap().1.ts, Some(2));
}

#[test]
fn an_unsent_post_survives_replay_and_retries_until_acknowledged() {
    let mut writer = room();
    let wire = compose(&writer, 1, "pending", "offline", 0).unwrap();
    let id = receive(&mut writer, &wire, 0);
    let sent = compose(&writer, 1, "sent", "online", 1).unwrap();
    let tip = receive(&mut writer, &sent, 1);
    let mut replay = room();
    receive(&mut replay, &sent, 1);
    receive(&mut replay, &wire, 0);
    for channel in [&mut writer, &mut replay] {
        channel.set_unsent(&id, true);
        assert_eq!(channel.next_expiry(), Some(WEEK + 1));
        let now = retention::REPLAY_GUARD + WEEK;
        assert!(channel.expire(now));
        assert_eq!(channel.next_expiry(), None);
        assert!(channel.has_body(&id));
        assert!(!channel.has_body(&tip));
        assert_eq!(channel.relay(&id), Some(&wire));
        assert_eq!(
            compose(channel, 1, "pending", "offline", now).unwrap(),
            wire
        );
        assert!(compose(channel, 1, "pending", "changed", now).is_err());
        let header = channel.header(&tip).unwrap();
        assert_eq!(channel.packet(&tip), Some(&header));

        channel.set_unsent(&id, false);
        assert_eq!(channel.next_expiry(), Some(WEEK));
        assert!(channel.expire(now));
        assert!(!channel.has_body(&id));
        assert!(channel.packet(&id).is_none());
        assert_eq!(channel.packet(&tip), Some(&header));
    }
}

#[test]
fn missing_packets_and_bare_headers_cannot_be_pinned_as_unsent() {
    let mut writer = room();
    let wire = compose(&writer, 1, "pending", "offline", 0).unwrap();
    let id = receive(&mut writer, &wire, 0);
    let mut replay = room();
    replay.set_unsent(&id, true);
    receive(&mut replay, &writer.header(&id).unwrap(), 0);
    replay.set_unsent(&id, true);
    assert_eq!(replay.next_expiry(), Some(WEEK));
    replay.expire(WEEK);
    assert!(!replay.needs_packet(&id, WEEK));
    receive(&mut replay, &wire, WEEK);
    assert!(!replay.has_body(&id));
}

#[test]
fn the_original_receipt_limits_refill_even_after_a_clock_rollback() {
    let mut writer = room();
    let full = compose(&writer, 1, "id", "fast clock", WEEK).unwrap();
    let id = receive(&mut writer, &full, 0);
    let anchor = writer.signing_anchor([1; 32]).unwrap().unwrap();
    let mut restored = room();
    receive(&mut restored, &anchor.wire, anchor.received_ms);
    for channel in [&mut writer, &mut restored] {
        assert!(compose(channel, 1, "id", "fast clock", WEEK - 1).is_ok());
        assert!(compose(channel, 1, "id", "fast clock", WEEK).is_err());
        for sweep in [WEEK, 9 * WEEK] {
            channel.expire(sweep);
            assert!(compose(channel, 1, "id", "fast clock", WEEK).is_err());
            assert_eq!(channel.packet(&id).unwrap().bytes(), anchor.wire.bytes());
            // Both a replay guard and a bare continuation anchor support
            // an exact retry during the original week after correction.
            assert!(channel.needs_packet(&id, 1));
            let retry = compose(channel, 1, "id", "fast clock", 1).unwrap();
            assert_eq!(retry, full);
            assert_eq!(receive(channel, &retry, 1), id);
            assert_eq!(channel.next_expiry(), Some(WEEK));
        }
        channel.expire(WEEK);
        let last = channel.signing_anchor([1; 32]).unwrap().unwrap();
        assert_eq!((last.id, last.received_ms), (id, 0));
        let next = compose(channel, 1, "new", "after expiry", WEEK).unwrap();
        let next = receive(channel, &next, WEEK);
        assert_eq!(channel.history.headers[&next].previous, Some(id));
    }
}

#[test]
fn a_contradiction_reserves_the_sequence_but_does_not_veto_a_valid_branch() {
    let mut writer = room();
    let first = compose(&writer, 1, "first", "one", 0).unwrap();
    let id = receive(&mut writer, &first, 0);
    let second = compose(&writer, 1, "second", "two", 1).unwrap();
    let Array(mut parts) = signed::decode(&second.bytes().unwrap()).unwrap() else {
        panic!()
    };
    let Bytes(record) = &mut parts[1] else {
        panic!()
    };
    let mut fields = event_fields(record).unwrap();
    fields[6] = Array(vec![bytes(id), Unsigned(7)]);
    fields[8] = Unsigned(8);
    *record = signed::sign(KIND, &fields, &[&key(1)]).unwrap();
    let lie = Wire::wrap(&signed::encode(&Array(parts)).unwrap()).unwrap();
    let valid = receive(&mut writer, &second, 1);
    let third = compose(&writer, 1, "third", "three", 2).unwrap();
    for pair in [[&first, &lie], [&lie, &first]] {
        let mut live = room();
        for wire in pair {
            receive(&mut live, wire, 1);
        }
        // The lie may already have been accepted before its predecessor
        // arrived. Neither rewind the checkpoint nor sign another second.
        assert!(matches!(
            live.signing_anchor([1; 32]),
            Err(Error::ConflictingGrant)
        ));
        assert!(matches!(
            compose(&live, 1, "new", "new", 2),
            Err(Error::ConflictingGrant)
        ));
        assert_eq!(
            compose(&live, 1, "first", "one", 2).unwrap().bytes(),
            first.bytes()
        );
        assert!(live.signing_anchor([2; 32]).unwrap().is_none());
        assert!(compose(&live, 2, "second", "two", 2).is_ok());

        // A disconnected signed tip above the contradiction is sufficient.
        let high = receive(&mut live, &third, 2);
        assert_eq!(live.signing_anchor([1; 32]).unwrap().unwrap().id, high);
        let next = compose(&live, 1, "fourth", "four", 3).unwrap();
        let next = receive(&mut live, &next, 3);
        assert_eq!(live.history.headers[&next].previous, Some(high));
        assert_eq!(live.history.headers[&next].head.sequence, 4);
    }
    for pair in [[&second, &lie], [&lie, &second]] {
        let mut live = room();
        for wire in pair {
            receive(&mut live, wire, 1);
        }
        receive(&mut live, &first, 2);
        assert_eq!(live.signing_anchor([1; 32]).unwrap().unwrap().id, valid);
        assert_eq!(
            compose(&live, 1, "second", "two", 2).unwrap().bytes(),
            second.bytes()
        );
        assert_eq!(
            compose(&live, 1, "third", "three", 2).unwrap().bytes(),
            third.bytes()
        );
    }
}

#[test]
fn only_verified_siblings_compete_for_the_signing_position() {
    let a = compose(&room(), 1, "a", "first", 0).unwrap();
    let b = compose(&room(), 1, "b", "second", 0).unwrap();
    for pair in [[&a, &b], [&b, &a]] {
        let mut writer = room();
        let x = receive(&mut writer, pair[0], 1);
        let y = receive(&mut writer, pair[1], 2);
        let anchor = writer.signing_anchor([1; 32]);
        let next = compose(&writer, 1, "c", "third", 3);
        let best = x.max(y);
        assert_eq!(anchor.unwrap().unwrap().id, best);
        let next = receive(&mut writer, &next.unwrap(), 3);
        assert_eq!(writer.history.headers[&next].previous, Some(best));
    }
}
