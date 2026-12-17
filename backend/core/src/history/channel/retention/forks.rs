use super::*;
use crate::history::Cause;

fn key() -> SigningKey {
    SigningKey::from_bytes(&[1; 32])
}

fn grant() -> PostGrant {
    PostGrant {
        membership: [2; 32],
        account: [3; 32],
        device: [4; 32],
        signing_key: key().verifying_key().to_bytes(),
    }
}

fn room() -> Channel {
    Channel::new([5; 32], [6; 32], vec![grant()]).unwrap()
}

// Build independent branches as if signed by two restored profiles.
fn packet(name: &str, time: i64, sequence: u64, previous: Option<Id>) -> Wire {
    let body = Bytes(
        signed::encode(&Array(vec![
            Text(name.into()),
            Text(name.into()),
            Array(vec![]),
            Map(vec![]),
        ]))
        .unwrap(),
    );
    let fields = [
        bytes([5; 32]),
        bytes([6; 32]),
        bytes(grant().membership),
        bytes(grant().account),
        bytes(grant().device),
        Unsigned(sequence),
        previous.map_or(Null, |id| Array(vec![bytes(id), Unsigned(sequence - 1)])),
        Array(vec![]),
        Unsigned(sequence),
        Bytes(time.to_be_bytes().to_vec()),
        bytes(signed::hash("body", &body).unwrap()),
        Array(vec![]),
        Map(vec![]),
    ];
    encode_frame(
        Profile::Safe,
        signed::sign(KIND, &fields, &[&key()]).unwrap(),
        Some(body),
    )
    .unwrap()
}

fn receive(room: &mut Channel, wire: &Wire, time: i64) -> Id {
    let admission = room.stage(wire.clone(), time, |_, _, _| true).unwrap();
    let id = admission.id();
    admission.install();
    id
}

fn reopen(source: &Channel, now: i64) -> Channel {
    let mut restored = room();
    for id in source.ids() {
        receive(
            &mut restored,
            source.packet(&id).unwrap(),
            source.received_ms(&id).unwrap(),
        );
    }
    restored.expire(now);
    restored
}

#[test]
fn distinct_missing_predecessors_do_not_excuse_reusing_a_safe_sequence() {
    let a = packet("a", 0, MAX_SEQUENCE - 1, Some([7; 32]));
    let b = packet("b", 1, MAX_SEQUENCE - 1, Some([8; 32]));
    for [first, second] in [[&a, &b], [&b, &a]] {
        let mut live = room();
        let x = receive(&mut live, first, 1);
        assert_eq!(live.rows().unwrap()[1].slot.key.event(), x);
        let y = receive(&mut live, second, 1);
        receive(&mut live, first, 1);
        let end = REPLAY_GUARD + 1;
        for now in [1, WEEK, WEEK + 1, 2 * WEEK + 1, end] {
            live.expire(now);
            live = reopen(&live, now);
            if now == end {
                assert_eq!(live.ids().collect::<Vec<_>>(), [x.max(y)]);
                break;
            }
            assert_eq!(live.ids().collect::<BTreeSet<_>>(), [x, y].into());
            let rows = live.rows().unwrap();
            let texts: Vec<_> = rows.iter().filter(|r| r.message.is_some()).collect();
            assert_eq!(texts.len(), if now <= WEEK { 2 } else { 0 });
            assert!(texts.iter().all(|r| r.disputed));
            let view = live.history.project().unwrap();
            assert_eq!(view.text_conflicts, [x, y].into());
        }
        assert!(live.history.bodies.is_empty());
        let post = Envelope {
            chat: SAFE_CHAT.into(),
            id: "next".into(),
            text: "next".into(),
            ts: Some(end),
            reply: None,
            extensions: BTreeMap::new(),
        };
        let next = live.compose(&grant(), &key(), &post).unwrap();
        let id = receive(&mut live, &next, end);
        assert_eq!(live.history.headers[&id].previous, Some(x.max(y)));
    }
}

#[test]
fn an_expired_sibling_is_needed_even_below_a_disconnected_tip() {
    let mut live = room();
    let late = packet("late", 0, 10, Some([7; 32]));
    let shared = Some(receive(&mut room(), &late, 0));
    let a = receive(&mut live, &packet("a", 0, 10, shared), 0);
    let recent = REPLAY_GUARD - WEEK + 1;
    let b = receive(&mut live, &packet("b", 1, 11, shared), recent);
    let c = receive(&mut live, &packet("c", 0, 11, Some([9; 32])), 0);
    let tip = receive(&mut live, &packet("tip", 1, 20, Some([8; 32])), recent);
    live.expire(REPLAY_GUARD);
    let mut restored = reopen(&live, REPLAY_GUARD);
    let view = restored.history.project().unwrap();
    assert_eq!(view.text_conflicts, [a, b, c].into());
    assert!(view.visible.contains(&tip));
    assert!(restored.relay(&a).is_some() && restored.relay(&c).is_some());
    // Recovery can deliver a bare non-tip before the text it disputes.
    // The disconnected tip alone gives no reason to offer that header.
    let mut joined = room();
    for id in [tip, c] {
        receive(&mut joined, restored.relay(&id).unwrap(), REPLAY_GUARD);
    }
    assert!(joined.relay(&c).is_none());
    receive(&mut joined, restored.relay(&b).unwrap(), REPLAY_GUARD);
    assert_eq!(
        joined.history.project().unwrap().text_conflicts,
        [b, c].into()
    );
    assert_eq!(joined.relay(&c), restored.relay(&c));
    joined.expire(REPLAY_GUARD + WEEK);
    assert!(joined.packet(&c).is_some() && joined.relay(&c).is_none());

    // The shared predecessor disproves a, but b and c still conflict.
    receive(&mut restored, &late, REPLAY_GUARD);
    let view = restored.history.project().unwrap();
    assert_eq!(view.invalid, [a].into());
    assert_eq!(view.text_conflicts, [b, c].into());
}

#[test]
fn expiry_releases_fork_evidence_without_disputing_later_text() {
    let mut source = room();
    let a = receive(&mut source, &packet("a", 0, 1, None), 0);
    let recent = REPLAY_GUARD - WEEK + 1;
    let b = receive(&mut source, &packet("b", 1, 1, None), recent);
    let c = receive(&mut source, &packet("c", 0, 2, Some(a)), 0);
    let d = receive(&mut source, &packet("d", 0, 3, Some(c)), 0);
    let tip = receive(&mut source, &packet("tip", 2, 4, Some(d)), recent + 1);
    for order in [[a, c, d, tip, b], [tip, d, c, b, a]] {
        let mut live = room();
        for id in order {
            receive(
                &mut live,
                source.packet(&id).unwrap(),
                source.received_ms(&id).unwrap(),
            );
        }
        let end = REPLAY_GUARD;
        for now in [end, end + 1, end + 2, recent + end] {
            live.expire(now);
            live = reopen(&live, now);
            let view = live.history.project().unwrap();
            assert!(view.causes.is_empty());
            assert!(!view.text_conflicts.contains(&tip));
            if now == end {
                assert_eq!(view.text_conflicts, [a, b].into());
                assert!(live.relay(&a).is_some());
            } else {
                assert!(view.text_conflicts.is_empty());
                assert!(live.packet(&a).is_none() && live.relay(&b).is_none());
                assert_eq!(live.packet(&b).is_some(), now < recent + end);
            }
            assert_eq!(live.history.body(&tip).is_some(), now < end + 2);
            assert!(live.history.body(&a).is_none());
        }
    }
}

#[test]
fn an_invalid_branch_cannot_turn_into_a_checked_sibling_on_expiry() {
    let mut live = room();
    let root = receive(&mut live, &packet("root", 0, 1, None), 0);
    let bad = receive(&mut live, &packet("skipped", 0, 3, Some(root)), 0);
    let recent = REPLAY_GUARD - WEEK + 1;
    let child = receive(&mut live, &packet("child", 1, 4, Some(bad)), recent);
    let good = receive(&mut live, &packet("good", 1, 4, Some([8; 32])), recent);
    let before = live.history.project().unwrap();
    assert_eq!(before.causes[&bad], Cause::Predecessor);
    assert_eq!(before.causes[&child], Cause::InvalidPredecessor(bad));
    live.expire(REPLAY_GUARD);
    let restored = reopen(&live, REPLAY_GUARD);
    let after = restored.history.project().unwrap();
    assert_eq!(after.causes, before.causes);
    assert!(after.visible.contains(&good));
}
